//! 联网搜索的后端：Brave 和博查（Bocha）两家，用户自己的密钥存在系统的凭据存储里。
//!
//! A request carries only the search words; the answer becomes plain text (number, title, link, summary) for the model and
//! the tool card. Error texts never contain the key and are cut short; the log gets the host and the status, never the
//! query or the results.

use super::super::errors::coded;
use super::cloud;
use plinth_core::msg::{Code, Coded};
use plinth_runtime::secrets::SecretStore;
use reqwest::{Client, Method, Url};
use serde_json::{json, Value};
use std::time::Duration;

/// The most of an answer that is read. Ten results are normally far below 200 KB.
pub(super) const MAX_BODY: usize = 8 * 1024 * 1024;
/// How long a search request may wait for its service (same silence limit as a cloud chat).
pub(super) const SILENCE: Duration = Duration::from_secs(600);
const ERROR_BODY: usize = 64 * 1024;
const COUNT: usize = 10;
const MAX_RESULTS: usize = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Provider {
    Brave,
    Bocha,
}

impl Provider {
    pub(super) const ALL: [Provider; 2] = [Provider::Brave, Provider::Bocha];

    pub(super) fn as_str(self) -> &'static str {
        match self {
            Provider::Brave => "brave",
            Provider::Bocha => "bocha",
        }
    }

    pub(super) fn parse(s: &str) -> Option<Provider> {
        match s {
            "brave" => Some(Provider::Brave),
            "bocha" => Some(Provider::Bocha),
            _ => None,
        }
    }

    pub(super) fn host(self) -> &'static str {
        match self {
            Provider::Brave => "api.search.brave.com",
            Provider::Bocha => "api.bocha.cn",
        }
    }

    fn base(self) -> &'static str {
        match self {
            Provider::Brave => "https://api.search.brave.com",
            Provider::Bocha => "https://api.bocha.cn",
        }
    }

    fn slot(self) -> String {
        format!("chat_search_key_{}", self.as_str())
    }
}

/// The secret slot of one provider's key, as `api.md` names it.
pub(super) fn slot(provider: Provider) -> String {
    format!("chat_search_key_{}", provider.as_str())
}

/// A saved provider and its key. No `Debug`, so it cannot be printed by accident.
#[derive(Clone)]
pub(super) struct Config {
    pub provider: Provider,
    pub key: String,
}

/// What the page may see of the saved search service: never the key.
pub(super) fn state_json(config: Option<&Config>) -> Value {
    match config {
        Some(c) => json!({ "configured": true, "provider": c.provider.as_str(), "host": c.provider.host() }),
        None => json!({ "configured": false, "provider": null, "host": null }),
    }
}

/// The saved search service, if any. A key slot that holds an empty string counts as none.
pub(super) fn read(store: &dyn SecretStore) -> Result<Option<Config>, Coded> {
    for provider in Provider::ALL {
        let key = store.get(&provider.slot()).map_err(|_| unreadable())?;
        if let Some(key) = key.filter(|k| !k.is_empty()) {
            return Ok(Some(Config { provider, key }));
        }
    }
    Ok(None)
}

fn unreadable() -> Coded {
    Coded::new(Code::ChatServiceUnreadable)
}

fn valid_key(key: &str) -> bool {
    !key.is_empty() && key.len() <= 4096 && key.bytes().all(|b| b.is_ascii_graphic())
}

/// What saving did: the new state, and whether the provider changed (the old key is gone and grants bound to the old
/// host must go too).
pub(super) struct Saved {
    pub config: Option<Config>,
    pub provider_changed: bool,
}

/// Saves or clears the search service. `key` is None to keep the key of the same provider. A different provider without
/// a key is refused (`chat_search_key`), and the key of any other provider is removed.
pub(super) fn save(store: &dyn SecretStore, provider: Option<Provider>, key: Option<&str>, clear: bool) -> Result<Saved, Coded> {
    let old = read(store)?;
    if clear {
        for p in Provider::ALL {
            store.delete(&p.slot()).map_err(|_| unreadable())?;
        }
        return Ok(Saved { config: None, provider_changed: old.is_some() });
    }
    let provider = provider.ok_or_else(|| coded(Code::ChatNotAccepted, &[("detail", json!("a search provider is required"))]))?;
    let key = match key {
        Some(key) => {
            if !valid_key(key) {
                return Err(Coded::new(Code::ChatSearchKey));
            }
            key.to_string()
        }
        None => match &old {
            Some(o) if o.provider == provider => o.key.clone(),
            _ => return Err(Coded::new(Code::ChatSearchKey)),
        },
    };
    let slot = provider.slot();
    store.set(&slot, &key).map_err(|_| unreadable())?;
    if store.get(&slot).map_err(|_| unreadable())?.as_deref() != Some(key.as_str()) {
        return Err(unreadable());
    }
    // 旧供应商的 key 删除：同一台机器上只留当前这一家的密钥，换回来也要重填。
    for other in Provider::ALL.into_iter().filter(|p| *p != provider) {
        store.delete(&other.slot()).map_err(|_| unreadable())?;
    }
    let provider_changed = old.as_ref().map(|o| o.provider) != Some(provider);
    Ok(Saved { config: Some(Config { provider, key }), provider_changed })
}

