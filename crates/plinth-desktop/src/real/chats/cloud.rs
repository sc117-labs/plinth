//! The client of a cloud service that speaks the OpenAI API: the streamed chat and the list of models.
//!
//! No redirect is followed, so the key never goes to another host, and nothing is sent twice by itself.

use super::super::{
    byok::NoService,
    errors::{coded, parse_proxy},
};
pub(super) use super::super::byok::Service;
use plinth_chatstore::{Target, TargetKind};
use plinth_core::msg::{Code, Coded};
use reqwest::{Client, Method, Response, Url};
use serde_json::{json, Value};
use std::{
    error::Error as StdError,
    net::IpAddr,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

const CONNECT: Duration = Duration::from_secs(15);
/// How long a service may send nothing at all. A long think before the first word is normal, so this is generous; the user can
/// stop at any time.
const SILENCE: Duration = Duration::from_secs(600);
/// A list of models is one small answer; the button that asks for it must come back.
const LIST_LIMIT: Duration = Duration::from_secs(60);
pub(super) const LIST_BYTES: usize = 4 * 1024 * 1024;
const ERROR_BYTES: usize = 64 * 1024;

impl From<NoService> for Coded {
    fn from(e: NoService) -> Coded {
        Coded::new(match e {
            NoService::Unsupported => Code::ChatServiceUnsupported,
            NoService::Missing => Code::ChatServiceMissing,
            NoService::Unreadable => Code::ChatServiceUnreadable,
        })
    }
}

/// `host[:port]`, as the page shows it and the conversation keeps it.
pub(super) fn host(service: &Service) -> String {
    Url::parse(&service.base_url).ok().and_then(|u| Some(u.port().map_or(u.host_str()?.to_string(), |p| format!("{}:{p}", u.host_str().unwrap_or_default())))).unwrap_or_default()
}

/// What a conversation keeps about a service: the random reference it was saved under, the model and the host, never the address or
/// the key. Saving a service again gives a new reference. It only tells one saved version from another and allows nothing by itself.
pub(super) fn target(service: &Service, model: Option<String>) -> Target {
    Target { kind: TargetKind::Service, service_id: Some(service.key_ref.clone()), model: model.unwrap_or_else(|| service.model.clone()), instance_alias: None, host: Some(host(service)) }
}

/// Whether this is the service, as it was saved, that the user chose for a conversation. The same host is not enough: another path,
/// key or scheme can be another account or an open line.
pub(super) fn is_chosen(service: &Service, target: &Target) -> bool {
    target.service_id.as_ref() == Some(&service.key_ref) && target.host.as_ref() == Some(&host(service))
}

/// An address that is only a host gets the usual `/v1`; one with a path is taken as it is. (`describeService` in the page.)
pub(super) fn endpoint(base: &str, tail: &str) -> Result<Url, Coded> {
    let bad = |_| Coded::new(Code::ChatServiceUnreadable);
    let url = Url::parse(base).map_err(bad)?;
    let v1 = if url.path().trim_matches('/').is_empty() { "/v1" } else { "" };
    Url::parse(&format!("{}{v1}{tail}", url.as_str().trim_end_matches('/'))).map_err(bad)
}

/// This PC and the local network, only where the address itself says so: `localhost`, a loopback IP, a private IPv4 range or an
/// IPv6 unique local address. Any other name follows the proxy settings, without asking the DNS where it points.
pub(super) fn direct(url: &Url) -> bool {
    let host = url.host_str().unwrap_or_default().trim_matches(['[', ']']);
    host.eq_ignore_ascii_case("localhost")
        || host.parse::<IpAddr>().is_ok_and(|ip| match ip.to_canonical() {
            IpAddr::V4(ip) => ip.is_loopback() || ip.is_private(),
            IpAddr::V6(ip) => ip.is_loopback() || ip.is_unique_local(),
        })
}

/// A client for one request, so the network settings of this moment count. The proxy of the settings is used when there is one,
/// else that of the system. A proxy that cannot be used is an error, never a direct connection.
fn client(proxy: &Option<String>, url: &Url) -> Result<Client, Coded> {
    plinth_runtime::download::remote::init_tls();
    let mut b = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(CONNECT)
        .read_timeout(SILENCE);
    #[cfg(test)]
    if let Some(ca) = url.port().and_then(|port| super::tests::TRUSTED.lock().unwrap().get(&port).cloned()) {
        b = b.tls_certs_only([ca]);
    }
    let bad = |detail: String| coded(Code::ChatServiceProxyBad, &[("detail", json!(detail))]);
    if direct(url) {
        b = b.no_proxy();
    } else if let Some(p) = parse_proxy(proxy, Code::ChatServiceProxyBad)? {
        // reqwest connects directly when it does not know the scheme of a proxy
        if !matches!(p.scheme(), "http" | "https") || p.host_str().is_none() {
            return Err(bad("http:// or https://".into()));
        }
        b = b.proxy(reqwest::Proxy::all(p).map_err(|e| bad(e.without_url().to_string()))?);
    }
    b.build().map_err(|e| unreachable(&e, url.host_str().unwrap_or_default()))
}

/// Sends the chat request once and returns the open stream. `handed` is set when the request may have left this PC.
pub(super) async fn open(proxy: &Option<String>, service: &Service, body: &Value, handed: &AtomicBool) -> Result<Response, Coded> {
    let url = endpoint(&service.base_url, "/chat/completions")?;
    let request = client(proxy, &url)?.request(Method::POST, url).bearer_auth(&service.api_key).json(body);
    handed.store(true, Ordering::SeqCst);
    let sent = request.send().await.map_err(|e| {
        if e.is_connect() {
            handed.store(false, Ordering::SeqCst);
        }
        failure(&e, &host(service))
    })?;
    accepted(sent, service).await
}

/// The ids of the models the service has, in its own order and nothing else of its answer: `{ data: [{ id }] }`.
pub(super) async fn models(proxy: &Option<String>, service: &Service) -> Result<Value, Coded> {
    models_within(proxy, service, LIST_LIMIT).await
}

pub(super) async fn models_within(proxy: &Option<String>, service: &Service, limit: Duration) -> Result<Value, Coded> {
    let host = host(service);
    let failed = |e: reqwest::Error| {
        // the limit is for all of it, not for a silence
        if e.is_timeout() && !e.is_connect() { coded(Code::ChatServiceTimeout, &[("host", json!(host)), ("seconds", json!(limit.as_secs()))]) } else { failure(&e, &host) }
    };
    let url = endpoint(&service.base_url, "/models")?;
    let request = client(proxy, &url)?.request(Method::GET, url).timeout(limit).bearer_auth(&service.api_key);
    let answer = accepted(request.send().await.map_err(failed)?, service).await?;
    let unclear = || coded(Code::ChatServiceAnswer, &[("host", json!(host))]);
    // one byte more than allowed tells a list that is too long from one that just fits
    let bytes = read(answer, LIST_BYTES + 1).await.map_err(failed)?;
    if bytes.len() > LIST_BYTES {
        return Err(unclear());
    }
    let list: Value = serde_json::from_slice(&bytes).map_err(|_| unclear())?;
    if !list["error"].is_null() {
        return Err(stream_error(&list, service));
    }
    let ids: Option<Vec<&str>> = list["data"].as_array().ok_or_else(unclear)?.iter().map(|m| m["id"].as_str()).collect();
    let ids = ids.ok_or_else(unclear)?;
    Ok(json!({ "data": ids.into_iter().filter(|id| !id.contains(&service.api_key)).map(|id| json!({ "id": id })).collect::<Vec<_>>() }))
}

/// At most `limit` bytes of an answer; what is longer is cut.
async fn read(mut answer: Response, limit: usize) -> reqwest::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    while let Some(chunk) = answer.chunk().await? {
        bytes.extend_from_slice(&chunk[..chunk.len().min(limit - bytes.len())]);
        if bytes.len() == limit {
            break;
        }
    }
    Ok(bytes)
}

