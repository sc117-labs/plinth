//! The optional desktop pet: a small transparent always-on-top window showing the current Live avatar.
//! It owns no audio, model or capture session; the main window and backend keep the call, and the pet
//! only renders the latest snapshot published by the main window and sends small commands back.
//!
//! Preferences (visible, size, avatar, physical position) live in `desktop-pet.json` next to the
//! other desktop files under the profile's data dir. The window is created lazily, kept hidden
//! while off, and closed back to hidden instead of destroyed.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use tauri::menu::{CheckMenuItem, ContextMenu, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::{AppHandle, Emitter, LogicalSize, Manager, PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

pub const PET_LABEL: &str = "pet";
pub const CAPTIONS_LABEL: &str = "pet-captions";
const FILE: &str = "desktop-pet.json";
const SIZES: [&str; 3] = ["small", "medium", "large"];
const CAPTION_MIN_WIDTH: f64 = 340.0;
// The extra width and height leave room around the bubbles for the whole 18px shadow blur
// (offset 6px down) plus the 9px tail, so the shadow is never clipped by the window edge.
const CAPTION_EXTRA_WIDTH: f64 = 32.0;
const CAPTION_HEIGHT: f64 = 208.0;
const CAPTION_PAD_X: f64 = 26.0;
const CAPTION_PAD_TOP: f64 = 20.0;
const CAPTION_PAD_BOTTOM: f64 = 30.0;
const CAPTION_TAIL_EXTENT: f64 = 8.0;
const CAPTION_GAP: f64 = 11.0;
const CAPTION_BADGE_BOX: f64 = 32.0;
const CHAN_ART_H: f64 = 97.0;
const CHAN_HEAD_ROW: f64 = 9.0;
// The idle platform's lowest pixel fills art row 91 (the biggest speaking ripple reaches 97).
const CHAN_PLATFORM_BOTTOM_ROW: f64 = 91.0;
// The orb's idle outer ring is 76% of the window, inset 14% with a 1.3 outer scale:
// top = 0.5 - (0.76 * 0.72 * 1.3) / 2, bottom = 1 - top.
const ORB_TOP: f64 = 0.14432;
const ORB_BOTTOM: f64 = 0.85568;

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
    let captions = source.get("captions").and_then(Value::as_bool).unwrap_or(true);
    let position = source
        .get("position")
        .and_then(Value::as_array)
        .filter(|a| a.len() == 2 && a.iter().all(|v| v.as_i64().is_some()))
        .map(|a| json!([a[0].as_i64().unwrap_or(0), a[1].as_i64().unwrap_or(0)]))
        .unwrap_or(Value::Null);
    json!({ "visible": visible, "size": size, "avatar": avatar, "position": position, "captions": captions })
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

fn caption_window_size(pet_px: f64) -> (f64, f64) {
    ((pet_px + 80.0).max(CAPTION_MIN_WIDTH) + CAPTION_EXTRA_WIDTH, CAPTION_HEIGHT)
}

/// The ink bounds of the pet avatar inside its square window, in CSS pixels from the window top.
fn caption_avatar_bounds(avatar: &str, pet_px: f64, scale: f64) -> (f64, f64) {
    if avatar == "chan" {
        let dpr = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
        let art_scale = (pet_px * dpr / CHAN_ART_H).floor().max(1.0);
        let canvas_h = CHAN_ART_H * art_scale / dpr;
        let canvas_top = (pet_px - canvas_h) / 2.0;
        let top = canvas_top + CHAN_HEAD_ROW * art_scale / dpr;
        (top, canvas_top + CHAN_PLATFORM_BOTTOM_ROW * art_scale / dpr)
    } else {
        (pet_px * ORB_TOP, pet_px * ORB_BOTTOM)
    }
}

/// Where the caption window's top goes relative to the pet window's top, in CSS pixels, for above/below.
/// Above, the tail tip sits CAPTION_GAP px above the avatar's visual top; below (tail hidden) the first
/// bubble sits CAPTION_GAP px below the avatar's visual bottom.
fn caption_vertical_offsets(avatar: &str, pet_px: f64, scale: f64) -> (f64, f64) {
    let (top, bottom) = caption_avatar_bounds(avatar, pet_px, scale);
    let above = top - CAPTION_GAP - (CAPTION_HEIGHT - (CAPTION_PAD_BOTTOM - CAPTION_TAIL_EXTENT));
    let below = bottom + CAPTION_GAP - CAPTION_PAD_TOP;
    (above, below)
}

