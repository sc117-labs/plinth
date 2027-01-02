//! Plinth Live (MiniCPM-o 5.5 local pilot): engine lifecycle, Rust-held `/backend` WebSocket,
//! audio/frame IPC bridge and the tool/confirmation state. All traffic is loopback-only.

pub mod agent;
pub mod cmds;
pub mod conversation;
pub mod engine;
pub mod hybrid;
pub mod model;
pub mod setup;
pub mod speech;
pub mod tools;
pub mod vconfirm;
pub mod voices;
pub mod websearch;

#[cfg(test)]
mod tests;

use crate::real::state::{now_ms, App};
use base64::Engine as _;
use serde_json::{json, Value};
use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering},
        Arc,
    },
    time::Duration,
};
use tauri::{AppHandle, Emitter};

pub struct Live {
    pub engine: tokio::sync::Mutex<Option<engine::LiveEngine>>,
    pub session: tokio::sync::Mutex<Option<engine::LiveSession>>,
    pub confirms: std::sync::Mutex<tools::ConfirmState>,
    pub downloads: std::sync::Mutex<HashMap<String, tools::DownloadRec>>,
    /// Running/recent web_search tasks shown as cards (elapsed, steps, added lines, stop/cancel state).
    pub web_tasks: std::sync::Mutex<HashMap<String, websearch::WebTask>>,
    /// The one-click setup task snapshot: progress, failure and the last Pi result, so a reloaded page finds it again.
    pub setup: std::sync::Mutex<Option<Value>>,
    /// Serializes starting the one-click setup task so two quick clicks cannot both pass the
    /// running-task check and start two runners.
    pub setup_start: std::sync::Mutex<()>,
    /// Text of the reply being spoken, with the session generation it belongs to.
    pub spoken: std::sync::Mutex<(u64, String)>,
    /// Short memory of recent answers/tool calls for a context_full handoff to a fresh session.
    pub recent_turns: std::sync::Mutex<VecDeque<String>>,
    pub recent_tools: std::sync::Mutex<VecDeque<String>>,
    /// Recent user utterances from local captions for the context_full fallback summary.
    pub recent_user: std::sync::Mutex<VecDeque<String>>,
    /// True between a context_full close and the replacement session (socket-close noise is ignored).
    pub renewing: AtomicBool,
    /// True after the user interrupted the current spoken reply; remaining spoken chunks are dropped until the next user turn.
    pub barge_suppress: AtomicBool,
    /// The call started without a microphone (typing mode): units are sent only when a text or an upstream event needs the model.
    pub typing: AtomicBool,
    /// A typed turn was sent and the model has not answered yet; if a unit commits without speech or a tool call, a bounded
    /// silent nudge lets it answer instead of leaving the typed text unanswered.
    pub typing_pending: AtomicBool,
    pub typing_nudges: AtomicU8,
    /// Remaining screen-sharing units that should request detailed vision slices after a user
    /// question (a typed turn, or speech followed by one quiet unit). Low detail (1 slice) otherwise.
    pub screen_detail: AtomicU8,
    pub gen: AtomicU64,
    /// The agent bridge (ACP connections to the user's coding agents). Outlives a call.
    pub agent: agent::Hub,
    /// Spoken answers to confirmation cards: speech heard, cards open (confirm).
    pub voice: vconfirm::VoiceState,
    /// Local user speech captions (VAD + shared recognizer) and the model-playback gate for them.
    pub speech: speech::SpeechBridge,
    /// Serializes changing the chosen engine folder (`live_engine_dir`) with superseded-folder
    /// cleanup, so cleanup's protected-path snapshot and removal cannot interleave a new choice.
    pub path_gate: tokio::sync::Mutex<()>,
    /// The selected Live prompt snapshot of the current call, so a context-full renewal keeps the prompt the call
    /// started with and a selection change applies to the next call.
    pub call_prompt: std::sync::Mutex<String>,
}

impl Live {
    pub fn new() -> Self {
        Live {
            engine: tokio::sync::Mutex::new(None),
            session: tokio::sync::Mutex::new(None),
            confirms: std::sync::Mutex::new(tools::ConfirmState::default()),
            downloads: std::sync::Mutex::new(HashMap::new()),
            web_tasks: std::sync::Mutex::new(HashMap::new()),
            setup: std::sync::Mutex::new(None),
            setup_start: std::sync::Mutex::new(()),
            spoken: std::sync::Mutex::new((0, String::new())),
            recent_turns: std::sync::Mutex::new(VecDeque::new()),
            recent_tools: std::sync::Mutex::new(VecDeque::new()),
            recent_user: std::sync::Mutex::new(VecDeque::new()),
            renewing: AtomicBool::new(false),
            barge_suppress: AtomicBool::new(false),
            typing: AtomicBool::new(false),
            typing_pending: AtomicBool::new(false),
            typing_nudges: AtomicU8::new(0),
            screen_detail: AtomicU8::new(0),
            gen: AtomicU64::new(0),
            agent: agent::Hub::new(),
            voice: vconfirm::VoiceState::default(),
            speech: speech::SpeechBridge::new(),
            path_gate: tokio::sync::Mutex::new(()),
            call_prompt: std::sync::Mutex::new(String::new()),
        }
    }
}

impl Default for Live {
    fn default() -> Self {
        Self::new()
    }
}

fn coded(code: &str, detail: &str) -> String {
    json!({ "code": code, "params": { "detail": detail } }).to_string()
}

fn emit(handle: &AppHandle, v: Value) {
    let _ = handle.emit("live://event", v);
}

/// Removes a staged preset-voice overlay unless ownership was transferred to a launched engine.
struct VoiceOverlayGuard(Option<PathBuf>);

impl VoiceOverlayGuard {
    fn take(&mut self) -> Option<PathBuf> {
        self.0.take()
    }
}

impl Drop for VoiceOverlayGuard {
    fn drop(&mut self) {
        if let Some(root) = self.0.take() {
            voices::remove_overlay(&root);
        }
    }
}

pub fn component_installed(app: &App) -> bool {
    let (dir, _) = engine::configured_engine_dir(app);
    dir.as_deref().and_then(engine::resolve_server_exe).is_some()
}

/// Best-effort cleanup of superseded managed Live engine version folders (for example the v0.1.0
/// folder left by 0.2.8). The engine module enforces the narrow rules: only after a current pinned
/// bundle is installed and verified, only folders with a matching Plinth `live-engine` receipt
/// under `components/live-engine/<version>/`, never current versions or arbitrary files. Here the
/// user's chosen engine folder and the executable of a running/held engine are passed as protected
/// paths so such a folder is never removed while in use. Failures are ignored and never block Live.
pub async fn cleanup_superseded_engine_folders(app: &Arc<App>, handle: Option<&AppHandle>) {
    let root = app.library_root().await;
    cleanup_superseded_engine_folders_at(app, handle, root).await;
}

