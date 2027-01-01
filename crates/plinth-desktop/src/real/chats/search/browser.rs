//! Keyless browser search: the system Edge/Chrome in headless mode with a fresh temporary profile, Bing first (it works
//! in mainland China without a VPN), a bounded DOM read and a bounded time, and the browser process killed by its own
//! PID if it overruns. When no browser exists (some Linux machines) Plinth falls back to a direct public Bing request
//! and then to AnySearch's anonymous tier, saying so in one short line. Destinations are checked so no local or private
//! address is ever opened or followed.

use super::{format_results, is_public_http_url, read_limited, Failure, Hit, Provider, ReadError, MAX_BODY};
use base64::Engine as _;
use plinth_core::msg::Code;
use regex::Regex;
use reqwest::{Method, Url};
use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    process::Stdio,
    sync::OnceLock,
    time::{Duration, Instant},
};
use tokio::io::AsyncReadExt;

/// The longest any browser attempt group may take.
const BROWSER_LIMIT: Duration = Duration::from_secs(25);
/// The longest the direct HTTP fallback may take.
const DIRECT_LIMIT: Duration = Duration::from_secs(15);
/// How long the page may run scripts before the DOM is dumped.
const VIRTUAL_TIME_BUDGET_MS: u64 = 8000;
const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum EngineKind {
    Bing,
    DuckDuckGo,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Engine {
    pub(super) name: &'static str,
    pub(super) kind: EngineKind,
}

/// Browser engines in fallback order: Bing first so a person in mainland China without a VPN has a working default.
pub(super) fn engines() -> Vec<Engine> {
    vec![Engine { name: "bing", kind: EngineKind::Bing }, Engine { name: "duckduckgo", kind: EngineKind::DuckDuckGo }]
}

pub(super) fn engine_order() -> Vec<&'static str> {
    engines().into_iter().map(|e| e.name).collect()
}

impl Engine {
    fn url(self, query: &str, base: Option<&str>) -> Result<Url, Failure> {
        let mut url = match (self.kind, base) {
            (_, Some(base)) => Url::parse(base).map_err(|_| Failure { message: "搜索失败：浏览器搜索的地址无法使用".into(), log: "search: browser bad base url".into() })?,
            (EngineKind::Bing, None) => Url::parse("https://www.bing.com/search").unwrap(),
            (EngineKind::DuckDuckGo, None) => Url::parse("https://lite.duckduckgo.com/lite/").unwrap(),
        };
        match self.kind {
            EngineKind::Bing => {
                url.query_pairs_mut().append_pair("q", query).append_pair("count", "10");
            }
            EngineKind::DuckDuckGo => {
                url.query_pairs_mut().append_pair("q", query);
            }
        }
        Ok(url)
    }

    fn parse(self, html: &str) -> Vec<Hit> {
        match self.kind {
            EngineKind::Bing => parse_bing(html),
            EngineKind::DuckDuckGo => parse_duckduckgo(html),
        }
    }
}

/// How the configured app proxy is given to the browser. Chromium's --proxy-server cannot take credentials, so a
/// credentialed proxy skips the browser path and lets the HTTP fallbacks (which honor the proxy) do the search.
#[derive(Debug, PartialEq, Eq)]
enum BrowserProxy {
    System,
    Server(String),
    Skip,
}

fn browser_proxy(proxy: &Option<String>) -> Result<BrowserProxy, Failure> {
    let Some(proxy) = proxy.as_deref().filter(|p| !p.trim().is_empty()) else { return Ok(BrowserProxy::System) };
    let url = super::super::super::errors::parse_proxy(&Some(proxy.to_string()), Code::ChatServiceProxyBad).map_err(|e| Failure {
        message: "搜索失败：代理或网络设置无法使用".into(),
        log: format!("search: browser proxy bad: {}", e.code.as_str()),
    })?;
    let Some(url) = url else { return Ok(BrowserProxy::System) };
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(Failure { message: "搜索失败：代理地址必须是 http:// 或 https://".into(), log: "search: browser proxy bad scheme".into() });
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Ok(BrowserProxy::Skip);
    }
    let mut server = format!("{}://{}", url.scheme(), url.host_str().unwrap_or_default());
    if let Some(port) = url.port() {
        server.push_str(&format!(":{port}"));
    }
    Ok(BrowserProxy::Server(server))
}

