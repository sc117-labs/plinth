//! The Live model's web_search tool. It uses the same shared search entry point (settings, provider call or browser
//! fallback, consent rule, result format) as ordinary chat and Pi mode. Every search asks the user first (click or
//! voice answer_confirm) unless Full access is on; the confirmation names every possible recipient for Auto (Bing,
//! DuckDuckGo Lite and AnySearch anonymously); the service is re-read after confirmation, and a changed provider or
//! key refuses the call before any request goes out. The key never enters the card, the events, the conversation
//! record or logs.

use super::super::chats::{self, search as search_backend};
use super::super::state::{now_ms, App};
use super::agent::defs::Access;
use super::tools::{self, PendingConfirm, SessionTarget};
use super::conversation;
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::Duration;
use tauri::AppHandle;

pub const TOOL_NAME: &str = "web_search";
const MAX_MODEL_TEXT: usize = 12_000;
const MAX_QUERY_CHARS: usize = 512;
const MAX_SOURCES: usize = 10;
const MAX_TITLE_CHARS: usize = 200;
/// URLs are never shortened (a shortened link opens the wrong page in the record panel and misleads the
/// model); a source whose URL is absurdly long is dropped instead.
const MAX_URL_CHARS: usize = 2048;
const MAX_SNIPPET_CHARS: usize = 500;
/// Maximum accepted line added to a web search; accepted lines are delivered in full to the model
/// and stored record (longer submissions are rejected rather than silently shortened).
const MAX_NOTE_CHARS: usize = 300;

fn cap_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    s.chars().take(max).collect()
}

/// Reads the structured sources back out of the shared formatted search text (`1. title\n url\n snippet`).
pub(crate) fn parse_sources(text: &str) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    let mut cur: Option<(String, Vec<String>)> = None;
    let finish = |cur: &mut Option<(String, Vec<String>)>, out: &mut Vec<Value>| {
        let Some((title, lines)) = cur.take() else { return };
        let mut url = String::new();
        let mut snippet: Vec<String> = Vec::new();
        for line in lines {
            if url.is_empty() && (line.starts_with("http://") || line.starts_with("https://")) {
                url = line;
            } else if !line.is_empty() {
                snippet.push(line);
            }
        }
        out.push(json!({ "title": title, "url": url, "snippet": snippet.join(" ") }));
    };
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        // Only unindented lines are result headings from format_results; indented snippet text such as
        // "   1. Install the update" must stay a snippet instead of becoming a new source.
        let indented = raw.starts_with(' ') || raw.starts_with('\t');
        let numbered = (!indented).then(|| line.split_once('.')).flatten()
            .filter(|(n, rest)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) && rest.starts_with(' '));
        if let Some((_num, rest)) = numbered {
            finish(&mut cur, &mut out);
            cur = Some((rest.trim().to_string(), Vec::new()));
        } else if let Some((_title, lines)) = cur.as_mut() {
            lines.push(line.to_string());
        }
    }
    finish(&mut cur, &mut out);
    out.retain(|s| !s["title"].as_str().unwrap_or("").is_empty() || !s["url"].as_str().unwrap_or("").is_empty());
    out
}

/// One web_search task as the Live page and the task-line feature see it.
#[derive(Clone)]
pub struct WebTask {
    /// Host-generated unique card id (independent of any session's tool_call_id, which may repeat).
    pub id: String,
    /// The Live session tool_call_id this search answers.
    pub call_id: String,
    pub query: String,
    pub host: String,
    pub conversation_id: Option<String>,
    pub started_ms: u64,
    pub steps: u64,
    pub state: String,
    /// True once the result snapshot has been captured or the task has finished: no more lines are accepted.
    closed: bool,
    pub notes: Vec<String>,
    pub keep: Arc<AtomicBool>,
    pub cancel: Arc<AtomicBool>,
}

fn task_json(t: &WebTask) -> Value {
    json!({
        "type": "live.web.status",
        "id": t.id,
        "call_id": t.call_id,
        "query": t.query,
        "host": t.host,
        "conversation_id": t.conversation_id,
        "started_ms": t.started_ms,
        "steps": t.steps,
        "state": t.state,
        "notes": t.notes,
    })
}

fn emit_task(handle: Option<&AppHandle>, task: &WebTask) {
    if let Some(h) = handle {
        tools::emit_live(h, task_json(task));
    }
}

fn prune_tasks(map: &mut std::collections::HashMap<String, WebTask>) {
    while map.len() > 8 {
        let Some(old) = map.iter().filter(|(_, t)| t.state != "running").min_by_key(|(_, t)| t.started_ms).map(|(id, _)| id.clone()) else { break };
        map.remove(&old);
    }
}