/// The same cleanup against one explicit library root, so a one-click setup keeps using the
/// library it planned with even if the active library changes while the task runs.
pub async fn cleanup_superseded_engine_folders_at(app: &Arc<App>, handle: Option<&AppHandle>, root: PathBuf) {
    // Hold the path-change gate through snapshot and removal: `live_set_paths` takes the same
    // gate, so a folder chosen while cleanup runs cannot be snapshotted as unprotected and deleted.
    let _paths = app.live.path_gate.lock().await;
    let (override_dir, _) = engine::configured_dir_override(app);
    let running_exe = { app.live.engine.lock().await.as_ref().map(|e| e.exe.clone()) };
    let mut protected = Vec::new();
    if let Some(dir) = override_dir {
        protected.push(dir);
    }
    if let Some(exe) = running_exe {
        protected.push(exe);
    }
    let lib = plinth_engines::Library::new(root);
    let removed = tokio::task::spawn_blocking(move || plinth_engines::live_engine::cleanup_superseded_versions(&lib, &protected))
        .await
        .unwrap_or_default();
    if !removed.is_empty() {
        if let Some(h) = handle {
            app.log(
                h,
                "info",
                "live",
                format!("Removed superseded Live engine folder(s): {}", removed.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ")),
            );
        }
    }
}

/// Everything the Live page shows before a session starts: engine/model availability, the single-card
/// parameter defaults and the live session state.
pub async fn status(app: &Arc<App>) -> Value {
    let component = engine::component_status(app);
    let root = app.library_root().await;
    let layout = engine::configured_engine_dir(app).0.as_deref().map(engine::resolve_layout).unwrap_or_default();
    let variant = engine::selected_model_variant(app);
    let model_status = match engine::locate_model(app, &root, layout.root.as_deref()) {
        None => {
            let missing: Vec<&str> = match variant {
                engine::ModelVariant::Original => vec![engine::FIT_MODEL_FILE, engine::LEGACY_FIT_MODEL_FILE, engine::MODEL_FILE],
                engine::ModelVariant::Abliterated => vec![engine::ABLITERATED_FIT_MODEL_FILE],
            };
            json!({
                "installed": false, "source": "none", "dir": null, "file": null, "model_file": null, "kind": null,
                "variant": variant.id(), "missing": missing,
            })
        }
        Some(loc) => {
            let missing = engine::model_layout_problems_for(&loc);
            // Only the selected variant's own main file counts here: never fall back to the
            // original file when the abliterated choice has no file yet (or vice versa).
            let selected = loc.file.clone();
            let installed = missing.is_empty() && selected.is_some();
            json!({
                "installed": installed,
                "source": loc.source,
                "dir": loc.dir.display().to_string(),
                "file": selected.as_ref().and_then(|p| p.file_name()).and_then(|n| n.to_str()),
                "model_file": selected.as_ref().map(|p| p.display().to_string()),
                "kind": selected.as_ref().map(|p| engine::model_kind_of(p)),
                "variant": loc.variant.id(),
                "file_variant": selected.as_ref().map(|p| engine::model_file_variant(p)),
                "missing": missing,
            })
        }
    };
    let voices_status = voices::status_json(app, &root);
    let hw = app.hardware().await;
    let setup_status = setup::summary(app, &root, &hw, &component, &model_status, &voices_status);
    // The hybrid engine runs on GPU0 only, so the page names GPU0 (not the card that happens to have the most free memory).
    let hybrid = component["kind"].as_str() == Some("hybrid");
    let bundle = engine::bundle_for_engine(&hw, component["dir"].as_str().map(std::path::Path::new));
    let model_file_for_plan = model_status["model_file"].as_str().map(std::path::PathBuf::from);
    let mut defaults = hybrid
        .then(|| engine::plan_params(&hw, &json!({ "gpu_index": 0 })).ok())
        .flatten()
        .unwrap_or_else(|| engine::plan_params_for_model(&hw, &json!({}), bundle, model_file_for_plan.as_deref()).unwrap_or_else(|e| json!({ "error": e })));
    // the context Auto would pick now, and the choices of the picker
    let headroom = engine::context_headroom_mib(&hw);
    let card_total = engine::context_card_total_mib(&hw);
    if defaults.is_object() {
        defaults["context"] = json!(engine::auto_context_for(bundle, headroom, card_total));
        defaults["context_auto"] = json!(true);
        defaults["context_choices"] = json!(engine::CONTEXT_CHOICES);
        defaults["context_headroom_mib"] = json!(headroom);
        defaults["context_cost"] = json!({ "fixed_mib": engine::CONTEXT_FIXED_MIB, "bytes_per_token": engine::CONTEXT_BYTES_PER_TOKEN });
    }
    let (engine_alive, engine_port, engine_pid, poly_pid, poly_port, engine_kind, engine_params, engine_model) = {
        let mut e = app.live.engine.lock().await;
        match e.as_mut() {
            Some(eng) => (eng.alive(), eng.port, eng.pid, eng.poly_pid, eng.poly_port, eng.kind, eng.params.clone(), eng.model.display().to_string()),
            None => (false, 0, 0, None, None, component["kind"].as_str().unwrap_or("llama_cpp"), Value::Null, String::new()),
        }
    };
    let session_info = {
        let s = app.live.session.lock().await;
        s.as_ref().map(|s| json!({
            "active": !s.closed.load(Ordering::SeqCst),
            "input_mode": s.input_mode,
            "port": s.port,
            "model": s.model.display().to_string(),
            "conversation_id": s.conversation_id,
            "generation": s.generation,
        }))
    };
    json!({
        "engine": {
            "component": component,
            "kind": engine_kind,
            "running": engine_alive,
            "port": engine_port,
            "pid": engine_pid,
            "poly_pid": poly_pid,
            "poly_port": poly_port,
            "params": engine_params,
            "model": engine_model,
        },
        "model": model_status,
        "model_variant": variant.id(),
        "model_variants": engine::ModelVariant::ALL.iter().map(|v| json!({
            "id": v.id(),
            "repo": v.repo(),
            "default_file": v.default_file(),
        })).collect::<Vec<_>>(),
        "model_tiers": engine::tiers_json_for(&hw, variant),
        "voices": voices_status,
        "session": session_info,
        "defaults": defaults,
        "setup": setup_status,
        "confirm_generation": tools::confirm_generation(app),
        "downloads": tools::native_downloads_json(app)["downloads"].clone(),
        "web_tasks": websearch::snapshot_json(app),
        "privacy": {
            "loopback_only": true,
            "audio_saved": false,
            "frames_saved": false,
            "logs_media": false,
        },
    })
}

async fn wait_health_owned(app: &Arc<App>, port: u16, gen: u64, timeout: Duration) -> Result<(), String> {
    let url = format!("http://127.0.0.1:{port}/health");
    let deadline = tokio::time::Instant::now() + timeout;
    let mut last = String::new();
    loop {
        if app.live.gen.load(Ordering::SeqCst) != gen {
            return Err("cancelled".into());
        }
        {
            let mut e = app.live.engine.lock().await;
            if let Some(eng) = e.as_mut() {
                if !eng.alive() {
                    return Err("llama-omni-server exited during startup".into());
                }
            } else {
                return Err("cancelled".into());
            }
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(format!("llama-omni-server did not answer /health in time{}", if last.is_empty() { String::new() } else { format!(": {last}") }));
        }
        match app.http.get(&url).timeout(Duration::from_secs(2)).send().await {
            Ok(r) if r.status().is_success() => return Ok(()),
            Ok(r) => last = format!("HTTP {}", r.status()),
            Err(e) => last = e.to_string(),
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

async fn stop_current(app: &Arc<App>, handle: Option<&AppHandle>, reason: &str, notify: bool) -> bool {
    stop_current_choice(app, handle, reason, notify, None).await
}

async fn stop_current_choice(app: &Arc<App>, handle: Option<&AppHandle>, reason: &str, notify: bool, task_choice: Option<bool>) -> bool {
    app.live.speech.stop_and_wait(Duration::from_millis(900)).await;
    flush_reply(app).await;
    app.live.gen.fetch_add(1, Ordering::SeqCst);
    stop_owned_session_engine(app, handle, reason, notify, task_choice).await
}

async fn stop_owned_session_engine(app: &Arc<App>, handle: Option<&AppHandle>, reason: &str, notify: bool, task_choice: Option<bool>) -> bool {
    app.live.renewing.store(false, Ordering::SeqCst);
    app.live.barge_suppress.store(false, Ordering::SeqCst);
    app.live.speech.stop();
    app.live.typing.store(false, Ordering::SeqCst);
    app.live.typing_pending.store(false, Ordering::SeqCst);
    app.live.typing_nudges.store(0, Ordering::SeqCst);
    // Apply an explicit hang-up choice before the session is taken away, so a kept search can never
    // observe a dead session while its keep flag is not set yet.
    if let (Some(h), Some(keep)) = (handle, task_choice) {
        agent::on_call_end_choice(app, h, keep);
        if keep {
            websearch::keep_running(app);
        } else {
            websearch::cancel_running(app, Some(h), true);
        }
        let _ = tools::expire_confirmations(app, h, reason);
    }
    let had_session = {
        let s = app.live.session.lock().await.take();
        let had = s.is_some();
        if let Some(s) = s {
            s.stop();
        }
        had
    };
    // Keep the engine slot locked while announcing and killing so a concurrent start/exit always
    // sees the owned processes until kill_owned has finished with them.
    let mut engine_slot = app.live.engine.lock().await;
    let had_engine = engine_slot.is_some();
    if let Some(h) = handle {
        if task_choice.is_none() {
            cancel_call_work(app, h, reason);
        }
        if notify {
            // Emit as soon as the session is stopped; the page closes microphone/camera/screen now,
            // before waiting for the two child processes to exit.
            emit(h, json!({ "type": "live.stopped", "reason": reason }));
        }
    }
    #[cfg(test)]
    {
        app.cross_test_gate("live_after_stopped_before_kill").await;
    }
    // A running Pi task may be using the Live engine's chat endpoint. Ending the voice call keeps
    // that engine until Pi finishes, then releases it if no new call has taken over the slot.
    // Retain the engine while a Pi task on the Live model is active for an explicit/kept call end or
    // a replacement start; a kept Pi task must not lose its model under a new call.
    let keep_for_pi = matches!(reason, "stopped" | "session_replaced") && app.live.agent.has_live_model_run();
    if keep_for_pi {
        let engine_gen = engine_slot.as_ref().map(|e| e.generation);
        let app2 = app.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(500)).await;
                if !app2.live.agent.has_live_model_run() {
                    break;
                }
            }
            if app2.live.session.lock().await.is_some() {
                return;
            }
            let mut slot = app2.live.engine.lock().await;
            if slot.as_ref().map(|e| e.generation) == engine_gen {
                if let Some(mut e) = slot.take() {
                    e.kill_owned().await;
                }
            }
        });
    } else if let Some(mut e) = engine_slot.take() {
        e.kill_owned().await;
    }
    drop(engine_slot);
    had_session || had_engine
}

/// Kills only the engine this generation started if it is still stored; never touches another
/// generation's engine.
async fn kill_started_generation(app: &Arc<App>, gen: u64) {
    let mut slot = app.live.engine.lock().await;
    if slot.as_ref().is_some_and(|e| e.generation == gen) {
        if let Some(mut e) = slot.take() {
            e.kill_owned().await;
        }
    }
}

