//! Pi on the Live engine: the facade of the Live agent bridge (`chats::live_pi`), the Pi-only route to the Live engine and its
//! direct request. A stand-in server plays the Live engine's `/v1/chat/completions`; the synthetic Pi child plays Pi.

use super::pi::{install_fake, workspace};
use super::*;
use crate::real::chats::live_pi;
use crate::real::live::agent::pi as agent_pi;
use crate::real::live::engine::LiveEngine;

/// A harmless process that stands for the Live engine's llama-omni-server: it only has to be alive and have a pid.
fn sleeper() -> std::process::Child {
    std::process::Command::new("node").args(["-e", "setTimeout(()=>{},120000)"]).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).spawn().expect("node is needed by the Pi tests")
}

async fn register_live_engine(rig: &Rig, port: u16) {
    let child = sleeper();
    let pid = child.id();
    *rig.app.live.engine.lock().await = Some(LiveEngine {
        child: Some(child),
        poly: None,
        job: None,
        poly_job: None,
        kind: "llama_cpp",
        pid,
        poly_pid: None,
        port,
        poly_port: None,
        exe: "llama-omni-server.exe".into(),
        model: "F:/models/MiniCPM-o-5_5-Q4_K_M.gguf".into(),
        poly_log: None,
        server_log: None,
        temp_dir: rig.dir.path().join("live-tmp"),
        params: json!({ "context": 32768 }),
        generation: 7,
        voice_root: None,
        voice_id: None,
    });
}

fn port_of(server: &Server) -> u16 {
    server.addr.rsplit(':').next().unwrap().parse().unwrap()
}

struct Events {
    rx: UnboundedReceiver<(String, Value)>,
}

fn emitter() -> (live_pi::Emit, Events) {
    let (tx, rx) = unbounded_channel();
    (Arc::new(move |e, v| drop(tx.send((e.to_string(), v)))), Events { rx })
}

impl Events {
    async fn done(&mut self, request: &str) -> Value {
        loop {
            let (name, v) = timeout(SOON, self.rx.recv()).await.expect("an event").expect("the channel stays open");
            if name == "chat://delta" && v["id"] == request && v["done"] == true {
                return v;
            }
        }
    }

    async fn tool(&mut self, request: &str, status: &str) -> Value {
        loop {
            let (name, v) = timeout(SOON, self.rx.recv()).await.expect("an event").expect("the channel stays open");
            if name == "chat://tool" && v["id"] == request && v["call"]["status"] == status {
                return v["call"].clone();
            }
        }
    }
}

fn quiet() -> live_pi::Log {
    Arc::new(|_| {})
}

async fn live_target(rig: &Rig) -> plinth_chatstore::Target {
    live_pi::local_target(&agent_pi::live_instance(&rig.app).await.expect("the Live engine is registered"))
}

