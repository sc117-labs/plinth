//! The loopback model bridge one Pi process talks to instead of the real gateway. It listens on 127.0.0.1 only,
//! refuses every request without this process's random capability, refuses a foreign Host header and any Origin, and
//! forwards an accepted `/v1/chat/completions` through the existing local chat path (`chat::open_local`, signed with
//! the local peer token) to the running local model. It never accumulates prompts in logs.

use crate::real::{
    chat::{self, CHAT_COMPLETIONS},
    chats::turn,
    errors::UiErr,
    state::App,
};
use super::super::own::Own;
use plinth_chatstore::Target;
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::watch,
    task::JoinHandle,
    time::Duration,
};

const MAX_HEAD: usize = 64 * 1024;
const MAX_BODY: usize = 128 * 1024 * 1024;
const READ_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) struct Bridge {
    pub port: u16,
    pub cap: String,
    pub(super) cancel: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl Bridge {
    pub fn stop(&self) {
        self.cancel.send_replace(true);
        self.task.abort();
    }
}

/// A refusal from the loopback boundary before any model request is made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Reject {
    Host,
    Origin,
    Capability,
    Method,
    Path,
    TooLarge,
    BadRequest,
}

impl Reject {
    fn status(self) -> &'static str {
        match self {
            Reject::Host | Reject::Origin => "403 Forbidden",
            Reject::Capability => "401 Unauthorized",
            Reject::Method => "405 Method Not Allowed",
            Reject::Path => "404 Not Found",
            Reject::TooLarge => "413 Payload Too Large",
            Reject::BadRequest => "400 Bad Request",
        }
    }

    fn code(self) -> &'static str {
        match self {
            Reject::Host => "invalid_host",
            Reject::Origin => "origin_not_allowed",
            Reject::Capability => "unauthorized",
            Reject::Method => "method_not_allowed",
            Reject::Path => "not_found",
            Reject::TooLarge => "request_too_large",
            Reject::BadRequest => "invalid_request",
        }
    }
}

pub(super) struct Listener {
    pub bridge: Bridge,
}

/// Starts the bridge on a fresh loopback port. `cap` is the random capability of this Pi process; Pi receives it only
/// in the isolated `models.json` and must send it as `Authorization: Bearer <cap>`.
pub(super) async fn start(app: Arc<App>, target: Target, own: Own, cap: String, allowed_tools: Vec<String>) -> std::io::Result<Listener> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let (cancel, rx) = watch::channel(false);
    let host = format!("127.0.0.1:{port}");
    let cap_for_task = cap.clone();
    let task = tokio::spawn(async move {
        serve(listener, host, cap_for_task, app, target, own, rx, allowed_tools).await;
    });
    Ok(Listener { bridge: Bridge { port, cap, cancel, task } })
}

async fn serve(
    listener: TcpListener,
    host: String,
    cap: String,
    app: Arc<App>,
    target: Target,
    own: Own,
    mut cancel: watch::Receiver<bool>,
    allowed_tools: Vec<String>,
) {
    let allowed_tools = Arc::new(allowed_tools);
    loop {
        let accepted = tokio::select! {
            _ = cancel.changed() => break,
            r = listener.accept() => r,
        };
        let Ok((stream, _)) = accepted else { break };
        let (host, cap, app, target, own) = (host.clone(), cap.clone(), app.clone(), target.clone(), own.clone());
        let cancel = cancel.clone();
        let allowed_tools = allowed_tools.clone();
        tokio::spawn(async move {
            let _ = handle(stream, host, cap, app, target, own, cancel, allowed_tools).await;
        });
    }
}

#[derive(Debug)]
struct Request<'a> {
    method: &'a str,
    path: &'a str,
    headers: Vec<(String, String)>,
}

impl Request<'_> {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
}