/// A reply arrives in pieces: the text is in `response.spoken.delta` steps, and the `full_text` of
/// each `response.spoken.end` covers only that unit. Returns the whole reply once it ends (the same
/// rule the page uses for captions).
pub fn collect_reply(app: &Arc<App>, gen: u64, event: &Value) -> Option<String> {
    let ty = event["type"].as_str().unwrap_or("");
    if ty != "response.spoken.delta" && ty != "response.spoken.end" {
        return None;
    }
    let mut spoken = app.live.spoken.lock().unwrap_or_else(|p| p.into_inner());
    if spoken.0 != gen {
        *spoken = (gen, String::new());
    }
    if ty == "response.spoken.delta" {
        for step in event["steps"].as_array().into_iter().flatten() {
            if step["kind"] == "text" {
                spoken.1.push_str(step["text"].as_str().unwrap_or(""));
            }
        }
        return None;
    }
    if matches!(event["reason"].as_str(), Some("slot_eos" | "tts_pad")) {
        return None;
    }
    let full = event["full_text"].as_str().unwrap_or("");
    let mut text = std::mem::take(&mut spoken.1);
    if !full.is_empty() && (text.trim().is_empty() || full.starts_with(&text)) {
        text = full.to_string();
    } else if !text.ends_with(full) {
        text.push_str(full);
    }
    (!text.trim().is_empty()).then_some(text)
}

/// Keeps a reply for the context recap and in the saved conversation.
pub async fn record_reply(app: &Arc<App>, gen: u64, text: &str) {
    note_recent_turn(app, text);
    let cid = app.live.session.lock().await.as_ref().filter(|s| s.generation == gen).map(|s| s.conversation_id.clone());
    if let Some(cid) = cid {
        conversation::append_entry(app, &cid, "assistant", text, None, None);
    }
}

/// Saves the part of a reply already spoken when its session has just closed (a dropped socket
/// removes the session from the slot before the page can end the call).
pub(super) async fn flush_reply_for_conversation(app: &Arc<App>, gen: u64, conversation_id: &str) {
    if conversation_id.is_empty() {
        return;
    }
    let text = {
        let mut spoken = app.live.spoken.lock().unwrap_or_else(|p| p.into_inner());
        if spoken.0 != gen {
            return;
        }
        std::mem::take(&mut spoken.1)
    };
    if !text.trim().is_empty() {
        note_recent_turn(app, &text);
        conversation::append_entry(app, conversation_id, "assistant", &text, None, None);
    }
}

/// Keeps the part already spoken when the user cuts a reply off or ends the call.
async fn flush_reply(app: &Arc<App>) {
    let (gen, text) = {
        let mut spoken = app.live.spoken.lock().unwrap_or_else(|p| p.into_inner());
        (spoken.0, std::mem::take(&mut spoken.1))
    };
    if !text.trim().is_empty() {
        record_reply(app, gen, &text).await;
    }
}

pub fn note_recent_turn(app: &Arc<App>, text: &str) {
    let capped: String = text.trim().chars().take(240).collect();
    if capped.is_empty() {
        return;
    }
    let mut q = app.live.recent_turns.lock().unwrap_or_else(|p| p.into_inner());
    q.push_back(capped);
    while q.len() > 5 {
        q.pop_front();
    }
}

pub fn note_recent_user(app: &Arc<App>, text: &str) {
    let capped: String = text.trim().chars().take(240).collect();
    if capped.is_empty() {
        return;
    }
    let mut q = app.live.recent_user.lock().unwrap_or_else(|p| p.into_inner());
    q.push_back(capped);
    while q.len() > 8 {
        q.pop_front();
    }
}

pub fn note_recent_tool(app: &Arc<App>, text: &str) {
    let capped: String = text.trim().chars().take(180).collect();
    if capped.is_empty() {
        return;
    }
    let mut q = app.live.recent_tools.lock().unwrap_or_else(|p| p.into_inner());
    q.push_back(capped);
    while q.len() > 6 {
        q.pop_front();
    }
}

/// Brief recap sent in the system segments of the replacement session after context_full.
/// It carries recent answer points and ongoing tasks; old confirmations are already invalid.
pub fn build_context_summary(app: &Arc<App>) -> String {
    let turns: Vec<String> = app.live.recent_turns.lock().unwrap_or_else(|p| p.into_inner()).iter().cloned().collect();
    let tools_recent: Vec<String> = app.live.recent_tools.lock().unwrap_or_else(|p| p.into_inner()).iter().cloned().collect();
    let user_recent: Vec<String> = app.live.recent_user.lock().unwrap_or_else(|p| p.into_inner()).iter().cloned().collect();
    let mut parts: Vec<String> = Vec::new();
    if !user_recent.is_empty() {
        parts.push(format!("最近用户说：\n- {}", user_recent.join("\n- ")));
    }
    if !turns.is_empty() {
        parts.push(format!("最近回答要点：\n- {}", turns.join("\n- ")));
    }
    if !tools_recent.is_empty() {
        parts.push(format!("最近工具调用：\n- {}", tools_recent.join("\n- ")));
    }
    let mut tasks: Vec<String> = Vec::new();
    {
        let downloads = app.live.downloads.lock().unwrap_or_else(|p| p.into_inner());
        for d in downloads.values().filter(|d| d.status == "running") {
            tasks.push(format!("模型下载 {} 仍在进行", d.file));
        }
    }
    {
        let inst = app.instance.lock().unwrap();
        if matches!(inst.state, "starting" | "running") {
            tasks.push(format!("本地推理模型 {} 正在运行", inst.file));
        }
    }
    {
        let confirms = app.live.confirms.lock().unwrap_or_else(|p| p.into_inner());
        if !confirms.pending.is_empty() {
            tasks.push(format!("有 {} 个等待屏幕确认的操作；旧确认卡已作废，需要时请重新发起工具调用", confirms.pending.len()));
        }
    }
    tasks.push("Pilot 引擎保持运行，上一段会话仅因上下文已满而关闭".to_string());
    parts.push(format!("进行中的任务：\n- {}", tasks.join("\n- ")));
    let out = format!(
        "这是因上下文已满而自动续接的新会话（不是用户重新开始）。以下是简短前情，请延续对话，不要重复已经完成的步骤：\n{}",
        parts.join("\n")
    );
    out.chars().take(1100).collect()
}

async fn connect_and_wait_created(port: u16, init: Value) -> Result<(engine::BackendClient, Value), String> {
    let mut client = engine::connect_backend(port, init).await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        match tokio::time::timeout_at(deadline, client.events.recv()).await {
            Ok(Some(ev)) if ev["type"] == "session.created" => return Ok((client, ev)),
            Ok(Some(ev)) if ev["type"] == "session.closed" => {
                let reason = ev["reason"].as_str().unwrap_or("closed").to_string();
                for t in client.tasks { t.abort(); }
                return Err(format!("replacement session closed: {reason}"));
            }
            Ok(Some(_)) => continue,
            Ok(None) => {
                for t in client.tasks { t.abort(); }
                return Err("replacement socket closed before session.created".into());
            }
            Err(_) => {
                for t in client.tasks { t.abort(); }
                return Err("replacement session did not answer within 30s".into());
            }
        }
    }
}

/// Handles session.closed reason=context_full: opens a fresh /backend session on the same engine
/// with a short recap, keeps the engine and browser capture alive, expires old confirmation cards and
/// tells the page to show a notice instead of an error/disconnect.
pub async fn renew_after_context_full(app: &Arc<App>, handle: &AppHandle, gen: u64) {
    app.live.speech.flush_and_wait(Duration::from_millis(1500)).await;
    app.live.speech.on_barge_in();
    flush_reply(app).await;
    let old = {
        let mut slot = app.live.session.lock().await;
        match slot.as_ref() {
            Some(s) if s.generation == gen => slot.take(),
            _ => None,
        }
    };
    let Some(old) = old else { app.live.renewing.store(false, Ordering::SeqCst); return; };
    let input_mode = old.input_mode.clone();
    let conversation_id = old.conversation_id.clone();
    let model = old.model.clone();
    old.stop();
    if app.live.gen.load(Ordering::SeqCst) != gen {
        app.live.renewing.store(false, Ordering::SeqCst);
        return;
    }
    let (port, max_tokens, engine_alive) = {
        let mut e = app.live.engine.lock().await;
        match e.as_mut() {
            Some(eng) => (eng.port, eng.params["max_spoken_tokens"].as_u64().unwrap_or(24) as u32, eng.alive()),
            None => (0, 24, false),
        }
    };
    if !engine_alive {
        app.live.renewing.store(false, Ordering::SeqCst);
        cancel_call_work(app, handle, "context_renew_failed");
        emit(handle, json!({ "type": "live.context_renew_failed", "detail": "the Pilot engine is no longer running" }));
        return;
    }
    emit(handle, json!({ "type": "live.context_renewing" }));
    tools::expire_confirmations(app, handle, "context_full");
    let summary = conversation::recap_for(app, &conversation_id).unwrap_or_else(|| build_context_summary(app));
    let root = app.library_root().await;
    // The running engine's voice, not the current picker value: a detached call can outlive a reload
    // while the selection changes, and renewal must keep the reference the engine was launched with.
    let engine_voice = { app.live.engine.lock().await.as_ref().and_then(|eng| eng.voice_id.clone()) };
    let voice_ref_b64 = engine_voice.as_deref().and_then(|id| voices::reference_b64(&root, id).ok());
    let call_prompt = app.live.call_prompt.lock().unwrap_or_else(|p| p.into_inner()).clone();
    // Give the server a moment to release the old single active session after the close frame.
    tokio::time::sleep(Duration::from_millis(350)).await;
    let mut init = match voice_ref_b64.as_deref() {
        Some(ref_b64) => engine::session_init_message_with_voice_prompt(&input_mode, max_tokens, Some(&summary), Some(ref_b64), Some(&call_prompt)),
        None => engine::session_init_message_with_context_prompt(&input_mode, max_tokens, Some(&summary), Some(&call_prompt)),
    };
    agent::augment_session_init(app, &mut init).await;
    let mut last_err = String::new();
    for attempt in 0..3u32 {
        if app.live.gen.load(Ordering::SeqCst) != gen {
            app.live.renewing.store(false, Ordering::SeqCst);
            return;
        }
        match connect_and_wait_created(port, init.clone()).await {
            Ok((client, created)) => {
                if app.live.gen.load(Ordering::SeqCst) != gen || app.live.session.lock().await.is_some() {
                    for t in client.tasks { t.abort(); }
                    app.live.renewing.store(false, Ordering::SeqCst);
                    return;
                }
                let engine::BackendClient { tx, events, mut tasks } = client;
                let app_events = app.clone();
                let handle_events = handle.clone();
                tasks.push(tokio::spawn(async move {
                    let mut events = events;
                    while let Some(ev) = events.recv().await {
                        tools::handle_server_event(app_events.clone(), handle_events.clone(), gen, ev).await;
                    }
                }));
                let session = engine::LiveSession {
                    generation: gen,
                    input_mode: input_mode.clone(),
                    conversation_id: conversation_id.clone(),
                    tx,
                    tasks,
                    input_seq: Arc::new(AtomicU64::new(0)),
                    closed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                    model: model.clone(),
                    port,
                };
                {
                    let mut slot = app.live.session.lock().await;
                    if app.live.gen.load(Ordering::SeqCst) != gen || slot.is_some() {
                        drop(slot);
                        session.stop();
                        app.live.renewing.store(false, Ordering::SeqCst);
                        return;
                    }
                    *slot = Some(session);
                    // Emit while holding the session lock so a concurrent stop's live.stopped cannot overtake these.
                    emit(handle, created);
                    app.live.renewing.store(false, Ordering::SeqCst);
                    emit(handle, json!({
                        "type": "live.context_renewed",
                        "reason": "context_full",
                        "attempt": attempt + 1,
                        "summary": summary,
                    }));
                }
                return;
            }
            Err(e) => {
                last_err = e;
                tokio::time::sleep(Duration::from_millis(700 * (attempt as u64 + 1))).await;
            }
        }
    }
    app.live.renewing.store(false, Ordering::SeqCst);
    cancel_call_work(app, handle, "context_renew_failed");
    emit(handle, json!({ "type": "live.context_renew_failed", "detail": last_err }));
}

