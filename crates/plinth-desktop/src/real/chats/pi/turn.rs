//! One Pi turn as the guest of the existing conversation store: the user message and empty reply are saved by the
//! same `begin_turn`, every streamed text/thinking fragment goes into `messages`/`message_rounds`, the final status is
//! saved by `finish`, and the turn opens only one Pi process at a time through `PiHost`. Late events of an old
//! process/generation are dropped; stop aborts Pi and then always ends its process tree.

use super::{
    super::{
        super::{errors::UiErr, state::App},
        on,
        own::Own,
        turn::{checked, route, Ask, Route, Turn},
        Page,
    },
    session, PiProcess, PiRuntime,
};
use plinth_chatstore::{
    ChatStore, ConversationId, Error, Finish, MessageId, MessageRound, ReasoningField, RequestPath, Role, Status, Target, TargetKind, TurnOp, TurnRequest,
};
use plinth_core::msg::{Code, Coded};
use serde_json::{json, Value};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::watch;

pub(crate) async fn start(
    app: &Arc<App>,
    page: Page,
    store: Arc<ChatStore>,
    held: Turn,
    target: Target,
    own: Own,
    ask: Ask,
) -> Result<Value, Coded> {
    if target.kind != TargetKind::Local {
        return Err(Coded::new(Code::PiTargetUnsupported));
    }
    if ask.conversation.0 >= super::super::TEMPORARY_FROM {
        return Err(Coded::new(Code::PiTemporaryUnsupported));
    }
    let route = route(app, &target).await?;
    let Route::Local(inst) = route else { return Err(Coded::new(Code::PiTargetUnsupported)) };
    // Pi reserves its own prompt and output budget inside the model's context; below 8192 tokens the Pi SDK
    // clamps generation to nearly nothing, so refuse before saving anything and say where to raise it.
    if inst.ctx > 0 && inst.ctx < 8192 {
        return Err(Coded::new(Code::PiContextTooSmall).with("context", inst.ctx).with("needed", 8192));
    }
    // Fixed failures happen before anything is saved.
    app.chats.pi.check_executable_before_turn(ask.conversation).await?;
    app.chats.pi.resolve_workspace(&own, ask.conversation)?;

    let Ask { conversation, parent, version, op } = ask;
    let op = match op {
        super::super::turn::Op::Send { content, files } => TurnOp::Send { content, files: checked(files)? },
        super::super::turn::Op::Edit { content, files } => TurnOp::Edit { content, files: checked(files)? },
        super::super::turn::Op::Regenerate => TurnOp::Regenerate,
        super::super::turn::Op::Continue { content } => TurnOp::Send { content, files: Vec::new() },
    };
    let saved = on(&store, move |s| s.begin_turn(TurnRequest { conversation, parent, expected_version: version, op })).await.map_err(super::super::store_error)?;
    held.saved_as(saved.reply);
    let answer = json!({ "request": held.request, "conversation": conversation, "version": saved.version, "user": saved.user, "reply": saved.reply });
    let stop = held.stop.clone();
    let request = held.request.clone();
    tokio::spawn(run(app.clone(), page, store, held, conversation, target, inst, own, saved.request, saved.reply, request, stop));
    Ok(answer)
}

struct AssistantFinal {
    stop_reason: Option<String>,
    error_message: Option<String>,
    usage: Value,
}

struct RoundState {
    round: i64,
    at: i64,
    text: String,
    thinking: String,
}