/// Runs the credential store with the same per-user lock and rules as the saved cloud service: Windows Credential
/// Manager only, and never when a throw-away data dir would otherwise pick up the signed-in user's prefix.
#[cfg(all(windows, not(test)))]
mod cred {
    use super::*;
    use plinth_runtime::secrets::CredentialStore;

    struct Gate(std::path::PathBuf);

    impl Gate {
        fn new(dir: &std::path::Path, target: &str) -> Result<Gate, Coded> {
            std::fs::create_dir_all(dir).map_err(|_| unreadable())?;
            let name = plinth_core::hash::sha256_bytes(target.to_uppercase().as_bytes());
            Ok(Gate(dir.join(name)))
        }

        fn run<T>(&self, op: impl FnOnce() -> Result<T, Coded>) -> Result<T, Coded> {
            use std::os::windows::fs::OpenOptionsExt;
            const ERROR_SHARING_VIOLATION: i32 = 32;
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            while std::time::Instant::now() < deadline {
                match std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).share_mode(0).open(&self.0) {
                    Ok(_guard) => return op(),
                    Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION) => std::thread::sleep(Duration::from_millis(10)),
                    Err(_) => return Err(unreadable()),
                }
            }
            Err(unreadable())
        }
    }

    pub(crate) fn with_store<T>(op: impl FnOnce(&dyn SecretStore) -> Result<T, Coded>) -> Result<T, Coded> {
        if std::env::var_os("PLINTH_DATA_DIR").is_some() && std::env::var("PLINTH_CRED_TARGET").map_or(true, |s| s.trim().is_empty()) {
            return Err(Coded::new(Code::ChatServiceUnsupported));
        }
        let store = CredentialStore::for_user();
        let dir = plinth_runtime::filelock::credential_lock_directory().ok_or_else(unreadable)?;
        let gate = Gate::new(&dir, &store.target("chat_search_config"))?;
        gate.run(|| op(&store))
    }
}

#[cfg(all(windows, not(test)))]
pub(crate) use cred::with_store;

/// Why a search did not come back, worded for the tool card and the model, and what the log gets (host and status only).
#[derive(Debug)]
pub(super) struct Failure {
    pub message: String,
    pub log: String,
}

struct Hit {
    title: String,
    url: String,
    snippet: String,
}

fn fail(message: impl Into<String>, log: impl Into<String>) -> Failure {
    Failure { message: message.into(), log: log.into() }
}

/// One search request. `base` is only set by tests; production always uses the provider's own host.
pub(super) async fn run(proxy: &Option<String>, config: &Config, query: &str, base: Option<&str>, timeout: Duration) -> Result<String, Failure> {
    let host = config.provider.host();
    let base = base.unwrap_or_else(|| config.provider.base());
    let mut url = Url::parse(base).map_err(|_| fail(format!("搜索失败：{host} 的地址无法使用"), format!("search: {host} bad base url")))?;
    let path = format!("{}{}", url.path().trim_end_matches('/'), match config.provider {
        Provider::Brave => "/res/v1/web/search",
        Provider::Bocha => "/v1/web-search",
    });
    url.set_path(&path);
    if config.provider == Provider::Brave {
        url.query_pairs_mut().append_pair("q", query).append_pair("count", &COUNT.to_string());
    }
    let client = client(proxy, &url, host)?;
    let mut request = client.request(if config.provider == Provider::Brave { Method::GET } else { Method::POST }, url.clone()).timeout(timeout);
    request = request.header("Accept", "application/json");
    match config.provider {
        Provider::Brave => {
            request = request.header("X-Subscription-Token", &config.key);
        }
        Provider::Bocha => {
            request = request.bearer_auth(&config.key).json(&json!({ "query": query, "count": COUNT, "summary": true }));
        }
    }
    let answer = request.send().await.map_err(|e| transport(&e, host))?;
    let status = answer.status();
    if status.is_redirection() {
        return Err(fail("搜索失败：搜索服务要求跳转，没有跟随", format!("search: {host} redirected with {}", status.as_u16())));
    }
    if !status.is_success() {
        let body = read_limited(answer, ERROR_BODY).await.unwrap_or_default();
        let text = String::from_utf8_lossy(&body);
        let said = said(&body, &text, &config.key);
        return Err(fail(format!("搜索失败（HTTP {}）：{said}", status.as_u16()), format!("search: {host} returned HTTP {}", status.as_u16())));
    }
    let body = match read_limited(answer, MAX_BODY).await {
        Ok(body) => body,
        Err(ReadError::TooLarge) => return Err(fail("搜索服务返回超过 8 MB，已停止读取", format!("search: {host} response over 8 MB"))),
        Err(ReadError::Broken) => return Err(fail(format!("搜索失败：{host} 的连接中断了"), format!("search: {host} response cut"))),
    };
    let value: Value = serde_json::from_slice(&body).map_err(|_| fail(format!("搜索失败：{host} 返回了无法读取的内容"), format!("search: {host} invalid JSON")))?;
    let hits = extract(config.provider, &value).ok_or_else(|| fail(format!("搜索失败：{host} 返回了无法读取的结果"), format!("search: {host} unexpected result shape")))?;
    Ok(format_results(&hits))
}

