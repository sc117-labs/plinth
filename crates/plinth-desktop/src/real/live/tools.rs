//! Live tools: the OpenAI function schemas, strict validation of the model's arguments, read-only
//! execution through existing Plinth capabilities, and click-only confirmations for downloads,
//! engine starts and stops. Long work runs in the background and reports back with
//! `input.standalone_event`; a barge-in invalidates every old confirmation card.

use super::super::{
    engine, errors, hw, library, prepare, qeng,
    state::{now_ms, App, Instance, TaskCtl},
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
    let mut list = json!([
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
            "description": "下载指定模型和量化版本（屏幕上会出现确认卡，用户点击或说话同意后才会开始）",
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
            "name": "deploy_model",
            "description": "选择本地模型并调整启动设置（上下文长度、预设），生成部署确认卡；用户点击 Deploy 或说话同意后才会停掉 Pilot 并启动模型。再次调用会替换之前的部署卡。",
            "parameters": { "type": "object", "properties": {
                "model": { "type": "string", "description": "模型名称，使用 list_local_models 的 say/name 或用户明确说出的名字" },
                "quantization": { "type": "string", "description": "量化版本，可选，例如 Q4 K M" },
                "context_length": { "type": "integer", "minimum": 256, "maximum": 1048576, "description": "启动上下文长度，可选；不填由规划器决定" },
                "preset": { "type": "string", "enum": ["balanced", "long_context", "speed"], "description": "启动预设：balanced、long_context 或 speed" }
            }, "required": ["model"] }
        }},
        { "type": "function", "function": {
            "name": "stop_engine",
            "description": "停止当前正在运行或指定的推理引擎/模型（屏幕上会出现确认卡，用户点击或说话同意后才会停止）",
            "parameters": { "type": "object", "properties": {
                "model": { "type": "string", "description": "要停止的模型或引擎，可选" }
            }, "required": [] }
        }},
    ]);
    if let Some(arr) = list.as_array_mut() {
        arr.push(super::super::chats::web_search_definition());
        arr.push(super::vconfirm::schema());
        for tool in super::cua::prompt::tool_definitions() {
            arr.push(tool);
        }
    }
    list
}

pub(super) fn coded_err(c: &str, detail: &str) -> String {
    json!({ "code": c, "params": { "detail": detail } }).to_string()
}

fn deploy_status_event(state: &str, model: &str, params: &Value, port: Option<u16>, load_seconds: Option<f64>, error: Option<&str>) -> Value {
    let mut v = json!({
        "type": "live.deploy.status",
        "state": state,
        "model": model,
        "params": params,
    });
    if let Some(port) = port {
        v["port"] = json!(port);
    }
    if let Some(secs) = load_seconds {
        v["load_seconds"] = json!(secs);
    }
    if let Some(error) = error {
        v["error"] = json!(error);
    }
    v
}

pub(super) fn emit_live(handle: &AppHandle, v: Value) {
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
    DeployModel { model: String, quantization: Option<String>, context_length: Option<u32>, preset: Option<String> },
    StopEngine { model: Option<String> },
    WebSearch { query: String },
    CuaObserve,
    CuaClick { target: String },
    CuaType { target: String, text: String },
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
        "deploy_model" => {
            no_extra(&args, &["model", "quantization", "context_length", "preset"])?;
            let model = text_arg(&args, "model", true, MAX_ARG_CHARS)?.unwrap();
            let quantization = text_arg(&args, "quantization", false, MAX_QUANT_CHARS)?;
            let context_length = match args.get("context_length") {
                None | Some(Value::Null) => None,
                Some(v) => {
                    let n = v.as_u64().ok_or_else(|| "context_length must be a non-negative integer".to_string())?;
                    if !(256..=1_048_576).contains(&n) {
                        return Err("context_length must be between 256 and 1048576".to_string());
                    }
                    Some(n as u32)
                }
            };
            let preset = text_arg(&args, "preset", false, 32)?;
            if let Some(p) = preset.as_deref() {
                if !matches!(p, "balanced" | "long_context" | "speed") {
                    return Err("preset must be balanced, long_context or speed".to_string());
                }
            }
            Ok(ToolCall::DeployModel { model, quantization, context_length, preset })
        }
        "stop_engine" => {
            no_extra(&args, &["model"])?;
            let model = text_arg(&args, "model", false, MAX_ARG_CHARS)?;
            Ok(ToolCall::StopEngine { model })
        }
        "cua_observe" => {
            no_extra(&args, &[])?;
            Ok(ToolCall::CuaObserve)
        }
        "cua_click" => {
            no_extra(&args, &["target"])?;
            let target = text_arg(&args, "target", true, 64)?.unwrap();
            Ok(ToolCall::CuaClick { target })
        }
        "cua_type" => {
            no_extra(&args, &["target", "text"])?;
            let target = text_arg(&args, "target", true, 64)?.unwrap();
            let text = match args.get("text") {
                Some(Value::String(s)) => {
                    if s.chars().count() > super::cua::types::MAX_TEXT_CHARS {
                        return Err("text is longer than 2000 characters".into());
                    }
                    if s.contains('\0') || s.chars().any(|c| c.is_control() && c != '\n' && c != '\t') {
                        return Err("text contains a control character".into());
                    }
                    s.clone()
                }
                _ => return Err("text must be a string".into()),
            };
            Ok(ToolCall::CuaType { target, text })
        }
        "web_search" => {
            no_extra(&args, &["query"])?;
            let query = match args.get("query") {
                Some(Value::String(s)) => {
                    if s.trim().is_empty() {
                        return Err("query must not be empty".into());
                    }
                    if s.contains('\0') {
                        return Err("query contains a control character".into());
                    }
                    if s.chars().count() > 512 {
                        return Err("query is longer than 512 characters".into());
                    }
                    s.clone()
                }
                _ => return Err("query must be a string".into()),
            };
            Ok(ToolCall::WebSearch { query })
        }
        other => Err(format!("unknown tool {other}")),
    }
}

