//! Hybrid Live engine (PolyStrata LLM + llama.cpp-omni controller) managed directly from Rust,
//! following the launch contract: budget from GPU0 free memory at launch, PolyStrata first and ready
//! from its log, then omni server health + omni_init (300 s), both in one kill-on-close Job Object,
//! mutual kill on unexpected exit, and loopback-only processes.

use super::super::state::App;
use super::engine::{self, EngineLayout};
use plinth_engines::job::JobObject;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs::{self, OpenOptions},
    io::Write,
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{atomic::Ordering, Arc},
    time::{Duration, Instant, SystemTime},
};
use tauri::{AppHandle, Emitter};

/// Tower VRAM reserve for the F16 companions (measured ~5533 MiB, minus the fixed margin).
pub const TOWER_RESERVE_MIB: u32 = 5471;
/// Tower VRAM reserve for the Q8_0 companions with the lazy TTS `emb_text` patch: the measured
/// F16->Q8 lazy tower delta is 1529 MiB (5533 -> 4004 MiB), so 5471 - 1529 = 3942 MiB.
/// This lets an advertised 8 GB card (8192 MiB free) pass the auto budget: 8192 - 3942 - 900 - 512 = 2838 MiB >= 2400.
pub const TOWER_RESERVE_Q8_MIB: u32 = 3942;
pub const POLY_EXTRA_MIB: u32 = 900;
pub const SAFETY_MIB: u32 = 512;
pub const MIN_VRAM_MIB: u32 = 2400;
pub const CAP_VRAM_MIB: u32 = 16384;
pub const DEFAULT_RAM_EXPERTS_MIB: u32 = 4096;
pub const MAX_LOG_RUNS: usize = 8;
pub const READY_TIMEOUT_MS: u64 = 120_000;
pub const HEALTH_TIMEOUT_MS: u64 = 60_000;
pub const INIT_TIMEOUT_MS: u64 = 300_000;
pub const CANCELLED: &str = "cancelled";

/// Test-only override for the GPU0 free-memory read; None uses nvidia-smi.
#[cfg(test)]
pub(crate) static TEST_GPU0_FREE_MIB: std::sync::Mutex<Option<f64>> = std::sync::Mutex::new(None);

#[derive(Debug, Clone, serde::Serialize, PartialEq)]
pub struct HybridBudget {
    pub max_vram_mib: u32,
    pub gpu_free_mib: Option<f64>,
    pub tower_reserve_mib: u32,
    pub poly_extra_mib: u32,
    pub safety_mib: u32,
    pub raw_budget_mib: Option<f64>,
    pub cap_mib: u32,
    pub source: String,
}

/// Picks an ephemeral loopback port, avoiding already chosen ports. The caller closes the probe
/// listener immediately before the child binds; only 127.0.0.1 is ever used.
pub fn pick_free_loopback_port(exclude: &[u16]) -> Result<u16, String> {
    for _ in 0..32 {
        let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|e| format!("cannot pick a free loopback port: {e}"))?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        drop(listener);
        if !exclude.contains(&port) {
            return Ok(port);
        }
    }
    Err("cannot pick two distinct free loopback ports".into())
}

/// The tower reserve the selected model folder actually needs: the Q8_0 companion set
/// (`vision/`, `audio/`, `tts/` `*-Q8_0.gguf`, as the one-click download stages them) frees about
/// 1.5 GiB versus the F16 set, so a small card's auto budget can run. A folder with F16 files
/// (the engine prefers them when both exist) keeps the F16 reserve.
pub fn tower_reserve_for_model(model: &Path) -> u32 {
    let dir = if model.is_file() { model.parent().unwrap_or(model) } else { model };
    let has = |needle: &str| {
        ["vision", "audio", "tts"].iter().any(|folder| {
            fs::read_dir(dir.join(folder)).ok().is_some_and(|rd| {
                rd.flatten().any(|e| {
                    let name = e.file_name().to_string_lossy().to_ascii_uppercase();
                    name.ends_with(".GGUF") && name.contains(needle)
                })
            })
        })
    };
    if has("Q8_0") && !has("-F16") {
        TOWER_RESERVE_Q8_MIB
    } else {
        TOWER_RESERVE_MIB
    }
}

