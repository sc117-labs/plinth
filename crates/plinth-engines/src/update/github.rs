//! Small, cached, rate-limit-aware GitHub lookups.
//!
//! * One request per question (`releases/latest`, `releases/tags/<tag>`): a few KB each.
//! * The answer is cached in `<library>/cache/updates/` for 24 hours. After that a conditional
//!   request (`If-None-Match`) asks again; a `304` costs nothing against GitHub's limit.
//! * Addresses are tried in the order the user set: every mirror (`<mirror>/<official url>`), then
//!   the official address. A source that answered "rate limit exceeded" is not asked again until
//!   its limit resets (remembered in the cache folder), and the older cached answer is used when
//!   nothing answers. A manual refresh that finds the official source under a remembered *primary*
//!   quota cooldown asks the free `GET /rate_limit` once for that exact token/anonymous key and clears
//!   it only when the server reports more than 2 requests left. A secondary limit keeps the server's
//!   explicit `Retry-After` (not the primary window reset), and a legacy entry whose kind was not
//!   recorded is never cleared by a primary-quota answer alone.
//! * A token (saved in Windows Credential Manager through `plinth_runtime::github_token`, or
//!   `GITHUB_TOKEN` / `GH_TOKEN` in the environment) is sent only to `https://api.github.com`, never to
//!   a mirror, a download address, a redirect to another host or a custom API base, and is never logged
//!   or cached. The anonymous and authenticated quotas are remembered separately, so adding a token
//!   after the anonymous limit is used up works at once. A token rejected with 401 is reported and the
//!   request continues anonymously. A token only raises the request limit; without one everything
//!   still works.
//! * A mirror is trusted for bytes and for the news ("a new build exists"), never as the only
//!   source of a checksum: see [`GithubClient::official_get`] and `Updater::update`.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use plinth_core::origin::{TokenOrigins, GITHUB_API_ORIGIN};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};
use crate::library::Library;

pub const DEFAULT_API: &str = "https://api.github.com";
pub const DEFAULT_WEB: &str = "https://github.com";
pub const CACHE_TTL: Duration = Duration::from_secs(24 * 3600);

/// How many bytes one metadata answer (release JSON, rate limit, signed list, feed) may have.
const MAX_METADATA_BYTES: usize = 16 << 20;
/// How many bytes one range request may ask for and accept.
const MAX_RANGE_BYTES: u64 = 16 << 20;

/// Read a response body in bounded chunks. A metadata or range answer from a mirror is not trusted
/// to stay small because its Content-Length says so (or is absent); exceeding `cap` stops the read
/// instead of buffering the whole answer in memory.
async fn read_capped(mut response: reqwest::Response, cap: usize) -> std::result::Result<Vec<u8>, String> {
    if response.content_length().is_some_and(|n| n > cap as u64) {
        return Err(format!("the answer is larger than {cap} bytes"));
    }
    let mut bytes = Vec::with_capacity(response.content_length().unwrap_or(0).min(1 << 20) as usize);
    while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
        if bytes.len().saturating_add(chunk.len()) > cap {
            return Err(format!("the answer is larger than {cap} bytes"));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

/// Runs a future on a private runtime and waits for it on a plain thread. Works from any
/// thread, including one that belongs to another tokio runtime.
fn run<F>(f: F) -> F::Output
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    let rt = RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().thread_name("plinth-update").build().expect("tokio runtime")
    });
    let (tx, rx) = mpsc::channel();
    rt.spawn(async move {
        let _ = tx.send(f.await);
    });
    rx.recv().expect("the update runtime stopped")
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

/// How an answer was obtained.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FetchOrigin {
    /// A fresh answer from the network.
    Network,
    /// The server said the cached answer is still current (HTTP 304).
    NotModified,
    /// The cached answer is younger than 24 hours; nothing was asked.
    Cache,
    /// Nothing answered; this is an older cached answer.
    StaleCache,
}

#[derive(Debug, Clone)]
pub struct Fetched {
    pub body: String,
    pub origin: FetchOrigin,
    /// The address that gave this answer (`https://api.github.com` or `<mirror>/https://api.github.com`).
    pub via: String,
    /// Seconds since the answer was fetched from the network.
    pub age_secs: u64,
    /// Plain-language note when something went wrong on the way (a source was rate limited).
    pub note: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct CacheEntry {
    path: String,
    etag: Option<String>,
    via: String,
    fetched_at: u64,
    body: String,
}

/// What kind of server limit a remembered cooldown describes. It decides whether a later
/// `GET /rate_limit` answer about the primary core quota may say anything about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RateLimitKind {
    /// A cooldown written by an older Plinth that did not record its kind. It is never cleared by a
    /// `/rate_limit` probe alone: the entry may have been a secondary limit whose Retry-After was lost.
    #[default]
    Unknown,
    /// The primary quota was exhausted (`x-ratelimit-remaining: 0`) until `x-ratelimit-reset`.
    Primary,
    /// A secondary/abuse limit (`Retry-After`, or a 403/429 while the primary quota was not exhausted).
    /// A healthy primary quota does not prove this one is over.
    Secondary,
}

/// One remembered cooldown. The old `rate-limits.json` stored a bare unix time; that form is still
/// read and treated as [`RateLimitKind::Unknown`], never as a primary limit that may be probed away.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(untagged)]
enum StoredLimit {
    Until(u64),
    Entry {
        until: u64,
        #[serde(default)]
        kind: RateLimitKind,
        /// A server's explicit retry deadline (`Retry-After`), kept apart from the primary quota reset
        /// so a later quota probe or a shorter primary reset cannot shorten an explicit wait.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        retry_until: Option<u64>,
    },
}

impl StoredLimit {
    fn until(self) -> u64 {
        match self {
            Self::Until(t) => t,
            Self::Entry { until, .. } => until,
        }
    }

    fn kind(self) -> RateLimitKind {
        match self {
            Self::Until(_) => RateLimitKind::Unknown,
            Self::Entry { kind, .. } => kind,
        }
    }

    fn retry_until(self) -> Option<u64> {
        match self {
            Self::Until(_) => None,
            Self::Entry { retry_until, .. } => retry_until,
        }
    }

    fn deadline(self) -> u64 {
        self.until().max(self.retry_until().unwrap_or(0))
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct RateFile {
    /// `source base|token:<fingerprint>` or `source base|anonymous` -> when its limit resets and why.
    /// The anonymous and each token's quota are kept apart; only a short SHA-256 fingerprint of a
    /// token is ever part of a key, never the token value itself.
    blocked_until: BTreeMap<String, StoredLimit>,
}

impl RateFile {
    /// The active cooldown for `key`, ignoring entries whose time has passed.
    fn active(&self, key: &str, now: u64) -> Option<(u64, RateLimitKind)> {
        let stored = self.blocked_until.get(key).copied()?;
        let until = stored.deadline();
        (until > now).then(|| (until, stored.kind()))
    }

    fn active_retry(&self, key: &str, now: u64) -> Option<u64> {
        self.blocked_until.get(key).and_then(|s| s.retry_until()).filter(|t| *t > now)
    }

    /// Record a new limited answer for `key`. An existing explicit retry deadline is never shortened:
    /// the new deadline is the later of this answer's time and the still-active explicit wait.
    fn record_limit(&mut self, key: &str, l: LimitedUntil, now: u64) {
        let old_retry = self.active_retry(key, now);
        let new_retry = l.retry_at.filter(|t| *t > now);
        let retry_until = match (old_retry, new_retry) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        let until = l.until.max(retry_until.unwrap_or(0));
        let kind = if l.kind == RateLimitKind::Secondary || retry_until.is_some_and(|r| r > l.until) {
            RateLimitKind::Secondary
        } else {
            l.kind
        };
        self.blocked_until.insert(key.to_string(), StoredLimit::Entry { until, kind, retry_until });
    }

    /// Remember a primary reset / low-quota deadline without shortening an explicit Retry-After wait.
    fn record_primary_reset(&mut self, key: &str, reset_at: u64, now: u64) {
        let old_retry = self.active_retry(key, now);
        let primary = reset_at.max(now + 1);
        let until = primary.max(old_retry.unwrap_or(0));
        let kind = if old_retry.is_some_and(|r| r > primary) { RateLimitKind::Secondary } else { RateLimitKind::Primary };
        self.blocked_until.insert(key.to_string(), StoredLimit::Entry { until, kind, retry_until: old_retry });
    }

    /// Reconcile a 200 `/rate_limit` answer for `key`: clear a primary cooldown only when the core
    /// quota is healthy again, and then only its primary part — a still-active explicit Retry-After
    /// wait is kept. Secondary and unknown entries are untouched.
    fn reconcile_available(&mut self, key: &str, remaining: u64, reset_at: u64, now: u64) {
        let old = self.blocked_until.get(key).copied();
        let old_retry = self.active_retry(key, now);
        if remaining > 2 {
            match old {
                Some(entry) if entry.kind() == RateLimitKind::Primary => {
                    if let Some(retry) = old_retry {
                        self.blocked_until.insert(key.to_string(), StoredLimit::Entry {
                            until: retry,
                            kind: RateLimitKind::Secondary,
                            retry_until: Some(retry),
                        });
                    } else {
                        self.blocked_until.remove(key);
                    }
                }
                Some(_) => { /* Secondary/Unknown: a healthy primary quota says nothing about it. */ }
                None => {}
            }
        } else if old.is_none() || old.is_some_and(|entry| entry.kind() == RateLimitKind::Primary) {
            self.record_primary_reset(key, reset_at, now);
        }
    }
}

/// Serializes rate-file read-modify-write across clients in this process; the file lock below
/// serializes other Plinth processes using the same library.
static RATE_FILE_LOCK: Mutex<()> = Mutex::new(());

/// A remembered limit of the official GitHub API, for the window to show its reset/retry time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RateLimitNotice {
    /// Unix seconds when the limit resets, or (for a secondary limit) when the server said to retry.
    pub reset_at: u64,
    /// Whether the limited quota was the authenticated one.
    pub authenticated: bool,
    /// Whether the remembered wait is a primary quota reset or a secondary Retry-After.
    #[serde(default)]
    pub kind: RateLimitKind,
}

/// The answer of `GET /rate_limit`, without any token value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RateLimitInfo {
    /// HTTP status of the answer used (0 when the request failed; 200 or a rate-limit status).
    pub status: u16,
    /// The token was rejected with 401; the numbers below came from the anonymous retry when it succeeded.
    pub token_invalid: bool,
    /// The request was retried without the token after that 401.
    pub anonymous_fallback: bool,
    pub limit: Option<u64>,
    pub remaining: Option<u64>,
    /// Unix seconds when the core window resets.
    pub reset_at: Option<u64>,
}

#[derive(Clone)]
pub struct GithubClient {
    http: reqwest::Client,
    cache_dir: PathBuf,
    /// Official API base, no trailing slash.
    pub api: String,
    /// Official web base (github.com), no trailing slash.
    pub web: String,
    pub mirrors: Vec<String>,
    pub ttl: Duration,
    /// The user's GitHub token, for the official API address only.
    token: Option<String>,
    /// Origins that may receive the token. Defaults to `https://api.github.com` only; changing `api`
    /// does not widen it, and tests add a loopback origin explicitly.
    token_origins: TokenOrigins,
    /// Set when the last token the API answered was rejected with 401 (invalid or expired).
    token_rejected: Arc<AtomicBool>,
    /// Per manual-refresh round: keys already probed against `/rate_limit`, and keys that got a fresh
    /// limited answer in this round (a fresh answer is not probed again immediately).
    refresh: Arc<Mutex<RefreshState>>,
}

