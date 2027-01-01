//! Live agent bridge: the local voice model hands work to the user's own coding agents (Claude Code,
//! Codex, Kiro, ...) over the Agent Client Protocol and stays the voice between the two.
//!
//! * `acp`    JSON-RPC over stdio, the process in a Job Object
//! * `defs`   which agents exist, how they are found and launched, how each is made to ask first
//! * `hub`    runs, approvals, stop; the only code that talks to an agent
//! * `report` what an agent's text becomes before the voice model sees it
//! * `tool`   the model's three tools, its prompt segment and the recap
//! * `cmds`   the commands the Live page calls
//!
//! Hooks into the rest of Live are one-liners: [`on_call_start`], [`on_call_end`], [`shutdown`],
//! [`try_confirm`], [`augment_session_init`] and the dispatch of `agent_*` tool calls.

pub mod acp;
pub mod cmds;
pub mod defs;
pub mod hub;
pub mod pi;
pub mod report;
pub mod tool;

#[cfg(test)]
mod tests;

use super::super::state::App;
pub use hub::Hub;
use hub::Sink;
use serde_json::{json, Value};
use std::{
    path::PathBuf,
    sync::{atomic::Ordering, Arc, Weak},
};
use tauri::{AppHandle, Emitter};

pub fn coded(code: &str, detail: &str) -> String {
    json!({ "code": code, "params": { "detail": detail } }).to_string()
}

/// Forwards hub output to the page (`live://event`) and the voice model (`input.standalone_event`).
/// Holds the app weakly: the hub lives inside the app.
struct TauriSink {
    app: Weak<App>,
    handle: AppHandle,
    tx: tokio::sync::mpsc::UnboundedSender<String>,
}

impl Sink for TauriSink {
    fn live_event(&self, v: Value) {
        // a card that appears is marked for the voice guard: only speech after it can answer it
        if v["type"] == "live.confirm.request" {
            if let (Some(app), Some(id)) = (self.app.upgrade(), v["card"]["id"].as_str()) {
                app.live.voice.card_shown(id);
            }
        }
        let _ = self.handle.emit("live://event", v);
    }
    fn standalone(&self, content: String) {
        let _ = self.tx.send(content);
    }
    fn conversation_id(&self) -> Option<String> {
        let app = self.app.upgrade()?;
        let guard = app.live.session.try_lock().ok()?;
        guard.as_ref().map(|s| s.conversation_id.clone())
    }
    fn record(&self, conversation: &str, kind: &str, text: &str, tool: &str, status: &str) {
        if let Some(app) = self.app.upgrade() {
            super::conversation::append_entry(&app, conversation, kind, text, Some(tool), Some(status));
        }
    }
    fn record_coded(&self, conversation: &str, kind: &str, text: &str, tool: &str, status: &str, code: &str, params: Value) {
        if let Some(app) = self.app.upgrade() {
            super::conversation::append_coded(&app, conversation, kind, text, Some(tool), Some(status), code, params);
        }
    }
    fn resolve_record(&self, conversation: &str, tool: &str, status: &str) {
        if let Some(app) = self.app.upgrade() {
            super::conversation::resolve_confirm(&app, conversation, tool, status);
        }
    }
    fn record_confirm(&self, conversation: &str, card_id: &str, text: &str, tool: &str, status: &str, code: &str, params: Value) {
        if let Some(app) = self.app.upgrade() {
            super::conversation::append_confirm_coded(&app, conversation, card_id, text, tool, code, params);
        }
    }
    fn resolve_confirm_record(&self, conversation: &str, card_id: &str, tool: &str, status: &str) {
        let _ = tool;
        if let Some(app) = self.app.upgrade() {
            super::conversation::resolve_confirm(&app, conversation, card_id, status);
        }
    }
}

/// Connects the hub to Tauri and the Live session on first use. Idempotent.
pub fn bind(app: &Arc<App>, handle: &AppHandle) {
    if app.live.agent.bound() {
        return;
    }
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let weak: Weak<App> = Arc::downgrade(app);
    let sink_app = weak.clone();
    tokio::spawn(async move {
        // one consumer keeps the events in order
        while let Some(text) = rx.recv().await {
            let Some(app) = weak.upgrade() else { break };
            let id = format!("agent_event_{}", app.seq.fetch_add(1, Ordering::SeqCst));
            super::tools::send_standalone_event(&app, text, id).await;
        }
    });
    app.live.agent.set_pi(Arc::new(pi::LivePi::new(app, handle)));
    app.live.agent.bind(Arc::new(TauriSink { app: sink_app, handle: handle.clone(), tx }));
}

// ---- the working folder (a Live setting the user chose in a folder dialog) -----------------------------

pub fn folder(app: &App) -> Option<PathBuf> {
    let ui = app.ui.lock().unwrap_or_else(|p| p.into_inner());
    let p = PathBuf::from(ui.get("live_agent_folder")?.as_str()?);
    p.is_dir().then_some(p)
}

/// Strips the `\\?\` prefix `canonicalize` adds on Windows.
fn display_path(p: PathBuf) -> PathBuf {
    let s = p.display().to_string();
    match s.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => p,
    }
}

