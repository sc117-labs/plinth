//! A server on this PC stands in for the service, the proxy and the gateway; keys and conversations are made up, and every store
//! is in a folder of its own.

mod assistants;
mod compact;
mod digest;
mod own;
mod prompts;
mod pi;
mod pi_real;
mod pi_tools;
mod pi_write;
mod pi_shell;
mod pi_search;
mod pi_full;
mod tls;
mod tools;
mod history;
mod live_pi;

use super::{
    cloud::{self, Service},
    cmds::{self, CreateReq, Format, Pick, WriteReq},
    turn::{self, Ask, Op},
    *,
};
use crate::real::state::Instance;
use plinth_chatstore::{Finish, NewConversation, Status, Target, TargetKind, TurnFile, TurnOp, TurnRequest};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::mpsc::{unbounded_channel, UnboundedReceiver},
    time::timeout,
};

/// Test helper: one conversation settings object as the page sends it (JSON), never consuming the value.
fn own_json(o: &super::own::Own) -> Value {
    serde_json::to_value(o).expect("own settings serialize")
}

/// The one certificate a client trusts instead of the system's, by the port of its server.
pub(super) static TRUSTED: std::sync::LazyLock<Mutex<HashMap<u16, reqwest::Certificate>>> = std::sync::LazyLock::new(Mutex::default);

const KEY: &str = "sk-made-up-for-tests-0123456789";
/// Longer than anything here takes on a busy machine; only a test that fails waits this long.
const SOON: Duration = Duration::from_secs(60);

struct Server {
    listener: TcpListener,
    addr: String,
}

/// One request, read to its end, on a connection that stays open.
struct Conn {
    tcp: TcpStream,
    head: String,
    body: Value,
}

impl Server {
    async fn new() -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        Server { listener, addr }
    }

    async fn accept(&self) -> TcpStream {
        timeout(SOON, self.listener.accept()).await.expect("a connection").unwrap().0
    }

    async fn next(&self) -> Conn {
        let mut tcp = self.accept().await;
        let mut bytes = Vec::new();
        let mut more = async |bytes: &mut Vec<u8>| {
            let mut part = [0; 65536];
            let n = timeout(SOON, tcp.read(&mut part)).await.unwrap().unwrap();
            assert!(n > 0, "the connection closed inside a request");
            bytes.extend_from_slice(&part[..n]);
        };
        let end = loop {
            if let Some(i) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                break i + 4;
            }
            more(&mut bytes).await;
        };
        let head = String::from_utf8(bytes[..end].to_vec()).unwrap();
        let size = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|n| n.trim().parse::<usize>().unwrap())).unwrap_or(0);
        while bytes.len() < end + size {
            more(&mut bytes).await;
        }
        Conn { tcp, head, body: serde_json::from_slice(&bytes[end..]).unwrap_or(Value::Null) }
    }

    /// The chat request to a stand-in gateway, after it has proved that it is Plinth.
    async fn next_local(&self) -> Conn {
        self.prove().await;
        self.next().await
    }

    /// Answers the challenge that comes before a request.
    async fn prove(&self) {
        use plinth_runtime::{local_peer, settings::base64url};
        let ask = self.next().await;
        let nonce = ask.head.split("?c=").nth(1).and_then(|r| r.split(' ').next()).expect("the challenge comes first").to_string();
        assert!(ask.body.is_null(), "nothing of the conversation goes with the challenge");
        let (client, server): ([u8; 32], _) = (local_peer::base64url_decode(&nonce).unwrap().try_into().unwrap(), [7u8; 32]);
        let proof = local_peer::server_proof(&crate::real::hub::local_token().unwrap(), &client, &server);
        ask.answer("200 OK", &json!({ "server_nonce": base64url(&server), "server_proof": base64url(&proof), "expires_in_secs": 30 }).to_string()).await;
    }

    /// An address of this PC where nobody listens. The port stays taken, so no other test can get it meanwhile.
    fn dead() -> (tokio::net::TcpSocket, String) {
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let addr = socket.local_addr().unwrap().to_string();
        (socket, addr)
    }

    async fn nobody_comes(&self) {
        assert!(timeout(Duration::from_millis(300), self.listener.accept()).await.is_err(), "nothing more may be sent");
    }
}

impl Conn {
    async fn answer(mut self, status: &str, body: &str) {
        self.raw(&format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len())).await;
        let _ = self.tcp.shutdown().await;
    }

    async fn begin(&mut self) {
        self.raw("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n").await;
    }

    async fn raw(&mut self, text: &str) {
        self.tcp.write_all(text.as_bytes()).await.unwrap();
        self.tcp.flush().await.unwrap();
    }

    async fn say(&mut self, delta: Value) {
        self.raw(&format!("data: {}\n\n", json!({ "choices": [{ "delta": delta }] }))).await;
    }

    async fn end(mut self, reason: &str) {
        self.raw(&format!("data: {}\n\ndata: [DONE]\n\n", json!({ "choices": [{ "delta": {}, "finish_reason": reason }] }))).await;
    }

    /// Resolves when Plinth has let go of the connection.
    async fn closed(mut self) {
        let mut rest = Vec::new();
        let _ = timeout(SOON, self.tcp.read_to_end(&mut rest)).await.expect("the connection is dropped");
    }

    fn contents(&self) -> Vec<(String, String)> {
        self.body["messages"].as_array().unwrap().iter().map(|m| (m["role"].as_str().unwrap().into(), m["content"].as_str().unwrap().into())).collect()
    }
}

fn pairs<const N: usize>(list: [(&str, &str); N]) -> Vec<(String, String)> {
    list.map(|(a, b)| (a.to_string(), b.to_string())).into()
}

struct Rig {
    dir: tempfile::TempDir,
    app: Arc<App>,
    page: Page,
    events: UnboundedReceiver<(String, Value)>,
    log: Arc<Mutex<Vec<String>>>,
}

fn rig_with(change: impl FnOnce(&mut App)) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::for_test(dir.path());
    change(&mut app);
    let (tx, events) = unbounded_channel();
    let log = Arc::new(Mutex::new(Vec::new()));
    let lines = log.clone();
    let page = Page {
        emit: Arc::new(move |e, v| {
            let _ = tx.send((e.to_string(), v));
        }),
        log: Arc::new(move |l| lines.lock().unwrap().push(l)),
    };
    Rig { dir, app: Arc::new(app), page, events, log }
}

fn rig() -> Rig {
    rig_with(|_| {})
}

/// One turn on the model that runs, in a conversation of its own: its last event, or the refusal in the same shape. For the tests
/// with a real gateway and runner.
pub(in crate::real) async fn local_turn(app: &Arc<App>, content: &str, files: Vec<TurnFile>) -> Value {
    let (tx, mut events) = unbounded_channel();
    let page = Page { emit: Arc::new(move |_, v| drop(tx.send(v))), log: Arc::new(|l| eprintln!("{l}")) };
    let begun = async {
        let c = cmds::create(app, CreateReq { title: "".into(), target: Some(Pick::Local {}), temporary: true, settings: None, tools: None }).await?;
        let op = Op::Send { content: content.into(), files };
        turn::start(app, page, Ask { conversation: ConversationId(c["id"].as_i64().unwrap()), parent: None, version: c["version"].as_i64().unwrap(), op }).await
    };
    if let Err(e) = begun.await {
        return json!({ "done": true, "error": e.to_json() });
    }
    loop {
        let e: Value = events.recv().await.unwrap();
        if e["done"] == true {
            return e;
        }
    }
}

fn service(base_url: String) -> Service {
    Service { base_url, model: "model-a".into(), key_ref: "ref-1".into(), api_key: KEY.into() }
}

fn pick(model: Option<&str>) -> Option<Pick> {
    Some(Pick::Service { key_ref: "ref-1".into(), model: model.map(Into::into) })
}