/// Pure boundary check for tests and the live server: Host must be this listener, no Origin may be present, and the
/// capability must be present and exactly right.
fn authorize(host: &str, req: &Request<'_>, cap: &str) -> Result<(), Reject> {
    if req.header("host") != Some(host) {
        return Err(Reject::Host);
    }
    if req.header("origin").is_some() {
        return Err(Reject::Origin);
    }
    let auth = req.header("authorization").unwrap_or("");
    let Some(given) = auth.strip_prefix("Bearer ").or_else(|| auth.strip_prefix("bearer ")) else { return Err(Reject::Capability) };
    if !constant_time_eq(given.trim().as_bytes(), cap.as_bytes()) {
        return Err(Reject::Capability);
    }
    if req.method != "POST" {
        return Err(Reject::Method);
    }
    if req.path != CHAT_COMPLETIONS {
        return Err(Reject::Path);
    }
    Ok(())
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

async fn handle(
    mut stream: TcpStream,
    host: String,
    cap: String,
    app: Arc<App>,
    target: Target,
    own: Own,
    mut cancel: watch::Receiver<bool>,
    allowed_tools: Arc<Vec<String>>,
) -> std::io::Result<()> {
    let mut buf: Vec<u8> = Vec::new();
    let head_end = match tokio::time::timeout(READ_TIMEOUT, async {
        loop {
            if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                return Ok::<Option<usize>, std::io::Error>(Some(i + 4));
            }
            if buf.len() >= MAX_HEAD {
                return Ok(None);
            }
            let mut part = [0u8; 8192];
            let n = stream.read(&mut part).await?;
            if n == 0 {
                return Ok(None);
            }
            buf.extend_from_slice(&part[..n]);
        }
    })
    .await
    {
        Ok(Ok(Some(end))) => end,
        Ok(Ok(None)) => return refuse(&mut stream, Reject::BadRequest).await,
        _ => return Ok(()),
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let Some(request_line) = lines.next() else { return refuse(&mut stream, Reject::BadRequest).await };
    let mut parts = request_line.split_whitespace();
    let (Some(method), Some(path)) = (parts.next(), parts.next()) else { return refuse(&mut stream, Reject::BadRequest).await };
    let mut headers = Vec::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        let Some((name, value)) = line.split_once(':') else { continue };
        headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
    }
    let req = Request { method: path_method(method), path, headers };
    if let Err(reject) = authorize(&host, &req, &cap) {
        return refuse(&mut stream, reject).await;
    }
    let length = req.header("content-length").and_then(|v| v.parse::<usize>().ok()).ok_or(Reject::BadRequest);
    let length = match length {
        Ok(n) if n <= MAX_BODY => n,
        Ok(_) => return refuse(&mut stream, Reject::TooLarge).await,
        Err(e) => return refuse(&mut stream, e).await,
    };
    if req.header("transfer-encoding").is_some() {
        return refuse(&mut stream, Reject::BadRequest).await;
    }
    let mut body_bytes = buf[head_end..].to_vec();
    if body_bytes.len() > length {
        body_bytes.truncate(length);
    }
    while body_bytes.len() < length {
        let mut part = vec![0u8; (length - body_bytes.len()).min(64 * 1024)];
        let read = tokio::select! {
            _ = cancel.changed() => return Ok(()),
            r = tokio::time::timeout(READ_TIMEOUT, stream.read(&mut part)) => r,
        };
        match read {
            Ok(Ok(0)) => return refuse(&mut stream, Reject::BadRequest).await,
            Ok(Ok(n)) => body_bytes.extend_from_slice(&part[..n]),
            _ => return Ok(()),
        }
    }
    let mut body: Value = match serde_json::from_slice(&body_bytes) {
        Ok(Value::Object(map)) => Value::Object(map),
        _ => return refuse(&mut stream, Reject::BadRequest).await,
    };
    if !body["messages"].is_array() {
        return refuse(&mut stream, Reject::BadRequest).await;
    }

    // The target and current model state are read here, at request time, never from the Pi request.
    let inst = match turn::route_pi(&app, &target).await {
        Ok(turn::Route::Local(inst)) => inst,
        Ok(_) => return refuse_message(&mut stream, "502 Bad Gateway", "pi_target_unsupported").await,
        Err(e) => return refuse_message(&mut stream, "503 Service Unavailable", e.code.as_str()).await,
    };

    // The selected Pi persona and any per-conversation prompt precede Pi's own system prompt. The fixed Pi rules,
    // tool allowlist and confirmation gate are appended/enforced by code, so a custom prompt cannot remove them.
    let selected = super::super::prompts::active_prompt(&app, super::super::prompts::PromptMode::Pi).await;
    let system = super::super::prompts::pi_system(&selected, own.system_prompt.as_deref());
    {
        let messages = body["messages"].as_array_mut().expect("checked above");
        let first_system = messages.first_mut().filter(|m| m["role"] == "system");
        if let Some(first) = first_system {
            match first.get_mut("content") {
                Some(Value::String(text)) => *text = format!("{system}\n\n{text}"),
                Some(Value::Array(blocks)) => blocks.insert(0, json!({ "type": "text", "text": system })),
                _ => first["content"] = json!(system),
            }
        } else {
            messages.insert(0, json!({ "role": "system", "content": system }));
        }
    }
    let messages = body["messages"].clone();
    let params = own.params(&app);
    let mut forward = chat::chat_body(&inst.alias, messages.as_array().expect("checked above"), &params);
    // Forward only the tools this conversation enables, and only when the conversation (and the model template)
    // allows them. Pi's own tool declarations are not trusted beyond that allowlist.
    if !allowed_tools.is_empty() {
        if let Some(tools) = body["tools"].as_array() {
            let allowed: Vec<Value> = tools
                .iter()
                .filter(|tool| tool["function"]["name"].as_str().is_some_and(|name| allowed_tools.iter().any(|a| a == name)))
                .cloned()
                .collect();
            if !allowed.is_empty() {
                forward["tools"] = Value::Array(allowed);
                if let Some(choice) = body.get("tool_choice") {
                    forward["tool_choice"] = choice.clone();
                }
            }
        }
    }
    // Stream usage is part of the existing local chat shape; anything else the Pi SDK sent (its own max tokens,
    // temperature, tool definitions) is not forwarded as conversation settings.
    let handed = std::sync::atomic::AtomicBool::new(false);
    let response = tokio::select! {
        biased;
        // A stop/delete closes the bridge even while the gateway or model has not answered the headers yet; dropping
        // the future cancels the local request instead of leaving it running after the Pi process is gone.
        _ = cancel.changed() => return Ok(()),
        result = chat::open_local(&app, &inst, &forward, &handed, |line| eprintln!("pi model bridge: {line}")) => match result {
            Ok(r) => r,
            Err(e) => return refuse_ui(&mut stream, &e).await,
        },
    };
    stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n").await?;
    use futures_util::StreamExt;
    let mut stream_body = response.bytes_stream();
    loop {
        let next = tokio::select! {
            _ = cancel.changed() => break,
            n = stream_body.next() => n,
        };
        match next {
            Some(Ok(chunk)) if !chunk.is_empty() => {
                stream.write_all(format!("{:x}\r\n", chunk.len()).as_bytes()).await?;
                stream.write_all(&chunk).await?;
                stream.write_all(b"\r\n").await?;
                stream.flush().await?;
            }
            Some(Ok(_)) => {}
            _ => break,
        }
    }
    let _ = stream.write_all(b"0\r\n\r\n").await;
    let _ = stream.flush().await;
    Ok(())
}

