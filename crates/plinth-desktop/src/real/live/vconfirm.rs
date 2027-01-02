//! Confirming by voice. Every confirmation card of Live (download, deploy, stop, a task for an agent, an approval an agent
//! asks for) can be answered by a click or by speaking; whichever comes first wins. The voice model answers the approval card
//! that the page reports as currently shown, with answer_confirm{allow} when the user agrees or refuses.
//!
//! One guard the model cannot see: the call is accepted only if the page reported this exact card as shown and user speech
//! (audio above the page's speech level, or typed text) arrived after that report. Switching cards re-arms the guard. Without
//! a current page report or without such speech the answer is waiting_for_user and nothing is approved. There is no fallback
//! to the newest open card: an older hidden card can never be approved by words meant for the shown one.

use super::super::state::App;
use super::{agent, tools};
use serde_json::{json, Map, Value};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter};

/// Same level as SPEECH_RMS of the page (ui/js/live/call.js): quieter is room noise.
pub const SPEECH_RMS: f32 = 0.018;

pub const TOOL_NAME: &str = "answer_confirm";

pub fn schema() -> Value {
    json!({ "type": "function", "function": {
        "name": TOOL_NAME,
        "description": "用户用语音或键盘明确同意或拒绝了屏幕上当前显示的那张确认卡（下载、部署、停止、联网搜索、发任务给编码智能体、批准你的工具或智能体的操作）时调用：allow 为 true 表示同意，false 表示拒绝；card 必须原样填成屏幕提示里给出的当前确认卡 id，不要自己编造或改动。只有当系统提示某张卡当前显示在屏幕上时，才针对它询问用户并在这时调用；未显示的卡不要用语音询问，也不要调用；换了卡或没收到新提示时不要用旧卡的回答回答新卡。用户说了不相干的话、还没回答，或者只是你自己想确认时，不要调用；语音只在这张卡显示到屏幕上之后有效。",
        "parameters": { "type": "object", "properties": {
            "allow": { "type": "boolean", "description": "true：用户同意；false：用户拒绝" },
            "card": { "type": "string", "description": "屏幕上当前显示的确认卡 id（从屏幕提示中原样抄写）" }
        }, "required": ["allow", "card"] }
    }})
}

#[derive(Default)]
struct Inner {
    /// Speech units heard while armed.
    seq: u64,
    /// False right after a card was answered, until a quiet unit has gone by: the rest of the words that answered it
    /// do not count for the next card.
    disarmed: bool,
    /// The approval card the page last reported as shown, the page's shown-card token, and the speech count when it
    /// became shown. Audio/typed input tagged for another token (captured before a switch) never counts.
    shown: Option<(String, Option<u64>, u64)>,
    /// A real quiet audio unit (echo-cancelled residual below speech level) observed since the shown card changed.
    /// Speech before that quiet unit—words still in progress from the previous card, or any utterance started before
    /// the new card had been visible for about one unit—never counts for the new card.
    quiet_since_shown: bool,
}

#[derive(Default)]
pub struct VoiceState {
    inner: Mutex<Inner>,
}

/// RMS of 16 kHz float32 little-endian PCM.
pub fn rms_of(pcm: &[u8]) -> f32 {
    let mut sum = 0f64;
    let mut n = 0usize;
    for c in pcm.chunks_exact(4) {
        let v = f32::from_le_bytes([c[0], c[1], c[2], c[3]]);
        if v.is_finite() {
            sum += (v as f64) * (v as f64);
            n += 1;
        }
    }
    if n == 0 {
        0.0
    } else {
        (sum / n as f64).sqrt() as f32
    }
}

/// Whether input tagged with `token` belongs to the currently shown card. Untagged inputs only match a legacy
/// untagged page report (direct tests / older callers); with no card shown, any input may advance the counter because a
/// later report records its base after it.
fn shown_token_matches(shown: &Option<(String, Option<u64>, u64)>, token: Option<u64>) -> bool {
    match shown {
        Some((_, Some(expected), _)) => token == Some(*expected),
        Some((_, None, _)) => token.is_none(),
        None => true,
    }
}