/// Looks again and again until it is so.
async fn until(mut so: impl FnMut() -> bool) {
    timeout(SOON, async {
        while !so() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("it never came to that");
}

fn say(content: &str) -> Op {
    Op::Send { content: content.into(), files: vec![] }
}

fn code<T>(r: Result<T, Coded>) -> Code {
    r.err().expect("refused").code
}

/// A smallest-possible valid GGUF header with one string key and one tensor, enough for the library's vision probe:
/// the model declares its architecture and the projector beside it is named `mmproj-F16.gguf` (issue #781's history test).
fn gguf_header(arch: &str) -> Vec<u8> {
    fn s(out: &mut Vec<u8>, v: &str) {
        out.extend((v.len() as u64).to_le_bytes());
        out.extend(v.as_bytes());
    }
    let mut out = b"GGUF".to_vec();
    out.extend(3u32.to_le_bytes());
    out.extend(1u64.to_le_bytes()); // tensor count
    out.extend(1u64.to_le_bytes()); // metadata count
    s(&mut out, "general.architecture");
    out.extend(8u32.to_le_bytes());
    s(&mut out, arch);
    s(&mut out, "blk.0.w");
    out.extend(2u32.to_le_bytes());
    out.extend(4u64.to_le_bytes());
    out.extend(4u64.to_le_bytes());
    out.extend(0u32.to_le_bytes());
    out.extend(0u64.to_le_bytes());
    out
}

impl Rig {
    fn use_service(&self, base_url: String) {
        *self.app.chats.service.lock().unwrap() = Some(service(base_url));
    }

    fn run_local(&self, server: &Server, engine: &str) {
        *self.app.gateway_addr.lock().unwrap() = server.addr.clone();
        *self.app.instance.lock().unwrap() = Instance { state: "running", name: "Model".into(), file: "m.gguf".into(), alias: "m".into(), engine: engine.into(), instance_id: "run-1".into(), pid: 41, ..Instance::stopped() };
    }

    async fn create(&self, target: Option<Pick>) -> (ConversationId, i64) {
        let c = cmds::create(&self.app, CreateReq { title: "t".into(), target, temporary: false, settings: None, tools: None }).await.unwrap();
        (ConversationId(c["id"].as_i64().unwrap()), c["version"].as_i64().unwrap())
    }

    async fn start(&self, id: ConversationId, parent: Option<i64>, version: i64, op: Op) -> Result<Value, Coded> {
        turn::start(&self.app, self.page.clone(), Ask { conversation: id, parent: parent.map(MessageId), version, op }).await
    }

    async fn send(&self, id: ConversationId, parent: Option<i64>, version: i64, content: &str) -> Value {
        self.start(id, parent, version, say(content)).await.unwrap()
    }

    async fn event(&mut self) -> (String, Value) {
        timeout(SOON, self.events.recv()).await.expect("an event").unwrap()
    }

    /// The last event of a turn; the ones before it are dropped.
    async fn done(&mut self, request: &Value) -> Value {
        loop {
            let (name, v) = self.event().await;
            if name == "chat://delta" && v["id"] == *request && v["done"] == true {
                return v;
            }
        }
    }

    async fn thread(&self, id: ConversationId) -> Vec<Value> {
        cmds::get(&self.app, id).await.unwrap()["messages"].as_array().unwrap().clone()
    }

    /// Whether the files of the database have the text.
    fn on_disk(&self, text: &str) -> bool {
        ["chat.db", "chat.db-wal"].iter().any(|f| std::fs::read(self.dir.path().join("chat").join(f)).is_ok_and(|b| b.windows(text.len()).any(|w| w == text.as_bytes())))
    }

    async fn store(&self) -> Arc<ChatStore> {
        self.app.chats.saved().await.unwrap()
    }
}

#[tokio::test]
async fn a_cloud_turn_streams_is_saved_and_carries_nothing_local() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    let (id, version) = rig.create(pick(None)).await;
    let sent = rig.send(id, None, version, "你好").await;
    let mut conn = server.next().await;
    assert!(conn.head.starts_with("POST /v1/chat/completions HTTP/1.1"), "{}", conn.head);
    assert!(conn.head.to_ascii_lowercase().contains(&format!("authorization: bearer {KEY}")));
    assert_eq!(conn.body, json!({ "model": "model-a", "stream": true, "stream_options": { "include_usage": true }, "messages": [{ "role": "user", "content": "你好" }] }));
    conn.begin().await;
    conn.say(json!({ "reasoning_content": "想" })).await;
    let (_, thought) = rig.event().await;
    // a letter cut in two by the network
    let line = format!("data: {}\n\n", json!({ "model": "model-a-2026", "choices": [{ "delta": { "content": "世界😀" } }] }));
    let (a, b) = line.as_bytes().split_at(line.find('界').unwrap() + 1);
    conn.tcp.write_all(a).await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    conn.tcp.write_all(b).await.unwrap();
    let (_, first) = rig.event().await;
    conn.say(json!({ "content": "!" })).await;
    let (_, second) = rig.event().await;
    conn.raw(&format!("data: {}\n\n", json!({ "choices": [{ "delta": {}, "finish_reason": "stop" }] }))).await;
    conn.raw(&format!("data: {}\n\ndata: [DONE]\n\n", json!({ "choices": [], "usage": { "prompt_tokens": 3, "completion_tokens": 4 } }))).await;
    let done = rig.done(&sent["request"]).await;

    assert_eq!((&thought["thinking"], &thought["delta"], &thought["done"]), (&json!("想"), &json!(""), &json!(false)));
    assert_eq!((&first["delta"], &first["at"]), (&json!("世界😀"), &json!({ "thinking": 1, "delta": 0 })));
    assert_eq!((&second["delta"], &second["at"]["delta"]), (&json!("!"), &json!(4)), "places count as JavaScript does");
    assert!(first["tokens"].is_null() && first["tok_s"].is_null(), "a chunk of a service is not a token");
    for e in [&first, &second, &done] {
        assert_eq!((&e["conversation"], &e["reply"], &e["id"]), (&json!(id), &sent["reply"], &sent["request"]));
    }
    assert_eq!((&done["status"], &done["finish_reason"], &done["sent"], &done["total_tokens"]), (&json!("done"), &json!("stop"), &json!(true), &json!(7)));
    assert!(done["error"].is_null() && done["cancelled"].is_null());
    let c = cmds::get(&rig.app, id).await.unwrap();
    assert_eq!(c["conversation"]["version"], done["version"]);
    assert_eq!(c["conversation"]["target"], json!({ "kind": "service", "service_id": "ref-1", "model": "model-a", "host": server.addr }));
    assert!(c["running"].is_null());
    let reply = &c["messages"][1];
    assert_eq!((&reply["content"], &reply["thinking"], &reply["status"], &reply["model"]), (&json!("世界😀!"), &json!("想"), &json!("done"), &json!("model-a-2026")));
    assert_eq!(reply["usage"]["completion_tokens"], 4, "the figures come back with the conversation");
    server.nobody_comes().await;
}

/// The request is the branch the page stands on and nothing beside it.
#[tokio::test]
async fn only_the_branch_of_the_turn_is_sent() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.use_service(format!("http://{}/api/v3", server.addr));
    let (other, v) = rig.create(pick(None)).await;
    let t = rig.send(other, None, v, "another conversation").await;
    server.next().await.answer("500 Oops", "{}").await;
    rig.done(&t["request"]).await;

    let (id, mut version) = rig.create(pick(None)).await;
    let mut turn = async |rig: &mut Rig, parent: Option<i64>, op: Op, reply: &str| {
        let t = rig.start(id, parent, version, op).await.unwrap();
        let mut conn = server.next().await;
        assert!(conn.head.starts_with("POST /api/v3/chat/completions "), "an address with a path is used as it is");
        let sent = conn.contents();
        conn.begin().await;
        conn.say(json!({ "reasoning_content": "secret thought" })).await;
        conn.say(json!({ "content": reply })).await;
        if reply == "half" {
            drop(conn);
        } else {
            conn.end("stop").await;
        }
        let done = rig.done(&t["request"]).await;
        version = done["version"].as_i64().unwrap();
        (sent, t["user"].as_i64(), t["reply"].as_i64().unwrap(), done)
    };
    let (_, u1, r1, _) = turn(&mut rig, None, say("one"), "first").await;
    let (sent, ..) = turn(&mut rig, u1, Op::Regenerate, "second").await;
    assert_eq!(sent, pairs([("user", "one")]), "a new version does not see the old one");
    let (sent, ..) = turn(&mut rig, None, Op::Edit { content: "one, edited".into(), files: vec![] }, "third").await;
    assert_eq!(sent, pairs([("user", "one, edited")]));
    // back on the first branch: a reply that broke off is carried, without its thinking and without the error
    let (_, _, r2, done) = turn(&mut rig, Some(r1), say("two"), "half").await;
    assert_eq!((&done["status"], &done["error"]["code"]), (&json!("interrupted"), &json!("chat_service_cut")));
    let (sent, ..) = turn(&mut rig, Some(r2), say("three"), "fine").await;
    assert_eq!(sent, pairs([("user", "one"), ("assistant", "first"), ("user", "two"), ("assistant", "half"), ("user", "three")]));
}

#[tokio::test]
async fn saved_notes_stand_for_what_they_cover() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    let (id, version) = rig.create(pick(None)).await;
    let t = rig.send(id, None, version, "long ago").await;
    let mut conn = server.next().await;
    conn.begin().await;
    conn.say(json!({ "content": "old answer" })).await;
    conn.end("stop").await;
    rig.done(&t["request"]).await;
    let reply = MessageId(t["reply"].as_i64().unwrap());
    let version = rig.store().await.add_summary(id, reply, "the notes", None).unwrap();
    let t = rig.send(id, Some(reply.0), version, "and now?").await;
    let conn = server.next().await;
    assert_eq!(conn.contents(), pairs([("system", "the notes"), ("user", "and now?")]));
    conn.answer("500 Oops", "{}").await;
    rig.done(&t["request"]).await;
    assert_eq!(rig.thread(id).await.len(), 4, "the old messages stay on the page");
}

/// Connecting, waiting for the first byte and reading: a stop works in each while nothing at all arrives.
#[tokio::test]
async fn a_cloud_turn_stops_at_once_in_every_phase() {
    let (mut rig, server) = (rig(), Server::new().await);
    for phase in ["connect", "headers", "read"] {
        // a TLS client says hello and waits; the server never answers
        rig.use_service(format!("{}://{}", if phase == "connect" { "https" } else { "http" }, server.addr));
        let (id, version) = rig.create(pick(None)).await;
        let t = rig.send(id, None, version, "hello").await;
        let conn = if phase == "connect" {
            Conn { tcp: server.accept().await, head: String::new(), body: Value::Null }
        } else {
            let mut c = server.next().await;
            if phase == "read" {
                c.begin().await;
                c.say(json!({ "content": "kept" })).await;
                assert_eq!(rig.event().await.1["delta"], "kept");
            }
            c
        };
        let request = t["request"].as_str().unwrap();
        assert_eq!(rig.app.chats.running(id).unwrap().0, request);
        let asked = std::time::Instant::now();
        assert!(rig.app.chats.stop(request));
        let done = rig.done(&t["request"]).await;
        // without the stop, the first of them would end by itself after fifteen seconds
        assert!(asked.elapsed() < Duration::from_secs(10), "{phase}: {:?}", asked.elapsed());
        assert_eq!((&done["status"], &done["cancelled"], &done["sent"]), (&json!("stopped"), &json!(true), &json!(true)), "{phase}");
        assert!(done["error"].is_null(), "a stop is not an error");
        let reply = rig.thread(id).await.pop().unwrap();
        assert_eq!((&reply["status"], &reply["content"]), (&json!("stopped"), &json!(if phase == "read" { "kept" } else { "" })), "{phase}");
        conn.closed().await;
        assert!(!rig.app.chats.stop(request), "the turn is over");
    }
    server.nobody_comes().await;
}

#[tokio::test]
async fn a_local_turn_stops_at_once_in_every_phase_and_leaves_the_model_alone() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.run_local(&server, "llama_cpp");
    for phase in ["proof", "headers", "read"] {
        let (id, version) = rig.create(Some(Pick::Local {})).await;
        let t = rig.send(id, None, version, "hello").await;
        let conn = if phase == "proof" {
            server.next().await // the challenge, left without an answer
        } else {
            let mut c = server.next_local().await;
            if phase == "read" {
                c.begin().await;
                c.say(json!({ "content": "kept" })).await;
                rig.event().await;
            }
            c
        };
        assert!(rig.app.chats.stop(t["request"].as_str().unwrap()));
        let done = rig.done(&t["request"]).await;
        assert_eq!((&done["status"], &done["sent"]), (&json!("stopped"), &json!(phase != "proof")), "{phase}: only before the request leaves may the page say it was not sent");
        conn.closed().await;
    }
    let inst = rig.app.instance.lock().unwrap().clone();
    assert_eq!((inst.state, inst.instance_id.as_str()), ("running", "run-1"));
    assert!(rig.app.eng_update.lock().unwrap().stop_requested.is_none());
}

#[tokio::test]
async fn a_stop_ends_one_of_two_turns_and_late_words_change_nothing() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    let (a, va) = rig.create(pick(None)).await;
    let (b, vb) = rig.create(pick(None)).await;
    let ta = rig.send(a, None, va, "for a").await;
    let mut ca = server.next().await;
    let tb = rig.send(b, None, vb, "for b").await;
    let mut cb = server.next().await;
    for c in [&mut ca, &mut cb] {
        c.begin().await;
        c.say(json!({ "content": "begun" })).await;
        rig.event().await;
    }
    assert!(rig.app.chats.stop(ta["request"].as_str().unwrap()));
    let done = rig.done(&ta["request"]).await;
    // what the service still says finds nobody
    let late = format!("data: {}\n\n", json!({ "choices": [{ "delta": { "content": " too late" } }] }));
    let _ = ca.tcp.write_all(late.as_bytes()).await;
    cb.say(json!({ "content": " and finished" })).await;
    cb.end("stop").await;
    let last = rig.done(&tb["request"]).await;
    assert_eq!((&last["status"], &last["conversation"]), (&json!("done"), &json!(b)));
    assert_eq!(rig.thread(b).await[1]["content"], "begun and finished");
    let c = cmds::get(&rig.app, a).await.unwrap();
    assert_eq!((&c["messages"][1]["content"], &c["messages"][1]["status"], &c["conversation"]["version"]), (&json!("begun"), &json!("stopped"), &done["version"]));
    assert!(rig.events.try_recv().is_err(), "a turn ends once");
}

impl Conn {
    async fn finish(&mut self, last: &str) {
        self.raw(&format!("data: {}\n\n", json!({ "choices": [{ "delta": { "content": last }, "finish_reason": "stop" }] }))).await;
    }
}