/// The one cancel path for a call that is ending, whatever ended it (explicit Stop, window hide, a
/// new start, a terminal backend session.closed / WebSocket disconnect, engine exit, failed renewal):
/// withdraws pending agent cards and cancels active work_task runs/processes, then expires every
/// Live confirmation card. Never answers a pending approval as allowed.
/// Adds one user line to the running task: a Pi/ACP task in the agent hub, or a running web_search task.
/// `task_id` selects a specific card; without it the current task (hub run first, else latest web search) gets it.
pub async fn add_task_line(app: &Arc<App>, handle: Option<&AppHandle>, task_id: Option<&str>, line: &str) -> Result<Value, String> {
    let line = agent::report::normalize_task(line).map_err(|e| e.to_string())?;
    let hub_match = match task_id {
        Some(id) => app.live.agent.runs().into_iter().any(|r| r.active() && r.id == id),
        None => app.live.agent.active_run().is_some(),
    };
    if hub_match {
        return app.live.agent.add_line(task_id, &line);
    }
    websearch::add_line(app, handle, task_id, &line).await
}

pub(super) fn cancel_call_work(app: &Arc<App>, handle: &AppHandle, reason: &str) {
    agent::on_call_end(app, handle);
    // Implicit/replacement call end preserves searches the user already chose to keep; only an
    // explicit Stop (hang-up choice, card Stop or voice stop all) cancels kept searches.
    websearch::cancel_running(app, Some(handle), false);
    let _ = tools::expire_confirmations(app, handle, reason);
}

/// Stops one task by id (a task card's Stop button), or every running task when no id is given
/// (voice stop all). Unrelated cards stay running.
pub async fn stop_task(app: &Arc<App>, handle: Option<&AppHandle>, id: Option<&str>) -> bool {
    match id {
        Some(id) => {
            if app.live.agent.stop_run(id).await {
                return true;
            }
            websearch::cancel_task(app, handle, id)
        }
        None => {
            let hub = app.live.agent.stop().await;
            let web = websearch::cancel_running(app, handle, true) > 0;
            hub || web
        }
    }
}

pub async fn stop(app: &Arc<App>, handle: &AppHandle) -> Value {
    stop_current(app, Some(handle), "stopped", true).await;
    status(app).await
}

/// Explicit End from the page: `keep_tasks = true` lets running tasks finish (engine held only while a
/// Pi task still needs it), `false` (the default) stops every running task. Pending cards are always denied.
pub async fn stop_with_choice(app: &Arc<App>, handle: &AppHandle, keep_tasks: bool) -> Value {
    stop_current_choice(app, Some(handle), "stopped", true, Some(keep_tasks)).await;
    status(app).await
}

pub async fn stop_owned_inner(app: &Arc<App>, handle: &AppHandle) -> bool {
    stop_current(app, Some(handle), "pilot_offline", true).await
}

/// Window close-to-tray hides the window but keeps the webview alive: stop Live first so the page
/// receives live.stopped (and closes its capture) and the Pilot engine releases its VRAM.
pub fn stop_for_window_hide(app: &Arc<App>, handle: &AppHandle) {
    app.live.voice.page_hidden();
    let (app, handle) = (app.clone(), handle.clone());
    tauri::async_runtime::spawn(async move {
        let _ = stop(&app, &handle).await;
    });
}

/// Commit a started session atomically with the cancel generation: holding the session lock across
/// the check, store and live.started emit guarantees a concurrent stop never leaves a stored session
/// whose live.started arrives after live.stopped, and a late stop cancels this session completely.
pub(super) async fn install_started_session(
    app: &Arc<App>, handle: &AppHandle, gen: u64, session: engine::LiveSession, started_event: Value,
) -> Result<(), ()> {
    let mut slot = app.live.session.lock().await;
    if app.live.gen.load(Ordering::SeqCst) != gen || slot.is_some() {
        drop(slot);
        session.stop();
        if app.live.gen.load(Ordering::SeqCst) != gen {
            kill_started_generation(app, gen).await;
        }
        return Err(());
    }
    *slot = Some(session);
    app.live.screen_detail.store(0, Ordering::SeqCst);
    emit(handle, started_event);
    Ok(())
}

fn vram_conflict_error(inst: &crate::real::state::Instance) -> String {
    let model = if inst.name.trim().is_empty() { inst.file.clone() } else { inst.name.clone() };
    json!({
        "code": "live_vram_conflict",
        "params": {
            "model": model,
            "detail": format!("the running model {model} and the Pilot cannot fit together; stop it first or pass stop_instance=true"),
        }
    }).to_string()
}

fn pilot_fit_conflict(app: &Arc<App>, root: &Path, model_path: &Path, hw: &plinth_runtime::HardwareProfile) -> Option<String> {
    let files = super::qeng::model_files(model_path).ok()?;
    let adapter = super::engine::adapter(app, root);
    let facts = super::hw::engine_facts(hw);
    let report = plinth_engines::fit::check(
        &adapter, &files, &plinth_engines::types::LaunchOptions::default(),
        plinth_engines::types::PresetId::Balanced, &facts,
    );
    (!report.fits && report.code.as_deref() == Some("not_enough_vram")).then_some(report.message)
}

pub async fn start(app: &Arc<App>, handle: &AppHandle, input_mode: &str, overrides: &Value) -> Result<Value, String> {
    start_with_options(app, handle, input_mode, overrides, None, false).await
}

