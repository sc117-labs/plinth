//! Live tools: the OpenAI function schemas, strict validation of the model's arguments, read-only
//! execution through existing Plinth capabilities, and click-only confirmations for downloads,
//! engine starts and stops. Long work runs in the background and reports back with
//! `input.standalone_event`; a barge-in invalidates every old confirmation card.

use super::super::{
    engine, errors, hw, library, prepare, qeng,
    state::{now_ms, App, TaskCtl},
};
use super::{engine as live_engine, model as live_model};
use plinth_engines::{fit, types::LaunchOptions, types::PresetId, EngineId};
use serde_json::{json, Map, Value};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{atomic::Ordering, Arc},
    time::Duration,
};
use tauri::{AppHandle, Emitter};

const MAX_ARG_CHARS: usize = 128;
const MAX_QUANT_CHARS: usize = 32;
const MAX_TOOL_RESULT_CHARS: usize = 16_384;

/// Marks a Live background task finished when its future ends, whichever way it ends (success,
/// failure, cancel, or a panic). Without this, a registered live-N task keeps library moves and
/// cache cleanup refused until the app restarts.
struct TaskDone(Arc<TaskCtl>);
impl Drop for TaskDone {
    fn drop(&mut self) {
        self.0.done.store(true, Ordering::SeqCst);
    }
}

pub fn tool_schemas() -> Value {
    json!([
        { "type": "function", "function": {
            "name": "get_hardware",
            "description": "查看本机硬件（显卡、显存、内存、CPU），评估能跑多大的本地模型",
            "parameters": { "type": "object", "properties": {}, "required": [] }
        }},
        { "type": "function", "function": {
            "name": "list_local_models",
            "description": "列出本地已经下载的模型",
            "parameters": { "type": "object", "properties": {}, "required": [] }
        }},
        { "type": "function", "function": {
            "name": "search_models",
            "description": "按关键词搜索可下载的模型",
            "parameters": { "type": "object", "properties": {
                "query": { "type": "string", "description": "搜索关键词，例如 Qwen4 35B" }
            }, "required": ["query"] }
        }},
        { "type": "function", "function": {
            "name": "download_model",
            "description": "下载指定模型和量化版本（需要用户在屏幕上点击确认）",
            "parameters": { "type": "object", "properties": {
                "name": { "type": "string", "description": "模型名称或 owner/repo" },
                "quantization": { "type": "string", "description": "量化版本，例如 Q4_K_M、Q3_K_M、Q2_K" }
            }, "required": ["name"] }
        }},
        { "type": "function", "function": {
            "name": "list_engines",
            "description": "列出当前推理引擎及其运行状态",
            "parameters": { "type": "object", "properties": {}, "required": [] }
        }},
        { "type": "function", "function": {
            "name": "start_engine",
            "description": "启动一个已下载的模型推理引擎（需要用户在屏幕上点击确认）",
            "parameters": { "type": "object", "properties": {
                "model": { "type": "string", "description": "要启动的模型名称，必须来自 list_local_models 的 name/repo 或用户明确说出的名字" },
                "quantization": { "type": "string", "description": "量化版本，可选" }
            }, "required": ["model"] }
        }},
        { "type": "function", "function": {
            "name": "stop_engine",
            "description": "停止当前正在运行或指定的推理引擎/模型（需要用户在屏幕上点击确认）",
            "parameters": { "type": "object", "properties": {
                "model": { "type": "string", "description": "要停止的模型或引擎，可选" }
            }, "required": [] }
        }}
    ])
}

fn coded_err(c: &str, detail: &str) -> String {
    json!({ "code": c, "params": { "detail": detail } }).to_string()
}

fn emit_live(handle: &AppHandle, v: Value) {
    let _ = handle.emit("live://event", v);
}

fn text_arg(args: &Map<String, Value>, key: &str, required: bool, max: usize) -> Result<Option<String>, String> {
    match args.get(key) {
        None | Some(Value::Null) => {
            if required {
                Err(format!("missing required argument {key}"))
            } else {
                Ok(None)
            }
        }
        Some(Value::String(s)) => {
            let s = s.trim();
            if s.is_empty() {
                return if required { Err(format!("{key} must not be empty")) } else { Ok(None) };
            }
            if s.chars().count() > max {
                return Err(format!("{key} is longer than {max} characters"));
            }
            if s.chars().any(|c| c == '\0' || c == '\r' || c == '\n' || c.is_control()) {
                return Err(format!("{key} contains a control character"));
            }
            Ok(Some(s.to_string()))
        }
        Some(_) => Err(format!("{key} must be a string")),
    }
}

