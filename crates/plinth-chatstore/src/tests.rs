use crate::*;
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::cell::Cell;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

// ---------- helpers

thread_local! {
    /// How many more renames of a damaged set succeed on this thread before one fails; `None` never fails.
    static RENAMES_LEFT: Cell<Option<usize>> = const { Cell::new(None) };
}

thread_local! {
    /// The error the next first `append` of a reply gets from the database on this thread, once.
    static READ_ERROR: Cell<Option<Error>> = const { Cell::new(None) };
}

thread_local! {
    /// Make the next creation of the additive tool tables fail just before it commits, once.
    static FAIL_TOOLS_SCHEMA: Cell<bool> = const { Cell::new(false) };
}

pub(crate) fn fail_tools_schema_now() -> bool {
    FAIL_TOOLS_SCHEMA.with(|f| f.replace(false))
}

pub(crate) fn failed_read() -> Option<Error> {
    READ_ERROR.take()
}

pub(crate) fn fail_rename_now() -> std::io::Result<()> {
    RENAMES_LEFT.with(|left| match left.get() {
        Some(0) => Err(std::io::Error::from_raw_os_error(5)),
        Some(n) => {
            left.set(Some(n - 1));
            Ok(())
        }
        None => Ok(()),
    })
}

/// Opens a store this process has just let go of. A child that a test on another thread is spawning holds a copy of the
/// lock file's descriptor until it reaches exec, so for a moment the store can still look in use.
fn reopen(dir: &Path) -> (ChatStore, OpenReport) {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        match ChatStore::open(dir) {
            Err(Error::InUse) if Instant::now() < until => std::thread::sleep(Duration::from_millis(10)),
            opened => return opened.expect("the store opens"),
        }
    }
}

fn open(dir: &Path) -> ChatStore {
    reopen(dir).0
}

fn target() -> Target {
    Target { kind: TargetKind::Local, service_id: None, model: "test-model".into(), instance_alias: Some("main".into()), host: Some("127.0.0.1:17870".into()) }
}

fn chat(s: &ChatStore, title: &str) -> ConversationId {
    s.create(NewConversation { title: title.into(), target: Some(target()), settings: Value::Null }).unwrap().id
}

fn version(s: &ChatStore, c: ConversationId) -> i64 {
    s.get(c).unwrap().version
}

fn turn(s: &ChatStore, c: ConversationId, parent: Option<MessageId>, op: TurnOp) -> Turn {
    s.begin_turn(TurnRequest { conversation: c, parent, expected_version: version(s, c), op }).unwrap()
}

fn send_op(text: &str) -> TurnOp {
    TurnOp::Send { content: text.into(), files: vec![] }
}

fn picture(bytes: &[u8]) -> TurnFile {
    TurnFile::New { name: "picture.png".into(), mime: "image/png".into(), bytes: bytes.to_vec() }
}

/// One finished question and answer; returns both ids.
fn say(s: &ChatStore, c: ConversationId, parent: Option<MessageId>, q: &str, a: &str) -> (MessageId, MessageId) {
    let t = turn(s, c, parent, send_op(q));
    done(s, t.reply, a);
    (t.user.unwrap(), t.reply)
}

fn done(s: &ChatStore, reply: MessageId, text: &str) {
    end(s, reply, Status::Done, text)
}

fn end(s: &ChatStore, reply: MessageId, status: Status, text: &str) {
    s.finish(reply, Finish { content: Some(text.into()), ..Finish::new(status) }).unwrap();
}

fn texts(messages: &[Message]) -> Vec<&str> {
    messages.iter().map(|m| m.content.as_str()).collect()
}

fn thread_texts(s: &ChatStore, c: ConversationId) -> Vec<String> {
    let leaf = s.get(c).unwrap().current_leaf;
    leaf.map_or(vec![], |l| s.thread(c, l).unwrap().into_iter().map(|m| m.message.content).collect())
}

/// Keeps the next `append` from writing on its own: a slow runner can take more than the second between two calls.
fn not_due(s: &ChatStore) {
    for p in s.lock().pending.values_mut() {
        p.since = Instant::now();
    }
}

/// Makes the next `append` write at once instead of after a second.
fn flush_due(s: &ChatStore) {
    for p in s.lock().pending.values_mut() {
        p.since = Instant::now().checked_sub(Duration::from_secs(5)).unwrap();
    }
}

fn count(s: &ChatStore, table: &str) -> i64 {
    s.lock().conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0)).unwrap()
}

fn db(dir: &Path) -> PathBuf {
    dir.join("chat").join("chat.db")
}

/// Every file under a folder with the hash of its bytes, to prove that nothing in it changed. Without the lock file and the
/// shared memory of the WAL, which only say who is reading and writing right now.
fn everything(dir: &Path) -> Vec<(PathBuf, String)> {
    let mut all: Vec<_> = contents(dir).into_iter().map(|(p, bytes)| (p, crate::files::sha256(&bytes))).collect();
    all.sort();
    all
}

fn contents(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut all = Vec::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(d) = folders.pop() {
        for e in std::fs::read_dir(d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                folders.push(p);
            } else if !p.ends_with("chat.lock") && !p.ends_with("chat.db-shm") {
                all.push((p.strip_prefix(dir).unwrap().to_path_buf(), std::fs::read(&p).unwrap()));
            }
        }
    }
    all
}

fn holds(dir: &Path, needle: &str) -> bool {
    contents(dir).iter().any(|(_, bytes)| bytes.windows(needle.len()).any(|w| w == needle.as_bytes()))
}

fn attachments(dir: &Path) -> usize {
    std::fs::read_dir(dir.join("chat").join("files")).map_or(0, |d| d.count())
}

// ---------- turns, branches and the request path

#[test]
fn the_database_runs_with_the_promised_settings() {
    let d = tempfile::tempdir().unwrap();
    let s = open(d.path());
    let inner = s.lock();
    let pragma = |name: &str| inner.conn.query_row(&format!("PRAGMA {name}"), [], |r| r.get::<_, rusqlite::types::Value>(0)).unwrap();
    use rusqlite::types::Value::{Integer, Text};
    assert_eq!(pragma("journal_mode"), Text("wal".into()));
    assert_eq!(pragma("synchronous"), Integer(2), "FULL");
    assert_eq!(pragma("foreign_keys"), Integer(1));
    assert_eq!(pragma("secure_delete"), Integer(1));
    assert_eq!(pragma("temp_store"), Integer(2), "MEMORY");
    assert!(rusqlite::version_number() >= 3_051_003, "{}", rusqlite::version());
}