fn client(proxy: &Option<String>, url: &Url, host: &str) -> Result<Client, Failure> {
    cloud::client(proxy, url).map_err(|e| fail(format!("搜索失败：{host} 的代理或网络设置无法使用"), format!("search: {host} setup failed: {}", e.code.as_str())))
}

fn transport(e: &reqwest::Error, host: &str) -> Failure {
    if e.is_timeout() {
        fail(format!("搜索失败：{host} 没有及时回应"), format!("search: {host} timed out"))
    } else if e.is_connect() {
        fail(format!("搜索失败：连不上 {host}"), format!("search: {host} connect failed"))
    } else {
        fail(format!("搜索失败：{host} 的连接中断了"), format!("search: {host} request failed"))
    }
}

enum ReadError {
    TooLarge,
    Broken,
}

/// At most `limit` bytes of a body.
async fn read_limited(mut answer: reqwest::Response, limit: usize) -> Result<Vec<u8>, ReadError> {
    let mut bytes = Vec::new();
    while let Some(chunk) = answer.chunk().await.map_err(|_| ReadError::Broken)? {
        if bytes.len() + chunk.len() > limit {
            return Err(ReadError::TooLarge);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

/// The sentence of an error answer, without the key.
fn said(body: &[u8], text: &str, key: &str) -> String {
    let raw = match serde_json::from_slice::<Value>(body) {
        Ok(v) => ["/error/message", "/message", "/detail", "/error"]
            .iter()
            .find_map(|p| v.pointer(p).and_then(Value::as_str))
            .map(str::to_string)
            .unwrap_or_else(|| text.to_string()),
        Err(_) => text.to_string(),
    };
    clean(&raw, key)
}

fn clean(text: &str, key: &str) -> String {
    let escaped = json!(key).to_string();
    let cleaned = text.replace(&escaped, "<secret>").replace(&escaped.trim_matches('"').to_string(), "<secret>").replace(key, "<secret>");
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        return "搜索服务拒绝了请求".into();
    }
    cleaned.chars().take(2000).collect()
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn text_of(v: &Value) -> String {
    one_line(v.as_str().unwrap_or(""))
}

fn extract(provider: Provider, v: &Value) -> Option<Vec<Hit>> {
    match provider {
        Provider::Brave => {
            let list = v["web"]["results"].as_array()?;
            Some(
                list.iter()
                    .take(MAX_RESULTS)
                    .map(|r| Hit { title: text_of(&r["title"]), url: text_of(&r["url"]), snippet: text_of(&r["description"]) })
                    .collect(),
            )
        }
        Provider::Bocha => {
            // 官方文档有带 data 外壳和不带两种形状，都接受。
            let list = v["data"]["webPages"]["value"].as_array().or_else(|| v["webPages"]["value"].as_array())?;
            Some(
                list.iter()
                    .take(MAX_RESULTS)
                    .map(|r| {
                        let (summary, snippet) = (text_of(&r["summary"]), text_of(&r["snippet"]));
                        let snippet = if !summary.is_empty() {
                            summary
                        } else if !snippet.is_empty() {
                            snippet
                        } else {
                            text_of(&r["description"])
                        };
                        Hit { title: text_of(&r["name"]), url: text_of(&r["url"]), snippet }
                    })
                    .collect(),
            )
        }
    }
}

fn format_results(hits: &[Hit]) -> String {
    if hits.is_empty() {
        return "没有找到相关结果。".into();
    }
    let blocks: Vec<String> = hits.iter().enumerate().map(|(i, hit)| format!("{}. {}\n   {}\n   {}", i + 1, hit.title, hit.url, hit.snippet)).collect();
    blocks.join("\n")
}
