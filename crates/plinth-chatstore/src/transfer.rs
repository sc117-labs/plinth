//! Export and import. The JSON holds the whole tree and the attachments; Markdown is the current branch to read. Whatever an
//! import says is checked before a row is written: it may come from anywhere.

use crate::error::{Error, ImportFault, Result};
use crate::files::{is_hash, sha256};
use crate::model::*;
use crate::store::{insert_conversation, ChatStore};
use crate::tree::*;
use crate::turns::{insert_message, insert_summary};
use base64::prelude::{Engine, BASE64_STANDARD};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, HashMap};

const FORMAT: &str = "plinth-chat";
const FORMAT_VERSION: u32 = 1;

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

impl ChatStore {
    /// The whole conversation, every branch and every attachment, as JSON that [`import_json`](Self::import_json) reads back.
    /// One that could not be read back because of its size is [`Error::TooLarge`] and never written.
    pub fn export_json(&self, id: ConversationId) -> Result<String> {
        self.export_within(id, MAX_TRANSFER_BYTES)
    }

    pub(crate) fn export_within(&self, id: ConversationId, limit: usize) -> Result<String> {
        let inner = self.lock();
        let c = live_conversation(&inner.conn, id)?;
        // before a text or an attachment is read into memory
        within(least_size(&inner.conn, id)?, limit)?;
        let mut messages = all_messages(&inner.conn, id)?;
        inner.add_pending(&mut messages);
        let mut files = BTreeMap::new();
        for f in messages.iter().flat_map(|m| &m.files) {
            if !files.contains_key(&f.hash) {
                files.insert(f.hash.clone(), BASE64_STANDARD.encode(inner.files.read(&f.hash)?));
            }
        }
        let export = Export {
            format: FORMAT.into(),
            version: FORMAT_VERSION,
            title: c.title,
            created_at: c.created_at,
            updated_at: c.updated_at,
            current_leaf: c.current_leaf,
            selected_root: selected(&inner.conn, id, None)?,
            target: c.target.or(c.imported_target),
            settings: c.settings,
            messages: messages.into_iter().map(ExportMessage::from).collect(),
            summaries: summaries(&inner.conn, id)?
                .into_iter()
                .map(|s| ExportSummary { covers_to: s.covers_to, content: s.content, model: s.model, created_at: s.created_at })
                .collect(),
            files,
        };
        let json = serde_json::to_string(&export).map_err(|_| Error::Invalid("the conversation cannot be written as JSON"))?;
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
            if m.content.trim().is_empty() && m.files.is_empty() {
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
        }
        Ok(out)
    }

    /// Reads an export into a new conversation, with new ids for everything. Its target is kept only to show
    /// ([`Conversation::imported_target`]): the user picks one here before anything can be sent. Nothing is saved on an error.
    pub fn import_json(&self, json: &[u8]) -> Result<Conversation> {
        self.import_within(json, MAX_TRANSFER_BYTES, MAX_FILE_BYTES)
    }