#[test]
fn a_turn_is_saved_whole_and_returns_what_to_send() {
    let d = tempfile::tempdir().unwrap();
    let s = open(d.path());
    let c = chat(&s, "first");
    let t = turn(&s, c, None, TurnOp::Send { content: "hello".into(), files: vec![picture(b"png bytes")] });
    assert_eq!(texts(&t.request.messages), ["hello"], "the empty reply is not part of the request");
    let file = &t.request.messages[0].files[0];
    assert_eq!((file.name.as_str(), file.size), ("picture.png", 9));
    assert_eq!(s.read_file(&file.hash).unwrap(), b"png bytes");
    assert_eq!(t.target, target());

    // a second connection sees all of it, so it was committed before the call returned
    let other = Connection::open(db(d.path())).unwrap();
    let (messages, leaf): (i64, i64) =
        other.query_row("SELECT (SELECT count(*) FROM messages), current_leaf FROM conversations", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!((messages, leaf), (2, t.reply.0));
    drop(other);

    let v = s
        .finish(t.reply, Finish { usage: Some(json!({"total_tokens": 7, "api_key": "sk-usage"})), model: Some("https://odd/name".into()), finish_reason: Some("stop".into()), content: Some("hi".into()), ..Finish::new(Status::Done) })
        .unwrap();
    assert_eq!(v, version(&s, c));
    assert!(v > t.version);
    let reply = s.thread(c, t.reply).unwrap().pop().unwrap().message;
    assert_eq!((reply.content.as_str(), reply.status, reply.model.as_deref()), ("hi", Status::Done, Some("test-model")));
    assert_eq!(reply.usage, Some(json!({"total_tokens": 7})), "a secret-looking field is left out, the reply is kept");
    assert_eq!(reply.target, Some(target()));
    assert_eq!(s.finish(t.reply, Finish::new(Status::Done)), Err(Error::NotGenerating));
    assert_eq!(s.append(t.reply, "x", ""), Err(Error::NotGenerating));
}

#[test]
fn a_page_with_an_old_view_changes_nothing() {
    let d = tempfile::tempdir().unwrap();
    let s = open(d.path());
    let c = chat(&s, "t");
    let (_, a) = say(&s, c, None, "q", "a");
    let seen = version(&s, c);
    s.rename(c, "renamed elsewhere").unwrap();
    let before = everything(d.path());
    let r = s.begin_turn(TurnRequest {
        conversation: c,
        parent: Some(a),
        expected_version: seen,
        op: TurnOp::Send { content: "late".into(), files: vec![picture(b"late")] },
    });
    assert_eq!(r, Err(Error::Conflict { current: seen + 1 }));
    assert_eq!(everything(d.path()), before, "not a byte was written, no attachment either");
    // a double click: the second one carries the version of the first
    let v = version(&s, c);
    let send = |text: &str| s.begin_turn(TurnRequest { conversation: c, parent: Some(a), expected_version: v, op: send_op(text) });
    assert!(send("once").is_ok());
    assert!(matches!(send("once"), Err(Error::Conflict { .. })));
}

#[test]
fn every_change_raises_the_version_and_only_a_turn_moves_the_conversation_up() {
    let s = ChatStore::temporary().unwrap();
    let c = chat(&s, "t");
    let mut last = version(&s, c);
    let mut grew = |what: &str| {
        let now = version(&s, c);
        assert!(now > last, "{what}");
        last = now;
    };
    let time = s.get(c).unwrap().updated_at;
    std::thread::sleep(Duration::from_millis(5));
    s.rename(c, "x").unwrap();
    grew("rename");
    s.set_pinned(c, true).unwrap();
    grew("pin");
    s.set_settings(c, &json!({"thinking": false})).unwrap();
    grew("settings");
    s.set_target(c, Some(target())).unwrap();
    grew("target");
    assert_eq!(s.get(c).unwrap().updated_at, time);
    let t = turn(&s, c, None, send_op("q"));
    grew("begin");
    assert!(s.get(c).unwrap().updated_at > time);
    done(&s, t.reply, "a");
    grew("finish");
    s.add_summary(c, t.user.unwrap(), "notes", None).unwrap();
    grew("summary");
    s.select_branch(c, t.reply).unwrap();
    grew("branch");
    let gone = s.delete_message(c, t.reply).unwrap();
    grew("delete");
    s.undo_delete_message(gone.deletion).unwrap();
    grew("undo");
}

#[test]
fn a_regenerated_request_has_neither_the_old_answer_nor_the_question_twice() {
    let s = ChatStore::temporary().unwrap();
    let c = chat(&s, "t");
    let (_, a1) = say(&s, c, None, "q1", "a1");
    let (q2, a2) = say(&s, c, Some(a1), "q2", "old answer");
    let t = turn(&s, c, Some(q2), TurnOp::Regenerate);
    assert_eq!(texts(&t.request.messages), ["q1", "a1", "q2"]);
    assert_eq!(t.user, None);
    done(&s, t.reply, "new answer");
    assert_eq!(thread_texts(&s, c), ["q1", "a1", "q2", "new answer"]);
    let shown = s.thread(c, t.reply).unwrap();
    assert_eq!(shown[3].siblings, [a2, t.reply]);
    // only a user message can be answered again
    let r = s.begin_turn(TurnRequest { conversation: c, parent: Some(a1), expected_version: version(&s, c), op: TurnOp::Regenerate });
    assert!(matches!(r, Err(Error::Invalid(_))));
}

#[test]
fn an_edit_makes_a_version_beside_the_message_also_for_the_first_one() {
    let s = ChatStore::temporary().unwrap();
    let c = chat(&s, "t");
    let t = turn(&s, c, None, TurnOp::Send { content: "first".into(), files: vec![picture(b"p")] });
    done(&s, t.reply, "answer one");
    let (q1, a1) = (t.user.unwrap(), t.reply);
    let (q2, a2) = say(&s, c, Some(a1), "more", "answer two");
    let hash = t.request.messages[0].files[0].hash.clone();
    let e = turn(&s, c, None, TurnOp::Edit { content: "first, better".into(), files: vec![TurnFile::Reuse { message: q1, hash: hash.clone() }] });
    assert_eq!(texts(&e.request.messages), ["first, better"]);
    assert_eq!(e.request.messages[0].files[0].hash, hash);
    done(&s, e.reply, "answer three");
    assert_eq!(s.thread(c, e.reply).unwrap()[0].siblings, [q1, e.user.unwrap()]);

    // going back to the first version of the first message returns to where that branch was left
    let back = s.select_branch(c, q1).unwrap();
    assert_eq!(back.current_leaf, Some(a2));
    assert_eq!(thread_texts(&s, c), ["first", "answer one", "more", "answer two"]);
    // and an older place on a branch is remembered as well
    let other = turn(&s, c, Some(q2), TurnOp::Regenerate);
    done(&s, other.reply, "answer two again");
    s.select_branch(c, a2).unwrap();
    s.select_branch(c, e.user.unwrap()).unwrap();
    assert_eq!(s.select_branch(c, q1).unwrap().current_leaf, Some(a2));
    // a file of another conversation cannot be reused through a wrong id
    let c2 = chat(&s, "other");
    let op = TurnOp::Edit { content: "x".into(), files: vec![TurnFile::Reuse { message: q1, hash }] };
    let r = s.begin_turn(TurnRequest { conversation: c2, parent: None, expected_version: version(&s, c2), op });
    assert_eq!(r, Err(Error::NotFound));
}

#[test]
fn a_stopped_reply_is_continued_under_itself() {
    let s = ChatStore::temporary().unwrap();
    let c = chat(&s, "t");
    let t = turn(&s, c, None, send_op("tell me"));
    end(&s, t.reply, Status::Stopped, "once upon");
    let more = turn(&s, c, Some(t.reply), TurnOp::Continue);
    assert_eq!(texts(&more.request.messages), ["tell me", "once upon"]);
    assert_eq!(more.user, None);
    // nothing goes under a reply that is still being written
    let r = s.begin_turn(TurnRequest { conversation: c, parent: Some(more.reply), expected_version: more.version, op: send_op("x") });
    assert!(matches!(r, Err(Error::Invalid(_))));
    end(&s, more.reply, Status::Failed, "");
    let r = s.begin_turn(TurnRequest { conversation: c, parent: Some(more.reply), expected_version: version(&s, c), op: TurnOp::Continue });
    assert!(matches!(r, Err(Error::Invalid(_))), "an empty reply has nothing to continue");
}

#[test]
fn the_path_leaves_out_refused_unfinished_and_empty_replies_and_keeps_broken_ones_with_text() {
    let s = ChatStore::temporary().unwrap();
    let c = chat(&s, "t");
    let mut parent = None;
    for (status, q, a) in [
        (Status::Done, "q-done", "a-done"),
        (Status::Stopped, "q-stopped", "a-stopped"),
        (Status::Failed, "q-failed", "a-failed"),
        (Status::Interrupted, "q-interrupted", "a-interrupted"),
        (Status::Failed, "q-empty", "  \n"),
        (Status::Refused, "q-refused", "a-refused"),
    ] {
        let t = turn(&s, c, parent, send_op(q));
        end(&s, t.reply, status, a);
        parent = Some(t.reply);
    }
    let t = turn(&s, c, parent, send_op("now"));
    let sent = ["q-done", "a-done", "q-stopped", "a-stopped", "q-failed", "a-failed", "q-interrupted", "a-interrupted", "q-empty", "now"];
    assert_eq!(texts(&t.request.messages), sent, "a refused turn goes with its question");
    s.append(t.reply, "half", "").unwrap();
    assert_eq!(texts(&s.path(c, t.reply).unwrap().messages), sent, "nor the reply that is being written");
    assert_eq!(s.thread(c, t.reply).unwrap().len(), 14, "the page still shows everything");
    assert_eq!(s.thread(c, t.reply).unwrap()[10].message.status, Status::Refused);
}

#[test]
fn a_refused_second_reply_does_not_take_the_question_of_the_first_with_it() {
    let s = ChatStore::temporary().unwrap();
    let c = chat(&s, "t");
    let (q, a) = say(&s, c, None, "q", "good answer");
    let again = turn(&s, c, Some(q), TurnOp::Regenerate);
    s.finish(again.reply, Finish::new(Status::Refused)).unwrap();
    assert_eq!(texts(&s.path(c, a).unwrap().messages), ["q", "good answer"]);
}

#[test]
fn a_path_never_holds_a_sibling_or_another_conversation() {
    let s = ChatStore::temporary().unwrap();
    let (c1, c2) = (chat(&s, "one"), chat(&s, "two"));
    let (q, a) = say(&s, c1, None, "q", "branch a");
    let (_, foreign) = say(&s, c2, None, "foreign", "foreign answer");
    let b = turn(&s, c1, Some(q), TurnOp::Regenerate);
    done(&s, b.reply, "branch b");
    say(&s, c1, Some(b.reply), "under b", "deep in b");
    assert_eq!(texts(&s.path(c1, a).unwrap().messages), ["q", "branch a"]);
    assert_eq!(s.path(c1, foreign), Err(Error::NotFound));
    assert_eq!(s.thread(c1, foreign), Err(Error::NotFound));
    let r = s.begin_turn(TurnRequest { conversation: c1, parent: Some(foreign), expected_version: version(&s, c1), op: send_op("x") });
    assert_eq!(r, Err(Error::NotFound));
    assert_eq!(s.select_branch(c1, foreign), Err(Error::NotFound));
    assert_eq!(s.delete_message(c1, foreign), Err(Error::NotFound));
    assert_eq!(s.add_summary(c1, foreign, "x", None), Err(Error::NotFound));
    assert_eq!(s.fork(c1, foreign, "x"), Err(Error::NotFound));
}

/// The database itself refuses what the code must never do.
#[test]
fn broken_pointers_and_cycles_cannot_be_stored() {
    let s = ChatStore::temporary().unwrap();
    let (c1, c2) = (chat(&s, "one"), chat(&s, "two"));
    let (q, a) = say(&s, c1, None, "q", "a");
    let (_, a2) = say(&s, c1, Some(a), "q2", "a2");
    let (fq, fa) = say(&s, c2, None, "foreign", "foreign answer");
    let conn = &s.lock().conn;
    let refused = |sql: &str, one: i64, two: i64| {
        let r = conn.execute(sql, params![one, two]);
        assert!(matches!(&r, Err(e) if e.sqlite_error_code() == Some(rusqlite::ErrorCode::ConstraintViolation)), "{sql}: {r:?}");
    };
    refused("UPDATE messages SET parent_id = ?2 WHERE id = ?1", fa.0, a.0);
    refused("UPDATE messages SET parent_id = ?2 WHERE id = ?1", q.0, a2.0);
    refused("UPDATE messages SET parent_id = ?2 WHERE id = ?1", q.0, q.0);
    refused("UPDATE messages SET selected_child = ?2 WHERE id = ?1", q.0, fa.0);
    refused("UPDATE messages SET selected_child = ?2 WHERE id = ?1", q.0, a2.0);
    refused("UPDATE conversations SET current_leaf = ?2 WHERE id = ?1", c1.0, fa.0);
    refused("UPDATE conversations SET selected_root = ?2 WHERE id = ?1", c1.0, fq.0);
    refused("INSERT INTO summaries (conversation_id, covers_to, content, created_at) VALUES (?1, ?2, 'x', 0)", c1.0, fa.0);
    refused("INSERT INTO messages (conversation_id, parent_id, role, status, content, created_at, updated_at) VALUES (?1, ?2, 'user', 'done', 'x', 0, 0)", c1.0, fa.0);
    refused("INSERT INTO messages (id, conversation_id, parent_id, role, status, content, created_at, updated_at) VALUES (?2, ?1, ?2, 'user', 'done', 'x', 0, 0)", c1.0, i64::MAX / 2);
}

#[test]
fn a_summary_holds_only_where_all_of_it_is_on_the_path() {
    let s = ChatStore::temporary().unwrap();
    let c = chat(&s, "t");
    let (q1, a1) = say(&s, c, None, "q1", "a1");
    let (q2, a2) = say(&s, c, Some(a1), "q2", "a2");
    let (_, a3) = say(&s, c, Some(a2), "q3", "a3");
    s.add_summary(c, a1, "early notes", None).unwrap();
    s.add_summary(c, a2, "notes to a2", Some("small-model")).unwrap();
    let p = s.path(c, a3).unwrap();
    assert_eq!(p.summary.as_ref().map(|s| s.content.as_str()), Some("notes to a2"));
    assert_eq!((texts(&p.covered), texts(&p.messages)), (vec!["q1", "a1", "q2", "a2"], vec!["q3", "a3"]));
    assert_eq!(s.thread(c, a3).unwrap().len(), 6, "the old messages can still be read");

    // another branch that leaves before the end of the summary: only the shorter one holds
    let t = turn(&s, c, Some(q2), TurnOp::Regenerate);
    assert_eq!(t.request.summary.as_ref().map(|s| s.content.as_str()), Some("early notes"));
    assert_eq!(texts(&t.request.messages), ["q2"]);
    done(&s, t.reply, "other a2");
    let t = turn(&s, c, None, TurnOp::Edit { content: "q1 again".into(), files: vec![] });
    assert_eq!(t.request.summary, None);
    // a request always ends in a message, never in notes only
    assert_eq!(s.path(c, a2).unwrap().summary.unwrap().content, "early notes");
    // and a reply that is being written cannot be summed up
    assert!(matches!(s.add_summary(c, t.reply, "x", None), Err(Error::Invalid(_))));
    let _ = q1;
}

#[test]
fn deleted_text_does_not_come_back_through_a_summary() {
    let s = ChatStore::temporary().unwrap();
    let c = chat(&s, "t");
    let (_, a1) = say(&s, c, None, "q1", "a1");
    let (q2, a2) = say(&s, c, Some(a1), "secret question", "secret answer");
    s.add_summary(c, a1, "clean notes", None).unwrap();
    s.add_summary(c, a2, "notes with the secret", None).unwrap();
    let (_, a3) = say(&s, c, Some(a2), "q3", "a3");
    let gone = s.delete_message(c, q2).unwrap();
    assert_eq!((gone.messages, gone.current_leaf), (4, Some(a1)));
    let t = turn(&s, c, Some(a1), send_op("next"));
    let sent = serde_json::to_string(&t.request).unwrap();
    assert!(!sent.contains("secret") && t.request.summary.as_ref().unwrap().content == "clean notes", "{sent}");
    assert!(!s.export_json(c).unwrap().contains("secret"));
    done(&s, t.reply, "ok");
    s.undo_delete_message(gone.deletion).unwrap();
    assert_eq!(s.path(c, a3).unwrap().summary.unwrap().content, "notes with the secret");
}

// ---------- deleting

#[test]
fn deleting_moves_to_the_version_beside_and_undo_puts_everything_back() {
    let s = ChatStore::temporary().unwrap();
    let c = chat(&s, "t");
    let (q, a) = say(&s, c, None, "q", "a");
    let b = turn(&s, c, Some(q), TurnOp::Regenerate).reply;
    done(&s, b, "b");
    let (_, deep) = say(&s, c, Some(b), "under b", "deep");
    let gone = s.delete_message(c, b).unwrap();
    assert_eq!((gone.messages, gone.current_leaf), (3, Some(a)));
    assert_eq!(s.thread(c, a).unwrap()[1].siblings, [a]);
    assert_eq!(s.path(c, deep), Err(Error::NotFound));
    assert_eq!(s.undo_delete_message(gone.deletion).unwrap().current_leaf, Some(deep));
    assert_eq!(thread_texts(&s, c), ["q", "b", "under b", "deep"]);
    assert_eq!(s.undo_delete_message(gone.deletion), Err(Error::NotFound), "once is enough");

    // the user talked on after deleting: the undo brings the branch back but does not pull the page away
    let gone = s.delete_message(c, b).unwrap();
    let (_, on) = say(&s, c, Some(a), "talking on", "sure");
    assert_eq!(s.undo_delete_message(gone.deletion).unwrap().current_leaf, Some(on));
    assert_eq!(s.thread(c, on).unwrap()[1].siblings, [a, b]);

    // the first message, with nothing beside it
    let gone = s.delete_message(c, q).unwrap();
    assert_eq!((gone.messages, gone.current_leaf), (7, None));
    assert_eq!(s.undo_delete_message(gone.deletion).unwrap().current_leaf, Some(on));
}

#[test]
fn two_deletions_are_undone_in_any_order_that_makes_sense() {
    let s = ChatStore::temporary().unwrap();
    let c = chat(&s, "t");
    let (q, a) = say(&s, c, None, "q", "a");
    let b = turn(&s, c, Some(q), TurnOp::Regenerate).reply;
    done(&s, b, "b");
    // both versions, undone oldest first
    let one = s.delete_message(c, b).unwrap();
    let two = s.delete_message(c, a).unwrap();
    assert_eq!(two.current_leaf, Some(q));
    assert_eq!(s.undo_delete_message(one.deletion).unwrap().current_leaf, Some(b));
    assert_eq!(s.undo_delete_message(two.deletion).unwrap().current_leaf, Some(b));
    // one inside the other: the inner one has no place to return to until the outer one is back
    let inner = s.delete_message(c, b).unwrap();
    let outer = s.delete_message(c, q).unwrap();
    assert_eq!(outer.messages, 2, "what was deleted before is not counted again");
    assert!(matches!(s.undo_delete_message(inner.deletion), Err(Error::Invalid(_))));
    s.undo_delete_message(outer.deletion).unwrap();
    assert_eq!(s.thread(c, a).unwrap()[1].siblings, [a], "the inner deletion still holds");
    s.undo_delete_message(inner.deletion).unwrap();
    assert_eq!(s.thread(c, b).unwrap()[1].siblings, [a, b]);
    // purging the outer one takes the inner one with it
    s.delete_message(c, b).unwrap();
    s.delete_message(c, q).unwrap();
    assert_eq!(s.purge_deleted(i64::MAX).unwrap().messages, 3);
    assert_eq!((count(&s, "messages"), count(&s, "deletions")), (0, 0));
}

/// A refusal marks the question only while it has no other reply, so a reply that comes back takes the mark away again.
#[test]
fn an_undone_reply_brings_back_its_question_when_that_was_refused_meanwhile() {
    let s = ChatStore::temporary().unwrap();
    let c = chat(&s, "t");
    let (q, a) = say(&s, c, None, "q", "a");
    let question = || s.thread(c, q).unwrap()[0].message.status;
    let first = s.delete_message(c, a).unwrap();
    let refused = turn(&s, c, Some(q), TurnOp::Regenerate).reply;
    s.finish(refused, Finish::new(Status::Refused)).unwrap();
    assert_eq!(question(), Status::Refused);
    // the refused reply itself coming back changes nothing
    let second = s.delete_message(c, refused).unwrap();
    s.undo_delete_message(second.deletion).unwrap();
    assert_eq!(question(), Status::Refused);
    s.undo_delete_message(first.deletion).unwrap();
    assert_eq!(question(), Status::Done);
    assert_eq!(texts(&s.path(c, a).unwrap().messages), ["q", "a"]);
}

#[test]
fn a_shared_attachment_stays_until_nothing_uses_it() {
    let d = tempfile::tempdir().unwrap();
    let s = open(d.path());
    let c = chat(&s, "t");
    let with = |text: &str| TurnOp::Send { content: text.into(), files: vec![picture(b"shared"), picture(text.as_bytes())] };
    let one = turn(&s, c, None, with("one"));
    done(&s, one.reply, "a");
    let two = turn(&s, c, None, with("two"));
    done(&s, two.reply, "b");
    let shared = one.request.messages[0].files[0].hash.clone();
    assert_eq!(attachments(d.path()), 3, "the same bytes are kept once");
    let fork = s.fork(c, one.reply, "fork").unwrap();
    assert_eq!(attachments(d.path()), 3);

    s.delete_message(c, two.user.unwrap()).unwrap();
    assert_eq!(s.purge_deleted(now_ms() - 10_000).unwrap(), Purged::default(), "not due yet");
    assert_eq!(attachments(d.path()), 3, "the time to undo is a use");
    assert_eq!(s.purge_deleted(now_ms()).unwrap(), Purged { messages: 2, files: 1, ..Default::default() });
    assert_eq!(s.read_file(&shared).unwrap(), b"shared", "one branch gone, the other still shows it");

    s.delete_conversation(c).unwrap();
    assert_eq!(s.get(c), Err(Error::NotFound));
    s.undo_delete_conversation(c).unwrap();
    assert_eq!(thread_texts(&s, c), ["one", "a"]);
    s.delete_conversation(c).unwrap();
    assert_eq!(s.purge_deleted(now_ms()).unwrap(), Purged { conversations: 1, messages: 2, ..Default::default() });
    assert_eq!(s.undo_delete_conversation(c), Err(Error::NotFound));
    assert_eq!(s.read_file(&shared).unwrap(), b"shared", "the fork still shows it");
    s.delete_conversation(fork.id).unwrap();
    assert_eq!(s.purge_deleted(now_ms()).unwrap().files, 2);
    assert_eq!(attachments(d.path()), 0);
}

#[test]
fn purged_text_is_gone_from_the_disk_and_what_was_hidden_is_purged_at_the_next_start() {
    let d = tempfile::tempdir().unwrap();
    let s = open(d.path());
    let c = chat(&s, "stays");
    let long = "ERASE-ME-".repeat(3000);
    let (q, _) = say(&s, c, None, &long, "ERASE-ME-answer");
    let doomed = chat(&s, "ERASE-ME-title");
    assert!(holds(d.path(), "ERASE-ME-"));
    s.delete_message(c, q).unwrap();
    s.delete_conversation(doomed).unwrap();
    assert!(holds(d.path(), "ERASE-ME-"));
    drop(s);
    let s = open(d.path());
    assert!(!holds(d.path(), "ERASE-ME-"));
    assert_eq!((count(&s, "conversations"), count(&s, "messages")), (1, 0));
}

#[test]
fn a_log_that_was_in_use_is_emptied_by_the_next_purge() {
    let d = tempfile::tempdir().unwrap();
    let s = open(d.path());
    let c = chat(&s, "t");
    let (q, _) = say(&s, c, None, "ERASE-ME-question", "ERASE-ME-answer");
    let reader = Connection::open(db(d.path())).unwrap();
    reader.execute_batch("BEGIN").unwrap();
    assert_eq!(reader.query_row("SELECT count(*) FROM messages", [], |r| r.get::<_, i64>(0)).unwrap(), 2);
    s.delete_message(c, q).unwrap();
    let started = Instant::now();
    assert_eq!(s.purge_deleted(i64::MAX).unwrap().messages, 2, "a reader does not make it fail");
    assert!(started.elapsed() < Duration::from_secs(1), "nor wait");
    assert!(holds(d.path(), "ERASE-ME-"), "the reader still needs the log");
    reader.execute_batch("COMMIT").unwrap();
    assert_eq!(s.purge_deleted(i64::MAX).unwrap(), Purged::default(), "nothing new to purge");
    let wal = std::fs::read(d.path().join("chat").join("chat.db-wal")).unwrap();
    assert!(!wal.windows(9).any(|w| w == b"ERASE-ME-"));
    assert!(!holds(d.path(), "ERASE-ME-"));
}

// ---------- list, search, settings

#[test]
fn the_list_comes_in_pages_pinned_first() {
    let s = ChatStore::temporary().unwrap();
    let ids: Vec<_> = (0..7).map(|i| chat(&s, &format!("c{i}"))).collect();
    s.set_pinned(ids[2], true).unwrap();
    s.delete_conversation(ids[4]).unwrap();
    let mut seen = Vec::new();
    let mut after = None;
    loop {
        let page = s.list(after, 2).unwrap();
        let Some(last) = page.last() else { break };
        after = Some(Cursor::from(last));
        seen.extend(page.iter().map(|c| c.id));
    }
    assert_eq!(seen, [2, 6, 5, 3, 1, 0].map(|i| ids[i]));
}

#[test]
fn search_finds_two_chinese_characters_and_takes_wildcards_as_they_are() {
    let s = ChatStore::temporary().unwrap();
    let a = chat(&s, "关于显卡的问题");
    let b = chat(&s, "plain");
    let c = chat(&s, "100% sure_thing");
    let (_, found) = say(&s, b, None, "Which GPU?", "这台机器的显存足够，前面还有很多很多很多很多很多很多很多很多很多很多很多很多很多很多字，显存在这里。");
    say(&s, c, None, r"a\b", "nothing");
    let ids = |words: &str| s.search(words, None, 50).unwrap().iter().map(|h| h.conversation.id).collect::<Vec<_>>();
    assert_eq!(ids("显卡"), [a]);
    assert_eq!(ids("显存"), [b]);
    assert_eq!(ids("显"), [b, a]);
    assert_eq!(ids("which gpu"), [b]);
    assert_eq!(ids("100%"), [c]);
    assert_eq!(ids("%"), [c]);
    assert_eq!(ids("_"), [c]);
    assert_eq!(ids(r"a\b"), [c]);
    assert_eq!(ids("e_t"), [c]);
    assert_eq!(ids("没有"), []);
    assert_eq!(ids("  "), []);
    let hit = s.search("显存", None, 1).unwrap().remove(0);
    assert_eq!(hit.message, Some(found));
    assert!(hit.excerpt.contains("显存") && hit.excerpt.chars().count() <= 82, "{}", hit.excerpt);
    // a page is as long as asked and goes on after its last row
    let first = s.search("显", None, 1).unwrap();
    assert_eq!(first[0].conversation.id, b);
    assert_eq!(s.search("显", Some(Cursor::from(&first[0].conversation)), 5).unwrap()[0].conversation.id, a);
    // what is deleted is not found
    let top = s.thread(b, found).unwrap()[0].message.id;
    s.delete_message(b, top).unwrap();
    assert_eq!(ids("显存"), []);
}

#[test]
fn a_secret_has_no_way_into_the_database() {
    let d = tempfile::tempdir().unwrap();
    let s = open(d.path());
    let c = chat(&s, "t");
    for extra in ["api_key", "key", "keyRef", "authorization", "base_url", "headers", "note"] {
        let v = json!({"kind": "service", "model": "m", extra: "sk-SECRET"});
        assert!(matches!(Target::from_json(v), Err(Error::Invalid(_) | Error::SecretField)), "{extra}");
    }
    let host = |h: &str| Target { host: Some(h.into()), ..target() }.checked().map(|t| t.host.unwrap());
    for (given, kept) in [
        ("https://user:SECRET@api.example.com:8443/v1/chat?key=SECRET#x", "api.example.com:8443"),
        ("api.example.com", "api.example.com"),
        ("api.example.com?key=SECRET", "api.example.com"),
        ("user:SECRET@localhost", "localhost"),
        ("http://[::1]:8080/v1", "[::1]:8080"),
    ] {
        assert_eq!(host(given).as_deref(), Ok(kept), "{given}");
    }
    for bad in ["https://user:SEC/RET@host", "user:SECRET", "", "a b", "http://[SECRET]/", "host:99999"] {
        assert!(matches!(host(bad), Err(Error::Invalid(_))), "{bad}");
    }
    let mut t = target();
    t.model = "https://u:SECRET@h/m".into();
    assert!(s.set_target(c, Some(t)).is_err());
    s.set_target(c, Some(Target { host: Some("https://user:SECRET@h.example/?k=SECRET".into()), ..target() })).unwrap();
    for bad in [json!({"api-key": "SECRET"}), json!({"a": [{"Access_Token": "SECRET"}]}), json!({"headers": {"x": "SECRET"}})] {
        assert_eq!(s.set_settings(c, &bad), Err(Error::SecretField));
    }
    s.set_settings(c, &json!({"max_tokens": 5, "system_prompt": "be brief"})).unwrap();
    assert!(!holds(d.path(), "SECRET"));
    assert!(!s.export_json(c).unwrap().contains("SECRET"));
}

#[test]
fn a_turn_needs_a_target_and_some_content() {
    let s = ChatStore::temporary().unwrap();
    let c = s.create(NewConversation::default()).unwrap();
    let begin = |op| s.begin_turn(TurnRequest { conversation: c.id, parent: None, expected_version: version(&s, c.id), op });
    assert_eq!(begin(send_op("x")), Err(Error::NoTarget));
    s.set_target(c.id, Some(target())).unwrap();
    assert!(matches!(begin(send_op(" \n")), Err(Error::Invalid(_))));
    assert_eq!(count(&s, "messages"), 0);
    assert!(begin(TurnOp::Send { content: String::new(), files: vec![picture(b"only a picture")] }).is_ok());
}

// ---------- streaming and crashes

#[test]
fn streamed_text_is_written_about_once_a_second_and_shown_at_once() {
    let d = tempfile::tempdir().unwrap();
    let s = open(d.path());
    let c = chat(&s, "t");
    let t = turn(&s, c, None, send_op("q"));
    let on_disk = || -> String {
        let conn = Connection::open(db(d.path())).unwrap();
        conn.query_row("SELECT content || '|' || thinking FROM messages WHERE id = ?1", [t.reply], |r| r.get(0)).unwrap()
    };
    assert_eq!(s.append(t.reply, "one ", "hm"), Ok(false));
    assert_eq!(s.append(t.reply, "two", ""), Ok(false));
    assert_eq!(on_disk(), "|");
    assert_eq!(thread_texts(&s, c), ["q", "one two"], "the page does not wait for the disk");
    flush_due(&s);
    assert_eq!(s.append(t.reply, "", ""), Ok(true), "a quiet stream still gets its last words written");
    assert_eq!(on_disk(), "one two|hm");
    s.append(t.reply, " three", "").unwrap();
    s.finish(t.reply, Finish::new(Status::Stopped)).unwrap();
    assert_eq!(on_disk(), "one two three|hm");
}

#[test]
fn the_first_words_survive_an_error_of_the_disk() {
    for error in [Error::Busy(5), Error::Io(10)] {
        let s = ChatStore::temporary().unwrap();
        let c = chat(&s, "t");
        let t = turn(&s, c, None, send_op("q"));
        READ_ERROR.set(Some(error.clone()));
        assert_eq!(s.append(t.reply, "first ", "hm"), Err(error));
        flush_due(&s);
        assert_eq!(s.append(t.reply, "", ""), Ok(true));
        assert_eq!(s.append(t.reply, "words", ""), Ok(false));
        s.finish(t.reply, Finish::new(Status::Done)).unwrap();
        let reply = s.thread(c, t.reply).unwrap().pop().unwrap().message;
        assert_eq!((reply.content.as_str(), reply.thinking.as_str()), ("first words", "hm"), "once, and all of it");
        // a reply that takes no more text is a plain answer, and nothing is kept for it
        assert_eq!(s.append(t.reply, "late", ""), Err(Error::NotGenerating));
        assert_eq!(s.append(MessageId(1), "nowhere", ""), Err(Error::NotFound));
        assert!(s.lock().pending.is_empty());
    }
}

#[test]
fn purging_a_reply_that_is_being_written_drops_its_waiting_text() {
    let s = ChatStore::temporary().unwrap();
    let (gone, stays) = (chat(&s, "gone"), chat(&s, "stays"));
    let (one, two) = (turn(&s, gone, None, send_op("q")).reply, turn(&s, stays, None, send_op("q")).reply);
    for reply in [one, two] {
        s.append(reply, "waiting", "").unwrap();
    }
    s.delete_conversation(gone).unwrap();
    assert_eq!(s.lock().pending.len(), 2, "it can still be undone");
    s.purge_deleted(now_ms()).unwrap();
    assert_eq!(s.lock().pending.keys().copied().collect::<Vec<_>>(), [two]);
    assert_eq!(s.finish(one, Finish::new(Status::Done)), Err(Error::NotFound));
    s.finish(two, Finish::new(Status::Done)).unwrap();
    assert_eq!(thread_texts(&s, stays), ["q", "waiting"]);
}

const CHILD: &str = "PLINTH_CHATSTORE_TEST_CHILD";

/// Not a test of its own: the process [`a_killed_process_leaves_the_text_it_had_written`] starts and kills.
#[test]
fn child_that_never_finishes_its_reply() {
    let Some(dir) = std::env::var_os(CHILD) else { return };
    let s = open(Path::new(&dir));
    let c = chat(&s, "killed");
    let t = turn(&s, c, None, TurnOp::Send { content: "question".into(), files: vec![picture(b"kept")] });
    s.append(t.reply, "first ", "").unwrap();
    std::thread::sleep(Duration::from_millis(1100));
    assert!(s.append(t.reply, "second", "").unwrap());
    println!("\nWRITTEN");
    std::io::stdout().flush().unwrap();
    // an open transaction as well, which the kill must undo
    s.lock().conn.execute_batch("BEGIN IMMEDIATE; DELETE FROM messages;").unwrap();
    std::thread::sleep(Duration::from_secs(60));
}

#[test]
fn a_killed_process_leaves_the_text_it_had_written() {
    let d = tempfile::tempdir().unwrap();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "tests::child_that_never_finishes_its_reply", "--nocapture", "--test-threads=1"])
        .env(CHILD, d.path())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = std::io::BufReader::new(child.stdout.take().unwrap()).lines();
    assert!(lines.any(|l| l.unwrap().contains("WRITTEN")), "the child got as far as writing");
    assert_eq!(ChatStore::open(d.path()).err(), Some(Error::InUse), "it still has the store");
    std::thread::sleep(Duration::from_millis(100));
    child.kill().unwrap();
    child.wait().unwrap();

    let (s, report) = reopen(d.path());
    assert_eq!((report.interrupted, report.preserved), (1, None));
    let c = s.list(None, 10).unwrap().remove(0);
    let thread = s.thread(c.id, c.current_leaf.unwrap()).unwrap();
    assert_eq!((thread[1].message.status, thread[1].message.content.as_str()), (Status::Interrupted, "first second"));
    assert_eq!(s.read_file(&thread[0].message.files[0].hash).unwrap(), b"kept");
    let t = turn(&s, c.id, c.current_leaf, send_op("go on"));
    assert_eq!(texts(&t.request.messages), ["question", "first second", "go on"]);
}

