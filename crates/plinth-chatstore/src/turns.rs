//! Turns, branches, summaries and deletions.

use crate::error::{Error, Result};
use crate::files::Files;
use crate::model::*;
use crate::now_ms;
use crate::store::{generating, insert_conversation, ChatStore};
use crate::tree::*;
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use std::collections::HashMap;

impl ChatStore {
    /// Saves the user message, an empty reply and the new current leaf together, and returns what to send: the messages, their
    /// files and the target as they are in this same transaction. On any error nothing is saved.
    pub fn begin_turn(&self, turn: TurnRequest) -> Result<Turn> {
        let id = turn.conversation;
        self.lock().write(|tx, files| {
            let conversation = live_conversation(tx, id)?;
            if conversation.version != turn.expected_version {
                return Err(Error::Conflict { current: conversation.version });
            }
            let target = conversation.target.ok_or(Error::NoTarget)?;
            let parent = turn.parent.map(|p| live_message(tx, id, p)).transpose()?;
            if parent.as_ref().is_some_and(|p| p.status == Status::Generating) {
                return Err(Error::Invalid("the parent message is still being written"));
            }
            // `end` is the message the request ends with, which is also the parent of the reply
            let (user, end) = match turn.op {
                TurnOp::Send { content, files: list } | TurnOp::Edit { content, files: list } => {
                    let user = insert_user(tx, files, id, turn.parent, &content, list)?;
                    (Some(user), user)
                }
                TurnOp::Regenerate => match parent {
                    Some(p) if p.role == Role::User && p.is_sent() => (None, p.id),
                    _ => return Err(Error::Invalid("only a user message that was not refused can be answered again")),
                },
                TurnOp::Continue => match parent {
                    Some(p) if p.role == Role::Assistant && p.is_sent() => (None, p.id),
                    _ => return Err(Error::Invalid("only a reply with text can be continued")),
                },
            };
            tx.execute(
                "INSERT INTO messages (conversation_id, parent_id, role, status, content, model, target, created_at, updated_at)
                 VALUES (?1, ?2, 'assistant', 'generating', '', ?3, ?4, ?5, ?5)",
                params![id, end, target.model, target_json(Some(target.clone()))?, now_ms()],
            )?;
            let reply = MessageId(tx.last_insert_rowid());
            set_leaf(tx, id, Some(reply))?;
            let request = request_path(tx, id, end)?;
            Ok(Turn { version: bump(tx, id, true)?, user, reply, request, target, settings: conversation.settings })
        })
    }

    /// Adds streamed text to a reply. It is written about once a second; `true` means this call wrote. Call it with two empty
    /// strings while the stream is quiet, so the last words do not wait for the next ones. After an error the text is still held
    /// and the next write tries it again.
    pub fn append(&self, reply: MessageId, content: &str, thinking: &str) -> Result<bool> {
        self.lock().append(reply, content, thinking)
    }

    /// Writes what waits in memory for a reply at once: its text, its thinking and the current round's reasoning and extras.
    /// `true` when something was written.
    pub fn flush_reply(&self, reply: MessageId) -> Result<bool> {
        self.lock().flush_pending(reply)
    }

    /// The messages of a conversation that came from an import, oldest first. Their opaque fields are never sent back.
    pub fn imported_message_ids(&self, id: ConversationId) -> Result<Vec<MessageId>> {
        let inner = self.lock();
        live_conversation(&inner.conn, id)?;
        let mut st = inner.conn.prepare(
            "SELECT i.message_id FROM imported_messages i JOIN messages m ON m.id = i.message_id
             WHERE m.conversation_id = ?1 AND m.deletion_id IS NULL ORDER BY i.message_id",
        )?;
        let list = st.query_map([id], |r| r.get(0))?.collect::<rusqlite::Result<Vec<MessageId>>>()?;
        Ok(list)
    }