fn round_one(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn collapse_spaces(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_quant_token(token: &str) -> bool {
    let l = token.to_ascii_lowercase();
    let mut chars = l.chars();
    if chars.next() != Some('q') {
        if l.starts_with("iq") {
            return l.chars().nth(2).is_some_and(|c| c.is_ascii_digit());
        }
        return matches!(l.as_str(), "f16" | "f32" | "bf16" | "fp16" | "fp32" | "fp8" | "mxfp4");
    }
    chars.next().is_some_and(|c| c.is_ascii_digit())
}

/// Short speakable model name: no owner, no -GGUF, no quant suffix, spaces instead of - and _.
pub(super) fn say_name(raw: &str) -> String {
    let mut name = raw.trim();
    if let Some(last) = name.rsplit(['/', '\\']).next() {
        name = last;
    }
    if name.to_ascii_lowercase().ends_with(".gguf") {
        name = &name[..name.len() - 5];
    }
    let spaced = name.replace(['-', '_'], " ");
    let mut tokens: Vec<&str> = spaced.split_whitespace().collect();
    tokens.retain(|t| !t.eq_ignore_ascii_case("gguf"));
    if let Some(pos) = tokens.iter().position(|t| is_quant_token(t)) {
        tokens.truncate(pos);
    }
    let out = collapse_spaces(&tokens.join(" "));
    if out.is_empty() {
        collapse_spaces(&name.replace(['-', '_'], " "))
    } else {
        out
    }
}

/// Quantization spoken plainly: spaces instead of underscores and hyphens, no symbols.
pub(super) fn plain_quant(q: &str) -> String {
    let cleaned = q.trim().replace(['-', '_'], " ");
    collapse_spaces(&cleaned).to_ascii_uppercase()
}

fn quant_from_file(name: &str) -> String {
    let mut base = name.trim();
    if let Some(last) = base.rsplit(['/', '\\']).next() {
        base = last;
    }
    if base.to_ascii_lowercase().ends_with(".gguf") {
        base = &base[..base.len() - 5];
    }
    let spaced = base.replace(['-', '_'], " ");
    let tokens: Vec<&str> = spaced.split_whitespace().collect();
    for idx in 0..tokens.len() {
        if !is_quant_token(tokens[idx]) {
            continue;
        }
        let mut end = idx + 1;
        while end < tokens.len() {
            let t = tokens[end];
            if t.len() <= 2 && t.chars().all(|c| c.is_ascii_alphanumeric()) {
                end += 1;
            } else {
                break;
            }
        }
        return plain_quant(&tokens[idx..end].join(" "));
    }
    String::new()
}

/// Removes task ids from any JSON value sent to the model.
fn strip_task_ids(v: Value) -> Value {
    match v {
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, val) in map {
                if k == "task_id" || k == "task_ids" || k.ends_with("_task_id") {
                    continue;
                }
                out.insert(k, strip_task_ids(val));
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.into_iter().map(strip_task_ids).collect()),
        other => other,
    }
}

pub(super) fn standalone_event_id(app: &Arc<App>) -> String {
    format!("live_event_{}", app.seq.fetch_add(1, Ordering::SeqCst))
}

fn is_projector_name(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    plinth_engines::vision::is_mmproj_file(name) || l.contains("projector") || l.contains("mmproj")
}

fn breakdown_json(total: u64, model: u64, projector: u64, engine: u64) -> Value {
    debug_assert_eq!(model.saturating_add(projector).saturating_add(engine), total);
    json!({ "model_bytes": model, "projector_bytes": projector, "engine_bytes": engine })
}

/// Splits the card total into model weights, projector and engine download. The three parts always
/// add up to the same total_bytes shown on the card and sent to the model.
pub(super) fn download_breakdown(app: &Arc<App>, plan: &Value) -> (u64, u64, u64, u64) {
    let kind = plan["kind"].as_str().unwrap_or("");
    let total = plan["total_bytes"].as_u64().unwrap_or(0);
    if kind == "live_model" {
        let mut projector = 0u64;
        for f in plan["files"].as_array().into_iter().flatten() {
            let name = f["name"].as_str().unwrap_or("");
            if is_projector_name(name) {
                projector = projector.saturating_add(f["size_bytes"].as_u64().unwrap_or(0));
            }
        }
        let projector = projector.min(total);
        return (total, total.saturating_sub(projector), projector, 0);
    }
    let plan_id = plan["plan_id"].as_str().unwrap_or("");
    let rec = app.plans.lock().unwrap().get(plan_id).cloned();
    let Some(rec) = rec else { return (total, total, 0, 0); };
    let downloads = rec.json["downloads"].as_array().cloned().unwrap_or_default();
    let mut fetched_files = 0u64;
    let mut projector = 0u64;
    for (i, (name, size, _)) in rec.files.iter().enumerate() {
        let reused = downloads.get(i).and_then(|d| d["reuse"].as_bool()).unwrap_or(false);
        if reused {
            continue;
        }
        fetched_files = fetched_files.saturating_add(*size);
        if is_projector_name(name) {
            projector = projector.saturating_add(*size);
        }
    }
    let needed = rec.json["engine_install"]["needed"].as_bool().unwrap_or(false);
    let engine_planned = rec.json["engine_install"]["size_mb"].as_u64().unwrap_or(0).saturating_mul(1_000_000);
    let engine = if needed {
        total.saturating_sub(fetched_files).min(total).max(if total < fetched_files { engine_planned.min(total) } else { 0 })
    } else {
        0
    };
    let files_total = total.saturating_sub(engine);
    let projector = projector.min(files_total);
    (total, files_total.saturating_sub(projector), projector, engine)
}

fn truncate_result(v: Value) -> String {
    let mut s = serde_json::to_string(&v).unwrap_or_else(|_| "{}".into());
    if s.chars().count() > MAX_TOOL_RESULT_CHARS {
        s = s.chars().take(MAX_TOOL_RESULT_CHARS).collect();
    }
    s
}

fn normalize_tool_result_content(content: Value) -> String {
    match content {
        Value::String(s) if !s.trim().is_empty() => s,
        other => truncate_result(strip_task_ids(other)),
    }
}

pub async fn send_tool_result(app: &Arc<App>, tool_call_id: &str, content: Value) {
    let content = normalize_tool_result_content(content);
    let session = app.live.session.lock().await;
    if let Some(s) = session.as_ref() {
        let _ = s.send(&json!({
            "type": "input.tool_result",
            "tool_call_id": tool_call_id,
            "content": content,
        }));
        super::expect_typing_reply(app);
        super::pump_typing_unit(app, s);
    }
}

/// The session that issued a tool call / confirmation card. `closed` is a fresh identity per
/// LiveSession, so even a context_full renewal with the same generation and conversation is a
/// different session: slow results from an ended call must never land in the replacement.
#[derive(Clone)]
pub(super) struct SessionTarget {
    generation: u64,
    conversation_id: String,
    closed: Arc<std::sync::atomic::AtomicBool>,
}

impl SessionTarget {
    async fn capture(app: &Arc<App>, generation: u64) -> Option<Self> {
        let session = app.live.session.lock().await;
        let s = session.as_ref().filter(|s| s.generation == generation && !s.closed.load(Ordering::SeqCst))?;
        Some(Self {
            generation,
            conversation_id: s.conversation_id.clone(),
            closed: s.closed.clone(),
        })
    }

    fn matches(&self, s: &live_engine::LiveSession) -> bool {
        s.generation == self.generation
            && s.conversation_id == self.conversation_id
            && !self.closed.load(Ordering::SeqCst)
            && Arc::ptr_eq(&s.closed, &self.closed)
    }

    /// True while the exact Live session that issued the call is still the active one.
    pub(super) async fn alive_in(&self, app: &Arc<App>) -> bool {
        let session = app.live.session.lock().await;
        session.as_ref().is_some_and(|s| self.matches(s))
    }
}

pub(super) async fn send_tool_result_checked(app: &Arc<App>, target: &SessionTarget, tool_call_id: &str, content: Value) {
    let content = normalize_tool_result_content(content);
    let session = app.live.session.lock().await;
    let Some(s) = session.as_ref().filter(|s| target.matches(s)) else { return; };
    let _ = s.send(&json!({
        "type": "input.tool_result",
        "tool_call_id": tool_call_id,
        "content": content,
    }));
    super::expect_typing_reply(app);
    super::pump_typing_unit(app, s);
}

pub(super) async fn send_result_to_session(app: &Arc<App>, target: Option<&SessionTarget>, tool_call_id: &str, content: Value) {
    if let Some(t) = target {
        send_tool_result_checked(app, t, tool_call_id, content).await;
    }
}

/// CUA tool results carry the fresh window observation in their JSON text and one screenshot frame
/// on the on-demand unit. The session-generation identity is rechecked.
pub(super) async fn send_tool_result_with_frame(app: &Arc<App>, target: Option<&SessionTarget>, tool_call_id: &str, content: Value, frame_b64: Option<&str>, force_unit: bool) {
    let content = normalize_tool_result_content(content);
    let session = app.live.session.lock().await;
    let Some(s) = session.as_ref().filter(|s| match target { Some(t) => t.matches(s), None => true }) else { return; };
    if s.send(&json!({
        "type": "input.tool_result",
        "tool_call_id": tool_call_id,
        "content": content,
    })).is_err() {
        return;
    }
    super::expect_typing_reply(app);
    if force_unit || app.live.typing.load(Ordering::SeqCst) {
        let _ = super::send_silent_unit(s, frame_b64);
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
        super::expect_typing_reply(app);
        super::pump_typing_unit(app, s);
    }
}

pub(super) async fn send_standalone_event_checked(app: &Arc<App>, target: &SessionTarget, content: String, event_id: String) {
    let session = app.live.session.lock().await;
    let Some(s) = session.as_ref().filter(|s| target.matches(s)) else { return; };
    let _ = s.send(&json!({
        "type": "input.standalone_event",
        "content": content,
        "event_id": event_id,
    }));
    super::expect_typing_reply(app);
    super::pump_typing_unit(app, s);
}

pub(super) async fn send_standalone_event_best_effort(app: &Arc<App>, target: Option<&SessionTarget>, content: String, event_id: String) {
    if let Some(t) = target {
        send_standalone_event_checked(app, t, content, event_id).await;
    } else {
        send_standalone_event(app, content, event_id).await;
    }
}

fn model_rows(root: &std::path::Path) -> Vec<Value> {
    library::list_with_warnings(root).0
}

pub(super) fn summarize_models(rows: &[Value], limit: usize) -> Value {
    let models: Vec<Value> = rows
        .iter()
        .take(limit)
        .map(|r| {
            let raw_name = r["name"].as_str().filter(|s| !s.trim().is_empty())
                .or_else(|| r["repo"].as_str())
                .unwrap_or("model");
            let model_say = say_name(raw_name);
            let mut files: Vec<Value> = Vec::new();
            for f in r["files"].as_array().into_iter().flatten().filter(|f| f["kind"].as_str().unwrap_or("model") == "model").take(8) {
                let fname = f["name"].as_str().unwrap_or("");
                let q = f["quant"].as_str().filter(|q| !q.trim().is_empty())
                    .map(plain_quant)
                    .unwrap_or_else(|| quant_from_file(fname));
                files.push(json!({
                    "name": fname,
                    "say": model_say,
                    "quant": q,
                    "size_gb": round_one(f["size_gb"].as_f64().unwrap_or(0.0)),
                    "id": f["id"],
                }));
            }
            let quant = files.iter().find_map(|f| f["quant"].as_str().filter(|q| !q.is_empty()).map(str::to_string))
                .unwrap_or_else(|| {
                    if let Some(fname) = files.first().and_then(|f| f["name"].as_str()) {
                        quant_from_file(fname)
                    } else {
                        quant_from_file(raw_name)
                    }
                });
            json!({
                "id": r["id"],
                "repo": r["repo"],
                "name": r["name"],
                "say": model_say,
                "quant": quant,
                "source": r["source"],
                "size_gb": r["size_gb"].as_f64().map(round_one),
                "files": files,
            })
        })
        .collect();
    json!({ "models": models, "count": rows.len() })
}

pub(super) fn summarize_search_cards(cards: &[Value]) -> Vec<Value> {
    cards
        .iter()
        .take(6)
        .map(|c| {
            let raw_name = c["name"].as_str().filter(|s| !s.trim().is_empty())
                .or_else(|| c["repo"].as_str())
                .unwrap_or("model");
            let model_say = say_name(raw_name);
            let mut files: Vec<Value> = Vec::new();
            for f in c["files"].as_array().into_iter().flatten().filter(|f| f["native_engine"].is_null()).take(8) {
                let fname = f["name"].as_str().unwrap_or("");
                let q = f["quant"].as_str().filter(|q| !q.trim().is_empty())
                    .map(plain_quant)
                    .unwrap_or_else(|| quant_from_file(fname));
                files.push(json!({
                    "name": fname,
                    "say": model_say,
                    "quant": q,
                    "size_gb": round_one(f["size_gb"].as_f64().unwrap_or(0.0)),
                    "recommended": f["recommended"],
                }));
            }
            let rec = files.iter().find(|f| f["recommended"] == true).or_else(|| files.first());
            let quant = rec.and_then(|f| f["quant"].as_str()).unwrap_or("").to_string();
            let size_gb = c["size_gb"].as_f64().map(round_one)
                .or_else(|| rec.and_then(|f| f["size_gb"].as_f64()));
            json!({
                "repo": c["repo"],
                "name": c["name"],
                "say": model_say,
                "quant": quant,
                "params_b": c["params_b"],
                "size_gb": size_gb,
                "files": files,
            })
        })
        .collect()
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
            let results = summarize_search_cards(&cards);
            Ok(json!({ "query": query, "results": results }))
        }
        ToolCall::ListEngines => {
            let root = app.library_root().await;
            let facts = hw::engine_facts(&*app.hardware().await);
            let a = app.clone();
            let cards = tokio::task::spawn_blocking(move || engine::engine_list_json(&a, &root, &facts)).await.map_err(|e| e.to_string())?;
            let inst = app.instance.lock().unwrap().clone();
            let inst_running = matches!(inst.state, "starting" | "running" | "stopping");
            let engine_say = |id: &str, label: &str| -> String {
                match id {
                    "llama_cpp" => "llama c p p".to_string(),
                    "plinth_live" => "Plinth Live".to_string(),
                    "strata" => "Strata".to_string(),
                    "polystrata" => "PolyStrata".to_string(),
                    "basalt" => "Basalt".to_string(),
                    "basalt_ada" => "Basalt Ada".to_string(),
                    "ninfer" => "N Infer".to_string(),
                    "kvmem" => "K V Mem".to_string(),
                    _ => say_name(label).replace('.', " "),
                }
            };
            let mut list: Vec<Value> = cards
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|c| {
                            let id = c["id"].as_str().unwrap_or("");
                            let running = inst_running && inst.engine == id;
                            json!({
                                "say": engine_say(id, c["name"].as_str().unwrap_or(id)),
                                "installed": c["installed"],
                                "running": running,
                                "model": if running { say_name(&inst.file) } else { String::new() },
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
                "say": "Plinth Live",
                "installed": super::component_installed(app),
                "running": live_running,
                "model": if live_running { say_name(&live_model) } else { String::new() },
            }));
            Ok(json!({
                "engines": list,
                "running_instance": if inst_running { json!({
                    "state": inst.state,
                    "say": say_name(if inst.name.is_empty() { &inst.file } else { &inst.name }),
                    "model": say_name(&inst.file),
                    "engine": engine_say(&inst.engine, &inst.engine),
                    "port": inst.port,
                }) } else { Value::Null },
                "pilot_running": live_running,
            }))
        }
        _ => Err("not a read-only tool".into()),
    }
}

/// Takes the Pilot offline before a confirmed deploy. Kept as a small shared helper for the
/// legacy offline-Pilot click and the current deploy confirmation.
async fn stop_pilot_on_screen_confirm(app: &Arc<App>, handle: &AppHandle, offline_pilot: bool) -> bool {
    if offline_pilot {
        let stopped = super::stop_owned_inner(app, handle).await;
        emit_live(handle, json!({ "type": "live.pilot.stopped", "stopped": stopped }));
        stopped
    } else {
        false
    }
}