// ---------- locks, permissions, a full disk

#[test]
fn a_lock_of_another_program_is_an_error_and_loses_nothing() {
    let d = tempfile::tempdir().unwrap();
    let s = open(d.path());
    let c = chat(&s, "t");
    let t = turn(&s, c, None, send_op("q"));
    assert_eq!(ChatStore::open(d.path()).err(), Some(Error::InUse));
    let other = Connection::open(db(d.path())).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    s.append(t.reply, "kept", "").unwrap();
    flush_due(&s);
    assert!(matches!(s.append(t.reply, " text", ""), Err(Error::Busy(_))));
    assert!(matches!(s.finish(t.reply, Finish::new(Status::Done)), Err(Error::Busy(_))));
    assert_eq!(s.list(None, 5).unwrap().len(), 1, "reading goes on");
    drop(s);
    let before = std::fs::read(db(d.path())).unwrap();
    assert!(matches!(ChatStore::open(d.path()).err(), Some(Error::Busy(_))), "opening has a reply to mark");
    assert_eq!(std::fs::read(db(d.path())).unwrap(), before);
    other.execute_batch("ROLLBACK").unwrap();
    drop(other);
    let (s, report) = reopen(d.path());
    assert_eq!((report.preserved, report.interrupted), (None, 1));
    assert_eq!(thread_texts(&s, c)[0], "q");
}

#[test]
fn text_that_could_not_be_written_is_written_when_the_lock_is_gone() {
    let d = tempfile::tempdir().unwrap();
    let s = open(d.path());
    let c = chat(&s, "t");
    let t = turn(&s, c, None, send_op("q"));
    let other = Connection::open(db(d.path())).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    s.append(t.reply, "one ", "").unwrap();
    flush_due(&s);
    assert!(s.append(t.reply, "two ", "").is_err());
    other.execute_batch("ROLLBACK").unwrap();
    s.append(t.reply, "three", "").unwrap();
    s.finish(t.reply, Finish::new(Status::Done)).unwrap();
    assert_eq!(thread_texts(&s, c), ["q", "one two three"]);
}

/// Takes the right to write from a folder, and gives it back when dropped.
struct ReadOnlyDir(PathBuf);

impl ReadOnlyDir {
    fn new(dir: &Path) -> ReadOnlyDir {
        #[cfg(windows)]
        Self::icacls(dir, &["/deny", "*S-1-1-0:(OI)(CI)(WD,AD,WEA,WA,DE,DC)"]);
        #[cfg(unix)]
        Self::chmod(dir, 0o500, 0o400);
        ReadOnlyDir(dir.to_path_buf())
    }

    #[cfg(windows)]
    fn icacls(dir: &Path, args: &[&str]) {
        let out = std::process::Command::new("icacls").arg(dir).args(args).output().unwrap();
        assert!(out.status.success(), "{out:?}");
    }

    #[cfg(unix)]
    fn chmod(dir: &Path, folder: u32, file: u32) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, PermissionsExt::from_mode(0o700)).unwrap();
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            std::fs::set_permissions(&p, PermissionsExt::from_mode(if p.is_dir() { folder } else { file })).unwrap();
        }
        std::fs::set_permissions(dir, PermissionsExt::from_mode(folder)).unwrap();
    }
}

impl Drop for ReadOnlyDir {
    fn drop(&mut self) {
        #[cfg(windows)]
        Self::icacls(&self.0, &["/remove:d", "*S-1-1-0"]);
        #[cfg(unix)]
        Self::chmod(&self.0, 0o700, 0o600);
    }
}

#[test]
fn a_folder_that_cannot_be_written_is_an_error_and_stays_as_it_is() {
    let d = tempfile::tempdir().unwrap();
    let s = open(d.path());
    let c = chat(&s, "t");
    say(&s, c, None, "q", "a");
    drop(s);
    let before = everything(d.path());
    let chat = d.path().join("chat");
    let locked = ReadOnlyDir::new(&chat);
    if std::fs::write(chat.join("probe"), b"x").is_ok() {
        // root on Linux writes everywhere; there is nothing to test then
        if cfg!(windows) {
            panic!("the folder can still be written");
        }
        return;
    }
    assert!(matches!(ChatStore::open(d.path()).err(), Some(Error::Access(_))));
    drop(locked);
    assert_eq!(everything(d.path()), before);
    assert_eq!(thread_texts(&open(d.path()), c), ["q", "a"]);
}

#[test]
fn a_database_file_that_cannot_be_written_is_an_error() {
    let d = tempfile::tempdir().unwrap();
    let s = open(d.path());
    let c = chat(&s, "t");
    drop(s);
    let set = |read_only: bool| {
        let mut p = std::fs::metadata(db(d.path())).unwrap().permissions();
        p.set_readonly(read_only);
        std::fs::set_permissions(db(d.path()), p).unwrap();
    };
    set(true);
    let denied = std::fs::File::options().write(true).open(db(d.path())).is_err();
    let r = ChatStore::open(d.path()).map(|_| ());
    #[allow(clippy::permissions_set_readonly_false)]
    set(false);
    if denied {
        assert!(matches!(r, Err(Error::Access(_))), "{r:?}");
    }
    assert!(open(d.path()).get(c).is_ok());
}

#[test]
fn a_full_disk_saves_nothing_of_the_turn_and_keeps_the_text_for_later() {
    let d = tempfile::tempdir().unwrap();
    let s = open(d.path());
    let c = chat(&s, "t");
    let t = turn(&s, c, None, send_op("q"));
    // SQLite's own page limit gives the same SQLITE_FULL as a disk without room
    let limit = |pages: i64| {
        let inner = s.lock();
        let now: i64 = inner.conn.query_row("PRAGMA page_count", [], |r| r.get(0)).unwrap();
        inner.conn.query_row(&format!("PRAGMA max_page_count = {}", now + pages), [], |r| r.get::<_, i64>(0)).unwrap();
    };
    limit(0);
    let big = "x".repeat(200_000);
    s.append(t.reply, &big, "").unwrap();
    flush_due(&s);
    assert!(matches!(s.append(t.reply, "!", ""), Err(Error::DiskFull(_))));
    assert!(matches!(s.finish(t.reply, Finish::new(Status::Done)), Err(Error::DiskFull(_))));
    let (rows, v) = (count(&s, "messages"), version(&s, c));
    let r = s.begin_turn(TurnRequest { conversation: c, parent: t.user, expected_version: v, op: send_op(&big) });
    assert!(matches!(r, Err(Error::DiskFull(_))));
    assert_eq!((count(&s, "messages"), version(&s, c)), (rows, v));
    limit(1_000);
    s.finish(t.reply, Finish::new(Status::Done)).unwrap();
    assert_eq!(thread_texts(&s, c)[1].len(), big.len() + 1);
    drop(s);
    assert_eq!(reopen(d.path()).1, OpenReport::default());
}

#[test]
fn an_attachment_that_cannot_be_written_stops_the_turn() {
    let d = tempfile::tempdir().unwrap();
    let s = open(d.path());
    let c = chat(&s, "t");
    let files = d.path().join("chat").join("files");
    std::fs::write(&files, b"in the way").unwrap();
    let r = s.begin_turn(TurnRequest {
        conversation: c,
        parent: None,
        expected_version: version(&s, c),
        op: TurnOp::Send { content: "q".into(), files: vec![picture(b"p")] },
    });
    assert!(matches!(r, Err(Error::Io(_) | Error::Access(_) | Error::NotFound)), "{r:?}");
    assert_eq!((count(&s, "messages"), s.get(c).unwrap().current_leaf), (0, None));
    std::fs::remove_file(&files).unwrap();
    // a file that changed on the disk is not handed out as the attachment, and sending the same bytes again repairs it
    let t = turn(&s, c, None, TurnOp::Send { content: "q".into(), files: vec![picture(b"right")] });
    let hash = &t.request.messages[0].files[0].hash;
    std::fs::write(files.join(hash), b"wrong").unwrap();
    assert!(matches!(s.read_file(hash), Err(Error::Io(_))));
    done(&s, t.reply, "a");
    turn(&s, c, Some(t.reply), TurnOp::Send { content: "again".into(), files: vec![picture(b"right")] });
    assert_eq!(s.read_file(hash).unwrap(), b"right");
    assert_eq!(s.read_file("../chat.db"), Err(Error::NotFound));
}

