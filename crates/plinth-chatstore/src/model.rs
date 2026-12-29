//! What the store holds, and the checks every value passes before it is written.

use crate::error::{Error, Result};
use rusqlite::types::{Assign, FromSql, FromSqlResult, ToSql, ValueRef};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The largest attachment: one file must not swell the database and every export. The page's own limits (`plinth_engines::attachments`)
/// are lower.
pub const MAX_FILE_BYTES: usize = 32 * 1024 * 1024;
/// The longest user message or summary, in bytes. A reply has no limit of its own: what a model wrote is kept.
pub const MAX_TEXT_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_TITLE_CHARS: usize = 500;
pub const MAX_QUERY_CHARS: usize = 500;
/// The largest JSON export, in bytes, for writing and for reading back: whatever can be exported can be imported.
pub const MAX_TRANSFER_BYTES: usize = 512 * 1024 * 1024;
/// How deep settings and usage may be nested. serde_json reads 128 levels, and an export puts them a few levels down.
const MAX_JSON_DEPTH: usize = 64;

macro_rules! id {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub i64);

        impl ToSql for $name {
            fn to_sql(&self, a: Assign) -> rusqlite::Result<()> {
                self.0.to_sql(a)
            }
        }

        impl FromSql for $name {
            fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
                i64::column_result(value).map($name)
            }
        }
    };
}

id!(ConversationId);
id!(
    /// Ids grow with time, so a parent always has a smaller id than its children.
    MessageId
);
id!(
    /// One "delete this message and what follows", to undo or purge.
    DeletionId
);

macro_rules! names {
    ($name:ident { $($variant:ident = $text:literal),* $(,)? } or $fallback:ident) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
        pub enum $name { $(#[serde(rename = $text)] $variant),* }

        impl $name {
            pub fn as_str(self) -> &'static str {
                match self { $($name::$variant => $text),* }
            }
        }

        impl ToSql for $name {
            fn to_sql(&self, a: Assign) -> rusqlite::Result<()> {
                self.as_str().to_sql(a)
            }
        }

        impl FromSql for $name {
            fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
                // a word only a newer version writes; this version can only read such a database
                Ok(match value.as_str()? { $($text => $name::$variant,)* _ => $name::$fallback })
            }
        }
    };
}

names!(Role { User = "user", Assistant = "assistant" } or Assistant);
names!(Status {
    Generating = "generating",
    Done = "done",
    Stopped = "stopped",
    Failed = "failed",
    Interrupted = "interrupted",
    Refused = "refused",
} or Failed);

names!(ToolStatus {
    Awaiting = "awaiting",
    Running = "running",
    Done = "done",
    Failed = "failed",
    Denied = "denied",
    Stopped = "stopped",
    Interrupted = "interrupted",
} or Interrupted);

names!(ReasoningField {
    ReasoningContent = "reasoning_content",
    Reasoning = "reasoning",
    Thinking = "thinking",
} or ReasoningContent);

impl Default for ReasoningField {
    fn default() -> ReasoningField {
        ReasoningField::ReasoningContent
    }
}

/// What a conversation selected for tools, kept apart from its settings so an older version that does not know tools can
/// still save the settings it knows.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolsChoice {
    pub search: bool,
    /// Saved MCP server ids.
    pub mcp: Vec<String>,
}

impl ToolsChoice {
    pub(crate) fn checked(&self) -> Result<()> {
        self.mcp.iter().try_for_each(|id| tool_label(id))
    }
}

/// One tool call of a reply. `extra` is the opaque field of the call (such as Gemini's `extra_content`): kept in the
/// database, in v2 exports and in Rust callers, but never sent to the page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolCall {
    pub seq: i64,
    pub round: i64,
    /// UTF-16 offset in `messages.content` where the call was made.
    pub at: i64,
    pub call_id: String,
    pub server: String,
    pub tool: String,
    pub function_name: String,
    pub arguments: String,
    pub status: ToolStatus,
    pub result: Option<String>,
    pub is_error: bool,
    pub ms: Option<i64>,
    #[serde(skip)]
    pub extra: Option<Value>,
}

