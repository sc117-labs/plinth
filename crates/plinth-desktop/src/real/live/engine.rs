//! Local MiniCPM-o 5.5 engine directory resolution, launch parameters and the loopback
//! llama-omni-server HTTP / WebSocket bridge.
//!
//! The webview never opens a network socket for Live: Rust starts the engine on 127.0.0.1,
//! calls `POST /v1/stream/omni_init` first, and only after it answers `{"success":true}` opens
//! `WS /backend`. Audio and frames stay in memory between IPC and that loopback socket.

use super::super::state::{gib, App};
use futures_util::{SinkExt, StreamExt};
use plinth_runtime::HardwareProfile;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::sync::{mpsc, Mutex};
use tokio_tungstenite::tungstenite::Message;

pub const MODEL_FILE: &str = "MiniCPM-o-5_5-Q4_K_M.gguf";
pub const MODEL_REPO: &str = "openbmb/MiniCPM-o-5_5-gguf";
pub const PINNED_VERSION: &str = "o5.5-93d02467";
pub const VRAM_FULL_GPU_GIB: f64 = 27.5;
pub const CONTEXT_SIZE: u32 = 32768;

/// Files copied with their repository layout; `token2wav-gguf` is the engine's fixed folder name.
pub const MODEL_COMPONENTS: &[&str] = &[
    "audio/MiniCPM-o-5_5-audio-F16.gguf",
    "vision/MiniCPM-o-5_5-vision-F16.gguf",
    "tts/MiniCPM-o-5_5-tts-F16.gguf",
    "tts/MiniCPM-o-5_5-projector-F16.gguf",
    "token2wav-gguf/encoder.gguf",
    "token2wav-gguf/flow_matching.gguf",
    "token2wav-gguf/flow_extra.gguf",
    "token2wav-gguf/causal_hift.gguf",
    "token2wav-gguf/prompt_cache.gguf",
];

/// Every file of the pinned Live model repository, downloaded with the existing HF/ModelScope
/// downloader into `models/openbmb/MiniCPM-o-5_5-gguf/<revision>/...` without renaming folders.
pub const LIVE_MODEL_FILES: &[&str] = &[
    "MiniCPM-o-5_5-Q4_K_M.gguf",
    "audio/MiniCPM-o-5_5-audio-F16.gguf",
    "vision/MiniCPM-o-5_5-vision-F16.gguf",
    "tts/MiniCPM-o-5_5-tts-F16.gguf",
    "tts/MiniCPM-o-5_5-projector-F16.gguf",
    "token2wav-gguf/causal_hift.gguf",
    "token2wav-gguf/encoder.gguf",
    "token2wav-gguf/flow_extra.gguf",
    "token2wav-gguf/flow_matching.gguf",
    "token2wav-gguf/prompt_cache.gguf",
];

fn exe_name() -> &'static str {
    if cfg!(windows) {
        "llama-omni-server.exe"
    } else {
        "llama-omni-server"
    }
}

/// A configured developer engine folder: settings first, then `PLINTH_LIVE_ENGINE_DIR`.
pub fn configured_engine_dir(app: &App) -> (Option<PathBuf>, &'static str) {
    let from_ui = app.ui.lock().ok().and_then(|u| u.get("live_engine_dir").and_then(Value::as_str).map(|s| s.trim().to_string())).filter(|s| !s.is_empty());
    if let Some(dir) = from_ui {
        return (Some(PathBuf::from(dir)), "settings");
    }
    if let Some(dir) = std::env::var_os("PLINTH_LIVE_ENGINE_DIR").map(PathBuf::from).filter(|p| !p.as_os_str().is_empty()) {
        return (Some(dir), "env");
    }
    (None, "none")
}

