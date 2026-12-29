//! Reading and pointing inside one conversation's tree. Every function here runs on a connection its caller already holds, most
//! of them inside the caller's transaction.

use crate::error::{Error, Result};
use crate::model::*;
use rusqlite::{params, Connection, OptionalExtension, Row};
use std::collections::HashMap;

// `CROSS JOIN` keeps SQLite on the order written: walk the few rows of the tree and look each one up. Left to itself the planner,
// which cannot know how short a path is, reads the whole table of messages instead.

/// `up`: the message `?2` of conversation `?1` and its ancestors.
const UP: &str = "WITH RECURSIVE up (id, parent_id) AS (
    SELECT id, parent_id FROM messages WHERE id = ?2 AND conversation_id = ?1 AND deletion_id IS NULL
    UNION ALL SELECT m.id, m.parent_id FROM up CROSS JOIN messages m ON m.id = up.parent_id) ";

/// `down`: the message `?1` and everything under it, hidden or not.
pub(crate) const DOWN: &str = "WITH RECURSIVE down (id) AS (
    SELECT ?1 UNION ALL SELECT m.id FROM down CROSS JOIN messages m ON m.parent_id = down.id) ";

const MESSAGE: &str = "m.id, m.parent_id, m.selected_child, m.role, m.status, m.content, m.thinking, m.model, m.target, m.usage, \
                       m.finish_reason, m.created_at, m.updated_at";

const TOOL_COLUMNS: &str = "t.seq, t.round, t.at, t.call_id, t.server, t.tool, t.function_name, t.arguments, \
                            t.status, t.result, t.is_error, t.ms, t.extra";

const CONVERSATION: &str =
    "c.id, c.title, c.pinned, c.created_at, c.updated_at, c.version, c.current_leaf, c.target, c.imported_target, c.settings";

fn json<T: serde::de::DeserializeOwned>(r: &Row, i: usize) -> rusqlite::Result<Option<T>> {
    Ok(r.get::<_, Option<String>>(i)?.and_then(|s| serde_json::from_str(&s).ok()))
}

fn message(r: &Row) -> rusqlite::Result<Message> {
    Ok(Message {
        id: r.get(0)?,
        parent: r.get(1)?,
        selected_child: r.get(2)?,
        role: r.get(3)?,
        status: r.get(4)?,
        content: r.get(5)?,
        thinking: r.get(6)?,
        model: r.get(7)?,
        target: json(r, 8)?,
        usage: json(r, 9)?,
        finish_reason: r.get(10)?,
        created_at: r.get(11)?,
        updated_at: r.get(12)?,
        files: Vec::new(),
        tools: Vec::new(),
    })
}

fn tool_call(r: &Row, at: usize) -> rusqlite::Result<ToolCall> {
    let extra: Option<String> = r.get(at + 12)?;
    Ok(ToolCall {
        seq: r.get(at)?,
        round: r.get(at + 1)?,
        at: r.get(at + 2)?,
        call_id: r.get(at + 3)?,
        server: r.get(at + 4)?,
        tool: r.get(at + 5)?,
        function_name: r.get(at + 6)?,
        arguments: r.get(at + 7)?,
        status: r.get(at + 8)?,
        result: r.get(at + 9)?,
        is_error: r.get::<_, i64>(at + 10)? != 0,
        ms: r.get(at + 11)?,
        extra: extra.and_then(|s| serde_json::from_str(&s).ok()),
    })
}

pub(crate) fn conversation(r: &Row) -> rusqlite::Result<Conversation> {
    Ok(Conversation {
        id: r.get(0)?,
        title: r.get(1)?,
        pinned: r.get(2)?,
        created_at: r.get(3)?,
        updated_at: r.get(4)?,
        version: r.get(5)?,
        current_leaf: r.get(6)?,
        target: json(r, 7)?,
        imported_target: json(r, 8)?,
        settings: json(r, 9)?.unwrap_or_default(),
    })
}

/// The conversation, unless it is deleted.
pub(crate) fn live_conversation(c: &Connection, id: ConversationId) -> Result<Conversation> {
    let sql = format!("SELECT {CONVERSATION} FROM conversations c WHERE c.id = ?1 AND c.deleted_at IS NULL");
    Ok(c.query_row(&sql, [id], conversation)?)
}

