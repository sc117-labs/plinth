use crate::error::{Error, Result};
use crate::files::Files;
use crate::model::*;
use crate::now_ms;
use crate::open;
use crate::tree::*;
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How long appended text may wait in memory. A crash loses at most this much, plus the time to the next `append`.
const FLUSH_EVERY: Duration = Duration::from_secs(1);

/// The saved conversations of one data folder, or one set of temporary ones. Share it behind an `Arc`: calls from several
/// threads run one after another.
pub struct ChatStore {
    inner: Mutex<Inner>,
}

pub(crate) struct Inner {
    // the connection is dropped before the lock is let go
    pub conn: Connection,
    pub files: Files,
    /// Streamed text that is not in the database yet.
    pub pending: HashMap<MessageId, Pending>,
    /// The version of a database only a newer Plinth may write.
    newer: Option<i64>,
    /// Purged text may still be in the write-ahead log: the log is to be emptied by the next purge that can.
    log_owed: bool,
    _lock: Option<std::fs::File>,
}

pub(crate) struct Pending {
    content: String,
    thinking: String,
    pub since: Instant,
    round: Option<PendingRound>,
}

#[derive(Clone)]
struct PendingRound {
    round: i64,
    reasoning: String,
    reasoning_field: ReasoningField,
    extras: Option<String>,
    dirty: bool,
}

/// What opening the store found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OpenReport {
    /// The database was damaged (or gone, with its attachments still there) and an empty one took its place: the folder with
    /// everything the old one had. Tell the user; nothing here ever removes it.
    pub preserved: Option<PathBuf>,
    /// The database is of a newer Plinth: it can be read, and every change is [`Error::Newer`].
    pub read_only: bool,
    /// Replies the last run was still writing.
    pub interrupted: usize,
    /// The schema was upgraded; a copy from before is kept until the next good start.
    pub upgraded: bool,
}

const START: Cursor = Cursor { pinned: true, updated_at: i64::MAX, id: ConversationId(i64::MAX) };

impl ChatStore {
    /// Opens the conversations of a data folder, or makes them. A lock, a full disk, a missing permission or an I/O error is
    /// returned and leaves the files as they are; only a database that SQLite itself finds damaged is set aside and replaced.
    pub fn open(data_dir: &Path) -> Result<(ChatStore, OpenReport)> {
        Self::open_with(data_dir, open::MIGRATIONS)
    }