// ---------- damage

/// A store with one conversation and one attachment, closed, with a WAL beside it like after a crash.
fn crashed(dir: &Path) -> ConversationId {
    let s = open(dir);
    let c = chat(&s, "t");
    let t = turn(&s, c, None, TurnOp::Send { content: "q".repeat(20_000), files: vec![picture(b"kept")] });
    done(&s, t.reply, "a");
    s.lock().conn.set_db_config(rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true).unwrap();
    s.lock().conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)").unwrap();
    s.rename(c, "in the wal").unwrap();
    drop(s);
    assert!(std::fs::metadata(dir.join("chat").join("chat.db-wal")).unwrap().len() > 0);
    c
}

fn damage(dir: &Path) {
    let mut bytes = std::fs::read(db(dir)).unwrap();
    let from = 4096;
    for b in &mut bytes[from..] {
        *b = 0x5a;
    }
    std::fs::write(db(dir), bytes).unwrap();
}

#[test]
fn a_damaged_database_is_set_aside_whole_and_replaced() {
    for whole in [false, true] {
        let d = tempfile::tempdir().unwrap();
        crashed(d.path());
        if whole {
            std::fs::write(db(d.path()), b"this is not a database at all, not even close to one".repeat(200)).unwrap();
        } else {
            damage(d.path());
        }
        let chat_dir = d.path().join("chat");
        let read = |dir: &Path, name: &str| std::fs::read(dir.join(name)).ok();
        let before = ["chat.db", "chat.db-wal"].map(|n| read(&chat_dir, n).unwrap());
        let (s, report) = reopen(d.path());
        let kept = report.preserved.expect("the caller is told where");
        assert!(kept.starts_with(&chat_dir));
        assert_eq!(["chat.db", "chat.db-wal"].map(|n| read(&kept, n).unwrap()), before, "byte for byte, the WAL too");
        assert_eq!(std::fs::read_dir(kept.join("files")).unwrap().count(), 1, "with its attachments");
        assert!(!kept.join(".moving").exists());
        // the new one is empty, works, and its cleaning never reaches the old set
        assert_eq!(s.list(None, 5).unwrap(), []);
        let c = chat(&s, "new");
        say(&s, c, None, "q", "a");
        s.purge_deleted(i64::MAX).unwrap();
        drop(s);
        let (_, report) = reopen(d.path());
        assert_eq!(report, OpenReport::default());
        assert_eq!(std::fs::read_dir(kept.join("files")).unwrap().count(), 1);
    }
}

#[test]
fn when_the_damaged_set_cannot_be_moved_nothing_is_replaced() {
    // the renames are: wal, (shm,) db, files; let each of them be the one that fails
    for n in 0..3 {
        let d = tempfile::tempdir().unwrap();
        crashed(d.path());
        damage(d.path());
        let _ = std::fs::remove_file(d.path().join("chat").join("chat.db-shm"));
        let before = everything(d.path());
        RENAMES_LEFT.set(Some(n));
        let r = ChatStore::open(d.path()).map(|_| ());
        RENAMES_LEFT.set(None);
        assert_eq!(r, Err(Error::PreserveFailed(5)), "rename {n}");
        assert_eq!(everything(d.path()), before, "rename {n}: everything is where it was, and no new database");
        assert!(reopen(d.path()).1.preserved.is_some());
    }
}

/// The same with a real reason: another program holds the database without letting it be renamed.
#[cfg(windows)]
#[test]
fn a_damaged_database_another_program_holds_is_not_replaced() {
    use std::os::windows::fs::OpenOptionsExt;
    let d = tempfile::tempdir().unwrap();
    crashed(d.path());
    damage(d.path());
    let before = std::fs::read(db(d.path())).unwrap();
    let held = std::fs::File::options().read(true).share_mode(1 | 2).open(db(d.path())).unwrap();
    assert!(matches!(ChatStore::open(d.path()).err(), Some(Error::PreserveFailed(_))));
    assert_eq!(std::fs::read(db(d.path())).unwrap(), before);
    assert!(d.path().join("chat").join("chat.db-wal").exists(), "the WAL went back to its database");
    drop(held);
    assert!(reopen(d.path()).1.preserved.is_some());
}

#[test]
fn a_move_that_was_cut_short_is_finished_before_anything_else() {
    let d = tempfile::tempdir().unwrap();
    crashed(d.path());
    damage(d.path());
    let chat_dir = d.path().join("chat");
    // as if the process died after the WAL was moved
    let kept = chat_dir.join("damaged-1");
    std::fs::create_dir(&kept).unwrap();
    std::fs::write(kept.join(".moving"), b"").unwrap();
    std::fs::rename(chat_dir.join("chat.db-wal"), kept.join("chat.db-wal")).unwrap();
    let (s, report) = reopen(d.path());
    assert_eq!(report.preserved.as_deref(), Some(kept.as_path()));
    for name in ["chat.db", "chat.db-wal", "files"] {
        assert!(kept.join(name).exists(), "{name}");
    }
    assert!(!kept.join(".moving").exists());
    assert_eq!(s.list(None, 5).unwrap(), []);
}

#[test]
fn a_missing_database_does_not_cost_its_attachments_or_its_wal() {
    let d = tempfile::tempdir().unwrap();
    crashed(d.path());
    std::fs::remove_file(db(d.path())).unwrap();
    let (_, report) = reopen(d.path());
    let kept = report.preserved.unwrap();
    assert!(kept.join("chat.db-wal").exists());
    assert_eq!(std::fs::read_dir(kept.join("files")).unwrap().count(), 1);
}

#[test]
fn an_old_journal_without_its_database_is_set_aside() {
    let d = tempfile::tempdir().unwrap();
    let chat_dir = d.path().join("chat");
    std::fs::create_dir(&chat_dir).unwrap();
    std::fs::write(chat_dir.join("chat.db-journal"), b"an old journal").unwrap();
    let (s, report) = reopen(d.path());
    assert_eq!(std::fs::read(report.preserved.unwrap().join("chat.db-journal")).unwrap(), b"an old journal");
    assert!(!chat_dir.join("chat.db-journal").exists());
    let c = chat(&s, "new");
    say(&s, c, None, "q", "a");
    drop(s);
    assert_eq!(reopen(d.path()).1, OpenReport::default());
}

#[test]
fn a_database_of_another_program_is_left_alone() {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir(d.path().join("chat")).unwrap();
    Connection::open(db(d.path())).unwrap().execute_batch("CREATE TABLE notes (x)").unwrap();
    let before = everything(d.path());
    assert!(matches!(ChatStore::open(d.path()).err(), Some(Error::Invalid(_))));
    assert_eq!(everything(d.path()), before, "not even its journal mode is changed");
}

// ---------- versions

#[test]
fn a_newer_database_is_read_and_never_changed() {
    let d = tempfile::tempdir().unwrap();
    let s = open(d.path());
    let c = chat(&s, "from the future");
    let (q, _) = say(&s, c, None, "q", "a");
    let hidden = chat(&s, "deleted");
    s.delete_conversation(hidden).unwrap();
    let t = turn(&s, c, Some(q), TurnOp::Regenerate);
    let hash = {
        let inner = &mut *s.lock();
        inner.conn.pragma_update(None, "user_version", 99).unwrap();
        inner.files.put(b"nothing here uses it").unwrap()
    };
    drop(s);
    let before = std::fs::read(db(d.path())).unwrap();
    let (s, report) = reopen(d.path());
    assert_eq!(report, OpenReport { read_only: true, ..Default::default() });
    assert_eq!(s.get(c).unwrap().title, "from the future");
    assert_eq!(s.thread(c, t.reply).unwrap()[1].message.status, Status::Generating, "not even that is marked");
    assert!(s.export_json(c).is_ok());
    let newer = Err(Error::Newer { found: 99, supported: 1 });
    assert_eq!(s.rename(c, "x"), newer);
    assert_eq!(s.append(t.reply, "x", "").map(|_| 0), newer);
    assert_eq!(s.purge_deleted(i64::MAX).map(|_| 0), newer);
    assert_eq!(s.create(NewConversation::default()).map(|_| 0), newer);
    assert_eq!(s.import_json(s.export_json(c).unwrap().as_bytes()).map(|_| 0), newer);
    assert!(s.read_file(&hash).is_ok(), "an attachment only the newer version knows a use for stays");
    drop(s);
    assert_eq!(std::fs::read(db(d.path())).unwrap(), before);
}

#[test]
fn only_version_numbers_plinth_writes_are_taken() {
    use crate::open::steps_done;
    let refused = Err(Error::Invalid("the version number of chat.db is not one Plinth writes"));
    for bad in [i64::MIN, i64::from(i32::MIN), -2, -1] {
        assert_eq!(steps_done(bad, 1), refused, "{bad}");
    }
    assert_eq!((steps_done(0, 1), steps_done(1, 1)), (Ok(Some(0)), Ok(Some(1))));
    for newer in [2, i64::from(i32::MAX), i64::MAX] {
        assert_eq!(steps_done(newer, 1), Ok(None), "{newer}");
    }
}

/// Writes another version number, committed but only in the WAL, like the last change of [`crashed`].
fn set_version(dir: &Path, version: i32) {
    let conn = Connection::open(db(dir)).unwrap();
    conn.set_db_config(rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true).unwrap();
    conn.pragma_update(None, "user_version", version).unwrap();
}

#[test]
fn a_version_below_zero_is_refused_and_nothing_is_touched() {
    for version in [-1, i32::MIN] {
        let d = tempfile::tempdir().unwrap();
        let c = crashed(d.path());
        set_version(d.path(), version);
        let before = everything(d.path());
        assert_eq!(before.len(), 3, "the database, its WAL and the attachment");
        for steps in [&[crate::open::MIGRATIONS[0]][..], &[crate::open::MIGRATIONS[0], V2]] {
            let r = ChatStore::open_with(d.path(), steps).map(|_| ());
            assert!(matches!(r, Err(Error::Invalid(_))), "{version}: {r:?}");
        }
        // the connection that writes asks again by itself, before it sets anything
        let r = crate::open::writer(&db(d.path()), false, 1).map(|_| ());
        assert!(matches!(r, Err(Error::Invalid(_))), "{version}: {r:?}");
        assert_eq!(everything(d.path()), before, "{version}: no upgrade, no new database, no renaming, no cleaning");

        set_version(d.path(), 1);
        let (s, report) = reopen(d.path());
        assert_eq!(report, OpenReport::default());
        assert_eq!(s.get(c).unwrap().title, "in the wal", "the newest change is still there");
        let thread = s.thread(c, s.get(c).unwrap().current_leaf.unwrap()).unwrap();
        assert_eq!(s.read_file(&thread[0].message.files[0].hash).unwrap(), b"kept");
    }
}

#[test]
fn the_largest_version_is_a_newer_one_and_stays_read_only() {
    let d = tempfile::tempdir().unwrap();
    let c = crashed(d.path());
    set_version(d.path(), i32::MAX);
    let before = everything(d.path());
    let (s, report) = reopen(d.path());
    assert!(report.read_only);
    assert_eq!(s.get(c).unwrap().title, "in the wal");
    drop(s);
    let newer = Error::Newer { found: i64::from(i32::MAX), supported: 1 };
    assert_eq!(crate::open::writer(&db(d.path()), false, 1).err(), Some(newer));
    assert_eq!(everything(d.path()), before);
}

const V2: &str = "ALTER TABLE conversations ADD COLUMN note TEXT NOT NULL DEFAULT 'v2';";

#[test]
fn an_upgrade_keeps_a_copy_and_its_attachments_until_the_next_good_start() {
    let d = tempfile::tempdir().unwrap();
    let c = crashed(d.path());
    let steps = [crate::open::MIGRATIONS[0], V2];
    let copy = d.path().join("chat").join("chat.db.before-v2");

    // a step that fails leaves the old database, and the copy is made again by the next try
    let broken = [steps[0], "ALTER TABLE conversations ADD COLUMN note TEXT; SELECT no_such_function();"];
    assert!(matches!(ChatStore::open_with(d.path(), &broken).err(), Some(Error::Database(_))));
    let version_of = |p: &Path| Connection::open(p).unwrap().query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(version_of(&db(d.path())), 1);

    let (s, report) = ChatStore::open_with(d.path(), &steps).unwrap();
    assert!(report.upgraded);
    assert_eq!(s.get(c).unwrap().title, "in the wal");
    assert_eq!((version_of(&copy), version_of(&db(d.path()))), (1, 2));
    assert_eq!(Connection::open(&copy).unwrap().query_row("SELECT title FROM conversations", [], |r| r.get::<_, String>(0)).unwrap(), "in the wal");
    // the conversation goes, its attachment stays: the copy still needs it
    s.delete_conversation(c).unwrap();
    assert_eq!(s.purge_deleted(i64::MAX).unwrap().files, 0);
    assert_eq!(attachments(d.path()), 1);
    drop(s);

    let (_, report) = ChatStore::open_with(d.path(), &steps).unwrap();
    assert!(!report.upgraded);
    assert!(!copy.exists());
    assert_eq!(attachments(d.path()), 0, "with the copy goes the last use");
}

// ---------- forks, export and import

/// Two branches, a shared picture, a summary, settings; the current leaf is on the first branch.
fn rich(s: &ChatStore) -> ConversationId {
    let c = chat(s, "rich");
    s.set_settings(c, &json!({"system_prompt": "short"})).unwrap();
    let t = turn(s, c, None, TurnOp::Send { content: "look".into(), files: vec![picture(b"pic")] });
    s.finish(t.reply, Finish { thinking: Some("hmm".into()), content: Some("a cat".into()), usage: Some(json!({"n": 1})), ..Finish::new(Status::Done) }).unwrap();
    let (q, a) = say(s, c, Some(t.reply), "which one?", "the grey one");
    let b = turn(s, c, Some(q), TurnOp::Regenerate);
    end(s, b.reply, Status::Stopped, "the other");
    s.select_branch(c, a).unwrap();
    s.add_summary(c, t.reply, "a cat picture", None).unwrap();
    c
}

#[test]
fn a_fork_copies_the_ancestors_and_nothing_else() {
    let s = ChatStore::temporary().unwrap();
    let c = rich(&s);
    let leaf = s.get(c).unwrap().current_leaf.unwrap();
    let f = s.fork(c, leaf, "forked").unwrap();
    assert_eq!(thread_texts(&s, f.id), ["look", "a cat", "which one?", "the grey one"]);
    assert!(!s.export_json(f.id).unwrap().contains("the other"));
    assert_eq!((f.target, f.settings), (Some(target()), json!({"system_prompt": "short"})));
    assert_eq!(s.path(f.id, f.current_leaf.unwrap()).unwrap().summary.unwrap().content, "a cat picture");
    let thread = s.thread(f.id, f.current_leaf.unwrap()).unwrap();
    assert_eq!(s.read_file(&thread[0].message.files[0].hash).unwrap(), b"pic");
    // the two do not touch each other
    s.delete_conversation(c).unwrap();
    s.purge_deleted(i64::MAX).unwrap();
    assert_eq!(thread_texts(&s, f.id).len(), 4);
    assert_eq!(s.lock().files.read(&thread[0].message.files[0].hash).unwrap(), b"pic");
}

#[test]
fn an_export_comes_back_the_same_with_new_ids_and_no_target_to_send_to() {
    let s = ChatStore::temporary().unwrap();
    let c = rich(&s);
    let json = s.export_json(c).unwrap();
    let d = tempfile::tempdir().unwrap();
    let to = open(d.path());
    chat(&to, "takes the first ids");
    let new = to.import_json(json.as_bytes()).unwrap();
    assert_eq!((new.title.as_str(), new.target, new.imported_target), ("rich", None, Some(target())));
    let r = to.begin_turn(TurnRequest { conversation: new.id, parent: new.current_leaf, expected_version: new.version, op: send_op("x") });
    assert_eq!(r, Err(Error::NoTarget));
    assert_eq!(thread_texts(&to, new.id), ["look", "a cat", "which one?", "the grey one"]);

    assert_eq!(plain(&to.export_json(new.id).unwrap()), plain(&json));
}

