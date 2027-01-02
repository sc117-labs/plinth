//! The optional desktop pet: a small transparent always-on-top window showing the current Live avatar.
//! It owns no audio, model or capture session; the main window and backend keep the call, and the pet
//! only renders the latest snapshot published by the main window and sends small commands back.
//!
//! Preferences (visible, size, avatar, physical position) live in `desktop-pet.json` next to the
//! other desktop files under the profile's data dir. The window is created lazily, kept hidden
//! while off, and closed back to hidden instead of destroyed.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};
use tauri::menu::{CheckMenuItem, ContextMenu, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::{AppHandle, Emitter, LogicalSize, Manager, PhysicalPosition, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

pub const PET_LABEL: &str = "pet";
const FILE: &str = "desktop-pet.json";
const SIZES: [&str; 3] = ["small", "medium", "large"];

fn prefs_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn lock_prefs() -> MutexGuard<'static, ()> {
    prefs_lock().lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn has_saved_avatar_at(path: &Path) -> bool {
    std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| v.get("avatar").and_then(Value::as_str).map(|a| a == "orb" || a == "chan"))
        .unwrap_or(false)
}

fn has_saved_avatar() -> bool {
    has_saved_avatar_at(&prefs_path())
}

fn data_dir() -> PathBuf {
    plinth_runtime::settings::data_dir().unwrap_or_else(|_| PathBuf::from(".").join("Plinth"))
}

fn prefs_path() -> PathBuf {
    data_dir().join(FILE)
}

fn normalize_prefs(value: Value) -> Value {
    let source = value.as_object().cloned().unwrap_or_default();
    let visible = source.get("visible").and_then(Value::as_bool).unwrap_or(false);
    let size = source.get("size").and_then(Value::as_str).filter(|s| SIZES.contains(s)).unwrap_or("medium");
    let avatar = match source.get("avatar").and_then(Value::as_str) {
        Some("chan") => "chan",
        _ => "orb",
    };
    let position = source
        .get("position")
        .and_then(Value::as_array)
        .filter(|a| a.len() == 2 && a.iter().all(|v| v.as_i64().is_some()))
        .map(|a| json!([a[0].as_i64().unwrap_or(0), a[1].as_i64().unwrap_or(0)]))
        .unwrap_or(Value::Null);
    json!({ "visible": visible, "size": size, "avatar": avatar, "position": position })
}

fn read_prefs_at(path: &Path) -> Value {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map(normalize_prefs).unwrap_or_else(|_| normalize_prefs(Value::Null)),
        Err(_) => normalize_prefs(Value::Null),
    }
}

fn write_prefs_at(path: &Path, value: &Value) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("json.tmp");
    let bytes = serde_json::to_vec(&normalize_prefs(value.clone())).map_err(|e| e.to_string())?;
    std::fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())?;
    Ok(())
}

/// The pet preferences: visible (default false), size (small/medium/large), avatar (orb/chan), position.
pub fn prefs() -> Value {
    read_prefs_at(&prefs_path())
}

fn save_prefs(value: &Value) -> Result<Value, String> {
    let normalized = normalize_prefs(value.clone());
    write_prefs_at(&prefs_path(), &normalized)?;
    Ok(normalized)
}

pub fn is_visible() -> bool {
    prefs()["visible"].as_bool().unwrap_or(false)
}

pub fn size_pixels(size: &str) -> f64 {
    match size {
        "small" => 176.0,
        "large" => 352.0,
        _ => 264.0,
    }
}

/// Whether a saved rectangle overlaps any current monitor work area by enough to grab (32px each way).
fn position_visible(x: i32, y: i32, side: i32, works: &[(i32, i32, i32, i32)]) -> bool {
    if works.is_empty() {
        return true;
    }
    works.iter().any(|&(mx, my, mw, mh)| {
        let left = x.max(mx);
        let top = y.max(my);
        let right = x.saturating_add(side).min(mx.saturating_add(mw));
        let bottom = y.saturating_add(side).min(my.saturating_add(mh));
        right.saturating_sub(left) >= 32 && bottom.saturating_sub(top) >= 32
    })
}

