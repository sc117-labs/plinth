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

/// Keeps the Pi host in step with a component status (after install, uninstall, or a fresh status read).
pub(super) fn sync_host_executable(app: &App, status: &pi_component::PiStatus) {
    app.chats.sync_pi_status(status);
}

/// Re-resolves the pinned Pi executable under the active library root on a blocking thread, so a library switch or move
/// leaves the Pi host wired to that library's installed copy (or clear when the new root has none).
pub(super) async fn refresh_pi_executable_for_library(app: &Arc<App>, root: &std::path::Path) -> bool {
    let app = app.clone();
    let root = root.to_path_buf();
    tokio::task::spawn_blocking(move || app.chats.refresh_pi_executable(&root)).await.unwrap_or(false)
}

/// Applies a finished install only when the active library is still the root the install targeted. When the active
/// library changed meanwhile the host is refreshed from the current root and the status is omitted, so the done event
/// cannot claim the previous library's install to the new one.
pub(super) async fn finish_install_in_root(app: &Arc<App>, installed_root: &std::path::Path, status: &pi_component::PiStatus) -> Value {
    let current = app.library_root().await;
    if current == installed_root {
        sync_host_executable(app, status);
        serde_json::to_value(status).unwrap_or(Value::Null)
    } else {
        refresh_pi_executable_for_library(app, &current).await;
        Value::Null
    }
}

/// State of the pinned Pi component: whether a healthy copy is installed, its executable path and
/// version, and the pinned archive's name, URL, size and SHA-256 for this platform. Reads only.
#[tauri::command]
pub async fn pi_component_status(app: A<'_>) -> R<Value> {
    let app = app.inner().clone();
    let mut root = app.library_root().await;
    // A path-only library switch can happen while hashing the component: report the current library's status and wire
    // the host to the same library, never to the root captured before the switch.
    let status = loop {
        let probe_root = root.clone();
        let status = tokio::task::spawn_blocking(move || pi_component::status(&EngLibrary::new(probe_root))).await.map_err(|e| e.to_string())?;
        let current = app.library_root().await;
        if current == root {
            sync_host_executable(&app, &status);
            break status;
        }
        root = current;
    };
    Ok(serde_json::to_value(status).unwrap_or(Value::Null))
}

/// Start installing the pinned Pi component. Returns the task id; progress goes to
/// `task://progress` (`kind: "pi"`, `task_id` matching), and `download_cancel` with that task id
/// stops it while keeping the partial download for a resume. A healthy installation is a no-op.
#[tauri::command]
pub async fn pi_component_install(handle: AppHandle, app: A<'_>) -> R<Value> {
    let app = app.inner().clone();
    let root = app.library_root().await;
    let install_root = root.clone();
    // Same mirrors/proxy the engine installs use, from the saved settings.
    let options = InstallOptions::with_settings(&app.settings());
    // The running task is what the library move gate sees: a move refuses while this task is unfinished.
    let (task, ctl) = begin_install_task(&app)?;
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
                let status_json = finish_install_in_root(&app, &install_root, &status).await;
                app.log(&handle, "info", "pi", format!("Pi {} installed at {}", status.pinned_version, status.dir.display()));
                let status = if status_json.is_null() { None } else { Some(status_json) };
                emit(&handle, "done", 1.0, json!("Pi installed"), None, status);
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

fn begin_install_task(app: &Arc<App>) -> R<(String, Arc<TaskCtl>)> {
    app.register_task("pi")
}

/// Remove the Pi component's own folder (`<library>/components/pi`) and nothing else, then answer
/// the resulting status. Refuses to follow or delete a link/file at that path. Like the library's
/// other removal commands this takes the library write gate before resolving the root and holds it
/// through the blocking removal, so a concurrent Settings -> Storage library move cannot overlap.
#[tauri::command]
pub async fn pi_component_uninstall(app: A<'_>) -> R<Value> {
    uninstall_inner(app.inner().clone()).await
}

pub(super) async fn uninstall_inner(app: Arc<App>) -> R<Value> {
    let _write = app.begin_write()?;
    let root = app.library_root().await;
    let uninstall_root = root.clone();
    let result = tokio::task::spawn_blocking(move || -> R<Value> {
        // Keep the write guard alive until the blocking uninstall has finished.
        let _write = _write;
        let lib = EngLibrary::new(root);
        let removed = pi_component::uninstall(&lib).map_err(|e| errors::from_engines(&e).plain())?;
        let status = status_value(&lib);
        Ok(json!({ "removed": removed, "status": status }))
    })
    .await
    .map_err(|e| e.to_string())??;
    let current = app.library_root().await;
    // Keep a compatible Pi already on this PC wired after the pinned component is removed.
    refresh_pi_executable_for_library(&app, &current).await;
    let _ = uninstall_root;
    Ok(result)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pi_install_registers_a_task_that_the_library_move_gate_sees() {
        let d = tempfile::tempdir().unwrap();
        let app = Arc::new(App::for_test(d.path()));
        let gate = app.begin_move().unwrap();
        assert!(begin_install_task(&app).is_err(), "an install cannot start while the library moves");
        drop(gate);
        let (_task, ctl) = begin_install_task(&app).expect("install registers its task once the move ends");
        let err = app.begin_move().err().expect("a running Pi install refuses the move");
        assert!(err.contains("lib_move_writing"), "{err}");
        ctl.done.store(true, Ordering::SeqCst);
        assert!(app.begin_move().is_ok(), "once finished the move is free again");
    }

    #[tokio::test]
    async fn pi_uninstall_holds_the_library_write_gate_and_refuses_during_a_move() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("lib");
        let canary = root.join("components/pi/1.12.0/windows-x64/canary.txt");
        std::fs::create_dir_all(canary.parent().unwrap()).unwrap();
        std::fs::write(&canary, b"keep").unwrap();
        let app = Arc::new(App::for_test(d.path()));
        app.settings.lock().unwrap().active_library = Some(root.clone());

        let gate = app.begin_move().unwrap();
        let err = uninstall_inner(app.clone()).await.unwrap_err();
        assert!(err.contains("lib_move_in_progress"), "uninstall is refused while the library moves: {err}");
        assert_eq!(std::fs::read(&canary).unwrap(), b"keep", "a refused uninstall removed nothing");
        drop(gate);

        // Once the move ends the uninstall removes the component; its write guard is moved into the
        // blocking closure and released only after removal returns, so a move cannot overlap it.
        let out = uninstall_inner(app.clone()).await.unwrap();
        assert_eq!(out["removed"], json!(true));
        assert!(!root.join("components/pi").exists());
        let write = app.begin_write().unwrap();
        assert!(app.begin_move().is_err(), "a writer blocks a move");
        drop(write);
        assert!(app.begin_move().is_ok());
    }
}
