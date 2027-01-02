//! Confirming by voice. Every confirmation card of Live (download, deploy, stop, a task for an agent, an approval an agent
//! asks for) can be answered by a click or by speaking; whichever comes first wins. The voice model answers the newest open
//! card with `answer_confirm{allow}` when the user agrees or refuses.
//!
//! One guard the model cannot see: the call is accepted only if user speech (audio above the page's speech level) arrived after
//! that card appeared, and a card needs speech of its own, so the model cannot approve its own request, and the
//! words that answered one card cannot answer the next. Without such speech the answer is `waiting_for_user`.

use super::super::state::App;
use super::{agent, tools};
use serde_json::{json, Map, Value};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter};

/// Same level as `SPEECH_RMS` of the page (`ui/js/live/call.js`): quieter is room noise.
pub const SPEECH_RMS: f32 = 0.018;

pub const TOOL_NAME: &str = "answer_confirm";

pub fn schema() -> Value {
    json!({ "type": "function", "function": {
        "name": TOOL_NAME,
        "description": "用户用语音同意或拒绝了屏幕上最新一张确认卡（下载、部署、停止、联网搜索、发任务给编码智能体、批准你的工具或智能体的操作）时调用：allow 为 true 表示同意，false 表示拒绝。只在用户刚刚明确回答了你的确认问题时调用；用户说了不相干的话、还没回答，或者只是你自己想确认时，不要调用。",
        "parameters": { "type": "object", "properties": {
            "allow": { "type": "boolean", "description": "true：用户同意；false：用户拒绝" }
        }, "required": ["allow"] }
    }})
}

#[derive(Default)]
struct Inner {
    /// Speech units heard while armed.
    seq: u64,
    /// False right after a card was answered, until a quiet unit has gone by: the rest of the words that answered it
    /// do not count for the next card.
    disarmed: bool,
    /// Open cards, oldest first, with the speech count when each appeared.
    cards: Vec<(String, u64)>,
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

impl VoiceState {
    /// One audio unit from the page (what `live_append_audio` carries).
    pub fn note_unit(&self, pcm: &[u8]) {
        self.note_level(rms_of(pcm));
    }

    pub fn note_level(&self, level: f32) {
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if level > SPEECH_RMS {
            if !g.disarmed {
                g.seq += 1;
            }
        } else {
            g.disarmed = false;
        }
    }

    /// The user answered with typed text instead of speech: it counts as the newest open card's answer once, exactly
    /// like a speech unit after the card appeared, and clears any previous voice answer's disarmed state.
    pub fn note_text(&self) {
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        g.disarmed = false;
        g.seq += 1;
    }

    /// A card is on screen now. Showing it again (a call that starts, a repeated tool call) keeps its first mark.
    pub fn card_shown(&self, id: &str) {
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if !g.cards.iter().any(|(c, _)| c == id) {
            let seq = g.seq;
            g.cards.push((id.to_string(), seq));
        }
    }

    /// The newest card that is still open, and whether user speech arrived after it appeared.
    pub fn newest_open(&self, is_open: impl Fn(&str) -> bool) -> Option<(String, bool)> {
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        g.cards.retain(|(id, _)| is_open(id));
        let seq = g.seq;
        g.cards.last().map(|(id, base)| (id.clone(), seq > *base))
    }

    /// A card was answered by voice: the speech that did it is used up for every card already on
    /// screen, including older ones still waiting behind the newest card.
    pub fn answered_by_voice(&self) {
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        g.disarmed = true;
        let seq = g.seq;
        for (_, base) in &mut g.cards {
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
    if id.starts_with("cua-") {
        return app.live.cua.pending_card().is_some_and(|c| c["id"].as_str() == Some(id));
    }
    let st = app.live.confirms.lock().unwrap_or_else(|p| p.into_inner());
    st.pending.get(id).is_some_and(|p| p.generation == st.generation)
}

fn allow_arg(arguments: Option<&Value>) -> Result<bool, String> {
    let obj: Map<String, Value> = match arguments {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(m)) => m.clone(),
        Some(Value::String(s)) => match serde_json::from_str::<Value>(s) {
            Ok(Value::Object(m)) => m,
            _ => return Err("arguments must be a JSON object".into()),
        },
        Some(_) => return Err("arguments must be a JSON object".into()),
    };
    if let Some(k) = obj.keys().find(|k| k.as_str() != "allow") {
        return Err(format!("unexpected argument {k}"));
    }
    match obj.get("allow") {
        Some(Value::Bool(b)) => Ok(*b),
        Some(Value::String(s)) if s.eq_ignore_ascii_case("true") => Ok(true),
        Some(Value::String(s)) if s.eq_ignore_ascii_case("false") => Ok(false),
        _ => Err("allow must be true or false".into()),
    }
}

/// Answers the newest open card with the user's spoken yes or no. Returns the tool result.
pub async fn answer(app: &Arc<App>, handle: &AppHandle, arguments: Option<&Value>) -> (bool, Value) {
    let allow = match allow_arg(arguments) {
        Ok(a) => a,
        Err(e) => return (false, json!({ "status": "error", "error": { "code": "invalid_arguments", "detail": e } })),
    };
    let Some((id, heard)) = app.live.voice.newest_open(|id| is_open(app, id)) else {
        return (true, json!({ "status": "nothing_to_confirm", "message": "现在没有等用户回答的确认卡。" }));
    };
    if !heard {
        return (true, json!({ "status": "waiting_for_user", "message": "用户还没有对这张确认卡说话回应。等用户回答后再调用，不要自己替用户决定。" }));
    }
    let result = if id.starts_with("agent-") {
        match agent::try_confirm(app, handle, &id, allow, None).await {
            Some(r) => r,
            None => Err("not an agent card".into()),
        }
    } else if id.starts_with("cua-") {
        super::cua::bridge::confirm(app, handle, &id, allow).await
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

/// Dispatch target of `handle_tool_call` for `answer_confirm`.
pub async fn handle_tool(app: Arc<App>, handle: AppHandle, call_id: String, arguments: Option<Value>) {
    let (ok, result) = answer(&app, &handle, arguments.as_ref()).await;
    tools::send_tool_result(&app, &call_id, result.clone()).await;
    let _ = handle.emit("live://event", json!({ "type": "live.tool.result", "tool_call_id": call_id, "name": TOOL_NAME, "ok": ok, "summary": result }));
}
