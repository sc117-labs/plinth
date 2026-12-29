//! Pi coding-agent component commands (backend only; the chat page's UI arrives separately).
//!
//! Three commands: status, install, uninstall. Installation reuses the generic task controls:
//! `pi_component_install` answers `{ "task_id": "pi-N" }`, emits progress on `task://progress`
//! with `kind: "pi"` and is cancelled through the existing `download_cancel` command for that
//! task id. Nothing is downloaded unless `pi_component_install` is called.

use super::{
    errors::{self, UiErr},
    state::{now_ms, App, TaskCtl},
};
use plinth_core::msg::Code;
use plinth_engines::{
    adapter::{Progress, ProgressEvent},
    pi_component::{self, InstallOptions},
    Library as EngLibrary,
};
use serde_json::{json, Value};
use std::sync::{atomic::Ordering, Arc};
use tauri::{AppHandle, Emitter, State};

type A<'a> = State<'a, Arc<App>>;
type R<T> = Result<T, String>;

fn status_value(lib: &EngLibrary) -> Value {
    serde_json::to_value(pi_component::status(lib)).unwrap_or(Value::Null)
}

/// State of the pinned Pi component: whether a healthy copy is installed, its executable path and
/// version, and the pinned archive's name, URL, size and SHA-256 for this platform. Reads only.
#[tauri::command]
pub async fn pi_component_status(app: A<'_>) -> R<Value> {
    let app = app.inner().clone();
    let root = app.library_root().await;
    tokio::task::spawn_blocking(move || status_value(&EngLibrary::new(root))).await.map_err(|e| e.to_string())
}

/// Start installing the pinned Pi component. Returns the task id; progress goes to
/// `task://progress` (`kind: "pi"`, `task_id` matching), and `download_cancel` with that task id
/// stops it while keeping the partial download for a resume. A healthy installation is a no-op.
#[tauri::command]
pub async fn pi_component_install(handle: AppHandle, app: A<'_>) -> R<Value> {
    let app = app.inner().clone();
    let root = app.library_root().await;
    // Same mirrors/proxy the engine installs use, from the saved settings.
    let options = InstallOptions::with_settings(&app.settings());
    let (task, ctl) = app.register_task("pi")?;
    let t = task.clone();
    tauri::async_runtime::spawn(async move {
        let _done = DoneOnDrop(ctl.clone());
        let emit = |h: &AppHandle, state: &str, pct: f64, message: Value, error: Option<Value>, status: Option<Value>| {
            let mut p = json!({
                "task_id": t,
                "kind": "pi",
                "step": "download",
                "state": state,
                "pct": pct,
                "message": message,
                "ts_ms": now_ms(),
            });
            if let Some(e) = error {
                p["error"] = e;
            }
            if let Some(s) = status {
                p["status"] = s;
            }
            let _ = h.emit("task://progress", p);
        };
        emit(&handle, "running", 0.0, json!("Preparing the Pi component"), None, None);
        let (h2, t2, c2) = (handle.clone(), t.clone(), ctl.clone());
        let result = tokio::task::spawn_blocking(move || {
            let lib = EngLibrary::new(root);
            let sink = PiProgress { ctl: c2, handle: h2, task: t2 };
            pi_component::install(&lib, &sink, &options)
        })
        .await;
        match result {
            Ok(Ok(status)) => {
                app.log(&handle, "info", "pi", format!("Pi {} installed at {}", status.pinned_version, status.dir.display()));
                let status = serde_json::to_value(status).unwrap_or(Value::Null);
                emit(&handle, "done", 1.0, json!("Pi installed"), None, Some(status));
            }
            Ok(Err(plinth_engines::Error::Cancelled)) => {
                app.log(&handle, "warn", "pi", "Installing Pi was cancelled");
                emit(&handle, "cancelled", 0.0, json!("Pi install cancelled"), None, None);
            }
            Ok(Err(e)) => {
                app.log(&handle, "error", "pi", format!("Installing Pi failed: {e}"));
                let u = errors::from_engines(&e);
                emit(&handle, "error", 0.0, u.coded.to_json(), Some(u.json()), None);
            }
            Err(e) => {
                let u: UiErr = errors::ui(Code::InternalError, &[("detail", json!(e.to_string()))], &[]);
                app.log(&handle, "error", "pi", format!("Installing Pi failed: {}", u.english()));
                emit(&handle, "error", 0.0, u.coded.to_json(), Some(u.json()), None);
            }
        }
    });
    Ok(json!({ "task_id": task }))
}

/// Remove the Pi component's own folder (`<library>/components/pi`) and nothing else, then answer
/// the resulting status. Refuses to follow or delete a link/file at that path.
#[tauri::command]
pub async fn pi_component_uninstall(app: A<'_>) -> R<Value> {
    let app = app.inner().clone();
    let root = app.library_root().await;
    tokio::task::spawn_blocking(move || -> R<Value> {
        let lib = EngLibrary::new(root);
        let removed = pi_component::uninstall(&lib).map_err(|e| errors::from_engines(&e).plain())?;
        let status = status_value(&lib);
        Ok(json!({ "removed": removed, "status": status }))
    })
    .await
    .map_err(|e| e.to_string())?
}

struct DoneOnDrop(Arc<TaskCtl>);
impl Drop for DoneOnDrop {
    fn drop(&mut self) {
        self.0.done.store(true, Ordering::SeqCst);
    }
}

/// Forwards downloader/unpacker progress to `task://progress` and answers cancellation from the
/// task control `download_cancel` sets.
struct PiProgress {
    ctl: Arc<TaskCtl>,
    handle: AppHandle,
    task: String,
}

impl Progress for PiProgress {
    fn event(&self, ev: ProgressEvent) {
        let pct = ev
            .total_bytes
            .filter(|t| *t > 0)
            .map(|t| (ev.done_bytes as f64 / t as f64).clamp(0.0, 1.0))
            .unwrap_or(0.0);
        let step = if ev.task.starts_with("unpack") { "unpack" } else { "download" };
        let message = ev.message.unwrap_or(ev.task);
        let _ = self.handle.emit(
            "task://progress",
            json!({
                "task_id": self.task,
                "kind": "pi",
                "step": step,
                "state": "running",
                "pct": pct,
                "bytes_done": ev.done_bytes,
                "bytes_total": ev.total_bytes.unwrap_or(0),
                "message": message,
                "ts_ms": now_ms(),
            }),
        );
    }

    fn cancelled(&self) -> bool {
        self.ctl.cancelled.load(Ordering::SeqCst)
    }
}
