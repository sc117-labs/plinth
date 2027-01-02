//! The signed update channel: fetch `latest.json` from the ordered sources, verify the detached signature and gate the
//! manifest before the Windows or Linux update flow may use a URL, a sha256 or a size from it.
//!
//! The pure half — signature, trusted comment, downgrade, staleness, replay, mirror rewriting — lives in
//! `plinth_core::appupdate::trust` and is unit-tested without a network. This module is the part that talks to the
//! network, chooses the source order, keeps the last accepted manifest and hands the verified manifest to the platform
//! flows.
//!
//! * **Source order.** A user mirror (the `update_sources` setting) comes first, then the legacy `update_endpoint`
//!   setting, then the GitHub release asset and the signed copy on Pages. A source that fails at the network/HTTP level,
//!   serves a broken or stale manifest, or offers a downgrade is followed by the next source. A signature that is
//!   present and wrong stops the walk: that is not a mirror to try later, that is an attack.
//! * **Pages is metadata only.** `https://plinth.sc117.org/updates/latest.json` carries the manifest and its
//!   `.minisig`; the package still comes from the release asset or from `update_package_base` (a mirror).
//! * **No binary on Pages, no blind rewrite.** A package URL is rewritten only through
//!   `trust::mirror_package_url`, which validates the GitHub asset and the mirror base and recomputes the expected path.
//! * **Migration.** A build without an embedded key accepts the old unsigned manifest (and the card says it was not
//!   signed); a build with a key refuses unsigned manifests but still never installs a package whose own signature or
//!   sha256/size fails.

use super::{
    errors::coded_string,
    state::{now_ms, App},
};
use plinth_core::appupdate::trust::{
    self, final_error, now_unix, Accepted, AcceptedState, GateError, SourceSpec, Trust, Verdict,
};
use plinth_core::appupdate::Manifest;
use plinth_core::msg::{Code, Coded};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use tauri::AppHandle;

/// How long one source may take (connect, headers and the manifest body). A blocked source costs this, once, then the
/// next source is asked. Kept short: the signed Pages copy is usually one hop away.
pub const SOURCE_TIMEOUT_SECS: u64 = 8;
/// The manifest is small; a body larger than this is not a manifest.
const MAX_MANIFEST: usize = trust::MAX_MANIFEST_BYTES;

/// The ordered sources and the trust settings for this build and these settings.
#[derive(Debug, Clone)]
pub struct Channel {
    pub sources: Vec<SourceSpec>,
    pub trust: Trust,
}

/// What the update card shows about the sources without asking them.
pub fn channel_view(app: &App) -> Value {
    let ch = channel(app);
    let sources: Vec<Value> = ch
        .as_ref()
        .map(|c| c.sources.iter().map(|s| json!({ "label": s.label, "manifest": s.manifest_url, "package_base": s.package_base })).collect())
        .unwrap_or_default();
    json!({
        "sources": sources,
        "manifest_signed": ch.as_ref().ok().is_some_and(|c| c.trust.enforced()),
        // The package key (tauri.conf.json) is the one the Windows installer is verified with; it is separate.
        "manifest_keys": ch.as_ref().ok().map(|c| c.trust.keys.len()).unwrap_or(0),
    })
}