/// The video memory (MiB) the Pilot gives back when it stops for a deploy: the hybrid stack holds its tower budget, the tower
/// reserve and the PolyStrata share on GPU0. The free figure read while it runs does not count this, so the deploy estimate adds it.
pub async fn pilot_release_mib(app: &Arc<App>) -> u64 {
    let mut e = app.live.engine.lock().await;
    let Some(eng) = e.as_mut() else { return 0 };
    if !eng.alive() {
        return 0;
    }
    match eng.params["max_vram_mib"].as_u64() {
        Some(max) if eng.kind == "hybrid" || eng.params.get("hybrid_budget").is_some() => {
            let tower = eng.params.get("hybrid_budget").and_then(|b| b["tower_reserve_mib"].as_u64())
                .unwrap_or(super::hybrid::TOWER_RESERVE_MIB as u64);
            max + tower + super::hybrid::POLY_EXTRA_MIB as u64
        }
        _ => 0,
    }
}

/// Counts video memory that is about to be released as free on the first card (never beyond the card's total).
pub(super) fn add_released_vram(facts: &mut plinth_engines::HardwareFacts, released_mib: u64) {
    if released_mib == 0 {
        return;
    }
    if let Some(g) = facts.gpus.first_mut() {
        if let Some(free) = g.vram_free_mib.as_mut() {
            *free = (*free + released_mib).min(g.vram_total_mib.max(*free));
        }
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
    pub session: Option<SessionTarget>,
    /// In memory only: the search service snapshot for a web_search card, so a provider or key change after the
    /// confirmation refuses the call. Never serialized into the card, events or the conversation record.
    pub search: Option<crate::real::chats::search::Config>,
}

fn active_instance(inst: &Instance) -> bool {
    matches!(inst.state, "starting" | "running" | "stopping")
}

/// Identity carried by a card (public fields only; the internal run id stays out of the UI card).
fn public_instance_identity(inst: &Instance) -> Value {
    json!({
        "name": inst.name,
        "file": inst.file,
        "repo": inst.repo,
        "engine": inst.engine,
        "port": inst.port,
        "pid": inst.pid,
        "started_ms": inst.started_ms,
    })
}

/// Full server-side identity stored in the pending payload for click-time revalidation.
fn instance_identity(inst: &Instance) -> Value {
    let mut v = public_instance_identity(inst);
    if let Some(m) = v.as_object_mut() {
        m.insert("instance_id".into(), json!(inst.instance_id));
    }
    v
}

fn instance_identity_matches(inst: &Instance, expected: &Value) -> bool {
    if !active_instance(inst) {
        return false;
    }
    let expected_id = expected["instance_id"].as_str().unwrap_or("");
    if !expected_id.is_empty() && inst.instance_id != expected_id {
        return false;
    }
    expected["name"].as_str().unwrap_or("") == inst.name
        && expected["file"].as_str().unwrap_or("") == inst.file
        && expected["repo"].as_str().unwrap_or("") == inst.repo
        && expected["engine"].as_str().unwrap_or("") == inst.engine
        && expected["port"].as_u64().unwrap_or(0) == inst.port as u64
        && expected["pid"].as_u64().unwrap_or(0) == inst.pid as u64
        && expected["started_ms"].as_u64().unwrap_or(0) == inst.started_ms
}

fn current_instance_matches(app: &Arc<App>, expected: &Value) -> bool {
    let inst = app.instance.lock().unwrap().clone();
    instance_identity_matches(&inst, expected)
}

/// For a deploy card, `expected == null` means no resident model was running when the card was shown.
fn current_resident_matches(app: &Arc<App>, expected: &Value) -> bool {
    let inst = app.instance.lock().unwrap().clone();
    if expected.is_null() {
        !active_instance(&inst)
    } else {
        instance_identity_matches(&inst, expected)
    }
}

async fn pilot_identity_now(app: &Arc<App>) -> Value {
    let (running, session_generation) = {
        let session = app.live.session.lock().await;
        match session.as_ref() {
            Some(s) if !s.closed.load(Ordering::SeqCst) => (true, Some(s.generation)),
            _ => (false, None),
        }
    };
    json!({
        "running": running,
        "live_generation": app.live.gen.load(Ordering::SeqCst),
        "session_generation": session_generation,
    })
}

fn pilot_identity_matches(expected: &Value, current: &Value) -> bool {
    if expected.is_object() {
        expected.get("running") == current.get("running")
            && expected.get("live_generation") == current.get("live_generation")
            && expected.get("session_generation") == current.get("session_generation")
    } else {
        current["running"] == true
    }
}

/// Recheck at click time that the card still describes the live state it promises to stop.
async fn pending_identity_error(app: &Arc<App>, pending: &PendingConfirm) -> Option<&'static str> {
    match pending.kind.as_str() {
        "stop_engine" => {
            if pending.payload["target"] == "pilot" {
                let current = pilot_identity_now(app).await;
                let expected = pending.payload.get("pilot_identity").cloned().unwrap_or(Value::Null);
                if !pilot_identity_matches(&expected, &current) {
                    return Some("instance_changed");
                }
            } else {
                let expected = &pending.payload["instance_identity"];
                if !expected.is_object() || !current_instance_matches(app, expected) {
                    return Some("instance_changed");
                }
            }
            None
        }
        "deploy" => {
            if let Some(expected) = pending.payload.get("pilot_identity") {
                let current = pilot_identity_now(app).await;
                if !pilot_identity_matches(expected, &current) {
                    return Some("instance_changed");
                }
            }
            if let Some(expected) = pending.payload.get("running_instance_identity") {
                if !current_resident_matches(app, expected) {
                    return Some("instance_changed");
                }
            }
            None
        }
        _ => None,
    }
}

#[derive(Clone)]
pub struct DownloadRec {
    pub task_id: String,
    pub key: String,
    pub status: String, // running | done | failed | cancelled
    pub repo: String,
    pub file: String,
    pub model_dir: Option<PathBuf>,
    pub started_ms: u64,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub error: Option<String>,
    pub updated_ms: u64,
}

fn run_download_snapshot(app: &Arc<App>, task: &str) -> Option<Value> {
    let run = app.runs.lock().unwrap_or_else(|p| p.into_inner()).get(task).cloned()?;
    let steps = run.steps.lock().unwrap_or_else(|p| p.into_inner());
    steps.get("download").cloned()
}

fn coded_detail_text(v: &Value, depth: usize) -> Option<String> {
    if depth > 4 {
        return None;
    }
    match v {
        Value::String(t) => {
            let t = t.trim();
            (!t.is_empty()).then(|| t.chars().take(400).collect())
        }
        Value::Object(m) => {
            for key in ["detail", "message", "error", "reason"] {
                if let Some(found) = m.get(key).and_then(|x| coded_detail_text(x, depth + 1)) {
                    return Some(found);
                }
            }
            None
        }
        Value::Array(a) => a.iter().find_map(|x| coded_detail_text(x, depth + 1)),
        _ => None,
    }
}

/// Marks a Live-tracked prepare download finished, persists its progress/failure reason and tells
/// the page and the model. Runs even when the Live session has already ended.
pub(super) async fn finish_download_record(
    app: &Arc<App>, handle: &AppHandle, key: &str, say: &str, task: &str, card_id: &str, ctl: Option<&Arc<TaskCtl>>,
    conversation_id: Option<&str>, session: Option<&SessionTarget>,
) -> String {
    let cancelled = ctl.is_some_and(|c| c.cancelled.load(Ordering::SeqCst));
    let guard_hit = ctl.is_some_and(|c| c.guard_hit.load(Ordering::SeqCst));
    let rec = app.live.downloads.lock().unwrap_or_else(|p| p.into_inner()).get(key).map(|r| (r.repo.clone(), r.file.clone()));
    let root = app.library_root().await;
    let present = rec.as_ref().is_some_and(|(repo, file)| {
        let rows = model_rows(&root);
        rows.iter().any(|r| r["repo"].as_str().is_some_and(|x| x.eq_ignore_ascii_case(repo)) && r["files"].as_array().is_some_and(|a| a.iter().any(|f| f["name"].as_str().is_some_and(|n| n == file || n.ends_with(file.as_str())))))
    });
    let snap = run_download_snapshot(app, task);
    let snap_error = snap.as_ref().and_then(|v| {
        if v["state"].as_str() == Some("error") {
            coded_detail_text(&v["error"], 0).or_else(|| coded_detail_text(&v["message"], 0))
        } else {
            None
        }
    });
    let (status, reason): (&str, Option<String>) = if present {
        ("done", None)
    } else if guard_hit {
        ("cancelled", Some("download stopped by the library size limit".into()))
    } else if cancelled {
        ("cancelled", Some("download was cancelled".into()))
    } else {
        ("failed", Some(snap_error.unwrap_or_else(|| "download connection stopped or the app exited before the model files were complete".into())))
    };
    if let Some(r) = app.live.downloads.lock().unwrap_or_else(|p| p.into_inner()).get_mut(key) {
        r.status = status.to_string();
        r.updated_ms = now_ms();
        if let Some(s) = &snap {
            if let Some(t) = s["bytes_total"].as_u64().filter(|t| *t > 0) {
                r.bytes_total = t;
            }
            if let Some(d) = s["bytes_done"].as_u64() {
                r.bytes_done = d;
            }
        }
        if status == "done" {
            r.bytes_done = r.bytes_total;
            r.error = None;
        } else {
            r.error = reason.clone();
        }
    }
    if status == "failed" {
        app.log(handle, "error", "live", format!("Live download failed for {say}: {}", reason.as_deref().unwrap_or("unknown reason")));
    } else if status == "cancelled" {
        app.log(handle, "warn", "live", format!("Live download cancelled for {say}: {}", reason.as_deref().unwrap_or("cancelled")));
    }
    let msg = match status {
        "done" => format!("下载完成：{say} 已经下载好了，可以使用了。"),
        "cancelled" => format!("下载已取消：{say}。原因：{}。", reason.as_deref().unwrap_or("已取消")),
        _ => format!("下载失败：{say}。原因：{}。", reason.as_deref().unwrap_or("下载中断")),
    };
    emit_live(handle, json!({
        "type": "live.tool.status",
        "id": card_id,
        "status": status,
        "task_id": task,
        "tool": "download_model",
        "model": say,
        "error": reason,
    }));
    if let Some(cid) = conversation_id {
        super::conversation::append_coded(app, cid, "tool", &msg, Some("download_model"), Some(status), &format!("download_{status}"), json!({ "name": say, "reason": reason }));
    }
    send_standalone_event_best_effort(app, session, msg, standalone_event_id(app)).await;
    status.to_string()
}

fn live_error(c: &str, detail: &str) -> String {
    coded_err(c, detail)
}

