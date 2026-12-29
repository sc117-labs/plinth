//! Summarizing the earlier messages of a conversation.

use super::{
    super::compact::{self, scale_of, size, Notes, INSTRUCTION, INSTRUCTION_TOKENS, LONGEST},
    super::own::Own,
    *,
};
use plinth_chatstore::{Message, RequestPath, Role, Summary};

/// A branch with these messages, as (role, text, usage).
fn path(messages: &[(&str, String, Value)]) -> RequestPath {
    let message = |(i, (role, content, usage)): (usize, &(&str, String, Value))| Message {
        id: MessageId(i as i64),
        parent: None,
        selected_child: None,
        role: if *role == "user" { Role::User } else { Role::Assistant },
        status: Status::Done,
        content: content.clone(),
        thinking: String::new(),
        model: None,
        target: None,
        usage: Some(usage.clone()),
        finish_reason: None,
        created_at: i as i64,
        updated_at: 0,
        files: vec![],
        tools: vec![],
    };
    let notes = messages.iter().find(|m| m.0 == "system").map(|m| Summary { covers_to: MessageId(0), content: m.1.clone(), model: None, created_at: 0 });
    RequestPath { summary: notes, covered: vec![], messages: messages.iter().enumerate().filter(|(_, m)| m.0 != "system").map(message).collect() }
}

/// A reply from before the notes was asked for with everything they have replaced.
#[test]
fn a_count_from_before_the_notes_says_nothing() {
    let mut p = path(&[("user", "x".repeat(6000), Value::Null), ("assistant", "ok".into(), json!({ "prompt_tokens": 1008 }))]);
    assert_eq!(scale_of(&p, &Own::default()), 0.5);
    p.summary = Some(Summary { covers_to: MessageId(0), content: "notes".into(), model: None, created_at: 5 });
    assert_eq!(scale_of(&p, &Own::default()), 1.0);
}

/// The engine counts the system prompt with every request. Left out here, a long one with a short question would look like a model that
/// makes three tokens of one, and there would be no room for any notes.
#[test]
fn the_system_prompt_is_part_of_what_the_engine_counted() {
    let own = Own { system_prompt: Some("中".repeat(3000)), ..Default::default() };
    let asked = |q: &str| scale_of(&path(&[("user", q.repeat(300), Value::Null), ("assistant", "ok".into(), json!({ "prompt_tokens": 2310 }))]), &own);
    assert!((0.69..0.71).contains(&asked("中")), "{}", asked("中"));
}

/// The chat page of the gateway and this backend answer the same cases (`tools/test-chat-compact-cases.mjs`).
#[test]
fn the_text_is_cut_as_the_page_has_always_cut_it() {
    let cases: Vec<Value> = serde_json::from_str(include_str!("../../../../tools/chat-compact-cases.json")).unwrap();
    let long = |v: &Value| v[0].as_str().unwrap().repeat(v[1].as_u64().unwrap() as usize);
    let seen = |text: &str| json!({ "bytes": text.len(), "sha256": plinth_core::hash::sha256_bytes(text.as_bytes()) });
    assert!(cases.len() >= 16);
    for case in cases {
        let name = &case["name"];
        let messages: Vec<(&str, String, Value)> =
            case["messages"].as_array().unwrap().iter().map(|m| (m[0].as_str().unwrap(), m[1].as_str().unwrap().repeat(m[2].as_u64().unwrap() as usize), m[3].clone())).collect();
        let scale = scale_of(&path(&messages), &Own::default());
        let messages: Vec<_> = messages.iter().map(|(role, text, _)| (*role, text.as_str())).collect();
        let (earlier, recent) = messages.split_at(messages.len() - 2);
        let recent: Vec<_> = recent.iter().map(|m| m.1).collect();
        let answers = case["answers"].as_array().unwrap();
        let mut requests = Vec::new();
        let mut run = || {
            let mut notes = Notes::new(earlier, &recent, case["limit"].as_u64().unwrap() as u32, case["draft"].as_i64().unwrap(), scale)?;
            loop {
                let texts = notes.next_pass()?;
                for (i, text) in texts.iter().enumerate() {
                    let mut request = seen(text);
                    for (key, n) in [("pass", notes.pass), ("part", i + 1), ("parts", texts.len())] {
                        request[key] = json!(n);
                    }
                    requests.push(request);
                }
                let answer = long(&answers[notes.pass.min(answers.len()) - 1]);
                if let Some(summary) = notes.answered(&vec![answer; texts.len()])? {
                    return Ok::<_, compact::NoSpace>(summary);
                }
            }
        };
        let summary = run().ok().map(|s| seen(&s));
        assert_eq!((json!(requests), json!(summary)), (case["expect"]["requests"].clone(), case["expect"]["summary"].clone()), "{name}");
    }
}

/// An eighth of every context stays free for the notes; up to a context of 2048 that is what it has always been.
#[test]
fn the_notes_get_more_room_in_a_larger_context() {
    assert!(INSTRUCTION.len() as i64 <= 3 * INSTRUCTION_TOKENS);
    for (context, free) in [(512, 64), (1024, 128), (2048, 256), (4096, 512), (8192, 1024), (262_144, 32_768)] {
        let text = "字".repeat(context as usize * 2);
        let mut notes = Notes::new(&[("user", &text)], &["q", "a"], context, 0, 1.0).unwrap();
        let longest = notes.next_pass().unwrap().iter().map(|t| size(t)).max().unwrap();
        assert_eq!(longest / 3 + INSTRUCTION_TOKENS + 128 + free, i64::from(context), "{context}");
    }
}

/// Notes for a service are done after one pass, however long they are, if they are shorter than what they are about.
#[test]
fn notes_for_a_service_only_have_to_be_shorter() {
    let text = "x".repeat(100_000);
    let total = text.len() + "user: \n".len();
    for (length, fits) in [(40_000, true), (total - 1, true), (total, false)] {
        let mut notes = Notes::for_service(&[("user", &text)]);
        notes.next_pass().unwrap();
        assert_eq!(notes.answered(&["n".repeat(length)]).is_ok_and(|n| n.is_some()), fits, "{length}");
    }
    // a few words may become more
    let mut notes = Notes::for_service(&[("user", "hi")]);
    notes.next_pass().unwrap();
    assert!(notes.answered(&["They said hello.".into()]).unwrap().is_some());
}