#[tokio::test]
async fn a_pi_turn_on_the_live_engine_goes_straight_to_it_with_tools_and_asks_before_acting() {
    let rig = rig_with(|app| {
        app.ui.lock().unwrap()["pi_full_default"] = json!(true);
    });
    install_fake(&rig);
    let live = Server::new().await;
    register_live_engine(&rig, port_of(&live)).await;
    let ws = workspace(&rig, "ws-live");
    let target = live_target(&rig).await;
    let conversation = live_pi::conversation(&rig.app, &ws, target.clone(), "Live: look", None, false).await.unwrap();

    // the conversation is Pi mode in the agent folder; the machine's full-access default did not reach it
    let c = cmds::get(&rig.app, ConversationId(conversation)).await.unwrap();
    let own = super::super::own::Own::read(&rig.store().await.get(ConversationId(conversation)).unwrap().settings);
    assert_eq!(own.mode(), super::super::own::ChatMode::Pi);
    assert_eq!(own.pi_permission(), super::super::own::PiPermission::Ask, "pi_full_default does not apply: the permission is set explicitly");
    assert_eq!(own.workspace(), Some(ws.to_string_lossy().as_ref()));
    assert!(own.pi_tools_enabled());
    assert_eq!(c["conversation"]["target"]["instance_alias"], "plinth-live");

    // one turn: the request reaches the Live engine directly (no gateway proof, no proxy), with the allowed tool only
    let model_task = tokio::spawn(async move {
        let mut conn = live.next().await;
        assert!(conn.head.starts_with("POST /v1/chat/completions HTTP/1.1"), "{}", conn.head);
        assert!(!conn.head.to_ascii_lowercase().contains("authorization"), "nothing of Plinth's capability goes to the engine: {}", conn.head);
        assert_eq!(conn.body["model"], "plinth-live");
        let names: Vec<&str> = conn.body["tools"].as_array().expect("tools are forwarded").iter().map(|t| t["function"]["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["read"], "only the tools this conversation allows");
        conn.begin().await;
        conn.say(json!({ "content": "live-ok" })).await;
        conn.end("stop").await;
    });
    let (emit, mut events) = emitter();
    let started = live_pi::send(&rig.app, conversation, "model-tools:look".into(), false, emit, quiet()).await.unwrap();
    let done = events.done(&started.request).await;
    model_task.await.unwrap();
    assert_eq!(done["status"], "done", "{done}");
    let thread = rig.thread(ConversationId(conversation)).await;
    assert_eq!(thread[1]["content"], "live-ok");
    rig.app.chats.close(Leaving::Quit).await;
}

#[tokio::test]
async fn a_changed_conversation_is_not_reused_and_a_pi_turn_refuses_to_run_with_more_than_ask() {
    let rig = rig();
    let live = Server::new().await;
    register_live_engine(&rig, port_of(&live)).await;
    let ws = workspace(&rig, "ws-reuse");
    let target = live_target(&rig).await;
    let first = live_pi::conversation(&rig.app, &ws, target.clone(), "a", None, false).await.unwrap();
    assert_eq!(live_pi::conversation(&rig.app, &ws, target.clone(), "a", Some(first), false).await.unwrap(), first, "same folder, same target, still ask: reused");
    let other = workspace(&rig, "ws-other");
    assert_ne!(live_pi::conversation(&rig.app, &other, target.clone(), "a", Some(first), false).await.unwrap(), first, "another folder is another conversation");

    // the user switched the conversation to full access in the chat page
    let store = rig.store().await;
    let id = ConversationId(first);
    let mut own = super::super::own::Own::read(&store.get(id).unwrap().settings);
    own.pi_permission = super::super::own::PiPermission::Full;
    store.set_settings(id, &own.json()).expect("settings can be changed");
    let (emit, _events) = emitter();
    let refused = live_pi::send(&rig.app, first, "hello".into(), false, emit, quiet()).await.err().expect("refused");
    assert_eq!(refused.code, Code::PiFailed, "the bridge never runs a conversation that is not on ask");
    assert_ne!(live_pi::conversation(&rig.app, &ws, target, "a", Some(first), false).await.unwrap(), first, "and does not reuse it either");
}

#[tokio::test]
async fn ordinary_chat_never_reaches_the_live_engine_and_a_replaced_engine_is_refused() {
    let rig = rig();
    let live = Server::new().await;
    register_live_engine(&rig, port_of(&live)).await;
    let target = live_target(&rig).await;
    // the ordinary route knows only the model that runs in Plinth
    let refused = turn::route(&rig.app, &target).await.err().expect("refused");
    assert_eq!(refused.code, Code::ChatModelChanged);
    assert!(matches!(turn::route_pi(&rig.app, &target).await, Ok(turn::Route::Local(_))), "the Pi route takes it");
    // a conversation made for another start of the engine (another model file) no longer matches
    let mut changed = target.clone();
    changed.model = "plinth-live/other.gguf".into();
    assert_eq!(turn::route_pi(&rig.app, &changed).await.err().expect("refused").code, Code::ChatModelChanged);
    // the engine goes away: nothing is sent
    *rig.app.live.engine.lock().await = None;
    assert_eq!(turn::route_pi(&rig.app, &target).await.err().expect("refused").code, Code::ChatModelChanged);
    live.nobody_comes().await;
}

#[tokio::test]
async fn pi_on_the_live_engine_without_tools_fails_instead_of_chatting() {
    let rig = rig();
    install_fake(&rig);
    let live = Server::new().await;
    register_live_engine(&rig, port_of(&live)).await;
    let ws = workspace(&rig, "ws-notools");
    let target = live_target(&rig).await;
    let own = super::super::own::Own { mode: super::super::own::ChatMode::Pi, workspace: Some(ws.to_string_lossy().into_owned()), pi_tools: Some(false), ..Default::default() };
    let store = rig.store().await;
    let created = store.create(NewConversation { title: "t".into(), target: Some(target), settings: own.json() }).unwrap();
    let (emit, _events) = emitter();
    let refused = live_pi::send(&rig.app, created.id.0, "hello".into(), false, emit, quiet()).await.err().expect("refused");
    assert_eq!(refused.code, Code::PiTargetUnsupported, "Pi on the Live engine never runs as plain chat");
    live.nobody_comes().await;
}

#[tokio::test]
async fn a_call_that_waits_is_answered_through_the_facade_and_a_stop_denies_it() {
    let rig = rig();
    install_fake(&rig);
    let live = Server::new().await;
    register_live_engine(&rig, port_of(&live)).await;
    let ws = workspace(&rig, "ws-decide");
    let target = live_target(&rig).await;
    let conversation = live_pi::conversation(&rig.app, &ws, target, "Live: decide", None, false).await.unwrap();
    let (emit, mut events) = emitter();
    let started = live_pi::send(&rig.app, conversation, "TOOLCONFIRM".into(), false, emit, quiet()).await.unwrap();
    let call = events.tool(&started.request, "awaiting").await;
    assert_eq!(call["server"], "file");
    let seq = call["seq"].as_i64().unwrap();
    live_pi::decide(&rig.app, conversation, &started.request, seq, true).unwrap();
    let running = events.tool(&started.request, "running").await;
    assert_eq!(running["seq"], call["seq"]);
    let done = events.done(&started.request).await;
    assert_eq!(done["status"], "done", "{done}");
    assert!(live_pi::decide(&rig.app, conversation, &started.request, seq, true).is_err(), "a call is answered once");

    // the second turn: stopped while the call waits
    let (emit, mut events) = emitter();
    let again = live_pi::send(&rig.app, conversation, "TOOLCONFIRM".into(), false, emit, quiet()).await.unwrap();
    let waiting = events.tool(&again.request, "awaiting").await;
    assert!(waiting["seq"].is_i64());
    assert!(live_pi::cancel(&rig.app, &again.request));
    let stopped = events.done(&again.request).await;
    assert_eq!(stopped["status"], "stopped", "{stopped}");
    rig.app.chats.close(Leaving::Quit).await;
}

#[tokio::test]
async fn the_live_chat_endpoint_is_probed_once_per_engine_and_a_missing_one_says_why() {
    // an engine build without the endpoint: 404 -> not usable, with the reason
    let old = Server::new().await;
    let old_port = port_of(&old);
    let probe = tokio::spawn(async move { agent_pi::probe_live_chat(old_port, 4_000_001).await });
    let conn = old.next().await;
    assert_eq!(conn.body["max_tokens"], 1);
    assert!(conn.body["tools"].is_array(), "the probe carries a tool: only an engine that takes tools passes");
    conn.answer("404 Not Found", "").await;
    let why = probe.await.unwrap().err().expect("not usable");
    assert!(why.contains("no chat endpoint"), "{why}");

    // an engine with it: 200 with choices, asked once; the answer is remembered for that engine process
    let new = Server::new().await;
    let new_port = port_of(&new);
    let probe = tokio::spawn(async move { (agent_pi::probe_live_chat(new_port, 4_000_002).await, agent_pi::probe_live_chat(new_port, 4_000_002).await) });
    let conn = new.next().await;
    conn.answer("200 OK", &json!({ "choices": [{ "message": { "role": "assistant", "content": "k" }, "finish_reason": "length" }] }).to_string()).await;
    let (first, second) = probe.await.unwrap();
    assert!(first.is_ok() && second.is_ok());
    new.nobody_comes().await;
}

#[tokio::test]
async fn pi_picks_the_live_model_then_a_running_local_model_and_otherwise_says_why() {
    let rig = rig();
    // nothing runs
    let reason = agent_pi::choose_model(&rig.app).await.err().expect("no model");
    assert_eq!(reason.0, "pi_no_model");
    // a local model runs and the Live engine is absent: the local one
    let local = Server::new().await;
    rig.run_local(&local, "llama_cpp");
    rig.app.instance.lock().unwrap().ctx = 16384;
    let chosen = agent_pi::choose_model(&rig.app).await.expect("the local model");
    assert!(!chosen.live);
    rig.app.instance.lock().unwrap().ctx = 4096;
    assert_eq!(agent_pi::choose_model(&rig.app).await.err().expect("too small").0, "pi_context_small");

    // the Live engine without the endpoint falls back to the local model
    rig.app.instance.lock().unwrap().ctx = 16384;
    let live = Server::new().await;
    let live_port = port_of(&live);
    register_live_engine(&rig, live_port).await;
    let app = rig.app.clone();
    let choose = tokio::spawn(async move { agent_pi::choose_model(&app).await });
    live.next().await.answer("404 Not Found", "").await;
    let chosen = choose.await.unwrap().expect("falls back to the local model");
    assert!(!chosen.live);

    // and with neither, the reason names the endpoint
    *rig.app.instance.lock().unwrap() = Instance::stopped();
    let app = rig.app.clone();
    let choose = tokio::spawn(async move { agent_pi::choose_model(&app).await });
    let reason = choose.await.unwrap().err().expect("not ready");
    assert_eq!(reason.0, "pi_endpoint_missing");
    assert!(reason.1.contains("no chat endpoint"), "{}", reason.1);
}
