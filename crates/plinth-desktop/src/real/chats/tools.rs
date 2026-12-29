//! 工具的请求定义、调用检查和带工具时的历史重建（`api.md` 第七节）。
//!
//! The history of a request that carries tools is rebuilt round by round: each model request of a reply is an assistant
//! message with its text, the thinking that rules ask for, opaque fields only for the same target, and its tool calls,
//! followed by one `role: "tool"` message per call. A request without tools never comes here and stays byte for byte what
//! it was.

use super::own::Own;
use plinth_chatstore::{ChatStore, ConversationId, Message, MessageId, MessageRound, ReasoningField, RequestPath, Role, Target, ToolCall, ToolStatus};
use plinth_engines::attachments::{self, Attachment, Refusal};
use serde_json::{json, Map, Value};
use std::collections::HashSet;

pub(super) const WEB_SEARCH: &str = "web_search";
pub(super) const DENIED: &str = "用户不允许执行这次工具调用。";
pub(super) const NOT_EXECUTED: &str = "这次调用没有执行：用户停止了回答。";
pub(super) const BAD_ARGS: &str = "工具参数不是有效的 JSON 对象，没有执行";
pub(super) const BAD_EXTRA: &str = "工具附带的字段不是有效的 JSON 对象，没有执行";
pub(super) const MISSING_QUERY: &str = "工具参数无效：需要一个非空的 query 字符串，没有执行";

/// The one tool of this step: web search with its one argument.
pub(super) fn definitions() -> Vec<Value> {
    vec![json!({
        "type": "function",
        "function": {
            "name": WEB_SEARCH,
            "description": "Search the web for current information. Returns page titles, links and summaries; cite the sources in the answer. 返回网页搜索摘要，回答时给出来源。",
            "parameters": {
                "type": "object",
                "properties": { "query": { "type": "string", "description": "The search words / 搜索词" } },
                "required": ["query"],
                "additionalProperties": false
            }
        }
    })]
}

/// Whether the model's call can be executed, and with which query.
pub(super) enum Verdict {
    Search { query: String },
    Invalid { result: String },
}

/// Checks one complete call. `available` says whether `web_search` was offered for this request at all.
pub(super) fn check(available: bool, name: &str, arguments: &str, extra_bad: bool) -> Verdict {
    let shown: String = name.chars().filter(|c| !c.is_control()).take(80).collect();
    if !available || name != WEB_SEARCH {
        let shown = if shown.trim().is_empty() { "（没有名字）" } else { shown.trim() };
        return Verdict::Invalid { result: format!("未知工具：{shown}，没有执行") };
    }
    if extra_bad {
        return Verdict::Invalid { result: BAD_EXTRA.to_string() };
    }
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(arguments) else {
        return Verdict::Invalid { result: BAD_ARGS.to_string() };
    };
    match map.get("query").and_then(Value::as_str) {
        Some(query) if !query.trim().is_empty() => Verdict::Search { query: query.to_string() },
        _ => Verdict::Invalid { result: MISSING_QUERY.to_string() },
    }
}

/// A name OpenAI accepts as a function name: ASCII letters, digits, `_` and `-`, at most 64 of them.
pub(super) fn legal_function_name(name: &str) -> String {
    let mut out: String = name.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').take(64).collect();
    if out.is_empty() {
        out.push_str("unknown_tool");
    }
    out
}

/// A name or id stored in a tool call: no control characters, no `://`, at most 500 bytes.
pub(super) fn legal_label(text: &str, fallback: &str) -> String {
    let cleaned: String = text.chars().filter(|c| !c.is_control()).collect::<String>().replace("://", ":/");
    let trimmed = cleaned.trim();
    let out = if trimmed.is_empty() { fallback.to_string() } else { trimmed.to_string() };
    cap_bytes(out, 500)
}

fn cap_bytes(mut text: String, max: usize) -> String {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text
}