#[allow(clippy::too_many_arguments)]
async fn run(
    app: Arc<App>,
    page: Page,
    store: Arc<ChatStore>,
    held: Turn,
    conversation: ConversationId,
    target: Target,
    inst: super::super::super::state::Instance,
    own: Own,
    path: RequestPath,
    reply: MessageId,
    request: String,
    mut stop: watch::Receiver<bool>,
) {
    let started = Instant::now();

    let Some(prompt_msg) = path.messages.last().filter(|m| m.role == Role::User).cloned() else {
        finish_turn(&page, &store, held, reply, &target, &request, conversation, started, Status::Failed, Some(Coded::new(Code::PiFailed)), String::new(), String::new(), None, None).await;
        return;
    };
    let prompt_store = store.clone();
    let prompt_msg_for_io = prompt_msg.clone();
    let prompt = match tokio::task::spawn_blocking(move || session::prompt_of(&prompt_store, &prompt_msg_for_io)).await {
        Ok(Ok(p)) => p,
        _ => {
            finish_turn(&page, &store, held, reply, &target, &request, conversation, started, Status::Failed, Some(Coded::new(Code::PiFailed)), String::new(), String::new(), None, None).await;
            return;
        }
    };

    let prepared = match app.chats.pi.prepare(&app, &store, conversation, &target, &inst, &own, &path, &prompt_msg).await {
        Ok(p) => p,
        Err(e) => {
            if *stop.borrow() {
                finish_turn(&page, &store, held, reply, &target, &request, conversation, started, Status::Stopped, None, String::new(), String::new(), None, None).await;
            } else {
                finish_turn(&page, &store, held, reply, &target, &request, conversation, started, Status::Failed, Some(e), String::new(), String::new(), None, None).await;
            }
            return;
        }
    };
    let (runtime, process, generation, workspace) = (prepared.runtime, prepared.process, prepared.generation, prepared.workspace);
    let mut events = process.events.lock().await;

    if *stop.borrow() {
        drop(events);
        stop_tree(&runtime, &process, generation).await;
        finish_turn(&page, &store, held, reply, &target, &request, conversation, started, Status::Stopped, None, String::new(), String::new(), None, None).await;
        return;
    }

    let prompt_id = format!("prompt-{}", request);
    let mut command = json!({ "id": prompt_id, "type": "prompt", "message": prompt.text });
    if !prompt.images.is_empty() {
        command["images"] = json!(prompt.images);
    }
    let sent = tokio::select! {
        biased;
        _ = wait_stop(&mut stop) => None,
        r = process.send(command) => Some(r),
    };
    match sent {
        None => {
            drop(events);
            stop_tree(&runtime, &process, generation).await;
            finish_turn(&page, &store, held, reply, &target, &request, conversation, started, Status::Stopped, None, String::new(), String::new(), None, None).await;
            return;
        }
        Some(Err(_)) => {
            drop(events);
            stop_tree(&runtime, &process, generation).await;
            finish_turn(&page, &store, held, reply, &target, &request, conversation, started, Status::Failed, Some(Coded::new(Code::PiFailed)), String::new(), String::new(), None, None).await;
            return;
        }
        Some(Ok(())) => {}
    }

    let mut rounds: Vec<RoundState> = Vec::new();
    let mut current_round: Option<i64> = None;
    let mut content = String::new();
    let mut thinking = String::new();
    let mut at_content: i64 = 0;
    let mut at_thinking: i64 = 0;
    let mut last_assistant: Option<AssistantFinal> = None;
    let mut settled: Option<bool> = None;
    let mut failed = false;
    let mut stopping = false;
    let mut stop_deadline: Option<Instant> = None;
    let mut closed_without_settle = false;
    let stop_grace = app.chats.pi.stop_grace();
    let mut append_failed = false;

    'turn: loop {
        if !stopping && *stop.borrow() {
            stopping = true;
            stop_deadline = Some(Instant::now() + stop_grace);
            let _ = tokio::time::timeout(Duration::from_millis(500), begin_stop(&process, &prompt_id)).await;
        }
        enum Next {
            Event(Option<Value>),
            Stop,
            Deadline,
        }
        let next = if stopping {
            let left = stop_deadline.unwrap_or_else(Instant::now).saturating_duration_since(Instant::now());
            tokio::select! {
                biased;
                ev = events.recv() => Next::Event(ev),
                _ = tokio::time::sleep(left) => Next::Deadline,
            }
        } else {
            tokio::select! {
                biased;
                _ = wait_stop(&mut stop) => Next::Stop,
                ev = events.recv() => Next::Event(ev),
            }
        };
        let value = match next {
            Next::Stop => continue,
            Next::Deadline => {
                // The abort did not settle inside the grace period: kill the whole tree now.
                drop(events);
                stop_tree(&runtime, &process, generation).await;
                finish_turn(&page, &store, held, reply, &target, &request, conversation, started, Status::Stopped, None, content, thinking, None, None).await;
                return;
            }
            Next::Event(None) => {
                if !stopping {
                    closed_without_settle = true;
                }
                break 'turn;
            }
            Next::Event(Some(v)) => v,
        };
        match value["type"].as_str().unwrap_or("") {
            "__parse_error" => {
                failed = true;
                break 'turn;
            }
            "response" => {
                if value["id"].as_str() == Some(prompt_id.as_str()) {
                    if value["success"].as_bool() != Some(true) || value["data"]["disposition"].as_str() == Some("handled") {
                        failed = true;
                        break 'turn;
                    }
                }
            }
            "extension_ui_request" => {
                // No extension is loaded in this pure-chat version, but a dialog must never hang Pi.
                let id = value["id"].clone();
                let answer = match value["method"].as_str().unwrap_or("") {
                    "confirm" => json!({ "type": "extension_ui_response", "id": id, "confirmed": false }),
                    "select" | "input" | "editor" => json!({ "type": "extension_ui_response", "id": id, "cancelled": true }),
                    _ => continue,
                };
                let _ = tokio::time::timeout(Duration::from_millis(500), process.send(answer)).await;
            }
            "message_start" if value["message"]["role"] == "assistant" && !stopping => {
                let round = rounds.len() as i64;
                match on(&store, move |s| s.begin_round(reply, round, at_content)).await {
                    Ok(()) => {
                        rounds.push(RoundState { round, at: at_content, text: String::new(), thinking: String::new() });
                        current_round = Some(round);
                    }
                    Err(Error::NotFound | Error::NotGenerating) => break 'turn,
                    Err(e) => eprintln!("pi round could not be saved: {e}"),
                }
            }
            "message_update" if !stopping && runtime.is_current(generation) => {
                let Some(round) = current_round else { continue };
                let update = &value["assistantMessageEvent"];
                match update["type"].as_str().unwrap_or("") {
                    "text_delta" => {
                        let delta = update["delta"].as_str().unwrap_or("");
                        if delta.is_empty() {
                            continue;
                        }
                        let d = delta.to_string();
                        if on(&store, move |s| s.append_round(reply, round, &d, "", "", ReasoningField::Thinking, None)).await.is_err() {
                            append_failed = true;
                            break 'turn;
                        }
                        emit_delta(&page, &request, conversation, reply, "", delta, at_thinking, at_content, started);
                        at_content += delta.encode_utf16().count() as i64;
                        content.push_str(delta);
                        if let Some(r) = rounds.iter_mut().find(|r| r.round == round) {
                            r.text.push_str(delta);
                        }
                    }
                    "thinking_delta" => {
                        let delta = update["delta"].as_str().unwrap_or("");
                        if delta.is_empty() {
                            continue;
                        }
                        let d = delta.to_string();
                        if on(&store, move |s| s.append_round(reply, round, "", &d, &d, ReasoningField::Thinking, None)).await.is_err() {
                            append_failed = true;
                            break 'turn;
                        }
                        emit_delta(&page, &request, conversation, reply, delta, "", at_thinking, at_content, started);
                        at_thinking += delta.encode_utf16().count() as i64;
                        thinking.push_str(delta);
                        if let Some(r) = rounds.iter_mut().find(|r| r.round == round) {
                            r.thinking.push_str(delta);
                        }
                    }
                    _ => {}
                }
            }
            "message_end" if value["message"]["role"] == "assistant" => {
                let m = &value["message"];
                let text = blocks_text(m);
                let think = blocks_thinking(m);
                let final_usage = m["usage"].clone();
                let stop_reason = m["stopReason"].as_str().map(str::to_string);
                let error_message = m["errorMessage"].as_str().filter(|s| !s.is_empty()).map(str::to_string);
                if !stopping {
                    let round = match current_round {
                        Some(r) => r,
                        None => {
                            let round = rounds.len() as i64;
                            match on(&store, move |s| s.begin_round(reply, round, at_content)).await {
                                Ok(()) => {
                                    rounds.push(RoundState { round, at: at_content, text: String::new(), thinking: String::new() });
                                    current_round = Some(round);
                                    round
                                }
                                Err(_) => {
                                    failed = true;
                                    break 'turn;
                                }
                            }
                        }
                    };
                    if runtime.is_current(generation) {
                        // Non-streaming and synthetic shapes may carry the text only in `message_end`; fold in what
                        // was not streamed so the store still has the complete reply.
                        let (missing_text, missing_think) = {
                            let r = rounds.iter().find(|r| r.round == round);
                            let missing_text = r.map_or(!text.is_empty(), |r| r.text.is_empty() && !text.is_empty());
                            let missing_think = r.map_or(!think.is_empty(), |r| r.thinking.is_empty() && !think.is_empty());
                            (
                                if missing_text { text.clone() } else { String::new() },
                                if missing_think { think.clone() } else { String::new() },
                            )
                        };
                        if !missing_text.is_empty() {
                            let d = missing_text.clone();
                            if on(&store, move |s| s.append_round(reply, round, &d, "", "", ReasoningField::Thinking, None)).await.is_ok() {
                                emit_delta(&page, &request, conversation, reply, "", &missing_text, at_thinking, at_content, started);
                                at_content += missing_text.encode_utf16().count() as i64;
                                content.push_str(&missing_text);
                            }
                        }
                        if !missing_think.is_empty() {
                            let d = missing_think.clone();
                            if on(&store, move |s| s.append_round(reply, round, "", &d, &d, ReasoningField::Thinking, None)).await.is_ok() {
                                emit_delta(&page, &request, conversation, reply, &missing_think, "", at_thinking, at_content, started);
                                at_thinking += missing_think.encode_utf16().count() as i64;
                                thinking.push_str(&missing_think);
                            }
                        }
                        let same = rounds.iter().find(|r| r.round == round).is_some_and(|r| r.thinking == think);
                        if !same {
                            let _ = on(&store, move |s| s.flush_reply(reply)).await;
                            let at = rounds.iter().find(|r| r.round == round).map_or(0, |r| r.at);
                            let final_round = MessageRound { round, at, reasoning: think.clone(), reasoning_field: ReasoningField::Thinking, extras: None };
                            let _ = on(&store, move |s| s.save_round(reply, &final_round)).await;
                        }
                    }
                }
                last_assistant = Some(AssistantFinal { stop_reason, error_message, usage: final_usage });
            }
            "turn_end" => {
                let _ = on(&store, move |s| s.flush_reply(reply)).await;
            }
            "agent_settled" => {
                settled = Some(value["aborted"].as_bool().unwrap_or(false));
                break 'turn;
            }
            _ => {}
        }
    }

    let stopped = stopping || *stop.borrow();
    let (status, error) = if stopped {
        (Status::Stopped, None)
    } else if failed || append_failed || closed_without_settle {
        (Status::Failed, Some(Coded::new(Code::PiFailed)))
    } else if let Some(aborted) = settled {
        if aborted {
            (Status::Stopped, None)
        } else {
            match last_assistant.as_ref() {
                Some(a) if a.stop_reason.as_deref() == Some("error") || a.error_message.is_some() => (Status::Failed, Some(Coded::new(Code::PiFailed))),
                Some(a) if a.stop_reason.as_deref() == Some("aborted") => (Status::Stopped, None),
                Some(_) => (Status::Done, None),
                None => (Status::Failed, Some(Coded::new(Code::PiFailed))),
            }
        }
    } else {
        (Status::Failed, Some(Coded::new(Code::PiFailed)))
    };

    drop(events);
    if status != Status::Done {
        stop_tree(&runtime, &process, generation).await;
    } else if !process.alive() {
        let _ = runtime.invalidate_generation(generation);
    }

    let usage = last_assistant.as_ref().and_then(|a| usage_json(&a.usage));
    let finish_reason = last_assistant.as_ref().and_then(|a| a.stop_reason.clone()).map(|r| if r == "toolUse" { "tool_calls".into() } else { r });
    finish_turn(
        &page,
        &store,
        held,
        reply,
        &target,
        &request,
        conversation,
        started,
        status,
        error,
        content,
        thinking,
        usage,
        finish_reason,
    )
    .await;
    if status == Status::Done {
        if let Ok(saved) = on(&store, move |s| s.path(conversation, reply)).await {
            let history = session::history_without_prompt(&saved, None);
            let key = session::history_key(&history, &target, &workspace);
            runtime.mark_reusable(generation, key);
        }
    }
}