/// Runs the keyless search: browser attempts first, then a direct Bing request, then AnySearch anonymously. `base` is
/// only set by tests; it turns the Bing page fetch into one request to that base (still with the same HTML parsing).
pub(super) async fn search(proxy: &Option<String>, query: &str, base: Option<&str>, timeout: Duration) -> Result<String, Failure> {
    if let Some(base) = base {
        let engine = engines()[0];
        let url = engine.url(query, Some(base))?;
        let hits = fetch_page(proxy, url, engine, timeout.min(DIRECT_LIMIT), true).await?;
        if hits.is_empty() {
            return Ok("没有找到相关结果。".into());
        }
        return Ok(format_results(&hits));
    }

    let proxy_mode = browser_proxy(proxy)?;
    let browsers = existing_browsers();
    let skipped_by_proxy = matches!(proxy_mode, BrowserProxy::Skip);
    let usable_browsers: &[PathBuf] = if skipped_by_proxy { &[] } else { &browsers };
    let proxy_server = match &proxy_mode {
        BrowserProxy::Server(server) => Some(server.as_str()),
        _ => None,
    };
    let mut log_notes: Vec<String> = Vec::new();
    let deadline = Instant::now() + timeout.min(BROWSER_LIMIT);
    let engine_list = engines();
    for (index, engine) in engine_list.iter().enumerate() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            log_notes.push(format!("search: browser timed out before {}", engine.name));
            break;
        }
        // Reserve a fair share for the remaining engines so one stalled Bing attempt cannot starve DuckDuckGo.
        let engines_left = (engine_list.len() - index) as u32;
        let engine_deadline = Instant::now() + remaining / engines_left.max(1);
        let url = engine.url(query, None)?;
        for browser in usable_browsers {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let attempt = engine_deadline.saturating_duration_since(Instant::now()).min(remaining);
            if attempt.is_zero() {
                log_notes.push(format!("search: browser timed out before {}", engine.name));
                break;
            }
            match run_dom(browser, url.as_str(), attempt, proxy_server).await {
                Ok(html) => {
                    let hits = engine.parse(&html);
                    if !hits.is_empty() {
                        return Ok(format_results(&hits));
                    }
                    log_notes.push(format!("search: browser {} returned no results", engine.name));
                }
                Err(reason) => {
                    log_notes.push(format!("search: browser {} failed: {reason}", engine.name));
                }
            }
        }
    }

    let fallback_note = |how: &str| -> String {
        if skipped_by_proxy {
            format!("（配置的代理带账号密码，浏览器无法使用它，已{how}。）")
        } else if browsers.is_empty() {
            format!("（没有找到可用的 Edge/Chrome 浏览器，已{how}。）")
        } else {
            format!("（浏览器搜索没有成功，已{how}。）")
        }
    };

    // No browser (some Linux machines), a credentialed proxy or every browser attempt failed: ask Bing directly over
    // HTTPS with the same page-fetching URL protections (public http(s) only, redirects checked one by one).
    let bing = engine_list[0];
    let url = bing.url(query, None)?;
    match fetch_page(proxy, url, bing, timeout.min(DIRECT_LIMIT), false).await {
        Ok(hits) if !hits.is_empty() => {
            return Ok(format!("{}\n{}", fallback_note("直接向 Bing 查询"), format_results(&hits)));
        }
        Ok(_) => log_notes.push("search: direct bing returned no results".into()),
        Err(f) => log_notes.push(f.log),
    }

    // Last sensible fallback: AnySearch's anonymous tier needs no key and no browser. Every one of these hosts was
    // named in the Auto consent host list before the user approved the search.
    match super::run_provider(proxy, Provider::Anysearch, "", query, None, timeout.min(DIRECT_LIMIT)).await {
        Ok(text) => Ok(format!("{}\n{text}", fallback_note("改用 AnySearch 匿名搜索"))),
        Err(_) => Err(Failure {
            message: if skipped_by_proxy {
                "搜索失败：配置的代理无法用于浏览器，直接搜索和 AnySearch 匿名搜索也没有成功。".into()
            } else {
                "搜索失败：这台电脑没有可用的浏览器，直接搜索和 AnySearch 匿名搜索也没有成功。".into()
            },
            log: format!("{}; search: anysearch anonymous fallback failed", log_notes.join("; ")),
        }),
    }
}