#[test]
fn a_service_gets_pieces_of_one_size_whatever_the_rest_takes() {
    let text = "字".repeat(40_000);
    let mut notes = Notes::for_service(&[("user", &text)]);
    let texts = notes.next_pass().unwrap();
    assert_eq!(texts.concat(), format!("user: {text}\n"));
    assert!(texts.len() == 4 && texts.iter().all(|t| t.len() <= 32_768));
    assert_eq!(notes.answered(&["a".into(), "b".into()]).unwrap().unwrap(), "a\nb");
}

#[test]
fn thinking_between_tags_is_no_part_of_the_notes() {
    for (text, want) in [
        ("notes", "notes"),
        ("<think>hm</think>notes", "notes"),
        (" \n<think>a <think> b</think>notes", "notes"),
        ("hm</think>notes", "notes"),
        ("<think>never done", ""),
        ("they spoke about <think> and </think> tags", "they spoke about <think> and </think> tags"),
    ] {
        assert_eq!(compact::without_thinking(text), want, "{text}");
    }
}

impl Rig {
    fn local_context(&self, context: u32) {
        self.app.instance.lock().unwrap().ctx = context;
    }

    /// Writes exchanges into the store as they would be after their turns. An answer of `None` failed before it said a word.
    /// Gives the ids of the questions and the answers, and the version.
    pub(super) async fn fill(&self, id: ConversationId, mut parent: Option<MessageId>, list: &[(&str, Option<&str>)]) -> (Vec<(MessageId, MessageId)>, i64) {
        let store = self.store_of(id).await;
        let mut version = store.get(id).unwrap().version;
        let mut ids = Vec::new();
        for (question, answer) in list {
            let op = TurnOp::Send { content: question.to_string(), files: vec![] };
            let t = store.begin_turn(TurnRequest { conversation: id, parent, expected_version: version, op }).unwrap();
            let end = Finish { content: answer.map(Into::into), ..Finish::new(if answer.is_some() { Status::Done } else { Status::Failed }) };
            version = store.finish(t.reply, end).unwrap();
            parent = Some(t.reply);
            ids.push((t.user.unwrap(), t.reply));
        }
        (ids, version)
    }

    async fn store_of(&self, id: ConversationId) -> Arc<ChatStore> {
        self.app.chats.of(id).await.unwrap()
    }

    pub(super) async fn compact(&self, id: ConversationId, leaf: MessageId, version: i64, draft: u32) -> Result<Value, Coded> {
        compact::start(&self.app, self.page.clone(), id, leaf, version, draft).await
    }

    /// The last event of a summary, and the progress before it as (pass, part, parts).
    pub(super) async fn compacted(&mut self, request: &Value) -> (Value, Vec<(i64, i64, i64)>) {
        let mut steps = Vec::new();
        loop {
            let (name, v) = self.event().await;
            assert_ne!(name, "chat://delta", "a summary is no reply");
            if name != "chats://compact" || v["id"] != *request {
                continue;
            }
            if v["done"] == true {
                return (v, steps);
            }
            steps.push((v["pass"].as_i64().unwrap(), v["part"].as_i64().unwrap(), v["parts"].as_i64().unwrap()));
        }
    }

    /// No summary was left, and the conversation can be used again.
    async fn is_unchanged(&self, id: ConversationId, version: i64) {
        let c = cmds::get(&self.app, id).await.unwrap();
        assert_eq!((&c["summary"], &c["compacting"], &c["conversation"]["version"]), (&Value::Null, &Value::Null, &json!(version)));
    }
}

impl Conn {
    pub(super) async fn notes(mut self, text: &str) {
        self.begin().await;
        self.say(json!({ "content": text })).await;
        self.end("stop").await;
    }
}

/// Two exchanges too long for one request to a service, and a last one.
fn two_parts() -> [String; 2] {
    ["first ".repeat(3500), "second ".repeat(3000)]
}

async fn long_conversation(rig: &Rig) -> (ConversationId, Vec<(MessageId, MessageId)>, i64) {
    let (id, _) = rig.create(pick(None)).await;
    let [a, b] = two_parts();
    let (ids, version) = rig.fill(id, None, &[(&a, Some("one")), (&b, Some("two")), ("last?", Some("last."))]).await;
    (id, ids, version)
}

#[tokio::test]
async fn the_notes_take_the_place_of_the_old_messages_in_the_next_request() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.run_local(&server, "llama_cpp");
    rig.local_context(4096);
    // the longest answer is for messages; notes are never cut off by it
    rig.app.settings.lock().unwrap().chat.max_tokens = Some(77);
    let (id, _) = rig.create(Some(Pick::Local {})).await;
    let (ids, version) = rig.fill(id, None, &[("q1", Some("a1")), ("q2", Some("a2")), ("q3", Some("a3"))]).await;
    let t = rig.compact(id, ids[2].1, version, 20).await.unwrap();
    let conn = server.next_local().await;
    assert_eq!(conn.contents(), pairs([("system", INSTRUCTION), ("user", "user: q1\nassistant: a1\nuser: q2\nassistant: a2\n")]));
    assert_eq!((&conn.body["model"], conn.body.get("max_tokens"), &conn.body["chat_template_kwargs"]["enable_thinking"]), (&json!("m"), None, &json!(false)));
    let mut conn = conn;
    conn.begin().await;
    conn.say(json!({ "reasoning_content": "a secret thought" })).await;
    conn.say(json!({ "content": " they spoke" })).await;
    conn.say(json!({ "content": " of q \n" })).await;
    conn.end("stop").await;
    let (done, steps) = rig.compacted(&t["request"]).await;
    assert_eq!((steps, &done["version"], &done["sent"], &done["error"]), (vec![(1, 1, 1)], &json!(version + 1), &json!(true), &Value::Null));
    let c = cmds::get(&rig.app, id).await.unwrap();
    assert_eq!((&c["summary"]["content"], &c["summary"]["covers_to"]), (&json!("they spoke of q"), &json!(ids[1].1)));
    assert_eq!(c["messages"].as_array().unwrap().len(), 6, "the old messages stay on the page");

    let t = rig.send(id, Some(ids[2].1 .0), version + 1, "q4").await;
    let conn = server.next_local().await;
    assert_eq!(conn.contents(), pairs([("system", "they spoke of q"), ("user", "q3"), ("assistant", "a3"), ("user", "q4")]));
    assert_eq!(conn.body["max_tokens"], 77);
    conn.notes("a4").await;
    let version = rig.done(&t["request"]).await["version"].as_i64().unwrap();
    // the next summary begins with the notes of the first
    let leaf = MessageId(t["reply"].as_i64().unwrap());
    let t = rig.compact(id, leaf, version, 0).await.unwrap();
    let conn = server.next_local().await;
    assert_eq!(conn.contents()[1].1, "system: they spoke of q\nuser: q3\nassistant: a3\n");
    conn.notes("shorter").await;
    let (done, _) = rig.compacted(&t["request"]).await;
    let c = cmds::get(&rig.app, id).await.unwrap();
    assert_eq!((&c["summary"]["content"], &c["summary"]["covers_to"]), (&json!("shorter"), &json!(ids[2].1)));
    // with nothing new before the last question there is nothing left to do
    assert_eq!(code(rig.compact(id, leaf, done["version"].as_i64().unwrap(), 0).await), Code::ChatCompactUnready);
    let log = rig.log.lock().unwrap().join("\n");
    assert!(log.is_empty(), "{log}");
}