/// When the attention badge is shown and the model bubble's bottom strip would cross it, cap the
/// reply bubble's width so the badge stays clear. None when the badge cannot overlap the bubbles.
fn caption_reply_max(
    avatar: &str,
    pet_px: f64,
    scale: f64,
    pet_left_rel: f64,
    below: bool,
    attention: bool,
    window_width: f64,
) -> Option<f64> {
    if !attention || below {
        return None;
    }
    let (visual_top, _) = caption_avatar_bounds(avatar, pet_px, scale);
    let model_bottom = visual_top - CAPTION_GAP - CAPTION_TAIL_EXTENT;
    let badge_top = 0.1 * pet_px;
    let badge_bottom = badge_top + CAPTION_BADGE_BOX;
    if !(model_bottom > badge_top && model_bottom - 34.0 < badge_bottom) {
        return None;
    }
    let badge_left_local = pet_left_rel + 0.9 * pet_px - CAPTION_BADGE_BOX;
    let default_max = 0.86 * (window_width - 2.0 * CAPTION_PAD_X);
    let safe = (badge_left_local - CAPTION_PAD_X - 4.0).min(default_max).max(96.0);
    Some(safe.floor())
}

fn overlap_area(ax: i32, ay: i32, aw: i32, ah: i32, bx: i32, by: i32, bw: i32, bh: i32) -> i64 {
    let l = (ax as i64).max(bx as i64);
    let t = (ay as i64).max(by as i64);
    let r = (ax as i64 + aw as i64).min(bx as i64 + bw as i64);
    let b = (ay as i64 + ah as i64).min(by as i64 + bh as i64);
    (r - l).max(0) * (b - t).max(0)
}

/// Places the caption window above the pet when there is room, otherwise below it, and shifts it
/// horizontally into the pet's current monitor work area so edge positions never push it off-screen.
fn caption_placement(
    px: i32,
    py: i32,
    pw: i32,
    ph: i32,
    bw: i32,
    bh: i32,
    above_offset: i32,
    below_offset: i32,
    works: &[(i32, i32, i32, i32)],
    margin: i32,
) -> (i32, i32, bool) {
    let above_y = py.saturating_add(above_offset);
    let below_y = py.saturating_add(below_offset);
    if works.is_empty() {
        let x = px.saturating_add(pw / 2).saturating_sub(bw / 2);
        if above_y >= 0 {
            return (x, above_y, false);
        }
        return (x, below_y, true);
    }
    let work = works
        .iter()
        .max_by_key(|w| overlap_area(px, py, pw, ph, w.0, w.1, w.2, w.3))
        .copied()
        .unwrap_or(works[0]);
    let (wx, wy, ww, wh) = work;
    let min_x = wx.saturating_add(margin);
    let max_x = wx.saturating_add(ww).saturating_sub(margin).saturating_sub(bw).max(min_x);
    let x = px
        .saturating_add(pw / 2)
        .saturating_sub(bw / 2)
        .clamp(min_x, max_x);
    let min_y = wy.saturating_add(margin);
    let max_y = wy.saturating_add(wh).saturating_sub(margin).saturating_sub(bh).max(min_y);
    if above_y >= min_y && above_y <= max_y {
        return (x, above_y, false);
    }
    if below_y >= min_y && below_y <= max_y {
        return (x, below_y, true);
    }
    let above_clamped = above_y.clamp(min_y, max_y);
    let below_clamped = below_y.clamp(min_y, max_y);
    if (above_y.saturating_sub(above_clamped)).abs() <= (below_y.saturating_sub(below_clamped)).abs() {
        (x, above_clamped, false)
    } else {
        (x, below_clamped, true)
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

fn caption_cell() -> &'static Mutex<Value> {
    static CELL: OnceLock<Mutex<Value>> = OnceLock::new();
    CELL.get_or_init(|| Mutex::new(Value::Null))
}

fn caption_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

static CAPTION_EPOCH: AtomicU64 = AtomicU64::new(0);
static CAPTION_REPOSITION_PENDING: AtomicBool = AtomicBool::new(false);

fn bump_caption_epoch() {
    CAPTION_EPOCH.fetch_add(1, Ordering::SeqCst);
}

fn last_caption() -> Value {
    caption_cell().lock().map(|g| g.clone()).unwrap_or(Value::Null)
}

fn set_caption(value: Value) {
    if let Ok(mut g) = caption_cell().lock() {
        *g = value;
    }
}

fn blank_caption(enabled: bool) -> Value {
    json!({
        "user": "",
        "model": "",
        "leaving": false,
        "theme": "system",
        "lang": "zh-CN",
        "reducedMotion": false,
        "placement": "above",
        "tailX": 0.5,
        "attention": false,
        "replyMax": null,
        "enabled": enabled,
    })
}

fn caption_from_snapshot(snapshot: &Value) -> Value {
    let c = snapshot.get("captions").cloned().unwrap_or(Value::Null);
    json!({
        "user": c.get("user").and_then(Value::as_str).unwrap_or("").trim(),
        "model": c.get("model").and_then(Value::as_str).unwrap_or("").trim(),
        "leaving": c.get("leaving").and_then(Value::as_bool).unwrap_or(false),
        "theme": snapshot.get("theme").and_then(Value::as_str).unwrap_or("system"),
        "lang": snapshot.get("lang").and_then(Value::as_str).unwrap_or("zh-CN"),
        "reducedMotion": snapshot.get("reducedMotion").and_then(Value::as_bool).unwrap_or(false),
        "attention": snapshot.get("needsAttention").and_then(Value::as_bool).unwrap_or(false),
    })
}

fn caption_same(previous: &Value, next: &Value) -> bool {
    if !previous.is_object() || !next.is_object() {
        return false;
    }
    ["user", "model", "leaving", "theme", "lang", "reducedMotion", "attention"]
        .iter()
        .all(|key| previous.get(*key) == next.get(*key))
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
    reset_pet_caption_region_state();
    Ok(window)
}

#[cfg(windows)]
fn mark_caption_window(window: &WebviewWindow) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetWindowLongPtrW, GWL_EXSTYLE, WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    };
    if let Ok(hwnd) = window.hwnd() {
        let h = hwnd.0 as usize as _;
        // SAFETY: the handle belongs to the caption window; the call only adjusts extended window styles.
        unsafe {
            let style = GetWindowLongPtrW(h, GWL_EXSTYLE);
            let next = (style & !(WS_EX_APPWINDOW as isize))
                | WS_EX_TOOLWINDOW as isize
                | WS_EX_NOACTIVATE as isize;
            if next != style {
                SetWindowLongPtrW(h, GWL_EXSTYLE, next);
            }
        }
    }
}