/// An export without what an import has to change: the ids become places in the list, a reply that was being written is
/// interrupted, and the time of the last use is the time of the import.
fn plain(json: &str) -> Value {
    let mut v: Value = serde_json::from_str(json).unwrap();
    let ids: Vec<i64> = v["messages"].as_array().unwrap().iter().map(|m| m["id"].as_i64().unwrap()).collect();
    let index = |x: &mut Value| *x = x.as_i64().map_or(Value::Null, |i| json!(ids.iter().position(|id| *id == i).unwrap()));
    for m in v["messages"].as_array_mut().unwrap() {
        ["id", "parent", "selected_child"].iter().for_each(|k| index(&mut m[k]));
        if m["status"] == "generating" {
            m["status"] = json!("interrupted");
        }
    }
    index(&mut v["current_leaf"]);
    index(&mut v["selected_root"]);
    v["summaries"].as_array_mut().unwrap().iter_mut().for_each(|s| index(&mut s["covers_to"]));
    v["updated_at"] = Value::Null;
    v
}

/// Everything a conversation can hold through the interface, the odd values too.
fn crowded(s: &ChatStore) -> ConversationId {
    let c = rich(s);
    let leaf = s.get(c).unwrap().current_leaf;
    let shared: Vec<u8> = (0..5_000u32).map(|i| (i * 7 % 256) as u8).collect();
    let odd_name = TurnFile::New { name: "..\\a/ \u{7}名字 \".png ".into(), mime: "not a type".into(), bytes: vec![] };
    let t = turn(s, c, leaf, TurnOp::Send { content: "\u{0}\u{1b} \"引号\" \\ 😀\r\n".into(), files: vec![picture(&shared), odd_name] });
    s.append(t.reply, "kept\0 text", "thought\u{8}").unwrap();
    let mut deep = json!(1);
    for _ in 0..70 {
        deep = json!([deep]);
    }
    s.finish(t.reply, Finish { finish_reason: Some("".into()), model: Some("http://m".into()), usage: Some(deep), ..Finish::new(Status::Failed) }).unwrap();
    // a refused turn with the same picture, beside a good one
    let refused = turn(s, c, Some(t.reply), TurnOp::Send { content: "no".into(), files: vec![picture(&shared), picture(&shared)] });
    s.finish(refused.reply, Finish { finish_reason: Some("content_filter".into()), ..Finish::new(Status::Refused) }).unwrap();
    let good = turn(s, c, Some(t.reply), TurnOp::Send { content: "yes".into(), files: vec![] });
    let usage = json!({"tok_s": 0.1 + 0.2, "ms": 116.608_024_753_191_43, "n": u64::MAX, "tiny": 5e-324});
    s.finish(good.reply, Finish { usage: Some(usage), finish_reason: Some("长度".into()), content: Some("fine".into()), ..Finish::new(Status::Done) }).unwrap();
    s.add_summary(c, t.reply, "later notes", Some("small")).unwrap();
    // a second first message, a hidden branch, and an undo after the user has moved on
    say(s, c, None, "another beginning", "hello");
    say(s, c, Some(good.reply), "to be hidden", "HIDDEN");
    let hidden = s.get(c).unwrap().current_leaf.unwrap();
    s.delete_message(c, hidden).unwrap();
    s.select_branch(c, refused.user.unwrap()).unwrap();
    let gone = s.delete_message(c, refused.user.unwrap()).unwrap();
    say(s, c, Some(good.reply), "moved on", "yes");
    s.undo_delete_message(gone.deletion).unwrap();
    // and a reply in the middle of being written, partly not on the disk yet
    let at = s.get(c).unwrap().current_leaf;
    let live = turn(s, c, at, send_op("still going"));
    s.append(live.reply, "half a", "hm").unwrap();
    flush_due(s);
    s.append(live.reply, " sent", "").unwrap();
    s.append(live.reply, "ence", "").unwrap();
    c
}

#[test]
fn whatever_can_be_exported_comes_back_as_it_was() {
    for from_disk in [false, true] {
        let d = tempfile::tempdir().unwrap();
        let s = if from_disk { open(d.path()) } else { ChatStore::temporary().unwrap() };
        let c = crowded(&s);
        let json = s.export_json(c).unwrap();
        assert!(!json.contains("HIDDEN"));
        let to = ChatStore::temporary().unwrap();
        let new = to.import_json(json.as_bytes()).unwrap();
        let again = to.export_json(new.id).unwrap();
        assert_eq!(plain(&again), plain(&json));
        assert!(again.contains("116.60802475319143"), "a number comes back to the last digit");
        // what the page and a request get is the same too, down to the bytes of the attachments
        let (old_leaf, new_leaf) = (s.get(c).unwrap().current_leaf.unwrap(), new.current_leaf.unwrap());
        assert_eq!(thread_texts(&to, new.id), thread_texts(&s, c));
        assert_eq!(thread_texts(&to, new.id).last().unwrap(), "half a sentence");
        let parent = |s: &ChatStore, c, leaf| s.thread(c, leaf).unwrap().iter().rev().nth(1).unwrap().message.id;
        let (one, two) = (s.path(c, parent(&s, c, old_leaf)).unwrap(), to.path(new.id, parent(&to, new.id, new_leaf)).unwrap());
        assert_eq!((texts(&one.covered), texts(&one.messages)), (texts(&two.covered), texts(&two.messages)));
        assert_eq!(one.summary.unwrap().content, two.summary.unwrap().content);
        let files = |s: &ChatStore, c| -> Vec<(FileRef, Vec<u8>)> {
            let messages = crate::tree::all_messages(&s.lock().conn, c).unwrap();
            messages.into_iter().flat_map(|m| m.files).map(|f| (f.clone(), s.read_file(&f.hash).unwrap())).collect()
        };
        assert_eq!(files(&s, c), files(&to, new.id));
        assert_eq!(files(&s, c).len(), 5);
    }
}

#[test]
fn a_streamed_reply_longer_than_a_message_may_be_comes_back() {
    let s = ChatStore::temporary().unwrap();
    let c = chat(&s, "long");
    let t = turn(&s, c, None, send_op("q"));
    let part = "x".repeat(MAX_TEXT_BYTES / 2 + 1);
    s.append(t.reply, &part, "").unwrap();
    s.append(t.reply, &part, "").unwrap();
    s.finish(t.reply, Finish::new(Status::Done)).unwrap();
    let new = s.import_json(s.export_json(c).unwrap().as_bytes()).unwrap();
    assert_eq!(thread_texts(&s, new.id)[1].len(), part.len() * 2);
    // a user message has the limit on both ways in
    let r = s.begin_turn(TurnRequest { conversation: c, parent: Some(t.reply), expected_version: version(&s, c), op: send_op(&part.repeat(2)) });
    assert!(matches!(r, Err(Error::Invalid(_))));
}

#[test]
fn export_and_import_share_one_limit_to_the_byte() {
    let d = tempfile::tempdir().unwrap();
    let s = open(d.path());
    let c = crowded(&s);
    let json = s.export_json(c).unwrap();
    let size = json.len();
    let too_large = |limit: usize| Error::TooLarge { size: size as u64, limit: limit as u64 };
    assert_eq!(s.export_within(c, size).unwrap(), json);
    let new = s.import_within(json.as_bytes(), size, MAX_FILE_BYTES).unwrap();
    assert_eq!(plain(&s.export_json(new.id).unwrap()), plain(&json));
    let (rows, stored) = (count(&s, "messages"), attachments(d.path()));
    assert_eq!(s.export_within(c, size - 1), Err(too_large(size - 1)));
    assert_eq!(s.import_within(json.as_bytes(), size - 1, MAX_FILE_BYTES), Err(too_large(size - 1)));
    assert_eq!((count(&s, "messages"), attachments(d.path())), (rows, stored));
    assert_eq!(s.export_json(c).unwrap(), json, "nothing was dropped to make it fit");

    // far over the limit is known from the database: the attachments are not even there to read
    std::fs::remove_dir_all(d.path().join("chat").join("files")).unwrap();
    assert_eq!(s.export_json(c), Err(Error::NotFound));
    let r = s.export_within(c, 1_000);
    assert!(matches!(r, Err(Error::TooLarge { size: s, limit: 1_000 }) if s > 6_000 && s <= size as u64), "{r:?}");
    let labels = MarkdownLabels { user: "You".into(), assistant: "Model".into(), attachments: "Files".into(), tools: "Tools".into() };
    assert!(s.export_markdown(c, &labels).is_ok(), "Markdown has no attachments and no limit");
}

#[test]
fn settings_and_usage_are_never_deeper_than_an_import_can_read() {
    let s = ChatStore::temporary().unwrap();
    let c = chat(&s, "deep");
    let nested = |levels: usize| (0..levels).fold(json!(1), |v, _| json!({"a": v}));
    s.set_settings(c, &nested(64)).unwrap();
    assert!(matches!(s.set_settings(c, &nested(65)), Err(Error::Invalid(_))));
    for (levels, kept) in [(64, true), (65, false), (120, false)] {
        let t = turn(&s, c, None, send_op("q"));
        s.finish(t.reply, Finish { usage: Some(nested(levels)), content: Some("a".into()), ..Finish::new(Status::Done) }).unwrap();
        assert_eq!(s.thread(c, t.reply).unwrap()[1].message.usage.is_some(), kept, "{levels}");
    }
    let new = s.import_json(s.export_json(c).unwrap().as_bytes()).unwrap();
    assert_eq!(new.settings, nested(64));
}

/// An undo that brings back a branch the user has left must not make it the selected one on the way to where they are.
#[test]
fn an_undo_keeps_the_selected_versions_on_the_way_to_the_page() {
    let s = ChatStore::temporary().unwrap();
    let c = chat(&s, "t");
    let (q, a) = say(&s, c, None, "q", "a");
    let b = turn(&s, c, Some(q), TurnOp::Regenerate).reply;
    done(&s, b, "b");
    let gone = s.delete_message(c, b).unwrap();
    let (_, on) = say(&s, c, Some(a), "on", "yes");
    s.undo_delete_message(gone.deletion).unwrap();
    assert_eq!(s.get(c).unwrap().current_leaf, Some(on));
    assert_eq!(s.thread(c, on).unwrap()[0].message.selected_child, Some(a));
}