/// More than 200,000 tokens in a context of 256K, and notes of more than 20,000: they are saved as they are and go out with the next message.
#[tokio::test]
async fn long_notes_of_a_long_conversation_are_kept_whole() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.run_local(&server, "llama_cpp");
    rig.local_context(262_144);
    let (id, _) = rig.create(Some(Pick::Local {})).await;
    let (question, answer) = ("ask ".repeat(1000), "words ".repeat(2700));
    let mut list = vec![(question.as_str(), Some(answer.as_str())); 40];
    list.push(("last?", Some("last.")));
    let (ids, version) = rig.fill(id, None, &list).await;
    let leaf = ids[40].1;
    // an answer that ended with the context is not whole
    let t = rig.compact(id, leaf, version, 0).await.unwrap();
    let mut conn = server.next_local().await;
    conn.begin().await;
    conn.say(json!({ "content": "half" })).await;
    conn.end("length").await;
    assert_eq!(rig.compacted(&t["request"]).await.0["error"]["code"], "chat_compact_cut");
    rig.is_unchanged(id, version).await;

    let t = rig.compact(id, leaf, version, 0).await.unwrap();
    let notes = ["note ".repeat(20_000), "b ".repeat(500)];
    assert!(notes[0].len() > LONGEST);
    let mut text = String::new();
    for n in &notes {
        let conn = server.next_local().await;
        assert_eq!(conn.body.get("max_tokens"), None);
        text += &conn.contents().pop().unwrap().1;
        conn.notes(n).await;
    }
    assert_eq!(text, format!("user: {question}\nassistant: {answer}\n").repeat(40), "all of it was read");
    let (done, steps) = rig.compacted(&t["request"]).await;
    assert_eq!((steps.len(), &done["error"]), (2, &Value::Null));
    let summary = notes.map(|n| n.trim().to_string()).join("\n");
    assert_eq!(cmds::get(&rig.app, id).await.unwrap()["summary"]["content"], summary);
    let t = rig.send(id, Some(leaf.0), done["version"].as_i64().unwrap(), "next").await;
    let conn = server.next_local().await;
    assert_eq!(conn.contents(), pairs([("system", &summary), ("user", "last?"), ("assistant", "last."), ("user", "next")]));
    conn.notes("fine").await;
    assert_eq!(rig.done(&t["request"]).await["status"], "done");
}

/// A long conversation that goes on with a model of a small context: many texts and several passes, but it can be done.
#[tokio::test]
async fn a_megabyte_is_summarized_in_a_small_context() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.run_local(&server, "llama_cpp");
    rig.local_context(8192);
    let (id, _) = rig.create(Some(Pick::Local {})).await;
    let long = "words ".repeat(1700);
    let mut list = vec![(long.as_str(), Some(long.as_str())); 50];
    list.push(("last?", Some("last.")));
    let (ids, version) = rig.fill(id, None, &list).await;
    let t = rig.compact(id, ids[50].1, version, 0).await.unwrap();
    let mut requests = 0;
    let (done, steps) = {
        let answers = async {
            loop {
                let conn = server.next_local().await;
                requests += 1;
                let text = conn.contents().pop().unwrap().1;
                conn.notes(&text[..text.len() / 8]).await;
            }
        };
        tokio::select! {
            over = rig.compacted(&t["request"]) => over,
            _ = answers => unreachable!(),
        }
    };
    assert_eq!((&done["version"], &done["error"]), (&json!(version + 1), &Value::Null));
    assert!(steps[0].2 > 48 && steps.len() == requests && steps.last().unwrap().0 == 2, "{:?}", steps.last());
}

#[tokio::test]
async fn long_notes_of_a_service_are_kept_whole() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    let (id, ids, version) = long_conversation(&rig).await;
    for (each, saved) in [(22_000, false), (19_000, true)] {
        let t = rig.compact(id, ids[2].1, version, 0).await.unwrap();
        for _ in 0..2 {
            server.next().await.notes(&"n".repeat(each)).await;
        }
        let (done, steps) = rig.compacted(&t["request"]).await;
        assert_eq!(steps, [(1, 1, 2), (1, 2, 2)], "one pass");
        if saved {
            assert_eq!(cmds::get(&rig.app, id).await.unwrap()["summary"]["content"].as_str().unwrap().len(), 38_001);
        } else {
            assert_eq!(done["error"]["code"], "chat_compact_space");
            rig.is_unchanged(id, version).await;
        }
    }
    server.nobody_comes().await;
}