impl Conn {
    /// Begins an answer whose pieces reach the reader one by one, also when they come together.
    async fn begin_pieces(&mut self) {
        self.raw("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\nTransfer-Encoding: chunked\r\n\r\n").await;
    }

    /// Says "still here" and repeats the finish reason, without a pause, until Plinth lets go of the connection.
    async fn never_silent(mut self) {
        let last = format!("data: {}\n\n", json!({ "choices": [{ "delta": {}, "finish_reason": "stop" }] }));
        let many = (piece(": still here\n\n") + &piece(&last)).repeat(500);
        let flood = async { while self.tcp.write_all(many.as_bytes()).await.is_ok() {} };
        timeout(SOON, flood).await.expect("the connection is dropped");
    }
}

fn piece(text: &str) -> String {
    format!("{:x}\r\n{text}\r\n", text.len())
}

/// The limit counts from the first finish reason, whatever else the service says.
#[tokio::test]
async fn a_service_that_never_falls_silent_does_not_keep_a_complete_reply_open() {
    let (mut rig, server) = (rig_with(|app| app.chats.tail = Duration::from_millis(50)), Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    let (id, version) = rig.create(pick(None)).await;
    let t = rig.send(id, None, version, "hello").await;
    let mut conn = server.next().await;
    conn.begin_pieces().await;
    let said = json!({ "choices": [{ "delta": { "content": "all of it" }, "finish_reason": "stop" }] });
    conn.raw(&piece(&format!("data: {said}\n\n"))).await;
    let (_, done) = tokio::join!(conn.never_silent(), rig.done(&t["request"]));
    assert_eq!((&done["status"], &done["finish_reason"], &done["error"]), (&json!("done"), &json!("stop"), &Value::Null));
    assert_eq!(rig.thread(id).await[1]["content"], "all of it");
}

/// The error is there already when the limit has passed, but nobody reads it any more. The usage in the piece that was read counts.
#[tokio::test]
async fn an_error_after_the_limit_does_not_change_a_complete_reply() {
    let (mut rig, server) = (rig_with(|app| app.chats.tail = Duration::ZERO), Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    let (id, version) = rig.create(pick(None)).await;
    let t = rig.send(id, None, version, "hello").await;
    let mut conn = server.next().await;
    conn.begin_pieces().await;
    let said = json!({ "choices": [{ "delta": { "content": "all" }, "finish_reason": "stop" }], "usage": { "prompt_tokens": 3, "completion_tokens": 4 } });
    let error = json!({ "error": { "message": "too late" } });
    conn.raw(&(piece(&format!("data: {said}\n\n")) + &piece(&format!("data: {error}\n\n")))).await;
    let done = rig.done(&t["request"]).await;
    assert_eq!((&done["status"], &done["error"], &done["total_tokens"]), (&json!("done"), &Value::Null, &json!(7)));
    assert_eq!(rig.thread(id).await[1]["usage"]["completion_tokens"], 4);
    conn.closed().await;
}

/// Some services say why they finished and then nothing more, with the connection open.
#[tokio::test]
async fn a_complete_reply_ends_without_the_rest_of_the_stream() {
    let (mut rig, server) = (rig_with(|app| app.chats.tail = Duration::from_millis(50)), Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    let (id, version) = rig.create(pick(None)).await;
    let t = rig.send(id, None, version, "hello").await;
    let mut conn = server.next().await;
    conn.begin().await;
    conn.say(json!({ "content": "all " })).await;
    conn.finish("of it").await;
    let done = rig.done(&t["request"]).await;
    assert_eq!((&done["status"], &done["finish_reason"], &done["error"], &done["cancelled"]), (&json!("done"), &json!("stop"), &Value::Null, &Value::Null));
    let reply = rig.thread(id).await.pop().unwrap();
    assert_eq!((&reply["status"], &reply["content"], &reply["finish_reason"]), (&json!("done"), &json!("all of it"), &json!("stop")));
    conn.closed().await;
    server.nobody_comes().await;
}

/// The usage comes on its own after the finish reason, from a service as from an engine of this PC. `[DONE]` ends the wait: here it would
/// outlast the test.
#[tokio::test]
async fn the_usage_that_comes_after_the_finish_reason_counts() {
    let (mut rig, server) = (rig_with(|app| app.chats.tail = SOON * 60), Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    rig.run_local(&server, "llama_cpp");
    for target in [pick(None), Some(Pick::Local {})] {
        let local = matches!(target, Some(Pick::Local {}));
        let (id, version) = rig.create(target).await;
        let asked = std::time::Instant::now();
        let t = rig.send(id, None, version, "hello").await;
        let mut conn = if local { server.next_local().await } else { server.next().await };
        conn.begin().await;
        conn.finish("all").await;
        assert_eq!(rig.event().await.1["delta"], "all");
        tokio::time::sleep(Duration::from_secs(1)).await;
        conn.raw(&format!("data: {}\n\ndata: [DONE]\n\n", json!({ "choices": [], "usage": { "prompt_tokens": 3, "completion_tokens": 4 } }))).await;
        let done = rig.done(&t["request"]).await;
        assert_eq!((&done["status"], &done["finish_reason"], &done["total_tokens"]), (&json!("done"), &json!("stop"), &json!(7)), "local: {local}");
        // the wait is neither in the time of the reply nor in its speed
        let (all, writing) = (done["elapsed_ms"].as_f64().unwrap(), 4000.0 / done["tok_s"].as_f64().unwrap());
        assert!(all.max(writing) + 1000.0 <= asked.elapsed().as_secs_f64() * 1000.0, "{all} {writing}");
        assert_eq!(rig.thread(id).await[1]["usage"]["completion_tokens"], 4);
        conn.closed().await;
    }
}

#[tokio::test]
async fn a_stop_after_the_finish_reason_leaves_the_reply_complete() {
    let (mut rig, server) = (rig_with(|app| app.chats.tail = SOON * 60), Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    let (id, version) = rig.create(pick(None)).await;
    let t = rig.send(id, None, version, "hello").await;
    let mut conn = server.next().await;
    conn.begin().await;
    conn.finish("all").await;
    assert_eq!(rig.event().await.1["delta"], "all");
    assert!(rig.app.chats.stop(t["request"].as_str().unwrap()));
    let done = rig.done(&t["request"]).await;
    assert_eq!((&done["status"], &done["cancelled"]), (&json!("done"), &Value::Null));
    conn.closed().await;
}

/// Only a finish reason starts the short wait. An empty one, as some services send with every piece, is none.
#[tokio::test]
async fn a_pause_without_a_finish_reason_does_not_end_a_reply() {
    let (mut rig, server) = (rig_with(|app| app.chats.tail = Duration::ZERO), Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    let (id, version) = rig.create(pick(None)).await;
    let t = rig.send(id, None, version, "hello").await;
    let mut conn = server.next().await;
    conn.begin().await;
    for word in ["not ", "yet "] {
        conn.raw(&format!("data: {}\n\n", json!({ "choices": [{ "delta": { "content": word }, "finish_reason": "" }] }))).await;
        assert_eq!(rig.event().await.1["delta"], word);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    drop(conn);
    let done = rig.done(&t["request"]).await;
    assert_eq!((&done["status"], &done["finish_reason"], &done["error"]["code"]), (&json!("interrupted"), &Value::Null, &json!("chat_service_cut")));
    assert_eq!(rig.thread(id).await[1]["content"], "not yet ");
}

#[tokio::test]
async fn nothing_is_sent_a_second_time() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    for (status, want) in [(None, "chat_service_cut"), (Some("503 Busy"), "chat_service_refused")] {
        let (id, version) = rig.create(pick(None)).await;
        let t = rig.send(id, None, version, "once").await;
        let conn = server.next().await;
        match status {
            Some(s) => conn.answer(s, "").await,
            None => drop(conn),
        }
        let done = rig.done(&t["request"]).await;
        assert_eq!((&done["error"]["code"], &done["status"], &done["sent"]), (&json!(want), &json!("failed"), &json!(true)));
        server.nobody_comes().await;
        assert_eq!(rig.thread(id).await[0]["status"], "done", "the question stays and can be sent again by the user");
    }
}

#[tokio::test]
async fn what_the_service_says_reaches_the_user_without_the_key() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    let openai = |m: &str| json!({ "error": { "message": m, "code": null } }).to_string();
    let long = "This model's maximum context length is 8192 tokens.";
    let cases = [
        ("401 Unauthorized", openai(&format!("Incorrect API key provided: {KEY}.")), "chat_service_key", "Incorrect API key provided: <secret>."),
        ("402 Payment Required", openai("Insufficient Balance"), "chat_service_payment", "Insufficient Balance"),
        ("404 Not Found", json!({ "message": "no such model" }).to_string(), "chat_service_not_found", "no such model"),
        ("429 Too Many Requests", json!({ "error": "slow down" }).to_string(), "chat_service_limit", "slow down"),
        ("400 Bad Request", openai(long), "chat_service_context", long),
        ("400 Bad Request", openai("images are not supported"), "chat_service_refused", "images are not supported"),
        ("502 Bad Gateway", "<h1>upstream</h1>".into(), "chat_service_refused", "<h1>upstream</h1>"),
    ];
    for (status, body, want, said) in cases {
        let (id, version) = rig.create(pick(None)).await;
        let t = rig.send(id, None, version, "q").await;
        server.next().await.answer(status, &body).await;
        let e = rig.done(&t["request"]).await["error"].clone();
        assert_eq!((&e["code"], &e["params"]["said"], &e["params"]["host"]), (&json!(want), &json!(said), &json!(server.addr)), "{status}");
    }
    // an error in the middle of a stream, and an answer that is no stream at all
    for (body, want) in [(format!("data: {}\n\n", openai("overloaded")), "chat_service_refused"), ("<html>".into(), "chat_service_answer")] {
        let (id, version) = rig.create(pick(None)).await;
        let t = rig.send(id, None, version, "q").await;
        server.next().await.answer("200 OK", &body).await;
        assert_eq!(rig.done(&t["request"]).await["error"]["code"], want);
    }
    assert!(!rig.log.lock().unwrap().join("\n").contains(KEY));
}

/// An error in a shape nobody knows is shown as it came, and it may have the key in it too, even one that JSON writes differently.
#[tokio::test]
async fn an_unknown_kind_of_error_never_shows_the_key() {
    let (mut rig, server) = (rig(), Server::new().await);
    for key in [KEY, r#"sk-a"quote\and/slash"#] {
        *rig.app.chats.service.lock().unwrap() = Some(Service { api_key: key.into(), ..service(format!("http://{}", server.addr)) });
        let odd = json!({ "detail": format!("bad key {key}"), key: [key], "more": "x".repeat(5000) });
        // in a stream after good words, alone in a stream, with a blank message, and as the whole answer: known shape or not
        let cases = [
            ("200 OK", format!("data: {}\n\ndata: {}\n\n", json!({ "choices": [{ "delta": { "content": "good" } }] }), json!({ "error": odd }))),
            ("200 OK", format!("data: {}\n\n", json!({ "error": [odd] }))),
            ("200 OK", format!("data: {}\n\n", json!({ "error": { "message": " ", "detail": key } }))),
            ("400 Bad Request", json!({ "error": odd }).to_string()),
            ("401 Unauthorized", json!({ "error": odd }).to_string().replace('/', "\\/")),
            ("401 Unauthorized", json!([key]).to_string()),
            ("429 Too Many Requests", format!("<p>{key}</p>")),
            ("500 Oops", json!({ "error": { "message": key } }).to_string()),
        ];
        for (status, body) in cases {
            let (id, version) = rig.create(pick(None)).await;
            let t = rig.send(id, None, version, "q").await;
            server.next().await.answer(status, &body).await;
            let mut told = Vec::new();
            loop {
                let (_, e) = rig.event().await;
                let last = e["done"] == true && e["id"] == t["request"];
                told.push(e);
                if last {
                    break;
                }
            }
            let said = told.last().unwrap()["error"]["params"]["said"].as_str().unwrap().to_string();
            assert!(said.contains("<secret>") && said.chars().count() <= 2000, "{status} {body}: {said}");
            let in_json = json!(key).to_string();
            let everything = [json!(told).to_string(), json!(rig.thread(id).await).to_string(), rig.log.lock().unwrap().join("\n")];
            for text in everything.iter().chain([&said]) {
                assert!(!text.contains(key) && !text.contains(in_json.trim_matches('"')), "{status} {body}: {text}");
            }
            assert!(!rig.on_disk(key));
        }
    }
}

#[tokio::test]
async fn a_redirect_is_not_followed() {
    let (mut rig, server, elsewhere) = (rig(), Server::new().await, Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    let (id, version) = rig.create(pick(None)).await;
    let t = rig.send(id, None, version, "q").await;
    let mut conn = server.next().await;
    conn.raw(&format!("HTTP/1.1 307 Moved\r\nLocation: http://{}/v1/chat/completions\r\nContent-Length: 0\r\n\r\n", elsewhere.addr)).await;
    assert_eq!(rig.done(&t["request"]).await["error"]["code"], "chat_service_redirect");
    elsewhere.nobody_comes().await;
}

#[test]
fn an_address_without_a_path_gets_v1_and_one_with_a_path_is_kept() {
    for (base, want) in [
        ("https://api.example.com", "https://api.example.com/v1/models"),
        ("https://api.example.com/", "https://api.example.com/v1/models"),
        ("http://192.168.1.4:8000", "http://192.168.1.4:8000/v1/models"),
        ("https://api.example.com/v1", "https://api.example.com/v1/models"),
        ("https://api.example.com/api/v3/", "https://api.example.com/api/v3/models"),
        ("https://api.example.com/team/甲/v1/", "https://api.example.com/team/%E7%94%B2/v1/models"),
    ] {
        assert_eq!(cloud::endpoint(base, "/models").unwrap().as_str(), want, "{base}");
    }
}

#[test]
fn only_this_pc_and_private_ip_addresses_go_around_the_proxy() {
    let direct = |h: &str| cloud::direct(&format!("http://{h}/v1").parse().unwrap());
    for yes in ["localhost", "LOCALHOST:8080", "127.0.0.1", "127.9.9.9", "[::1]:80", "10.1.2.3", "172.16.0.1", "172.31.255.255", "192.168.0.7", "[fc00::1]", "[fd12:3456::1]", "[::ffff:192.168.0.7]", "[::ffff:127.0.0.1]"] {
        assert!(direct(yes), "{yes}");
    }
    for no in ["example.com", "nas.local", "nas", "localhost.example.com", "127.0.0.1.example.com", "8.8.8.8", "172.15.0.1", "172.32.0.1", "192.169.0.1", "169.254.1.1", "100.64.0.1", "[2001:db8::1]", "[fe80::1]", "[::ffff:8.8.8.8]"] {
        assert!(!direct(no), "{no}");
    }
}

#[tokio::test]
async fn the_proxy_of_the_settings_counts_from_the_next_request_and_is_never_gone_around() {
    let (mut rig, server, proxy) = (rig(), Server::new().await, Server::new().await);
    let (_taken, dead) = Server::dead();
    let set = |rig: &Rig, p: &str| rig.app.settings.lock().unwrap().proxy = Some(p.into());
    // a name nobody has: only a proxy can answer for it
    rig.use_service("http://service.invalid/v1".into());
    set(&rig, &format!("http://{}", proxy.addr));
    let (id, version) = rig.create(pick(None)).await;
    let t = rig.send(id, None, version, "one").await;
    let mut conn = proxy.next().await;
    assert!(conn.head.starts_with("POST http://service.invalid/v1/chat/completions "), "{}", conn.head);
    conn.begin().await;
    conn.end("stop").await;
    let mut version = rig.done(&t["request"]).await["version"].as_i64().unwrap();
    let mut parent = t["reply"].as_i64();
    // the same conversation, with settings that have changed since
    let bad = "chat_service_proxy_bad";
    for (p, want) in [(format!("http://{dead}"), "chat_service_unreachable"), ("not a proxy".into(), bad), ("localhost:7890".into(), bad), ("socks5://127.0.0.1:1080".into(), bad)] {
        set(&rig, &p);
        let t = rig.send(id, parent, version, "again").await;
        let done = rig.done(&t["request"]).await;
        assert_eq!((&done["error"]["code"], &done["sent"]), (&json!(want), &json!(false)), "{p}");
        (version, parent) = (done["version"].as_i64().unwrap(), t["reply"].as_i64());
    }
    proxy.nobody_comes().await;
    // this PC is reached directly, whatever the proxy is
    rig.use_service(format!("http://{}", server.addr));
    let (id, version) = rig.create(pick(None)).await;
    let t = rig.send(id, None, version, "direct").await;
    server.next().await.answer("500 Oops", "").await;
    rig.done(&t["request"]).await;
}

/// The system proxy is read from the environment of the process, so this one runs in a process of its own.
#[tokio::test]
async fn without_a_proxy_in_the_settings_the_system_proxy_is_used() {
    let proxy = Server::new().await;
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "real::chats::tests::system_proxy_child", "--ignored"])
        .env("HTTP_PROXY", format!("http://{}", proxy.addr))
        .env_remove("NO_PROXY")
        .env_remove("no_proxy")
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let conn = proxy.next().await;
    assert!(conn.head.starts_with("GET http://service.invalid/v1/models "), "{}", conn.head);
    conn.answer("200 OK", r#"{"data":[]}"#).await;
    assert!(tokio::task::spawn_blocking(move || child.wait()).await.unwrap().unwrap().success());
    proxy.nobody_comes().await;
}

#[tokio::test]
#[ignore = "started by without_a_proxy_in_the_settings_the_system_proxy_is_used"]
async fn system_proxy_child() {
    let own = Server::new().await;
    assert_eq!(cloud::models(&None, &service("http://service.invalid".into())).await.unwrap(), json!({ "data": [] }));
    let direct = service(format!("http://{}", own.addr));
    let (_, r) = tokio::join!(async { own.next().await.answer("200 OK", r#"{"data":[]}"#).await }, cloud::models(&None, &direct));
    r.unwrap();
}

#[tokio::test]
async fn the_model_list_is_asked_for_once_and_gives_ids_only() {
    let (rig, server) = (rig(), Server::new().await);
    rig.use_service(format!("http://{}/v1/", server.addr));
    assert_eq!(code(cmds::models(&rig.app, "an old ref").await), Code::ChatServiceChanged);
    server.nobody_comes().await;
    let list = json!({ "object": "list", "data": [{ "id": "b", "owned_by": "x" }, { "id": "a" }, { "id": KEY }] }).to_string();
    let (_, got) = tokio::join!(
        async {
            let conn = server.next().await;
            assert!(conn.head.starts_with("GET /v1/models "), "{}", conn.head);
            assert!(conn.head.contains(KEY) && conn.body.is_null());
            conn.answer("200 OK", &list).await;
        },
        cmds::models(&rig.app, "ref-1")
    );
    assert_eq!(got.unwrap(), json!({ "data": [{ "id": "b" }, { "id": "a" }] }));
    // good JSON both times: only the length decides
    let list = r#"{"data":[{"id":"a"}]}"#;
    let fits = list.to_string() + &" ".repeat(cloud::LIST_BYTES - list.len());
    let (_, got) = tokio::join!(async { server.next().await.answer("200 OK", &fits).await }, cmds::models(&rig.app, "ref-1"));
    assert_eq!(got.unwrap(), json!({ "data": [{ "id": "a" }] }));
    let huge = fits + " ";
    for (status, body, want) in [
        ("200 OK", r#"{"models":[]}"#, Code::ChatServiceAnswer),
        ("200 OK", r#"{"data":[["model"]]}"#, Code::ChatServiceAnswer),
        ("200 OK", "invalid", Code::ChatServiceAnswer),
        ("200 OK", &huge, Code::ChatServiceAnswer),
        ("200 OK", r#"{"data":[],"error":{"message":"not today"}}"#, Code::ChatServiceRefused),
        ("302 Found", "", Code::ChatServiceRedirect),
        ("401 No", "", Code::ChatServiceKey),
    ] {
        let answered = async {
            let mut conn = server.next().await;
            // a list that is too long is not read to its end, so the rest of it may find nobody
            let _ = conn.tcp.write_all(format!("HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()).as_bytes()).await;
        };
        let (_, got) = tokio::join!(answered, cmds::models(&rig.app, "ref-1"));
        assert_eq!(code(got), want, "{status}");
    }
    server.nobody_comes().await;
}

#[tokio::test]
async fn a_list_that_does_not_come_is_given_up_and_not_asked_for_again() {
    let server = Server::new().await;
    let asked = service(format!("http://{}", server.addr));
    let (seen, got) = tokio::join!(server.next(), cloud::models_within(&None, &asked, Duration::from_secs(1)));
    let e = got.unwrap_err();
    assert_eq!((e.code, &e.params["seconds"]), (Code::ChatServiceTimeout, &json!(1)));
    seen.closed().await;
    server.nobody_comes().await;
}

/// A list belongs to the service it was asked from, and only as long as that is the one that is saved.
#[tokio::test]
async fn a_list_of_a_service_that_was_replaced_or_removed_meanwhile_is_dropped() {
    let (rig, server) = (rig(), Server::new().await);
    for replaced in [true, false] {
        rig.use_service(format!("http://{}", server.addr));
        let slow = async {
            let conn = server.next().await;
            // the same host, another account
            *rig.app.chats.service.lock().unwrap() = replaced.then(|| Service { key_ref: "ref-2".into(), api_key: "sk-of-somebody-else".into(), ..service(format!("http://{}", server.addr)) });
            conn.answer("200 OK", r#"{"data":[{"id":"of-the-first"}]}"#).await;
        };
        let (_, got) = tokio::join!(slow, cmds::models(&rig.app, "ref-1"));
        assert_eq!(code(got), Code::ChatServiceChanged);
        server.nobody_comes().await;
    }
}

#[test]
fn only_the_page_of_the_main_window_may_ask() {
    assert!(cmds::is_page("main").is_ok());
    for label in ["", "Main", "main ", "main-2", "settings"] {
        assert_eq!(cmds::is_page(label), Err("caller_unverified".to_string()), "{label:?}");
    }
}

/// A request that is out ends as it began, with the service it was sent to. The next one asks the user to choose.
#[tokio::test]
async fn a_request_that_is_out_ends_with_the_service_it_was_sent_to() {
    const NEXT: &str = "sk-the-key-that-came-after";
    let (mut rig, server) = (rig(), Server::new().await);
    for next in [Some(NEXT), None] {
        for fails in [false, true] {
            rig.use_service(format!("http://{}", server.addr));
            let (id, version) = rig.create(pick(None)).await;
            let t = rig.send(id, None, version, "q").await;
            let mut conn = server.next().await;
            *rig.app.chats.service.lock().unwrap() = next.map(|key| Service { key_ref: "ref-2".into(), api_key: key.into(), ..service(format!("http://{}", server.addr)) });
            if fails {
                conn.answer("401 No", &json!({ "error": { "message": format!("bad key {KEY}") } }).to_string()).await;
            } else {
                conn.begin().await;
                conn.say(json!({ "content": "whole" })).await;
                conn.end("stop").await;
            }
            let done = rig.done(&t["request"]).await;
            let saved = rig.thread(id).await.pop().unwrap();
            if fails {
                assert_eq!(done["error"]["params"]["said"], "bad key <secret>");
                assert!(!done.to_string().contains(KEY) && !saved.to_string().contains(KEY) && !rig.log.lock().unwrap().join("\n").contains(KEY));
            } else {
                assert_eq!((&done["status"], &saved["content"]), (&json!("done"), &json!("whole")));
            }
            let again = rig.start(id, t["reply"].as_i64(), done["version"].as_i64().unwrap(), say("more")).await;
            assert_eq!(code(again), if next.is_some() { Code::ChatServiceChanged } else { Code::ChatServiceMissing });
        }
    }
    server.nobody_comes().await;
}

#[test]
fn a_certificate_for_another_name_is_told_apart() {
    use rustls::{CertificateError as C, Error::InvalidCertificate};
    #[derive(Debug)]
    struct Outer(std::io::Error);
    impl std::fmt::Display for Outer {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("connect")
        }
    }
    impl std::error::Error for Outer {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            Some(&self.0)
        }
    }
    let wrapped = |e: C| Outer(std::io::Error::other(InvalidCertificate(e)));
    assert!(cloud::name_mismatch(&wrapped(C::NotValidForName)));
    assert!(!cloud::name_mismatch(&wrapped(C::UnknownIssuer)));
    assert!(!cloud::name_mismatch(&std::io::Error::other("something else")));
}

#[tokio::test]
async fn a_local_turn_goes_through_the_gateway_with_its_own_settings() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.run_local(&server, "llama_cpp");
    let (id, version) = rig.create(Some(Pick::Local {})).await;
    let t = rig.send(id, None, version, "hi").await;
    let mut conn = server.next_local().await;
    assert!(conn.head.starts_with("POST /v1/chat/completions ") && conn.head.contains(plinth_runtime::local_peer::PROOF_HEADER));
    assert!(!conn.head.to_ascii_lowercase().contains("authorization"));
    assert_eq!((&conn.body["model"], conn.body.get("chat_template_kwargs")), (&json!("m"), None));
    conn.begin().await;
    conn.say(json!({ "content": "A cut " })).await;
    assert_eq!(rig.event().await.1["tokens"], 1);
    conn.end("length").await;
    let done = rig.done(&t["request"]).await;
    assert_eq!((&done["finish_reason"], &done["tokens_estimated"], &done["tokens"]), (&json!("length"), &json!(true), &json!(1)));
    let reply = &rig.thread(id).await[1];
    assert_eq!((&reply["model"], &reply["target"]["model"]), (&json!("Model"), &json!("/m.gguf")));

    // llama.cpp takes up its own last word
    let go_on = || Op::Continue { content: "go on".into() };
    let t = rig.start(id, t["reply"].as_i64(), done["version"].as_i64().unwrap(), go_on()).await.unwrap();
    assert!(t["user"].is_null());
    let mut conn = server.next_local().await;
    assert_eq!(conn.contents(), pairs([("user", "hi"), ("assistant", "A cut ")]));
    assert_eq!(conn.body["chat_template_kwargs"]["enable_thinking"], false);
    conn.begin().await;
    conn.say(json!({ "content": "sentence." })).await;
    conn.end("stop").await;
    let done = rig.done(&t["request"]).await;
    // and afterwards both parts are one message again
    let t = rig.send(id, t["reply"].as_i64(), done["version"].as_i64().unwrap(), "thanks").await;
    let conn = server.next_local().await;
    assert_eq!(conn.contents(), pairs([("user", "hi"), ("assistant", "A cut sentence."), ("user", "thanks")]));
    conn.answer("400 Bad", "{}").await;
    let done = rig.done(&t["request"]).await;
    assert_eq!(done["error"]["code"], "chat_failed");

    // another engine, and any service, is asked with a message the user sees
    rig.app.instance.lock().unwrap().engine = "basalt".into();
    let parent = rig.thread(id).await[2]["id"].as_i64();
    let t = rig.start(id, parent, done["version"].as_i64().unwrap(), go_on()).await.unwrap();
    assert!(t["user"].is_i64());
    let conn = server.next_local().await;
    assert_eq!(conn.contents().pop().unwrap(), ("user".into(), "go on".into()));
    conn.answer("503 Busy", "{}").await;
    assert_eq!(rig.done(&t["request"]).await["error"]["code"], "chat_not_ready");
}

/// The alias is only a name: what the user chose is the file.
#[tokio::test]
async fn another_model_under_the_same_name_does_not_get_the_conversation() {
    let (rig, server, cloud) = (rig(), Server::new().await, Server::new().await);
    rig.run_local(&server, "llama_cpp");
    rig.use_service(format!("http://{}", cloud.addr));
    let (id, version) = rig.create(Some(Pick::Local {})).await;
    rig.app.instance.lock().unwrap().file = "other.gguf".into();
    let e = rig.start(id, None, version, say("mine")).await.unwrap_err();
    assert_eq!((e.code, &e.params["model"]), (Code::ChatModelChanged, &json!("/m.gguf")), "the reason names the model that was chosen");
    *rig.app.instance.lock().unwrap() = Instance::stopped();
    assert_eq!(code(rig.start(id, None, version, say("mine")).await), Code::ChatModelChanged);
    assert!(rig.thread(id).await.is_empty(), "nothing was saved, so the draft is still a draft");
    server.nobody_comes().await;
    cloud.nobody_comes().await;
}

/// The same in the last moment, while the gateway proves who it is.
#[tokio::test]
async fn a_model_that_was_replaced_during_the_proof_does_not_get_it() {
    let (mut rig, server) = (rig(), Server::new().await);
    let changes: [fn(&mut Instance); 4] = [|i| i.instance_id = "run-2".into(), |i| i.pid = 42, |i| i.alias = "n".into(), |i| i.state = "stopping"];
    for change in changes {
        rig.run_local(&server, "llama_cpp");
        let (id, version) = rig.create(Some(Pick::Local {})).await;
        let gate = rig.app.test_gate("chat.after_proof");
        let t = rig.send(id, None, version, "mine").await;
        server.prove().await;
        timeout(SOON, gate.reached()).await.unwrap();
        change(&mut rig.app.instance.lock().unwrap());
        gate.open();
        let done = rig.done(&t["request"]).await;
        assert_eq!((&done["error"]["code"], &done["sent"]), (&json!("chat_no_model"), &json!(false)));
        server.nobody_comes().await;
    }
}

/// An engine update stops the model and starts it again under the same name while the request is being built.
#[tokio::test]
async fn a_model_that_was_replaced_after_the_history_was_read_does_not_get_it() {
    let (mut rig, server, cloud) = (rig(), Server::new().await, Server::new().await);
    rig.run_local(&server, "llama_cpp");
    rig.use_service(format!("http://{}", cloud.addr));
    let (id, version) = rig.create(Some(Pick::Local {})).await;
    let gate = rig.app.test_gate("chats.after_history");
    let t = rig.send(id, None, version, "mine").await;
    timeout(SOON, gate.reached()).await.unwrap();
    {
        let mut inst = rig.app.instance.lock().unwrap();
        (inst.instance_id, inst.pid) = ("run-2".into(), 42);
    }
    gate.open();
    let done = rig.done(&t["request"]).await;
    assert_eq!((&done["error"]["code"], &done["sent"], &done["status"]), (&json!("chat_no_model"), &json!(false), &json!("failed")));
    server.nobody_comes().await;
    cloud.nobody_comes().await;
}

#[tokio::test]
async fn another_service_does_not_get_a_conversation_chosen_for_the_first() {
    let (rig, first, second) = (rig(), Server::new().await, Server::new().await);
    let none = CreateReq { title: "".into(), target: pick(None), temporary: false, settings: None, tools: None };
    assert_eq!(code(cmds::create(&rig.app, none).await), Code::ChatServiceMissing);
    rig.use_service(format!("http://{}", first.addr));
    let (id, version) = rig.create(pick(Some("picked"))).await;
    rig.use_service(format!("http://{}", second.addr));
    assert_eq!(code(rig.start(id, None, version, say("x")).await), Code::ChatServiceChanged);
    second.nobody_comes().await;
    // chosen again by the user, it goes there
    let v = cmds::set_target(&rig.app, id, pick(Some("picked")).unwrap()).await.unwrap();
    rig.send(id, None, v["version"].as_i64().unwrap(), "x").await;
    assert_eq!(second.next().await.body["model"], "picked");
}

/// What 0.2.3 wrote into the Credential Manager, letter for letter: the place, the shape and the fields.
#[tokio::test]
async fn a_service_saved_by_0_2_3_works_without_being_entered_again() {
    use crate::real::byok;
    use plinth_runtime::secrets::{CredentialStore, MemorySecrets, SecretStore};
    let server = Server::new().await;
    let store = MemorySecrets::default();
    let key_ref = "Ab3-_".repeat(8) + "xyz";
    let raw = format!(r#"{{"profile":{{"baseUrl":"http://{}/v1/","model":"org/model","keyRef":"{key_ref}"}},"api_key":"{KEY}"}}"#, server.addr);
    store.set("byok_openai_v1", &raw).unwrap();
    assert_eq!(CredentialStore::new("Plinth").target("byok_openai_v1"), "Plinth/secret/byok_openai_v1");
    let rig = rig();
    *rig.app.chats.service.lock().unwrap() = Some(byok::service_in(&store).ok().expect("it is read"));
    assert_eq!(store.get("byok_openai_v1").unwrap().unwrap(), raw, "and left as it is");
    let (id, version) = rig.create(Some(Pick::Service { key_ref, model: None })).await;
    rig.send(id, None, version, "hi").await;
    let conn = server.next().await;
    assert!(conn.head.starts_with("POST /v1/chat/completions ") && conn.head.contains(&format!("Bearer {KEY}")));
    assert_eq!(conn.body["model"], "org/model");
}

/// The same host can be another project, another account or an open line. Saving a service gives it a new reference each time.
#[tokio::test]
async fn a_service_that_was_saved_again_is_chosen_again_before_anything_goes_to_it() {
    let (mut rig, server) = (rig(), Server::new().await);
    let at = |path: &str| format!("http://{}{path}", server.addr);
    let saved = |base_url: String, key_ref: &str, api_key: &str| Service { base_url, model: "model-a".into(), key_ref: key_ref.into(), api_key: api_key.into() };
    let first = saved(at("/team-a/v1"), "ref-1", KEY);
    let cases = [
        ("another path", first.clone(), saved(at("/team-b/v1"), "ref-2", KEY)),
        ("another key", first.clone(), saved(at("/team-a/v1"), "ref-2", "sk-of-somebody-else")),
        ("no encryption", saved(first.base_url.replace("http:", "https:"), "ref-1", KEY), saved(at("/team-a/v1"), "ref-2", KEY)),
    ];
    for (what, before, after) in cases {
        *rig.app.chats.service.lock().unwrap() = Some(before);
        let (id, version) = rig.create(pick(None)).await;
        *rig.app.chats.service.lock().unwrap() = Some(after.clone());
        assert_eq!(code(rig.start(id, None, version, say("private")).await), Code::ChatServiceChanged, "{what}");
        assert!(rig.thread(id).await.is_empty());
        server.nobody_comes().await;
        let again = Pick::Service { key_ref: "ref-2".into(), model: None };
        let version = cmds::set_target(&rig.app, id, again).await.unwrap()["version"].as_i64().unwrap();
        let t = rig.send(id, None, version, "private").await;
        let conn = server.next().await;
        assert!(conn.head.contains(&format!("Bearer {}", after.api_key)), "{what}");
        conn.answer("500 Oops", "").await;
        rig.done(&t["request"]).await;
    }
    // a target without a reference, or with the name of the slot that stood there before, counts as another service
    *rig.app.chats.service.lock().unwrap() = Some(first.clone());
    for service_id in [None, Some("byok_openai_v1".to_string())] {
        let (id, _) = rig.create(None).await;
        let target = Target { service_id, ..cloud::target(&first, None) };
        let version = rig.store().await.set_target(id, Some(target)).unwrap();
        assert_eq!(code(rig.start(id, None, version, say("private")).await), Code::ChatServiceChanged);
    }
    server.nobody_comes().await;
    // and one that was not saved again needs nothing
    let (id, version) = rig.create(pick(None)).await;
    rig.send(id, None, version, "private").await;
    assert!(server.next().await.head.starts_with("POST /team-a/v1/chat/completions "));
}

#[tokio::test]
async fn a_reply_without_text_cannot_be_continued() {
    let (rig, server) = (rig(), Server::new().await);
    rig.run_local(&server, "llama_cpp");
    rig.use_service(format!("http://{}", server.addr));
    for target in [Some(Pick::Local {}), pick(None)] {
        for text in ["", " \n"] {
            let (id, version) = rig.create(target.as_ref().map(|t| match t {
                Pick::Local {} => Pick::Local {},
                _ => pick(None).unwrap(),
            }))
            .await;
            let store = rig.store().await;
            let t = store.begin_turn(TurnRequest { conversation: id, parent: None, expected_version: version, op: TurnOp::Send { content: "q".into(), files: vec![] } }).unwrap();
            let version = store.finish(t.reply, Finish { content: Some(text.into()), thinking: Some("only thought".into()), ..Finish::new(Status::Stopped) }).unwrap();
            let go_on = Op::Continue { content: "go on".into() };
            assert_eq!(code(rig.start(id, Some(t.reply.0), version, go_on).await), Code::ChatNothingToContinue);
            let c = cmds::get(&rig.app, id).await.unwrap();
            assert_eq!((c["messages"].as_array().unwrap().len(), &c["conversation"]["version"]), (2, &json!(version)), "nothing was saved");
        }
    }
    server.nobody_comes().await;
}

/// A line that never ends would fill the memory.
#[tokio::test]
async fn a_line_without_an_end_is_given_up_and_the_words_before_it_stay() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    let (id, version) = rig.create(pick(None)).await;
    let t = rig.send(id, None, version, "q").await;
    let mut conn = server.next().await;
    conn.begin().await;
    conn.say(json!({ "content": "kept" })).await;
    rig.event().await;
    // a long line that ends is fine
    conn.raw(&format!("data: {}\n\n", json!({ "choices": [{ "delta": { "content": "!" } }], "more": "x".repeat(7 << 20) }))).await;
    assert_eq!(rig.event().await.1["delta"], "!");
    let endless = tokio::spawn(async move {
        let mut sent = 0usize;
        while conn.tcp.write_all(&[b'x'; 65536]).await.is_ok() {
            sent += 65536;
        }
        sent
    });
    let done = rig.done(&t["request"]).await;
    assert_eq!((&done["error"]["code"], &done["status"]), (&json!("chat_service_answer"), &json!("failed")));
    assert_eq!(rig.thread(id).await[1]["content"], "kept!");
    let sent = timeout(SOON, endless).await.expect("the connection is dropped").unwrap();
    assert!(sent < 64 << 20, "it was read no further: {sent}");
}

#[tokio::test]
async fn files_are_sent_from_the_saved_copies() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    let (id, version) = rig.create(pick(None)).await;
    let new = |name: &str, mime: &str, bytes: &[u8]| TurnFile::New { name: name.into(), mime: mime.into(), bytes: bytes.into() };
    let with = |files| Op::Send { content: "look".into(), files };
    // refused before anything is saved
    assert_eq!(code(rig.start(id, None, version, with(vec![new("a.pdf", "application/pdf", b"%PDF")])).await), Code::ChatAttachmentType);
    // a picture over the limit gets its own error, not the generic size one (issue #781): the name, its size and the
    // 10 MB picture limit, so the sentence can say which picture and what to do about it
    let over = rig.start(id, None, version, with(vec![new("a.png", "image/png", &vec![0; 10_000_001])])).await.unwrap_err();
    assert_eq!(over.code, Code::ChatImageTooLarge);
    assert_eq!((over.params["name"].as_str(), over.params["size"].as_u64(), over.params["limit"].as_u64()), (Some("a.png"), Some(10_000_001), Some(10_000_000)));
    assert!(rig.thread(id).await.is_empty());

    let t = rig.start(id, None, version, with(vec![new("p.jpg", "", b"\xff\xd8pic"), new("n.txt", "text/plain", b"notes")])).await.unwrap();
    let parts = json!([
        { "type": "text", "text": "look" },
        { "type": "image_url", "image_url": { "url": "data:image/jpeg;base64,/9hwaWM=" } },
        { "type": "text", "text": "[File: n.txt (5 bytes)]\nnotes\n" },
    ]);
    let mut conn = server.next().await;
    assert_eq!(conn.body["messages"][0]["content"], parts);
    conn.begin().await;
    conn.say(json!({ "content": "seen" })).await;
    conn.end("stop").await;
    let done = rig.done(&t["request"]).await;
    // the next turn has them again; an edit keeps the picture by its hash
    let t = rig.send(id, t["reply"].as_i64(), done["version"].as_i64().unwrap(), "more").await;
    let conn = server.next().await;
    assert_eq!(conn.body["messages"][0]["content"], parts);
    conn.answer("500 Oops", "").await;
    let done = rig.done(&t["request"]).await;
    let first = &rig.thread(id).await[0];
    let keep = TurnFile::Reuse { message: MessageId(first["id"].as_i64().unwrap()), hash: first["files"][0]["hash"].as_str().unwrap().into() };
    let t = rig.start(id, None, done["version"].as_i64().unwrap(), Op::Edit { content: "".into(), files: vec![keep] }).await.unwrap();
    let conn = server.next().await;
    assert_eq!(conn.body["messages"], json!([{ "role": "user", "content": [parts[1]] }]));
    conn.answer("500 Oops", "").await;
    rig.done(&t["request"]).await;

    // a model of this PC that reads text only refuses a picture; the question is then not sent again with a later one
    rig.run_local(&server, "llama_cpp");
    let v = cmds::set_target(&rig.app, id, Pick::Local {}).await.unwrap();
    let t = rig.start(id, None, v["version"].as_i64().unwrap(), Op::Edit { content: "see".into(), files: vec![new("p.png", "image/png", b"pic")] }).await.unwrap();
    // the model is asked whether it can see; that is all that goes to it
    let asked = server.next().await;
    assert!(asked.head.starts_with("GET ") && asked.body.is_null());
    drop(asked);
    let done = rig.done(&t["request"]).await;
    assert_eq!((&done["error"]["code"], &done["status"], &done["sent"]), (&json!("chat_vision_required"), &json!("refused"), &json!(false)));
    assert_eq!(rig.thread(id).await[0]["status"], "refused");
    server.nobody_comes().await;
}

/// Issue #781's other limit: every picture in a conversation is within its own 10 MB limit, but the pictures the
/// conversation keeps are sent again with every turn, so a later turn is over the gateway's body limit. It is refused
/// before it leaves, as image history and not as one too-large file, with the gateway's own number and the pictures that
/// fill it. The gateway's own check stays; this only gives the earlier, more useful refusal.
#[tokio::test]
async fn a_conversation_whose_pictures_overfill_one_request_is_refused_as_image_history() {
    let (mut rig, server) = (rig(), Server::new().await);
    // A vision model with its projector in this test's own library, so pictures are allowed on the local route.
    let lib = rig.dir.path().join("lib");
    let folder = lib.join("models").join("qwen").join("vision").join("main");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("Vision.gguf"), gguf_header("qwen3vl")).unwrap();
    std::fs::write(folder.join("mmproj-F16.gguf"), gguf_header("clip")).unwrap();
    rig.app.settings.lock().unwrap().active_library = Some(lib);
    rig.run_local(&server, "llama_cpp");
    {
        let mut inst = rig.app.instance.lock().unwrap();
        inst.repo = "qwen/vision".into();
        inst.file = "Vision.gguf".into();
    }
    // LAN mode's own body limit setting makes the test small: the default 64 MiB and the local 64 MiB are unchanged.
    {
        let mut s = rig.app.settings.lock().unwrap();
        s.remote.enabled = true;
        s.remote.max_body_mib = 1;
        s.remote.access_key = Some("made-up-access-key-0123456789".into());
    }
    let (id, version) = rig.create(Some(Pick::Local {})).await;
    let photo = |name: &str| TurnFile::New { name: name.into(), mime: "image/png".into(), bytes: vec![7u8; 400_000] };
    let with = |content: &str, files| Op::Send { content: content.into(), files };

    // One 400 KiB picture is 533 KiB of base64: the first turn fits in 1 MiB and reaches the gateway.
    let t = rig.start(id, None, version, with("first", vec![photo("a.png")])).await.unwrap();
    drop(server.next().await); // the vision probe's challenge; an unanswered probe is unknown, never a refusal
    let mut conn = server.next_local().await;
    assert_eq!(conn.body["messages"][0]["content"][0]["type"], "text");
    conn.begin().await;
    conn.say(json!({ "content": "seen" })).await;
    conn.end("stop").await;
    let done = rig.done(&t["request"]).await;
    assert_eq!((&done["status"], &done["error"]), (&json!("done"), &Value::Null));

    // The next turn sends the first picture again with the new one: over 1 MiB, refused before the gateway gets it.
    let parent = t["reply"].as_i64();
    let version = done["version"].as_i64().unwrap();
    let t = rig.start(id, parent, version, with("second", vec![photo("b.png")])).await.unwrap();
    drop(server.next().await); // the vision probe; no chat request may follow it
    let done = rig.done(&t["request"]).await;
    assert_eq!((&done["status"], &done["sent"]), (&json!("refused"), &json!(false)));
    assert_eq!(done["error"]["code"], "chat_image_history");
    assert_eq!(done["error"]["params"]["limit"], json!(1 << 20));
    assert_eq!(done["error"]["params"]["pictures"], json!(2));
    assert_eq!(done["error"]["params"]["bytes"], json!(800_000));
    assert!(done["error"]["params"]["size"].as_u64().unwrap() > 1 << 20, "the whole request is over the limit: {}", done["error"]);
    assert_eq!(rig.thread(id).await.last().unwrap()["status"], "refused");
    server.nobody_comes().await;
}

/// Of a long document the pages that were chosen go out, and its whole text stays with the message for the next question.
#[tokio::test]
async fn a_text_that_is_only_kept_is_saved_and_not_sent() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    let (id, version) = rig.create(pick(None)).await;
    let text = |name: &str, mime: &str, bytes: Vec<u8>| TurnFile::New { name: name.into(), mime: mime.into(), bytes };
    // longer than a text that is sent may be
    let files = vec![text("r.pdf.txt", "text/plain; plinth=kept", vec![b'k'; 5_000_000]), text("r.pdf p. 3.txt", "text/plain", b"page 3".to_vec())];
    let t = rig.start(id, None, version, Op::Send { content: "sum up".into(), files }).await.unwrap();
    let mut conn = server.next().await;
    assert_eq!(conn.body["messages"][0]["content"], json!([{ "type": "text", "text": "sum up" }, { "type": "text", "text": "[File: r.pdf p. 3.txt (6 bytes)]\npage 3\n" }]));
    conn.begin().await;
    conn.say(json!({ "content": "done" })).await;
    conn.end("stop").await;
    rig.done(&t["request"]).await;
    let saved = &rig.thread(id).await[0]["files"][0];
    assert_eq!((&saved["mime"], &saved["size"]), (&json!("text/plain; plinth=kept"), &json!(5_000_000)));
}

/// Whatever is asked later goes by the saved files: a text that was only kept still stays here, also in an import, and a long one that was
/// added when only its first 256,000 bytes went out goes out whole.
#[tokio::test]
async fn later_requests_have_saved_texts_whole_and_kept_ones_not_at_all() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    let (id, version) = rig.create(pick(None)).await;
    let store = rig.store().await;
    let text = |name: &str, mime: &str, bytes: String| TurnFile::New { name: name.into(), mime: mime.into(), bytes: bytes.into() };
    let long = format!("{}the end", "x".repeat(300_000));
    let files = vec![text("r.pdf.txt", "text/plain; plinth=kept", "only kept".into()), text("log.txt", "text/plain", long.clone())];
    let t = store.begin_turn(TurnRequest { conversation: id, parent: None, expected_version: version, op: TurnOp::Send { content: "q".into(), files } }).unwrap();
    store.finish(t.reply, Finish { content: Some("a".into()), ..Finish::new(Status::Done) }).unwrap();
    let copy = store.import_json(store.export_json(id).unwrap().as_bytes()).unwrap().id;
    cmds::set_target(&rig.app, copy, pick(None).unwrap()).await.unwrap();

    let want = json!([{ "type": "text", "text": "q" }, { "type": "text", "text": format!("[File: log.txt (300007 bytes)]\n{long}\n") }]);
    for id in [id, copy] {
        let (question, reply) = (rig.thread(id).await[0]["id"].as_i64(), rig.thread(id).await[1]["id"].as_i64());
        for (parent, op) in [(reply, say("more")), (question, Op::Regenerate)] {
            let version = store.get(id).unwrap().version;
            let t = rig.start(id, parent, version, op).await.unwrap();
            let conn = server.next().await;
            assert!(conn.body["messages"][0]["content"] == want, "{:.300}", conn.body);
            conn.answer("500 Oops", "").await;
            rig.done(&t["request"]).await;
        }
    }
}

/// Some models refuse a request in which two questions follow each other, and a reply that failed leaves just that behind.
#[tokio::test]
async fn questions_without_an_answer_between_them_are_sent_as_one() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    let (id, mut version) = rig.create(pick(None)).await;
    let file = |name: String, bytes: &[u8]| TurnFile::New { name, mime: "".into(), bytes: bytes.into() };
    let texts = |n: std::ops::Range<i32>| n.map(|i| file(format!("{i}.txt"), b"x")).collect::<Vec<_>>();
    let part = |i: i32| json!({ "type": "text", "text": format!("[File: {i}.txt (1 bytes)]\nx\n") });
    let picture = json!({ "type": "image_url", "image_url": { "url": "data:image/png;base64,cGlj" } });
    // each fails before it says a word, except the last
    let steps = [
        ("one", vec![], json!("one")),
        ("two", vec![], json!("one\n\ntwo")),
        ("", vec![file("p.png".into(), b"pic")], json!([{ "type": "text", "text": "one\n\ntwo" }, picture])),
        ("three", texts(0..5), json!([{ "type": "text", "text": "one\n\ntwo\n\nthree" }, picture, part(0), part(1), part(2), part(3), part(4)])),
        ("four", texts(5..10), json!([{ "type": "text", "text": "one\n\ntwo\n\nthree\n\nfour" }, picture, part(0), part(1), part(2), part(3), part(4), part(5), part(6), part(7), part(8), part(9)])),
    ];
    let (count, mut parent) = (steps.len(), None);
    for (i, (content, files, want)) in steps.into_iter().enumerate() {
        let t = rig.start(id, parent, version, Op::Send { content: content.into(), files }).await.unwrap();
        let mut conn = server.next().await;
        assert_eq!(conn.body["messages"], json!([{ "role": "user", "content": want }]));
        if i + 1 < count {
            conn.answer("500 Oops", "").await;
        } else {
            conn.begin().await;
            conn.say(json!({ "content": "at last" })).await;
            conn.end("stop").await;
        }
        (version, parent) = (rig.done(&t["request"]).await["version"].as_i64().unwrap(), t["reply"].as_i64());
    }
    let saved: Vec<_> = rig.thread(id).await.iter().filter(|m| m["role"] == "user").map(|m| (m["content"].clone(), m["files"].as_array().unwrap().len())).collect();
    assert_eq!(saved, [(json!("one"), 0), (json!("two"), 0), (json!(""), 1), (json!("three"), 5), (json!("four"), 5)], "what is saved stays as it was written");
}

/// The first question has nothing but a file, and one that was refused stays out.
#[tokio::test]
async fn a_file_alone_gets_no_empty_line_and_a_refused_question_is_not_joined() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.run_local(&server, "llama_cpp");
    let (id, version) = rig.create(Some(Pick::Local {})).await;
    let file = |name: &str| vec![TurnFile::New { name: name.into(), mime: "".into(), bytes: b"x".into() }];
    let t = rig.start(id, None, version, Op::Send { content: "".into(), files: file("a.txt") }).await.unwrap();
    server.next_local().await.answer("500 Oops", "").await;
    let done = rig.done(&t["request"]).await;
    let t = rig.start(id, t["reply"].as_i64(), done["version"].as_i64().unwrap(), Op::Send { content: "a picture".into(), files: file("p.png") }).await.unwrap();
    drop(server.next().await); // the model is asked whether it can see
    let done = rig.done(&t["request"]).await;
    assert_eq!(done["status"], "refused");
    rig.send(id, t["reply"].as_i64(), done["version"].as_i64().unwrap(), "what is it?").await;
    let conn = server.next_local().await;
    assert_eq!(conn.body["messages"], json!([{ "role": "user", "content": [{ "type": "text", "text": "what is it?" }, { "type": "text", "text": "[File: a.txt (1 bytes)]\nx\n" }] }]));
}

#[tokio::test]
async fn a_failed_write_neither_loses_nor_doubles_a_word() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    let (id, version) = rig.create(pick(None)).await;
    let t = rig.send(id, None, version, "q").await;
    let mut conn = server.next().await;
    conn.begin().await;
    conn.say(json!({ "content": "one " })).await;
    rig.event().await;
    rig.app.chats.failing_writes.store(1, SeqCst);
    conn.say(json!({ "content": "two " })).await;
    rig.event().await;
    assert_eq!(rig.app.chats.failing_writes.load(SeqCst), 0, "that write failed");
    // the stream is quiet now, and what waits is written without any new word: another reader of the file sees it
    until(|| rig.on_disk("one two ")).await;
    conn.say(json!({ "content": "three" })).await;
    rig.event().await;
    assert_eq!(rig.thread(id).await[1]["content"], "one two three", "while it is still being written");
    // the last write fails as well: the page hears it at once, and the reply is saved a little later
    rig.app.chats.failing_ends.store(1, SeqCst);
    conn.end("stop").await;
    let done = rig.done(&t["request"]).await;
    assert_eq!((&done["save_error"]["code"], &done["version"]), (&json!("chat_store_busy"), &Value::Null));
    let (name, saved) = rig.event().await;
    assert_eq!((name.as_str(), &saved["reply"], &saved["conversation"]), ("chats://saved", &t["reply"], &json!(id)));
    let c = cmds::get(&rig.app, id).await.unwrap();
    assert_eq!((&c["messages"][1]["content"], &c["messages"][1]["status"], &c["conversation"]["version"]), (&json!("one two three"), &json!("done"), &saved["version"]));
}

#[tokio::test]
async fn one_reply_at_a_time_and_only_from_what_the_page_shows() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    let (id, version) = rig.create(pick(None)).await;
    assert_eq!(code(rig.start(id, None, version - 1, say("q")).await), Code::ChatChanged);
    let t = rig.send(id, None, version, "q").await;
    assert_eq!(code(rig.start(id, None, t["version"].as_i64().unwrap(), say("q")).await), Code::ChatBusy);
    let c = cmds::get(&rig.app, id).await.unwrap();
    assert_eq!(c["running"], json!({ "request": t["request"], "reply": t["reply"] }), "a page that was reloaded can stop it");
    let conn = server.next().await;
    // deleting the conversation stops what is written in it
    cmds::delete(&rig.app, id).await.unwrap();
    assert_eq!(rig.done(&t["request"]).await["status"], "stopped");
    conn.closed().await;
    let (id, version) = rig.create(None).await;
    assert_eq!(code(rig.start(id, None, version, say("q")).await), Code::ChatNoTarget);
    assert_eq!(code(rig.start(ConversationId(999), None, 1, say("q")).await), Code::ChatNotFound);
}

#[tokio::test]
async fn deleting_an_answer_stops_it_and_deleting_another_version_does_not() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    let (id, version) = rig.create(pick(None)).await;
    let t = rig.send(id, None, version, "q").await;
    let mut conn = server.next().await;
    conn.begin().await;
    conn.say(json!({ "content": "a" })).await;
    conn.end("stop").await;
    let v = rig.done(&t["request"]).await["version"].as_i64().unwrap();
    let old = MessageId(t["reply"].as_i64().unwrap());
    let t = rig.start(id, t["user"].as_i64(), v, Op::Regenerate).await.unwrap();
    let conn = server.next().await;
    cmds::delete_message(&rig.app, id, old).await.unwrap();
    assert!(rig.app.chats.running(id).is_some_and(|(r, _)| t["request"] == r.as_str()), "the other version goes on");
    let gone = cmds::delete_message(&rig.app, id, MessageId(t["reply"].as_i64().unwrap())).await.unwrap();
    assert_eq!((&gone["messages"], &gone["undo_ms"]), (&json!(1), &json!(10_000)));
    assert_eq!(rig.done(&t["request"]).await["status"], "stopped");
    conn.closed().await;
}

#[tokio::test]
async fn what_is_deleted_comes_back_for_a_while_and_then_never() {
    let rig = rig();
    let store = rig.store().await;
    let (a, _) = rig.create(None).await;
    cmds::delete(&rig.app, a).await.unwrap();
    store.undo_delete_conversation(a).unwrap();
    assert!(store.get(a).is_ok());

    let rig = rig_with(|app| app.chats.undo = Duration::from_millis(400));
    let store = rig.store().await;
    let (b, _) = rig.create(None).await;
    store.rename(b, "gone for good").unwrap();
    assert!(rig.on_disk("gone for good"));
    cmds::delete(&rig.app, b).await.unwrap();
    until(|| !rig.on_disk("gone for good")).await;
    assert_eq!(store.undo_delete_conversation(b), Err(Error::NotFound));
}

/// Quitting and installing an update both come through here.
#[tokio::test]
async fn closing_saves_the_last_words_and_sends_nothing_more() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    let (id, version) = rig.create(pick(None)).await;
    let (waiting, waiting_version) = rig.create(pick(None)).await;
    let t = rig.send(id, None, version, "q").await;
    let mut conn = server.next().await;
    conn.begin().await;
    conn.say(json!({ "content": "the last words" })).await;
    rig.event().await;
    // what the tray, `quit_app`, the installer of an update and the restart of an AppImage all call
    let handle = tauri::Builder::default().any_thread().build(tauri::generate_context!()).unwrap().handle().clone();
    timeout(SOON, crate::real::engine::shutdown(&rig.app, &handle, Leaving::Install)).await.unwrap();
    assert_eq!(rig.done(&t["request"]).await["status"], "stopped");
    conn.closed().await;
    assert_eq!(code(rig.start(waiting, None, waiting_version, say("x")).await), Code::ChatClosing);
    assert_eq!(code(rig.app.chats.temporary()), Code::ChatClosing);
    server.nobody_comes().await;
    {
        // the database is closed: another one can open it, and nothing in it was cut off
        let (store, report) = ChatStore::open(rig.dir.path()).unwrap();
        assert_eq!(report.interrupted, 0);
        let leaf = store.get(id).unwrap().current_leaf.unwrap();
        assert_eq!(store.thread(id, leaf).unwrap()[1].message.content, "the last words");
    }
    // the update was not installed after all
    rig.app.chats.reopen().await;
    let t = rig.send(waiting, None, waiting_version, "x").await;
    server.next().await.answer("500 Oops", "").await;
    rig.done(&t["request"]).await;
}

/// They are nowhere but in memory, so an installer that does not start must not cost them.
#[tokio::test]
async fn temporary_conversations_outlive_an_update_that_was_not_installed_but_not_plinth() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    let c = cmds::create(&rig.app, CreateReq { title: "".into(), target: pick(None), temporary: true, settings: None, tools: None }).await.unwrap();
    let id = ConversationId(c["id"].as_i64().unwrap());
    let t = rig.send(id, None, c["version"].as_i64().unwrap(), "between us").await;
    let mut conn = server.next().await;
    conn.begin().await;
    conn.say(json!({ "content": "and nobody else" })).await;
    rig.event().await;
    let handle = tauri::Builder::default().any_thread().build(tauri::generate_context!()).unwrap().handle().clone();
    timeout(SOON, crate::real::engine::shutdown(&rig.app, &handle, Leaving::Install)).await.unwrap();
    let done = rig.done(&t["request"]).await;
    assert_eq!(done["status"], "stopped");
    conn.closed().await;
    let version = done["version"].as_i64().unwrap();
    assert_eq!(code(rig.start(id, t["reply"].as_i64(), version, say("still there?")).await), Code::ChatClosing);

    rig.app.chats.reopen().await;
    assert_eq!(rig.thread(id).await[1]["content"], "and nobody else");
    let t = rig.send(id, t["reply"].as_i64(), version, "still there?").await;
    let mut conn = server.next().await;
    assert_eq!(conn.contents(), pairs([("user", "between us"), ("assistant", "and nobody else"), ("user", "still there?")]));
    conn.begin().await;
    conn.end("stop").await;
    rig.done(&t["request"]).await;
    let mut folders = vec![rig.dir.path().to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                let bytes = std::fs::read(&path).unwrap_or_default();
                assert!(!["between us", "nobody else"].iter().any(|t| bytes.windows(t.len()).any(|w| w == t.as_bytes())), "{path:?}");
            }
        }
    }

    timeout(SOON, crate::real::engine::shutdown(&rig.app, &handle, Leaving::Quit)).await.unwrap();
    assert_eq!(code(rig.app.chats.of(id).await), Code::ChatNotFound);
    rig.app.chats.reopen().await;
    assert_eq!(code(rig.app.chats.of(id).await), Code::ChatNotFound);
}

