//! Demo-backend local speech recognition commands for UI walkthroughs. No audio device, model, file or network is touched.

use serde_json::{json, Value};
use std::sync::Mutex;
use tauri::{AppHandle, Emitter};

type R<T> = Result<T, String>;

fn seq() -> u64 {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

fn active() -> &'static Mutex<std::collections::HashMap<String, u64>> {
    static ACTIVE: std::sync::OnceLock<Mutex<std::collections::HashMap<String, u64>>> = std::sync::OnceLock::new();
    ACTIVE.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

#[tauri::command]
pub async fn asr_dictation_start(req: Value) -> R<Value> {
    let raw = req["lang"].as_str().unwrap_or("zh");
    let lang = if raw.starts_with("en") { "en" } else { "zh" };
    let id = format!("asr-mock-{}", seq());
    active().lock().unwrap_or_else(|p| p.into_inner()).insert(id.clone(), 0);
    let total = plinth_asr::packs::REQUIRED_TOTAL_BYTES;
    Ok(json!({
        "id": id, "ready": true, "lang": lang, "total_bytes": total,
        "prep": { "state": "ready", "done_bytes": total, "total_bytes": total }
    }))
}

#[tauri::command]
pub async fn asr_dictation_audio(handle: AppHandle, req: Value) -> R<Value> {
    let id = req["id"].as_str().unwrap_or("").to_string();
    let data = req["data"].as_str().unwrap_or("");
    if id.is_empty() || data.is_empty() {
        return Err(json!({ "code": "asr_failed", "params": { "detail": "bad mock audio request" } }).to_string());
    }
    let mut map = active().lock().unwrap_or_else(|p| p.into_inner());
    let Some(n) = map.get_mut(&id) else { return Err(json!({ "code": "asr_failed", "params": { "detail": "no mock dictation" } }).to_string()) };
    *n += 1;
    let text = if *n < 3 { "mock dictation..." } else { "mock dictation text" };
    let _ = handle.emit("asr://partial", json!({ "id": id, "text": text }));
    Ok(json!({ "ok": true }))
}

#[tauri::command]
pub async fn asr_dictation_stop(req: Value) -> R<Value> {
    let id = req["id"].as_str().unwrap_or("").to_string();
    let exists = active().lock().unwrap_or_else(|p| p.into_inner()).remove(&id).is_some();
    if !exists {
        return Err(json!({ "code": "asr_failed", "params": { "detail": "no mock dictation" } }).to_string());
    }
    Ok(json!({ "id": id, "text": "mock dictation text" }))
}

#[tauri::command]
pub async fn asr_dictation_cancel(req: Value) -> R<Value> {
    let id = req["id"].as_str().unwrap_or("").to_string();
    active().lock().unwrap_or_else(|p| p.into_inner()).remove(&id);
    Ok(json!({ "ok": true }))
}

#[tauri::command]
pub fn asr_status() -> Value {
    json!({
        "ready": true, "languages": ["zh", "en"], "packs": ["mock"],
        "total_bytes": plinth_asr::packs::REQUIRED_TOTAL_BYTES
    })
}
