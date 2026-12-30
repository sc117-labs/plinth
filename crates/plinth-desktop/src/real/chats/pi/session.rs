//! Building a Pi v3 session from what the conversation store holds. The store is the only record: every new Pi
//! process (after a stop, a branch change, an edit or a restart of Plinth) gets a fresh session file written here
//! from the store's current branch, and never reads a previous Pi session as its source of truth.

use base64::prelude::{Engine, BASE64_STANDARD};
use plinth_chatstore::{ChatStore, ConversationId, FileRef, Message, MessageRound, RequestPath, Role, Status, Summary, Target, ToolCall, ToolStatus};
use plinth_engines::attachments::{self, Kind};
use serde_json::{json, Value};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_SESSION: AtomicU64 = AtomicU64::new(1);

/// What a rebuilt session has. `entries` excludes the header line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Rebuilt {
    pub entries: usize,
    pub leaf: String,
}

/// What one user message carries for Pi: text (with text files folded into it) and pictures in Pi's image shape.
pub(super) struct Prompt {
    pub text: String,
    pub images: Vec<Value>,
}

/// The text of a user message with its text files appended, and its pictures as `{type:"image", data, mimeType}`.
pub(super) fn prompt_of(store: &ChatStore, message: &Message) -> plinth_chatstore::Result<Prompt> {
    let mut text = message.content.clone();
    let mut images = Vec::new();
    for file in &message.files {
        let bytes = store.read_file(&file.hash)?;
        match attachments::kind_of(&file.name, &file.mime) {
            Some(Kind::Text) => {
                text.push_str("\n\n");
                text.push_str(&attachments::text_context(&file.name, &String::from_utf8_lossy(&bytes)));
            }
            Some(Kind::Image) => {
                let mime = image_mime(file);
                images.push(json!({
                    "type": "image",
                    "data": BASE64_STANDARD.encode(&bytes),
                    "mimeType": mime,
                }));
            }
            None => {}
        }
    }
    Ok(Prompt { text, images })
}

fn image_mime(file: &FileRef) -> String {
    let mime = attachments::media_type(&file.mime);
    if attachments::IMAGE_MEDIA_TYPES.contains(&mime.as_str()) {
        return mime;
    }
    let ext = file.name.rsplit('.').next().unwrap_or_default().to_ascii_lowercase();
    if ext.is_empty() {
        "application/octet-stream".into()
    } else {
        format!("image/{}", if ext == "jpg" { "jpeg" } else { &ext })
    }
}

/// The part of a request path that becomes the rebuilt session: the summary (if any) and every message before
/// the new user prompt. `prompt` is the last message of `path` for a new turn; when rebuilding after a finished
/// turn there is no new prompt and the whole path is history.
pub(super) fn history_without_prompt<'a>(path: &'a RequestPath, prompt: Option<&Message>) -> History<'a> {
    let messages = match prompt {
        Some(p) if path.messages.last().is_some_and(|m| m.id == p.id) => &path.messages[..path.messages.len() - 1],
        _ => &path.messages[..],
    };
    History { summary: path.summary.as_ref(), covered: &path.covered, messages }
}

pub(super) struct History<'a> {
    pub summary: Option<&'a Summary>,
    pub covered: &'a [Message],
    pub messages: &'a [Message],
}

/// A stable key for the store-side history. Reusing a live Pi process is only allowed while this key is the same
/// as the one recorded after the previous finished turn; any edit, branch, delete, summary, target or workspace
/// change makes a new key and the next turn rebuilds a fresh process and session from the store.
pub(super) fn history_key(history: &History<'_>, target: &Target, workspace: &Path) -> String {
    json!({
        "summary": history.summary.map(|s| json!([s.covers_to.0, s.content])),
        "covered": history.covered.iter().map(message_key).collect::<Vec<_>>(),
        "messages": history.messages.iter().map(message_key).collect::<Vec<_>>(),
        "target": target,
        "workspace": workspace.to_string_lossy(),
    })
    .to_string()
}