#[cfg(not(windows))]
fn mark_caption_window(_window: &WebviewWindow) {}

fn caption_holes_cell() -> &'static Mutex<Vec<[f64; 4]>> {
    static CELL: OnceLock<Mutex<Vec<[f64; 4]>>> = OnceLock::new();
    CELL.get_or_init(|| Mutex::new(Vec::new()))
}

#[cfg(windows)]
type PetRegionKey = (usize, u32, u32, Vec<[i32; 4]>);

#[cfg(windows)]
fn pet_region_last() -> &'static Mutex<Option<PetRegionKey>> {
    static LAST: OnceLock<Mutex<Option<PetRegionKey>>> = OnceLock::new();
    LAST.get_or_init(|| Mutex::new(None))
}

#[cfg(windows)]
fn pet_region_handle() -> &'static Mutex<Option<usize>> {
    static HANDLE: OnceLock<Mutex<Option<usize>>> = OnceLock::new();
    HANDLE.get_or_init(|| Mutex::new(None))
}

#[cfg(windows)]
fn reset_pet_caption_region_state() {
    if let Ok(mut g) = pet_region_last().lock() {
        *g = None;
    }
    if let Ok(mut g) = pet_region_handle().lock() {
        *g = None;
    }
}

#[cfg(not(windows))]
fn reset_pet_caption_region_state() {}

