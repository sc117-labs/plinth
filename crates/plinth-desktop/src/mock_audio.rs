//! Demo-backend versions of the restricted audio IPC for WebView/UI walkthroughs.
//! They never touch a gateway, network, model, file or audio device; all results are synthetic.

use crate::audio_contract::{
    audio_error, begin_job, cancel_job, decode_audio_b64, encode_audio_b64, safe_filename, validate_identity,
    validate_speech_input, validate_wav_magic, AudioCancelReq, AudioSpeechReq, AudioTranscribeReq,
    MAX_AUDIO_BYTES,
};
use serde_json::{json, Value};
use std::{collections::HashMap, sync::Mutex, time::Duration};

type R<T> = Result<T, String>;

fn attempts() -> &'static Mutex<HashMap<String, usize>> {
    static ATTEMPTS: std::sync::OnceLock<Mutex<HashMap<String, usize>>> = std::sync::OnceLock::new();
    ATTEMPTS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn bump(key: &str) -> usize {
    let mut g = attempts().lock().unwrap_or_else(|p| p.into_inner());
    let n = g.entry(key.to_string()).or_insert(0);
    *n += 1;
    *n
}

fn wav_for(input: &str) -> Vec<u8> {
    let samples = 320 + input.chars().count() * 16;
    let data_len = samples * 2;
    let mut out = Vec::with_capacity(44 + data_len);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&((36 + data_len) as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&8000u32.to_le_bytes());
    out.extend_from_slice(&16000u32.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data_len as u32).to_le_bytes());
    let mut state = (input.bytes().fold(17u32, |a, b| (a.wrapping_mul(33).wrapping_add(b as u32))) & 255) as i32 + 1;
    for i in 0..samples {
        state = (state * 33 + i as i32) & 255;
        let v = ((state - 128) * 32) as i16;
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

async fn simulate<F>(request_id: &str, work: F, slow: bool) -> R<Value>
where
    F: std::future::Future<Output = R<Value>>,
{
    let mut guard = begin_job(request_id)?;
    let cancel = guard.cancel.take().expect("fresh job has a cancel receiver");
    let wait = async move {
        if slow {
            tokio::time::sleep(Duration::from_millis(2500)).await;
        } else {
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        work.await
    };
    tokio::pin!(wait);
    tokio::select! {
        biased;
        _ = cancel => Err(audio_error("The audio request was cancelled.", 0, "audio_cancelled", None)),
        result = &mut wait => result,
    }
}

pub(crate) async fn transcribe_inner(req: AudioTranscribeReq) -> R<Value> {
    if !crate::audio_contract::valid_request_id(&req.request_id) {
        return Err(audio_error("The audio request id must be 32 lowercase hex characters; nothing was sent.", 400, "invalid_request_id", None));
    }
    validate_identity(&req.model, "model")?;
    let filename = safe_filename(&req.filename)?;
    let bytes = decode_audio_b64(&req.data, MAX_AUDIO_BYTES)?;
    validate_wav_magic(&bytes)?;
    let slow = filename.contains("slow");
    let work = async move {
        if filename == "error-once.wav" && bump("asr:error-once") == 1 {
            return Err(audio_error("The demo audio host is busy; try again once.", 429, "rate_limited", Some("1")));
        }
        let text = if req.model.is_empty() {
            format!("mock transcript: {filename}")
        } else {
            format!("mock transcript: {filename} [model={}]", req.model)
        };
        Ok(json!({ "text": text }))
    };
    simulate(&req.request_id, work, slow).await
}

pub(crate) async fn speech_inner(req: AudioSpeechReq) -> R<Value> {
    if !crate::audio_contract::valid_request_id(&req.request_id) {
        return Err(audio_error("The audio request id must be 32 lowercase hex characters; nothing was sent.", 400, "invalid_request_id", None));
    }
    validate_speech_input(&req.input)?;
    validate_identity(&req.model, "model")?;
    validate_identity(&req.voice, "voice")?;
    let slow = req.input.contains("slow");
    let work = async move {
        if req.input == "error once" && bump("tts:error-once") == 1 {
            return Err(audio_error("The demo speech host is busy; try again once.", 429, "rate_limited", Some("1")));
        }
        let mut seed = req.input.clone();
        if !req.model.is_empty() {
            seed.push_str(&format!("|m={}", req.model));
        }
        if !req.voice.is_empty() {
            seed.push_str(&format!("|v={}", req.voice));
        }
        Ok(json!({ "audio": encode_audio_b64(&wav_for(&seed)) }))
    };
    simulate(&req.request_id, work, slow).await
}

pub(crate) fn cancel_inner(req: AudioCancelReq) -> R<Value> {
    Ok(json!({ "cancelled": cancel_job(&req.request_id) }))
}

#[tauri::command]
pub async fn audio_transcribe(req: AudioTranscribeReq) -> R<Value> {
    transcribe_inner(req).await
}

#[tauri::command]
pub async fn audio_speech(req: AudioSpeechReq) -> R<Value> {
    speech_inner(req).await
}

#[tauri::command]
pub fn audio_cancel(req: AudioCancelReq) -> R<Value> {
    cancel_inner(req)
}

#[tauri::command]
pub async fn audio_hosts_status() -> R<Value> {
    Ok(json!({
        "listening": false,
        "transcriptions": { "state": "unconfigured", "configured": false, "ready": false },
        "speech": { "state": "unconfigured", "configured": false, "ready": false },
        "candidates": { "engines": [], "transcriptions": [], "speech": [] }
    }))
}

#[tauri::command]
pub async fn audio_host_start(_req: Value) -> R<Value> {
    Err("The demo backend has no managed audio host; use the real app with a library build and model.".into())
}

#[tauri::command]
pub async fn audio_host_stop(_req: Value) -> R<Value> {
    Ok(json!({ "ok": true }))
}

// ---- Plinth Live (demo backend: synthetic status only; no engine, device or network) ----

fn mock_live_status() -> Value {
    json!({
        "engine": {
            "component": { "installed": false, "supported": true, "state": "not_installed", "pinned_version": "o5.5-93d02467", "version": null, "exe": null, "dir": null, "source": "none", "platform": "windows-x64", "download_bytes": 0, "asset": null },
            "running": false, "port": 0, "pid": 0, "params": null, "model": ""
        },
        "model": { "installed": false, "source": "none", "dir": null, "missing": ["MiniCPM-o-5_5-Q4_K_M.gguf"] },
        "voices": {
            "selected": "default", "default": "default", "repo": "SC117/Plinth-Live-Voices",
            "items": [
                { "id": "default", "builtin": true, "installed": true, "bytes": 0 },
                { "id": "qingling", "builtin": false, "installed": false, "bytes": 230032140u64 },
                { "id": "xiyin", "builtin": false, "installed": false, "bytes": 302549260u64 },
                { "id": "lively_girl", "builtin": false, "installed": false, "bytes": 232821260u64 },
                { "id": "warm_female", "builtin": false, "installed": false, "bytes": 243977740u64 },
                { "id": "cool_female", "builtin": false, "installed": false, "bytes": 280236300u64 },
                { "id": "calm_male", "builtin": false, "installed": false, "bytes": 202140940u64 },
                { "id": "bright_male", "builtin": false, "installed": false, "bytes": 193773580u64 },
                { "id": "neutral", "builtin": false, "installed": false, "bytes": 266290700u64 }
            ]
        },
        "session": null,
        "defaults": { "mode": "full_gpu", "full_gpu": true, "n_cpu_moe": 0, "no_mmap": false, "ngl": 99, "threads": 8, "context": 32768, "max_spoken_tokens": 24, "threshold_gib": 27.5, "vram_free_gb": 24.0, "gpu": { "index": 0, "name": "NVIDIA GeForce RTX 5070 Ti", "uuid": null, "free_gib": 24.0 }, "notes": [] },
        "cua": { "supported": false, "state": { "enabled": false, "state": "off", "target": null, "task": null, "paused": false, "esc_down": false, "pending_card": null, "confirm_ready": false, "quiet_ms": 650, "action_log": [] } },
        "confirm_generation": 0,
        "downloads": [],
        "setup": {
            "needed": true, "ready": false,
            "engine": { "needed": true, "installed": false, "supported": true, "reason": null, "bytes": 784531297u64 },
            "model": { "needed": true, "installed": false, "bytes": 18391250208u64, "exact": true, "approx": false, "tier": "Q4_K_S", "main_present": false },
            "pi": { "needed": true, "installed": false, "supported": true, "reused": null, "bytes": 62104500u64, "error": null },
            "voice": { "needed": false, "id": "default", "bytes": 0 },
            "total_bytes": 19235776005u64, "task": null
        },
        "privacy": { "loopback_only": true, "audio_saved": false, "frames_saved": false, "logs_media": false }
    })
}

#[tauri::command]
pub async fn live_status() -> R<Value> {
    Ok(mock_live_status())
}

#[tauri::command]
pub async fn live_start(_req: Value) -> R<Value> {
    Err("The demo backend has no Live engine; use the real app with a local engine folder and model.".into())
}

#[tauri::command]
pub async fn live_stop() -> R<Value> {
    Ok(mock_live_status())
}

#[tauri::command]
pub async fn live_append_audio(_req: Value) -> R<Value> {
    Err(json!({ "code": "live_no_session", "params": {} }).to_string())
}

#[tauri::command]
pub async fn live_send_text(_req: Value) -> R<Value> {
    Err(json!({ "code": "live_no_session", "params": {} }).to_string())
}

#[tauri::command]
pub async fn live_set_typing(_req: Value) -> R<Value> {
    Ok(json!({ "ok": true }))
}

#[tauri::command]
pub async fn live_barge_in() -> R<Value> {
    Ok(json!({ "ok": true, "expired": [] }))
}

#[tauri::command]
pub async fn live_confirm(_req: Value) -> R<Value> {
    Err(json!({ "code": "live_confirmation_expired", "params": {} }).to_string())
}

#[tauri::command]
pub async fn live_cua_set_enabled(_req: Value) -> R<Value> {
    Ok(mock_live_status()["cua"].clone())
}

#[tauri::command]
pub async fn live_cua_windows() -> R<Value> {
    Ok(json!({ "windows": [] }))
}

#[tauri::command]
pub async fn live_cua_choose_target(_req: Value) -> R<Value> {
    Err(json!({ "code": "cua_windows_only", "params": { "detail": "demo backend" } }).to_string())
}

#[tauri::command]
pub async fn live_cua_clear_target() -> R<Value> {
    Ok(mock_live_status()["cua"].clone())
}

#[tauri::command]
pub async fn live_cua_stop() -> R<Value> {
    Ok(mock_live_status()["cua"].clone())
}

#[tauri::command]
pub async fn live_component_status() -> R<Value> {
    Ok(mock_live_status()["engine"]["component"].clone())
}

#[tauri::command]
pub async fn live_component_install() -> R<Value> {
    Err(json!({ "code": "live_component_not_available", "params": {} }).to_string())
}

#[tauri::command]
pub async fn live_setup_start() -> R<Value> {
    Ok(json!({ "status": "started", "task_id": "live-setup-mock", "setup": { "task_id": "live-setup-mock", "state": "running", "step": "engine", "step_index": 2, "step_total": 5, "pct": 0.1, "step_pct": 0.0, "bytes_done": 0, "bytes_total": 19235776005u64, "rate_bps": 0, "error": null, "pi_failed": false, "pi_error": null } }))
}

#[tauri::command]
pub async fn live_setup_status() -> R<Value> {
    Ok(Value::Null)
}

#[tauri::command]
pub async fn live_model_download() -> R<Value> {
    Ok(json!({ "status": "started", "task_id": "live-mock", "repo": "SC117/MiniCPM-o-5_5-FIT-GGUF", "bytes_total": 21_000_000_000u64, "files": 10 }))
}

#[tauri::command]
pub async fn live_set_voice(_req: Value) -> R<Value> {
    Ok(mock_live_status())
}

#[tauri::command]
pub async fn live_voice_download(req: Option<Value>) -> R<Value> {
    let id = req.as_ref().and_then(|r| r.get("id")).and_then(Value::as_str).unwrap_or("warm_female");
    Ok(json!({ "status": "started", "task_id": "live-voice-mock", "voice": id, "repo": "SC117/Plinth-Live-Voices", "bytes_total": 243977740u64 }))
}

#[tauri::command]
pub async fn live_set_paths(_req: Value) -> R<Value> {
    Ok(mock_live_status())
}

#[tauri::command]
pub fn live_history_list() -> R<Value> {
    Ok(json!([]))
}

#[tauri::command]
pub fn live_history_get(_req: Value) -> R<Value> {
    Err(json!({ "code": "live_history_not_found", "params": {} }).to_string())
}

#[tauri::command]
pub fn live_history_delete(_req: Value) -> R<Value> {
    Err(json!({ "code": "live_history_not_found", "params": {} }).to_string())
}

// ---- Live agent bridge (demo backend: a fixed list, nothing is installed or started) ----

fn mock_live_agents() -> Value {
    json!({
        "folder": null,
        "agents": [
            { "id": "claude", "name": "Claude Code", "found": false, "connected": false, "version": null, "note": "Claude Code was not found on this PC; Live uses the copy you already installed.", "note_code": "cli_not_found", "ready": false },
            { "id": "codex", "name": "Codex", "found": false, "connected": false, "version": null, "note": "Codex was not found on this PC; Live uses the copy you already installed.", "note_code": "cli_not_found", "ready": false },
            { "id": "kiro", "name": "Kiro", "found": false, "connected": false, "version": null, "note": "Kiro was not found on this PC; Live uses the copy you already installed.", "note_code": "cli_not_found", "ready": false },
            { "id": "gemini", "name": "Gemini CLI", "found": false, "connected": false, "version": null, "note": "Gemini CLI was not found on this PC; Live uses the copy you already installed.", "note_code": "cli_not_found", "ready": false },
            { "id": "opencode", "name": "OpenCode", "found": false, "connected": false, "version": null, "note": "OpenCode was not found on this PC; Live uses the copy you already installed.", "note_code": "cli_not_found", "ready": false }
        ],
        "pending": []
    })
}

#[tauri::command]
pub fn live_agents() -> R<Value> {
    Ok(mock_live_agents())
}

#[tauri::command]
pub fn live_agent_connect(_req: Value) -> R<Value> {
    Err(json!({ "code": "live_agent_not_found", "params": { "detail": "The demo backend has no agents." } }).to_string())
}

#[tauri::command]
pub fn live_agent_folder(_req: Value) -> R<Value> {
    Ok(mock_live_agents())
}

#[tauri::command]
pub fn live_agent_access(_req: Value) -> R<Value> {
    Ok(mock_live_agents())
}

#[tauri::command]
pub fn live_agent_draft(_req: Value) -> R<Value> {
    Ok(json!({ "ok": true }))
}

#[tauri::command]
pub fn live_agent_stop() -> R<Value> {
    Ok(json!({ "ok": true, "stopped": false }))
}