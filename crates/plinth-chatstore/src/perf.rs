//! The numbers of the pull request, by hand:
//! `cargo test -p plinth-chatstore --release measure -- --ignored --nocapture`

use crate::*;
use std::time::Instant;

const CONVERSATIONS: usize = 5_000;
const MESSAGES: usize = 100_000;
/// One conversation holds this many of them in one line, to measure a long path.
const LONG: usize = 2_000;

#[test]
#[ignore = "a measurement, not a check"]
fn measure_five_thousand_conversations_with_a_hundred_thousand_messages() {
    let d = tempfile::tempdir().unwrap();
    let s = ChatStore::open(d.path()).unwrap().0;
    // about 300 bytes a question and 900 an answer, Chinese and English mixed; one conversation in a thousand has the rare words
    let filler = "本地模型在这台机器上运行得很好 and the answer keeps going with ordinary words. ";
    let started = Instant::now();
    let mut ids = Vec::new();
    {
        let inner = &mut *s.lock();
        inner
            .write(|tx, _| {
                let mut message = tx.prepare(
                    "INSERT INTO messages (conversation_id, parent_id, role, status, content, model, created_at, updated_at) VALUES (?1, ?2, ?3, 'done', ?4, 'm', 0, 0)",
                )?;
                let short = (MESSAGES - LONG) / (CONVERSATIONS - 1);
                let mut left = MESSAGES;
                for c in 0..CONVERSATIONS {
                    tx.execute("INSERT INTO conversations (title, created_at, updated_at) VALUES (?1, 0, ?2)", rusqlite::params![format!("对话 {c}"), c as i64])?;
                    let id = ConversationId(tx.last_insert_rowid());
                    let n = if c == 0 { LONG } else if c == CONVERSATIONS - 1 { left } else { short };
                    left -= n;
                    let mut parent = None;
                    for i in 0..n {
                        let mut text = filler.repeat(if i % 2 == 0 { 3 } else { 9 });
                        if c % 1000 == 1 && i == 3 {
                            text.push_str("稀有");
                        }
                        message.execute(rusqlite::params![id, parent, if i % 2 == 0 { "user" } else { "assistant" }, text])?;
                        parent = Some(MessageId(tx.last_insert_rowid()));
                    }
                    crate::tree::set_leaf(tx, id, parent)?;
                    ids.push(id);
                }
                Ok(())
            })
            .unwrap();
        inner.conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)").unwrap();
    }
    println!("filled in {:?}", started.elapsed());
    drop(s);
    println!("database: {:.1} MB", std::fs::metadata(d.path().join("chat/chat.db")).unwrap().len() as f64 / 1e6);

    let time = |what: &str, f: &mut dyn FnMut() -> usize| {
        let mut all = Vec::new();
        let mut n = 0;
        for _ in 0..7 {
            let t = Instant::now();
            n = f();
            all.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        let first = all[0];
        all.sort_by(f64::total_cmp);
        println!("{what}: median {:.2} ms, first {first:.2} ms, worst {:.2} ms ({n} rows)", all[3], all[6]);
    };
    time("open the store", &mut || ChatStore::open(d.path()).map(|_| 1).unwrap());
    let s = ChatStore::open(d.path()).unwrap().0;
    time("list, first 50", &mut || s.list(None, 50).unwrap().len());
    let mut after = None;
    for _ in 0..90 {
        after = s.list(after, 50).unwrap().last().map(Cursor::from);
    }
    time("list, page 91", &mut || s.list(after, 50).unwrap().len());
    time("search, two characters everywhere, 50 hits", &mut || s.search("模型", None, 50).unwrap().len());
    time("search, two rare characters", &mut || s.search("稀有", None, 50).unwrap().len());
    time("search, a word that is nowhere", &mut || s.search("不存在的词", None, 50).unwrap().len());
    time("search, an English word that is nowhere", &mut || s.search("nonexistent", None, 50).unwrap().len());
    let leaf = |id| s.get(id).unwrap().current_leaf.unwrap();
    let (long, short) = (ids[0], ids[100]);
    time("path of 2000 messages", &mut || s.path(long, leaf(long)).unwrap().messages.len());
    time("path of 19 messages", &mut || s.path(short, leaf(short)).unwrap().messages.len());
    time("thread of 2000 messages", &mut || s.thread(long, leaf(long)).unwrap().len());
    s.set_target(long, Some(Target { kind: TargetKind::Local, service_id: None, model: "m".into(), instance_alias: None, host: None })).unwrap();
    time("begin_turn under 2000 messages (with its fsync)", &mut || {
        let c = s.get(long).unwrap();
        let op = TurnOp::Send { content: "next".into(), files: vec![] };
        let t = s.begin_turn(TurnRequest { conversation: long, parent: c.current_leaf, expected_version: c.version, op }).unwrap();
        s.finish(t.reply, Finish { content: Some("ok".into()), ..Finish::new(Status::Done) }).unwrap();
        t.request.messages.len()
    });
}

/// Twice the messages must take about twice the time, in one long line and as versions of one message.
#[test]
#[ignore = "a measurement, not a check"]
fn measure_imports_of_very_many_messages() {
    for line in [true, false] {
        for n in [50_000i64, 100_000, 200_000, 400_000] {
            let messages: Vec<_> = (1..=n)
                .map(|i| {
                    let parent = if i == 1 { None } else if line { Some(i - 1) } else { Some(1) };
                    let role = if i % 2 == 1 { "user" } else { "assistant" };
                    serde_json::json!({"id": i, "parent": parent, "selected_child": null, "role": role, "status": "done", "content": "text", "thinking": "",
                        "model": null, "target": null, "usage": null, "finish_reason": null, "created_at": 0, "updated_at": 0, "files": []})
                })
                .collect();
            let json = serde_json::json!({"format": "plinth-chat", "version": 1, "title": "t", "created_at": 0, "updated_at": 0, "current_leaf": n,
                "selected_root": 1, "target": null, "settings": {}, "messages": messages, "summaries": [], "files": {}})
            .to_string();
            let s = ChatStore::temporary().unwrap();
            let t = Instant::now();
            let c = s.import_json(json.as_bytes()).unwrap();
            let import = t.elapsed();
            let t = Instant::now();
            s.export_json(c.id).unwrap();
            println!("{} {n}: import {import:?}, export {:?}", if line { "line" } else { "versions" }, t.elapsed());
        }
    }
}