/// Build the ordered source list. Anything unusable in `update_sources` was refused when it was saved; a hand-edited
/// file is checked again here and a bad entry is skipped rather than silently shifting the order.
pub fn channel(app: &App) -> Result<Channel, Coded> {
    let (sources_setting, legacy, package_base) = {
        let ui = app.ui.lock().unwrap();
        (
            ui.get("update_sources").cloned().unwrap_or(Value::Null),
            ui.get("update_endpoint").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string),
            ui.get("update_package_base").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string),
        )
    };
    let base = match package_base {
        None => None,
        Some(b) => Some(trust::parse_package_base(&b).map_err(|e| Coded::new(Code::AppUpdateEndpointHttps).with("detail", e.to_string()))?),
    };
    let mut sources: Vec<SourceSpec> = Vec::new();
    if let Some(ep) = legacy {
        if !super::urlcheck::https_or_loopback_http(&ep) {
            return Err(Coded::new(Code::AppUpdateEndpointHttps));
        }
        sources.push(SourceSpec { label: "setting".into(), manifest_url: ep, package_base: base.clone() });
    }
    if let Ok(configured) = trust::sources_from_json(&sources_setting) {
        for mut s in configured {
            if !super::urlcheck::https_or_loopback_http(&s.manifest_url) {
                continue;
            }
            if s.package_base.is_none() {
                s.package_base = base.clone();
            }
            sources.push(s);
        }
    }
    for mut s in crate::release::default_update_sources() {
        if s.package_base.is_none() {
            s.package_base = base.clone();
        }
        sources.push(s);
    }
    // The same manifest address twice is asked once; the first entry keeps its mirror base.
    let mut unique: Vec<SourceSpec> = Vec::new();
    for s in sources {
        if !unique.iter().any(|u| u.manifest_url == s.manifest_url) {
            unique.push(s);
        }
    }
    let trust = crate::release::update_trust();
    if unique.is_empty() {
        return Err(Coded::new(Code::AppUpdateNoSource));
    }
    if trust.enforced() {
        for s in &unique {
            // Pages intentionally carries metadata only. A source that names it as a package base would put binaries on
            // Pages, which this channel never does.
            if s.package_base.as_deref().is_some_and(|b| b.contains("plinth.sc117.org")) {
                return Err(Coded::new(Code::AppUpdateOther).with("detail", "Pages serves metadata only; set update_package_base to a package mirror"));
            }
        }
    }
    Ok(Channel { sources: unique, trust })
}

/// One fetched and accepted manifest, plus the source that served it.
#[derive(Debug, Clone)]
pub struct Verified {
    pub accepted: Accepted,
    /// The exact bytes that were signed (UTF-8 text), kept so a pending package can be re-verified at the next start.
    pub body: String,
    pub signature: Option<String>,
    pub source: SourceSpec,
    pub package_base: Option<String>,
}

impl Verified {
    /// The manifest as JSON, with the platform URLs unchanged (the signed form).
    pub fn raw_json(&self) -> Result<Value, Coded> {
        serde_json::from_str(&self.body).map_err(|e| Coded::new(Code::AppUpdateOther).with("detail", format!("the verified manifest no longer parses: {e}")))
    }

    /// The manifest the Windows updater restores from: the signed bytes with the package URL rewritten through the
    /// configured mirror base, if any. The signature over the package is untouched, so the plugin still verifies it.
    pub fn windows_json(&self, repo: &str) -> Result<Value, Coded> {
        let mut v = self.raw_json()?;
        let Some(url) = v.pointer("/platforms/windows-x86_64/url").and_then(Value::as_str).map(str::to_string) else {
            return Ok(v);
        };
        if let Some(base) = self.package_base.as_deref() {
            let rewritten = trust::mirror_package_url(&url, base, repo)
                .map_err(|e| Coded::new(Code::AppUpdateOther).with("detail", format!("the package address cannot be mirrored: {e}")))?;
            v["platforms"]["windows-x86_64"]["url"] = json!(rewritten);
        }
        Ok(v)
    }

    pub fn signed(&self) -> bool {
        self.accepted.signed
    }

    pub fn manifest(&self) -> &Manifest {
        &self.accepted.manifest
    }

    pub fn verdict(&self) -> Verdict {
        self.accepted.verdict
    }

    pub fn state(&self) -> &AcceptedState {
        &self.accepted.state
    }
}

/// Why one source did not produce a usable manifest.
#[derive(Debug, Clone)]
enum AttemptError {
    /// The manifest or its signature could not be fetched (timeout, TLS, 404, a 5xx, a body that is not a manifest).
    Network(String),
    Gate(GateError),
}

impl AttemptError {
    fn detail(&self) -> String {
        match self {
            Self::Network(e) => e.clone(),
            Self::Gate(e) => e.to_string(),
        }
    }
}

