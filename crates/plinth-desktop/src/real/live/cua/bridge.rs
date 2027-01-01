//! Live wiring for Pilot command mode: typed/voice final transcripts start tasks, CUA model
//! tools observe/act through the safety state machine, and sensitive actions become Live
//! confirmation cards that default to deny. All window access stays in the native backend.

use super::prompt::{render_confirmation_reply, render_pilot_turn, TOOL_CLICK, TOOL_OBSERVE, TOOL_TYPE};
use super::state::*;
use super::types::*;
use crate::real::live::tools::{self, ToolCall};
use crate::real::live::{self as live_mod, engine as live_engine, tools as live_tools};
use crate::real::state::{now_ms, App};
use serde_json::{json, Value};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Emitter};

fn coded_cua(e: &CuaError) -> String {
    json!({ "code": e.code, "params": { "detail": e.detail } }).to_string()
}

fn emit(handle: &AppHandle, v: Value) {
    let _ = handle.emit("live://event", v);
}

fn status_value(app: &Arc<App>) -> Value {
    serde_json::to_value(app.live.cua.status()).unwrap_or_else(|_| json!({}))
}

pub fn status_json(app: &Arc<App>) -> Value {
    json!({ "supported": cfg!(windows), "state": status_value(app) })
}

pub fn emit_status(app: &Arc<App>, handle: &AppHandle) {
    emit(handle, json!({ "type": "live.cua.status", "supported": cfg!(windows), "status": status_value(app) }));
}

fn pending_card_id(app: &Arc<App>) -> Option<String> {
    app.live.cua.pending_card().and_then(|c| c["id"].as_str().map(str::to_string))
}

fn emit_resolved(handle: &AppHandle, id: &str, status: &str, reason: Option<&str>) {
    let mut v = json!({ "type": "live.confirm.resolved", "id": id, "status": status });
    if let Some(r) = reason { v["reason"] = json!(r); }
    emit(handle, v);
}

/// Spawn the input monitor once while Pilot mode is enabled; it pauses on real mouse/keyboard
/// activity, cancels on Esc, and exits when the mode is disabled or the app shuts down.
pub async fn ensure_monitor(app: &Arc<App>, handle: &AppHandle) {
    let mut slot = app.live.cua_monitor.lock().await;
    if slot.as_ref().is_some_and(|h| !h.is_finished()) { return; }
    let a = app.clone();
    let h = handle.clone();
    *slot = Some(tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_millis(120)).await;
            if !a.live.cua.is_enabled() { break; }
            let backend = a.live.cua.backend();
            let sample = tokio::task::spawn_blocking(move || backend.input_state()).await.ok().and_then(|r| r.ok());
            let Some(sample) = sample else { continue; };
            let before_card = pending_card_id(&a);
            let eff = a.live.cua.on_input_sample(sample, now_ms());
            if eff.cancelled {
                if let Some(id) = before_card { emit_resolved(&h, &id, "expired", Some("esc")); }
                emit_status(&a, &h);
            } else if eff.changed {
                emit_status(&a, &h);
            }
        }
    }));
}

async fn stop_monitor(app: &Arc<App>) {
    let mut slot = app.live.cua_monitor.lock().await;
    if let Some(h) = slot.take() { h.abort(); }
}

pub async fn set_enabled(app: &Arc<App>, handle: &AppHandle, enabled: bool) -> Value {
    let old_card = pending_card_id(app);
    app.live.cua.set_enabled(enabled, now_ms());
    if let Some(id) = old_card { emit_resolved(handle, &id, "expired", Some("disabled")); }
    if enabled { ensure_monitor(app, handle).await; } else { stop_monitor(app).await; }
    emit_status(app, handle);
    status_json(app)
}