#[tokio::test]
async fn closing_does_not_wait_for_ever() {
    let (rig, server) = (rig(), Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    let (id, version) = rig.create(pick(None)).await;
    rig.app.chats.failing_ends.store(usize::MAX, SeqCst);
    rig.send(id, None, version, "q").await;
    timeout(SOON, rig.app.chats.close(Leaving::Quit)).await.expect("it gives up");
}

#[tokio::test]
async fn the_page_learns_how_the_store_opened() {
    let rig = rig();
    let held = ChatStore::open(rig.dir.path()).unwrap();
    let s = rig.app.chats.status(false).await;
    assert_eq!((&s["state"], &s["error"]["code"]), (&json!("failed"), &json!("chat_store_in_use")));
    drop(held);
    assert_eq!(rig.app.chats.status(false).await["state"], "failed", "only a click tries again");
    assert_eq!(rig.app.chats.status(true).await, json!({ "state": "ready", "read_only": false, "preserved": null, "interrupted": 0, "upgraded": false }));

    let rig = self::rig();
    std::fs::create_dir_all(rig.dir.path().join("chat")).unwrap();
    std::fs::write(rig.dir.path().join("chat/chat.db"), vec![b'x'; 8192]).unwrap();
    let s = rig.app.chats.status(false).await;
    assert_eq!(s["state"], "ready");
    assert!(PathBuf::from(s["preserved"].as_str().unwrap()).join("chat.db").is_file(), "{s}");
}

#[tokio::test]
async fn a_temporary_conversation_stays_off_the_disk() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    assert_eq!(code(rig.app.chats.of(ConversationId(TEMPORARY_FROM + 5)).await), Code::ChatNotFound);
    let c = cmds::create(&rig.app, CreateReq { title: "".into(), target: pick(None), temporary: true, settings: None, tools: None }).await.unwrap();
    let id = ConversationId(c["id"].as_i64().unwrap());
    assert!(id.0 >= TEMPORARY_FROM && c["temporary"] == true, "the id says which store it is in");
    let t = rig.send(id, None, c["version"].as_i64().unwrap(), "between us").await;
    let mut conn = server.next().await;
    conn.begin().await;
    conn.say(json!({ "content": "yes" })).await;
    conn.end("stop").await;
    rig.done(&t["request"]).await;
    assert_eq!(rig.thread(id).await[1]["content"], "yes");
    assert!(!rig.dir.path().join("chat").exists());
    assert!(rig.store().await.list(None, 10).unwrap().is_empty());
}