fn message_key(m: &Message) -> Value {
    json!({
        "id": m.id.0,
        "parent": m.parent.map(|p| p.0),
        "role": m.role,
        "status": m.status,
        "content": m.content,
        "thinking": m.thinking,
        "model": m.model,
        "files": m.files.iter().map(|f| json!([f.hash, f.name, f.mime, f.size])).collect::<Vec<_>>(),
        "tools": m.tools.iter().map(|t| json!([t.seq, t.round, t.at, t.call_id, t.tool, t.function_name, t.arguments, t.status, t.result, t.is_error, t.extra])).collect::<Vec<_>>(),
    })
}

/// Writes a complete v3 session file and checks what was written by reading it back.
pub(super) fn write_session(
    store: &ChatStore,
    conversation: ConversationId,
    history: &History<'_>,
    target: &Target,
    cwd: &Path,
    path: &Path,
) -> plinth_chatstore::Result<Rebuilt> {
    let mut lines: Vec<Value> = Vec::new();
    let now = iso8601(plinth_chatstore::now_ms());
    let session_id = format!("plinth-{:x}-{:x}-{:x}", plinth_chatstore::now_ms(), std::process::id(), NEXT_SESSION.fetch_add(1, Ordering::Relaxed));
    lines.push(json!({
        "type": "session",
        "version": 3,
        "id": session_id,
        "timestamp": now,
        "cwd": cwd.to_string_lossy(),
    }));

    let mut next = 0u64;
    let next_id = |parent: Option<&str>, next: &mut u64| -> (String, Option<String>, String) {
        *next += 1;
        let id = format!("{:08x}", *next);
        (id, parent.map(str::to_string), iso8601(plinth_chatstore::now_ms()))
    };
    let mut parent: Option<String> = None;

    // A compaction entry replacing everything the summary stands for. `firstKeptEntryId` names itself (Pi's
    // retain-none convention), so every kept message follows the summary and the older ones are not replayed.
    if let Some(summary) = history.summary {
        let (id, p, ts) = next_id(parent.as_deref(), &mut next);
        lines.push(json!({
            "type": "compaction",
            "id": id,
            "parentId": p,
            "timestamp": ts,
            "summary": summary.content,
            "firstKeptEntryId": id,
            "tokensBefore": 0,
        }));
        parent = Some(id);
    }

    let mut message_entries = 0usize;
    for m in history.messages {
        match m.role {
            Role::User => {
                let prompt = prompt_of(store, m)?;
                let content = if prompt.images.is_empty() {
                    json!(prompt.text)
                } else {
                    let mut blocks = Vec::new();
                    if !prompt.text.is_empty() {
                        blocks.push(json!({ "type": "text", "text": prompt.text }));
                    }
                    blocks.extend(prompt.images);
                    json!(blocks)
                };
                let (id, p, ts) = next_id(parent.as_deref(), &mut next);
                let id_copy = id.clone();
                lines.push(session_message(id, p, ts, json!({
                    "role": "user",
                    "content": content,
                    "timestamp": m.created_at.max(0),
                })));
                parent = Some(id_copy);
                message_entries += 1;
            }
            Role::Assistant => {
                if !m.is_sent() {
                    continue;
                }
                let rounds = store.rounds(conversation, m.id).unwrap_or_default();
                let parts = assistant_parts(m, &rounds, target);
                for part in parts {
                    let (id, p, ts) = next_id(parent.as_deref(), &mut next);
                    let id_copy = id.clone();
                    lines.push(session_message(id, p, ts, part));
                    parent = Some(id_copy);
                    message_entries += 1;
                }
            }
        }
    }

    let leaf = parent.clone().unwrap_or_default();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|_| plinth_chatstore::Error::Database(0))?;
    }
    let mut file = std::fs::File::create(path).map_err(|_| plinth_chatstore::Error::Database(0))?;
    for line in &lines {
        let text = serde_json::to_string(line).map_err(|_| plinth_chatstore::Error::Invalid("the Pi session cannot be written"))?;
        file.write_all(text.as_bytes()).map_err(|_| plinth_chatstore::Error::Database(0))?;
        file.write_all(b"\n").map_err(|_| plinth_chatstore::Error::Database(0))?;
    }
    file.flush().map_err(|_| plinth_chatstore::Error::Database(0))?;
    drop(file);

    check_session(path, message_entries, &leaf)?;
    Ok(Rebuilt { entries: lines.len() - 1, leaf })
}