async fn wait_stop(stop: &mut watch::Receiver<bool>) {
    let _ = stop.wait_for(|v| *v).await;
}

async fn begin_stop(process: &Arc<PiProcess>, prompt_id: &str) -> std::io::Result<()> {
    let _ = process.send(json!({ "id": format!("clear-{prompt_id}"), "type": "clear_queue" })).await;
    process.send(json!({ "id": format!("abort-{prompt_id}"), "type": "abort" })).await
}

async fn stop_tree(runtime: &Arc<PiRuntime>, process: &Arc<PiProcess>, generation: u64) {
    runtime.fence(generation);
    let _ = runtime.invalidate_generation(generation);
    process.terminate().await;
}

fn emit_delta(
    page: &Page,
    request: &str,
    conversation: ConversationId,
    reply: MessageId,
    thinking: &str,
    delta: &str,
    at_thinking: i64,
    at_content: i64,
    started: Instant,
) {
    let event = json!({
        "id": request,
        "conversation": conversation,
        "reply": reply,
        "thinking": thinking,
        "delta": delta,
        "at": { "thinking": at_thinking, "delta": at_content },
        "done": false,
        "elapsed_ms": started.elapsed().as_millis() as u64,
    });
    (page.emit)("chat://delta", event);
}

fn blocks_text(message: &Value) -> String {
    let mut out = String::new();
    if let Some(list) = message["content"].as_array() {
        for block in list {
            if block["type"] == "text" {
                if let Some(text) = block["text"].as_str() {
                    out.push_str(text);
                }
            }
        }
    } else if let Some(text) = message["content"].as_str() {
        out.push_str(text);
    }
    out
}