#[cfg(windows)]
fn apply_pet_caption_region(pet: &WebviewWindow, bubble: Option<&WebviewWindow>, holes: &[[f64; 4]]) {
    use windows_sys::Win32::Graphics::Gdi::{CombineRgn, CreateRectRgn, DeleteObject, SetWindowRgn, RGN_DIFF};
    let Ok(hwnd) = pet.hwnd() else { return; };
    let Ok(pet_pos) = pet.outer_position() else { return; };
    let Ok(pet_size) = pet.outer_size() else { return; };
    let mut mapped: Vec<[i32; 4]> = Vec::new();
    if !holes.is_empty() {
        if let Some(cap) = bubble {
            if cap.is_visible().unwrap_or(false) {
                if let (Ok(cap_pos), Ok(cap_scale)) = (cap.outer_position(), cap.scale_factor()) {
                    for r in holes {
                        let x = cap_pos.x + (r[0] * cap_scale).round() as i32 - pet_pos.x;
                        let y = cap_pos.y + (r[1] * cap_scale).round() as i32 - pet_pos.y;
                        let w = (r[2] * cap_scale).round() as i32;
                        let h = (r[3] * cap_scale).round() as i32;
                        let x1 = x.max(0);
                        let y1 = y.max(0);
                        let x2 = x.saturating_add(w).min(pet_size.width as i32);
                        let y2 = y.saturating_add(h).min(pet_size.height as i32);
                        if x2 > x1 && y2 > y1 {
                            mapped.push([x1, y1, x2, y2]);
                        }
                    }
                }
            }
        }
    }
    mapped.sort_unstable();
    mapped.dedup();
    let handle = hwnd.0 as usize;
    let key = (handle, pet_size.width, pet_size.height, mapped.clone());
    let prev_same_handle = {
        let mut last = pet_region_last().lock().unwrap_or_else(|e| e.into_inner());
        if last.as_ref() == Some(&key) {
            return;
        }
        let prev = last.take();
        *last = Some(key);
        prev.map(|p| p.0 == handle).unwrap_or(false)
    };
    let h = hwnd.0 as usize as _;
    // SAFETY: the handle belongs to the pet window; the region is built from its own bounds and deleted if rejected.
    unsafe {
        if mapped.is_empty() {
            // A fresh window has no custom region; only install the full region when this handle
            // already carries one, and use an explicit rect (NULL makes borderless Tauri windows
            // repaint stray native frame pieces).
            if prev_same_handle {
                let full = CreateRectRgn(0, 0, pet_size.width as i32, pet_size.height as i32);
                if !full.is_null() {
                    if SetWindowRgn(h, full, 1) == 0 {
                        DeleteObject(full);
                    } else if let Ok(mut g) = pet_region_handle().lock() {
                        *g = Some(handle);
                    }
                }
            }
            return;
        }
        let full = CreateRectRgn(0, 0, pet_size.width as i32, pet_size.height as i32);
        if full.is_null() {
            return;
        }
        for r in &mapped {
            let cut = CreateRectRgn(r[0], r[1], r[2], r[3]);
            if !cut.is_null() {
                CombineRgn(full, full, cut, RGN_DIFF);
                DeleteObject(cut);
            }
        }
        if SetWindowRgn(h, full, 1) == 0 {
            DeleteObject(full);
        } else if let Ok(mut g) = pet_region_handle().lock() {
            *g = Some(handle);
        }
    }
}

#[cfg(not(windows))]
fn apply_pet_caption_region(_pet: &WebviewWindow, _bubble: Option<&WebviewWindow>, _holes: &[[f64; 4]]) {}

#[cfg(windows)]
fn refresh_pet_caption_holes(app: &AppHandle) {
    let holes = caption_holes_cell().lock().map(|g| g.clone()).unwrap_or_default();
    let Some(pet) = app.get_webview_window(PET_LABEL) else { return; };
    if holes.is_empty() {
        // No holes: only refresh when this pet HWND already carries a custom region, so a later
        // resize still replaces the old full-window region instead of clipping the larger avatar.
        let installed = pet_region_handle().lock().ok().and_then(|g| *g);
        if installed.is_none() || installed != pet.hwnd().ok().map(|h| h.0 as usize) {
            return;
        }
    }
    let bubble = app.get_webview_window(CAPTIONS_LABEL);
    apply_pet_caption_region(&pet, bubble.as_ref(), &holes);
}

#[cfg(not(windows))]
fn refresh_pet_caption_holes(_app: &AppHandle) {}

/// Public hook for pet window resize/scale events: updates an installed full-window region too.
pub fn refresh_caption_region(app: &AppHandle) {
    refresh_pet_caption_holes(app);
}

fn clear_caption_holes(app: &AppHandle) {
    if let Ok(mut g) = caption_holes_cell().lock() {
        g.clear();
    }
    refresh_pet_caption_holes(app);
}