#[tokio::test]
async fn notes_are_complete_without_the_rest_of_the_stream() {
    let (mut rig, server) = (rig_with(|app| app.chats.tail = Duration::from_millis(50)), Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    let (id, _) = rig.create(pick(None)).await;
    let (ids, version) = rig.fill(id, None, &[("q1", Some("a1")), ("q2", Some("a2"))]).await;
    let t = rig.compact(id, ids[1].1, version, 0).await.unwrap();
    let mut conn = server.next().await;
    conn.begin().await;
    conn.finish("they spoke").await;
    let (done, _) = rig.compacted(&t["request"]).await;
    assert_eq!((&done["version"], &done["error"]), (&json!(version + 1), &Value::Null));
    assert_eq!(cmds::get(&rig.app, id).await.unwrap()["summary"]["content"], "they spoke");
    conn.closed().await;
}

/// Neither an error that is there already when the limit has passed, nor the endless rest.
#[tokio::test]
async fn a_service_that_never_falls_silent_does_not_keep_complete_notes_open() {
    let (mut rig, server) = (rig_with(|app| app.chats.tail = Duration::ZERO), Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    let (id, _) = rig.create(pick(None)).await;
    let (ids, version) = rig.fill(id, None, &[("q1", Some("a1")), ("q2", Some("a2"))]).await;
    let t = rig.compact(id, ids[1].1, version, 0).await.unwrap();
    let mut conn = server.next().await;
    conn.begin_pieces().await;
    let said = json!({ "choices": [{ "delta": { "content": "they spoke" }, "finish_reason": "stop" }] });
    let error = json!({ "error": { "message": "too late" } });
    conn.raw(&(piece(&format!("data: {said}\n\n")) + &piece(&format!("data: {error}\n\n")))).await;
    let (_, (done, _)) = tokio::join!(conn.never_silent(), rig.compacted(&t["request"]));
    assert_eq!((&done["version"], &done["error"]), (&json!(version + 1), &Value::Null));
    assert_eq!(cmds::get(&rig.app, id).await.unwrap()["summary"]["content"], "they spoke");
}

#[tokio::test]
async fn notes_that_are_too_long_together_are_summarized_again() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.run_local(&server, "llama_cpp");
    rig.local_context(1536);
    let (id, _) = rig.create(Some(Pick::Local {})).await;
    let long = "words ".repeat(510);
    let (ids, version) = rig.fill(id, None, &[(&long, Some("a1")), (&long, Some("a2")), ("q3", Some("a3"))]).await;
    // a draft that leaves only a little room
    let t = rig.compact(id, ids[2].1, version, 900).await.unwrap();
    for (sent, answer) in [(format!("user: {long}\nassistant: a1\n"), "a".repeat(400)), (format!("user: {long}\nassistant: a2\n"), "b".repeat(400))] {
        let conn = server.next_local().await;
        assert_eq!(conn.contents().pop().unwrap().1, sent);
        conn.notes(&answer).await;
    }
    let conn = server.next_local().await;
    assert_eq!(conn.contents()[1].1, format!("{}\n{}\n", "a".repeat(400), "b".repeat(400)));
    conn.notes("both").await;
    let (done, steps) = rig.compacted(&t["request"]).await;
    assert_eq!((steps, &done["version"]), (vec![(1, 1, 2), (1, 2, 2), (2, 1, 1)], &json!(version + 1)));
    assert_eq!(cmds::get(&rig.app, id).await.unwrap()["summary"]["content"], "both");
}

#[tokio::test]
async fn notes_that_do_not_get_shorter_are_given_up() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.run_local(&server, "llama_cpp");
    rig.local_context(1536);
    let (id, _) = rig.create(Some(Pick::Local {})).await;
    let (ids, version) = rig.fill(id, None, &[("q1", Some("a1")), ("q2", Some("a2")), ("q3", Some("a3"))]).await;
    let t = rig.compact(id, ids[2].1, version, 1000).await.unwrap();
    server.next_local().await.notes(&"never ending ".repeat(100)).await;
    assert_eq!(rig.compacted(&t["request"]).await.0["error"]["code"], "chat_compact_space");
    // a draft that leaves no room is refused before anything is sent
    assert_eq!(code(rig.compact(id, ids[2].1, version, 1400).await), Code::ChatCompactSpace);
    rig.local_context(0);
    assert_eq!(code(rig.compact(id, ids[2].1, version, 0).await), Code::ChatCompactContext);
    server.nobody_comes().await;
    rig.is_unchanged(id, version).await;
}

#[tokio::test]
async fn a_service_is_asked_without_limits_nobody_knows() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    rig.app.settings.lock().unwrap().chat.max_tokens = Some(77);
    let (id, _) = rig.create(pick(None)).await;
    let [a, b] = two_parts();
    // the last exchange and the draft alone are longer than what a service is given at a time
    let huge = "x".repeat(60_000);
    let (ids, version) = rig.fill(id, None, &[(&a, Some("one")), (&b, Some("two")), (&huge, Some("last."))]).await;
    let t = rig.compact(id, ids[2].1, version, 60_000).await.unwrap();
    for (text, answer) in [(format!("user: {a}\nassistant: one\n"), "n1"), (format!("user: {b}\nassistant: two\n"), "n2")] {
        let conn = server.next().await;
        assert!(conn.head.contains(KEY));
        assert_eq!(conn.body, json!({ "model": "model-a", "stream": true, "stream_options": { "include_usage": true }, "messages": [{ "role": "system", "content": INSTRUCTION }, { "role": "user", "content": text }] }));
        conn.notes(answer).await;
    }
    let (done, steps) = rig.compacted(&t["request"]).await;
    assert_eq!((steps, &done["version"]), (vec![(1, 1, 2), (1, 2, 2)], &json!(version + 1)));
    assert_eq!(cmds::get(&rig.app, id).await.unwrap()["summary"]["content"], "n1\nn2");
}

#[tokio::test]
async fn a_summary_stops_at_once_in_every_phase_and_leaves_nothing() {
    let (mut rig, server) = (rig(), Server::new().await);
    for phase in ["proof", "connect", "headers", "read", "second part", "saving"] {
        let (id, ids, version) = if phase == "proof" {
            rig.run_local(&server, "llama_cpp");
            rig.local_context(4096);
            let (id, _) = rig.create(Some(Pick::Local {})).await;
            let (ids, version) = rig.fill(id, None, &[("q1", Some("a1")), ("q2", Some("a2"))]).await;
            (id, ids, version)
        } else {
            rig.use_service(format!("{}://{}", if phase == "connect" { "https" } else { "http" }, server.addr));
            long_conversation(&rig).await
        };
        let gate = (phase == "saving").then(|| rig.app.test_gate("chats.before_summary"));
        let t = rig.compact(id, ids.last().unwrap().1, version, 0).await.unwrap();
        let mut conn = None;
        match phase {
            "connect" => conn = Some(Conn { tcp: server.accept().await, head: String::new(), body: Value::Null }),
            "proof" | "headers" => conn = Some(server.next().await),
            "read" => {
                let mut c = server.next().await;
                c.begin().await;
                c.say(json!({ "content": "half" })).await;
                conn = Some(c);
            }
            "second part" => {
                server.next().await.notes("n1").await;
                conn = Some(server.next().await);
            }
            _ => {
                server.next().await.notes("n1").await;
                server.next().await.notes("n2").await;
                timeout(SOON, gate.as_ref().unwrap().reached()).await.unwrap();
            }
        }
        // the page that was loaded again finds the request, and the one command stops it
        assert_eq!(cmds::get(&rig.app, id).await.unwrap()["compacting"], t["request"]);
        assert!(rig.app.chats.stop(t["request"].as_str().unwrap()));
        if let Some(gate) = gate {
            gate.open();
        }
        let (done, _) = rig.compacted(&t["request"]).await;
        assert_eq!((&done["cancelled"], &done["error"], &done["version"], &done["sent"]), (&json!(true), &Value::Null, &Value::Null, &json!(phase != "proof")), "{phase}");
        if let Some(conn) = conn {
            conn.closed().await;
        }
        rig.is_unchanged(id, version).await;
    }
    server.nobody_comes().await;
}