#[derive(Default)]
struct RefreshState {
    probed: BTreeSet<String>,
    fresh: BTreeSet<String>,
}

impl std::fmt::Debug for GithubClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GithubClient")
            .field("api", &self.api)
            .field("mirrors", &self.mirrors)
            .field("token", &self.token.as_ref().map(|_| "<set>"))
            .field("token_origins", &self.token_origins)
            .finish()
    }
}

impl GithubClient {
    pub fn new(lib: &Library, mirrors: &[String], proxy: Option<&str>) -> Result<Self> {
        let mut b = crate::download::http_client_builder()
            .user_agent(concat!("plinth/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30));
        if let Some(p) = proxy {
            b = b.proxy(reqwest::Proxy::all(p).map_err(|e| Error::Unsupported(format!("the proxy address {} is not valid ({})", plinth_core::redact::url_for_message(p), proxy_error_kind(&e))))?);
        }
        let http = b.build().map_err(|e| Error::Download { url: String::new(), reason: e.to_string() })?;
        let resolved = plinth_runtime::github_token::resolve();
        Ok(Self {
            http,
            cache_dir: lib.root().join("cache").join("updates"),
            api: DEFAULT_API.into(),
            web: DEFAULT_WEB.into(),
            mirrors: mirrors.iter().map(|m| m.trim_end_matches('/').to_string()).collect(),
            ttl: CACHE_TTL,
            token: resolved.token().map(str::to_string),
            token_origins: TokenOrigins::only(&[GITHUB_API_ORIGIN]),
            token_rejected: Arc::new(AtomicBool::new(false)),
            refresh: Arc::new(Mutex::new(RefreshState::default())),
        })
    }

    // Keep manifest fixtures on loopback even when the host has a system proxy.
    #[cfg(test)]
    pub(super) fn for_manifest_test(mut self, address: std::net::SocketAddr) -> Self {
        assert!(address.ip().is_loopback());
        let base = format!("http://{address}");
        self.http = crate::download::http_client_builder()
            .no_proxy()
            .user_agent(concat!("plinth/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap();
        self.with_bases(&base, &base).with_token(None)
    }

    /// Uses this token (or none) instead of the one resolved from the store and environment. Sent to
    /// `https://api.github.com` only: changing the API base does not make another host trusted.
    pub fn with_token(mut self, token: Option<String>) -> Self {
        self.token = token.map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
        self.token_rejected.store(false, Ordering::SeqCst);
        self
    }

    /// Tests only: add a loopback origin that may receive the token, as the downloader tests do.
    #[cfg(test)]
    pub(super) fn trust_origin_for_tests(mut self, origin: &str) -> Self {
        self.token_origins = TokenOrigins::with_extra(&[origin]);
        self
    }

    pub fn has_token(&self) -> bool {
        self.token.is_some()
    }

    /// Whether the last token request was rejected with 401 (invalid or expired).
    pub fn token_rejected(&self) -> bool {
        self.token_rejected.load(Ordering::SeqCst)
    }

    fn token_allowed_for(&self, url: &str) -> bool {
        let Ok(u) = reqwest::Url::parse(url) else { return false };
        self.token_origins.allows(
            u.scheme(),
            u.host_str().unwrap_or(""),
            u.port_or_known_default(),
            !u.username().is_empty() || u.password().is_some(),
        )
    }

    /// Points the client at other servers (tests). Mirrors are not used with a custom base. The token
    /// origin stays `https://api.github.com`: a test server never receives the real token by accident.
    pub fn with_bases(mut self, api: &str, web: &str) -> Self {
        self.api = api.trim_end_matches('/').into();
        self.web = web.trim_end_matches('/').into();
        self
    }

    /// Bases to ask, in order: each mirror in front of the official address, then the official one.
    fn bases(&self, official: &str) -> Vec<String> {
        let mut v: Vec<String> = self.mirrors.iter().map(|m| format!("{m}/{official}")).collect();
        v.push(official.to_string());
        v
    }

    /// The mirror list of this client as [`crate::mirrors::EngineMirrors`], with this client's own download host
    /// added (the official one, or the local server a test points it at).
    pub fn engine_mirrors(&self) -> crate::mirrors::EngineMirrors {
        let m = crate::mirrors::EngineMirrors::new(self.mirrors.clone());
        match crate::mirrors::host_of(&self.web) {
            Some(h) => m.with_hosts(&[&h]),
            None => m,
        }
    }

    /// Download URLs of a release file in the order they are tried: every mirror, then the official address last.
    /// Mirrors carry every host an engine file comes from (`github.com` release assets, `codeload.github.com` source
    /// zips, `raw.githubusercontent.com` scripts and NVIDIA's CUDA archives), because none of them is reachable from a
    /// mainland network without one.
    pub fn download_urls(&self, official_url: &str) -> Vec<String> {
        self.engine_mirrors().candidates(official_url)
    }

    fn cache_file(&self, path: &str) -> PathBuf {
        let h = hex::encode(Sha256::digest(path.as_bytes()));
        self.cache_dir.join(format!("{}.json", &h[..20]))
    }

    fn read_cache(&self, path: &str) -> Option<CacheEntry> {
        let e: CacheEntry = serde_json::from_slice(&std::fs::read(self.cache_file(path)).ok()?).ok()?;
        (e.path == path).then_some(e)
    }

    fn write_cache(&self, e: &CacheEntry) {
        let f = self.cache_file(&e.path);
        let _ = std::fs::create_dir_all(&self.cache_dir);
        let tmp = f.with_extension("tmp");
        if let Ok(bytes) = serde_json::to_vec(e) {
            if std::fs::write(&tmp, bytes).is_ok() {
                let _ = std::fs::rename(&tmp, &f);
            }
        }
    }

    fn rate_file(&self) -> PathBuf {
        self.cache_dir.join("rate-limits.json")
    }

    fn read_rates_file(path: &std::path::Path) -> RateFile {
        std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    /// Read-only snapshot for callers that only display or check: expired rows are ignored in memory.
    /// Atomic writes mean a lock-free read sees a complete old or new file, never a torn one.
    fn read_rates(&self) -> RateFile {
        let mut r = Self::read_rates_file(&self.rate_file());
        let now = now_secs();
        r.blocked_until.retain(|_, stored| stored.deadline() > now);
        r
    }

    /// Read-modify-write under a process-wide mutex and the cross-process lock for this library's
    /// rate file. The file is re-read inside both locks, expired rows are pruned there, and the write
    /// uses a unique temporary name with an atomic replace. That way one check's cleanup can never
    /// erase a cooldown another check (desktop / /admin) saved in between.
    fn with_rates<R>(&self, f: impl FnOnce(&mut RateFile) -> (R, bool)) -> R {
        let _process = RATE_FILE_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let path = self.rate_file();
        let _ = std::fs::create_dir_all(&self.cache_dir);
        let _guard = plinth_runtime::settings::lock_json_file(&path).ok();
        let mut rates = Self::read_rates_file(&path);
        let now = now_secs();
        let before = rates.blocked_until.len();
        rates.blocked_until.retain(|_, stored| stored.deadline() > now);
        let mut dirty = rates.blocked_until.len() != before;
        let (result, changed) = f(&mut rates);
        dirty |= changed;
        if dirty && _guard.is_some() {
            if let Ok(bytes) = serde_json::to_vec(&rates) {
                let _ = plinth_runtime::settings::atomic_write_bytes(&path, &bytes);
            }
        }
        result
    }

    fn prune_expired_rates(&self) {
        self.with_rates(|_| ((), false));
    }

    fn record_limit_key(&self, key: &str, l: LimitedUntil) {
        let now = now_secs();
        self.with_rates(|rates| {
            rates.record_limit(key, l, now);
            ((), true)
        });
        self.mark_fresh(key);
    }

    fn record_primary_reset_key(&self, key: &str, reset_at: u64) {
        let now = now_secs();
        self.with_rates(|rates| {
            rates.record_primary_reset(key, reset_at, now);
            ((), true)
        });
        self.mark_fresh(key);
    }

    /// Starts a manual refresh round (`Updater::clear_check_cache` on a forced check/update): the next
    /// time a locally cooled official primary quota is met, `/rate_limit` may be asked once for that key.
    pub fn begin_manual_refresh(&self) {
        let mut st = self.refresh.lock().unwrap_or_else(|p| p.into_inner());
        st.probed.clear();
        st.fresh.clear();
    }

    fn can_probe(&self, key: &str) -> bool {
        let st = self.refresh.lock().unwrap_or_else(|p| p.into_inner());
        !st.probed.contains(key) && !st.fresh.contains(key)
    }

    fn mark_probed(&self, key: &str) {
        self.refresh.lock().unwrap_or_else(|p| p.into_inner()).probed.insert(key.to_string());
    }

    fn mark_fresh(&self, key: &str) {
        self.refresh.lock().unwrap_or_else(|p| p.into_inner()).fresh.insert(key.to_string());
    }

    fn rate_key_for(&self, base: &str, authenticated: bool) -> String {
        match (authenticated, self.token.as_deref()) {
            (true, Some(token)) => token_rate_key(base, token),
            _ => anonymous_rate_key(base),
        }
    }

    /// The official API's limit that is currently in force for this client's token mode, if any.
    pub fn rate_limit_notice(&self) -> Option<RateLimitNotice> {
        let rates = self.read_rates();
        let now = now_secs();
        let anon_key = anonymous_rate_key(&self.api);
        let keys: Vec<(String, bool)> = match (self.token.as_deref().map(|t| token_rate_key(&self.api, t)), self.token_rejected()) {
            (Some(token_key), false) => vec![(token_key, true)],
            (Some(token_key), true) => vec![(token_key, true), (anon_key, false)],
            (None, _) => vec![(anon_key, false)],
        };
        for (key, authenticated) in keys {
            if let Some((until, kind)) = rates.active(&key, now) {
                return Some(RateLimitNotice { reset_at: until, authenticated, kind });
            }
        }
        None
    }

    /// A plain English line for error details when the official API is over its limit.
    pub fn official_limit_note(&self) -> Option<String> {
        self.rate_limit_notice().map(|n| {
            let how = if n.authenticated { "with the token" } else { "anonymously" };
            let extra = wait_extra(n.authenticated, n.kind);
            if n.kind == RateLimitKind::Secondary {
                format!("api.github.com asked Plinth to wait {how} (secondary limit); retry after {} (UTC).{extra}", iso_utc(n.reset_at))
            } else {
                format!("api.github.com is over its request limit {how}; it resets at {} (UTC).{extra}", iso_utc(n.reset_at))
            }
        })
    }

    /// One `GET <api>/rate_limit` request with one auth mode. The token is sent only to an origin it
    /// is allowed to reach; it is never part of the reply struct or an error.
    fn rate_limit_reply(&self, authenticated: bool) -> std::result::Result<RateLimitReply, String> {
        let url = format!("{}/rate_limit", self.api);
        let token = if authenticated && self.token.is_some() && self.token_allowed_for(&url) { self.token.clone() } else { None };
        let http = self.http.clone();
        run(async move {
            let mut rq = http.get(&url).header("Accept", "application/vnd.github+json").header("X-GitHub-Api-Version", "2022-11-28");
            if let Some(tok) = &token {
                rq = rq.bearer_auth(tok);
            }
            let resp = rq.send().await.map_err(|e| e.to_string())?;
            let status = resp.status().as_u16();
            let h = |n: &str| resp.headers().get(n).and_then(|v| v.to_str().ok()).map(str::to_string);
            let (remaining, reset, retry_after) = (h("x-ratelimit-remaining"), h("x-ratelimit-reset"), h("retry-after"));
            let body = String::from_utf8(read_capped(resp, MAX_METADATA_BYTES).await?).map_err(|e| e.to_string())?;
            Ok(RateLimitReply { status, remaining, reset, retry_after, body })
        })
    }

    /// A forced/manual check met a remembered primary cooldown on the official API. Ask the free
    /// `/rate_limit` endpoint for this exact token/anonymous key once per refresh round: only a 200
    /// with more than 2 remaining on the primary core quota clears that key. A still-exhausted quota
    /// renews the primary cooldown; anything the server answers as limited is stored with its own kind
    /// and time; secondary limits (and legacy entries of unknown kind) are never probed away.
    fn probe_primary_cooldown(&self, key: &str, authenticated: bool) -> ProbeOutcome {
        self.mark_probed(key);
        let url = format!("{}/rate_limit", self.api);
        if authenticated && !(self.token.is_some() && self.token_allowed_for(&url)) {
            return ProbeOutcome::Continue;
        }
        let Ok(reply) = self.rate_limit_reply(authenticated) else { return ProbeOutcome::Continue };
        if reply.status == 401 && authenticated {
            self.token_rejected.store(true, Ordering::SeqCst);
            return ProbeOutcome::TokenRejected(format!("{} rejected the GitHub token (HTTP 401: it is invalid or expired); trying anonymously.", short(&self.api)));
        }
        if authenticated && reply.status == 200 {
            self.token_rejected.store(false, Ordering::SeqCst);
        }
        if reply.status == 200 {
            let Some((_limit, remaining, reset_at)) = parse_rate_window(&reply.body) else { return ProbeOutcome::Continue };
            let now = now_secs();
            self.with_rates(|rates| {
                rates.reconcile_available(key, remaining, reset_at, now);
                ((), true)
            });
            return ProbeOutcome::Continue;
        }
        if is_rate_limited(reply.status, reply.remaining.as_deref(), reply.retry_after.as_deref(), &reply.body) {
            let l = limit_until(reply.remaining.as_deref(), reply.reset.as_deref(), reply.retry_after.as_deref(), now_secs());
            self.record_limit_key(key, l);
        }
        ProbeOutcome::Continue
    }

    /// Reconcile the remembered cooldown for one auth mode with a 200 `GET /rate_limit` answer.
    /// Only a primary cooldown may be cleared when the primary quota is healthy again; a secondary
    /// limit and a legacy entry whose kind is unknown are kept, because the core quota does not
    /// reveal whether those are over. An explicit Retry-After wait is preserved until it expires.
    fn reconcile_rate_available(&self, authenticated: bool, remaining: u64, reset_at: u64) {
        let key = self.rate_key_for(&self.api, authenticated);
        let now = now_secs();
        self.with_rates(|rates| {
            rates.reconcile_available(&key, remaining, reset_at, now);
            ((), true)
        });
    }

    /// GET `<official api>/<path>` (path starts with `/`). `force` skips the 24-hour rule but still
    /// sends the stored ETag. The token is sent to `https://api.github.com` only, and the anonymous and
    /// authenticated limits are remembered separately.
    pub fn get_json(&self, path: &str, force: bool) -> Result<Fetched> {
        let cached = self.read_cache(path);
        if let Some(c) = &cached {
            let age = now_secs().saturating_sub(c.fetched_at);
            if !force && age < self.ttl.as_secs() {
                return Ok(Fetched { body: c.body.clone(), origin: FetchOrigin::Cache, via: c.via.clone(), age_secs: age, note: None });
            }
        }
        self.prune_expired_rates();
        let mut notes: Vec<String> = Vec::new();
        let mut not_found = 0usize;
        let mut asked = 0usize;
        let mut bases = self.bases(&self.api);
        // Explicit refresh asks the origin first. Mirrors can be several releases behind.
        if force { bases.rotate_right(1); }
        for base in &bases {
            let url = format!("{base}{path}");
            // The token goes to the official https://api.github.com origin only: never to a mirror, a
            // codeload/github.com address, or an API base that was changed to another host.
            let send_token = self.token.is_some() && self.token_allowed_for(&url);
            let modes: &[bool] = if send_token { &[true, false] } else { &[false] };
            for &authenticated in modes {
                let key = self.rate_key_for(base, authenticated);
                let mut blocked = self.read_rates().active(&key, now_secs());
                if let Some((_, RateLimitKind::Primary)) = blocked {
                    if force && base == &self.api && self.can_probe(&key) {
                        if let ProbeOutcome::TokenRejected(note) = self.probe_primary_cooldown(&key, authenticated) {
                            notes.push(note);
                            continue;
                        }
                        blocked = self.read_rates().active(&key, now_secs());
                    }
                }
                if let Some((until, kind)) = blocked {
                    notes.push(blocked_sentence(base, authenticated, until, kind));
                    continue;
                }
                asked += 1;
                let etag = cached.as_ref().filter(|c| &c.via == base).and_then(|c| c.etag.clone());
                let http = self.http.clone();
                let (url2, etag2) = (url.clone(), etag.clone());
                let token2 = if authenticated { self.token.clone() } else { None };
                let reply = run(async move {
                    let mut rq = http.get(&url2).header("Accept", "application/vnd.github+json").header("X-GitHub-Api-Version", "2022-11-28");
                    if let Some(tok) = &token2 {
                        rq = rq.bearer_auth(tok);
                    }
                    if let Some(t) = &etag2 {
                        rq = rq.header("If-None-Match", t.as_str());
                    }
                    let resp = rq.send().await.map_err(|e| e.to_string())?;
                    let status = resp.status().as_u16();
                    let h = |n: &str| resp.headers().get(n).and_then(|v| v.to_str().ok()).map(str::to_string);
                    let (etag, remaining, reset, retry_after) = (h("etag"), h("x-ratelimit-remaining"), h("x-ratelimit-reset"), h("retry-after"));
                    let body = String::from_utf8(read_capped(resp, MAX_METADATA_BYTES).await?).map_err(|e| e.to_string())?;
                    Ok::<_, String>((status, etag, remaining, reset, retry_after, body))
                });
                let (status, new_etag, remaining, reset, retry_after, body) = match reply {
                    Ok(r) => r,
                    Err(e) => {
                        notes.push(format!("{} did not answer ({e}).", short(base)));
                        break;
                    }
                };
                if status == 401 && authenticated {
                    self.token_rejected.store(true, Ordering::SeqCst);
                    notes.push(format!("{} rejected the GitHub token (HTTP 401: it is invalid or expired); trying anonymously.", short(base)));
                    continue;
                }
                if authenticated && (status == 200 || status == 304) {
                    self.token_rejected.store(false, Ordering::SeqCst);
                }
                if is_rate_limited(status, remaining.as_deref(), retry_after.as_deref(), &body) {
                    let l = limit_until(remaining.as_deref(), reset.as_deref(), retry_after.as_deref(), now_secs());
                    self.record_limit_key(&key, l);
                    notes.push(limit_sentence(base, authenticated, l.until, l.kind));
                    continue;
                }
                match status {
                    200 => {
                        // Running low: remember to leave this source alone until the limit resets.
                        if let (Some(rem), Some(res)) = (remaining.as_deref().and_then(|r| r.parse::<u32>().ok()), reset.as_deref().and_then(|r| r.parse::<u64>().ok())) {
                            if rem <= 2 && base == &self.api {
                                self.record_primary_reset_key(&key, res);
                            }
                        }
                        self.write_cache(&CacheEntry { path: path.to_string(), etag: new_etag, via: base.clone(), fetched_at: now_secs(), body: body.clone() });
                        return Ok(Fetched { body, origin: FetchOrigin::Network, via: base.clone(), age_secs: 0, note: join_notes(&notes) });
                    }
                    304 => {
                        if let Some(c) = cached.as_ref().filter(|c| &c.via == base && c.etag.is_some()) {
                            let mut e = CacheEntry { path: c.path.clone(), etag: c.etag.clone(), via: c.via.clone(), fetched_at: now_secs(), body: c.body.clone() };
                            if let Some(t) = new_etag {
                                e.etag = Some(t);
                            }
                            self.write_cache(&e);
                            return Ok(Fetched { body: e.body, origin: FetchOrigin::NotModified, via: base.clone(), age_secs: 0, note: join_notes(&notes) });
                        }
                        notes.push(format!("{} answered `not modified` without a cached answer.", short(base)));
                        break;
                    }
                    404 => {
                        not_found += 1;
                        notes.push(format!("{} does not know {path}.", short(base)));
                        break;
                    }
                    other => {
                        notes.push(format!("{} answered HTTP {other}.", short(base)));
                        break;
                    }
                }
            }
        }
        if let Some(c) = cached {
            return Ok(Fetched {
                age_secs: now_secs().saturating_sub(c.fetched_at),
                body: c.body,
                origin: FetchOrigin::StaleCache,
                via: c.via,
                note: Some(format!("GitHub could not be reached, so an older saved answer is shown. {}", notes.join(" "))),
            });
        }
        if asked > 0 && not_found == asked {
            return Err(Error::Download { url: format!("{}{path}", self.api), reason: "GitHub has no such release".into() });
        }
        Err(Error::Download { url: format!("{}{path}", self.api), reason: format!("GitHub could not be reached and nothing is saved from an earlier check. {}", notes.join(" ")) })
    }

    /// The tag in the redirect of `<web>/<repo>/releases/latest`, without using the API at all.
    /// A single tiny request; used when the API is over its limit.
    pub fn latest_tag_by_redirect(&self, repo: &str) -> Result<String> {
        let url = format!("{}/{repo}/releases/latest", self.web);
        let http = crate::download::http_client_builder()
            .user_agent(concat!("plinth/", env!("CARGO_PKG_VERSION")))
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|e| Error::Download { url: url.clone(), reason: e.to_string() })?;
        let u = url.clone();
        let loc = run(async move {
            let r = http.head(&u).send().await.map_err(|e| e.to_string())?;
            Ok::<_, String>(r.headers().get("location").and_then(|v| v.to_str().ok()).map(str::to_string))
        })
        .map_err(|reason| Error::Download { url: url.clone(), reason })?;
        loc.and_then(|l| l.rsplit('/').next().map(str::to_string))
            .filter(|t| !t.is_empty())
            .ok_or_else(|| Error::Download { url, reason: "GitHub did not say which release is the latest".into() })
    }

    /// One request to the official API only (no mirror, no cache, no ETag), with the user's token
    /// when there is one and its origin is allowed. A 401 falls back to an anonymous request.
    /// `None` when it does not answer 200 (rate limit, offline). This is where the checksum of a
    /// download comes from when the pinned data has none: a mirror can serve the bytes but must not
    /// be the only voice for their checksum.
    pub fn official_get(&self, path: &str) -> Option<String> {
        let url = format!("{}{path}", self.api);
        let send_token = self.token.is_some() && self.token_allowed_for(&url);
        let modes: &[bool] = if send_token { &[true, false] } else { &[false] };
        for &authenticated in modes {
            let key = self.rate_key_for(&self.api, authenticated);
            if self.read_rates().active(&key, now_secs()).is_some() {
                continue;
            }
            let (http, url2) = (self.http.clone(), url.clone());
            let token = if authenticated { self.token.clone() } else { None };
            let reply = run(async move {
                let mut rq = http.get(&url2).header("Accept", "application/vnd.github+json").header("X-GitHub-Api-Version", "2022-11-28");
                if let Some(t) = &token {
                    rq = rq.bearer_auth(t);
                }
                let r = rq.send().await.ok()?;
                let status = r.status().as_u16();
                let h = |n: &str| r.headers().get(n).and_then(|v| v.to_str().ok()).map(str::to_string);
                let (remaining, reset, retry_after) = (h("x-ratelimit-remaining"), h("x-ratelimit-reset"), h("retry-after"));
                let body = String::from_utf8(read_capped(r, MAX_METADATA_BYTES).await.ok()?).ok()?;
                Some((status, remaining, reset, retry_after, body))
            });
            let Some((status, remaining, reset, retry_after, body)) = reply else { return None };
            if status == 401 && authenticated {
                self.token_rejected.store(true, Ordering::SeqCst);
                continue;
            }
            if authenticated && status == 200 {
                self.token_rejected.store(false, Ordering::SeqCst);
            }
            if status == 200 {
                return Some(body);
            }
            if is_rate_limited(status, remaining.as_deref(), retry_after.as_deref(), &body) {
                let l = limit_until(remaining.as_deref(), reset.as_deref(), retry_after.as_deref(), now_secs());
                self.record_limit_key(&key, l);
                continue;
            }
            return None;
        }
        None
    }

    /// Ask `GET /rate_limit` with the active token (or anonymously when there is none). A token rejected
    /// with 401 is reported and the answer is taken from an anonymous retry; the token value never
    /// appears in the answer or an error.
    pub fn rate_limit(&self) -> Result<RateLimitInfo> {
        let url = format!("{}/rate_limit", self.api);
        let send_token = self.token.is_some() && self.token_allowed_for(&url);
        let modes: &[bool] = if send_token { &[true, false] } else { &[false] };
        let mut token_invalid = false;
        let mut anonymous_fallback = false;
        for &authenticated in modes {
            let (status, remaining, reset, retry_after, body) = match self.rate_limit_reply(authenticated) {
                Ok(r) => (r.status, r.remaining, r.reset, r.retry_after, r.body),
                Err(reason) => return Err(Error::Download { url: format!("{}/rate_limit", self.api), reason }),
            };
            if status == 401 && authenticated {
                self.token_rejected.store(true, Ordering::SeqCst);
                token_invalid = true;
                anonymous_fallback = true;
                continue;
            }
            if authenticated && status == 200 {
                self.token_rejected.store(false, Ordering::SeqCst);
            }
            if status == 200 {
                let (limit, remaining, reset_at) = parse_rate_window(&body).ok_or_else(|| Error::Download {
                    url: format!("{}/rate_limit", self.api),
                    reason: "GitHub's rate limit answer could not be read".into(),
                })?;
                // Keep the remembered state in step with what the server just reported: prune expired rows,
                // clear a stale primary cooldown, never infer that a secondary cooldown is over.
                self.reconcile_rate_available(authenticated, remaining, reset_at);
                return Ok(RateLimitInfo { status, token_invalid, anonymous_fallback, limit: Some(limit), remaining: Some(remaining), reset_at: Some(reset_at) });
            }
            if is_rate_limited(status, remaining.as_deref(), retry_after.as_deref(), &body) {
                let parsed = parse_rate_window(&body);
                let mut l = limit_until(remaining.as_deref(), reset.as_deref(), retry_after.as_deref(), now_secs());
                if reset.is_none() && retry_after.is_none() {
                    if let Some((_, _, s)) = parsed {
                        l.until = s;
                    }
                }
                let remaining_at = remaining.as_deref().and_then(|r| r.parse::<u64>().ok()).or(Some(0));
                let key = self.rate_key_for(&self.api, authenticated);
                self.record_limit_key(&key, l);
                return Ok(RateLimitInfo {
                    status,
                    token_invalid,
                    anonymous_fallback,
                    limit: parsed.map(|(l, _, _)| l),
                    remaining: remaining_at,
                    reset_at: Some(l.until),
                });
            }
            return Err(Error::Download { url: format!("{}/rate_limit", self.api), reason: format!("GitHub answered HTTP {status}") });
        }
        Err(Error::Download { url: format!("{}/rate_limit", self.api), reason: "the rate limit check did not answer".into() })
    }

    // GitHub generates source archives on request. Never send the API token to codeload.
    pub(super) fn source_zip(&self, url: String) -> Option<Vec<u8>> {
        let http = self.http.clone();
        run(async move {
            let mut r = http.get(url).send().await.ok()?.error_for_status().ok()?;
            let mut bytes = Vec::new();
            while let Some(chunk) = r.chunk().await.ok()? {
                if bytes.len() + chunk.len() > 64 << 20 { return None; }
                bytes.extend_from_slice(&chunk);
            }
            Some(bytes)
        })
    }

    /// Bytes `start..=end` of a file, with one range request to the official address. Only a `206` answer is read: a server
    /// that ignores the range (and would send the whole file) is refused, so this never downloads an archive by accident.
    pub fn range(&self, official_url: &str, start: u64, end: u64) -> Result<Vec<u8>> {
        let (http, url) = (self.http.clone(), official_url.to_string());
        let want = end
            .checked_sub(start)
            .and_then(|n| n.checked_add(1))
            .filter(|n| *n <= MAX_RANGE_BYTES)
            .ok_or_else(|| Error::Download { url: official_url.to_string(), reason: format!("invalid or oversized range {start}-{end}") })?;
        run(async move {
            let r = http.get(&url).header("Range", format!("bytes={start}-{end}")).send().await.map_err(|e| e.to_string())?;
            if r.status().as_u16() != 206 {
                return Err(format!("HTTP {} (no partial answer)", r.status().as_u16()));
            }
            let b = read_capped(r, want as usize).await?;
            if b.len() as u64 != want {
                return Err(format!("{} bytes came back for a request of {want}", b.len()));
            }
            Ok(b)
        })
        .map_err(|reason| Error::Download { url: official_url.to_string(), reason })
    }

    /// Fetch one exact address so metadata and its signature stay on the same origin.
    pub(crate) fn get_text_exact(&self, url: &str) -> std::result::Result<String, String> {
        let http = self.http.clone();
        let url = url.to_owned();
        run(async move {
            let response = http.get(url).send().await.map_err(|e| e.to_string())?;
            if !response.status().is_success() { return Err(format!("HTTP {}", response.status().as_u16())); }
            let body = read_capped(response, MAX_METADATA_BYTES).await?;
            String::from_utf8(body).map_err(|e| e.to_string())
        })
    }

    /// Fetch one exact address as raw bytes, without any text decoding. Used where a signature or
    /// metadata digest covers the exact bytes served (the Strata publisher feed).
    pub(crate) fn get_bytes_exact(&self, url: &str) -> std::result::Result<Vec<u8>, String> {
        let http = self.http.clone();
        let url = url.to_owned();
        run(async move {
            let response = http.get(url).send().await.map_err(|e| e.to_string())?;
            if !response.status().is_success() { return Err(format!("HTTP {}", response.status().as_u16())); }
            read_capped(response, MAX_METADATA_BYTES).await
        })
    }

    pub fn get_text(&self, official_url: &str) -> Result<String> {
        let mut last = String::from("no address answered");
        for u in self.download_urls(official_url) {
            match self.get_text_exact(&u) {
                Ok(t) => return Ok(t),
                Err(e) => last = format!("{}: {e}", short(&u)),
            }
        }
        Err(Error::Download { url: official_url.to_string(), reason: last })
    }

    /// Size in bytes of a downloadable file, from a one-byte request (never downloads the file).
    /// `None` when no address could tell.
    pub fn file_size(&self, official_url: &str) -> Option<u64> {
        let cfg = plinth_runtime::download::remote::HttpConfig { connect_timeout: Duration::from_secs(10), ..Default::default() };
        for u in self.download_urls(official_url) {
            let cfg = cfg.clone();
            let size = run(async move { plinth_runtime::download::remote::head_url(&cfg, &u).await.ok().and_then(|h| h.size) });
            if size.is_some() {
                return size;
            }
        }
        None
    }
}

/// A short fingerprint of a token for its quota entry in `rate-limits.json`: SHA-256 over a fixed
/// domain label and the token, truncated to 16 hex characters. A replaced token gets a fresh quota
/// entry, while the raw token is never written to the cache.
fn token_fingerprint(token: &str) -> String {
    let mut h = Sha256::new();
    h.update(b"plinth-github-token-rate-v1\0");
    h.update(token.as_bytes());
    hex::encode(h.finalize())[..16].to_string()
}

/// The key for the anonymous quota of one source.
fn anonymous_rate_key(base: &str) -> String {
    format!("{base}|anonymous")
}

/// The key for one token's quota on one source: no token value, only its short fingerprint.
fn token_rate_key(base: &str, token: &str) -> String {
    format!("{base}|token:{}", token_fingerprint(token))
}

fn iso_utc(secs: u64) -> String {
    crate::library::utc_iso(UNIX_EPOCH + Duration::from_secs(secs))
}

/// The headers of one `/rate_limit` answer (no token value).
struct RateLimitReply {
    status: u16,
    remaining: Option<String>,
    reset: Option<String>,
    retry_after: Option<String>,
    body: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LimitedUntil {
    until: u64,
    kind: RateLimitKind,
    /// The server's explicit `Retry-After` deadline, kept separately so it is never shortened by a
    /// later primary quota reset or a `/rate_limit` probe showing primary quota is back.
    retry_at: Option<u64>,
}

enum ProbeOutcome {
    Continue,
    TokenRejected(String),
}

/// The shared "is this answer a rate limit?" rule for `get_json`, `official_get` and `/rate_limit`.
fn is_rate_limited(status: u16, remaining: Option<&str>, retry_after: Option<&str>, body: &str) -> bool {
    status == 429
        || (status == 403 && (remaining == Some("0") || retry_after.is_some() || body.to_ascii_lowercase().contains("rate limit")))
}

/// When a rate-limit answer says to wait, and which kind of limit it was. A secondary limit (primary
/// quota not exhausted) keeps the server's explicit `Retry-After` even when the primary window reset
/// is much later. A primary limit keeps its window reset (a longer explicit Retry-After still wins).
fn limit_until(remaining: Option<&str>, reset: Option<&str>, retry_after: Option<&str>, now: u64) -> LimitedUntil {
    let remaining = remaining.and_then(|v| v.trim().parse::<u64>().ok());
    let reset_at = reset.and_then(|v| v.trim().parse::<u64>().ok()).filter(|t| *t > 0);
    let retry_at = retry_after.and_then(|v| v.trim().parse::<u64>().ok()).map(|s| now.saturating_add(s));
    match remaining {
        Some(0) => {
            let until = match (reset_at, retry_at) {
                (Some(r), Some(t)) => r.max(t),
                (Some(r), None) => r,
                (None, Some(t)) => t,
                (None, None) => now.saturating_add(3600),
            };
            LimitedUntil { until, kind: RateLimitKind::Primary, retry_at }
        }
        Some(_) => LimitedUntil {
            until: retry_at.or(reset_at).unwrap_or_else(|| now.saturating_add(3600)),
            kind: RateLimitKind::Secondary,
            retry_at,
        },
        None => match (retry_at, reset_at) {
            (Some(t), _) => LimitedUntil { until: t, kind: RateLimitKind::Secondary, retry_at: Some(t) },
            (None, Some(r)) => LimitedUntil { until: r, kind: RateLimitKind::Primary, retry_at: None },
            (None, None) => LimitedUntil { until: now.saturating_add(3600), kind: RateLimitKind::Secondary, retry_at: None },
        },
    }
}

fn wait_extra(authenticated: bool, kind: RateLimitKind) -> &'static str {
    match (authenticated, kind == RateLimitKind::Secondary) {
        (true, true) => " Wait, or replace the token in Settings -> Network.",
        (true, false) => " Replace or remove the token in Settings -> Network, or wait for the reset.",
        (false, true) => " Wait, or add a GitHub token in Settings -> Network to raise the primary limit.",
        (false, false) => " Add a GitHub token in Settings -> Network to raise the limit.",
    }
}

fn limit_sentence(base: &str, authenticated: bool, until: u64, kind: RateLimitKind) -> String {
    let minutes = until.saturating_sub(now_secs()) / 60 + 1;
    let how = if authenticated { "with the token" } else { "anonymously" };
    let extra = wait_extra(authenticated, kind);
    if kind == RateLimitKind::Secondary {
        format!(
            "{} asked Plinth to wait {how} (secondary limit); retry after {} (UTC), about {minutes} min from now.{extra}",
            short(base),
            iso_utc(until)
        )
    } else {
        format!(
            "{} is over its request limit {how}; the limit resets at {} (UTC), about {minutes} min from now.{extra}",
            short(base),
            iso_utc(until)
        )
    }
}

fn blocked_sentence(base: &str, authenticated: bool, until: u64, kind: RateLimitKind) -> String {
    let how = if authenticated { "with the token" } else { "anonymously" };
    if kind == RateLimitKind::Secondary {
        format!("{} asked Plinth to wait ({how}); retry after {} (UTC) and was skipped.", short(base), iso_utc(until))
    } else {
        format!("{} is over its request limit ({how}); it resets at {} (UTC) and was skipped.", short(base), iso_utc(until))
    }
}

/// The core window of GitHub's `/rate_limit` answer: `resources.core`, falling back to `rate`.
fn parse_rate_window(body: &str) -> Option<(u64, u64, u64)> {
    let v: serde_json::Value = serde_json::from_str(body).ok()?;
    let w = v.get("resources").and_then(|r| r.get("core")).or_else(|| v.get("rate"))?;
    Some((w.get("limit")?.as_u64()?, w.get("remaining")?.as_u64()?, w.get("reset")?.as_u64()?))
}

/// What is wrong with a proxy address, without repeating it (the error of the HTTP library may carry the address).
fn proxy_error_kind(e: &reqwest::Error) -> &'static str {
    if e.is_builder() { "it cannot be used as a proxy" } else { "it was refused" }
}

fn short(base: &str) -> String {
    base.trim_start_matches("https://").trim_start_matches("http://").split("/https://").next().unwrap_or(base).to_string()
}

fn join_notes(n: &[String]) -> Option<String> {
    (!n.is_empty()).then(|| n.join(" "))
}

/// GitHub's JSON for one release. Only the fields Plinth reads.
#[derive(Debug, Clone, Deserialize)]
pub struct GhRelease {
    pub tag_name: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub html_url: String,
    #[serde(default)]
    pub published_at: Option<String>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub assets: Vec<GhAsset>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GhAsset {
    pub name: String,
    #[serde(default)]
    pub size: u64,
    /// `sha256:<hex>` as GitHub publishes it for every release file.
    #[serde(default)]
    pub digest: Option<String>,
    #[serde(default)]
    pub browser_download_url: String,
}

impl GhAsset {
    /// The published SHA-256 (lower-case hex), if there is a valid one.
    pub fn sha256(&self) -> Option<String> {
        let d = self.digest.as_deref()?.strip_prefix("sha256:")?.to_ascii_lowercase();
        plinth_core::hash::is_valid_sha256(&d).then_some(d)
    }
}

pub fn parse_release(body: &str, what: &str) -> Result<GhRelease> {
    serde_json::from_str(body).map_err(|e| Error::Download { url: what.to_string(), reason: format!("GitHub's answer for the release could not be read: {e}") })
}

impl GithubClient {
    pub fn release_latest(&self, repo: &str, force: bool) -> Result<(GhRelease, Fetched)> {
        let f = self.get_json(&format!("/repos/{repo}/releases/latest"), force)?;
        Ok((parse_release(&f.body, repo)?, f))
    }

    pub fn release_by_tag(&self, repo: &str, tag: &str, force: bool) -> Result<(GhRelease, Fetched)> {
        let f = self.get_json(&format!("/repos/{repo}/releases/tags/{tag}"), force)?;
        Ok((parse_release(&f.body, repo)?, f))
    }

    /// Lists one page of a repository's releases as GitHub returns them (newest first), up to `per_page` (GitHub's
    /// maximum is 100). Used as a bounded recent-release window when the latest release lacks this PC's backend
    /// package; it is not paginated and callers must not describe a miss here as every release the repository ever
    /// published.
    pub fn releases(&self, repo: &str, per_page: u32, force: bool) -> Result<(Vec<GhRelease>, Fetched)> {
        let path = format!("/repos/{repo}/releases?per_page={per_page}");
        let f = self.get_json(&path, force)?;
        let list = serde_json::from_str::<Vec<GhRelease>>(&f.body).map_err(|e| Error::Download {
            url: format!("{}{path}", self.api),
            reason: format!("GitHub's answer for the release list could not be read: {e}"),
        })?;
        Ok((list, f))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bad_proxy_address_is_not_repeated_in_the_error() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        for bad in ["http://user:hunter2@proxy.example:8080/x?token=abc d", "user:hunter2@not a url"] {
            if let Err(e) = GithubClient::new(&lib, &[], Some(bad)) {
                let m = e.to_string();
                assert!(!m.contains("hunter2") && !m.contains("token=abc"), "{m}");
            }
        }
    }
    #[test]
    fn digest_parsing() {
        let a = GhAsset { name: "x".into(), size: 1, digest: Some(format!("sha256:{}", "AB".repeat(32))), browser_download_url: String::new() };
        assert_eq!(a.sha256().unwrap(), "ab".repeat(32));
        let b = GhAsset { digest: Some("sha256:zz".into()), ..a.clone() };
        assert!(b.sha256().is_none());
        let c = GhAsset { digest: None, ..a };
        assert!(c.sha256().is_none());
    }

    #[test]
    fn base_order_and_download_urls() {
        let t = tempfile::tempdir().unwrap();
        let g = GithubClient::new(&Library::new(t.path()), &["https://m1.example/".into(), "https://m2.example".into()], None).unwrap();
        assert_eq!(g.bases("https://api.github.com"), vec!["https://m1.example/https://api.github.com", "https://m2.example/https://api.github.com", "https://api.github.com"]);
        let u = g.download_urls("https://github.com/o/r/releases/download/b1/a.zip");
        assert_eq!(u.len(), 3);
        assert_eq!(u[2], "https://github.com/o/r/releases/download/b1/a.zip");
        // a source zip and an NVIDIA archive take the mirrors too: a mainland network reaches neither host directly
        let c = g.download_urls("https://codeload.github.com/o/r/zip/abc");
        assert_eq!(c.len(), 3, "{c:?}");
        assert!(c[0].starts_with("https://m1.example/https://codeload.github.com/"));
        let n = g.download_urls("https://developer.download.nvidia.com/compute/cuda/redist/x.zip");
        assert_eq!(n.len(), 3, "{n:?}");
        // another host (a model file) is fetched from itself
        assert_eq!(g.download_urls("https://huggingface.co/a/b/x.gguf").len(), 1);
        assert_eq!(short("https://gh-proxy.com/https://api.github.com"), "gh-proxy.com");
    }

    // ---- the GitHub token: transport, quota separation and 401 fallback against local fake servers ----

    #[derive(Debug, Clone)]
    struct Seen {
        path: String,
        auth: Option<String>,
    }

    struct Reply {
        status: u16,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    }

    impl Reply {
        fn json(status: u16, body: &str) -> Self {
            Reply { status, headers: vec![("content-type".into(), "application/json".into())], body: body.as_bytes().to_vec() }
        }
    }

    /// A tiny local HTTP server that records the authorization header of every request and answers with `handler`.
    fn serve(handler: impl Fn(&Seen) -> Reply + Send + Sync + 'static) -> (String, Arc<std::sync::Mutex<Vec<Seen>>>) {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let seen: Arc<std::sync::Mutex<Vec<Seen>>> = Default::default();
        let seen2 = seen.clone();
        let handler: Arc<dyn Fn(&Seen) -> Reply + Send + Sync> = Arc::new(handler);
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { return };
                let (seen, handler) = (seen2.clone(), handler.clone());
                std::thread::spawn(move || {
                    let mut r = BufReader::new(s.try_clone().unwrap());
                    let mut first = String::new();
                    if r.read_line(&mut first).unwrap_or(0) == 0 {
                        return;
                    }
                    let mut auth = None;
                    loop {
                        let mut h = String::new();
                        if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                            break;
                        }
                        if h.to_ascii_lowercase().starts_with("authorization:") {
                            auth = Some(h.split_once(':').unwrap().1.trim().to_string());
                        }
                    }
                    let path = first.split_whitespace().nth(1).unwrap_or("/").to_string();
                    let req = Seen { path, auth };
                    seen.lock().unwrap().push(req.clone());
                    let reply = handler(&req);
                    let reason = match reply.status {
                        200 => "OK",
                        206 => "Partial Content",
                        302 => "Found",
                        401 => "Unauthorized",
                        403 => "Forbidden",
                        404 => "Not Found",
                        429 => "Too Many Requests",
                        _ => "Reply",
                    };
                    let mut head = format!("HTTP/1.1 {} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n", reply.status, reply.body.len());
                    for (k, v) in &reply.headers {
                        head.push_str(&format!("{k}: {v}\r\n"));
                    }
                    head.push_str("\r\n");
                    let _ = s.write_all(head.as_bytes());
                    let _ = s.write_all(&reply.body);
                });
            }
        });
        (format!("http://{addr}"), seen)
    }