/// Fetches one search-engine page directly with reqwest, following at most three redirects only when every target is
/// a public http(s) URL. Used by the no-browser fallback and the test base override.
async fn fetch_page(proxy: &Option<String>, mut url: Url, engine: Engine, timeout: Duration, allow_local_base: bool) -> Result<Vec<Hit>, Failure> {
    if !allow_local_base && !is_public_http_url(&url) {
        return Err(Failure { message: "搜索失败：不访问本机或内网地址".into(), log: "search: page url refused (local or private)".into() });
    }
    let deadline = Instant::now() + timeout;
    for _ in 0..4 {
        let client = super::super::cloud::client(proxy, &url).map_err(|e| Failure {
            message: "搜索失败：代理或网络设置无法使用".into(),
            log: format!("search: page setup failed: {}", e.code.as_str()),
        })?;
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(Failure { message: "搜索失败：搜索页面没有及时回应".into(), log: "search: page timed out".into() });
        }
        let answer = client
            .request(Method::GET, url.clone())
            .timeout(remaining)
            .header("User-Agent", UA)
            .header("Accept", "text/html,application/xhtml+xml")
            .header("Accept-Language", "zh-CN,zh;q=0.9,en;q=0.8")
            .send()
            .await
            .map_err(|e| {
                if e.is_timeout() {
                    Failure { message: "搜索失败：搜索页面没有及时回应".into(), log: "search: page timed out".into() }
                } else {
                    Failure { message: "搜索失败：连不上搜索页面".into(), log: "search: page request failed".into() }
                }
            })?;
        let status = answer.status();
        if status.is_redirection() {
            let Some(location) = answer.headers().get("location").and_then(|v| v.to_str().ok()) else {
                return Err(Failure { message: "搜索失败：搜索页面要求跳转但没有地址".into(), log: "search: page redirect missing location".into() });
            };
            let next = url.join(location).map_err(|_| Failure { message: "搜索失败：搜索页面的跳转地址无法使用".into(), log: "search: page bad redirect".into() })?;
            if !is_public_http_url(&next) {
                return Err(Failure { message: "搜索失败：不访问本机或内网地址".into(), log: "search: redirect to local or private refused".into() });
            }
            url = next;
            continue;
        }
        if !status.is_success() {
            return Err(Failure { message: format!("搜索失败（HTTP {}）：搜索页面拒绝了请求", status.as_u16()), log: format!("search: page returned HTTP {}", status.as_u16()) });
        }
        let body = match read_limited(answer, MAX_BODY).await {
            Ok(body) => body,
            Err(ReadError::TooLarge) => return Err(Failure { message: "搜索服务返回超过 8 MB，已停止读取".into(), log: "search: page over 8 MB".into() }),
            Err(ReadError::Broken) => return Err(Failure { message: "搜索失败：搜索页面的连接中断了".into(), log: "search: page response cut".into() }),
        };
        return Ok(engine.parse(&String::from_utf8_lossy(&body)));
    }
    Err(Failure { message: "搜索失败：搜索页面跳转次数太多".into(), log: "search: page too many redirects".into() })
}

// ---- browser processes --------------------------------------------------------------------------------------------

/// All browser executables that exist now, in preference order: Edge first, then Chrome/Chromium.
pub(super) fn existing_browsers() -> Vec<PathBuf> {
    let path_env = std::env::var_os("PATH");
    let pf = std::env::var_os("ProgramFiles");
    let pf86 = std::env::var_os("ProgramFiles(x86)");
    let local = std::env::var_os("LOCALAPPDATA");
    ordered_candidates(cfg!(windows), path_env.as_deref(), pf.as_deref(), pf86.as_deref(), local.as_deref())
        .into_iter()
        .filter(|p| p.is_file())
        .collect()
}