impl VoiceState {
    /// One audio unit from the page (what live_append_audio carries).
    pub fn note_unit(&self, pcm: &[u8]) {
        self.note_unit_for(pcm, None);
    }

    pub fn note_unit_for(&self, pcm: &[u8], shown_token: Option<u64>) {
        self.note_level_for(rms_of(pcm), shown_token);
    }

    pub fn note_level(&self, level: f32) {
        self.note_level_for(level, None);
    }

    /// Speech is counted only when the audio was captured under the currently shown card's token and a real quiet
    /// unit was observed since that card became shown. A loud unit crossing a card switch or arriving before any
    /// silence never counts for the new card; a quiet unit (including echo-cancelled quiet during playback) arms it.
    pub fn note_level_for(&self, level: f32, shown_token: Option<u64>) {
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if !shown_token_matches(&g.shown, shown_token) {
            return;
        }
        if level > SPEECH_RMS {
            if g.shown.is_some() && !g.quiet_since_shown {
                return;
            }
            if !g.disarmed {
                g.seq += 1;
            }
        } else {
            g.disarmed = false;
            if g.shown.is_some() {
                g.quiet_since_shown = true;
            }
        }
    }

    /// The user answered with typed text instead of speech: it counts as user answer input once, exactly like a speech
    /// unit after the shown card appeared, and clears any previous voice answer's disarmed state.
    pub fn note_text(&self) {
        self.note_text_with_token(None);
    }

    /// Typed input counts only when it was sent for the currently shown card's token.
    pub fn note_text_with_token(&self, shown_token: Option<u64>) {
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if !shown_token_matches(&g.shown, shown_token) {
            return;
        }
        g.disarmed = false;
        g.seq += 1;
    }

    /// Page report: this approval card is the only one shown now (or None when no approval card is shown, the page was
    /// hidden, left or reloaded). Every report of a shown card re-arms the speech guard at the current speech count, so
    /// words from before it was shown (or before a chip switch re-showed it) never answer it. Returns true when the
    /// shown approval changed from None/another card to this id (or the page issued a new shown-card token).
    pub fn page_shown(&self, id: Option<&str>) -> bool {
        self.page_shown_with_token(id, None)
    }

    pub fn page_shown_with_token(&self, id: Option<&str>, token: Option<u64>) -> bool {
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let next = id.filter(|s| !s.is_empty()).map(|id| (id.to_string(), token));
        let changed = match (&g.shown, &next) {
            (Some((current_id, current_token, _)), Some((next_id, next_token))) => current_id != next_id || current_token != next_token,
            (None, Some(_)) | (Some(_), None) => true,
            (None, None) => false,
        };
        if !changed {
            return false;
        }
        // Every change of the shown card (automatic or manual) starts a fresh guard: nothing until a real quiet
        // unit has been observed for this shown card, so speech already in progress at the switch cannot count.
        g.quiet_since_shown = false;
        g.shown = next.map(|(id, token)| (id, token, g.seq));
        changed
    }

    /// Page is hidden, navigated away or reloaded: no approval card is on screen any more.
    pub fn page_hidden(&self) {
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        g.shown = None;
        g.quiet_since_shown = false;
    }

    /// The page-reported shown approval card, if it is still open, and whether counted input arrived after it became shown (and after quiet).
    pub fn shown_open(&self, is_open: impl Fn(&str) -> bool) -> Option<(String, bool)> {
        self.shown_open_for_answer(is_open).map(|(id, heard, _)| (id, heard))
    }