/// Budget formula from the launch contract: max_vram = clamp(free - tower_reserve - 900 - 512, 2400, cap).
/// `tower_reserve_mib` is 5471 for F16 companions or 3942 for the Q8_0 set (see
/// [`tower_reserve_for_model`]). Below 2400 MiB raw the hybrid stack refuses to start before spawning anything.
pub fn compute_budget_with_tower(free_mib: f64, cap_mib: u32, tower_reserve_mib: u32) -> Result<HybridBudget, String> {
    if !free_mib.is_finite() || free_mib <= 0.0 {
        return Err("GPU free memory could not be read for the hybrid stack".to_string());
    }
    let cap = if cap_mib < MIN_VRAM_MIB { MIN_VRAM_MIB } else { cap_mib };
    let raw = free_mib - (tower_reserve_mib + POLY_EXTRA_MIB + SAFETY_MIB) as f64;
    if raw < MIN_VRAM_MIB as f64 {
        return Err(format!(
            "GPU free {free_mib:.0} MiB too low for hybrid stack: raw budget {raw:.0} MiB < min {MIN_VRAM_MIB} MiB (tower reserve {tower_reserve_mib} + poly extra {POLY_EXTRA_MIB} + safety {SAFETY_MIB})"
        ));
    }
    let capped = raw.min(cap as f64).floor() as u32;
    let max_vram_mib = capped.max(MIN_VRAM_MIB);
    Ok(HybridBudget {
        max_vram_mib,
        gpu_free_mib: Some((free_mib * 10.0).round() / 10.0),
        tower_reserve_mib,
        poly_extra_mib: POLY_EXTRA_MIB,
        safety_mib: SAFETY_MIB,
        raw_budget_mib: Some((raw * 10.0).round() / 10.0),
        cap_mib: cap,
        source: "auto".into(),
    })
}

/// Budget formula with the default F16 tower reserve; kept for callers that have no model folder.
pub fn compute_budget(free_mib: f64, cap_mib: u32) -> Result<HybridBudget, String> {
    compute_budget_with_tower(free_mib, cap_mib, TOWER_RESERVE_MIB)
}

/// The card the hybrid children select: GPU0 by default, or an explicit `CUDA_VISIBLE_DEVICES`
/// override (first entry when a list is given). The product default stays GPU0 only.
pub fn selected_cuda_device() -> String {
    std::env::var("CUDA_VISIBLE_DEVICES")
        .ok()
        .and_then(|s| s.split(',').next().map(str::trim).filter(|v| !v.is_empty()).map(str::to_string))
        .unwrap_or_else(|| "0".into())
}

