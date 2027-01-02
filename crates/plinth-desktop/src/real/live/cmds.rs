//! Tauri commands of the Live page. The webview never sees an engine URL, port choice, command line or
//! credentials: it starts/stops a session, sends one audio unit (and optional frame) per call, receives
//! `live://event`, and clicks confirmation cards.

use super::super::state::{now_ms, App, TaskCtl};
use super::{engine, tools};
use plinth_engines::{
    adapter::{Progress, ProgressEvent},
    live_engine,
    Library as EngLibrary,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::{atomic::Ordering, Arc};
use tauri::{AppHandle, Emitter, Manager, State};

type A<'a> = State<'a, Arc<App>>;
type R<T> = Result<T, String>;

/// A reserved download record for one engine/model install. It is inserted as `starting` before
/// the slow hardware/library waits, so two quick clicks cannot both start and overwrite the same
/// record (Cancel would then miss one task). Dropping an uncommitted guard removes the placeholder.
struct DownloadSlotGuard {
    app: Arc<App>,
    key: String,
    armed: bool,
}

impl Drop for DownloadSlotGuard {
    fn drop(&mut self) {
        if self.armed {
            let mut rec = self.app.live.downloads.lock().unwrap_or_else(|p| p.into_inner());
            if rec.get(&self.key).is_some_and(|r| r.status == "starting") {
                rec.remove(&self.key);
            }
        }
    }
}

impl DownloadSlotGuard {
    fn commit(mut self, rec: tools::DownloadRec) {
        self.app.live.downloads.lock().unwrap_or_else(|p| p.into_inner()).insert(self.key.clone(), rec);
        self.armed = false;
    }
}

/// Reserves the slot for `key` atomically or waits for a concurrent reservation to become a real task.
async fn reserve_download_slot(app: &Arc<App>, key: &str, repo: &str, file: &str, bytes_total: u64) -> Result<std::result::Result<DownloadSlotGuard, Value>, String> {
    loop {
        enum Step { Starting, Running(Value), Take }
        let step = {
            let rec = app.live.downloads.lock().unwrap_or_else(|p| p.into_inner());
            match rec.get(key) {
                Some(r) if r.status == "starting" => Step::Starting,
                Some(r) if r.status == "running" && app.tasks.lock().unwrap_or_else(|p| p.into_inner()).contains_key(&r.task_id) => Step::Running(json!({ "status": "running", "task_id": r.task_id, "bytes_total": r.bytes_total })),
                _ => Step::Take,
            }
        };
        match step {
            Step::Starting => {
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                continue;
            }
            Step::Running(v) => return Ok(Err(v)),
            Step::Take => {}
        }
        enum Insert { Starting, Running(Value), Reserved(DownloadSlotGuard) }
        let inserted = {
            let mut rec = app.live.downloads.lock().unwrap_or_else(|p| p.into_inner());
            match rec.get(key) {
                Some(r) if r.status == "starting" => Insert::Starting,
                Some(r) if r.status == "running" && app.tasks.lock().unwrap_or_else(|p| p.into_inner()).contains_key(&r.task_id) => Insert::Running(json!({ "status": "running", "task_id": r.task_id, "bytes_total": r.bytes_total })),
                _ => {
                    let started = now_ms();
                    rec.insert(key.to_string(), tools::DownloadRec {
                        task_id: String::new(), key: key.to_string(), status: "starting".into(),
                        repo: repo.to_string(), file: file.to_string(), model_dir: None,
                        started_ms: started, bytes_done: 0, bytes_total, error: None, updated_ms: started,
                    });
                    Insert::Reserved(DownloadSlotGuard { app: app.clone(), key: key.to_string(), armed: true })
                }
            }
        };
        match inserted {
            Insert::Starting => { tokio::time::sleep(std::time::Duration::from_millis(25)).await; continue; }
            Insert::Running(v) => return Ok(Err(v)),
            Insert::Reserved(guard) => return Ok(Ok(guard)),
        }
    }
}

fn err(code: &str, detail: &str) -> String {
    json!({ "code": code, "params": { "detail": detail } }).to_string()
}

fn err_params(code: &str, params: Value) -> String {
    json!({ "code": code, "params": params }).to_string()
}

#[tauri::command]
pub async fn live_status(app: A<'_>) -> R<Value> {
    Ok(super::status(app.inner()).await)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LiveStartReq {
    #[serde(default = "default_mode")]
    input_mode: String,
    #[serde(default)]
    params: Value,
    #[serde(default)]
    conversation_id: Option<String>,
    #[serde(default)]
    stop_instance: Option<bool>,
    /// The call starts without a microphone (typing mode): no periodic audio units, only on-demand silent units when text or an event needs the model.
    #[serde(default)]
    typing: Option<bool>,
}

fn default_mode() -> String {
    "audio".to_string()
}

#[tauri::command]
pub async fn live_start(handle: AppHandle, app: A<'_>, req: LiveStartReq) -> R<Value> {
    let mut params = if req.params.is_null() { json!({}) } else { req.params };
    let stop_instance = req.stop_instance.or_else(|| params.get("stop_instance").and_then(Value::as_bool)).unwrap_or(false);
    if let Some(m) = params.as_object_mut() {
        m.remove("conversation_id");
        m.remove("stop_instance");
    }
    let result = super::start_with_options(app.inner(), &handle, &req.input_mode, &params, req.conversation_id.as_deref(), stop_instance).await;
    app.inner().live.typing.store(result.is_ok() && req.typing.unwrap_or(false), std::sync::atomic::Ordering::SeqCst);
    app.inner().live.typing_pending.store(false, std::sync::atomic::Ordering::SeqCst);
    app.inner().live.typing_nudges.store(0, std::sync::atomic::Ordering::SeqCst);
    result
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LiveHistoryReq {
    id: String,
}

#[tauri::command]
pub fn live_history_list(app: A<'_>) -> R<Value> {
    Ok(super::conversation::list(app.inner()))
}

#[tauri::command]
pub fn live_history_get(app: A<'_>, req: LiveHistoryReq) -> R<Value> {
    super::conversation::get(app.inner(), &req.id)
}

#[tauri::command]
pub fn live_history_delete(app: A<'_>, req: LiveHistoryReq) -> R<Value> {
    super::conversation::delete(app.inner(), &req.id)
}

#[tauri::command]
pub async fn live_stop(handle: AppHandle, app: A<'_>) -> R<Value> {
    Ok(super::stop(app.inner(), &handle).await)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LiveStopChoiceReq {
    #[serde(default)]
    keep_tasks: bool,
}

/// End from the page: ask "let it finish" or "stop" when tasks run. Unanswered cards are denied either way.
#[tauri::command]
pub async fn live_stop_choice(handle: AppHandle, app: A<'_>, req: LiveStopChoiceReq) -> R<Value> {
    Ok(super::stop_with_choice(app.inner(), &handle, req.keep_tasks).await)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LiveAudioReq {
    audio_base64: String,
    #[serde(default)]
    video_frame: Option<String>,
    /// True while the page's playback queue is playing the model's own voice on speakers.
    #[serde(default)]
    model_speaking: bool,
    /// True for recognised headphones: no speaker echo, so keep the microphone fully live.
    #[serde(default)]
    headphones: bool,
    /// Token of the approval card shown when this audio unit was captured; speech for an older token never counts.
    #[serde(default)]
    shown_token: Option<u64>,
    /// True when the page measured echo-cancelled residual below speech level even though the unit was gated
    /// to silence for the model: real quiet may count for the voice guard while gated loud audio stays unknown.
    #[serde(default)]
    voice_quiet: bool,
    /// Source of the attached frame: `screen` or `camera`. Only screen frames use detailed slices.
    #[serde(default)]
    video_mode: Option<String>,
}

#[tauri::command]
pub async fn live_append_audio(app: A<'_>, req: LiveAudioReq) -> R<Value> {
    super::append_audio_for_shown_video(app.inner(), &req.audio_base64, req.video_frame.as_deref(), req.model_speaking, req.headphones, req.voice_quiet, req.shown_token, req.video_mode.as_deref()).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LiveTextReq {
    text: String,
    #[serde(default)]
    video_frame: Option<String>,
    /// False when the microphone is on (the next mic unit drives the turn); true in typing mode (send one silent unit now).
    #[serde(default)]
    typing: bool,
    /// Token of the approval card shown when the text was sent; typed input for an older token never counts.
    #[serde(default)]
    shown_token: Option<u64>,
    /// Source of the attached frame: `screen` or `camera`. Only screen frames use detailed slices.
    #[serde(default)]
    video_mode: Option<String>,
}

/// A typed user turn: recorded as the user, sent into the session's input_event_slot as a standalone event, and in typing
/// mode followed by one on-demand silent unit. It counts as a spoken answer for the shown confirmation card.
#[tauri::command]
pub async fn live_send_text(app: A<'_>, req: LiveTextReq) -> R<Value> {
    super::send_text_for_shown_video(app.inner(), &req.text, req.video_frame.as_deref(), req.typing, req.shown_token, req.video_mode.as_deref()).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LiveTaskLineReq {
    #[serde(default)]
    id: Option<String>,
    text: String,
}

/// Adds a typed line to the running task card (Pi/ACP task or web search).
#[tauri::command]
pub async fn live_task_line(handle: AppHandle, app: A<'_>, req: LiveTaskLineReq) -> R<Value> {
    if req.id.as_ref().is_some_and(|id| id.is_empty() || id.chars().count() > 160 || id.chars().any(|c| c.is_control())) {
        return Err(err("live_task_line_invalid", "bad task id"));
    }
    if req.text.chars().count() > super::agent::report::TASK_MAX * 2 {
        return Err(err("live_task_line_invalid", "line too long"));
    }
    super::add_task_line(app.inner(), Some(&handle), req.id.as_deref(), &req.text).await.map_err(|code| {
        let (key, detail) = match code.as_str() {
            "no_running_task" => ("live_task_line_no_task", "no running task"),
            "task_stopping" | "task_not_running" => ("live_task_line_stopping", "task is stopping"),
            "too_many_lines" => ("live_task_line_too_many", "too many lines are already waiting"),
            "note_too_long" => ("live_task_line_too_long", "web-search line is too long"),
            "empty" => ("live_task_line_invalid", "empty line"),
            "too_long" => ("live_task_line_invalid", "line too long"),
            other => ("live_task_line_invalid", other),
        };
        err(key, detail)
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LiveSetTypingReq {
    typing: bool,
}

/// Tells the backend the attached call is in typing mode (no periodic microphone units).
#[tauri::command]
pub async fn live_set_typing(app: A<'_>, req: LiveSetTypingReq) -> R<Value> {
    app.inner().live.typing.store(req.typing, std::sync::atomic::Ordering::SeqCst);
    if !req.typing {
        app.inner().live.typing_pending.store(false, std::sync::atomic::Ordering::SeqCst);
        app.inner().live.typing_nudges.store(0, std::sync::atomic::Ordering::SeqCst);
    }
    Ok(json!({ "ok": true }))
}

#[tauri::command]
pub async fn live_barge_in(handle: AppHandle, app: A<'_>) -> R<Value> {
    Ok(super::barge_in(app.inner(), &handle).await)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LiveConfirmReq {
    id: String,
    #[serde(default)]
    allow: bool,
    #[serde(default)]
    offline_pilot: bool,
    /// The edited task text of an agent_task card.
    #[serde(default)]
    text: Option<String>,
}

#[tauri::command]
pub async fn live_confirm(handle: AppHandle, app: A<'_>, req: LiveConfirmReq) -> R<Value> {
    if req.id.is_empty() || req.id.len() > 80 || req.id.chars().any(|c| !c.is_ascii_alphanumeric() && c != '-') {
        return Err(err("live_invalid_confirmation", "bad confirmation id"));
    }
    if req.text.as_ref().is_some_and(|t| t.chars().count() > super::agent::report::TASK_MAX * 2) {
        return Err(err("live_agent_task_invalid", "task text too long"));
    }
    if let Some(res) = super::agent::try_confirm(app.inner(), &handle, &req.id, req.allow, req.text.as_deref()).await {
        return res;
    }
    tools::confirm(app.inner(), &handle, &req.id, req.allow, req.offline_pilot).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LiveConfirmShownReq {
    /// The approval card id currently shown on the page; absent/null when no approval card is shown.
    #[serde(default)]
    id: Option<String>,
    /// Token of this shown-card epoch; audio/typed input tagged for another token never counts for it.
    #[serde(default)]
    shown_token: Option<u64>,
}

/// Page report of the approval card currently shown (None when no approval card is shown or the page is hidden/left/
/// reloaded). Re-arms the voice guard and prompts the model only for this shown card.
#[tauri::command]
pub async fn live_confirm_shown(handle: AppHandle, app: A<'_>, req: LiveConfirmShownReq) -> R<Value> {
    let id = req.id.as_deref().filter(|s| !s.is_empty());
    if let Some(id) = id {
        if id.len() > 80 || id.chars().any(|c| !c.is_ascii_alphanumeric() && c != '-') {
            return Err(err("live_invalid_confirmation", "bad confirmation id"));
        }
    }
    // A hidden or minimized main window has no card on screen, even if the page still sends a report.
    let visible = handle.get_webview_window("main").map(|w| w.is_visible().unwrap_or(false) && !w.is_minimized().unwrap_or(false)).unwrap_or(false);
    let shown = if visible { id } else { None };
    super::vconfirm::report_shown_with_token(app.inner(), shown, req.shown_token).await;
    Ok(json!({ "ok": true, "shown": shown }))
}

#[tauri::command]
pub async fn live_component_status(app: A<'_>) -> R<Value> {
    Ok(engine::component_status(app.inner()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetupReq {
    /// A tier id of `engine::FIT_TIERS`; empty/absent picks an existing tier already on disk or the recommendation.
    #[serde(default)]
    tier: Option<String>,
}

/// One-click Live setup: fetch only what is missing (engine bundle for this GPU, model tier with
/// companions, Pi component, selected voice), verify it, configure Live and leave it ready to start.
/// Progress arrives on `task://progress` with kind `live_setup`; `download_cancel` stops it and a
/// later call resumes from the kept archive/partial files.
#[tauri::command]
pub async fn live_setup_start(handle: AppHandle, app: A<'_>, req: Option<SetupReq>) -> R<Value> {
    super::setup::start(app.inner().clone(), handle, req.and_then(|r| r.tier)).await.map_err(|e| e.to_json().to_string())
}

#[tauri::command]
pub async fn live_setup_status(app: A<'_>) -> R<Value> {
    Ok(super::setup::current_snapshot(app.inner()).unwrap_or(Value::Null))
}

struct LiveEngineProgress {
    ctl: Arc<TaskCtl>,
    handle: AppHandle,
    task: String,
    app: Arc<App>,
    key: String,
    spec: &'static live_engine::BundleSpec,
}

impl Progress for LiveEngineProgress {
    fn event(&self, ev: ProgressEvent) {
        let unpacking = ev.task.starts_with("unpack");
        let asset_size = self.spec.asset_size;
        let total = ev.total_bytes.unwrap_or(if unpacking { self.spec.unpacked_bytes } else { asset_size }).max(1);
        let step = if unpacking { "unpack" } else { "download" };
        let pct = if unpacking {
            0.85 + 0.15 * (ev.done_bytes as f64 / total as f64).min(1.0)
        } else {
            0.85 * (ev.done_bytes as f64 / asset_size.max(1) as f64).min(1.0)
        };
        if let Some(r) = self.app.live.downloads.lock().unwrap_or_else(|p| p.into_inner()).get_mut(&self.key) {
            if !unpacking {
                r.bytes_done = ev.done_bytes.min(asset_size);
            }
            r.updated_ms = now_ms();
        }
        let _ = self.handle.emit(
            "task://progress",
            json!({
                "task_id": self.task, "kind": "live_engine", "step": step, "state": "running",
                "pct": pct, "bytes_done": ev.done_bytes, "bytes_total": total,
                "rate_bps": 0, "message": ev.message, "ts_ms": now_ms(),
            }),
        );
    }

    fn cancelled(&self) -> bool {
        self.ctl.cancelled.load(Ordering::SeqCst)
    }
}

struct EngineDoneOnDrop(Arc<TaskCtl>);
impl Drop for EngineDoneOnDrop {
    fn drop(&mut self) {
        self.0.done.store(true, Ordering::SeqCst);
    }
}

/// Downloads and installs the pinned Plinth Live engine release (`v0.1.1`) into the active library's component folder.
/// Returns `{status:"started", task_id, bytes_total}`; progress arrives on `task://progress` with `kind: "live_engine"`,
/// and `download_cancel` with the task id cancels while keeping the partial archive for the next click to resume.
#[tauri::command]
pub async fn live_component_install(handle: AppHandle, app: A<'_>) -> R<Value> {
    let app = app.inner().clone();
    let hw = app.hardware().await;
    let support = live_engine::support(&hw);
    if !support.supported {
        return Err(err("live_component_unsupported", support.reason.unwrap_or("unsupported")));
    }
    let bundle = support.bundle.and_then(live_engine::BundleId::parse).unwrap_or(live_engine::BundleId::CudaHybrid);
    let spec = bundle.spec();
    if let Some(warning) = support.warning {
        // One short warning, not a refusal: the Vulkan bundle installs on AMD/Intel/older NVIDIA.
        app.log(&handle, "warn", "live", format!("Live engine bundle {} warning '{}'; installing anyway", bundle.id(), warning));
    }
    let guard = match reserve_download_slot(&app, "live-engine", live_engine::REPO, spec.asset_name, spec.asset_size).await? {
        Ok(guard) => guard,
        Err(running) => return Ok(running),
    };
    let root = app.library_root().await;
    let lib = EngLibrary::new(root.clone());
    if live_engine::status(&lib, &hw).installed {
        return Ok(json!({ "status": "present", "component": engine::component_status(&app) }));
    }
    let (task, ctl) = app.register_task("live-engine")?;
    let key = "live-engine".to_string();
    let started = now_ms();
    guard.commit(tools::DownloadRec {
        task_id: task.clone(),
        key: key.clone(),
        status: "running".into(),
        repo: live_engine::REPO.into(),
        file: spec.asset_name.into(),
        model_dir: None,
        started_ms: started,
        bytes_done: 0,
        bytes_total: spec.asset_size,
        error: None,
        updated_ms: started,
    });
    let out = json!({
        "status": "started", "task_id": task, "repo": live_engine::REPO,
        "bundle": bundle.id(), "warning": support.warning,
        "bytes_total": spec.asset_size, "file": spec.asset_name,
        "asset": { "name": spec.asset_name, "url": spec.asset_url, "size": spec.asset_size, "sha256": spec.asset_sha256 },
    });
    let options = live_engine::InstallOptions::with_settings(&app.settings());
    let (t2, key2) = (task.clone(), key.clone());
    tauri::async_runtime::spawn(async move {
        let _done = EngineDoneOnDrop(ctl.clone());
        let emit = |h: &AppHandle, state: &str, pct: f64, message: &str, error: Option<String>, component: Option<Value>| {
            let mut p = json!({ "task_id": t2, "kind": "live_engine", "step": if state == "done" { "done" } else { "download" }, "state": state, "pct": pct, "message": message, "ts_ms": now_ms() });
            if let Some(e) = error {
                p["error"] = json!(e);
            }
            if let Some(c) = component {
                p["component"] = c;
            }
            let _ = h.emit("task://progress", p);
        };
        emit(&handle, "running", 0.0, "Starting Live engine download", None, None);
        let (h2, t3, a2, key3, opt) = (handle.clone(), t2.clone(), app.clone(), key2.clone(), options);
        let result = tokio::task::spawn_blocking(move || {
            let lib = EngLibrary::new(root);
            let sink = LiveEngineProgress { ctl: ctl.clone(), handle: h2, task: t3, app: a2, key: key3, spec };
            live_engine::install_bundle(&lib, &sink, &opt, bundle)
        })
        .await;
        match result {
            Ok(Ok(st)) => {
                if let Some(r) = app.live.downloads.lock().unwrap_or_else(|p| p.into_inner()).get_mut(&key2) {
                    r.status = "done".into();
                    r.bytes_done = r.bytes_total;
                    r.model_dir = Some(st.dir.clone());
                    r.error = None;
                    r.updated_ms = now_ms();
                }
                app.log(&handle, "info", "live", format!("Live engine {} installed at {}", st.pinned_version, st.dir.display()));
                let component = engine::component_status(&app);
                emit(&handle, "done", 1.0, "Live engine ready", None, Some(component));
                let (clean_app, clean_handle) = (app.clone(), handle.clone());
                tauri::async_runtime::spawn(async move {
                    super::cleanup_superseded_engine_folders(&clean_app, Some(&clean_handle)).await;
                });
            }
            Ok(Err(plinth_engines::Error::Cancelled)) => {
                if let Some(r) = app.live.downloads.lock().unwrap_or_else(|p| p.into_inner()).get_mut(&key2) {
                    r.status = "cancelled".into();
                    r.error = None;
                    r.updated_ms = now_ms();
                }
                app.log(&handle, "warn", "live", "Live engine download cancelled; partial archive kept for resume");
                emit(&handle, "cancelled", 0.0, "Live engine download cancelled", None, None);
            }
            Ok(Err(e)) => {
                let msg = e.to_string();
                if let Some(r) = app.live.downloads.lock().unwrap_or_else(|p| p.into_inner()).get_mut(&key2) {
                    r.status = "failed".into();
                    r.error = Some(msg.clone());
                    r.updated_ms = now_ms();
                }
                app.log(&handle, "error", "live", format!("Installing Live engine failed: {msg}"));
                emit(&handle, "error", 0.0, &msg, Some(msg.clone()), None);
            }
            Err(e) => {
                let msg = format!("Live engine install task failed: {e}");
                if let Some(r) = app.live.downloads.lock().unwrap_or_else(|p| p.into_inner()).get_mut(&key2) {
                    r.status = "failed".into();
                    r.error = Some(msg.clone());
                    r.updated_ms = now_ms();
                }
                app.log(&handle, "error", "live", format!("Installing Live engine failed: {msg}"));
                emit(&handle, "error", 0.0, &msg, Some(msg.clone()), None);
            }
        }
    });
    Ok(out)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelVariantReq {
    /// `original` (the default) or `abliterated`.
    variant: String,
}

/// Remembers the Live model choice for the next call; the running call keeps the model it started with
/// and no downloaded model is removed when switching. Returns the fresh status.
#[tauri::command]
pub async fn live_set_model_variant(app: A<'_>, req: ModelVariantReq) -> R<Value> {
    let Some(variant) = super::engine::ModelVariant::parse(&req.variant) else {
        return Err(err_params("live_model_variant_unknown", json!({ "variant": req.variant })));
    };
    super::engine::remember_selected_model_variant(app.inner(), variant);
    Ok(super::status(app.inner()).await)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelDownloadReq {
    /// A tier id of `engine::FIT_TIERS` (`Q4_K_S` by default).
    #[serde(default)]
    tier: Option<String>,
}

/// One-click download of the Live model: the FIT file and the audio, vision, TTS and token2wav files from
/// `SC117/MiniCPM-o-5_5-FIT-GGUF`, through the shared downloader (source probe with mirror fallback, resume, SHA-256 check per file).
/// Progress comes on `task://progress` with `kind: "live_model"`; `download_cancel` with the task id stops it. A second call while one
/// runs answers the running task.
#[tauri::command]
pub async fn live_model_download(handle: AppHandle, app: A<'_>, req: Option<ModelDownloadReq>) -> R<Value> {
    let app = app.inner().clone();
    let variant = super::engine::selected_model_variant(&app);
    let guard = match reserve_download_slot(&app, "live-model-fit", variant.repo(), "", 0).await? {
        Ok(guard) => guard,
        Err(running) => return Ok(running),
    };
    let tier = req.and_then(|r| r.tier);
    let root = app.library_root().await;
    let layout = super::engine::configured_engine_dir(&app).0.as_deref().map(super::engine::resolve_layout).unwrap_or_default();
    let model_location = super::engine::locate_model(&app, &root, layout.root.as_deref());
    let dir_target = super::model::model_dir_for_repo(&root, variant.repo(), variant.revision());
    let mut reuse_dirs: Vec<std::path::PathBuf> = vec![dir_target.clone()];
    if let Some(loc) = &model_location {
        if loc.dir != dir_target {
            reuse_dirs.push(loc.dir.clone());
        }
    }
    // Both FIT choices share the same companion files: reuse verified companions from either
    // library folder or an engine-root model folder, never the other variant's main model.
    reuse_dirs.extend(super::model::companion_reuse_dirs(&root, layout.root.as_deref()));
    reuse_dirs.sort();
    reuse_dirs.dedup();
    let requested_tier = tier.as_deref().map(str::trim).filter(|t| !t.is_empty() && !t.eq_ignore_ascii_case("auto"));
    if let Some(loc) = model_location.as_ref().filter(|loc| super::engine::model_layout_problems_for(loc).is_empty()) {
        if let Some(file) = loc.file.as_ref() {
            let matches = match requested_tier {
                None => true,
                Some(id) => super::engine::fit_tier(id).is_some_and(|t| {
                    file.file_name().and_then(|n| n.to_str()) == Some(variant.tier_file(t))
                }),
            };
            if matches {
                if let Some(name) = file.file_name().and_then(|n| n.to_str()) {
                    super::engine::remember_selected_model(&app, name);
                    return Ok(json!({ "status": "present", "model_dir": loc.dir.display().to_string() }));
                }
            }
        }
    }
    let prefer_f16 = reuse_dirs.iter().any(|d| super::model::prefer_f16_companions(d));
    let plan = super::model::plan_fit_model_for_variant(&app, tier.as_deref(), prefer_f16, variant).await
        .map_err(|e| match super::model::tier_unavailable(&e) {
            Some(tier_id) => err_params("live_model_tier_unavailable", json!({ "tier": tier_id })),
            None => err("live_model_plan_failed", &e),
        })?;
    let dir = super::model::model_dir_for_repo(&root, &plan.repo, &plan.revision);
    if let Some(done) = super::model::finished_dir(&dir, &plan.main_file) {
        super::engine::remember_selected_model(&app, &plan.main_file);
        return Ok(json!({ "status": "present", "model_dir": done.display().to_string() }));
    }
    let extras: Vec<std::path::PathBuf> = reuse_dirs.into_iter().filter(|d| *d != dir).collect();
    let (plan_reuse, root_reuse, dir_reuse) = (plan.clone(), root.clone(), dir.clone());
    let skip = tokio::task::spawn_blocking(move || {
        let reuse = super::model::reuse_existing_with_dirs(&root_reuse, &dir_reuse, &extras, &plan_reuse);
        if reuse.missing_files == 0 {
            if let Some(prefix) = plan_reuse.stage_prefix.as_deref() {
                let _ = super::model::stage_companions(&dir_reuse, prefix, &plan_reuse.files, &plan_reuse.main_file);
            }
        }
        reuse.skip
    })
    .await
    .map_err(|e| err("live_model_plan_failed", &e.to_string()))?;
    if let Some(done) = super::model::finished_dir(&dir, &plan.main_file) {
        if super::model::staged_companions_complete(&root, &dir, &plan) {
            super::engine::remember_selected_model(&app, &plan.main_file);
            return Ok(json!({ "status": "present", "model_dir": done.display().to_string() }));
        }
    }
    let (task, ctl) = app.register_task("live")?;
    let key = plan.record_key.clone().unwrap_or_else(|| "live-model-fit".to_string());
    let started = super::super::state::now_ms();
    guard.commit(tools::DownloadRec {
        task_id: task.clone(),
        key: key.clone(),
        status: "running".into(),
        repo: plan.repo.clone(),
        file: plan.main_file.clone(),
        model_dir: None,
        started_ms: started,
        bytes_done: 0,
        bytes_total: plan.total_bytes,
        error: None,
        updated_ms: started,
    });
    let out = json!({ "status": "started", "task_id": task, "repo": plan.repo, "source": plan.source, "bytes_total": plan.total_bytes, "files": plan.files.len() });
    let (t2, ctl2, dir2, main_file) = (task.clone(), ctl.clone(), dir.clone(), plan.main_file.clone());
    let root_dl = root.clone();
    tauri::async_runtime::spawn(async move {
        let result = super::model::download_live_model_with_skip(app.clone(), handle.clone(), t2.clone(), ctl2.clone(), plan, Some(root_dl), skip).await;
        let done = result.as_ref().ok().cloned().or_else(|| super::model::finished_dir(&dir2, &main_file));
        let ok = done.as_ref().is_some_and(|d| super::model::model_present_with(d, &main_file));
        let cancelled = ctl2.cancelled.load(std::sync::atomic::Ordering::SeqCst);
        if let Some(r) = app.live.downloads.lock().unwrap_or_else(|p| p.into_inner()).get_mut(&key) {
            r.status = if ok { "done" } else if cancelled { "cancelled" } else { "failed" }.to_string();
            r.updated_ms = super::super::state::now_ms();
            if ok {
                r.bytes_done = r.bytes_total;
                r.model_dir = done.clone();
                r.error = None;
            } else {
                r.error = result.err().filter(|_| !cancelled);
            }
        }
        if ok {
            super::engine::remember_selected_model(&app, &main_file);
        }
        ctl2.done.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    Ok(out)
}


#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VoiceReq {
    id: String,
}

/// Saves the preset voice chosen before a call starts. The built-in `default` stays the fallback;
/// an unknown id is refused instead of being stored.
#[tauri::command]
pub async fn live_set_voice(app: A<'_>, req: VoiceReq) -> R<Value> {
    if !super::voices::is_known_voice(&req.id) {
        return Err(err("live_voice_unknown", &req.id));
    }
    {
        let session = app.inner().live.session.lock().await;
        if session.as_ref().is_some_and(|s| !s.closed.load(Ordering::SeqCst)) {
            return Err(err("live_call_active", &req.id));
        }
    }
    super::voices::remember_selected_voice(app.inner(), &req.id);
    Ok(super::status(app.inner()).await)
}

/// Downloads the pinned voice files on demand through the shared downloader (configured endpoints,
/// ModelScope and source order), verifying each file's exact size and SHA-256. Progress arrives on
/// `task://progress` with kind `live_voice`; a running download answers its task instead of starting a second.
#[tauri::command]
pub async fn live_voice_download(handle: AppHandle, app: A<'_>, req: VoiceReq) -> R<Value> {
    let app = app.inner().clone();
    let Some(preset) = super::voices::find_voice(&req.id) else {
        return Err(err("live_voice_unknown", &req.id));
    };
    let main_file = format!("{}/{}", preset.id, super::voices::VOICE_PROMPT_CACHE);
    let total = super::voices::total_bytes(preset);
    let key = format!("live-voice-{}", preset.id);
    let guard = match reserve_download_slot(&app, &key, super::voices::VOICE_REPO, &main_file, total).await? {
        Ok(guard) => guard,
        Err(running) => return Ok(running),
    };
    let root = app.library_root().await;
    let dir = super::voices::voice_dir(&root, preset.id);
    // A present file is only skipped after a full size + SHA-256 check: a same-size corrupt cache
    // must still go through the downloader, which replaces it with verified bytes.
    let dir_check = dir.clone();
    let check = tokio::task::spawn_blocking(move || super::voices::check_voice_dir(&dir_check, preset))
        .await
        .map_err(|e| e.to_string())?;
    if check == super::voices::VoiceCheck::Ready {
        super::voices::remember_selected_voice(&app, preset.id);
        return Ok(json!({ "status": "present", "voice": preset.id }));
    }
    let (task, ctl) = app.register_task("live")?;
    let started = super::super::state::now_ms();
    guard.commit(tools::DownloadRec {
        task_id: task.clone(),
        key: key.clone(),
        status: "running".into(),
        repo: super::voices::VOICE_REPO.into(),
        file: main_file,
        model_dir: None,
        started_ms: started,
        bytes_done: 0,
        bytes_total: total,
        error: None,
        updated_ms: started,
    });
    let out = json!({
        "status": "started", "task_id": task, "voice": preset.id,
        "repo": super::voices::VOICE_REPO, "bytes_total": total,
    });
    let (t2, ctl2, key2, id2) = (task.clone(), ctl.clone(), key.clone(), preset.id);
    tauri::async_runtime::spawn(async move {
        let result = super::voices::download_voice(app.clone(), handle.clone(), t2.clone(), ctl2.clone(), id2).await;
        let ok = result.is_ok();
        let cancelled = ctl2.cancelled.load(Ordering::SeqCst);
        if let Some(r) = app.live.downloads.lock().unwrap_or_else(|p| p.into_inner()).get_mut(&key2) {
            r.status = if ok { "done" } else if cancelled { "cancelled" } else { "failed" }.to_string();
            r.updated_ms = super::super::state::now_ms();
            if ok {
                r.bytes_done = r.bytes_total;
                r.model_dir = result.as_ref().ok().cloned();
                r.error = None;
            } else {
                r.error = result.err().filter(|_| !cancelled);
            }
        }
        ctl2.done.store(true, Ordering::SeqCst);
    });
    Ok(out)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LivePathsReq {
    #[serde(default)]
    engine_dir: Option<String>,
    #[serde(default)]
    model_dir: Option<String>,
}

#[tauri::command]
pub async fn live_set_paths(handle: AppHandle, app: A<'_>, req: LivePathsReq) -> R<Value> {
    // Same gate as superseded-engine cleanup, so a newly chosen folder cannot be deleted by a
    // cleanup that snapshotted the old choice.
    let _paths = app.inner().live.path_gate.lock().await;
    super::set_paths(app.inner(), req.engine_dir.as_deref(), req.model_dir.as_deref());
    let _ = handle;
    Ok(super::status(app.inner()).await)
}
