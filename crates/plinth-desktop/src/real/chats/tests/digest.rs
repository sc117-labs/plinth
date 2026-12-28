//! A question about all of a document that does not fit: it is read in parts, and the answer is written from the notes.

use super::*;

const WHOLE: &str = "text/plain; unit=page; plinth=kept; read=all";

fn document(pages: &[String]) -> Vec<TurnFile> {
    vec![TurnFile::New { name: "r.pdf.txt".into(), mime: WHOLE.into(), bytes: pages.join("\u{c}").into() }]
}
/// A page of `lines` lines that begin with its number.
fn page(n: usize, lines: usize) -> String {
    format!("page {n} says something about the house\n").repeat(lines)
}

#[tokio::test]
async fn a_long_document_is_read_in_parts_and_answered_from_the_notes() {
    assert!(turn::PART.len() as i64 <= 3 * super::super::compact::INSTRUCTION_TOKENS);
    let (mut rig, server) = (rig(), Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    let (id, version) = rig.create(pick(None)).await;
    // about 57,000 characters; a service gets 32,768 at a time
    let pages: Vec<String> = (1..=3).map(|n| page(n, 500)).collect();
    // another file of the message goes along as always, and not into the notes
    let mut files = document(&pages);
    files.push(TurnFile::New { name: "rules.txt".into(), mime: "".into(), bytes: b"be short".into() });
    let t = rig.start(id, None, version, Op::Send { content: "sum it up".into(), files }).await.unwrap();
    let mut read = String::new();
    for (part, from, to) in [(1, 1, 2), (2, 2, 3)] {
        let conn = server.next().await;
        let [(system, told), (user, text)] = &conn.contents()[..] else { panic!("{}", conn.body) };
        assert_eq!((system.as_str(), user.as_str()), ("system", "user"));
        assert!(told.starts_with("Write notes on this part of a document") && told.ends_with("The request: sum it up"));
        read += text;
        let event = rig.event().await.1;
        assert_eq!((&event["done"], &event["reading"]), (&json!(false), &json!({ "pass": 1, "part": part, "parts": 2, "from": from, "to": to })));
        conn.notes(&format!("notes {part}")).await;
    }
    // every line once, and none was cut in two
    assert!(read.lines().filter(|l| !l.is_empty()).eq(pages.concat().lines()));
    let mut conn = server.next().await;
    let part = |text: &str| json!({ "type": "text", "text": text });
    let rules = part("[File: rules.txt (8 bytes)]\nbe short\n");
    assert_eq!(conn.body["messages"], json!([{ "role": "user", "content": [part("sum it up\n\n[File: notes on all of r.pdf.txt (15 bytes)]\nnotes 1\nnotes 2\n"), rules] }]));
    conn.begin().await;
    conn.say(json!({ "content": "a house" })).await;
    conn.end("stop").await;
    let done = rig.done(&t["request"]).await;
    assert_eq!((&done["status"], &rig.thread(id).await[1]["content"]), (&json!("done"), &json!("a house")));

    // the next question goes on from the answer; the document is not sent again
    let t = rig.send(id, t["reply"].as_i64(), done["version"].as_i64().unwrap(), "and the garden?").await;
    let conn = server.next().await;
    assert_eq!(conn.body["messages"], json!([{ "role": "user", "content": [part("sum it up"), rules] }, { "role": "assistant", "content": "a house" }, { "role": "user", "content": "and the garden?" }]));
    conn.answer("500 Oops", "").await;
    let done = rig.done(&t["request"]).await;
    // asked once more, it is read once more
    let first = rig.thread(id).await[0]["id"].as_i64();
    let t = rig.start(id, first, done["version"].as_i64().unwrap(), Op::Regenerate).await.unwrap();
    assert!(server.next().await.contents()[0].1.starts_with("Write notes on this part"));
    rig.app.chats.stop(t["request"].as_str().unwrap());
    assert_eq!(rig.done(&t["request"]).await["status"], "stopped");
    server.nobody_comes().await;
}

/// A table of numbers and codes has more tokens than it was estimated to have, and a part of it leaves no room for the notes. Real workbooks
/// ended like that.
#[tokio::test]
async fn a_part_that_was_too_much_is_read_in_halves_and_the_next_ones_by_what_was_counted() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.run_local(&server, "llama_cpp");
    rig.app.instance.lock().unwrap().ctx = 4096;
    let (id, version) = rig.create(Some(Pick::Local {})).await;
    let table: String = (0..1200).map(|n| format!("| {n} | ERR-{n:05} |\n")).collect();
    let t = rig.start(id, None, version, Op::Send { content: "sum it up".into(), files: document(&[table.clone()]) }).await.unwrap();
    let (mut read, mut sizes, mut n) = (String::new(), Vec::new(), 0);
    loop {
        let mut conn = server.next_local().await;
        let last = conn.contents().pop().unwrap().1;
        if last.starts_with("sum it up") {
            conn.notes("codes").await;
            break;
        }
        sizes.push(last.len());
        conn.begin().await;
        n += 1;
        conn.say(json!({ "content": format!("notes {n}") })).await;
        if n == 1 {
            conn.end("length").await;
            continue;
        }
        read += &last;
        conn.raw(&format!("data: {}\n\n", json!({ "choices": [{ "delta": {}, "finish_reason": "stop" }] }))).await;
        // twice of what a token for three characters would be
        conn.raw(&format!("data: {}\n\ndata: [DONE]\n\n", json!({ "choices": [], "usage": { "prompt_tokens": (last.len() + turn::PART.len() + 9) * 2 / 3 } }))).await;
    }
    assert_eq!(rig.done(&t["request"]).await["status"], "done");
    // no line was lost with the part that was read again, and none was read twice
    let (left, right) = (read.lines().filter(|l| !l.is_empty()).count(), table.lines().count());
    assert!(read.trim_end() == table.trim_end(), "{left} lines instead of {right}");
    assert!(sizes[1] <= sizes[0] / 2 && sizes[2..].iter().all(|s| *s <= sizes[0] / 2), "{sizes:?}");
}

