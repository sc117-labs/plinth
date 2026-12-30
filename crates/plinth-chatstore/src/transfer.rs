//! Export and import. The JSON holds the whole tree and the attachments; Markdown is the current branch to read. Whatever an
//! import says is checked before a row is written: it may come from anywhere.

use crate::error::{Error, ImportFault, Result};
use crate::files::{is_hash, sha256};
use crate::model::*;
use crate::store::{insert_conversation, ChatStore};
use crate::tree::*;
use crate::turns::{insert_imported, insert_message, insert_round, insert_summary, insert_tool_call};
use base64::prelude::{Engine, BASE64_STANDARD};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, HashMap};

const FORMAT: &str = "plinth-chat";
const FORMAT_VERSION: u32 = 1;
const FORMAT_VERSION_TOOLS: u32 = 2;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Export {
    format: String,
    version: u32,
    title: String,
    created_at: i64,
    updated_at: i64,
    current_leaf: Option<MessageId>,
    selected_root: Option<MessageId>,
    target: Option<Target>,
    settings: Value,
    messages: Vec<ExportMessage>,
    summaries: Vec<ExportSummary>,
    /// The bytes of the attachments in standard base64 with padding, by their SHA-256.
    files: BTreeMap<String, String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExportMessage {
    id: MessageId,
    parent: Option<MessageId>,
    selected_child: Option<MessageId>,
    role: Role,
    status: Status,
    content: String,
    thinking: String,
    model: Option<String>,
    target: Option<Target>,
    usage: Option<Value>,
    finish_reason: Option<String>,
    created_at: i64,
    updated_at: i64,
    files: Vec<FileRef>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExportSummary {
    covers_to: MessageId,
    content: String,
    model: Option<String>,
    created_at: i64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExportV2 {
    format: String,
    version: u32,
    title: String,
    created_at: i64,
    updated_at: i64,
    current_leaf: Option<MessageId>,
    selected_root: Option<MessageId>,
    target: Option<Target>,
    settings: Value,
    tool_settings: ToolsChoice,
    messages: Vec<ExportV2Message>,
    summaries: Vec<ExportSummary>,
    files: BTreeMap<String, String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExportV2Message {
    id: MessageId,
    parent: Option<MessageId>,
    selected_child: Option<MessageId>,
    role: Role,
    status: Status,
    content: String,
    thinking: String,
    model: Option<String>,
    target: Option<Target>,
    usage: Option<Value>,
    finish_reason: Option<String>,
    created_at: i64,
    updated_at: i64,
    files: Vec<FileRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rounds: Option<Vec<MessageRound>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<ExportTool>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExportTool {
    seq: i64,
    round: i64,
    at: i64,
    call_id: String,
    server: String,
    tool: String,
    function_name: String,
    arguments: String,
    status: ToolStatus,
    result: Option<String>,
    is_error: bool,
    ms: Option<i64>,
    #[serde(default, deserialize_with = "present_json", skip_serializing_if = "Option::is_none")]
    extra: Option<Value>,
}

impl From<&ToolCall> for ExportTool {
    fn from(t: &ToolCall) -> ExportTool {
        ExportTool {
            seq: t.seq,
            round: t.round,
            at: t.at,
            call_id: t.call_id.clone(),
            server: t.server.clone(),
            tool: t.tool.clone(),
            function_name: t.function_name.clone(),
            arguments: t.arguments.clone(),
            status: t.status,
            result: t.result.clone(),
            is_error: t.is_error,
            ms: t.ms,
            extra: t.extra.clone(),
        }
    }
}

impl ChatStore {
    /// The whole conversation, every branch and every attachment, as JSON that [`import_json`](Self::import_json) reads back.
    /// One that could not be read back because of its size is [`Error::TooLarge`] and never written. A conversation with no
    /// tool call is version 1, exactly the shape older versions read; one with any tool call is version 2.
    pub fn export_json(&self, id: ConversationId) -> Result<String> {
        self.export_within(id, MAX_TRANSFER_BYTES)
    }

    pub(crate) fn export_within(&self, id: ConversationId, limit: usize) -> Result<String> {
        let inner = self.lock();
        let c = live_conversation(&inner.conn, id)?;
        let tool_version = has_tool_calls(&inner.conn, id)?;
        // before a text or an attachment is read into memory
        within(least_size(&inner.conn, id, tool_version)?, limit)?;
        let mut messages = all_messages(&inner.conn, id)?;
        inner.add_pending(&mut messages);
        let mut files = BTreeMap::new();
        for f in messages.iter().flat_map(|m| &m.files) {
            if !files.contains_key(&f.hash) {
                files.insert(f.hash.clone(), BASE64_STANDARD.encode(inner.files.read(&f.hash)?));
            }
        }
        let summaries: Vec<ExportSummary> = summaries(&inner.conn, id)?
            .into_iter()
            .map(|s| ExportSummary { covers_to: s.covers_to, content: s.content, model: s.model, created_at: s.created_at })
            .collect();
        let root = selected(&inner.conn, id, None)?;
        let Conversation { title, created_at, updated_at, current_leaf, target, imported_target, mut settings, .. } = c;
        let target = target.or(imported_target);
        // A chosen working folder is a local path of this PC, not conversation data: exported JSON never carries it.
        if let Some(map) = settings.as_object_mut() {
            map.remove("workspace");
        }
        let json = if tool_version {
            let mut rounds = all_rounds(&inner.conn, id)?;
            inner.add_pending_rounds(&mut rounds);
            let tool_settings = conversation_tools(&inner.conn, id)?;
            let messages = messages
                .into_iter()
                .map(|m| {
                    let (id, parent, selected_child, role, status, content, thinking, model) =
                        (m.id, m.parent, m.selected_child, m.role, m.status, m.content, m.thinking, m.model);
                    let (target, usage, finish_reason, created_at, updated_at, files) =
                        (m.target, m.usage, m.finish_reason, m.created_at, m.updated_at, m.files);
                    let rounds = rounds.remove(&id).filter(|r| !r.is_empty());
                    let tools = (!m.tools.is_empty()).then(|| m.tools.iter().map(ExportTool::from).collect());
                    ExportV2Message {
                        id,
                        parent,
                        selected_child,
                        role,
                        status,
                        content,
                        thinking,
                        model,
                        target,
                        usage,
                        finish_reason,
                        created_at,
                        updated_at,
                        files,
                        rounds,
                        tools,
                    }
                })
                .collect();
            let export = ExportV2 {
                format: FORMAT.into(),
                version: FORMAT_VERSION_TOOLS,
                title,
                created_at,
                updated_at,
                current_leaf,
                selected_root: root,
                target,
                settings,
                tool_settings,
                messages,
                summaries,
                files,
            };
            serde_json::to_string(&export).map_err(|_| Error::Invalid("the conversation cannot be written as JSON"))?
        } else {
            let export = Export {
                format: FORMAT.into(),
                version: FORMAT_VERSION,
                title,
                created_at,
                updated_at,
                current_leaf,
                selected_root: root,
                target,
                settings,
                messages: messages.into_iter().map(ExportMessage::from).collect(),
                summaries,
                files,
            };
            serde_json::to_string(&export).map_err(|_| Error::Invalid("the conversation cannot be written as JSON"))?
        };
        within(json.len() as u64, limit)?;
        Ok(json)
    }

    /// The current branch as Markdown: the title, then who said what. Attachments are named, not included.
    pub fn export_markdown(&self, id: ConversationId, labels: &MarkdownLabels) -> Result<String> {
        let inner = self.lock();
        let c = live_conversation(&inner.conn, id)?;
        let mut messages = c.current_leaf.map(|leaf| ancestors(&inner.conn, id, leaf)).transpose()?.unwrap_or_default();
        inner.add_pending(&mut messages);
        let mut out = format!("# {}\n", c.title);
        for m in messages {
            if m.content.trim().is_empty() && m.files.is_empty() && m.tools.is_empty() {
                continue;
            }
            let who = match (m.role, &m.model) {
                (Role::User, _) => labels.user.clone(),
                (Role::Assistant, Some(model)) => format!("{} ({model})", labels.assistant),
                (Role::Assistant, None) => labels.assistant.clone(),
            };
            out += &format!("\n## {who}\n");
            if !m.content.trim().is_empty() {
                out += &format!("\n{}\n", m.content.trim_end());
            }
            if !m.files.is_empty() {
                let names: Vec<_> = m.files.iter().map(|f| format!("`{}`", f.name.replace('`', "'"))).collect();
                out += &format!("\n{}: {}\n", labels.attachments, names.join(", "));
            }
            if m.role == Role::Assistant && !m.tools.is_empty() {
                out += &format!("\n### {}\n", labels.tools);
                for t in &m.tools {
                    out += &format!("\n#### {} · {}\n", t.tool, t.status.as_str());
                    out += &format!("\n{}\n", fenced(&t.arguments));
                    if let Some(result) = &t.result {
                        out += &format!("\n{}\n", fenced(result));
                    }
                }
            }
        }
        Ok(out)
    }

    /// Reads an export into a new conversation, with new ids for everything. Its target is kept only to show
    /// ([`Conversation::imported_target`]): the user picks one here before anything can be sent. Nothing is saved on an error.
    /// Version 1 has no tool records; version 2 carries tool calls, rounds and opaque fields as history only. Tools are
    /// never executed or turned on by an import.
    pub fn import_json(&self, json: &[u8]) -> Result<Conversation> {
        self.import_within(json, MAX_TRANSFER_BYTES, MAX_FILE_BYTES)
    }

    pub(crate) fn import_within(&self, json: &[u8], limit: usize, file_limit: usize) -> Result<Conversation> {
        within(json.len() as u64, limit)?;
        let import = match read_export(json)? {
            ReadExport::V1(export) => ImportFile::from(export),
            ReadExport::V2(export) => ImportFile::from(export),
        };
        // it says that it is one of ours, so what does not hold was changed since
        let damaged = |e| match e {
            Error::Invalid(what) => Error::Import(ImportFault::Damaged, what),
            Error::SecretField => Error::Import(ImportFault::Damaged, "the import has a field that may hold a secret"),
            e => e,
        };
        let Checked { order, files, title, target, settings, mut messages, summaries, created_at, selected_root, current_leaf } =
            check(import, file_limit).map_err(damaged)?;

        // Every check is behind us, so a refused import has written no attachment. If the disk fills up from here on, the
        // attachments that nothing uses go with the next purge or start.
        self.lock().write(|tx, store| {
            for bytes in files.values() {
                store.put(bytes)?;
            }
            let id = insert_conversation(tx, &title, time(created_at), None, target, settings)?;
            let mut new_id: HashMap<MessageId, MessageId> = HashMap::new();
            let mut choices = Vec::new();
            for i in order {
                let m = messages[i].take().expect("each message is in the order once");
                let (old, parent, choice) = (m.message.id, m.message.parent.map(|p| new_id[&p]), m.message.selected_child);
                let new = insert_message(tx, id, parent, &m.message)?;
                insert_imported(tx, new)?;
                for r in &m.rounds {
                    insert_round(tx, new, r)?;
                }
                for t in &m.tools {
                    insert_tool_call(tx, new, t)?;
                }
                new_id.insert(old, new);
                choices.extend(choice.map(|child| (new, child)));
            }
            for (parent, child) in choices {
                select(tx, id, Some(parent), Some(new_id[&child]))?;
            }
            select(tx, id, None, selected_root.map(|m| new_id[&m]))?;
            for s in &summaries {
                insert_summary(tx, id, new_id[&s.covers_to], &s.content, s.model.as_deref(), time(s.created_at))?;
            }
            // the place it was at, or the newest message when it names none
            let at = current_leaf.map(|m| new_id[&m]).or_else(|| new_id.values().max().copied());
            set_leaf(tx, id, at.map(|m| descend(tx, m)).transpose()?)?;
            live_conversation(tx, id)
        })
    }
}

/// A fenced plain-text block whose fence is longer than any run of backticks in the text.
fn fenced(text: &str) -> String {
    let mut longest = 0usize;
    let mut run = 0usize;
    for ch in text.chars() {
        if ch == '`' {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    let ticks = "`".repeat((longest + 1).max(3));
    format!("{ticks}\n{text}\n{ticks}")
}

enum ReadExport {
    V1(Export),
    V2(ExportV2),
}

/// The export, or which kind of file this is instead. The reason serde gives can quote the text, so it is dropped.
fn read_export(json: &[u8]) -> Result<ReadExport> {
    const VERSION: Error = Error::Import(ImportFault::Version, "the import has another format or a newer version");
    /// Only these two are read, whatever they are; the rest may be anything.
    #[derive(Deserialize)]
    struct Head {
        #[serde(default)]
        format: Value,
        #[serde(default)]
        version: Value,
    }
    if let Ok(import) = serde_json::from_slice::<Export>(json) {
        if import.format != FORMAT {
            return Err(VERSION);
        }
        if import.version == FORMAT_VERSION {
            return Ok(ReadExport::V1(import));
        }
        if !matches!(import.version, 1 | 2) {
            return Err(VERSION);
        }
        // A version 2 file in the version 1 shape is a changed version 2 file, not a newer version.
    }
    if let Ok(import) = serde_json::from_slice::<ExportV2>(json) {
        if import.format != FORMAT {
            return Err(VERSION);
        }
        if import.version == FORMAT_VERSION_TOOLS {
            return Ok(ReadExport::V2(import));
        }
        if !matches!(import.version, 1 | 2) {
            return Err(VERSION);
        }
    }
    let damaged = |what| Err(Error::Import(ImportFault::Damaged, what));
    match serde_json::from_slice::<Head>(json) {
        // a version is a whole number; without one there is no telling what the file was
        Ok(head) if head.format == FORMAT && head.version.as_u64().is_some_and(|v| v != 1 && v != 2) => Err(VERSION),
        Ok(head) if head.format == FORMAT => damaged("the import was changed"),
        Err(_) if begins_like_ours(json) => damaged("the import was cut off or changed"),
        _ => Err(Error::Import(ImportFault::NotPlinth, "the import is not a Plinth chat export")),
    }
}

/// An export begins with its format, which is all there is to tell one that was cut off. Cut before that is written out, it could be
/// anything and does not count as one of ours.
fn begins_like_ours(json: &[u8]) -> bool {
    let mut rest = json;
    ["{", "\"format\"", ":", &format!("\"{FORMAT}\"")].iter().all(|token| {
        rest.trim_ascii_start().strip_prefix(token.as_bytes()).map(|after| rest = after).is_some()
    })
}

/// An export flattened to what both versions carry, with the version 2 fields optional.
struct ImportFile {
    title: String,
    created_at: i64,
    current_leaf: Option<MessageId>,
    selected_root: Option<MessageId>,
    target: Option<Target>,
    settings: Value,
    tool_settings: Option<ToolsChoice>,
    v2: bool,
    messages: Vec<ImportMessage>,
    summaries: Vec<ExportSummary>,
    files: BTreeMap<String, String>,
}

struct ImportMessage {
    id: MessageId,
    parent: Option<MessageId>,
    selected_child: Option<MessageId>,
    role: Role,
    status: Status,
    content: String,
    thinking: String,
    model: Option<String>,
    target: Option<Target>,
    usage: Option<Value>,
    finish_reason: Option<String>,
    created_at: i64,
    updated_at: i64,
    files: Vec<FileRef>,
    rounds: Option<Vec<MessageRound>>,
    tools: Option<Vec<ExportTool>>,
}

impl From<Export> for ImportFile {
    fn from(e: Export) -> ImportFile {
        ImportFile {
            title: e.title,
            created_at: e.created_at,
            current_leaf: e.current_leaf,
            selected_root: e.selected_root,
            target: e.target,
            settings: e.settings,
            tool_settings: None,
            v2: false,
            messages: e
                .messages
                .into_iter()
                .map(|m| ImportMessage {
                    id: m.id,
                    parent: m.parent,
                    selected_child: m.selected_child,
                    role: m.role,
                    status: m.status,
                    content: m.content,
                    thinking: m.thinking,
                    model: m.model,
                    target: m.target,
                    usage: m.usage,
                    finish_reason: m.finish_reason,
                    created_at: m.created_at,
                    updated_at: m.updated_at,
                    files: m.files,
                    rounds: None,
                    tools: None,
                })
                .collect(),
            summaries: e.summaries,
            files: e.files,
        }
    }
}

impl From<ExportV2> for ImportFile {
    fn from(e: ExportV2) -> ImportFile {
        ImportFile {
            title: e.title,
            created_at: e.created_at,
            current_leaf: e.current_leaf,
            selected_root: e.selected_root,
            target: e.target,
            settings: e.settings,
            tool_settings: Some(e.tool_settings),
            v2: true,
            messages: e
                .messages
                .into_iter()
                .map(|m| ImportMessage {
                    id: m.id,
                    parent: m.parent,
                    selected_child: m.selected_child,
                    role: m.role,
                    status: m.status,
                    content: m.content,
                    thinking: m.thinking,
                    model: m.model,
                    target: m.target,
                    usage: m.usage,
                    finish_reason: m.finish_reason,
                    created_at: m.created_at,
                    updated_at: m.updated_at,
                    files: m.files,
                    rounds: m.rounds,
                    tools: m.tools,
                })
                .collect(),
            summaries: e.summaries,
            files: e.files,
        }
    }
}

/// An export after every check: nothing in it can be refused any more.
struct Checked {
    order: Vec<usize>,
    files: HashMap<String, Vec<u8>>,
    title: String,
    target: Option<String>,
    settings: String,
    messages: Vec<Option<CheckedMessage>>,
    summaries: Vec<ExportSummary>,
    created_at: i64,
    selected_root: Option<MessageId>,
    current_leaf: Option<MessageId>,
}

struct CheckedMessage {
    message: Message,
    rounds: Vec<MessageRound>,
    tools: Vec<ToolCall>,
}

fn check(import: ImportFile, file_limit: usize) -> Result<Checked> {
    let ImportFile { title: raw_title, created_at, current_leaf, selected_root, target: raw_target, settings: mut raw_settings, tool_settings, v2, messages: raw_messages, summaries, files: raw_files } = import;
    let order = parents_first(&raw_messages)?;
    check_pointers(&raw_messages, &summaries, selected_root, current_leaf)?;
    let files = check_files(&raw_messages, &raw_files, file_limit)?;
    let title = title_label(&raw_title)?;
    // An imported conversation never brings full access with it: it always starts at the ask-every-time level, whatever
    // the export file or this PC's new-conversation default says.
    if let Value::Object(map) = &mut raw_settings {
        map.remove("pi_permission");
    }
    let (target, settings) = (target_json(raw_target)?, settings_json(&raw_settings)?);
    for s in &summaries {
        text(&s.content)?;
        s.model.as_deref().map(label).transpose()?;
    }
    if v2 {
        tool_settings.as_ref().ok_or(Error::Invalid("the tool settings of the import"))?.checked()?;
    }
    Ok(Checked {
        order,
        files,
        title,
        target,
        settings,
        messages: raw_messages.into_iter().map(|m| m.checked(v2).map(Some)).collect::<Result<_>>()?,
        summaries,
        created_at,
        selected_root,
        current_leaf,
    })
}

impl From<Message> for ExportMessage {
    fn from(m: Message) -> ExportMessage {
        ExportMessage {
            id: m.id,
            parent: m.parent,
            selected_child: m.selected_child,
            role: m.role,
            status: m.status,
            content: m.content,
            thinking: m.thinking,
            model: m.model,
            target: m.target,
            usage: m.usage,
            finish_reason: m.finish_reason,
            created_at: m.created_at,
            updated_at: m.updated_at,
            files: m.files,
        }
    }
}

impl ImportMessage {
    /// The message as it may be stored: every field within its limits, no reply that is still "being written".
    fn checked(self, v2: bool) -> Result<CheckedMessage> {
        // a reply may be as long as the file allows, as it may when it is streamed
        if self.role == Role::User {
            text(&self.content)?;
        }
        self.model.as_deref().map(label).transpose()?;
        self.finish_reason.as_deref().map(label).transpose()?;
        let content = self.content;
        let role = self.role;
        let status = if self.status == Status::Generating { Status::Interrupted } else { self.status };
        let message = Message {
            id: self.id,
            parent: self.parent,
            selected_child: self.selected_child,
            role,
            status,
            content,
            thinking: self.thinking,
            model: self.model,
            target: self.target.map(Target::checked).transpose()?,
            usage: self.usage,
            finish_reason: self.finish_reason,
            created_at: time(self.created_at),
            updated_at: time(self.updated_at),
            files: self.files.into_iter().map(|f| FileRef { name: file_label(&f.name), mime: mime_label(&f.mime), ..f }).collect(),
            tools: Vec::new(),
        };
        let (rounds, tools) = if v2 { check_v2_parts(&message, role, self.rounds, self.tools)? } else { (Vec::new(), Vec::new()) };
        Ok(CheckedMessage { message, rounds, tools })
    }
}

/// Checks the version 2 records of one message: rounds only on replies, `round` numbers from 0 without a gap, offsets
/// inside the text, tool calls whose round exists, and opaque fields that are objects within the text limit.
fn check_v2_parts(
    message: &Message,
    role: Role,
    rounds: Option<Vec<MessageRound>>,
    tools: Option<Vec<ExportTool>>,
) -> Result<(Vec<MessageRound>, Vec<ToolCall>)> {
    let content_len = utf16_len(&message.content);
    if rounds.is_some() && role != Role::Assistant {
        return Err(Error::Invalid("rounds on a message that is not a reply"));
    }
    let mut by_round = BTreeMap::new();
    for r in rounds.unwrap_or_default() {
        r.checked()?;
        if by_round.insert(r.round, r).is_some() {
            return Err(Error::Invalid("a round appears twice in the import"));
        }
    }
    let n = by_round.len() as i64;
    if !by_round.keys().copied().eq(0..n) {
        return Err(Error::Invalid("the rounds of a reply are not numbered from 0 without a gap"));
    }
    let rounds: Vec<MessageRound> = by_round.into_values().collect();
    let mut previous: Option<i64> = None;
    for r in &rounds {
        if r.at > content_len {
            return Err(Error::Invalid("a round starts after the end of the reply"));
        }
        if previous.is_some_and(|p| r.at < p) {
            return Err(Error::Invalid("the rounds of a reply do not start in order"));
        }
        previous = Some(r.at);
    }
    if tools.is_some() && role != Role::Assistant {
        return Err(Error::Invalid("tool calls on a message that is not a reply"));
    }
    let mut by_seq = BTreeMap::new();
    for t in tools.unwrap_or_default() {
        let call = check_tool(t)?;
        if by_seq.insert(call.seq, call).is_some() {
            return Err(Error::Invalid("a tool call sequence number appears twice in the import"));
        }
    }
    let n = by_seq.len() as i64;
    if !by_seq.keys().copied().eq(0..n) {
        return Err(Error::Invalid("the tool calls of a reply are not numbered from 0 without a gap"));
    }
    let tools: Vec<ToolCall> = by_seq.into_values().collect();
    for t in &tools {
        if t.at > content_len {
            return Err(Error::Invalid("a tool call starts after the end of the reply"));
        }
        if !rounds.iter().any(|r| r.round == t.round) {
            return Err(Error::Invalid("a tool call names a round the reply does not have"));
        }
    }
    Ok((rounds, tools))
}

fn check_tool(t: ExportTool) -> Result<ToolCall> {
    if t.seq < 0 || t.round < 0 || t.at < 0 {
        return Err(Error::Invalid("a tool call field is negative"));
    }
    if t.ms.is_some_and(|ms| ms < 0) {
        return Err(Error::Invalid("the duration of a tool call is negative"));
    }
    tool_label(&t.call_id)?;
    tool_label(&t.server)?;
    tool_label(&t.tool)?;
    function_name(&t.function_name)?;
    text(&t.arguments)?;
    if let Some(result) = &t.result {
        text(result)?;
    }
    if let Some(extra) = &t.extra {
        opaque_json(extra)?;
    }
    let status = match t.status {
        ToolStatus::Awaiting | ToolStatus::Running => ToolStatus::Interrupted,
        status => status,
    };
    Ok(ToolCall {
        seq: t.seq,
        round: t.round,
        at: t.at,
        call_id: t.call_id,
        server: t.server,
        tool: t.tool,
        function_name: t.function_name,
        arguments: t.arguments,
        status,
        result: t.result,
        is_error: t.is_error,
        ms: t.ms,
        extra: t.extra,
    })
}

fn within(size: u64, limit: usize) -> Result<()> {
    let limit = limit as u64;
    if size > limit { Err(Error::TooLarge { size, limit }) } else { Ok(()) }
}

fn base64_len(bytes: usize) -> usize {
    bytes.div_ceil(3) * 4
}

/// What an export has at the very least: each attachment once as base64, and the texts, summaries and (for a version 2
/// export) rounds and tool calls without quotes and escapes.
fn least_size(c: &Connection, conversation: ConversationId, with_tools: bool) -> Result<u64> {
    let size: i64 = c.query_row(
        "SELECT (SELECT coalesce(sum((size + 2) / 3 * 4), 0) FROM (SELECT DISTINCT f.hash, f.size FROM messages m JOIN message_files f ON f.message_id = m.id
                    WHERE m.conversation_id = ?1 AND m.deletion_id IS NULL))
              + (SELECT coalesce(sum(octet_length(content) + octet_length(thinking)), 0) FROM messages WHERE conversation_id = ?1 AND deletion_id IS NULL)
              + (SELECT coalesce(sum(octet_length(content)), 0) FROM summaries WHERE conversation_id = ?1 AND deletion_id IS NULL)",
        [conversation],
        |r| r.get(0),
    )?;
    let extra: i64 = if with_tools {
        c.query_row(
            "SELECT (SELECT coalesce(sum(octet_length(reasoning) + coalesce(octet_length(extras), 0)), 0)
                       FROM messages m JOIN message_rounds r ON r.message_id = m.id
                       WHERE m.conversation_id = ?1 AND m.deletion_id IS NULL)
                  + (SELECT coalesce(sum(octet_length(call_id) + octet_length(server) + octet_length(tool) + octet_length(function_name)
                       + octet_length(arguments) + coalesce(octet_length(result), 0) + coalesce(octet_length(extra), 0)), 0)
                       FROM messages m JOIN tool_calls t ON t.message_id = m.id
                       WHERE m.conversation_id = ?1 AND m.deletion_id IS NULL)",
            [conversation],
            |r| r.get(0),
        )?
    } else {
        0
    };
    Ok((size + extra) as u64)
}

/// A time of an import: never before 1970 and never after now.
fn time(ms: i64) -> i64 {
    ms.clamp(0, crate::now_ms())
}

/// The order to write the messages in: parents first, otherwise by their old ids. A missing parent, a repeated id or a cycle is
/// refused: a message on a cycle never becomes ready.
fn parents_first(messages: &[ImportMessage]) -> Result<Vec<usize>> {
    let mut ids = HashMap::with_capacity(messages.len());
    let mut under: HashMap<MessageId, Vec<usize>> = HashMap::new();
    let mut ready = BinaryHeap::new();
    for (i, m) in messages.iter().enumerate() {
        if ids.insert(m.id, i).is_some() {
            return Err(Error::Invalid("the import has a message twice"));
        }
        match m.parent {
            Some(p) => under.entry(p).or_default().push(i),
            None => ready.push(Reverse((m.id, i))),
        }
    }
    let mut order = Vec::with_capacity(messages.len());
    while let Some(Reverse((id, i))) = ready.pop() {
        order.push(i);
        ready.extend(under.remove(&id).into_iter().flatten().map(|i| Reverse((messages[i].id, i))));
    }
    if order.len() != messages.len() {
        return Err(Error::Invalid("the messages of the import are not a tree"));
    }
    Ok(order)
}

/// Every pointer names a message of the import that may stand there.
fn check_pointers(
    messages: &[ImportMessage],
    summaries: &[ExportSummary],
    selected_root: Option<MessageId>,
    current_leaf: Option<MessageId>,
) -> Result<()> {
    let parents: HashMap<_, _> = messages.iter().map(|m| (m.id, m.parent)).collect();
    let child_of = |child: Option<MessageId>, parent| child.is_none_or(|c| parents.get(&c) == Some(&parent));
    let good = messages.iter().all(|m| child_of(m.selected_child, Some(m.id)))
        && child_of(selected_root, None)
        && current_leaf.is_none_or(|m| parents.contains_key(&m))
        && summaries.iter().all(|s| parents.contains_key(&s.covers_to));
    if good { Ok(()) } else { Err(Error::Invalid("the import points at a message it does not have")) }
}

/// The attachments the messages use, each checked against its size and hash.
fn check_files(messages: &[ImportMessage], files: &BTreeMap<String, String>, limit: usize) -> Result<HashMap<String, Vec<u8>>> {
    const BAD: Error = Error::Invalid("an attachment does not match its size or hash");
    let mut kept: HashMap<String, Vec<u8>> = HashMap::new();
    for f in messages.iter().flat_map(|m| &m.files) {
        if !kept.contains_key(&f.hash) {
            let data = files.get(&f.hash).filter(|d| is_hash(&f.hash) && d.len() <= base64_len(limit)).ok_or(BAD)?;
            let bytes = BASE64_STANDARD.decode(data).map_err(|_| BAD)?;
            // the length of the text above is only a bound: base64 rounds up to whole groups
            if bytes.len() > limit || sha256(&bytes) != f.hash {
                return Err(BAD);
            }
            kept.insert(f.hash.clone(), bytes);
        }
        if kept[&f.hash].len() as u64 != f.size {
            return Err(BAD);
        }
    }
    Ok(kept)
}