/// `None` clears the setting. The path must be an existing folder that is not a drive or filesystem root.
pub fn set_folder(app: &App, path: Option<&str>) -> Result<(), String> {
    match path.map(str::trim).filter(|s| !s.is_empty()) {
        None => {
            let mut ui = app.ui.lock().unwrap_or_else(|p| p.into_inner());
            if let Value::Object(m) = &mut *ui {
                m.remove("live_agent_folder");
            }
        }
        Some(p) => {
            if p.chars().any(char::is_control) {
                return Err(coded("live_agent_folder_invalid", "the path contains a control character"));
            }
            let canon = display_path(std::fs::canonicalize(p).map_err(|e| coded("live_agent_folder_invalid", &e.to_string()))?);
            if !canon.is_dir() {
                return Err(coded("live_agent_folder_invalid", "not a folder"));
            }
            if canon.parent().is_none() {
                return Err(coded("live_agent_folder_invalid", "a drive or filesystem root cannot be the working folder"));
            }
            app.ui.lock().unwrap_or_else(|p| p.into_inner())["live_agent_folder"] = json!(canon.display().to_string());
        }
    }
    app.save_ui();
    Ok(())
}

/// What the user lets the agents do (`live_agent_access`): ask before every step, or full access. Default: ask.
pub fn access(app: &App) -> defs::Access {
    app.ui.lock().unwrap_or_else(|p| p.into_inner()).get("live_agent_access").and_then(Value::as_str).and_then(defs::Access::parse).unwrap_or_default()
}

pub fn set_access(app: &App, mode: &str) -> Result<(), String> {
    let Some(a) = defs::Access::parse(mode) else { return Err(coded("live_agent_access_invalid", mode)) };
    app.ui.lock().unwrap_or_else(|p| p.into_inner())["live_agent_access"] = json!(a.name());
    app.save_ui();
    Ok(())
}

fn connected_ids(app: &App) -> Vec<String> {
    app.ui.lock().unwrap_or_else(|p| p.into_inner()).get("live_agents_connected").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect()).unwrap_or_default()
}

pub fn mark_connected(app: &App, id: &str) {
    let mut list = connected_ids(app);
    if !list.iter().any(|x| x == id) {
        list.push(id.to_string());
    }
    app.ui.lock().unwrap_or_else(|p| p.into_inner())["live_agents_connected"] = json!(list);
    app.save_ui();
}

/// Every agent with what the page needs, computed off the async threads (hashing, `--version`).
pub async fn infos(app: &Arc<App>) -> Vec<defs::AgentInfo> {
    let root = app.library_root().await;
    let connected = connected_ids(app);
    let mut infos = tokio::task::spawn_blocking(move || defs::snapshot(&root, &connected)).await.unwrap_or_default();
    infos.insert(2, pi::info(app).await);
    infos
}

/// `live_agents()` / `live_agent_folder()` answer.
pub async fn snapshot_json(app: &Arc<App>) -> Value {
    let infos = infos(app).await;
    json!({
        "folder": folder(app).map(|p| p.display().to_string()),
        "access": access(app).name(),
        "agents": infos.iter().map(|i| json!({
            "id": i.id, "name": i.name, "found": i.found, "connected": i.connected,
            "version": i.version, "note": i.note, "note_code": i.note_code, "ready": i.ready, "download_bytes": i.download_bytes,
        })).collect::<Vec<_>>(),
        "pending": app.live.agent.pending_cards(),
        "run": app.live.agent.current_status(),
    })
}

// ---- hooks called from the rest of Live ------------------------------------------------------------------

/// A call started: approvals the agent still waits on are shown again.
pub fn on_call_start(app: &Arc<App>, handle: &AppHandle) {
    bind(app, handle);
    app.live.agent.on_call_start();
    app.live.agent.reemit_pending();
}

/// A call ended: a task card nobody clicked is withdrawn. Running agents and their approvals stay.
pub fn on_call_end(app: &Arc<App>, handle: &AppHandle) {
    bind(app, handle);
    app.live.agent.on_call_end();
}

/// Explicit hang-up choice: keep running tasks or stop them; unanswered approval cards are always denied.
pub fn on_call_end_choice(app: &Arc<App>, handle: &AppHandle, keep: bool) {
    bind(app, handle);
    app.live.agent.on_call_end_choice(keep);
}

/// App quit: every agent tree is killed.
pub async fn shutdown(app: &Arc<App>) {
    app.live.agent.shutdown().await;
}

/// The update did not install and the app continues: new agent connections are allowed again.
pub fn reopen(app: &Arc<App>) {
    app.live.agent.reopen();
}

/// `live_confirm` for a card the bridge owns. `None` means the id is not an agent card.
pub async fn try_confirm(app: &Arc<App>, handle: &AppHandle, id: &str, allow: bool, text: Option<&str>) -> Option<Result<Value, String>> {
    if !id.starts_with("agent-") {
        return None;
    }
    bind(app, handle);
    let hub = &app.live.agent;
    let res = if id.starts_with("agent-task-") {
        hub.click_task(id, allow, text).await
    } else if id.starts_with("agent-perm-") {
        hub.click_permission(id, allow)
    } else {
        Err("expired".into())
    };
    Some(res.map_err(|e| match e.as_str() {
        "busy" => coded("live_agent_busy", "an agent task is already running"),
        "task_empty" | "task_too_long" => coded("live_agent_task_invalid", &e),
        _ => coded("live_confirmation_expired", id),
    }))
}

/// Adds the agent tools, the companion prompt and the recap of the last task to a `session.init`.
pub async fn augment_session_init(app: &Arc<App>, init: &mut Value) {
    tool::augment(app, init).await;
}