#[tokio::test]
async fn a_conversation_can_be_taken_out_and_brought_back() {
    let rig = rig();
    let store = rig.store().await;
    let target = Target { kind: TargetKind::Local, service_id: None, model: "/m.gguf".into(), instance_alias: Some("m".into()), host: None };
    let c = store.create(NewConversation { title: "a/b: c?".into(), target: Some(target), settings: Value::Null }).unwrap();
    let t = store.begin_turn(TurnRequest { conversation: c.id, parent: None, expected_version: c.version, op: TurnOp::Send { content: "q".into(), files: vec![] } }).unwrap();
    store.finish(t.reply, Finish { content: Some("a".into()), ..Finish::new(Status::Done) }).unwrap();
    let (title, json) = cmds::exported(&rig.app, c.id, Format::Json).await.unwrap();
    assert_eq!(cmds::file_name(&title), "a_b_ c_");
    assert_eq!(cmds::file_name(" .. "), "chat");
    let file = rig.dir.path().join("export.json");
    std::fs::write(&file, json).unwrap();
    let back = cmds::imported(&rig.app, &file).await.unwrap();
    assert_eq!((&back["conversation"]["target"], &back["conversation"]["imported_target"]["model"]), (&Value::Null, &json!("/m.gguf")));
    let (_, md) = cmds::exported(&rig.app, c.id, Format::Markdown).await.unwrap();
    assert!(md.contains("\nq\n") && md.contains("\na\n") && !md.contains("chats.export"), "{md}");
    let export = std::fs::read_to_string(&file).unwrap();
    for (text, want, says) in [
        ("{}".into(), Code::ChatImportNotPlinth, "the import is not a Plinth chat export"),
        (export.replace("\"version\":1", "\"version\":3"), Code::ChatImportVersion, "the import has another format or a newer version"),
        (export.replace("\"version\":1", "\"version\":2"), Code::ChatImportDamaged, "the import was changed"),
        (export[..export.len() - 9].into(), Code::ChatImportDamaged, "the import was cut off or changed"),
    ] {
        std::fs::write(&file, text).unwrap();
        let e = cmds::imported(&rig.app, &file).await.unwrap_err();
        assert_eq!((e.code, &e.params["detail"]), (want, &json!(says)));
    }
    let big = store_error(Error::TooLarge { size: 700, limit: 512 });
    assert_eq!((big.code, big.params["size"].as_u64(), big.params["limit"].as_u64()), (Code::ChatTooLarge, Some(700), Some(512)));
    assert!(big.english().contains("at least"));
}