/// The answer, or what the service said instead, in its own words but never with the key.
async fn accepted(answer: Response, service: &Service) -> Result<Response, Coded> {
    let status = answer.status();
    let host = host(service);
    if status.is_success() {
        return Ok(answer);
    }
    if status.is_redirection() {
        return Err(coded(Code::ChatServiceRedirect, &[("host", json!(host))]));
    }
    let bytes = read(answer, ERROR_BYTES).await.unwrap_or_default();
    let text = String::from_utf8_lossy(&bytes);
    let (said, kind) = match serde_json::from_slice::<Value>(&bytes) {
        Ok(v) => (said(&v).unwrap_or_else(|| v.to_string()), v["error"]["code"].as_str().unwrap_or_default().to_string()),
        Err(_) => (text.to_string(), String::new()),
    };
    let said = clean(&said, service).unwrap_or_else(|| status.to_string());
    let code = match status.as_u16() {
        400 | 413 | 422 if too_long(&said, &kind) => Code::ChatServiceContext,
        401 => Code::ChatServiceKey,
        402 => Code::ChatServicePayment,
        404 => Code::ChatServiceNotFound,
        429 => Code::ChatServiceLimit,
        n => return Err(coded(Code::ChatServiceRefused, &[("host", json!(host)), ("status", json!(n)), ("said", json!(said))])),
    };
    Err(coded(code, &[("host", json!(host)), ("said", json!(said))]))
}

