//! Shared web search entry point for ordinary chat, Pi mode and Live.
//!
//! Settings (one key per API provider, never returned to the page), the provider requests, consent helpers and the
//! keyless browser fallback all live here. A configured API is used when its key is present (AnySearch also works
//! without one, anonymously); with no API configured Plinth searches through the system browser (Edge/Chrome,
//! headless, in a fresh temporary profile, Bing first) and falls back to a direct Bing request and then to AnySearch
//! anonymously when no browser exists. Searches only happen when a conversation's web search switch is on or a caller
//! asks for one. Error texts and logs never contain a key or the query; logs name the host and HTTP status only.

mod browser;

use super::super::errors::coded;
use super::cloud;
use plinth_core::msg::{Code, Coded};
use plinth_runtime::secrets::SecretStore;
use reqwest::{Client, Method, Url};
use serde_json::{json, Map, Value};
use std::time::Duration;

/// The most of an answer that is read. Ten results are normally far below 200 KB.
pub(super) const MAX_BODY: usize = 8 * 1024 * 1024;
/// How long a search request may wait for its service (same silence limit as a cloud chat).
pub(super) const SILENCE: Duration = Duration::from_secs(600);
const ERROR_BODY: usize = 64 * 1024;
const COUNT: usize = 10;
const MAX_RESULTS: usize = 10;
/// The stored selected provider ("auto" or an API provider id). Old installs have no slot; their key slot decides.
const PROVIDER_SLOT: &str = "chat_search_provider";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Provider {
    Auto,
    Brave,
    Bocha,
    Tinyfish,
    Anysearch,
    Tavily,
    Exa,
    Serper,
    Zhipu,
}

impl Provider {
    pub(crate) const ALL: [Provider; 9] = [
        Provider::Auto,
        Provider::Brave,
        Provider::Bocha,
        Provider::Tinyfish,
        Provider::Anysearch,
        Provider::Tavily,
        Provider::Exa,
        Provider::Serper,
        Provider::Zhipu,
    ];
    /// API providers in the order old installs are migrated and keys are read back.
    pub(crate) const API: [Provider; 8] = [
        Provider::Brave,
        Provider::Bocha,
        Provider::Tinyfish,
        Provider::Anysearch,
        Provider::Tavily,
        Provider::Exa,
        Provider::Serper,
        Provider::Zhipu,
    ];

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Provider::Auto => "auto",
            Provider::Brave => "brave",
            Provider::Bocha => "bocha",
            Provider::Tinyfish => "tinyfish",
            Provider::Anysearch => "anysearch",
            Provider::Tavily => "tavily",
            Provider::Exa => "exa",
            Provider::Serper => "serper",
            Provider::Zhipu => "zhipu",
        }
    }

    pub(crate) fn parse(s: &str) -> Option<Provider> {
        match s {
            "auto" => Some(Provider::Auto),
            "brave" => Some(Provider::Brave),
            "bocha" => Some(Provider::Bocha),
            "tinyfish" => Some(Provider::Tinyfish),
            "anysearch" => Some(Provider::Anysearch),
            "tavily" => Some(Provider::Tavily),
            "exa" => Some(Provider::Exa),
            "serper" => Some(Provider::Serper),
            "zhipu" => Some(Provider::Zhipu),
            _ => None,
        }
    }

    pub(crate) fn host(self) -> &'static str {
        match self {
            Provider::Auto => "www.bing.com",
            Provider::Brave => "api.search.brave.com",
            Provider::Bocha => "api.bocha.cn",
            Provider::Tinyfish => "api.search.tinyfish.ai",
            Provider::Anysearch => "api.anysearch.com",
            Provider::Tavily => "api.tavily.com",
            Provider::Exa => "api.exa.ai",
            Provider::Serper => "google.serper.dev",
            Provider::Zhipu => "open.bigmodel.cn",
        }
    }

    /// The hosts a confirmation covers for this provider. Auto can fall back from Bing to DuckDuckGo Lite and then
    /// to AnySearch's anonymous tier, so consent and remembered grants name all three from the start.
    pub(crate) fn consent_host(self) -> &'static str {
        match self {
            Provider::Auto => "www.bing.com, lite.duckduckgo.com, api.anysearch.com",
            other => other.host(),
        }
    }

    pub(crate) fn base(self) -> &'static str {
        match self {
            Provider::Auto => "https://www.bing.com",
            Provider::Brave => "https://api.search.brave.com",
            Provider::Bocha => "https://api.bocha.cn",
            Provider::Tinyfish => "https://api.search.tinyfish.ai",
            Provider::Anysearch => "https://api.anysearch.com",
            Provider::Tavily => "https://api.tavily.com",
            Provider::Exa => "https://api.exa.ai",
            Provider::Serper => "https://google.serper.dev",
            Provider::Zhipu => "https://open.bigmodel.cn",
        }
    }

    pub(crate) fn is_api(self) -> bool {
        self != Provider::Auto
    }

    /// Whether a saved key is required to use this provider's API. AnySearch works anonymously without one.
    pub(crate) fn needs_key(self) -> bool {
        !matches!(self, Provider::Auto | Provider::Anysearch)
    }

    /// The official page where this provider's key is created (no referral parameters). None for the browser entry.
    pub(crate) fn key_url(self) -> Option<&'static str> {
        match self {
            Provider::Auto => None,
            Provider::Brave => Some("https://api-dashboard.search.brave.com/app/keys"),
            Provider::Bocha => Some("https://open.bochaai.com/api-keys"),
            Provider::Tinyfish => Some("https://agent.tinyfish.ai/api-keys"),
            Provider::Anysearch => Some("https://www.anysearch.com/console/api-keys"),
            Provider::Tavily => Some("https://app.tavily.com/home"),
            Provider::Exa => Some("https://dashboard.exa.ai/api-keys"),
            Provider::Serper => Some("https://serper.dev/dashboard"),
            Provider::Zhipu => Some("https://bigmodel.cn/apikey/platform"),
        }
    }

    fn slot(self) -> String {
        format!("chat_search_key_{}", self.as_str())
    }
}

/// A selected provider and its key (empty for Auto or anonymous AnySearch). No `Debug`, so it cannot be printed by accident.
#[derive(Clone)]
pub(crate) struct Config {
    pub provider: Provider,
    pub key: String,
}

impl Config {
    pub(crate) fn auto() -> Config {
        Config { provider: Provider::Auto, key: String::new() }
    }

    pub(crate) fn consent_host(&self) -> &'static str {
        self.provider.consent_host()
    }
}

fn unreadable() -> Coded {
    Coded::new(Code::ChatServiceUnreadable)
}

fn valid_key(key: &str) -> bool {
    !key.is_empty() && key.len() <= 4096 && key.bytes().all(|b| b.is_ascii_graphic())
}