pub async fn list_windows(app: &Arc<App>) -> Result<Value, String> {
    let cua = app.live.cua.clone();
    let windows = tokio::task::spawn_blocking(move || cua.list_windows()).await.map_err(|e| coded_cua(&CuaError::new(codes::UNSUPPORTED, e.to_string())))?.map_err(|e| coded_cua(&e))?;
    let items: Vec<Value> = windows.into_iter().filter(|w| w.eligible).map(|w| json!({
        "hwnd": w.hwnd,
        "pid": w.pid,
        "title": w.title,
        "process": w.process_name,
    })).collect();
    Ok(json!({ "windows": items }))
}

pub async fn choose_target(app: &Arc<App>, handle: &AppHandle, hwnd: i64, confirmed: bool) -> Result<Value, String> {
    let old_card = pending_card_id(app);
    let cua = app.live.cua.clone();
    let info = tokio::task::spawn_blocking(move || cua.choose_target(hwnd, confirmed, now_ms())).await.map_err(|e| coded_cua(&CuaError::new(codes::UNSUPPORTED, e.to_string())))?.map_err(|e| coded_cua(&e))?;
    if let Some(id) = old_card { emit_resolved(handle, &id, "expired", Some("target_changed")); }
    emit_status(app, handle);
    Ok(json!({
        "hwnd": info.hwnd, "pid": info.pid, "title": info.title, "process": info.process_name,
    }))
}

pub fn clear_target(app: &Arc<App>, handle: &AppHandle) {
    let old_card = pending_card_id(app);
    app.live.cua.clear_target(now_ms());
    if let Some(id) = old_card { emit_resolved(handle, &id, "expired", Some("target_cleared")); }
    emit_status(app, handle);
}

pub fn stop(app: &Arc<App>, handle: &AppHandle) {
    let old_card = pending_card_id(app);
    let had = app.live.cua.stop(now_ms());
    if let Some(id) = old_card { emit_resolved(handle, &id, "expired", Some("stop")); }
    if had { emit_status(app, handle); }
}

pub fn on_call_end(app: &Arc<App>, handle: &AppHandle, reason: &str) {
    let old_card = pending_card_id(app);
    if app.live.cua.call_ended(now_ms()) {
        if let Some(id) = old_card { emit_resolved(handle, &id, "expired", Some(reason)); }
        emit_status(app, handle);
    }
}

pub async fn shutdown(app: &Arc<App>) {
    stop_monitor(app).await;
    app.live.cua.call_ended(now_ms());
}

/// Wait until real user keyboard/mouse input has been quiet for the configured window, feeding
/// samples into the state machine (Esc cancels), then take a fresh observation for the task.
async fn quiet_and_observe(app: &Arc<App>, task: &TaskInfo) -> Result<ObservedTurn, CuaError> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
    loop {
        let cua = app.live.cua.clone();
        let backend = cua.backend();
        let sample = tokio::task::spawn_blocking(move || backend.input_state()).await.ok().and_then(|r| r.ok());
        if let Some(s) = sample {
            let idle = s.idle_ms;
            let esc = s.esc_down;
            let eff = cua.on_input_sample(s, now_ms());
            if eff.cancelled { return Err(CuaError::plain(codes::ESC)); }
            if !esc && idle >= cua.quiet_ms() { break; }
        }
        if tokio::time::Instant::now() >= deadline { break; }
        tokio::time::sleep(Duration::from_millis(80)).await;
    }
    let cua = app.live.cua.clone();
    let active = cua.active_task();
    if !active.is_some_and(|t| t.id == task.id && t.generation == task.generation) {
        return Err(CuaError::plain(codes::CANCELLED));
    }
    tokio::task::spawn_blocking(move || cua.observe(now_ms())).await.map_err(|e| CuaError::new(codes::UNSUPPORTED, e.to_string()))?
}