impl ToolCall {
    pub(crate) fn checked(&self) -> Result<()> {
        for n in [self.seq, self.round, self.at] {
            if n < 0 {
                return Err(Error::Invalid("a tool call field is negative"));
            }
        }
        if self.ms.is_some_and(|ms| ms < 0) {
            return Err(Error::Invalid("the duration of a tool call is negative"));
        }
        tool_label(&self.call_id)?;
        tool_label(&self.server)?;
        tool_label(&self.tool)?;
        function_name(&self.function_name)?;
        text(&self.arguments)?;
        if let Some(result) = &self.result {
            text(result)?;
        }
        if let Some(extra) = &self.extra {
            opaque_json(extra)?;
        }
        Ok(())
    }
}

/// One model request of a reply: its part of the reply's text starts at `at` in UTF-16 units, with the thinking that was
/// streamed in this round and any opaque fields on the assistant message. Server-side only, except in v2 exports.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MessageRound {
    pub round: i64,
    pub at: i64,
    pub reasoning: String,
    pub reasoning_field: ReasoningField,
    #[serde(default, deserialize_with = "present_json", skip_serializing_if = "Option::is_none")]
    pub extras: Option<Value>,
}

impl MessageRound {
    pub(crate) fn checked(&self) -> Result<()> {
        if self.round < 0 || self.at < 0 {
            return Err(Error::Invalid("a round field is negative"));
        }
        text(&self.reasoning)?;
        if let Some(extras) = &self.extras {
            opaque_json(extras)?;
        }
        Ok(())
    }
}

/// Keeps a JSON field that is written out as `null` apart from one that is missing, so an opaque object must really be an
/// object.
pub(crate) fn present_json<'de, D>(deserializer: D) -> std::result::Result<Option<Value>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Value::deserialize(deserializer).map(Some)
}

/// Checks a name or id stored with a tool call or a tool choice.
pub(crate) fn tool_label(s: &str) -> Result<()> {
    if s.is_empty() || s.len() > 500 || s.chars().any(char::is_control) || s.contains("://") {
        return Err(Error::Invalid("a tool name, call id or server id"));
    }
    Ok(())
}

/// The name of a function sent to a model: ASCII letters, digits, `_` and `-`, at most 64 of them.
pub(crate) fn function_name(s: &str) -> Result<()> {
    if s.is_empty() || s.len() > 64 || !s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') {
        return Err(Error::Invalid("the function name of a tool call"));
    }
    Ok(())
}

/// An opaque field as JSON text: an object, serialized within the text limit.
pub(crate) fn opaque_json(v: &Value) -> Result<String> {
    if !v.is_object() {
        return Err(Error::Invalid("an opaque field is not a JSON object"));
    }
    let s = v.to_string();
    text(&s)?;
    Ok(s)
}

/// The length of a text as JavaScript counts it.
pub(crate) fn utf16_len(s: &str) -> i64 {
    s.encode_utf16().count() as i64
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetKind {
    /// A model this Plinth runs.
    Local,
    /// A saved external service.
    Service,
}

/// Where a request goes, as far as the database may know it. These five fields are all there is: JSON with any other field (a
/// key, a header, a whole address) does not become a `Target`, and [`Target::checked`] cuts an address down to its host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub kind: TargetKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_id: Option<String>,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_alias: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
}

impl Target {
    /// Reads a target from JSON the way the store accepts it.
    pub fn from_json(value: Value) -> Result<Target> {
        reject_secrets(&value)?;
        serde_json::from_value::<Target>(value).map_err(|_| Error::Invalid("a target with a missing or unknown field"))?.checked()
    }

    /// The same target with `host` reduced to `host[:port]`, or an error when a field is not what its name says.
    pub fn checked(self) -> Result<Target> {
        label(&self.model)?;
        for field in [&self.service_id, &self.instance_alias].into_iter().flatten() {
            label(field)?;
        }
        Ok(Target { host: self.host.as_deref().map(host_only).transpose()?, ..self })
    }
}

