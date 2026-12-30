//! One Pi turn as the guest of the existing conversation store: the user message and empty reply are saved by the
//! same `begin_turn`, every streamed text/thinking fragment goes into `messages`/`message_rounds`, the final status is
//! saved by `finish`, and the turn opens only one Pi process at a time through `PiHost`. Late events of an old
//! process/generation are dropped; stop aborts Pi and then always ends its process tree.

use super::{
    super::{
        super::{errors::UiErr, state::App},
        on,
        own::Own,
        tools,
        turn::{checked, route, Ask, Route, Turn},
        Decision, DecisionSlot, Page,
    },
    changes::{self, ChangeError, Preview, TargetInfo},
    session, PiProcess, PiRuntime,
};
use plinth_chatstore::{
    ChatStore, ConversationId, Error, Finish, MessageId, MessageRound, ReasoningField, RequestPath, Role, Status, Target, TargetKind, ToolCall,
    ToolStatus, TurnOp, TurnRequest,
};
use plinth_core::msg::{Code, Coded};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::{oneshot, watch};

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
    // A chat template that declares it cannot call tools runs Pi in plain chat mode; tools are left off even when the
    // conversation's switch is on, and the page explains why.
    let template_tools = super::super::super::chat::template_supports_tools(&inst).await;
    let tools_enabled = own.pi_tools_enabled() && template_tools != Some(false);
    let tools: Vec<String> = own.pi_permission().tool_names(tools_enabled).into_iter().map(str::to_string).collect();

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
    tokio::spawn(run(
        app.clone(),
        page,
        held,
        store,
        conversation,
        target,
        inst,
        own,
        saved.request,
        saved.reply,
        request,
        stop,
        tools,
    ));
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
    mut held: Turn,
    store: Arc<ChatStore>,
    conversation: ConversationId,
    target: Target,
    inst: super::super::super::state::Instance,
    own: Own,
    path: RequestPath,
    reply: MessageId,
    request: String,
    mut stop: watch::Receiver<bool>,
    tools: Vec<String>,
) {
    let started = Instant::now();

    let Some(prompt_msg) = path.messages.last().filter(|m| m.role == Role::User).cloned() else {
        finish_turn(&page, &store, &mut held, reply, &target, &request, conversation, started, Status::Failed, Some(Coded::new(Code::PiFailed)), String::new(), String::new(), None, None).await;
        return;
    };
    let prompt_store = store.clone();
    let prompt_msg_for_io = prompt_msg.clone();
    let prompt = match tokio::task::spawn_blocking(move || session::prompt_of(&prompt_store, &prompt_msg_for_io)).await {
        Ok(Ok(p)) => p,
        _ => {
            finish_turn(&page, &store, &mut held, reply, &target, &request, conversation, started, Status::Failed, Some(Coded::new(Code::PiFailed)), String::new(), String::new(), None, None).await;
            return;
        }
    };

    let prepared = match app.chats.pi.prepare(&app, &store, conversation, &target, &inst, &own, &path, &prompt_msg, &tools).await {
        Ok(p) => p,
        Err(e) => {
            if *stop.borrow() {
                finish_turn(&page, &store, &mut held, reply, &target, &request, conversation, started, Status::Stopped, None, String::new(), String::new(), None, None).await;
            } else {
                finish_turn(&page, &store, &mut held, reply, &target, &request, conversation, started, Status::Failed, Some(e), String::new(), String::new(), None, None).await;
            }
            return;
        }
    };
    let (runtime, process, generation, workspace) = (prepared.runtime, prepared.process, prepared.generation, prepared.workspace);
    let pi_destination = changes::workspace_destination(&workspace);
    let confirm_timeout = app.chats.pi.confirm_timeout();
    let mut events = process.events.lock().await;

    if *stop.borrow() {
        drop(events);
        stop_tree(&runtime, &process, generation).await;
        finish_turn(&page, &store, &mut held, reply, &target, &request, conversation, started, Status::Stopped, None, String::new(), String::new(), None, None).await;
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
            finish_turn(&page, &store, &mut held, reply, &target, &request, conversation, started, Status::Stopped, None, String::new(), String::new(), None, None).await;
            return;
        }
        Some(Err(_)) => {
            drop(events);
            stop_tree(&runtime, &process, generation).await;
            finish_turn(&page, &store, &mut held, reply, &target, &request, conversation, started, Status::Failed, Some(Coded::new(Code::PiFailed)), String::new(), String::new(), None, None).await;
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
    let mut tool_rows: HashMap<String, ToolCall> = HashMap::new();
    let mut custom_fail: HashMap<String, String> = HashMap::new();
    let mut seq_next: i64 = 0;
    let changes = &app.chats.changes;

    'turn: loop {
        if !stopping && *stop.borrow() {
            stopping = true;
            stop_deadline = Some(Instant::now() + stop_grace);
            settle_tools(&mut tool_rows, ToolStatus::Stopped, None, &store, reply, &page, &request, conversation, changes).await;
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
                settle_tools(&mut tool_rows, ToolStatus::Stopped, None, &store, reply, &page, &request, conversation, changes).await;
                drop(events);
                stop_tree(&runtime, &process, generation).await;
                finalize_changes(changes, &page, conversation, reply, &request, &tool_rows).await;
                finish_turn(&page, &store, &mut held, reply, &target, &request, conversation, started, Status::Stopped, None, content, thinking, None, None).await;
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
                let method = value["method"].as_str().unwrap_or("");
                if method == "notify" {
                    if let Some(payload) = plinth_notify(&value) {
                        match payload["kind"].as_str().unwrap_or("") {
                            "context-files" => {
                                let files = sanitize_context_files(&payload["files"]);
                                if runtime.set_context_files(generation, files.clone()) {
                                    (page.emit)("chat://pi-context", json!({ "conversation": conversation, "files": files }));
                                }
                            }
                            "tool-decision" => {
                                let raw = payload["toolCallId"].as_str().unwrap_or("");
                                let action = payload["action"].as_str().unwrap_or("");
                                if let Some(existing) = tool_rows.get(raw).cloned() {
                                    let mut row = existing;
                                    match action {
                                        "allow" if row.status == ToolStatus::Awaiting => {
                                            row.status = ToolStatus::Running;
                                            update_tool_row(&store, reply, &row).await;
                                            emit_tool(changes, &page, &request, conversation, reply, &row);
                                            if let Some(slot) = tool_rows.get_mut(raw) { *slot = row; }
                                        }
                                        "block" => {
                                            let reason = sanitize_reason(payload["reason"].as_str().unwrap_or(""));
                                            row.status = ToolStatus::Failed;
                                            row.result = Some(reason);
                                            row.is_error = true;
                                            row.ms = Some(0);
                                            update_tool_row(&store, reply, &row).await;
                                            emit_tool(changes, &page, &request, conversation, reply, &row);
                                            if let Some(slot) = tool_rows.get_mut(raw) { *slot = row; }
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    continue;
                }
                let id = value["id"].clone();
                if method == "confirm" {
                    let Some(payload) = plinth_confirm(&value) else {
                        answer_confirm(&process, id, false).await;
                        continue;
                    };
                    let raw_call = payload["toolCallId"].as_str().unwrap_or("").to_string();
                    let tool_name = payload["toolName"].as_str().unwrap_or("").to_string();
                    let input = payload.get("input").cloned().unwrap_or(Value::Null);
                    let key = raw_call.clone();
                    let mut row = if let Some(existing) = tool_rows.get(&key).cloned() {
                        existing
                    } else {
                        let Ok(round) = ensure_tool_round(&mut rounds, &mut current_round, &store, reply, at_content).await else { break 'turn; };
                        let seq = seq_next;
                        seq_next += 1;
                        let arguments = serde_json::to_string(&input).unwrap_or_else(|_| "null".to_string());
                        let row = make_tool_row(seq, round, at_content, raw_call.clone(), &tool_name, arguments, reply);
                        tool_rows.insert(key.clone(), row.clone());
                        let stored = row.clone();
                        if on(&store, move |s| s.add_tool_call(reply, &stored)).await.is_err() {
                            break 'turn;
                        }
                        row
                    };
                    if !matches!(row.status, ToolStatus::Running | ToolStatus::Awaiting) {
                        answer_confirm(&process, id, false).await;
                        continue;
                    }
                    let is_change = tool_name == "write" || tool_name == "edit";
                    let host_writes = payload["hostWrites"].as_bool().unwrap_or(false);
                    // Remote (UNC/device) read/ls calls never auto-allow and never offer a remembered grant; the raw
                    // path check is only a lexical fallback and never touches the filesystem before the dialog.
                    let remote = payload["remote"].as_bool().unwrap_or(false)
                        || (!is_change && input.get("path").and_then(Value::as_str).is_some_and(changes::is_remote_or_device));
                    let mut remember_allowed = !remote;
                    let mut previewed: Option<(TargetInfo, String, bool, bool)> = None;
                    if is_change {
                        let allowed = tools.iter().any(|t| t == &tool_name);
                        let built = if allowed {
                            preview_change(&workspace, &tool_name, &input, &payload, changes.max_bytes())
                        } else {
                            Err(ChangeError::InvalidInput)
                        };
                        match built {
                            Ok(p) => {
                                let preview = Preview {
                                    seq: row.seq,
                                    tool: tool_name.clone(),
                                    path: p.target.path.clone(),
                                    inside: p.target.inside,
                                    can_remember: p.target.inside && !remote,
                                    new_file: p.new_file,
                                    diff: p.diff.clone(),
                                };
                                changes.set_preview(conversation, reply, preview);
                                remember_allowed = p.target.inside && !remote;
                                previewed = Some((p.target, p.diff, p.new_file, host_writes));
                            }
                            Err(e) => {
                                let reason = e.message().to_string();
                                fail_change(changes, &store, &page, &request, conversation, reply, &mut row, &mut tool_rows, &key, &mut custom_fail, reason).await;
                                answer_confirm(&process, id, false).await;
                                continue;
                            }
                        }
                    }
                    let auto_allowed = !remote && app.chats.granted(conversation, &row.server, &row.tool, &pi_destination) && (!is_change || remember_allowed);
                    if auto_allowed {
                        if let Some((target, diff, new_file, host_writes)) = previewed.clone() {
                            match allow_change(changes, conversation, reply, &row, &tool_name, &input, &workspace, &target, new_file, &diff, host_writes) {
                                Ok(evicted) => emit_evicted(&page, &evicted),
                                Err(e) => {
                                    let reason = e.message().to_string();
                                    fail_change(changes, &store, &page, &request, conversation, reply, &mut row, &mut tool_rows, &key, &mut custom_fail, reason).await;
                                    answer_confirm(&process, id, false).await;
                                    continue;
                                }
                            }
                        }
                        row.status = ToolStatus::Running;
                        update_tool_row(&store, reply, &row).await;
                        emit_tool(changes, &page, &request, conversation, reply, &row);
                        if let Some(slot) = tool_rows.get_mut(&key) { *slot = row; }
                        answer_confirm(&process, id, true).await;
                        continue;
                    }
                    // Move the row to awaiting and put its decision slot in place before telling the page, so an
                    // immediate press on Allow/Cancel cannot answer "chat_tool_gone".
                    row.status = ToolStatus::Awaiting;
                    update_tool_row(&store, reply, &row).await;
                    let (tx, rx) = oneshot::channel::<Decision>();
                    app.chats.wait_decision(request.clone(), row.seq, DecisionSlot {
                        conversation,
                        remember_allowed,
                        tx,
                    });
                    emit_tool_with(
                        changes,
                        &page,
                        &request,
                        conversation,
                        reply,
                        &row,
                        remote.then(|| json!({ "can_remember": false })),
                    );
                    if let Some(slot) = tool_rows.get_mut(&key) { *slot = row.clone(); }
                    enum ConfirmWait {
                        Answer(Option<Decision>),
                        Stop,
                        Timeout,
                    }
                    let outcome = tokio::select! {
                        biased;
                        _ = wait_stop(&mut stop) => ConfirmWait::Stop,
                        res = rx => ConfirmWait::Answer(res.ok()),
                        _ = tokio::time::sleep(confirm_timeout) => ConfirmWait::Timeout,
                    };
                    app.chats.drop_decision(&request, row.seq);
                    match outcome {
                        ConfirmWait::Answer(Some(Decision { allow: true, remember })) => {
                            if let Some((target, diff, new_file, host_writes)) = previewed.clone() {
                                match allow_change(changes, conversation, reply, &row, &tool_name, &input, &workspace, &target, new_file, &diff, host_writes) {
                                    Ok(evicted) => {
                                        emit_evicted(&page, &evicted);
                                        if remember && remember_allowed {
                                            app.chats.remember_grant(conversation, &row.server, &row.tool, &pi_destination);
                                        }
                                    }
                                    Err(e) => {
                                        let reason = e.message().to_string();
                                        fail_change(changes, &store, &page, &request, conversation, reply, &mut row, &mut tool_rows, &key, &mut custom_fail, reason).await;
                                        answer_confirm(&process, id, false).await;
                                        continue;
                                    }
                                }
                            } else if remember && remember_allowed {
                                app.chats.remember_grant(conversation, &row.server, &row.tool, &pi_destination);
                            }
                            row.status = ToolStatus::Running;
                            update_tool_row(&store, reply, &row).await;
                            emit_tool(changes, &page, &request, conversation, reply, &row);
                            if let Some(slot) = tool_rows.get_mut(&key) { *slot = row; }
                            answer_confirm(&process, id, true).await;
                        }
                        ConfirmWait::Timeout => {
                            changes.clear_preview(conversation, reply, row.seq);
                            (page.log)("A Pi tool call timed out waiting for confirmation and was denied".into());
                            row.status = ToolStatus::Denied;
                            row.result = Some(tools::DENIED.to_string());
                            row.is_error = true;
                            row.ms = Some(0);
                            update_tool_row(&store, reply, &row).await;
                            emit_tool(changes, &page, &request, conversation, reply, &row);
                            if let Some(slot) = tool_rows.get_mut(&key) { *slot = row; }
                            answer_confirm(&process, id, false).await;
                        }
                        ConfirmWait::Answer(_) => {
                            changes.clear_preview(conversation, reply, row.seq);
                            row.status = ToolStatus::Denied;
                            row.result = Some(tools::DENIED.to_string());
                            row.is_error = true;
                            row.ms = Some(0);
                            update_tool_row(&store, reply, &row).await;
                            emit_tool(changes, &page, &request, conversation, reply, &row);
                            if let Some(slot) = tool_rows.get_mut(&key) { *slot = row; }
                            answer_confirm(&process, id, false).await;
                        }
                        ConfirmWait::Stop => {
                            changes.clear_preview(conversation, reply, row.seq);
                            row.status = ToolStatus::Stopped;
                            row.result = None;
                            row.is_error = false;
                            row.ms = None;
                            update_tool_row(&store, reply, &row).await;
                            emit_tool(changes, &page, &request, conversation, reply, &row);
                            if let Some(slot) = tool_rows.get_mut(&key) { *slot = row; }
                            answer_confirm(&process, id, false).await;
                        }
                    }
                    continue;
                }
                let answer = match method {
                    "select" | "input" | "editor" => json!({ "type": "extension_ui_response", "id": id, "cancelled": true }),
                    _ => continue,
                };
                let _ = tokio::time::timeout(Duration::from_millis(500), process.send(answer)).await;
            }
            "tool_execution_start" if !stopping => {
                let raw_call = value["toolCallId"].as_str().unwrap_or("").to_string();
                if raw_call.is_empty() || tool_rows.contains_key(&raw_call) {
                    continue;
                }
                let raw_tool = value["toolName"].as_str().unwrap_or("").to_string();
                let arguments = serde_json::to_string(&value["args"]).unwrap_or_else(|_| "null".to_string());
                let Ok(round) = ensure_tool_round(&mut rounds, &mut current_round, &store, reply, at_content).await else { break 'turn; };
                let seq = seq_next;
                seq_next += 1;
                let mut row = make_tool_row(seq, round, at_content, raw_call.clone(), &raw_tool, arguments, reply);
                // Until the extension asks about this call, the start event is treated as a running call. An outside
                // call becomes awaiting only when its confirmation request arrives, with its decision slot already in place.
                row.status = ToolStatus::Running;
                tool_rows.insert(raw_call, row.clone());
                if let Err(e) = record_new_tool(&store, reply, &page, &request, conversation, &row, changes).await {
                    if matches!(e, Error::NotFound | Error::NotGenerating) {
                        break 'turn;
                    }
                    eprintln!("pi tool call could not be saved: {e}");
                }
            }
            "tool_execution_end" => {
                let raw_call = value["toolCallId"].as_str().unwrap_or("");
                if let Some(existing) = tool_rows.remove(raw_call) {
                    if custom_fail.remove(raw_call).is_some() {
                        // The host refused this call before execution (for example the snapshot could not be saved);
                        // its failure row and explanation were already stored and sent.
                        continue;
                    }
                    if matches!(existing.status, ToolStatus::Denied | ToolStatus::Stopped | ToolStatus::Interrupted) {
                        if existing.server == "file" && (existing.tool == "write" || existing.tool == "edit") {
                            changes.finish(conversation, reply, existing.seq);
                            if changes.call_fields(conversation, reply, existing.seq).is_some() {
                                emit_tool(changes, &page, &request, conversation, reply, &existing);
                            }
                        }
                        continue;
                    }
                    let mut row = existing;
                    if row.server == "file" && (row.tool == "write" || row.tool == "edit") {
                        changes.finish(conversation, reply, row.seq);
                    }
                    let is_error = value["isError"].as_bool().unwrap_or(false);
                    row.status = if is_error { ToolStatus::Failed } else { ToolStatus::Done };
                    row.result = tool_result_text(&value["result"]).map(cap_tool_result);
                    row.is_error = is_error;
                    row.ms = value["durationMs"].as_u64().map(|n| n.min(i64::MAX as u64) as i64);
                    update_tool_row(&store, reply, &row).await;
                    if let Some(extra) = tool_result_extra(&value["result"]) {
                        update_tool_extra(&store, reply, row.seq, &extra).await;
                    }
                    emit_tool(changes, &page, &request, conversation, reply, &row);
                }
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

    let active_end = if stopped || status == Status::Stopped { ToolStatus::Stopped } else { ToolStatus::Interrupted };
    settle_tools(&mut tool_rows, active_end, None, &store, reply, &page, &request, conversation, changes).await;

    drop(events);
    if status != Status::Done {
        stop_tree(&runtime, &process, generation).await;
    } else if !process.alive() {
        let _ = runtime.invalidate_generation(generation);
    }
    finalize_changes(changes, &page, conversation, reply, &request, &tool_rows).await;

    let usage = last_assistant.as_ref().and_then(|a| usage_json(&a.usage));
    let finish_reason = last_assistant.as_ref().and_then(|a| a.stop_reason.clone()).map(|r| if r == "toolUse" { "tool_calls".into() } else { r });
    finish_turn(
        &page,
        &store,
        &mut held,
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

async fn ensure_tool_round(
    rounds: &mut Vec<RoundState>,
    current_round: &mut Option<i64>,
    store: &Arc<ChatStore>,
    reply: MessageId,
    at_content: i64,
) -> Result<i64, ()> {
    if let Some(round) = *current_round {
        return Ok(round);
    }
    let round = rounds.len() as i64;
    match on(store, move |s| s.begin_round(reply, round, at_content)).await {
        Ok(()) => {
            rounds.push(RoundState { round, at: at_content, text: String::new(), thinking: String::new() });
            *current_round = Some(round);
            Ok(round)
        }
        Err(Error::NotFound | Error::NotGenerating) => Err(()),
        Err(e) => {
            eprintln!("pi round could not be saved: {e}");
            Err(())
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn make_tool_row(seq: i64, round: i64, at: i64, raw_call_id: String, raw_tool: &str, arguments: String, reply: MessageId) -> ToolCall {
    let call_id = tools::legal_label(&raw_call_id, &format!("call_{}_{}", reply.0, seq));
    let (server, tool) = if matches!(raw_tool, "read" | "ls" | "write" | "edit") {
        ("file".to_string(), raw_tool.to_string())
    } else {
        ("unknown".to_string(), tools::legal_label(raw_tool, "unknown"))
    };
    ToolCall {
        seq,
        round,
        at,
        call_id,
        server,
        tool,
        function_name: tools::legal_function_name(raw_tool),
        arguments,
        status: ToolStatus::Awaiting,
        result: None,
        is_error: false,
        ms: None,
        extra: None,
    }
}

struct ChangePreview {
    target: TargetInfo,
    new_file: bool,
    diff: String,
}

/// Resolves and previews a write/edit for the confirmation dialog before anything is saved or allowed.
fn preview_change(workspace: &std::path::Path, tool: &str, input: &Value, payload: &Value, max_bytes: u64) -> Result<ChangePreview, ChangeError> {
    let raw = input.get("path").and_then(Value::as_str).ok_or(ChangeError::InvalidInput)?;
    let resolved = payload.get("resolved").and_then(Value::as_str);
    let inside = payload.get("inside").and_then(Value::as_bool);
    let lexical = payload.get("lexical").and_then(Value::as_str);
    let mut target = changes::resolve_target(workspace, raw, resolved, inside, lexical)?;
    let original = changes::record_preview_state(&mut target, max_bytes)?;
    let (diff, new_file) = match tool {
        "write" => {
            let content = input.get("content").and_then(Value::as_str).ok_or(ChangeError::InvalidInput)?;
            changes::preview_write(&target.resolved, content, max_bytes)?
        }
        "edit" => {
            if let Some(bytes) = original.as_deref() {
                if std::str::from_utf8(bytes).is_err() {
                    return Err(ChangeError::Encoding);
                }
            }
            changes::preview_edit(input)?
        }
        _ => return Err(ChangeError::InvalidInput),
    };
    Ok(ChangePreview { target, new_file, diff })
}

/// Re-checks the previewed target against the filesystem right before a write/edit is allowed, then saves the original
/// snapshot and (for the overridden write/edit tools) performs the mutation in the host itself.
#[allow(clippy::too_many_arguments)]
fn allow_change(
    changes: &changes::Changes,
    conversation: ConversationId,
    reply: MessageId,
    row: &ToolCall,
    tool: &str,
    input: &Value,
    workspace: &std::path::Path,
    target: &TargetInfo,
    new_file: bool,
    diff: &str,
    host_writes: bool,
) -> Result<Vec<changes::EvictedNotice>, ChangeError> {
    let fresh = changes::revalidate_target(workspace, target, changes.max_bytes())?;
    let prep = changes.prepare(conversation, reply, row.seq, &row.call_id, tool, &fresh, new_file, diff)?;
    if host_writes {
        if let Err(e) = changes::apply_change(&fresh, tool, input) {
            changes.finish(conversation, reply, row.seq);
            return Err(e);
        }
    }
    Ok(prep.evicted)
}

fn emit_evicted(page: &Page, notices: &[changes::EvictedNotice]) {
    for notice in notices {
        (page.emit)("chat://pi-evicted", json!({
            "conversation": notice.conversation,
            "reply": notice.reply,
            "files": notice.files,
        }));
    }
}

/// Marks a write/edit as failed before it ever ran (invalid input, unsafe path or a snapshot that could not be saved).
/// The reason stays in the tool card; Pi is answered "not allowed" so the file is left untouched.
#[allow(clippy::too_many_arguments)]
async fn fail_change(
    changes: &changes::Changes,
    store: &Arc<ChatStore>,
    page: &Page,
    request: &str,
    conversation: ConversationId,
    reply: MessageId,
    row: &mut ToolCall,
    tool_rows: &mut HashMap<String, ToolCall>,
    key: &str,
    custom_fail: &mut HashMap<String, String>,
    reason: String,
) {
    changes.clear_preview(conversation, reply, row.seq);
    custom_fail.insert(key.to_string(), reason.clone());
    row.status = ToolStatus::Failed;
    row.result = Some(reason);
    row.is_error = true;
    row.ms = Some(0);
    update_tool_row(store, reply, row).await;
    emit_tool(changes, page, request, conversation, reply, row);
    if let Some(slot) = tool_rows.get_mut(key) {
        *slot = row.clone();
    }
}

/// After Pi's tree is gone, observes any prepared change of this reply so a stopped or interrupted write is recorded as
/// the file really is, and re-sends its card with the diff, applied state and undo info.
async fn finalize_changes(changes: &changes::Changes, page: &Page, conversation: ConversationId, reply: MessageId, request: &str, rows: &HashMap<String, ToolCall>) {
    changes.reconcile_reply(conversation, reply);
    for row in rows.values() {
        if row.server == "file" && (row.tool == "write" || row.tool == "edit") && changes.call_fields(conversation, reply, row.seq).is_some() {
            emit_tool(changes, page, request, conversation, reply, row);
        }
    }
    changes.clear_previews_for_reply(conversation, reply);
}

async fn record_new_tool(
    store: &Arc<ChatStore>,
    reply: MessageId,
    page: &Page,
    request: &str,
    conversation: ConversationId,
    row: &ToolCall,
    changes: &changes::Changes,
) -> Result<(), Error> {
    let stored = row.clone();
    let saved = on(store, move |s| s.add_tool_call(reply, &stored)).await;
    if saved.is_ok() {
        emit_tool(changes, page, request, conversation, reply, row);
    }
    saved
}

async fn update_tool_row(store: &Arc<ChatStore>, reply: MessageId, row: &ToolCall) {
    let (store, seq, status, result, is_error, ms) = (store.clone(), row.seq, row.status, row.result.clone(), row.is_error, row.ms);
    match on(&store, move |s| s.update_tool_call(reply, seq, status, result.as_deref(), is_error, ms)).await {
        Ok(()) | Err(Error::NotFound | Error::NotGenerating) => {}
        Err(e) => eprintln!("pi tool call could not be saved: {e}"),
    }
}

async fn update_tool_extra(store: &Arc<ChatStore>, reply: MessageId, seq: i64, extra: &Value) {
    let (store, extra) = (store.clone(), extra.clone());
    match on(&store, move |s| s.update_tool_call_extra(reply, seq, &extra)).await {
        Ok(()) | Err(Error::NotFound | Error::NotGenerating) => {}
        Err(e) => eprintln!("pi tool call extra could not be saved: {e}"),
    }
}

fn emit_tool(changes: &changes::Changes, page: &Page, request: &str, conversation: ConversationId, reply: MessageId, call: &ToolCall) {
    emit_tool_with(changes, page, request, conversation, reply, call, None);
}

fn emit_tool_with(changes: &changes::Changes, page: &Page, request: &str, conversation: ConversationId, reply: MessageId, call: &ToolCall, extra: Option<Value>) {
    let mut value = serde_json::to_value(call).unwrap_or_else(|_| json!({}));
    if let (Some(obj), Some(fields)) = (value.as_object_mut(), changes.call_fields(conversation, reply, call.seq).and_then(|v| v.as_object().cloned())) {
        for (key, val) in fields {
            obj.insert(key, val);
        }
    }
    if let (Some(obj), Some(extra)) = (value.as_object_mut(), extra.and_then(|v| v.as_object().cloned())) {
        for (key, val) in extra {
            obj.insert(key, val);
        }
    }
    (page.emit)("chat://tool", json!({ "id": request, "conversation": conversation, "reply": reply, "call": value }));
}

#[allow(clippy::too_many_arguments)]
async fn settle_tools(
    rows: &mut HashMap<String, ToolCall>,
    status: ToolStatus,
    result: Option<&str>,
    store: &Arc<ChatStore>,
    reply: MessageId,
    page: &Page,
    request: &str,
    conversation: ConversationId,
    changes: &changes::Changes,
) {
    let mut changed: Vec<ToolCall> = Vec::new();
    for row in rows.values_mut() {
        if matches!(row.status, ToolStatus::Awaiting | ToolStatus::Running) {
            row.status = status;
            row.result = result.map(str::to_string);
            row.is_error = matches!(status, ToolStatus::Failed);
            row.ms = if matches!(status, ToolStatus::Stopped | ToolStatus::Interrupted) { None } else { Some(0) };
            changed.push(row.clone());
        }
    }
    for row in changed {
        update_tool_row(store, reply, &row).await;
        emit_tool(changes, page, request, conversation, reply, &row);
    }
}

fn plinth_notify(value: &Value) -> Option<Value> {
    let message = value["message"].as_str()?;
    let parsed: Value = serde_json::from_str(message).ok()?;
    if parsed["plinth"].as_str() != Some("plinth-pi") {
        return None;
    }
    Some(parsed)
}

fn plinth_confirm(value: &Value) -> Option<Value> {
    let payload = plinth_notify(value)?;
    if payload["kind"].as_str() != Some("tool-confirm") {
        return None;
    }
    payload["toolCallId"].as_str()?;
    payload["toolName"].as_str()?;
    Some(payload)
}

fn sanitize_reason(reason: &str) -> String {
    let cleaned: String = reason.chars().filter(|c| !c.is_control()).take(1000).collect();
    if cleaned.trim().is_empty() {
        "Tool call blocked".to_string()
    } else {
        cleaned
    }
}

fn sanitize_context_files(value: &Value) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if let Some(list) = value.as_array() {
        for item in list {
            let Some(text) = item.as_str() else { continue };
            let cleaned: String = text.chars().filter(|c| !c.is_control()).take(4096).collect();
            let trimmed = cleaned.trim();
            if !trimmed.is_empty() && out.len() < 100 && !out.iter().any(|p| p == trimmed) {
                out.push(trimmed.to_string());
            }
        }
    }
    out
}

fn tool_result_text(result: &Value) -> Option<String> {
    if let Some(text) = result.as_str() {
        return Some(text.to_string());
    }
    if let Some(text) = result["content"].as_str() {
        return Some(text.to_string());
    }
    if let Some(list) = result["content"].as_array() {
        let mut parts: Vec<String> = Vec::new();
        for block in list {
            match block["type"].as_str().unwrap_or("") {
                "text" => {
                    if let Some(text) = block["text"].as_str() {
                        parts.push(text.to_string());
                    }
                }
                "image" => parts.push("[image output]".to_string()),
                _ => {}
            }
        }
        if !parts.is_empty() {
            return Some(parts.join("\n"));
        }
    }
    result["text"].as_str().map(str::to_string)
}

fn cap_tool_result(text: String) -> String {
    const MAX_TOOL_RESULT_BYTES: usize = 32 * 1024;
    if text.len() <= MAX_TOOL_RESULT_BYTES {
        return text;
    }
    let mut end = MAX_TOOL_RESULT_BYTES;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n\n[Output truncated: showing {end} of {} bytes. Longer output was not shown.]", &text[..end], text.len())
}

/// Keeps non-text blocks (images from `read`) in the stored opaque extra so a rebuilt Pi session still has them; the
/// card's plain result text only shows `[image output]` as its placeholder.
fn tool_result_extra(result: &Value) -> Option<Value> {
    let content = result["content"].as_array()?;
    if !content.iter().any(|block| block["type"].as_str().is_some_and(|kind| kind != "text")) {
        return None;
    }
    let extra = json!({ "plinth_tool_content": content.clone() });
    if extra.to_string().len() > 24 * 1024 * 1024 {
        eprintln!("pi image tool result was too large to keep in the conversation store");
        return None;
    }
    Some(extra)
}

async fn answer_confirm(process: &Arc<PiProcess>, id: Value, confirmed: bool) {
    let answer = json!({ "type": "extension_ui_response", "id": id, "confirmed": confirmed });
    let _ = tokio::time::timeout(Duration::from_millis(500), process.send(answer)).await;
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
    held: &mut Turn,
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
    held.release_running();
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