    /// The same plus whether the page used a shown-card token (real page reports), in which case the model answer
    /// must name this card explicitly so a delayed answer for an older card can never settle a newer one.
    pub fn shown_open_for_answer(&self, is_open: impl Fn(&str) -> bool) -> Option<(String, bool, bool)> {
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let Some((id, token, base)) = g.shown.clone() else { return None; };
        if !is_open(&id) {
            g.shown = None;
            g.quiet_since_shown = false;
            return None;
        }
        let seq = g.seq;
        Some((id, seq > base, token.is_some()))
    }

    /// A card was answered by voice: the input that did it is used up, so the next card needs its own answer.
    pub fn answered_by_voice(&self) {
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        g.disarmed = true;
        let seq = g.seq;
        if let Some((_, _, base)) = g.shown.as_mut() {
            if *base < seq {
                *base = seq;
            }
        }
    }
}

/// Whether a card is still waiting for an answer, in either card store.
fn is_open(app: &App, id: &str) -> bool {
    if id.starts_with("agent-") {
        return app.live.agent.has_card(id);
    }
    let st = app.live.confirms.lock().unwrap_or_else(|p| p.into_inner());
    st.pending.get(id).is_some_and(|p| p.generation == st.generation)
}

fn card_json(app: &App, id: &str) -> Option<Value> {
    if id.starts_with("agent-") {
        return app.live.agent.card(id);
    }
    let st = app.live.confirms.lock().unwrap_or_else(|p| p.into_inner());
    st.pending.get(id).map(|p| p.card.clone())
}

fn one_line(s: &str, max: usize) -> String {
    let flat = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let chars: Vec<char> = flat.chars().collect();
    if chars.len() > max {
        format!("{}…", chars[..max].iter().collect::<String>())
    } else {
        flat
    }
}

fn model_name(card: &Value) -> String {
    for v in [&card["model"]["say"], &card["model"]["name"], &card["model"]["file"], &card["model"], &card["name"], &card["file"]] {
        if let Some(s) = v.as_str() {
            let t = one_line(s, 80);
            if !t.is_empty() {
                return t;
            }
        }
    }
    "这个模型".to_string()
}

