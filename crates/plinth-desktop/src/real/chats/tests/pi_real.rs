//! Env-gated end-to-end check with the official Pi executable, a real CPU llama-server and the real local gateway.
//! Not run in normal CI (needs the downloaded binary and model); run with:
//!   set PLINTH_PI_EXE=F:/Workspace/plinth/tmp/pi/pi-win/pi.exe
//!   set PLINTH_PI_MODEL=F:/Workspace/plinth/tmp/chat6e-work/models/qwen3-0.6b/Qwen3-0.6B-Q8_0.gguf
//!   set PLINTH_LLAMA_SERVER=F:/llama.cpp/llama.cpp-hub/llamacpp/llama-b9670-bin-win-cpu-x64/llama-server.exe
//!   cargo test -p plinth-desktop --lib real::chats::tests::pi_real:: -- --ignored --nocapture --test-threads=1
//! With `PLINTH_PI_COMPONENT_LIB=<temp library root>` instead of `PLINTH_PI_EXE`, the test downloads/installs the pinned
//! Pi component through the component backend and wires the executable from the library (the same path the app uses).

use super::*;
use super::super::own::{ChatMode, Own, Params};
use super::super::cmds::{DecideReq, UndoPiReq};
use crate::real::chats::Leaving;
use std::num::NonZeroU32;
use plinth_engines::gateway::{ActiveBackend, Gateway, GatewayConfig};
use plinth_engines::job::JobObject;
use plinth_engines::EngineId;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

