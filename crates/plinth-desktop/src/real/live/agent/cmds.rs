//! Tauri commands of the agent bridge. The page never sees an executable path, a command line, an
//! environment variable or an agent credential: it lists the agents, connects one (a click), chooses
//! the working folder (the existing folder picker) and stops a run.

use super::super::super::{
    errors,
    state::{now_ms, App, TaskCtl},
};
use super::{coded, defs, hub::Launcher, tool};
use plinth_engines::{
    acp_component,
    adapter::{Progress, ProgressEvent},
    pi_component::InstallOptions,
    Library,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::{atomic::Ordering, Arc};
use tauri::{AppHandle, Emitter, State};

type A<'a> = State<'a, Arc<App>>;
type R<T> = Result<T, String>;

#[tauri::command]
pub async fn live_agents(app: A<'_>) -> R<Value> {
    Ok(super::snapshot_json(app.inner()).await)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentIdReq {
    id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentFolderReq {
    #[serde(default)]
    path: Option<String>,
}

/// Sets (or, with `null`, clears) the working folder. The path comes from the folder picker, never
/// from the model.
#[tauri::command]
pub async fn live_agent_folder(app: A<'_>, req: AgentFolderReq) -> R<Value> {
    super::set_folder(app.inner(), req.path.as_deref())?;
    Ok(super::snapshot_json(app.inner()).await)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentAccessReq {
    mode: String,
}

/// `ask` (default) or `full`: with full access a task is sent at once and the agent is put into its full mode. A running task keeps
/// the mode it started with. Answers like `live_agents`.
#[tauri::command]
pub async fn live_agent_access(app: A<'_>, req: AgentAccessReq) -> R<Value> {
    super::set_access(app.inner(), &req.mode)?;
    Ok(super::snapshot_json(app.inner()).await)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentDraftReq {
    id: String,
    text: String,
}

/// Keeps the pending agent task card's backend text in sync with the edited textarea so voice/typed
/// answers and clicks send what the user sees.
#[tauri::command]
pub async fn live_agent_draft(app: A<'_>, req: AgentDraftReq) -> R<Value> {
    app.live.agent.update_task_draft(&req.id, &req.text).map_err(|e| super::coded("live_agent_task_invalid", &e))?;
    Ok(json!({ "ok": true }))
}

#[tauri::command]
pub async fn live_agent_stop(handle: AppHandle, app: A<'_>, req: Option<Value>) -> R<Value> {
    super::bind(app.inner(), &handle);
    let id = req.as_ref().and_then(|r| r.get("id")).and_then(Value::as_str).filter(|s| !s.is_empty());
    if id.is_some_and(|id| id.chars().count() > 160 || id.chars().any(|c| c.is_control())) {
        return Err(json!({ "code": "live_agent_stop_invalid", "params": { "detail": "bad task id" } }).to_string());
    }
    let stopped = super::super::stop_task(app.inner(), Some(&handle), id).await;
    Ok(json!({ "ok": true, "stopped": stopped }))
}

struct DoneOnDrop(Arc<TaskCtl>);
impl Drop for DoneOnDrop {
    fn drop(&mut self) {
        self.0.done.store(true, Ordering::SeqCst);
    }
}

struct ConnectProgress {
    ctl: Arc<TaskCtl>,
    handle: AppHandle,
    task: String,
    agent: &'static str,
}

fn progress_event(task: &str, agent: &str, step: &str, state: &str, pct: f64, message: Value) -> Value {
    json!({ "task_id": task, "kind": "live_agent", "agent": agent, "step": step, "state": state, "pct": pct, "message": message, "ts_ms": now_ms() })
}

impl Progress for ConnectProgress {
    fn event(&self, ev: ProgressEvent) {
        let pct = ev.total_bytes.filter(|t| *t > 0).map(|t| (ev.done_bytes as f64 / t as f64).clamp(0.0, 1.0)).unwrap_or(0.0);
        let step = if ev.task.starts_with("unpack") { "unpack" } else { "download" };
        let message = ev.message.unwrap_or(ev.task);
        let mut p = progress_event(&self.task, self.agent, step, "running", pct, json!(message));
        p["bytes_done"] = json!(ev.done_bytes);
        p["bytes_total"] = json!(ev.total_bytes.unwrap_or(0));
        let _ = self.handle.emit("task://progress", p);
    }
    fn cancelled(&self) -> bool {
        self.ctl.cancelled.load(Ordering::SeqCst)
    }
}

/// Connects one agent: installs its pinned adapter (Claude Code, Codex) or just checks the program
/// that is already there (Kiro, ...), then starts it once, opens a session, puts it in ask-first mode
/// and reads that back. Nothing is sent to the agent's model. Progress goes to `task://progress` with
/// `kind: "live_agent"`; `download_cancel` with the task id stops the download.
#[tauri::command]
pub async fn live_agent_connect(handle: AppHandle, app: A<'_>, req: AgentIdReq) -> R<Value> {
    let app = app.inner().clone();
    let Some(def) = defs::def(&req.id) else { return Err(coded("live_agent_unknown", &req.id)) };
    if def.source != defs::Source::Pi && defs::resolve_cli(def).is_none() {
        return Err(coded("live_agent_not_found", def.name));
    }
    let Some(spec) = tool::spec_of(def) else { return Err(coded("live_agent_not_supported", "no way to force this agent's ask-first mode was verified")) };
    super::bind(&app, &handle);
    let (task, ctl) = app.register_task("agent")?;
    let t = task.clone();
    tauri::async_runtime::spawn(async move {
        let _done = DoneOnDrop(ctl.clone());
        let emit = |state: &str, step: &str, pct: f64, message: Value, extra: Option<(&str, Value)>| {
            let mut p = progress_event(&t, def.id, step, state, pct, message);
            if let Some((k, v)) = extra {
                p[k] = v;
            }
            let _ = handle.emit("task://progress", p);
        };
        emit("running", "download", 0.0, json!(format!("Preparing {}", def.name)), None);
        let root = app.library_root().await;
        if def.source == defs::Source::Pi {
            // Pi is built into Plinth. A compatible Pi already on this PC is used instead of downloading the pinned
            // component; otherwise connect installs the component (the Chat page's own).
            let probe_root = root.clone();
            let probe = tokio::task::spawn_blocking(move || {
                let st = plinth_engines::pi_component::status(&Library::new(probe_root));
                let local = if st.installed { None } else { plinth_engines::pi_component::local_pi().filter(|l| l.compatible) };
                (st, local)
            })
            .await;
            if let Ok((st, local)) = probe {
                if st.installed || local.is_some() {
                    app.chats.sync_pi_status(&st);
                    let snap = super::snapshot_json(&app).await;
                    let message = if local.is_some() { "Pi on this PC is used" } else { "Pi is installed" };
                    return emit("done", "download", 1.0, json!(message), Some(("status", snap)));
                }
            }
            let options = InstallOptions::with_settings(&app.settings());
            let sink = ConnectProgress { ctl: ctl.clone(), handle: handle.clone(), task: t.clone(), agent: def.id };
            let r2 = root.clone();
            let installed = tokio::task::spawn_blocking(move || plinth_engines::pi_component::install(&Library::new(r2), &sink, &options)).await;
            match installed {
                Ok(Ok(st)) => {
                    app.chats.sync_pi_status(&st);
                    app.log(&handle, "info", "live", format!("Pi {} installed for the Live agent bridge", st.pinned_version));
                    let snap = super::snapshot_json(&app).await;
                    return emit("done", "download", 1.0, json!("Pi is installed"), Some(("status", snap)));
                }
                Ok(Err(plinth_engines::Error::Cancelled)) => return emit("cancelled", "download", 0.0, json!("Connecting was cancelled"), None),
                Ok(Err(e)) => {
                    app.log(&handle, "error", "live", format!("Installing Pi failed: {e}"));
                    let u = errors::from_engines(&e);
                    return emit("error", "download", 0.0, u.coded.to_json(), Some(("error", u.json())));
                }
                Err(e) => return emit("error", "download", 0.0, json!(e.to_string()), Some(("error", json!(coded("live_agent_connect_failed", &e.to_string()))))),
            }
        }
        if let defs::Source::AdapterExe(id) | defs::Source::AdapterNode(id) = def.source {
            let options = InstallOptions::with_settings(&app.settings());
            let sink = ConnectProgress { ctl: ctl.clone(), handle: handle.clone(), task: t.clone(), agent: def.id };
            let r2 = root.clone();
            let installed = tokio::task::spawn_blocking(move || acp_component::install(&Library::new(r2), id, &sink, &options)).await;
            match installed {
                Ok(Ok(st)) => app.log(&handle, "info", "live", format!("{} bridge {} installed", def.name, st.pinned_version)),
                Ok(Err(plinth_engines::Error::Cancelled)) => return emit("cancelled", "download", 0.0, json!("Connecting was cancelled"), None),
                Ok(Err(e)) => {
                    app.log(&handle, "error", "live", format!("Installing the {} bridge failed: {e}", def.name));
                    let u = errors::from_engines(&e);
                    return emit("error", "download", 0.0, u.coded.to_json(), Some(("error", u.json())));
                }
                Err(e) => return emit("error", "download", 0.0, json!(e.to_string()), Some(("error", json!(coded("live_agent_connect_failed", &e.to_string()))))),
            }
        }
        emit("running", "verify", 0.9, json!(format!("Checking that {} asks before it acts", def.name)), None);
        let launch: Launcher = {
            let root = root.clone();
            Arc::new(move || defs::launch_for(&root, def))
        };
        let cwd = super::folder(&app).unwrap_or_else(|| {
            let p = app.ui_path.parent().unwrap_or_else(|| std::path::Path::new(".")).join("live-agent-probe");
            let _ = std::fs::create_dir_all(&p);
            p
        });
        match app.live.agent.probe(&spec, &launch, &cwd).await {
            Ok(version) => {
                super::mark_connected(&app, def.id);
                app.log(&handle, "info", "live", format!("{} connected{}", def.name, version.map(|v| format!(" (adapter {v})")).unwrap_or_default()));
                let snap = super::snapshot_json(&app).await;
                emit("done", "verify", 1.0, json!(format!("{} is connected", def.name)), Some(("status", snap)));
            }
            Err(e) => {
                app.log(&handle, "warn", "live", format!("Connecting {} failed: {e}", def.name));
                emit("error", "verify", 0.9, json!(e.clone()), Some(("error", json!(coded("live_agent_connect_failed", &e)))));
            }
        }
    });
    Ok(json!({ "task_id": task }))
}