    /// Persists a steering line accepted while a reply is generating, as a user message on the conversation's
    /// current leaf after that reply, selected as the new leaf. It is part of the thread and replayed history.
    pub fn add_steering(&self, reply: MessageId, content: &str) -> Result<MessageId> {
        text(content)?;
        if content.trim().is_empty() {
            return Err(Error::Invalid("an empty message"));
        }
        self.lock().write(|tx, _| {
            let (conversation, _) = generating(tx, reply)?;
            // The conversation and reply must still be live: a reply deleted while the line waited
            // cannot receive a visible steering child or become the leaf again.
            live_conversation(tx, conversation)?;
            if live_message(tx, conversation, reply)?.role != Role::Assistant {
                return Err(Error::Invalid("steering belongs to an assistant reply"));
            }
            // Anchor to the generating reply and its existing steering messages, not to whatever
            // branch the user happens to be viewing in another chat pane.
            let mut parent = reply;
            loop {
                let next: Option<MessageId> = tx
                    .query_row(
                        "SELECT id FROM messages WHERE conversation_id = ?1 AND parent_id = ?2 AND role = 'user' AND deletion_id IS NULL ORDER BY id DESC LIMIT 1",
                        params![conversation, parent],
                        |r| Ok(MessageId(r.get(0)?)),
                    )
                    .optional()?;
                match next {
                    Some(id) => parent = id,
                    None => break,
                }
            }
            tx.execute(
                "INSERT INTO messages (conversation_id, parent_id, role, status, content, created_at, updated_at)
                 VALUES (?1, ?2, 'user', 'done', ?3, ?4, ?4)",
                params![conversation, parent, content, now_ms()],
            )?;
            let id = MessageId(tx.last_insert_rowid());
            set_leaf(tx, conversation, Some(id))?;
            bump(tx, conversation, true)?;
            Ok(id)
        })
    }

    /// Ends a reply: its final text, how it ended and what it used. Returns the new version of the conversation. A turn that was
    /// refused marks its user message as well, unless that message has another reply: neither is sent again.
    pub fn finish(&self, reply: MessageId, end: Finish) -> Result<i64> {
        self.lock().finish(reply, end)
    }

    /// The messages from the first to `leaf`, with the versions beside each: what the page shows, whatever a summary covers.
    pub fn thread(&self, conversation: ConversationId, leaf: MessageId) -> Result<Vec<ThreadMessage>> {
        let inner = self.lock();
        live_conversation(&inner.conn, conversation)?;
        let versions = children(&inner.conn, conversation)?;
        let mut list = ancestors(&inner.conn, conversation, leaf)?;
        inner.add_pending(&mut list);
        Ok(list.into_iter().map(|m| ThreadMessage { siblings: versions.get(&m.parent).cloned().unwrap_or_default(), message: m }).collect())
    }

    /// The messages a request that ends at `leaf` may contain, and nothing else: see [`RequestPath`].
    pub fn path(&self, conversation: ConversationId, leaf: MessageId) -> Result<RequestPath> {
        let inner = self.lock();
        live_conversation(&inner.conn, conversation)?;
        request_path(&inner.conn, conversation, leaf)
    }

    /// The bytes of an attachment, checked against its hash.
    pub fn read_file(&self, hash: &str) -> Result<Vec<u8>> {
        self.lock().files.read(hash)
    }

    /// Saves the start of a round of a reply: the text of the reply that comes after `at` belongs to it.
    pub fn begin_round(&self, reply: MessageId, round: i64, at: i64) -> Result<()> {
        if round < 0 || at < 0 {
            return Err(Error::Invalid("a round field is negative"));
        }
        self.lock().write(|tx, _| {
            if message_role(tx, reply)? != Role::Assistant {
                return Err(Error::Invalid("rounds belong to replies"));
            }
            let exists: bool =
                tx.query_row("SELECT EXISTS (SELECT 1 FROM message_rounds WHERE message_id = ?1 AND round = ?2)", params![reply, round], |r| r.get(0))?;
            if exists {
                return Err(Error::Invalid("a round of this reply is already saved"));
            }
            tx.execute(
                "INSERT INTO message_rounds (message_id, round, at, reasoning, reasoning_field, extras) VALUES (?1, ?2, ?3, '', ?4, NULL)",
                params![reply, round, at, ReasoningField::ReasoningContent],
            )?;
            Ok(())
        })
    }