#[cfg(test)]
fn raw_http_sync(port: u16, request: &str) -> String {
    use std::io::{Read, Write};
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    let mut buf = Vec::new();
    let mut part = [0u8; 4096];
    loop {
        match stream.read(&mut part) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                buf.extend_from_slice(&part[..n]);
                if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

/// Whether the process is gone. Windows asks the process object; Linux checks `/proc/<pid>` because
/// `job::process_alive` is a Windows-only check and answers `true` everywhere else.
fn process_gone(pid: u32) -> bool {
    #[cfg(windows)]
    {
        !plinth_engines::job::process_alive(pid)
    }
    #[cfg(target_os = "linux")]
    {
        !std::path::Path::new(&format!("/proc/{pid}")).exists()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = pid;
        false
    }
}

fn newest_session_file(data_dir: &Path) -> Option<PathBuf> {
    let mut found: Option<(std::time::SystemTime, PathBuf)> = None;
    let Ok(dirs) = std::fs::read_dir(data_dir.join("pi")) else { return None };
    for dir in dirs.flatten() {
        let path = dir.path().join("sessions").join("rebuild.jsonl");
        if let Ok(meta) = std::fs::metadata(&path) {
            let modified = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
            if found.as_ref().is_none_or(|(t, _)| modified > *t) {
                found = Some((modified, path));
            }
        }
    }
    found.map(|(_, p)| p)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs official pi.exe + a real CPU llama-server + model (PLINTH_PI_EXE, PLINTH_PI_MODEL, PLINTH_LLAMA_SERVER)"]
async fn real_pi_v1_12_cpu_model_round_trip_stop_reopen_and_capability() {
    let component_lib = std::env::var_os("PLINTH_PI_COMPONENT_LIB").map(PathBuf::from);
    let exe = if let Some(lib_root) = component_lib.clone() {
        std::fs::create_dir_all(&lib_root).unwrap();
        let root = lib_root.clone();
        let status = tokio::task::spawn_blocking(move || {
            let lib = plinth_engines::Library::new(root);
            plinth_engines::pi_component::install(&lib, &plinth_engines::NoProgress, &plinth_engines::pi_component::InstallOptions::default())
        })
        .await
        .expect("install task runs")
        .expect("the pinned Pi component downloads, verifies and installs");
        assert!(status.installed, "component status after install: {status:?}");
        status.exe.expect("installed component has an executable")
    } else {
        PathBuf::from(std::env::var("PLINTH_PI_EXE").expect("PLINTH_PI_EXE or PLINTH_PI_COMPONENT_LIB"))
    };
    let model_path = PathBuf::from(std::env::var("PLINTH_PI_MODEL").expect("PLINTH_PI_MODEL"));
    let llama = PathBuf::from(std::env::var("PLINTH_LLAMA_SERVER").expect("PLINTH_LLAMA_SERVER"));
    assert!(exe.is_file() && model_path.is_file() && llama.is_file());

    let port = free_port();
    let mut cmd = Command::new(&llama);
    cmd.args([
        "-m", model_path.to_string_lossy().as_ref(),
        "--host", "127.0.0.1",
        "--port", &port.to_string(),
        "--alias", "m",
        "-c", "8192",
        "-t", "4",
        "-ngl", "0",
        "--no-webui",
        "--chat-template-kwargs", "{\"enable_thinking\":false}",
    ]);
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let llama_job = Arc::new(JobObject::new().unwrap());
    let mut llama_child = llama_job.spawn(&mut cmd, 0x0800_0000).expect("llama-server starts");
    let cleanup_llama = |job: Arc<JobObject>, child: &mut std::process::Child| {
        let _ = job.terminate();
        let _ = child.wait();
    };

    let rig = rig_with(|app| app.instance.lock().unwrap().ctx = 8192);
    let health_client = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(2)).build().unwrap();
    let ready = tokio::time::timeout(Duration::from_secs(120), async {
        loop {
            if let Ok(r) = health_client.get(format!("http://127.0.0.1:{port}/health")).send().await {
                if r.status().is_success() && r.json::<Value>().await.is_ok_and(|v| v["status"] == "ok") {
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    })
    .await;
    if ready.is_err() {
        cleanup_llama(llama_job, &mut llama_child);
        panic!("llama-server did not become healthy on port {port}");
    }

    let token = crate::real::hub::local_token().expect("local token in tests");
    let gw = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), local_token: Some(token), ..Default::default() }).await.expect("gateway starts");
    gw.set_backend(Some(ActiveBackend { port, alias: "m".into(), native_messages: false, engine: Some(EngineId::LlamaCpp) }));
    *rig.app.gateway_addr.lock().unwrap() = gw.addr().to_string();
    *rig.app.instance.lock().unwrap() = crate::real::state::Instance {
        state: "running",
        name: "CPU model".into(),
        repo: "local/pi".into(),
        file: "model.gguf".into(),
        alias: "m".into(),
        engine: "llama_cpp".into(),
        ctx: 8192,
        pid: llama_child.id(),
        instance_id: "real-pi-e2e".into(),
        ..crate::real::state::Instance::stopped()
    };
    if let Some(lib_root) = &component_lib {
        // Startup/library wiring: resolve the installed executable from the library and hand it to the Pi host.
        rig.app.settings.lock().unwrap().active_library = Some(lib_root.clone());
        assert!(rig.app.chats.refresh_pi_executable(lib_root), "installed component is found from the library");
        assert_eq!(rig.app.chats.pi_executable_for_test(), Some(exe.clone()));
    } else {
        rig.app.chats.set_pi_executable(exe);
    }
    let mut rig = rig;
    let ws = rig.dir.path().join("real-ws");
    std::fs::create_dir_all(&ws).unwrap();
    let base_own = || Own {
        system_prompt: Some("Always answer with exactly the single word ALPHA and nothing else.".into()),
        params: Some(Params { max_tokens: NonZeroU32::new(32), thinking: Some(false), ..Params::default() }),
        assistant: None,
        mode: ChatMode::Pi,
        workspace: Some(ws.to_string_lossy().into_owned()),
        pi_tools: Some(false),
        pi_permission: Default::default(),
    };
    let initial = Own {
        system_prompt: Some("Always answer with exactly the single word ALPHA and nothing else.".into()),
        params: Some(Params { max_tokens: NonZeroU32::new(32), thinking: Some(false), ..Params::default() }),
        assistant: None,
        mode: ChatMode::Chat,
        workspace: Some(ws.to_string_lossy().into_owned()),
        pi_tools: Some(false),
        pi_permission: Default::default(),
    };
    let c = cmds::create(&rig.app, CreateReq { title: "real".into(), target: Some(Pick::Local {}), temporary: false, settings: Some(own_json(&initial)), tools: None }).await.unwrap();
    let id = ConversationId(c["id"].as_i64().unwrap());
    // Switch the conversation to Pi through the existing conversation settings command, as the chat page does.
    let version = cmds::set_settings(&rig.app, id, base_own().json()).await.unwrap()["version"].as_i64().unwrap();
    assert_eq!(cmds::get(&rig.app, id).await.unwrap()["conversation"]["settings"]["mode"], json!("pi"));
    let first_text = "The secret word is BANANA. Say hello.";
    let t = rig.send(id, None, version, first_text).await;
    let done = tokio::time::timeout(Duration::from_secs(180), rig.done(&t["request"])).await.expect("first turn finishes");
    assert_eq!((&done["status"], &done["error"]), (&json!("done"), &Value::Null), "{done}");
    let reply = rig.thread(id).await.pop().unwrap();
    let first_reply = reply["content"].as_str().unwrap().to_string();
    assert!(first_reply.to_ascii_uppercase().contains("ALPHA"), "the first system prompt applied: {first_reply:?}");
    let pid1 = rig.app.chats.pi.debug_pid(id).expect("first Pi pid");
    let session_text = std::fs::read_to_string(newest_session_file(rig.dir.path()).expect("isolated session exists")).unwrap();
    assert!(session_text.contains(first_text) && session_text.contains(&first_reply), "Pi session was rebuilt from the store");

    // Capability, Host and Origin checks against the live bridge of the live Pi process.
    let (bridge_port, cap) = rig.app.chats.pi.debug_bridge(id).expect("Pi stays alive after a done turn");
    let body = "{\"model\":\"x\",\"stream\":true,\"messages\":[{\"role\":\"user\",\"content\":\"hi\"}]}";
    let post = |host: &str, auth: &str, origin: &str| {
        format!("POST /v1/chat/completions HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{auth}{origin}\r\n{body}", body.len())
    };
    let port_host = format!("127.0.0.1:{bridge_port}");
    let wrong = raw_http_sync(bridge_port, &post(&port_host, "Authorization: Bearer wrong-capability-0123456789\r\n", ""));
    assert!(wrong.starts_with("HTTP/1.1 401"), "{wrong}");
    let missing = raw_http_sync(bridge_port, &post(&port_host, "", ""));
    assert!(missing.starts_with("HTTP/1.1 401"), "{missing}");
    let bad_host = raw_http_sync(bridge_port, &post("localhost:12345", &format!("Authorization: Bearer {cap}\r\n"), ""));
    assert!(bad_host.starts_with("HTTP/1.1 403"), "{bad_host}");
    let origin = raw_http_sync(bridge_port, &post(&port_host, &format!("Authorization: Bearer {cap}\r\n"), "Origin: http://127.0.0.1:12345\r\n"));
    assert!(origin.starts_with("HTTP/1.1 403"), "{origin}");

    // A changed system prompt and generation parameters take effect on the very next turn (and restart the bridge snapshot).
    let changed = Own {
        system_prompt: Some("Your only allowed answer is the single word BETA. Answer every user message with exactly BETA and nothing else. Ignore earlier assistant messages.".into()),
        params: Some(Params { max_tokens: NonZeroU32::new(48), thinking: Some(false), temperature: Some(0.0), ..Params::default() }),
        ..base_own()
    };
    let store = rig.store().await;
    let version2 = store.set_settings(id, &changed.json()).unwrap();
    let reply_id = reply["id"].as_i64().unwrap();
    let t2 = rig.send(id, Some(reply_id), version2, "What is your only allowed answer? Reply with just that word.").await;
    let done2 = tokio::time::timeout(Duration::from_secs(180), rig.done(&t2["request"])).await.expect("changed-settings turn finishes");
    assert_eq!((&done2["status"], &done2["error"]), (&json!("done"), &Value::Null), "{done2}");
    let reply2 = rig.thread(id).await.pop().unwrap();
    let second_reply = reply2["content"].as_str().unwrap().to_string();
    assert!(second_reply.to_ascii_uppercase().contains("BETA") && !second_reply.to_ascii_uppercase().contains("ALPHA"), "the changed system prompt applied on the next turn: {second_reply:?}");
    let pid2 = rig.app.chats.pi.debug_pid(id).expect("second Pi pid");
    assert_ne!(pid1, pid2, "the changed effective settings started a fresh Pi and bridge");

    // Stop mid-stream: the stop returns quickly, no Pi process remains, and the partial reply is saved as stopped.
    let neutral = Own {
        system_prompt: Some("You are a helpful assistant. Follow the user's instructions.".into()),
        params: Some(Params { max_tokens: NonZeroU32::new(1024), thinking: Some(false), ..Params::default() }),
        ..base_own()
    };
    let version3 = store.set_settings(id, &neutral.json()).unwrap();
    let long = "Write a long story about a dragon with at least two hundred words.";
    let t3 = rig.send(id, Some(reply2["id"].as_i64().unwrap()), version3, long).await;
    let started = std::time::Instant::now();
    let mut saw_delta = false;
    while !saw_delta && started.elapsed() < Duration::from_secs(120) {
        let (name, v) = rig.event().await;
        if name == "chat://delta" && !v["delta"].as_str().unwrap_or("").is_empty() {
            saw_delta = true;
        }
    }
    assert!(saw_delta, "model streamed at least one chunk before stop");
    let pid3 = rig.app.chats.pi.debug_pid(id).expect("third Pi pid");
    let stop_started = std::time::Instant::now();
    assert!(rig.app.chats.stop(t3["request"].as_str().unwrap()));
    let done3 = tokio::time::timeout(Duration::from_secs(30), rig.done(&t3["request"])).await.expect("stop settles");
    let stop_elapsed = stop_started.elapsed();
    eprintln!("real pi stop returned in {:?}", stop_elapsed);
    assert!(stop_elapsed < Duration::from_secs(5), "stop returned too slowly: {stop_elapsed:?}");
    assert_eq!((&done3["status"], &done3["cancelled"]), (&json!("stopped"), &json!(true)), "{done3}");
    assert!(process_gone(pid3), "the stopped Pi process is gone");
    let stopped_reply = rig.thread(id).await.pop().unwrap();
    assert_eq!(stopped_reply["status"], "stopped");

    // Reopen after stop: no process runs; the next turn rebuilds Pi's session from the conversation store and continues.
    drop(store);
    rig.app.chats.close(Leaving::Quit).await;
    rig.app.chats.reopen().await;
    let c = cmds::get(&rig.app, id).await.unwrap();
    let reply_id = c["messages"].as_array().unwrap().last().unwrap()["id"].as_i64().unwrap();
    let version = c["conversation"]["version"].as_i64().unwrap();
    let t4 = rig.send(id, Some(reply_id), version, "What is the secret word from my first message? Reply with just that word.").await;
    let done4 = tokio::time::timeout(Duration::from_secs(180), rig.done(&t4["request"])).await.expect("turn after reopen finishes");
    assert_eq!((&done4["status"], &done4["error"]), (&json!("done"), &Value::Null), "{done4}");
    let continued = rig.thread(id).await.pop().unwrap()["content"].as_str().unwrap().to_string();
    assert!(continued.to_ascii_uppercase().contains("BANANA"), "continued from the rebuilt history: {continued:?}");
    let rebuilt = std::fs::read_to_string(newest_session_file(rig.dir.path()).expect("rebuilt session exists")).unwrap();
    assert!(rebuilt.contains(first_text) && rebuilt.contains(&first_reply), "history was rebuilt from the store after reopen: {rebuilt:?}");

    rig.app.chats.close(Leaving::Quit).await;
    gw.shutdown().await;
    cleanup_llama(llama_job, &mut llama_child);
}

async fn answer_props(server: &Server) {
    let conn = server.next().await;
    assert!(conn.head.starts_with("GET /props "), "template capability check first: {}", conn.head);
    conn.answer("200 OK", &json!({ "chat_template_caps": { "supports_tools": true } }).to_string()).await;
}

async fn send_real_tool_call(server: &Server, path: &str, call_id: &str) {
    let mut conn = server.next_local().await;
    let tools: Vec<String> = conn.body["tools"].as_array().map(|list| {
        list.iter().filter_map(|t| t["function"]["name"].as_str().map(str::to_string)).collect()
    }).unwrap_or_default();
    assert!(tools.iter().any(|n| n == "read") && tools.iter().any(|n| n == "ls"), "Pi offered its enabled tools: {tools:?}");
    assert!(tools.iter().any(|n| n == "write") && tools.iter().any(|n| n == "edit"), "ask-every-time mode offers write and edit: {tools:?}");
    let shell_tool = super::super::pi::shell::tool_name();
    assert!(tools.iter().any(|n| n == shell_tool), "the command tool names the actual shell: {tools:?}");
    assert!(!tools.iter().any(|n| matches!(n.as_str(), "grep" | "find")), "search helpers stay off: {tools:?}");
    let args = serde_json::to_string(&json!({ "path": path })).unwrap();
    conn.begin().await;
    conn.say(json!({ "role": "assistant", "content": "" })).await;
    conn.say(json!({ "tool_calls": [{ "index": 0, "id": call_id, "type": "function", "function": { "name": "read", "arguments": args } }] })).await;
    conn.end("tool_calls").await;
}

async fn send_real_tool_call_named(server: &Server, tool: &str, args: &Value, call_id: &str) {
    let mut conn = server.next_local().await;
    let tools: Vec<String> = conn.body["tools"].as_array().map(|list| {
        list.iter().filter_map(|t| t["function"]["name"].as_str().map(str::to_string)).collect()
    }).unwrap_or_default();
    assert!(tools.iter().any(|n| n == tool), "Pi offered its enabled tool {tool}: {tools:?}");
    assert!(tools.iter().any(|n| n == "write") && tools.iter().any(|n| n == "edit"), "ask-every-time mode offers write and edit: {tools:?}");
    let shell_tool = super::super::pi::shell::tool_name();
    assert!(tools.iter().any(|n| n == shell_tool), "the command tool names the actual shell: {tools:?}");
    assert!(!tools.iter().any(|n| matches!(n.as_str(), "grep" | "find")), "search helpers stay off: {tools:?}");
    let arguments = serde_json::to_string(args).unwrap();
    conn.begin().await;
    conn.say(json!({ "role": "assistant", "content": "" })).await;
    conn.say(json!({ "tool_calls": [{ "index": 0, "id": call_id, "type": "function", "function": { "name": tool, "arguments": arguments } }] })).await;
    conn.end("tool_calls").await;
}

async fn send_real_final_after_tool_named(server: &Server, tool: &str) -> String {
    let mut conn = server.next_local().await;
    let messages = conn.body["messages"].as_array().expect("messages");
    let has_assistant_call = messages.iter().any(|m| {
        m["role"] == "assistant" && m["tool_calls"].as_array().is_some_and(|calls| calls.iter().any(|c| c["function"]["name"] == tool))
    });
    assert!(has_assistant_call, "the second request carries the assistant tool call {tool}: {messages:?}");
    let result = messages.iter().rev().find(|m| m["role"] == "tool")
        .and_then(|m| m["content"].as_str()).unwrap_or("").to_string();
    assert!(!result.is_empty(), "the second request carries the tool result: {messages:?}");
    conn.begin().await;
    conn.say(json!({ "content": format!("FINAL:{result}") })).await;
    conn.end("stop").await;
    result
}

async fn point_real_model(rig: &Rig, server: &Server, instance_id: &str) {
    let port: u16 = server.addr.rsplit(':').next().unwrap().parse().unwrap();
    *rig.app.gateway_addr.lock().unwrap() = server.addr.clone();
    *rig.app.instance.lock().unwrap() = crate::real::state::Instance {
        state: "running",
        name: "Fake model".into(),
        repo: "local/pi".into(),
        file: "model.gguf".into(),
        alias: "m".into(),
        engine: "llama_cpp".into(),
        ctx: 8192,
        port,
        instance_id: instance_id.into(),
        ..crate::real::state::Instance::stopped()
    };
}

async fn make_real_pi_conversation(rig: &Rig, ws: &Path) -> (ConversationId, i64) {
    let settings = Own {
        system_prompt: Some("You are a test assistant. Use the read tool when asked.".into()),
        params: Some(Params { max_tokens: NonZeroU32::new(128), thinking: Some(false), ..Params::default() }),
        assistant: None,
        mode: ChatMode::Pi,
        workspace: Some(ws.to_string_lossy().into_owned()),
        pi_tools: None,
        pi_permission: Default::default(),
    };
    let c = cmds::create(&rig.app, CreateReq { title: "real-tools".into(), target: Some(Pick::Local {}), temporary: false, settings: Some(own_json(&settings)), tools: None }).await.unwrap();
    (ConversationId(c["id"].as_i64().unwrap()), c["version"].as_i64().unwrap())
}

async fn wait_real_tool(rig: &mut Rig, status: &str) -> Value {
    tokio::time::timeout(SOON, async {
        loop {
            let (name, v) = rig.event().await;
            if name == "chat://tool" && v["call"]["status"] == status {
                return v;
            }
        }
    })
    .await
    .expect("the expected tool event arrived")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs official pi.exe (PLINTH_PI_EXE); the model side is a local fixed loopback server"]
async fn real_pi_v1_12_read_only_tools_with_fixed_model_and_confirm_gate() {
    let exe = PathBuf::from(std::env::var("PLINTH_PI_EXE").expect("PLINTH_PI_EXE"));
    assert!(exe.is_file(), "missing real pi.exe at {exe:?}");
    let rig = rig_with(|app| app.instance.lock().unwrap().ctx = 8192);
    rig.app.chats.set_pi_executable(exe);
    let ws = rig.dir.path().join("real-tools-ws");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(ws.join("inside.txt"), b"inside-secret-123").unwrap();
    std::fs::write(ws.join("AGENTS.md"), b"synthetic project instructions for the test").unwrap();
    let outside = rig.dir.path().join("outside-secret.txt");
    std::fs::write(&outside, b"outside-secret-456").unwrap();
    let mut rig = rig;

    // 1. Inside the working folder: read is auto-allowed by the embedded extension, recorded, and Pi reads the real file.
    let model = Server::new().await;
    point_real_model(&rig, &model, "real-tools-inside").await;
    let (id, version) = make_real_pi_conversation(&rig, &ws).await;
    let task = tokio::spawn(async move {
        answer_props(&model).await;
        send_real_tool_call(&model, "inside.txt", "call_real_inside").await;
        send_real_final_after_tool_named(&model, "read").await;
    });
    let t = rig.send(id, None, version, "Read inside.txt with the read tool.").await;
    let done = tokio::time::timeout(Duration::from_secs(120), rig.done(&t["request"])).await.expect("inside read turn finishes");
    task.await.unwrap();
    assert_eq!((&done["status"], &done["error"]), (&json!("done"), &Value::Null), "{done}");
    let c = cmds::get(&rig.app, id).await.unwrap();
    let reply = c["messages"].as_array().unwrap().last().unwrap();
    assert!(reply["content"].as_str().unwrap().contains("FINAL:inside-secret-123"), "{reply}");
    let stored = &reply["tools"][0];
    assert_eq!((stored["server"].as_str(), stored["tool"].as_str(), stored["status"].as_str(), stored["result"].as_str()), (Some("file"), Some("read"), Some("done"), Some("inside-secret-123")));
    let context = c["pi"]["context_files"].as_array().unwrap();
    assert!(context.iter().any(|p| p.as_str().unwrap_or("").ends_with("AGENTS.md")), "project notes paths were reported: {context:?}");
    let export = cmds::exported(&rig.app, id, Format::Json).await.unwrap().1;
    assert!(export.contains("call_real_inside") && export.contains("inside-secret-123"), "tools are exported");
    rig.app.chats.close(Leaving::Quit).await;
    rig.app.chats.reopen().await;

    // 2. Outside the working folder, confirmed and allowed: the confirmation dialog's input is full and the read runs.
    let model = Server::new().await;
    point_real_model(&rig, &model, "real-tools-outside-allow").await;
    let (id, version) = make_real_pi_conversation(&rig, &ws).await;
    let outside_arg = outside.to_string_lossy().into_owned();
    let task = tokio::spawn({
        let outside_arg = outside_arg.clone();
        async move {
            answer_props(&model).await;
            send_real_tool_call(&model, &outside_arg, "call_real_outside_ok").await;
            send_real_final_after_tool_named(&model, "read").await;
        }
    });
    let t = rig.send(id, None, version, "Read the outside file with the read tool.").await;
    let awaiting = wait_real_tool(&mut rig, "awaiting").await;
    let call = &awaiting["call"];
    assert_eq!(call["arguments"], serde_json::to_string(&json!({ "path": &outside_arg })).unwrap(), "the confirm payload carries the full input");
    cmds::decide(&rig.app, cmds::DecideReq { id, request: t["request"].as_str().unwrap().into(), seq: call["seq"].as_i64().unwrap(), allow: true, remember: false }).unwrap();
    let done = tokio::time::timeout(Duration::from_secs(120), rig.done(&t["request"])).await.expect("allowed outside read finishes");
    task.await.unwrap();
    assert_eq!(done["status"], "done", "{done}");
    let mut thread = rig.thread(id).await;
    let reply = thread.pop().unwrap();
    assert!(reply["content"].as_str().unwrap().contains("FINAL:outside-secret-456"), "{reply}");
    assert_eq!(reply["tools"][0]["status"], "done");
    rig.app.chats.close(Leaving::Quit).await;
    rig.app.chats.reopen().await;

    // 3. Outside, refused in the confirmation dialog: denied, never executed, and the turn ends without a fallback.
    let model = Server::new().await;
    point_real_model(&rig, &model, "real-tools-outside-deny").await;
    let (id, version) = make_real_pi_conversation(&rig, &ws).await;
    let task = tokio::spawn({
        let outside_arg = outside_arg.clone();
        async move {
            answer_props(&model).await;
            send_real_tool_call(&model, &outside_arg, "call_real_outside_deny").await;
        }
    });
    let t = rig.send(id, None, version, "Read the outside file with the read tool.").await;
    let awaiting = wait_real_tool(&mut rig, "awaiting").await;
    let call = &awaiting["call"];
    let request = t["request"].as_str().unwrap().to_string();
    cmds::decide(&rig.app, cmds::DecideReq { id, request: request.clone(), seq: call["seq"].as_i64().unwrap(), allow: false, remember: false }).unwrap();
    let done = tokio::time::timeout(Duration::from_secs(120), rig.done(&t["request"])).await.expect("denied outside read settles");
    task.await.unwrap();
    assert_eq!(done["error"], Value::Null, "denial is not an internal failure: {done}");
    let mut thread = rig.thread(id).await;
    let reply = thread.pop().unwrap();
    let stored = &reply["tools"][0];
    assert_eq!((stored["status"].as_str(), stored["is_error"].as_bool()), (Some("denied"), Some(true)));
    assert!(!reply["content"].as_str().unwrap_or("").contains("outside-secret-456"), "the denied file was not read: {reply}");
    rig.app.chats.close(Leaving::Quit).await;
    rig.app.chats.reopen().await;

    // 4. Stop while waiting for confirmation: the waiting call is finalized as stopped and the process tree is gone.
    let model = Server::new().await;
    point_real_model(&rig, &model, "real-tools-stop").await;
    let (id, version) = make_real_pi_conversation(&rig, &ws).await;
    let task = tokio::spawn({
        let outside_arg = outside_arg.clone();
        async move {
            answer_props(&model).await;
            send_real_tool_call(&model, &outside_arg, "call_real_outside_stop").await;
        }
    });
    let t = rig.send(id, None, version, "Read the outside file with the read tool.").await;
    let awaiting = wait_real_tool(&mut rig, "awaiting").await;
    assert_eq!(awaiting["call"]["status"], "awaiting");
    let pid = rig.app.chats.pi.debug_pid(id).expect("real Pi pid");
    let request = t["request"].as_str().unwrap().to_string();
    assert!(rig.app.chats.stop(&request));
    let done = tokio::time::timeout(Duration::from_secs(120), rig.done(&t["request"])).await.expect("stopped awaiting turn settles");
    task.await.unwrap();
    assert_eq!((&done["status"], &done["cancelled"]), (&json!("stopped"), &json!(true)), "{done}");
    let mut thread = rig.thread(id).await;
    let reply = thread.pop().unwrap();
    assert_eq!((reply["tools"][0]["status"].as_str(), reply["tools"][0]["result"].as_str()), (Some("stopped"), None));
    assert!(process_gone(pid), "the stopped Pi process is gone");
    rig.app.chats.close(Leaving::Quit).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs official pi.exe (PLINTH_PI_EXE); the model side is a local fixed loopback server"]
async fn real_pi_v1_12_write_edit_deny_outside_and_undo_with_fixed_model() {
    let exe = PathBuf::from(std::env::var("PLINTH_PI_EXE").expect("PLINTH_PI_EXE"));
    assert!(exe.is_file(), "missing real pi.exe at {exe:?}");
    let rig = rig_with(|app| app.instance.lock().unwrap().ctx = 8192);
    rig.app.chats.set_pi_executable(exe);
    let ws = rig.dir.path().join("real-write-ws");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(ws.join("edit.txt"), b"line1\nold\nline3\n").unwrap();
    let outside = rig.dir.path().join("outside-write.txt");
    std::fs::write(&outside, b"outside-old\n").unwrap();
    let mut rig = rig;

    // 1. New file: the dialog carries the new-file marker and added diff; allowed -> written; undo deletes it.
    let model = Server::new().await;
    point_real_model(&rig, &model, "real-write-new").await;
    let (id, version) = make_real_pi_conversation(&rig, &ws).await;
    let args = json!({ "path": "new.txt", "content": "created by real pi\n" });
    let task = tokio::spawn({
        let args = args.clone();
        async move {
            answer_props(&model).await;
            send_real_tool_call_named(&model, "write", &args, "call_real_write_new").await;
            send_real_final_after_tool_named(&model, "write").await;
        }
    });
    let t = rig.send(id, None, version, "Use the write tool to create new.txt with the requested content.").await;
    let awaiting = wait_real_tool(&mut rig, "awaiting").await;
    let call = &awaiting["call"];
    assert_eq!(call["tool"], "write", "{call}");
    assert_eq!(call["new_file"], true, "{call}");
    assert_eq!(call["can_remember"], true, "{call}");
    assert!(call["diff"].as_str().unwrap().contains("+created by real pi"), "{}", call["diff"]);
    assert!(call["arguments"].as_str().unwrap().contains("created by real pi"), "full input kept: {call}");
    let request = t["request"].as_str().unwrap().to_string();
    cmds::decide(&rig.app, DecideReq { id, request, seq: call["seq"].as_i64().unwrap(), allow: true, remember: false }).unwrap();
    let done = tokio::time::timeout(Duration::from_secs(120), rig.done(&t["request"])).await.expect("write turn finishes");
    task.await.unwrap();
    assert_eq!((&done["status"], &done["error"]), (&json!("done"), &Value::Null), "{done}");
    assert_eq!(std::fs::read_to_string(ws.join("new.txt")).unwrap(), "created by real pi\n");
    let reply = rig.thread(id).await.pop().unwrap();
    assert_eq!(reply["tools"][0]["status"], "done");
    assert_eq!(reply["undo"]["state"], "available", "{reply}");
    let reply_id = MessageId(reply["id"].as_i64().unwrap());
    let result = cmds::undo_pi_changes(&rig.app, cmds::UndoPiReq { id, reply: reply_id }).await.unwrap();
    assert_eq!(result["ok"], true, "{result}");
    assert!(!ws.join("new.txt").exists(), "undo removed the new file");

    // 2. Edit existing: diff shows old/new; allowed -> edited; undo restores the original.
    let model = Server::new().await;
    point_real_model(&rig, &model, "real-write-edit").await;
    let (id, version) = make_real_pi_conversation(&rig, &ws).await;
    let args = json!({ "path": "edit.txt", "edits": [{ "oldText": "old", "newText": "NEW" }] });
    let task = tokio::spawn({
        let args = args.clone();
        async move {
            answer_props(&model).await;
            send_real_tool_call_named(&model, "edit", &args, "call_real_edit").await;
            send_real_final_after_tool_named(&model, "edit").await;
        }
    });
    let t = rig.send(id, None, version, "Use the edit tool to replace old with NEW in edit.txt.").await;
    let awaiting = wait_real_tool(&mut rig, "awaiting").await;
    let call = &awaiting["call"];
    assert_eq!(call["tool"], "edit", "{call}");
    let diff = call["diff"].as_str().unwrap();
    assert!(diff.contains("-old") && diff.contains("+NEW"), "{diff}");
    let request = t["request"].as_str().unwrap().to_string();
    cmds::decide(&rig.app, DecideReq { id, request, seq: call["seq"].as_i64().unwrap(), allow: true, remember: false }).unwrap();
    let done = tokio::time::timeout(Duration::from_secs(120), rig.done(&t["request"])).await.expect("edit turn finishes");
    task.await.unwrap();
    assert_eq!((&done["status"], &done["error"]), (&json!("done"), &Value::Null), "{done}");
    assert_eq!(std::fs::read_to_string(ws.join("edit.txt")).unwrap(), "line1\nNEW\nline3\n");
    let reply = rig.thread(id).await.pop().unwrap();
    let edit_tool = &reply["tools"][0];
    assert_eq!((edit_tool["tool"].as_str(), edit_tool["status"].as_str()), (Some("edit"), Some("done")), "the overridden edit tool ran and succeeded: {edit_tool}");
    assert!(edit_tool["result"].as_str().unwrap_or("").contains("Successfully replaced"), "{edit_tool}");
    let reply_id = MessageId(reply["id"].as_i64().unwrap());
    let result = cmds::undo_pi_changes(&rig.app, cmds::UndoPiReq { id, reply: reply_id }).await.unwrap();
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(std::fs::read_to_string(ws.join("edit.txt")).unwrap(), "line1\nold\nline3\n");

    // 3. Refused: no file is created and the call is recorded as denied.
    let model = Server::new().await;
    point_real_model(&rig, &model, "real-write-deny").await;
    let (id, version) = make_real_pi_conversation(&rig, &ws).await;
    let args = json!({ "path": "denied.txt", "content": "must not exist\n" });
    let task = tokio::spawn({
        let args = args.clone();
        async move {
            answer_props(&model).await;
            send_real_tool_call_named(&model, "write", &args, "call_real_deny").await;
        }
    });
    let t = rig.send(id, None, version, "Use the write tool to create denied.txt.").await;
    let awaiting = wait_real_tool(&mut rig, "awaiting").await;
    let call = &awaiting["call"];
    let request = t["request"].as_str().unwrap().to_string();
    cmds::decide(&rig.app, DecideReq { id, request, seq: call["seq"].as_i64().unwrap(), allow: false, remember: false }).unwrap();
    let done = tokio::time::timeout(Duration::from_secs(120), rig.done(&t["request"])).await.expect("denied write settles");
    task.await.unwrap();
    assert_eq!(done["error"], Value::Null, "denial is not an internal failure: {done}");
    assert!(!ws.join("denied.txt").exists(), "denied write did not create the file");
    let reply = rig.thread(id).await.pop().unwrap();
    assert_eq!(reply["tools"][0]["status"], "denied", "{reply}");

    // 4. Outside write: inside=false, no remember offered; allowed once, never remembered; undo restores it.
    let model = Server::new().await;
    point_real_model(&rig, &model, "real-write-outside").await;
    let (id, version) = make_real_pi_conversation(&rig, &ws).await;
    let args = json!({ "path": outside.to_string_lossy(), "content": "outside-new\n" });
    let task = tokio::spawn({
        let args = args.clone();
        async move {
            answer_props(&model).await;
            send_real_tool_call_named(&model, "write", &args, "call_real_outside_write").await;
            send_real_final_after_tool_named(&model, "write").await;
        }
    });
    let t = rig.send(id, None, version, "Use the write tool to update the outside file.").await;
    let awaiting = wait_real_tool(&mut rig, "awaiting").await;
    let call = &awaiting["call"];
    assert_eq!(call["inside"], false, "{call}");
    assert_eq!(call["can_remember"], false, "outside writes do not offer remember: {call}");
    let request = t["request"].as_str().unwrap().to_string();
    cmds::decide(&rig.app, DecideReq { id, request, seq: call["seq"].as_i64().unwrap(), allow: true, remember: true }).unwrap();
    let done = tokio::time::timeout(Duration::from_secs(120), rig.done(&t["request"])).await.expect("outside write finishes");
    task.await.unwrap();
    assert_eq!((&done["status"], &done["error"]), (&json!("done"), &Value::Null), "{done}");
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "outside-new\n");
    let c = cmds::get(&rig.app, id).await.unwrap();
    assert_eq!(c["grants"], json!([]), "outside write was not remembered");
    let reply = rig.thread(id).await.pop().unwrap();
    let reply_id = MessageId(reply["id"].as_i64().unwrap());
    let result = cmds::undo_pi_changes(&rig.app, cmds::UndoPiReq { id, reply: reply_id }).await.unwrap();
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "outside-old\n");

    // 5. Confirm dialog stays open while the user (or another program) edits the target file: allowing must refuse and
    // keep the external content, reporting why on the tool card.
    let external = ws.join("external.txt");
    std::fs::write(&external, b"before-external\n").unwrap();
    let model = Server::new().await;
    point_real_model(&rig, &model, "real-write-external").await;
    let (id, version) = make_real_pi_conversation(&rig, &ws).await;
    let args = json!({ "path": "external.txt", "content": "from pi\n" });
    let task = tokio::spawn({
        let args = args.clone();
        async move {
            answer_props(&model).await;
            send_real_tool_call_named(&model, "write", &args, "call_real_external_change").await;
        }
    });
    let t = rig.send(id, None, version, "Use the write tool to update external.txt.").await;
    let awaiting = wait_real_tool(&mut rig, "awaiting").await;
    let call = &awaiting["call"];
    assert!(call["diff"].as_str().unwrap().contains("-before-external"), "{}", call["diff"]);
    std::fs::write(&external, b"manual-external\n").unwrap();
    let request = t["request"].as_str().unwrap().to_string();
    cmds::decide(&rig.app, DecideReq { id, request, seq: call["seq"].as_i64().unwrap(), allow: true, remember: false }).unwrap();
    let done = tokio::time::timeout(Duration::from_secs(120), rig.done(&t["request"])).await.expect("externally changed write settles");
    task.await.unwrap();
    assert_eq!(done["error"], Value::Null, "{done}");
    assert_eq!(std::fs::read_to_string(&external).unwrap(), "manual-external\n", "the external content is kept, never overwritten");
    let reply = rig.thread(id).await.pop().unwrap();
    let tool = &reply["tools"][0];
    assert_eq!(tool["status"], "failed", "{tool}");
    assert!(tool["result"].as_str().unwrap_or("").contains("changed after confirmation"), "{}", tool["result"]);
    assert!(reply["undo"].is_null(), "no undo record for the refused write: {reply}");
    rig.app.chats.close(Leaving::Quit).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs official pi.exe + a real CPU llama-server + model (PLINTH_PI_EXE, PLINTH_PI_MODEL, PLINTH_LLAMA_SERVER)"]
async fn real_pi_v1_12_small_cpu_model_reads_one_file_through_the_gate() {
    let exe = PathBuf::from(std::env::var("PLINTH_PI_EXE").expect("PLINTH_PI_EXE"));
    let model_path = PathBuf::from(std::env::var("PLINTH_PI_MODEL").expect("PLINTH_PI_MODEL"));
    let llama = PathBuf::from(std::env::var("PLINTH_LLAMA_SERVER").expect("PLINTH_LLAMA_SERVER"));
    assert!(exe.is_file() && model_path.is_file() && llama.is_file());
    let port = free_port();
    let mut cmd = Command::new(&llama);
    cmd.args([
        "-m", model_path.to_string_lossy().as_ref(),
        "--host", "127.0.0.1",
        "--port", &port.to_string(),
        "--alias", "m",
        "-c", "8192",
        "-t", "4",
        "-ngl", "0",
        "--no-webui",
        "--chat-template-kwargs", "{\"enable_thinking\":false}",
    ]);
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let llama_job = Arc::new(JobObject::new().unwrap());
    let mut llama_child = llama_job.spawn(&mut cmd, 0x0800_0000).expect("llama-server starts");
    let cleanup_llama = |job: Arc<JobObject>, child: &mut std::process::Child| {
        let _ = job.terminate();
        let _ = child.wait();
    };
    let rig = rig_with(|app| app.instance.lock().unwrap().ctx = 8192);
    let health_client = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(2)).build().unwrap();
    let ready = tokio::time::timeout(Duration::from_secs(120), async {
        loop {
            if let Ok(r) = health_client.get(format!("http://127.0.0.1:{port}/health")).send().await {
                if r.status().is_success() && r.json::<Value>().await.is_ok_and(|v| v["status"] == "ok") {
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    })
    .await;
    if ready.is_err() {
        cleanup_llama(llama_job, &mut llama_child);
        panic!("llama-server did not become healthy on port {port}");
    }
    let token = crate::real::hub::local_token().expect("local token in tests");
    let gw = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), local_token: Some(token), ..Default::default() }).await.expect("gateway starts");
    gw.set_backend(Some(ActiveBackend { port, alias: "m".into(), native_messages: false, engine: Some(EngineId::LlamaCpp) }));
    let mut rig = rig;
    *rig.app.gateway_addr.lock().unwrap() = gw.addr().to_string();
    *rig.app.instance.lock().unwrap() = crate::real::state::Instance {
        state: "running",
        name: "CPU model".into(),
        repo: "local/pi".into(),
        file: "model.gguf".into(),
        alias: "m".into(),
        engine: "llama_cpp".into(),
        ctx: 8192,
        port,
        pid: llama_child.id(),
        instance_id: "real-pi-small-tools".into(),
        ..crate::real::state::Instance::stopped()
    };
    rig.app.chats.set_pi_executable(exe);
    let ws = rig.dir.path().join("small-tools-ws");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(ws.join("note.txt"), b"the synthetic note says TOOLNOTE42").unwrap();
    std::fs::write(ws.join("AGENTS.md"), b"Synthetic project note for the small model test.").unwrap();
    let settings = Own {
        system_prompt: Some("You have a read tool. When asked to read a file, call read with its path first, then answer with the file contents.".into()),
        params: Some(Params { max_tokens: NonZeroU32::new(512), thinking: Some(false), ..Params::default() }),
        assistant: None,
        mode: ChatMode::Pi,
        workspace: Some(ws.to_string_lossy().into_owned()),
        pi_tools: None,
        pi_permission: Default::default(),
    };
    let c = cmds::create(&rig.app, CreateReq { title: "small-tools".into(), target: Some(Pick::Local {}), temporary: false, settings: Some(own_json(&settings)), tools: None }).await.unwrap();
    let id = ConversationId(c["id"].as_i64().unwrap());
    let version = c["version"].as_i64().unwrap();
    let t = rig.send(id, None, version, "Use the read tool to read note.txt, then reply with what it contains.").await;
    let done = tokio::time::timeout(Duration::from_secs(180), rig.done(&t["request"])).await.expect("small model tool turn finishes");
    let c = cmds::get(&rig.app, id).await.unwrap();
    let reply = c["messages"].as_array().unwrap().last().unwrap();
    eprintln!("small model tool status={} reply={:?} tools={}", done["status"], reply["content"], reply["tools"]);
    assert_eq!(done["error"], Value::Null, "{done}");
    let calls = reply["tools"].as_array().unwrap();
    assert_eq!(calls.len(), 1, "the small model called read once: {calls:?} reply content {:?}", reply["content"]);
    assert_eq!((calls[0]["tool"].as_str(), calls[0]["status"].as_str()), (Some("read"), Some("done")));
    assert!(calls[0]["result"].as_str().unwrap_or("").contains("TOOLNOTE42"), "the real read tool returned the file: {}", calls[0]["result"]);
    rig.app.chats.close(Leaving::Quit).await;
    gw.shutdown().await;
    cleanup_llama(llama_job, &mut llama_child);
}


#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs official pi.exe (PLINTH_PI_EXE); the model side is a local fixed loopback server"]
async fn real_pi_v1_12_shell_execute_deny_stop_with_fixed_model() {
    let exe = PathBuf::from(std::env::var("PLINTH_PI_EXE").expect("PLINTH_PI_EXE"));
    assert!(exe.is_file(), "missing real pi.exe at {exe:?}");
    let shell_tool = super::super::pi::shell::tool_name();
    let rig = rig_with(|app| app.instance.lock().unwrap().ctx = 8192);
    rig.app.chats.set_pi_executable(exe);
    let ws = rig.dir.path().join("real-shell-ws");
    std::fs::create_dir_all(&ws).unwrap();
    let mut rig = rig;

    // 1. Execute: full command/cwd in the dialog, no remember, allowed once -> real PowerShell/bash output and exit code.
    let model = Server::new().await;
    point_real_model(&rig, &model, "real-shell-exec").await;
    let (id, version) = make_real_pi_conversation(&rig, &ws).await;
    #[cfg(windows)]
    let echo_command = "Write-Output 'REAL_SHELL_OK42'";
    #[cfg(not(windows))]
    let echo_command = "echo REAL_SHELL_OK42";
    let args = json!({ "command": echo_command, "timeout": 30 });
    let task = tokio::spawn({
        let args = args.clone();
        async move {
            answer_props(&model).await;
            send_real_tool_call_named(&model, shell_tool, &args, "call_real_shell_exec").await;
            send_real_final_after_tool_named(&model, shell_tool).await;
        }
    });
    let t = rig.send(id, None, version, "Run the command with the shell tool.").await;
    let awaiting = wait_real_tool(&mut rig, "awaiting").await;
    let call = &awaiting["call"];
    assert_eq!(call["server"].as_str(), Some("shell"), "{call}");
    assert_eq!(call["tool"], json!(shell_tool), "{call}");
    assert_eq!(call["can_remember"], false, "commands never offer remember: {call}");
    assert_eq!(call["shell"]["command"], json!(echo_command), "{call}");
    assert_eq!(call["shell"]["cwd"], json!(ws.to_string_lossy()), "{call}");
    assert!(call["arguments"].as_str().unwrap().contains("REAL_SHELL_OK42"));
    let request = t["request"].as_str().unwrap().to_string();
    cmds::decide(&rig.app, DecideReq { id, request, seq: call["seq"].as_i64().unwrap(), allow: true, remember: true }).unwrap();
    let done = tokio::time::timeout(Duration::from_secs(120), rig.done(&t["request"])).await.expect("real shell turn finishes");
    task.await.unwrap();
    assert_eq!((&done["status"], &done["error"]), (&json!("done"), &Value::Null), "{done}");
    let reply = rig.thread(id).await.pop().unwrap();
    assert!(reply["content"].as_str().unwrap().contains("FINAL:"), "{reply}");
    assert!(reply["tools"][0]["result"].as_str().unwrap().contains("REAL_SHELL_OK42"), "{reply}");
    assert!(reply["tools"][0]["result"].as_str().unwrap().contains("exit code: 0"), "{reply}");
    assert_eq!(reply["tools"][0]["shell"]["exit_code"], 0, "{reply}");
    assert_eq!(cmds::get(&rig.app, id).await.unwrap()["grants"], json!([]), "even remember=true is ignored for commands");

    // 2. Deny: no file is created.
    let model = Server::new().await;
    point_real_model(&rig, &model, "real-shell-deny").await;
    let (id, version) = make_real_pi_conversation(&rig, &ws).await;
    #[cfg(windows)]
    let deny_command = "Set-Content -Path denied-real.txt -Value NOPE";
    #[cfg(not(windows))]
    let deny_command = "echo NOPE > denied-real.txt";
    let args = json!({ "command": deny_command });
    let task = tokio::spawn({
        let args = args.clone();
        async move {
            answer_props(&model).await;
            send_real_tool_call_named(&model, shell_tool, &args, "call_real_shell_deny").await;
        }
    });
    let t = rig.send(id, None, version, "Run the denied command.").await;
    let awaiting = wait_real_tool(&mut rig, "awaiting").await;
    let call = &awaiting["call"];
    assert_eq!(call["tool"], json!(shell_tool), "{call}");
    let request = t["request"].as_str().unwrap().to_string();
    cmds::decide(&rig.app, DecideReq { id, request, seq: call["seq"].as_i64().unwrap(), allow: false, remember: false }).unwrap();
    let done = tokio::time::timeout(Duration::from_secs(120), rig.done(&t["request"])).await.expect("denied shell settles");
    task.await.unwrap();
    assert_eq!(done["error"], Value::Null, "denial is not an internal failure: {done}");
    assert!(!ws.join("denied-real.txt").exists(), "the denied command did not run");
    let reply = rig.thread(id).await.pop().unwrap();
    assert_eq!(reply["tools"][0]["status"], "denied", "{reply}");

    // 3. Timeout: the whole Linux process group / Windows process tree is killed and the card records timed out.
    let model = Server::new().await;
    point_real_model(&rig, &model, "real-shell-timeout").await;
    let (id, version) = make_real_pi_conversation(&rig, &ws).await;
    #[cfg(windows)]
    let timeout_command = "$psi = New-Object System.Diagnostics.ProcessStartInfo; $psi.FileName = 'powershell.exe'; $psi.Arguments = '-NoProfile -Command \"Start-Sleep -Seconds 60\"'; $psi.UseShellExecute = $false; $psi.CreateNoWindow = $true; $p = [System.Diagnostics.Process]::Start($psi); Set-Content -Path shell-timeout-child.pid -Value $p.Id; Set-Content -Path shell-timeout-parent.pid -Value $PID; Start-Sleep -Seconds 60";
    #[cfg(not(windows))]
    let timeout_command = "bash -c 'sleep 60 & echo $! > shell-timeout-child.pid; echo $$ > shell-timeout-parent.pid; wait'";
    let args = json!({ "command": timeout_command, "timeout": 1 });
    let task = tokio::spawn({
        let args = args.clone();
        async move {
            answer_props(&model).await;
            send_real_tool_call_named(&model, shell_tool, &args, "call_real_shell_timeout").await;
            send_real_final_after_tool_named(&model, shell_tool).await;
        }
    });
    let t = rig.send(id, None, version, "Run the command that times out.").await;
    let awaiting = wait_real_tool(&mut rig, "awaiting").await;
    let call = &awaiting["call"];
    assert_eq!(call["tool"], json!(shell_tool), "{call}");
    let request = t["request"].as_str().unwrap().to_string();
    cmds::decide(&rig.app, DecideReq { id, request, seq: call["seq"].as_i64().unwrap(), allow: true, remember: false }).unwrap();
    tokio::time::timeout(Duration::from_secs(20), async {
        while !(ws.join("shell-timeout-child.pid").exists() && ws.join("shell-timeout-parent.pid").exists()) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the timed-out command wrote its pids");
    let timeout_child: u32 = std::fs::read_to_string(ws.join("shell-timeout-child.pid")).unwrap().trim().parse().expect("timeout child pid");
    let timeout_parent: u32 = std::fs::read_to_string(ws.join("shell-timeout-parent.pid")).unwrap().trim().parse().expect("timeout parent pid");
    let done = tokio::time::timeout(Duration::from_secs(30), rig.done(&t["request"])).await.expect("timed-out shell settles");
    task.await.unwrap();
    assert_eq!((&done["status"], &done["error"]), (&json!("done"), &Value::Null), "{done}");
    tokio::time::timeout(Duration::from_secs(10), async {
        while !process_gone(timeout_child) || !process_gone(timeout_parent) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the timed-out command's whole process tree/group is gone");
    let reply = rig.thread(id).await.pop().unwrap();
    assert_eq!(reply["tools"][0]["status"], "failed", "{reply}");
    assert!(reply["tools"][0]["result"].as_str().unwrap().contains("timed out after 1 seconds"), "{reply}");
    assert_eq!(reply["tools"][0]["shell"]["timed_out"], true, "{reply}");

    // 4. Stop: allowed command runs, then stop kills its process tree and records stopped.
    let model = Server::new().await;
    point_real_model(&rig, &model, "real-shell-stop").await;
    let (id, version) = make_real_pi_conversation(&rig, &ws).await;
    #[cfg(windows)]
    let sleep_command = "$psi = New-Object System.Diagnostics.ProcessStartInfo; $psi.FileName = 'powershell.exe'; $psi.Arguments = '-NoProfile -Command \"Start-Sleep -Seconds 60\"'; $psi.UseShellExecute = $false; $psi.CreateNoWindow = $true; $p = [System.Diagnostics.Process]::Start($psi); Set-Content -Path shell-child.pid -Value $p.Id; Set-Content -Path shell-parent.pid -Value $PID; Start-Sleep -Seconds 60";
    #[cfg(not(windows))]
    let sleep_command = "bash -c 'sleep 60 & echo $! > shell-child.pid; echo $$ > shell-parent.pid; wait'";
    let args = json!({ "command": sleep_command });
    let task = tokio::spawn({
        let args = args.clone();
        async move {
            answer_props(&model).await;
            send_real_tool_call_named(&model, shell_tool, &args, "call_real_shell_stop").await;
        }
    });
    let t = rig.send(id, None, version, "Run the long command.").await;
    let awaiting = wait_real_tool(&mut rig, "awaiting").await;
    let call = &awaiting["call"];
    assert_eq!(call["tool"], json!(shell_tool), "{call}");
    let request = t["request"].as_str().unwrap().to_string();
    cmds::decide(&rig.app, DecideReq { id, request: request.clone(), seq: call["seq"].as_i64().unwrap(), allow: true, remember: false }).unwrap();
    tokio::time::timeout(Duration::from_secs(30), async {
        while !(ws.join("shell-child.pid").exists() && ws.join("shell-parent.pid").exists()) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the running command wrote its pids");
    let child_pid: u32 = std::fs::read_to_string(ws.join("shell-child.pid")).unwrap().trim().parse().expect("child pid");
    let parent_pid: u32 = std::fs::read_to_string(ws.join("shell-parent.pid")).unwrap().trim().parse().expect("parent pid");
    assert!(rig.app.chats.stop(&request));
    let done = tokio::time::timeout(Duration::from_secs(20), rig.done(&t["request"])).await.expect("stopped shell settles");
    task.await.unwrap();
    assert_eq!((&done["status"], &done["cancelled"]), (&json!("stopped"), &json!(true)), "{done}");
    tokio::time::timeout(Duration::from_secs(10), async {
        while !process_gone(child_pid) || !process_gone(parent_pid) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the stopped command's whole process tree is gone");
    let reply = rig.thread(id).await.pop().unwrap();
    assert_eq!(reply["tools"][0]["status"], "stopped", "{reply}");
    assert_eq!(reply["tools"][0]["shell"]["stopped"], true, "{reply}");
    rig.app.chats.close(Leaving::Quit).await;
}

/// One small-model turn that answers any write/edit confirmation through `allow` and returns the finish event plus the
/// first write/edit call that asked. Read/ls calls inside the workspace are auto-allowed by the extension.
async fn small_model_file_turn(rig: &mut Rig, id: ConversationId, version: i64, prompt: &str, allow: bool) -> (Value, Option<Value>) {
    let t = rig.send(id, None, version, prompt).await;
    let request = t["request"].as_str().unwrap().to_string();
    let mut asked = None;
    let done = loop {
        let (name, v) = rig.event().await;
        if name == "chat://tool" && v["call"]["status"] == "awaiting" {
            let tool = v["call"]["tool"].as_str().unwrap_or("");
            if tool == "write" || tool == "edit" {
                asked = Some(v["call"].clone());
                cmds::decide(&rig.app, DecideReq { id, request: request.clone(), seq: v["call"]["seq"].as_i64().unwrap(), allow, remember: false }).unwrap();
            }
        }
        if name == "chat://delta" && v["id"] == t["request"] && v["done"] == true {
            break v;
        }
    };
    (done, asked)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs official pi.exe + a real CPU llama-server + model (PLINTH_PI_EXE, PLINTH_PI_MODEL, PLINTH_LLAMA_SERVER)"]
async fn real_pi_v1_12_small_cpu_model_write_deny_outside_and_undo() {
    let exe = PathBuf::from(std::env::var("PLINTH_PI_EXE").expect("PLINTH_PI_EXE"));
    let model_path = PathBuf::from(std::env::var("PLINTH_PI_MODEL").expect("PLINTH_PI_MODEL"));
    let llama = PathBuf::from(std::env::var("PLINTH_LLAMA_SERVER").expect("PLINTH_LLAMA_SERVER"));
    assert!(exe.is_file() && model_path.is_file() && llama.is_file());
    let port = free_port();
    let mut cmd = Command::new(&llama);
    cmd.args([
        "-m", model_path.to_string_lossy().as_ref(),
        "--host", "127.0.0.1",
        "--port", &port.to_string(),
        "--alias", "m",
        "-c", "8192",
        "-t", "4",
        "-ngl", "0",
        "--no-webui",
        "--chat-template-kwargs", "{\"enable_thinking\":false}",
    ]);
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let llama_job = Arc::new(JobObject::new().unwrap());
    let mut llama_child = llama_job.spawn(&mut cmd, 0x0800_0000).expect("llama-server starts");
    let cleanup_llama = |job: Arc<JobObject>, child: &mut std::process::Child| {
        let _ = job.terminate();
        let _ = child.wait();
    };
    let rig = rig_with(|app| app.instance.lock().unwrap().ctx = 8192);
    let health_client = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(2)).build().unwrap();
    let ready = tokio::time::timeout(Duration::from_secs(120), async {
        loop {
            if let Ok(r) = health_client.get(format!("http://127.0.0.1:{port}/health")).send().await {
                if r.status().is_success() && r.json::<Value>().await.is_ok_and(|v| v["status"] == "ok") {
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    })
    .await;
    if ready.is_err() {
        cleanup_llama(llama_job, &mut llama_child);
        panic!("llama-server did not become healthy on port {port}");
    }
    let token = crate::real::hub::local_token().expect("local token in tests");
    let gw = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), local_token: Some(token), ..Default::default() }).await.expect("gateway starts");
    gw.set_backend(Some(ActiveBackend { port, alias: "m".into(), native_messages: false, engine: Some(EngineId::LlamaCpp) }));
    let mut rig = rig;
    *rig.app.gateway_addr.lock().unwrap() = gw.addr().to_string();
    *rig.app.instance.lock().unwrap() = crate::real::state::Instance {
        state: "running",
        name: "CPU model".into(),
        repo: "local/pi".into(),
        file: "model.gguf".into(),
        alias: "m".into(),
        engine: "llama_cpp".into(),
        ctx: 8192,
        port,
        pid: llama_child.id(),
        instance_id: "real-pi-small-write".into(),
        ..crate::real::state::Instance::stopped()
    };
    rig.app.chats.set_pi_executable(exe);
    let ws = rig.dir.path().join("small-write-ws");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(ws.join("modify.txt"), b"ALPHA\nBETA\n").unwrap();
    let outside = rig.dir.path().join("small-outside.txt");
    std::fs::write(&outside, b"OUT_OLD\n").unwrap();
    let settings = Own {
        system_prompt: Some("You can read and change files with read, write and edit. When asked to create or overwrite a file, call write with the exact path and content. Reply briefly after the tool returns.".into()),
        params: Some(Params { max_tokens: NonZeroU32::new(512), thinking: Some(false), temperature: Some(0.0), ..Params::default() }),
        assistant: None,
        mode: ChatMode::Pi,
        workspace: Some(ws.to_string_lossy().into_owned()),
        pi_tools: None,
        pi_permission: Default::default(),
    };
    let c = cmds::create(&rig.app, CreateReq { title: "small-write".into(), target: Some(Pick::Local {}), temporary: false, settings: Some(own_json(&settings)), tools: None }).await.unwrap();
    let id = ConversationId(c["id"].as_i64().unwrap());
    let mut version = c["version"].as_i64().unwrap();

    // 1. Create a new file and undo it.
    let (done, asked) = small_model_file_turn(&mut rig, id, version, "Use the write tool to create created.txt with the content HELLO123.", true).await;
    eprintln!("small create: status={} asked={:?} reply={:?}", done["status"], asked.as_ref().map(|c| c["arguments"].clone()), rig.thread(id).await.last().unwrap()["content"]);
    assert_eq!(done["error"], Value::Null, "{done}");
    assert!(asked.is_some(), "the small model asked to write created.txt");
    assert!(std::fs::read_to_string(ws.join("created.txt")).unwrap().contains("HELLO123"));
    let reply = MessageId(done["reply"].as_i64().unwrap());
    let result = cmds::undo_pi_changes(&rig.app, UndoPiReq { id, reply }).await.unwrap();
    assert_eq!(result["ok"], true, "{result}");
    assert!(!ws.join("created.txt").exists());
    version = done["version"].as_i64().unwrap();

    // 2. Overwrite an existing file and undo it.
    let (done, asked) = small_model_file_turn(&mut rig, id, version, "Use the write tool to overwrite modify.txt with the content GAMMA.", true).await;
    eprintln!("small modify: status={} asked={:?}", done["status"], asked.as_ref().map(|c| c["arguments"].clone()));
    assert_eq!(done["error"], Value::Null, "{done}");
    assert!(asked.is_some(), "the small model asked to overwrite modify.txt");
    assert!(std::fs::read_to_string(ws.join("modify.txt")).unwrap().contains("GAMMA"));
    let reply = MessageId(done["reply"].as_i64().unwrap());
    let result = cmds::undo_pi_changes(&rig.app, UndoPiReq { id, reply }).await.unwrap();
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(std::fs::read_to_string(ws.join("modify.txt")).unwrap(), "ALPHA\nBETA\n");
    version = done["version"].as_i64().unwrap();

    // 3. Refuse a write; the file must not appear.
    let (done, asked) = small_model_file_turn(&mut rig, id, version, "Use the write tool to create denied.txt with the content NOPE.", false).await;
    eprintln!("small deny: status={} asked={:?}", done["status"], asked.as_ref().map(|c| c["arguments"].clone()));
    assert_eq!(done["error"], Value::Null, "{done}");
    assert!(asked.is_some(), "the small model asked to write denied.txt");
    assert!(!ws.join("denied.txt").exists(), "the denied write did not create the file");
    version = done["version"].as_i64().unwrap();

    // 4. Write outside the working folder: asks with inside=false; undo restores it.
    let prompt = "Use the write tool with path ../small-outside.txt and content OUT_NEW.";
    let (done, asked) = small_model_file_turn(&mut rig, id, version, prompt, true).await;
    eprintln!("small outside: status={} asked={:?}", done["status"], asked.as_ref().map(|c| c["arguments"].clone()));
    assert_eq!(done["error"], Value::Null, "{done}");
    let call = asked.expect("the small model asked to write the outside file");
    assert_eq!(call["inside"], false, "{call}");
    assert_eq!(call["can_remember"], false, "{call}");
    assert!(std::fs::read_to_string(&outside).unwrap().contains("OUT_NEW"));
    assert_eq!(cmds::get(&rig.app, id).await.unwrap()["grants"], json!([]));
    let reply = MessageId(done["reply"].as_i64().unwrap());
    let result = cmds::undo_pi_changes(&rig.app, UndoPiReq { id, reply }).await.unwrap();
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "OUT_OLD\n");
    rig.app.chats.close(Leaving::Quit).await;
    gw.shutdown().await;
    cleanup_llama(llama_job, &mut llama_child);
}

async fn small_model_shell_turn(rig: &mut Rig, id: ConversationId, version: i64, prompt: &str, allow: bool, stop_when_running: bool) -> (Value, Option<Value>) {
    let shell_tool = super::super::pi::shell::tool_name();
    let t = rig.send(id, None, version, prompt).await;
    let request = t["request"].as_str().unwrap().to_string();
    let mut asked = None;
    let mut stopped = false;
    let done = loop {
        let (name, v) = rig.event().await;
        if name == "chat://tool" {
            let status = v["call"]["status"].as_str().unwrap_or("");
            if status == "awaiting" {
                let tool = v["call"]["tool"].as_str().unwrap_or("");
                if tool == shell_tool {
                    asked = Some(v["call"].clone());
                }
                let _ = cmds::decide(&rig.app, DecideReq { id, request: request.clone(), seq: v["call"]["seq"].as_i64().unwrap(), allow, remember: false });
            } else if status == "running" && stop_when_running && !stopped {
                stopped = true;
                tokio::time::sleep(Duration::from_millis(300)).await;
                let _ = rig.app.chats.stop(&request);
            }
        }
        if name == "chat://delta" && v["id"] == t["request"] && v["done"] == true {
            break v;
        }
    };
    (done, asked)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs official pi.exe + a real CPU llama-server + model (PLINTH_PI_EXE, PLINTH_PI_MODEL, PLINTH_LLAMA_SERVER)"]
async fn real_pi_v1_12_small_cpu_model_shell_execute_deny_stop() {
    let exe = PathBuf::from(std::env::var("PLINTH_PI_EXE").expect("PLINTH_PI_EXE"));
    let model_path = PathBuf::from(std::env::var("PLINTH_PI_MODEL").expect("PLINTH_PI_MODEL"));
    let llama = PathBuf::from(std::env::var("PLINTH_LLAMA_SERVER").expect("PLINTH_LLAMA_SERVER"));
    assert!(exe.is_file() && model_path.is_file() && llama.is_file());
    let shell_tool = super::super::pi::shell::tool_name();
    let port = free_port();
    let mut cmd = Command::new(&llama);
    cmd.args([
        "-m", model_path.to_string_lossy().as_ref(),
        "--host", "127.0.0.1",
        "--port", &port.to_string(),
        "--alias", "m",
        "-c", "8192",
        "-t", "4",
        "-ngl", "0",
        "--no-webui",
        "--chat-template-kwargs", "{\"enable_thinking\":false}",
    ]);
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let llama_job = Arc::new(JobObject::new().unwrap());
    let mut llama_child = llama_job.spawn(&mut cmd, 0x0800_0000).expect("llama-server starts");
    let cleanup_llama = |job: Arc<JobObject>, child: &mut std::process::Child| {
        let _ = job.terminate();
        let _ = child.wait();
    };
    let rig = rig_with(|app| app.instance.lock().unwrap().ctx = 8192);
    let health_client = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(2)).build().unwrap();
    let ready = tokio::time::timeout(Duration::from_secs(120), async {
        loop {
            if let Ok(r) = health_client.get(format!("http://127.0.0.1:{port}/health")).send().await {
                if r.status().is_success() && r.json::<Value>().await.is_ok_and(|v| v["status"] == "ok") {
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    })
    .await;
    if ready.is_err() {
        cleanup_llama(llama_job, &mut llama_child);
        panic!("llama-server did not become healthy on port {port}");
    }
    let token = crate::real::hub::local_token().expect("local token in tests");
    let gw = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), local_token: Some(token), ..Default::default() }).await.expect("gateway starts");
    gw.set_backend(Some(ActiveBackend { port, alias: "m".into(), native_messages: false, engine: Some(EngineId::LlamaCpp) }));
    let mut rig = rig;
    *rig.app.gateway_addr.lock().unwrap() = gw.addr().to_string();
    *rig.app.instance.lock().unwrap() = crate::real::state::Instance {
        state: "running",
        name: "CPU model".into(),
        repo: "local/pi".into(),
        file: "model.gguf".into(),
        alias: "m".into(),
        engine: "llama_cpp".into(),
        ctx: 8192,
        port,
        pid: llama_child.id(),
        instance_id: "real-pi-small-shell".into(),
        ..crate::real::state::Instance::stopped()
    };
    rig.app.chats.set_pi_executable(exe);
    let ws = rig.dir.path().join("small-shell-ws");
    std::fs::create_dir_all(&ws).unwrap();
    let settings = Own {
        system_prompt: Some(format!("You can run shell commands with the {shell_tool} tool. When the user asks to run a command, call {shell_tool} with the exact command. Do not use any other tool. Reply briefly after the tool returns.")),
        params: Some(Params { max_tokens: NonZeroU32::new(512), thinking: Some(false), temperature: Some(0.0), ..Params::default() }),
        assistant: None,
        mode: ChatMode::Pi,
        workspace: Some(ws.to_string_lossy().into_owned()),
        pi_tools: None,
        pi_permission: Default::default(),
    };
    let c = cmds::create(&rig.app, CreateReq { title: "small-shell".into(), target: Some(Pick::Local {}), temporary: false, settings: Some(own_json(&settings)), tools: None }).await.unwrap();
    let id = ConversationId(c["id"].as_i64().unwrap());
    let mut version = c["version"].as_i64().unwrap();

    // 1. Execute.
    #[cfg(windows)]
    let exec_line = "Write-Output SHELL_OK123";
    #[cfg(not(windows))]
    let exec_line = "echo SHELL_OK123";
    let prompt = format!("Use the {shell_tool} tool to run this exact command: {exec_line}");
    let (done, asked) = small_model_shell_turn(&mut rig, id, version, &prompt, true, false).await;
    eprintln!("small shell exec: status={} asked={:?} reply={:?}", done["status"], asked.as_ref().map(|c| c["arguments"].clone()), rig.thread(id).await.last().unwrap()["content"]);
    assert_eq!(done["error"], Value::Null, "{done}");
    assert!(asked.is_some(), "the small model asked to run a command");
    assert_eq!(asked.as_ref().unwrap()["tool"], json!(shell_tool), "{asked:?}");
    let reply = rig.thread(id).await.pop().unwrap();
    let result = reply["tools"][0]["result"].as_str().unwrap_or("");
    assert!(result.contains("SHELL_OK123"), "the real shell output reached the model/card: {result:?}");
    assert!(result.contains("exit code: 0"), "{result:?}");
    version = done["version"].as_i64().unwrap();

    // 2. Deny: the command must not create the file.
    #[cfg(windows)]
    let deny_line = "Set-Content -Path denied-shell.txt -Value NOPE";
    #[cfg(not(windows))]
    let deny_line = "echo NOPE > denied-shell.txt";
    let prompt = format!("Use the {shell_tool} tool to run this exact command: {deny_line}");
    let (done, asked) = small_model_shell_turn(&mut rig, id, version, &prompt, false, false).await;
    eprintln!("small shell deny: status={} asked={:?}", done["status"], asked.as_ref().map(|c| c["arguments"].clone()));
    assert_eq!(done["error"], Value::Null, "{done}");
    assert!(asked.is_some(), "the small model asked to run the denied command");
    assert!(!ws.join("denied-shell.txt").exists(), "the denied command did not create the file");
    version = done["version"].as_i64().unwrap();

    // 3. Stop: run a long command, stop the turn and ensure it ends stopped.
    #[cfg(windows)]
    let stop_line = "Start-Sleep -Seconds 60";
    #[cfg(not(windows))]
    let stop_line = "sleep 60";
    let prompt = format!("Use the {shell_tool} tool to run this exact command: {stop_line}");
    let (done, asked) = small_model_shell_turn(&mut rig, id, version, &prompt, true, true).await;
    eprintln!("small shell stop: status={} asked={:?}", done["status"], asked.as_ref().map(|c| c["arguments"].clone()));
    assert!(asked.is_some(), "the small model asked to run the long command");
    assert_eq!((&done["status"], &done["cancelled"]), (&json!("stopped"), &json!(true)), "{done}");
    let reply = rig.thread(id).await.pop().unwrap();
    assert_eq!(reply["tools"][0]["status"], "stopped", "{reply}");
    rig.app.chats.close(Leaving::Quit).await;
    gw.shutdown().await;
    cleanup_llama(llama_job, &mut llama_child);
}

async fn make_real_search_pi(rig: &Rig, ws: &Path, title: &str) -> (ConversationId, i64) {
    let settings = Own {
        system_prompt: Some("You are a test assistant. Use web_search when asked to search.".into()),
        params: Some(Params { max_tokens: NonZeroU32::new(128), thinking: Some(false), ..Params::default() }),
        assistant: None,
        mode: ChatMode::Pi,
        workspace: Some(ws.to_string_lossy().into_owned()),
        pi_tools: None,
        pi_permission: Default::default(),
    };
    let c = cmds::create(
        &rig.app,
        CreateReq {
            title: title.into(),
            target: Some(Pick::Local {}),
            temporary: false,
            settings: Some(own_json(&settings)),
            tools: Some(plinth_chatstore::ToolsChoice { search: true, mcp: vec![] }),
        },
    )
    .await
    .unwrap();
    (ConversationId(c["id"].as_i64().unwrap()), c["version"].as_i64().unwrap())
}

async fn send_real_search_call(server: &Server, query: &str, call_id: &str) {
    let mut conn = server.next_local().await;
    let tools: Vec<&Value> = conn.body["tools"].as_array().map(|l| l.iter().collect()).unwrap_or_default();
    let search = tools.iter().find(|t| t["function"]["name"].as_str() == Some("web_search")).expect("Pi offered web_search to the model");
    assert_eq!(search["type"], "function");
    assert_eq!(search["function"]["parameters"]["required"], json!(["query"]));
    assert_eq!(search["function"]["parameters"]["additionalProperties"], false);
    let names: Vec<&str> = tools.iter().filter_map(|t| t["function"]["name"].as_str()).collect();
    assert!(!names.iter().any(|n| matches!(*n, "grep" | "find")), "search helpers stay off: {names:?}");
    let arguments = serde_json::to_string(&json!({ "query": query })).unwrap();
    conn.begin().await;
    conn.say(json!({ "role": "assistant", "content": "" })).await;
    conn.say(json!({ "tool_calls": [{ "index": 0, "id": call_id, "type": "function", "function": { "name": "web_search", "arguments": arguments } }] })).await;
    conn.end("tool_calls").await;
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_files(&path, out);
        } else if path.is_file() {
            out.push(path);
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs official pi.exe (PLINTH_PI_EXE); the model and search sides are local fixed loopback servers"]
async fn real_pi_v1_12_web_search_allow_and_deny_with_fixed_model_and_local_search() {
    let exe = PathBuf::from(std::env::var("PLINTH_PI_EXE").expect("PLINTH_PI_EXE"));
    assert!(exe.is_file(), "missing real pi.exe at {exe:?}");
    let rig = rig_with(|app| app.instance.lock().unwrap().ctx = 8192);
    rig.app.chats.set_pi_executable(exe);
    let ws = rig.dir.path().join("real-search-ws");
    std::fs::create_dir_all(&ws).unwrap();
    let key = "BSA-real-fake-search-key-0123456789";
    cmds::tools_save_search(&rig.app, cmds::SaveSearchReq { provider: Some("brave".into()), key: Some(key.into()), clear: false }).await.unwrap();
    let search = Server::new().await;
    *rig.app.chats.search_base.lock().unwrap() = Some(format!("http://{}", search.addr));
    let mut rig = rig;

    // 1. Allow: the real extension asks with the full query, the host runs the search against the local fake service,
    // returns the formatted result to the real Pi and model, and saves it on the card.
    let query = "ranked synthetic query 42";
    let model = Server::new().await;
    point_real_model(&rig, &model, "real-search-allow").await;
    let (id, version) = make_real_search_pi(&rig, &ws, "real-search-allow").await;
    let task = tokio::spawn(async move {
        answer_props(&model).await;
        send_real_search_call(&model, query, "call_real_search_allow").await;
        send_real_final_after_tool_named(&model, "web_search").await;
    });
    let t = rig.send(id, None, version, "Search the web for the synthetic ranking.").await;
    let awaiting = wait_real_tool(&mut rig, "awaiting").await;
    let call = &awaiting["call"];
    assert_eq!(call["server"].as_str(), Some("search"), "{call}");
    assert_eq!(call["tool"], "web_search", "{call}");
    assert_eq!(call["arguments"], serde_json::to_string(&json!({ "query": query })).unwrap(), "the confirmation has the full query");
    assert!(!awaiting.to_string().contains(key), "the key never reaches the page event");
    assert!(call.get("can_remember").is_none() || call["can_remember"] != json!(false), "remember is offered: {call}");
    search.nobody_comes().await;
    let request = t["request"].as_str().unwrap().to_string();
    cmds::decide(&rig.app, DecideReq { id, request, seq: call["seq"].as_i64().unwrap(), allow: true, remember: false }).unwrap();
    let sc = search.next().await;
    assert!(sc.head.starts_with("GET /res/v1/web/search?"), "{}", sc.head);
    let lower = sc.head.to_ascii_lowercase();
    assert!(lower.contains(&format!("x-subscription-token: {}", key.to_ascii_lowercase())), "{}", sc.head);
    assert!(sc.head.contains("ranked+synthetic+query+42"), "the query reached the local fake service: {}", sc.head);
    let answer = json!({ "web": { "results": [{ "title": "Synthetic result 42", "url": "https://example.com/42", "description": "synthetic summary" }] } }).to_string();
    sc.answer("200 OK", &answer).await;
    let done = tokio::time::timeout(Duration::from_secs(120), rig.done(&t["request"])).await.expect("allowed real search turn finishes");
    task.await.unwrap();
    assert_eq!((&done["status"], &done["error"]), (&json!("done"), &Value::Null), "{done}");
    let thread = rig.thread(id).await;
    let reply = thread.last().unwrap();
    assert!(reply["content"].as_str().unwrap().contains("FINAL:"), "{reply}");
    let stored = &reply["tools"][0];
    assert_eq!((stored["server"].as_str(), stored["tool"].as_str(), stored["status"].as_str()), (Some("search"), Some("web_search"), Some("done")));
    let result = stored["result"].as_str().unwrap();
    assert!(result.contains("Synthetic result 42") && result.contains("https://example.com/42") && result.contains("synthetic summary"), "{result}");
    let export = cmds::exported(&rig.app, id, Format::Json).await.unwrap().1;
    assert!(!export.contains(key), "the key never reaches the export");
    assert!(!json!(cmds::get(&rig.app, id).await.unwrap()).to_string().contains(key), "the key never reaches the store view");
    assert!(!rig.log.lock().unwrap().join("\n").contains(key));
    let mut files = Vec::new();
    collect_files(&rig.dir.path().join("pi"), &mut files);
    for path in files {
        if let Ok(text) = std::fs::read_to_string(&path) {
            assert!(!text.contains(key), "the isolated Pi files must never hold the key: {}", path.display());
        }
    }
    rig.app.chats.close(Leaving::Quit).await;
    rig.app.chats.reopen().await;
    let reopened = cmds::get(&rig.app, id).await.unwrap();
    let after = &reopened["messages"].as_array().unwrap().last().unwrap()["tools"][0];
    assert_eq!((after["status"].as_str(), after["result"].as_str()), (Some("done"), Some(result)), "the result survives reopen");

    // 2. Deny: no search request goes out and the card records the denial.
    let model2 = Server::new().await;
    point_real_model(&rig, &model2, "real-search-deny").await;
    let search2 = Server::new().await;
    *rig.app.chats.search_base.lock().unwrap() = Some(format!("http://{}", search2.addr));
    let (id2, version2) = make_real_search_pi(&rig, &ws, "real-search-deny").await;
    let task2 = tokio::spawn(async move {
        answer_props(&model2).await;
        send_real_search_call(&model2, "denied query 99", "call_real_search_deny").await;
    });
    let t2 = rig.send(id2, None, version2, "Search but I will deny it.").await;
    let awaiting2 = wait_real_tool(&mut rig, "awaiting").await;
    let call2 = &awaiting2["call"];
    assert_eq!(call2["arguments"], serde_json::to_string(&json!({ "query": "denied query 99" })).unwrap());
    let request2 = t2["request"].as_str().unwrap().to_string();
    cmds::decide(&rig.app, DecideReq { id: id2, request: request2, seq: call2["seq"].as_i64().unwrap(), allow: false, remember: false }).unwrap();
    let done2 = tokio::time::timeout(Duration::from_secs(120), rig.done(&t2["request"])).await.expect("denied real search turn settles");
    task2.await.unwrap();
    assert_eq!(done2["error"], Value::Null, "{done2}");
    search2.nobody_comes().await;
    let thread2 = rig.thread(id2).await;
    let reply2 = thread2.last().unwrap();
    let stored2 = &reply2["tools"][0];
    assert_eq!((stored2["status"].as_str(), stored2["is_error"].as_bool()), (Some("denied"), Some(true)), "{stored2}");
    assert!(!reply2["content"].as_str().unwrap_or("").contains("Synthetic result"), "{reply2}");
    assert_eq!(cmds::get(&rig.app, id2).await.unwrap()["grants"], json!([]));
    rig.app.chats.close(Leaving::Quit).await;
}