/// The figures are there to find out why a reply was slow. The reading would be all of the first-token delay otherwise.
#[tokio::test]
async fn the_figures_are_those_of_the_answer_and_not_of_the_reading() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    let (id, version) = rig.create(pick(None)).await;
    let pages: Vec<String> = (1..=3).map(|n| page(n, 500)).collect();
    let t = rig.start(id, None, version, Op::Send { content: "sum it up".into(), files: document(&pages) }).await.unwrap();
    for _ in 0..2 {
        let conn = server.next().await;
        tokio::time::sleep(Duration::from_millis(1500)).await;
        conn.notes("notes").await;
    }
    server.next().await.notes("a house").await;
    let done = rig.done(&t["request"]).await;
    let ms = |key: &str| done[key].as_f64().unwrap();
    assert!(ms("ttft_ms") < 1500.0 && ms("elapsed_ms") < 1500.0 && ms("reading_ms") >= 3000.0, "{done}");
    assert_eq!(done["reading_requests"], 2);
    assert_eq!(rig.thread(id).await[1]["usage"]["reading_requests"], 2);
}

/// The last request has the notes and the conversation. While the last part is read, the user saves another service.
#[tokio::test]
async fn the_notes_go_to_no_service_that_was_saved_meanwhile() {
    let (mut rig, server, other) = (rig(), Server::new().await, Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    let (id, version) = rig.create(pick(None)).await;
    let pages: Vec<String> = (1..=3).map(|n| page(n, 500)).collect();
    let t = rig.start(id, None, version, Op::Send { content: "sum it up".into(), files: document(&pages) }).await.unwrap();
    server.next().await.notes("notes 1").await;
    let last = server.next().await;
    *rig.app.chats.service.lock().unwrap() = Some(cloud::Service { key_ref: "ref-2".into(), api_key: "sk-another".into(), ..service(format!("http://{}", other.addr)) });
    last.notes("notes 2").await;
    let done = rig.done(&t["request"]).await;
    // two parts have left this PC, so the page must not say that nothing did
    assert_eq!((&done["error"]["code"], &done["status"], &done["sent"]), (&json!("chat_service_changed"), &json!("failed"), &json!(true)));
    server.nobody_comes().await;
    other.nobody_comes().await;
}

/// The page decided by an estimate, or the model was changed since: what fits after all needs no notes.
#[tokio::test]
async fn a_document_that_fits_is_read_at_once() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.run_local(&server, "llama_cpp");
    rig.app.instance.lock().unwrap().ctx = 4096;
    let (id, version) = rig.create(Some(Pick::Local {})).await;
    let t = rig.start(id, None, version, Op::Send { content: "sum it up".into(), files: document(&["one".into(), "two".into()]) }).await.unwrap();
    let conn = server.next_local().await;
    assert_eq!(conn.contents(), pairs([("user", "sum it up\n\n[File: r.pdf.txt (9 bytes)]\none\n\ntwo\n")]));
    conn.notes("both").await;
    rig.done(&t["request"]).await;
}

