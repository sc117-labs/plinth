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
        read.push_str(&piece.text);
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
    assert!(text.contains("[File: #1 before.xlsx.txt (17 bytes)]\nthe total was 10\n"), "{text}");
    assert!(text.contains("[File: #2 after.xlsx.txt (17 bytes)]\nthe total was 20\n"), "{text}");
    conn.notes("before 10, after 20").await;
    assert_eq!(rig.done(&t["request"]).await["status"], "done");
}

/// A label takes room in the part it is in, and every part still names the file its text comes from, even one that starts
/// in the middle of a file.
#[test]
fn a_file_label_is_counted_in_the_limit_of_a_part() {
    let size = super::super::compact::size;
    let text = |mark: &str| (0..400).map(|n| format!("{mark} line {n}\n")).collect::<String>();
    let (alpha_text, beta_text) = (text("alpha"), text("beta"));
    let labels = [format!("[File: #1 a.txt ({} bytes)]", alpha_text.len()), format!("[File: #2 b.txt ({} bytes)]", beta_text.len())];
    let docs = vec![("a.txt".into(), "text".into(), alpha_text), ("b.txt".into(), "text".into(), beta_text)];
    let mut notes = super::super::compact::Notes::of_documents(docs, "compare", &[], Some(2048), 1.0).unwrap();
    let most = notes.most();
    let mut reading = notes.begin_pass().unwrap();
    let (mut alpha, mut beta, mut current) = (0, 0, None);
    while let Some(piece) = reading.next(most) {
        assert!(size(&piece.text) <= most, "a part is {} > {most}", size(&piece.text));
        for line in piece.text.lines() {
            if line == labels[0] {
                current = Some(0);
                assert_eq!(piece.file, 0, "{}", piece.text);
            } else if line == labels[1] {
                current = Some(1);
            } else if line.starts_with("alpha ") {
                alpha += 1;
                assert_eq!(current, Some(0), "{}", piece.text);
            } else if line.starts_with("beta ") {
                beta += 1;
                assert_eq!(current, Some(1), "{}", piece.text);
            }
        }
        current = None;
    }
    assert_eq!((alpha, beta), (400, 400));
}

/// Two files whose names share the same long beginning and only differ at the end: after halving to 192, every part is
/// within the limit, starts with its own file's shortened label (number, end of the name, extension), and keeps the content.
#[test]
fn long_file_names_keep_their_own_short_labels_when_a_part_is_halved() {
    let prefix = "x".repeat(200);
    let first = format!("{prefix}_before.xlsx.txt");
    let second = format!("{prefix}_after.xlsx.txt");
    let alpha = "alpha line\n".repeat(200);
    let beta = "beta line\n".repeat(200);
    let docs = vec![(first.clone(), "sheet".into(), alpha.clone()), (second.clone(), "sheet".into(), beta.clone())];
    let mut notes = super::super::compact::Notes::of_documents(docs, "compare", &[], Some(2048), 1.0).unwrap();
    // Halving leaves 192 characters for a part, less than either full label.
    notes.halve(384);
    let most = notes.most();
    assert!(most <= 192, "{most}");
    let mut reading = notes.begin_pass().unwrap();
    let mut seen = [0usize, 0usize];
    let mut current: Option<usize> = None;
    let mut pieces = 0;
    let mut content = [0usize, 0usize];
    while let Some(piece) = reading.next(most) {
        pieces += 1;
        assert!(super::super::compact::size(&piece.text) <= most, "a part is {} > {most}", super::super::compact::size(&piece.text));
        let first_line = piece.text.lines().next().unwrap();
        let own = if first_line.starts_with("[File: #1 \u{2026}") && first_line.contains("_before.xlsx.txt") {
            0
        } else if first_line.starts_with("[File: #2 \u{2026}") && first_line.contains("_after.xlsx.txt") {
            1
        } else {
            panic!("{}", piece.text)
        };
        assert_eq!(piece.file, own, "{}", piece.text);
        seen[own] += 1;
        for line in piece.text.lines() {
            if line.trim().is_empty() {
                continue;
            }
            if line.starts_with("[File: #") {
                current = if line.starts_with("[File: #1 ") { Some(0) } else { Some(1) };
            } else {
                let file = current.unwrap_or_else(|| panic!("content before a label: {}", piece.text));
                let expected = if line.starts_with("alpha ") { 0 } else { 1 };
                assert_eq!(file, expected, "{}", piece.text);
                content[file] += 1;
            }
        }
        current = None;
        // The progress event names the full file and its unit, and the range of this file's own sheets.
        let doc = reading.doc(piece.file).unwrap();
        assert_eq!(doc.name.as_str(), if own == 0 { first.as_str() } else { second.as_str() });
        assert_eq!(doc.unit, "sheet");
        assert!(piece.from >= 1 && piece.to >= piece.from, "{}", piece.text);
    }
    assert!(pieces > 4, "{pieces}");
    assert!(seen[0] >= 2 && seen[1] >= 2, "{seen:?}");
    assert_eq!(content, [200, 200], "every line once: {content:?}");
    // A part read again in halves comes back with its own labels.
    let mut reading = notes.begin_pass().unwrap();
    let piece = reading.next(most).unwrap();
    let text = piece.text.clone();
    reading.again(piece);
    let again = reading.next(most).unwrap();
    assert!(again.text.starts_with("[File: #1 \u{2026}"), "{}", again.text);
    assert_eq!(again.text, text, "the same part is read again");
}

