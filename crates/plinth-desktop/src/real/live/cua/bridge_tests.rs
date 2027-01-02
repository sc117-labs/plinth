//! Live wiring tests for Pilot command mode using the deterministic fake backend and a
//! recording Live session channel (no model, no window, no network).

use super::bridge;
use super::fake::*;
use super::types::*;
use crate::real::live::engine::LiveSession;
use crate::real::live::tools;
use crate::real::state::{now_ms, App};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tauri::Listener;

async fn cua_app(nodes_seq: usize) -> (Arc<App>, tauri::AppHandle, Arc<FakeBackend>, tokio::sync::mpsc::UnboundedReceiver<String>, Arc<std::sync::Mutex<Vec<Value>>>) {
    let d = tempfile::tempdir().unwrap();
    // Keep the tempdir alive for the test process lifetime.
    let path = d.keep();
    let app = Arc::new(App::for_test(&path));
    crate::real::live::conversation::ensure_doc(&app, "conv-cua").unwrap();
    let handle = crate::real::live::tests::real_handle(&app).await;
    let events = Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
    let ev2 = events.clone();
    handle.listen("live://event", move |ev| {
        if let Ok(v) = serde_json::from_str::<Value>(&ev.payload()) {
            ev2.lock().unwrap().push(v);
        }
    });
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    *app.live.session.lock().await = Some(LiveSession {
        generation: 1,
        input_mode: "omni".into(),
        conversation_id: "conv-cua".into(),
        tx,
        tasks: vec![],
        input_seq: Arc::new(AtomicU64::new(0)),
        closed: Arc::new(AtomicBool::new(false)),
        model: PathBuf::from("m.gguf"),
        port: 1,
    });
    let backend = FakeBackend::new(vec![fake_window(10, "Pilot bench.")]);
    for _ in 0..nodes_seq {
        let nodes = vec![
            fake_node("x", ElementRole::Button, "Refresh", "Refresh"),
            fake_node("x", ElementRole::Button, "Send", "Send"),
            fake_node("x", ElementRole::Button, "Delete", "Delete"),
            ObservedNode { value: Some(String::new()), ..fake_node("x", ElementRole::Edit, "Name", "Name") },
        ];
        backend.push_observation(fake_obs(nodes));
    }
    app.live.cua.replace_backend(backend.clone());
    app.live.cua.set_enabled(true, 0);
    app.live.cua.choose_target(10, true, 0).unwrap();
    (app, handle, backend, rx, events)
}

fn ref_for(app: &Arc<App>, aid: &str) -> String {
    app.live.cua.model_observation().unwrap().nodes.iter().find(|n| n.automation_id == aid).unwrap().id.clone()
}