fn start_task(app: &Arc<App>, handle: &AppHandle, call_id: &str, query: &str, host: &str, conversation_id: Option<&str>) -> WebTask {
    let id = format!("web-{}", app.seq.fetch_add(1, Ordering::SeqCst));
    let task = WebTask {
        id: id.clone(),
        call_id: call_id.to_string(),
        query: query.to_string(),
        host: host.to_string(),
        conversation_id: conversation_id.map(str::to_string),
        started_ms: now_ms(),
        steps: 1,
        state: "running".into(),
        closed: false,
        notes: Vec::new(),
        keep: Arc::new(AtomicBool::new(false)),
        cancel: Arc::new(AtomicBool::new(false)),
    };
    {
        let mut map = app.live.web_tasks.lock().unwrap_or_else(|p| p.into_inner());
        map.insert(id, task.clone());
        prune_tasks(&mut map);
    }
    emit_task(Some(handle), &task);
    task
}

fn finish_task(app: &Arc<App>, handle: &AppHandle, id: &str, state: &str) {
    let task = {
        let mut map = app.live.web_tasks.lock().unwrap_or_else(|p| p.into_inner());
        let Some(t) = map.get_mut(id) else { return; };
        t.closed = true;
        t.state = state.to_string();
        t.clone()
    };
    emit_task(Some(handle), &task);
}

/// Atomically closes additions to a running search and captures its final notes under the task-map
/// lock: a line racing finalization is either part of this snapshot or rejected as no longer running.
fn close_task_notes(app: &Arc<App>, id: &str) -> Vec<String> {
    let mut map = app.live.web_tasks.lock().unwrap_or_else(|p| p.into_inner());
    let Some(t) = map.get_mut(id) else { return Vec::new(); };
    t.closed = true;
    t.notes.clone()
}

/// Adds a line to the running web_search task (by id, else the latest running one). The line is delivered
/// with the result material; it never changes the search query or sends another network request.
pub async fn add_line(app: &Arc<App>, handle: Option<&AppHandle>, task_id: Option<&str>, line: &str) -> Result<Value, String> {
    let task = {
        let mut map = app.live.web_tasks.lock().unwrap_or_else(|p| p.into_inner());
        let target = match task_id {
            Some(id) => map.get_mut(id).filter(|t| t.state == "running" && !t.closed),
            None => map.values_mut().filter(|t| t.state == "running" && !t.closed).max_by_key(|t| t.started_ms),
        };
        let Some(t) = target else { return Err("no_running_task".into()); };
        if t.cancel.load(Ordering::SeqCst) {
            return Err("task_stopping".into());
        }
        if line.chars().count() > MAX_NOTE_CHARS {
            return Err("note_too_long".into());
        }
        // Every accepted line must reach the search result material; reject overflow instead of dropping an accepted line.
        if t.notes.len() >= 8 {
            return Err("too_many_lines".into());
        }
        t.notes.push(line.to_string());
        t.clone()
    };
    emit_task(handle, &task);
    Ok(json!({
        "status": "added",
        "task_id": task.id,
        "line": line,
        "steps": task.steps,
        "notes": task.notes,
        "message": "已把这句话加给正在运行的联网搜索任务，不要另开任务。",
    }))
}

/// Stops every in-flight web search (the default Stop / disconnect path). Pending search cards are
/// expired separately by expire_confirmations; searches already running see `cancel` and record cancelled.
pub fn cancel_running(app: &Arc<App>, _handle: Option<&AppHandle>, include_kept: bool) -> usize {
    let map = app.live.web_tasks.lock().unwrap_or_else(|p| p.into_inner());
    let mut n = 0;
    for t in map.values().filter(|t| t.state == "running") {
        if !include_kept && t.keep.load(Ordering::SeqCst) {
            continue;
        }
        t.cancel.store(true, Ordering::SeqCst);
        n += 1;
    }
    n
}

/// Stops one specific running web search by its card id; unrelated tasks keep running.
pub fn cancel_task(app: &Arc<App>, _handle: Option<&AppHandle>, id: &str) -> bool {
    let map = app.live.web_tasks.lock().unwrap_or_else(|p| p.into_inner());
    let Some(t) = map.get(id).filter(|t| t.state == "running") else { return false; };
    t.cancel.store(true, Ordering::SeqCst);
    true
}

/// Keeps in-flight web searches running after the call ends (keep-tasks hang-up): they finish and record
/// their sources, but the result is not delivered to the ended call.
pub fn keep_running(app: &Arc<App>) {
    let map = app.live.web_tasks.lock().unwrap_or_else(|p| p.into_inner());
    for t in map.values().filter(|t| t.state == "running") {
        t.keep.store(true, Ordering::SeqCst);
    }
}

pub fn has_running(app: &Arc<App>) -> bool {
    let map = app.live.web_tasks.lock().unwrap_or_else(|p| p.into_inner());
    map.values().any(|t| t.state == "running")
}