/// Send a pilot turn into the Live session as a standalone event plus one on-demand unit with
/// the target-window screenshot. Works in typing mode and in CUA voice mode (mic units are not
/// forwarded to the model while Pilot mode has a target; final captions drive the same path).
async fn send_pilot_turn(app: &Arc<App>, gen: Option<u64>, content: String, frame_b64: Option<&str>) -> Result<String, String> {
    let session = app.live.session.lock().await;
    let Some(s) = session.as_ref().filter(|s| !s.closed.load(Ordering::SeqCst) && gen.map(|g| s.generation == g).unwrap_or(true)) else {
        return Err(json!({ "code": "live_no_session", "params": { "detail": "" } }).to_string());
    };
    let event_id = live_tools::standalone_event_id(app);
    s.send(&json!({ "type": "input.standalone_event", "content": content, "event_id": event_id }))?;
    live_mod::expect_typing_reply(app);
    live_mod::send_silent_unit(s, frame_b64)
}

pub async fn typed_command(app: &Arc<App>, handle: &AppHandle, text: &str, _frame: Option<&str>, typing: bool) -> Result<Value, String> {
    app.live.typing.store(typing, Ordering::SeqCst);
    app.live.typing_pending.store(typing, Ordering::SeqCst);
    app.live.typing_nudges.store(0, Ordering::SeqCst);
    app.live.barge_suppress.store(false, Ordering::SeqCst);
    app.live.voice.note_text();
    let (generation, conversation_id) = {
        let session = app.live.session.lock().await;
        let Some(s) = session.as_ref() else { return Err(json!({ "code": "live_no_session", "params": { "detail": "" } }).to_string()); };
        if s.closed.load(Ordering::SeqCst) { return Err(json!({ "code": "live_no_session", "params": { "detail": "session is closed" } }).to_string()); }
        (s.generation, s.conversation_id.clone())
    };
    if !conversation_id.is_empty() {
        let _ = crate::real::live::conversation::append_entry(app, &conversation_id, "user", text, None, None);
    }
    // A typed answer to an open confirmation card (for example "yes" or "cancel") must reach
    // the model as a reply to that card, not replace the task and cancel the card it answers.
    if app.live.cua.pending_card().is_some() {
        let content = render_confirmation_reply(text);
        let input_id = send_pilot_turn(app, Some(generation), content, None).await?;
        emit_status(app, handle);
        return Ok(json!({ "ok": true, "cua": true, "confirmation_reply": true, "input_id": input_id }));
    }
    let task = app.live.cua.submit_typed_command(text, now_ms()).map_err(|e| coded_cua(&e))?;
    emit_status(app, handle);
    let turn = match quiet_and_observe(app, &task).await {
        Ok(t) => t,
        Err(e) => {
            emit_status(app, handle);
            app.log(handle, "warn", "live", format!("Pilot could not observe the target window: {e}"));
            return Err(coded_cua(&e));
        }
    };
    let content = render_pilot_turn(&task.transcript, &turn.rendered, None);
    let input_id = send_pilot_turn(app, Some(generation), content, turn.screenshot_b64.as_deref()).await?;
    emit_status(app, handle);
    Ok(json!({ "ok": true, "cua": true, "input_id": input_id, "obs_id": turn.obs_id }))
}

pub fn on_voice_interim(app: &Arc<App>, text: &str) {
    if app.live.cua.is_enabled() && app.live.cua.target().is_some() {
        app.live.cua.on_voice_interim(text);
    }
}