/// Reads the file back and checks the invariants the host relies on: v3 header, a single parent chain ending at
/// the leaf we recorded, unique ids, and no entry without its parent.
fn check_session(path: &Path, expected_messages: usize, expected_leaf: &str) -> plinth_chatstore::Result<()> {
    let raw = std::fs::read_to_string(path).map_err(|_| plinth_chatstore::Error::Database(0))?;
    let mut lines = raw.lines().filter(|l| !l.trim().is_empty());
    let header: Value = lines.next().and_then(|l| serde_json::from_str(l).ok()).ok_or(plinth_chatstore::Error::Invalid("the rebuilt Pi session has no header"))?;
    if header["type"] != "session" || header["version"] != 3 || header["id"].as_str().is_none() || header["cwd"].as_str().is_none() {
        return Err(plinth_chatstore::Error::Invalid("the rebuilt Pi session header is not version 3"));
    }
    let mut ids = std::collections::HashSet::new();
    let mut prev: Option<String> = None;
    let mut messages = 0usize;
    let mut last = String::new();
    for line in lines {
        let entry: Value = serde_json::from_str(line).map_err(|_| plinth_chatstore::Error::Invalid("the rebuilt Pi session has a bad line"))?;
        let id = entry["id"].as_str().ok_or(plinth_chatstore::Error::Invalid("a rebuilt session entry has no id"))?;
        if !ids.insert(id.to_string()) {
            return Err(plinth_chatstore::Error::Invalid("a rebuilt session entry id appears twice"));
        }
        match (entry["parentId"].as_str(), prev.as_deref()) {
            (Some(p), Some(prev)) if p == prev => {}
            (None, None) if entry["type"] == "compaction" || entry["type"] == "message" => {}
            _ => return Err(plinth_chatstore::Error::Invalid("the rebuilt session is not one parent chain")),
        }
        match entry["type"].as_str().ok_or(plinth_chatstore::Error::Invalid("a rebuilt session entry has no type"))? {
            "message" => {
                if entry["message"]["role"].as_str().is_none() {
                    return Err(plinth_chatstore::Error::Invalid("a rebuilt session message has no role"));
                }
                messages += 1;
            }
            "compaction" => {
                if entry["summary"].as_str().is_none() || entry["firstKeptEntryId"].as_str().is_none() {
                    return Err(plinth_chatstore::Error::Invalid("a rebuilt compaction has no summary"));
                }
            }
            _ => return Err(plinth_chatstore::Error::Invalid("a rebuilt session entry has an unknown type")),
        }
        last = id.to_string();
        prev = Some(id.to_string());
    }
    if messages != expected_messages || last != expected_leaf {
        return Err(plinth_chatstore::Error::Invalid("the rebuilt session did not read back the same chain"));
    }
    Ok(())
}

fn session_message(id: String, parent: Option<String>, timestamp: String, message: Value) -> Value {
    json!({ "type": "message", "id": id, "parentId": parent, "timestamp": timestamp, "message": message })
}