/// Running and recent web tasks as the voice model sees them for task_add_line targeting.
pub fn model_tasks(app: &Arc<App>) -> Vec<Value> {
    let map = app.live.web_tasks.lock().unwrap_or_else(|p| p.into_inner());
    let mut list: Vec<WebTask> = map.values().cloned().collect();
    list.sort_by_key(|t| t.started_ms);
    list.into_iter().map(|t| json!({
        "id": t.id,
        "query": t.query.chars().take(160).collect::<String>(),
        "state": t.state,
        "steps": t.steps,
        "added_lines": t.notes.iter().take(2).cloned().collect::<Vec<_>>(),
    })).collect()
}

/// Running and recent web tasks for live_status / page reload.
pub fn snapshot_json(app: &Arc<App>) -> Value {
    let map = app.live.web_tasks.lock().unwrap_or_else(|p| p.into_inner());
    let mut list: Vec<WebTask> = map.values().cloned().collect();
    list.sort_by_key(|t| t.started_ms);
    Value::Array(list.into_iter().map(|t| {
        let mut v = task_json(&t);
        if let Some(o) = v.as_object_mut() {
            o.remove("type");
        }
        v
    }).collect())
}

enum Outcome {
    Ok { text: String, sources: Vec<Value> },
    Failed { message: String, log: String },
    Cancelled,
}

/// Whether a search should stop when it has not started yet or is waiting: cancel wins, a kept search
/// never stops, and after observing the session closed the keep flag is re-read so a stale pre-await false
/// cannot cancel a search the user chose to let finish.
fn search_should_stop(cancel: bool, keep_before: bool, alive: bool, keep_after: bool) -> bool {
    cancel || (!keep_before && !alive && !keep_after)
}

/// A finished search is cancelled only when its session is gone and the keep flag read after observing that
/// closure is false; let-finish sets the flag before removing the session.
fn finish_is_cancelled(alive: bool, kept_after_alive: bool) -> bool {
    !alive && !kept_after_alive
}

async fn search_should_stop_now(app: &Arc<App>, target: &SessionTarget, keep: &AtomicBool, cancel: &AtomicBool) -> bool {
    if cancel.load(Ordering::SeqCst) {
        return true;
    }
    if keep.load(Ordering::SeqCst) {
        return false;
    }
    let alive = target.alive_in(app).await;
    if alive {
        return false;
    }
    search_should_stop(false, false, false, keep.load(Ordering::SeqCst))
}