/// Reads the selected card's free memory exactly as the contract allows: nvidia-smi fallback (no
/// NVML dependency added here; on Windows the driver installs nvidia-smi into PATH).
pub fn read_gpu0_free_mib() -> Result<f64, String> {
    let device = selected_cuda_device();
    let mut cmd = Command::new("nvidia-smi");
    cmd.args([&format!("--id={device}"), "--query-gpu=memory.free", "--format=csv,noheader,nounits"]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    let out = cmd.output().map_err(|e| format!("cannot run nvidia-smi for the hybrid VRAM budget: {e}"))?;
    if !out.status.success() {
        return Err(format!("nvidia-smi failed while reading GPU0 free memory (status {})", out.status));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let first = text.lines().next().map(str::trim).filter(|s| !s.is_empty()).ok_or_else(|| "nvidia-smi returned no GPU0 free memory".to_string())?;
    first.parse::<f64>().map_err(|_| format!("nvidia-smi returned an unreadable GPU0 free memory value: {first}"))
}

/// Reads GPU0 free memory with a 10 s timeout; tests may replace the value deterministically.
pub async fn gpu0_free_for_start() -> Result<f64, String> {
    #[cfg(test)]
    {
        if let Some(v) = *TEST_GPU0_FREE_MIB.lock().unwrap() {
            return Ok(v);
        }
    }
    match tokio::time::timeout(Duration::from_secs(10), tokio::task::spawn_blocking(read_gpu0_free_mib)).await {
        Err(_) => Err("timed out reading GPU0 free memory".into()),
        Ok(Err(e)) => Err(format!("GPU0 free memory task failed: {e}")),
        Ok(Ok(r)) => r,
    }
}

#[derive(Debug, Clone)]
pub struct HybridPlan {
    pub max_vram_mib: u32,
    pub ram_experts_mib: u32,
    pub http_port: u16,
    pub poly_port: u16,
    pub ready_timeout_ms: u64,
    pub health_timeout_ms: u64,
    pub init_timeout_ms: u64,
    pub max_spoken_tokens: u32,
    /// The context length passed to the omni server (`-c`) and to PolyStrata (`--max-context`).
    pub context: u32,
    pub budget: Value,
}

fn get_u64(ov: &serde_json::Map<String, Value>, key: &str, default: u64, min: u64, max: u64) -> Result<u64, String> {
    match ov.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => {
            let n = v.as_u64().ok_or_else(|| format!("{key} must be a non-negative integer"))?;
            if n < min || n > max {
                return Err(format!("{key} must be between {min} and {max}"));
            }
            Ok(n)
        }
    }
}

/// Effective hybrid launch parameters. `free_mib` is GPU0 free memory read immediately before launch
/// (ignored when max_vram_mib is manually overridden). Pure-llama tuning keys from the shared form are
/// accepted and ignored because the hybrid contract fixes them.
pub fn plan_params(free_mib: Option<f64>, overrides: &Value) -> Result<Value, String> {
    plan_params_with_tower(free_mib, overrides, TOWER_RESERVE_MIB)
}

/// Effective hybrid launch parameters with the tower reserve sized for the selected model's companions.
pub fn plan_params_with_tower(free_mib: Option<f64>, overrides: &Value, tower_reserve_mib: u32) -> Result<Value, String> {
    let ov = match overrides.as_object() {
        Some(m) => m.clone(),
        None if overrides.is_null() => serde_json::Map::new(),
        None => return Err("Live parameters must be an object".into()),
    };
    let known = [
        "n_cpu_moe", "no_mmap", "ngl", "threads", "gpu_index", "max_spoken_tokens",
        "max_vram_mib", "poly_max_vram_cap_mib", "ram_experts_mib", "http_port", "poly_port",
        "ready_timeout_ms", "health_timeout_ms", "init_timeout_ms", "context",
    ];
    if let Some(k) = ov.keys().find(|k| !known.contains(&k.as_str())) {
        return Err(format!("unknown Live parameter: {k}"));
    }
    let manual = get_u64(&ov, "max_vram_mib", 0, 0, 1_000_000)? as u32;
    let cap = get_u64(&ov, "poly_max_vram_cap_mib", CAP_VRAM_MIB as u64, MIN_VRAM_MIB as u64, 131_072)? as u32;
    let budget = if manual > 0 {
        HybridBudget {
            max_vram_mib: manual,
            gpu_free_mib: None,
            tower_reserve_mib,
            poly_extra_mib: POLY_EXTRA_MIB,
            safety_mib: SAFETY_MIB,
            raw_budget_mib: None,
            cap_mib: cap,
            source: "cli".into(),
        }
    } else {
        let free = free_mib.ok_or_else(|| "GPU0 free memory is required for the hybrid VRAM budget".to_string())?;
        compute_budget_with_tower(free, cap, tower_reserve_mib)?
    };
    let ram_experts_mib = get_u64(&ov, "ram_experts_mib", DEFAULT_RAM_EXPERTS_MIB as u64, 0, 131_072)? as u32;
    let explicit_port = |key: &str| -> Result<Option<u16>, String> {
        match ov.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(v) => {
                let n = v.as_u64().ok_or_else(|| format!("{key} must be a non-negative integer"))?;
                if n == 0 || n > 65535 {
                    return Err(format!("{key} must be between 1 and 65535"));
                }
                Ok(Some(n as u16))
            }
        }
    };
    let http_explicit = explicit_port("http_port")?;
    let poly_explicit = explicit_port("poly_port")?;
    if let (Some(h), Some(p)) = (http_explicit, poly_explicit) {
        if h == p {
            return Err("http_port and poly_port must be different".into());
        }
    }
    let http_port = match http_explicit {
        Some(h) => h,
        None => pick_free_loopback_port(&poly_explicit.into_iter().collect::<Vec<_>>())?,
    };
    let poly_port = match poly_explicit {
        Some(p) => p,
        None => pick_free_loopback_port(&[http_port])?,
    };
    let ready_timeout_ms = get_u64(&ov, "ready_timeout_ms", READY_TIMEOUT_MS, 100, 600_000)?;
    let health_timeout_ms = get_u64(&ov, "health_timeout_ms", HEALTH_TIMEOUT_MS, 100, 600_000)?;
    let init_timeout_ms = get_u64(&ov, "init_timeout_ms", INIT_TIMEOUT_MS, 100, 600_000)?;
    let max_spoken_tokens = get_u64(&ov, "max_spoken_tokens", 24, 1, 512)? as u32;
    let context = get_u64(&ov, "context", engine::CONTEXT_SIZE as u64, engine::CONTEXT_MIN, engine::CONTEXT_MAX)? as u32;
    let budget_json = serde_json::to_value(&budget).map_err(|e| e.to_string())?;
    Ok(json!({
        "engine_kind": "hybrid",
        "mode": "hybrid",
        "full_gpu": false,
        "n_cpu_moe": 0,
        "no_mmap": false,
        "ngl": 0,
        "threads": 8,
        "context": context,
        "context_warning": engine::context_warning(context as u64),
        "max_spoken_tokens": max_spoken_tokens,
        "hybrid_budget": budget_json,
        "max_vram_mib": budget.max_vram_mib,
        "ram_experts_mib": ram_experts_mib,
        "http_port": http_port,
        "poly_port": poly_port,
        "ready_timeout_ms": ready_timeout_ms,
        "health_timeout_ms": health_timeout_ms,
        "init_timeout_ms": init_timeout_ms,
        "notes": [
            "Hybrid engine: PolyStrata LLM + llama.cpp-omni controller, GPU0 only.",
            format!("GPU0 free {} MiB -> --max-vram-mib {} ({}), --ram-experts-mib {}", budget.gpu_free_mib.map(|f| format!("{f:.0}")).unwrap_or_else(|| "manual".into()), budget.max_vram_mib, budget.source, ram_experts_mib)
        ],
    }))
}