pub async fn start_with_options(
    app: &Arc<App>, handle: &AppHandle, input_mode: &str, overrides: &Value,
    requested_conversation: Option<&str>, stop_instance: bool,
) -> Result<Value, String> {
    // The caller may still pass audio or omni; sessions always open in omni so camera and screen
    // can be switched mid-call and units may carry zero or one frame.
    let _ = input_mode;
    let input_mode = "omni";
    let (engine_dir, _) = engine::configured_engine_dir(app);
    let engine_dir = engine_dir.ok_or_else(|| coded("live_engine_missing", ""))?;
    let layout = engine::resolve_layout(&engine_dir);
    let exe = layout.server_exe.clone().ok_or_else(|| coded("live_engine_missing", ""))?;
    let hybrid_mode = layout.poly_exe.is_some();
    let root = app.library_root().await;
    let model_loc = engine::locate_model(app, &root, layout.root.as_deref()).ok_or_else(|| coded("live_model_missing", ""))?;
    let model_dir = model_loc.dir.clone();
    let model_path = model_loc.file.clone().or_else(|| engine::select_model_file_for(&model_dir, model_loc.variant)).ok_or_else(|| coded("live_model_missing", &model_dir.display().to_string()))?;
    let missing = engine::model_layout_problems_for(&model_loc);
    if !missing.is_empty() {
        return Err(coded("live_model_incomplete", &missing.join(", ")));
    }
    if !model_path.is_file() {
        return Err(coded("live_model_missing", &model_path.display().to_string()));
    }
    // A preset voice is chosen before the call and must be present with its pinned size and SHA-256.
    let selected_voice = voices::selected_voice(app);
    let voice_preset = if selected_voice == voices::VOICE_DEFAULT { None } else { voices::find_voice(&selected_voice) };
    if let Some(p) = voice_preset {
        let dir = voices::voice_dir(&root, p.id);
        // Hashing a 190-302 MB cache yields; a Stop or window hide during it bumps live.gen.
        // Remember the generation across the wait so a cancelled start does not later reserve a
        // fresh one and launch an engine.
        let gen_before_check = app.live.gen.load(Ordering::SeqCst);
        let check = tokio::task::spawn_blocking(move || voices::check_voice_dir(&dir, p)).await.map_err(|e| coded("live_voice_invalid", &e.to_string()))?;
        if app.live.gen.load(Ordering::SeqCst) != gen_before_check {
            return Err(coded("live_start_cancelled", ""));
        }
        match check {
            voices::VoiceCheck::Ready => {}
            voices::VoiceCheck::Missing => return Err(coded("live_voice_missing", p.id)),
            voices::VoiceCheck::Invalid(detail) => return Err(coded("live_voice_invalid", &detail)),
        }
    }
    // Validate input parameters before stopping an existing engine or reading free VRAM.
    // "auto" (or nothing) for the context is worked out below from the memory that is free then; the rest is checked now
    let mut checked = overrides.clone();
    if engine::context_is_auto(overrides) {
        if let Some(m) = checked.as_object_mut() {
            m.remove("context");
        }
    }
    let tower_reserve_mib = if hybrid_mode { hybrid::tower_reserve_for_model(&model_path) } else { hybrid::TOWER_RESERVE_MIB };
    if hybrid_mode {
        hybrid::plan_params_with_tower(Some(1_000_000.0), &checked, tower_reserve_mib).map_err(|e| coded("live_invalid_params", &e))?;
    } else {
        engine::validate_overrides(&checked).map_err(|e| coded("live_invalid_params", &e))?;
    }
    // Stop only processes this app started; a foreign engine or port is never touched. This happens
    // after input validation and before reading GPU0 free memory so an old engine still holding VRAM
    // cannot make the new start fail with a false "not enough VRAM" error.
    // A running Pi task may be using the retained Live engine for its model requests. Starting a
    // new call would replace/kill that engine and break the still-running task, so wait for it.
    if app.live.agent.has_live_model_run() {
        return Err(coded("live_agent_pi_busy", "Pi is still using the Live engine for its task; wait for it to finish or stop Pi first"));
    }
    // Validate/load the conversation before stopping the old engine, and remember a deployed model
    // that may block calling the Pilot back.
    let (conversation_id, existing_conversation) = conversation::load_or_new(app, requested_conversation)?;
    let recap = existing_conversation.as_ref().map(conversation::build_recap).filter(|r| !r.trim().is_empty());
    // Read the selected prompt for this call now; renewal reuses this snapshot instead of reading it again.
    let call_prompt = super::chats::prompts::active_prompt(app, super::chats::prompts::PromptMode::Live).await;
    let mut running_instance = {
        let inst = app.instance.lock().unwrap();
        matches!(inst.state, "starting" | "running").then(|| inst.clone())
    };
    // Stage the preset voice overlay before stopping the current engine: when this drive cannot
    // hard-link large files, the current voice/call keeps running and the error says why. The
    // overlay removes itself on every failure or cancellation below until an engine owns it.
    let mut overlay_guard = VoiceOverlayGuard(None);
    let mut launch_model = model_path.clone();
    if let Some(p) = voice_preset {
        let cache = voices::voice_dir(&root, p.id).join(voices::VOICE_PROMPT_CACHE);
        let overlay_seq = app.seq.fetch_add(1, Ordering::SeqCst);
        match voices::prepare_overlay(&model_path, p.id, &cache, overlay_seq) {
            Ok(ov) => {
                launch_model = ov.model_path.clone();
                overlay_guard.0 = Some(ov.root);
            }
            Err(e) => {
                let (code, detail) = match e {
                    voices::VoiceStageError::Unlinkable(d) => ("live_voice_unlinkable", d),
                    voices::VoiceStageError::Failed(d) => ("live_voice_stage_failed", d),
                };
                return Err(coded(code, &detail));
            }
        }
    }
    // Re-check right before ending the old call: a Pi task may have started while the conversation,
    // voice overlay or speech stop was awaited.
    if app.live.agent.has_live_model_run() {
        return Err(coded("live_agent_pi_busy", "Pi is still using the Live engine for its task; wait for it to finish or stop Pi first"));
    }
    // Reserve this start's generation before stopping the old engine or any async probe. A stop
    // after this point increments live.gen, so every later stage sees it and exits without starting.
    app.live.speech.stop_and_wait(Duration::from_millis(900)).await;
    let gen = app.live.gen.fetch_add(1, Ordering::SeqCst) + 1;
    app.live.barge_suppress.store(false, Ordering::SeqCst);
    app.live.screen_detail.store(0, Ordering::SeqCst);
    flush_reply(app).await;
    stop_owned_session_engine(app, Some(handle), "session_replaced", false, None).await;
    if app.live.gen.load(Ordering::SeqCst) != gen {
        return Err(coded("live_start_cancelled", ""));
    }
    // A Pi task started in the tiny gap before the old session was stopped keeps the old engine;
    // refuse the new start rather than launching a second engine over the kept task's model.
    if app.live.agent.has_live_model_run() {
        return Err(coded("live_agent_pi_busy", "Pi is still using the Live engine for its task; wait for it to finish or stop Pi first"));
    }
    if stop_instance && running_instance.is_some() {
        if let Err(u) = super::engine::stop_instance(app, handle).await {
            return Err(coded("live_deploy_stop_failed", &u.plain()));
        }
        running_instance = None;
    }
    let hw = app.refresh_hardware().await;
    #[cfg(test)]
    {
        app.cross_test_gate("live_start_after_hardware").await;
    }
    if app.live.gen.load(Ordering::SeqCst) != gen {
        return Err(coded("live_start_cancelled", ""));
    }
    // Auto context: the longest length that fits the VRAM free now (a table of estimates in engine.rs); a chosen length is used as it is
    let headroom = engine::context_headroom_mib(&hw);
    let card_total = engine::context_card_total_mib(&hw);
    let bundle = engine::bundle_for_engine(&hw, Some(&engine_dir));
    let auto_context = engine::context_is_auto(overrides).then(|| engine::auto_context_for(bundle, headroom, card_total));
    let mut with_context = checked.clone();
    if let Some(c) = auto_context {
        if !with_context.is_object() {
            with_context = json!({});
        }
        with_context["context"] = json!(c);
    }
    let overrides = &with_context;
    let mut eff = if hybrid_mode {
        let manual = overrides.get("max_vram_mib").and_then(Value::as_u64).unwrap_or(0) > 0;
        if manual {
            hybrid::plan_params_with_tower(None, overrides, tower_reserve_mib).map_err(|e| coded(if e.starts_with("GPU free") { "live_hybrid_vram_too_low" } else { "live_invalid_params" }, &e))?
        } else {
            let value = hybrid::gpu0_free_for_start().await.map_err(|e| coded("live_hybrid_vram_too_low", &e))?;
            #[cfg(test)]
            {
                app.cross_test_gate("live_start_after_gpu_free_read").await;
            }
            if app.live.gen.load(Ordering::SeqCst) != gen {
                return Err(coded("live_start_cancelled", ""));
            }
            match hybrid::plan_params_with_tower(Some(value), overrides, tower_reserve_mib) {
                Ok(v) => v,
                Err(e) if e.starts_with("GPU free") => {
                    if let Some(inst) = running_instance.as_ref() {
                        return Err(vram_conflict_error(inst));
                    }
                    return Err(coded("live_hybrid_vram_too_low", &e));
                }
                Err(e) => return Err(coded("live_invalid_params", &e)),
            }
        }
    } else {
        let eff = engine::plan_params_for_model(&hw, overrides, bundle, Some(&model_path)).map_err(|e| coded("live_invalid_params", &e))?;
        if let Some(inst) = running_instance.as_ref() {
            if pilot_fit_conflict(app, &root, &model_path, &hw).is_some() {
                return Err(vram_conflict_error(inst));
            }
        }
        eff
    };
    eff["context_auto"] = json!(auto_context.is_some());
    eff["context_warning"] = json!(engine::context_warning_for(eff["context"].as_u64().unwrap_or(0), headroom));
    if app.live.gen.load(Ordering::SeqCst) != gen {
        return Err(coded("live_start_cancelled", ""));
    }
    let temp_dir = engine::temp_root_for(app, gen);
    if let Some(base) = temp_dir.parent() { let _ = std::fs::remove_dir_all(base); }
    std::fs::create_dir_all(temp_dir.join("output")).map_err(|e| coded("live_start_failed", &e.to_string()))?;
    let voice_root = overlay_guard.0.clone();
    let voice_id_for_engine = if selected_voice == voices::VOICE_DEFAULT { None } else { Some(selected_voice.clone()) };
    let port: u16;
    let pid: u32;
    if hybrid_mode {
        emit(handle, json!({
            "type": "live.status", "state": "starting_engine",
            "port": eff["http_port"].as_u64().unwrap_or(0),
            "pid": 0, "params": eff, "started_ms": now_ms(),
        }));
        let launched = match hybrid::launch(app, handle, &layout, &launch_model, &eff, &temp_dir, gen, voice_root.clone(), voice_id_for_engine.clone()).await {
            Ok(v) => {
                overlay_guard.take();
                v
            }
            Err(e) => {
                let _ = std::fs::remove_dir_all(&temp_dir);
                if e == hybrid::CANCELLED || app.live.gen.load(Ordering::SeqCst) != gen {
                    return Err(coded("live_start_cancelled", ""));
                }
                emit(handle, json!({ "type": "live.failed", "code": "live_engine_start_failed", "detail": e }));
                return Err(coded("live_engine_start_failed", &e));
            }
        };
        port = launched.http_port;
        pid = launched.server_pid;
        {
            let (a, h) = (app.clone(), handle.clone());
            tokio::spawn(async move { hybrid::supervise(a, h, gen).await; });
        }
    } else {
        #[cfg(test)]
        {
            app.cross_test_gate("live_pure_before_register").await;
        }
        // Resolve the Vulkan device before taking the engine lock: the probe has a bounded
        // deadline but must not hold up Stop/quit while it runs.
        let eff = engine::prepare_vulkan_params(&exe, &eff);
        let (spawned_port, pid_value) = {
            let mut slot = app.live.engine.lock().await;
            if app.live.gen.load(Ordering::SeqCst) != gen || slot.is_some() {
                drop(slot);
                let _ = std::fs::remove_dir_all(&temp_dir);
                return Err(coded("live_start_cancelled", ""));
            }
            match engine::spawn_engine(&exe, &launch_model, &eff, &temp_dir).await {
                Ok((mut child, spawned_port, job)) => {
                    if app.live.gen.load(Ordering::SeqCst) != gen || slot.is_some() {
                        drop(slot);
                        let _ = job.terminate();
                        let _ = child.kill();
                        let _ = child.wait();
                        let _ = std::fs::remove_dir_all(&temp_dir);
                        return Err(coded("live_start_cancelled", ""));
                    }
                    let pid_value = child.id();
                    *slot = Some(engine::LiveEngine {
                        child: Some(child),
                        poly: None,
                        job: Some(job),
                        poly_job: None,
                        kind: "llama_cpp",
                        pid: pid_value,
                        poly_pid: None,
                        port: spawned_port,
                        poly_port: None,
                        exe: exe.clone(),
                        model: launch_model.clone(),
                        poly_log: None,
                        server_log: None,
                        temp_dir: temp_dir.clone(),
                        params: eff.clone(),
                        generation: gen,
                        voice_root: voice_root.clone(),
                        voice_id: voice_id_for_engine.clone(),
                    });
                    overlay_guard.take();
                    emit(handle, json!({
                        "type": "live.status",
                        "state": "starting_engine",
                        "port": spawned_port,
                        "pid": pid_value,
                        "params": eff,
                        "started_ms": now_ms(),
                    }));
                    (spawned_port, pid_value)
                }
                Err(e) => {
                    drop(slot);
                    let _ = std::fs::remove_dir_all(&temp_dir);
                    emit(handle, json!({ "type": "live.failed", "code": "live_engine_start_failed", "detail": e }));
                    return Err(coded("live_engine_start_failed", &e));
                }
            }
        };
        port = spawned_port;
        pid = pid_value;
        if app.live.gen.load(Ordering::SeqCst) != gen {
            kill_started_generation(app, gen).await;
            let _ = std::fs::remove_dir_all(&temp_dir);
            return Err(coded("live_start_cancelled", ""));
        }
        if let Err(e) = wait_health_owned(app, port, gen, Duration::from_secs(90)).await {
            if e == "cancelled" || app.live.gen.load(Ordering::SeqCst) != gen {
                kill_started_generation(app, gen).await;
                let _ = std::fs::remove_dir_all(&temp_dir);
                return Err(coded("live_start_cancelled", ""));
            }
            kill_started_generation(app, gen).await;
            let _ = std::fs::remove_dir_all(&temp_dir);
            emit(handle, json!({ "type": "live.failed", "code": "live_engine_start_failed", "detail": e }));
            return Err(coded("live_engine_start_failed", &e));
        }
        emit(handle, json!({ "type": "live.status", "state": "initializing", "port": port, "pid": pid, "params": eff }));
        let init_payload = engine::omni_init_payload(&temp_dir.join("output"));
        let init = tokio::time::timeout(Duration::from_secs(900), app.http.post(format!("http://127.0.0.1:{port}/v1/stream/omni_init")).json(&init_payload).send()).await;
        let init_ok = match init {
            Err(_) => Err("omni_init timed out".to_string()),
            Ok(Err(e)) => Err(format!("omni_init request failed: {e}")),
            Ok(Ok(resp)) => {
                let status = resp.status();
                let body = resp.text().await.unwrap_or_default();
                if !status.is_success() {
                    Err(format!("omni_init failed (HTTP {status}): {}", body.chars().take(300).collect::<String>()))
                } else {
                    match serde_json::from_str::<Value>(&body) {
                        Ok(v) if v["success"] == true => Ok(()),
                        Ok(_) => Err(format!("omni_init did not succeed: {}", body.chars().take(300).collect::<String>())),
                        Err(e) => Err(format!("omni_init returned non-JSON: {e}")),
                    }
                }
            }
        };
        if app.live.gen.load(Ordering::SeqCst) != gen {
            kill_started_generation(app, gen).await;
            return Err(coded("live_start_cancelled", ""));
        }
        if let Err(e) = init_ok {
            kill_started_generation(app, gen).await;
            let _ = std::fs::remove_dir_all(&temp_dir);
            emit(handle, json!({ "type": "live.failed", "code": "live_engine_init_failed", "detail": e }));
            return Err(coded("live_engine_init_failed", &e));
        }
    }
    #[cfg(test)]
    {
        app.cross_test_gate("live_after_init_before_connect").await;
    }
    if app.live.gen.load(Ordering::SeqCst) != gen {
        kill_started_generation(app, gen).await;
        return Err(coded("live_start_cancelled", ""));
    }
    emit(handle, json!({ "type": "live.status", "state": "connecting", "port": port, "pid": pid }));
    let max_tokens = eff["max_spoken_tokens"].as_u64().unwrap_or(24) as u32;
    let voice_ref_b64 = match voice_preset {
        Some(p) => match voices::reference_b64(&root, p.id) {
            Ok(b) => Some(b),
            Err(e) => {
                kill_started_generation(app, gen).await;
                emit(handle, json!({ "type": "live.failed", "code": "live_voice_invalid", "detail": e }));
                return Err(coded("live_voice_invalid", &e));
            }
        },
        None => None,
    };
    *app.live.call_prompt.lock().unwrap_or_else(|p| p.into_inner()) = call_prompt.clone();
    let mut init_msg = match voice_ref_b64.as_deref() {
        Some(ref_b64) => engine::session_init_message_with_voice_prompt(input_mode, max_tokens, recap.as_deref(), Some(ref_b64), Some(&call_prompt)),
        None => engine::session_init_message_with_context_prompt(input_mode, max_tokens, recap.as_deref(), Some(&call_prompt)),
    };
    agent::augment_session_init(app, &mut init_msg).await;
    let client = match engine::connect_backend(port, init_msg).await {
        Ok(c) => c,
        Err(e) => {
            kill_started_generation(app, gen).await;
            emit(handle, json!({ "type": "live.failed", "code": "live_connect_failed", "detail": e }));
            return Err(coded("live_connect_failed", &e));
        }
    };
    if app.live.gen.load(Ordering::SeqCst) != gen {
        for t in client.tasks {
            t.abort();
        }
        kill_started_generation(app, gen).await;
        return Err(coded("live_start_cancelled", ""));
    }
    if let Err(e) = conversation::ensure_doc(app, &conversation_id) {
        kill_started_generation(app, gen).await;
        return Err(e);
    }
    let engine::BackendClient { tx, events, mut tasks } = client;
    let app_events = app.clone();
    let handle_events = handle.clone();
    // Fast backends can send session.created immediately. Keep the event consumer behind a one-shot
    // gate until install_started_session has emitted live.started, so session.created can never be
    // forwarded before live.started and reset the page back to "connecting".
    let (events_ready_tx, events_ready_rx) = tokio::sync::oneshot::channel::<()>();
    let session_events = tokio::spawn(async move {
        if events_ready_rx.await.is_err() {
            return;
        }
        let mut events = events;
        while let Some(ev) = events.recv().await {
            tools::handle_server_event(app_events.clone(), handle_events.clone(), gen, ev).await;
        }
    });
    tasks.push(session_events);
    let session = engine::LiveSession {
        generation: gen,
        input_mode: input_mode.to_string(),
        conversation_id: conversation_id.clone(),
        tx,
        tasks,
        input_seq: Arc::new(AtomicU64::new(0)),
        closed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        model: model_path.clone(),
        port,
    };
    let started_event = json!({
        "type": "live.started",
        "input_mode": input_mode,
        "kind": if hybrid_mode { "hybrid" } else { "llama_cpp" },
        "port": port,
        "pid": pid,
        "model": model_path.display().to_string(),
        "voice": selected_voice,
        "params": eff,
        "conversation_id": conversation_id,
        "generation": gen,
    });
    if install_started_session(app, handle, gen, session, started_event).await.is_err() {
        return Err(coded("live_start_cancelled", ""));
    }
    let _ = events_ready_tx.send(());
    app.live.speech.start(app, handle, gen, &conversation_id, root.clone());
    agent::on_call_start(app, handle);
    Ok(status(app).await)
}