#[tokio::test]
async fn an_answer_that_is_no_summary_leaves_nothing_and_says_why() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    let (id, ids, version) = long_conversation(&rig).await;
    let data = |v: Value| format!("data: {v}\n\n");
    let delta = |d: Value, end: Value| data(json!({ "choices": [{ "delta": d, "finish_reason": end }] }));
    let echo = "first first";
    let cases = [
        // all of the output went into the thinking
        (delta(json!({ "reasoning_content": "hm" }), Value::Null) + &delta(json!({}), json!("length")), "chat_compact_thinking"),
        (delta(json!({ "content": "<think>hm" }), json!("stop")), "chat_compact_thinking"),
        (delta(json!({ "content": "half a" }), json!("length")), "chat_compact_cut"),
        (delta(json!({ "content": " \n" }), json!("stop")), "chat_compact_empty"),
        (delta(json!({ "content": "x".repeat(LONGEST + 1) }), Value::Null), "chat_compact_long"),
        (delta(json!({ "content": "half" }), Value::Null), "chat_service_cut"),
        (data(json!({ "error": { "message": format!("{KEY} {echo}") } })), "chat_service_refused"),
        ("<html>".into(), "chat_service_answer"),
        (delta(json!({ "content": "half" }), Value::Null) + &"x".repeat(9 << 20), "chat_service_answer"),
    ];
    for (body, want) in cases {
        let t = rig.compact(id, ids[2].1, version, 0).await.unwrap();
        // the first part goes well
        server.next().await.notes("n1").await;
        server.next().await.answer("200 OK", &body).await;
        let (done, steps) = rig.compacted(&t["request"]).await;
        assert_eq!((&done["error"]["code"], &done["cancelled"], steps.len()), (&json!(want), &Value::Null, 2));
        assert!(!done.to_string().contains(KEY));
        rig.is_unchanged(id, version).await;
    }
    let t = rig.compact(id, ids[2].1, version, 0).await.unwrap();
    server.next().await.answer("429 Slow", echo).await;
    assert_eq!(rig.compacted(&t["request"]).await.0["error"]["code"], "chat_service_limit");
    server.nobody_comes().await;
    // an engine of this PC that repeats the conversation in its error
    rig.run_local(&server, "llama_cpp");
    rig.local_context(65_536);
    let version = cmds::set_target(&rig.app, id, Pick::Local {}).await.unwrap()["version"].as_i64().unwrap();
    for (status, body, want) in [("500 Oops", echo.to_string(), "chat_engine_refused"), ("200 OK", data(json!({ "error": { "message": echo } })), "chat_engine_refused")] {
        let t = rig.compact(id, ids[2].1, version, 0).await.unwrap();
        server.next_local().await.answer(status, &body).await;
        assert_eq!(rig.compacted(&t["request"]).await.0["error"]["code"], want);
    }
    let log = rig.log.lock().unwrap().join("\n");
    assert!(log.contains("chat_compact_thinking") && !log.contains(echo) && !log.contains(KEY) && !log.contains("half") && !log.contains("n1"), "{log}");
}

/// The notes stay true under another title or while the user looks at another version, and they are only used where they belong.
#[tokio::test]
async fn a_new_title_a_pin_or_another_branch_does_not_matter() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    let (id, ids, _) = long_conversation(&rig).await;
    let (other, version) = rig.fill(id, Some(ids[0].1), &[("another way", Some("indeed"))]).await;
    let t = rig.compact(id, ids[2].1, version, 0).await.unwrap();
    let conn = server.next().await;
    let store = rig.store().await;
    store.rename(id, "new title").unwrap();
    store.set_pinned(id, true).unwrap();
    store.select_branch(id, other[0].0).unwrap();
    conn.notes("n1").await;
    server.next().await.notes("n2").await;
    let (done, _) = rig.compacted(&t["request"]).await;
    let version = done["version"].as_i64().expect("it is saved");
    assert!(cmds::get(&rig.app, id).await.unwrap()["summary"].is_null(), "the other branch does not use it");
    let t = rig.send(id, Some(ids[2].1 .0), version, "on").await;
    let conn = server.next().await;
    assert_eq!(conn.contents(), pairs([("system", "n1\nn2"), ("user", "last?"), ("assistant", "last."), ("user", "on")]));
    conn.notes("ok").await;
    rig.done(&t["request"]).await;
}

