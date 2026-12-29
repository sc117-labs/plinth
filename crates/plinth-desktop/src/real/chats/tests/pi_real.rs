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
    };
    let initial = Own {
        system_prompt: Some("Always answer with exactly the single word ALPHA and nothing else.".into()),
        params: Some(Params { max_tokens: NonZeroU32::new(32), thinking: Some(false), ..Params::default() }),
        assistant: None,
        mode: ChatMode::Chat,
        workspace: Some(ws.to_string_lossy().into_owned()),
    };
    let c = cmds::create(&rig.app, CreateReq { title: "real".into(), target: Some(Pick::Local {}), temporary: false, settings: Some(initial), tools: None }).await.unwrap();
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
    assert!(!plinth_engines::job::process_alive(pid3), "the stopped Pi process is gone");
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