    pub(crate) fn open_with(data_dir: &Path, migrations: &[&str]) -> Result<(ChatStore, OpenReport)> {
        open::check_sqlite()?;
        let chat = data_dir.join("chat");
        crate::files::private_dir(&chat)?;
        let lock = open::lock(&chat)?;
        let mut opened = open::open(&chat, migrations)?;
        let read_only = opened.newer.is_some();
        if !read_only {
            // Additive tables only: `user_version` stays 1 and no existing row or table changes.
            let tx = opened.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let had_imported: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'imported_messages')",
                [],
                |r| r.get(0),
            )?;
            tx.execute_batch(open::TOOLS_SCHEMA)?;
            if !had_imported {
                // A database from before this table: every message an imported conversation already holds counts as
                // brought in by the import. Messages written after this open are not among them.
                tx.execute(
                    "INSERT OR IGNORE INTO imported_messages (message_id)
                     SELECT m.id FROM messages m JOIN conversations c ON c.id = m.conversation_id WHERE c.imported_target IS NOT NULL",
                    [],
                )?;
            }
            #[cfg(test)]
            if crate::tests::fail_tools_schema_now() {
                return Err(Error::Database(0));
            }
            tx.commit()?;
        }
        let mut report = OpenReport { preserved: opened.preserved, read_only, interrupted: 0, upgraded: opened.upgraded };
        let mut inner =
            Inner { conn: opened.conn, files: Files::Dir(chat.join("files")), pending: HashMap::new(), newer: opened.newer, log_owed: true, _lock: Some(lock) };
        if !report.read_only {
            report.interrupted = inner.conn.execute("UPDATE messages SET status = 'interrupted' WHERE status = 'generating'", [])?;
            inner.conn.execute("UPDATE tool_calls SET status = 'interrupted' WHERE status IN ('awaiting', 'running')", [])?;
            // the housekeeping of the last run: none of it may keep the user from the conversations
            let tidy = if report.upgraded { Ok(()) } else { open::drop_snapshots(&inner.conn, &chat) };
            for done in [tidy, inner.purge(i64::MAX).map(|_| ())] {
                if let Err(e) = done {
                    log::warn!("chat store: cleaning up at the start failed: {e}");
                }
            }
        }
        log::info!(
            "chat store: open (read-only {}, interrupted {}, set aside {})",
            report.read_only,
            report.interrupted,
            report.preserved.is_some()
        );
        Ok((ChatStore { inner: Mutex::new(inner) }, report))
    }

    /// Conversations that are gone when this is dropped, with attachments kept in memory. The interface is the same.
    pub fn temporary() -> Result<ChatStore> {
        open::check_sqlite()?;
        let conn = Connection::open_in_memory()?;
        open::configure(&conn, false)?;
        conn.execute_batch(&open::MIGRATIONS.concat())?;
        conn.execute_batch(open::TOOLS_SCHEMA)?;
        // Ids far from those of the saved conversations, so a mixed-up id finds nothing instead of another conversation. They
        // still fit a JavaScript number.
        let start = (1i64 << 40) + (now_ms() & 0xffff_ffff) * 1024;
        for table in ["conversations", "messages", "deletions"] {
            conn.execute("INSERT INTO sqlite_sequence (name, seq) VALUES (?1, ?2)", params![table, start])?;
        }
        let inner = Inner { conn, files: Files::Memory(HashMap::new()), pending: HashMap::new(), newer: None, log_owed: false, _lock: None };
        Ok(ChatStore { inner: Mutex::new(inner) })
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, Inner> {
        // a panic inside a call rolled its transaction back, so the store is still good
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn create(&self, new: NewConversation) -> Result<Conversation> {
        let (title, target, settings) = (title_label(&new.title)?, target_json(new.target)?, settings_json(&new.settings)?);
        self.lock().write(|tx, _| {
            let id = insert_conversation(tx, &title, now_ms(), target, None, settings)?;
            live_conversation(tx, id)
        })
    }

    pub fn get(&self, id: ConversationId) -> Result<Conversation> {
        live_conversation(&self.lock().conn, id)
    }

    /// One page of the conversations: pinned first, then the last used first. `after` is the last row of the page before.
    pub fn list(&self, after: Option<Cursor>, limit: usize) -> Result<Vec<Conversation>> {
        let after = after.unwrap_or(START);
        let inner = self.lock();
        let mut st = inner.conn.prepare(&format!("{LIST} LIMIT ?4"))?;
        let rows = st.query_map(params![after.pinned as i64, after.updated_at, after.id, limit as i64], conversation)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The conversations whose title or any message contains `words` exactly as typed (upper and lower case of A-Z are the
    /// same), in the order of [`list`](Self::list).
    pub fn search(&self, words: &str, after: Option<Cursor>, limit: usize) -> Result<Vec<SearchHit>> {
        let words = words.trim();
        if words.is_empty() {
            return Ok(Vec::new());
        }
        if words.chars().count() > MAX_QUERY_CHARS || words.contains('\0') {
            return Err(Error::Invalid("the search text"));
        }
        let pattern = format!("%{}%", words.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
        let after = after.unwrap_or(START);
        let inner = self.lock();
        let mut title = inner.conn.prepare("SELECT ?1 LIKE ?2 ESCAPE '\\'")?;
        let mut newest = inner.conn.prepare(
            "SELECT id, content FROM messages WHERE conversation_id = ?1 AND deletion_id IS NULL AND content LIKE ?2 ESCAPE '\\'
             ORDER BY id DESC LIMIT 1",
        )?;
        // one conversation at a time, so a full page stops the search
        let mut st = inner.conn.prepare(LIST)?;
        let mut rows = st.query(params![after.pinned as i64, after.updated_at, after.id])?;
        let mut hits = Vec::new();
        while hits.len() < limit {
            let Some(row) = rows.next()? else { break };
            let conversation = conversation(row)?;
            let found: Option<(MessageId, String)> =
                newest.query_row(params![conversation.id, pattern], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
            let (message, text) = match found {
                Some((id, content)) => (Some(id), content),
                None if title.query_row(params![conversation.title, pattern], |r| r.get(0))? => (None, conversation.title.clone()),
                None => continue,
            };
            hits.push(SearchHit { message, excerpt: excerpt(&text, words), conversation });
        }
        Ok(hits)
    }

    pub fn rename(&self, id: ConversationId, title: &str) -> Result<i64> {
        self.set(id, "title", title_label(title)?)
    }

    pub fn set_pinned(&self, id: ConversationId, pinned: bool) -> Result<i64> {
        self.set(id, "pinned", pinned)
    }

    /// Where the next turns go. Only the fields of [`Target`] exist, so there is nowhere to put a key.
    pub fn set_target(&self, id: ConversationId, target: Option<Target>) -> Result<i64> {
        self.set(id, "target", target_json(target)?)
    }

    pub fn set_settings(&self, id: ConversationId, settings: &serde_json::Value) -> Result<i64> {
        self.set(id, "settings", settings_json(settings)?)
    }

    /// What a conversation selected for tools; none when nothing was saved yet.
    pub fn tools(&self, id: ConversationId) -> Result<ToolsChoice> {
        let inner = self.lock();
        live_conversation(&inner.conn, id)?;
        conversation_tools(&inner.conn, id)
    }

    /// Saves the tool selection of a conversation and returns its new version.
    pub fn set_tools(&self, id: ConversationId, tools: &ToolsChoice) -> Result<i64> {
        tools.checked()?;
        let mcp = serde_json::to_string(&tools.mcp).map_err(|_| Error::Invalid("the tools of a conversation"))?;
        self.lock().write(|tx, _| {
            live_conversation(tx, id)?;
            tx.execute(
                "INSERT INTO conversation_tools (conversation_id, search, mcp) VALUES (?1, ?2, ?3)
                 ON CONFLICT(conversation_id) DO UPDATE SET search = excluded.search, mcp = excluded.mcp",
                params![id, tools.search as i64, mcp],
            )?;
            bump(tx, id, false)
        })
    }

    fn set(&self, id: ConversationId, column: &'static str, value: impl rusqlite::ToSql) -> Result<i64> {
        self.lock().write(|tx, _| {
            live_conversation(tx, id)?;
            tx.execute(&format!("UPDATE conversations SET {column} = ?2 WHERE id = ?1"), params![id, value])?;
            bump(tx, id, false)
        })
    }
}

const LIST: &str = "SELECT c.id, c.title, c.pinned, c.created_at, c.updated_at, c.version, c.current_leaf, c.target, c.imported_target, c.settings
    FROM conversations c WHERE c.deleted_at IS NULL AND (c.pinned, c.updated_at, c.id) < (?1, ?2, ?3)
    ORDER BY c.pinned DESC, c.updated_at DESC, c.id DESC";

impl Inner {
    pub fn writable(&self) -> Result<()> {
        match self.newer {
            Some(found) => Err(Error::Newer { found, supported: open::MIGRATIONS.len() as i64 }),
            None => Ok(()),
        }
    }

    /// Runs `f` in one write transaction: all of it is saved, durably, before this returns, or none of it is.
    pub fn write<T>(&mut self, f: impl FnOnce(&Transaction, &mut Files) -> Result<T>) -> Result<T> {
        self.writable()?;
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let value = f(&tx, &mut self.files)?;
        tx.commit()?;
        Ok(value)
    }

    /// Text that is still waiting to be written belongs to what the user sees.
    pub fn add_pending(&self, list: &mut [Message]) {
        for m in list.iter_mut().filter(|m| m.status == Status::Generating) {
            if let Some(p) = self.pending.get(&m.id) {
                m.content.push_str(&p.content);
                m.thinking.push_str(&p.thinking);
            }
        }
    }

    pub fn append(&mut self, reply: MessageId, content: &str, thinking: &str) -> Result<bool> {
        self.append_into(reply, content, thinking, None)
    }

    /// The same as [`append`](Self::append), with the current round's reasoning and opaque extras kept in the same
    /// transaction as the text. `extras` replaces what the round had; `None` leaves it as it is.
    pub fn append_round(
        &mut self,
        reply: MessageId,
        round: i64,
        content: &str,
        thinking: &str,
        reasoning: &str,
        reasoning_field: ReasoningField,
        extras: Option<&serde_json::Value>,
    ) -> Result<bool> {
        self.append_into(reply, content, thinking, Some((round, reasoning, reasoning_field, extras)))
    }

    fn append_into(
        &mut self,
        reply: MessageId,
        content: &str,
        thinking: &str,
        round: Option<(i64, &str, ReasoningField, Option<&serde_json::Value>)>,
    ) -> Result<bool> {
        self.writable()?;
        let round_args = match round {
            Some((r, reasoning, field, extras)) => {
                if r < 0 {
                    return Err(Error::Invalid("a round of a reply is negative"));
                }
                text(reasoning)?;
                let extras = extras.map(opaque_json).transpose()?;
                if let Some(pr) = self.pending.get(&reply).and_then(|p| p.round.as_ref()) {
                    if pr.round == r && pr.reasoning.len() + reasoning.len() > MAX_TEXT_BYTES {
                        return Err(Error::Invalid("the text is too long"));
                    }
                }
                Some((r, reasoning, field, extras))
            }
            None => None,
        };
        // Starting another round flushes what the previous one still holds, rather than rejecting a fast reply.
        let switch = round_args.as_ref().is_some_and(|(r, ..)| {
            self.pending.get(&reply).is_some_and(|p| {
                p.round.as_ref().is_none_or(|pr| pr.round != *r) && (!p.content.is_empty() || !p.thinking.is_empty() || p.round.as_ref().is_some_and(|pr| pr.dirty))
            })
        });
        if switch {
            self.flush_pending(reply)?;
            if let Some(p) = self.pending.get_mut(&reply) {
                p.since = Instant::now();
            }
        }
        let mut failed = None;
        if !self.pending.contains_key(&reply) {
            let known = generating(&self.conn, reply);
            #[cfg(test)]
            let known = crate::tests::failed_read().map_or(known, Err);
            match known {
                Ok(_) => {}
                Err(e @ (Error::NotFound | Error::NotGenerating)) => return Err(e),
                // a disk or a lock says nothing about the reply: keep the text first, the next write brings it along
                Err(e) => failed = Some(e),
            }
        }
        let p = self.pending.entry(reply).or_insert_with(|| Pending { content: String::new(), thinking: String::new(), since: Instant::now(), round: None });
        p.content.push_str(content);
        p.thinking.push_str(thinking);
        if let Some((r, reasoning, field, extras)) = round_args {
            let replace = p.round.as_ref().is_none_or(|pr| pr.round != r);
            if replace {
                p.round = Some(PendingRound { round: r, reasoning: String::new(), reasoning_field: field, extras: None, dirty: false });
            }
            let pr = p.round.as_mut().expect("a round is set");
            pr.reasoning.push_str(reasoning);
            pr.reasoning_field = field;
            if let Some(extras) = extras {
                pr.extras = Some(extras);
                pr.dirty = true;
            }
            if !reasoning.is_empty() {
                pr.dirty = true;
            }
        }
        if let Some(e) = failed {
            return Err(e);
        }
        if p.since.elapsed() < FLUSH_EVERY {
            return Ok(false);
        }
        p.since = Instant::now();
        let round_dirty = p.round.as_ref().is_some_and(|r| r.dirty);
        if p.content.is_empty() && p.thinking.is_empty() && !round_dirty {
            return Ok(false);
        }
        self.flush_pending(reply)
    }

    /// Writes what has been buffered for a reply, text and round together, in one transaction.
    pub(crate) fn flush_pending(&mut self, reply: MessageId) -> Result<bool> {
        let Some(p) = self.pending.get(&reply) else { return Ok(false) };
        if p.content.is_empty() && p.thinking.is_empty() && !p.round.as_ref().is_some_and(|r| r.dirty) {
            return Ok(false);
        }
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = if p.content.is_empty() && p.thinking.is_empty() {
            tx.execute("UPDATE messages SET updated_at = ?2 WHERE id = ?1 AND status = 'generating'", params![reply, now_ms()])?
        } else {
            tx.execute(
                "UPDATE messages SET content = content || ?2, thinking = thinking || ?3, updated_at = ?4 WHERE id = ?1 AND status = 'generating'",
                params![reply, p.content.as_str(), p.thinking.as_str(), now_ms()],
            )?
        };
        if changed == 0 {
            drop(tx);
            self.pending.remove(&reply);
            return Err(Error::NotGenerating);
        }
        if let Some(pr) = &p.round {
            if pr.dirty {
                let current: Option<i64> =
                    tx.query_row("SELECT octet_length(reasoning) FROM message_rounds WHERE message_id = ?1 AND round = ?2", params![reply, pr.round], |r| r.get(0)).optional()?;
                let Some(current) = current else { return Err(Error::NotFound) };
                if current + pr.reasoning.len() as i64 > MAX_TEXT_BYTES as i64 {
                    return Err(Error::Invalid("the text is too long"));
                }
                let changed = tx.execute(
                    "UPDATE message_rounds SET reasoning = reasoning || ?3, reasoning_field = ?4, extras = coalesce(?5, extras)
                     WHERE message_id = ?1 AND round = ?2",
                    params![reply, pr.round, pr.reasoning.as_str(), pr.reasoning_field, pr.extras.as_deref()],
                )?;
                if changed == 0 {
                    return Err(Error::NotFound);
                }
            }
        }
        tx.commit()?;
        if let Some(p) = self.pending.get_mut(&reply) {
            p.content.clear();
            p.thinking.clear();
            if let Some(pr) = &mut p.round {
                pr.reasoning.clear();
                pr.extras = None;
                pr.dirty = false;
            }
        }
        Ok(true)
    }

    /// Adds the round fields that still wait in memory to the rounds read from the database, for an export during streaming.
    pub fn add_pending_rounds(&self, rounds: &mut HashMap<MessageId, Vec<MessageRound>>) {
        for (id, p) in &self.pending {
            let Some(pr) = &p.round else { continue };
            let Some(r) = rounds.get_mut(id).and_then(|list| list.iter_mut().find(|r| r.round == pr.round)) else { continue };
            r.reasoning.push_str(&pr.reasoning);
            r.reasoning_field = pr.reasoning_field;
            if let Some(extras) = &pr.extras {
                if let Ok(value) = serde_json::from_str(extras) {
                    r.extras = Some(value);
                }
            }
        }
    }

    pub fn finish(&mut self, reply: MessageId, end: Finish) -> Result<i64> {
        if end.status == Status::Generating {
            return Err(Error::Invalid("a finished reply is not still being written"));
        }
        let (model, finish_reason) = (reported(end.model), reported(end.finish_reason));
        let usage = usage_json(end.usage.as_ref());
        let (content, thinking, round) = self
            .pending
            .get(&reply)
            .map_or_else(Default::default, |p| (p.content.clone(), p.thinking.clone(), p.round.clone()));
        let version = self.write(|tx, _| {
            let (conversation, parent) = generating(tx, reply)?;
            tx.execute(
                "UPDATE messages SET status = ?2, content = coalesce(?3, content || ?4), thinking = coalesce(?5, thinking || ?6),
                     model = coalesce(?7, model), usage = ?8, finish_reason = ?9, updated_at = ?10 WHERE id = ?1",
                params![reply, end.status, end.content, content, end.thinking, thinking, model, usage, finish_reason, now_ms()],
            )?;
            if let Some(pr) = &round {
                if pr.dirty {
                    let current: Option<i64> = tx
                        .query_row("SELECT octet_length(reasoning) FROM message_rounds WHERE message_id = ?1 AND round = ?2", params![reply, pr.round], |r| r.get(0))
                        .optional()?;
                    let Some(current) = current else { return Err(Error::NotFound) };
                    if current + pr.reasoning.len() as i64 > MAX_TEXT_BYTES as i64 {
                        return Err(Error::Invalid("the text is too long"));
                    }
                    let changed = tx.execute(
                        "UPDATE message_rounds SET reasoning = reasoning || ?3, reasoning_field = ?4, extras = coalesce(?5, extras)
                         WHERE message_id = ?1 AND round = ?2",
                        params![reply, pr.round, pr.reasoning.as_str(), pr.reasoning_field, pr.extras.as_deref()],
                    )?;
                    if changed == 0 {
                        return Err(Error::NotFound);
                    }
                }
            }
            if end.status == Status::Refused {
                tx.execute(
                    "UPDATE messages SET status = 'refused' WHERE id = ?1 AND role = 'user' AND NOT EXISTS
                         (SELECT 1 FROM messages k WHERE k.parent_id = ?1 AND k.id <> ?2 AND k.status <> 'refused' AND k.deletion_id IS NULL)",
                    params![parent, reply],
                )?;
            }
            bump(tx, conversation, true)
        })?;
        // only now: after an error the text is still here for another try
        self.pending.remove(&reply);
        Ok(version)
    }

    pub fn purge(&mut self, until: i64) -> Result<(Purged, Vec<ConversationId>)> {
        let (mut done, conversation_ids) = self.write(|tx, _| {
            let count = || tx.query_row("SELECT count(*) FROM messages", [], |r| r.get::<_, i64>(0));
            let ids = |sql: &str| -> rusqlite::Result<Vec<i64>> { tx.prepare(sql)?.query_map([until], |r| r.get(0))?.collect() };
            let messages = ids("SELECT top FROM deletions WHERE created_at <= ?1")?;
            let conversation_ids = ids("SELECT id FROM conversations WHERE deleted_at <= ?1")?;
            if messages.is_empty() && conversation_ids.is_empty() {
                return Ok((Purged::default(), Vec::new()));
            }
            let before = count()?;
            for top in messages {
                // Everything under it goes, also what an earlier deletion hid there: without its parent it cannot come back.
                tx.execute(&format!("{DOWN} DELETE FROM deletions WHERE top IN (SELECT id FROM down)"), [top])?;
                tx.execute(&format!("{DOWN} DELETE FROM messages WHERE id IN (SELECT id FROM down)"), [top])?;
            }
            for id in &conversation_ids {
                tx.execute("DELETE FROM conversations WHERE id = ?1", [id])?;
            }
            Ok((Purged { conversations: conversation_ids.len(), messages: (before - count()?) as usize, ..Default::default() }, conversation_ids))
        })?;
        let purged = done.messages + done.conversations > 0;
        self.log_owed |= purged;
        if purged {
            // text that was waiting for a reply that is gone now
            let conn = &self.conn;
            self.pending.retain(|reply, _| !matches!(generating(conn, *reply), Err(Error::NotFound | Error::NotGenerating)));
        }
        // The references are gone for good only now. The files follow in a transaction of their own that looks again at what is
        // still used, so nothing can start to use one in between.
        (done.files, done.files_left) = self.write(|tx, files| {
            let keep: HashSet<String> = tx
                .prepare("SELECT hash FROM message_files UNION SELECT hash FROM snapshot_files")?
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            files.sweep(&keep)
        })?;
        if self.log_owed {
            self.empty_log();
        }
        if purged {
            log::info!(
                "chat store: purged {} conversations, {} messages, {} files ({} left, log to empty {})",
                done.conversations,
                done.messages,
                done.files,
                done.files_left,
                self.log_owed
            );
        }
        Ok((done, conversation_ids.into_iter().map(ConversationId).collect()))
    }

    /// Copies the write-ahead log into the database and empties it, which takes the purged text out of it. Another program that
    /// is reading prevents that; the purge is still good, so this only stays owed. It does not wait for the reader.
    fn empty_log(&mut self) {
        let emptied = self.conn.busy_timeout(Duration::ZERO).and_then(|()| {
            self.conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get::<_, i64>(0))
        });
        let restored = self.conn.busy_timeout(open::BUSY_WAIT);
        match emptied.and_then(|busy| restored.map(|()| busy)).map_err(Error::from) {
            Ok(busy) => self.log_owed = busy != 0,
            Err(e) => log::warn!("chat store: emptying the log failed: {e}"),
        }
    }
}

/// The conversation and the parent of a reply that is still being written.
pub(crate) fn generating(c: &Connection, reply: MessageId) -> Result<(ConversationId, Option<MessageId>)> {
    let (status, conversation, parent): (Status, _, _) =
        c.query_row("SELECT status, conversation_id, parent_id FROM messages WHERE id = ?1", [reply], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    if status == Status::Generating { Ok((conversation, parent)) } else { Err(Error::NotGenerating) }
}

pub(crate) fn insert_conversation(
    c: &Connection,
    title: &str,
    created_at: i64,
    target: Option<String>,
    imported_target: Option<String>,
    settings: String,
) -> Result<ConversationId> {
    c.execute(
        "INSERT INTO conversations (title, created_at, updated_at, target, imported_target, settings) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![title, created_at, now_ms(), target, imported_target, settings],
    )?;
    Ok(ConversationId(c.last_insert_rowid()))
}

/// The first place `text` has the words, with up to 40 characters on each side.
fn excerpt(text: &str, words: &str) -> String {
    // lower-casing A-Z only keeps every byte where it is, so the position fits the original text
    let at = text.to_ascii_lowercase().find(&words.to_ascii_lowercase()).unwrap_or(0);
    let start = text[..at].char_indices().rev().nth(39).map_or(0, |(i, _)| i);
    let after = (at + words.len()).min(text.len());
    let end = text.get(after..).and_then(|rest| rest.char_indices().nth(40)).map_or(text.len(), |(i, _)| after + i);
    text[start..end].split_whitespace().collect::<Vec<_>>().join(" ")
}