/// How the current request target treats the thinking of earlier assistant turns (`api.md` 7.1).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum HostRule {
    /// A model of this PC: `reasoning_content` when the round has one, never an empty one.
    Local,
    /// Services that demand the field on every earlier assistant message, empty when there was no thinking.
    Strict,
    /// Gemini's OpenAI-compatible endpoint: never `reasoning_content`, only the opaque fields.
    Gemini,
    /// Any other host: only for the same target, under the field name it came from, when not empty.
    Other,
}

/// What the history needs to know about the request that is being built.
#[derive(Clone)]
pub(super) struct History {
    pub target: Target,
    pub local: bool,
    /// Message ids that came from an import: their opaque fields are never sent back (`api.md` 7.1). Messages
    /// generated after the import are not in this set and keep their fresh fields.
    pub imported: HashSet<MessageId>,
}

impl History {
    pub(super) fn rule(&self) -> HostRule {
        if self.local {
            return HostRule::Local;
        }
        let host = self.target.host.as_deref().unwrap_or_default();
        let host = host.rsplit_once(':').map_or(host, |(h, port)| if port.chars().all(|c| c.is_ascii_digit()) { h } else { host });
        let host = host.trim_matches(['[', ']']).to_ascii_lowercase();
        match host.as_str() {
            "api.deepseek.com" | "api.moonshot.cn" | "api.moonshot.ai" | "dashscope.aliyuncs.com" | "open.bigmodel.cn" | "api.z.ai" => HostRule::Strict,
            "generativelanguage.googleapis.com" => HostRule::Gemini,
            h if h == "maas.aliyuncs.com" || h.ends_with(".maas.aliyuncs.com") => HostRule::Strict,
            _ => HostRule::Other,
        }
    }
}

/// "同一目标": kind, service id, host and model all the same.
pub(super) fn same_target(a: Option<&Target>, b: &Target) -> bool {
    a.is_some_and(|a| a.kind == b.kind && a.service_id == b.service_id && a.host == b.host && a.model == b.model)
}

/// The messages of a request that carries tools: the system prompt and notes, the earlier messages rebuilt by rounds,
/// and the reply being written so far (`current`) after them.
pub(super) fn messages(
    store: &ChatStore,
    conversation: ConversationId,
    path: &RequestPath,
    current: Option<&Message>,
    own: &Own,
    history: &History,
) -> plinth_chatstore::Result<Vec<Value>> {
    let system = own.system(path.summary.as_ref().map(|s| s.content.as_str()));
    let mut out: Vec<Value> = system.iter().map(|text| json!({ "role": "system", "content": text })).collect();
    for m in path.messages.iter().chain(current.into_iter()) {
        match m.role {
            Role::User => out.push(user_message(store, m)?),
            Role::Assistant => assistant_messages(store, conversation, m, history, &mut out)?,
        }
    }
    Ok(out)
}

fn user_message(store: &ChatStore, m: &Message) -> plinth_chatstore::Result<Value> {
    let mut v = json!({ "role": "user", "content": m.content });
    let files = m.files.iter().filter(|f| !attachments::is_kept(&f.mime)).map(|f| super::turn::attachment(store, f)).collect::<plinth_chatstore::Result<Vec<_>>>()?;
    if !files.is_empty() {
        v["attachments"] = json!(files);
    }
    Ok(v)
}