    /// Writes a whole round of a reply, adding it or replacing what was saved for its number.
    pub fn save_round(&self, reply: MessageId, round: &MessageRound) -> Result<()> {
        round.checked()?;
        let extras = round.extras.as_ref().map(opaque_json).transpose()?;
        self.lock().write(|tx, _| {
            if message_role(tx, reply)? != Role::Assistant {
                return Err(Error::Invalid("rounds belong to replies"));
            }
            tx.execute(
                "INSERT INTO message_rounds (message_id, round, at, reasoning, reasoning_field, extras) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(message_id, round) DO UPDATE SET at = excluded.at, reasoning = excluded.reasoning,
                     reasoning_field = excluded.reasoning_field, extras = excluded.extras",
                params![reply, round.round, round.at, round.reasoning, round.reasoning_field, extras],
            )?;
            Ok(())
        })
    }

    /// The rounds of a reply, in order.
    pub fn rounds(&self, conversation: ConversationId, reply: MessageId) -> Result<Vec<MessageRound>> {
        let inner = self.lock();
        if !alive(&inner.conn, conversation, Some(reply))? {
            return Err(Error::NotFound);
        }
        rounds_of(&inner.conn, reply)
    }

    /// Saves streamed text of a reply together with the current round's reasoning and opaque extras, about once a second.
    /// The text and the round are written in one transaction. `extras` replaces what the round had; `None` leaves it.
    pub fn append_round(
        &self,
        reply: MessageId,
        round: i64,
        content: &str,
        thinking: &str,
        reasoning: &str,
        reasoning_field: ReasoningField,
        extras: Option<&serde_json::Value>,
    ) -> Result<bool> {
        self.lock().append_round(reply, round, content, thinking, reasoning, reasoning_field, extras)
    }

    /// Adds a tool call row to a reply. It is written before the page hears of the call; a status change is saved with
    /// [`update_tool_call`](Self::update_tool_call).
    pub fn add_tool_call(&self, reply: MessageId, call: &ToolCall) -> Result<()> {
        call.checked()?;
        self.lock().write(|tx, _| {
            if message_role(tx, reply)? != Role::Assistant {
                return Err(Error::Invalid("tool calls belong to replies"));
            }
            let round_exists: bool =
                tx.query_row("SELECT EXISTS (SELECT 1 FROM message_rounds WHERE message_id = ?1 AND round = ?2)", params![reply, call.round], |r| r.get(0))?;
            if !round_exists {
                return Err(Error::Invalid("the round of a tool call is not saved"));
            }
            let seq_exists: bool =
                tx.query_row("SELECT EXISTS (SELECT 1 FROM tool_calls WHERE message_id = ?1 AND seq = ?2)", params![reply, call.seq], |r| r.get(0))?;
            if seq_exists {
                return Err(Error::Invalid("a tool call of this reply has this sequence number"));
            }
            insert_tool_call(tx, reply, call)
        })
    }

    /// Saves a new status and result of a tool call, after the call was added.
    pub fn update_tool_call(
        &self,
        reply: MessageId,
        seq: i64,
        status: ToolStatus,
        result: Option<&str>,
        is_error: bool,
        ms: Option<i64>,
    ) -> Result<()> {
        if seq < 0 || ms.is_some_and(|ms| ms < 0) {
            return Err(Error::Invalid("a tool call field is negative"));
        }
        if let Some(result) = result {
            text(result)?;
        }
        self.lock().write(|tx, _| {
            if message_role(tx, reply)? != Role::Assistant {
                return Err(Error::Invalid("tool calls belong to replies"));
            }
            let changed = tx.execute(
                "UPDATE tool_calls SET status = ?3, result = ?4, is_error = ?5, ms = ?6 WHERE message_id = ?1 AND seq = ?2",
                params![reply, seq, status, result, is_error as i64, ms],
            )?;
            if changed == 0 {
                return Err(Error::NotFound);
            }
            Ok(())
        })
    }

