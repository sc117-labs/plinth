//! Agent Client Protocol v1 over stdio: newline-delimited JSON-RPC 2.0, one client for every agent.
//!
//! Plinth is the *client*. It offers no file-system and no terminal capability (`initialize` says so),
//! answers every unknown agent request with "method not found", and never reads, stores or logs the
//! authentication notifications adapters push (they can carry an account e-mail).
//!
//! The agent process is started inside a Job Object (Windows) / process group (Unix), like the Live
//! engine: it dies with Plinth, and [`AgentProcess::kill`] takes down its whole tree. Nothing here
//! stops it when a Live call ends.

use plinth_engines::job::JobObject;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    io::{BufRead, Read, Write},
    path::Path,
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::sync::{mpsc, oneshot};

/// Longest single JSON line accepted from an agent. A longer line is dropped, not buffered.
pub const MAX_LINE_BYTES: usize = 8 * 1024 * 1024;
const STDERR_TAIL_BYTES: usize = 2000;

#[derive(Debug, Clone, PartialEq)]
pub enum RpcError {
    /// The agent answered with a JSON-RPC error object.
    Remote { code: i64, message: String },
    /// The pipe closed (the agent exited) before it answered.
    Closed,
    Timeout,
}

impl RpcError {
    pub fn text(&self) -> String {
        match self {
            RpcError::Remote { code, message } => format!("{message} (code {code})"),
            RpcError::Closed => "the agent process ended".to_string(),
            RpcError::Timeout => "the agent did not answer in time".to_string(),
        }
    }
    /// JSON-RPC code of an agent-side error (`-32000` is ACP's auth_required).
    pub fn code(&self) -> Option<i64> {
        match self {
            RpcError::Remote { code, .. } => Some(*code),
            _ => None,
        }
    }
}

/// What an agent sends without being asked.
#[derive(Debug)]
pub enum Inbound {
    Notification { method: String, params: Value },
    Request { id: Value, method: String, params: Value },
    /// A response to a request of ours, in wire order with the notifications and agent requests before it. The
    /// receiver hands it to [`AcpClient::resolve`] after those earlier notifications are processed, so a completion
    /// cannot overtake the output that led to it.
    Response { id: u64, result: Result<Value, RpcError> },
    /// The agent's stdout ended.
    Closed,
}

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, RpcError>>>>>;

pub struct AcpClient {
    out: mpsc::UnboundedSender<String>,
    pending: Pending,
    next_id: AtomicU64,
    closed: Arc<AtomicBool>,
}

