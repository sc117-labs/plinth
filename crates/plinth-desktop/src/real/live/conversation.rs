//! Saving and continuing Live conversations under `<profile>/live/conversations/<id>.json`.
//! Only text entries are stored (no audio, no frames; user turns come from the local speech captions).

use super::super::state::{now_ms, App, LogLine};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, OnceLock, Weak,
    },
};

fn coded(code: &str, detail: &str) -> String {
    json!({ "code": code, "params": { "detail": detail } }).to_string()
}

static NEXT_WRITE_SEQ: AtomicU64 = AtomicU64::new(1);

fn next_write_seq() -> u64 {
    NEXT_WRITE_SEQ.fetch_add(1, Ordering::Relaxed)
}

/// Serializes every read-modify-write of one conversation document in this process.
fn conversation_lock(app: &App, id: &str) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<String, Weak<Mutex<()>>>>> = OnceLock::new();
    let map = LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut map = map.lock().unwrap_or_else(|p| p.into_inner());
    map.retain(|_, weak| weak.strong_count() > 0);
    let key = format!("{}|{id}", conversations_dir(app).display());
    if let Some(existing) = map.get(&key).and_then(Weak::upgrade) {
        return existing;
    }
    let lock = Arc::new(Mutex::new(()));
    map.insert(key, Arc::downgrade(&lock));
    lock
}

pub fn conversations_dir(app: &App) -> PathBuf {
    app.ui_path.parent().unwrap_or_else(|| Path::new(".")).join("live").join("conversations")
}

pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 80 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

pub fn new_id(app: &App) -> String {
    format!("conv-{}-{}", now_ms(), app.seq.fetch_add(1, Ordering::SeqCst))
}

fn path_of(app: &App, id: &str) -> Result<PathBuf, String> {
    if !valid_id(id) {
        return Err(coded("live_history_invalid_id", "conversation id must be 1-80 letters, digits, - or _"));
    }
    Ok(conversations_dir(app).join(format!("{id}.json")))
}

fn atomic_write(dir: &Path, id: &str, doc: &Value) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| coded("live_history_save_failed", &e.to_string()))?;
    let path = dir.join(format!("{id}.json"));
    let bytes = serde_json::to_vec_pretty(doc).map_err(|e| coded("live_history_save_failed", &e.to_string()))?;
    let mut created = None;
    for _ in 0..8 {
        let tmp = dir.join(format!(".{id}.json.tmp-{}-{}", std::process::id(), next_write_seq()));
        match OpenOptions::new().write(true).create_new(true).open(&tmp) {
            Ok(f) => {
                created = Some((tmp, f));
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(coded("live_history_save_failed", &e.to_string())),
        }
    }
    let (tmp, mut f) = created.ok_or_else(|| coded("live_history_save_failed", "could not create a unique temporary file"))?;
    let written = (|| -> Result<(), String> {
        f.write_all(&bytes).map_err(|e| coded("live_history_save_failed", &e.to_string()))?;
        f.sync_all().ok();
        Ok(())
    })();
    drop(f);
    if let Err(e) = written {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    replace_file(dir, id, &tmp, &path)
}

/// Replaces the document without ever deleting the previous copy before the new one is in place.
fn replace_file(dir: &Path, id: &str, tmp: &Path, path: &Path) -> Result<(), String> {
    match fs::rename(tmp, path) {
        Ok(()) => return Ok(()),
        Err(first) => {
            if !path.exists() {
                let _ = fs::remove_file(tmp);
                return Err(coded("live_history_save_failed", &first.to_string()));
            }
            // Some filesystems refuse replacing an existing file with rename. Move the old
            // document aside, install the replacement, then remove the backup only on success.
            let backup = dir.join(format!(".{id}.json.bak-{}-{}", std::process::id(), next_write_seq()));
            if let Err(move_err) = fs::rename(path, &backup) {
                let _ = fs::remove_file(tmp);
                return Err(coded("live_history_save_failed", &format!("{first}; {move_err}")));
            }
            match fs::rename(tmp, path) {
                Ok(()) => {
                    let _ = fs::remove_file(&backup);
                    Ok(())
                }
                Err(second) => {
                    let _ = fs::rename(&backup, path);
                    let _ = fs::remove_file(tmp);
                    Err(coded("live_history_save_failed", &second.to_string()))
                }
            }
        }
    }
}

fn log_save_failure(app: &App, id: &str, err: &str) {
    let detail = serde_json::from_str::<Value>(err)
        .ok()
        .and_then(|v| v["params"]["detail"].as_str().map(str::to_string))
        .unwrap_or_else(|| err.to_string());
    let line = LogLine {
        ts_ms: now_ms(),
        level: "error",
        source: "live",
        text: format!("Live conversation save failed for {id}: {detail}"),
    };
    let mut logs = app.logs.lock().unwrap_or_else(|p| p.into_inner());
    logs.push_back(line);
    while logs.len() > 800 {
        logs.pop_front();
    }
}

pub fn read_doc(app: &App, id: &str) -> Result<Value, String> {
    let path = path_of(app, id)?;
    let text = fs::read_to_string(&path).map_err(|_| coded("live_history_not_found", id))?;
    let v: Value = serde_json::from_str(&text).map_err(|e| coded("live_history_invalid_data", &e.to_string()))?;
    if !v.is_object() || v["id"].as_str() != Some(id) || !v["entries"].is_array() {
        return Err(coded("live_history_invalid_data", id));
    }
    Ok(v)
}

pub fn create_doc(id: &str) -> Value {
    let now = now_ms();
    // an empty title is a conversation nothing has named yet: the page writes its own words for it
    json!({ "id": id, "created_ms": now, "updated_ms": now, "title": "", "entries": [] })
}

/// Creates an empty conversation file if it does not exist yet; returns the document.
pub fn ensure_doc(app: &App, id: &str) -> Result<Value, String> {
    path_of(app, id)?;
    let lock = conversation_lock(app, id);
    let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());
    ensure_doc_unlocked(app, id)
}