fn work_areas(w: &WebviewWindow) -> Vec<(i32, i32, i32, i32)> {
    w.available_monitors()
        .map(|mons| {
            mons.iter()
                .map(|m| {
                    let a = m.work_area();
                    (a.position.x, a.position.y, a.size.width as i32, a.size.height as i32)
                })
                .collect()
        })
        .unwrap_or_default()
}

fn saved_position_visible(w: &WebviewWindow, x: i32, y: i32, px: f64) -> bool {
    let works = work_areas(w);
    if works.is_empty() {
        return true;
    }
    let scale = w.scale_factor().ok().filter(|s| s.is_finite() && *s > 0.0).unwrap_or(1.0);
    let side = (px * scale).round().max(1.0) as i32;
    position_visible(x, y, side, &works)
}

fn snapshot_cell() -> &'static Mutex<Option<Value>> {
    static CELL: OnceLock<Mutex<Option<Value>>> = OnceLock::new();
    CELL.get_or_init(|| Mutex::new(None))
}

fn last_snapshot() -> Value {
    snapshot_cell().lock().map(|g| g.clone().unwrap_or(Value::Null)).unwrap_or(Value::Null)
}

fn emit_changed(app: &AppHandle) {
    let _ = app.emit("pet://changed", prefs());
}

fn refresh_tray(app: &AppHandle) {
    crate::refresh_tray_menu(app);
}

fn pet_window(app: &AppHandle) -> Result<WebviewWindow, String> {
    if let Some(w) = app.get_webview_window(PET_LABEL) {
        return Ok(w);
    }
    let p = prefs();
    let px = size_pixels(p["size"].as_str().unwrap_or("medium"));
    let window = WebviewWindowBuilder::new(app, PET_LABEL, WebviewUrl::App("pet.html".into()))
        .title("Plinth pet")
        .inner_size(px, px)
        .min_inner_size(120.0, 120.0)
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .decorations(false)
        .transparent(true)
        .always_on_top(true)
        .skip_taskbar(true)
        .shadow(false)
        .focused(false)
        .visible(false)
        .build()
        .map_err(|e| e.to_string())?;
    let _ = window.set_always_on_top(true);
    Ok(window)
}

fn place_default(w: &WebviewWindow, px: f64) {
    if let Ok(Some(monitor)) = w.primary_monitor() {
        let work = monitor.work_area();
        let scale = monitor.scale_factor();
        if scale.is_finite() && scale > 0.0 {
            let side = (px * scale).round() as i32;
            let margin_x = (24.0 * scale).round() as i32;
            let margin_y = (48.0 * scale).round() as i32;
            let x = work.position.x + work.size.width as i32 - side - margin_x;
            let y = work.position.y + work.size.height as i32 - side - margin_y;
            let _ = w.set_position(PhysicalPosition::new(x, y));
            return;
        }
    }
    let _ = w.center();
}

fn apply_visible_locked(app: &AppHandle, p: &mut Value, visible: bool) -> Result<Value, String> {
    if visible {
        let w = pet_window(app)?;
        let px = size_pixels(p["size"].as_str().unwrap_or("medium"));
        let _ = w.set_size(LogicalSize::new(px, px));
        let saved_at = p["position"]
            .as_array()
            .filter(|a| a.len() == 2)
            .and_then(|a| Some((a[0].as_i64()? as i32, a[1].as_i64()? as i32)));
        if let Some((x, y)) = saved_at {
            if saved_position_visible(&w, x, y, px) {
                let _ = w.set_position(PhysicalPosition::new(x, y));
            } else {
                // The saved monitor is gone (or the rectangle is off-screen): come back in a recoverable place.
                place_default(&w, px);
                p["position"] = Value::Null;
            }
        } else {
            place_default(&w, px);
        }
        let _ = w.set_always_on_top(true);
        w.show().map_err(|e| e.to_string())?;
    } else if let Some(w) = app.get_webview_window(PET_LABEL) {
        let _ = w.destroy();
    }
    p["visible"] = json!(visible);
    save_prefs(p)
}

fn apply_visible(app: &AppHandle, visible: bool) -> Result<Value, String> {
    let saved = {
        let _guard = lock_prefs();
        let mut p = prefs();
        apply_visible_locked(app, &mut p, visible)?
    };
    refresh_tray(app);
    emit_changed(app);
    Ok(saved)
}