/// Reads one `\n`-terminated line of at most `max` bytes. A longer line is skipped to its end and
/// reported as `Some(None)`; EOF is `None`.
fn read_capped_line<R: BufRead>(r: &mut R, buf: &mut Vec<u8>, max: usize) -> std::io::Result<Option<Option<()>>> {
    buf.clear();
    let mut overflow = false;
    let mut any = false;
    loop {
        let chunk = match r.fill_buf() {
            Ok(c) => c,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if chunk.is_empty() {
            return Ok(if any { Some(if overflow { None } else { Some(()) }) } else { None });
        }
        any = true;
        let (take, found) = match chunk.iter().position(|b| *b == b'\n') {
            Some(i) => (i + 1, true),
            None => (chunk.len(), false),
        };
        if !overflow {
            if buf.len() + take > max {
                overflow = true;
                buf.clear();
            } else {
                buf.extend_from_slice(&chunk[..take]);
            }
        }
        r.consume(take);
        if found {
            return Ok(Some(if overflow { None } else { Some(()) }));
        }
    }
}

impl AcpClient {
    /// Starts the reader and writer threads on any pair of pipes. Incoming notifications and agent
    /// requests arrive on the returned receiver, responses resolve [`AcpClient::request`].
    pub fn new(reader: Box<dyn Read + Send>, writer: Box<dyn Write + Send>) -> (Arc<AcpClient>, mpsc::UnboundedReceiver<Inbound>) {
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();
        let (in_tx, in_rx) = mpsc::unbounded_channel::<Inbound>();
        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        let closed = Arc::new(AtomicBool::new(false));
        let client = Arc::new(AcpClient { out: out_tx, pending: pending.clone(), next_id: AtomicU64::new(1), closed: closed.clone() });
        std::thread::Builder::new()
            .name("plinth-acp-writer".into())
            .spawn(move || {
                let mut w = writer;
                while let Some(line) = out_rx.blocking_recv() {
                    if w.write_all(line.as_bytes()).and_then(|_| w.write_all(b"\n")).and_then(|_| w.flush()).is_err() {
                        break;
                    }
                }
            })
            .ok();
        std::thread::Builder::new()
            .name("plinth-acp-reader".into())
            .spawn(move || {
                let mut r = std::io::BufReader::with_capacity(64 * 1024, reader);
                let mut buf: Vec<u8> = Vec::new();
                loop {
                    match read_capped_line(&mut r, &mut buf, MAX_LINE_BYTES) {
                        Ok(None) | Err(_) => break,
                        Ok(Some(None)) => continue, // over-long line: dropped
                        Ok(Some(Some(()))) => {}
                    }
                    let text = String::from_utf8_lossy(&buf);
                    let text = text.trim();
                    if text.is_empty() || !text.starts_with('{') {
                        continue; // banner or log noise on stdout
                    }
                    let Ok(msg) = serde_json::from_str::<Value>(text) else { continue };
                    let method = msg.get("method").and_then(Value::as_str).map(str::to_string);
                    match (method, msg.get("id")) {
                        (Some(method), Some(id)) if !id.is_null() => {
                            let _ = in_tx.send(Inbound::Request { id: id.clone(), method, params: msg.get("params").cloned().unwrap_or(Value::Null) });
                        }
                        (Some(method), _) => {
                            let _ = in_tx.send(Inbound::Notification { method, params: msg.get("params").cloned().unwrap_or(Value::Null) });
                        }
                        (None, Some(id)) => {
                            let Some(id) = id.as_u64() else { continue };
                            let result = match msg.get("error") {
                                Some(e) if !e.is_null() => Err(RpcError::Remote {
                                    code: e.get("code").and_then(Value::as_i64).unwrap_or(-32603),
                                    message: e.get("message").and_then(Value::as_str).unwrap_or("agent error").chars().take(300).collect(),
                                }),
                                _ => Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
                            };
                            let _ = in_tx.send(Inbound::Response { id, result });
                        }
                        _ => {}
                    }
                }
                closed.store(true, Ordering::SeqCst);
                let _ = in_tx.send(Inbound::Closed);
            })
            .ok();
        (client, in_rx)
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// Resolves a waiter for a response delivered by the inbound pump, in the order it was read.
    pub(crate) fn resolve(&self, id: u64, result: Result<Value, RpcError>) {
        let waiter = self.pending.lock().unwrap_or_else(|p| p.into_inner()).remove(&id);
        if let Some(tx) = waiter {
            let _ = tx.send(result);
        }
    }

    /// Answers every request still waiting once the inbound stream has ended.
    pub(crate) fn close_pending(&self) {
        let waiting: Vec<_> = self.pending.lock().unwrap_or_else(|p| p.into_inner()).drain().collect();
        for (_, tx) in waiting {
            let _ = tx.send(Err(RpcError::Closed));
        }
    }

    fn send_line(&self, v: &Value) {
        if let Ok(line) = serde_json::to_string(v) {
            let _ = self.out.send(line);
        }
    }

    /// Enqueues a request synchronously (without waiting for the answer) and returns the waiter.
    /// Used by the hub to send an ACP prompt under the same run lock Stop reads, so a cancelled run
    /// can never emit a prompt after the cancel notification.
    pub(crate) fn start_request(&self, method: &str, params: Value) -> Result<(u64, oneshot::Receiver<Result<Value, RpcError>>), RpcError> {
        if self.is_closed() {
            return Err(RpcError::Closed);
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap_or_else(|p| p.into_inner()).insert(id, tx);
        self.send_line(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        if self.is_closed() {
            self.pending.lock().unwrap_or_else(|p| p.into_inner()).remove(&id);
            return Err(RpcError::Closed);
        }
        Ok((id, rx))
    }

    /// Waits for a request previously started with [`AcpClient::start_request`].
    pub(crate) async fn wait_response(&self, id: u64, rx: oneshot::Receiver<Result<Value, RpcError>>, timeout: Option<Duration>) -> Result<Value, RpcError> {
        let waited = match timeout {
            Some(t) => match tokio::time::timeout(t, rx).await {
                Ok(r) => r,
                Err(_) => {
                    self.pending.lock().unwrap_or_else(|p| p.into_inner()).remove(&id);
                    return Err(RpcError::Timeout);
                }
            },
            None => rx.await,
        };
        waited.unwrap_or(Err(RpcError::Closed))
    }

    /// Sends a request and waits for its answer. `timeout: None` waits for as long as the agent lives
    /// (a prompt turn can take minutes).
    pub async fn request(&self, method: &str, params: Value, timeout: Option<Duration>) -> Result<Value, RpcError> {
        let (id, rx) = self.start_request(method, params)?;
        self.wait_response(id, rx, timeout).await
    }

    pub fn notify(&self, method: &str, params: Value) {
        self.send_line(&json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }

    pub fn respond(&self, id: Value, result: Value) {
        self.send_line(&json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    }

    pub fn respond_error(&self, id: Value, code: i64, message: &str) {
        self.send_line(&json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }));
    }
}

/// The `initialize` request of ACP v1. No `fs` and no `terminal`: whatever the agent wants to read,
/// write or run, it does itself under its own permission rules.
pub fn initialize_params() -> Value {
    json!({
        "protocolVersion": 1,
        "clientCapabilities": { "fs": { "readTextFile": false, "writeTextFile": false }, "terminal": false },
        "clientInfo": { "name": "plinth", "title": "Plinth Live", "version": env!("CARGO_PKG_VERSION") },
    })
}

/// The process, its stdout and its stdin.
pub type Spawned = (AgentProcess, Box<dyn Read + Send>, Box<dyn Write + Send>);

/// One agent process and the Job Object that owns its tree.
pub struct AgentProcess {
    #[cfg_attr(not(test), allow(dead_code))]
    pub pid: u32,
    job: Arc<JobObject>,
    child: Mutex<Option<std::process::Child>>,
    stderr_tail: Arc<Mutex<String>>,
}

pub struct Launch<'a> {
    pub exe: &'a Path,
    pub args: Vec<String>,
    pub cwd: &'a Path,
    pub env: Vec<(String, String)>,
}

impl AgentProcess {
    /// Starts the process with piped stdio inside its own job. The returned pipes feed [`AcpClient::new`].
    pub fn spawn(l: &Launch<'_>) -> Result<Spawned, String> {
        let mut cmd = Command::new(l.exe);
        cmd.args(&l.args).current_dir(l.cwd).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        for (k, v) in &l.env {
            cmd.env(k, v);
        }
        let job = Arc::new(JobObject::new().map_err(|e| format!("cannot create the agent job: {e}"))?);
        #[cfg(windows)]
        let mut child = job.spawn(&mut cmd, 0x0800_0000).map_err(|e| format!("cannot start {}: {e}", l.exe.display()))?;
        #[cfg(not(windows))]
        let mut child = job.spawn(&mut cmd, 0).map_err(|e| format!("cannot start {}: {e}", l.exe.display()))?;
        let pid = child.id();
        let stdin = child.stdin.take().ok_or("agent stdin missing")?;
        let stdout = child.stdout.take().ok_or("agent stdout missing")?;
        let stderr = child.stderr.take();
        let tail = Arc::new(Mutex::new(String::new()));
        if let Some(mut err) = stderr {
            let tail2 = tail.clone();
            std::thread::Builder::new()
                .name("plinth-acp-stderr".into())
                .spawn(move || {
                    let mut buf = [0u8; 4096];
                    while let Ok(n) = err.read(&mut buf) {
                        if n == 0 {
                            break;
                        }
                        let mut t = tail2.lock().unwrap_or_else(|p| p.into_inner());
                        t.push_str(&String::from_utf8_lossy(&buf[..n]));
                        if t.len() > STDERR_TAIL_BYTES {
                            let cut = t.len() - STDERR_TAIL_BYTES;
                            let mut at = cut;
                            while !t.is_char_boundary(at) {
                                at += 1;
                            }
                            t.drain(..at);
                        }
                    }
                })
                .ok();
        }
        Ok((AgentProcess { pid, job, child: Mutex::new(Some(child)), stderr_tail: tail }, Box::new(stdout), Box::new(stdin)))
    }

    pub fn alive(&self) -> bool {
        match self.child.lock().unwrap_or_else(|p| p.into_inner()).as_mut() {
            Some(c) => matches!(c.try_wait(), Ok(None)),
            None => false,
        }
    }

    /// Kills the whole tree (the agent and everything it started) and reaps the child.
    pub fn kill(&self) {
        // if the job cannot be ended, the direct child is still killed below and the reason is kept for the diagnostics
        if let Err(e) = self.job.terminate() {
            self.stderr_tail.lock().unwrap_or_else(|p| p.into_inner()).push_str(&format!("\n[plinth] could not end the process group: {e}"));
        }
        if let Some(mut c) = self.child.lock().unwrap_or_else(|p| p.into_inner()).take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    /// The last bytes the agent wrote to stderr. Only used to explain a failed start; callers redact it.
    pub fn stderr_tail(&self) -> String {
        self.stderr_tail.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
}

impl Drop for AgentProcess {
    fn drop(&mut self) {
        let _ = self.job.terminate();
        if let Some(mut c) = self.child.lock().unwrap_or_else(|p| p.into_inner()).take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn capped_line_reader_drops_an_over_long_line_and_keeps_the_next() {
        let data = format!("{}\n{{\"ok\":1}}\n", "x".repeat(100));
        let mut r = std::io::BufReader::with_capacity(16, Cursor::new(data.into_bytes()));
        let mut buf = Vec::new();
        assert!(matches!(read_capped_line(&mut r, &mut buf, 50), Ok(Some(None))), "the 100-byte line is skipped");
        assert!(matches!(read_capped_line(&mut r, &mut buf, 50), Ok(Some(Some(())))));
        assert_eq!(String::from_utf8_lossy(&buf).trim(), "{\"ok\":1}");
        assert!(matches!(read_capped_line(&mut r, &mut buf, 50), Ok(None)), "EOF");
    }

    #[tokio::test]
    async fn notifications_before_a_response_are_handled_before_it_resolves() {
        let lines = format!(
            "{}\n{}\n",
            json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "n": 1 } }),
            json!({ "jsonrpc": "2.0", "id": 7, "result": { "ok": true } }),
        );
        let (client, mut rx) = AcpClient::new(Box::new(std::io::Cursor::new(lines.into_bytes())), Box::new(std::io::sink()));
        let (tx, wait) = tokio::sync::oneshot::channel();
        client.pending.lock().unwrap().insert(7, tx);
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_by_pump = seen.clone();
        let client_by_pump = client.clone();
        let pump = tokio::spawn(async move {
            while let Some(msg) = rx.recv().await {
                match msg {
                    Inbound::Notification { method, .. } => seen_by_pump.lock().unwrap().push(method),
                    Inbound::Response { id, result } => {
                        seen_by_pump.lock().unwrap().push("response".into());
                        client_by_pump.resolve(id, result);
                    }
                    Inbound::Request { .. } => {}
                    Inbound::Closed => {
                        client_by_pump.close_pending();
                        break;
                    }
                }
            }
        });
        let got = tokio::time::timeout(Duration::from_secs(2), wait).await.expect("a response").unwrap().unwrap();
        assert_eq!(got["ok"], true);
        pump.await.unwrap();
        assert_eq!(*seen.lock().unwrap(), ["session/update".to_string(), "response".to_string()]);
    }

    #[test]
    fn initialize_offers_no_file_system_and_no_terminal() {
        let p = initialize_params();
        assert_eq!(p["protocolVersion"], 1);
        assert_eq!(p["clientCapabilities"]["fs"]["readTextFile"], false);
        assert_eq!(p["clientCapabilities"]["fs"]["writeTextFile"], false);
        assert_eq!(p["clientCapabilities"]["terminal"], false);
    }
}