fn ensure_doc_unlocked(app: &App, id: &str) -> Result<Value, String> {
    match read_doc(app, id) {
        Ok(doc) => Ok(doc),
        Err(e) if e.contains("live_history_not_found") => {
            let doc = create_doc(id);
            let path = path_of(app, id)?;
            let dir = path.parent().unwrap_or_else(|| Path::new("."));
            if let Err(err) = atomic_write(dir, id, &doc) {
                log_save_failure(app, id, &err);
                return Err(err);
            }
            Ok(doc)
        }
        Err(e) => Err(e),
    }
}

/// Loads an existing conversation named by the user, or returns a fresh id (not saved yet).
pub fn load_or_new(app: &App, requested: Option<&str>) -> Result<(String, Option<Value>), String> {
    if let Some(id) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        let doc = read_doc(app, id)?;
        return Ok((id.to_string(), Some(doc)));
    }
    Ok((new_id(app), None))
}

pub fn list(app: &App) -> Value {
    let dir = conversations_dir(app);
    let mut rows: Vec<Value> = Vec::new();
    if let Ok(rd) = fs::read_dir(&dir) {
        for e in rd.flatten() {
            let path = e.path();
            if path.extension().and_then(|x| x.to_str()) != Some("json") {
                continue;
            }
            let Some(id) = path.file_stem().and_then(|x| x.to_str()) else { continue };
            if !valid_id(id) {
                continue;
            }
            let Ok(text) = fs::read_to_string(&path) else { continue };
            let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
            if !v.is_object() || v["id"].as_str() != Some(id) || !v["entries"].is_array() {
                continue;
            }
            rows.push(json!({
                "id": id,
                "title": v["title"].as_str().filter(|t| *t != LEGACY_UNNAMED).unwrap_or(""),
                "updated_ms": v["updated_ms"].as_u64().unwrap_or(0),
                "count": v["entries"].as_array().map(|a| a.len()).unwrap_or(0),
            }));
        }
    }
    rows.sort_by(|a, b| {
        b["updated_ms"].as_u64().cmp(&a["updated_ms"].as_u64())
            .then_with(|| b["id"].as_str().cmp(&a["id"].as_str()))
    });
    Value::Array(rows)
}

pub fn get(app: &App, id: &str) -> Result<Value, String> {
    read_doc(app, id)
}

pub fn delete(app: &App, id: &str) -> Result<Value, String> {
    let path = path_of(app, id)?;
    let lock = conversation_lock(app, id);
    let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());
    fs::remove_file(&path).map_err(|_| coded("live_history_not_found", id))?;
    Ok(json!({ "ok": true, "id": id }))
}

/// What files written before titles became empty carry.
const LEGACY_UNNAMED: &str = "新的对话";

fn title_from(text: &str) -> String {
    let one: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let t: String = one.chars().take(28).collect();
    if t.trim().is_empty() { String::new() } else { t }
}

pub fn append_entry(app: &App, id: &str, kind: &str, text: &str, tool: Option<&str>, status: Option<&str>) -> Option<Value> {
    append_coded(app, id, kind, text, tool, status, "", Value::Null)
}