/// An error in an answer with a good status: inside a stream, or instead of a list.
pub(super) fn stream_error(v: &Value, service: &Service) -> Coded {
    let said = said(v).and_then(|s| clean(&s, service)).or_else(|| clean(&v["error"].to_string(), service)).unwrap_or_default();
    let code = if too_long(&said, v["error"]["code"].as_str().unwrap_or_default()) { Code::ChatServiceContext } else { Code::ChatServiceRefused };
    let mut c = coded(code, &[("host", json!(host(service))), ("said", json!(said))]);
    if code == Code::ChatServiceRefused {
        c = c.with("status", v["error"]["code"].as_i64().unwrap_or(200));
    }
    c
}

/// The sentence in an error answer, in the shapes services use.
fn said(v: &Value) -> Option<String> {
    ["/error/message", "/error", "/message", "/detail"].iter().find_map(|p| v.pointer(p)?.as_str()).map(str::to_string)
}

/// Without the key, and short enough for a page. `None` when nothing is left. Everything a service says goes through here before it
/// is shown or saved. A key with a quote or a backslash looks different inside JSON, and an error of an unknown shape is shown as JSON.
fn clean(said: &str, service: &Service) -> Option<String> {
    let in_json = json!(service.api_key).to_string();
    let said: String = said.replace(in_json.trim_matches('"'), "<secret>").replace(&service.api_key, "<secret>").trim().chars().take(2000).collect();
    (!said.is_empty()).then_some(said)
}

fn too_long(said: &str, kind: &str) -> bool {
    let said = said.to_ascii_lowercase();
    kind == "context_length_exceeded"
        || ["context length", "context window", "context size", "prompt is too long", "too many tokens", "maximum context"].iter().any(|s| said.contains(s))
}

/// A request without a proper answer.
pub(super) fn failure(e: &reqwest::Error, host: &str) -> Coded {
    if name_mismatch(e) {
        coded(Code::ChatServiceCertName, &[("host", json!(host))])
    } else if e.is_timeout() && e.is_connect() {
        coded(Code::ChatServiceTimeout, &[("host", json!(host)), ("seconds", json!(CONNECT.as_secs()))])
    } else if e.is_connect() || e.is_builder() {
        unreachable(e, host)
    } else if e.is_timeout() {
        coded(Code::ChatServiceSilent, &[("host", json!(host)), ("minutes", json!(SILENCE.as_secs() / 60))])
    } else {
        coded(Code::ChatServiceCut, &[("host", json!(host))])
    }
}

fn unreachable(e: &reqwest::Error, host: &str) -> Coded {
    // the innermost reason ("connection refused", "invalid peer certificate: ...") says the most, and has no address in it
    let mut at: &dyn StdError = e;
    while let Some(next) = at.source() {
        at = next;
    }
    coded(Code::ChatServiceUnreachable, &[("host", json!(host)), ("detail", json!(at.to_string()))])
}

/// Whether the certificate is good but for another name, which is what an IP address in place of the host name leads to.
pub(super) fn name_mismatch(e: &(dyn StdError + 'static)) -> bool {
    use rustls::{CertificateError as C, Error::InvalidCertificate};
    let mut at = Some(e);
    while let Some(e) = at {
        if matches!(e.downcast_ref(), Some(InvalidCertificate(C::NotValidForName | C::NotValidForNameContext { .. }))) {
            return true;
        }
        // an I/O error does not name what it wraps as its source
        if e.downcast_ref::<std::io::Error>().and_then(|io| io.get_ref()).is_some_and(|inner| name_mismatch(inner)) {
            return true;
        }
        at = e.source();
    }
    false
}