/// The message without its files, if it is in this conversation and not deleted.
pub(crate) fn live_message(c: &Connection, conversation: ConversationId, id: MessageId) -> Result<Message> {
    let sql = format!("SELECT {MESSAGE} FROM messages m WHERE m.id = ?2 AND m.conversation_id = ?1 AND m.deletion_id IS NULL");
    Ok(c.query_row(&sql, params![conversation, id], message)?)
}

/// Whether the pointer names a message of the conversation that is not deleted; `false` for no message.
pub(crate) fn alive(c: &Connection, conversation: ConversationId, id: Option<MessageId>) -> Result<bool> {
    let sql = "SELECT EXISTS (SELECT 1 FROM messages WHERE id = ?2 AND conversation_id = ?1 AND deletion_id IS NULL)";
    Ok(c.query_row(sql, params![conversation, id], |r| r.get(0))?)
}

fn read_messages(
    c: &Connection,
    sql: &str,
    files_sql: &str,
    tools_sql: &str,
    args: impl rusqlite::Params + Copy,
) -> Result<Vec<Message>> {
    let mut list = c.prepare(sql)?.query_map(args, message)?.collect::<rusqlite::Result<Vec<_>>>()?;
    let mut files: HashMap<MessageId, Vec<FileRef>> = HashMap::new();
    let mut st = c.prepare(files_sql)?;
    let mut rows = st.query(args)?;
    while let Some(r) = rows.next()? {
        let file = FileRef { hash: r.get(1)?, name: r.get(2)?, mime: r.get(3)?, size: r.get::<_, i64>(4)? as u64 };
        files.entry(r.get(0)?).or_default().push(file);
    }
    let mut tools: HashMap<MessageId, Vec<ToolCall>> = HashMap::new();
    let mut st = c.prepare(tools_sql)?;
    let mut rows = st.query(args)?;
    while let Some(r) = rows.next()? {
        tools.entry(r.get(0)?).or_default().push(tool_call(r, 1)?);
    }
    for m in &mut list {
        m.files = files.remove(&m.id).unwrap_or_default();
        m.tools = tools.remove(&m.id).unwrap_or_default();
    }
    Ok(list)
}

/// The message `leaf` and all its ancestors, the first message of the conversation first. A sibling or another conversation
/// cannot be in it: the walk only ever goes from a message to its one parent.
pub(crate) fn ancestors(c: &Connection, conversation: ConversationId, leaf: MessageId) -> Result<Vec<Message>> {
    let list = read_messages(
        c,
        // a parent is always older than its child, so the order of the ids is the order of the path
        &format!("{UP} SELECT {MESSAGE} FROM up CROSS JOIN messages m ON m.id = up.id ORDER BY m.id"),
        &format!("{UP} SELECT f.message_id, f.hash, f.name, f.mime, f.size FROM up CROSS JOIN message_files f ON f.message_id = up.id ORDER BY f.message_id, f.position"),
        &format!("{UP} SELECT t.message_id, {TOOL_COLUMNS} FROM up CROSS JOIN tool_calls t ON t.message_id = up.id ORDER BY t.message_id, t.seq"),
        params![conversation, leaf],
    )?;
    if list.is_empty() { Err(Error::NotFound) } else { Ok(list) }
}

/// Every message of a conversation that is not deleted, oldest first.
pub(crate) fn all_messages(c: &Connection, conversation: ConversationId) -> Result<Vec<Message>> {
    read_messages(
        c,
        &format!("SELECT {MESSAGE} FROM messages m WHERE m.conversation_id = ?1 AND m.deletion_id IS NULL ORDER BY m.id"),
        "SELECT f.message_id, f.hash, f.name, f.mime, f.size FROM messages m JOIN message_files f ON f.message_id = m.id
         WHERE m.conversation_id = ?1 AND m.deletion_id IS NULL ORDER BY f.message_id, f.position",
        &format!(
            "SELECT t.message_id, {TOOL_COLUMNS} FROM messages m JOIN tool_calls t ON t.message_id = m.id
             WHERE m.conversation_id = ?1 AND m.deletion_id IS NULL ORDER BY t.message_id, t.seq"
        ),
        params![conversation],
    )
}