    /// Saves the opaque extra content of a tool call (for Pi: image blocks kept for rebuilding the session, while the
    /// card's result stays plain text). It does not touch status, result, is_error or ms.
    pub fn update_tool_call_extra(&self, reply: MessageId, seq: i64, extra: &serde_json::Value) -> Result<()> {
        if seq < 0 {
            return Err(Error::Invalid("a tool call field is negative"));
        }
        let extra = opaque_json(extra)?;
        self.lock().write(|tx, _| {
            if message_role(tx, reply)? != Role::Assistant {
                return Err(Error::Invalid("tool calls belong to replies"));
            }
            let changed = tx.execute(
                "UPDATE tool_calls SET extra = ?3 WHERE message_id = ?1 AND seq = ?2",
                params![reply, seq, extra],
            )?;
            if changed == 0 {
                return Err(Error::NotFound);
            }
            Ok(())
        })
    }

    /// Shows another version: `message` becomes the selected one among its siblings, and the conversation continues below it
    /// where the user last was. The choice is remembered.
    pub fn select_branch(&self, conversation: ConversationId, message: MessageId) -> Result<Conversation> {
        self.lock().write(|tx, _| {
            live_conversation(tx, conversation)?;
            live_message(tx, conversation, message)?;
            set_leaf(tx, conversation, Some(descend(tx, message)?))?;
            bump(tx, conversation, false)?;
            live_conversation(tx, conversation)
        })
    }

    /// Notes that stand for `covers_to` and everything before it. They are used only by requests that have all of it on their
    /// path, and stop with it when any of it is deleted.
    pub fn add_summary(&self, conversation: ConversationId, covers_to: MessageId, content: &str, model: Option<&str>) -> Result<i64> {
        text(content)?;
        if content.trim().is_empty() {
            return Err(Error::Invalid("an empty summary"));
        }
        model.map(label).transpose()?;
        self.lock().write(|tx, _| {
            live_conversation(tx, conversation)?;
            if ancestors(tx, conversation, covers_to)?.iter().any(|m| m.status == Status::Generating) {
                return Err(Error::Invalid("a summary of a reply that is still being written"));
            }
            insert_summary(tx, conversation, covers_to, content, model, now_ms())?;
            bump(tx, conversation, false)
        })
    }