    const FAKE_TOKEN: &str = "github_pat_FAKE_unit_token_0123456789";
    const RELEASE_JSON: &str = r#"{"tag_name":"v1.0.0","html_url":"https://github.com/o/r/releases/tag/v1.0.0","assets":[]}"#;

    fn release_reply() -> Reply {
        Reply::json(200, RELEASE_JSON)
    }

    fn rate_reply(remaining: u64, reset: u64) -> Reply {
        Reply::json(200, &format!(r#"{{"resources":{{"core":{{"limit":60,"remaining":{remaining},"reset":{reset}}}}},"rate":{{"limit":60,"remaining":{remaining},"reset":{reset}}}}}"#))
    }

    fn test_client(lib: &Library, base: &str, token: Option<&str>, allow_test_origin: bool) -> GithubClient {
        let c = GithubClient::new(lib, &[], None).unwrap().with_bases(base, base).with_token(token.map(str::to_string));
        if allow_test_origin { c.trust_origin_for_tests(base) } else { c }
    }

    /// A server that answers once with a body and then closes, optionally without Content-Length.
    fn serve_body(body: Vec<u8>, with_length: bool) -> String {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        std::thread::spawn(move || {
            let Ok((mut s, _)) = l.accept() else { return };
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut line = String::new();
            let _ = r.read_line(&mut line);
            loop {
                let mut h = String::new();
                if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" { break; }
            }
            let head = if with_length {
                format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len())
            } else {
                "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".to_string()
            };
            let _ = s.write_all(head.as_bytes());
            let _ = s.write_all(&body);
        });
        format!("http://{addr}")
    }

    #[test]
    fn oversized_metadata_answers_are_refused_instead_of_buffered_whole() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        // get_json: a valid release answer padded past the cap.
        let huge_release = format!(r#"{{"tag_name":"v1.0.0","html_url":"https://github.com/o/r/releases/tag/v1.0.0","assets":[],"pad":"{}"}}"#, "x".repeat(MAX_METADATA_BYTES));
        let (base, _) = serve({
            let huge_release = huge_release.clone();
            move |_| Reply::json(200, &huge_release)
        });
        let c = test_client(&lib, &base, None, false);
        let err = c.get_json("/repos/o/r/releases/latest", true).unwrap_err();
        assert!(format!("{err:?}").contains("larger than") || err.to_string().contains("larger than"), "{err:?}");
        // official_get: the same oversized body is refused, not read whole and parsed.
        assert!(c.official_get("/repos/o/r/releases/tags/v1.0.0").is_none());

        // get_text_exact: over the cap, including without a Content-Length (streamed / closed socket).
        let huge = vec![b'a'; MAX_METADATA_BYTES + 1];
        for with_length in [true, false] {
            let base = serve_body(huge.clone(), with_length);
            let c = test_client(&lib, &base, None, false);
            let err = c.get_text_exact(&format!("{base}/engine-manifest.json")).unwrap_err();
            assert!(err.contains("larger than"), "{err}");
        }

        // range: a 206 with more bytes than asked for is refused without reading the whole body.
        let (bytes_base, _) = serve(|_| Reply { status: 206, headers: vec![], body: vec![b'z'; 1024] });
        let c = GithubClient::new(&lib, &[], None).unwrap().with_bases(&bytes_base, &bytes_base);
        let err = c.range(&format!("{bytes_base}/codeload.zip"), 0, 9).unwrap_err();
        assert!(err.to_string().contains("larger than"), "{err}");
    }

    #[test]
    fn the_token_goes_only_to_the_official_origin_and_not_when_the_api_base_changes() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let (base, seen) = serve(|req| if req.path == "/rate_limit" { rate_reply(4321, 4102444800) } else { release_reply() });
        // A test origin explicitly trusted for the token does receive it (how the fake GitHub stands in for api.github.com).
        let c = test_client(&lib, &base, Some(FAKE_TOKEN), true);
        let f = c.get_json("/repos/o/r/releases/latest", true).unwrap();
        assert_eq!(f.via, base);
        assert_eq!(c.official_get("/repos/o/r/releases/latest").as_deref(), Some(RELEASE_JSON));
        let r = c.rate_limit().unwrap();
        assert_eq!((r.status, r.limit, r.remaining, r.reset_at, r.token_invalid), (200, Some(60), Some(4321), Some(4102444800), false));
        let s = seen.lock().unwrap();
        assert!(!s.is_empty());
        assert!(s.iter().all(|x| x.auth.as_deref() == Some(&format!("Bearer {FAKE_TOKEN}"))), "{s:?}");
        assert!(!format!("{r:?} {r:?}").contains(FAKE_TOKEN));
        drop(s);

        // The API base changed to another host and no origin was trusted: nothing is sent there, even with a token.
        let t2 = tempfile::tempdir().unwrap();
        let lib2 = Library::new(t2.path().join("lib"));
        let (changed, changed_seen) = serve(|req| if req.path == "/rate_limit" { rate_reply(59, 4102444800) } else { release_reply() });
        let c2 = test_client(&lib2, &changed, Some(FAKE_TOKEN), false);
        c2.get_json("/repos/o/r/releases/latest", true).unwrap();
        assert!(c2.official_get("/repos/o/r/releases/latest").is_some());
        let r2 = c2.rate_limit().unwrap();
        assert_eq!(r2.remaining, Some(59));
        let s2 = changed_seen.lock().unwrap();
        assert!(s2.len() >= 3, "{s2:?}");
        assert!(s2.iter().all(|x| x.auth.is_none()), "a token reached a changed API host: {s2:?}");
    }