fn toggle_visible(app: &AppHandle) -> Result<Value, String> {
    let saved = {
        let _guard = lock_prefs();
        let mut p = prefs();
        let next = !p["visible"].as_bool().unwrap_or(false);
        apply_visible_locked(app, &mut p, next)?
    };
    refresh_tray(app);
    emit_changed(app);
    Ok(saved)
}

/// Hides the pet after its own close button/Alt+F4, keeping the app and the main window alive.
pub fn hide_from_window(app: &AppHandle) {
    let saved = {
        let _guard = lock_prefs();
        if let Some(w) = app.get_webview_window(PET_LABEL) {
            let _ = w.destroy();
        }
        let mut p = prefs();
        p["visible"] = json!(false);
        save_prefs(&p).ok()
    };
    if let Some(saved) = saved {
        refresh_tray(app);
        let _ = app.emit("pet://changed", saved);
    }
}

/// Saves the physical position a drag leaves the pet at.
pub fn remember_position(x: i32, y: i32) {
    let _guard = lock_prefs();
    let mut p = prefs();
    if p["position"] == json!([x, y]) {
        return;
    }
    p["position"] = json!([x, y]);
    let _ = save_prefs(&p);
}

/// Brings the pet back at startup when it was left visible; off by default never creates a window.
pub fn restore_on_startup(app: &AppHandle) {
    if is_visible() {
        let _ = apply_visible(app, true);
    }
}

pub fn toggle_from_tray(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let _ = toggle_visible(&app);
    });
}

#[tauri::command]
pub fn pet_status(app: AppHandle) -> Value {
    let mut p = prefs();
    if let Value::Object(m) = &mut p {
        m.insert("snapshot".into(), last_snapshot());
        m.insert("lang".into(), json!(crate::i18n::lang()));
        m.insert("avatar_set".into(), json!(has_saved_avatar()));
        if let Some(w) = app.get_webview_window(PET_LABEL) {
            let position = w.outer_position().map(|pos| json!([pos.x, pos.y])).unwrap_or(Value::Null);
            let size = w.inner_size().map(|s| json!([s.width, s.height])).unwrap_or(Value::Null);
            m.insert("window".into(), json!({ "position": position, "size": size }));
        }
    }
    p
}

#[tauri::command]
pub async fn pet_set_visible(app: AppHandle, req: Value) -> Result<Value, String> {
    apply_visible(&app, req["visible"].as_bool().unwrap_or(false))
}

#[tauri::command]
pub async fn pet_toggle(app: AppHandle) -> Result<Value, String> {
    toggle_visible(&app)
}

#[tauri::command]
pub fn pet_set_avatar(app: AppHandle, req: Value) -> Result<Value, String> {
    let saved = {
        let _guard = lock_prefs();
        let mut p = prefs();
        p["avatar"] = json!(match req["avatar"].as_str() {
            Some("chan") => "chan",
            _ => "orb",
        });
        save_prefs(&p)?
    };
    emit_changed(&app);
    Ok(saved)
}

#[tauri::command]
pub async fn pet_set_size(app: AppHandle, req: Value) -> Result<Value, String> {
    let size = req["size"].as_str().unwrap_or("medium");
    if !SIZES.contains(&size) {
        return Err("unknown desktop pet size".into());
    }
    let saved = {
        let _guard = lock_prefs();
        let mut p = prefs();
        p["size"] = json!(size);
        let px = size_pixels(size);
        if let Some(w) = app.get_webview_window(PET_LABEL) {
            let _ = w.set_size(LogicalSize::new(px, px));
        }
        save_prefs(&p)?
    };
    refresh_tray(&app);
    emit_changed(&app);
    Ok(saved)
}

#[tauri::command]
pub async fn pet_set_position(app: AppHandle, req: Value) -> Result<Value, String> {
    let x = req["x"].as_i64().unwrap_or(0) as i32;
    let y = req["y"].as_i64().unwrap_or(0) as i32;
    if let Some(w) = app.get_webview_window(PET_LABEL) {
        w.set_position(PhysicalPosition::new(x, y)).map_err(|e| e.to_string())?;
    }
    // The window's own Moved event persists the position through remember_position().
    Ok(prefs())
}