#[test]
fn a_hostile_import_is_refused_or_made_harmless_and_never_half_saved() {
    let s = ChatStore::temporary().unwrap();
    let good: Value = serde_json::from_str(&s.export_json(rich(&s)).unwrap()).unwrap();
    let hash = good["messages"][0]["files"][0]["hash"].as_str().unwrap().to_string();
    let d = tempfile::tempdir().unwrap();
    let to = open(d.path());
    let id = |i: usize| good["messages"][i]["id"].clone();
    let refused = |what: &str, change: &dyn Fn(&mut Value)| {
        let mut v = good.clone();
        change(&mut v);
        let r = to.import_json(v.to_string().as_bytes());
        let want = if what == "a later format" { ImportFault::Version } else { ImportFault::Damaged };
        assert!(matches!(&r, Err(Error::Import(fault, _)) if *fault == want), "{what}: {r:?}");
    };
    refused("a cycle", &|v| v["messages"][0]["parent"] = id(3));
    refused("its own parent", &|v| v["messages"][2]["parent"] = id(2));
    refused("no such parent", &|v| v["messages"][1]["parent"] = json!(-7));
    refused("the same id twice", &|v| v["messages"][1]["id"] = id(0));
    refused("a leaf from nowhere", &|v| v["current_leaf"] = json!(1));
    refused("a selected root that is no root", &|v| v["selected_root"] = id(1));
    refused("a selected child that is no child", &|v| v["messages"][0]["selected_child"] = id(3));
    refused("a summary of nothing", &|v| v["summaries"][0]["covers_to"] = json!(1));
    refused("a system message", &|v| v["messages"][0]["role"] = json!("system"));
    refused("other bytes", &|v| v["files"][&hash] = json!("b3RoZXI="));
    refused("base64 without its padding", &|v| v["files"][&hash] = json!(v["files"][&hash].as_str().unwrap().trim_end_matches('=').to_string() + "="));
    refused("no base64", &|v| v["files"][&hash] = json!("-_*"));
    refused("an address as the finish reason", &|v| v["messages"][1]["finish_reason"] = json!("https://x"));
    refused("an address as the model", &|v| v["messages"][1]["model"] = json!("https://x"));
    refused("no bytes", &|v| v["files"] = json!({}));
    refused("a wrong size", &|v| v["messages"][0]["files"][0]["size"] = json!(4_000_000_000u64));
    refused("a path for a hash", &|v| {
        v["messages"][0]["files"][0]["hash"] = json!("../../evil");
        v["files"]["../../evil"] = v["files"][&hash].clone();
    });
    refused("a key in the target", &|v| v["target"]["api_key"] = json!("sk-1"));
    refused("a key in a message's target", &|v| v["messages"][1]["target"]["api_key"] = json!("sk-1"));
    refused("a key in the settings", &|v| v["settings"]["api_key"] = json!("sk-1"));
    refused("a field nobody knows", &|v| v["extra"] = json!(1));
    refused("a later format", &|v| v["version"] = json!(3));
    refused("an endless title", &|v| v["title"] = json!("x".repeat(501)));
    refused("a missing field", &|v| drop(v.as_object_mut().unwrap().remove("messages")));
    let whole = good.to_string();
    let cut = s.export_json(rich(&s)).unwrap();
    for (what, text, want) in [
        ("no JSON", "[[[[", ImportFault::NotPlinth),
        ("nothing", "", ImportFault::NotPlinth),
        ("the JSON of somebody else", r#"{"format":"other","version":1,"messages":[]}"#, ImportFault::NotPlinth),
        ("no format", r#"[{"role":"user","content":"hi"}]"#, ImportFault::NotPlinth),
        ("another format in the same shape", &whole.replace("plinth-chat", "plinth-notes"), ImportFault::Version),
        ("a newer version with a field of its own", r#"{"format":"plinth-chat","version":3,"news":[]}"#, ImportFault::Version),
        ("the same with its fields the other way round", "{\n \"news\": [], \"version\": 3 ,\n\t\"format\" : \"plinth-chat\"\n}", ImportFault::Version),
        ("a version nobody could count to", r#"{"format":"plinth-chat","version":99999999999}"#, ImportFault::Version),
        ("no version", r#"{"format":"plinth-chat"}"#, ImportFault::Damaged),
        ("no version, last", "{ \"title\": \"t\",\n \"format\": \"plinth-chat\" }", ImportFault::Damaged),
        ("a version in words", r#"{"version":"2","format":"plinth-chat"}"#, ImportFault::Damaged),
        ("half a version", r#"{"format":"plinth-chat","version":1.5}"#, ImportFault::Damaged),
        ("less than none", r#"{"format":"plinth-chat","version":-1}"#, ImportFault::Damaged),
        ("a format that is no text", r#"{"format":1,"version":1}"#, ImportFault::NotPlinth),
        ("a file that was cut off", &cut[..cut.len() / 2], ImportFault::Damaged),
        ("cut off right after its format", &cut[..cut.find(",").unwrap()], ImportFault::Damaged),
        ("cut off and written with spaces", "\r\n {\n\t\"format\"\n:  \"plinth-chat\" ,\n \"version\": 1, \"ti", ImportFault::Damaged),
        ("cut off before its format was whole", r#"{"format":"plinth-ch"#, ImportFault::NotPlinth),
    ] {
        let r = to.import_json(text.as_bytes());
        assert!(matches!(&r, Err(Error::Import(fault, _)) if *fault == want), "{what}: {r:?}");
    }
    assert_eq!((count(&to, "conversations"), count(&to, "messages")), (0, 0));

    let mut v = good.clone();
    v["messages"][0]["files"][0]["name"] = json!("..\\../..\\/etc/../evil.exe");
    v["messages"][0]["files"][0]["mime"] = json!("<script>");
    v["messages"][3]["status"] = json!("generating");
    v["target"]["host"] = json!("https://user:hunter2@api.example.com/v1?key=hunter2");
    v["created_at"] = json!(i64::MAX);
    let c = to.import_json(v.to_string().as_bytes()).unwrap();
    let thread = to.thread(c.id, c.current_leaf.unwrap()).unwrap();
    let file = &thread[0].message.files[0];
    assert_eq!((file.name.as_str(), file.mime.as_str()), ("evil.exe", "application/octet-stream"));
    assert_eq!(thread[3].message.status, Status::Interrupted);
    assert_eq!(c.imported_target.unwrap().host.as_deref(), Some("api.example.com"));
    assert!(c.created_at <= now_ms());
    assert!(!holds(d.path(), "hunter2"));
    let mut names: Vec<_> = std::fs::read_dir(d.path().join("chat").join("files")).unwrap().map(|e| e.unwrap().file_name()).collect();
    names.sort();
    assert_eq!(names, [std::ffi::OsString::from(hash)], "the bytes are where the hash says and nowhere else");
    assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 1);
}

/// The export of a conversation with an attachment that no other store has.
fn with_a_new_file() -> Value {
    let s = ChatStore::temporary().unwrap();
    let id = rich(&s);
    serde_json::from_str(&s.export_json(id).unwrap()).unwrap()
}

#[test]
fn a_refused_import_leaves_no_attachment_behind() {
    let good = with_a_new_file();
    let d = tempfile::tempdir().unwrap();
    let to = open(d.path());
    let refused = |what: &str, change: &dyn Fn(&mut Value)| {
        let mut v = good.clone();
        change(&mut v);
        let r = to.import_json(v.to_string().as_bytes());
        assert!(matches!(r, Err(Error::Import(ImportFault::Damaged, _))), "{what}: {r:?}");
        assert_eq!((attachments(d.path()), count(&to, "conversations")), (0, 0), "{what}");
    };
    // the last message, so that everything before it has passed
    refused("finish reason", &|v| v["messages"][4]["finish_reason"] = json!("https://x"));
    refused("model", &|v| v["messages"][4]["model"] = json!(""));
    refused("target", &|v| v["messages"][4]["target"]["host"] = json!("a b"));
    refused("a long question", &|v| v["messages"][2]["content"] = json!("x".repeat(MAX_TEXT_BYTES + 1)));
    // the same file as one that is already here: it belongs to the message that has it and stays
    let c = chat(&to, "mine");
    let t = turn(&to, c, None, TurnOp::Send { content: "q".into(), files: vec![picture(b"pic")] });
    done(&to, t.reply, "a");
    let hash = good["messages"][0]["files"][0]["hash"].as_str().unwrap();
    let mut v = good.clone();
    v["messages"][4]["finish_reason"] = json!("https://x");
    assert!(matches!(to.import_json(v.to_string().as_bytes()), Err(Error::Import(ImportFault::Damaged, _))));
    for _ in 0..2 {
        let mine = to.thread(c, t.reply).unwrap()[0].message.files[0].clone();
        assert_eq!((mine.hash.as_str(), to.read_file(&mine.hash).unwrap()), (hash, b"pic".to_vec()));
        assert_eq!(attachments(d.path()), 1);
        to.purge_deleted(now_ms()).unwrap();
    }

    to.import_json(good.to_string().as_bytes()).unwrap();
    assert_eq!((attachments(d.path()), count(&to, "conversations")), (1, 2));
}

#[test]
fn an_import_that_fails_while_it_writes_leaves_a_file_only_until_the_next_cleanup() {
    let mut big = with_a_new_file();
    big["messages"][1]["content"] = json!("x".repeat(300_000));
    for restart in [false, true] {
        let d = tempfile::tempdir().unwrap();
        let mut s = open(d.path());
        let c = chat(&s, "mine");
        let t = turn(&s, c, None, TurnOp::Send { content: "q".into(), files: vec![picture(b"mine")] });
        done(&s, t.reply, "a");
        {
            let inner = s.lock();
            let pages: i64 = inner.conn.query_row("PRAGMA page_count", [], |r| r.get(0)).unwrap();
            inner.conn.query_row(&format!("PRAGMA max_page_count = {}", pages + 5), [], |r| r.get::<_, i64>(0)).unwrap();
        }
        assert!(matches!(s.import_json(big.to_string().as_bytes()), Err(Error::DiskFull(_))));
        assert_eq!((attachments(d.path()), count(&s, "conversations")), (2, 1), "the attachment was written before the disk was full");
        if restart {
            drop(s);
            s = open(d.path());
        } else {
            assert_eq!(s.purge_deleted(now_ms()).unwrap().files, 1);
        }
        assert_eq!(attachments(d.path()), 1);
        assert_eq!(s.read_file(&t.request.messages[0].files[0].hash).unwrap(), b"mine");
    }
}

#[test]
fn summaries_count_before_an_export_reads_them() {
    let s = ChatStore::temporary().unwrap();
    let c = chat(&s, "t");
    let (_, a) = say(&s, c, None, "q", "a");
    for _ in 0..3 {
        s.add_summary(c, a, &"n".repeat(1_000), None).unwrap();
    }
    let real = s.export_json(c).unwrap().len() as u64;
    // the size of an early answer is an estimate, so it is below the real one
    let r = s.export_within(c, 2_000);
    assert!(matches!(r, Err(Error::TooLarge { size, .. }) if (3_000..real).contains(&size)), "{r:?}");
}

#[test]
fn an_attachment_may_have_its_limit_and_not_one_byte_more() {
    let s = ChatStore::temporary().unwrap();
    let json = with_a_new_file().to_string();
    let size = b"pic".len();
    // three bytes and two take the same four characters of base64
    assert!(matches!(s.import_within(json.as_bytes(), json.len(), size - 1), Err(Error::Import(ImportFault::Damaged, _))));
    assert_eq!(count(&s, "conversations"), 0);
    assert!(s.import_within(json.as_bytes(), json.len(), size).is_ok());
}

#[test]
fn markdown_is_the_current_branch() {
    let s = ChatStore::temporary().unwrap();
    let c = rich(&s);
    let labels = MarkdownLabels { user: "You".into(), assistant: "Model".into(), attachments: "Files".into(), tools: "Tools".into() };
    assert_eq!(
        s.export_markdown(c, &labels).unwrap(),
        "# rich\n\n## You\n\nlook\n\nFiles: `picture.png`\n\n## Model (test-model)\n\na cat\n\n## You\n\nwhich one?\n\n## Model (test-model)\n\nthe grey one\n"
    );
}

// ---------- tool calls, rounds and their export/import

fn tool_call(seq: i64, round: i64, at: i64, call_id: &str, status: ToolStatus) -> ToolCall {
    ToolCall {
        seq,
        round,
        at,
        call_id: call_id.into(),
        server: "search".into(),
        tool: "web_search".into(),
        function_name: "web_search".into(),
        arguments: r#"{"query":"rust"}"#.into(),
        status,
        result: None,
        is_error: false,
        ms: None,
        extra: None,
    }
}

/// A conversation with a reply of two rounds and two tool calls, one with opaque fields.
fn tooly(s: &ChatStore) -> (ConversationId, MessageId, MessageId) {
    let c = chat(s, "tools");
    s.set_tools(c, &ToolsChoice { search: true, mcp: vec!["m1".into()] }).unwrap();
    let t = turn(s, c, None, send_op("search please"));
    s.begin_round(t.reply, 0, 0).unwrap();
    assert!(!s
        .append_round(t.reply, 0, "looking", "hmm", "think0", ReasoningField::ReasoningContent, Some(&json!({"encrypted_content": "cipher0"})))
        .unwrap());
    not_due(s);
    assert!(!s.append_round(t.reply, 0, "", "", " more", ReasoningField::ReasoningContent, None).unwrap());
    flush_due(s);
    assert!(s.append_round(t.reply, 0, "", "", "", ReasoningField::ReasoningContent, None).unwrap());
    let mut call = tool_call(0, 0, 7, "call_1", ToolStatus::Running);
    call.arguments = r#"{"query":"rust 😀"}"#.into();
    call.extra = Some(json!({"google": {"thought_signature": "sig-0"}}));
    s.add_tool_call(t.reply, &call).unwrap();
    s.update_tool_call(t.reply, 0, ToolStatus::Done, Some("1. Rust\n   https://rust-lang.org"), false, Some(12)).unwrap();
    let mut refused = tool_call(1, 1, 8, "call_2", ToolStatus::Denied);
    refused.server = "m1".into();
    refused.tool = "read_file".into();
    refused.function_name = "m1_read_file".into();
    refused.arguments = r#"{"path":"secret.txt"}"#.into();
    refused.result = Some("not allowed".into());
    s.begin_round(t.reply, 1, 7).unwrap();
    not_due(s);
    assert!(!s
        .append_round(t.reply, 1, " answer", "", "", ReasoningField::Reasoning, Some(&json!({"encrypted_content": "cipher1"})))
        .unwrap());
    s.add_tool_call(t.reply, &refused).unwrap();
    s.finish(t.reply, Finish { content: Some("looking answer".into()), thinking: Some("think0 more".into()), ..Finish::new(Status::Done) })
        .unwrap();
    (c, t.user.unwrap(), t.reply)
}

fn first_reply(v: &mut Value) -> &mut Value {
    v["messages"].as_array_mut().unwrap().iter_mut().find(|m| m["role"] == "assistant").expect("an assistant message")
}

fn first_question(v: &mut Value) -> &mut Value {
    v["messages"].as_array_mut().unwrap().iter_mut().find(|m| m["role"] == "user").expect("a user message")
}

#[test]
fn a_tool_conversation_exports_version_two_and_imports_as_history_only() {
    let s = ChatStore::temporary().unwrap();
    let (c, _, reply) = tooly(&s);
    let json = s.export_json(c).unwrap();
    let size = json.len();
    assert_eq!(s.export_within(c, size).unwrap(), json);
    assert_eq!(s.export_within(c, size - 1), Err(Error::TooLarge { size: size as u64, limit: (size - 1) as u64 }));
    let v: Value = serde_json::from_str(&json).unwrap();
    assert_eq!(v["version"], json!(2));
    assert_eq!(v["tool_settings"], json!({"search": true, "mcp": ["m1"]}));
    let msg = v["messages"].as_array().unwrap().iter().find(|m| m["id"] == json!(reply.0)).unwrap();
    assert_eq!(
        msg["rounds"],
        json!([
            {"round": 0, "at": 0, "reasoning": "think0 more", "reasoning_field": "reasoning_content", "extras": {"encrypted_content": "cipher0"}},
            {"round": 1, "at": 7, "reasoning": "", "reasoning_field": "reasoning", "extras": {"encrypted_content": "cipher1"}}
        ])
    );
    let tools = msg["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 2);
    assert_eq!(
        (&tools[0]["seq"], &tools[0]["round"], &tools[0]["at"], &tools[0]["call_id"], &tools[0]["status"]),
        (&json!(0), &json!(0), &json!(7), &json!("call_1"), &json!("done"))
    );
    assert_eq!((&tools[0]["result"], &tools[0]["is_error"], &tools[0]["ms"]), (&json!("1. Rust\n   https://rust-lang.org"), &json!(false), &json!(12)));
    assert_eq!(tools[0]["extra"], json!({"google": {"thought_signature": "sig-0"}}));
    assert_eq!((&tools[1]["seq"], &tools[1]["server"], &tools[1]["tool"], &tools[1]["status"]), (&json!(1), &json!("m1"), &json!("read_file"), &json!("denied")));
    assert!(tools[1].get("extra").is_none(), "no extra field when there is none");

    // The page gets tools without opaque fields or rounds.
    let thread = s.thread(c, reply).unwrap();
    let page = serde_json::to_value(&thread).unwrap();
    assert_eq!(page[0]["tools"], json!([]));
    assert_eq!(page[1]["tools"].as_array().unwrap().len(), 2);
    assert_eq!(page[1]["tools"][0]["function_name"], json!("web_search"));
    let page_text = page.to_string();
    assert!(!page_text.contains("thought_signature") && !page_text.contains("cipher") && !page_text.contains("\"extra\""), "{page_text}");
    assert_eq!(thread[1].message.tools[0].extra, Some(json!({"google": {"thought_signature": "sig-0"}})));
    assert_eq!(s.path(c, reply).unwrap().messages[1].tools.len(), 2);

    let to = ChatStore::temporary().unwrap();
    let new = to.import_json(json.as_bytes()).unwrap();
    assert_eq!((new.target, new.imported_target.clone()), (None, Some(target())));
    assert_eq!(to.tools(new.id).unwrap(), ToolsChoice::default(), "an imported conversation has no tools turned on");
    let leaf = new.current_leaf.unwrap();
    assert_eq!(to.rounds(new.id, leaf).unwrap(), s.rounds(c, reply).unwrap());
    let new_thread = to.thread(new.id, leaf).unwrap();
    assert_eq!(new_thread[1].message.tools, thread[1].message.tools);
    let imported_page = serde_json::to_value(&new_thread).unwrap().to_string();
    assert!(!imported_page.contains("thought_signature") && !imported_page.contains("cipher"), "no opaque fields through chats_get: {imported_page}");
    let imported_path = serde_json::to_value(&to.path(new.id, leaf).unwrap()).unwrap().to_string();
    assert!(!imported_path.contains("thought_signature") && !imported_path.contains("cipher"), "no opaque fields through the request path: {imported_path}");
    let again = to.export_json(new.id).unwrap();
    let av: Value = serde_json::from_str(&again).unwrap();
    assert_eq!(av["version"], json!(2));
    assert_eq!(av["tool_settings"], json!({"search": false, "mcp": []}), "imported tool_settings are not applied");
    let mut left = plain(&json);
    let mut right = plain(&again);
    left["tool_settings"] = json!(null);
    right["tool_settings"] = json!(null);
    assert_eq!(left, right, "rounds, tools and opaque fields round-trip");
}

#[test]
fn waiting_or_running_tools_become_interrupted_on_import_and_at_start_but_not_when_read_only() {
    let s = ChatStore::temporary().unwrap();
    let (c, _, _) = tooly(&s);
    let mut v: Value = serde_json::from_str(&s.export_json(c).unwrap()).unwrap();
    first_reply(&mut v)["tools"][0]["status"] = json!("running");
    first_reply(&mut v)["tools"][1]["status"] = json!("awaiting");
    let to = ChatStore::temporary().unwrap();
    let new = to.import_json(v.to_string().as_bytes()).unwrap();
    let leaf = new.current_leaf.unwrap();
    let statuses: Vec<_> = to.thread(new.id, leaf).unwrap()[1].message.tools.iter().map(|t| t.status).collect();
    assert_eq!(statuses, [ToolStatus::Interrupted, ToolStatus::Interrupted]);

    // On disk: startup marks unfinished calls of a reply interrupted, keeps rounds, and repeats without changing anything.
    let d = tempfile::tempdir().unwrap();
    let s = open(d.path());
    let (kept, _, kept_reply) = tooly(&s);
    let c2 = chat(&s, "running");
    let t = turn(&s, c2, None, send_op("q"));
    s.begin_round(t.reply, 0, 0).unwrap();
    let call = tool_call(0, 0, 0, "call_3", ToolStatus::Awaiting);
    s.add_tool_call(t.reply, &call).unwrap();
    s.update_tool_call(t.reply, 0, ToolStatus::Running, None, false, None).unwrap();
    drop(s);
    let (s, report) = reopen(d.path());
    assert_eq!(report.interrupted, 1);
    let leaf2 = s.get(c2).unwrap().current_leaf.unwrap();
    let thread2 = s.thread(c2, leaf2).unwrap();
    assert_eq!(thread2[1].message.status, Status::Interrupted);
    assert_eq!(thread2[1].message.tools[0].status, ToolStatus::Interrupted);
    assert_eq!(s.rounds(c2, leaf2).unwrap().len(), 1, "the round keeps what was written");
    let kept_statuses: Vec<_> =
        s.thread(kept, s.get(kept).unwrap().current_leaf.unwrap()).unwrap()[1].message.tools.iter().map(|t| t.status).collect();
    assert_eq!(kept_statuses, [ToolStatus::Done, ToolStatus::Denied]);
    drop(s);
    let (s, report) = reopen(d.path());
    assert_eq!(report, OpenReport::default(), "opening again changes nothing");
    assert_eq!(s.thread(kept, kept_reply).unwrap()[1].message.tools.len(), 2);
    drop(s);

    // A newer database is read-only: neither message nor tool statuses are changed and the file stays byte for byte.
    let d = tempfile::tempdir().unwrap();
    let s = open(d.path());
    let c3 = chat(&s, "newer");
    let t = turn(&s, c3, None, send_op("q"));
    s.begin_round(t.reply, 0, 0).unwrap();
    s.add_tool_call(t.reply, &tool_call(0, 0, 0, "call_read_only", ToolStatus::Awaiting)).unwrap();
    {
        let inner = s.lock();
        inner.conn.pragma_update(None, "user_version", 99).unwrap();
    }
    drop(s);
    let before = std::fs::read(db(d.path())).unwrap();
    let (s, report) = reopen(d.path());
    assert!(report.read_only);
    let leaf3 = s.get(c3).unwrap().current_leaf.unwrap();
    let thread3 = s.thread(c3, leaf3).unwrap();
    assert_eq!(thread3[1].message.status, Status::Generating);
    assert_eq!(thread3[1].message.tools[0].status, ToolStatus::Awaiting);
    drop(s);
    assert_eq!(std::fs::read(db(d.path())).unwrap(), before);
}

#[test]
fn a_conversation_without_a_tool_call_is_version_one_even_with_rounds_and_tools_enabled() {
    let s = ChatStore::temporary().unwrap();
    let c = chat(&s, "no tools");
    s.set_tools(c, &ToolsChoice { search: true, mcp: vec!["m1".into()] }).unwrap();
    let t = turn(&s, c, None, send_op("q"));
    s.begin_round(t.reply, 0, 0).unwrap();
    s.save_round(
        t.reply,
        &MessageRound {
            round: 0,
            at: 0,
            reasoning: "secret thought".into(),
            reasoning_field: ReasoningField::Reasoning,
            extras: Some(json!({"encrypted_content": "cipher"})),
        },
    )
    .unwrap();
    s.finish(t.reply, Finish { content: Some("plain".into()), thinking: Some("secret thought".into()), ..Finish::new(Status::Done) }).unwrap();
    let json = s.export_json(c).unwrap();
    let v: Value = serde_json::from_str(&json).unwrap();
    assert_eq!(v["version"], json!(1));
    assert!(v.get("tool_settings").is_none());
    for m in v["messages"].as_array().unwrap() {
        assert!(m.get("rounds").is_none() && m.get("tools").is_none(), "{m}");
    }
    assert!(!json.contains("cipher") && !json.contains("reasoning_field") && !json.contains("tool_settings"));

    let to = ChatStore::temporary().unwrap();
    let new = to.import_json(json.as_bytes()).unwrap();
    let leaf = new.current_leaf.unwrap();
    assert!(to.rounds(new.id, leaf).unwrap().is_empty(), "v1 falls back to one round");
    assert_eq!(to.tools(new.id).unwrap(), ToolsChoice::default());
    assert_eq!(to.thread(new.id, leaf).unwrap()[1].message.thinking, "secret thought");
    assert_eq!(to.thread(new.id, leaf).unwrap()[1].message.tools, Vec::<ToolCall>::new());

    // The version 1 export of a conversation that has tools (as an older version wrote it) still imports, without the tools.
    let s = ChatStore::temporary().unwrap();
    let (tool_c, _, _) = tooly(&s);
    let mut old: Value = serde_json::from_str(&s.export_json(tool_c).unwrap()).unwrap();
    old["version"] = json!(1);
    old.as_object_mut().unwrap().remove("tool_settings");
    for m in old["messages"].as_array_mut().unwrap() {
        m.as_object_mut().unwrap().remove("rounds");
        m.as_object_mut().unwrap().remove("tools");
    }
    let plain_old = to.import_json(old.to_string().as_bytes()).unwrap();
    let leaf = plain_old.current_leaf.unwrap();
    assert_eq!(to.thread(plain_old.id, leaf).unwrap()[1].message.content, "looking answer");
    assert_eq!(to.thread(plain_old.id, leaf).unwrap()[1].message.thinking, "think0 more");
    assert!(to.thread(plain_old.id, leaf).unwrap()[1].message.tools.is_empty());
    assert!(to.rounds(plain_old.id, leaf).unwrap().is_empty());
}

#[test]
fn a_tool_on_another_branch_makes_the_whole_export_version_two() {
    let s = ChatStore::temporary().unwrap();
    let c = chat(&s, "branches");
    let (q, a) = say(&s, c, None, "q", "a");
    let b = turn(&s, c, Some(q), TurnOp::Regenerate);
    done(&s, b.reply, "b");
    s.begin_round(b.reply, 0, 0).unwrap();
    s.add_tool_call(b.reply, &tool_call(0, 0, 0, "call_b", ToolStatus::Failed)).unwrap();
    s.select_branch(c, a).unwrap();
    let v: Value = serde_json::from_str(&s.export_json(c).unwrap()).unwrap();
    assert_eq!(v["version"], json!(2));
    let messages = v["messages"].as_array().unwrap();
    let other = messages.iter().find(|m| m["id"] == json!(b.reply.0)).unwrap();
    assert_eq!(other["tools"][0]["call_id"], json!("call_b"));
    let current = messages.iter().find(|m| m["id"] == json!(a.0)).unwrap();
    assert!(current.get("tools").is_none());
    assert_eq!(v["tool_settings"], json!({"search": false, "mcp": []}));
}

#[test]
fn hostile_version_two_imports_are_refused_and_write_nothing() {
    let s = ChatStore::temporary().unwrap();
    let (c, _, _) = tooly(&s);
    let good: Value = serde_json::from_str(&s.export_json(c).unwrap()).unwrap();
    let to = ChatStore::temporary().unwrap();
    let refused = |what: &str, change: &dyn Fn(&mut Value), want: ImportFault| {
        let mut v = good.clone();
        change(&mut v);
        let before = (
            count(&to, "conversations"),
            count(&to, "messages"),
            count(&to, "tool_calls"),
            count(&to, "message_rounds"),
            count(&to, "conversation_tools"),
        );
        let r = to.import_json(v.to_string().as_bytes());
        assert!(matches!(&r, Err(Error::Import(fault, _)) if *fault == want), "{what}: {r:?}");
        assert_eq!(
            (
                count(&to, "conversations"),
                count(&to, "messages"),
                count(&to, "tool_calls"),
                count(&to, "message_rounds"),
                count(&to, "conversation_tools"),
            ),
            before,
            "{what}"
        );
    };
    refused("a newer version", &|v| v["version"] = json!(3), ImportFault::Version);
    refused("no tool settings", &|v| { v.as_object_mut().unwrap().remove("tool_settings"); }, ImportFault::Damaged);
    refused("a field nobody knows", &|v| v["note"] = json!(1), ImportFault::Damaged);
    refused("rounds on the question", &|v| first_question(v)["rounds"] = json!([{"round": 0, "at": 0, "reasoning": "", "reasoning_field": "reasoning_content"}]), ImportFault::Damaged);
    refused("tools on the question", &|v| first_question(v)["tools"] = json!([]), ImportFault::Damaged);
    refused("a round twice", &|v| { let r = first_reply(v)["rounds"][0].clone(); first_reply(v)["rounds"].as_array_mut().unwrap().push(r); }, ImportFault::Damaged);
    refused("a missing round", &|v| first_reply(v)["rounds"][1]["round"] = json!(2), ImportFault::Damaged);
    refused("rounds out of order", &|v| { first_reply(v)["rounds"][0]["at"] = json!(8); first_reply(v)["rounds"][1]["at"] = json!(7); }, ImportFault::Damaged);
    refused("a round after the end", &|v| first_reply(v)["rounds"][0]["at"] = json!(15), ImportFault::Damaged);
    refused("a negative round offset", &|v| first_reply(v)["rounds"][0]["at"] = json!(-1), ImportFault::Damaged);
    refused("an unknown reasoning field", &|v| first_reply(v)["rounds"][0]["reasoning_field"] = json!("thoughts"), ImportFault::Damaged);
    refused("a reasoning that is too long", &|v| first_reply(v)["rounds"][0]["reasoning"] = json!("x".repeat(MAX_TEXT_BYTES + 1)), ImportFault::Damaged);
    refused("extras that are not an object", &|v| first_reply(v)["rounds"][0]["extras"] = json!([1]), ImportFault::Damaged);
    refused("extras that are null", &|v| first_reply(v)["rounds"][0]["extras"] = Value::Null, ImportFault::Damaged);
    refused("extras that are too large", &|v| first_reply(v)["rounds"][0]["extras"] = json!({"blob": "x".repeat(MAX_TEXT_BYTES)}), ImportFault::Damaged);
    refused("a tool seq twice", &|v| first_reply(v)["tools"][1]["seq"] = json!(0), ImportFault::Damaged);
    refused("a missing tool seq", &|v| first_reply(v)["tools"][1]["seq"] = json!(2), ImportFault::Damaged);
    refused("a negative tool seq", &|v| first_reply(v)["tools"][0]["seq"] = json!(-1), ImportFault::Damaged);
    refused("an unknown tool status", &|v| first_reply(v)["tools"][0]["status"] = json!("flying"), ImportFault::Damaged);
    refused("a negative duration", &|v| first_reply(v)["tools"][0]["ms"] = json!(-1), ImportFault::Damaged);
    refused("arguments that are too long", &|v| first_reply(v)["tools"][0]["arguments"] = json!("x".repeat(MAX_TEXT_BYTES + 1)), ImportFault::Damaged);
    refused("a result that is too long", &|v| first_reply(v)["tools"][0]["result"] = json!("x".repeat(MAX_TEXT_BYTES + 1)), ImportFault::Damaged);
    refused("a tool after the end", &|v| first_reply(v)["tools"][0]["at"] = json!(15), ImportFault::Damaged);
    refused("a tool of a missing round", &|v| first_reply(v)["tools"][0]["round"] = json!(7), ImportFault::Damaged);
    refused("a tool without rounds", &|v| { first_reply(v).as_object_mut().unwrap().remove("rounds"); }, ImportFault::Damaged);
    refused("an empty call id", &|v| first_reply(v)["tools"][0]["call_id"] = json!(""), ImportFault::Damaged);
    refused("an address as a server", &|v| first_reply(v)["tools"][0]["server"] = json!("https://x"), ImportFault::Damaged);
    refused("an empty tool name", &|v| first_reply(v)["tools"][0]["tool"] = json!(""), ImportFault::Damaged);
    refused("a function name with a space", &|v| first_reply(v)["tools"][0]["function_name"] = json!("bad name"), ImportFault::Damaged);
    refused("a function name that is too long", &|v| first_reply(v)["tools"][0]["function_name"] = json!("a".repeat(65)), ImportFault::Damaged);
    refused("extra that is not an object", &|v| first_reply(v)["tools"][0]["extra"] = json!("sig"), ImportFault::Damaged);
    refused("extra that is null", &|v| first_reply(v)["tools"][0]["extra"] = Value::Null, ImportFault::Damaged);
    refused("extra that is too large", &|v| first_reply(v)["tools"][0]["extra"] = json!({"blob": "x".repeat(MAX_TEXT_BYTES)}), ImportFault::Damaged);
    refused("a repeated message", &|v| { let qid = first_question(v)["id"].clone(); first_reply(v)["id"] = qid; }, ImportFault::Damaged);

    let mut v2_shape = good.clone();
    v2_shape["tool_settings"] = json!({"search": true, "mcp": [""]});
    assert!(matches!(to.import_json(v2_shape.to_string().as_bytes()), Err(Error::Import(ImportFault::Damaged, _))));

    let mut v: Value = serde_json::from_str(&s.export_json(c).unwrap()).unwrap();
    v["messages"].as_array_mut().unwrap().iter_mut().for_each(|m| {
        m.as_object_mut().unwrap().remove("rounds");
        m.as_object_mut().unwrap().remove("tools");
    });
    v["version"] = json!(1);
    v["rounds"] = json!([]);
    assert!(matches!(to.import_json(v.to_string().as_bytes()), Err(Error::Import(ImportFault::Damaged, _))), "version 1 keeps its old shape");
    assert_eq!(count(&to, "conversations"), 0);
}

#[test]
fn tool_records_follow_a_fork_and_are_removed_with_the_copy_and_its_origin() {
    let s = ChatStore::temporary().unwrap();
    let (c, _, reply) = tooly(&s);
    let f = s.fork(c, reply, "copy").unwrap();
    let f_leaf = f.current_leaf.unwrap();
    assert_eq!(s.tools(f.id).unwrap(), ToolsChoice { search: true, mcp: vec!["m1".into()] });
    let source = s.thread(c, reply).unwrap();
    let copy = s.thread(f.id, f_leaf).unwrap();
    let (f_user, f_reply) = (copy[0].message.id, copy[1].message.id);
    assert_ne!(f_reply, reply);
    assert_eq!(copy[1].message.tools, source[1].message.tools);
    assert_eq!(s.rounds(f.id, f_reply).unwrap(), s.rounds(c, reply).unwrap());
    assert_eq!((count(&s, "tool_calls"), count(&s, "message_rounds"), count(&s, "conversation_tools")), (4, 4, 2));

    // Hiding a message keeps its records for an undo; purging the subtree cascades them away.
    let gone = s.delete_message(f.id, f_reply).unwrap();
    assert_eq!(count(&s, "tool_calls"), 4);
    s.undo_delete_message(gone.deletion).unwrap();
    assert_eq!(s.thread(f.id, f_reply).unwrap()[1].message.tools.len(), 2);
    s.delete_message(f.id, f_reply).unwrap();
    s.purge_deleted(i64::MAX).unwrap();
    assert_eq!((count(&s, "tool_calls"), count(&s, "message_rounds")), (2, 2), "only the source rows remain");
    assert_eq!(count(&s, "conversation_tools"), 2);

    // Purging the source conversation cascades its rows and leaves the fork and its tools selection.
    s.delete_conversation(c).unwrap();
    assert_eq!(count(&s, "tool_calls"), 2, "still hidden, not purged yet");
    s.purge_deleted(i64::MAX).unwrap();
    assert_eq!((count(&s, "tool_calls"), count(&s, "message_rounds"), count(&s, "conversation_tools")), (0, 0, 1));
    assert!(s.get(f.id).is_ok());
    assert_eq!(s.thread(f.id, f_user).unwrap().len(), 1);
    assert_eq!(s.tools(f.id).unwrap(), ToolsChoice { search: true, mcp: vec!["m1".into()] });

    s.delete_conversation(f.id).unwrap();
    s.purge_deleted(i64::MAX).unwrap();
    assert_eq!(count(&s, "conversation_tools"), 0);
}

#[test]
fn a_failed_tool_table_creation_rolls_back_as_a_whole_and_leaves_the_database_whole() {
    let d = tempfile::tempdir().unwrap();
    let s = open(d.path());
    let c = rich(&s);
    let old_export = s.export_json(c).unwrap();
    drop(s);
    {
        let conn = Connection::open(db(d.path())).unwrap();
        conn.execute_batch("DROP TABLE tool_calls; DROP TABLE conversation_tools; DROP TABLE message_rounds;").unwrap();
        conn.pragma_update(None, "user_version", 1).unwrap();
    }
    FAIL_TOOLS_SCHEMA.with(|f| f.set(true));
    assert_eq!(ChatStore::open(d.path()).map(|_| ()), Err(Error::Database(0)));
    let conn = Connection::open(db(d.path())).unwrap();
    let tables: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    for name in ["tool_calls", "conversation_tools", "message_rounds"] {
        assert!(!tables.iter().any(|t| t == name), "{name} from a rolled-back open: {tables:?}");
    }
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
    assert_eq!(version, 1);
    let quick: String = conn.query_row("PRAGMA quick_check(1)", [], |r| r.get(0)).unwrap();
    assert_eq!(quick, "ok");
    drop(conn);
    let (s, report) = reopen(d.path());
    assert_eq!(report, OpenReport::default());
    assert_eq!(s.export_json(c).unwrap(), old_export);
    assert_eq!(count(&s, "tool_calls"), 0);
}

#[test]
fn a_0_2_5_database_gains_the_tool_tables_without_changing_its_data_or_version() {
    let d = tempfile::tempdir().unwrap();
    let s = open(d.path());
    let c = rich(&s);
    let old_export = s.export_json(c).unwrap();
    let old_texts = thread_texts(&s, c);
    let old_file = {
        let thread = s.thread(c, s.get(c).unwrap().current_leaf.unwrap()).unwrap();
        let f = thread[0].message.files[0].clone();
        (f, s.read_file(&thread[0].message.files[0].hash).unwrap())
    };
    drop(s);
    // Turn the file into the shape 0.2.5 made: no additive tables, same version and rows.
    {
        let conn = Connection::open(db(d.path())).unwrap();
        conn.execute_batch("DROP TABLE tool_calls; DROP TABLE conversation_tools; DROP TABLE message_rounds;").unwrap();
        conn.pragma_update(None, "user_version", 1).unwrap();
    }
    let (s, report) = reopen(d.path());
    assert_eq!(report, OpenReport::default());
    assert_eq!(s.export_json(c).unwrap(), old_export, "version 1 export stays byte for byte the old shape and data");
    assert_eq!(thread_texts(&s, c), old_texts);
    assert_eq!(s.read_file(&old_file.0.hash).unwrap(), old_file.1);
    let conn = Connection::open(db(d.path())).unwrap();
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
    assert_eq!(version, 1);
    let quick: String = conn.query_row("PRAGMA quick_check(1)", [], |r| r.get(0)).unwrap();
    assert_eq!(quick, "ok");
    let names: Vec<String> = conn.prepare("SELECT name FROM sqlite_master WHERE type IN ('table', 'index')").unwrap().query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect();
    for want in ["tool_calls", "tool_calls_message", "conversation_tools", "message_rounds"] {
        assert!(names.iter().any(|n| n == want), "{want} missing: {names:?}");
    }
    drop(conn);

    // It can still be read, written and deleted, and repeated opens leave it as it was.
    let t = turn(&s, c, s.get(c).unwrap().current_leaf, send_op("after upgrade"));
    done(&s, t.reply, "new answer");
    let (tool_conv, _, tool_reply) = tooly(&s);
    let listed = s.list(None, 10).unwrap().into_iter().find(|c| c.title == "tools").map(|c| c.id).unwrap();
    assert_eq!(listed, tool_conv);
    let before = (count(&s, "tool_calls"), count(&s, "message_rounds"), count(&s, "conversation_tools"));
    drop(s);
    for _ in 0..3 {
        let (s, report) = reopen(d.path());
        assert_eq!(report, OpenReport::default());
        let version: i64 = s.lock().conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(version, 1);
        let quick: String = s.lock().conn.query_row("PRAGMA quick_check(1)", [], |r| r.get(0)).unwrap();
        assert_eq!(quick, "ok");
        assert_eq!(thread_texts(&s, c).last().unwrap(), "new answer");
        assert_eq!(s.thread(c, s.get(c).unwrap().current_leaf.unwrap()).unwrap().last().unwrap().message.tools.len(), 0);
        assert_eq!(s.thread(tool_conv, tool_reply).unwrap()[1].message.tools.len(), 2);
        assert_eq!(s.rounds(tool_conv, tool_reply).unwrap().len(), 2);
        assert_eq!((count(&s, "tool_calls"), count(&s, "message_rounds"), count(&s, "conversation_tools")), before);
    }
    let s = open(d.path());
    assert!(s.get(c).is_ok());
    s.delete_conversation(c).unwrap();
    s.purge_deleted(i64::MAX).unwrap();
    assert_eq!(s.get(c), Err(Error::NotFound));
}

#[test]
fn tool_choice_is_validated_and_round_progress_is_written_with_the_text() {
    let s = ChatStore::temporary().unwrap();
    let c = chat(&s, "choices");
    for bad in [
        ToolsChoice { search: false, mcp: vec![String::new()] },
        ToolsChoice { search: true, mcp: vec!["x".repeat(501)] },
        ToolsChoice { search: true, mcp: vec!["https://x".into()] },
    ] {
        assert!(matches!(s.set_tools(c, &bad), Err(Error::Invalid(_))), "{bad:?}");
    }
    let before = version(&s, c);
    let after = s.set_tools(c, &ToolsChoice { search: true, mcp: vec!["m1".into()] }).unwrap();
    assert_eq!(after, before + 1);
    assert_eq!(s.tools(c).unwrap(), ToolsChoice { search: true, mcp: vec!["m1".into()] });
    assert_eq!(s.tools(ConversationId(999)).unwrap_err(), Error::NotFound);

    let t = turn(&s, c, None, send_op("q"));
    assert!(matches!(s.add_tool_call(t.reply, &tool_call(0, 0, 0, "call_none", ToolStatus::Done)), Err(Error::Invalid(_))));
    s.begin_round(t.reply, 0, 0).unwrap();
    s.begin_round(t.reply, 1, 3).unwrap();
    assert_eq!(s.append_round(t.reply, 0, "one ", "", "think ", ReasoningField::ReasoningContent, Some(&json!({"k": 1}))), Ok(false));
    flush_due(&s);
    assert_eq!(s.append_round(t.reply, 0, "", "", "", ReasoningField::ReasoningContent, None), Ok(true));
    let rounds = s.rounds(c, t.reply).unwrap();
    assert_eq!(rounds[0].reasoning, "think ");
    assert_eq!(rounds[0].extras, Some(json!({"k": 1})));
    assert_eq!(s.append_round(t.reply, 1, "two", "", "later", ReasoningField::Thinking, Some(&json!({"encrypted_content": "c2"}))), Ok(false));
    s.finish(t.reply, Finish { content: Some("one two".into()), thinking: Some("t".into()), ..Finish::new(Status::Done) }).unwrap();
    let rounds = s.rounds(c, t.reply).unwrap();
    assert_eq!(rounds.len(), 2);
    assert_eq!((rounds[0].round, rounds[0].at, rounds[0].reasoning.as_str(), rounds[0].reasoning_field), (0, 0, "think ", ReasoningField::ReasoningContent));
    assert_eq!((rounds[1].round, rounds[1].at, rounds[1].reasoning.as_str(), rounds[1].reasoning_field), (1, 3, "later", ReasoningField::Thinking));
    assert_eq!(rounds[1].extras, Some(json!({"encrypted_content": "c2"})));
    assert_eq!(thread_texts(&s, c), ["q", "one two"]);
    assert!(matches!(s.begin_round(t.reply, 0, 0), Err(Error::Invalid(_))), "a round is saved once");
}

#[test]
fn pending_rounds_are_exported_and_a_fast_next_round_flushes_the_previous_one() {
    let s = ChatStore::temporary().unwrap();
    let c = chat(&s, "stream tools");
    s.set_tools(c, &ToolsChoice { search: true, mcp: vec![] }).unwrap();
    let t = turn(&s, c, None, send_op("q"));
    s.begin_round(t.reply, 0, 0).unwrap();
    s.add_tool_call(t.reply, &tool_call(0, 0, 0, "call_pending", ToolStatus::Awaiting)).unwrap();
    assert!(!s
        .append_round(t.reply, 0, "part one", "think ", "r1 ", ReasoningField::ReasoningContent, Some(&json!({"encrypted_content": "c1"})))
        .unwrap());
    // No flush has happened yet (much less than one second): the export must contain the buffered text and round fields.
    let json = s.export_json(c).unwrap();
    let v: Value = serde_json::from_str(&json).unwrap();
    assert_eq!(v["version"], json!(2));
    let msg = v["messages"].as_array().unwrap().iter().find(|m| m["role"] == "assistant").unwrap();
    assert_eq!(msg["content"], json!("part one"));
    assert_eq!(msg["thinking"], json!("think "));
    assert_eq!(
        msg["rounds"],
        json!([{"round": 0, "at": 0, "reasoning": "r1 ", "reasoning_field": "reasoning_content", "extras": {"encrypted_content": "c1"}}])
    );
    let to = ChatStore::temporary().unwrap();
    let new = to.import_json(json.as_bytes()).unwrap();
    let leaf = new.current_leaf.unwrap();
    assert_eq!(
        to.rounds(new.id, leaf).unwrap(),
        [MessageRound { round: 0, at: 0, reasoning: "r1 ".into(), reasoning_field: ReasoningField::ReasoningContent, extras: Some(json!({"encrypted_content": "c1"})) }]
    );
    assert_eq!(to.thread(new.id, leaf).unwrap()[1].message.content, "part one");

    // Beginning the next round immediately flushes the previous one instead of rejecting the new round.
    s.begin_round(t.reply, 1, 8).unwrap();
    assert!(!s
        .append_round(t.reply, 1, " part two", "", "r2", ReasoningField::Reasoning, Some(&json!({"encrypted_content": "c2"})))
        .unwrap());
    let flushed: String = s.lock().conn.query_row("SELECT content FROM messages WHERE id = ?1", [t.reply], |r| r.get(0)).unwrap();
    assert_eq!(flushed, "part one", "the old round was flushed before the switch");
    assert_eq!(thread_texts(&s, c), ["q", "part one part two"], "the new round's text still waits in memory");
    let rounds = s.rounds(c, t.reply).unwrap();
    assert_eq!((rounds[0].reasoning.as_str(), rounds[0].extras.clone()), ("r1 ", Some(json!({"encrypted_content": "c1"}))));
    assert_eq!((rounds[1].reasoning.as_str(), rounds[1].extras.clone()), ("", None));
    s.finish(t.reply, Finish { content: Some("part one part two".into()), thinking: Some("think ".into()), ..Finish::new(Status::Done) }).unwrap();
    let rounds = s.rounds(c, t.reply).unwrap();
    assert_eq!((rounds[1].reasoning.as_str(), rounds[1].reasoning_field), ("r2", ReasoningField::Reasoning));
    assert_eq!(rounds[1].extras, Some(json!({"encrypted_content": "c2"})));
    assert_eq!(thread_texts(&s, c), ["q", "part one part two"]);
}

#[test]
fn markdown_with_tools_shows_the_calls_but_not_opaque_fields_or_thinking() {
    let s = ChatStore::temporary().unwrap();
    let (c, _, _) = tooly(&s);
    let labels = MarkdownLabels { user: "You".into(), assistant: "Model".into(), attachments: "Files".into(), tools: "Tool calls".into() };
    let md = s.export_markdown(c, &labels).unwrap();
    assert!(md.contains("### Tool calls"), "{md}");
    assert!(md.contains("#### web_search · done"), "{md}");
    assert!(md.contains("{\"query\":\"rust 😀\"}"), "{md}");
    assert!(md.contains("1. Rust\n   https://rust-lang.org"), "{md}");
    assert!(md.contains("#### read_file · denied"), "{md}");
    assert!(md.contains("not allowed"), "{md}");
    assert!(!md.contains("sig-0") && !md.contains("cipher") && !md.contains("think0"), "no thinking or opaque fields in Markdown");

    // A reply with tool calls but no text still appears, with fences longer than the backticks inside.
    let c2 = chat(&s, "ticks");
    let t = turn(&s, c2, None, send_op("q"));
    s.begin_round(t.reply, 0, 0).unwrap();
    let mut call = tool_call(0, 0, 0, "call_tick", ToolStatus::Done);
    call.arguments = "```json\n{}\n```".into();
    call.result = Some("````\nfour\n````".into());
    s.add_tool_call(t.reply, &call).unwrap();
    s.finish(t.reply, Finish { content: Some(String::new()), ..Finish::new(Status::Done) }).unwrap();
    let md = s.export_markdown(c2, &labels).unwrap();
    assert!(md.contains("#### web_search · done"), "{md}");
    assert!(md.contains("````\n```json\n{}\n```\n````"), "{md}");
    assert!(md.contains("`````\n````\nfour\n````\n`````"), "{md}");
}

// ---------- temporary conversations, threads, the log

#[test]
fn a_temporary_conversation_leaves_nothing_on_the_disk() {
    let d = tempfile::tempdir().unwrap();
    let saved = open(d.path());
    let before = everything(d.path());
    let s = ChatStore::temporary().unwrap();
    let c = rich(&s);
    assert_ne!(saved.get(c), s.get(c), "an id of one store means nothing in the other");
    assert_eq!(saved.get(c), Err(Error::NotFound));
    // sorting, too, stays in memory
    let (file, temp): (String, i64) = {
        let inner = s.lock();
        let file = inner.conn.query_row("SELECT coalesce(file, '') FROM pragma_database_list", [], |r| r.get(0)).unwrap();
        (file, inner.conn.query_row("PRAGMA temp_store", [], |r| r.get(0)).unwrap())
    };
    assert_eq!((file.as_str(), temp), ("", 2));
    assert!(matches!(s.lock().files, crate::files::Files::Memory(_)));
    assert_eq!(everything(d.path()), before);
    let top = s.thread(c, s.get(c).unwrap().current_leaf.unwrap()).unwrap()[0].message.id;
    s.delete_message(c, top).unwrap();
    assert_eq!(s.purge_deleted(i64::MAX).unwrap().files, 1);
}

#[test]
fn readers_and_writers_do_not_get_in_each_others_way() {
    let d = tempfile::tempdir().unwrap();
    let s = open(d.path());
    let path = db(d.path());
    std::thread::scope(|scope| {
        for n in 0..4 {
            let s = &s;
            scope.spawn(move || {
                let c = chat(s, &format!("writer {n}"));
                let mut parent = None;
                for i in 0..25 {
                    let t = turn(s, c, parent, send_op(&format!("{n}-{i}")));
                    s.append(t.reply, "part", "").unwrap();
                    done(s, t.reply, &format!("answer {n}-{i}"));
                    parent = Some(t.reply);
                }
                let thread = s.thread(c, parent.unwrap()).unwrap();
                assert_eq!(thread.len(), 50);
                assert!(thread.iter().all(|m| m.message.content.contains(&format!("{n}-"))));
            });
        }
        // a reader of its own, as another program would be: it sees whole turns only
        scope.spawn(|| {
            let conn = Connection::open(&path).unwrap();
            for _ in 0..200 {
                let odd: i64 = conn.query_row("SELECT count(*) % 2 FROM messages", [], |r| r.get(0)).unwrap();
                assert_eq!(odd, 0, "a question is never there without its reply");
            }
        });
        scope.spawn(|| {
            for _ in 0..50 {
                s.search("answer", None, 10).unwrap();
                s.list(None, 10).unwrap();
            }
        });
    });
    assert_eq!(count(&s, "messages"), 200);
    drop(s);
    assert_eq!(reopen(d.path()).1, OpenReport::default());
}

#[test]
fn the_log_and_the_errors_never_quote_the_user() {
    static LINES: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    struct Keep;
    impl log::Log for Keep {
        fn enabled(&self, _: &log::Metadata) -> bool {
            true
        }
        fn log(&self, r: &log::Record) {
            LINES.lock().unwrap().push(r.args().to_string());
        }
        fn flush(&self) {}
    }
    log::set_logger(&Keep).unwrap();
    log::set_max_level(log::LevelFilter::Trace);
    const WORD: &str = "PRIVATE-WORD";
    let d = tempfile::tempdir().unwrap();
    let s = open(d.path());
    let c = chat(&s, WORD);
    let t = turn(&s, c, None, TurnOp::Send { content: WORD.into(), files: vec![TurnFile::New { name: WORD.into(), mime: "a/b".into(), bytes: WORD.into() }] });
    done(&s, t.reply, WORD);
    let errors = [
        s.begin_turn(TurnRequest { conversation: c, parent: None, expected_version: 0, op: send_op(WORD) }).unwrap_err(),
        s.rename(c, &WORD.repeat(100)).unwrap_err(),
        s.import_json(format!("{{\"title\": \"{WORD}\", \"{WORD}\": 1}}").as_bytes()).unwrap_err(),
        Target::from_json(json!({"kind": WORD, "model": "m"})).unwrap_err(),
    ];
    s.delete_conversation(c).unwrap();
    s.purge_deleted(i64::MAX).unwrap();
    drop(s);
    damage(d.path());
    open(d.path());
    for e in errors {
        assert!(!format!("{e} {e:?}").contains(WORD));
    }
    let lines = LINES.lock().unwrap();
    assert!(lines.iter().any(|l| l.contains("purged 1 conversations")) && lines.iter().any(|l| l.contains("damaged")), "{lines:?}");
    assert!(lines.iter().all(|l| !l.contains(WORD)), "{lines:?}");
}

#[test]
fn imported_messages_stay_marked_across_reopen_new_replies_and_forks() {
    let src = tempfile::tempdir().unwrap();
    let from = open(src.path());
    let (c, _, reply) = tooly(&from);
    let json = from.export_json(c).unwrap();
    drop(from);
    let dst = tempfile::tempdir().unwrap();
    let to = open(dst.path());
    let new = to.import_json(json.as_bytes()).unwrap();
    to.set_target(new.id, Some(target())).unwrap();
    let marked = to.imported_message_ids(new.id).unwrap();
    assert!(!marked.is_empty());
    let leaf = new.current_leaf.unwrap();
    assert!(marked.contains(&leaf) && marked.contains(&reply), "{marked:?}");
    // 导入后新写的回复不属于导入消息
    let t = turn(&to, new.id, Some(leaf), send_op("after import"));
    done(&to, t.reply, "fresh answer");
    assert!(!to.imported_message_ids(new.id).unwrap().contains(&t.reply));
    let before = to.imported_message_ids(new.id).unwrap();
    // 重开应用后仍是这些
    drop(to);
    let (to, _) = reopen(dst.path());
    assert_eq!(to.imported_message_ids(new.id).unwrap(), before);
    // 分叉带上原消息的导入标记
    let fork = to.fork(new.id, t.reply, "fork").unwrap();
    let forked = to.imported_message_ids(fork.id).unwrap();
    assert!(forked.len() >= marked.len(), "{forked:?}");
    assert!(forked.iter().all(|id| *id != t.reply));
}

#[test]
fn export_json_omits_settings_workspace_without_changing_the_stored_setting() {
    let dir = tempfile::tempdir().unwrap();
    let s = open(dir.path());
    let c = s.create(NewConversation {
        title: "pi".into(),
        target: Some(target()),
        settings: json!({ "mode": "pi", "workspace": "C:/Users/someone/private-folder", "params": { "max_tokens": 64 } }),
    })
    .unwrap()
    .id;
    let exported: Value = serde_json::from_str(&s.export_json(c).unwrap()).unwrap();
    assert_eq!(exported["settings"]["mode"], json!("pi"), "mode still travels with the conversation");
    assert_eq!(exported["settings"]["params"]["max_tokens"], json!(64));
    assert!(exported["settings"].get("workspace").is_none(), "exported JSON never carries the local working folder: {exported}");
    assert!(!s.export_json(c).unwrap().contains("private-folder"));
    assert_eq!(s.get(c).unwrap().settings["workspace"], json!("C:/Users/someone/private-folder"), "the stored setting itself is kept");
    let imported = s.import_json(s.export_json(c).unwrap().as_bytes()).unwrap();
    assert_eq!(imported.settings["mode"], json!("pi"));
    assert!(imported.settings.get("workspace").is_none());
}