/// One session message entry per round of the stored reply, followed by one toolResult entry per stored tool call.
fn assistant_parts(m: &Message, rounds: &[MessageRound], target: &Target) -> Vec<Value> {
    let content_len = m.content.encode_utf16().count() as i64;
    let mut rounds: Vec<MessageRound> = rounds.to_vec();
    if rounds.is_empty() {
        rounds.push(MessageRound { round: 0, at: 0, reasoning: m.thinking.clone(), reasoning_field: plinth_chatstore::ReasoningField::Thinking, extras: None });
    }
    let mut entries = Vec::new();
    for (i, r) in rounds.iter().enumerate() {
        let start = r.at.clamp(0, content_len);
        let end = rounds.get(i + 1).map_or(content_len, |n| n.at.clamp(start, content_len));
        let text = utf16_slice(&m.content, start, end);
        let mut blocks = Vec::new();
        if !r.reasoning.is_empty() {
            blocks.push(json!({ "type": "thinking", "thinking": r.reasoning }));
        }
        if !text.is_empty() {
            blocks.push(json!({ "type": "text", "text": text }));
        }
        let round_calls: Vec<&ToolCall> = m.tools.iter().filter(|t| t.round == r.round).collect();
        for call in &round_calls {
            let arguments = serde_json::from_str::<Value>(&call.arguments).ok().filter(|v| v.is_object()).unwrap_or_else(|| json!({}));
            let name = if call.tool.is_empty() { &call.function_name } else { &call.tool };
            blocks.push(json!({ "type": "toolCall", "id": call.call_id, "name": name, "arguments": arguments }));
        }
        if blocks.is_empty() && round_calls.is_empty() {
            continue;
        }
        let has_calls = !round_calls.is_empty();
        let stop = if has_calls {
            "toolUse"
        } else {
            match (m.status, m.finish_reason.as_deref()) {
                (Status::Stopped, _) => "aborted",
                (Status::Failed | Status::Interrupted, _) => "error",
                (_, Some("length")) => "length",
                _ => "stop",
            }
        };
        let mut message = json!({
            "role": "assistant",
            "content": blocks,
            "api": "openai-completions",
            "provider": "plinth-host",
            "model": target.model,
            "usage": usage_of(m),
            "stopReason": stop,
            "timestamp": m.created_at.max(0),
        });
        if stop == "error" {
            message["errorMessage"] = json!("the saved reply did not finish");
        }
        entries.push(message);
        for call in &round_calls {
            let name = if call.tool.is_empty() { &call.function_name } else { &call.tool };
            let failed = call.is_error || matches!(call.status, ToolStatus::Failed | ToolStatus::Denied | ToolStatus::Interrupted | ToolStatus::Stopped);
            let result = call.result.clone().unwrap_or_default();
            let content = call
                .extra
                .as_ref()
                .and_then(|extra| extra.get("plinth_tool_content"))
                .and_then(Value::as_array)
                .map(|blocks| Value::Array(blocks.clone()))
                .unwrap_or_else(|| json!([{ "type": "text", "text": result }]));
            entries.push(json!({
                "role": "toolResult",
                "toolCallId": call.call_id,
                "toolName": name,
                "content": content,
                "isError": failed,
                "timestamp": m.created_at.max(0),
            }));
        }
    }
    entries
}

fn usage_of(m: &Message) -> Value {
    let u = m.usage.as_ref();
    let input = u.and_then(|v| v.get("prompt_tokens")).and_then(Value::as_u64).unwrap_or(0);
    let output = u.and_then(|v| v.get("completion_tokens")).and_then(Value::as_u64).unwrap_or(0);
    let total = u.and_then(|v| v.get("total_tokens")).and_then(Value::as_u64).unwrap_or(input + output);
    json!({
        "input": input,
        "output": output,
        "cacheRead": 0,
        "cacheWrite": 0,
        "totalTokens": total,
        "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0 },
    })
}

fn utf16_slice(s: &str, start: i64, end: i64) -> String {
    let mut out = String::new();
    let mut pos = 0i64;
    for ch in s.chars() {
        let len = ch.len_utf16() as i64;
        if pos + len > start && pos < end {
            out.push(ch);
        }
        pos += len;
        if pos >= end {
            break;
        }
    }
    out
}