/// Voice final transcript entry point: only this final text starts or replaces a Pilot task.
/// Interim captions never reach here. The model gets the same <user_command>/<window_data> turn
/// as typed input, plus the target-window screenshot. While a confirmation card is open, the
/// final text is routed as an answer to that card instead so the original task and card survive.
pub async fn on_voice_final(app: &Arc<App>, handle: &AppHandle, gen: u64, text: &str) {
    if !app.live.cua.is_enabled() || app.live.cua.target().is_none() { return; }
    if app.live.gen.load(Ordering::SeqCst) != gen { return; }
    if app.live.cua.pending_card().is_some() {
        let reply = text.trim();
        if reply.is_empty() { return; }
        let content = render_confirmation_reply(reply);
        if let Err(e) = send_pilot_turn(app, Some(gen), content, None).await {
            app.log(handle, "warn", "live", format!("Pilot could not send a voice confirmation reply to the model: {e}"));
        }
        return;
    }
    let task = match app.live.cua.on_voice_final(text, now_ms()) {
        Ok(t) => t,
        Err(e) => {
            emit_status(app, handle);
            app.log(handle, "warn", "live", format!("Pilot ignored a final transcript: {e}"));
            return;
        }
    };
    emit_status(app, handle);
    let turn = match quiet_and_observe(app, &task).await {
        Ok(t) => t,
        Err(e) => {
            emit_status(app, handle);
            app.log(handle, "warn", "live", format!("Pilot could not observe the target window for a voice command: {e}"));
            return;
        }
    };
    let content = render_pilot_turn(&task.transcript, &turn.rendered, None);
    if let Err(e) = send_pilot_turn(app, Some(gen), content, turn.screenshot_b64.as_deref()).await {
        app.log(handle, "warn", "live", format!("Pilot could not send the observation to the model: {e}"));
    }
}

fn outcome_json(outcome: &ToolOutcome) -> Value {
    serde_json::to_value(outcome).unwrap_or_else(|_| json!({ "status": "error", "code": codes::UNSUPPORTED }))
}

fn tool_summary(outcome: &ToolOutcome) -> String {
    let v = json!({
        "status": outcome.status, "action": outcome.action, "target": outcome.target,
        "pattern": outcome.pattern, "code": outcome.code, "detail": outcome.detail,
        "card_id": outcome.card_id, "retry": outcome.retry,
    });
    serde_json::to_string(&v).unwrap_or_else(|_| "{}".into())
}

async fn send_model_result(app: &Arc<App>, target: Option<&live_tools::SessionTarget>, call_id: &str, content: Value, frame_b64: Option<&str>) {
    live_tools::send_tool_result_with_frame(app, target, call_id, content, frame_b64, true).await;
}