impl HybridPlan {
    pub fn from_effective(eff: &Value) -> Result<Self, String> {
        let u64f = |key: &str| eff.get(key).and_then(Value::as_u64).ok_or_else(|| format!("missing hybrid parameter {key}"));
        Ok(HybridPlan {
            max_vram_mib: u64f("max_vram_mib")? as u32,
            ram_experts_mib: u64f("ram_experts_mib")? as u32,
            http_port: u64f("http_port")? as u16,
            poly_port: u64f("poly_port")? as u16,
            ready_timeout_ms: eff.get("ready_timeout_ms").and_then(Value::as_u64).unwrap_or(READY_TIMEOUT_MS),
            health_timeout_ms: eff.get("health_timeout_ms").and_then(Value::as_u64).unwrap_or(HEALTH_TIMEOUT_MS),
            init_timeout_ms: eff.get("init_timeout_ms").and_then(Value::as_u64).unwrap_or(INIT_TIMEOUT_MS),
            max_spoken_tokens: eff.get("max_spoken_tokens").and_then(Value::as_u64).unwrap_or(24) as u32,
            context: engine::context_from(eff),
            budget: eff.get("hybrid_budget").cloned().unwrap_or(Value::Null),
        })
    }
}

pub fn build_poly_args(model: &Path, plan: &HybridPlan) -> Vec<String> {
    vec![
        "--model".into(), model.display().to_string(),
        "--serve".into(),
        "--kv".into(), "q8_0".into(),
        "--max-vram-mib".into(), plan.max_vram_mib.to_string(),
        "--max-context".into(), plan.context.to_string(),
        "--threads".into(), "8".into(),
        "--ram-experts-mib".into(), plan.ram_experts_mib.to_string(),
    ]
}

pub fn build_server_args(model: &Path, plan: &HybridPlan) -> Vec<String> {
    vec![
        "-m".into(), model.display().to_string(),
        "--host".into(), "127.0.0.1".into(),
        "--port".into(), plan.http_port.to_string(),
        "-ngl".into(), "0".into(),
        "-c".into(), plan.context.to_string(),
        "-b".into(), "2048".into(),
        "-ub".into(), "512".into(),
        "-t".into(), "8".into(),
        "--seed".into(), "123".into(),
    ]
}

fn base_env(temp_dir: &Path) -> Vec<(String, String)> {
    let visible = std::env::var("CUDA_VISIBLE_DEVICES").ok().filter(|v| !v.trim().is_empty()).unwrap_or_else(|| "0".into());
    vec![
        ("CUDA_VISIBLE_DEVICES".into(), visible),
        ("CUDA_DEVICE_ORDER".into(), "PCI_BUS_ID".into()),
        ("TEMP".into(), temp_dir.display().to_string()),
        ("TMP".into(), temp_dir.display().to_string()),
    ]
}

fn tuning_env() -> Vec<(String, String)> {
    vec![
        ("OMNI_SLICE_CAP".into(), engine::SCREEN_DETAIL_SLICES.to_string()),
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
    ]
}

pub fn poly_env(temp_dir: &Path, plan: &HybridPlan) -> Vec<(String, String)> {
    let mut env = base_env(temp_dir);
    env.push(("STRATA_HYBRID_PORT".into(), plan.poly_port.to_string()));
    env
}

pub fn server_env(temp_dir: &Path, plan: &HybridPlan) -> Vec<(String, String)> {
    let mut env = base_env(temp_dir);
    env.extend(tuning_env());
    env.push(("PLINTH_POLY".into(), "1".into()));
    env.push(("PLINTH_POLY_PORT".into(), plan.poly_port.to_string()));
    env
}