/// Two long documents with the same headings are read side by side. Each request names the file its content comes from,
/// including a request that crosses from one file to the next, and a request that is read again in halves.
#[tokio::test]
async fn long_documents_with_the_same_headings_keep_their_file_names_in_every_part_and_when_halved() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    let (id, version) = rig.create(pick(None)).await;
    let report = |mark: &str| {
        let mut pages = Vec::new();
        for page in 1..=2 {
            let lines: String = (1..=160).map(|n| format!("Quarterly report\n{mark} page {page} line {n} says the total was {}\n", if mark == "alpha" { 10 } else { 20 })).collect();
            pages.push(lines);
        }
        pages.join("\u{c}")
    };
    let (alpha, beta) = (report("alpha"), report("beta"));
    let file = |name: &str, text: &str| TurnFile::New { name: name.into(), mime: WHOLE.into(), bytes: text.into() };
    let files = vec![file("alpha.pdf.txt", &alpha), file("beta.pdf.txt", &beta)];
    let t = rig.start(id, None, version, Op::Send { content: "compare the reports".into(), files }).await.unwrap();
    let label = |n: usize, name: &str, text: &str| format!("[File: #{n} {name} ({} bytes)]", text.len());
    let (alpha_label, beta_label) = (label(1, "alpha.pdf.txt", &alpha), label(2, "beta.pdf.txt", &beta));
    let mut reading = Vec::new();
    let mut events = Vec::new();
    let mut n = 0;
    loop {
        let mut conn = server.next().await;
        let contents = conn.contents();
        let text = contents.last().unwrap().1.clone();
        if text.starts_with("compare the reports") {
            conn.notes("alpha 10, beta 20").await;
            break;
        }
        n += 1;
        let event = rig.event().await.1;
        events.push(event);
        reading.push(text);
        if n == 1 {
            // The first part is too much for the service: it is read again in halves.
            conn.begin().await;
            conn.say(json!({ "content": "too long" })).await;
            conn.end("length").await;
        } else {
            conn.notes(&format!("notes {n}")).await;
        }
    }
    assert!(n > 2, "the documents took {n} reading requests");
    assert_eq!(rig.done(&t["request"]).await["status"], "done");
    let first = &reading[0];
    assert!(first.contains(&alpha_label) && first.contains(&beta_label), "the first request crosses files: {first}");
    let sizes: Vec<usize> = reading.iter().map(String::len).collect();
    assert!(sizes[1] <= sizes[0] / 2, "the first part was read again in halves: {sizes:?}");
    assert!(sizes[2..].iter().all(|size| *size <= sizes[0] / 2), "no later part is larger: {sizes:?}");
    let mut seen = std::collections::HashMap::new();
    for (i, text) in reading.iter().enumerate() {
        let mut current: Option<&str> = None;
        for line in text.lines() {
            if line == alpha_label {
                current = Some("alpha.pdf.txt");
                *seen.entry("alpha.pdf.txt").or_insert(0usize) += 1;
            } else if line == beta_label {
                current = Some("beta.pdf.txt");
                *seen.entry("beta.pdf.txt").or_insert(0usize) += 1;
            } else if line.trim().is_empty() {
                continue;
            } else {
                let file = current.unwrap_or_else(|| panic!("request {i} has content before a file name: {text}"));
                if line.starts_with("Quarterly report") {
                    continue;
                }
                let expected = if line.starts_with("alpha ") { "alpha.pdf.txt" } else { "beta.pdf.txt" };
                assert_eq!(file, expected, "request {i} has the wrong file name: {text}");
            }
        }
        let event = &events[i]["reading"];
        assert_eq!(event["file"], json!(if text.starts_with(&alpha_label) { "alpha.pdf.txt" } else { "beta.pdf.txt" }));
        assert_eq!(event["unit"], json!("page"));
        assert!(event["from"].as_u64().unwrap() >= 1 && event["to"].as_u64().unwrap() <= 2, "{event}");
    }
    assert!(seen.get("alpha.pdf.txt").is_some_and(|n| *n >= 2), "{seen:?}");
    assert!(seen.get("beta.pdf.txt").is_some_and(|n| *n >= 2), "{seen:?}");
}