pub(super) fn register_pending_ex(app: &Arc<App>, handle: &AppHandle, pending: PendingConfirm) -> Result<(String, bool), Vec<String>> {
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
        return Ok((id, false));
    }
    // A newer card of the same kind replaces the older one (its pending tool calls are answered as replaced).
    let older: Vec<String> = st.pending.values().filter(|p| p.kind == pending.kind && p.generation == pending.generation).map(|p| p.id.clone()).collect();
    let mut replaced: Vec<PendingConfirm> = Vec::new();
    for old in older {
        if let Some(p) = st.pending.remove(&old) {
            replaced.push(p);
        }
    }
    let id = pending.id.clone();
    let tool_call_ids = pending.tool_call_ids.clone();
    let mut card = pending.card.clone();
    card["tool_call_ids"] = json!(tool_call_ids);
    let mut stored = pending;
    stored.card = card.clone();
    st.pending.insert(id.clone(), stored);
    drop(st);
    for p in replaced {
        emit_live(handle, json!({ "type": "live.confirm.resolved", "id": p.id, "status": "expired", "reason": "replaced" }));
        if p.tool_call_ids.is_empty() {
            continue;
        }
        let app2 = app.clone();
        tokio::spawn(async move {
            send_standalone_event(&app2, "之前的确认请求已被新的请求取代（replaced_by_newer_card），没有执行。请只按新的确认卡询问用户。".to_string(), standalone_event_id(&app2)).await;
        });
    }
    app.live.voice.card_shown(&id);
    emit_live(handle, json!({ "type": "live.confirm.request", "card": card }));
    Ok((id, true))
}

pub(super) fn register_pending(app: &Arc<App>, handle: &AppHandle, pending: PendingConfirm) -> Result<String, Vec<String>> {
    register_pending_ex(app, handle, pending).map(|(id, _)| id)
}

pub fn expire_confirmations(app: &Arc<App>, handle: &AppHandle, reason: &str) -> Vec<(String, Vec<String>)> {
    let mut st = app.live.confirms.lock().unwrap_or_else(|p| p.into_inner());
    st.generation = st.generation.wrapping_add(1);
    let old: Vec<PendingConfirm> = st.pending.drain().map(|(_, v)| v).collect();
    let mut out = Vec::new();
    for p in old {
        if let Some(cid) = p.payload["conversation_id"].as_str() {
            super::conversation::resolve_confirm(app, cid, &p.id, "expired");
        }
        emit_live(handle, json!({ "type": "live.confirm.resolved", "id": p.id, "status": "expired", "reason": reason }));
        out.push((p.id, p.tool_call_ids));
    }
    out
}

pub fn confirm_generation(app: &Arc<App>) -> u64 {
    app.live.confirms.lock().unwrap_or_else(|p| p.into_inner()).generation
}

/// Download key for the "already running / already downloaded" check. Only the Live model's
/// own name or repository maps to the Live key; another MiniCPM-o version must not reuse it.
pub(super) fn download_key_hint(model_name: &str, quantization: Option<&str>) -> String {
    let lower = model_name.trim().to_ascii_lowercase();
    let repo_lower = live_engine::MODEL_REPO.to_ascii_lowercase();
    let normalized: String = lower.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    let live_name = lower == repo_lower
        || (!lower.contains('/') && !lower.contains('\\') && matches!(normalized.as_str(), "minicpmo" | "minicpmo55" | "minicpmo55gguf"));
    if live_name {
        "live:openbmb/minicpm-o-5_5-gguf".to_string()
    } else {
        format!("{}|{}", lower, quantization.unwrap_or("").trim().to_ascii_lowercase())
    }
}

const LIVE_DOWNLOAD_KEY: &str = "live:openbmb/minicpm-o-5_5-gguf";

/// Quantization labels cross speech and tool results as `Q3 K M` while file metadata spells
/// `Q3_K_M`; compare only ASCII letters/digits so both mean `q3km`.
pub(super) fn normalize_quant_label(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_lowercase()).collect()
}

/// Chooses the requested file, or the recommended file only when no version was requested.
/// An explicit quantization that cannot be matched is an error, never a silent fallback to
/// another quantization.
pub(super) fn pick_model_file(repo: &str, files: &[Value], quantization: Option<&str>) -> Result<(String, Option<String>), String> {
    let pick = |f: &Value| -> Option<(String, Option<String>)> {
        let name = f["name"].as_str().filter(|n| !n.is_empty())?.to_string();
        Some((name, f["quant"].as_str().map(str::to_string)))
    };
    match quantization.map(str::trim).filter(|q| !q.is_empty()) {
        Some(q) => {
            let want = normalize_quant_label(q);
            if want.is_empty() {
                return Err(format!("{repo} was asked for an invalid quantization {q:?}"));
            }
            files
                .iter()
                .find(|f| {
                    match f["quant"].as_str().map(str::trim).filter(|q| !q.is_empty()) {
                        Some(quant) => normalize_quant_label(quant) == want,
                        None => {
                            let name = f["name"].as_str().unwrap_or("");
                            let tokens: Vec<String> = name
                                .split(|c: char| !c.is_ascii_alphanumeric())
                                .filter(|t| !t.is_empty())
                                .map(|t| t.to_ascii_lowercase())
                                .collect();
                            // Only a token-boundary match counts: F16 must not match BF16.
                            (0..tokens.len()).any(|i| {
                                let mut acc = String::new();
                                for token in &tokens[i..] {
                                    acc.push_str(token);
                                    if acc == want {
                                        return true;
                                    }
                                    if acc.len() >= want.len() {
                                        break;
                                    }
                                }
                                false
                            })
                        }
                    }
                })
                .and_then(pick)
                .ok_or_else(|| format!("{repo} has no {q} version; refusing to download a different quantization"))
        }
        None => files
            .iter()
            .find(|f| f["recommended"] == true)
            .or_else(|| files.first())
            .and_then(pick)
            .ok_or_else(|| format!("{repo} has no downloadable file")),
    }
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
        if let Some(q) = quantization.as_deref().map(str::trim).filter(|q| !q.is_empty()) {
            if normalize_quant_label(q) != normalize_quant_label("Q4_K_M") {
                return Err(live_error("live_model_not_found", &format!("{} here offers Q4_K_M, not {q}; refusing to download a different quantization", live_engine::MODEL_REPO)));
            }
        }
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
    let (chosen_file, chosen_quant, source) = if let Some(card) = card {
        let files = card["files"].as_array().cloned().unwrap_or_default();
        let (file, quant) = pick_model_file(&repo, &files, quantization.as_deref()).map_err(|e| live_error("live_model_not_found", &e))?;
        (Some(file), quant, card["source"].as_str().map(str::to_string))
    } else {
        (None, None, None)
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
        "quantization": chosen_quant.or_else(|| quantization.map(str::to_string)),
        "target_path": plan["confirm"]["target_path"],
        "free_bytes": plan["confirm"]["free_bytes"],
        "already_present": bytes == 0 && plan["reuse_gb"].as_f64().unwrap_or(0.0) > 0.0,
    }))
}