#[tokio::test]
async fn a_deleted_message_or_another_target_ends_it_without_another_request() {
    let (mut rig, server) = (rig(), Server::new().await);
    for change in ["message", "conversation", "target", "address", "key"] {
        rig.use_service(format!("http://{}", server.addr));
        let (id, ids, _) = long_conversation(&rig).await;
        let version = rig.store().await.get(id).unwrap().version;
        let t = rig.compact(id, ids[2].1, version, 0).await.unwrap();
        let conn = server.next().await;
        let mut undo = None;
        match change {
            "message" => undo = Some(cmds::delete_message(&rig.app, id, ids[1].0).await.unwrap()),
            "conversation" => drop(cmds::delete(&rig.app, id).await.unwrap()),
            "target" => drop(cmds::set_target(&rig.app, id, pick(Some("another")).unwrap()).await.unwrap()),
            // saving the service again gives it a new reference
            _ => {
                let same = service(format!("http://{}", server.addr));
                let new = if change == "key" { Service { api_key: "sk-another".into(), ..same } } else { Service { base_url: format!("{}/team-b", same.base_url), ..same } };
                *rig.app.chats.service.lock().unwrap() = Some(Service { key_ref: "ref-2".into(), ..new });
            }
        }
        let saved_again = ["address", "key"].contains(&change);
        if saved_again {
            // what the conversation keeps is the same, so the request that is out may end
            conn.notes("n1").await;
        } else {
            // nobody needs the answer any more
            conn.closed().await;
        }
        let (done, _) = rig.compacted(&t["request"]).await;
        let want = if saved_again { "chat_service_changed" } else { "chat_compact_changed" };
        assert_eq!((&done["error"]["code"], &done["cancelled"], &done["version"]), (&json!(want), &Value::Null, &Value::Null), "{change}");
        server.nobody_comes().await;
        let store = rig.store().await;
        if let Some(gone) = undo {
            store.undo_delete_message(serde_json::from_value(gone["deletion"].clone()).unwrap()).unwrap();
        }
        if change == "conversation" {
            store.undo_delete_conversation(id).unwrap();
        }
        assert!(store.path(id, ids[2].1).unwrap().summary.is_none(), "{change}");
    }
}

/// `sent` speaks for all of the requests, not only for the last one.
#[tokio::test]
async fn a_part_that_finds_no_connection_does_not_take_back_the_one_before() {
    let (mut rig, proxy) = (rig(), Server::new().await);
    let (_taken, dead) = Server::dead();
    let set = |rig: &Rig, addr: &str| rig.app.settings.lock().unwrap().proxy = Some(format!("http://{addr}"));
    // only the proxy answers for this name, so the next request can be made to find nobody
    rig.use_service("http://service.invalid".into());
    for first_goes in [false, true] {
        let (id, ids, version) = long_conversation(&rig).await;
        set(&rig, if first_goes { &proxy.addr } else { &dead });
        let t = rig.compact(id, ids[2].1, version, 0).await.unwrap();
        if first_goes {
            let conn = proxy.next().await;
            set(&rig, &dead);
            conn.notes("n1").await;
        }
        let (done, steps) = rig.compacted(&t["request"]).await;
        assert_eq!((&done["error"]["code"], &done["sent"], steps.len()), (&json!("chat_service_unreachable"), &json!(first_goes), 1 + usize::from(first_goes)));
        proxy.nobody_comes().await;
        rig.is_unchanged(id, version).await;
    }
}

/// The last request may end after the service was saved again, but no other may begin.
#[tokio::test]
async fn a_service_saved_again_lets_the_last_answer_in_and_no_further_request_out() {
    let (mut rig, server) = (rig(), Server::new().await);
    let again = |rig: &Rig| *rig.app.chats.service.lock().unwrap() = Some(Service { key_ref: "ref-2".into(), model: "model-b".into(), ..service(format!("http://{}", server.addr)) });
    rig.use_service(format!("http://{}", server.addr));
    let (id, _) = rig.create(pick(None)).await;
    let (ids, version) = rig.fill(id, None, &[("q1", Some("a1")), ("q2", Some("a2"))]).await;
    let t = rig.compact(id, ids[1].1, version, 0).await.unwrap();
    let conn = server.next().await;
    again(&rig);
    conn.notes("the notes").await;
    let (done, _) = rig.compacted(&t["request"]).await;
    assert_eq!(done["version"], version + 1);
    let summary = &cmds::get(&rig.app, id).await.unwrap()["summary"];
    assert_eq!((&summary["content"], &summary["model"]), (&json!("the notes"), &json!("model-a")));
    server.nobody_comes().await;

    // the second part needs another request
    rig.use_service(format!("http://{}", server.addr));
    let (id, ids, version) = long_conversation(&rig).await;
    let t = rig.compact(id, ids[2].1, version, 0).await.unwrap();
    let conn = server.next().await;
    again(&rig);
    conn.notes("n1").await;
    let (done, steps) = rig.compacted(&t["request"]).await;
    assert_eq!((&done["error"]["code"], &done["sent"], steps), (&json!("chat_service_changed"), &json!(true), vec![(1, 1, 2)]));
    server.nobody_comes().await;
    rig.is_unchanged(id, version).await;
}

/// It reached its end as far as it could. It stays word for word, so it can still be continued.
#[tokio::test]
async fn an_answer_cut_off_for_its_length_counts_as_whole() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.run_local(&server, "llama_cpp");
    rig.local_context(4096);
    let (id, _) = rig.create(Some(Pick::Local {})).await;
    let (ids, version) = rig.fill(id, None, &[("q1", Some("a1"))]).await;
    let store = rig.store().await;
    let op = TurnOp::Send { content: "tell me".into(), files: vec![] };
    let t = store.begin_turn(TurnRequest { conversation: id, parent: Some(ids[0].1), expected_version: version, op }).unwrap();
    let version = store.finish(t.reply, Finish { content: Some("It is a long st".into()), finish_reason: Some("length".into()), ..Finish::new(Status::Done) }).unwrap();
    let request = rig.compact(id, t.reply, version, 0).await.unwrap();
    server.next_local().await.notes("the notes").await;
    let version = rig.compacted(&request["request"]).await.0["version"].as_i64().unwrap();
    rig.start(id, Some(t.reply.0), version, Op::Continue { content: "go on".into() }).await.unwrap();
    assert_eq!(server.next_local().await.contents(), pairs([("system", "the notes"), ("user", "tell me"), ("assistant", "It is a long st")]));
}

/// Between the last answer and the save only what the notes stand for still matters.
#[tokio::test]
async fn after_the_last_answer_only_a_deletion_counts() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    for deleted in [false, true] {
        let (id, ids, version) = long_conversation(&rig).await;
        let gate = rig.app.test_gate("chats.before_summary");
        let t = rig.compact(id, ids[2].1, version, 0).await.unwrap();
        server.next().await.notes("n1").await;
        server.next().await.notes("n2").await;
        timeout(SOON, gate.reached()).await.unwrap();
        cmds::set_target(&rig.app, id, pick(Some("another")).unwrap()).await.unwrap();
        let gone = if deleted { Some(cmds::delete_message(&rig.app, id, ids[1].1).await.unwrap()) } else { None };
        gate.open();
        let (done, _) = rig.compacted(&t["request"]).await;
        let store = rig.store().await;
        if let Some(gone) = gone {
            assert_eq!(done["error"]["code"], "chat_compact_changed");
            store.undo_delete_message(serde_json::from_value(gone["deletion"].clone()).unwrap()).unwrap();
        } else {
            assert!(done["version"].is_i64());
        }
        assert_eq!(store.path(id, ids[2].1).unwrap().summary.is_some(), !deleted);
    }
}