/// An entry with a `code` and `params` next to its Chinese `text`: the page writes the sentence in the user's language from them,
/// while `text` stays what the voice model's recap reads (and what older pages show).
#[allow(clippy::too_many_arguments)]
pub fn append_coded(app: &App, id: &str, kind: &str, text: &str, tool: Option<&str>, status: Option<&str>, code: &str, params: Value) -> Option<Value> {
    append_entry_inner(app, id, kind, text, tool, status, None, code, params)
}

/// Adds a pending confirmation entry carrying the card id it belongs to.
pub fn append_confirm(app: &App, id: &str, card_id: &str, text: &str, tool: &str) -> Option<Value> {
    append_confirm_coded(app, id, card_id, text, tool, "", Value::Null)
}

#[allow(clippy::too_many_arguments)]
pub fn append_confirm_coded(app: &App, id: &str, card_id: &str, text: &str, tool: &str, code: &str, params: Value) -> Option<Value> {
    append_entry_inner(app, id, "confirm", text, Some(tool), Some("pending"), Some(card_id), code, params)
}

#[allow(clippy::too_many_arguments)]
fn append_entry_inner(
    app: &App, id: &str, kind: &str, text: &str, tool: Option<&str>, status: Option<&str>, card_id: Option<&str>, code: &str, params: Value,
) -> Option<Value> {
    path_of(app, id).ok()?;
    let lock = conversation_lock(app, id);
    let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());
    let mut doc = read_doc(app, id).ok()?;
    let now = now_ms();
    let mut entry = serde_json::Map::new();
    entry.insert("kind".into(), json!(kind));
    entry.insert("text".into(), json!(text));
    entry.insert("at_ms".into(), json!(now));
    if !code.is_empty() {
        entry.insert("code".into(), json!(code));
        if !params.is_null() {
            entry.insert("params".into(), params);
        }
    }
    if let Some(t) = tool.filter(|t| !t.is_empty()) {
        entry.insert("tool".into(), json!(t));
    }
    if let Some(s) = status.filter(|s| !s.is_empty()) {
        entry.insert("status".into(), json!(s));
    }
    if let Some(card_id) = card_id.filter(|c| !c.is_empty()) {
        entry.insert("card_id".into(), json!(card_id));
    }
    let entry = Value::Object(entry);
    if let Some(entries) = doc["entries"].as_array_mut() {
        entries.push(entry.clone());
    }
    doc["updated_ms"] = json!(now);
    if kind == "assistant" {
        let title = doc["title"].as_str().unwrap_or("");
        if title.is_empty() || title == LEGACY_UNNAMED {
            doc["title"] = json!(title_from(text));
        }
    }
    match save_doc(app, id, &doc) {
        Ok(()) => Some(entry),
        Err(_) => None,
    }
}

fn save_doc(app: &App, id: &str, doc: &Value) -> Result<(), String> {
    let path = path_of(app, id)?;
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    if let Err(err) = fs::create_dir_all(dir) {
        let err = coded("live_history_save_failed", &err.to_string());
        log_save_failure(app, id, &err);
        return Err(err);
    }
    match atomic_write(dir, id, doc) {
        Ok(()) => Ok(()),
        Err(err) => {
            log_save_failure(app, id, &err);
            Err(err)
        }
    }
}

/// Updates the pending confirmation entry belonging to this card id to confirmed/declined/expired.
pub fn resolve_confirm(app: &App, id: &str, card_id: &str, status: &str) -> bool {
    if card_id.is_empty() {
        return false;
    }
    if path_of(app, id).is_err() {
        return false;
    }
    let lock = conversation_lock(app, id);
    let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());
    let Ok(mut doc) = read_doc(app, id) else { return false; };
    let now = now_ms();
    let mut changed = false;
    if let Some(entries) = doc["entries"].as_array_mut() {
        for entry in entries.iter_mut().rev() {
            if entry["kind"] == "confirm" && entry["status"] == "pending"
                && entry["card_id"].as_str() == Some(card_id)
            {
                entry["status"] = json!(status);
                entry["at_ms"] = json!(now);
                changed = true;
                break;
            }
        }
    }
    if changed {
        doc["updated_ms"] = json!(now);
        save_doc(app, id, &doc).is_ok()
    } else {
        false
    }
}

/// Adds or updates the latest deploy entry so the conversation keeps the final deploy state,
/// settings, port/load time or error for the recap and for the history view.
pub fn record_deploy(app: &App, id: &str, status: &str, text: &str, tool_params: Option<&Value>) {
    record_deploy_coded(app, id, status, text, tool_params, "", Value::Null);
}