/// Six rounds of notes that do not get shorter would be asked for otherwise.
#[tokio::test]
async fn notes_that_stay_too_long_end_the_reply_with_a_reason() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.run_local(&server, "llama_cpp");
    rig.app.instance.lock().unwrap().ctx = 1536;
    let (id, version) = rig.create(Some(Pick::Local {})).await;
    let t = rig.start(id, None, version, Op::Send { content: "sum it up".into(), files: document(&[page(1, 80)]) }).await.unwrap();
    let mut asked = 0;
    let done = loop {
        tokio::select! {
            conn = server.next_local() => { asked += 1; conn.notes(&page(1, 80)).await; }
            done = rig.done(&t["request"]) => break done,
        }
    };
    assert_eq!((&done["error"]["code"], &done["status"]), (&json!("chat_digest_space"), &json!("failed")));
    assert!(asked <= 2, "{asked}");
}

/// A single line of several megabytes without a line break is read by its place in the text, not counted and copied again for
/// every part it is cut into.
#[test]
fn a_single_long_line_is_read_quickly() {
    let text = "a".repeat(4 * 1024 * 1024);
    let mut notes = super::super::compact::Notes::of_document(&text, "sum it up", &[], Some(8192), 1.0).unwrap();
    let most = notes.most();
    let mut reading = notes.begin_pass().unwrap();
    let started = std::time::Instant::now();
    let mut read = String::with_capacity(text.len());
    let mut parts = 0usize;
    while let Some(piece) = reading.next(most) {
        parts += 1;
        read.push_str(&piece);
    }
    let took = started.elapsed();
    println!("one 4 MiB line: {parts} parts in {took:?}");
    assert_eq!((read.len(), read == text), (text.len(), true), "{parts} parts");
    assert!(parts > 50, "{parts}");
    assert!(took.as_millis() < 2000, "one 4 MiB line took {took:?} in {parts} parts");
}

/// Several documents read together keep each file's name, so the notes can tell which figure came from which file.
#[tokio::test]
async fn several_documents_are_read_with_their_file_names() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    let (id, version) = rig.create(pick(None)).await;
    let file = |name: &str, text: &str| TurnFile::New { name: name.into(), mime: WHOLE.into(), bytes: text.into() };
    let files = vec![file("before.xlsx.txt", "the total was 10\n"), file("after.xlsx.txt", "the total was 20\n")];
    let t = rig.start(id, None, version, Op::Send { content: "compare the totals".into(), files }).await.unwrap();
    let conn = server.next().await;
    let text = conn.contents().pop().unwrap().1;
    assert!(text.contains("[File: before.xlsx.txt (17 bytes)]\nthe total was 10\n"), "{text}");
    assert!(text.contains("[File: after.xlsx.txt (17 bytes)]\nthe total was 20\n"), "{text}");
    conn.notes("before 10, after 20").await;
    assert_eq!(rig.done(&t["request"]).await["status"], "done");
}