async fn wait_search_stop(app: &Arc<App>, target: &SessionTarget, keep: &AtomicBool, cancel: &AtomicBool) {
    loop {
        if search_should_stop_now(app, target, keep, cancel).await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Calls the shared Chat web search entry point once and parses its formatted result into sources.
async fn call_chat_search(app: &Arc<App>, query: &str, config: Option<&search_backend::Config>) -> Result<(String, Vec<Value>), (String, String)> {
    let Some(config) = config else {
        // No API key: the shared search entry point's Auto (browser) fallback handles it. Do not refuse just because
        // no key is saved.
        return search_via_shared_entry(app, query).await;
    };
    run_shared_entry(app, config, query).await
}

/// The no-API-key branch: call the same shared entry point with Auto, which searches through the system browser (or
/// its direct Bing fallback) without asking for a key.
async fn search_via_shared_entry(app: &Arc<App>, query: &str) -> Result<(String, Vec<Value>), (String, String)> {
    run_shared_entry(app, &search_backend::Config::auto(), query).await
}

async fn run_shared_entry(app: &Arc<App>, config: &search_backend::Config, query: &str) -> Result<(String, Vec<Value>), (String, String)> {
    let proxy = app.settings().proxy;
    let base = app.chats.search_base_hint();
    let timeout = app.chats.search_timeout();
    match search_backend::run(&proxy, config, query, base.as_deref(), timeout).await {
        Ok(text) => {
            let sources = parse_sources(&text);
            Ok((text, sources))
        }
        Err(f) => Err((f.message, f.log)),
    }
}

async fn run_search(app: &Arc<App>, query: &str, config: Option<search_backend::Config>, target: &SessionTarget, keep: &AtomicBool, cancel: &AtomicBool) -> Outcome {
    if search_should_stop_now(app, target, keep, cancel).await {
        return Outcome::Cancelled;
    }
    let fut = call_chat_search(app, query, config.as_ref());
    tokio::pin!(fut);
    let stop = wait_search_stop(app, target, keep, cancel);
    tokio::pin!(stop);
    tokio::select! {
        biased;
        _ = &mut stop => Outcome::Cancelled,
        res = &mut fut => match res {
            Ok((text, sources)) => Outcome::Ok { text, sources },
            Err((message, log)) => Outcome::Failed { message, log },
        },
    }
}

/// Drops bare URL lines from the text the voice model reads: links stay in the structured sources for the record panel.
fn speakable_text(text: &str) -> String {
    text.lines()
        .filter(|line| {
            let t = line.trim();
            !(t.starts_with("http://") || t.starts_with("https://"))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Keeps every stored field bounded so the serialized record always stays valid JSON well under the
/// Live record limit (ten sources with a 4,000-character snippet would otherwise exceed 60 KB when text
/// and sources both carry the snippets). URLs are kept whole or the source is dropped, never cut.
fn bounded_sources(sources: &[Value]) -> Vec<Value> {
    sources
        .iter()
        .filter_map(|s| {
            let url = s["url"].as_str().unwrap_or("");
            if url.chars().count() > MAX_URL_CHARS {
                return None;
            }
            Some(json!({
                "title": cap_chars(s["title"].as_str().unwrap_or(""), MAX_TITLE_CHARS),
                "url": url,
                "snippet": cap_chars(s["snippet"].as_str().unwrap_or(""), MAX_SNIPPET_CHARS),
            }))
        })
        .take(MAX_SOURCES)
        .collect()
}

fn bounded_notes(notes: &[String]) -> Vec<String> {
    // add_line rejects anything over MAX_NOTE_CHARS, so accepted lines are delivered whole here.
    notes.to_vec()
}

fn notes_phrase(notes: &[String]) -> String {
    let notes = bounded_notes(notes);
    if notes.is_empty() {
        String::new()
    } else {
        format!("用户补充：{}。", notes.join("；"))
    }
}

fn ok_record(query: &str, host: &str, text: &str, sources: &[Value], notes: &[String]) -> Value {
    let mut v = json!({
        "status": "ok",
        "query": query,
        "text": cap_chars(text, MAX_MODEL_TEXT),
        "sources": bounded_sources(sources),
    });
    if !host.is_empty() {
        v["host"] = json!(host);
    }
    if !notes.is_empty() {
        v["notes"] = json!(bounded_notes(notes));
    }
    v
}

/// Shorten the search text so the complete serialized tool result fits the tool-result limit, keeping the JSON
/// valid and every accepted note whole. Never rely on a mid-string cut after serialization.
fn fit_model_result(mut v: Value, max_chars: usize) -> Value {
    let len = |value: &Value| serde_json::to_string(value).map(|s| s.chars().count()).unwrap_or(usize::MAX);
    if len(&v) <= max_chars {
        return v;
    }
    let full = v["text"].as_str().unwrap_or("").to_string();
    let chars: Vec<char> = full.chars().collect();
    let (mut lo, mut hi) = (0usize, chars.len());
    while lo < hi {
        let mid = lo + (hi - lo + 1) / 2;
        v["text"] = json!(chars[..mid].iter().collect::<String>());
        if len(&v) <= max_chars {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    v["text"] = json!(chars[..lo].iter().collect::<String>());
    v
}

fn model_result(query: &str, host: &str, text: &str, notes: &[String]) -> Value {
    let extra = if notes.is_empty() { String::new() } else { format!(" {}", notes_phrase(notes)) };
    let mut v = json!({
        "status": "ok",
        "query": query,
        "text": cap_chars(&speakable_text(text), MAX_MODEL_TEXT),
        "message": format!("这是联网搜索结果。请用一句简短自然的话告诉用户答案，不要朗读链接、编号或符号；来源会显示在记录面板里。{extra}"),
    });
    if !host.is_empty() {
        v["host"] = json!(host);
    }
    if !notes.is_empty() {
        v["notes"] = json!(bounded_notes(notes));
    }
    fit_model_result(v, tools::MAX_TOOL_RESULT_CHARS)
}

fn standalone_content(query: &str, host: &str, text: &str, notes: &[String]) -> String {
    let where_at = if host.is_empty() { String::new() } else { format!("，服务：{host}") };
    let extra = if notes.is_empty() { String::new() } else { format!("{}", notes_phrase(notes)) };
    format!(
        "联网搜索完成（关键词：{query}{where_at}）。{extra}请用简短自然的话直接回答用户，不要朗读链接、编号或符号；来源会显示在记录面板。结果：\n{}",
        cap_chars(&speakable_text(text), MAX_MODEL_TEXT)
    )
}

fn error_record(query: &str, host: &str, message: &str) -> Value {
    let mut v = json!({ "status": "error", "query": query, "error": message });
    if !host.is_empty() {
        v["host"] = json!(host);
    }
    v
}

fn cancelled_record(query: &str, host: &str) -> Value {
    let mut v = json!({ "status": "cancelled", "query": query });
    if !host.is_empty() {
        v["host"] = json!(host);
    }
    v
}

async fn record(app: &Arc<App>, conversation_id: Option<&str>, value: &Value, status: &str) {
    if let Some(cid) = conversation_id {
        // Values reaching here are already bounded per field, so the stored text is complete valid JSON.
        conversation::append_entry(app, cid, "tool", &value.to_string(), Some(TOOL_NAME), Some(status));
    }
}

/// Records a search that was cancelled because the calling Live session ended before dispatch.
pub(super) async fn record_cancelled(app: &Arc<App>, conversation_id: Option<&str>, query: &str, host: &str) {
    let rec = cancelled_record(query, host);
    record(app, conversation_id, &rec, "cancelled").await;
}

async fn send_standalone(app: &Arc<App>, handle: &AppHandle, target: Option<&SessionTarget>, content: String) {
    if let Some(t) = target {
        if t.alive_in(app).await {
            let id = tools::standalone_event_id(app);
            tools::send_standalone_event_checked(app, t, content, id).await;
        }
    } else {
        let _ = handle;
    }
}

/// Handles one `web_search` tool call from the Live model: asks first in ask access, runs immediately in full access.
pub(super) async fn handle_tool_call(
    app: &Arc<App>,
    handle: &AppHandle,
    call_id: &str,
    query: &str,
    conversation_id: Option<&str>,
    session: Option<&SessionTarget>,
    confirm_gen: u64,
) {
    // A queued tool call from an ended or replaced session must not sweep the web or create a card.
    let Some(target) = session else { return; };
    if !target.alive_in(app).await {
        return;
    }
    let query = match chats::search_prepare_request(&json!({ "query": query }), true, true) {
        Ok(q) => q,
        Err(reason) => {
            let result = json!({ "status": "error", "error": { "code": "invalid_arguments", "detail": reason }, "message": reason });
            let rec = error_record(query, "", &reason);
            record(app, conversation_id, &rec, "error").await;
            tools::send_result_to_session(app, session, call_id, result.clone()).await;
            tools::emit_live(handle, json!({ "type": "live.tool.result", "tool_call_id": call_id, "name": TOOL_NAME, "ok": false, "summary": result }));
            return;
        }
    };
    if query.chars().count() > MAX_QUERY_CHARS {
        let reason = format!("搜索词太长了（最多 {MAX_QUERY_CHARS} 个字符），没有发出。");
        let result = json!({ "status": "error", "error": { "code": "invalid_arguments", "detail": reason }, "message": reason });
        let rec = error_record(&cap_chars(&query, 80), "", &reason);
        record(app, conversation_id, &rec, "error").await;
        tools::send_result_to_session(app, session, call_id, result.clone()).await;
        tools::emit_live(handle, json!({ "type": "live.tool.result", "tool_call_id": call_id, "name": TOOL_NAME, "ok": false, "summary": result }));
        return;
    }
    let Some(config) = app.chats.search_config().await else {
        if !target.alive_in(app).await {
            return;
        }
        let reason = "搜索失败：搜索设置无法读取，这次调用没有发出。";
        let rec = error_record(&query, "", reason);
        record(app, conversation_id, &rec, "error").await;
        let result = json!({ "status": "error", "error": { "code": "search_failed", "detail": reason }, "message": reason });
        tools::send_result_to_session(app, Some(target), call_id, result.clone()).await;
        tools::emit_live(handle, json!({ "type": "live.tool.result", "tool_call_id": call_id, "name": TOOL_NAME, "ok": false, "summary": result }));
        return;
    };
    if !target.alive_in(app).await {
        return;
    }
    let host = config.consent_host().to_string();
    if super::agent::access(app) == Access::Full {
        let task = start_task(app, handle, call_id, &query, &host, conversation_id);
        let outcome = run_search(app, &query, Some(config), target, &task.keep, &task.cancel).await;
        let alive = target.alive_in(app).await;
        let kept = task.keep.load(Ordering::SeqCst);
        let notes = close_task_notes(app, &task.id);
        match outcome {
            Outcome::Ok { text, sources } => {
                if finish_is_cancelled(alive, kept) {
                    record_cancelled(app, conversation_id, &query, &host).await;
                    finish_task(app, handle, &task.id, "cancelled");
                    return;
                }
                let rec = ok_record(&query, &host, &text, &sources, &notes);
                record(app, conversation_id, &rec, "ok").await;
                if alive {
                    let result = model_result(&query, &host, &text, &notes);
                    tools::send_result_to_session(app, Some(target), call_id, result).await;
                }
                finish_task(app, handle, &task.id, "done");
                if alive {
                    tools::emit_live(handle, json!({ "type": "live.tool.result", "tool_call_id": call_id, "name": TOOL_NAME, "ok": true, "summary": rec }));
                }
            }
            Outcome::Failed { message, log } => {
                app.log(handle, "warn", "live", log);
                if finish_is_cancelled(alive, kept) {
                    record_cancelled(app, conversation_id, &query, &host).await;
                    finish_task(app, handle, &task.id, "cancelled");
                    return;
                }
                let rec = error_record(&query, &host, &message);
                record(app, conversation_id, &rec, "error").await;
                if alive {
                    let result = json!({ "status": "error", "error": { "code": "search_failed", "detail": message }, "message": message });
                    tools::send_result_to_session(app, Some(target), call_id, result.clone()).await;
                }
                finish_task(app, handle, &task.id, "failed");
                if alive {
                    tools::emit_live(handle, json!({ "type": "live.tool.result", "tool_call_id": call_id, "name": TOOL_NAME, "ok": false, "summary": error_record(&query, &host, &message) }));
                }
            }
            Outcome::Cancelled => {
                record_cancelled(app, conversation_id, &query, &host).await;
                finish_task(app, handle, &task.id, "cancelled");
                if alive {
                    let result = json!({
                        "status": "cancelled",
                        "reason": "stopped",
                        "message": "这次联网搜索已被停止，没有搜到结果。请简短告诉用户已经停下，不要编造搜索结果。",
                    });
                    tools::send_result_to_session(app, Some(target), call_id, result).await;
                    tools::emit_live(handle, json!({
                        "type": "live.tool.result",
                        "tool_call_id": call_id,
                        "name": TOOL_NAME,
                        "ok": false,
                        "summary": cancelled_record(&query, &host),
                    }));
                }
            }
        }
        return;
    }
    let card_id = format!("confirm-{}", {
        let mut st = app.live.confirms.lock().unwrap_or_else(|p| p.into_inner());
        st.next_id += 1;
        st.next_id
    });
    let mut card = json!({
        "id": card_id,
        "tool": TOOL_NAME,
        "kind": "web_search",
        "requires_click": true,
        "query": query,
    });
    if !host.is_empty() {
        card["host"] = json!(host);
    }
    let payload = if host.is_empty() {
        json!({ "query": query, "conversation_id": conversation_id })
    } else {
        json!({ "query": query, "host": host, "conversation_id": conversation_id })
    };
    let pending = PendingConfirm {
        id: card_id.clone(),
        generation: confirm_gen,
        kind: "web_search".into(),
        tool_call_ids: vec![call_id.to_string()],
        signature: format!("web_search|{query}"),
        card,
        payload,
        session: Some(target.clone()),
        search: Some(config),
    };
    match tools::register_pending_ex(app, handle, pending) {
        Ok((registered_id, is_new)) => {
            // Only a newly registered card gets a pending history entry: an identical repeated call reuses
            // the card already on screen, so writing its own row would leave an unresolvable pending entry.
            if is_new {
                if let Some(cid) = conversation_id {
                    let text = if host.is_empty() { format!("确认联网搜索：{query}") } else { format!("确认联网搜索：{query}（{host}）") };
                    let params = if host.is_empty() { json!({ "query": query }) } else { json!({ "query": query, "host": host }) };
                    conversation::append_confirm_coded(app, cid, &registered_id, &text, TOOL_NAME, "confirm_web_search", params);
                }
            }
        }
        Err(ids) => {
            for id in ids {
                tools::send_result_to_session(app, Some(target), &id, json!({ "status": "cancelled", "reason": "user_barged_in" })).await;
            }
            return;
        }
    }
    let host_hint = if host.is_empty() { String::new() } else { format!("（搜索词会发给 {host}）") };
    let initial = json!({
        "status": "awaiting_confirmation",
        "requires_click": true,
        "tool": TOOL_NAME,
        "query": query,
        "message": format!("已生成确认联网搜索“{query}”{host_hint}的确认卡，现在还没有发出搜索请求。只有在这张卡显示在屏幕上并收到屏幕提示后，才针对它用一句短话问用户要不要联网搜索；它还没显示时不要用语音让用户批准，也不要调用 answer_confirm，更不要自己替用户决定。"),
    });
    tools::send_result_to_session(app, Some(target), call_id, initial).await;
}

/// Runs an approved search after the Live confirmation answered yes: re-reads the service first, then searches in the
/// background and reports the short answer material and structured sources.
#[allow(clippy::too_many_arguments)]
pub(super) async fn run_confirmed(
    app: Arc<App>,
    handle: AppHandle,
    target: Option<SessionTarget>,
    conversation_id: Option<String>,
    call_id: String,
    query: String,
    host: String,
    config: Option<search_backend::Config>,
) {
    let Some(target) = target else {
        record_cancelled(&app, conversation_id.as_deref(), &query, &host).await;
        return;
    };
    let task = start_task(&app, &handle, &call_id, &query, &host, conversation_id.as_deref());
    let outcome = run_search(&app, &query, config, &target, &task.keep, &task.cancel).await;
    let alive = target.alive_in(&app).await;
    let kept = task.keep.load(Ordering::SeqCst);
    let notes = close_task_notes(&app, &task.id);
    if finish_is_cancelled(alive, kept) {
        record_cancelled(&app, conversation_id.as_deref(), &query, &host).await;
        finish_task(&app, &handle, &task.id, "cancelled");
        return;
    }
    match outcome {
        Outcome::Ok { text, sources } => {
            let rec = ok_record(&query, &host, &text, &sources, &notes);
            record(&app, conversation_id.as_deref(), &rec, "ok").await;
            if alive {
                send_standalone(&app, &handle, Some(&target), standalone_content(&query, &host, &text, &notes)).await;
            }
            finish_task(&app, &handle, &task.id, "done");
            if alive {
                tools::emit_live(&handle, json!({ "type": "live.tool.result", "tool_call_id": call_id, "name": TOOL_NAME, "ok": true, "summary": rec }));
            }
        }
        Outcome::Failed { message, log } => {
            app.log(&handle, "warn", "live", log);
            let rec = error_record(&query, &host, &message);
            record(&app, conversation_id.as_deref(), &rec, "error").await;
            if alive {
                send_standalone(&app, &handle, Some(&target), format!("这次联网搜索没有发出或没有成功：{message} 请简短告诉用户原因，不要编造搜索结果。")).await;
            }
            finish_task(&app, &handle, &task.id, "failed");
            if alive {
                tools::emit_live(&handle, json!({
                    "type": "live.tool.result",
                    "tool_call_id": call_id,
                    "name": TOOL_NAME,
                    "ok": false,
                    "summary": { "status": "error", "query": query, "error": message },
                }));
            }
        }
        Outcome::Cancelled => {
            record_cancelled(&app, conversation_id.as_deref(), &query, &host).await;
            finish_task(&app, &handle, &task.id, "cancelled");
            if alive {
                let result = json!({
                    "status": "cancelled",
                    "reason": "stopped",
                    "message": "这次联网搜索已被停止，没有搜到结果。请简短告诉用户已经停下，不要编造搜索结果。",
                });
                tools::send_result_to_session(&app, Some(&target), &call_id, result).await;
                tools::emit_live(&handle, json!({ "type": "live.tool.result", "tool_call_id": call_id, "name": TOOL_NAME, "ok": false, "summary": cancelled_record(&query, &host) }));
            }
        }
    }
}

/// Records and announces a search that could not be sent or came back with a failure.
#[allow(clippy::too_many_arguments)]
pub(super) async fn report_failure(
    app: &Arc<App>,
    handle: &AppHandle,
    target: Option<&SessionTarget>,
    conversation_id: Option<&str>,
    call_id: &str,
    query: &str,
    host: &str,
    message: &str,
) {
    let rec = error_record(query, host, message);
    record(app, conversation_id, &rec, "error").await;
    send_standalone(app, handle, target, format!("这次联网搜索没有发出或没有成功：{message} 请简短告诉用户原因，不要编造搜索结果。")).await;
    tools::emit_live(handle, json!({
        "type": "live.tool.result",
        "tool_call_id": call_id,
        "name": TOOL_NAME,
        "ok": false,
        "summary": { "status": "error", "query": query, "error": message },
    }));
}

/// Re-checks the saved search service after the confirmation. With an API key saved, any provider or key change
/// refuses the call exactly like Chat Pi mode's check_config. With no key saved both before and after, the shared
/// search module handles the fallback; adding a key while the card waited changes what would be sent, so it refuses.
pub(crate) fn check_after_confirm(
    initial: Option<&search_backend::Config>,
    fresh: Option<search_backend::Config>,
) -> Result<Option<search_backend::Config>, (String, String)> {
    match (initial, fresh) {
        (Some(_), fresh) => chats::search_check_config(initial, fresh).map(Some),
        (None, None) => Ok(None),
        (None, Some(_)) => Err((
            "搜索服务已从本机搜索换成配置好的服务，这次调用没有发出。".to_string(),
            "A Live search was not sent: a search service was configured while the confirmation waited".to_string(),
        )),
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_sources_keeps_indented_numbered_snippet_lines_with_their_source() {
        let text = "1. 标题一\n   https://example.com/1\n   1. Install the update\n2. 标题二\n   https://example.com/2\n   摘要二";
        let sources = parse_sources(text);
        assert_eq!(sources.len(), 2, "{sources:?}");
        assert_eq!(sources[0]["snippet"], "1. Install the update");
        assert_eq!(sources[1]["title"], "标题二");
        assert_eq!(sources[1]["snippet"], "摘要二");
    }

    #[test]
    fn stored_search_record_is_bounded_valid_json_and_keeps_clickable_sources() {
        let big = "x".repeat(4000);
        // Long-but-valid URLs over the old 500-char cap must stay whole; an absurdly long one drops its source.
        let sources: Vec<Value> = (0..10)
            .map(|i| json!({ "title": format!("T{i} {}", "t".repeat(400)), "url": format!("https://example.com/{i}/{}", "u".repeat(800)), "snippet": big }))
            .chain(std::iter::once(json!({ "title": "huge", "url": format!("https://example.com/{}", "u".repeat(3000)), "snippet": "huge" })))
            .collect();
        let rec = ok_record("query", "api.search.brave.com", &format!("1. title\n   https://example.com/1\n   {big}"), &sources, &[]);
        let text = rec.to_string();
        assert!(text.len() < 60_000, "stored record must stay under the Live 64 KB limit: {}", text.len());
        let parsed: Value = serde_json::from_str(&text).expect("stored record stays valid JSON");
        let kept = parsed["sources"].as_array().unwrap();
        assert_eq!(kept.len(), 10);
        assert_eq!(kept[0]["snippet"].as_str().unwrap().chars().count(), MAX_SNIPPET_CHARS);
        let url0 = kept[0]["url"].as_str().unwrap();
        assert!(url0.chars().count() > 500 && url0.ends_with(&"u".repeat(800)), "a valid long URL is never cut: {url0}");
        assert_eq!(url0.chars().count(), format!("https://example.com/0/{}", "u".repeat(800)).chars().count());
        assert!(!kept.iter().any(|s| s["title"] == "huge"), "an absurdly long URL drops the source instead of truncating it");
    }

    #[test]
    fn model_search_result_stays_valid_json_and_keeps_every_note_when_text_is_huge() {
        let notes: Vec<String> = (0..8).map(|i| format!("note {i} {}", "长".repeat(290))).collect();
        assert!(notes.iter().all(|n| n.chars().count() <= MAX_NOTE_CHARS));
        let text = "\"quoted\"\
".repeat(1500);
        let v = model_result("query", "api.search.brave.com", &text, &notes);
        let s = v.to_string();
        assert!(s.chars().count() <= tools::MAX_TOOL_RESULT_CHARS, "complete JSON fits the tool-result cap: {}", s.chars().count());
        let parsed: Value = serde_json::from_str(&s).expect("tool result is still valid JSON");
        assert_eq!(parsed["status"], "ok");
        assert_eq!(parsed["notes"].as_array().unwrap().len(), 8, "all accepted notes stay whole");
        assert_eq!(parsed["notes"][7], notes[7]);
        assert!(parsed["text"].as_str().unwrap().chars().count() < MAX_MODEL_TEXT, "the text is shortened to fit the whole JSON response");
    }

    #[test]
    fn keep_flag_is_rechecked_after_observing_session_closure() {
        // Stale pre-await keep=false, session closed, but let-finish set keep=true before removing the session:
        // the waiter must not cancel.
        assert!(!search_should_stop(false, false, false, true), "a kept search survives a stale pre-read");
        assert!(search_should_stop(false, false, false, false), "a genuinely stopped search cancels");
        assert!(search_should_stop(true, true, true, true), "cancel always wins");
        assert!(!search_should_stop(false, true, false, true), "kept already true");
        assert!(!search_should_stop(false, false, true, false), "live session keeps running");
        assert!(!finish_is_cancelled(false, true), "kept completion is not recorded cancelled");
        assert!(finish_is_cancelled(false, false), "ended session without keep records cancelled");
        assert!(!finish_is_cancelled(true, false), "live session is not cancelled");
    }

    #[test]
    fn record_cancellation_and_confirm_checks_choose_the_safe_path() {
        assert!(check_after_confirm(None, None).unwrap().is_none());
        let old = search_backend::Config { provider: search_backend::Provider::Brave, key: "BSA-old".into() };
        let new = search_backend::Config { provider: search_backend::Provider::Brave, key: "BSA-new".into() };
        assert!(check_after_confirm(Some(&old), Some(new)).is_err());
        assert!(check_after_confirm(Some(&old), None).is_err());
        // Auto (no key) stays Auto and still searches; adding a keyed service while the card waited refuses.
        let auto = search_backend::Config::auto();
        assert!(check_after_confirm(Some(&auto), Some(search_backend::Config::auto())).unwrap().is_some());
        assert!(check_after_confirm(Some(&auto), Some(old)).is_err());
        assert!(check_after_confirm(None, Some(search_backend::Config::auto())).is_err());
        assert_eq!(auto.consent_host(), "www.bing.com, lite.duckduckgo.com, api.anysearch.com");
    }
}