/// Two files with the same name and byte length are told apart by their fixed number in reading order: read at once,
/// in parts, or a part read again in halves.
#[test]
fn same_named_same_sized_files_keep_their_number_in_every_part() {
    let size = super::super::compact::size;
    let marker = |tag: &str| (0..150).map(|n| format!("{tag} report line {n:03}\n")).collect::<String>();
    let (left, right) = (marker("AAAA"), marker("BBBB"));
    assert_eq!(left.len(), right.len());
    let docs = vec![("report.txt".into(), "text".into(), left.clone()), ("report.txt".into(), "text".into(), right.clone())];
    let labels = [format!("[File: #1 report.txt ({} bytes)]", left.len()), format!("[File: #2 report.txt ({} bytes)]", right.len())];
    // read at once
    let notes = super::super::compact::Notes::of_documents(docs.clone(), "compare", &[], Some(262_144), 1.0).unwrap();
    let all = notes.at_once().expect("fits in a large room");
    let first = all.find(&labels[0]).expect("first label");
    let second = all.find(&labels[1]).expect("second label");
    assert!(first < second, "{all}");
    let (one, two) = (&all[first + labels[0].len()..second], &all[second + labels[1].len()..]);
    assert!(one.contains("AAAA report line 000") && !one.contains("BBBB"), "{one}");
    assert!(two.contains("BBBB report line 000") && !two.contains("AAAA"), "{two}");
    // split into parts
    let mut notes = super::super::compact::Notes::of_documents(docs, "compare", &[], Some(1024), 1.0).unwrap();
    let most = notes.most();
    let mut reading = notes.begin_pass().unwrap();
    let (mut seen, mut content) = ([0usize, 0usize], [0usize, 0usize]);
    while let Some(piece) = reading.next(most) {
        assert!(size(&piece.text) <= most);
        let first_line = piece.text.lines().next().unwrap();
        let own = if first_line.starts_with("[File: #1 ") { 0 } else if first_line.starts_with("[File: #2 ") { 1 } else { panic!("{}", piece.text) };
        assert_eq!(piece.file, own);
        let mut current = None;
        for line in piece.text.lines() {
            if line.trim().is_empty() {
                continue;
            }
            if line == labels[0] {
                current = Some(0);
                seen[0] += 1;
            } else if line == labels[1] {
                current = Some(1);
                seen[1] += 1;
            } else {
                let file = current.unwrap_or_else(|| panic!("content before a label: {}", piece.text));
                let expected = if line.starts_with("AAAA ") { 0 } else { 1 };
                assert_eq!(file, expected, "{}", piece.text);
                content[file] += 1;
            }
        }
    }
    assert!(seen[0] >= 2 && seen[1] >= 2, "{seen:?}");
    assert_eq!(content, [150, 150], "every line once: {content:?}");
    // a part read again in halves keeps the same number and content
    let mut reading = notes.begin_pass().unwrap();
    let piece = reading.next(most).unwrap();
    let text = piece.text.clone();
    reading.again(piece);
    let again = reading.next(most).unwrap();
    assert_eq!(again.text, text, "the same part is read again with the same label");
    assert!(again.text.starts_with("[File: #1 report.txt"), "{}", again.text);
}