/// The live summaries of a conversation, the longest coverage last.
pub(crate) fn summaries(c: &Connection, conversation: ConversationId) -> Result<Vec<Summary>> {
    let mut st = c.prepare(
        "SELECT covers_to, content, model, created_at FROM summaries WHERE conversation_id = ?1 AND deletion_id IS NULL ORDER BY covers_to, id",
    )?;
    let rows = st.query_map([conversation], |r| Ok(Summary { covers_to: r.get(0)?, content: r.get(1)?, model: r.get(2)?, created_at: r.get(3)? }))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Whether a message of a conversation is a live reply (for rounds and tool calls, which only replies have).
pub(crate) fn message_role(c: &Connection, message: MessageId) -> Result<Role> {
    let (role, deletion): (Role, Option<i64>) =
        c.query_row("SELECT role, deletion_id FROM messages WHERE id = ?1", [message], |r| Ok((r.get(0)?, r.get(1)?)))?;
    if deletion.is_some() {
        return Err(Error::NotFound);
    }
    Ok(role)
}

/// Whether the conversation, on any live branch, has at least one tool call row.
pub(crate) fn has_tool_calls(c: &Connection, conversation: ConversationId) -> Result<bool> {
    Ok(c.query_row(
        "SELECT EXISTS (SELECT 1 FROM tool_calls t JOIN messages m ON m.id = t.message_id
         WHERE m.conversation_id = ?1 AND m.deletion_id IS NULL)",
        [conversation],
        |r| r.get(0),
    )?)
}