fn decode_b64_loose(s: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
    if s.len() > max_bytes.saturating_mul(2) {
        return Err("audio/frame payload is too large".into());
    }
    let cleaned: String = s.chars().filter(|c| !c.is_whitespace()).map(|c| match c {
        '-' => '+',
        '_' => '/',
        other => other,
    }).collect();
    if !cleaned.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=')) {
        return Err("payload is not valid base64".into());
    }
    let trimmed = cleaned.trim_end_matches('=');
    if trimmed.len() % 4 == 1 {
        return Err("payload is not valid base64".into());
    }
    let padded = format!("{}{}", trimmed, "=".repeat((4 - trimmed.len() % 4) % 4));
    let bytes = base64::engine::general_purpose::STANDARD.decode(padded.as_bytes()).map_err(|_| "payload is not valid base64".to_string())?;
    if bytes.len() > max_bytes {
        return Err("payload is too large".into());
    }
    Ok(bytes)
}

fn looks_like_frame(bytes: &[u8]) -> bool {
    bytes.len() >= 4 && ((bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF) || bytes.starts_with(&[0x89, 0x50, 0x4E, 0x47]))
}

/// Units kept at detailed slices after a user turn. A typed turn while sharing the screen marks the next two
/// capture units; a user-speech unit keeps the following quiet unit detailed too, so a question answered one
/// unit late still sees the readable frame. All other screen units, and every camera frame, use one slice.
pub const SCREEN_DETAIL_HOLD_UNITS: u8 = 2;