/// Unix milliseconds as ISO 8601 UTC, without a date crate.
fn iso8601(ms: i64) -> String {
    let ms = ms.max(0);
    let (secs, millis) = (ms / 1000, ms % 1000);
    let days = secs / 86_400;
    let rem = secs % 86_400;
    let (h, m, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    format!("{year:04}-{month:02}-{d:02}T{h:02}:{m:02}:{s:02}.{millis:03}Z")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_slices_keep_astral_characters_whole() {
        assert_eq!(utf16_slice("a😀b", 0, 1), "a");
        assert_eq!(utf16_slice("a😀b", 1, 3), "😀");
        assert_eq!(utf16_slice("a😀b", 3, 4), "b");
        assert_eq!(utf16_slice("a😀b", 0, 4), "a😀b");
    }

    #[test]
    fn iso_dates_are_utc_iso8601() {
        assert_eq!(iso8601(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso8601(1_700_000_000_123), "2023-11-14T22:13:20.123Z");
    }

    #[test]
    fn rebuilt_sessions_keep_the_store_summary_rounds_tool_calls_and_results() {
        use plinth_chatstore::{Finish, NewConversation, Status, TargetKind, ToolCall, ToolStatus, TurnOp, TurnRequest};
        let dir = tempfile::tempdir().unwrap();
        let (store, _) = ChatStore::open(dir.path()).unwrap();
        let target = Target { kind: TargetKind::Local, service_id: None, model: "local/m/m.gguf".into(), instance_alias: Some("m".into()), host: None };
        let c = store.create(NewConversation { title: "t".into(), target: Some(target.clone()), settings: json!({ "mode": "pi" }) }).unwrap().id;
        let t1 = store.begin_turn(TurnRequest { conversation: c, parent: None, expected_version: 1, op: TurnOp::Send { content: "first".into(), files: vec![] } }).unwrap();
        store.finish(t1.reply, Finish { status: Status::Done, content: Some("answer one".into()), ..Finish::new(Status::Done) }).unwrap();
        let v = store.get(c).unwrap().version;
        let t2 = store.begin_turn(TurnRequest { conversation: c, parent: Some(t1.reply), expected_version: v, op: TurnOp::Send { content: "second".into(), files: vec![] } }).unwrap();
        store.save_round(t2.reply, &MessageRound { round: 0, at: 0, reasoning: "thought about tools".into(), reasoning_field: plinth_chatstore::ReasoningField::Thinking, extras: None }).unwrap();
        store.add_tool_call(t2.reply, &ToolCall { seq: 0, round: 0, at: 0, call_id: "call_1".into(), server: "file".into(), tool: "read".into(), function_name: "read".into(), arguments: "{\"path\":\"a\"}".into(), status: ToolStatus::Done, result: Some("contents".into()), is_error: false, ms: Some(2), extra: None }).unwrap();
        store.finish(t2.reply, Finish { status: Status::Done, content: Some("part0part1".into()), thinking: Some("thought about tools".into()), ..Finish::new(Status::Done) }).unwrap();
        let v = store.add_summary(c, t1.reply, "earlier notes", None).unwrap();
        let t3 = store.begin_turn(TurnRequest { conversation: c, parent: Some(t2.reply), expected_version: v, op: TurnOp::Send { content: "third".into(), files: vec![] } }).unwrap();
        let hist = history_without_prompt(&t3.request, t3.request.messages.last());
        assert_eq!(hist.summary.unwrap().content, "earlier notes");
        assert_eq!(hist.messages.len(), 2, "kept branch without the new prompt");
        let file = dir.path().join("sessions").join("rebuild.jsonl");
        let rebuilt = write_session(&store, c, &hist, &target, dir.path(), &file).unwrap();
        assert_eq!(rebuilt.entries, 4);
        let lines: Vec<Value> = std::fs::read_to_string(&file).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(lines[0]["type"], "session");
        assert_eq!(lines[0]["version"], 3);
        assert_eq!(lines[0]["cwd"], json!(dir.path().to_string_lossy()));
        assert_eq!(lines[1]["type"], "compaction");
        assert_eq!(lines[1]["summary"], "earlier notes");
        assert_eq!(lines[1]["firstKeptEntryId"], lines[1]["id"]);
        assert_eq!(lines[2]["message"]["role"], "user");
        assert_eq!(lines[2]["message"]["content"], "second");
        let assistant = &lines[3]["message"];
        assert_eq!(assistant["role"], "assistant");
        assert_eq!(assistant["stopReason"], "toolUse");
        assert_eq!(assistant["content"][0], json!({ "type": "thinking", "thinking": "thought about tools" }));
        assert_eq!(assistant["content"][1], json!({ "type": "text", "text": "part0part1" }));
        assert_eq!(assistant["content"][2]["type"], "toolCall");
        assert_eq!((assistant["content"][2]["id"].as_str(), assistant["content"][2]["name"].as_str()), (Some("call_1"), Some("read")));
        assert_eq!(assistant["content"][2]["arguments"], json!({ "path": "a" }));
        let result = &lines[4]["message"];
        assert_eq!((result["role"].as_str(), result["toolCallId"].as_str(), result["isError"].as_bool()), (Some("toolResult"), Some("call_1"), Some(false)));
        assert_eq!(result["content"][0]["text"], "contents");
    }
}