#[tauri::command]
pub fn pet_publish(app: AppHandle, req: Value) -> Value {
    let snapshot = req.get("snapshot").cloned().unwrap_or(Value::Null);
    if let Ok(mut g) = snapshot_cell().lock() {
        *g = Some(snapshot.clone());
    }
    if is_visible() {
        let _ = app.emit("pet://state", snapshot);
    }
    json!({ "ok": true })
}

#[tauri::command]
pub fn pet_ready(app: AppHandle) -> Value {
    let _ = app.emit("pet://ready", prefs());
    json!({ "ok": true })
}

#[tauri::command]
pub fn pet_command(app: AppHandle, req: Value) -> Result<Value, String> {
    let action = req["action"].as_str().unwrap_or("");
    if !["start", "stop", "mute", "interrupt"].contains(&action) {
        return Err("unknown desktop pet command".into());
    }
    let _ = app.emit("pet://command", json!({ "action": action }));
    Ok(json!({ "ok": true, "action": action }))
}

#[tauri::command]
pub async fn pet_drag(app: AppHandle) -> Result<Value, String> {
    if let Some(w) = app.get_webview_window(PET_LABEL) {
        w.start_dragging().map_err(|e| e.to_string())?;
    }
    Ok(json!({ "ok": true }))
}

#[tauri::command]
pub async fn pet_show_main(app: AppHandle, req: Option<Value>) -> Value {
    crate::show_window_rt(&app);
    // Clicking the pet's attention badge names the card to show ("confirm:<id>", "run:<id>", "web:<id>").
    if let Some(card) = req.as_ref().and_then(|r| r.get("card")).and_then(Value::as_str).map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 200 && !s.chars().any(char::is_control)) {
        let _ = app.emit("pet://show-card", json!({ "card": card }));
    }
    json!({ "ok": true })
}

#[tauri::command]
pub async fn pet_menu(app: AppHandle) -> Result<Value, String> {
    let p = prefs();
    let snap = last_snapshot();
    let active = snap["active"].as_bool().unwrap_or(false);
    let muted = snap["muted"].as_bool().unwrap_or(false);
    let current_size = p["size"].as_str().unwrap_or("medium");
    let start_stop = if active {
        MenuItem::with_id(&app, "pet:stop", crate::i18n::tr("pet.end_call", &[]), true, None::<&str>).map_err(|e| e.to_string())?
    } else {
        MenuItem::with_id(&app, "pet:start", crate::i18n::tr("pet.start_call", &[]), true, None::<&str>).map_err(|e| e.to_string())?
    };
    let mute = MenuItem::with_id(
        &app,
        "pet:mute",
        crate::i18n::tr(if muted { "pet.unmute" } else { "pet.mute" }, &[]),
        true,
        None::<&str>,
    )
    .map_err(|e| e.to_string())?;
    let small = CheckMenuItem::with_id(&app, "pet:size:small", crate::i18n::tr("pet.size_small", &[]), true, current_size == "small", None::<&str>).map_err(|e| e.to_string())?;
    let medium = CheckMenuItem::with_id(&app, "pet:size:medium", crate::i18n::tr("pet.size_medium", &[]), true, current_size == "medium", None::<&str>).map_err(|e| e.to_string())?;
    let large = CheckMenuItem::with_id(&app, "pet:size:large", crate::i18n::tr("pet.size_large", &[]), true, current_size == "large", None::<&str>).map_err(|e| e.to_string())?;
    let size_items: [&dyn tauri::menu::IsMenuItem<_>; 3] = [&small, &medium, &large];
    let size_menu = Submenu::with_items(&app, crate::i18n::tr("pet.size", &[]), true, &size_items).map_err(|e| e.to_string())?;
    let sep = PredefinedMenuItem::separator(&app).map_err(|e| e.to_string())?;
    let show_main = MenuItem::with_id(&app, "pet:show_main", crate::i18n::tr("pet.show_plinth", &[]), true, None::<&str>).map_err(|e| e.to_string())?;
    let hide = MenuItem::with_id(&app, "pet:hide", crate::i18n::tr("pet.hide", &[]), true, None::<&str>).map_err(|e| e.to_string())?;
    let items: [&dyn tauri::menu::IsMenuItem<_>; 6] = [&start_stop, &mute, &size_menu, &sep, &show_main, &hide];
    let menu = Menu::with_items(&app, &items).map_err(|e| e.to_string())?;
    if let Some(w) = app.get_webview_window(PET_LABEL) {
        menu.popup(w.as_ref().window()).map_err(|e| e.to_string())?;
    }
    Ok(json!({ "ok": true }))
}