fn spawn_child(
    job: &JobObject,
    exe: &Path,
    args: &[String],
    cwd: &Path,
    envs: &[(String, String)],
    remove_envs: &[&str],
    log: &Path,
) -> Result<Child, String> {
    let mut file = OpenOptions::new().create(true).append(true).open(log).map_err(|e| format!("cannot open {}: {e}", log.display()))?;
    file.write_all(format!("[plinth] starting {} {:?}\n", exe.display(), args).as_bytes()).ok();
    let stderr = file.try_clone().map_err(|e| format!("cannot open {} for stderr: {e}", log.display()))?;
    let mut cmd = Command::new(exe);
    cmd.args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::from(file))
        .stderr(Stdio::from(stderr));
    for (k, v) in envs {
        cmd.env(k, v);
    }
    for k in remove_envs {
        cmd.env_remove(k);
    }
    for k in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "http_proxy", "https_proxy", "all_proxy"] {
        cmd.env_remove(k);
    }
    #[cfg(windows)]
    let child = job.spawn(&mut cmd, 0x0800_0000).map_err(|e| format!("cannot start {}: {e}", exe.display()))?;
    #[cfg(not(windows))]
    let child = job.spawn(&mut cmd, 0).map_err(|e| format!("cannot start {}: {e}", exe.display()))?;
    Ok(child)
}

fn tail_text(path: &Path, max_lines: usize, max_chars: usize) -> String {
    let bytes = fs::read(path).unwrap_or_default();
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    let joined = lines[start..].join(" | ");
    joined.chars().rev().take(max_chars).collect::<String>().chars().rev().collect()
}

fn exit_label(child: &mut Child) -> Option<i32> {
    match child.try_wait() {
        Ok(Some(st)) => Some(st.code().unwrap_or(-1)),
        _ => None,
    }
}

/// Child stdout/stderr logs stay beside the profile (not in the per-session temp folder) so a
/// startup error's "(see ...log)" path remains readable after cleanup. No audio/frames are written.
pub fn logs_root_for(app: &App) -> PathBuf {
    app.ui_path.parent().unwrap_or_else(|| Path::new(".")).join("live-logs")
}

fn log_paths(app: &App, generation: u64) -> (PathBuf, PathBuf) {
    let dir = logs_root_for(app);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    (dir.join(format!("launcher_{stamp}_{generation}_poly.log")), dir.join(format!("launcher_{stamp}_{generation}_server.log")))
}

/// Deletes the oldest launcher_<run>_poly/server log pairs so only a few recent starts remain.
/// protected names the pair about to be written for the current start (they count as one run even
/// before the files exist).
pub fn prune_logs(dir: &Path, keep_runs: usize, protected: &[PathBuf]) {
    let Ok(rd) = fs::read_dir(dir) else { return; };
    let protected_names: Vec<String> = protected.iter().filter_map(|p| p.file_name().map(|n| n.to_string_lossy().to_string())).collect();
    let mut runs: HashMap<String, (SystemTime, Vec<PathBuf>)> = HashMap::new();
    for entry in rd.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if protected_names.contains(&name) || !name.starts_with("launcher_") {
            continue;
        }
        let Some(base) = name.strip_suffix("_poly.log").or_else(|| name.strip_suffix("_server.log")) else { continue; };
        let mtime = entry.metadata().and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
        let rec = runs.entry(base.to_string()).or_insert((mtime, Vec::new()));
        if mtime > rec.0 {
            rec.0 = mtime;
        }
        rec.1.push(path);
    }
    let keep_old = if protected_names.is_empty() { keep_runs } else { keep_runs.saturating_sub(1) };
    let mut list: Vec<(String, SystemTime, Vec<PathBuf>)> = runs.into_iter().map(|(k, (t, v))| (k, t, v)).collect();
    list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.0.cmp(&a.0)));
    for (_, _, files) in list.into_iter().skip(keep_old) {
        for f in files {
            let _ = fs::remove_file(f);
        }
    }
}

pub struct LaunchedHybrid {
    pub http_port: u16,
    pub poly_pid: u32,
    pub server_pid: u32,
}

enum LiveProcesses {
    Current { poly_exit: Option<i32>, server_exit: Option<i32> },
    Cancelled,
}

/// Reads both children from the engine slot while holding the engine lock. Missing slot or a
/// different generation means Stop/exit already cancelled this start.
async fn check_processes(app: &Arc<App>, gen: u64) -> LiveProcesses {
    let mut slot = app.live.engine.lock().await;
    if app.live.gen.load(Ordering::SeqCst) != gen {
        return LiveProcesses::Cancelled;
    }
    match slot.as_mut() {
        Some(eng) if eng.generation == gen => {
            let poly_exit = eng.poly.as_mut().and_then(exit_label);
            let server_exit = eng.child.as_mut().and_then(exit_label);
            LiveProcesses::Current { poly_exit, server_exit }
        }
        _ => LiveProcesses::Cancelled,
    }
}

async fn cleanup_started(app: &Arc<App>, gen: u64) {
    let mut slot = app.live.engine.lock().await;
    if slot.as_ref().is_some_and(|e| e.generation == gen) {
        if let Some(mut engine) = slot.take() {
            engine.kill_owned().await;
        }
    }
}