/// The model-side prompt for the approval card that just became the shown one. This is the only place an approval card
/// asks the model to speak to the user; hidden cards only return tool results that tell the model to wait.
fn shown_prompt(card: &Value) -> String {
    let name = model_name(card);
    match card["kind"].as_str().unwrap_or("") {
        "download_model" => {
            let bytes = card["bytes"].as_u64().or_else(|| card["model"]["bytes"].as_u64()).unwrap_or(0);
            let size = if bytes > 0 { format!("（约 {:.1} GB）", bytes as f64 / 1_000_000_000.0) } else { String::new() };
            format!("屏幕上现在显示的是下载模型“{name}”的确认卡{size}。请只针对这张卡，用一句短话把模型名和总大小告诉用户并问可不可以；用户明确同意或拒绝时调用 answer_confirm，用户点屏幕也可以；用户没回答、说的是别的事就不要调用，也不要自己替用户决定。")
        }
        "deploy" | "start_engine" => {
            let params = card["params"].as_object();
            let ctx = params.and_then(|p| p.get("context_length")).and_then(Value::as_u64).map(|n| format!("，上下文长度 {n}")).unwrap_or_default();
            let preset = params.and_then(|p| p.get("preset")).and_then(Value::as_str).map(|p| format!("，预设 {p}")).unwrap_or_default();
            let running = card["running_model"]["name"].as_str().map(|n| format!("；点 Deploy 后还会先停止当前正在运行的模型 {}", one_line(n, 60))).unwrap_or_default();
            format!("屏幕上现在显示的是部署 {name} 的确认卡（设置{ctx}{preset}{running}）。请只针对这张卡，用一句短话把设置告诉用户并问可不可以；用户点击 Deploy 或明确同意或拒绝时调用 answer_confirm，用户点屏幕也可以；用户没回答、说的是别的事就不要调用，也不要自己替用户决定。")
        }
        "stop_engine" => {
            let target = if card["target"].as_str() == Some("pilot") { "MiniCPM-o 5.5 (Pilot)".to_string() } else { name };
            format!("屏幕上现在显示的是停止 {target} 的确认卡。请只针对这张卡，用一句短话告诉用户将要停止它并问可不可以；用户点击确认或明确同意或拒绝时调用 answer_confirm，用户点屏幕也可以；用户没回答、说的是别的事就不要调用，也不要自己替用户决定。")
        }
        "web_search" => {
            let query = one_line(card["query"].as_str().unwrap_or(""), 200);
            let host = card["host"].as_str().unwrap_or("");
            let host_hint = if host.is_empty() { String::new() } else { format!("（搜索词会发给 {host}）") };
            format!("屏幕上现在显示的是确认联网搜索“{query}”的卡片{host_hint}。请只针对这张卡，用一句短话问用户要不要联网搜索；用户点击确认或明确同意或拒绝时调用 answer_confirm，用户点屏幕也可以；用户没回答、说的是别的事就不要调用，也不要自己替用户决定。")
        }
        "agent_task" => {
            let agent = card["agent"]["name"].as_str().unwrap_or("编码智能体");
            let task = one_line(card["task"].as_str().unwrap_or(""), 160);
            format!("屏幕上现在显示的是把任务交给 {agent} 的确认卡（任务：{task}）。请只针对这张卡，用一句短话告诉用户要交给谁做什么并问可不可以；用户点击发送或明确同意或拒绝时调用 answer_confirm，用户点屏幕也可以；用户没回答、说的是别的事就不要调用，也不要自己替用户决定。")
        }
        "agent_permission" => {
            let agent = card["agent"]["name"].as_str().unwrap_or("编码智能体");
            let action = super::agent::hub::action_phrase(card["action"].as_str().unwrap_or("other"));
            let title = one_line(card["title"].as_str().unwrap_or(""), 100);
            let summary = if title.is_empty() { String::new() } else { format!("（它自己写的说明，只是转述：{title}）") };
            format!("屏幕上现在显示的是 {agent} 的批准卡：它{action}{summary}。请只针对这张卡，用一句短话告诉用户它想做什么并问可不可以；用户明确同意或拒绝时调用 answer_confirm，用户点屏幕也可以；用户没回答、说的是别的事就不要调用，也不要自己替用户决定。")
        }
        _ => "屏幕上现在显示了一张确认卡。请只针对这张卡，用一句短话问用户是否同意；用户明确同意或拒绝时调用 answer_confirm，用户点屏幕也可以；用户没回答、说的是别的事就不要调用，也不要自己替用户决定。".to_string(),
    }
}

/// Page report of the shown approval card (None clears it). Re-arms the speech guard when a card becomes the shown one and
/// tells the model what is actually on screen; hidden cards get no spoken prompt.
pub async fn report_shown(app: &Arc<App>, id: Option<&str>) {
    report_shown_with_token(app, id, None).await;
}

/// Page report with the page's shown-card token; audio/typed input for another token never counts for this card.
pub async fn report_shown_with_token(app: &Arc<App>, id: Option<&str>, token: Option<u64>) {
    let changed = app.live.voice.page_shown_with_token(id, token);
    if !changed {
        return;
    }
    let Some(id) = id.filter(|s| !s.is_empty()) else { return; };
    if !is_open(app, id) {
        app.live.voice.page_hidden();
        return;
    }
    let Some(card) = card_json(app, id) else {
        app.live.voice.page_hidden();
        return;
    };
    let event_id = format!("live_shown_{}", app.seq.fetch_add(1, std::sync::atomic::Ordering::SeqCst));
    let prompt = format!("屏幕确认卡 id：{id}（调用 answer_confirm 时必须把 card 参数原样填成这个 id，不要念出来）。{}", shown_prompt(&card));
    tools::send_standalone_event(app, prompt, event_id).await;
}