pub async fn handle_tool_call(app: Arc<App>, handle: AppHandle, gen: u64, call_id: String, name: String, arguments: Option<Value>) {
    // A spoken yes or no to the newest confirmation card (live/vconfirm.rs).
    if name == super::vconfirm::TOOL_NAME {
        return super::vconfirm::handle_tool(app, handle, call_id, arguments).await;
    }
    // The agent bridge's own tools (agent_task, agent_status, agent_stop) live in live/agent.
    if super::agent::tool::is_agent_tool(&name) {
        return super::agent::tool::handle_tool(app, handle, gen, call_id, name, arguments).await;
    }
    let tool_confirm_gen = confirm_generation(&app);
    let (conversation_id, session_target) = {
        let sess = app.live.session.lock().await;
        match sess.as_ref().filter(|s| s.generation == gen && !s.closed.load(Ordering::SeqCst)) {
            Some(s) => (
                Some(s.conversation_id.clone()),
                Some(SessionTarget {
                    generation: gen,
                    conversation_id: s.conversation_id.clone(),
                    closed: s.closed.clone(),
                }),
            ),
            None => (None, None),
        }
    };
    let emit_result = |payload: Value| {
        let p = payload.clone();
        emit_live(&handle, p);
    };
    let parsed = match parse_arguments(&name, arguments.as_ref()) {
        Ok(c) => c,
        Err(e) => {
            let result = json!({ "status": "error", "error": { "code": "invalid_arguments", "detail": e } });
            if let Some(cid) = &conversation_id {
                super::conversation::append_entry(&app, cid, "tool", &format!("invalid arguments: {e}"), Some(&name), Some("error"));
            }
            send_result_to_session(&app, session_target.as_ref(), &call_id, result.clone()).await;
            emit_result(json!({ "type": "live.tool.result", "tool_call_id": call_id, "name": name, "ok": false, "summary": result }));
            return;
        }
    };
    if matches!(parsed, ToolCall::CuaObserve | ToolCall::CuaClick { .. } | ToolCall::CuaType { .. }) {
        super::cua::bridge::handle_tool(app.clone(), handle.clone(), call_id.clone(), &parsed, conversation_id.as_deref(), session_target.as_ref()).await;
        return;
    }
    match parsed {
        ToolCall::GetHardware | ToolCall::ListLocalModels | ToolCall::SearchModels { .. } | ToolCall::ListEngines => {
            match execute_read(&app, &parsed).await {
                Ok(result) => {
                    if let Some(cid) = &conversation_id {
                        // Keep enough of the JSON result for the conversation record to rebuild its readable list and raw view; the recap still trims it.
                        let text: String = serde_json::to_string(&result).unwrap_or_default().chars().take(64_000).collect();
                        super::conversation::append_entry(&app, cid, "tool", &text, Some(&name), Some("ok"));
                    }
                    send_result_to_session(&app, session_target.as_ref(), &call_id, result.clone()).await;
                    emit_result(json!({ "type": "live.tool.result", "tool_call_id": call_id, "name": name, "ok": true, "summary": result }));
                }
                Err(e) => {
                    if let Some(cid) = &conversation_id {
                        super::conversation::append_entry(&app, cid, "tool", &e.chars().take(1000).collect::<String>(), Some(&name), Some("error"));
                    }
                    let result = json!({ "status": "error", "detail": e });
                    send_result_to_session(&app, session_target.as_ref(), &call_id, result.clone()).await;
                    emit_result(json!({ "type": "live.tool.result", "tool_call_id": call_id, "name": name, "ok": false, "summary": result }));
                }
            }
        }
        ToolCall::WebSearch { query } => {
            super::websearch::handle_tool_call(&app, &handle, &call_id, &query, conversation_id.as_deref(), session_target.as_ref(), tool_confirm_gen).await;
            return;
        }
        ToolCall::DownloadModel { name: model_name, quantization } => {
            // An identical download already running is reused instead of creating another task.
            let mut key_hint = download_key_hint(&model_name, quantization.as_deref());
            let existing = {
                let guard = app.live.downloads.lock().unwrap();
                guard.get(&key_hint).map(|r| (r.task_id.clone(), r.status.clone(), r.repo.clone(), r.file.clone(), r.model_dir.clone()))
            };
            if let Some(rec) = existing {
                if rec.1 == "running" {
                    let result = json!({ "status": "already_running", "task_id": rec.0, "model": say_name(&model_name), "say": say_name(&model_name), "message": "这个模型已经在下载中，不需要再次确认。" });
                    send_result_to_session(&app, session_target.as_ref(), &call_id, result.clone()).await;
                    emit_result(json!({ "type": "live.tool.result", "tool_call_id": call_id, "name": name, "ok": true, "summary": result }));
                    return;
                }
                if rec.1 == "done" {
                    let result = json!({ "status": "already_downloaded", "task_id": rec.0, "model": say_name(&model_name), "say": say_name(&model_name), "message": "这个模型已经下载好了，不需要再次下载。" });
                    send_result_to_session(&app, session_target.as_ref(), &call_id, result.clone()).await;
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
                let result = json!({ "status": "already_running", "task_id": task_id, "model": say_name(&model_name), "say": say_name(&model_name), "message": "这个模型已经在下载中，不需要再次确认。" });
                send_result_to_session(&app, session_target.as_ref(), &call_id, result.clone()).await;
                emit_result(json!({ "type": "live.tool.result", "tool_call_id": call_id, "name": name, "ok": true, "summary": result }));
                return;
            }
            match plan_download_target(&app, &handle, &model_name, quantization.as_deref()).await {
                Err(e) => {
                    // plan_download_target returns a coded JSON error string; pass it through as the tool result.
                    let result: Value = serde_json::from_str(&e).unwrap_or_else(|_| json!({ "status": "error", "detail": e }));
                    send_result_to_session(&app, session_target.as_ref(), &call_id, result.clone()).await;
                    emit_result(json!({ "type": "live.tool.result", "tool_call_id": call_id, "name": name, "ok": false, "summary": result }));
                }
                Ok(plan) => {
                    let resolved_key = if plan["kind"] == "live_model" { LIVE_DOWNLOAD_KEY.to_string() } else { key_hint.clone() };
                    if resolved_key != key_hint {
                        let existing_resolved = {
                            let guard = app.live.downloads.lock().unwrap();
                            guard.get(&resolved_key).cloned()
                        };
                        if let Some(rec) = existing_resolved {
                            if rec.status == "running" {
                                let result = json!({ "status": "already_running", "task_id": rec.task_id, "model": say_name(&model_name), "say": say_name(&model_name), "message": "这个模型已经在下载中，不需要再次确认。" });
                                send_result_to_session(&app, session_target.as_ref(), &call_id, result.clone()).await;
                                emit_result(json!({ "type": "live.tool.result", "tool_call_id": call_id, "name": name, "ok": true, "summary": result }));
                                return;
                            }
                            if rec.status == "done" {
                                let result = json!({ "status": "already_downloaded", "task_id": rec.task_id, "model": say_name(&model_name), "say": say_name(&model_name), "message": "这个模型已经下载好了，不需要再次下载。" });
                                send_result_to_session(&app, session_target.as_ref(), &call_id, result.clone()).await;
                                emit_result(json!({ "type": "live.tool.result", "tool_call_id": call_id, "name": name, "ok": true, "summary": result }));
                                return;
                            }
                        }
                        key_hint = resolved_key;
                    }
                    let say = say_name(plan["display_name"].as_str().filter(|s| !s.trim().is_empty()).or_else(|| plan["repo"].as_str()).unwrap_or(&model_name));
                    if plan["already_present"] == true {
                        let result = json!({ "status": "already_downloaded", "model": say, "say": say, "message": "这个模型已经下载好了，不需要再次下载。" });
                        send_result_to_session(&app, session_target.as_ref(), &call_id, result.clone()).await;
                        emit_result(json!({ "type": "live.tool.result", "tool_call_id": call_id, "name": name, "ok": true, "summary": result }));
                        return;
                    }
                    let (total, model_bytes, projector_bytes, engine_bytes) = download_breakdown(&app, &plan);
                    let breakdown = breakdown_json(total, model_bytes, projector_bytes, engine_bytes);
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
                            "say": say,
                            "repo": plan["repo"],
                            "revision": plan["revision"],
                            "file": plan["file"],
                            "quantization": plan["quantization"],
                            "bytes": total,
                            "source": plan["source"],
                            "live_model": plan["kind"] == "live_model",
                        },
                        "bytes": total,
                        "breakdown": breakdown,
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
                            "say": say,
                            "total_bytes": total,
                            "breakdown": breakdown,
                            "plan": plan,
                            "conversation_id": conversation_id,
                        }),
                        session: session_target.clone(),
                        search: None,
                    };
                    if let Some(cid) = &conversation_id {
                        super::conversation::append_confirm_coded(&app, cid, &card_id, &format!("确认下载 {}，约 {:.1} GB", say, total as f64 / 1_000_000_000.0), "download_model", "confirm_download", json!({ "name": say, "gb": round_one(total as f64 / 1_000_000_000.0) }));
                    }
                    if let Err(ids) = register_pending(&app, &handle, pending) {
                        for id in ids {
                            send_result_to_session(&app, session_target.as_ref(), &id, json!({"status":"cancelled","reason":"user_barged_in"})).await;
                        }
                        return;
                    }
                    // Tell the model the exact total and that only the on-screen button starts it.
                    let initial = json!({
                        "status": "awaiting_confirmation",
                        "requires_click": true,
                        "tool": "download_model",
                        "model": say,
                        "say": say,
                        "total_bytes": total,
                        "total_gb": round_one(total as f64 / 1_000_000_000.0),
                        "breakdown": breakdown,
                        "message": format!("下载总大小约 {:.1} GB。请用一句话把模型名和总大小告诉用户并问可不可以；用户点击确认或说话同意（你调用 answer_confirm）后才会开始下载，现在还没有开始。", total as f64 / 1_000_000_000.0),
                    });
                    send_result_to_session(&app, session_target.as_ref(), &call_id, initial).await;
                    let _ = gen;
                    return;
                }
            }
        }
        ToolCall::DeployModel { model, quantization, context_length, preset } => {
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
                        say_name(r["name"].as_str().unwrap_or("")),
                        f["name"].as_str().unwrap_or(""),
                        say_name(f["name"].as_str().unwrap_or("")),
                    ));
                    if !hay.contains(&needle) {
                        continue;
                    }
                    if let Some(q) = qneedle.as_deref() {
                        let qplain = compact(&plain_quant(f["quant"].as_str().unwrap_or("")));
                        if !hay.contains(q) && !qplain.contains(q) {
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
                    let raw = r["name"].as_str().or_else(|| r["repo"].as_str())?;
                    Some(json!({ "say": say_name(raw), "quant": plain_quant(r["quant"].as_str().unwrap_or("")) }))
                }).filter(|v| v["say"].as_str().is_some_and(|x| !x.is_empty())).take(12).collect();
                let result = json!({ "status": "error", "code": "model_not_found", "detail": format!("没有找到匹配的本地模型 {model}；请从可用列表选择一个"), "available": available });
                if let Some(cid) = &conversation_id {
                    super::conversation::append_coded(&app, cid, "tool", &format!("没有找到匹配的本地模型：{model}"), Some("deploy_model"), Some("error"), "model_not_found", json!({ "model": model }));
                }
                send_result_to_session(&app, session_target.as_ref(), &call_id, result.clone()).await;
                emit_result(json!({ "type": "live.tool.result", "tool_call_id": call_id, "name": name, "ok": false, "summary": result }));
                return;
            };
            let path = PathBuf::from(row["path"].as_str().unwrap_or_default()).join(file["name"].as_str().unwrap_or_default());
            let repo = row["repo"].as_str().unwrap_or_default().to_string();
            let file_name = file["name"].as_str().unwrap_or_default().to_string();
            let library_id = file["id"].as_str().map(str::to_string);
            let revision = row["revision"].as_str().map(str::to_string);
            let say = say_name(row["name"].as_str().filter(|s| !s.trim().is_empty()).unwrap_or(&repo));
            let quant = plain_quant(file["quant"].as_str().filter(|s| !s.trim().is_empty()).unwrap_or(""));
            let quant = if quant.is_empty() { plain_quant(&quant_from_file(&file_name)) } else { quant };
            let preset_req = preset.as_deref().unwrap_or("balanced").to_string();
            let (preset_id, start_preset, fallback_ctx) = match preset_req.as_str() {
                "long_context" => (PresetId::LongContext, "long_context", 32768u32),
                "speed" => (PresetId::LowVram, "low_vram", 2048u32),
                _ => (PresetId::Balanced, "balanced", 4096u32),
            };
            let opts = LaunchOptions { context: context_length, ..Default::default() };
            let mut facts = hw::engine_facts(&*app.hardware().await);
            // the Pilot stops before the model starts: what it holds counts as free (the hybrid engine lives on GPU0 only)
            let released_mib = pilot_release_mib(&app).await;
            add_released_vram(&mut facts, released_mib);
            let a_fit = app.clone();
            let r_fit = root.clone();
            let p_fit = path.clone();
            let preset_req_fit = preset_req.clone();
            let fit_report = tokio::task::spawn_blocking(move || -> Result<(Value, Value), String> {
                let model_files = qeng::model_files(&p_fit).map_err(|u| u.plain())?;
                let adapter = super::super::engine::adapter(&a_fit, &r_fit);
                let report = fit::check(&adapter, &model_files, &opts, preset_id, &facts);
                let ctx = report.context.or(context_length).unwrap_or(fallback_ctx);
                let params = json!({
                    "context_length": ctx,
                    "preset": preset_req_fit,
                    "offload": report.offload,
                    "need_vram_bytes": report.need_vram_bytes,
                    "need_ram_bytes": report.need_ram_bytes,
                    "estimated": report.estimated,
                });
                let fit_json = json!({
                    "fits": report.fits,
                    "code": report.code,
                    "message": report.message,
                    "need_vram_bytes": report.need_vram_bytes,
                    "free_vram_bytes": report.free_vram_bytes,
                    "need_ram_bytes": report.need_ram_bytes,
                    "free_ram_bytes": report.free_ram_bytes,
                    "offload": report.offload,
                    "estimated": report.estimated,
                    "pilot_release_mib": released_mib,
                });
                Ok((params, fit_json))
            })
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
            let (params, fit_json) = match fit_report {
                Ok(v) => v,
                Err(e) => {
                    if let Some(cid) = &conversation_id {
                        super::conversation::append_coded(&app, cid, "tool", &format!("部署规划失败：{e}"), Some("deploy_model"), Some("error"), "deploy_plan_failed", json!({ "detail": e }));
                    }
                    let result = json!({ "status": "error", "code": "deploy_plan_failed", "detail": e });
                    send_result_to_session(&app, session_target.as_ref(), &call_id, result.clone()).await;
                    emit_result(json!({ "type": "live.tool.result", "tool_call_id": call_id, "name": name, "ok": false, "summary": result }));
                    return;
                }
            };
            let context_len = params["context_length"].as_u64().unwrap_or(fallback_ctx as u64);
            let need_vram = fit_json["need_vram_bytes"].as_u64().unwrap_or(0) as f64 / (1024.0 * 1024.0 * 1024.0);
            let free_vram = fit_json["free_vram_bytes"].as_u64().map(|v| v as f64 / (1024.0 * 1024.0 * 1024.0));
            let fit_figures = match free_vram {
                Some(free) => format!("预计需要约 {:.1} GiB 显存，当前可用约 {:.1} GiB", need_vram, free),
                None => format!("预计需要约 {:.1} GiB 显存，当前可用显存尚不确定", need_vram),
            };
            let model_obj = json!({ "name": say, "file": file_name, "engine": "llama_cpp" });
            let resident = {
                let inst = app.instance.lock().unwrap().clone();
                active_instance(&inst).then_some(inst)
            };
            let resident_name = resident.as_ref().map(|i| if i.name.trim().is_empty() { i.file.clone() } else { i.name.clone() });
            let resident_card = resident.as_ref().map(public_instance_identity);
            let resident_identity = resident.as_ref().map(instance_identity).unwrap_or(Value::Null);
            let pilot_identity_value = pilot_identity_now(&app).await;
            // Calling deploy_model again replaces any earlier deploy confirmation card.
            let old_cards: Vec<PendingConfirm> = {
                let mut st = app.live.confirms.lock().unwrap_or_else(|p| p.into_inner());
                let keys: Vec<String> = st.pending.iter().filter(|(_, p)| p.kind == "deploy").map(|(k, _)| k.clone()).collect();
                keys.into_iter().filter_map(|k| st.pending.remove(&k)).collect()
            };
            for old in old_cards {
                if let Some(cid) = old.payload["conversation_id"].as_str() {
                    super::conversation::resolve_confirm(&app, cid, &old.id, "expired");
                }
                if !old.tool_call_ids.is_empty() {
                    send_standalone_event_best_effort(&app, session_target.as_ref(), "部署设置已更新，之前的确认卡已作废（superseded）；请只按新的设置告诉用户并询问，还没有启动。".to_string(), standalone_event_id(&app)).await;
                }
                emit_live(&handle, json!({ "type": "live.confirm.resolved", "id": old.id, "status": "expired", "reason": "replaced" }));
            }
            let card_id = format!("confirm-{}", {
                let mut st = app.live.confirms.lock().unwrap();
                st.next_id += 1;
                st.next_id
            });
            let card = {
                let mut card = json!({
                    "id": card_id,
                    "tool": "deploy_model",
                    "kind": "deploy",
                    "requires_click": true,
                    "model": model_obj,
                    "params": params,
                    "fit": fit_json,
                    "pilot_stops": true,
                });
                if let Some(rm) = &resident_card {
                    card["running_model"] = rm.clone();
                }
                card
            };
            let signature = format!("deploy_model|{repo}|{file_name}|{preset_req}|{context_len}");
            let pending = PendingConfirm {
                id: card_id.clone(),
                generation: tool_confirm_gen,
                kind: "deploy".into(),
                tool_call_ids: vec![call_id.clone()],
                signature,
                card,
                payload: json!({
                    "repo": repo, "file": file_name, "library_id": library_id,
                    "revision": revision, "say": say, "quant": quant,
                    "model": model_obj, "params": params, "fit": fit_json,
                    "start_preset": start_preset, "conversation_id": conversation_id,
                    "running_instance_identity": resident_identity,
                    "pilot_identity": pilot_identity_value,
                }),
                session: session_target.clone(),
                search: None,
            };
            if let Some(cid) = &conversation_id {
                super::conversation::append_confirm_coded(&app, cid, &card_id, &format!("确认部署 {}（预设 {}，上下文 {}）", say, preset_req, context_len), "deploy_model", "confirm_deploy", json!({ "name": say, "preset": preset_req, "ctx": context_len }));
            }
            if let Err(ids) = register_pending(&app, &handle, pending) {
                for id in ids {
                    send_result_to_session(&app, session_target.as_ref(), &id, json!({"status":"cancelled","reason":"user_barged_in"})).await;
                }
                return;
            }
            let result = json!({
                "status": "awaiting_confirmation",
                "requires_click": true,
                "tool": "deploy_model",
                "model": say,
                "params": params,
                "fit": fit_json,
                "pilot_stops": true,
                "running_model": resident_card,
                "message": format!(
                    "请把设置告诉用户：模型 {}，上下文长度 {}，预设 {}；{}。{}请用一句话告诉用户并问可不可以；用户点击 Deploy 或说话同意（你调用 answer_confirm）后才会停止 Pilot 并启动模型，现在还没有启动。",
                    say, context_len, preset_req, fit_figures,
                    resident_name.as_ref().map(|n| format!("点 Deploy 后还会先停止当前正在运行的模型 {n}，再启动新模型；")).unwrap_or_default(),
                ),
            });
            send_result_to_session(&app, session_target.as_ref(), &call_id, result).await;
            let _ = gen;
            return;
        }
        ToolCall::CuaObserve | ToolCall::CuaClick { .. } | ToolCall::CuaType { .. } => unreachable!("cua tools are dispatched before the built-in tool match"),
        ToolCall::StopEngine { model } => {
            let inst = app.instance.lock().unwrap().clone();
            let inst_active = active_instance(&inst);
            let pilot = pilot_running(&app).await;
            let pilot_identity_value = pilot_identity_now(&app).await;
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
                send_result_to_session(&app, session_target.as_ref(), &call_id, result.clone()).await;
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
                "instance": if target == "instance" { public_instance_identity(&inst) } else { Value::Null },
                "pilot_running": pilot,
                "can_offline_pilot": false,
            });
            let signature = format!("stop_engine|{target}");
            let pending = PendingConfirm {
                id: card_id.clone(),
                generation: tool_confirm_gen,
                kind: "stop_engine".into(),
                tool_call_ids: vec![call_id.clone()],
                signature,
                card,
                payload: json!({
                    "target": target, "model": model, "conversation_id": conversation_id,
                    "instance_identity": if target == "instance" { instance_identity(&inst) } else { Value::Null },
                    "pilot_identity": if target == "pilot" { pilot_identity_value } else { Value::Null },
                }),
                session: session_target.clone(),
                search: None,
            };
            if let Some(cid) = &conversation_id {
                super::conversation::append_confirm_coded(&app, cid, &card_id, &format!("确认停止 {}", target), "stop_engine", "confirm_stop", json!({ "target": target }));
            }
            if let Err(ids) = register_pending(&app, &handle, pending) {
                for id in ids {
                    send_result_to_session(&app, session_target.as_ref(), &id, json!({"status":"cancelled","reason":"user_barged_in"})).await;
                }
                return;
            }
            // Tell the model the card is waiting: only a click or a spoken yes (answer_confirm) stops it.
            let stop_name = if target == "pilot" {
                "MiniCPM-o 5.5 (Pilot)"
            } else if inst.name.trim().is_empty() {
                "当前运行的模型"
            } else {
                inst.name.as_str()
            };
            let initial = json!({
                "status": "awaiting_confirmation",
                "requires_click": true,
                "tool": "stop_engine",
                "target": target,
                "model": stop_name,
                "message": format!("屏幕上出现了停止 {} 的确认卡。请用一句短话告诉用户将要停止它并问可不可以；用户点击确认或说话同意（你调用 answer_confirm）后才会停止，现在还没有停止。", stop_name),
            });
            send_result_to_session(&app, session_target.as_ref(), &call_id, initial).await;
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
    // Interrupt stops the current reply: drop the remaining spoken chunks until the next user turn and never
    // let them re-arm the speech/echo window or drive a typing-mode continuation.
    if app.live.barge_suppress.load(Ordering::SeqCst) && matches!(ty.as_str(), "response.spoken.delta" | "response.spoken.end") {
        app.live.typing_pending.store(false, Ordering::SeqCst);
        return;
    }
    app.live.speech.on_server_event(&event);
    emit_live(&handle, event.clone());
    if let Some(text) = super::collect_reply(&app, gen, &event) {
        super::record_reply(&app, gen, &text).await;
    }
    // Typing mode has no 1 s microphone units: when a spoke unit ended only because it hit max_spoken_tokens, send the
    // next silent unit on demand so the rest of the answer is spoken; turn_eos / listen stop the pump.
    if ty == "response.spoken.end" {
        let reason = event["reason"].as_str().unwrap_or("");
        if reason != "listen" {
            app.live.typing_pending.store(false, Ordering::SeqCst);
        }
        if matches!(reason, "slot_eos" | "tts_pad") && app.live.typing.load(Ordering::SeqCst) {
            let session = app.live.session.lock().await;
            if let Some(s) = session.as_ref().filter(|s| s.generation == gen && !s.closed.load(Ordering::SeqCst)) {
                super::expect_typing_reply(&app);
                super::pump_typing_unit(&app, s);
            }
        }
    }
    // A unit that committed while a typed turn was pending without speech (no spoken.end other than listen) and without
    // a tool call means the model only listened: nudge it at most twice with a silent unit, then stop (no idle GPU loop).
    if ty == "response.unit.committed" && app.live.typing.load(Ordering::SeqCst) && app.live.typing_pending.load(Ordering::SeqCst) {
        let nudges = app.live.typing_nudges.fetch_add(1, Ordering::SeqCst);
        if nudges < 2 {
            let session = app.live.session.lock().await;
            if let Some(s) = session.as_ref().filter(|s| s.generation == gen && !s.closed.load(Ordering::SeqCst)) {
                super::pump_typing_unit(&app, s);
            }
        } else {
            app.live.typing_pending.store(false, Ordering::SeqCst);
        }
    }
    if ty == "response.tool_call.done" {
        app.live.typing_pending.store(false, Ordering::SeqCst);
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
    if matches!(ty.as_str(), "session.closed" | "live.socket_closed") {
        // The backend session is gone for good: clear it so live_status cannot report it active and
        // a page reload never offers to attach to a dead session. The engine stays separately stoppable.
        let dead = {
            let mut slot = app.live.session.lock().await;
            if slot.as_ref().is_some_and(|s| s.generation == gen) {
                slot.take()
            } else {
                None
            }
        };
        if let Some(s) = dead {
            super::flush_reply_for_conversation(&app, gen, &s.conversation_id).await;
            s.stop();
            let reason = if ty == "live.socket_closed" { "socket_closed".to_string() } else { event["reason"].as_str().unwrap_or("session_closed").to_string() };
            super::cancel_call_work(&app, &handle, &reason);
        }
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
            let p_session = p.session.clone();
            if let Some(cid) = p.payload["conversation_id"].as_str() {
                super::conversation::resolve_confirm(app, cid, &p.id, "declined");
            }
            if !p.tool_call_ids.is_empty() {
                let label = match p.kind.as_str() {
                    "download_model" => "下载",
                    "deploy" => "部署",
                    "stop_engine" => "停止",
                    "web_search" => "联网搜索",
                    other => other,
                };
                send_standalone_event_best_effort(app, p_session.as_ref(), format!("用户拒绝了这个操作（user_declined，{label}），没有执行。不要执行它，请简短回应用户。"), standalone_event_id(app)).await;
            }
            emit_live(handle, json!({ "type": "live.confirm.resolved", "id": id, "status": "declined" }));
            return Ok(json!({ "status": "declined", "id": id }));
        }
        Decision::Proceed(p) => p,
    };
    let pending_session = pending.session.clone();
    if let Some(reason) = pending_identity_error(app, &pending).await {
        if let Some(cid) = pending.payload["conversation_id"].as_str() {
            super::conversation::resolve_confirm(app, cid, &pending.id, "expired");
        }
        emit_live(handle, json!({ "type": "live.confirm.resolved", "id": id, "status": "expired", "reason": reason }));
        if !pending.tool_call_ids.is_empty() {
            send_standalone_event_best_effort(app, pending_session.as_ref(), format!("确认卡已作废（expired，{}）：{reason}。没有执行，请不要执行并告诉用户需要重新发起。", pending.kind), standalone_event_id(app)).await;
        }
        return Err(coded_err("live_confirmation_expired", reason));
    }
    let pending_conversation = pending.payload["conversation_id"].as_str().map(str::to_string);
    if let Some(cid) = pending_conversation.as_deref() {
        super::conversation::resolve_confirm(app, cid, &pending.id, "confirmed");
    }
    emit_live(handle, json!({ "type": "live.confirm.resolved", "id": id, "status": if allow { "confirmed" } else { "declined" }, "offline_pilot": offline_pilot }));
    match pending.kind.as_str() {
        "web_search" => {
            let query = pending.payload["query"].as_str().unwrap_or("").to_string();
            let host = pending.payload["host"].as_str().unwrap_or("").to_string();
            let target = pending_session.clone();
            let conversation_id = pending_conversation.clone();
            let call_id = pending.tool_call_ids.first().cloned().unwrap_or_default();
            let alive = match target.as_ref() {
                Some(t) => t.alive_in(app).await,
                None => false,
            };
            if !alive {
                super::websearch::record_cancelled(app, conversation_id.as_deref(), &query, &host).await;
                return Ok(json!({ "status": "cancelled", "id": id }));
            }
            let fresh = app.chats.search_config().await;
            let still_alive = match target.as_ref() {
                Some(t) => t.alive_in(app).await,
                None => false,
            };
            if !still_alive {
                super::websearch::record_cancelled(app, conversation_id.as_deref(), &query, &host).await;
                return Ok(json!({ "status": "cancelled", "id": id }));
            }
            match super::websearch::check_after_confirm(pending.search.as_ref(), fresh) {
                Err((message, log)) => {
                    app.log(handle, "warn", "live", log);
                    super::websearch::report_failure(app, handle, target.as_ref(), conversation_id.as_deref(), &call_id, &query, &host, &message).await;
                    Ok(json!({ "status": "failed", "id": id, "reason": message }))
                }
                Ok(config) => {
                    let (app2, handle2) = (app.clone(), handle.clone());
                    tokio::spawn(async move {
                        super::websearch::run_confirmed(app2, handle2, target, conversation_id, call_id, query, host, config).await;
                    });
                    Ok(json!({ "status": "searching", "id": id }))
                }
            }
        }
        "download_model" => {
            let plan = pending.payload["plan"].clone();
            let key_hint = pending.payload["key_hint"].as_str().unwrap_or("").to_string();
            let model_name = pending.payload["model_name"].as_str().unwrap_or("").to_string();
            let kind = plan["kind"].as_str().unwrap_or("");
            let say = pending.payload["say"].as_str().map(str::to_string).unwrap_or_else(|| say_name(&model_name));
            let total = pending.payload["total_bytes"].as_u64().or_else(|| plan["total_bytes"].as_u64()).unwrap_or(0);
            let breakdown = pending.payload["breakdown"].clone();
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
                    main_file: live_engine::MODEL_FILE.to_string(),
                    record_key: None,
                    stage_prefix: None,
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
                        bytes_done: 0,
                        bytes_total: live_plan.total_bytes,
                        error: None,
                        updated_ms: now_ms(),
                    },
                );
                let result = json!({
                    "status": "started",
                    "task_id": task,
                    "tool": "download_model",
                    "model": say,
                    "say": say,
                    "total_bytes": total,
                    "total_gb": round_one(total as f64 / 1_000_000_000.0),
                    "breakdown": breakdown,
                    "user_confirmed_on_screen": true,
                    "message": format!("用户已确认（点击或语音），下载已开始，总大小约 {:.1} GB，不要再向用户确认。", total as f64 / 1_000_000_000.0),
                });
                if !pending.tool_call_ids.is_empty() {
                    send_standalone_event_best_effort(app, pending_session.as_ref(), format!("{}（download_started）", result["message"].as_str().unwrap_or("用户已确认，下载已开始。")), standalone_event_id(app)).await;
                }
                if let Some(cid) = pending_conversation.as_deref() {
                    super::conversation::append_coded(app, cid, "tool", &format!("下载已开始：{}，约 {:.1} GB", say, total as f64 / 1_000_000_000.0), Some("download_model"), Some("running"), "download_started", json!({ "name": say, "gb": round_one(total as f64 / 1_000_000_000.0) }));
                }
                emit_live(handle, json!({ "type": "live.tool.status", "id": id, "status": "running", "task_id": task, "tool": "download_model" }));
                let (app2, h2, key2, rev, card_id, say2, conv2, session_target) = (app.clone(), handle.clone(), key_hint.clone(), live_plan.revision.clone(), id_owned.clone(), say.clone(), pending_conversation.clone(), pending_session.clone());
                let t2 = task.clone();
                let ctl2 = ctl.clone();
                tokio::spawn(async move {
                    let _done = TaskDone(ctl.clone());
                    let dl_result = live_model::download_live_model(app2.clone(), h2.clone(), t2.clone(), ctl2, live_plan).await;
                    let root = app2.library_root().await;
                    let dir = live_model::model_dir_for(&root, &rev);
                    let ok = live_model::model_present(&dir);
                    let cancelled = ctl.cancelled.load(Ordering::SeqCst);
                    let status = if ok { "done" } else if cancelled { "cancelled" } else { "failed" };
                    let reason = if ok {
                        None
                    } else if cancelled {
                        Some("download was cancelled".to_string())
                    } else {
                        Some(dl_result.err().unwrap_or_else(|| "download failed or the model folder is incomplete".to_string()))
                    };
                    if let Some(r) = app2.live.downloads.lock().unwrap().get_mut(&key2) {
                        r.status = status.to_string();
                        r.updated_ms = now_ms();
                        if ok {
                            r.model_dir = Some(dir.clone());
                            r.bytes_done = r.bytes_total;
                            r.error = None;
                        } else {
                            r.error = reason.clone();
                        }
                    }
                    if status == "failed" {
                        app2.log(&h2, "error", "live", format!("Live model download failed for {say2}: {}", reason.as_deref().unwrap_or("unknown reason")));
                    }
                    let msg = if ok {
                        format!("下载完成：{} 已经下载好了，可以使用了。", say2)
                    } else if cancelled {
                        format!("下载已取消：{}。", say2)
                    } else {
                        format!("下载失败：{}。原因：{}。", say2, reason.as_deref().unwrap_or("下载中断"))
                    };
                    if let Some(cid) = conv2.as_deref() {
                        super::conversation::append_coded(&app2, cid, "tool", &msg, Some("download_model"), Some(status), &format!("download_{status}"), json!({ "name": say2, "reason": reason }));
                    }
                    emit_live(&h2, json!({ "type": "live.tool.status", "id": card_id, "status": status, "task_id": t2, "tool": "download_model", "model": say2, "error": reason }));
                    send_standalone_event_best_effort(&app2, session_target.as_ref(), msg, standalone_event_id(&app2)).await;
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
                    if !pending.tool_call_ids.is_empty() {
                        send_standalone_event_best_effort(app, pending_session.as_ref(), format!("下载没有开始（download_error）：{e}"), standalone_event_id(app)).await;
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
                    bytes_done: 0,
                    bytes_total: total,
                    error: None,
                    updated_ms: now_ms(),
                },
            );
            let result = json!({
                "status": "started",
                "task_id": task,
                "tool": "download_model",
                "model": say,
                "say": say,
                "total_bytes": total,
                "total_gb": round_one(total as f64 / 1_000_000_000.0),
                "breakdown": breakdown,
                "user_confirmed_on_screen": true,
                "message": format!("用户已确认（点击或语音），下载已开始，总大小约 {:.1} GB，不要再向用户确认。", total as f64 / 1_000_000_000.0),
            });
            if !pending.tool_call_ids.is_empty() {
                send_standalone_event_best_effort(app, pending_session.as_ref(), format!("{}（download_started）", result["message"].as_str().unwrap_or("用户已确认，下载已开始。")), standalone_event_id(app)).await;
            }
            if let Some(cid) = pending_conversation.as_deref() {
                super::conversation::append_coded(app, cid, "tool", &format!("下载已开始：{}，约 {:.1} GB", say, total as f64 / 1_000_000_000.0), Some("download_model"), Some("running"), "download_started", json!({ "name": say, "gb": round_one(total as f64 / 1_000_000_000.0) }));
            }
            emit_live(handle, json!({ "type": "live.tool.status", "id": id, "status": "running", "task_id": task, "tool": "download_model" }));
            let (app2, h2, key2, say2, task2, card_id, conv2, session_target) = (app.clone(), handle.clone(), key_hint, say.clone(), task.clone(), id_owned.clone(), pending_conversation.clone(), pending_session.clone());
            tokio::spawn(async move {
                let ctl = app2.tasks.lock().unwrap().get(&task2).cloned();
                let mut last_pct = -1i64;
                if let Some(ref ctl) = ctl {
                    loop {
                        let snap = run_download_snapshot(&app2, &task2);
                        if let Some(s) = snap {
                            let bd = s["bytes_done"].as_u64().unwrap_or(0);
                            let bt = s["bytes_total"].as_u64().unwrap_or(0);
                            if let Some(r) = app2.live.downloads.lock().unwrap().get_mut(&key2) {
                                if bt > 0 { r.bytes_total = bt; }
                                r.bytes_done = bd;
                                r.updated_ms = now_ms();
                            }
                            let pct = if bt > 0 { (bd.saturating_mul(100) / bt) as i64 } else { 0 };
                            if pct != last_pct {
                                last_pct = pct;
                                emit_live(&h2, json!({
                                    "type": "live.tool.status", "id": card_id, "status": "running",
                                    "task_id": task2, "tool": "download_model", "model": say2,
                                    "bytes_done": bd, "bytes_total": bt, "pct": pct,
                                }));
                            }
                        }
                        if ctl.done.load(Ordering::SeqCst) {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(250)).await;
                    }
                }
                // The Live call may have ended while this download kept going: record and announce
                // the outcome anyway so a failure is never silent.
                finish_download_record(&app2, &h2, &key2, &say2, &task2, &card_id, ctl.as_ref(), conv2.as_deref(), session_target.as_ref()).await;
            });
            return Ok(result);
        }
        "deploy" => {
            let repo = pending.payload["repo"].as_str().unwrap_or("").to_string();
            let file = pending.payload["file"].as_str().unwrap_or("").to_string();
            let library_id = pending.payload["library_id"].as_str().map(str::to_string);
            let revision = pending.payload["revision"].as_str().map(str::to_string);
            let say = pending.payload["say"].as_str().unwrap_or(&file).to_string();
            let params = pending.payload["params"].clone();
            let start_preset = pending.payload["start_preset"].as_str().unwrap_or("balanced").to_string();
            let deploy_resident_identity = pending.payload["running_instance_identity"].clone();
            let deploy_pilot_identity = pending.payload["pilot_identity"].clone();
            let result = json!({
                "status": "starting",
                "tool": "deploy_model",
                "model": say,
                "params": params,
                "user_confirmed_on_screen": true,
                "message": "用户已确认（点击或语音） Deploy。现在会先停止 Pilot 释放显存，再按这些设置启动模型；不要再向用户确认。",
            });
            if !pending.tool_call_ids.is_empty() {
                send_standalone_event_best_effort(app, pending_session.as_ref(), format!("{}（deploy_starting）", result["message"].as_str().unwrap_or("用户已确认部署，正在开始。")), standalone_event_id(app)).await;
            }
            let ctx = params["context_length"].as_u64().unwrap_or(4096);
            let text_stop = format!("正在停止 Pilot，准备部署 {}（预设 {}，上下文长度 {}）", say, params["preset"], ctx);
            if let Some(cid) = pending_conversation.as_deref() {
                super::conversation::record_deploy_coded(app, cid, "stopping_pilot", &text_stop, Some(&params), "deploy_stopping", json!({ "name": say, "preset": params["preset"], "ctx": ctx }));
            }
            emit_live(handle, deploy_status_event("stopping_pilot", &say, &params, None, None, None));
            let (app2, h2, card_id, conv2, start_preset2, session_target) = (app.clone(), handle.clone(), id_owned.clone(), pending_conversation.clone(), start_preset, pending_session.clone());
            tokio::spawn(async move {
                let current_pilot = pilot_identity_now(&app2).await;
                if !current_resident_matches(&app2, &deploy_resident_identity) || !pilot_identity_matches(&deploy_pilot_identity, &current_pilot) {
                    let err_text = "运行中的模型或 o5.5 状态已变化，确认卡已作废；没有停止任何模型".to_string();
                    if let Some(cid) = conv2.as_deref() {
                        super::conversation::record_deploy(&app2, cid, "failed", &err_text, Some(&params));
                        super::conversation::append_entry(&app2, cid, "tool", &err_text, Some("deploy_model"), Some("failed"));
                    }
                    emit_live(&h2, deploy_status_event("failed", &say, &params, None, None, Some(&err_text)));
                    emit_live(&h2, json!({ "type": "live.tool.status", "id": card_id, "status": "failed", "tool": "deploy_model", "model": say, "error": err_text }));
                    send_standalone_event_best_effort(&app2, session_target.as_ref(), format!("{err_text}（deploy_expired）"), standalone_event_id(&app2)).await;
                    return;
                }
                let pilot = pilot_running(&app2).await;
                stop_pilot_on_screen_confirm(&app2, &h2, pilot).await;
                let text_start = format!("Pilot 已下线，正在启动 {}（预设 {}，上下文长度 {}）", say, params["preset"], ctx);
                if let Some(cid) = conv2.as_deref() {
                    super::conversation::record_deploy_coded(&app2, cid, "starting", &text_start, Some(&params), "deploy_starting", json!({ "name": say, "preset": params["preset"], "ctx": ctx }));
                }
                emit_live(&h2, deploy_status_event("starting", &say, &params, None, None, None));
                let t0 = now_ms();
                let preset_json = json!({ "preset": start_preset2, "ctx": ctx });
                let res = super::super::engine::start_instance_approved_with_build(
                    &app2,
                    &h2,
                    &repo,
                    &file,
                    "llama_cpp",
                    preset_json,
                    None,
                    None,
                    revision.as_deref(),
                    library_id.as_deref(),
                    None,
                )
                .await;
                match res {
                    Ok(()) => {
                        let inst = app2.instance.lock().unwrap().clone();
                        let port = (inst.port > 0).then_some(inst.port);
                        let load_seconds = ((now_ms().saturating_sub(t0) as f64) / 1000.0 * 10.0).round() / 10.0;
                        let text = format!(
                            "已部署 {}（预设 {}，上下文长度 {}），端口 {}，加载 {} 秒",
                            say, params["preset"], ctx,
                            port.map(|p| p.to_string()).unwrap_or_else(|| "未知".to_string()),
                            load_seconds,
                        );
                        if let Some(cid) = conv2.as_deref() {
                            let coded = json!({ "name": say, "preset": params["preset"], "ctx": ctx, "port": port, "seconds": load_seconds });
                            super::conversation::record_deploy_coded(&app2, cid, "running", &text, Some(&params), "deploy_running", coded.clone());
                            super::conversation::append_coded(&app2, cid, "tool", &text, Some("deploy_model"), Some("done"), "deploy_running", coded);
                        }
                        emit_live(&h2, deploy_status_event("running", &say, &params, port, Some(load_seconds), None));
                        emit_live(&h2, json!({ "type": "live.tool.status", "id": card_id, "status": "done", "tool": "deploy_model", "model": say }));
                        send_standalone_event_best_effort(&app2, session_target.as_ref(), format!("{text}（deploy_running）"), standalone_event_id(&app2)).await;
                    }
                    Err(u) => {
                        let err_text = u.plain();
                        let text = format!("部署 {} 失败：{}（预设 {}，上下文长度 {}）", say, err_text, params["preset"], ctx);
                        if let Some(cid) = conv2.as_deref() {
                            let coded = json!({ "name": say, "preset": params["preset"], "ctx": ctx, "error": u.json() });
                            super::conversation::record_deploy_coded(&app2, cid, "failed", &text, Some(&params), "deploy_failed", coded.clone());
                            super::conversation::append_coded(&app2, cid, "tool", &text, Some("deploy_model"), Some("failed"), "deploy_failed", coded);
                        }
                        emit_live(&h2, { let mut ev = deploy_status_event("failed", &say, &params, None, None, Some(&u.english())); ev["error_info"] = u.json(); ev });
                        emit_live(&h2, json!({ "type": "live.tool.status", "id": card_id, "status": "failed", "tool": "deploy_model", "model": say, "error": u.english(), "error_info": u.json() }));
                        send_standalone_event_best_effort(&app2, session_target.as_ref(), format!("{text}（deploy_failed）"), standalone_event_id(&app2)).await;
                    }
                }
            });
            return Ok(result);
        }
        "stop_engine" => {
            let target = pending.payload["target"].as_str().unwrap_or("instance").to_string();
            let stop_instance_identity = pending.payload["instance_identity"].clone();
            let stop_pilot_identity = pending.payload["pilot_identity"].clone();
            let result = json!({
                "status": "stopping",
                "tool": "stop_engine",
                "target": target,
                "user_confirmed_on_screen": true,
                "message": "用户已确认（点击或语音），正在停止，不要再向用户确认。",
            });
            if !pending.tool_call_ids.is_empty() {
                send_standalone_event_best_effort(app, pending_session.as_ref(), "用户已确认停止（stopping），正在停止，不要再向用户确认。".to_string(), standalone_event_id(app)).await;
            }
            if let Some(cid) = pending_conversation.as_deref() {
                super::conversation::append_coded(app, cid, "tool", &format!("正在停止：{}", target), Some("stop_engine"), Some("running"), "stop_running", json!({ "target": target }));
            }
            emit_live(handle, json!({ "type": "live.tool.status", "id": id, "status": "running", "tool": "stop_engine", "target": target }));
            let (app2, h2, task_key, card_id, conv2, session_target) = (app.clone(), handle.clone(), format!("live_stop_{}", now_ms()), id_owned.clone(), pending_conversation.clone(), pending_session.clone());
            tokio::spawn(async move {
                let recheck = if target == "pilot" {
                    let current = pilot_identity_now(&app2).await;
                    if !pilot_identity_matches(&stop_pilot_identity, &current) { Some("instance_changed") } else { None }
                } else if !stop_instance_identity.is_object() || !current_instance_matches(&app2, &stop_instance_identity) {
                    Some("instance_changed")
                } else {
                    None
                };
                if let Some(reason) = recheck {
                    if let Some(cid) = conv2.as_deref() {
                        super::conversation::append_entry(&app2, cid, "tool", "运行中的模型已变化，确认卡已作废，没有停止任何模型", Some("stop_engine"), Some("expired"));
                    }
                    emit_live(&h2, json!({ "type": "live.tool.status", "id": card_id, "status": "failed", "tool": "stop_engine", "target": target, "error": reason }));
                    return;
                }
                let res = if target == "pilot" {
                    let stopped = super::stop_owned_inner(&app2, &h2).await;
                    if stopped { Ok(()) } else { Err(errors::err(plinth_core::msg::Code::NotRunning, &[])) }
                } else {
                    super::super::engine::stop_instance(&app2, &h2).await.map_err(|u| u.plain())
                };
                match res {
                    Ok(()) => {
                        if let Some(cid) = conv2.as_deref() {
                            super::conversation::append_coded(&app2, cid, "tool", "已停止", Some("stop_engine"), Some("done"), "stop_done", json!({ "target": target }));
                        }
                        emit_live(&h2, json!({ "type": "live.tool.status", "id": card_id, "status": "done", "tool": "stop_engine", "target": target }));
                        let _ = task_key;
                        send_standalone_event_best_effort(&app2, session_target.as_ref(), "已经停止。".to_string(), standalone_event_id(&app2)).await;
                    }
                    Err(e) => {
                        if let Some(cid) = conv2.as_deref() {
                            super::conversation::append_coded(&app2, cid, "tool", &format!("没有停止成功：{e}"), Some("stop_engine"), Some("failed"), "stop_failed", json!({ "detail": e }));
                        }
                        emit_live(&h2, json!({ "type": "live.tool.status", "id": card_id, "status": "failed", "tool": "stop_engine", "target": target, "error": e }));
                        let _ = (&task_key, &e);
                        send_standalone_event_best_effort(&app2, session_target.as_ref(), "没有停止成功，可以在 Live 页面看到错误。".to_string(), standalone_event_id(&app2)).await;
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
            "started_ms": r.started_ms, "updated_ms": r.updated_ms,
            "bytes_done": r.bytes_done, "bytes_total": r.bytes_total, "error": r.error,
            "model_dir": r.model_dir.as_ref().map(|p| p.display().to_string()),
        }))
        .collect();
    json!({ "downloads": list })
}