/// The result of one attempt, as the log and the card report it.
#[derive(Debug, Clone)]
struct Attempt {
    label: String,
    error: AttemptError,
}

/// Fetch through the ordered sources and return the first manifest that passes the signature and gate.
pub async fn fetch(app: &App, h: &AppHandle, channel: &Channel) -> Result<Verified, Coded> {
    let installed = h.package_info().version.to_string();
    // Reading the state takes a cross-process file lock and may wait on disk/another check: keep it off the Tokio
    // worker so a slow or contended lock cannot delay unrelated async work. Unreadable/missing state is still "none".
    let last = match load_state_off_thread(state_path(app)).await {
        Ok(state) => state,
        Err(e) => {
            app.log(h, "warn", "update", format!("The accepted update manifest could not be read: {e}"));
            None
        }
    };
    let now = now_unix();
    let mut failures: Vec<Attempt> = Vec::new();
    for source in &channel.sources {
        let result = fetch_one(app, source, &channel.trust, &installed, last.as_ref(), now).await;
        match result {
            Ok(v) => {
                if failures.is_empty() {
                    app.log(h, "info", "update", format!("The update manifest came from {} ({})", source.label, source.manifest_url));
                } else {
                    let tried: Vec<&str> = failures.iter().map(|f| f.label.as_str()).collect();
                    app.log(h, "warn", "update", format!("The update manifest came from {} after {} did not answer with a usable one", source.label, tried.join(", ")));
                }
                // The save also waits for the cross-process lock and fsyncs the new state; run it on the blocking pool.
                let state = v.state().clone();
                if let Err(e) = save_state_off_thread(state_path(app), state).await {
                    app.log(h, "warn", "update", format!("The accepted manifest could not be recorded: {e}"));
                }
                return Ok(v);
            }
            Err(e) => {
                let fatal = matches!(e, AttemptError::Gate(ref g) if !g.retry_next());
                app.log(h, "warn", "update", format!("Update source {} did not yield a usable manifest: {}", source.label, e.detail()));
                failures.push(Attempt { label: source.label.clone(), error: e });
                if fatal {
                    break;
                }
            }
        }
    }
    Err(walk_error(&failures, &channel.sources))
}

async fn fetch_one(
    app: &App,
    source: &SourceSpec,
    trust: &Trust,
    installed: &str,
    last: Option<&AcceptedState>,
    now: i64,
) -> Result<Verified, AttemptError> {
    let body = fetch_bytes(app, &source.manifest_url, MAX_MANIFEST).await.map_err(AttemptError::Network)?;
    let signature = if trust.enforced() {
        match fetch_signature(app, &source.signature_url()).await {
            Ok(Some(s)) => Some(s),
            // No signature file: an old mirror, skipped to the next source (the gate reports it if every source is like
            // this). A signature that is served but does not verify is fatal below.
            Ok(None) => None,
            Err(e) => return Err(AttemptError::Network(e)),
        }
    } else {
        None
    };
    let accepted = trust::gate_bytes(&body, signature.as_deref(), trust, installed, last, now).map_err(AttemptError::Gate)?;
    let text = String::from_utf8(body).map_err(|e| AttemptError::Gate(GateError::Manifest(format!("the manifest is not UTF-8: {e}"))))?;
    let base = source.package_base.clone();
    Ok(Verified { accepted, body: text, signature, source: source.clone(), package_base: base })
}