/// The saved provider and key. Older installs have no provider slot: their Brave/Bocha key slot selects that
/// provider, so those settings keep working without a migration step. No key means Auto (the browser).
pub(crate) fn read(store: &dyn SecretStore) -> Result<Config, Coded> {
    let selected = store.get(PROVIDER_SLOT).map_err(|_| unreadable())?;
    if let Some(provider) = selected.as_deref().and_then(Provider::parse) {
        if provider == Provider::Auto {
            return Ok(Config::auto());
        }
        let key = store.get(&provider.slot()).map_err(|_| unreadable())?.unwrap_or_default();
        if provider.needs_key() && key.is_empty() {
            // The key was removed behind our back: search through the browser instead of dead-ending.
            return Ok(Config::auto());
        }
        return Ok(Config { provider, key });
    }
    for provider in Provider::API {
        if let Some(key) = store.get(&provider.slot()).map_err(|_| unreadable())?.filter(|k| !k.is_empty()) {
            return Ok(Config { provider, key });
        }
    }
    Ok(Config::auto())
}

fn has_key(store: &dyn SecretStore, provider: Provider) -> Result<bool, Coded> {
    Ok(provider.is_api() && store.get(&provider.slot()).map_err(|_| unreadable())?.is_some_and(|k| !k.is_empty()))
}

/// What the page may see of the saved search settings: never a key, only where search words would go and which
/// providers already have one stored.
pub(crate) fn state(store: &dyn SecretStore) -> Result<Value, Coded> {
    let config = read(store)?;
    let mut keys = Map::new();
    let mut providers = Vec::new();
    for provider in Provider::ALL {
        let saved = has_key(store, provider)?;
        if provider.is_api() {
            keys.insert(provider.as_str().to_string(), json!(saved));
        }
        providers.push(json!({
            "id": provider.as_str(),
            "host": provider.host(),
            "needs_key": provider.needs_key(),
            "has_key": saved,
            "key_url": provider.key_url(),
        }));
    }
    let active_saved = keys.get(config.provider.as_str()).and_then(Value::as_bool).unwrap_or(false);
    Ok(json!({
        "configured": config.provider != Provider::Auto,
        "provider": config.provider.as_str(),
        "host": config.provider.host(),
        "consent_host": config.provider.consent_host(),
        "has_key": active_saved,
        "keys": keys,
        "providers": providers,
    }))
}

/// The state when no secret store exists on this platform: the browser entry is always available.
pub(crate) fn auto_state() -> Value {
    let mut keys = Map::new();
    let mut providers = Vec::new();
    for provider in Provider::ALL {
        if provider.is_api() {
            keys.insert(provider.as_str().to_string(), json!(false));
        }
        providers.push(json!({
            "id": provider.as_str(),
            "host": provider.host(),
            "needs_key": provider.needs_key(),
            "has_key": false,
            "key_url": provider.key_url(),
        }));
    }
    json!({
        "configured": false,
        "provider": "auto",
        "host": Provider::Auto.host(),
        "consent_host": Provider::Auto.consent_host(),
        "has_key": false,
        "keys": keys,
        "providers": providers,
    })
}

/// What saving did: the new selected provider and key, and whether the provider changed (grants bound to the old host
/// must go too).
pub(crate) struct Saved {
    pub config: Config,
    pub provider_changed: bool,
}

/// Saves or clears the search settings. `key` is None to keep that provider's saved key (the field left empty); a
/// different provider without its own saved key is refused (`chat_search_key`). AnySearch's key is optional and an
/// explicitly empty key selects its anonymous tier. Auto uses no key. Each API provider keeps its own slot, so
/// switching back does not require the key again; other providers' keys are never deleted by a switch.
pub(crate) fn save(store: &dyn SecretStore, provider: Option<Provider>, key: Option<&str>, clear: bool) -> Result<Saved, Coded> {
    let old = read(store)?;
    if clear {
        if let Some(provider) = provider {
            if provider == Provider::Auto {
                return Err(coded(Code::ChatNotAccepted, &[("detail", json!("auto has no key to remove"))]));
            }
            let slot = provider.slot();
            store.delete(&slot).map_err(|_| unreadable())?;
            if store.get(&slot).map_err(|_| unreadable())?.is_some() {
                return Err(unreadable());
            }
            let active_removed = old.provider == provider || store.get(PROVIDER_SLOT).map_err(|_| unreadable())?.as_deref() == Some(provider.as_str());
            if active_removed {
                store.set(PROVIDER_SLOT, Provider::Auto.as_str()).map_err(|_| unreadable())?;
                if store.get(PROVIDER_SLOT).map_err(|_| unreadable())?.as_deref() != Some(Provider::Auto.as_str()) {
                    return Err(unreadable());
                }
            }
            let provider_changed = old.provider == provider;
            let config = if provider_changed { Config::auto() } else { old.clone() };
            return Ok(Saved { config, provider_changed });
        }
        let had_any_key = Provider::API.iter().any(|p| has_key(store, *p).unwrap_or(false));
        for p in Provider::API {
            store.delete(&p.slot()).map_err(|_| unreadable())?;
        }
        store.delete(PROVIDER_SLOT).map_err(|_| unreadable())?;
        return Ok(Saved { config: Config::auto(), provider_changed: old.provider != Provider::Auto || had_any_key });
    }
    let provider = provider.ok_or_else(|| coded(Code::ChatNotAccepted, &[("detail", json!("a search provider is required"))]))?;
    let selected = match provider {
        Provider::Auto => {
            if key.is_some_and(|k| !k.is_empty()) {
                return Err(coded(Code::ChatNotAccepted, &[("detail", json!("auto search uses no key"))]));
            }
            String::new()
        }
        Provider::Anysearch => {
            let slot = provider.slot();
            let existing = store.get(&slot).map_err(|_| unreadable())?.filter(|k| !k.is_empty());
            let next = match key {
                Some(k) if k.is_empty() => {
                    // An explicitly empty key removes AnySearch's saved key and uses its anonymous tier.
                    store.delete(&slot).map_err(|_| unreadable())?;
                    String::new()
                }
                Some(k) => {
                    if !valid_key(k) {
                        return Err(Coded::new(Code::ChatSearchKey));
                    }
                    store.set(&slot, k).map_err(|_| unreadable())?;
                    if store.get(&slot).map_err(|_| unreadable())?.as_deref() != Some(k) {
                        return Err(unreadable());
                    }
                    k.to_string()
                }
                None => existing.unwrap_or_default(),
            };
            next
        }
        other => {
            let slot = other.slot();
            let existing = store.get(&slot).map_err(|_| unreadable())?.filter(|k| !k.is_empty());
            match key {
                Some(k) => {
                    if !valid_key(k) {
                        return Err(Coded::new(Code::ChatSearchKey));
                    }
                    store.set(&slot, k).map_err(|_| unreadable())?;
                    if store.get(&slot).map_err(|_| unreadable())?.as_deref() != Some(k) {
                        return Err(unreadable());
                    }
                    k.to_string()
                }
                None => match existing {
                    Some(k) => k,
                    None => return Err(Coded::new(Code::ChatSearchKey)),
                },
            }
        }
    };
    store.set(PROVIDER_SLOT, provider.as_str()).map_err(|_| unreadable())?;
    if store.get(PROVIDER_SLOT).map_err(|_| unreadable())?.as_deref() != Some(provider.as_str()) {
        return Err(unreadable());
    }
    let provider_changed = old.provider != provider;
    Ok(Saved { config: Config { provider, key: selected }, provider_changed })
}