    pub(crate) fn import_within(&self, json: &[u8], limit: usize, file_limit: usize) -> Result<Conversation> {
        within(json.len() as u64, limit)?;
        let import = read_export(json)?;
        // it says that it is one of ours, so what does not hold was changed since
        let damaged = |e| match e {
            Error::Invalid(what) => Error::Import(ImportFault::Damaged, what),
            Error::SecretField => Error::Import(ImportFault::Damaged, "the import has a field that may hold a secret"),
            e => e,
        };
        let Checked { order, files, title, target, settings, mut messages, summaries, created_at, selected_root, current_leaf } = check(import, file_limit).map_err(damaged)?;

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
                let (old, parent, choice) = (m.id, m.parent.map(|p| new_id[&p]), m.selected_child);
                let new = insert_message(tx, id, parent, &m)?;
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

/// The export, or which kind of file this is instead. The reason serde gives can quote the text, so it is dropped.
fn read_export(json: &[u8]) -> Result<Export> {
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
        return if import.format == FORMAT && import.version == FORMAT_VERSION { Ok(import) } else { Err(VERSION) };
    }
    let damaged = |what| Err(Error::Import(ImportFault::Damaged, what));
    match serde_json::from_slice::<Head>(json) {
        // a version is a whole number; without one there is no telling what the file was
        Ok(head) if head.format == FORMAT && head.version.as_u64().is_some_and(|v| v != u64::from(FORMAT_VERSION)) => Err(VERSION),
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

/// An export after every check: nothing in it can be refused any more.
struct Checked {
    order: Vec<usize>,
    files: HashMap<String, Vec<u8>>,
    title: String,
    target: Option<String>,
    settings: String,
    messages: Vec<Option<Message>>,
    summaries: Vec<ExportSummary>,
    created_at: i64,
    selected_root: Option<MessageId>,
    current_leaf: Option<MessageId>,
}

fn check(import: Export, file_limit: usize) -> Result<Checked> {
    let order = parents_first(&import.messages)?;
    check_pointers(&import)?;
    let files = check_files(&import, file_limit)?;
    let title = title_label(&import.title)?;
    let (target, settings) = (target_json(import.target)?, settings_json(&import.settings)?);
    for s in &import.summaries {
        text(&s.content)?;
        s.model.as_deref().map(label).transpose()?;
    }
    Ok(Checked {
        order,
        files,
        title,
        target,
        settings,
        messages: import.messages.into_iter().map(|m| m.checked().map(Some)).collect::<Result<_>>()?,
        summaries: import.summaries,
        created_at: import.created_at,
        selected_root: import.selected_root,
        current_leaf: import.current_leaf,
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

impl ExportMessage {
    /// The message as it may be stored: every field within its limits, no reply that is still "being written".
    fn checked(self) -> Result<Message> {
        // a reply may be as long as the file allows, as it may when it is streamed
        if self.role == Role::User {
            text(&self.content)?;
        }
        self.model.as_deref().map(label).transpose()?;
        self.finish_reason.as_deref().map(label).transpose()?;
        if self.files.len() > MAX_FILES_PER_MESSAGE {
            return Err(Error::Invalid("too many attachments"));
        }
        Ok(Message {
            id: self.id,
            parent: self.parent,
            selected_child: self.selected_child,
            role: self.role,
            status: if self.status == Status::Generating { Status::Interrupted } else { self.status },
            content: self.content,
            thinking: self.thinking,
            model: self.model,
            target: self.target.map(Target::checked).transpose()?,
            usage: self.usage,
            finish_reason: self.finish_reason,
            created_at: time(self.created_at),
            updated_at: time(self.updated_at),
            files: self.files.into_iter().map(|f| FileRef { name: file_label(&f.name), mime: mime_label(&f.mime), ..f }).collect(),
        })
    }
}

fn within(size: u64, limit: usize) -> Result<()> {
    let limit = limit as u64;
    if size > limit { Err(Error::TooLarge { size, limit }) } else { Ok(()) }
}

fn base64_len(bytes: usize) -> usize {
    bytes.div_ceil(3) * 4
}

/// What an export has at the very least: each attachment once as base64, and the texts and summaries without quotes and escapes.
fn least_size(c: &Connection, conversation: ConversationId) -> Result<u64> {
    let size: i64 = c.query_row(
        "SELECT (SELECT coalesce(sum((size + 2) / 3 * 4), 0) FROM (SELECT DISTINCT f.hash, f.size FROM messages m JOIN message_files f ON f.message_id = m.id
                    WHERE m.conversation_id = ?1 AND m.deletion_id IS NULL))
              + (SELECT coalesce(sum(octet_length(content) + octet_length(thinking)), 0) FROM messages WHERE conversation_id = ?1 AND deletion_id IS NULL)
              + (SELECT coalesce(sum(octet_length(content)), 0) FROM summaries WHERE conversation_id = ?1 AND deletion_id IS NULL)",
        [conversation],
        |r| r.get(0),
    )?;
    Ok(size as u64)
}

/// A time of an import: never before 1970 and never after now.
fn time(ms: i64) -> i64 {
    ms.clamp(0, crate::now_ms())
}

/// The order to write the messages in: parents first, otherwise by their old ids. A missing parent, a repeated id or a cycle is
/// refused: a message on a cycle never becomes ready.
fn parents_first(messages: &[ExportMessage]) -> Result<Vec<usize>> {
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
fn check_pointers(import: &Export) -> Result<()> {
    let parents: HashMap<_, _> = import.messages.iter().map(|m| (m.id, m.parent)).collect();
    let child_of = |child: Option<MessageId>, parent| child.is_none_or(|c| parents.get(&c) == Some(&parent));
    let good = import.messages.iter().all(|m| child_of(m.selected_child, Some(m.id)))
        && child_of(import.selected_root, None)
        && import.current_leaf.is_none_or(|m| parents.contains_key(&m))
        && import.summaries.iter().all(|s| parents.contains_key(&s.covers_to));
    if good { Ok(()) } else { Err(Error::Invalid("the import points at a message it does not have")) }
}

/// The attachments the messages use, each checked against its size and hash.
fn check_files(import: &Export, limit: usize) -> Result<HashMap<String, Vec<u8>>> {
    const BAD: Error = Error::Invalid("an attachment does not match its size or hash");
    let mut files: HashMap<String, Vec<u8>> = HashMap::new();
    for f in import.messages.iter().flat_map(|m| &m.files) {
        if !files.contains_key(&f.hash) {
            let data = import.files.get(&f.hash).filter(|d| is_hash(&f.hash) && d.len() <= base64_len(limit)).ok_or(BAD)?;
            let bytes = BASE64_STANDARD.decode(data).map_err(|_| BAD)?;
            // the length of the text above is only a bound: base64 rounds up to whole groups
            if bytes.len() > limit || sha256(&bytes) != f.hash {
                return Err(BAD);
            }
            files.insert(f.hash.clone(), bytes);
        }
        if files[&f.hash].len() as u64 != f.size {
            return Err(BAD);
        }
    }
    Ok(files)
}