    #[test]
    fn a_mirror_download_addresses_and_a_cross_host_redirect_never_receive_the_token() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        // The official fake (trusted for this test) and a mirror fake: the mirror gets no token.
        let (official, official_seen) = serve(|_| release_reply());
        let (mirror, mirror_seen) = serve(|_| release_reply());
        let c = GithubClient::new(&lib, &[mirror.clone()], None).unwrap().with_bases(&official, &official).with_token(Some(FAKE_TOKEN.into())).trust_origin_for_tests(&official);
        c.get_json("/repos/o/r/releases/latest", true).unwrap();
        assert!(mirror_seen.lock().unwrap().iter().all(|x| x.auth.is_none()), "a mirror saw the token");
        assert!(official_seen.lock().unwrap().iter().all(|x| x.auth.is_some()), "the official fake did not see the token");

        // codeload, github.com download URLs and a range request carry no Authorization header.
        let (files, files_seen) = serve(|req| {
            if req.path.starts_with("/codeload") {
                Reply { status: 206, headers: vec![], body: b"0123456789".to_vec() }
            } else {
                Reply::json(200, "archive-bytes")
            }
        });
        let c2 = GithubClient::new(&lib, &[], None).unwrap().with_bases(&files, &files).with_token(Some(FAKE_TOKEN.into())).trust_origin_for_tests(&files);
        let _ = c2.range(&format!("{files}/codeload/zip"), 0, 9).unwrap();
        assert_eq!(c2.get_text_exact(&format!("{files}/github.com/release.zip")).unwrap(), "archive-bytes");
        assert_eq!(c2.get_text(&format!("{files}/github.com/release.zip")).unwrap(), "archive-bytes");
        let _ = c2.source_zip(format!("{files}/codeload/zip"));
        assert!(files_seen.lock().unwrap().len() >= 4);
        assert!(files_seen.lock().unwrap().iter().all(|x| x.auth.is_none()), "a download address saw the token");