#[tokio::test]
async fn a_conversation_writes_a_reply_or_is_summarized_but_not_both() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    let (id, ids, version) = long_conversation(&rig).await;
    let leaf = ids[2].1;
    assert_eq!(code(rig.compact(id, leaf, version - 1, 0).await), Code::ChatChanged);
    let summary = rig.compact(id, leaf, version, 0).await.unwrap();
    let conn = server.next().await;
    assert_eq!(code(rig.start(id, Some(leaf.0), version, say("q")).await), Code::ChatCompacting);
    assert_eq!(code(rig.compact(id, leaf, version, 0).await), Code::ChatCompacting);
    // another conversation is free
    let (other, v) = rig.create(pick(None)).await;
    let t = rig.send(other, None, v, "q").await;
    server.next().await.notes("a").await;
    loop {
        let (name, e) = rig.event().await;
        if name == "chat://delta" && e["id"] == t["request"] && e["done"] == true {
            break;
        }
    }
    rig.app.chats.stop(summary["request"].as_str().unwrap());
    rig.compacted(&summary["request"]).await;
    drop(conn);

    let t = rig.send(id, Some(leaf.0), version, "q").await;
    let conn = server.next().await;
    assert_eq!(code(rig.compact(id, leaf, t["version"].as_i64().unwrap(), 0).await), Code::ChatBusy);
    conn.notes("a").await;
    rig.done(&t["request"]).await;
}

/// A saved conversation keeps its broken replies for good, so they must not keep it from being summarized.
#[tokio::test]
async fn broken_replies_take_part_with_what_they_said() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    let (id, _) = rig.create(pick(None)).await;
    let store = rig.store().await;
    let (ids, mut version) = rig.fill(id, None, &[("failed", None), ("asked again", Some("yes"))]).await;
    let mut parent = ids[1].1;
    let mut turn = |op: TurnOp, status: Status, said: &str| {
        let t = store.begin_turn(TurnRequest { conversation: id, parent: Some(parent), expected_version: version, op }).unwrap();
        version = store.finish(t.reply, Finish { content: Some(said.into()), thinking: Some("thought".into()), ..Finish::new(status) }).unwrap();
        parent = t.reply;
        (parent, version)
    };
    let ask = |s: &str| TurnOp::Send { content: s.into(), files: vec![] };
    let (stopped, v) = turn(ask("stop me"), Status::Stopped, "half a");
    // the last question has no whole answer yet
    assert_eq!(code(rig.compact(id, stopped, v, 0).await), Code::ChatCompactUnready);
    turn(ask("refused"), Status::Refused, "");
    turn(ask("tell me"), Status::Interrupted, "It is ");
    // continued to its end, it is whole
    let (leaf, v) = turn(TurnOp::Continue, Status::Done, "blue.");
    assert_eq!(code(rig.compact(id, stopped, v, 0).await), Code::ChatCompactUnready, "the page names the last message");
    let t = rig.compact(id, leaf, v, 0).await.unwrap();
    let conn = server.next().await;
    assert_eq!(conn.contents()[1].1, "user: failed\nuser: asked again\nassistant: yes\nuser: stop me\nassistant: half a\n");
    conn.notes("notes").await;
    let version = rig.compacted(&t["request"]).await.0["version"].as_i64().unwrap();
    let t = rig.send(id, Some(leaf.0), version, "sure?").await;
    let conn = server.next().await;
    assert_eq!(conn.contents(), pairs([("system", "notes"), ("user", "tell me"), ("assistant", "It is blue."), ("user", "sure?")]));
    conn.notes("yes").await;
    rig.done(&t["request"]).await;

    let (id, _) = rig.create(pick(None)).await;
    let (ids, version) = rig.fill(id, None, &[("only", Some("one"))]).await;
    assert_eq!(code(rig.compact(id, ids[0].1, version, 0).await), Code::ChatCompactUnready);
    assert_eq!(code(rig.compact(id, ids[0].0, version, 0).await), Code::ChatCompactUnready);
    server.nobody_comes().await;
}

/// A text file is summarized with its message, a picture cannot be.
#[tokio::test]
async fn text_files_are_summarized_and_pictures_are_not() {
    let (rig, server) = (rig(), Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    let store = rig.store().await;
    let file = |name: &str, mime: &str| TurnFile::New { name: name.into(), mime: mime.into(), bytes: name.into() };
    for picture in [false, true] {
        let (id, version) = rig.create(pick(None)).await;
        let mut files = vec![file("a.txt", "text/plain"), file("b.txt", "text/plain; plinth=kept")];
        files.extend(picture.then(|| file("p.png", "image/png")));
        let t = store.begin_turn(TurnRequest { conversation: id, parent: None, expected_version: version, op: TurnOp::Send { content: "look".into(), files } }).unwrap();
        store.finish(t.reply, Finish { content: Some("seen".into()), ..Finish::new(Status::Done) }).unwrap();
        let (ids, version) = rig.fill(id, Some(t.reply), &[("q2", Some("a2")), ("q3", Some("a3"))]).await;
        if picture {
            assert_eq!(code(rig.compact(id, ids[1].1, version, 0).await), Code::ChatCompactFiles);
            server.nobody_comes().await;
            // once notes stand for it, it is no hindrance
            let version = store.add_summary(id, t.reply, "a file", None).unwrap();
            rig.compact(id, ids[1].1, version, 0).await.unwrap();
            assert_eq!(server.next().await.contents()[1].1, "system: a file\nuser: q2\nassistant: a2\n");
        } else {
            rig.compact(id, ids[1].1, version, 0).await.unwrap();
            assert_eq!(server.next().await.contents()[1].1, "user: look\n\n[File: a.txt (5 bytes)]\na.txt\n\nassistant: seen\nuser: q2\nassistant: a2\n");
        }
    }
}

#[tokio::test]
async fn closing_leaves_no_half_made_summary() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    let (id, ids, version) = long_conversation(&rig).await;
    let t = rig.compact(id, ids[2].1, version, 0).await.unwrap();
    server.next().await.notes("n1").await;
    let conn = server.next().await;
    timeout(SOON, rig.app.chats.close(Leaving::Quit)).await.unwrap();
    conn.closed().await;
    assert_eq!(rig.compacted(&t["request"]).await.0["cancelled"], true);
    let (store, _) = ChatStore::open(rig.dir.path()).unwrap();
    assert!(store.path(id, ids[2].1).unwrap().summary.is_none());
}

