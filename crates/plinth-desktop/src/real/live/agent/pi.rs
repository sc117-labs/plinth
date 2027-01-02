//! Pi, Plinth's own agent (the Chat page's Pi mode), as the second backend of the agent bridge.
//!
//! The model is, in this order, the o5.5 the Live engine has loaded (its own `POST /v1/chat/completions` on the port Live
//! already uses, probed with a tool request before it is offered), or the local model that runs in Plinth. Without either, Pi
//! is listed as not ready, with the reason. A run is an ordinary saved conversation of the Chat page: Pi mode, the Live
//! agent folder as its workspace, permission `ask` set explicitly (never `pi_full_default`) and read back before every turn.
//! Approval requests become `agent_permission` cards and are denied after 120 seconds; tools are never switched off, because
//! Pi on a model without tool support must fail, not turn into plain chat.

use super::super::super::{
    chats::live_pi,
    errors::{ui, UiErr, GO_LAUNCH, OPEN_LOGS, RETRY},
    state::{App, Instance},
};
use super::{
    defs::AgentInfo,
    hub::{BoxFut, PiDriver, PiTurn},
};
use plinth_chatstore::Target;
use plinth_core::msg::{Code, Coded};
use plinth_engines::{pi_component, Library};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{atomic::AtomicBool, Arc, Mutex, Weak},
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter};

/// The model name Pi and the chat page see for the Live engine's model.
pub const LIVE_ALIAS: &str = "plinth-live";
/// `Instance::engine` of the Live engine.
pub const LIVE_ENGINE: &str = "plinth_live";
/// Pi needs this much context (its own prompt and output budget live inside it).
pub const MIN_CONTEXT: u32 = 8192;

/// The Live engine as the chat code sees an instance, `None` unless this app's own engine process is alive.
pub async fn live_instance(app: &App) -> Option<Instance> {
    let mut slot = app.live.engine.lock().await;
    let eng = slot.as_mut()?;
    if !eng.alive() {
        return None;
    }
    let mut i = Instance::stopped();
    i.state = "running";
    i.name = "MiniCPM-o 5.5 (Live)".into();
    i.alias = LIVE_ALIAS.into();
    i.repo = LIVE_ALIAS.into();
    i.file = eng.model.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    i.engine = LIVE_ENGINE.into();
    i.port = eng.port;
    i.pid = eng.pid;
    i.ctx = eng.params["context"].as_u64().unwrap_or(0) as u32;
    i.instance_id = format!("live-{}-{}", eng.generation, eng.pid);
    Some(i)
}

fn chat_url(port: u16) -> String {
    format!("http://127.0.0.1:{port}/v1/chat/completions")
}

fn direct_client() -> reqwest::Result<reqwest::Client> {
    reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).connect_timeout(Duration::from_secs(5)).build()
}

/// One request to the Live engine, only while it still is the engine `inst` was when the turn began. The conversation goes
/// to a process this app started and owns, on 127.0.0.1, with no proxy.
pub(crate) async fn open_live(app: &Arc<App>, inst: &Instance, body: &Value, handed: &AtomicBool, log: impl Fn(String)) -> Result<reqwest::Response, UiErr> {
    let gone = || ui(Code::ChatNoModel, &[], &[GO_LAUNCH]);
    match live_instance(app).await {
        Some(now) if now.instance_id == inst.instance_id && now.port == inst.port && now.pid == inst.pid => {}
        _ => return Err(gone()),
    }
    let client = direct_client().map_err(|_| ui(Code::ChatGatewayDown, &[], &[OPEN_LOGS, RETRY]))?;
    handed.store(true, std::sync::atomic::Ordering::SeqCst);
    let resp = client.post(chat_url(inst.port)).json(body).send().await.map_err(|e| {
        log(format!("The chat request to the Live engine failed: {e}"));
        ui(Code::ChatGatewayDown, &[], &[OPEN_LOGS, RETRY])
    })?;
    if resp.status().is_success() {
        return Ok(resp);
    }
    let code = resp.status();
    let text = resp.text().await.unwrap_or_default();
    log(format!("The Live engine answered the chat request with {code}"));
    if code.as_u16() == 503 {
        return Err(ui(Code::ChatNotReady, &[], &[RETRY, OPEN_LOGS]));
    }
    Err(super::super::super::chat::refused(code.as_u16().into(), serde_json::from_str::<Value>(&text).map_or(Some(text), |v| super::super::super::chat::said(&v))))
}

// ---- which model Pi runs on -----------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Model {
    pub target: Target,
    /// The Live engine's own o5.5 (otherwise a local model of Plinth).
    #[cfg_attr(not(test), allow(dead_code))]
    pub live: bool,
    #[cfg_attr(not(test), allow(dead_code))]
    pub name: String,
}