        // A redirect from the trusted API origin to another host drops the Authorization header.
        let (target, target_seen) = serve(|_| release_reply());
        let redirect_to = target.clone();
        let (origin, origin_seen) = serve(move |req| {
            if req.path == "/repos/o/r/releases/latest" {
                Reply { status: 302, headers: vec![("location".into(), format!("{redirect_to}/elsewhere"))], body: vec![] }
            } else {
                release_reply()
            }
        });
        let c3 = test_client(&lib, &origin, Some(FAKE_TOKEN), true);
        let f = c3.get_json("/repos/o/r/releases/latest", true).unwrap();
        assert_eq!(f.via, origin);
        assert!(origin_seen.lock().unwrap().iter().all(|x| x.auth.as_deref() == Some(&format!("Bearer {FAKE_TOKEN}"))), "the trusted origin did not see the token");
        assert!(target_seen.lock().unwrap().iter().any(|x| x.path == "/elsewhere"));
        assert!(target_seen.lock().unwrap().iter().all(|x| x.auth.is_none()), "a cross-host redirect carried the token");
    }

    #[test]
    fn anonymous_and_token_limits_are_remembered_separately_so_a_token_works_at_once() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let reset = now_secs() + 3600;
        let anon_limited = Arc::new(AtomicBool::new(true));
        let token_limited = Arc::new(AtomicBool::new(false));
        let (a, t2) = (anon_limited.clone(), token_limited.clone());
        let (base, seen) = serve(move |req| {
            let auth = req.auth.is_some();
            let limited = if auth { t2.load(Ordering::SeqCst) } else { a.load(Ordering::SeqCst) };
            if limited {
                Reply { status: 403, headers: vec![("x-ratelimit-remaining".into(), "0".into()), ("x-ratelimit-reset".into(), reset.to_string())], body: br#"{"message":"API rate limit exceeded"}"#.to_vec() }
            } else {
                release_reply()
            }
        });
        // Anonymous is used up: the request is refused and remembered under the anonymous key.
        let anon = test_client(&lib, &base, None, false);
        let err = anon.get_json("/repos/o/r/releases/latest", true).unwrap_err().to_string();
        assert!(err.contains("request limit") && err.contains("resets at"), "{err}");
        let hits = seen.lock().unwrap().len();
        // Adding a token now must work immediately, not be skipped because the anonymous quota is blocked.
        let with_token = test_client(&lib, &base, Some(FAKE_TOKEN), true);
        let f = with_token.get_json("/repos/o/r/releases/latest", true).unwrap();
        assert_eq!(f.origin, FetchOrigin::Network);
        assert_eq!(seen.lock().unwrap().len(), hits + 1, "the token was not skipped by the anonymous block");
        assert_eq!(seen.lock().unwrap().last().unwrap().auth.as_deref(), Some(format!("Bearer {FAKE_TOKEN}").as_str()));
        let rates: RateFile = serde_json::from_slice(&std::fs::read(with_token.rate_file()).unwrap()).unwrap();
        assert!(rates.blocked_until.contains_key(&anonymous_rate_key(&base)), "the anonymous quota stayed remembered");
        assert!(!rates.blocked_until.contains_key(&token_rate_key(&base, FAKE_TOKEN)), "the token quota is separate");
        assert!(rates.blocked_until.keys().all(|k| !k.contains(FAKE_TOKEN)), "no token value in the rate file");
        // The anonymous key still blocks an anonymous retry until reset; the saved answer is used instead.
        let hits = seen.lock().unwrap().len();
        let again = test_client(&lib, &base, None, false);
        let stale = again.get_json("/repos/o/r/releases/latest", true).unwrap();
        assert_eq!(stale.origin, FetchOrigin::StaleCache);
        assert!(stale.note.as_deref().unwrap_or("").contains("request limit"), "{:?}", stale.note);
        let after = seen.lock().unwrap();
        assert!(after[hits..].iter().all(|x| x.path == "/rate_limit"), "only the free probe may ask while the anonymous quota is blocked: {:?}", &after[hits..]);
        drop(after);

        // The other direction: a limited token falls back to the anonymous quota, and only the token key is blocked.
        let t3 = tempfile::tempdir().unwrap();
        let lib3 = Library::new(t3.path().join("lib"));
        token_limited.store(true, Ordering::SeqCst);
        anon_limited.store(false, Ordering::SeqCst);
        let with_limited_token = test_client(&lib3, &base, Some(FAKE_TOKEN), true);
        let f = with_limited_token.get_json("/repos/o/r/releases/latest", true).unwrap();
        assert_eq!(f.origin, FetchOrigin::Network);
        assert!(f.note.as_deref().unwrap_or("").contains("over its request limit"), "{:?}", f.note);
        assert!(f.note.as_deref().unwrap_or("").contains("Settings -> Network"));
        let n = with_limited_token.rate_limit_notice().unwrap();
        assert_eq!(n.reset_at, reset);
        assert!(n.authenticated);
        let rates: RateFile = serde_json::from_slice(&std::fs::read(with_limited_token.rate_file()).unwrap()).unwrap();
        assert!(rates.blocked_until.contains_key(&token_rate_key(&base, FAKE_TOKEN)));
        assert!(!rates.blocked_until.contains_key(&anonymous_rate_key(&base)), "the anonymous quota succeeded and is not blocked");
    }

    #[test]
    fn replacing_the_token_is_not_blocked_by_the_old_tokens_quota() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let reset = now_secs() + 3600;
        let token_a = "github_pat_FAKE_old_account_111111111111";
        let token_b = "github_pat_FAKE_new_account_222222222222";
        // Account A's token and the anonymous quota are over the limit; account B's token has quota.
        let (base, seen) = serve(move |req| {
            let auth = req.auth.as_deref();
            if auth == Some("Bearer github_pat_FAKE_new_account_222222222222") {
                release_reply()
            } else {
                Reply { status: 403, headers: vec![("x-ratelimit-remaining".into(), "0".into()), ("x-ratelimit-reset".into(), reset.to_string())], body: br#"{"message":"API rate limit exceeded"}"#.to_vec() }
            }
        });
        // Token A and anonymous are both remembered as blocked.
        let a = test_client(&lib, &base, Some(token_a), true);
        assert!(a.get_json("/repos/o/r/releases/latest", true).is_err());
        assert!(a.get_json("/repos/o/r/releases/latest", true).is_err());
        let rates: RateFile = serde_json::from_slice(&std::fs::read(a.rate_file()).unwrap()).unwrap();
        assert!(rates.blocked_until.contains_key(&token_rate_key(&base, token_a)));
        assert!(rates.blocked_until.contains_key(&anonymous_rate_key(&base)));
        assert!(rates.blocked_until.keys().all(|k| !k.contains(token_a)));
        let hits = seen.lock().unwrap().len();
        // Replacing it with token B must work immediately, although the old account's reset is still in the future.
        let b = test_client(&lib, &base, Some(token_b), true);
        let f = b.get_json("/repos/o/r/releases/latest", true).unwrap();
        assert_eq!(f.origin, FetchOrigin::Network);
        assert_eq!(seen.lock().unwrap().len(), hits + 1, "the replacement token was skipped by the old account's block");
        assert_eq!(seen.lock().unwrap().last().unwrap().auth.as_deref(), Some(format!("Bearer {token_b}").as_str()));
        assert!(b.rate_limit_notice().is_none(), "the old account's block does not follow the new token");
        let rates: RateFile = serde_json::from_slice(&std::fs::read(b.rate_file()).unwrap()).unwrap();
        assert!(rates.blocked_until.contains_key(&token_rate_key(&base, token_a)), "the old token's entry is still its own");
        assert!(!rates.blocked_until.contains_key(&token_rate_key(&base, token_b)));
        assert!(rates.blocked_until.keys().all(|k| !k.contains(token_a) && !k.contains(token_b)), "only fingerprints are stored");
    }

    #[test]
    fn a_rejected_token_reports_401_and_continues_anonymously_without_carrying_the_token() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let reset = now_secs() + 3600;
        let (base, seen) = serve(move |req| {
            if req.path == "/rate_limit" {
                if req.auth.is_some() { Reply::json(401, r#"{"message":"Bad credentials"}"#) } else { rate_reply(59, reset) }
            } else if req.auth.is_some() {
                Reply::json(401, r#"{"message":"Bad credentials"}"#)
            } else {
                release_reply()
            }
        });
        let c = test_client(&lib, &base, Some(FAKE_TOKEN), true);
        let f = c.get_json("/repos/o/r/releases/latest", true).unwrap();
        assert_eq!(f.origin, FetchOrigin::Network);
        let note = f.note.as_deref().unwrap_or("");
        assert!(note.contains("rejected the GitHub token") && note.contains("401") && note.contains("invalid or expired"), "{note}");
        assert!(!note.contains(FAKE_TOKEN));
        assert!(c.token_rejected());
        let s = seen.lock().unwrap();
        assert_eq!(s.iter().filter(|x| x.auth.is_some()).count(), 1, "one token request: {s:?}");
        assert_eq!(s.iter().filter(|x| x.auth.is_none()).count(), 1, "one anonymous fallback: {s:?}");
        assert!(s.iter().all(|x| x.auth.as_deref().is_none_or(|a| a == format!("Bearer {FAKE_TOKEN}"))));
        drop(s);

        // official_get (the checksum lookup) also falls back on 401 instead of failing the verification.
        let t2 = tempfile::tempdir().unwrap();
        let lib2 = Library::new(t2.path().join("lib"));
        let c2 = test_client(&lib2, &base, Some(FAKE_TOKEN), true);
        assert_eq!(c2.official_get("/repos/o/r/releases/tags/v1.0.0").as_deref(), Some(RELEASE_JSON));
        assert!(c2.token_rejected());

        // The rate-limit check reports the invalid token and shows the anonymous quota.
        let c3 = test_client(&lib, &base, Some(FAKE_TOKEN), true);
        let r = c3.rate_limit().unwrap();
        assert!(r.token_invalid && r.anonymous_fallback);
        assert_eq!((r.status, r.limit, r.remaining, r.reset_at), (200, Some(60), Some(59), Some(reset)));
        let json = serde_json::to_string(&r).unwrap();
        assert!(!json.contains(FAKE_TOKEN) && !format!("{r:?}").contains(FAKE_TOKEN));
        let s = seen.lock().unwrap();
        assert!(s.iter().any(|x| x.auth.as_deref() == Some(&format!("Bearer {FAKE_TOKEN}"))));
        assert!(s.iter().any(|x| x.auth.is_none()));
        drop(s);

        // When even the anonymous retry does not answer, the error still names the 401 and never repeats the token.
        let t4 = tempfile::tempdir().unwrap();
        let lib4 = Library::new(t4.path().join("lib"));
        let (bad, _) = serve(|req| if req.auth.is_some() { Reply::json(401, r#"{"message":"Bad credentials"}"#) } else { Reply::json(500, "synthetic failure") });
        let c4 = test_client(&lib4, &bad, Some(FAKE_TOKEN), true);
        let err = c4.get_json("/repos/o/r/releases/latest", true).unwrap_err().to_string();
        assert!(err.contains("rejected the GitHub token") && err.contains("401") && err.contains("invalid or expired"), "{err}");
        assert!(!err.contains(FAKE_TOKEN));
    }

    fn limited_primary_reply(reset: u64) -> Reply {
        Reply {
            status: 403,
            headers: vec![("x-ratelimit-remaining".into(), "0".into()), ("x-ratelimit-reset".into(), reset.to_string())],
            body: br#"{"message":"API rate limit exceeded"}"#.to_vec(),
        }
    }

    #[test]
    fn manual_refresh_probes_only_the_matching_primary_key_and_never_clears_another_modes_cooldown() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let reset = now_secs() + 3600;
        let recovered = Arc::new(AtomicBool::new(false));
        let r2 = recovered.clone();
        let (base, seen) = serve(move |req| {
            if req.path == "/rate_limit" {
                if req.auth.is_some() {
                    rate_reply(58, reset)
                } else {
                    rate_reply(0, reset)
                }
            } else if !r2.load(Ordering::SeqCst) {
                limited_primary_reply(reset)
            } else if req.auth.is_some() {
                release_reply()
            } else {
                limited_primary_reply(reset)
            }
        });
        // Record a primary cooldown for both the token quota and the anonymous quota.
        let first = test_client(&lib, &base, Some(FAKE_TOKEN), true);
        assert!(first.get_json("/repos/o/r/releases/latest", true).is_err());
        let rates: RateFile = serde_json::from_slice(&std::fs::read(first.rate_file()).unwrap()).unwrap();
        let token_key = token_rate_key(&base, FAKE_TOKEN);
        let anon_key = anonymous_rate_key(&base);
        assert!(rates.blocked_until.contains_key(&token_key) && rates.blocked_until.contains_key(&anon_key));
        let raw: serde_json::Value = serde_json::from_slice(&std::fs::read(first.rate_file()).unwrap()).unwrap();
        assert_eq!(raw["blocked_until"][&token_key]["kind"], "primary", "the new file records the kind: {raw}");

        // Manual refresh: the token quota answers 58/60 on `/rate_limit`, so only that key may be cleared.
        recovered.store(true, Ordering::SeqCst);
        let c = test_client(&lib, &base, Some(FAKE_TOKEN), true);
        c.begin_manual_refresh();
        let f = c.get_json("/repos/o/r/releases/latest", true).unwrap();
        assert_eq!(f.origin, FetchOrigin::Network);
        let rates: RateFile = serde_json::from_slice(&std::fs::read(c.rate_file()).unwrap()).unwrap();
        assert!(!rates.blocked_until.contains_key(&token_key), "the healthy token primary cooldown was cleared");
        assert!(rates.blocked_until.contains_key(&anon_key), "the anonymous quota was not probed or cleared by the token answer");
        let s = seen.lock().unwrap();
        assert!(s.iter().any(|x| x.path == "/rate_limit" && x.auth.is_some()), "a token probe was asked: {s:?}");
        assert!(!s.iter().any(|x| x.path == "/rate_limit" && x.auth.is_none()), "the anonymous key was not probed on the token path");
        drop(s);

        // Token rejected with 401 on the probe: its cooldown stays; the anonymous key may recover on its own mode.
        let t2 = tempfile::tempdir().unwrap();
        let lib2 = Library::new(t2.path().join("lib"));
        let recovered2 = Arc::new(AtomicBool::new(false));
        let r3 = recovered2.clone();
        let (base2, seen2) = serve(move |req| {
            if req.path == "/rate_limit" {
                if req.auth.is_some() {
                    Reply::json(401, r#"{"message":"Bad credentials"}"#)
                } else {
                    rate_reply(58, reset)
                }
            } else if !r3.load(Ordering::SeqCst) {
                limited_primary_reply(reset)
            } else if req.auth.is_none() {
                release_reply()
            } else {
                Reply::json(401, r#"{"message":"Bad credentials"}"#)
            }
        });
        let first2 = test_client(&lib2, &base2, Some(FAKE_TOKEN), true);
        assert!(first2.get_json("/repos/o/r/releases/latest", true).is_err());
        recovered2.store(true, Ordering::SeqCst);
        let c2 = test_client(&lib2, &base2, Some(FAKE_TOKEN), true);
        c2.begin_manual_refresh();
        let f2 = c2.get_json("/repos/o/r/releases/latest", true).unwrap();
        assert_eq!(f2.origin, FetchOrigin::Network);
        assert!(f2.note.as_deref().unwrap_or("").contains("rejected the GitHub token"), "{:?}", f2.note);
        let rates2: RateFile = serde_json::from_slice(&std::fs::read(c2.rate_file()).unwrap()).unwrap();
        assert!(rates2.blocked_until.contains_key(&token_rate_key(&base2, FAKE_TOKEN)), "a 401 token probe must not clear the token cooldown");
        assert!(!rates2.blocked_until.contains_key(&anonymous_rate_key(&base2)), "the anonymous mode recovered from its own 200");
        let s2 = seen2.lock().unwrap();
        assert!(s2.iter().any(|x| x.path == "/rate_limit" && x.auth.is_some()));
        assert!(s2.iter().any(|x| x.path == "/rate_limit" && x.auth.is_none()));
        drop(s2);
    }

    #[test]
    fn rate_limit_200_clears_a_stale_primary_cooldown_but_never_a_secondary_or_unknown_one() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let reset = now_secs() + 3600;
        let (base, _) = serve(move |_| rate_reply(58, reset));
        let token_key = token_rate_key(&base, FAKE_TOKEN);
        let anon_key = anonymous_rate_key(&base);
        let expired_key = format!("{base}|token:deadbeefdeadbeef");
        std::fs::create_dir_all(lib.root().join("cache/updates")).unwrap();
        let path = lib.root().join("cache/updates/rate-limits.json");
        std::fs::write(
            &path,
            serde_json::json!({"blocked_until": {
                token_key.clone(): {"until": reset, "kind": "primary"},
                anon_key.clone(): {"until": reset, "kind": "secondary"},
                expired_key.clone(): now_secs() - 10,
            }})
            .to_string(),
        )
        .unwrap();
        let c = test_client(&lib, &base, Some(FAKE_TOKEN), true);
        let r = c.rate_limit().unwrap();
        assert_eq!((r.status, r.remaining), (200, Some(58)));
        let raw: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert!(raw["blocked_until"].get(&token_key).is_none(), "stale primary cooldown cleared on a 200: {raw}");
        assert_eq!(raw["blocked_until"][&anon_key]["kind"], "secondary", "secondary cooldown kept: {raw}");
        assert!(raw["blocked_until"].get(&expired_key).is_none(), "expired entry pruned: {raw}");

        // An anonymous 200 does not clear a remembered secondary limit either: remaining > 2 is the primary quota only.
        let anon = test_client(&lib, &base, None, false);
        let r2 = anon.rate_limit().unwrap();
        assert_eq!(r2.remaining, Some(58));
        let raw: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(raw["blocked_until"][&anon_key]["kind"], "secondary", "secondary cooldown still kept: {raw}");
    }

    #[test]
    fn a_legacy_cooldown_of_unknown_kind_is_never_probed_away_by_a_manual_refresh() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let (base, seen) = serve(|_| release_reply());
        let key = anonymous_rate_key(&base);
        let until = now_secs() + 3600;
        std::fs::create_dir_all(lib.root().join("cache/updates")).unwrap();
        let path = lib.root().join("cache/updates/rate-limits.json");
        std::fs::write(&path, serde_json::json!({"blocked_until": {key.clone(): until}}).to_string()).unwrap();
        let c = test_client(&lib, &base, None, false);
        assert_eq!(c.rate_limit_notice().unwrap().kind, RateLimitKind::Unknown);
        c.begin_manual_refresh();
        assert!(c.get_json("/repos/o/r/releases/latest", true).is_err());
        let asked = seen.lock().unwrap().len();
        assert_eq!(asked, 0, "an unknown legacy cooldown is not probed or requested: {:?}", seen.lock().unwrap());
        let raw: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(raw["blocked_until"].get(&key).and_then(|v| v.as_u64()), Some(until), "legacy cooldown kept until it expires: {raw}");
    }

    #[test]
    fn explicit_retry_deadline_is_preserved_when_the_primary_quota_recovers() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let short_reset = now_secs() + 300;
        let allow_release = Arc::new(AtomicBool::new(false));
        let r2 = allow_release.clone();
        let (base, seen) = serve(move |req| {
            if req.path == "/rate_limit" {
                rate_reply(58, short_reset)
            } else if r2.load(Ordering::SeqCst) {
                release_reply()
            } else {
                Reply {
                    status: 403,
                    headers: vec![
                        ("x-ratelimit-remaining".into(), "0".into()),
                        ("x-ratelimit-reset".into(), short_reset.to_string()),
                        ("retry-after".into(), "1800".into()),
                    ],
                    body: br#"{"message":"API rate limit exceeded"}"#.to_vec(),
                }
            }
        });
        // A primary limit answer with a 5-minute reset but an explicit 30-minute Retry-After.
        let c = test_client(&lib, &base, None, false);
        let before_record = now_secs();
        assert!(c.get_json("/repos/o/r/releases/latest", true).is_err());
        let key = anonymous_rate_key(&base);
        let raw: serde_json::Value = serde_json::from_slice(&std::fs::read(c.rate_file()).unwrap()).unwrap();
        let retry_until = raw["blocked_until"][&key]["retry_until"].as_u64().expect("explicit Retry-After is stored separately");
        assert!(retry_until >= before_record + 1790 && retry_until <= before_record + 1810, "{raw}");
        let notice = c.rate_limit_notice().unwrap();
        assert!(notice.reset_at >= retry_until, "the 30-minute explicit wait was not shortened by the 5-minute reset: {notice:?}");

        // A manual refresh probe now sees a healthy primary quota, but the explicit wait is still active:
        // it must neither clear the cooldown nor request the release metadata.
        allow_release.store(true, Ordering::SeqCst);
        let before = seen.lock().unwrap().len();
        let c2 = test_client(&lib, &base, None, false);
        c2.begin_manual_refresh();
        assert!(c2.get_json("/repos/o/r/releases/latest", true).is_err());
        let paths: Vec<String> = seen.lock().unwrap()[before..].iter().map(|x| x.path.clone()).collect();
        assert!(paths.iter().any(|p| p == "/rate_limit"), "manual refresh probed: {paths:?}");
        assert!(!paths.iter().any(|p| p.contains("/repos/")), "the explicit Retry-After wait was respected: {paths:?}");
        let raw: serde_json::Value = serde_json::from_slice(&std::fs::read(c2.rate_file()).unwrap()).unwrap();
        assert!(raw["blocked_until"][&key]["until"].as_u64().unwrap() >= retry_until, "{raw}");
        assert_eq!(raw["blocked_until"][&key]["retry_until"].as_u64(), Some(retry_until), "{raw}");
        let notice = c2.rate_limit_notice().expect("explicit wait still remembered");
        assert!(notice.reset_at >= retry_until && notice.kind == RateLimitKind::Secondary, "{notice:?}");

        // The same holds when the user tests the token and `/rate_limit` returns 58 remaining for a
        // primary entry carrying a longer explicit Retry-After: it must not be shortened or cleared.
        let t2 = tempfile::tempdir().unwrap();
        let lib2 = Library::new(t2.path().join("lib"));
        let key2 = anonymous_rate_key(&base);
        std::fs::create_dir_all(lib2.root().join("cache/updates")).unwrap();
        let path2 = lib2.root().join("cache/updates/rate-limits.json");
        std::fs::write(
            &path2,
            serde_json::json!({"blocked_until": {key2.clone(): {"until": retry_until, "kind": "primary", "retry_until": retry_until}}}).to_string(),
        )
        .unwrap();
        let c3 = test_client(&lib2, &base, None, false);
        let r = c3.rate_limit().unwrap();
        assert_eq!(r.remaining, Some(58));
        let notice = c3.rate_limit_notice().expect("explicit wait still remembered");
        assert!(notice.reset_at >= retry_until && notice.kind == RateLimitKind::Secondary, "reconcile on 200 must not shorten the explicit wait: {notice:?}");
        let raw: serde_json::Value = serde_json::from_slice(&std::fs::read(&path2).unwrap()).unwrap();
        assert!(raw["blocked_until"][&key2]["until"].as_u64().unwrap() >= retry_until, "{raw}");
        assert_eq!(raw["blocked_until"][&key2]["retry_until"].as_u64(), Some(retry_until), "{raw}");
    }

    #[test]
    fn concurrent_rate_file_updates_are_serialized_and_prune_does_not_erase_new_cooldowns() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let expired = anonymous_rate_key("http://expired.example");
        let dir = lib.root().join("cache/updates");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("rate-limits.json");
        std::fs::write(
            &path,
            serde_json::json!({"blocked_until": {expired.clone(): now_secs() - 10}}).to_string(),
        )
        .unwrap();
        let a = GithubClient::new(&lib, &[], None).unwrap().with_token(None);
        let b = GithubClient::new(&lib, &[], None).unwrap().with_token(None);
        let deadline = now_secs() + 3600;
        std::thread::scope(|scope| {
            let a2 = a.clone();
            scope.spawn(move || {
                for i in 0..20 {
                    let now = now_secs();
                    a2.with_rates(|rates| {
                        rates.record_limit(
                            &format!("http://a.example|token:a{i}"),
                            LimitedUntil { until: deadline, kind: RateLimitKind::Primary, retry_at: Some(deadline) },
                            now,
                        );
                        ((), true)
                    });
                    a2.prune_expired_rates();
                }
            });
            let b2 = b.clone();
            scope.spawn(move || {
                for i in 0..20 {
                    let now = now_secs();
                    b2.with_rates(|rates| {
                        rates.record_limit(
                            &format!("http://b.example|token:b{i}"),
                            LimitedUntil { until: deadline + 60, kind: RateLimitKind::Secondary, retry_at: Some(deadline + 60) },
                            now,
                        );
                        ((), true)
                    });
                }
            });
        });
        let raw: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let map = raw["blocked_until"].as_object().unwrap();
        assert!(!map.contains_key(&expired), "expired row pruned");
        for i in 0..20 {
            assert!(map.contains_key(&format!("http://a.example|token:a{i}")), "a{i} survived: {raw}");
            assert!(map.contains_key(&format!("http://b.example|token:b{i}")), "b{i} survived: {raw}");
        }
        let leftovers: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "no fixed or leftover temp files: {leftovers:?}");
    }

    #[test]
    fn retry_after_wins_over_the_primary_reset_for_a_secondary_limit() {
        let now = 1_000;
        assert_eq!(limit_until(Some("58"), Some("9999999"), Some("60"), now), LimitedUntil { until: 1_060, kind: RateLimitKind::Secondary, retry_at: Some(1_060) });
        assert_eq!(limit_until(Some("0"), Some("5000"), Some("60"), now), LimitedUntil { until: 5_000, kind: RateLimitKind::Primary, retry_at: Some(1_060) });
        assert_eq!(limit_until(Some("0"), Some("5000"), Some("6000"), now), LimitedUntil { until: 7_000, kind: RateLimitKind::Primary, retry_at: Some(7_000) });
        assert_eq!(limit_until(None, Some("5000"), Some("60"), now), LimitedUntil { until: 1_060, kind: RateLimitKind::Secondary, retry_at: Some(1_060) });
    }
}