fn frame_video_mode(video_mode: Option<&str>) -> &str {
    match video_mode {
        Some("screen") => "screen",
        Some("camera") => "camera",
        _ => "camera",
    }
}

/// Slices requested for one frame append. Only screen frames can request detail; camera and
/// unknown frames always stay at the one-slice layout they had before. Detail is held for the
/// current user-speech unit and one following unit, or for two units after a typed turn; units
/// sent while the model's own speech is audible stay low so playback never queues behind a
/// second detailed encode.
fn frame_max_slice_nums(app: &Arc<App>, video_mode: Option<&str>, user_spoke: bool, model_speaking: bool) -> u32 {
    let screen = frame_video_mode(video_mode) == "screen";
    let pending = app.live.screen_detail.load(Ordering::SeqCst);
    if !screen {
        if pending > 0 {
            app.live.screen_detail.store(pending.saturating_sub(1), Ordering::SeqCst);
        }
        return 1;
    }
    let detail = !model_speaking && (user_spoke || pending > 0);
    let next = if user_spoke { 1 } else { pending.saturating_sub(1) };
    app.live.screen_detail.store(next, Ordering::SeqCst);
    if detail { engine::SCREEN_DETAIL_SLICES } else { 1 }
}

/// One second (or a partial unit) of 16 kHz mono float32 audio from the page, with one optional
/// JPEG/PNG frame. The payload is validated, never written to disk and never logged.
pub async fn append_audio(app: &Arc<App>, audio_b64: &str, frame_b64: Option<&str>) -> Result<Value, String> {
    append_audio_with_options_and_video(app, audio_b64, frame_b64, false, false, None).await
}

/// The same with the page's playback state: audio units sent while the model is speaking are kept out of the user
/// caption worker so the model's own TTS voice is never transcribed as the user. On recognised headphones
/// (`headphones = true`) there is no speaker echo to keep out, so the microphone stays fully live in both directions.
pub async fn append_audio_with_speaking(app: &Arc<App>, audio_b64: &str, frame_b64: Option<&str>, model_speaking: bool) -> Result<Value, String> {
    append_audio_with_options_and_video(app, audio_b64, frame_b64, model_speaking, false, None).await
}

/// Like `append_audio_with_speaking`, with the optional headphone route that bypasses echo gating.
pub async fn append_audio_with_options(app: &Arc<App>, audio_b64: &str, frame_b64: Option<&str>, model_speaking: bool, headphones: bool) -> Result<Value, String> {
    append_audio_for_shown_video(app, audio_b64, frame_b64, model_speaking, headphones, false, None, None).await
}

/// The same with the page's shown-card token and page-established quiet carried by the audio unit: speech captured
/// for an earlier shown card never counts for the newly shown one, and gated loud audio is unknown unless the page
/// established that the echo-cancelled residual was quiet.
#[allow(clippy::too_many_arguments)]
pub async fn append_audio_for_shown(app: &Arc<App>, audio_b64: &str, frame_b64: Option<&str>, model_speaking: bool, headphones: bool, voice_quiet: bool, shown_token: Option<u64>) -> Result<Value, String> {
    append_audio_for_shown_video(app, audio_b64, frame_b64, model_speaking, headphones, voice_quiet, shown_token, None).await
}

/// Same as [`append_audio_with_options`] with the frame source. `video_mode` says whether the attached frame came
/// from `screen` or `camera`; only screen frames may use the detailed slice count.
pub async fn append_audio_with_options_and_video(app: &Arc<App>, audio_b64: &str, frame_b64: Option<&str>, model_speaking: bool, headphones: bool, video_mode: Option<&str>) -> Result<Value, String> {
    append_audio_for_shown_video(app, audio_b64, frame_b64, model_speaking, headphones, false, None, video_mode).await
}

/// The same with the page's shown-card token, page-established quiet and frame source carried by the audio unit.
#[allow(clippy::too_many_arguments)]
pub async fn append_audio_for_shown_video(app: &Arc<App>, audio_b64: &str, frame_b64: Option<&str>, model_speaking: bool, headphones: bool, voice_quiet: bool, shown_token: Option<u64>, video_mode: Option<&str>) -> Result<Value, String> {
    if audio_b64.is_empty() || audio_b64.len() > 400_000 {
        return Err(coded("live_invalid_audio", "audio chunk is empty or too large"));
    }
    let audio = decode_b64_loose(audio_b64, 256 * 1024).map_err(|e| coded("live_invalid_audio", &e))?;
    if audio.len() < 4 || audio.len() % 4 != 0 || audio.len() > 192_000 {
        return Err(coded("live_invalid_audio", "audio must be non-empty float32 little-endian PCM up to 3 seconds"));
    }
    let frame = match frame_b64 {
        None => None,
        Some(f) if f.is_empty() => None,
        Some(f) => {
            let bytes = decode_b64_loose(f, 2 * 1024 * 1024).map_err(|e| coded("live_invalid_frame", &e))?;
            if !looks_like_frame(&bytes) {
                return Err(coded("live_invalid_frame", "frame must be JPEG or PNG"));
            }
            Some(f.to_string())
        }
    };
    let input_id;
    let gated;
    {
        let session = app.live.session.lock().await;
        let Some(s) = session.as_ref() else {
            return Err(coded("live_no_session", ""));
        };
        if s.closed.load(Ordering::SeqCst) {
            return Err(coded("live_no_session", "session is closed"));
        }
        // User speech for the voice confirmation guard (nothing of the audio is kept). When the page
        // says the model's playback is active, or the server-side playback estimate still has a short
        // tail, loud/gated audio is unknown: never assent and never proof of quiet. Real quiet the page
        // established (echo-cancelled residual below speech level) may still count as quiet, and after
        // playback ends a quiet unit clears any disarmed state before the user's answer counts.
        let level = vconfirm::rms_of(&audio);
        gated = !headphones && (model_speaking || app.live.speech.is_audible());
        let mut user_spoke = false;
        if gated {
            if voice_quiet {
                app.live.voice.note_level_for(0.0, shown_token);
            }
        } else {
            user_spoke = level > vconfirm::SPEECH_RMS;
            if user_spoke {
                app.live.barge_suppress.store(false, Ordering::SeqCst);
            }
            app.live.voice.note_level_for(level, shown_token);
        }
        let max_slices = frame_max_slice_nums(app, video_mode, user_spoke, gated);
        input_id = s.next_input_id();
        // While the page is playing the model's own voice, leaked speaker audio must not enter the
        // model as a user turn. Keep the unit timing with silence of the same size; a real user
        // barge-in stops playback first (and clears the audible window), so its unit is forwarded.
        let uplink_audio = if !headphones && model_speaking {
            base64::engine::general_purpose::STANDARD.encode(vec![0u8; audio.len()])
        } else {
            audio_b64.to_string()
        };
        let mut input = json!({ "input_id": input_id, "audio_base64": uplink_audio });
        if let Some(f) = frame {
            input["video_frames"] = json!([f]);
            input["max_slice_nums"] = json!(max_slices);
        }
        s.send(&json!({ "type": "input.append", "input": input }))?;
    }
    // A real microphone unit means the call is driven by capture again, not by typing-mode on-demand units.
    app.live.typing.store(false, Ordering::SeqCst);
    app.live.typing_pending.store(false, Ordering::SeqCst);
    app.live.typing_nudges.store(0, Ordering::SeqCst);
    // In-memory copy for local captions; the bridge drops it while the model is audible (speakers only).
    let pcm: Vec<f32> = audio.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    app.live.speech.audio_units(pcm, gated);
    Ok(json!({ "ok": true, "input_id": input_id }))
}

/// One second of 16 kHz mono float32 silence, base64 PCM. In typing mode this is the audio half of an on-demand unit;
/// the engine's full-duplex unit still requires audio, while the typed text rides in input_event_slot as a standalone event.
pub fn silent_audio_b64() -> &'static str {
    static SILENCE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    SILENCE.get_or_init(|| base64::engine::general_purpose::STANDARD.encode(vec![0u8; 16000 * 4]))
}