/// Why Pi has no model right now: a note code for the page and the sentence.
pub type Reason = (&'static str, String);

type ProbeCache = Mutex<Option<(u16, u32, bool, String, Instant)>>;
static PROBE: ProbeCache = Mutex::new(None);
/// How long a failed probe is believed (a busy engine can time out once and answer later).
const PROBE_FAILURE_TTL: Duration = Duration::from_secs(15);

/// Asks the Live engine for one token with a tool in the request: a 200 with a `choices` answer means the endpoint exists and
/// takes tools. Cached for the life of that engine process; a failure is cached for a few seconds only.
pub async fn probe_live_chat(port: u16, pid: u32) -> Result<(), String> {
    if let Some((p, i, ok, why, at)) = PROBE.lock().unwrap_or_else(|e| e.into_inner()).clone() {
        if p == port && i == pid && (ok || at.elapsed() < PROBE_FAILURE_TTL) {
            return if ok { Ok(()) } else { Err(why) };
        }
    }
    let result = probe_once(port).await;
    *PROBE.lock().unwrap_or_else(|e| e.into_inner()) = Some((port, pid, result.is_ok(), result.clone().err().unwrap_or_default(), Instant::now()));
    result
}

async fn probe_once(port: u16) -> Result<(), String> {
    let client = direct_client().map_err(|e| e.to_string())?;
    let body = json!({
        "model": LIVE_ALIAS,
        "messages": [{ "role": "user", "content": "ok" }],
        "tools": [{ "type": "function", "function": { "name": "ls", "description": "list a folder", "parameters": { "type": "object", "properties": { "path": { "type": "string" } }, "required": ["path"] } } }],
        "max_tokens": 1,
        "temperature": 0,
        "stream": false,
    });
    let resp = client.post(chat_url(port)).timeout(Duration::from_secs(30)).json(&body).send().await.map_err(|e| format!("the Live engine did not answer a chat request: {e}"))?;
    let status = resp.status();
    if status.as_u16() == 404 {
        return Err("this Live engine build has no chat endpoint (POST /v1/chat/completions); use the engine build that serves it".to_string());
    }
    if !status.is_success() {
        return Err(format!("the Live engine refused a chat request with a tool (HTTP {status})"));
    }
    let v: Value = resp.json().await.map_err(|_| "the Live engine answered a chat request with something that is not JSON".to_string())?;
    if v["choices"].is_array() {
        Ok(())
    } else {
        Err("the Live engine's chat answer has no choices".to_string())
    }
}

/// The model Pi would run on now.
pub async fn choose_model(app: &Arc<App>) -> Result<Model, Reason> {
    let mut reason: Reason = ("pi_no_model", "Pi needs a model: start a Live call (it uses the Live model) or load a local model.".to_string());
    if let Some(inst) = live_instance(app).await {
        if inst.ctx < MIN_CONTEXT {
            reason = ("pi_context_small", format!("The Live engine's context is {} tokens; Pi needs at least {MIN_CONTEXT}.", inst.ctx));
        } else {
            match probe_live_chat(inst.port, inst.pid).await {
                Ok(()) => return Ok(Model { target: live_pi::local_target(&inst), live: true, name: inst.name.clone() }),
                Err(why) => reason = ("pi_endpoint_missing", why),
            }
        }
    }
    let local = app.instance.lock().unwrap_or_else(|p| p.into_inner()).clone();
    if local.state == "running" {
        if local.ctx > 0 && local.ctx < MIN_CONTEXT {
            return Err(("pi_context_small", format!("The local model's context is {} tokens; Pi needs at least {MIN_CONTEXT}.", local.ctx)));
        }
        if super::super::super::chat::template_supports_tools(&local).await == Some(false) {
            return Err(("pi_tools_unsupported", "The running local model's chat template does not support tools, and Pi would only chat.".to_string()));
        }
        return Ok(Model { target: live_pi::local_target(&local), live: false, name: local.name.clone() });
    }
    Err(reason)
}

/// The readiness of Pi for the agent list.
pub async fn info(app: &Arc<App>) -> AgentInfo {
    let root = app.library_root().await;
    let probe = tokio::task::spawn_blocking(move || {
        let st = pi_component::status(&Library::new(root));
        let local = if st.installed { None } else { pi_component::local_pi() };
        (st, local)
    })
    .await
    .ok();
    let mut out = AgentInfo { id: "pi", name: "Pi", found: true, connected: false, version: None, note: None, note_code: None, ready: false, download_bytes: None };
    let Some((st, local)) = probe else {
        out.note = Some("Pi's state could not be read.".into());
        return out;
    };
    app.chats.sync_pi_status(&st);
    if !st.supported && !local.as_ref().is_some_and(|l| l.compatible) {
        out.found = false;
        out.note = Some("Pi has no package for this platform.".into());
        out.note_code = Some("unsupported_platform");
        return out;
    }
    if !st.installed {
        if let Some(local) = local {
            out.version = local.version.clone();
            out.found = true;
            if local.compatible {
                out.connected = true;
                out.download_bytes = None;
                match choose_model(app).await {
                    Ok(_) => out.ready = true,
                    Err((code, why)) => {
                        out.note = Some(why);
                        out.note_code = Some(code);
                    }
                }
                return out;
            }
            out.download_bytes = st.supported.then_some(st.download_bytes);
            out.note = Some(match local.reason {
                Some("too_old") => format!("The Pi {} on this PC is older than {}; update it, or connect to install Pi {}.", out.version.as_deref().unwrap_or("?"), pi_component::LOCAL_MIN_VERSION, st.pinned_version),
                _ => "The Pi on this PC could not be started; connect to install Pi.".to_string(),
            });
            out.note_code = Some(if local.reason == Some("too_old") { "cli_too_old" } else { "pi_not_installed" });
            return out;
        }
        out.download_bytes = st.supported.then_some(st.download_bytes);
        out.note = Some(format!("Click connect to install Pi ({} MB, checked against a pinned SHA-256).", st.download_bytes / 1_000_000));
        out.note_code = Some("pi_not_installed");
        return out;
    }
    out.version = st.version.clone();
    out.connected = true;
    match choose_model(app).await {
        Ok(_) => out.ready = true,
        Err((code, why)) => {
            out.note = Some(why);
            out.note_code = Some(code);
        }
    }
    out
}

// ---- the driver the hub uses -----------------------------------------------------------------------------------------

/// Production `PiDriver`: the facade of `chats::live_pi`. Holds the app weakly (the hub lives inside it).
pub struct LivePi {
    app: Weak<App>,
    handle: AppHandle,
    /// folder -> the Pi conversation of this bridge for it
    conversations: Arc<Mutex<HashMap<PathBuf, i64>>>,
}

impl LivePi {
    pub fn new(app: &Arc<App>, handle: &AppHandle) -> LivePi {
        LivePi { app: Arc::downgrade(app), handle: handle.clone(), conversations: Arc::new(Mutex::new(HashMap::new())) }
    }
}

fn plain(c: Coded) -> String {
    UiErr::of(c).english()
}

impl PiDriver for LivePi {
    fn add_line(&self, conversation: i64, request: &str, line: String) -> Result<(), String> {
        let app = self.app.upgrade().ok_or("Plinth is closing")?;
        if live_pi::steer(&app, conversation, request, line) {
            Ok(())
        } else {
            Err("the Pi turn is not running".to_string())
        }
    }

    fn ready(&self) -> BoxFut<Result<(), (String, String)>> {
        let app = self.app.clone();
        Box::pin(async move {
            let app = app.upgrade().ok_or(("pi_not_ready".to_string(), "Plinth is closing".to_string()))?;
            let info = info(&app).await;
            if info.ready {
                return Ok(());
            }
            Err((info.note_code.unwrap_or("pi_not_ready").to_string(), info.note.unwrap_or_else(|| "Pi is not ready yet.".to_string())))
        })
    }

    fn start(&self, folder: PathBuf, task: String, full: bool, events: tokio::sync::mpsc::UnboundedSender<(String, Value)>) -> BoxFut<Result<PiTurn, String>> {
        let (app, handle) = (self.app.upgrade(), self.handle.clone());
        let known = self.conversations.lock().unwrap_or_else(|p| p.into_inner()).get(&folder).copied();
        let conversations = self.conversations.clone();
        Box::pin(async move {
            let app = app.ok_or("Plinth is closing")?;
            let model = choose_model(&app).await.map_err(|(_, why)| why)?;
            let title = format!("Live: {}", task.replace('\n', " "));
            let conversation = live_pi::conversation(&app, &folder, model.target.clone(), &title, known, full).await.map_err(plain)?;
            conversations.lock().unwrap_or_else(|p| p.into_inner()).insert(folder, conversation);
            // the page of the chat screen sees every event too: the run is an ordinary conversation there
            let emit: live_pi::Emit = Arc::new(move |event, v| {
                let _ = handle.emit(event, v.clone());
                let _ = events.send((event.to_string(), v));
            });
            let log: live_pi::Log = Arc::new(|line| eprintln!("pi (live agent): {line}"));
            let started = live_pi::send(&app, conversation, task, full, emit, log).await.map_err(plain)?;
            Ok(PiTurn { conversation, request: started.request, live_model: model.live })
        })
    }

    fn cancel(&self, request: &str) -> bool {
        self.app.upgrade().is_some_and(|app| live_pi::cancel(&app, request))
    }

    fn decide(&self, conversation: i64, request: &str, seq: i64, allow: bool) -> Result<(), String> {
        let app = self.app.upgrade().ok_or("Plinth is closing")?;
        live_pi::decide(&app, conversation, request, seq, allow).map_err(plain)
    }
}