pub async fn handle_tool(app: Arc<App>, handle: AppHandle, call_id: String, call: &ToolCall, conversation_id: Option<&str>, session_target: Option<&live_tools::SessionTarget>) {
    let name = match call {
        ToolCall::CuaObserve => TOOL_OBSERVE,
        ToolCall::CuaClick { .. } => TOOL_CLICK,
        ToolCall::CuaType { .. } => TOOL_TYPE,
        _ => return,
    };
    let (ok, result, frame, conv_text) = match call {
        ToolCall::CuaObserve => {
            let cua = app.live.cua.clone();
            let res = tokio::task::spawn_blocking(move || cua.observe(now_ms())).await.unwrap_or_else(|e| Err(CuaError::new(codes::UNSUPPORTED, e.to_string())));
            match res {
                Ok(turn) => {
                    let result = json!({ "status": "ok", "obs_id": turn.obs_id, "observation": turn.rendered });
                    (true, result, turn.screenshot_b64.clone(), Some(format!("Pilot observed the target window ({} controls)", turn.nodes)))
                }
                Err(e) => (false, json!({ "status": "error", "code": e.code, "detail": e.detail }), None, Some(format!("Pilot observation refused: {}", e.code))),
            }
        }
        ToolCall::CuaClick { target: target_ref } => {
            let cua = app.live.cua.clone();
            let r = target_ref.clone();
            let out = tokio::task::spawn_blocking(move || cua.click(&r, now_ms())).await.unwrap_or_else(|e| ToolOutcome::error(codes::UNSUPPORTED, e.to_string(), None));
            let content = outcome_json(&out);
            if out.status == "awaiting_confirmation" {
                if let Some(card) = out.card.clone() {
                    if let Some(card_id) = out.card_id.clone() {
                        app.live.voice.card_shown(&card_id);
                        emit(&handle, json!({ "type": "live.confirm.request", "card": card }));
                    }
                }
            }
            let ok = out.status == "ok" || out.status == "awaiting_confirmation";
            let conv = match out.status.as_str() {
                "ok" => Some(format!("Pilot clicked {} in the target window ({})", out.target.clone().unwrap_or_default(), out.pattern.clone().unwrap_or_default())),
                "awaiting_confirmation" => Some(format!("Pilot asks to click {} in the target window", out.target.clone().unwrap_or_default())),
                _ => Some(format!("Pilot click refused: {}", out.code.clone().unwrap_or_default())),
            };
            (ok, content, out.screenshot_b64.clone(), conv)
        }
        ToolCall::CuaType { target: target_ref, text } => {
            let cua = app.live.cua.clone();
            let r = target_ref.clone();
            let t = text.clone();
            let out = tokio::task::spawn_blocking(move || cua.type_text(&r, &t, now_ms())).await.unwrap_or_else(|e| ToolOutcome::error(codes::UNSUPPORTED, e.to_string(), None));
            let content = outcome_json(&out);
            if out.status == "awaiting_confirmation" {
                if let Some(card) = out.card.clone() {
                    if let Some(card_id) = out.card_id.clone() {
                        app.live.voice.card_shown(&card_id);
                        emit(&handle, json!({ "type": "live.confirm.request", "card": card }));
                    }
                }
            }
            let ok = out.status == "ok" || out.status == "awaiting_confirmation";
            let conv = match out.status.as_str() {
                "ok" => Some(format!("Pilot typed into {} in the target window", out.target.clone().unwrap_or_default())),
                "awaiting_confirmation" => Some(format!("Pilot asks to overwrite {} in the target window", out.target.clone().unwrap_or_default())),
                _ => Some(format!("Pilot typing refused: {}", out.code.clone().unwrap_or_default())),
            };
            (ok, content, out.screenshot_b64.clone(), conv)
        }
        _ => return,
    };
    if let Some(cid) = conversation_id {
        let text = conv_text.unwrap_or_else(|| format!("Pilot {name}: {}", result["status"].as_str().unwrap_or("done")));
        let status = if ok { "ok" } else { "error" };
        crate::real::live::conversation::append_entry(&app, cid, "tool", &text, Some(name), Some(status));
    }
    let result_for_session = result.clone();
    send_model_result(&app, session_target, &call_id, result_for_session, frame.as_deref()).await;
    emit(&handle, json!({ "type": "live.tool.result", "tool_call_id": call_id, "name": name, "ok": ok, "summary": result }));
    emit_status(&app, &handle);
}

/// Live confirmation card click or voice answer. Deny never dispatches. Allow arms the action,
/// waits for input quiet and dispatches through the state machine's revalidation.
pub async fn confirm(app: &Arc<App>, handle: &AppHandle, id: &str, allow: bool) -> Result<Value, String> {
    let task_before = app.live.cua.active_task().map(|t| t.id);
    let cua = app.live.cua.clone();
    let id_owned = id.to_string();
    let res = tokio::task::spawn_blocking(move || cua.confirm_card(&id_owned, allow, now_ms())).await
        .map_err(|e| coded_cua(&CuaError::new(codes::UNSUPPORTED, e.to_string())))?
        .map_err(|e| coded_cua(&e))?;
    if res.status == "declined" {
        emit_resolved(handle, id, "declined", None);
        emit_status(app, handle);
        let a = app.clone();
        let h = handle.clone();
        tokio::spawn(async move {
            let content = "用户拒绝了这个电脑操作（user_declined），没有执行。不要执行它，请简短回应用户。".to_string();
            let _ = send_pilot_turn(&a, None, content, None).await;
        });
        return Ok(json!({ "status": "declined", "id": id }));
    }
    emit_resolved(handle, id, "confirmed", None);
    emit_status(app, handle);
    let a = app.clone();
    let h = handle.clone();
    let id2 = id.to_string();
    tauri::async_runtime::spawn(async move {
        execute_confirmed_after_quiet(a, h, id2, task_before).await;
    });
    Ok(json!({ "status": "confirmed", "id": id, "pending": true }))
}