fn no_extra(args: &Map<String, Value>, allowed: &[&str]) -> Result<(), String> {
    if let Some(k) = args.keys().find(|k| !allowed.contains(&k.as_str())) {
        return Err(format!("unexpected argument {k}"));
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub enum ToolCall {
    GetHardware,
    ListLocalModels,
    SearchModels { query: String },
    DownloadModel { name: String, quantization: Option<String> },
    ListEngines,
    StartEngine { model: String, quantization: Option<String> },
    StopEngine { model: Option<String> },
}

pub fn parse_arguments(name: &str, args_value: Option<&Value>) -> Result<ToolCall, String> {
    let args = match args_value {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(m)) => m.clone(),
        Some(Value::String(s)) => match serde_json::from_str::<Value>(s) {
            Ok(Value::Object(m)) => m,
            _ => return Err("arguments must be a JSON object".into()),
        },
        Some(_) => return Err("arguments must be a JSON object".into()),
    };
    match name {
        "get_hardware" => {
            no_extra(&args, &[])?;
            Ok(ToolCall::GetHardware)
        }
        "list_local_models" => {
            no_extra(&args, &[])?;
            Ok(ToolCall::ListLocalModels)
        }
        "list_engines" => {
            no_extra(&args, &[])?;
            Ok(ToolCall::ListEngines)
        }
        "search_models" => {
            no_extra(&args, &["query"])?;
            let query = text_arg(&args, "query", true, MAX_ARG_CHARS)?.unwrap();
            Ok(ToolCall::SearchModels { query })
        }
        "download_model" => {
            no_extra(&args, &["name", "quantization"])?;
            let name = text_arg(&args, "name", true, MAX_ARG_CHARS)?.unwrap();
            let quantization = text_arg(&args, "quantization", false, MAX_QUANT_CHARS)?;
            Ok(ToolCall::DownloadModel { name, quantization })
        }
        "start_engine" => {
            no_extra(&args, &["model", "quantization"])?;
            let model = text_arg(&args, "model", true, MAX_ARG_CHARS)?.unwrap();
            let quantization = text_arg(&args, "quantization", false, MAX_QUANT_CHARS)?;
            Ok(ToolCall::StartEngine { model, quantization })
        }
        "stop_engine" => {
            no_extra(&args, &["model"])?;
            let model = text_arg(&args, "model", false, MAX_ARG_CHARS)?;
            Ok(ToolCall::StopEngine { model })
        }
        other => Err(format!("unknown tool {other}")),
    }
}

fn truncate_result(v: Value) -> String {
    let mut s = serde_json::to_string(&v).unwrap_or_else(|_| "{}".into());
    if s.chars().count() > MAX_TOOL_RESULT_CHARS {
        s = s.chars().take(MAX_TOOL_RESULT_CHARS).collect();
    }
    s
}

pub async fn send_tool_result(app: &Arc<App>, tool_call_id: &str, content: Value) {
    let content = match content {
        Value::String(s) if !s.trim().is_empty() => s,
        other => truncate_result(other),
    };
    let session = app.live.session.lock().await;
    if let Some(s) = session.as_ref() {
        let _ = s.send(&json!({
            "type": "input.tool_result",
            "tool_call_id": tool_call_id,
            "content": content,
        }));
    }
}

pub async fn send_standalone_event(app: &Arc<App>, content: String, event_id: String) {
    let session = app.live.session.lock().await;
    if let Some(s) = session.as_ref() {
        let _ = s.send(&json!({
            "type": "input.standalone_event",
            "content": content,
            "event_id": event_id,
        }));
    }
}

async fn send_tool_result_to(app: &Arc<App>, tool_call_id: &str, content: Value) {
    send_tool_result(app, tool_call_id, content).await;
}

fn model_rows(root: &std::path::Path) -> Vec<Value> {
    library::list_with_warnings(root).0
}

fn summarize_models(rows: &[Value], limit: usize) -> Value {
    let models: Vec<Value> = rows
        .iter()
        .take(limit)
        .map(|r| {
            let files: Vec<Value> = r["files"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter(|f| f["kind"].as_str().unwrap_or("model") == "model")
                        .take(8)
                        .map(|f| {
                            json!({
                                "name": f["name"],
                                "size_gb": f["size_gb"],
                                "id": f["id"],
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            json!({
                "id": r["id"],
                "repo": r["repo"],
                "name": r["name"],
                "source": r["source"],
                "size_gb": r["size_gb"],
                "files": files,
            })
        })
        .collect();
    json!({ "models": models, "count": rows.len() })
}

async fn execute_read(app: &Arc<App>, call: &ToolCall) -> Result<Value, String> {
    match call {
        ToolCall::GetHardware => {
            let p = app.refresh_hardware().await;
            let full = hw::profile_json(&p);
            let gpus: Vec<Value> = full["gpus"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter(|g| g["virtual_display"] != true)
                        .map(|g| {
                            json!({
                                "name": g["name"],
                                "vendor": g["vendor"],
                                "vram_gb": g["vram_gb"],
                                "vram_free_gb": g["vram_free_gb"],
                                "cuda_cc": g["cuda_cc"],
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            Ok(json!({
                "gpu": gpus,
                "ram": full["ram"],
                "cpu": full["cpu"],
                "os": full["os"],
                "summary": format!(
                    "{} GPU(s), RAM {} GiB ({} GiB free), CPU {} ({} cores).",
                    gpus.len(),
                    full["ram"]["total_gb"].as_f64().unwrap_or(0.0),
                    full["ram"]["free_gb"].as_f64().unwrap_or(0.0),
                    full["cpu"]["name"].as_str().unwrap_or("unknown"),
                    full["cpu"]["cores"].as_u64().unwrap_or(0)
                ),
            }))
        }
        ToolCall::ListLocalModels => {
            let root = app.library_root().await;
            let rows = tokio::task::spawn_blocking(move || model_rows(&root)).await.map_err(|e| e.to_string())?;
            Ok(summarize_models(&rows, 50))
        }
        ToolCall::SearchModels { query } => {
            let cards = super::super::hubmap::search(app, query, "").await?;
            let results: Vec<Value> = cards
                .iter()
                .take(6)
                .map(|c| {
                    let files: Vec<Value> = c["files"]
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter(|f| f["native_engine"].is_null())
                                .take(8)
                                .map(|f| json!({
                                    "name": f["name"],
                                    "quant": f["quant"],
                                    "size_gb": f["size_gb"],
                                    "recommended": f["recommended"],
                                }))
                                .collect()
                        })
                        .unwrap_or_default();
                    json!({
                        "repo": c["repo"],
                        "name": c["name"],
                        "params_b": c["params_b"],
                        "files": files,
                    })
                })
                .collect();
            Ok(json!({ "query": query, "results": results }))
        }
        ToolCall::ListEngines => {
            let root = app.library_root().await;
            let facts = hw::engine_facts(&*app.hardware().await);
            let a = app.clone();
            let cards = tokio::task::spawn_blocking(move || engine::engine_list_json(&a, &root, &facts)).await.map_err(|e| e.to_string())?;
            let inst = app.instance.lock().unwrap().clone();
            let inst_running = matches!(inst.state, "starting" | "running" | "stopping");
            let mut list: Vec<Value> = cards
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|c| {
                            let id = c["id"].as_str().unwrap_or("");
                            json!({
                                "id": id,
                                "name": c["name"],
                                "installed": c["installed"],
                                "build": c["build"],
                                "running": inst_running && inst.engine == id,
                                "model": if inst_running && inst.engine == id { inst.file.clone() } else { String::new() },
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            let (live_alive, live_port, live_model, live_starting) = {
                let mut e = app.live.engine.lock().await;
                match e.as_mut() {
                    Some(eng) => (eng.alive(), eng.port, eng.model.display().to_string(), true),
                    None => (false, 0, String::new(), false),
                }
            };
            let live_running = live_alive && live_starting;
            list.push(json!({
                "id": "plinth_live",
                "name": "MiniCPM-o 5.5 (Pilot)",
                "installed": super::component_installed(app),
                "build": live_engine::PINNED_VERSION,
                "running": live_running,
                "model": live_model,
                "port": live_port,
                "engine": "plinth_live",
            }));
            Ok(json!({
                "engines": list,
                "running_instance": if inst_running { json!({
                    "state": inst.state, "name": inst.name, "file": inst.file,
                    "engine": inst.engine, "port": inst.port, "pid": inst.pid,
                }) } else { Value::Null },
                "pilot_running": live_running,
            }))
        }
        _ => Err("not a read-only tool".into()),
    }
}

pub async fn pilot_running(app: &Arc<App>) -> bool {
    let session = app.live.session.lock().await;
    if session.is_some() {
        return true;
    }
    drop(session);
    let mut e = app.live.engine.lock().await;
    e.as_mut().is_some_and(|eng| eng.alive())
}

#[derive(Default)]
pub struct ConfirmState {
    pub generation: u64,
    pub next_id: u64,
    pub pending: HashMap<String, PendingConfirm>,
}

pub struct PendingConfirm {
    pub id: String,
    pub generation: u64,
    pub kind: String,
    pub tool_call_ids: Vec<String>,
    pub signature: String,
    pub card: Value,
    pub payload: Value,
}

pub struct DownloadRec {
    pub task_id: String,
    pub key: String,
    pub status: String, // running | done | failed | cancelled
    pub repo: String,
    pub file: String,
    pub model_dir: Option<PathBuf>,
    pub started_ms: u64,
}

fn live_error(c: &str, detail: &str) -> String {
    coded_err(c, detail)
}

fn register_pending(app: &Arc<App>, handle: &AppHandle, pending: PendingConfirm) -> Result<String, Vec<String>> {
    let mut st = app.live.confirms.lock().unwrap_or_else(|p| p.into_inner());
    if pending.generation != st.generation {
        return Err(pending.tool_call_ids);
    }
    // Deduplicate identical cards: a repeated tool call attaches to the same on-screen card.
    if let Some(same) = st.pending.values_mut().find(|p| p.signature == pending.signature && p.generation == pending.generation) {
        let id = same.id.clone();
        if !same.tool_call_ids.contains(&pending.tool_call_ids[0]) {
            same.tool_call_ids.extend(pending.tool_call_ids.clone());
        }
        let mut card = same.card.clone();
        card["tool_call_ids"] = json!(same.tool_call_ids);
        emit_live(handle, json!({ "type": "live.confirm.request", "card": card }));
        return Ok(id);
    }
    let id = pending.id.clone();
    let tool_call_ids = pending.tool_call_ids.clone();
    let mut card = pending.card.clone();
    card["tool_call_ids"] = json!(tool_call_ids);
    let mut stored = pending;
    stored.card = card.clone();
    st.pending.insert(id.clone(), stored);
    emit_live(handle, json!({ "type": "live.confirm.request", "card": card }));
    let _ = tool_call_ids;
    Ok(id)
}

pub fn expire_confirmations(app: &Arc<App>, handle: &AppHandle, reason: &str) -> Vec<(String, Vec<String>)> {
    let mut st = app.live.confirms.lock().unwrap_or_else(|p| p.into_inner());
    st.generation = st.generation.wrapping_add(1);
    let old: Vec<PendingConfirm> = st.pending.drain().map(|(_, v)| v).collect();
    let mut out = Vec::new();
    for p in old {
        emit_live(handle, json!({ "type": "live.confirm.resolved", "id": p.id, "status": "expired", "reason": reason }));
        out.push((p.id, p.tool_call_ids));
    }
    out
}

pub fn confirm_generation(app: &Arc<App>) -> u64 {
    app.live.confirms.lock().unwrap_or_else(|p| p.into_inner()).generation
}

async fn plan_download_target(app: &Arc<App>, handle: &AppHandle, name: &str, quantization: Option<&str>) -> Result<Value, String> {
    let lower = name.to_ascii_lowercase();
    let explicit_repo = name.contains('/') && !name.contains("://") && !name.starts_with("local/");
    let repo = if explicit_repo {
        name.to_string()
    } else if lower.contains("minicpm-o") && (lower.contains("5_5") || lower.contains("5.5") || lower == "minicpm-o") {
        live_engine::MODEL_REPO.to_string()
    } else {
        let cards = super::super::hubmap::search(app, name, "").await.map_err(|e| live_error("live_search_failed", &e))?;
        let Some(card) = cards.iter().find(|c| c["repo"].as_str().is_some()) else {
            return Err(live_error("live_model_not_found", name));
        };
        card["repo"].as_str().unwrap_or_default().to_string()
    };
    if repo.eq_ignore_ascii_case(live_engine::MODEL_REPO) && explicit_repo || repo.eq_ignore_ascii_case(live_engine::MODEL_REPO) {
        let plan = live_model::plan_live_model(app).await.map_err(|e| live_error("live_model_plan_failed", &e))?;
        let already = {
            let root = app.library_root().await;
            let rev_dir = live_model::model_dir_for(&root, &plan.revision);
            live_model::model_present(&rev_dir)
        };
        return Ok(json!({
            "kind": "live_model",
            "repo": plan.repo,
            "revision": plan.revision,
            "source": plan.source,
            "file": live_engine::MODEL_FILE,
            "files": plan.files.iter().map(|(p, s, _)| json!({"name": p, "size_bytes": s})).collect::<Vec<_>>(),
            "total_bytes": plan.total_bytes,
            "display_name": "MiniCPM-o 5.5",
            "quantization": "Q4_K_M",
            "already_present": already,
            "live_plan": {
                "repo": plan.repo, "revision": plan.revision, "source": plan.source,
                "files": plan.files.iter().map(|(p, s, sha)| json!({"path": p, "size": s, "sha256": sha})).collect::<Vec<_>>(),
            },
        }));
    }
    // Generic model: use the existing prepare plan to resolve the exact file and approval size.
    let card_rows = super::super::hubmap::search(app, if explicit_repo { &repo } else { name }, "").await.unwrap_or_default();
    let card = card_rows.iter().find(|c| c["repo"].as_str().is_some_and(|r| r.eq_ignore_ascii_case(&repo)));
    let (chosen_file, source) = if let Some(card) = card {
        let files = card["files"].as_array().cloned().unwrap_or_default();
        let file = quantization
            .and_then(|q| {
                let ql = q.to_ascii_lowercase();
                files.iter().find(|f| f["quant"].as_str().is_some_and(|x| x.to_ascii_lowercase().contains(&ql)) || f["name"].as_str().is_some_and(|x| x.to_ascii_lowercase().contains(&ql)))
            })
            .or_else(|| files.iter().find(|f| f["recommended"] == true))
            .or_else(|| files.first())
            .and_then(|f| f["name"].as_str())
            .map(str::to_string);
        (file, card["source"].as_str().map(str::to_string))
    } else {
        (None, None)
    };
    let chosen = chosen_file.ok_or_else(|| live_error("live_model_not_found", &repo))?;
    let plan_req = prepare::PlanReq {
        repo: repo.clone(),
        file: Some(chosen.clone()),
        engine: Some("llama_cpp".into()),
        library_root: None,
        revision: None,
        smart_source_commit: None,
        source: source.clone(),
        library_id: None,
        download_projector: false,
    };
    let plan = prepare::plan(app, handle, plan_req).await.map_err(|e| live_error("live_model_plan_failed", &e))?;
    let plan_id = plan["id"].as_str().unwrap_or_default().to_string();
    let bytes = plan["confirm"]["download_bytes"].as_u64().or_else(|| plan["download_bytes"].as_u64()).unwrap_or(0);
    let display = card.and_then(|c| c["name"].as_str()).unwrap_or(&repo).to_string();
    Ok(json!({
        "kind": "prepare_plan",
        "plan_id": plan_id,
        "repo": repo,
        "revision": plan["revision"],
        "source": plan["source_authority"].as_str().or(source.as_deref()).unwrap_or("auto"),
        "file": plan["file"].as_str().or(plan["file_label"].as_str()).unwrap_or(&chosen),
        "file_label": chosen,
        "files": plan["files"],
        "total_bytes": bytes,
        "display_name": display,
        "quantization": quantization,
        "target_path": plan["confirm"]["target_path"],
        "free_bytes": plan["confirm"]["free_bytes"],
        "already_present": bytes == 0 && plan["reuse_gb"].as_f64().unwrap_or(0.0) > 0.0,
    }))
}

pub async fn handle_tool_call(app: Arc<App>, handle: AppHandle, gen: u64, call_id: String, name: String, arguments: Option<Value>) {
    let tool_confirm_gen = confirm_generation(&app);
    let emit_result = |payload: Value| {
        let p = payload.clone();
        emit_live(&handle, p);
    };
    let parsed = match parse_arguments(&name, arguments.as_ref()) {
        Ok(c) => c,
        Err(e) => {
            let result = json!({ "status": "error", "error": { "code": "invalid_arguments", "detail": e } });
            send_tool_result(&app, &call_id, result.clone()).await;
            emit_result(json!({ "type": "live.tool.result", "tool_call_id": call_id, "name": name, "ok": false, "summary": result }));
            return;
        }
    };
    match parsed {
        ToolCall::GetHardware | ToolCall::ListLocalModels | ToolCall::SearchModels { .. } | ToolCall::ListEngines => {
            match execute_read(&app, &parsed).await {
                Ok(result) => {
                    send_tool_result_to(&app, &call_id, result.clone()).await;
                    emit_result(json!({ "type": "live.tool.result", "tool_call_id": call_id, "name": name, "ok": true, "summary": result }));
                }
                Err(e) => {
                    let result = json!({ "status": "error", "detail": e });
                    send_tool_result_to(&app, &call_id, result.clone()).await;
                    emit_result(json!({ "type": "live.tool.result", "tool_call_id": call_id, "name": name, "ok": false, "summary": result }));
                }
            }
        }
        ToolCall::DownloadModel { name: model_name, quantization } => {
            // An identical download already running is reused instead of creating another task.
            let key_hint = {
                let sig_name = model_name.trim().to_ascii_lowercase();
                if sig_name.contains("minicpm-o") || sig_name == live_engine::MODEL_REPO.to_ascii_lowercase() {
                    "live:openbmb/minicpm-o-5_5-gguf".to_string()
                } else {
                    format!("{}|{}", sig_name, quantization.as_deref().unwrap_or("").to_ascii_lowercase())
                }
            };
            let existing = {
                let guard = app.live.downloads.lock().unwrap();
                guard.get(&key_hint).map(|r| (r.task_id.clone(), r.status.clone(), r.repo.clone(), r.file.clone(), r.model_dir.clone()))
            };
            if let Some(rec) = existing {
                if rec.1 == "running" {
                    let result = json!({ "status": "already_running", "task_id": rec.0, "model": model_name, "repo": rec.2 });
                    send_tool_result_to(&app, &call_id, result.clone()).await;
                    emit_result(json!({ "type": "live.tool.result", "tool_call_id": call_id, "name": name, "ok": true, "summary": result }));
                    return;
                }
                if rec.1 == "done" {
                    let result = json!({ "status": "already_downloaded", "task_id": rec.0, "model": model_name, "repo": rec.2 });
                    send_tool_result_to(&app, &call_id, result.clone()).await;
                    emit_result(json!({ "type": "live.tool.result", "tool_call_id": call_id, "name": name, "ok": true, "summary": result }));
                    return;
                }
            }
            // Scan the existing prepare runs too: an active download of the same repo from Downloads is reused.
            let active_existing = {
                let runs = app.runs.lock().unwrap();
                runs.values().find(|r| !r.ctl.done.load(Ordering::SeqCst) && r.repo.eq_ignore_ascii_case(&model_name)).map(|r| r.task_id.clone())
            };
            if let Some(task_id) = active_existing {
                let result = json!({ "status": "already_running", "task_id": task_id, "model": model_name });
                send_tool_result_to(&app, &call_id, result.clone()).await;
                emit_result(json!({ "type": "live.tool.result", "tool_call_id": call_id, "name": name, "ok": true, "summary": result }));
                return;
            }
            match plan_download_target(&app, &handle, &model_name, quantization.as_deref()).await {
                Err(e) => {
                    // plan_download_target returns a coded JSON error string; pass it through as the tool result.
                    let result: Value = serde_json::from_str(&e).unwrap_or_else(|_| json!({ "status": "error", "detail": e }));
                    send_tool_result_to(&app, &call_id, result.clone()).await;
                    emit_result(json!({ "type": "live.tool.result", "tool_call_id": call_id, "name": name, "ok": false, "summary": result }));
                }
                Ok(plan) => {
                    if plan["already_present"] == true {
                        let result = json!({ "status": "already_downloaded", "model": plan["display_name"], "repo": plan["repo"] });
                        send_tool_result_to(&app, &call_id, result.clone()).await;
                        emit_result(json!({ "type": "live.tool.result", "tool_call_id": call_id, "name": name, "ok": true, "summary": result }));
                        return;
                    }
                    let card_id = format!("confirm-{}", {
                        let mut st = app.live.confirms.lock().unwrap();
                        st.next_id += 1;
                        st.next_id
                    });
                    let card = json!({
                        "id": card_id,
                        "tool": name,
                        "kind": "download_model",
                        "requires_click": true,
                        "model": {
                            "name": plan["display_name"],
                            "repo": plan["repo"],
                            "revision": plan["revision"],
                            "file": plan["file"],
                            "quantization": plan["quantization"],
                            "bytes": plan["total_bytes"],
                            "source": plan["source"],
                            "live_model": plan["kind"] == "live_model",
                        },
                        "files": plan["files"],
                        "target_path": plan["target_path"],
                        "free_bytes": plan["free_bytes"],
                        "can_offline_pilot": false,
                    });
                    let signature = format!("download_model|{}|{}|{}", plan["kind"], plan["repo"], plan["file"]);
                    let pending = PendingConfirm {
                        id: card_id.clone(),
                        generation: tool_confirm_gen,
                        kind: "download_model".into(),
                        tool_call_ids: vec![call_id.clone()],
                        signature,
                        card: card.clone(),
                        payload: json!({
                            "key_hint": key_hint,
                            "model_name": model_name,
                            "plan": plan,
                        }),
                    };
                    if let Err(ids) = register_pending(&app, &handle, pending) {
                        for id in ids {
                            send_tool_result(&app, &id, json!({"status":"cancelled","reason":"user_barged_in"})).await;
                        }
                        return;
                    }
                    // Confirmation happens only through the on-screen card's button (`live_confirm`).
                    let _ = gen;
                    return;
                }
            }
        }
        ToolCall::StartEngine { model, quantization } => {
            let root = app.library_root().await;
            let r2 = root.clone();
            let rows = tokio::task::spawn_blocking(move || model_rows(&r2)).await.unwrap_or_default();
            let compact = |s: &str| s.chars().filter(|c| !c.is_whitespace() && *c != '_' && *c != '-').collect::<String>().to_ascii_lowercase();
            let needle = compact(&model);
            let qneedle = quantization.as_deref().map(compact).filter(|q| !q.is_empty());
            let mut found_row: Option<(Value, Value)> = None;
            for r in &rows {
                let file_list = r["files"].as_array().cloned().unwrap_or_default();
                for f in &file_list {
                    if f["kind"].as_str().unwrap_or("model") != "model" {
                        continue;
                    }
                    let hay = compact(&format!(
                        "{} {} {} {} {}",
                        r["repo"].as_str().unwrap_or(""),
                        r["name"].as_str().unwrap_or(""),
                        r["id"].as_str().unwrap_or(""),
                        f["name"].as_str().unwrap_or(""),
                        f["id"].as_str().unwrap_or("")
                    ));
                    if !hay.contains(&needle) {
                        continue;
                    }
                    if let Some(q) = qneedle.as_deref() {
                        if !hay.contains(q) {
                            continue;
                        }
                    }
                    found_row = Some((r.clone(), f.clone()));
                    break;
                }
                if found_row.is_some() {
                    break;
                }
            }
            let Some((row, file)) = found_row else {
                let available: Vec<Value> = rows.iter().filter_map(|r| {
                    let name = r["name"].as_str()?;
                    Some(json!({ "name": name, "repo": r["repo"], "id": r["id"] }))
                }).take(12).collect();
                let result = json!({ "status": "error", "code": "model_not_found", "detail": format!("no downloaded model matches {model}; use one of the available names"), "available": available });
                send_tool_result_to(&app, &call_id, result.clone()).await;
                emit_result(json!({ "type": "live.tool.result", "tool_call_id": call_id, "name": name, "ok": false, "summary": result }));
                return;
            };
            let path = PathBuf::from(row["path"].as_str().unwrap_or_default()).join(file["name"].as_str().unwrap_or_default());
            let repo = row["repo"].as_str().unwrap_or_default().to_string();
            let file_name = file["name"].as_str().unwrap_or_default().to_string();
            let library_id = file["id"].as_str().map(str::to_string);
            let revision = row["revision"].as_str().map(str::to_string);
            let display = format!("{} · {}", row["name"].as_str().unwrap_or(&repo), file_name);
            let facts = hw::engine_facts(&*app.hardware().await);
            let a_fit = app.clone();
            let r_fit = root.clone();
            let p_fit = path.clone();
            let fit_report = tokio::task::spawn_blocking(move || -> Result<Value, String> {
                let model_files = qeng::model_files(&p_fit).map_err(|u| u.plain())?;
                let adapter = super::super::engine::adapter(&a_fit, &r_fit);
                let opts = LaunchOptions::default();
                let r = fit::check(&adapter, &model_files, &opts, PresetId::Balanced, &facts);
                Ok(json!({
                    "fits": r.fits,
                    "code": r.code,
                    "message": r.message,
                    "need_vram_bytes": r.need_vram_bytes,
                    "free_vram_bytes": r.free_vram_bytes,
                    "need_ram_bytes": r.need_ram_bytes,
                    "free_ram_bytes": r.free_ram_bytes,
                    "offload": r.offload,
                    "estimated": r.estimated,
                }))
            })
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
            let fit_json = match fit_report {
                Ok(v) => v,
                Err(e) => json!({ "fits": true, "estimated": false, "message": e, "need_vram_bytes": 0, "free_vram_bytes": null }),
            };
            let fits = fit_json["fits"].as_bool().unwrap_or(true);
            let fit_code = fit_json["code"].as_str();
            let pilot = pilot_running(&app).await;
            // Only a real VRAM shortfall on the current card offers taking Pilot offline. Structural refusals
            // such as "no usable llama.cpp build" are not a VRAM conflict and must not suggest stopping Pilot.
            let conflict = !fits && pilot && fit_code == Some("not_enough_vram");
            let current = app.instance.lock().unwrap().clone();
            let running_model = if matches!(current.state, "starting" | "running") && !current.file.is_empty() {
                json!({
                    "name": current.name,
                    "file": current.file,
                    "engine": current.engine,
                    "port": current.port,
                    "state": current.state,
                })
            } else {
                Value::Null
            };
            let card_id = format!("confirm-{}", {
                let mut st = app.live.confirms.lock().unwrap();
                st.next_id += 1;
                st.next_id
            });
            let card = json!({
                "id": card_id,
                "tool": name,
                "kind": "start_engine",
                "requires_click": true,
                "model": {
                    "name": row["name"],
                    "repo": repo,
                    "file": file_name,
                    "display": display,
                    "library_id": library_id,
                    "revision": revision,
                    "engine": "llama_cpp",
                },
                "fit": fit_json,
                "pilot_running": pilot,
                "can_offline_pilot": conflict,
                "vram_conflict": conflict,
                "will_stop_current": !running_model.is_null(),
                "running_model": running_model,
            });
            let signature = format!("start_engine|{repo}|{file_name}");
            let pending = PendingConfirm {
                id: card_id,
                generation: tool_confirm_gen,
                kind: "start_engine".into(),
                tool_call_ids: vec![call_id.clone()],
                signature,
                card,
                payload: json!({
                    "repo": repo, "file": file_name, "library_id": library_id,
                    "revision": revision, "display": display,
                }),
            };
            if let Err(ids) = register_pending(&app, &handle, pending) {
                for id in ids {
                    send_tool_result(&app, &id, json!({"status":"cancelled","reason":"user_barged_in"})).await;
                }
                return;
            }
            let _ = gen;
            return;
        }
        ToolCall::StopEngine { model } => {
            let inst = app.instance.lock().unwrap().clone();
            let inst_active = matches!(inst.state, "starting" | "running" | "stopping");
            let pilot = pilot_running(&app).await;
            let wants_pilot = model.as_deref().is_some_and(|m| {
                let l = m.to_ascii_lowercase();
                l.contains("minicpm") || l.contains("pilot") || l.contains("plinth_live")
            });
            let wants_instance = model.as_deref().is_some_and(|m| {
                let l = m.to_ascii_lowercase();
                l.contains(&inst.name.to_ascii_lowercase()) || l.contains(&inst.file.to_ascii_lowercase())
            });
            let target = if wants_pilot && pilot {
                Some("pilot")
            } else if wants_instance && inst_active {
                Some("instance")
            } else if model.is_none() {
                if inst_active {
                    Some("instance")
                } else if pilot {
                    Some("pilot")
                } else {
                    None
                }
            } else if !wants_pilot && inst_active {
                Some("instance")
            } else {
                None
            };
            let Some(target) = target else {
                let result = json!({ "status": "not_running", "model": model });
                send_tool_result_to(&app, &call_id, result.clone()).await;
                emit_result(json!({ "type": "live.tool.result", "tool_call_id": call_id, "name": name, "ok": true, "summary": result }));
                return;
            };
            let card_id = format!("confirm-{}", {
                let mut st = app.live.confirms.lock().unwrap();
                st.next_id += 1;
                st.next_id
            });
            let card = json!({
                "id": card_id,
                "tool": name,
                "kind": "stop_engine",
                "requires_click": true,
                "target": target,
                "model": if target == "pilot" { json!({"name": "MiniCPM-o 5.5 (Pilot)", "file": "plinth_live"}) } else { json!({
                    "name": inst.name, "file": inst.file, "repo": inst.repo, "engine": inst.engine,
                    "port": inst.port, "pid": inst.pid,
                })},
                "pilot_running": pilot,
                "can_offline_pilot": false,
            });
            let signature = format!("stop_engine|{target}");
            let pending = PendingConfirm {
                id: card_id,
                generation: tool_confirm_gen,
                kind: "stop_engine".into(),
                tool_call_ids: vec![call_id.clone()],
                signature,
                card,
                payload: json!({ "target": target, "model": model }),
            };
            if let Err(ids) = register_pending(&app, &handle, pending) {
                for id in ids {
                    send_tool_result(&app, &id, json!({"status":"cancelled","reason":"user_barged_in"})).await;
                }
                return;
            }
            let _ = gen;
            return;
        }
    }
    let _ = emit_result;
}

/// Handles one event from the Rust-held `/backend` WebSocket: forwards it to the page (audio stays
/// in memory IPC), starts tool execution on `response.tool_call.done`, and updates session state.
pub fn handle_server_event(
    app: Arc<App>, handle: AppHandle, gen: u64, event: Value,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
    Box::pin(handle_server_event_inner(app, handle, gen, event))
}

async fn handle_server_event_inner(app: Arc<App>, handle: AppHandle, gen: u64, event: Value) {
    let ty = event["type"].as_str().unwrap_or("").to_string();
    if ty == "session.closed" && event["reason"] == "context_full" {
        // o5.5 FC has no sliding window: after roughly 10-15 minutes the 32768 context fills and the
        // server closes the session. Renew on the same engine with a short recap instead of dropping.
        app.live.renewing.store(true, Ordering::SeqCst);
        let app2 = app.clone();
        let handle2 = handle.clone();
        tokio::spawn(async move {
            super::renew_after_context_full(&app2, &handle2, gen).await;
        });
        return;
    }
    if app.live.renewing.load(Ordering::SeqCst) && matches!(ty.as_str(), "live.socket_closed" | "live.protocol_error") {
        return;
    }
    emit_live(&handle, event.clone());
    if ty == "response.spoken.end" {
        if let Some(text) = event["full_text"].as_str().filter(|s| !s.trim().is_empty()) {
            super::note_recent_turn(&app, text);
        }
    }
    if ty == "response.tool_call.done" {
        let call_id = event["tool_call_id"].as_str().or_else(|| event["call"]["id"].as_str()).unwrap_or("").to_string();
        if call_id.is_empty() {
            return;
        }
        let call_name = event["call"]["name"].as_str().unwrap_or("").to_string();
        let args_preview = event["call"]["arguments"].to_string();
        let args_short: String = args_preview.chars().take(120).collect();
        if let Some(err) = event.get("error").filter(|e| !e.is_null()) {
            super::note_recent_tool(&app, &format!("{call_name}({args_short}) 参数错误"));
            emit_live(&handle, json!({ "type": "live.tool.result", "tool_call_id": call_id, "name": event["call"]["name"].clone(), "ok": false, "summary": { "status": "error", "detail": err } }));
            return;
        }
        let name = call_name.clone();
        if name.is_empty() {
            return;
        }
        super::note_recent_tool(&app, &format!("{name}({args_short})"));
        let arguments = event["call"].get("arguments").cloned();
        let app2 = app.clone();
        let handle2 = handle.clone();
        tokio::spawn(async move {
            handle_tool_call(app2, handle2, gen, call_id, name, arguments).await;
        });
    }
    if ty == "session.closed" {
        emit_live(&handle, json!({ "type": "live.session_closed", "reason": event["reason"], "diagnostic": event["diagnostic"] }));
    }
}

/// Clicking a card is the only way a write tool runs. `offline_pilot` is accepted only when the
/// start card offered it; it explicitly stops the Pilot process this app started, then starts the
/// chosen model. Nothing else is ever stopped automatically.
pub async fn confirm(app: &Arc<App>, handle: &AppHandle, id: &str, allow: bool, offline_pilot: bool) -> Result<Value, String> {
    let id_owned = id.to_string();
    enum Decision {
        Decline(PendingConfirm),
        Proceed(PendingConfirm),
    }
    let decision = {
        let mut st = app.live.confirms.lock().unwrap_or_else(|p| p.into_inner());
        let Some(p) = st.pending.get(id) else {
            return Err(coded_err("live_confirmation_expired", id));
        };
        if p.generation != st.generation {
            st.pending.remove(id);
            return Err(coded_err("live_confirmation_expired", id));
        }
        if offline_pilot && p.card["can_offline_pilot"] != true {
            return Err(coded_err("live_confirmation_invalid", "this card does not offer taking Pilot offline"));
        }
        if !allow {
            Decision::Decline(st.pending.remove(id).unwrap())
        } else {
            Decision::Proceed(st.pending.remove(id).unwrap())
        }
    };
    let pending = match decision {
        Decision::Decline(p) => {
            for cid in &p.tool_call_ids {
                send_tool_result(app, cid, json!({ "status": "user_declined", "tool": p.kind })).await;
            }
            emit_live(handle, json!({ "type": "live.confirm.resolved", "id": id, "status": "declined" }));
            return Ok(json!({ "status": "declined", "id": id }));
        }
        Decision::Proceed(p) => p,
    };
    emit_live(handle, json!({ "type": "live.confirm.resolved", "id": id, "status": if allow { "confirmed" } else { "declined" }, "offline_pilot": offline_pilot }));
    match pending.kind.as_str() {
        "download_model" => {
            let plan = pending.payload["plan"].clone();
            let key_hint = pending.payload["key_hint"].as_str().unwrap_or("").to_string();
            let model_name = pending.payload["model_name"].as_str().unwrap_or("").to_string();
            let kind = plan["kind"].as_str().unwrap_or("");
            if kind == "live_model" {
                let live_plan = live_model::LiveModelPlan {
                    repo: plan["live_plan"]["repo"].as_str().unwrap_or(live_engine::MODEL_REPO).to_string(),
                    revision: plan["live_plan"]["revision"].as_str().unwrap_or("main").to_string(),
                    source: plan["live_plan"]["source"].as_str().unwrap_or("huggingface").to_string(),
                    files: plan["live_plan"]["files"]
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(|f| Some((f["path"].as_str()?.to_string(), f["size"].as_u64()?, f["sha256"].as_str().map(str::to_string))))
                                .collect()
                        })
                        .unwrap_or_default(),
                    total_bytes: plan["total_bytes"].as_u64().unwrap_or(0),
                };
                let (task, ctl) = app.register_task("live")?;
                app.live.downloads.lock().unwrap().insert(
                    key_hint.clone(),
                    DownloadRec {
                        task_id: task.clone(),
                        key: key_hint.clone(),
                        status: "running".into(),
                        repo: live_engine::MODEL_REPO.into(),
                        file: live_engine::MODEL_FILE.into(),
                        model_dir: None,
                        started_ms: now_ms(),
                    },
                );
                let result = json!({ "status": "started", "task_id": task, "model": model_name, "tool": "download_model" });
                for cid in &pending.tool_call_ids {
                    send_tool_result(app, cid, result.clone()).await;
                }
                emit_live(handle, json!({ "type": "live.tool.status", "id": id, "status": "running", "task_id": task, "tool": "download_model" }));
                let (app2, h2, key2, rev, card_id) = (app.clone(), handle.clone(), key_hint.clone(), live_plan.revision.clone(), id_owned.clone());
                let t2 = task.clone();
                let ctl2 = ctl.clone();
                tokio::spawn(async move {
                    let _done = TaskDone(ctl.clone());
                    live_model::download_live_model(app2.clone(), h2.clone(), t2.clone(), ctl2, live_plan).await;
                    let root = app2.library_root().await;
                    let dir = live_model::model_dir_for(&root, &rev);
                    let ok = live_model::model_present(&dir);
                    let cancelled = ctl.cancelled.load(Ordering::SeqCst);
                    let status = if ok { "done" } else if cancelled { "cancelled" } else { "failed" };
                    if let Some(r) = app2.live.downloads.lock().unwrap().get_mut(&key2) {
                        r.status = status.to_string();
                        if ok {
                            r.model_dir = Some(dir.clone());
                        }
                    }
                    let msg = if ok {
                        format!("download_model 完成：{} 已下载到 {}（task {}）。", model_name, dir.display(), t2)
                    } else if cancelled {
                        format!("download_model 已取消：{}（task {}）。", model_name, t2)
                    } else {
                        format!("download_model 失败：{}（task {}）。", model_name, t2)
                    };
                    emit_live(&h2, json!({ "type": "live.tool.status", "id": card_id, "status": status, "task_id": t2, "tool": "download_model", "model": model_name }));
                    send_standalone_event(&app2, msg, format!("live_done_{t2}")).await;
                });
                return Ok(result);
            }
            let plan_id = plan["plan_id"].as_str().unwrap_or("").to_string();
            if plan_id.is_empty() {
                return Err(coded_err("live_confirmation_invalid", "the download plan expired"));
            }
            let task = match prepare::spawn_run(app, handle.clone(), &plan_id, "download_only", true) {
                Ok(t) => t,
                Err(e) => {
                    for cid in &pending.tool_call_ids {
                        send_tool_result(app, cid, json!({ "status": "error", "detail": e })).await;
                    }
                    return Err(e);
                }
            };
            app.live.downloads.lock().unwrap().insert(
                key_hint.clone(),
                DownloadRec {
                    task_id: task.clone(),
                    key: key_hint.clone(),
                    status: "running".into(),
                    repo: plan["repo"].as_str().unwrap_or("").to_string(),
                    file: plan["file"].as_str().unwrap_or("").to_string(),
                    model_dir: None,
                    started_ms: now_ms(),
                },
            );
            let result = json!({ "status": "started", "task_id": task, "model": model_name, "tool": "download_model" });
            for cid in &pending.tool_call_ids {
                send_tool_result(app, cid, result.clone()).await;
            }
            emit_live(handle, json!({ "type": "live.tool.status", "id": id, "status": "running", "task_id": task, "tool": "download_model" }));
            let (app2, h2, key2, model2, task2, card_id) = (app.clone(), handle.clone(), key_hint, model_name.clone(), task.clone(), id_owned.clone());
            tokio::spawn(async move {
                let ctl = app2.tasks.lock().unwrap().get(&task2).cloned();
                if let Some(ref ctl) = ctl {
                    loop {
                        if ctl.done.load(Ordering::SeqCst) {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(250)).await;
                    }
                }
                let cancelled = ctl.as_ref().is_some_and(|c| c.cancelled.load(Ordering::SeqCst));
                let rec = app2.live.downloads.lock().unwrap().get(&key2).map(|r| (r.repo.clone(), r.file.clone()));
                let root = app2.library_root().await;
                let present = rec.as_ref().is_some_and(|(repo, file)| {
                    let rows = model_rows(&root);
                    rows.iter().any(|r| r["repo"].as_str().is_some_and(|x| x.eq_ignore_ascii_case(repo)) && r["files"].as_array().is_some_and(|a| a.iter().any(|f| f["name"].as_str().is_some_and(|n| n == file || n.ends_with(file.as_str())))))
                });
                let status = if present { "done" } else if cancelled { "cancelled" } else { "failed" };
                if let Some(r) = app2.live.downloads.lock().unwrap().get_mut(&key2) {
                    r.status = status.to_string();
                }
                let msg = if present {
                    format!("download_model 完成：{} 已下载完成（task {}）。", model2, task2)
                } else if cancelled {
                    format!("download_model 已取消：{}（task {}）。", model2, task2)
                } else {
                    format!("download_model 失败：{}（task {}）。", model2, task2)
                };
                emit_live(&h2, json!({ "type": "live.tool.status", "id": card_id, "status": status, "task_id": task2, "tool": "download_model", "model": model2 }));
                send_standalone_event(&app2, msg, format!("live_done_{task2}")).await;
            });
            return Ok(result);
        }
        "start_engine" => {
            if offline_pilot {
                let stopped = super::stop_owned_inner(app, handle).await;
                emit_live(handle, json!({ "type": "live.pilot.stopped", "stopped": stopped }));
            }
            let repo = pending.payload["repo"].as_str().unwrap_or("").to_string();
            let file = pending.payload["file"].as_str().unwrap_or("").to_string();
            let library_id = pending.payload["library_id"].as_str().map(str::to_string);
            let revision = pending.payload["revision"].as_str().map(str::to_string);
            let display = pending.payload["display"].as_str().unwrap_or(&file).to_string();
            let result = json!({ "status": "starting", "tool": "start_engine", "model": display });
            for cid in &pending.tool_call_ids {
                send_tool_result(app, cid, result.clone()).await;
            }
            emit_live(handle, json!({ "type": "live.tool.status", "id": id, "status": "running", "tool": "start_engine", "model": display }));
            let (app2, h2, task_key, card_id) = (app.clone(), handle.clone(), format!("live_start_{}", now_ms()), id_owned.clone());
            tokio::spawn(async move {
                let res = super::super::engine::start_instance_approved_with_build(
                    &app2,
                    &h2,
                    &repo,
                    &file,
                    "llama_cpp",
                    json!({}),
                    None,
                    None,
                    revision.as_deref(),
                    library_id.as_deref(),
                    None,
                )
                .await;
                match res {
                    Ok(()) => {
                        emit_live(&h2, json!({ "type": "live.tool.status", "id": card_id, "status": "done", "tool": "start_engine", "model": display }));
                        send_standalone_event(&app2, format!("start_engine 完成：{} 已启动并在运行。", display), format!("live_done_{task_key}")).await;
                    }
                    Err(u) => {
                        let why = u.coded.to_json();
                        emit_live(&h2, json!({ "type": "live.tool.status", "id": card_id, "status": "failed", "tool": "start_engine", "model": display, "error": why }));
                        send_standalone_event(&app2, format!("start_engine 失败：{} 没有启动（{}）。", display, u.coded.code), format!("live_done_{task_key}")).await;
                    }
                }
            });
            return Ok(result);
        }
        "stop_engine" => {
            let target = pending.payload["target"].as_str().unwrap_or("instance").to_string();
            let result = json!({ "status": "stopping", "tool": "stop_engine", "target": target });
            for cid in &pending.tool_call_ids {
                send_tool_result(app, cid, result.clone()).await;
            }
            emit_live(handle, json!({ "type": "live.tool.status", "id": id, "status": "running", "tool": "stop_engine", "target": target }));
            let (app2, h2, task_key, card_id) = (app.clone(), handle.clone(), format!("live_stop_{}", now_ms()), id_owned.clone());
            tokio::spawn(async move {
                let res = if target == "pilot" {
                    let stopped = super::stop_owned_inner(&app2, &h2).await;
                    if stopped { Ok(()) } else { Err(errors::err(plinth_core::msg::Code::NotRunning, &[])) }
                } else {
                    super::super::engine::stop_instance(&app2, &h2).await.map_err(|u| u.plain())
                };
                match res {
                    Ok(()) => {
                        emit_live(&h2, json!({ "type": "live.tool.status", "id": card_id, "status": "done", "tool": "stop_engine", "target": target }));
                        send_standalone_event(&app2, format!("stop_engine 完成：{target} 已停止。"), format!("live_done_{task_key}")).await;
                    }
                    Err(e) => {
                        emit_live(&h2, json!({ "type": "live.tool.status", "id": card_id, "status": "failed", "tool": "stop_engine", "target": target, "error": e }));
                        send_standalone_event(&app2, format!("stop_engine 失败：{target} 没有停止（{e}）。"), format!("live_done_{task_key}")).await;
                    }
                }
            });
            return Ok(result);
        }
        _ => Err(coded_err("live_confirmation_invalid", "unknown confirmation kind")),
    }
}

pub fn native_downloads_json(app: &Arc<App>) -> Value {
    let list: Vec<Value> = app
        .live
        .downloads
        .lock()
        .unwrap()
        .values()
        .map(|r| json!({
            "task_id": r.task_id, "status": r.status, "repo": r.repo, "file": r.file,
            "started_ms": r.started_ms,
            "model_dir": r.model_dir.as_ref().map(|p| p.display().to_string()),
        }))
        .collect();
    json!({ "downloads": list })
}