/// Runs the credential store with the same per-user lock and rules as the saved cloud service. Windows uses the
/// Credential Manager and refuses a throw-away data dir that would otherwise pick up the signed-in user's prefix.
/// Unix uses the runtime's user-only secret file store under the data folder.
#[cfg(all(any(windows, unix), not(test)))]
mod cred {
    use super::*;
    use plinth_runtime::secrets::CredentialStore;

    #[cfg(windows)]
    mod gate {
        use super::*;

        pub(super) struct Gate(std::path::PathBuf);

        impl Gate {
            pub(super) fn new(dir: &std::path::Path, target: &str) -> Result<Gate, Coded> {
                std::fs::create_dir_all(dir).map_err(|_| unreadable())?;
                let name = plinth_core::hash::sha256_bytes(target.to_uppercase().as_bytes());
                Ok(Gate(dir.join(name)))
            }

            pub(super) fn run<T>(&self, op: impl FnOnce() -> Result<T, Coded>) -> Result<T, Coded> {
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
    }

    #[cfg(unix)]
    mod gate {
        use super::*;

        pub(super) struct Gate(std::path::PathBuf);

        impl Gate {
            pub(super) fn new(dir: &std::path::Path, target: &str) -> Result<Gate, Coded> {
                std::fs::create_dir_all(dir).map_err(|_| unreadable())?;
                let name = plinth_core::hash::sha256_bytes(target.to_uppercase().as_bytes());
                Ok(Gate(dir.join(name)))
            }

            pub(super) fn run<T>(&self, op: impl FnOnce() -> Result<T, Coded>) -> Result<T, Coded> {
                let file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&self.0).map_err(|_| unreadable())?;
                let deadline = std::time::Instant::now() + Duration::from_secs(2);
                while std::time::Instant::now() < deadline {
                    match fs4::FileExt::try_lock(&file) {
                        Ok(()) => return op(),
                        Err(_) => std::thread::sleep(Duration::from_millis(10)),
                    }
                }
                Err(unreadable())
            }
        }
    }