async fn execute_confirmed_after_quiet(app: Arc<App>, handle: AppHandle, id: String, task_before: Option<u64>) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    let mut final_outcome: Option<ToolOutcome> = None;
    loop {
        let cua = app.live.cua.clone();
        let backend = cua.backend();
        if let Some(sample) = tokio::task::spawn_blocking(move || backend.input_state()).await.ok().and_then(|r| r.ok()) {
            let idle = sample.idle_ms;
            let esc = sample.esc_down;
            let before_card = pending_card_id(&app);
            let eff = app.live.cua.on_input_sample(sample, now_ms());
            if eff.cancelled {
                if let Some(cid) = before_card { emit_resolved(&handle, &cid, "expired", Some("esc")); }
                emit_status(&app, &handle);
                return;
            }
            if !esc && idle >= app.live.cua.quiet_ms() {
                let cua2 = app.live.cua.clone();
                let id2 = id.clone();
                let out = tokio::task::spawn_blocking(move || cua2.execute_confirmed(&id2, now_ms())).await
                    .unwrap_or_else(|e| ToolOutcome::error(codes::UNSUPPORTED, e.to_string(), None));
                if out.status == "blocked" && out.code.as_deref() == Some(codes::PAUSED) {
                    if tokio::time::Instant::now() >= deadline {
                        app.live.cua.expire_ready(&id, "user_input_timeout");
                        final_outcome = Some(ToolOutcome::error("cua_user_input_timeout", "user input did not settle before the retry deadline", None));
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(90)).await;
                    continue;
                }
                final_outcome = Some(out);
                break;
            }
        }
        if tokio::time::Instant::now() >= deadline {
            app.live.cua.expire_ready(&id, "user_input_timeout");
            final_outcome = Some(ToolOutcome::error("cua_user_input_timeout", "user input did not settle before the retry deadline", None));
            break;
        }
        tokio::time::sleep(Duration::from_millis(90)).await;
    }
    let outcome = match final_outcome {
        Some(o) => o,
        None => return,
    };
    emit_status(&app, &handle);
    // A new command, cancel, stop or call end replaced/cleared the task while waiting: never
    // deliver a stale confirmation result into the new turn.
    if app.live.cua.active_task().map(|t| t.id) != task_before {
        return;
    }
    let content = if outcome.status == "ok" {
        match (&outcome.observation, app.live.cua.active_task()) {
            (Some(obs), Some(task)) => render_pilot_turn(&task.transcript, obs, Some(&tool_summary(&outcome))),
            _ => format!("确认后的电脑操作已执行：{}", tool_summary(&outcome)),
        }
    } else if outcome.status == "blocked" && outcome.code.as_deref() == Some(codes::PAUSED) {
        "电脑操作仍在等待用户停止键盘或鼠标输入；先不要继续调用 cua 工具，简短告诉用户暂停中。".to_string()
    } else {
        format!("确认后的电脑操作没有执行：{}", tool_summary(&outcome))
    };
    if let Err(e) = send_pilot_turn(&app, None, content, outcome.screenshot_b64.as_deref()).await {
        app.log(&handle, "warn", "live", format!("Pilot could not send the confirmed action result: {e}"));
    }
    emit(&handle, json!({ "type": "live.tool.result", "tool_call_id": id, "name": "cua_confirm", "ok": outcome.status == "ok", "summary": outcome_json(&outcome) }));
}

// Keep references to the live engine module used by future direct observation helpers.
#[allow(dead_code)]
fn _engine_type_anchor(_: Option<&live_engine::LiveSession>) {}