#[test]
fn a_page_cannot_slip_in_a_history_an_address_or_a_key() {
    let good = json!({ "id": 1, "parent": null, "version": 1, "content": "x", "files": [{ "name": "a", "mime": "", "data": "" }, { "message": 1, "hash": "h" }] });
    assert!(serde_json::from_value::<WriteReq>(good.clone()).is_ok());
    for (field, v) in [("messages", json!([])), ("base_url", json!("http://x")), ("api_key", json!("k")), ("target", json!({}))] {
        let mut bad = good.clone();
        bad[field] = v;
        assert!(serde_json::from_value::<WriteReq>(bad).is_err(), "{field}");
    }
    let pick = |v: Value| serde_json::from_value::<Pick>(v).is_ok();
    assert!(pick(json!({ "kind": "local" })) && pick(json!({ "kind": "service", "key_ref": "r" })));
    assert!(!pick(json!({ "kind": "service", "key_ref": "r", "host": "evil.test" })) && !pick(json!({ "kind": "local", "alias": "x" })));
}

#[tokio::test]
async fn a_request_that_found_no_service_was_not_sent() {
    let (_taken, dead) = Server::dead();
    let handed = AtomicBool::new(false);
    let e = cloud::open(&None, &service(format!("http://{dead}")), &json!({}), &handed).await.unwrap_err();
    assert_eq!((e.code, handed.load(SeqCst)), (Code::ChatServiceUnreachable, false));
}