    pub(crate) fn with_store<T>(op: impl FnOnce(&dyn SecretStore) -> Result<T, Coded>) -> Result<T, Coded> {
        #[cfg(windows)]
        if std::env::var_os("PLINTH_DATA_DIR").is_some() && std::env::var("PLINTH_CRED_TARGET").map_or(true, |s| s.trim().is_empty()) {
            return Err(Coded::new(Code::ChatServiceUnsupported));
        }
        let store = CredentialStore::for_user();
        #[cfg(windows)]
        let dir = plinth_runtime::filelock::credential_lock_directory().ok_or_else(unreadable)?;
        #[cfg(unix)]
        let dir = plinth_runtime::settings::data_dir().map_err(|_| unreadable())?.join("credential-locks");
        let gate = gate::Gate::new(&dir, &store.target("chat_search_config"))?;
        gate.run(|| op(&store))
    }
}

#[cfg(all(any(windows, unix), not(test)))]
pub(crate) use cred::with_store;

/// Why a search did not come back, worded for the tool card and the model, and what the log gets (host and status only).
#[derive(Debug)]
pub(crate) struct Failure {
    pub message: String,
    pub log: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Hit {
    pub(super) title: String,
    pub(super) url: String,
    pub(super) snippet: String,
}

fn fail(message: impl Into<String>, log: impl Into<String>) -> Failure {
    Failure { message: message.into(), log: log.into() }
}

struct RequestPlan {
    method: Method,
    url: Url,
    headers: Vec<(&'static str, String)>,
    body: Option<Value>,
}

fn endpoint_url(base: &str, tail: &str, host: &str) -> Result<Url, Failure> {
    let mut url = Url::parse(base).map_err(|_| fail(format!("搜索失败：{host} 的地址无法使用"), format!("search: {host} bad base url")))?;
    let path = format!("{}{}", url.path().trim_end_matches('/'), tail);
    url.set_path(&path);
    Ok(url)
}

/// The exact request of one API provider. Kept separate from sending so tests can check every provider's method, URL,
/// headers and body without a network, and so no key can accidentally leak into the address or a log line.
fn plan(provider: Provider, base: &str, key: &str, query: &str) -> Result<RequestPlan, Failure> {
    let host = provider.host();
    let mut headers: Vec<(&'static str, String)> = vec![("Accept", "application/json".into())];
    let body = match provider {
        Provider::Auto => return Err(fail("搜索失败：没有指定搜索方式", "search: auto has no api request")),
        Provider::Brave => {
            let mut url = endpoint_url(base, "/res/v1/web/search", host)?;
            url.query_pairs_mut().append_pair("q", query).append_pair("count", &COUNT.to_string());
            headers.push(("X-Subscription-Token", key.to_string()));
            return Ok(RequestPlan { method: Method::GET, url, headers, body: None });
        }
        Provider::Tinyfish => {
            let mut url = endpoint_url(base, "/", host)?;
            url.query_pairs_mut().append_pair("query", query);
            headers.push(("X-API-Key", key.to_string()));
            return Ok(RequestPlan { method: Method::GET, url, headers, body: None });
        }
        Provider::Bocha => {
            headers.push(("Authorization", format!("Bearer {key}")));
            json!({ "query": query, "count": COUNT, "summary": true })
        }
        Provider::Anysearch => {
            if !key.is_empty() {
                headers.push(("Authorization", format!("Bearer {key}")));
            }
            json!({ "query": query, "max_results": COUNT })
        }
        Provider::Tavily => {
            headers.push(("Authorization", format!("Bearer {key}")));
            json!({ "query": query, "max_results": COUNT })
        }
        Provider::Exa => {
            headers.push(("x-api-key", key.to_string()));
            json!({ "query": query, "numResults": COUNT, "type": "auto", "contents": { "highlights": true } })
        }
        Provider::Serper => {
            headers.push(("X-API-KEY", key.to_string()));
            json!({ "q": query, "num": COUNT })
        }
        Provider::Zhipu => {
            headers.push(("Authorization", format!("Bearer {key}")));
            // The official schema caps search_query at 70 characters.
            let search_query: String = query.chars().take(70).collect();
            json!({ "search_query": search_query, "search_engine": "search_std", "search_intent": false, "count": COUNT })
        }
    };
    let tail = match provider {
        Provider::Bocha => "/v1/web-search",
        Provider::Anysearch => "/v1/search",
        Provider::Tavily => "/search",
        Provider::Exa => "/search",
        Provider::Serper => "/search",
        Provider::Zhipu => "/api/paas/v4/web_search",
        _ => unreachable!("handled above"),
    };
    let url = endpoint_url(base, tail, host)?;
    headers.push(("Content-Type", "application/json".into()));
    Ok(RequestPlan { method: Method::POST, url, headers, body: Some(body) })
}

/// Checks that a URL is a plain public web address: http(s), no credentials and no local/private/link-local address.
/// Used before the browser or the direct fallback opens a page or follows a redirect (page-fetching protection).
pub(crate) fn is_public_http_url(url: &Url) -> bool {
    if !matches!(url.scheme(), "http" | "https") || !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    let Some(raw_host) = url.host_str() else { return false };
    let host = raw_host.trim_start_matches('[').trim_end_matches(']').to_ascii_lowercase();
    if host.is_empty() || host == "localhost" || host.ends_with(".localhost") || host.ends_with(".local") || host.ends_with(".internal") || host.ends_with(".lan") {
        return false;
    }
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return match ip.to_canonical() {
            std::net::IpAddr::V4(ip) => {
                let o = ip.octets();
                !(ip.is_loopback()
                    || ip.is_private()
                    || ip.is_link_local()
                    || ip.is_broadcast()
                    || ip.is_unspecified()
                    || ip.is_multicast()
                    || (o[0] == 100 && (o[1] & 0b1100_0000) == 64))
            }
            std::net::IpAddr::V6(ip) => {
                let seg = ip.segments();
                !(ip.is_loopback()
                    || ip.is_unspecified()
                    || ip.is_multicast()
                    || ip.is_unique_local()
                    || (seg[0] & 0xffc0) == 0xfe80)
            }
        };
    }
    true
}

/// One search API request. `base` is only set by tests; production always uses the provider's own host.
pub(crate) async fn run(proxy: &Option<String>, config: &Config, query: &str, base: Option<&str>, timeout: Duration) -> Result<String, Failure> {
    if config.provider == Provider::Auto || (config.provider.needs_key() && config.key.is_empty()) {
        return browser::search(proxy, query, base, timeout).await;
    }
    run_provider(proxy, config.provider, &config.key, query, base, timeout).await
}

/// Sends one API provider request and formats its hits. Used by `run` and by the keyless AnySearch fallback.
pub(super) async fn run_provider(proxy: &Option<String>, provider: Provider, key: &str, query: &str, base: Option<&str>, timeout: Duration) -> Result<String, Failure> {
    let host = provider.host();
    let base = base.unwrap_or_else(|| provider.base());
    let plan = plan(provider, base, key, query)?;
    let client = client(proxy, &plan.url, host)?;
    let mut request = client.request(plan.method, plan.url.clone()).timeout(timeout);
    for (name, value) in &plan.headers {
        request = request.header(*name, value);
    }
    if let Some(body) = &plan.body {
        let bytes = serde_json::to_vec(body).map_err(|_| fail(format!("搜索失败：{host} 的请求无法生成"), format!("search: {host} bad request body")))?;
        request = request.body(bytes);
    }
    let answer = request.send().await.map_err(|e| transport(&e, host))?;
    let status = answer.status();
    if status.is_redirection() {
        return Err(fail("搜索失败：搜索服务要求跳转，没有跟随", format!("search: {host} redirected with {}", status.as_u16())));
    }
    if !status.is_success() {
        let body = read_limited(answer, ERROR_BODY).await.unwrap_or_default();
        let text = String::from_utf8_lossy(&body);
        let said = said(&body, &text, key);
        return Err(fail(format!("搜索失败（HTTP {}）：{said}", status.as_u16()), format!("search: {host} returned HTTP {}", status.as_u16())));
    }
    let body = match read_limited(answer, MAX_BODY).await {
        Ok(body) => body,
        Err(ReadError::TooLarge) => return Err(fail("搜索服务返回超过 8 MB，已停止读取", format!("search: {host} response over 8 MB"))),
        Err(ReadError::Broken) => return Err(fail(format!("搜索失败：{host} 的连接中断了"), format!("search: {host} response cut"))),
    };
    let value: Value = serde_json::from_slice(&body).map_err(|_| fail(format!("搜索失败：{host} 返回了无法读取的内容"), format!("search: {host} invalid JSON")))?;
    if provider == Provider::Anysearch {
        if let Some(code) = value.get("code").and_then(Value::as_i64).filter(|c| *c != 0) {
            let said = clean(value.get("message").and_then(Value::as_str).unwrap_or(""), key);
            return Err(fail(format!("搜索失败（{}）：{said}", code), format!("search: {host} returned code {code}")));
        }
    }
    let hits = extract(provider, &value).ok_or_else(|| fail(format!("搜索失败：{host} 返回了无法读取的结果"), format!("search: {host} unexpected result shape")))?;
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

/// The sentence of an error answer, without the key. Empty keys (anonymous AnySearch) are never substituted.
fn said(body: &[u8], text: &str, key: &str) -> String {
    let raw = match serde_json::from_slice::<Value>(body) {
        Ok(v) => ["/error/message", "/message", "/detail/error", "/detail", "/error"]
            .iter()
            .find_map(|p| v.pointer(p).and_then(Value::as_str))
            .map(str::to_string)
            .unwrap_or_else(|| text.to_string()),
        Err(_) => text.to_string(),
    };
    clean(&raw, key)
}

fn clean(text: &str, key: &str) -> String {
    let cleaned = if key.is_empty() {
        text.replace("\r\n", "\n")
    } else {
        let escaped = json!(key).to_string();
        text.replace(&escaped, "<secret>").replace(&escaped.trim_matches('"').to_string(), "<secret>").replace(key, "<secret>")
    };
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

fn joined_text(v: &Value) -> String {
    match v {
        Value::String(s) => one_line(s),
        Value::Array(list) => one_line(&list.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" … ")),
        _ => String::new(),
    }
}

fn first_text(v: &Value, fields: &[&str]) -> String {
    for field in fields {
        let t = if *field == "highlights" { joined_text(&v[*field]) } else { text_of(&v[*field]) };
        if !t.is_empty() {
            return t;
        }
    }
    String::new()
}

fn extract(provider: Provider, v: &Value) -> Option<Vec<Hit>> {
    let mut hits = Vec::new();
    match provider {
        Provider::Auto => return None,
        Provider::Brave => {
            let list = v["web"]["results"].as_array()?;
            for r in list.iter().take(MAX_RESULTS) {
                hits.push(Hit { title: text_of(&r["title"]), url: text_of(&r["url"]), snippet: text_of(&r["description"]) });
            }
        }
        Provider::Bocha => {
            // 官方文档有带 data 外壳和不带两种形状，都接受。
            let list = v["data"]["webPages"]["value"].as_array().or_else(|| v["webPages"]["value"].as_array())?;
            for r in list.iter().take(MAX_RESULTS) {
                hits.push(Hit {
                    title: first_text(r, &["name", "title"]),
                    url: text_of(&r["url"]),
                    snippet: first_text(r, &["summary", "snippet", "description"]),
                });
            }
        }
        Provider::Tinyfish => {
            let list = v["results"].as_array()?;
            for r in list.iter().take(MAX_RESULTS) {
                hits.push(Hit {
                    title: text_of(&r["title"]),
                    url: text_of(&r["url"]),
                    snippet: first_text(r, &["snippet", "content"]),
                });
            }
        }
        Provider::Anysearch => {
            if v.get("code").and_then(Value::as_i64).is_some_and(|c| c != 0) {
                return None;
            }
            let list = v["data"]["results"].as_array()?;
            for r in list.iter().take(MAX_RESULTS) {
                hits.push(Hit {
                    title: text_of(&r["title"]),
                    url: text_of(&r["url"]),
                    snippet: first_text(r, &["snippet", "content"]),
                });
            }
        }
        Provider::Tavily => {
            let list = v["results"].as_array()?;
            for r in list.iter().take(MAX_RESULTS) {
                hits.push(Hit {
                    title: text_of(&r["title"]),
                    url: text_of(&r["url"]),
                    snippet: first_text(r, &["content", "snippet"]),
                });
            }
        }
        Provider::Exa => {
            let list = v["results"].as_array()?;
            for r in list.iter().take(MAX_RESULTS) {
                hits.push(Hit {
                    title: text_of(&r["title"]),
                    url: text_of(&r["url"]),
                    snippet: first_text(r, &["summary", "highlights", "text", "snippet"]),
                });
            }
        }
        Provider::Serper => {
            let list = v["organic"].as_array()?;
            for r in list.iter().take(MAX_RESULTS) {
                hits.push(Hit {
                    title: text_of(&r["title"]),
                    url: text_of(&r["link"]),
                    snippet: first_text(r, &["snippet", "description"]),
                });
            }
        }
        Provider::Zhipu => {
            let list = v["search_result"].as_array()?;
            for r in list.iter().take(MAX_RESULTS) {
                hits.push(Hit {
                    title: text_of(&r["title"]),
                    url: text_of(&r["link"]),
                    snippet: first_text(r, &["content", "snippet"]),
                });
            }
        }
    }
    Some(hits)
}

pub(super) fn format_results(hits: &[Hit]) -> String {
    if hits.is_empty() {
        return "没有找到相关结果。".into();
    }
    let blocks: Vec<String> = hits.iter().enumerate().map(|(i, hit)| format!("{}. {}\n   {}\n   {}", i + 1, hit.title, hit.url, hit.snippet)).collect();
    blocks.join("\n")
}

// ---- consent helpers shared by chat, Pi mode and Live -------------------------------------------------------------

/// Checks a web_search call before it is shown or approved. Only the one query argument is accepted.
pub(crate) fn prepare_request(input: &Value, enabled: bool, available: bool) -> Result<String, String> {
    if !enabled || !available {
        return Err("联网搜索没有在本对话启用或搜索服务不可用，这次调用没有发出。".to_string());
    }
    let Some(query) = input.get("query").and_then(Value::as_str) else {
        return Err("工具参数无效：需要一个非空的 query 字符串，没有发出。".to_string());
    };
    if query.trim().is_empty() {
        return Err("工具参数无效：需要一个非空的 query 字符串，没有发出。".to_string());
    }
    Ok(query.to_string())
}

/// Re-reads the saved search settings right before a confirmed Pi/Live call is sent. Any change to the provider or
/// the key means the confirmation no longer covers what would be sent. Errors carry a message for the tool card and a
/// log line with the host only, never the key.
pub(crate) fn check_config(initial: Option<&Config>, fresh: Option<Config>) -> Result<Config, (String, String)> {
    match (initial, fresh) {
        (Some(old), Some(now)) if now.provider != old.provider => Err((
            format!("搜索服务已从 {} 换成 {}，这次调用没有发出。", old.provider.host(), now.provider.host()),
            format!("A Pi search was not sent: the search service changed from {} to {} while it waited", old.provider.host(), now.provider.host()),
        )),
        (Some(old), Some(now)) if now.key != old.key => Err((
            "搜索服务的密钥已更换，这次调用没有发出。".to_string(),
            format!("A Pi search was not sent: the search service key changed for {} while it waited", old.provider.host()),
        )),
        (Some(_), Some(now)) => Ok(now),
        (Some(_), None) => Err((
            "搜索服务已被清除或密钥已删除，这次调用没有发出。".to_string(),
            "A Pi search was not sent: the search service or its key was removed while it waited".to_string(),
        )),
        (None, _) => Err(("搜索服务没有配置。".to_string(), "A Pi search was not sent: no search service is configured".to_string())),
    }
}

/// The chat tool loop's re-read: the same provider with a new key may proceed (the host is unchanged), while a changed
/// provider or a removed service refuses the call.
pub(crate) fn check_dispatch(initial: Option<&Config>, fresh: Option<Config>) -> Result<Config, (String, String)> {
    match (initial, fresh) {
        (Some(old), Some(now)) if now.provider == old.provider => Ok(now),
        (Some(old), Some(now)) => Err((
            format!("搜索服务已从 {} 换成 {}，这次调用没有发出。", old.provider.host(), now.provider.host()),
            format!("A search was not sent: the search service changed from {} to {} while it waited", old.provider.host(), now.provider.host()),
        )),
        (Some(old), None) => Err((
            "搜索服务已被清除或密钥已删除，这次调用没有发出。".to_string(),
            format!("A search was not sent: the search service or its key was removed while it waited ({})", old.provider.host()),
        )),
        (None, _) => Err(("搜索服务没有配置。".to_string(), "A search was not sent: no search service is configured".to_string())),
    }
}

/// Destination of a remembered permission for web search: the same local route key as ordinary chat (model alias and
/// file) or Pi destination plus the search provider host.
pub(crate) fn destination_key(route_key: &str, host: &str) -> String {
    format!("{route_key}|search:{host}")
}

pub(crate) fn destination(alias: &str, file: &str, host: &str) -> String {
    format!("local|{alias}|{file}|search:{host}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use plinth_runtime::secrets::MemorySecrets;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn cfg(provider: Provider, key: &str) -> Config {
        Config { provider, key: key.into() }
    }

    fn base(server: &str) -> String {
        format!("http://{server}")
    }

    struct Seen {
        method: String,
        path: String,
        headers: String,
        body: String,
    }

    async fn mock_once(answer_body: String) -> (String, tokio::sync::oneshot::Receiver<Seen>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let (tx, rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let (mut tcp, _) = listener.accept().await.unwrap();
            let mut bytes = Vec::new();
            let mut buf = [0u8; 8192];
            let end = loop {
                let n = tcp.read(&mut buf).await.unwrap();
                assert!(n > 0, "request ended early");
                bytes.extend_from_slice(&buf[..n]);
                if let Some(i) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                    break i + 4;
                }
            };
            let head = String::from_utf8_lossy(&bytes[..end]).to_string();
            let size = head
                .lines()
                .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|n| n.trim().parse::<usize>().unwrap()))
                .unwrap_or(0);
            while bytes.len() < end + size {
                let n = tcp.read(&mut buf).await.unwrap();
                assert!(n > 0, "request body ended early");
                bytes.extend_from_slice(&buf[..n]);
            }
            let mut first = head.lines().next().unwrap_or("").split_whitespace();
            let method = first.next().unwrap_or("").to_string();
            let path = first.next().unwrap_or("").to_string();
            let headers = head.to_ascii_lowercase();
            let body = String::from_utf8_lossy(&bytes[end..end + size]).to_string();
            let _ = tx.send(Seen { method, path, headers, body });
            let response = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}", answer_body.len(), answer_body);
            let _ = tcp.write_all(response.as_bytes()).await;
            let _ = tcp.shutdown().await;
        });
        (addr, rx)
    }

    async fn check(provider: Provider, key: &str, response: Value, expect_method: &str, expect_path: &str, expect_header: &str, expect_snippet: &str) -> Seen {
        let (addr, rx) = mock_once(response.to_string()).await;
        let text = run(&None, &cfg(provider, key), "rust 语言", Some(&base(&addr)), Duration::from_secs(5)).await.expect("search succeeds");
        assert!(text.contains(expect_snippet), "{provider:?}: {text}");
        if !key.is_empty() {
            assert!(!text.contains(key), "key must not appear in the result");
        }
        let seen = rx.await.unwrap();
        assert_eq!(seen.method, expect_method, "{provider:?}");
        assert!(seen.path.starts_with(expect_path), "{provider:?}: {}", seen.path);
        if !expect_header.is_empty() {
            assert!(seen.headers.contains(&expect_header.to_ascii_lowercase()), "{provider:?}: {}", seen.headers);
            assert!(!seen.path.contains(key) || key.is_empty(), "key belongs in a header, not the URL");
        }
        seen
    }

    #[tokio::test]
    async fn brave_request_and_parsing() {
        let seen = check(
            Provider::Brave,
            "BSA-secret-key",
            json!({ "web": { "results": [{ "title": "Brave 结果", "url": "https://example.com/b", "description": "Brave 摘要" }] } }),
            "GET",
            "/res/v1/web/search",
            "x-subscription-token: bsa-secret-key",
            "Brave 摘要",
        )
        .await;
        assert!(seen.path.contains("q=rust+%E8%AF%AD%E8%A8%80") || seen.path.contains("q=rust+%e8%af%ad%e8%a8%80"), "{}", seen.path);
        assert!(seen.path.contains("count=10"), "{}", seen.path);
    }

    #[tokio::test]
    async fn bocha_request_and_parsing() {
        let seen = check(
            Provider::Bocha,
            "bocha-secret-key",
            json!({ "data": { "webPages": { "value": [{ "name": "博查结果", "url": "https://example.cn/1", "summary": "博查摘要", "snippet": "短" }] } } }),
            "POST",
            "/v1/web-search",
            "authorization: bearer bocha-secret-key",
            "博查摘要",
        )
        .await;
        let body: Value = serde_json::from_str(&seen.body).unwrap();
        assert_eq!(body, json!({ "query": "rust 语言", "count": 10, "summary": true }));
    }

    #[tokio::test]
    async fn tinyfish_request_and_parsing() {
        let seen = check(
            Provider::Tinyfish,
            "tinyfish-secret-key",
            json!({ "query": "rust 语言", "results": [{ "position": 1, "site_name": "example.com", "title": "TinyFish 结果", "snippet": "TinyFish 摘要", "url": "https://example.com/t" }], "total_results": 1, "page": 0 }),
            "GET",
            "/?query=",
            "x-api-key: tinyfish-secret-key",
            "TinyFish 摘要",
        )
        .await;
        assert!(seen.path.contains("query=rust+"), "{}", seen.path);
    }

    #[tokio::test]
    async fn anysearch_keyless_request_and_parsing() {
        let seen = check(
            Provider::Anysearch,
            "",
            json!({ "code": 0, "message": "success", "data": { "results": [{ "title": "AnySearch 结果", "url": "https://example.com/a", "snippet": "AnySearch 摘要" }], "metadata": { "total_results": 1, "search_time_ms": 20 } } }),
            "POST",
            "/v1/search",
            "",
            "AnySearch 摘要",
        )
        .await;
        assert!(!seen.headers.contains("authorization:"), "anonymous AnySearch sends no Authorization header: {}", seen.headers);
        let body: Value = serde_json::from_str(&seen.body).unwrap();
        assert_eq!(body, json!({ "query": "rust 语言", "max_results": 10 }));
    }

    #[tokio::test]
    async fn anysearch_with_a_key_sends_bearer_auth() {
        check(
            Provider::Anysearch,
            "any-secret-key",
            json!({ "code": 0, "data": { "results": [{ "title": "AnySearch 结果", "url": "https://example.com/a", "content": "AnySearch 内容" }] } }),
            "POST",
            "/v1/search",
            "authorization: bearer any-secret-key",
            "AnySearch 内容",
        )
        .await;
    }

    #[tokio::test]
    async fn tavily_request_and_parsing() {
        let seen = check(
            Provider::Tavily,
            "tvly-secret-key",
            json!({ "query": "rust 语言", "results": [{ "title": "Tavily 结果", "url": "https://example.com/tv", "content": "Tavily 摘要", "score": 0.9 }] }),
            "POST",
            "/search",
            "authorization: bearer tvly-secret-key",
            "Tavily 摘要",
        )
        .await;
        assert_eq!(serde_json::from_str::<Value>(&seen.body).unwrap(), json!({ "query": "rust 语言", "max_results": 10 }));
    }

    #[tokio::test]
    async fn exa_request_and_parsing() {
        let seen = check(
            Provider::Exa,
            "exa-secret-key",
            json!({ "requestId": "r1", "results": [{ "title": "Exa 结果", "url": "https://example.com/e", "highlights": ["Exa 高亮一", "Exa 高亮二"], "text": "Exa 全文" }, { "title": "Exa 文本", "url": "https://example.com/e2", "text": "Exa 文本摘要" }] }),
            "POST",
            "/search",
            "x-api-key: exa-secret-key",
            "Exa 高亮一 … Exa 高亮二",
        )
        .await;
        assert_eq!(
            serde_json::from_str::<Value>(&seen.body).unwrap(),
            json!({ "query": "rust 语言", "numResults": 10, "type": "auto", "contents": { "highlights": true } })
        );
    }

    #[tokio::test]
    async fn serper_request_and_parsing() {
        let seen = check(
            Provider::Serper,
            "serper-secret-key",
            json!({ "organic": [{ "title": "Serper 结果", "link": "https://example.com/s", "snippet": "Serper 摘要", "position": 1 }] }),
            "POST",
            "/search",
            "x-api-key: serper-secret-key",
            "Serper 摘要",
        )
        .await;
        assert_eq!(serde_json::from_str::<Value>(&seen.body).unwrap(), json!({ "q": "rust 语言", "num": 10 }));
    }

    #[tokio::test]
    async fn zhipu_request_and_parsing_truncates_the_query_at_70_chars() {
        let long = "很".repeat(90);
        let (addr, rx) = mock_once(json!({ "search_result": [{ "title": "智谱结果", "link": "https://example.com/z", "content": "智谱摘要" }] }).to_string()).await;
        let text = run(&None, &cfg(Provider::Zhipu, "zhipu-secret-key"), &long, Some(&base(&addr)), Duration::from_secs(5)).await.unwrap();
        assert!(text.contains("智谱摘要"));
        let seen = rx.await.unwrap();
        assert!(seen.headers.contains("authorization: bearer zhipu-secret-key"));
        assert!(seen.path.starts_with("/api/paas/v4/web_search"));
        let body: Value = serde_json::from_str(&seen.body).unwrap();
        assert_eq!(body["search_query"].as_str().unwrap().chars().count(), 70);
        assert_eq!(body["search_engine"], "search_std");
        assert_eq!(body["search_intent"], false);
        assert_eq!(body["count"], 10);
    }

    #[test]
    fn provider_request_plans_carry_each_documented_shape() {
        for provider in Provider::API {
            let plan = plan(provider, provider.base(), "k", "q").unwrap();
            assert!(plan.url.as_str().starts_with(provider.base()), "{provider:?}");
            assert!(!plan.url.as_str().contains("k="), "{provider:?}");
            match provider {
                Provider::Brave => assert_eq!(plan.method, Method::GET),
                Provider::Tinyfish => assert_eq!(plan.method, Method::GET),
                _ => assert_eq!(plan.method, Method::POST),
            }
            assert!(plan.headers.iter().any(|(n, _)| *n == "Accept"));
        }
    }

    #[test]
    fn error_texts_never_echo_a_key_or_break_on_anonymous_empty_keys() {
        assert_eq!(clean("bad key sk-secret-123", "sk-secret-123"), "bad key <secret>");
        assert_eq!(clean("anonymous failure", ""), "anonymous failure");
        assert_eq!(said(br#"{"message":"anonymous failure"}"#, "raw", ""), "anonymous failure");
        assert!(!said(br#"{"error":{"message":"key sk-secret-123 rejected"}}"#, "raw", "sk-secret-123").contains("sk-secret"));
    }

    #[tokio::test]
    async fn auto_without_a_key_falls_back_to_direct_bing_when_no_browser_can_run() {
        // A mock Bing result page at `base` stands in for the direct fallback; no browser is launched for an explicit test base.
        let html = r#"<ol id="b_results"><li class="b_algo" data-id=""><h2><a href="https://example.com/one">标题一</a></h2><div class="b_caption"><p class="b_lineclamp2">摘要一</p></div></li><li class="b_algo"><h2><a href="https://example.com/two">标题二</a></h2><p>摘要二</p></li></ol>"#;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let seen = tokio::spawn(async move {
            let (mut tcp, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let n = tcp.read(&mut buf).await.unwrap();
            let head = String::from_utf8_lossy(&buf[..n]).to_string();
            let body = html.as_bytes();
            let response = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}", body.len(), html);
            tcp.write_all(response.as_bytes()).await.unwrap();
            tcp.shutdown().await.unwrap();
            head
        });
        let text = run(&None, &Config::auto(), "weather 北京", Some(&base(&addr)), Duration::from_secs(5)).await.expect("direct Bing fallback works");
        assert!(text.contains("1. 标题一\n   https://example.com/one\n   摘要一"), "{text}");
        assert!(text.contains("2. 标题二\n   https://example.com/two\n   摘要二"), "{text}");
        let head = seen.await.unwrap();
        assert!(head.starts_with("GET /?q=weather+"), "{head}");
        assert!(head.to_ascii_lowercase().contains("user-agent:"), "{head}");
    }

    #[test]
    fn public_url_guard_refuses_local_and_private_addresses() {
        for ok in ["https://www.bing.com/search?q=x", "https://api.anysearch.com/v1/search", "http://example.com/"] {
            assert!(is_public_http_url(&Url::parse(ok).unwrap()), "{ok}");
        }
        for bad in [
            "http://127.0.0.1/",
            "http://127.0.0.1:8080/x",
            "http://localhost/x",
            "http://foo.localhost/x",
            "http://printer.local/x",
            "http://10.0.0.1/x",
            "http://172.16.0.1/x",
            "http://192.168.1.1/x",
            "http://169.254.169.254/latest/meta-data",
            "http://100.64.0.1/x",
            "http://0.0.0.0/x",
            "http://[::1]/x",
            "http://[fe80::1]/x",
            "http://[fc00::1]/x",
            "http://[::ffff:127.0.0.1]/x",
            "https://user:pass@example.com/",
            "file:///etc/passwd",
            "ftp://example.com/x",
        ] {
            assert!(!is_public_http_url(&Url::parse(bad).unwrap()), "{bad}");
        }
    }

    #[test]
    fn settings_migration_keeps_existing_brave_and_bocha_keys_working() {
        let store = MemorySecrets::default();
        store.set("chat_search_key_brave", "BSA-old-brave-key").unwrap();
        let old = read(&store).unwrap();
        assert_eq!((old.provider, old.key.as_str()), (Provider::Brave, "BSA-old-brave-key"));
        let st = state(&store).unwrap();
        assert_eq!((st["configured"].as_bool(), st["provider"].as_str(), st["host"].as_str()), (Some(true), Some("brave"), Some("api.search.brave.com")));
        assert_eq!(st["keys"]["brave"], true);
        assert_eq!(st["keys"]["bocha"], false);
        assert!(!st.to_string().contains("BSA-old-brave-key"));

        let store = MemorySecrets::default();
        store.set("chat_search_key_bocha", "bocha-old-key").unwrap();
        let old = read(&store).unwrap();
        assert_eq!((old.provider, old.key.as_str()), (Provider::Bocha, "bocha-old-key"));
        assert_eq!(state(&store).unwrap()["provider"], "bocha");

        // Both old slots present: the old read order (Brave first) decides.
        let store = MemorySecrets::default();
        store.set("chat_search_key_brave", "b").unwrap();
        store.set("chat_search_key_bocha", "o").unwrap();
        assert_eq!(read(&store).unwrap().provider, Provider::Brave);
    }

    #[test]
    fn settings_store_one_key_per_provider_and_select_auto_by_default() {
        let store = MemorySecrets::default();
        let st = state(&store).unwrap();
        assert_eq!((st["configured"].as_bool(), st["provider"].as_str(), st["host"].as_str()), (Some(false), Some("auto"), Some("www.bing.com")));
        assert_eq!(st["has_key"], false);

        let saved = save(&store, Some(Provider::Brave), Some("BSA-key"), false).unwrap();
        assert!(saved.provider_changed);
        assert_eq!(saved.config.provider, Provider::Brave);
        assert_eq!(store.get("chat_search_key_brave").unwrap().as_deref(), Some("BSA-key"));

        // Another provider gets its own slot; the old provider's key is kept.
        let saved = save(&store, Some(Provider::Bocha), Some("bocha-key"), false).unwrap();
        assert!(saved.provider_changed);
        assert_eq!(store.get("chat_search_key_brave").unwrap().as_deref(), Some("BSA-key"));
        assert_eq!(store.get("chat_search_key_bocha").unwrap().as_deref(), Some("bocha-key"));

        // Switching back needs no key again (existing slot for that provider).
        let saved = save(&store, Some(Provider::Brave), None, false).unwrap();
        assert!(saved.provider_changed);
        assert_eq!(saved.config.key, "BSA-key");
        assert_eq!(read(&store).unwrap().provider, Provider::Brave);

        // Auto is a real selection: old keys stay stored but search uses the browser.
        let saved = save(&store, Some(Provider::Auto), None, false).unwrap();
        assert!(saved.provider_changed);
        assert_eq!((saved.config.provider, saved.config.key.as_str()), (Provider::Auto, ""));
        assert_eq!(read(&store).unwrap().provider, Provider::Auto);
        let st = state(&store).unwrap();
        assert_eq!((st["configured"].as_bool(), st["provider"].as_str()), (Some(false), Some("auto")));
        assert_eq!((st["keys"]["brave"].as_bool(), st["keys"]["bocha"].as_bool()), (Some(true), Some(true)));

        // Removing one provider's key keeps the other provider's key; removing the active one returns to Auto.
        let removed = save(&store, Some(Provider::Brave), None, true).unwrap();
        assert!(!removed.provider_changed);
        assert_eq!(store.get("chat_search_key_brave").unwrap(), None);
        assert_eq!(store.get("chat_search_key_bocha").unwrap().as_deref(), Some("bocha-key"));
        let removed = save(&store, Some(Provider::Bocha), None, true).unwrap();
        assert!(!removed.provider_changed, "the active provider was already Auto");
        assert_eq!(store.get("chat_search_key_bocha").unwrap(), None);
        assert_eq!(state(&store).unwrap()["keys"]["brave"], false);
        assert_eq!(save(&store, Some(Provider::Auto), None, true).err().unwrap().code, Code::ChatNotAccepted);

        // Clear (without provider) removes every key and the selection.
        save(&store, Some(Provider::Brave), Some("BSA-key"), false).unwrap();
        save(&store, Some(Provider::Bocha), Some("bocha-key"), false).unwrap();
        let saved = save(&store, None, None, true).unwrap();
        assert_eq!(saved.config.provider, Provider::Auto);
        assert_eq!(store.get("chat_search_key_brave").unwrap(), None);
        assert_eq!(store.get("chat_search_key_bocha").unwrap(), None);
        assert_eq!(store.get("chat_search_provider").unwrap(), None);
    }

    #[test]
    fn anysearch_key_is_optional_and_keys_are_validated() {
        let store = MemorySecrets::default();
        let saved = save(&store, Some(Provider::Anysearch), None, false).unwrap();
        assert_eq!((saved.config.provider, saved.config.key.as_str()), (Provider::Anysearch, ""));
        assert_eq!(store.get("chat_search_key_anysearch").unwrap(), None);
        let st = state(&store).unwrap();
        assert_eq!((st["configured"].as_bool(), st["provider"].as_str(), st["has_key"].as_bool()), (Some(true), Some("anysearch"), Some(false)));

        let saved = save(&store, Some(Provider::Anysearch), Some("any-key"), false).unwrap();
        assert_eq!(saved.config.key, "any-key");
        assert_eq!(state(&store).unwrap()["has_key"], true);
        let saved = save(&store, Some(Provider::Anysearch), Some(""), false).unwrap();
        assert_eq!(saved.config.key, "");
        assert_eq!(store.get("chat_search_key_anysearch").unwrap(), None);

        // Keyed providers still refuse an empty or non-ASCII key, and Auto refuses a key.
        assert_eq!(save(&store, Some(Provider::Tavily), Some(""), false).err().unwrap().code, Code::ChatSearchKey);
        assert_eq!(save(&store, Some(Provider::Tavily), Some("tvly bad"), false).err().unwrap().code, Code::ChatSearchKey);
        assert_eq!(save(&store, Some(Provider::Auto), Some("x"), false).err().unwrap().code, Code::ChatNotAccepted);
        assert_eq!(save(&store, None, None, false).err().unwrap().code, Code::ChatNotAccepted);
        assert_eq!(save(&store, Some(Provider::Tavily), Some("tvly-123"), false).unwrap().config.provider, Provider::Tavily);
        assert_eq!(save(&store, Some(Provider::Exa), None, false).err().unwrap().code, Code::ChatSearchKey);
    }

    #[test]
    fn every_provider_has_a_key_url_except_auto_and_all_are_official_https() {
        assert_eq!(Provider::Auto.key_url(), None);
        for p in Provider::API {
            let url = p.key_url().expect("api provider has a key page");
            assert!(url.starts_with("https://"), "{p:?} {url}");
            assert!(!url.contains('?') && !url.contains('#'), "no referral parameters: {url}");
            assert!(!url.contains("utm_"), "{url}");
        }
    }

    #[test]
    fn auto_consent_names_every_fallback_service_bing_first() {
        let host = Provider::Auto.consent_host();
        let bing = host.find("www.bing.com").expect("Bing named");
        let ddg = host.find("lite.duckduckgo.com").expect("DuckDuckGo fallback named");
        let any = host.find("api.anysearch.com").expect("AnySearch fallback named");
        assert!(bing < ddg && ddg < any, "{host}");
        assert_eq!(Provider::Brave.consent_host(), "api.search.brave.com");
        assert_eq!(Config::auto().consent_host(), host);
        let store = MemorySecrets::default();
        assert_eq!(state(&store).unwrap()["consent_host"], host);
        assert_eq!(state(&store).unwrap()["host"], "www.bing.com", "the primary host stays www.bing.com");
    }

    fn numbered_results(text: &str) -> usize {
        text.lines().filter(|l| {
            l.split_once(". ").is_some_and(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
        }).count()
    }

    #[tokio::test]
    #[ignore = "needs a real Edge/Chrome and network; run with --ignored --nocapture"]
    async fn real_browser_search_returns_results_and_cleans_up() {
        let started = std::time::Instant::now();
        let text = run(&None, &Config::auto(), "rust programming language", None, Duration::from_secs(30)).await.expect("real browser search succeeds");
        let ms = started.elapsed().as_millis();
        let count = numbered_results(&text);
        println!("REAL_BROWSER_SEARCH count={count} ms={ms}");
        assert!(count > 0, "the browser search returned no numbered results: {text}");
        assert!(!text.starts_with("（"), "a real browser was available, no fallback note expected: {text}");
    }

    #[tokio::test]
    #[ignore = "needs network; run with --ignored --nocapture"]
    async fn real_anysearch_keyless_returns_results() {
        let started = std::time::Instant::now();
        let text = run(&None, &cfg(Provider::Anysearch, ""), "rust programming language", None, Duration::from_secs(30))
            .await
            .expect("AnySearch anonymous search succeeds");
        let ms = started.elapsed().as_millis();
        let count = numbered_results(&text);
        println!("REAL_ANYSEARCH_KEYLESS count={count} ms={ms}");
        assert!(count > 0, "AnySearch keyless returned no numbered results: {text}");
    }

    #[test]
    fn consent_checks_refuse_provider_changes_and_strictly_refuse_key_changes() {
        let old = cfg(Provider::Brave, "old-key");
        let same = cfg(Provider::Brave, "old-key");
        assert_eq!(check_config(Some(&old), Some(same.clone())).unwrap().key, "old-key");
        assert!(check_config(Some(&old), Some(cfg(Provider::Brave, "new-key"))).is_err());
        assert!(check_config(Some(&old), Some(cfg(Provider::Bocha, "bocha-key"))).err().unwrap().0.contains("api.bocha.cn"));
        assert!(check_config(Some(&old), None).is_err());
        assert!(check_config(None, None).is_err());
        assert_eq!(check_dispatch(Some(&old), Some(cfg(Provider::Brave, "new-key"))).unwrap().key, "new-key");
        assert!(check_dispatch(Some(&old), Some(Config::auto())).is_err());
        assert!(prepare_request(&json!({ "query": "  " }), true, true).is_err());
        assert_eq!(prepare_request(&json!({ "query": "x" }), true, true).unwrap(), "x");
    }
}