    /// A new conversation that starts with the messages up to `leaf`. Other branches are not copied; attachments are shared, not
    /// copied.
    pub fn fork(&self, conversation: ConversationId, leaf: MessageId, title: &str) -> Result<Conversation> {
        let title = title_label(title)?;
        self.lock().write(|tx, _| {
            let from = live_conversation(tx, conversation)?;
            let path = ancestors(tx, conversation, leaf)?;
            if path.iter().any(|m| m.status == Status::Generating) {
                return Err(Error::Invalid("a reply is still being written"));
            }
            let (target, imported) = (target_json(from.target)?, target_json(from.imported_target)?);
            let id = insert_conversation(tx, &title, now_ms(), target, imported, settings_json(&from.settings)?)?;
            let mut copies: HashMap<MessageId, MessageId> = HashMap::new();
            let mut last = None;
            for m in &path {
                let new = insert_message(tx, id, last, m)?;
                copy_tools(tx, m.id, new)?;
                tx.execute(
                    "INSERT OR IGNORE INTO imported_messages (message_id) SELECT ?2 WHERE EXISTS (SELECT 1 FROM imported_messages WHERE message_id = ?1)",
                    params![m.id, new],
                )?;
                copies.insert(m.id, new);
                last = Some(new);
            }
            let choice: Option<(i64, String)> = tx
                .query_row("SELECT search, mcp FROM conversation_tools WHERE conversation_id = ?1", [conversation], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            if let Some((search, mcp)) = choice {
                tx.execute("INSERT INTO conversation_tools (conversation_id, search, mcp) VALUES (?1, ?2, ?3)", params![id, search, mcp])?;
            }
            for s in summaries(tx, conversation)? {
                if let Some(end) = copies.get(&s.covers_to) {
                    insert_summary(tx, id, *end, &s.content, s.model.as_deref(), s.created_at)?;
                }
            }
            set_leaf(tx, id, last)?;
            live_conversation(tx, id)
        })
    }

    /// Hides a message and everything under it, on every branch. A summary that covers any of it stops being used, and the page
    /// moves to the version beside it or to the message before it.
    pub fn delete_message(&self, conversation: ConversationId, message: MessageId) -> Result<Deleted> {
        self.lock().write(|tx, _| {
            let old_leaf = live_conversation(tx, conversation)?.current_leaf;
            let parent = live_message(tx, conversation, message)?.parent;
            let old_selected = selected(tx, conversation, parent)?;
            tx.execute(
                "INSERT INTO deletions (conversation_id, top, created_at, old_leaf, old_selected) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![conversation, message, now_ms(), old_leaf, old_selected],
            )?;
            let deletion = DeletionId(tx.last_insert_rowid());
            let hide = |table: &str, id: &str| {
                let sql = format!("{DOWN} UPDATE {table} SET deletion_id = ?2 WHERE {id} IN (SELECT id FROM down) AND deletion_id IS NULL");
                tx.execute(&sql, params![message, deletion])
            };
            let messages = hide("messages", "id")?;
            hide("summaries", "covers_to")?;
            if old_selected == Some(message) {
                // the version before it, else the one after it
                let beside = tx
                    .query_row(
                        "SELECT id FROM messages WHERE conversation_id = ?1 AND parent_id IS ?2 AND deletion_id IS NULL
                         ORDER BY id < ?3 DESC, abs(id - ?3) LIMIT 1",
                        params![conversation, parent, message],
                        |r| r.get(0),
                    )
                    .optional()?;
                select(tx, conversation, parent, beside)?;
            }
            let new_selected = selected(tx, conversation, parent)?;
            let mut new_leaf = old_leaf;
            if !alive(tx, conversation, old_leaf)? {
                new_leaf = new_selected.map(|beside| descend(tx, beside)).transpose()?.or(parent);
                set_leaf(tx, conversation, new_leaf)?;
            }
            tx.execute("UPDATE deletions SET new_leaf = ?2, new_selected = ?3 WHERE id = ?1", params![deletion, new_leaf, new_selected])?;
            Ok(Deleted { deletion, messages, version: bump(tx, conversation, false)?, current_leaf: new_leaf })
        })
    }

    /// Brings back what [`delete_message`](Self::delete_message) hid: the messages, the summaries, and the page's place, unless
    /// the user has moved on since. Refused while a message above it is deleted too; undo that one first.
    pub fn undo_delete_message(&self, deletion: DeletionId) -> Result<Conversation> {
        type Pointer = Option<MessageId>;
        self.lock().write(|tx, _| {
            let (id, top): (ConversationId, MessageId) =
                tx.query_row("SELECT conversation_id, top FROM deletions WHERE id = ?1", [deletion], |r| Ok((r.get(0)?, r.get(1)?)))?;
            let (old_leaf, new_leaf, old_selected, new_selected): (Pointer, Pointer, Pointer, Pointer) = tx.query_row(
                "SELECT old_leaf, new_leaf, old_selected, new_selected FROM deletions WHERE id = ?1",
                [deletion],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?;
            let leaf = live_conversation(tx, id)?.current_leaf;
            let parent: Pointer = tx.query_row("SELECT parent_id FROM messages WHERE id = ?1", [top], |r| r.get(0))?;
            if parent.is_some() && !alive(tx, id, parent)? {
                return Err(Error::Invalid("a message above it is deleted as well"));
            }
            tx.execute("UPDATE messages SET deletion_id = NULL WHERE deletion_id = ?1", [deletion])?;
            tx.execute("UPDATE summaries SET deletion_id = NULL WHERE deletion_id = ?1", [deletion])?;
            // The rule of `finish`, the other way round: a question with a reply that was not refused is not refused either.
            tx.execute(
                "UPDATE messages SET status = 'done' WHERE id = ?1 AND role = 'user' AND status = 'refused'
                     AND (SELECT status FROM messages WHERE id = ?2) <> 'refused'",
                params![parent, top],
            )?;
            tx.execute("DELETE FROM deletions WHERE id = ?1", [deletion])?;

            let now_selected = selected(tx, id, parent)?;
            if now_selected.is_none() || now_selected == new_selected {
                select(tx, id, parent, if alive(tx, id, old_selected)? { old_selected } else { Some(top) })?;
            }
            if leaf == new_leaf && alive(tx, id, old_leaf)? {
                set_leaf(tx, id, old_leaf)?;
            } else if leaf == parent {
                // the page stands where the messages end only because these were gone
                set_leaf(tx, id, Some(descend(tx, top)?))?;
            } else {
                // the user moved on: the versions on the way to where they are stay the selected ones
                set_leaf(tx, id, leaf)?;
            }
            bump(tx, id, false)?;
            live_conversation(tx, id)
        })
    }

    /// Hides a conversation. Undo it or purge it.
    pub fn delete_conversation(&self, id: ConversationId) -> Result<()> {
        self.lock().write(|tx, _| {
            live_conversation(tx, id)?;
            tx.execute("UPDATE conversations SET deleted_at = ?2 WHERE id = ?1", params![id, now_ms()])?;
            bump(tx, id, false).map(|_| ())
        })
    }

    pub fn undo_delete_conversation(&self, id: ConversationId) -> Result<Conversation> {
        self.lock().write(|tx, _| {
            if tx.execute("UPDATE conversations SET deleted_at = NULL WHERE id = ?1 AND deleted_at IS NOT NULL", [id])? == 0 {
                return Err(Error::NotFound);
            }
            bump(tx, id, false)?;
            live_conversation(tx, id)
        })
    }

    /// Really removes everything that was deleted at `until` or before (milliseconds since 1970), and the attachments nothing
    /// uses any more. For an undo time of ten seconds, call it with `now_ms() - 10_000`. Right after an upgrade the copy from
    /// before still holds the text, until the next start removes that copy.
    pub fn purge_deleted(&self, until: i64) -> Result<Purged> {
        self.lock().purge(until).map(|(purged, _)| purged)
    }

    /// The same, also returning the conversations that were really removed so a caller can clean their sidecar files.
    pub fn purge_deleted_collect(&self, until: i64) -> Result<(Purged, Vec<ConversationId>)> {
        self.lock().purge(until)
    }

    /// Every conversation that still exists in the database, including deleted ones waiting for their undo window to end.
    pub fn conversation_ids(&self) -> Result<Vec<ConversationId>> {
        let inner = self.lock();
        let mut st = inner.conn.prepare("SELECT id FROM conversations ORDER BY id")?;
        let list = st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<Vec<ConversationId>>>()?;
        Ok(list)
    }
}

/// Adds a tool call row. Its values were checked by the caller.
pub(crate) fn insert_tool_call(c: &Connection, message: MessageId, call: &ToolCall) -> Result<()> {
    let extra = call.extra.as_ref().map(opaque_json).transpose()?;
    c.execute(
        "INSERT INTO tool_calls (message_id, seq, round, at, call_id, server, tool, function_name, arguments, status, result, is_error, ms, extra)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        params![
            message,
            call.seq,
            call.round,
            call.at,
            call.call_id,
            call.server,
            call.tool,
            call.function_name,
            call.arguments,
            call.status,
            call.result,
            call.is_error as i64,
            call.ms,
            extra
        ],
    )?;
    Ok(())
}

/// Marks a message as brought in by an import.
pub(crate) fn insert_imported(c: &Connection, message: MessageId) -> Result<()> {
    c.execute("INSERT OR IGNORE INTO imported_messages (message_id) VALUES (?1)", [message])?;
    Ok(())
}

/// Adds a round row. Its values were checked by the caller.
pub(crate) fn insert_round(c: &Connection, message: MessageId, round: &MessageRound) -> Result<()> {
    let extras = round.extras.as_ref().map(opaque_json).transpose()?;
    c.execute(
        "INSERT INTO message_rounds (message_id, round, at, reasoning, reasoning_field, extras) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![message, round.round, round.at, round.reasoning, round.reasoning_field, extras],
    )?;
    Ok(())
}

/// Copies the tool rows and rounds of a message to its copy made by a fork.
fn copy_tools(c: &Connection, from: MessageId, to: MessageId) -> Result<()> {
    c.execute(
        "INSERT INTO tool_calls (message_id, seq, round, at, call_id, server, tool, function_name, arguments, status, result, is_error, ms, extra)
         SELECT ?2, seq, round, at, call_id, server, tool, function_name, arguments, status, result, is_error, ms, extra
         FROM tool_calls WHERE message_id = ?1",
        params![from, to],
    )?;
    c.execute(
        "INSERT INTO message_rounds (message_id, round, at, reasoning, reasoning_field, extras)
         SELECT ?2, round, at, reasoning, reasoning_field, extras FROM message_rounds WHERE message_id = ?1",
        params![from, to],
    )?;
    Ok(())
}

/// A copy of `m` under `parent` in `conversation`, with a new id and the same attachments. Its values were checked by the caller.
pub(crate) fn insert_message(c: &Connection, conversation: ConversationId, parent: Option<MessageId>, m: &Message) -> Result<MessageId> {
    c.execute(
        "INSERT INTO messages (conversation_id, parent_id, role, status, content, thinking, model, target, usage, finish_reason, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            conversation,
            parent,
            m.role,
            m.status,
            m.content,
            m.thinking,
            m.model,
            target_json(m.target.clone())?,
            usage_json(m.usage.as_ref()),
            m.finish_reason,
            m.created_at,
            m.updated_at
        ],
    )?;
    let id = MessageId(c.last_insert_rowid());
    insert_files(c, id, &m.files)?;
    Ok(id)
}