fn path_method(m: &str) -> &str {
    // Methods are uppercase ASCII; normalize only for a stable comparison.
    if m.eq_ignore_ascii_case("POST") {
        "POST"
    } else {
        m
    }
}

async fn refuse(stream: &mut TcpStream, reject: Reject) -> std::io::Result<()> {
    refuse_message(stream, reject.status(), reject.code()).await
}

async fn refuse_ui(stream: &mut TcpStream, e: &UiErr) -> std::io::Result<()> {
    let code = e.coded.code.as_str().to_string();
    let message = e.english();
    write_json(stream, "502 Bad Gateway", &json!({ "error": { "message": message, "type": "plinth_error", "code": code } })).await
}

async fn refuse_message(stream: &mut TcpStream, status: &str, code: &str) -> std::io::Result<()> {
    write_json(stream, status, &json!({ "error": { "message": code, "type": "plinth_error", "code": code } })).await
}

async fn write_json(stream: &mut TcpStream, status: &str, body: &Value) -> std::io::Result<()> {
    let text = body.to_string();
    let head = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", text.len());
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(text.as_bytes()).await?;
    stream.flush().await?;
    let _ = stream.shutdown().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req<'a>(method: &'a str, path: &'a str, headers: &[(&str, &str)]) -> Request<'a> {
        Request { method, path, headers: headers.iter().map(|(k, v)| (k.to_ascii_lowercase(), v.to_string())).collect() }
    }

    #[test]
    fn the_loopback_boundary_rejects_missing_and_wrong_capability_bad_host_and_any_origin() {
        let cap = "synthetic-capability-0123456789abcdef";
        let good = [
            ("host", "127.0.0.1:43210"),
            ("authorization", "Bearer synthetic-capability-0123456789abcdef"),
        ];
        assert_eq!(authorize("127.0.0.1:43210", &req("POST", "/v1/chat/completions", &good), cap), Ok(()));
        let no_cap = [("host", "127.0.0.1:43210")];
        assert_eq!(authorize("127.0.0.1:43210", &req("POST", "/v1/chat/completions", &no_cap), cap), Err(Reject::Capability));
        let wrong = [("host", "127.0.0.1:43210"), ("authorization", "Bearer wrong")];
        assert_eq!(authorize("127.0.0.1:43210", &req("POST", "/v1/chat/completions", &wrong), cap), Err(Reject::Capability));
        let bad_host = [("host", "localhost:43210"), ("authorization", "Bearer synthetic-capability-0123456789abcdef")];
        assert_eq!(authorize("127.0.0.1:43210", &req("POST", "/v1/chat/completions", &bad_host), cap), Err(Reject::Host));
        let origin = [
            ("host", "127.0.0.1:43210"),
            ("authorization", "Bearer synthetic-capability-0123456789abcdef"),
            ("origin", "http://127.0.0.1:43210"),
        ];
        assert_eq!(authorize("127.0.0.1:43210", &req("POST", "/v1/chat/completions", &origin), cap), Err(Reject::Origin));
        let bash = [("host", "127.0.0.1:43210"), ("authorization", "Bearer synthetic-capability-0123456789abcdef")];
        assert_eq!(authorize("127.0.0.1:43210", &req("POST", "/v1/bash", &bash), cap), Err(Reject::Path));
    }
}