/// Read a successful response body in bounded chunks so a mirror that omits Content-Length (or lies
/// about it) cannot make Plinth buffer an unbounded manifest in memory.
async fn read_capped(mut resp: reqwest::Response, cap: usize, what: &str, url: &str) -> Result<Vec<u8>, String> {
    if resp.content_length().is_some_and(|n| n > cap as u64) {
        return Err(format!("{url} is larger than {what}"));
    }
    let mut bytes = Vec::with_capacity(resp.content_length().unwrap_or(0).min(1 << 20) as usize);
    while let Some(chunk) = resp.chunk().await.map_err(|e| format!("{url}: {e}"))? {
        if bytes.len().saturating_add(chunk.len()) > cap {
            return Err(format!("{url} is larger than {what}"));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

/// A successful body, capped. A 404/5xx/timeout is a plain network failure; the next source is asked.
async fn fetch_bytes(app: &App, url: &str, cap: usize) -> Result<Vec<u8>, String> {
    if !super::urlcheck::https_or_loopback_http(url) {
        return Err(format!("{url} is not https"));
    }
    let c = client(app)?;
    let resp = c.get(url).send().await.map_err(|e| format!("{url}: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("{url} answered {}", resp.status()));
    }
    read_capped(resp, cap, &format!("the {cap}-byte manifest cap"), url).await
}

/// The detached signature: `None` on 404 (a source that predates the signed channel), an error on anything else.
async fn fetch_signature(app: &App, url: &str) -> Result<Option<String>, String> {
    let c = client(app)?;
    let resp = c.get(url).send().await.map_err(|e| format!("{url}: {e}"))?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !resp.status().is_success() {
        return Err(format!("{url} answered {}", resp.status()));
    }
    let bytes = read_capped(resp, 16 * 1024, "a signature", url).await?;
    String::from_utf8(bytes).map(Some).map_err(|e| format!("{url}: the signature is not UTF-8: {e}"))
}

/// The HTTP client: the settings proxy when one is set (otherwise the system proxy), https-only redirects, and the
/// per-source timeout.
fn client(app: &App) -> Result<reqwest::Client, String> {
    let mut b = reqwest::Client::builder()
        .timeout(Duration::from_secs(SOURCE_TIMEOUT_SECS))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.url().scheme() == "https" && attempt.previous().len() < 8 {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }));
    match super::errors::parse_proxy(&app.settings().proxy, Code::AppUpdateProxyBad) {
        Ok(Some(p)) => b = b.proxy(reqwest::Proxy::all(p).map_err(|e| e.to_string())?),
        Ok(None) => {}
        Err(e) => return Err(coded_string(&e)),
    }
    b.build().map_err(|e| e.to_string())
}

/// The error the card shows after every source failed. A bad signature wins over a stale mirror, which wins over "the
/// network was down"; the detail names every source so a China user can see which mirror was tried.
fn walk_error(failures: &[Attempt], sources: &[SourceSpec]) -> Coded {
    let tried = if failures.is_empty() {
        sources.iter().map(|s| s.label.as_str()).collect::<Vec<_>>().join(", ")
    } else {
        failures.iter().map(|f| format!("{}: {}", f.label, f.error.detail())).collect::<Vec<_>>().join("; ")
    };
    let gate_failures: Vec<(String, GateError)> = failures
        .iter()
        .filter_map(|f| match &f.error {
            AttemptError::Gate(g) => Some((f.label.clone(), g.clone())),
            AttemptError::Network(_) => None,
        })
        .collect();
    if !gate_failures.is_empty() {
        let chosen = final_error(gate_failures);
        let code = chosen.code();
        return Coded::new(code).with("detail", tried);
    }
    Coded::new(Code::AppUpdateUnreachable).with("detail", tried)
}

// ---- the last accepted manifest ------------------------------------------------------------------------------------

fn state_path(app: &App) -> PathBuf {
    app.ui_path.parent().map(|p| p.to_path_buf()).unwrap_or_default().join("updates").join("manifest-state.json")
}

/// The record of the newest manifest this client accepted. Unreadable or missing is simply "none".
/// Takes the same cross-process lock as a save while reading, so a reader on Windows cannot hold
/// the state file open across another check's atomic rename; the lock is optional so a read-only
/// folder still reads the old record.
pub fn load_state(app: &App) -> Option<AcceptedState> {
    load_state_locked(&state_path(app))
}

fn load_state_locked(path: &Path) -> Option<AcceptedState> {
    if !path.is_file() {
        return None;
    }
    let _lock = plinth_runtime::settings::lock_json_file(path).ok();
    load_state_at(path)
}

fn load_state_at(path: &Path) -> Option<AcceptedState> {
    let text = std::fs::read_to_string(path).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    AcceptedState::from_json(&v)
}

/// Async wrappers used by [`fetch`]: the lock wait and fsync happen inside `spawn_blocking` so a
/// competing check or slow disk never blocks a Tokio worker. Lock semantics, optional-lock read
/// fallback, monotonic supersedes and error reporting are the same as the sync functions.
async fn load_state_off_thread(path: PathBuf) -> Result<Option<AcceptedState>, String> {
    tokio::task::spawn_blocking(move || load_state_locked(&path)).await.map_err(|e| format!("the update state read task failed: {e}"))
}

async fn save_state_off_thread(path: PathBuf, state: AcceptedState) -> std::io::Result<()> {
    match tokio::task::spawn_blocking(move || save_state_at(&path, &state)).await {
        Ok(result) => result,
        Err(e) => Err(std::io::Error::other(format!("the update state save task failed: {e}"))),
    }
}

/// Keep the newest `{version, pub_date}` so a later start can recognise a replayed manifest. The
/// check-and-write runs under the state file's cross-process lock: it re-reads what is on disk
/// and writes only when `state` supersedes it under the replay order (later pub_date, then higher
/// version, then a digest upgrade), so concurrent checks cannot corrupt the file or regress the
/// recorded state. The write itself is a unique temp file + fsync + atomic rename.
pub fn save_state(app: &App, state: &AcceptedState) -> std::io::Result<()> {
    save_state_at(&state_path(app), state)
}

fn save_state_at(path: &Path, state: &AcceptedState) -> std::io::Result<()> {
    let _lock = plinth_runtime::settings::lock_json_file(path)?;
    if let Some(current) = load_state_at(path) {
        if !state.supersedes(&current) {
            return Ok(());
        }
    }
    let text = serde_json::to_vec_pretty(&state.to_json()).unwrap_or_default();
    plinth_runtime::settings::atomic_write_bytes(path, &text)
}

/// Whether the signed channel is enabled for this build (for the card's honesty line).
pub fn signed_channel() -> bool {
    crate::release::update_trust().enforced()
}

/// The time the last check ran, in the same form the Windows card keeps.
pub fn stamp_check(app: &App) {
    let mut ui = app.ui.lock().unwrap();
    ui["update_last_check_ms"] = json!(now_ms());
}

#[cfg(test)]
mod tests {
    use super::{load_state, load_state_off_thread, read_capped, save_state, save_state_off_thread, state_path, App};
    use plinth_core::appupdate::trust::{parse_pub_date, AcceptedState};
    use serde_json::Value;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Barrier,
    };

    fn accepted(version: &str, pub_date: &str, digest: Option<char>) -> AcceptedState {
        AcceptedState {
            version: version.into(),
            pub_date: pub_date.into(),
            pub_date_unix: parse_pub_date(pub_date).unwrap(),
            manifest_sha256: digest.map(|c| c.to_string().repeat(64)),
        }
    }

    fn temp_leftovers(dir: &std::path::Path) -> Vec<String> {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with(".plinth-write-") || n.ends_with(".tmp"))
            .collect()
    }

    #[test]
    fn state_is_written_atomically_with_a_unique_temp_and_never_regressed() {
        let dir = tempfile::tempdir().unwrap();
        let app = App::for_test(dir.path());
        let path = state_path(&app);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        // The old non-atomic writer used the fixed `<state>.json.tmp` path; a directory with that name must not block
        // the new unique-temp + rename write.
        std::fs::create_dir(path.with_extension("json.tmp")).unwrap();
        let older_same_date = accepted("0.2.5", "2026-05-20T12:00:00Z", Some('a'));
        let newer_same_date = accepted("0.3.0", "2026-05-20T12:00:00Z", Some('b'));
        let older_date = accepted("0.4.0", "2026-05-19T12:00:00Z", Some('c'));
        save_state(&app, &older_same_date).unwrap();
        assert_eq!(load_state(&app), Some(older_same_date.clone()));
        save_state(&app, &newer_same_date).unwrap();
        assert_eq!(load_state(&app), Some(newer_same_date.clone()));
        // A lower version at the same date, a lower date, and a same-version/date re-sign with another digest must
        // not replace the newer accepted record.
        save_state(&app, &older_same_date).unwrap();
        save_state(&app, &older_date).unwrap();
        let re_signed = accepted("0.3.0", "2026-05-20T12:00:00Z", Some('d'));
        save_state(&app, &re_signed).unwrap();
        assert_eq!(load_state(&app), Some(newer_same_date));
        let stored: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(stored["version"], "0.3.0");
        let leftovers = temp_leftovers(path.parent().unwrap());
        assert_eq!(leftovers, vec!["manifest-state.json.tmp".to_string()], "only the planted obstacle remains; the atomic writer leaves no temp file");
    }

    #[test]
    fn concurrent_state_saves_are_serialized_and_never_corrupt_or_regress_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let app = Arc::new(App::for_test(dir.path()));
        let current = accepted("0.3.0", "2026-05-20T12:00:00Z", Some('a'));
        let same_date_newer = accepted("0.3.1", "2026-05-20T12:00:00Z", Some('b'));
        let later_date = accepted("0.3.0", "2026-05-21T12:00:00Z", Some('c'));
        save_state(&app, &current).unwrap();
        let barrier = Arc::new(Barrier::new(5));
        let done = Arc::new(AtomicBool::new(false));
        std::thread::scope(|scope| {
            let reader_app = app.clone();
            let reader_barrier = barrier.clone();
            let reader_done = done.clone();
            let reader = scope.spawn(move || {
                reader_barrier.wait();
                let mut reads = 0usize;
                loop {
                    match load_state(&reader_app) {
                        Some(s) => {
                            assert!(s.pub_date_unix == parse_pub_date("2026-05-20T12:00:00Z").unwrap() || s.pub_date_unix == parse_pub_date("2026-05-21T12:00:00Z").unwrap());
                            reads += 1;
                        }
                        None => panic!("a concurrent save must never expose a torn, empty or half-written state file"),
                    }
                    if reader_done.load(Ordering::SeqCst) || reads >= 300 {
                        break;
                    }
                    std::thread::yield_now();
                }
                reads
            });
            let mut writers = Vec::new();
            for i in 0..4 {
                let writer_app = app.clone();
                let writer_barrier = barrier.clone();
                let state = match i % 3 {
                    0 => later_date.clone(),
                    1 => current.clone(),
                    _ => same_date_newer.clone(),
                };
                writers.push(scope.spawn(move || {
                    writer_barrier.wait();
                    for _ in 0..10 {
                        save_state(&writer_app, &state).unwrap();
                    }
                }));
            }
            for writer in writers {
                writer.join().unwrap();
            }
            done.store(true, Ordering::SeqCst);
            assert!(reader.join().unwrap() > 0, "the reader raced the writers");
        });
        assert_eq!(load_state(&app), Some(later_date), "the newest accepted state wins whichever thread saved last");
        let path = state_path(&app);
        let stored: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(stored["version"], "0.3.0");
        assert_eq!(stored["pub_date"], "2026-05-21T12:00:00Z");
        assert!(temp_leftovers(path.parent().unwrap()).is_empty(), "concurrent atomic writers leave no temp file behind");
    }

    fn hold_state_lock(path: &std::path::Path) -> (std::sync::mpsc::Sender<()>, std::thread::JoinHandle<()>) {
        use std::sync::mpsc;
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let path = path.to_path_buf();
        let holder = std::thread::spawn(move || {
            let held = plinth_runtime::settings::lock_json_file(&path).expect("the helper thread holds the state lock");
            ready_tx.send(()).unwrap();
            // A dropped sender or a panicking test also releases the helper promptly instead of holding for 2s.
            let _ = release_rx.recv_timeout(std::time::Duration::from_secs(2));
            drop(held);
        });
        ready_rx.recv().expect("the helper thread acquired the state lock");
        (release_tx, holder)
    }

    #[tokio::test(flavor = "current_thread")]
    async fn async_state_read_waiting_for_the_lock_does_not_block_the_tokio_worker() {
        let dir = tempfile::tempdir().unwrap();
        let app = App::for_test(dir.path());
        let path = state_path(&app);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let saved = accepted("0.3.0", "2026-05-20T12:00:00Z", Some('a'));
        save_state(&app, &saved).unwrap();
        let (release, holder) = hold_state_lock(&path);
        let mut read = Box::pin(load_state_off_thread(path.clone()));
        let timer_fired = tokio::select! {
            biased;
            result = &mut read => panic!("the async state read completed while the lock was still held: {result:?}"),
            _ = tokio::time::sleep(std::time::Duration::from_millis(80)) => true,
        };
        assert!(timer_fired, "a Tokio timer must run on the worker while the blocking state read waits for the lock");
        release.send(()).unwrap();
        assert_eq!(read.await.unwrap(), Some(saved));
        holder.join().unwrap();
    }

    #[tokio::test(flavor = "current_thread")]
    async fn async_state_save_waiting_for_the_lock_does_not_block_the_tokio_worker() {
        let dir = tempfile::tempdir().unwrap();
        let app = App::for_test(dir.path());
        let path = state_path(&app);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let current = accepted("0.3.0", "2026-05-20T12:00:00Z", Some('a'));
        let next = accepted("0.3.0", "2026-05-21T12:00:00Z", Some('b'));
        save_state(&app, &current).unwrap();
        let (release, holder) = hold_state_lock(&path);
        let mut save = Box::pin(save_state_off_thread(path.clone(), next.clone()));
        let timer_fired = tokio::select! {
            biased;
            result = &mut save => panic!("the async state save completed while the lock was still held: {result:?}"),
            _ = tokio::time::sleep(std::time::Duration::from_millis(80)) => true,
        };
        assert!(timer_fired, "a Tokio timer must run on the worker while the blocking state save waits for the lock");
        release.send(()).unwrap();
        save.await.unwrap();
        holder.join().unwrap();
        assert_eq!(load_state(&app), Some(next));
    }

    #[tokio::test]
    async fn async_state_error_mapping_and_optional_lock_fallback_are_preserved() {
        let dir = tempfile::tempdir().unwrap();
        let app = App::for_test(dir.path());
        let path = state_path(&app);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        // A directory at the lock path makes the blocking lock-open fail; the original OS error reaches the async caller.
        std::fs::create_dir(path.with_extension("json.lock")).unwrap();
        let state = accepted("0.3.0", "2026-05-20T12:00:00Z", Some('a'));
        let err = save_state_off_thread(path.clone(), state.clone()).await.unwrap_err();
        assert!(err.raw_os_error().is_some(), "the blocking lock-open error is passed through unchanged: {err}");
        // A raw state record is still readable through the async read when the optional lock cannot be opened.
        std::fs::write(&path, serde_json::to_vec(&state.to_json()).unwrap()).unwrap();
        assert_eq!(load_state_off_thread(path).await.unwrap(), Some(state));
    }

    #[tokio::test]
    async fn an_unbounded_streamed_manifest_is_refused_before_it_finishes() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let Ok((mut s, _)) = listener.accept().await else { return };
            let mut buf = [0u8; 1024];
            let _ = s.read(&mut buf).await;
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n").await;
            let _ = s.write_all(&vec![b'a'; 2048]).await;
            // Never finish the response: a client that buffers the whole body waits for EOF.
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
        });
        plinth_runtime::download::remote::init_tls();
        let resp = reqwest::Client::builder().no_proxy().build().unwrap().get(format!("http://{addr}/latest.json")).send().await.unwrap();
        let err = tokio::time::timeout(std::time::Duration::from_secs(2), read_capped(resp, 1024, "the manifest cap", "http://test"))
            .await
            .expect("the cap must stop the read, not wait for the response to end")
            .unwrap_err();
        assert!(err.contains("larger than"), "{err}");
    }
}