fn insert_files(c: &Connection, message: MessageId, files: &[FileRef]) -> Result<()> {
    for (i, f) in files.iter().enumerate() {
        c.execute(
            "INSERT INTO message_files (message_id, position, hash, name, mime, size) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![message, i as i64, f.hash, f.name, f.mime, f.size as i64],
        )?;
    }
    Ok(())
}

pub(crate) fn insert_summary(c: &Connection, conversation: ConversationId, covers_to: MessageId, content: &str, model: Option<&str>, at: i64) -> Result<()> {
    c.execute(
        "INSERT INTO summaries (conversation_id, covers_to, content, model, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![conversation, covers_to, content, model, at],
    )?;
    Ok(())
}

fn insert_user(
    tx: &Transaction,
    files: &mut Files,
    conversation: ConversationId,
    parent: Option<MessageId>,
    content: &str,
    list: Vec<TurnFile>,
) -> Result<MessageId> {
    text(content)?;
    if content.trim().is_empty() && list.is_empty() {
        return Err(Error::Invalid("an empty message"));
    }
    let mut refs = Vec::with_capacity(list.len());
    for f in list {
        refs.push(match f {
            TurnFile::New { name, mime, bytes } => {
                if bytes.len() > MAX_FILE_BYTES {
                    return Err(Error::Invalid("an attachment is too large"));
                }
                FileRef { hash: files.put(&bytes)?, name: file_label(&name), mime: mime_label(&mime), size: bytes.len() as u64 }
            }
            TurnFile::Reuse { message, hash } => {
                live_message(tx, conversation, message)?;
                tx.query_row(
                    "SELECT hash, name, mime, size FROM message_files WHERE message_id = ?1 AND hash = ?2 LIMIT 1",
                    params![message, hash],
                    |r| Ok(FileRef { hash: r.get(0)?, name: r.get(1)?, mime: r.get(2)?, size: r.get::<_, i64>(3)? as u64 }),
                )?
            }
        });
    }
    tx.execute(
        "INSERT INTO messages (conversation_id, parent_id, role, status, content, created_at, updated_at) VALUES (?1, ?2, 'user', 'done', ?3, ?4, ?4)",
        params![conversation, parent, content, now_ms()],
    )?;
    let id = MessageId(tx.last_insert_rowid());
    insert_files(tx, id, &refs)?;
    Ok(id)
}