/// Sends one silent audio unit to the current session, with the optional latest camera/screen frame.
pub fn send_silent_unit(section: &engine::LiveSession, frame_b64: Option<&str>) -> Result<String, String> {
    let slices = frame_b64.filter(|f| !f.is_empty()).map(|_| 1);
    send_silent_unit_with_slices(section, frame_b64, slices)
}

fn send_silent_unit_with_slices(section: &engine::LiveSession, frame_b64: Option<&str>, max_slice_nums: Option<u32>) -> Result<String, String> {
    let input_id = section.next_input_id();
    let mut input = json!({ "input_id": input_id, "audio_base64": silent_audio_b64() });
    if let Some(frame) = frame_b64.filter(|f| !f.is_empty()) {
        input["video_frames"] = json!([frame]);
        if let Some(slices) = max_slice_nums {
            input["max_slice_nums"] = json!(slices);
        }
    }
    section.send(&json!({ "type": "input.append", "input": input }))?;
    Ok(input_id)
}

/// A new unit is about to be sent in typing mode for a reply we expect (a tool result, an event, or the next chunk of a
/// long spoken answer): mark the typed turn pending and give the model its two bounded nudges if it only listens.
pub fn expect_typing_reply(app: &Arc<App>) {
    if app.live.typing.load(Ordering::SeqCst) {
        app.live.typing_pending.store(true, Ordering::SeqCst);
        app.live.typing_nudges.store(0, Ordering::SeqCst);
    }
}

/// In typing mode, an upstream event (tool result or standalone event) has been queued in the session; one on-demand
/// unit lets the model read it. When the microphone is on, the 1 s capture units already drive the session, so nothing extra is sent.
pub fn pump_typing_unit(app: &Arc<App>, section: &engine::LiveSession) {
    if !app.live.typing.load(Ordering::SeqCst) || section.closed.load(Ordering::SeqCst) {
        return;
    }
    let _ = send_silent_unit(section, None);
}

/// A typed user turn in a running session: queue the text as a standalone event in input_event_slot (the slot numeric
/// tool results already enter through), count it as user speech for confirmation cards, record it as a user entry, and
/// send one silent unit so the model answers now. When the microphone works, no extra unit is sent: the next 1 s mic unit carries it.
pub async fn send_text(app: &Arc<App>, text: &str, frame_b64: Option<&str>, typing: bool) -> Result<Value, String> {
    send_text_for_shown_video(app, text, frame_b64, typing, None, None).await
}

/// The same with the page's shown-card token; a typed answer from before a card switch cannot answer the new card.
pub async fn send_text_for_shown(app: &Arc<App>, text: &str, frame_b64: Option<&str>, typing: bool, shown_token: Option<u64>) -> Result<Value, String> {
    send_text_for_shown_video(app, text, frame_b64, typing, shown_token, None).await
}

/// Same as [`send_text`] with the source of the attached frame. A typed question while sharing the screen gets
/// the detailed slice count: the on-demand unit in typing mode, or the next two microphone units when the mic drives.
pub async fn send_text_with_video(app: &Arc<App>, text: &str, frame_b64: Option<&str>, typing: bool, video_mode: Option<&str>) -> Result<Value, String> {
    send_text_for_shown_video(app, text, frame_b64, typing, None, video_mode).await
}

/// Same as [`send_text`] with the page's shown-card token and the source of the attached frame.
pub async fn send_text_for_shown_video(app: &Arc<App>, text: &str, frame_b64: Option<&str>, typing: bool, shown_token: Option<u64>, video_mode: Option<&str>) -> Result<Value, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err(coded("live_invalid_text", "typed input is empty"));
    }
    if text.chars().count() > 2000 {
        return Err(coded("live_invalid_text", "typed input is longer than 2000 characters"));
    }
    if text.chars().any(|c| c == '\0' || (c.is_control() && c != '\n' && c != '\t')) {
        return Err(coded("live_invalid_text", "typed input contains a control character"));
    }
    app.live.typing.store(typing, Ordering::SeqCst);
    app.live.typing_pending.store(typing, Ordering::SeqCst);
    app.live.typing_nudges.store(0, Ordering::SeqCst);
    app.live.barge_suppress.store(false, Ordering::SeqCst);
    let has_frame = frame_b64.is_some_and(|f| !f.is_empty());
    // The user's typed yes/no answers the currently shown card exactly like speech (the card must have appeared first).
    app.live.voice.note_text_with_token(shown_token);
    let session = app.live.session.lock().await;
    let Some(s) = session.as_ref() else {
        return Err(coded("live_no_session", ""));
    };
    if s.closed.load(Ordering::SeqCst) {
        return Err(coded("live_no_session", "session is closed"));
    }
    // Queue the detail hold while holding the session lock, the same lock append_audio reads and
    // updates it under, so a concurrent microphone unit cannot overwrite the typed turn's detail.
    if !typing && has_frame && frame_video_mode(video_mode) == "screen" {
        app.live.screen_detail.store(SCREEN_DETAIL_HOLD_UNITS, Ordering::SeqCst);
    }
    if !s.conversation_id.is_empty() {
        let _ = conversation::append_entry(app, &s.conversation_id, "user", text, None, None);
    }
    let input_id = s.next_input_id();
    let event_id = format!("live_typed_{}", app.seq.fetch_add(1, Ordering::SeqCst));
    // The engine's standalone_event content is wrapped in <standalone_event> inside input_event_slot; the system prompt
    // tells the model this prefix is the user's typed turn, to answer in ai_spoken_slot like spoken user audio.
    let content = format!("用户用键盘输入：{}", text);
    if let Err(e) = s.send(&json!({ "type": "input.standalone_event", "content": content, "event_id": event_id })) {
        app.live.typing_pending.store(false, Ordering::SeqCst);
        return Err(e);
    }
    if typing {
        let slices = has_frame.then(|| if frame_video_mode(video_mode) == "screen" { engine::SCREEN_DETAIL_SLICES } else { 1 });
        if let Err(e) = send_silent_unit_with_slices(s, frame_b64, slices) {
            app.live.typing_pending.store(false, Ordering::SeqCst);
            return Err(e);
        }
    } else {
        // With the mic on the next 1 s unit drives the session; the frame, if any, is not attached separately.
    }
    Ok(json!({ "ok": true, "input_id": input_id }))
}

/// User barge-in: the model's speech is cut off on the page. Confirmation cards stay: the user may be answering the very
/// question the card belongs to ("好的" over it), and a card ends only when it is answered (click or voice), replaced by a
/// newer card of its kind, at call end, or at its own timeout. The engine is not stopped by barge-in.
pub async fn barge_in(app: &Arc<App>, handle: &AppHandle) -> Value {
    app.live.speech.on_barge_in();
    app.live.barge_suppress.store(true, Ordering::SeqCst);
    app.live.typing_pending.store(false, Ordering::SeqCst);
    app.live.typing_nudges.store(0, Ordering::SeqCst);
    flush_reply(app).await;
    emit(handle, json!({ "type": "live.barge_in", "expired": [] }));
    json!({ "ok": true, "expired": [] })
}

pub fn set_paths(app: &Arc<App>, engine_dir: Option<&str>, model_dir: Option<&str>) -> Value {
    let mut ui = app.ui.lock().unwrap();
    if let Some(v) = engine_dir {
        let t = v.trim();
        if t.is_empty() {
            if let Value::Object(m) = &mut *ui {
                m.remove("live_engine_dir");
            }
        } else {
            ui["live_engine_dir"] = json!(t);
        }
    }
    if let Some(v) = model_dir {
        let t = v.trim();
        if t.is_empty() {
            if let Value::Object(m) = &mut *ui {
                m.remove("live_model_dir");
            }
        } else {
            ui["live_model_dir"] = json!(t);
        }
    }
    drop(ui);
    app.save_ui();
    engine::component_status(app)
}

pub async fn shutdown(app: &Arc<App>) {
    shutdown_inner(app, None).await;
}

/// Shutdown with a page handle: flush any half-spoken reply and emit `live.stopped` before
/// tearing down the engine, so the page stops capturing microphone/camera/screen even when an
/// update/exit fails after this point.
pub async fn shutdown_with_handle(app: &Arc<App>, handle: &AppHandle) {
    shutdown_inner(app, Some(handle)).await;
}

/// The update did not install and the app continues: reopen the agent gate closed by shutdown.
pub fn reopen_after_update(app: &Arc<App>) {
    agent::reopen(app);
}

pub(super) async fn shutdown_inner(app: &Arc<App>, handle: Option<&AppHandle>) {
    // every agent tree dies with the app (the Job Objects also kill them if this never runs)
    agent::shutdown(app).await;
    app.live.speech.stop_and_wait(Duration::from_millis(900)).await;
    flush_reply(app).await;
    app.live.speech.stop();
    app.live.gen.fetch_add(1, Ordering::SeqCst);
    app.live.renewing.store(false, Ordering::SeqCst);
    let session = app.live.session.lock().await.take();
    if let Some(s) = session {
        s.stop();
    }
    let mut engine_slot = app.live.engine.lock().await;
    if let Some(h) = handle {
        let _ = tools::expire_confirmations(app, h, "shutdown");
        emit(h, json!({ "type": "live.stopped", "reason": "shutdown" }));
    }
    if let Some(mut e) = engine_slot.take() {
        e.kill_owned().await;
    }
    drop(engine_slot);
}