/// Two attachments with the same name and byte length are told apart by their fixed number in every request, including a
/// request that crosses from one file to the next and a part that is read again in halves; when they fit at once too.
#[tokio::test]
async fn two_same_named_equal_files_keep_their_number_and_content_in_every_request() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    let (id, version) = rig.create(pick(None)).await;
    let report = |mark: &str| {
        let mut pages = Vec::new();
        for page in 1..=2 {
            let lines: String = (1..=160).map(|n| format!("Quarterly report\n{mark} page {page} line {n} says the total was the same\n")).collect();
            pages.push(lines);
        }
        pages.join("\u{c}")
    };
    let (left, right) = (report("AAAA"), report("BBBB"));
    assert_eq!(left.len(), right.len());
    let file = |text: &str| TurnFile::New { name: "report.txt".into(), mime: WHOLE.into(), bytes: text.into() };
    let t = rig.start(id, None, version, Op::Send { content: "compare the reports".into(), files: vec![file(&left), file(&right)] }).await.unwrap();
    let labels = [format!("[File: #1 report.txt ({} bytes)]", left.len()), format!("[File: #2 report.txt ({} bytes)]", right.len())];
    let (mut requests, mut n) = (Vec::new(), 0);
    loop {
        let mut conn = server.next().await;
        let contents = conn.contents();
        let text = contents.last().unwrap().1.clone();
        if text.starts_with("compare the reports") {
            conn.notes("both reports").await;
            break;
        }
        n += 1;
        requests.push(text);
        if n == 1 {
            conn.begin().await;
            conn.say(json!({ "content": "too long" })).await;
            conn.end("length").await;
        } else {
            conn.notes(&format!("notes {n}")).await;
        }
    }
    assert!(n > 2, "the two reports took {n} reading requests");
    assert_eq!(rig.done(&t["request"]).await["status"], "done");
    let sizes: Vec<usize> = requests.iter().map(String::len).collect();
    assert!(sizes[1] <= sizes[0] / 2, "the first part is read again in halves: {sizes:?}");
    let mut seen = [0usize, 0usize];
    for (i, text) in requests.iter().enumerate() {
        let mut current: Option<usize> = None;
        for line in text.lines() {
            if line == labels[0] {
                current = Some(0);
                seen[0] += 1;
            } else if line == labels[1] {
                current = Some(1);
                seen[1] += 1;
            } else if line.trim().is_empty() || line == "Quarterly report" {
                continue;
            } else {
                let file = current.unwrap_or_else(|| panic!("request {i} has content before a label: {text}"));
                let expected = if line.starts_with("AAAA ") { 0 } else if line.starts_with("BBBB ") { 1 } else { panic!("request {i}: {line}") };
                assert_eq!(file, expected, "request {i} has the wrong number for its content: {text}");
            }
        }
    }
    assert!(seen[0] >= 2 && seen[1] >= 2, "{seen:?}");
    // both short files read at once still name their own number before their own text
    let (id, version) = rig.create(pick(None)).await;
    let short_left = "AAAA report line\n".repeat(2);
    let short_right = "BBBB report line\n".repeat(2);
    assert_eq!(short_left.len(), short_right.len());
    let t = rig.start(id, None, version, Op::Send { content: "compare".into(), files: vec![file(&short_left), file(&short_right)] }).await.unwrap();
    let conn = server.next().await;
    let text = conn.contents().last().unwrap().1.clone();
    let short_labels = [format!("[File: #1 report.txt ({} bytes)]", short_left.len()), format!("[File: #2 report.txt ({} bytes)]", short_right.len())];
    let lines: Vec<&str> = text.lines().collect();
    let first = lines.iter().position(|l| *l == short_labels[0]).expect(&text);
    let second = lines.iter().position(|l| *l == short_labels[1]).expect(&text);
    assert!(first < second, "{text}");
    let one = lines[first + 1..second].join("\n");
    let two = lines[second + 1..].join("\n");
    assert!(one.contains("AAAA report line") && !one.contains("BBBB"), "{text}");
    assert!(two.contains("BBBB report line") && !two.contains("AAAA"), "{text}");
    conn.notes("same").await;
    rig.done(&t["request"]).await;
    server.nobody_comes().await;
}
