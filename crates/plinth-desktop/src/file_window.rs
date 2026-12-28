//! The system's windows for choosing or saving a file. They belong to the main window, so they stay in front of it.

use tauri::{AppHandle, Manager, Runtime};
use tauri_plugin_dialog::{DialogExt, FileDialogBuilder};

/// A file window with this title. It gets its parent where the dialog plugin's own commands give one as well: Windows and macOS.
pub fn file_window<R: Runtime>(app: &AppHandle<R>, title: String) -> FileDialogBuilder<R> {
    let window = app.dialog().file().set_title(title);
    if cfg!(any(windows, target_os = "macos")) {
        if let Some(main) = app.get_webview_window("main") {
            return window.set_parent(&main);
        }
    }
    window
}