pub fn record_deploy_coded(app: &App, id: &str, status: &str, text: &str, tool_params: Option<&Value>, code: &str, params: Value) {
    if path_of(app, id).is_err() {
        return;
    }
    let lock = conversation_lock(app, id);
    let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());
    let Ok(mut doc) = ensure_doc_unlocked(app, id) else { return; };
    let now = now_ms();
    let mut updated = false;
    if let Some(entries) = doc["entries"].as_array_mut() {
        if let Some(entry) = entries.iter_mut().rev().find(|e| e["kind"] == "deploy") {
            entry["status"] = json!(status);
            entry["text"] = json!(text);
            entry["at_ms"] = json!(now);
            if !code.is_empty() {
                entry["code"] = json!(code);
                entry["params"] = params.clone();
            }
            if let Some(p) = tool_params.filter(|p| !p.is_null()) {
                entry["tool"] = json!(p);
            }
            updated = true;
        }
    }
    if !updated {
        if let Some(entries) = doc["entries"].as_array_mut() {
            let mut e = serde_json::Map::new();
            e.insert("kind".into(), json!("deploy"));
            e.insert("text".into(), json!(text));
            e.insert("at_ms".into(), json!(now));
            e.insert("status".into(), json!(status));
            if !code.is_empty() {
                e.insert("code".into(), json!(code));
                e.insert("params".into(), params.clone());
            }
            if let Some(p) = tool_params.filter(|p| !p.is_null()) {
                e.insert("tool".into(), json!(p));
            }
            entries.push(Value::Object(e));
        }
    }
    doc["updated_ms"] = json!(now);
    let _ = save_doc(app, id, &doc);
}

/// Short recap (about 2500 characters): deploy state first, then recent tool results, recent user utterances and
/// assistant turns. Used both when continuing a conversation and for context_full renewal.
pub fn build_recap(doc: &Value) -> String {
    let entries = doc["entries"].as_array().cloned().unwrap_or_default();
    if entries.is_empty() {
        return String::new();
    }
    const LIMIT: usize = 2500;
    let mut out = String::new();
    let mut push = |out: &mut String, block: &str| {
        if out.chars().count() >= LIMIT {
            return;
        }
        let remaining = LIMIT - out.chars().count();
        if !out.is_empty() {
            out.push('\n');
        }
        if block.chars().count() <= remaining {
            out.push_str(block);
        } else {
            for (i, c) in block.chars().enumerate() {
                if i >= remaining.saturating_sub(1) {
                    out.push('…');
                    break;
                }
                out.push(c);
            }
        }
    };
    let deploy = entries.iter().rev().find(|e| e["kind"] == "deploy");
    if let Some(d) = deploy {
        let status = d["status"].as_str().unwrap_or("");
        let text = d["text"].as_str().unwrap_or("");
        push(&mut out, &format!("部署情况（最新）：{}\n状态：{}", text, status));
    }
    let mut tools = Vec::new();
    for e in entries.iter().rev().filter(|e| e["kind"] == "tool") {
        let tool = e["tool"].as_str().unwrap_or("");
        let status = e["status"].as_str().unwrap_or("");
        let text: String = e["text"].as_str().unwrap_or("").chars().take(240).collect();
        tools.push(format!("- {}{}{}", if tool.is_empty() { "工具".to_string() } else { tool.to_string() }, if status.is_empty() { String::new() } else { format!(" [{}]", status) }, format!("：{}", text)));
        if tools.len() >= 10 {
            break;
        }
    }
    if !tools.is_empty() {
        tools.reverse();
        push(&mut out, &format!("最近工具结果：\n{}", tools.join("\n")));
    }
    let mut user_turns = Vec::new();
    for e in entries.iter().rev().filter(|e| e["kind"] == "user") {
        let text: String = e["text"].as_str().unwrap_or("").chars().take(240).collect();
        if !text.trim().is_empty() {
            user_turns.push(format!("- {}", text));
        }
        if user_turns.len() >= 10 {
            break;
        }
    }
    if !user_turns.is_empty() {
        user_turns.reverse();
        push(&mut out, &format!("最近用户说：\n{}", user_turns.join("\n")));
    }
    let mut turns = Vec::new();
    for e in entries.iter().rev().filter(|e| e["kind"] == "assistant") {
        let text: String = e["text"].as_str().unwrap_or("").chars().take(280).collect();
        if !text.trim().is_empty() {
            turns.push(format!("- {}", text));
        }
        if turns.len() >= 10 {
            break;
        }
    }
    if !turns.is_empty() {
        turns.reverse();
        push(&mut out, &format!("最近回答：\n{}", turns.join("\n")));
    }
    if out.is_empty() {
        let _ = &mut push;
    }
    out
}

pub fn recap_for(app: &App, id: &str) -> Option<String> {
    let doc = read_doc(app, id).ok()?;
    let r = build_recap(&doc);
    (!r.trim().is_empty()).then_some(r)
}