/// Handles the pet's native context menu items (called by the shared app menu event listener).
pub fn handle_menu_event(app: &AppHandle, id: &str) {
    match id {
        "pet:start" => {
            let _ = app.emit("pet://command", json!({ "action": "start" }));
        }
        "pet:stop" => {
            let _ = app.emit("pet://command", json!({ "action": "stop" }));
        }
        "pet:mute" => {
            let _ = app.emit("pet://command", json!({ "action": "mute" }));
        }
        "pet:size:small" | "pet:size:medium" | "pet:size:large" => {
            let size = id.rsplit(':').next().unwrap_or("medium").to_string();
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let _ = pet_set_size(app, json!({ "size": size })).await;
            });
        }
        "pet:show_main" => crate::show_window_rt(app),
        "pet:hide" => {
            let _ = apply_visible(app, false);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_off_medium_orb_without_position() {
        let p = normalize_prefs(Value::Null);
        assert_eq!(p, json!({ "visible": false, "size": "medium", "avatar": "orb", "position": null }));
    }

    #[test]
    fn bad_values_fall_back_and_positions_are_kept() {
        let p = normalize_prefs(json!({ "visible": true, "size": "huge", "avatar": "dragon", "position": [120, -40] }));
        assert_eq!(p, json!({ "visible": true, "size": "medium", "avatar": "orb", "position": [120, -40] }));
        assert_eq!(normalize_prefs(json!({ "avatar": "chan", "size": "large" }))["avatar"], "chan");
        assert_eq!(normalize_prefs(json!({ "position": [1] }))["position"], Value::Null);
    }

    #[test]
    fn prefs_round_trip_and_position_remember() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        assert_eq!(read_prefs_at(&path)["visible"], json!(false));
        write_prefs_at(&path, &json!({ "visible": true, "size": "small", "avatar": "chan" })).unwrap();
        let p = read_prefs_at(&path);
        assert_eq!(p["visible"], json!(true));
        assert_eq!(p["size"], json!("small"));
        assert_eq!(p["avatar"], json!("chan"));
        assert_eq!(size_pixels("small"), 176.0);
        assert_eq!(size_pixels("medium"), 264.0);
        assert_eq!(size_pixels("large"), 352.0);
    }

    #[test]
    fn saved_avatar_flag_tracks_an_explicit_choice() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        assert!(!has_saved_avatar_at(&path));
        std::fs::write(&path, br#"{"visible":false}"#).unwrap();
        assert!(!has_saved_avatar_at(&path));
        std::fs::write(&path, br#"{"avatar":"chan"}"#).unwrap();
        assert!(has_saved_avatar_at(&path));
        std::fs::write(&path, br#"{"avatar":"orb"}"#).unwrap();
        assert!(has_saved_avatar_at(&path));
        std::fs::write(&path, br#"{"avatar":"dragon"}"#).unwrap();
        assert!(!has_saved_avatar_at(&path));
    }

    #[test]
    fn saved_position_requires_a_recoverable_overlap_with_a_monitor_work_area() {
        let works = [(0, 0, 1920, 1040), (1920, 0, 2560, 1440)];
        assert!(position_visible(100, 100, 264, &works));
        assert!(position_visible(2200, 100, 264, &works), "second monitor");
        assert!(!position_visible(6000, 6000, 264, &works), "disconnected monitor");
        assert!(!position_visible(-250, 100, 264, &works), "only 14px visible");
        assert!(position_visible(-230, 100, 264, &works), "34px grabbable");
        assert!(!position_visible(100, 1030, 264, &works), "outside the work area below the taskbar");
        assert!(position_visible(0, 0, 264, &[]), "no monitor info leaves a saved position alone");
    }
}