/// Pure candidate list for one platform; order is Edge before Chrome so the Windows default browser is preferred.
fn ordered_candidates(windows: bool, path_env: Option<&OsStr>, pf: Option<&OsStr>, pf86: Option<&OsStr>, local: Option<&OsStr>) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut push = |p: PathBuf| {
        if !out.contains(&p) {
            out.push(p);
        }
    };
    if windows {
        let pf = pf.map(PathBuf::from);
        let pf86 = pf86.map(PathBuf::from);
        let local = local.map(PathBuf::from);
        if let Some(dir) = &pf86 {
            push(dir.join("Microsoft/Edge/Application/msedge.exe"));
        }
        if let Some(dir) = &pf {
            push(dir.join("Microsoft/Edge/Application/msedge.exe"));
        }
        if let Some(dir) = &local {
            push(dir.join("Microsoft/Edge/Application/msedge.exe"));
        }
        if let Some(dir) = &pf {
            push(dir.join("Google/Chrome/Application/chrome.exe"));
        }
        if let Some(dir) = &pf86 {
            push(dir.join("Google/Chrome/Application/chrome.exe"));
        }
        if let Some(dir) = &local {
            push(dir.join("Google/Chrome/Application/chrome.exe"));
        }
    } else {
        let mut dirs: Vec<PathBuf> = path_env.map(|p| std::env::split_paths(p).collect()).unwrap_or_default();
        for fixed in ["/usr/bin", "/usr/local/bin", "/snap/bin", "/opt/google/chrome"] {
            let p = PathBuf::from(fixed);
            if !dirs.contains(&p) {
                dirs.push(p);
            }
        }
        for name in ["microsoft-edge", "microsoft-edge-stable", "google-chrome", "google-chrome-stable", "chromium", "chromium-browser", "chrome"] {
            for dir in &dirs {
                push(dir.join(name));
            }
        }
        push(PathBuf::from("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"));
    }
    out
}