fn blocks_thinking(message: &Value) -> String {
    let mut out = String::new();
    if let Some(list) = message["content"].as_array() {
        for block in list {
            if block["type"] == "thinking" {
                if let Some(text) = block["thinking"].as_str() {
                    out.push_str(text);
                }
            }
        }
    }
    out
}

fn usage_json(usage: &Value) -> Option<Value> {
    if !usage.is_object() {
        return None;
    }
    let input = usage["input"].as_u64();
    let output = usage["output"].as_u64();
    let total = usage["totalTokens"].as_u64().or_else(|| match (input, output) {
        (Some(a), Some(b)) => Some(a + b),
        _ => None,
    });
    Some(json!({
        "prompt_tokens": input,
        "completion_tokens": output,
        "total_tokens": total,
        "pi_cache_read": usage["cacheRead"].as_u64(),
        "pi_cache_write": usage["cacheWrite"].as_u64(),
    }))
}

#[allow(clippy::too_many_arguments)]
async fn finish_turn(
    page: &Page,
    store: &Arc<ChatStore>,
    held: Turn,
    reply: MessageId,
    target: &Target,
    request: &str,
    conversation: ConversationId,
    started: Instant,
    status: Status,
    error: Option<Coded>,
    content: String,
    thinking: String,
    usage: Option<Value>,
    finish_reason: Option<String>,
) -> Option<i64> {
    let finish_result = Finish {
        status,
        content: Some(content),
        thinking: Some(thinking),
        model: Some(target.model.clone()),
        usage,
        finish_reason: finish_reason.clone(),
    };
    let version = loop {
        let f = finish_result.clone();
        match on(store, move |s| s.finish(reply, f)).await {
            Ok(version) => break Some(version),
            Err(Error::NotFound | Error::NotGenerating) => break None,
            Err(e) => {
                (page.log)(format!("A Pi reply could not be saved yet: {e}"));
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        }
    };
    drop(held);
    let mut event = json!({
        "id": request,
        "conversation": conversation,
        "reply": reply,
        "delta": "",
        "done": true,
        "status": status,
        "finish_reason": finish_reason,
        "sent": true,
        "elapsed_ms": started.elapsed().as_millis() as u64,
        "version": version,
    });
    if status == Status::Stopped {
        event["cancelled"] = json!(true);
    }
    if let Some(code) = error {
        event["error"] = UiErr::of(code).json();
    }
    (page.emit)("chat://delta", event);
    version
}