fn captions_window(app: &AppHandle, pet_px: f64) -> Result<WebviewWindow, String> {
    if let Some(w) = app.get_webview_window(CAPTIONS_LABEL) {
        return Ok(w);
    }
    let (bw, bh) = caption_window_size(pet_px);
    let window = WebviewWindowBuilder::new(app, CAPTIONS_LABEL, WebviewUrl::App("pet-captions.html".into()))
        .title("Plinth pet captions")
        .inner_size(bw, bh)
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .decorations(false)
        .transparent(true)
        .always_on_top(true)
        .skip_taskbar(true)
        .shadow(false)
        .focused(false)
        .focusable(false)
        .visible(false)
        .build()
        .map_err(|e| e.to_string())?;
    let _ = window.set_ignore_cursor_events(true);
    let _ = window.set_always_on_top(true);
    let _ = window.set_focusable(false);
    mark_caption_window(&window);
    Ok(window)
}

fn place_captions_window(
    pet: &WebviewWindow,
    bubble: &WebviewWindow,
    pet_px: f64,
    avatar: &str,
    attention: bool,
) -> Result<(bool, f64, Option<f64>), String> {
    let pos = pet.outer_position().map_err(|e| e.to_string())?;
    let size = pet.outer_size().map_err(|e| e.to_string())?;
    let scale = pet.scale_factor().ok().filter(|s| s.is_finite() && *s > 0.0).unwrap_or(1.0);
    let (bw_l, bh_l) = caption_window_size(pet_px);
    let bw = (bw_l * scale).round().max(1.0) as i32;
    let bh = (bh_l * scale).round().max(1.0) as i32;
    let margin = (8.0 * scale).round() as i32;
    let works = work_areas(pet);
    let (above_rel, below_rel) = caption_vertical_offsets(avatar, pet_px, scale);
    let (x, y, below) = caption_placement(
        pos.x,
        pos.y,
        size.width as i32,
        size.height as i32,
        bw,
        bh,
        (above_rel * scale).round() as i32,
        (below_rel * scale).round() as i32,
        &works,
        margin,
    );
    let _ = bubble.set_size(PhysicalSize::new(bw as u32, bh as u32));
    let _ = bubble.set_position(PhysicalPosition::new(x, y));
    let pet_center = pos.x as f64 + size.width as f64 / 2.0;
    let tail_x = ((pet_center - x as f64) / bw.max(1) as f64).clamp(0.02, 0.98);
    let pet_left_rel = (pos.x - x) as f64 / scale;
    let reply_max = caption_reply_max(avatar, pet_px, scale, pet_left_rel, below, attention, bw as f64 / scale);
    Ok((below, tail_x, reply_max))
}

fn destroy_captions_window(app: &AppHandle) {
    bump_caption_epoch();
    set_caption(Value::Null);
    clear_caption_holes(app);
    if let Some(w) = app.get_webview_window(CAPTIONS_LABEL) {
        let _ = w.emit("pet://captions", blank_caption(false));
        let _ = w.destroy();
    }
}

fn update_caption_window(app: &AppHandle, mut payload: Value) -> Value {
    let p = prefs();
    let enabled = p["captions"].as_bool().unwrap_or(true);
    let pet_visible = is_visible();
    let user = payload["user"].as_str().unwrap_or("").to_string();
    let model = payload["model"].as_str().unwrap_or("").to_string();
    payload["user"] = json!(user);
    payload["model"] = json!(model);
    payload["enabled"] = json!(enabled);
    if !pet_visible || !enabled || (user.trim().is_empty() && model.trim().is_empty()) {
        if !pet_visible || !enabled {
            payload["user"] = json!("");
            payload["model"] = json!("");
            payload["leaving"] = json!(false);
        }
        payload["placement"] = json!("above");
        payload["tailX"] = json!(0.5);
        payload["replyMax"] = Value::Null;
        set_caption(payload.clone());
        if let Some(bubble) = app.get_webview_window(CAPTIONS_LABEL) {
            let _ = bubble.emit("pet://captions", payload.clone());
            let _ = bubble.hide();
        }
        clear_caption_holes(app);
        return payload;
    }
    let Some(pet) = app.get_webview_window(PET_LABEL) else {
        payload["placement"] = json!("above");
        payload["tailX"] = json!(0.5);
        payload["replyMax"] = Value::Null;
        set_caption(payload.clone());
        clear_caption_holes(app);
        return payload;
    };
    let pet_px = size_pixels(p["size"].as_str().unwrap_or("medium"));
    let avatar = p["avatar"].as_str().unwrap_or("orb");
    let attention = payload["attention"].as_bool().unwrap_or(false);
    let epoch = CAPTION_EPOCH.load(Ordering::SeqCst);
    let Ok(bubble) = captions_window(app, pet_px) else {
        set_caption(payload.clone());
        return payload;
    };
    if CAPTION_EPOCH.load(Ordering::SeqCst) != epoch {
        let _ = bubble.destroy();
        set_caption(Value::Null);
        return payload;
    }
    let (below, tail_x, reply_max) = place_captions_window(&pet, &bubble, pet_px, avatar, attention)
        .unwrap_or((false, 0.5, None));
    payload["placement"] = json!(if below { "below" } else { "above" });
    payload["tailX"] = json!(tail_x);
    payload["replyMax"] = reply_max.map(|v| json!(v)).unwrap_or(Value::Null);
    set_caption(payload.clone());
    let _ = bubble.set_ignore_cursor_events(true);
    let _ = bubble.show();
    mark_caption_window(&bubble);
    let _ = bubble.emit("pet://captions", payload.clone());
    refresh_pet_caption_holes(app);
    if CAPTION_EPOCH.load(Ordering::SeqCst) != epoch {
        let _ = bubble.emit("pet://captions", blank_caption(false));
        let _ = bubble.destroy();
        set_caption(Value::Null);
        clear_caption_holes(app);
    }
    payload
}