fn assistant_messages(store: &ChatStore, conversation: ConversationId, m: &Message, history: &History, out: &mut Vec<Value>) -> plinth_chatstore::Result<()> {
    let stored = store.rounds(conversation, m.id)?;
    let fallback = stored.is_empty();
    let rounds: Vec<MessageRound> = if fallback {
        // 旧库或 v1 导入的回复只有一轮：正文是整条正文，思考是 messages.thinking。
        vec![MessageRound { round: 0, at: 0, reasoning: m.thinking.clone(), reasoning_field: ReasoningField::ReasoningContent, extras: None }]
    } else {
        stored
    };
    let total = m.content.encode_utf16().count() as i64;
    let rule = history.rule();
    let same = same_target(m.target.as_ref(), &history.target);
    let opaque = !history.local && same && !history.imported.contains(&m.id);
    for (i, r) in rounds.iter().enumerate() {
        let start = r.at.clamp(0, total);
        let end = rounds.get(i + 1).map_or(total, |n| n.at).clamp(start, total);
        let slice = utf16_slice(&m.content, start, end);
        let calls: Vec<&ToolCall> = if fallback { m.tools.iter().collect() } else { m.tools.iter().filter(|t| t.round == r.round).collect() };
        let mut msg = Map::new();
        msg.insert("role".into(), json!("assistant"));
        msg.insert("content".into(), json!(slice));
        match rule {
            HostRule::Local => {
                if !r.reasoning.is_empty() {
                    msg.insert("reasoning_content".into(), json!(r.reasoning));
                }
            }
            HostRule::Strict => {
                msg.insert("reasoning_content".into(), json!(r.reasoning));
            }
            HostRule::Gemini => {}
            HostRule::Other => {
                if !r.reasoning.is_empty() && same {
                    msg.insert(r.reasoning_field.as_str().into(), json!(r.reasoning));
                }
            }
        }
        let mut extra_added = false;
        if opaque {
            if let Some(Value::Object(extras)) = &r.extras {
                for (key, value) in extras {
                    if !matches!(key.as_str(), "role" | "content" | "tool_calls" | "reasoning_content" | "reasoning" | "thinking") {
                        msg.insert(key.clone(), value.clone());
                        extra_added = true;
                    }
                }
            }
        }
        let mut tool_calls = Vec::new();
        for c in &calls {
            let mut tc = json!({
                "id": c.call_id,
                "type": "function",
                "function": { "name": c.function_name, "arguments": c.arguments }
            });
            if opaque {
                if let Some(extra) = &c.extra {
                    if extra.is_object() {
                        tc["extra_content"] = extra.clone();
                    }
                }
            }
            tool_calls.push(tc);
        }
        if !tool_calls.is_empty() {
            msg.insert("tool_calls".into(), Value::Array(tool_calls));
        }
        let meaningful = !slice.is_empty() || !r.reasoning.is_empty() || extra_added || !calls.is_empty();
        if !meaningful {
            continue;
        }
        // 继续写会留下中间没有用户消息的连续助手回复。不需要工具时 `taking_turns` 把它们合成一条；这里也一样，
        // 否则本机 llama.cpp 的 prefill 会在末尾看到两条助手消息而报
        // “Cannot have 2 or more assistant messages at the end of the list.”。带工具调用的助手消息不合并。
        if calls.is_empty() {
            if let Some(Value::Object(last)) = out.last_mut() {
                if last.get("role").and_then(Value::as_str) == Some("assistant") && last.get("tool_calls").is_none() {
                    let mut content = last.get("content").and_then(Value::as_str).unwrap_or_default().to_string();
                    content.push_str(slice);
                    last.insert("content".into(), Value::String(content));
                    for key in ["reasoning_content", "reasoning", "thinking"] {
                        if let Some(Value::String(add)) = msg.get(key) {
                            let mut joined = last.get(key).and_then(Value::as_str).unwrap_or_default().to_string();
                            joined.push_str(add);
                            last.insert(key.into(), Value::String(joined));
                        }
                    }
                    for (key, value) in msg.iter() {
                        if !matches!(key.as_str(), "role" | "content" | "tool_calls" | "reasoning_content" | "reasoning" | "thinking") && !last.contains_key(key) {
                            last.insert(key.clone(), value.clone());
                        }
                    }
                    continue;
                }
            }
        }
        out.push(Value::Object(msg));
        for c in &calls {
            let content = match (c.status, c.result.as_deref()) {
                (ToolStatus::Done | ToolStatus::Failed | ToolStatus::Denied, Some(result)) => result.to_string(),
                _ => NOT_EXECUTED.to_string(),
            };
            out.push(json!({ "role": "tool", "tool_call_id": c.call_id, "content": content }));
        }
    }
    Ok(())
}