/// The notes could not be saved, so the conversation is not sent for them.
#[tokio::test]
async fn conversations_of_a_newer_plinth_are_not_summarized() {
    let (rig, server) = (rig(), Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    let (id, ids, version) = long_conversation(&rig).await;
    rig.app.chats.close(Leaving::Quit).await;
    // the version of the schema in the header of an SQLite file
    let file = rig.dir.path().join("chat/chat.db");
    let mut bytes = std::fs::read(&file).unwrap();
    bytes[60..64].copy_from_slice(&99u32.to_be_bytes());
    std::fs::write(&file, bytes).unwrap();
    rig.app.chats.reopen().await;
    assert_eq!(rig.app.chats.status(false).await["read_only"], true);
    assert_eq!(code(rig.compact(id, ids[2].1, version, 0).await), Code::ChatStoreNewer);
    server.nobody_comes().await;
}

#[tokio::test]
async fn a_temporary_conversation_can_be_summarized_too() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    let c = cmds::create(&rig.app, CreateReq { title: "".into(), target: pick(None), temporary: true, settings: None, tools: None }).await.unwrap();
    let id = ConversationId(c["id"].as_i64().unwrap());
    let (ids, version) = rig.fill(id, None, &[("q1", Some("a1")), ("q2", Some("a2"))]).await;
    let t = rig.compact(id, ids[1].1, version, 0).await.unwrap();
    server.next().await.notes("between us").await;
    assert!(rig.compacted(&t["request"]).await.0["version"].is_i64());
    assert_eq!(cmds::get(&rig.app, id).await.unwrap()["summary"]["content"], "between us");
    assert!(!rig.dir.path().join("chat").exists());
}

/// The same boundary as the gateway page: a summary may be as long as the text it is about, and no longer than 64 KiB
/// when the text is shorter. No fixed output limit is sent. (tools/test-lan-chat-summary-long.mjs checks the page.)
#[tokio::test]
async fn a_summary_may_be_as_long_as_the_text_it_is_about_and_no_longer() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.run_local(&server, "llama_cpp");
    rig.local_context(262_144);
    let sse = |text: &str| format!("data: {}\n\ndata: [DONE]\n\n", json!({ "choices": [{ "delta": { "content": text }, "finish_reason": "stop" }] }));
    // exactly 64 KiB with a short text before it: kept
    let (id, _) = rig.create(Some(Pick::Local {})).await;
    let (ids, version) = rig.fill(id, None, &[("q1", Some("a1")), ("q2", Some("a2"))]).await;
    let t = rig.compact(id, ids[1].1, version, 0).await.unwrap();
    let conn = server.next_local().await;
    assert!(conn.body.get("max_tokens").is_none(), "no fixed output limit");
    conn.answer("200 OK", &sse(&"x".repeat(LONGEST))).await;
    let (done, _) = rig.compacted(&t["request"]).await;
    assert_eq!(done["error"], Value::Null);
    assert_eq!(cmds::get(&rig.app, id).await.unwrap()["summary"]["content"].as_str().map(str::len), Some(LONGEST));
    // one byte more: stopped and the conversation stays as it was
    let (id, _) = rig.create(Some(Pick::Local {})).await;
    let (ids, version) = rig.fill(id, None, &[("q1", Some("a1")), ("q2", Some("a2"))]).await;
    let t = rig.compact(id, ids[1].1, version, 0).await.unwrap();
    let conn = server.next_local().await;
    assert!(conn.body.get("max_tokens").is_none(), "no fixed output limit");
    conn.answer("200 OK", &sse(&"x".repeat(LONGEST + 1))).await;
    let (done, _) = rig.compacted(&t["request"]).await;
    assert_eq!(&done["error"]["code"], &json!("chat_compact_long"));
    rig.is_unchanged(id, version).await;
    // a long text may have a summary over 64 KiB, up to the bytes of the text itself
    let (id, _) = rig.create(Some(Pick::Local {})).await;
    let long = "a".repeat(70_000);
    let (ids, version) = rig.fill(id, None, &[(&long, Some("b")), ("q2", Some("a2"))]).await;
    let t = rig.compact(id, ids[1].1, version, 0).await.unwrap();
    let conn = server.next_local().await;
    assert!(conn.body.get("max_tokens").is_none(), "no fixed output limit");
    conn.answer("200 OK", &sse(&"y".repeat(66_000))).await;
    let (done, _) = rig.compacted(&t["request"]).await;
    assert_eq!(done["error"], Value::Null);
    assert_eq!(cmds::get(&rig.app, id).await.unwrap()["summary"]["content"].as_str().map(str::len), Some(66_000));
    server.nobody_comes().await;
}

/// The three samples of the context warning: a complete count sets the rate, a count far below the text (a partial count)
/// is skipped, and a genuine low rate is still the model's rate.
#[test]
fn a_partial_count_is_not_the_rate_but_a_genuine_low_rate_is() {
    let asked = |prompt: u64, total: u64| {
        scale_of(
            &path(&[
                ("user", "中".repeat(1000), Value::Null),
                ("assistant", "a".into(), json!({ "prompt_tokens": prompt, "total_tokens": total })),
            ]),
            &Own::default(),
        )
    };
    assert_eq!(asked(1016, 1017), 1.0);
    assert_eq!(asked(10, 11), 1.0, "ten tokens for a thousand characters is a partial count, not a rate");
    assert_eq!(asked(508, 509), 0.5, "a genuine low rate stays the rate");
}

/// A partial count from a part of a document does not give the next parts more room; a genuine low rate does.
#[test]
fn a_partial_count_from_a_part_is_not_a_rate() {
    let mut notes = Notes::of_document(&"x".repeat(1000), "sum", &[], Some(8192), 1.0).unwrap();
    let before = notes.most();
    notes.counted(3000, 10);
    assert_eq!(notes.most(), before);
    notes.counted(3000, 580);
    assert!(notes.most() > before);
}