/// A name, not an address: an address in one of these fields could carry a password or a key in its query.
pub(crate) fn label(s: &str) -> Result<()> {
    if s.trim().is_empty() || s.len() > 500 || s.chars().any(char::is_control) || s.contains("://") {
        return Err(Error::Invalid("a name in the target or model field"));
    }
    Ok(())
}

/// `https://user:password@host:8080/v1?key=x` -> `host:8080`.
fn host_only(address: &str) -> Result<String> {
    const BAD: Error = Error::Invalid("the host of the target");
    let rest = address.trim();
    let rest = rest.split_once("://").map_or(rest, |(_, r)| r);
    let (authority, after) = rest.split_at(rest.find(['/', '?', '#', '\\']).unwrap_or(rest.len()));
    // `user:pa/ss@host`: what comes before the first slash is then half a password, not a host
    if after.contains('@') {
        return Err(BAD);
    }
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let (host, port) = match host_port.strip_prefix('[') {
        Some(v6) => {
            let (ip, port) = v6.split_once(']').ok_or(BAD)?;
            ip.parse::<std::net::Ipv6Addr>().map_err(|_| BAD)?;
            (&host_port[..ip.len() + 2], if port.is_empty() { None } else { Some(port.strip_prefix(':').ok_or(BAD)?) })
        }
        None => {
            let (host, port) = host_port.split_once(':').map_or((host_port, None), |(h, p)| (h, Some(p)));
            if host.is_empty() || host.len() > 253 || !host.chars().all(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | '_')) {
                return Err(BAD);
            }
            (host, port)
        }
    };
    match port {
        Some(p) => Ok(format!("{host}:{}", p.parse::<u16>().map_err(|_| BAD)?)),
        None => Ok(host.to_string()),
    }
}

/// Whether a JSON field is named like a secret. `max_tokens` and `prompt_tokens` are not secrets, so a name that only contains
/// "token" is none; one that ends in it is.
fn secret_name(name: &str) -> bool {
    const ENDINGS: [&str; 11] =
        ["key", "token", "secret", "password", "passwd", "passphrase", "authorization", "bearer", "credential", "credentials", "cookie"];
    let name: String = name.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect();
    name == "headers" || ENDINGS.iter().any(|end| name.ends_with(end))
}

/// Refuses JSON with a field that is named like a secret, at any depth.
pub(crate) fn reject_secrets(value: &Value) -> Result<()> {
    match value {
        Value::Object(map) => map.iter().try_for_each(|(name, v)| if secret_name(name) { Err(Error::SecretField) } else { reject_secrets(v) }),
        Value::Array(list) => list.iter().try_for_each(reject_secrets),
        _ => Ok(()),
    }
}

/// Checked before anything else walks the value, and never deeper than the limit itself.
fn nested_within(value: &Value, levels: usize) -> bool {
    match value {
        Value::Object(map) => levels > 0 && map.values().all(|v| nested_within(v, levels - 1)),
        Value::Array(list) => levels > 0 && list.iter().all(|v| nested_within(v, levels - 1)),
        _ => true,
    }
}

fn drop_secrets(value: &mut Value) {
    match value {
        Value::Object(map) => {
            map.retain(|name, _| !secret_name(name));
            map.values_mut().for_each(drop_secrets);
        }
        Value::Array(list) => list.iter_mut().for_each(drop_secrets),
        _ => {}
    }
}

/// A row of the conversation list.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Conversation {
    pub id: ConversationId,
    pub title: String,
    pub pinned: bool,
    /// Milliseconds since 1970, like every time here.
    pub created_at: i64,
    /// The last turn. A new title or a pin does not move it.
    pub updated_at: i64,
    /// Grows with every change of the conversation except [`append`](crate::ChatStore::append). A turn must name it.
    pub version: i64,
    pub current_leaf: Option<MessageId>,
    pub target: Option<Target>,
    /// The target an imported conversation had where it came from. Only to show: it is never used to send, and the conversation
    /// has no `target` until the user picks one here.
    pub imported_target: Option<Target>,
    pub settings: Value,
}

