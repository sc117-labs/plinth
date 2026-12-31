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
    super::start_with_options(app.inner(), &handle, &req.input_mode, &params, req.conversation_id.as_deref(), stop_instance).await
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
}

#[tauri::command]
pub async fn live_append_audio(app: A<'_>, req: LiveAudioReq) -> R<Value> {
    super::append_audio(app.inner(), &req.audio_base64, req.video_frame.as_deref()).await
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

/// Release component download is reserved for the follow-up; the pilot uses a local dev folder.
#[tauri::command]
pub async fn live_component_install() -> R<Value> {
    Err(err("live_component_not_available", "Live engine component download is not included in this pilot; use PLINTH_LIVE_ENGINE_DIR or Settings → Live engine folder"))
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