/// The tools a conversation selected; none until something is saved.
pub(crate) fn conversation_tools(c: &Connection, conversation: ConversationId) -> Result<ToolsChoice> {
    let row: Option<(i64, String)> = c
        .query_row("SELECT search, mcp FROM conversation_tools WHERE conversation_id = ?1", [conversation], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let Some((search, mcp)) = row else { return Ok(ToolsChoice::default()) };
    let mcp: Vec<String> = serde_json::from_str(&mcp).map_err(|_| Error::Database(0))?;
    Ok(ToolsChoice { search: search != 0, mcp })
}

fn round_at(r: &Row, offset: usize) -> rusqlite::Result<MessageRound> {
    let extras: Option<String> = r.get(offset + 4)?;
    Ok(MessageRound {
        round: r.get(offset)?,
        at: r.get(offset + 1)?,
        reasoning: r.get(offset + 2)?,
        reasoning_field: r.get(offset + 3)?,
        extras: extras.and_then(|s| serde_json::from_str(&s).ok()),
    })
}

fn round(r: &Row) -> rusqlite::Result<MessageRound> {
    round_at(r, 0)
}

/// The rounds of one reply, in order.
pub(crate) fn rounds_of(c: &Connection, message: MessageId) -> Result<Vec<MessageRound>> {
    let mut st = c.prepare("SELECT round, at, reasoning, reasoning_field, extras FROM message_rounds WHERE message_id = ?1 ORDER BY round")?;
    let list = st.query_map([message], round)?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(list)
}

/// The rounds of every live message of a conversation, by message.
pub(crate) fn all_rounds(c: &Connection, conversation: ConversationId) -> Result<HashMap<MessageId, Vec<MessageRound>>> {
    let mut map: HashMap<MessageId, Vec<MessageRound>> = HashMap::new();
    let mut st = c.prepare(
        "SELECT r.message_id, r.round, r.at, r.reasoning, r.reasoning_field, r.extras
         FROM messages m JOIN message_rounds r ON r.message_id = m.id
         WHERE m.conversation_id = ?1 AND m.deletion_id IS NULL ORDER BY r.message_id, r.round",
    )?;
    let mut rows = st.query([conversation])?;
    while let Some(r) = rows.next()? {
        map.entry(r.get(0)?).or_default().push(round_at(r, 1)?);
    }
    Ok(map)
}

/// What a request that ends at `leaf` may contain.
pub(crate) fn request_path(c: &Connection, conversation: ConversationId, leaf: MessageId) -> Result<RequestPath> {
    let all = ancestors(c, conversation, leaf)?;
    // A summary holds when its last message is on the path: the ancestors of that message are then on it as well. The leaf itself
    // must stay a message of its own, or a request could end in nothing but notes.
    let summary = summaries(c, conversation)?
        .into_iter()
        .rfind(|s| s.covers_to < leaf && all.binary_search_by_key(&s.covers_to, |m| m.id).is_ok());
    let (covered, messages) = all.into_iter().filter(Message::is_sent).partition(|m| summary.as_ref().is_some_and(|s| m.id <= s.covers_to));
    Ok(RequestPath { summary, covered, messages })
}

/// The versions of each message on a path, by parent.
pub(crate) fn children(c: &Connection, conversation: ConversationId) -> Result<HashMap<Option<MessageId>, Vec<MessageId>>> {
    let mut map: HashMap<_, Vec<_>> = HashMap::new();
    let mut st = c.prepare("SELECT parent_id, id FROM messages WHERE conversation_id = ?1 AND deletion_id IS NULL ORDER BY id")?;
    let mut rows = st.query([conversation])?;
    while let Some(r) = rows.next()? {
        map.entry(r.get(0)?).or_default().push(r.get(1)?);
    }
    Ok(map)
}

/// The version that is selected under `parent` (`None`: among the first messages).
pub(crate) fn selected(c: &Connection, conversation: ConversationId, parent: Option<MessageId>) -> Result<Option<MessageId>> {
    Ok(match parent {
        Some(p) => c.query_row("SELECT selected_child FROM messages WHERE id = ?1", [p], |r| r.get(0))?,
        None => c.query_row("SELECT selected_root FROM conversations WHERE id = ?1", [conversation], |r| r.get(0))?,
    })
}

pub(crate) fn select(c: &Connection, conversation: ConversationId, parent: Option<MessageId>, child: Option<MessageId>) -> Result<()> {
    match parent {
        Some(p) => c.execute("UPDATE messages SET selected_child = ?2 WHERE id = ?1 AND selected_child IS NOT ?2", params![p, child])?,
        None => c.execute("UPDATE conversations SET selected_root = ?2 WHERE id = ?1", params![conversation, child])?,
    };
    Ok(())
}

/// From `from` down through the versions selected last to a message without an answer.
pub(crate) fn descend(c: &Connection, from: MessageId) -> Result<MessageId> {
    let mut at = from;
    let mut next = c.prepare(
        "SELECT k.id FROM messages m JOIN messages k ON k.parent_id = m.id AND k.deletion_id IS NULL
         WHERE m.id = ?1 ORDER BY k.id = m.selected_child DESC, k.id DESC LIMIT 1",
    )?;
    while let Some(child) = next.query_row([at], |r| r.get(0)).optional()? {
        at = child;
    }
    Ok(at)
}

/// Makes `leaf` the current leaf, and every message on the way to it the selected one of its versions.
pub(crate) fn set_leaf(c: &Connection, conversation: ConversationId, leaf: Option<MessageId>) -> Result<()> {
    if let Some(leaf) = leaf {
        c.execute(
            &format!(
                "{UP} UPDATE messages SET selected_child = up.id FROM up WHERE messages.id = up.parent_id AND messages.selected_child IS NOT up.id"
            ),
            params![conversation, leaf],
        )?;
        let root = c.query_row(&format!("{UP} SELECT id FROM up WHERE parent_id IS NULL"), params![conversation, leaf], |r| r.get(0))?;
        select(c, conversation, None, Some(root))?;
    }
    c.execute("UPDATE conversations SET current_leaf = ?2 WHERE id = ?1", params![conversation, leaf])?;
    Ok(())
}

/// The next version number; `content` also moves the conversation to the top of the list.
pub(crate) fn bump(c: &Connection, conversation: ConversationId, content: bool) -> Result<i64> {
    let now = content.then(crate::now_ms);
    Ok(c.query_row(
        "UPDATE conversations SET version = version + 1, updated_at = coalesce(?2, updated_at) WHERE id = ?1 RETURNING version",
        params![conversation, now],
        |r| r.get(0),
    )?)
}
