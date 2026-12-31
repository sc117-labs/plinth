//! Tauri commands of the Live page. The webview never sees an engine URL, port choice, command line or
//! credentials: it starts/stops a session, sends one audio unit (and optional frame) per call, receives
//! `live://event`, and clicks confirmation cards.

use super::super::state::App;
use super::{engine, tools};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;
use tauri::{AppHandle, State};

type A<'a> = State<'a, Arc<App>>;
type R<T> = Result<T, String>;

fn err(code: &str, detail: &str) -> String {
    json!({ "code": code, "params": { "detail": detail } }).to_string()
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
pub struct LiveAudioReq {
    audio_base64: String,
    #[serde(default)]
    video_frame: Option<String>,
    /// True while the page's playback queue is playing the model's own voice.
    #[serde(default)]
    model_speaking: bool,
}

#[tauri::command]
pub async fn live_append_audio(app: A<'_>, req: LiveAudioReq) -> R<Value> {
    super::append_audio_with_speaking(app.inner(), &req.audio_base64, req.video_frame.as_deref(), req.model_speaking).await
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
}

/// A typed user turn: recorded as the user, sent into the session's input_event_slot as a standalone event, and in typing
/// mode followed by one on-demand silent unit. It counts as a spoken answer for the newest confirmation card.
#[tauri::command]
pub async fn live_send_text(app: A<'_>, req: LiveTextReq) -> R<Value> {
    super::send_text(app.inner(), &req.text, req.video_frame.as_deref(), req.typing).await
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

#[tauri::command]
pub async fn live_component_status(app: A<'_>) -> R<Value> {
    Ok(engine::component_status(app.inner()))
}

/// The engine component has no release to download yet (`sc117-labs/plinth-live-engine`); the page says so and points at the folder field.
#[tauri::command]
pub async fn live_component_install() -> R<Value> {
    Err(err("live_component_not_available", "Live engine component download is not included in this pilot; use PLINTH_LIVE_ENGINE_DIR or Settings → Live engine folder"))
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
    {
        let rec = app.live.downloads.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(r) = rec.get("live-model-fit").filter(|r| r.status == "running" && app.tasks.lock().unwrap_or_else(|p| p.into_inner()).contains_key(&r.task_id)) {
            return Ok(json!({ "status": "running", "task_id": r.task_id, "bytes_total": r.bytes_total }));
        }
    }
    let tier = req.and_then(|r| r.tier);
    let plan = super::model::plan_fit_model(&app, tier.as_deref()).await.map_err(|e| err("live_model_plan_failed", &e))?;
    let root = app.library_root().await;
    let dir = super::model::model_dir_for_repo(&root, &plan.repo, &plan.revision);
    if let Some(done) = super::model::finished_dir(&dir, &plan.main_file) {
        return Ok(json!({ "status": "present", "model_dir": done.display().to_string() }));
    }
    let (task, ctl) = app.register_task("live")?;
    let key = plan.record_key.clone().unwrap_or_default();
    app.live.downloads.lock().unwrap_or_else(|p| p.into_inner()).insert(
        key.clone(),
        tools::DownloadRec {
            task_id: task.clone(),
            key: key.clone(),
            status: "running".into(),
            repo: plan.repo.clone(),
            file: plan.main_file.clone(),
            model_dir: None,
            started_ms: super::super::state::now_ms(),
            bytes_done: 0,
            bytes_total: plan.total_bytes,
            error: None,
            updated_ms: super::super::state::now_ms(),
        },
    );
    let out = json!({ "status": "started", "task_id": task, "repo": plan.repo, "source": plan.source, "bytes_total": plan.total_bytes, "files": plan.files.len() });
    let (t2, ctl2, dir2, main_file) = (task.clone(), ctl.clone(), dir.clone(), plan.main_file.clone());
    tauri::async_runtime::spawn(async move {
        let result = super::model::download_live_model(app.clone(), handle.clone(), t2.clone(), ctl2.clone(), plan).await;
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
        ctl2.done.store(true, std::sync::atomic::Ordering::SeqCst);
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
    super::set_paths(app.inner(), req.engine_dir.as_deref(), req.model_dir.as_deref());
    let _ = handle;
    Ok(super::status(app.inner()).await)
}