/// Runs one headless browser once and returns its DOM, or an error reason (no query, no key, no page content). The
/// process is started in a fresh temporary profile, bounded by `timeout` (capped by the browser limit), and killed by
/// its own PID if it overruns; the temporary profile is removed afterwards.
async fn run_dom(browser: &Path, url: &str, timeout: Duration, proxy: Option<&str>) -> Result<String, String> {
    let profile = tempfile::Builder::new().prefix("plinth-search-").tempdir().map_err(|_| "temporary profile failed".to_string())?;
    let limit = timeout.min(BROWSER_LIMIT);
    let mut cmd = tokio::process::Command::new(browser);
    cmd.args(dom_args(profile.path(), url, proxy));
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
    #[cfg(windows)]
    {
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let bytes = run_command(cmd, limit).await?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn dom_args(profile: &Path, url: &str, proxy: Option<&str>) -> Vec<String> {
    let mut args: Vec<String> = [
        "--headless=new",
        "--disable-gpu",
        "--no-first-run",
        "--no-default-browser-check",
        "--disable-extensions",
        "--disable-sync",
        "--disable-background-networking",
        "--disable-component-update",
        "--disable-default-apps",
        "--disable-breakpad",
        "--disable-crash-reporter",
        "--mute-audio",
        "--hide-scrollbars",
        "--window-size=1280,900",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    args.push(format!("--user-data-dir={}", profile.display()));
    args.push(format!("--virtual-time-budget={VIRTUAL_TIME_BUDGET_MS}"));
    if let Some(proxy) = proxy {
        args.push(format!("--proxy-server={proxy}"));
    }
    args.push("--dump-dom".into());
    args.push(url.into());
    args
}

/// Owns the spawned browser and its stdout reader. Dropping it (a cancelled chat or Pi turn, an early return) aborts
/// the reader and kills the browser process tree synchronously, exactly as a timeout does.
struct RunningChild {
    child: Option<tokio::process::Child>,
    reader: Option<tokio::task::JoinHandle<Result<Vec<u8>, String>>>,
    abort: Option<tokio::task::AbortHandle>,
}

impl RunningChild {
    fn disarm(&mut self) {
        if let Some(abort) = self.abort.take() {
            abort.abort();
        }
        if let Some(reader) = self.reader.take() {
            reader.abort();
        }
        self.child.take();
    }
}

impl Drop for RunningChild {
    fn drop(&mut self) {
        if let Some(abort) = self.abort.take() {
            abort.abort();
        }
        if let Some(reader) = self.reader.take() {
            reader.abort();
        }
        if let Some(child) = self.child.as_mut() {
            kill_tree_now(child);
        }
    }
}

/// Spawns one command with bounded time and output, reads stdout while it runs, and kills exactly this child when the
/// time runs out or the caller cancels the search (its process tree on Windows).
async fn run_command(mut cmd: tokio::process::Command, limit: Duration) -> Result<Vec<u8>, String> {
    if limit.is_zero() {
        return Err("timed out".into());
    }
    let mut child = cmd.spawn().map_err(|_| "browser could not start".to_string())?;
    let mut stdout = child.stdout.take().ok_or_else(|| "browser output unavailable".to_string())?;
    let reader = tokio::spawn(async move {
        let mut bytes = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            match stdout.read(&mut buf).await {
                Ok(0) => break,
                Ok(n) => {
                    if bytes.len() + n > MAX_BODY {
                        return Err("browser output too large".to_string());
                    }
                    bytes.extend_from_slice(&buf[..n]);
                }
                Err(_) => break,
            }
        }
        Ok::<Vec<u8>, String>(bytes)
    });
    let abort = reader.abort_handle();
    let mut running = RunningChild { child: Some(child), reader: Some(reader), abort: Some(abort) };
    let waited = {
        let child = running.child.as_mut().expect("child is present");
        tokio::time::timeout(limit, child.wait()).await
    };
    let status = match waited {
        Ok(Ok(status)) => status,
        Ok(Err(_)) => {
            if let Some(child) = running.child.as_mut() {
                stop_child(child).await;
            }
            running.disarm();
            return Err("browser wait failed".into());
        }
        Err(_) => {
            if let Some(child) = running.child.as_mut() {
                stop_child(child).await;
            }
            running.disarm();
            return Err("timed out".into());
        }
    };
    // The child has exited and been reaped; do not let the guard try to kill its pid again.
    running.child.take();
    let reader = running.reader.take().expect("reader is present");
    let bytes = match tokio::time::timeout(Duration::from_secs(2), reader).await {
        Ok(Ok(Ok(bytes))) => bytes,
        Ok(Ok(Err(e))) => {
            if let Some(abort) = running.abort.take() {
                abort.abort();
            }
            return Err(e);
        }
        _ => {
            if let Some(abort) = running.abort.take() {
                abort.abort();
            }
            return Err("browser output unavailable".into());
        }
    };
    running.abort.take();
    if !status.success() {
        return Err(format!("browser exited with {}", status.code().unwrap_or(-1)));
    }
    Ok(bytes)
}

/// Kills the browser process and its children synchronously (used from Drop when a search future is cancelled).
fn kill_tree_now(child: &mut tokio::process::Child) {
    #[cfg(windows)]
    if let Some(pid) = child.id() {
        use std::os::windows::process::CommandExt;
        let mut killer = std::process::Command::new("taskkill");
        killer.args(["/PID", &pid.to_string(), "/T", "/F"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        killer.creation_flags(0x0800_0000);
        let _ = killer.status();
    }
    let _ = child.start_kill();
}

/// Kills exactly the browser process this search started (its process tree on Windows, by its own PID).
async fn stop_child(child: &mut tokio::process::Child) {
    #[cfg(windows)]
    if let Some(pid) = child.id() {
        let mut killer = tokio::process::Command::new("taskkill");
        killer.args(["/PID", &pid.to_string(), "/T", "/F"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        {
            killer.creation_flags(0x0800_0000);
        }
        let _ = tokio::time::timeout(Duration::from_secs(3), killer.status()).await;
    }
    let _ = child.start_kill();
    let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
}

// ---- HTML result parsing ------------------------------------------------------------------------------------------

fn tag_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?is)<[^>]*>").unwrap())
}

fn entity_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)&#(x[0-9a-f]+|[0-9]+);").unwrap())
}

fn decode_entities(text: &str) -> String {
    let mut out = text.replace("&nbsp;", " ").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&apos;", "'");
    out = entity_re()
        .replace_all(&out, |caps: &regex::Captures| {
            let raw = &caps[1];
            let code = if let Some(hex) = raw.strip_prefix('x').or_else(|| raw.strip_prefix('X')) {
                u32::from_str_radix(hex, 16).ok()
            } else {
                raw.parse::<u32>().ok()
            };
            code.and_then(char::from_u32).map(|c| c.to_string()).unwrap_or_default()
        })
        .into_owned();
    // Decode &amp; last so "&amp;lt;" becomes "&lt;", not "<".
    out.replace("&amp;", "&")
}

fn clean_text(html: &str) -> String {
    let without_tags = tag_re().replace_all(html, " ");
    decode_entities(&without_tags).split_whitespace().collect::<Vec<_>>().join(" ")
}

fn attr(tag: &str, name: &str) -> Option<String> {
    let re = Regex::new(&format!(r#"(?is)\b{}\s*=\s*["']([^"']*)["']"#, regex::escape(name))).ok()?;
    re.captures(tag).map(|c| decode_entities(&c[1]))
}

fn valid_result_url(raw: &str) -> Option<String> {
    let raw = decode_entities(raw.trim());
    let parsed = Url::parse(&raw).ok()?;
    if !is_public_http_url(&parsed) {
        return None;
    }
    // Bing sometimes wraps a result in /ck/a?...&u=a1<base64>; unwrap it when it decodes to a public address.
    if let Some(host) = parsed.host_str() {
        if (host.eq_ignore_ascii_case("www.bing.com") || host.eq_ignore_ascii_case("bing.com")) && parsed.path().starts_with("/ck/a") {
            if let Some((_, value)) = parsed.query_pairs().find(|(k, _)| k == "u") {
                if let Some(encoded) = value.strip_prefix("a1") {
                    let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
                        .decode(encoded)
                        .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(encoded))
                        .ok()
                        .and_then(|bytes| String::from_utf8(bytes).ok());
                    if let Some(decoded) = decoded {
                        if let Ok(real) = Url::parse(&decoded) {
                            if is_public_http_url(&real) {
                                return Some(real.to_string());
                            }
                        }
                    }
                }
            }
        }
    }
    Some(parsed.to_string())
}

/// Parses Bing's result list (`<li class="b_algo">…</li>`): the `<h2><a href>` title/link and the first paragraph snippet.
pub(super) fn parse_bing(html: &str) -> Vec<Hit> {
    let li_re = Regex::new(r#"(?is)<li\b[^>]*\bclass\s*=\s*["']([^"']*)["'][^>]*>"#).unwrap();
    let h2_re = Regex::new(r#"(?is)<h2\b[^>]*>.*?<a\b[^>]*\bhref\s*=\s*["']([^"']+)["'][^>]*>(.*?)</a>"#).unwrap();
    let p_re = Regex::new(r"(?is)<p\b[^>]*>(.*?)</p>").unwrap();
    let caption_re = Regex::new(r#"(?is)<div\b[^>]*\bclass\s*=\s*["'][^"']*b_caption[^"']*["'][^>]*>(.*?)</div>"#).unwrap();
    let mut starts = Vec::new();
    for caps in li_re.captures_iter(html) {
        let class = caps.get(1).map(|m| m.as_str()).unwrap_or("");
        if class.split_whitespace().any(|c| c == "b_algo") {
            if let Some(m) = caps.get(0) {
                starts.push(m.start());
            }
        }
    }
    let mut hits = Vec::new();
    for (i, start) in starts.iter().enumerate() {
        if hits.len() >= 10 {
            break;
        }
        let end = starts.get(i + 1).copied().unwrap_or(html.len());
        let block = &html[*start..end];
        let Some(caps) = h2_re.captures(block) else { continue };
        let title = clean_text(&caps[2]);
        let Some(url) = valid_result_url(&caps[1]) else { continue };
        if title.is_empty() {
            continue;
        }
        let snippet = p_re
            .captures(block)
            .map(|c| clean_text(&c[1]))
            .filter(|s| !s.is_empty())
            .or_else(|| caption_re.captures(block).map(|c| clean_text(&c[1])))
            .unwrap_or_default();
        hits.push(Hit { title, url, snippet });
    }
    hits
}

/// Parses DuckDuckGo Lite's result table (`.result-link` anchors with `.result-snippet` cells in the following row).
pub(super) fn parse_duckduckgo(html: &str) -> Vec<Hit> {
    let anchor_re = Regex::new(r"(?is)<a\b([^>]*)>(.*?)</a>").unwrap();
    let class_re = Regex::new(r#"(?is)\bclass\s*=\s*["']([^"']*)["']"#).unwrap();
    let snippet_re = Regex::new(r#"(?is)<td\b[^>]*\bclass\s*=\s*["'][^"']*result-snippet[^"']*["'][^>]*>(.*?)</td>"#).unwrap();
    let anchors: Vec<_> = anchor_re.captures_iter(html).filter_map(|c| c.get(0).map(|m| (m.start(), m.end(), c.get(1).unwrap().as_str(), c.get(2).unwrap().as_str()))).collect();
    let mut hits = Vec::new();
    for (i, (_, end, attrs, title_html)) in anchors.iter().enumerate() {
        if hits.len() >= 10 {
            break;
        }
        let Some(class) = class_re.captures(attrs).map(|c| c[1].to_string()) else { continue };
        if !class.split_whitespace().any(|c| c == "result-link") {
            continue;
        }
        let Some(href) = attr(attrs, "href") else { continue };
        let Some(url) = valid_result_url(&href) else { continue };
        let title = clean_text(title_html);
        if title.is_empty() {
            continue;
        }
        let block_end = anchors.get(i + 1).map(|a| a.0).unwrap_or(html.len());
        let snippet = snippet_re.captures(&html[*end..block_end]).map(|c| clean_text(&c[1])).unwrap_or_default();
        hits.push(Hit { title, url, snippet });
    }
    hits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bing_is_the_first_engine_and_duckduckgo_is_the_fallback() {
        assert_eq!(engine_order(), vec!["bing", "duckduckgo"]);
        let first = engines()[0].url("rust 语言", None).unwrap();
        assert!(first.as_str().starts_with("https://www.bing.com/search?q=rust+"));
        let second = engines()[1].url("rust 语言", None).unwrap();
        assert!(second.as_str().starts_with("https://lite.duckduckgo.com/lite/?q=rust+"));
    }

    #[test]
    fn browser_candidates_put_edge_before_chrome() {
        let paths = ordered_candidates(true, None, Some(OsStr::new("C:/PF")), Some(OsStr::new("C:/PF86")), Some(OsStr::new("C:/Local")));
        let edge = paths.iter().position(|p| p.to_string_lossy().contains("msedge.exe")).unwrap();
        let chrome = paths.iter().position(|p| p.to_string_lossy().contains("chrome.exe")).unwrap();
        assert!(edge < chrome, "{paths:?}");
        assert!(paths[0].to_string_lossy().contains("msedge.exe"), "{paths:?}");
    }

    #[test]
    fn parses_bing_results_and_rejects_local_links() {
        let html = r#"
            <ol id="b_results">
              <li class="b_algo" data-id="">
                <h2><a target="_blank" href="https://example.com/one">Rust <strong>语言</strong></a></h2>
                <div class="b_caption"><p class="b_lineclamp2">第一段摘要 &amp; 更多</p></div>
              </li>
              <li class="b_algo">
                <h2><a href="http://127.0.0.1/private">内网</a></h2><p>不应出现</p>
              </li>
              <li class="b_algo">
                <h2><a href="https://www.bing.com/ck/a?!&amp;&amp;p=x&amp;u=a1aHR0cHM6Ly9leGFtcGxlLm9yZy90d28&amp;ntb=1">二</a></h2>
                <p>第二段</p>
              </li>
            </ol>"#;
        let hits = parse_bing(html);
        assert_eq!(hits.len(), 2, "{hits:?}");
        assert_eq!((hits[0].title.as_str(), hits[0].url.as_str(), hits[0].snippet.as_str()), ("Rust 语言", "https://example.com/one", "第一段摘要 & 更多"));
        assert_eq!((hits[1].title.as_str(), hits[1].url.as_str(), hits[1].snippet.as_str()), ("二", "https://example.org/two", "第二段"));
    }

    #[test]
    fn parses_duckduckgo_lite_results() {
        let html = r#"
            <table>
              <tr><td><a rel="nofollow" href="https://example.com/ddg" class='result-link'>DDG <b>结果</b></a></td></tr>
              <tr><td class='result-snippet'>DDG 摘要</td></tr>
              <tr><td><a class="result-link" href="http://10.0.0.1/x">内网</a></td></tr>
              <tr><td class='result-snippet'>不应出现</td></tr>
            </table>"#;
        let hits = parse_duckduckgo(html);
        assert_eq!(hits.len(), 1, "{hits:?}");
        assert_eq!((hits[0].title.as_str(), hits[0].url.as_str(), hits[0].snippet.as_str()), ("DDG 结果", "https://example.com/ddg", "DDG 摘要"));
    }

    #[test]
    fn direct_fallback_refuses_private_page_urls() {
        let url = Url::parse("http://127.0.0.1:8080/search").unwrap();
        assert!(!is_public_http_url(&url));
    }

    #[test]
    fn configured_proxy_is_passed_to_the_browser_or_skipped_when_it_needs_credentials() {
        assert_eq!(browser_proxy(&None).unwrap(), BrowserProxy::System);
        assert_eq!(browser_proxy(&Some("http://127.0.0.1:7890".into())).unwrap(), BrowserProxy::Server("http://127.0.0.1:7890".into()));
        assert_eq!(browser_proxy(&Some("https://proxy.example:8443/path".into())).unwrap(), BrowserProxy::Server("https://proxy.example:8443".into()));
        assert_eq!(browser_proxy(&Some("http://user:pass@proxy.example:7890".into())).unwrap(), BrowserProxy::Skip);
        assert!(browser_proxy(&Some("not a proxy".into())).is_err());
        assert!(browser_proxy(&Some("socks5://127.0.0.1:1080".into())).is_err());
        let profile = Path::new("C:/Temp/plinth-search-test");
        let with_proxy = dom_args(profile, "https://www.bing.com/search?q=x", Some("http://127.0.0.1:7890"));
        assert!(with_proxy.contains(&"--proxy-server=http://127.0.0.1:7890".to_string()), "{with_proxy:?}");
        assert!(with_proxy.iter().any(|a| a.starts_with("--user-data-dir=") && a.contains("plinth-search-test")));
        assert!(with_proxy.iter().any(|a| a == "--dump-dom"));
        let system = dom_args(profile, "https://www.bing.com/search?q=x", None);
        assert!(!system.iter().any(|a| a.starts_with("--proxy-server=")));
    }

    #[tokio::test]
    async fn a_hung_browser_process_is_killed_at_the_timeout() {
        let mut cmd = tokio::process::Command::new("node");
        cmd.args(["-e", "setTimeout(() => {}, 60000)"]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
        let started = Instant::now();
        let result = run_command(cmd, Duration::from_millis(300)).await;
        assert!(result.is_err(), "a timed-out process is an error");
        assert!(started.elapsed() < Duration::from_secs(5), "the child was killed and waited for, not left for a minute");
    }

    fn pid_alive(pid: u32) -> bool {
        #[cfg(windows)]
        {
            plinth_engines::job::process_alive(pid)
        }
        #[cfg(not(windows))]
        {
            std::process::Command::new("kill")
                .args(["-0", &pid.to_string()])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        }
    }

    #[tokio::test]
    async fn dropping_a_search_future_kills_the_browser_process_tree() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("pid.txt");
        let script = "require('fs').writeFileSync(process.env.PLINTH_TEST_PID_FILE, String(process.pid)); setTimeout(() => {}, 60000);";
        let mut cmd = tokio::process::Command::new("node");
        cmd.args(["-e", script])
            .env("PLINTH_TEST_PID_FILE", &pid_file)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let task = tokio::spawn(async move { run_command(cmd, Duration::from_secs(60)).await });
        let mut pid = None;
        for _ in 0..100 {
            if let Ok(text) = std::fs::read_to_string(&pid_file) {
                if let Ok(parsed) = text.trim().parse::<u32>() {
                    pid = Some(parsed);
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let pid = pid.expect("the child wrote its pid");
        assert!(pid_alive(pid), "the test child is running before the search is cancelled");
        task.abort();
        let _ = tokio::time::timeout(Duration::from_secs(5), task).await;
        let started = Instant::now();
        while pid_alive(pid) {
            assert!(started.elapsed() < Duration::from_secs(5), "the cancelled search must kill its child process tree");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}