/// Repositions the caption window after the pet moves or resizes; emits a new placement if it flips.
pub fn reposition_captions(app: &AppHandle) {
    let _guard = match caption_lock().try_lock() {
        Ok(guard) => guard,
        Err(_) => {
            CAPTION_REPOSITION_PENDING.store(true, Ordering::SeqCst);
            return;
        }
    };
    reposition_captions_locked(app);
}

fn drain_caption_reposition(app: &AppHandle) {
    if CAPTION_REPOSITION_PENDING.swap(false, Ordering::SeqCst) {
        reposition_captions(app);
    }
}

fn reposition_captions_locked(app: &AppHandle) {
    let Some(pet) = app.get_webview_window(PET_LABEL) else { return; };
    let Some(bubble) = app.get_webview_window(CAPTIONS_LABEL) else { return; };
    let p = prefs();
    if !p["captions"].as_bool().unwrap_or(true) || !pet.is_visible().unwrap_or(false) {
        return;
    }
    let mut payload = last_caption();
    if !payload.is_object()
        || (payload["user"].as_str().unwrap_or("").trim().is_empty()
            && payload["model"].as_str().unwrap_or("").trim().is_empty())
    {
        return;
    }
    let pet_px = size_pixels(p["size"].as_str().unwrap_or("medium"));
    let avatar = p["avatar"].as_str().unwrap_or("orb");
    let attention = payload["attention"].as_bool().unwrap_or(false);
    if let Ok((below, tail_x, reply_max)) = place_captions_window(&pet, &bubble, pet_px, avatar, attention) {
        let placement = json!(if below { "below" } else { "above" });
        let tail_moved = (payload["tailX"].as_f64().unwrap_or(0.5) - tail_x).abs() > 0.002;
        let old_reply = payload["replyMax"].as_f64();
        let reply_changed = old_reply != reply_max;
        if payload["placement"] != placement || tail_moved || reply_changed {
            payload["placement"] = placement;
            payload["tailX"] = json!(tail_x);
            payload["replyMax"] = reply_max.map(|v| json!(v)).unwrap_or(Value::Null);
            set_caption(payload.clone());
            let _ = bubble.emit("pet://captions", payload);
        }
    }
    refresh_pet_caption_holes(app);
}

fn set_captions_enabled(app: &AppHandle, enabled: bool) -> Result<Value, String> {
    let saved = {
        let _guard = lock_prefs();
        let mut p = prefs();
        p["captions"] = json!(enabled);
        save_prefs(&p)?
    };
    if !enabled {
        destroy_captions_window(app);
    }
    emit_changed(app);
    Ok(saved)
}