/// Where the next page of a list starts: the last row of this page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cursor {
    pub pinned: bool,
    pub updated_at: i64,
    pub id: ConversationId,
}

impl From<&Conversation> for Cursor {
    fn from(c: &Conversation) -> Cursor {
        Cursor { pinned: c.pinned, updated_at: c.updated_at, id: c.id }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SearchHit {
    pub conversation: Conversation,
    /// The newest message with the words, on any branch. `None` when only the title has them.
    pub message: Option<MessageId>,
    /// The words with some text around them.
    pub excerpt: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileRef {
    /// SHA-256 in lower-case hex; read the bytes with [`read_file`](crate::ChatStore::read_file).
    pub hash: String,
    /// A label, never a path.
    pub name: String,
    pub mime: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Message {
    pub id: MessageId,
    pub parent: Option<MessageId>,
    pub selected_child: Option<MessageId>,
    pub role: Role,
    pub status: Status,
    pub content: String,
    pub thinking: String,
    pub model: Option<String>,
    /// Where this reply was asked for, as it was then.
    pub target: Option<Target>,
    pub usage: Option<Value>,
    pub finish_reason: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub files: Vec<FileRef>,
    pub tools: Vec<ToolCall>,
}

impl Message {
    /// Whether a later request may carry this message: not when it was refused, is still being written, or is a reply without
    /// text and without tool calls. A stopped, failed or interrupted reply with text is carried, because the user sees it and
    /// talks on from it; a reply that only called tools is carried too, so the tool records and their results stay in the
    /// history the next request is rebuilt from.
    pub fn is_sent(&self) -> bool {
        !matches!(self.status, Status::Refused | Status::Generating) && (self.role == Role::User || !self.content.trim().is_empty() || !self.tools.is_empty())
    }
}

/// A message on screen, with the versions beside it (itself included, oldest first).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ThreadMessage {
    #[serde(flatten)]
    pub message: Message,
    pub siblings: Vec<MessageId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Summary {
    /// The last message it stands for; it stands for all of that message's ancestors too.
    pub covers_to: MessageId,
    pub content: String,
    pub model: Option<String>,
    pub created_at: i64,
}

/// What a request may contain, and the only place to take it from: ancestors of one message, without what is never sent.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RequestPath {
    /// Stands for `covered`. Send it, then `messages`.
    pub summary: Option<Summary>,
    /// The messages the summary stands for, for a caller that has room to send them instead of it.
    pub covered: Vec<Message>,
    pub messages: Vec<Message>,
}

#[derive(Debug, Clone, Default)]
pub struct NewConversation {
    pub title: String,
    pub target: Option<Target>,
    /// A JSON object; `Null` means none.
    pub settings: Value,
}

#[derive(Debug, Clone)]
pub enum TurnFile {
    New { name: String, mime: String, bytes: Vec<u8> },
    /// A file a message of the same conversation already has (an edit that keeps its pictures).
    Reuse { message: MessageId, hash: String },
}

#[derive(Debug, Clone)]
pub enum TurnOp {
    /// A new message under `parent` (the current leaf, or `None` in an empty conversation), and its reply.
    Send { content: String, files: Vec<TurnFile> },
    /// Another version of a message: `parent` is the parent **of the message that is edited** (`None` for the first one).
    Edit { content: String, files: Vec<TurnFile> },
    /// Another reply to the user message `parent`.
    Regenerate,
    /// A further reply under the reply `parent`, which stopped too early.
    Continue,
}

#[derive(Debug, Clone)]
pub struct TurnRequest {
    pub conversation: ConversationId,
    pub parent: Option<MessageId>,
    /// The version the page shows.
    pub expected_version: i64,
    pub op: TurnOp,
}

/// A turn that is saved. `request`, `target` and `settings` are what they were in the transaction that saved it: send exactly these.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Turn {
    pub version: i64,
    /// The new user message; `None` for a regenerate or a continue.
    pub user: Option<MessageId>,
    /// The empty reply to append to.
    pub reply: MessageId,
    pub request: RequestPath,
    pub target: Target,
    pub settings: Value,
}

/// How a reply ended.
#[derive(Debug, Clone)]
pub struct Finish {
    pub status: Status,
    /// The final text; `None` keeps what was appended.
    pub content: Option<String>,
    pub thinking: Option<String>,
    /// The model that answered, when the service names another one than the target.
    pub model: Option<String>,
    pub usage: Option<Value>,
    pub finish_reason: Option<String>,
}

impl Finish {
    pub fn new(status: Status) -> Finish {
        Finish { status, content: None, thinking: None, model: None, usage: None, finish_reason: None }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Deleted {
    pub deletion: DeletionId,
    pub messages: usize,
    pub version: i64,
    pub current_leaf: Option<MessageId>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Purged {
    pub conversations: usize,
    pub messages: usize,
    pub files: usize,
    /// Files nothing uses that could not be removed now (another program has them open); the next purge or start tries again.
    pub files_left: usize,
}

/// The words of a Markdown export, from the caller's language.
#[derive(Debug, Clone)]
pub struct MarkdownLabels {
    pub user: String,
    pub assistant: String,
    pub attachments: String,
    pub tools: String,
}

/// The name of an attachment as it is kept: the last part of whatever path came in, without control characters.
pub(crate) fn file_label(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let clean: String = last.chars().filter(|c| !c.is_control()).take(255).collect();
    match clean.trim() {
        "" | "." | ".." => "file".to_string(),
        s => s.to_string(),
    }
}

pub(crate) fn mime_label(mime: &str) -> String {
    let ok = mime.len() <= 127 && mime.contains('/') && mime.chars().all(|c| c.is_ascii_alphanumeric() || "/.+-_;= ".contains(c));
    if ok { mime.to_string() } else { "application/octet-stream".to_string() }
}

pub(crate) fn title_label(title: &str) -> Result<String> {
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    if title.chars().count() > MAX_TITLE_CHARS {
        return Err(Error::Invalid("the title is too long"));
    }
    Ok(title)
}

pub(crate) fn text(s: &str) -> Result<()> {
    if s.len() > MAX_TEXT_BYTES { Err(Error::Invalid("the text is too long")) } else { Ok(()) }
}

/// What a service says about a reply, when it is a plain name. It may say anything, and none of it is worth the reply: an odd
/// value is stored as none. The import refuses it, so it must not get into the database either.
pub(crate) fn reported(s: Option<String>) -> Option<String> {
    s.filter(|s| label(s).is_ok())
}

/// Settings as text for the database: an object without secrets.
pub(crate) fn settings_json(v: &Value) -> Result<String> {
    match v {
        Value::Null => Ok("{}".into()),
        Value::Object(_) if !nested_within(v, MAX_JSON_DEPTH) => Err(Error::Invalid("the settings are nested too deep")),
        Value::Object(_) => reject_secrets(v).map(|()| v.to_string()),
        _ => Err(Error::Invalid("the settings are not an object")),
    }
}

pub(crate) fn target_json(t: Option<Target>) -> Result<Option<String>> {
    t.map(|t| t.checked().map(|t| serde_json::to_string(&t).expect("a target is plain JSON"))).transpose()
}

/// What a service reports about a finished reply. A field named like a secret is left out rather than refused: an odd field in
/// the numbers must not cost the user the reply they belong to. Numbers nested without end are left out altogether.
pub(crate) fn usage_json(v: Option<&Value>) -> Option<String> {
    v.filter(|v| !v.is_null() && nested_within(v, MAX_JSON_DEPTH)).map(|v| {
        let mut v = v.clone();
        drop_secrets(&mut v);
        v.to_string()
    })
}