/// The `[start, end)` slice of `text`, with both ends counted in UTF-16 units as JavaScript counts them. An offset
/// inside a character stays on the character's start.
pub(super) fn utf16_slice(text: &str, start: i64, end: i64) -> &str {
    let start = byte_at_utf16(text, start.max(0) as usize);
    let end = byte_at_utf16(text, end.max(0) as usize);
    if start >= end || start >= text.len() {
        ""
    } else {
        text.get(start..end).unwrap_or("")
    }
}

fn byte_at_utf16(text: &str, offset: usize) -> usize {
    if offset == 0 {
        return 0;
    }
    let mut units = 0usize;
    for (idx, c) in text.char_indices() {
        let n = c.len_utf16();
        if units + n > offset {
            return idx;
        }
        units += n;
        if units == offset {
            return idx + c.len_utf8();
        }
    }
    text.len()
}

/// The same messages as they go out with tools, without merging assistant or tool messages: two assistant rounds stay
/// two messages, and a tool result stays its own message. Consecutive user messages are merged as before.
pub(super) fn taking_turns_tools(list: &[Value], images: bool, model: &str) -> Result<Vec<Value>, Refusal> {
    let mut out: Vec<Value> = Vec::new();
    let mut users: Option<(String, Vec<Attachment>)> = None;
    fn flush(out: &mut Vec<Value>, users: &mut Option<(String, Vec<Attachment>)>) {
        if let Some((text, files)) = users.take() {
            out.push(json!({ "role": "user", "content": attachments::openai_content(&text, &files) }));
        }
    }
    for m in list {
        let role = m["role"].as_str().unwrap_or_default();
        if role == "user" {
            let text = m["content"].as_str().unwrap_or_default();
            let files = attachments::parse_attachments(m, images, model)?;
            match &mut users {
                Some((all, all_files)) => {
                    if !all.trim().is_empty() && !text.trim().is_empty() {
                        all.push_str("\n\n");
                    }
                    all.push_str(text);
                    all_files.extend(files);
                }
                slot => *slot = Some((text.to_string(), files)),
            }
            continue;
        }
        flush(&mut out, &mut users);
        if role == "tool" {
            out.push(m.clone());
            continue;
        }
        let files = attachments::parse_attachments(m, images, model)?;
        let mut v = m.clone();
        v["content"] = attachments::openai_content(m["content"].as_str().unwrap_or_default(), &files);
        out.push(v);
    }
    flush(&mut out, &mut users);
    Ok(out)
}

/// About how many tokens the next request takes with the same estimate the context line uses (a token is three ASCII
/// characters or any other character). Used only to stop a local request whose tool results cannot fit.
pub(super) fn estimate_tokens(list: &[Value]) -> i64 {
    let mut total = 0i64;
    for m in list {
        let mut units = chat_units(m["role"].as_str().unwrap_or_default());
        match &m["content"] {
            Value::String(text) => units += chat_units(text),
            Value::Array(parts) => {
                for part in parts {
                    if let Some(text) = part["text"].as_str() {
                        units += chat_units(text);
                    }
                }
            }
            _ => {}
        }
        if let Some(calls) = m["tool_calls"].as_array() {
            for call in calls {
                units += chat_units(call["function"]["name"].as_str().unwrap_or_default());
                units += chat_units(call["function"]["arguments"].as_str().unwrap_or_default());
                units += 48;
            }
        }
        total += (units + 2) / 3 + 16;
    }
    total
}

fn chat_units(text: &str) -> i64 {
    text.chars().map(|c| if c.is_ascii() { 1 } else { 3 }).sum()
}