/// Resolves the executable under an engine folder. The verified build has `build/bin/`; a flat
/// unpacked release folder is accepted too.
pub fn resolve_server_exe(dir: &Path) -> Option<PathBuf> {
    for p in [dir.join("build").join("bin").join(exe_name()), dir.join(exe_name())] {
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

/// The component status in the shape the Pi component introduced (`pi_component_status`): a
/// release download will fill `asset` and `download_bytes` later; this pilot accepts a dev folder.
pub fn component_status(app: &App) -> Value {
    let (dir, source) = configured_engine_dir(app);
    let exe = dir.as_deref().and_then(resolve_server_exe);
    let installed = exe.is_some();
    let (state, dir_json, exe_json) = match (installed, dir.as_ref()) {
        (true, Some(d)) => ("installed", json!(d.display().to_string()), json!(exe.as_ref().map(|p| p.display().to_string()))),
        (false, Some(d)) => ("incomplete", json!(d.display().to_string()), Value::Null),
        _ => ("not_installed", Value::Null, Value::Null),
    };
    json!({
        "installed": installed,
        "supported": true,
        "state": state,
        "pinned_version": PINNED_VERSION,
        "version": if installed { json!(PINNED_VERSION) } else { Value::Null },
        "exe": exe_json,
        "dir": dir_json,
        "source": source,
        "platform": if cfg!(windows) { "windows-x64" } else { "linux-x64" },
        "license": Value::Null,
        "download_bytes": 0,
        // Release packaging is intentionally out of scope for this pilot: the interface is kept
        // for the future component archive, like Pi's pinned asset.
        "asset": Value::Null,
        "dev_dir_env": "PLINTH_LIVE_ENGINE_DIR",
    })
}

/// Configured local model folder: settings, then `PLINTH_LIVE_MODEL_DIR`, then the active library.
pub fn configured_model_dir(app: &App, library_root: &Path) -> (Option<PathBuf>, &'static str) {
    let from_ui = app.ui.lock().ok().and_then(|u| u.get("live_model_dir").and_then(Value::as_str).map(|s| s.trim().to_string())).filter(|s| !s.is_empty());
    if let Some(dir) = from_ui {
        return (Some(PathBuf::from(dir)), "settings");
    }
    if let Some(dir) = std::env::var_os("PLINTH_LIVE_MODEL_DIR").map(PathBuf::from).filter(|p| !p.as_os_str().is_empty()) {
        return (Some(dir), "env");
    }
    let repo = library_root.join("models").join("openbmb").join("MiniCPM-o-5_5-gguf");
    if let Ok(rd) = std::fs::read_dir(&repo) {
        let mut dirs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
        dirs.sort();
        // Prefer a revision that has the main weights; otherwise any revision.
        if let Some(d) = dirs.iter().find(|d| d.join(MODEL_FILE).is_file()) {
            return (Some(d.clone()), "library");
        }
        if let Some(d) = dirs.into_iter().find(|d| d.join("MiniCPM-o-5_5-Q4_K_M.gguf").is_file()) {
            return (Some(d), "library");
        }
    }
    (None, "none")
}

pub fn model_path_of(dir: &Path) -> Option<PathBuf> {
    let p = if dir.is_file() { dir.to_path_buf() } else { dir.join(MODEL_FILE) };
    p.is_file().then_some(p)
}

pub fn model_layout_problems(dir: &Path) -> Vec<String> {
    let base = if dir.is_file() { dir.parent().unwrap_or(dir) } else { dir };
    let mut missing = Vec::new();
    if !dir.join(MODEL_FILE).is_file() && !dir.is_file() {
        missing.push(MODEL_FILE.to_string());
    }
    for rel in MODEL_COMPONENTS {
        if !base.join(rel).is_file() {
            missing.push((*rel).to_string());
        }
    }
    missing
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GpuChoice {
    pub index: usize,
    pub name: String,
    pub uuid: Option<String>,
    pub free_gib: Option<f64>,
    pub total_gib: Option<f64>,
}

/// Default launch parameters from the single card with the most free VRAM. On a multi-GPU
/// machine only one card is used for the estimate and for the child (`CUDA_VISIBLE_DEVICES`);
/// the two cards' free VRAM is never summed.
pub fn plan_params(hw: &HardwareProfile, overrides: &Value) -> Result<Value, String> {
    let cards: Vec<&plinth_runtime::hardware::GpuInfo> = hw.gpus.iter().filter(|g| !g.virtual_display).collect();
    let nvidia: Vec<&plinth_runtime::hardware::GpuInfo> = cards
        .iter()
        .copied()
        .filter(|g| matches!(g.vendor, plinth_runtime::hardware::GpuVendor::Nvidia))
        .collect();
    let pool: Vec<&plinth_runtime::hardware::GpuInfo> = if nvidia.is_empty() { cards.clone() } else { nvidia };
    let ov = overrides.as_object();
    let unknown = ov.map(|m| m.keys().filter(|k| !matches!(k.as_str(), "n_cpu_moe" | "no_mmap" | "ngl" | "threads" | "gpu_index" | "max_spoken_tokens")).cloned().collect::<Vec<_>>()).unwrap_or_default();
    if !unknown.is_empty() {
        return Err(format!("unknown Live parameter: {}", unknown.join(", ")));
    }
    let chosen_index = match ov.and_then(|m| m.get("gpu_index")) {
        Some(v) if v.is_null() => None,
        Some(v) => {
            let i = v.as_u64().ok_or_else(|| "gpu_index must be a non-negative integer".to_string())? as usize;
            if !pool.iter().enumerate().any(|(n, _)| n == i) {
                return Err(format!("gpu_index {i} is not an available graphics card"));
            }
            Some(i)
        }
        None => None,
    };
    let chosen: Option<(usize, &plinth_runtime::hardware::GpuInfo)> = match chosen_index {
        Some(i) => pool.get(i).copied().map(|g| (i, g)),
        None => pool.iter().enumerate().filter(|(_, g)| g.vram_free_mib.is_some()).max_by_key(|(_, g)| g.vram_free_mib.unwrap_or(0)).map(|(i, g)| (i, *g)),
    };
    let free_gib = chosen.and_then(|(_, g)| g.vram_free_mib.map(|m| m as f64 / 1024.0));
    let full = free_gib.is_some_and(|f| f >= VRAM_FULL_GPU_GIB);
    let default_moe = if full { 0 } else { 26 };
    let default_no_mmap = !full;
    let get_u32 = |key: &str, default: u32, max: u32| -> Result<u32, String> {
        match ov.and_then(|m| m.get(key)) {
            None | Some(Value::Null) => Ok(default),
            Some(v) => {
                let n = v.as_u64().ok_or_else(|| format!("{key} must be an integer"))?;
                if n > max as u64 {
                    return Err(format!("{key} must be between 0 and {max}"));
                }
                Ok(n as u32)
            }
        }
    };
    let n_cpu_moe = if !full && !ov.map(|m| m.contains_key("n_cpu_moe")).unwrap_or(false) {
        26
    } else {
        match ov.and_then(|m| m.get("n_cpu_moe")) {
            Some(Value::Null) | None => default_moe,
            Some(v) => {
                let n = v.as_u64().ok_or_else(|| "n_cpu_moe must be an integer".to_string())?;
                if n > 128 {
                    return Err("n_cpu_moe must be between 0 and 128".to_string());
                }
                n as u32
            }
        }
    };
    let no_mmap = match ov.and_then(|m| m.get("no_mmap")) {
        Some(Value::Null) | None => default_no_mmap,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err("no_mmap must be a boolean".to_string()),
    };
    let ngl = get_u32("ngl", 99, 999)?;
    let threads = match ov.and_then(|m| m.get("threads")) {
        None | Some(Value::Null) => 8,
        Some(v) => {
            let n = v.as_u64().ok_or_else(|| "threads must be an integer".to_string())?;
            if n == 0 || n > 256 {
                return Err("threads must be between 1 and 256".to_string());
            }
            n as u32
        }
    };
    let max_spoken_tokens = match ov.and_then(|m| m.get("max_spoken_tokens")) {
        None | Some(Value::Null) => 24,
        Some(v) => {
            let n = v.as_u64().ok_or_else(|| "max_spoken_tokens must be an integer".to_string())?;
            if n == 0 || n > 512 {
                return Err("max_spoken_tokens must be between 1 and 512".to_string());
            }
            n as u32
        }
    };
    let choice = chosen.map(|(index, g)| GpuChoice {
        index,
        name: g.name.clone(),
        uuid: g.uuid.clone(),
        free_gib: g.vram_free_mib.map(|m| (m as f64 / 1024.0 * 10.0).round() / 10.0),
        total_gib: g.vram_total_mib.map(|m| (m as f64 / 1024.0 * 10.0).round() / 10.0),
    });
    let mut notes = vec![];
    if cards.is_empty() {
        notes.push("No graphics card was found; the engine will run on the CPU.".to_string());
    } else if !full {
        notes.push(format!(
            "This card has {} GiB free, below the {VRAM_FULL_GPU_GIB} GiB target for all layers in VRAM; the default keeps 26 MoE layers on the CPU without mmap. You can change it.",
            free_gib.map(|f| format!("{f:.1}")).unwrap_or_else(|| "an unknown amount of".to_string())
        ));
    } else {
        notes.push(format!(
            "This card has {:.1} GiB free; enough for the model in VRAM (above {VRAM_FULL_GPU_GIB} GiB).",
            free_gib.unwrap_or(0.0)
        ));
    }
    Ok(json!({
        "gpu": choice,
        "cards": pool.iter().enumerate().map(|(i, g)| json!({
            "index": i, "name": g.name,
            "free_gib": g.vram_free_mib.map(|m| (m as f64 / 1024.0 * 10.0).round() / 10.0),
            "total_gib": g.vram_total_mib.map(|m| (m as f64 / 1024.0 * 10.0).round() / 10.0),
        })).collect::<Vec<_>>(),
        "mode": if full { "full_gpu" } else { "cpu_moe" },
        "full_gpu": full,
        "n_cpu_moe": n_cpu_moe,
        "no_mmap": no_mmap,
        "ngl": ngl,
        "threads": threads,
        "context": CONTEXT_SIZE,
        "max_spoken_tokens": max_spoken_tokens,
        "threshold_gib": VRAM_FULL_GPU_GIB,
        "vram_free_gib": free_gib.map(|f| (f * 10.0).round() / 10.0),
        "notes": notes,
    }))
}

/// Builds the engine command line. `--host 127.0.0.1`, `-c 32768`, `--seed 123` and the port are
/// fixed here; only the documented tuning fields can be changed by a person.
pub fn build_server_args(model: &Path, port: u16, params: &Value) -> Vec<String> {
    let n = |key: &str, default: u64| params.get(key).and_then(Value::as_u64).unwrap_or(default);
    let mut args = vec![
        "-m".to_string(),
        model.display().to_string(),
        "--host".to_string(),
        "127.0.0.1".to_string(),
        "--port".to_string(),
        port.to_string(),
        "-ngl".to_string(),
        n("ngl", 99).to_string(),
        "-c".to_string(),
        CONTEXT_SIZE.to_string(),
        "-b".to_string(),
        "2048".to_string(),
        "-ub".to_string(),
        "512".to_string(),
        "-t".to_string(),
        n("threads", 8).to_string(),
        "--seed".to_string(),
        "123".to_string(),
    ];
    let moe = n("n_cpu_moe", 0);
    if moe > 0 {
        args.push("--n-cpu-moe".to_string());
        args.push(moe.to_string());
    }
    if params.get("no_mmap").and_then(Value::as_bool).unwrap_or(false) {
        args.push("--no-mmap".to_string());
    }
    args
}

pub fn child_env(selected: &Value, temp_dir: &Path) -> Vec<(String, String)> {
    let mut env = vec![
        ("OMNI_TTS_RETRY_FIRST".into(), "1".into()),
        ("LLAMA_MOE_KEEP_DECODE".into(), "1".into()),
        ("LLAMA_MOE_LOOKAHEAD_PREFETCH".into(), "1".into()),
        ("LLAMA_MOE_LOOKAHEAD_PREFETCH_DEPTH".into(), "8".into()),
        ("LLAMA_MOE_IO_THREADS".into(), "8".into()),
        ("LLAMA_MOE_F_NOCACHE".into(), "0".into()),
        ("OMNI_O5_WINDOW_MODE".into(), "capacity".into()),
        ("OMNI_O5_CONTEXT_MAX_TOKENS".into(), "0".into()),
        ("OMNI_O5_CONTEXT_LOW_TOKENS".into(), "0".into()),
        ("OMNI_O5_EAGER_PCM".into(), "1".into()),
        ("OMNI_O5_AUDIO_GRACE_MS".into(), "120".into()),
        ("OMNI_O5_REQUIRE_PROMPT_CACHE".into(), "1".into()),
        ("TEMP".into(), temp_dir.display().to_string()),
        ("TMP".into(), temp_dir.display().to_string()),
    ];
    // The product default uses one card only: the selected card's CUDA UUID when the probe gave
    // one, otherwise its index in the card list. An explicit environment choice is kept.
    if std::env::var_os("CUDA_VISIBLE_DEVICES").filter(|v| !v.is_empty()).is_none() {
        let visible = selected
            .get("gpu")
            .and_then(|g| g.get("uuid").and_then(Value::as_str).map(str::to_string).or_else(|| g.get("index").and_then(Value::as_u64).map(|i| i.to_string())));
        if let Some(v) = visible {
            env.push(("CUDA_VISIBLE_DEVICES".into(), v));
        }
    }
    env
}

pub const SYSTEM_PREFIX_ZH: &str = "你处于双工 Agent 模式，时间轴按约一秒一个的 unit 组织。你在 user_audio_slot 中接收当前 unit 的用户语音。若你需要说话，则在 ai_spoken_slot 中作出 speak 决策并生成当前 unit 要说的文本；否则作出 listen 决策。在 ai_non_spoken_slot 中，你可以生成 tool_call 内容；但不允许生成 think 内容；若无额外动作则生成 no_action。你在 input_event_slot 中接收工具返回结果或其他独立事件信息。若无其他特殊要求，你需要遵循以下交互原则：用户说话时你不应该 speak。你应该在用户意图表达完毕的那个 unit 中开始回复用户；若用户意图无需工具调用即可回复，你应该仅在 ai_spoken_slot 中生成要说的文本；若用户的需求需要使用工具调用来实现，你在这个 unit 的 ai_spoken_slot 中开始生成一句简短的填充句表明收到任务，同时开始在这个 unit 的 ai_non_spoken_slot 中开始生成工具调用内容。\n";
pub const SYSTEM_PREFIX_ZH_VIDEO: &str = "你处于双工 Agent 模式，时间轴按约一秒一个的 unit 组织。你在 user_video_slot 中接收当前 unit 的一帧用户视频画面。你在 user_audio_slot 中接收当前 unit 的用户语音。若你需要说话，则在 ai_spoken_slot 中作出 speak 决策并生成当前 unit 要说的文本；否则作出 listen 决策。在 ai_non_spoken_slot 中，你可以生成 tool_call 内容；但不允许生成 think 内容；若无额外动作则生成 no_action。你在 input_event_slot 中接收工具返回结果或其他独立事件信息。若无其他特殊要求，你需要遵循以下交互原则：用户说话时你不应该 speak。你应该在用户意图表达完毕的那个 unit 中开始回复用户；若用户意图无需工具调用即可回复，你应该仅在 ai_spoken_slot 中生成要说的文本；若用户的需求需要使用工具调用来实现，你在这个 unit 的 ai_spoken_slot 中开始生成一句简短的填充句表明收到任务，同时开始在这个 unit 的 ai_non_spoken_slot 中开始生成工具调用内容。\n";

pub fn system_task_prompt() -> String {
    "你是 Plinth 的本地模型管家语音助手。你可以通过提供的工具查看硬件、搜索/下载/管理本地模型和推理引擎。请根据用户的语音请求，正确选择并调用工具；调用完成后用简短自然的口语回答用户（用户说中文时用中文，说英文时用英文）。不要编造工具没有返回的数据。调用 list_engines、start_engine、stop_engine 时，模型名必须使用用户明确说出的名字或 list_local_models 返回的 name/repo，不知道就先调用 list_local_models，绝不能编造模型名。用户问屏幕上的内容时，根据 user_video_slot 的画面回答。下载、启动、停止这三个工具需要用户在屏幕上点击确认，语音里的“好的”不算确认：你发起调用后简短说明等待确认，工具结果或独立事件到达后再继续回答。".to_string()
}

pub fn session_init_message(input_mode: &str, max_spoken_tokens: u32) -> Value {
    session_init_message_with_context(input_mode, max_spoken_tokens, None)
}

/// `session.init` with an optional short recap appended as a third text segment. Used when
/// `context_full` closes an old session and the same engine continues in a fresh one.
pub fn session_init_message_with_context(input_mode: &str, max_spoken_tokens: u32, context: Option<&str>) -> Value {
    let prefix = if input_mode == "omni" { SYSTEM_PREFIX_ZH_VIDEO } else { SYSTEM_PREFIX_ZH };
    let tools = super::tools::tool_schemas();
    let mut segments = vec![
        json!({ "kind": "text", "text": prefix }),
        json!({ "kind": "text", "text": system_task_prompt() + "\n" }),
    ];
    if let Some(ctx) = context.map(str::trim).filter(|s| !s.is_empty()) {
        let capped: String = ctx.chars().take(1200).collect();
        segments.push(json!({ "kind": "text", "text": capped }));
    }
    json!({
        "type": "session.init",
        "payload": {
            "mode": "full_duplex",
            "fc_duplex": true,
            "input_mode": if input_mode == "omni" { "omni" } else { "audio" },
            "use_tts": true,
            "generate_audio": true,
            "max_spoken_tokens": max_spoken_tokens,
            "system": {
                "segments": segments,
                "tools": tools,
            },
            "config": { "decode_mode": "greedy", "decoding_policy": "constrained_decoding" },
            "max_slice_nums": 2
        }
    })
}

pub fn omni_init_payload(output_dir: &Path) -> Value {
    json!({
        "media_type": 2,
        "duplex_mode": true,
        "use_tts": true,
        "fc_mode": true,
        "vision_backend": "metal",
        "vision_coreml_model_path": "",
        "output_dir": output_dir.display().to_string(),
        "tts_gpu_layers": 100,
        "token2wav_device": "gpu:0",
    })
}

/// Starts the process this app owns. The caller keeps its `Child` and is the only one that kills it.
pub async fn spawn_engine(exe: &Path, model: &Path, params: &Value, temp_dir: &Path) -> Result<(std::process::Child, u16, Arc<plinth_engines::job::JobObject>), String> {
    std::fs::create_dir_all(temp_dir).map_err(|e| format!("cannot create Live temp folder: {e}"))?;
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).map_err(|e| format!("cannot reserve a loopback port: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    drop(listener);
    let args = build_server_args(model, port, params);
    let mut cmd = std::process::Command::new(exe);
    let debug_log = std::env::var_os("PLINTH_LIVE_ENGINE_LOG").map(std::path::PathBuf::from);
    let stderr = match &debug_log {
        Some(path) => std::fs::File::create(path).map(Stdio::from).map_err(|e| format!("cannot open Live debug log: {e}"))?,
        None => Stdio::null(),
    };
    let stdout = match &debug_log {
        Some(path) => {
            let p = path.with_extension("stdout.log");
            std::fs::File::create(p).map(Stdio::from).unwrap_or(Stdio::null())
        }
        None => Stdio::null(),
    };
    cmd.args(&args)
        .current_dir(exe.parent().unwrap_or(Path::new(".")))
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(stderr);
    for (k, v) in child_env(params, temp_dir) {
        cmd.env(k, v);
    }
    // Do not inherit a proxy into the loopback engine child.
    for k in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "http_proxy", "https_proxy", "all_proxy"] {
        cmd.env_remove(k);
    }
    // One job owns the engine and its descendants from creation; closing the job (app quit, test
    // failure, panic, process death) kills the whole tree. Windows starts it suspended into the job.
    let job = Arc::new(plinth_engines::job::JobObject::new().map_err(|e| format!("cannot create the Live engine job: {e}"))?);
    #[cfg(windows)]
    let child = job.spawn(&mut cmd, 0x0800_0000).map_err(|e| format!("cannot start {}: {e}", exe.display()))?;
    #[cfg(not(windows))]
    let child = job.spawn(&mut cmd, 0).map_err(|e| format!("cannot start {}: {e}", exe.display()))?;
    Ok((child, port, job))
}

pub async fn wait_healthy(http: &reqwest::Client, port: u16, timeout: Duration) -> Result<(), String> {
    let url = format!("http://127.0.0.1:{port}/health");
    let deadline = tokio::time::Instant::now() + timeout;
    let mut last = String::new();
    loop {
        if tokio::time::Instant::now() >= deadline {
            return Err(format!("llama-omni-server did not answer /health in time{}{}", if last.is_empty() { "" } else { ": " }, last));
        }
        match http.get(&url).timeout(Duration::from_secs(2)).send().await {
            Ok(r) if r.status().is_success() => return Ok(()),
            Ok(r) => last = format!("HTTP {}", r.status()),
            Err(e) => last = e.to_string(),
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

pub async fn post_omni_init(http: &reqwest::Client, port: u16, payload: &Value) -> Result<(), String> {
    let url = format!("http://127.0.0.1:{port}/v1/stream/omni_init");
    let resp = http.post(&url).json(payload).send().await.map_err(|e| format!("omni_init request failed: {e}"))?;
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!("omni_init failed (HTTP {status}): {}", body.chars().take(300).collect::<String>()));
    }
    let v: Value = serde_json::from_str(&body).map_err(|e| format!("omni_init returned non-JSON: {e}"))?;
    if v.get("success").and_then(Value::as_bool) == Some(true) {
        Ok(())
    } else {
        Err(format!("omni_init did not succeed: {}", body.chars().take(300).collect::<String>()))
    }
}

/// An open `/backend` WebSocket: outbound frames go through `tx`, parsed server events arrive on
/// `events`. The tasks end when the socket closes or are aborted by the owner.
pub struct BackendClient {
    pub tx: mpsc::UnboundedSender<String>,
    pub events: mpsc::UnboundedReceiver<Value>,
    pub tasks: Vec<tokio::task::JoinHandle<()>>,
}

/// Opens `ws://127.0.0.1:<port>/backend`, sends `session.init` as the very first frame and starts
/// the reader/writer tasks. Only called after `/v1/stream/omni_init` answered success.
pub async fn connect_backend(port: u16, init: Value) -> Result<BackendClient, String> {
    let url = format!("ws://127.0.0.1:{port}/backend");
    let (ws, _) = tokio_tungstenite::connect_async(&url).await.map_err(|e| format!("cannot open the Live WebSocket: {e}"))?;
    let (mut sink, mut stream) = ws.split();
    let first = serde_json::to_string(&init).map_err(|e| e.to_string())?;
    sink.send(Message::Text(first.into())).await.map_err(|e| format!("cannot send session.init: {e}"))?;
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();
    let writer = tokio::spawn(async move {
        while let Some(line) = out_rx.recv().await {
            if sink.send(Message::Text(line.into())).await.is_err() {
                break;
            }
        }
        let _ = sink.close().await;
    });
    let (ev_tx, ev_rx) = mpsc::unbounded_channel::<Value>();
    let reader = tokio::spawn(async move {
        while let Some(msg) = stream.next().await {
            match msg {
                Ok(Message::Text(text)) => match serde_json::from_str::<Value>(&text) {
                    Ok(v) => {
                        if ev_tx.send(v).is_err() {
                            break;
                        }
                    }
                    Err(e) => {
                        let _ = ev_tx.send(json!({ "type": "live.protocol_error", "detail": format!("invalid JSON event: {e}") }));
                    }
                },
                Ok(Message::Close(frame)) => {
                    let _ = ev_tx.send(json!({ "type": "live.socket_closed", "detail": frame.map(|f| f.reason.to_string()).unwrap_or_default() }));
                    break;
                }
                Ok(_) => {}
                Err(e) => {
                    let _ = ev_tx.send(json!({ "type": "live.socket_closed", "detail": e.to_string() }));
                    break;
                }
            }
        }
    });
    Ok(BackendClient { tx: out_tx, events: ev_rx, tasks: vec![writer, reader] })
}

/// A process Live started itself. Stored in the app so only this owner can stop it.
pub struct LiveEngine {
    pub child: Option<std::process::Child>,
    /// Kill-on-close Job Object holding this child and any descendants; closed with the engine.
    pub job: Option<Arc<plinth_engines::job::JobObject>>,
    pub pid: u32,
    pub port: u16,
    pub exe: PathBuf,
    pub model: PathBuf,
    pub temp_dir: PathBuf,
    pub params: Value,
    pub generation: u64,
}

impl Drop for LiveEngine {
    fn drop(&mut self) {
        // Unwind/panic/test teardown path: never leave this app's engine or its private temp folder behind.
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
        }
        let _ = std::fs::remove_dir_all(&self.temp_dir);
        // `job` drops next, closing the Windows Job Object and killing anything still in it.
    }
}

impl LiveEngine {
    pub async fn kill_owned(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            loop {
                match c.try_wait() {
                    Ok(Some(_)) | Err(_) => break,
                    Ok(None) if tokio::time::Instant::now() >= deadline => break,
                    Ok(None) => tokio::time::sleep(Duration::from_millis(50)).await,
                }
            }
        }
        // Closing the job handle kills anything left in this engine's job tree, then remove its temp media.
        self.job.take();
        let _ = std::fs::remove_dir_all(&self.temp_dir);
    }
    pub fn alive(&mut self) -> bool {
        match self.child.as_mut() {
            Some(c) => matches!(c.try_wait(), Ok(None)),
            None => false,
        }
    }
}

/// The current Live session's outbound channel and tasks.
pub struct LiveSession {
    pub generation: u64,
    pub input_mode: String,
    pub tx: mpsc::UnboundedSender<String>,
    pub tasks: Vec<tokio::task::JoinHandle<()>>,
    pub input_seq: Arc<AtomicU64>,
    pub closed: Arc<std::sync::atomic::AtomicBool>,
    pub model: PathBuf,
    pub port: u16,
}

impl LiveSession {
    pub fn send(&self, v: &Value) -> Result<(), String> {
        let line = serde_json::to_string(v).map_err(|e| e.to_string())?;
        self.tx.send(line).map_err(|_| "The Live WebSocket is closed".to_string())
    }
    pub fn next_input_id(&self) -> String {
        format!("input_{:06}", self.input_seq.fetch_add(1, Ordering::SeqCst))
    }
    pub fn stop(self) {
        self.closed.store(true, Ordering::SeqCst);
        let _ = self.tx.send(serde_json::to_string(&json!({"type":"session.close"})).unwrap_or_default());
        for t in self.tasks {
            t.abort();
        }
    }
}

pub fn vram_gib(mib: u64) -> f64 {
    mib as f64 / 1024.0
}

pub fn gib_text(mib: u64) -> String {
    format!("{:.1} GiB", vram_gib(mib))
}

pub fn temp_root_for(app: &App, generation: u64) -> PathBuf {
    // Beside this profile's desktop-ui.json (PLINTH_DATA_DIR in tests), never the real user profile
    // when a throw-away profile runs.
    let base = app.ui_path.parent().unwrap_or_else(|| Path::new(".")).join("live-tmp");
    base.join(format!("{generation}"))
}

pub fn _gib_bytes(bytes: u64) -> f64 {
    gib(bytes)
}

pub fn shutdown_owned(app: &Arc<App>) -> impl std::future::Future<Output = ()> + Send {
    let app = app.clone();
    async move {
        let session = app.live.session.lock().await.take();
        if let Some(s) = session {
            s.stop();
        }
        let engine = app.live.engine.lock().await.take();
        if let Some(mut e) = engine {
            e.kill_owned().await;
        }
    }
}

pub type SharedEngine = Mutex<Option<LiveEngine>>;