async fn next_msg(rx: &mut tokio::sync::mpsc::UnboundedReceiver<String>) -> Value {
    let raw = tokio::time::timeout(Duration::from_secs(3), rx.recv()).await.expect("message timed out").expect("channel closed");
    serde_json::from_str(&raw).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn typed_command_uses_final_transcript_boundary_and_window_data() {
    let (app, handle, _backend, mut rx, _events) = cua_app(2).await;
    let res = crate::real::live::send_text_with_handle(&app, &handle, "Click Refresh", None, true).await.unwrap();
    assert_eq!(res["cua"], true);
    let event = next_msg(&mut rx).await;
    assert_eq!(event["type"], "input.standalone_event");
    let content = event["content"].as_str().unwrap();
    assert!(content.starts_with("<user_command>Click Refresh</user_command>"), "{content}");
    assert!(content.contains("<window_data id=\"o1\">"), "{content}");
    assert!(content.contains("Button \"Refresh\""), "{content}");
    assert!(!content.contains("用户用键盘输入"), "{content}");
    let unit = next_msg(&mut rx).await;
    assert_eq!(unit["type"], "input.append");
    assert!(unit["input"]["video_frames"][0].is_string());
    let task = app.live.cua.active_task().unwrap();
    assert_eq!(task.transcript, "Click Refresh");
    assert_eq!(task.source, super::transcript::CommandSource::Typed);
    assert!(app.live.typing.load(Ordering::SeqCst));
}

#[tokio::test(flavor = "multi_thread")]
async fn voice_interim_never_changes_task_and_final_starts_same_path() {
    let (app, handle, _backend, mut rx, _events) = cua_app(2).await;
    app.live.gen.store(1, Ordering::SeqCst);
    bridge::on_voice_interim(&app, "点击发送");
    assert!(app.live.cua.active_task().is_none());
    assert!(rx.try_recv().is_err(), "interim caption must not prompt the model");
    bridge::on_voice_final(&app, &handle, 1, "Click Refresh").await;
    let task = app.live.cua.active_task().expect("final voice transcript starts task");
    assert_eq!(task.transcript, "Click Refresh");
    assert_eq!(task.source, super::transcript::CommandSource::VoiceFinal);
    let event = next_msg(&mut rx).await;
    assert_eq!(event["type"], "input.standalone_event");
    let content = event["content"].as_str().unwrap();
    assert!(content.starts_with("<user_command>Click Refresh</user_command>"), "{content}");
    assert!(content.contains("Button \"Refresh\""), "{content}");
    let unit = next_msg(&mut rx).await;
    assert_eq!(unit["type"], "input.append");
    // A later interim caption cannot change or replace the task.
    bridge::on_voice_interim(&app, "删除全部");
    let after = app.live.cua.active_task().unwrap();
    assert_eq!((after.id, after.transcript), (task.id, task.transcript.clone()));
}

#[tokio::test(flavor = "multi_thread")]
async fn cua_tools_observe_click_and_deny_default_confirmation_through_live() {
    let (app, handle, backend, mut rx, events) = cua_app(8).await;
    app.live.cua.submit_typed_command("Click Send", 0).unwrap();
    // Observe tool returns a real observation boundary and an on-demand frame unit.
    tools::handle_tool_call(app.clone(), handle.clone(), 1, "call-obs".into(), "cua_observe".into(), Some(json!({}))).await;
    let result = next_msg(&mut rx).await;
    assert_eq!(result["type"], "input.tool_result");
    let content: Value = serde_json::from_str(result["content"].as_str().unwrap()).unwrap();
    assert_eq!(content["status"], "ok");
    assert!(content["observation"].as_str().unwrap().contains("Button \"Refresh\""));
    let unit = next_msg(&mut rx).await;
    assert_eq!(unit["type"], "input.append");
    assert!(unit["input"]["video_frames"][0].is_string());

    // Sensitive click: awaiting_confirmation card, nothing dispatched yet.
    let send_ref = ref_for(&app, "Send");
    tools::handle_tool_call(app.clone(), handle.clone(), 1, "call-click".into(), "cua_click".into(), Some(json!({"target": send_ref}))).await;
    let result = next_msg(&mut rx).await;
    assert_eq!(result["type"], "input.tool_result");
    let unit = next_msg(&mut rx).await;
    assert_eq!(unit["type"], "input.append");
    let content: Value = serde_json::from_str(result["content"].as_str().unwrap()).unwrap();
    assert_eq!(content["status"], "awaiting_confirmation");
    let card = content["card"].clone();
    assert_eq!(card["kind"], "cua_action");
    assert_eq!(card["default"], "deny");
    assert_eq!(card["reason"], "send");
    let card_id = content["card_id"].as_str().unwrap().to_string();
    assert_eq!(backend.act_calls(), 0);
    assert!(events.lock().unwrap().iter().any(|e| e["type"] == "live.confirm.request" && e["card"]["id"] == card_id.as_str()), "card event emitted");

    // Explicit deny never dispatches and sends the decline note to the model.
    let denied = bridge::confirm(&app, &handle, &card_id, false).await.unwrap();
    assert_eq!(denied["status"], "declined");
    assert_eq!(backend.act_calls(), 0);
    let note = next_msg(&mut rx).await;
    assert_eq!(note["type"], "input.standalone_event");
    assert!(note["content"].as_str().unwrap().contains("user_declined"));
    let unit = next_msg(&mut rx).await;
    assert_eq!(unit["type"], "input.append");

    // Allow: waits for quiet, revalidates with a fresh observation, dispatches once, and sends the result.
    let send_ref = ref_for(&app, "Send");
    tools::handle_tool_call(app.clone(), handle.clone(), 1, "call-click2".into(), "cua_click".into(), Some(json!({"target": send_ref}))).await;
    let result = next_msg(&mut rx).await;
    assert_eq!(result["type"], "input.tool_result");
    let unit = next_msg(&mut rx).await;
    assert_eq!(unit["type"], "input.append");
    let content: Value = serde_json::from_str(result["content"].as_str().unwrap()).unwrap();
    let card_id = content["card_id"].as_str().unwrap().to_string();
    assert_eq!(backend.act_calls(), 0);
    // execute_confirmed will observe fresh pre-action and post-action (both action_nodes in queue).
    let allowed = bridge::confirm(&app, &handle, &card_id, true).await.unwrap();
    assert_eq!(allowed["status"], "confirmed");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline && backend.act_calls() == 0 {
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert_eq!(backend.act_calls(), 1, "one UIA action after allow");
    let rec = app.live.cua.action_log().pop().unwrap();
    assert_eq!(rec.status, super::state::ActionStatus::Ok);
    assert!(rec.dispatched);
    // Model receives the confirmed result + fresh observation boundary.
    let mut got_result = false;
    for _ in 0..4 {
        if let Ok(Some(raw)) = tokio::time::timeout(Duration::from_millis(400), rx.recv()).await {
            if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                if v["type"] == "input.standalone_event" && v["content"].as_str().unwrap_or("").contains("<window_data") { got_result = true; break; }
            }
        }
    }
    assert!(got_result, "model receives fresh observation after confirmed action");
}

#[tokio::test(flavor = "multi_thread")]
async fn disabled_cua_tools_are_refused_and_stop_cancels_task() {
    let (app, handle, backend, mut rx, _events) = cua_app(2).await;
    app.live.cua.set_enabled(false, 0);
    tools::handle_tool_call(app.clone(), handle.clone(), 1, "call-off".into(), "cua_observe".into(), Some(json!({}))).await;
    let result = next_msg(&mut rx).await;
    assert_eq!(result["type"], "input.tool_result");
    let content: Value = serde_json::from_str(result["content"].as_str().unwrap()).unwrap();
    assert_eq!(content["status"], "error");
    assert_eq!(content["code"], codes::DISABLED);
    assert_eq!(backend.observe_calls(), 0);

    // Re-enable, start a task, then stop: task/card cleared, status emitted, no dispatch.
    app.live.cua.set_enabled(true, 0);
    app.live.cua.choose_target(10, true, 0).unwrap();
    app.live.cua.submit_typed_command("Click Send", 0).unwrap();
    app.live.cua.observe(0).unwrap();
    let send_ref = ref_for(&app, "Send");
    let out = app.live.cua.click(&send_ref, 1);
    assert_eq!(out.status, "awaiting_confirmation");
    let card_id = out.card_id.unwrap();
    bridge::stop(&app, &handle);
    assert!(app.live.cua.active_task().is_none());
    assert!(app.live.cua.pending_card().is_none());
    assert!(bridge::confirm(&app, &handle, &card_id, true).await.is_err());
    assert_eq!(backend.act_calls(), 0);
    let status = app.live.cua.status();
    assert_eq!(status.action_log.last().unwrap().status, super::state::ActionStatus::Cancelled);
    assert!(!status.action_log.is_empty());
    let _ = now_ms();
}

#[tokio::test(flavor = "multi_thread")]
async fn typed_confirmation_reply_keeps_open_card_and_original_task() {
    let (app, handle, backend, mut rx, _events) = cua_app(8).await;
    app.live.gen.store(1, Ordering::SeqCst);
    app.live.cua.submit_typed_command("Click Send", 0).unwrap();
    app.live.cua.observe(0).unwrap();
    let task_before = app.live.cua.active_task().unwrap();
    let send_ref = ref_for(&app, "Send");
    tools::handle_tool_call(app.clone(), handle.clone(), 1, "call-click".into(), "cua_click".into(), Some(json!({"target": send_ref}))).await;
    let result = next_msg(&mut rx).await;
    assert_eq!(result["type"], "input.tool_result");
    let unit = next_msg(&mut rx).await;
    assert_eq!(unit["type"], "input.append");
    let content: Value = serde_json::from_str(result["content"].as_str().unwrap()).unwrap();
    let card_id = content["card_id"].as_str().unwrap().to_string();
    assert_eq!(app.live.cua.pending_card().unwrap()["id"], card_id.as_str());

    // Typing out "yes" while the card is open must reach the model as a reply to that card,
    // not call begin_task/cancel_locked and cancel the card it is answering.
    let res = crate::real::live::send_text_with_handle(&app, &handle, "yes, go ahead", None, true).await.unwrap();
    assert_eq!(res["confirmation_reply"], true, "{res}");
    let task_after = app.live.cua.active_task().unwrap();
    assert_eq!((task_after.id, task_after.transcript.clone()), (task_before.id, task_before.transcript.clone()));
    assert_eq!(app.live.cua.pending_card().unwrap()["id"], card_id.as_str(), "typed reply must keep the open card");
    let event = next_msg(&mut rx).await;
    assert_eq!(event["type"], "input.standalone_event");
    let reply_content = event["content"].as_str().unwrap();
    assert!(reply_content.contains("<confirmation_reply>yes, go ahead</confirmation_reply>"), "{reply_content}");
    assert!(!reply_content.contains("<window_data"), "confirmation reply is not a new observation task: {reply_content}");
    let unit = next_msg(&mut rx).await;
    assert_eq!(unit["type"], "input.append");

    // The model answers the still-open card with answer_confirm; the voice/typed guard accepts
    // the typed reply and the original approved action dispatches once.
    let allow_arg = json!({"allow": true});
    let (ok, ans) = crate::real::live::vconfirm::answer(&app, &handle, Some(&allow_arg)).await;
    assert!(ok, "{ans}");
    assert_eq!(ans["status"], "confirmed");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        let done = app.live.cua.action_log().last().is_some_and(|r| r.status == super::state::ActionStatus::Ok && r.dispatched);
        if done { break; }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert_eq!(backend.act_calls(), 1, "the original approved action dispatches once");
    let rec = app.live.cua.action_log().pop().unwrap();
    assert_eq!(rec.status, super::state::ActionStatus::Ok);
    assert_eq!(app.live.cua.active_task().unwrap().id, task_before.id);
}

#[tokio::test(flavor = "multi_thread")]
async fn voice_confirmation_reply_keeps_open_card_and_original_task() {
    let (app, handle, backend, mut rx, _events) = cua_app(4).await;
    app.live.gen.store(1, Ordering::SeqCst);
    app.live.cua.submit_typed_command("Click Send", 0).unwrap();
    app.live.cua.observe(0).unwrap();
    let task_before = app.live.cua.active_task().unwrap();
    let send_ref = ref_for(&app, "Send");
    tools::handle_tool_call(app.clone(), handle.clone(), 1, "call-click".into(), "cua_click".into(), Some(json!({"target": send_ref}))).await;
    let result = next_msg(&mut rx).await;
    assert_eq!(result["type"], "input.tool_result");
    let unit = next_msg(&mut rx).await;
    assert_eq!(unit["type"], "input.append");
    let content: Value = serde_json::from_str(result["content"].as_str().unwrap()).unwrap();
    let card_id = content["card_id"].as_str().unwrap().to_string();

    app.live.voice.note_level(0.1); // fresh user speech after the card appeared
    bridge::on_voice_final(&app, &handle, 1, "yes please").await;
    let task_after = app.live.cua.active_task().unwrap();
    assert_eq!((task_after.id, task_after.transcript.clone()), (task_before.id, task_before.transcript.clone()));
    assert_eq!(app.live.cua.pending_card().unwrap()["id"], card_id.as_str(), "voice reply must keep the open card");
    let event = next_msg(&mut rx).await;
    assert_eq!(event["type"], "input.standalone_event");
    let reply_content = event["content"].as_str().unwrap();
    assert!(reply_content.contains("<confirmation_reply>yes please</confirmation_reply>"), "{reply_content}");
    let unit = next_msg(&mut rx).await;
    assert_eq!(unit["type"], "input.append");

    // The spoken answer resolves the original card; declining never dispatches.
    let deny_arg = json!({"allow": false});
    let (ok, ans) = crate::real::live::vconfirm::answer(&app, &handle, Some(&deny_arg)).await;
    assert!(ok, "{ans}");
    assert_eq!(ans["status"], "declined");
    assert!(app.live.cua.pending_card().is_none());
    assert_eq!(backend.act_calls(), 0);
    assert_eq!(app.live.cua.active_task().unwrap().id, task_before.id);
}