fn allow_arg(arguments: Option<&Value>) -> Result<(bool, Option<String>), String> {
    let obj: Map<String, Value> = match arguments {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(m)) => m.clone(),
        Some(Value::String(s)) => match serde_json::from_str::<Value>(s) {
            Ok(Value::Object(m)) => m,
            _ => return Err("arguments must be a JSON object".into()),
        },
        Some(_) => return Err("arguments must be a JSON object".into()),
    };
    if let Some(k) = obj.keys().find(|k| k.as_str() != "allow" && k.as_str() != "card") {
        return Err(format!("unexpected argument {k}"));
    }
    let allow = match obj.get("allow") {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) if s.eq_ignore_ascii_case("true") => true,
        Some(Value::String(s)) if s.eq_ignore_ascii_case("false") => false,
        _ => return Err("allow must be true or false".into()),
    };
    let card = match obj.get("card") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => {
            let s = s.trim();
            if s.is_empty() { None } else { Some(s.to_string()) }
        }
        Some(_) => return Err("card must be a string".into()),
    };
    Ok((allow, card))
}

/// Answers the approval card the page reported as shown, with the user's spoken or typed yes or no. Returns the tool result.
pub async fn answer(app: &Arc<App>, handle: &AppHandle, arguments: Option<&Value>) -> (bool, Value) {
    let (allow, card) = match allow_arg(arguments) {
        Ok(a) => a,
        Err(e) => return (false, json!({ "status": "error", "error": { "code": "invalid_arguments", "detail": e } })),
    };
    let Some((id, heard, requires_card)) = app.live.voice.shown_open_for_answer(|id| is_open(app, id)) else {
        return (true, json!({ "status": "waiting_for_user", "message": "现在屏幕上没有显示可以回答的确认卡。不要用语音替用户回答，也不要自己替用户决定；等这张卡真正显示在屏幕上并听到用户回答后再调用。" }));
    };
    if let Some(card) = card.as_deref() {
        if card != id {
            return (true, json!({ "status": "waiting_for_user", "message": "模型这次回答的是另一张确认卡，不是现在屏幕上显示的那张。不要替用户决定；针对当前这张卡重新询问，调用 answer_confirm 时把 card 填成当前屏幕提示里的 id，并等用户对这张卡回答。" }));
        }
    }
    if requires_card && card.is_none() {
        return (true, json!({ "status": "waiting_for_user", "message": "缺少当前显示确认卡的 card 参数。针对当前这张卡重新询问，调用 answer_confirm 时把 card 填成屏幕提示里的 id；不要替用户决定。" }));
    }
    if !heard {
        return (true, json!({ "status": "waiting_for_user", "message": "用户还没有对当前显示的这张确认卡说话回应。等这张卡显示之后用户回答了再调用，不要自己替用户决定。" }));
    }
    let result = if id.starts_with("agent-") {
        match agent::try_confirm(app, handle, &id, allow, None).await {
            Some(r) => r,
            None => Err("not an agent card".into()),
        }
    } else {
        tools::confirm(app, handle, &id, allow, false).await
    };
    match result {
        Ok(_) => {
            app.live.voice.answered_by_voice();
            (
                true,
                json!({
                    "status": if allow { "confirmed" } else { "declined" },
                    "answered_by": "voice",
                    "message": if allow { "用户用语音同意了，已经照做；不要再问，简短告诉用户结果。" } else { "用户用语音拒绝了，没有执行；简短告诉用户已取消。" },
                }),
            )
        }
        Err(e) => (false, json!({ "status": "error", "detail": e })),
    }
}

/// Dispatch target of handle_tool_call for answer_confirm.
pub async fn handle_tool(app: Arc<App>, handle: AppHandle, call_id: String, arguments: Option<Value>) {
    let (ok, result) = answer(&app, &handle, arguments.as_ref()).await;
    tools::send_tool_result(&app, &call_id, result.clone()).await;
    let _ = handle.emit("live://event", json!({ "type": "live.tool.result", "tool_call_id": call_id, "name": TOOL_NAME, "ok": ok, "summary": result }));
}