/// Checks the generation inside the engine lock. A stale start takes its own engine out of the slot
/// and kills both processes; returns false when the start is no longer current.
async fn generation_current_or_kill(app: &Arc<App>, gen: u64) -> bool {
    let mut slot = app.live.engine.lock().await;
    let current = app.live.gen.load(Ordering::SeqCst) == gen
        && slot.as_ref().is_some_and(|e| e.generation == gen);
    if !current && slot.as_ref().is_some_and(|e| e.generation == gen) {
        if let Some(mut engine) = slot.take() {
            engine.kill_owned().await;
        }
    }
    current
}

/// Starts and initializes the two hybrid processes. Each child is stored in the shared engine slot
/// inside the engine lock immediately after creation (PolyStrata before its first readiness wait,
/// the server before health/omni_init), so Stop and app exit can always find and kill both processes
/// during startup, including on Linux where there is no kill-on-close Job Object.
pub async fn launch(
    app: &Arc<App>,
    handle: &AppHandle,
    layout: &EngineLayout,
    model: &Path,
    eff: &Value,
    temp_dir: &Path,
    gen: u64,
    mut voice_root: Option<PathBuf>,
    voice_id: Option<String>,
) -> Result<LaunchedHybrid, String> {
    let server_exe = layout.server_exe.clone().ok_or_else(|| "omni server binary not found".to_string())?;
    let poly_exe = layout.poly_exe.clone().ok_or_else(|| "PolyStrata binary not found".to_string())?;
    let plan = HybridPlan::from_effective(eff)?;
    let logs_dir = logs_root_for(app);
    fs::create_dir_all(&logs_dir).map_err(|e| format!("cannot create Live log folder {}: {e}", logs_dir.display()))?;
    fs::create_dir_all(temp_dir.join("output")).map_err(|e| format!("cannot create omni_init output folder: {e}"))?;
    let (poly_log, server_log) = log_paths(app, gen);
    prune_logs(&logs_dir, MAX_LOG_RUNS, &[poly_log.clone(), server_log.clone()]);
    app.log(handle, "info", "live", format!("Hybrid engine budget: {}", plan.budget));
    app.log(handle, "info", "live", format!("PolyStrata: {} {}", poly_exe.display(), build_poly_args(model, &plan).join(" ")));
    app.log(handle, "info", "live", format!("Omni server: {} {}", server_exe.display(), build_server_args(model, &plan).join(" ")));
    let server_job = Arc::new(JobObject::new().map_err(|e| format!("cannot create the Live omni server Job Object: {e}"))?);
    let poly_job = Arc::new(JobObject::new().map_err(|e| format!("cannot create the Live PolyStrata Job Object: {e}"))?);
    let poly_cwd = layout.poly_dir.as_deref().or_else(|| poly_exe.parent()).unwrap_or(Path::new("."));
    let server_cwd = layout.server_dir.as_deref().or_else(|| server_exe.parent()).unwrap_or(Path::new("."));

    let poly_pid = {
        let mut slot = app.live.engine.lock().await;
        if app.live.gen.load(Ordering::SeqCst) != gen || slot.is_some() {
            return Err(CANCELLED.into());
        }
        let p = spawn_child(
            &poly_job,
            &poly_exe,
            &build_poly_args(model, &plan),
            poly_cwd,
            &poly_env(temp_dir, &plan),
            &["PLINTH_POLY", "PLINTH_POLY_PORT"],
            &poly_log,
        )?;
        let poly_pid = p.id();
        *slot = Some(engine::LiveEngine {
            child: None,
            poly: Some(p),
            job: Some(server_job.clone()),
            poly_job: Some(poly_job.clone()),
            kind: "hybrid",
            pid: 0,
            poly_pid: Some(poly_pid),
            port: plan.http_port,
            poly_port: Some(plan.poly_port),
            exe: server_exe.clone(),
            model: model.to_path_buf(),
            poly_log: Some(poly_log.clone()),
            server_log: Some(server_log.clone()),
            temp_dir: temp_dir.to_path_buf(),
            params: eff.clone(),
            generation: gen,
            voice_root: voice_root.take(),
            voice_id,
        });
        poly_pid
    };

    let result: Result<u32, String> = async {
        let ready_start = Instant::now();
        let ready_deadline = ready_start + Duration::from_millis(plan.ready_timeout_ms);
        loop {
            match check_processes(app, gen).await {
                LiveProcesses::Cancelled => return Err(CANCELLED.into()),
                LiveProcesses::Current { poly_exit: Some(code), .. } => {
                    return Err(format!("PolyStrata exited early code={code} (see {}): {}", poly_log.display(), tail_text(&poly_log, 6, 500)));
                }
                LiveProcesses::Current { .. } => {}
            }
            let text = String::from_utf8_lossy(&fs::read(&poly_log).unwrap_or_default()).to_string();
            if text.contains("listening on") {
                break;
            }
            if Instant::now() >= ready_deadline {
                return Err(format!("PolyStrata not ready in {}s (see {}): {}", plan.ready_timeout_ms / 1000, poly_log.display(), tail_text(&poly_log, 6, 500)));
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        app.log(handle, "info", "live", format!("PolyStrata ready in {:.1}s", ready_start.elapsed().as_secs_f64()));

        // Spawn and publish the server under the engine lock so a concurrent Stop/exit either sees
        // this generation is stale (no spawn) or finds and kills the server together with PolyStrata.
        let server_pid = {
            let mut slot = app.live.engine.lock().await;
            if app.live.gen.load(Ordering::SeqCst) != gen || !slot.as_ref().is_some_and(|e| e.generation == gen) {
                return Err(CANCELLED.into());
            }
            let s = spawn_child(
                &server_job,
                &server_exe,
                &build_server_args(model, &plan),
                server_cwd,
                &server_env(temp_dir, &plan),
                &["STRATA_HYBRID_PORT"],
                &server_log,
            )?;
            let pid = s.id();
            if let Some(eng) = slot.as_mut() {
                eng.child = Some(s);
                eng.pid = pid;
            }
            pid
        };

        let health_start = Instant::now();
        let health_deadline = health_start + Duration::from_millis(plan.health_timeout_ms);
        let url = format!("http://127.0.0.1:{}/health", plan.http_port);
        let mut last = String::new();
        'health: loop {
            if Instant::now() >= health_deadline {
                return Err(format!("omni server health timeout: {last} (see {}): {}", server_log.display(), tail_text(&server_log, 6, 500)));
            }
            let req_fut = app.http.get(&url).timeout(Duration::from_secs(2)).send();
            tokio::pin!(req_fut);
            let outcome: Result<reqwest::Response, String> = loop {
                match check_processes(app, gen).await {
                    LiveProcesses::Cancelled => return Err(CANCELLED.into()),
                    LiveProcesses::Current { poly_exit: Some(code), .. } => {
                        return Err(format!("PolyStrata exited code={code} during omni server startup (see {}): {}", poly_log.display(), tail_text(&poly_log, 6, 500)));
                    }
                    LiveProcesses::Current { server_exit: Some(code), .. } => {
                        return Err(format!("omni server exited early code={code} (see {}): {}", server_log.display(), tail_text(&server_log, 6, 500)));
                    }
                    LiveProcesses::Current { .. } => {}
                }
                if Instant::now() >= health_deadline {
                    return Err(format!("omni server health timeout: {last} (see {}): {}", server_log.display(), tail_text(&server_log, 6, 500)));
                }
                tokio::select! {
                    r = &mut req_fut => break r.map_err(|e| e.to_string()),
                    _ = tokio::time::sleep(Duration::from_millis(250)) => {}
                }
            };
            match outcome {
                Ok(r) if r.status().is_success() => {
                    let body = tokio::time::timeout(Duration::from_secs(2), r.text()).await.ok().and_then(|x| x.ok()).unwrap_or_default();
                    let ok = serde_json::from_str::<Value>(&body).ok().and_then(|v| v["status"].as_str().map(|s| s == "ok")).unwrap_or(false)
                        || body.replace(char::is_whitespace, "").contains("\"status\":\"ok\"");
                    if ok {
                        break 'health;
                    }
                    last = format!("unexpected health body: {}", body.chars().take(160).collect::<String>());
                }
                Ok(r) => last = format!("HTTP {}", r.status()),
                Err(e) => last = e,
            }
            if Instant::now() >= health_deadline {
                return Err(format!("omni server health timeout: {last} (see {}): {}", server_log.display(), tail_text(&server_log, 6, 500)));
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        app.log(handle, "info", "live", format!("omni server health ok in {:.1}s", health_start.elapsed().as_secs_f64()));

        let out_dir = temp_dir.join("output");
        let out_abs = if out_dir.is_absolute() { out_dir } else { std::env::current_dir().map_err(|e| e.to_string())?.join(out_dir) };
        let payload = engine::omni_init_payload(&out_abs);
        let init_url = format!("http://127.0.0.1:{}/v1/stream/omni_init", plan.http_port);
        let init_start = Instant::now();
        let req_fut = app.http.post(&init_url).json(&payload).send();
        tokio::pin!(req_fut);
        let init_deadline = Instant::now() + Duration::from_millis(plan.init_timeout_ms);
        loop {
            match check_processes(app, gen).await {
                LiveProcesses::Cancelled => return Err(CANCELLED.into()),
                LiveProcesses::Current { poly_exit: Some(code), .. } => {
                    return Err(format!("PolyStrata exited code={code} during omni_init (see {}): {}", poly_log.display(), tail_text(&poly_log, 6, 500)));
                }
                LiveProcesses::Current { server_exit: Some(code), .. } => {
                    return Err(format!("omni server exited code={code} during omni_init (see {}): {}", server_log.display(), tail_text(&server_log, 6, 500)));
                }
                LiveProcesses::Current { .. } => {}
            }
            if Instant::now() >= init_deadline {
                return Err(format!("omni_init failed timeout after {}s (see {}): {}", plan.init_timeout_ms / 1000, server_log.display(), tail_text(&server_log, 6, 500)));
            }
            tokio::select! {
                resp = &mut req_fut => {
                    match resp {
                        Ok(r) => {
                            let status = r.status();
                            let body = r.text().await.unwrap_or_default();
                            if !status.is_success() {
                                return Err(format!("omni_init failed {status}: {} (see {})", body.chars().take(500).collect::<String>(), server_log.display()));
                            }
                            let v: Value = serde_json::from_str(&body).map_err(|e| format!("omni_init returned non-JSON: {e} (see {})", server_log.display()))?;
                            if v.get("success").and_then(Value::as_bool) != Some(true) {
                                return Err(format!("omni_init did not succeed: {} (see {})", body.chars().take(500).collect::<String>(), server_log.display()));
                            }
                            app.log(handle, "info", "live", format!("omni_init ok in {:.1}s", init_start.elapsed().as_secs_f64()));
                            #[cfg(test)]
                            {
                                app.cross_test_gate("live_hybrid_after_omni_init").await;
                            }
                            // Check generation under the engine lock after omni_init returns; a stale
                            // start kills both processes instead of leaving them behind.
                            if !generation_current_or_kill(app, gen).await {
                                return Err(CANCELLED.into());
                            }
                            return Ok(server_pid);
                        }
                        Err(e) => return Err(format!("omni_init request failed: {e} (see {}): {}", server_log.display(), tail_text(&server_log, 6, 500))),
                    }
                }
                _ = tokio::time::sleep(Duration::from_millis(250)) => {}
            }
        }
    }.await;

    match result {
        Ok(server_pid) => Ok(LaunchedHybrid {
            http_port: plan.http_port,
            poly_pid,
            server_pid,
        }),
        Err(e) => {
            cleanup_started(app, gen).await;
            Err(e)
        }
    }
}

/// Supervises a running hybrid engine: every 250 ms checks both children; if either exits
/// unexpectedly, stops the session, kills the other child (server first, then poly), expires old
/// cards and publishes a readable live.failed event. A normal stop increments live.gen and takes the
/// engine, so this task exits without touching the next session.
pub async fn supervise(app: Arc<App>, handle: AppHandle, gen: u64) {
    loop {
        tokio::time::sleep(Duration::from_millis(250)).await;
        if app.live.gen.load(Ordering::SeqCst) != gen {
            return;
        }
        let taken = {
            let mut slot = app.live.engine.lock().await;
            let Some(eng) = slot.as_mut() else { return; };
            if eng.generation != gen || eng.kind != "hybrid" {
                return;
            }
            let srv_exit = eng.child.as_mut().and_then(exit_label);
            let poly_exit = match eng.poly.as_mut() {
                Some(p) => match p.try_wait() {
                    Ok(Some(st)) => Some(st.code().unwrap_or(-1)),
                    _ => None,
                },
                None => None,
            };
            let mut reason = String::new();
            if let Some(code) = srv_exit {
                let tail = eng.server_log.as_deref().map(|p| tail_text(p, 6, 400)).unwrap_or_default();
                reason = format!("omni server exited code={code}{}{}", eng.server_log.as_ref().map(|p| format!(" (see {})", p.display())).unwrap_or_default(), if tail.is_empty() { String::new() } else { format!(": {tail}") });
            } else if let Some(code) = poly_exit {
                let tail = eng.poly_log.as_deref().map(|p| tail_text(p, 6, 400)).unwrap_or_default();
                reason = format!("PolyStrata exited code={code}{}{}", eng.poly_log.as_ref().map(|p| format!(" (see {})", p.display())).unwrap_or_default(), if tail.is_empty() { String::new() } else { format!(": {tail}") });
            }
            if reason.is_empty() {
                None
            } else {
                if app.live.gen.load(Ordering::SeqCst) != gen {
                    return;
                }
                slot.take().map(|eng| (eng, reason))
            }
        };
        let Some((mut eng, reason)) = taken else { continue; };
        let sess = app.live.session.lock().await.take();
        if let Some(s) = sess {
            s.stop();
        }
        super::cancel_call_work(&app, &handle, "engine_exit");
        eng.kill_owned().await;
        if app.live.gen.load(Ordering::SeqCst) == gen {
            let _ = handle.emit("live://event", json!({ "type": "live.failed", "code": "live_engine_exited", "detail": reason }));
        }
        return;
    }
}