fn toggle_captions(app: &AppHandle) -> Result<Value, String> {
    let enabled = prefs()["captions"].as_bool().unwrap_or(true);
    set_captions_enabled(app, !enabled)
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
        if let Ok(mut g) = caption_holes_cell().lock() {
            g.clear();
        }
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
        refresh_pet_caption_holes(app);
    } else {
        destroy_captions_window(app);
        if let Some(w) = app.get_webview_window(PET_LABEL) {
            let _ = w.destroy();
        }
        reset_pet_caption_region_state();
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
        destroy_captions_window(app);
        if let Some(w) = app.get_webview_window(PET_LABEL) {
            let _ = w.destroy();
        }
        reset_pet_caption_region_state();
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
        if let Some(w) = app.get_webview_window(CAPTIONS_LABEL) {
            let position = w.outer_position().map(|pos| json!([pos.x, pos.y])).unwrap_or(Value::Null);
            let size = w.inner_size().map(|s| json!([s.width, s.height])).unwrap_or(Value::Null);
            let visible = w.is_visible().unwrap_or(false);
            m.insert("captions_window".into(), json!({ "position": position, "size": size, "visible": visible }));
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
    // The two avatars have different ink bounds, so captions held on screen must move to the new gap.
    reposition_captions(&app);
    drain_caption_reposition(&app);
    emit_changed(&app);
    Ok(saved)
}

#[tauri::command]
pub async fn pet_set_captions(app: AppHandle, req: Value) -> Result<Value, String> {
    set_captions_enabled(&app, req["captions"].as_bool().unwrap_or(true))
}

#[tauri::command]
pub fn pet_set_caption_holes(app: AppHandle, req: Value) -> Value {
    let mut holes = Vec::new();
    if let Some(arr) = req.get("rects").and_then(Value::as_array) {
        for item in arr.iter().take(16) {
            let Some(a) = item.as_array() else { continue; };
            if a.len() != 4 {
                continue;
            }
            let vals: Vec<f64> = a.iter().filter_map(Value::as_f64).collect();
            if vals.len() == 4 && vals.iter().all(|v| v.is_finite()) && vals[2] > 0.0 && vals[3] > 0.0 {
                holes.push([vals[0], vals[1], vals[2], vals[3]]);
            }
        }
    }
    if let Ok(mut g) = caption_holes_cell().lock() {
        *g = holes;
    }
    refresh_pet_caption_holes(&app);
    json!({ "ok": true })
}

#[tauri::command]
pub fn pet_captions_state(_app: AppHandle) -> Value {
    let p = prefs();
    let mut c = last_caption();
    if !c.is_object() {
        c = blank_caption(false);
    }
    c["enabled"] = json!(is_visible() && p["captions"].as_bool().unwrap_or(true));
    c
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
    reposition_captions(&app);
    drain_caption_reposition(&app);
    refresh_pet_caption_holes(&app);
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
    reposition_captions(&app);
    // The window's own Moved event persists the position through remember_position().
    Ok(prefs())
}

#[tauri::command]
pub async fn pet_publish(app: AppHandle, req: Value) -> Value {
    let snapshot = req.get("snapshot").cloned().unwrap_or(Value::Null);
    if let Ok(mut g) = snapshot_cell().lock() {
        *g = Some(snapshot.clone());
    }
    if is_visible() {
        let _ = app.emit("pet://state", &snapshot);
    }
    let captions = caption_from_snapshot(&snapshot);
    {
        let _guard = caption_lock().lock().unwrap_or_else(|e| e.into_inner());
        let previous = last_caption();
        if !caption_same(&previous, &captions) || previous.get("enabled").is_none() {
            let _ = update_caption_window(&app, captions);
        }
    }
    drain_caption_reposition(&app);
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
    let captions_on = p["captions"].as_bool().unwrap_or(true);
    let captions = CheckMenuItem::with_id(&app, "pet:captions", crate::i18n::tr("pet.captions", &[]), true, captions_on, None::<&str>).map_err(|e| e.to_string())?;
    let show_main = MenuItem::with_id(&app, "pet:show_main", crate::i18n::tr("pet.show_plinth", &[]), true, None::<&str>).map_err(|e| e.to_string())?;
    let hide = MenuItem::with_id(&app, "pet:hide", crate::i18n::tr("pet.hide", &[]), true, None::<&str>).map_err(|e| e.to_string())?;
    let items: [&dyn tauri::menu::IsMenuItem<_>; 7] = [&start_stop, &mute, &captions, &size_menu, &sep, &show_main, &hide];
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
        "pet:captions" => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let _ = toggle_captions(&app);
            });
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
        assert_eq!(p, json!({ "visible": false, "size": "medium", "avatar": "orb", "position": null, "captions": true }));
    }

    #[test]
    fn bad_values_fall_back_and_positions_are_kept() {
        let p = normalize_prefs(json!({ "visible": true, "size": "huge", "avatar": "dragon", "position": [120, -40] }));
        assert_eq!(p, json!({ "visible": true, "size": "medium", "avatar": "orb", "position": [120, -40], "captions": true }));
        assert_eq!(normalize_prefs(json!({ "captions": false }))["captions"], false);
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

    #[test]
    fn caption_placement_flips_below_at_top_and_shifts_inside_edges() {
        let works = [(0, 0, 1920, 1040), (1920, 0, 2560, 1440)];
        let above_off = -144;
        let below_off = 220;
        // Plenty of room above: centred above the pet, overlapping its transparent header for the gap.
        let (x, y, below) = caption_placement(800, 500, 264, 264, 376, 208, above_off, below_off, &works, 8);
        assert!(!below);
        assert_eq!(y, 356);
        assert_eq!(x, 800 + 132 - 188);
        // Near the top edge: flips below the pet.
        let (x, y, below) = caption_placement(0, 4, 264, 264, 376, 208, above_off, below_off, &works, 8);
        assert!(below);
        assert_eq!(y, 224);
        assert_eq!(x, 8);
        // Near the right edge: shifts left to stay in the work area.
        let (x, y, below) = caption_placement(1660, 500, 264, 264, 376, 208, above_off, below_off, &works, 8);
        assert!(!below);
        assert!(x + 376 <= 1920 - 8);
        assert_eq!(x, 1920 - 8 - 376);
        assert_eq!(y, 356);
        // Second monitor: clamps to that monitor, not the primary.
        let (x, y, below) = caption_placement(1920 + 2400, 400, 264, 264, 376, 208, above_off, below_off, &works, 8);
        assert!(!below);
        assert_eq!(x, 1920 + 2560 - 8 - 376);
        assert_eq!(y, 256);
        // Near the bottom of a work area: stays above the pet.
        let (_, y, below) = caption_placement(800, 800, 264, 264, 376, 208, above_off, below_off, &works, 8);
        assert!(!below);
        assert_eq!(y, 656);
        // Left edge: shifts right into the work area.
        let (x, _, below) = caption_placement(-100, 500, 264, 264, 376, 208, above_off, below_off, &works, 8);
        assert!(!below);
        assert_eq!(x, 8);
        // Window sizes: shadow room added around the old content box, fixed height for three lines.
        assert_eq!(caption_window_size(176.0), (372.0, 208.0));
        assert_eq!(caption_window_size(264.0), (376.0, 208.0));
        assert_eq!(caption_window_size(352.0), (464.0, 208.0));
    }

    #[test]
    fn caption_vertical_offsets_leave_an_11px_gap_for_chan_and_orb_at_each_size() {
        // 117-chan medium: art scale 2, canvas top 35, head top 53, idle platform bottom 217.
        assert_eq!(caption_avatar_bounds("chan", 264.0, 1.0), (53.0, 217.0));
        assert_eq!(caption_vertical_offsets("chan", 264.0, 1.0), (-144.0, 208.0));
        // Small: art scale 1, canvas top 39.5, head top 48.5, platform bottom 130.5.
        assert_eq!(caption_avatar_bounds("chan", 176.0, 1.0), (48.5, 130.5));
        // Large: art scale 3, canvas top 30.5, head top 57.5, platform bottom 303.5.
        assert_eq!(caption_avatar_bounds("chan", 352.0, 1.0), (57.5, 303.5));
        // At 1.5x DPR the medium pet fits scale 4, so the head sits closer to the window top.
        let (top, bottom) = caption_avatar_bounds("chan", 264.0, 1.5);
        assert!((top - 26.6667).abs() < 0.01 && (bottom - 245.3333).abs() < 0.01, "{top} {bottom}");
        // Orb medium: outer ring top/bottom from the 76% box, 14% inset and 1.3 outer scale.
        let (orb_top, orb_bottom) = caption_avatar_bounds("orb", 264.0, 1.0);
        assert!((orb_top - 38.10048).abs() < 0.01 && (orb_bottom - 225.89952).abs() < 0.01);
        let (above, below) = caption_vertical_offsets("orb", 264.0, 1.0);
        assert!((above - -158.89952).abs() < 0.01 && (below - 216.89952).abs() < 0.01);
        // Reply width cap keeps the model bubble left of the 32px attention badge for 117-chan.
        let cap = caption_reply_max("chan", 264.0, 1.0, 56.0, false, true, 376.0).expect("badge overlap is capped");
        assert!((cap - 231.0).abs() <= 1.0, "{cap}");
        assert_eq!(caption_reply_max("chan", 264.0, 1.0, 56.0, false, false, 376.0), None);
        assert_eq!(caption_reply_max("orb", 264.0, 1.0, 56.0, false, true, 376.0), None);
    }

}
