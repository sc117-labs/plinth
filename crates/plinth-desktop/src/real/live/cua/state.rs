//! Safety state machine for Pilot command mode.
//!
//! Responsibilities:
//! - off by default; one user-confirmed target window; all actions only on that target;
//! - a task starts only from the exact final transcript (typed or final voice caption), window
//!   text never starts or changes a task;
//! - re-observe before every action and resolve targets by stable signature, never stale refs;
//! - nothing dispatched after cancel / Esc / call end / stop / disable / target loss (a shared
//!   atomic cancel epoch is checked again inside the native UIA call right before the pattern);
//! - pause on real mouse/keyboard input with retry after quiet;
//! - send/delete/pay/overwrite require a confirmation card that defaults to deny; password
//!   fields, elevated windows and security windows are refused;
//! - a visible action record (no raw typed text is stored).

use super::policy::{click_policy, sanitize_untrusted, type_policy, ActionPolicy, ConfirmReason};
use super::prompt::render_observation;
use super::transcript::{CommandSource, TranscriptGate};
use super::types::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

pub const MAX_ACTION_LOG: usize = 40;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskInfo {
    pub id: u64,
    pub generation: u64,
    pub transcript: String,
    pub source: CommandSource,
    pub started_ms: u64,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ActionStatus {
    PendingConfirmation,
    ConfirmedWaiting,
    Ok,
    Declined,
    Blocked,
    Error,
    Cancelled,
    Expired,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ActionRecord {
    pub seq: u64,
    pub ts_ms: u64,
    pub action: String,
    pub target_role: ElementRole,
    pub target_name: String,
    pub target_aid: String,
    pub status: ActionStatus,
    /// Confirmation reason when the action was classified as send/delete/pay/overwrite.
    pub reason: Option<String>,
    /// Code or short outcome (blocked code, cancel reason, declined/expired).
    pub outcome: Option<String>,
    pub pattern: Option<String>,
    pub text_chars: Option<usize>,
    pub dispatched: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct CuaStatus {
    pub enabled: bool,
    pub state: String,
    pub target: Option<WindowTarget>,
    pub task: Option<TaskInfo>,
    pub paused: bool,
    pub esc_down: bool,
    pub pending_card: Option<Value>,
    pub confirm_ready: bool,
    pub quiet_ms: u32,
    pub action_log: Vec<ActionRecord>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ToolOutcome {
    /// `ok`, `awaiting_confirmation`, `blocked` or `error`.
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub card: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub card_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub obs_id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry: Option<bool>,
    #[serde(skip)]
    pub screenshot_b64: Option<String>,
}

impl ToolOutcome {
    pub fn ok(action: &str, target: &str, pattern: &str, obs: Option<&ObservedTurn>) -> Self {
        Self {
            status: "ok".into(), action: Some(action.into()), target: Some(target.into()), pattern: Some(pattern.into()),
            code: None, detail: None, card: None, card_id: None,
            observation: obs.map(|o| o.rendered.clone()), obs_id: obs.map(|o| o.obs_id),
            retry: None, screenshot_b64: obs.and_then(|o| o.screenshot_b64.clone()),
        }
    }
    pub fn awaiting_confirmation(card: Value, card_id: &str, target: &str) -> Self {
        Self {
            status: "awaiting_confirmation".into(), action: None, target: Some(target.into()), pattern: None,
            code: None, detail: None, card: Some(card), card_id: Some(card_id.into()),
            observation: None, obs_id: None, retry: None, screenshot_b64: None,
        }
    }
    pub fn blocked(code: &str, target: Option<String>, retry: bool) -> Self {
        Self {
            status: "blocked".into(), action: None, target, pattern: None, code: Some(code.into()), detail: None,
            card: None, card_id: None, observation: None, obs_id: None, retry: if retry { Some(true) } else { None }, screenshot_b64: None,
        }
    }
    pub fn error(code: &str, detail: impl Into<String>, target: Option<String>) -> Self {
        Self {
            status: "error".into(), action: None, target, pattern: None, code: Some(code.into()), detail: Some(detail.into()),
            card: None, card_id: None, observation: None, obs_id: None, retry: None, screenshot_b64: None,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct ObservedTurn {
    pub obs_id: u64,
    pub window: WindowTarget,
    pub rendered: String,
    pub nodes: usize,
    #[serde(skip)]
    pub screenshot_b64: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ConfirmResolution {
    /// `allowed` (waiting for quiet/revalidation via execute_confirmed) or `declined`.
    pub status: String,
    pub id: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct InputEffect {
    pub paused: bool,
    pub changed: bool,
    pub cancelled: bool,
    pub cancel_reason: Option<String>,
}

pub struct CuaManager {
    backend: std::sync::RwLock<Arc<dyn CuaBackend>>,
    inner: Mutex<Inner>,
    cancel_epoch: Arc<AtomicU64>,
    obs_seq: AtomicU64,
    quiet_ms: u32,
}

struct Inner {
    enabled: bool,
    target: Option<WindowTarget>,
    task: Option<TaskInfo>,
    /// Latest observation returned to the model for the active task. Its refs are the only refs
    /// `cua_click` / `cua_type` may use.
    model_obs: Option<Observation>,
    pending_card: Option<PendingConfirm>,
    ready: Option<ReadyAction>,
    user_active: bool,
    esc_down: bool,
    next_task_id: u64,
    next_card_id: u64,
    next_action_seq: u64,
    action_log: VecDeque<ActionRecord>,
    transcript: TranscriptGate,
}

#[derive(Clone)]
struct PendingAction {
    action: String,
    signature: ElementSignature,
    text: String,
    reason: ConfirmReason,
    target_name: String,
    target_role: ElementRole,
    target_aid: String,
    task_generation: u64,
    record_seq: u64,
}

struct PendingConfirm {
    id: String,
    card: Value,
    action: PendingAction,
}

struct ReadyAction {
    id: String,
    action: PendingAction,
}

fn finalize_obs(mut obs: Observation, obs_id: u64) -> Observation {
    obs.obs_id = obs_id;
    for (i, node) in obs.nodes.iter_mut().enumerate() {
        node.id = format!("o{}e{}", obs_id, i + 1);
    }
    obs
}

enum SignatureMatch<'a> {
    Found(&'a ObservedNode),
    Missing,
    Ambiguous,
    Disabled(&'a ObservedNode),
}

fn match_signature<'a>(obs: &'a Observation, sig: &ElementSignature) -> SignatureMatch<'a> {
    let mut found: Vec<&ObservedNode> = obs
        .nodes
        .iter()
        .filter(|n| n.role == sig.role && n.automation_id == sig.automation_id && n.name == sig.name && n.password == sig.password)
        .collect();
    match found.len() {
        0 => SignatureMatch::Missing,
        1 => {
            let n = found.pop().unwrap();
            if n.enabled { SignatureMatch::Found(n) } else { SignatureMatch::Disabled(n) }
        }
        _ => {
            let enabled: Vec<&ObservedNode> = found.iter().copied().filter(|n| n.enabled).collect();
            if enabled.len() == 1 { SignatureMatch::Found(enabled[0]) }
            else if enabled.is_empty() { SignatureMatch::Disabled(found[0]) }
            else { SignatureMatch::Ambiguous }
        }
    }
}

impl Inner {
    fn record(
        &mut self,
        now_ms: u64,
        action: &str,
        role: ElementRole,
        target_name: &str,
        target_aid: &str,
        status: ActionStatus,
        reason: Option<&str>,
        outcome: Option<&str>,
        pattern: Option<&str>,
        text_chars: Option<usize>,
        dispatched: bool,
    ) -> u64 {
        self.next_action_seq += 1;
        let seq = self.next_action_seq;
        let rec = ActionRecord {
            seq,
            ts_ms: now_ms,
            action: action.to_string(),
            target_role: role,
            target_name: sanitize_untrusted(target_name, 80),
            target_aid: sanitize_untrusted(target_aid, 60),
            status,
            reason: reason.map(str::to_string),
            outcome: outcome.map(str::to_string),
            pattern: pattern.map(str::to_string),
            text_chars,
            dispatched,
        };
        self.action_log.push_back(rec);
        while self.action_log.len() > MAX_ACTION_LOG {
            self.action_log.pop_front();
        }
        seq
    }

    fn update_record(&mut self, seq: u64, f: impl FnOnce(&mut ActionRecord)) {
        if let Some(rec) = self.action_log.iter_mut().find(|r| r.seq == seq) {
            f(rec);
        }
    }

    fn clear_confirm_locked(&mut self, status: ActionStatus, outcome: &str) {
        if let Some(pc) = self.pending_card.take() {
            self.update_record(pc.action.record_seq, |r| {
                r.status = status;
                r.outcome = Some(outcome.to_string());
            });
        }
        if let Some(ready) = self.ready.take() {
            self.update_record(ready.action.record_seq, |r| {
                r.status = status;
                r.outcome = Some(outcome.to_string());
            });
        }
    }
}

impl CuaManager {
    pub fn new(backend: Arc<dyn CuaBackend>) -> Self {
        Self::with_quiet_ms(backend, QUIET_MS)
    }

    pub fn with_quiet_ms(backend: Arc<dyn CuaBackend>, quiet_ms: u32) -> Self {
        Self {
            backend: std::sync::RwLock::new(backend),
            inner: Mutex::new(Inner {
                enabled: false,
                target: None,
                task: None,
                model_obs: None,
                pending_card: None,
                ready: None,
                user_active: false,
                esc_down: false,
                next_task_id: 0,
                next_card_id: 0,
                next_action_seq: 0,
                action_log: VecDeque::new(),
                transcript: TranscriptGate::new(),
            }),
            cancel_epoch: Arc::new(AtomicU64::new(0)),
            obs_seq: AtomicU64::new(0),
            quiet_ms,
        }
    }

    pub fn backend(&self) -> Arc<dyn CuaBackend> { self.backend.read().unwrap_or_else(|p| p.into_inner()).clone() }

    /// Swap the backend (tests use a deterministic fake; production never calls this).
    pub fn replace_backend(&self, backend: Arc<dyn CuaBackend>) {
        *self.backend.write().unwrap_or_else(|p| p.into_inner()) = backend;
    }
    pub fn cancel_epoch(&self) -> Arc<AtomicU64> { self.cancel_epoch.clone() }
    pub fn quiet_ms(&self) -> u32 { self.quiet_ms }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn next_obs_id(&self) -> u64 { self.obs_seq.fetch_add(1, Ordering::SeqCst) + 1 }

    fn gate_locked(&self, inner: &Inner) -> Result<(), CuaError> {
        if !inner.enabled { return Err(CuaError::plain(codes::DISABLED)); }
        if inner.target.is_none() { return Err(CuaError::plain(codes::NO_TARGET)); }
        let Some(task) = inner.task.as_ref() else { return Err(CuaError::plain(codes::NO_TASK)); };
        if self.cancel_epoch.load(Ordering::SeqCst) != task.generation {
            return Err(CuaError::plain(codes::CANCELLED));
        }
        if inner.esc_down { return Err(CuaError::plain(codes::ESC)); }
        if inner.user_active { return Err(CuaError::plain(codes::PAUSED)); }
        Ok(())
    }

    fn cancel_locked(&self, inner: &mut Inner, reason: &str, _now_ms: u64) -> bool {
        let had = inner.task.is_some() || inner.pending_card.is_some() || inner.ready.is_some();
        self.cancel_epoch.fetch_add(1, Ordering::SeqCst);
        inner.task = None;
        inner.model_obs = None;
        inner.clear_confirm_locked(ActionStatus::Cancelled, reason);
        had
    }

    fn invalidate_target_locked(&self, inner: &mut Inner, reason: &str, now_ms: u64) {
        self.cancel_locked(inner, reason, now_ms);
        inner.target = None;
    }

    /// Off by default. Disabling cancels any active task/card and forgets the target.
    pub fn set_enabled(&self, enabled: bool, now_ms: u64) {
        let mut inner = self.lock();
        if !enabled {
            self.cancel_locked(&mut inner, "disabled", now_ms);
            inner.target = None;
            inner.enabled = false;
            inner.esc_down = false;
        } else {
            inner.enabled = true;
        }
    }

    pub fn is_enabled(&self) -> bool { self.lock().enabled }

    pub fn status(&self) -> CuaStatus {
        let inner = self.lock();
        let state = if !inner.enabled {
            "off"
        } else if inner.pending_card.is_some() {
            "awaiting_confirmation"
        } else if inner.ready.is_some() {
            "confirming"
        } else if inner.task.is_some() {
            if inner.user_active { "paused" } else { "running" }
        } else {
            "idle"
        };
        CuaStatus {
            enabled: inner.enabled,
            state: state.to_string(),
            target: inner.target.clone(),
            task: inner.task.clone(),
            paused: inner.user_active,
            esc_down: inner.esc_down,
            pending_card: inner.pending_card.as_ref().map(|p| p.card.clone()),
            confirm_ready: inner.ready.is_some(),
            quiet_ms: self.quiet_ms,
            action_log: inner.action_log.iter().cloned().collect(),
        }
    }

    pub fn list_windows(&self) -> Result<Vec<WindowInfo>, CuaError> {
        if !self.lock().enabled { return Err(CuaError::plain(codes::DISABLED)); }
        self.backend().list_windows()
    }

    /// The user picks and confirms exactly one target window. Requires a confirmed, eligible,
    /// non-elevated, non-security window; changes cancel any active task/card.
    pub fn choose_target(&self, hwnd: i64, confirmed: bool, now_ms: u64) -> Result<WindowInfo, CuaError> {
        {
            let inner = self.lock();
            if !inner.enabled { return Err(CuaError::plain(codes::DISABLED)); }
        }
        if !confirmed {
            return Err(CuaError::plain(codes::UNCONFIRMED_TARGET));
        }
        let info = self.backend().probe_window(hwnd)?;
        if !info.eligible {
            let code = info.refuse_code.clone().unwrap_or_else(|| codes::TARGET_LOST.to_string());
            return Err(CuaError::plain(&code));
        }
        let target = WindowTarget { hwnd: info.hwnd, pid: info.pid, title: info.title.clone(), process_name: info.process_name.clone() };
        let mut inner = self.lock();
        if !inner.enabled { return Err(CuaError::plain(codes::DISABLED)); }
        self.cancel_locked(&mut inner, "target_changed", now_ms);
        inner.target = Some(target);
        inner.esc_down = false;
        Ok(WindowInfo { eligible: true, refuse_code: None, ..info })
    }

    pub fn clear_target(&self, now_ms: u64) {
        let mut inner = self.lock();
        self.cancel_locked(&mut inner, "target_cleared", now_ms);
        inner.target = None;
    }

    pub fn target(&self) -> Option<WindowTarget> { self.lock().target.clone() }

    /// Interim ASR caption: recorded for speculative planning only, never starts or changes a task.
    pub fn on_voice_interim(&self, text: &str) {
        let mut inner = self.lock();
        inner.transcript.on_interim(text);
    }

    /// Final voice transcript (the only voice entry point that can start a task).
    pub fn on_voice_final(&self, text: &str, now_ms: u64) -> Result<TaskInfo, CuaError> {
        self.begin_task(text, CommandSource::VoiceFinal, now_ms)
    }

    /// Typed command: typed input is already a final transcript.
    pub fn submit_typed_command(&self, text: &str, now_ms: u64) -> Result<TaskInfo, CuaError> {
        self.begin_task(text, CommandSource::Typed, now_ms)
    }

    fn begin_task(&self, raw_text: &str, source: CommandSource, now_ms: u64) -> Result<TaskInfo, CuaError> {
        let mut inner = self.lock();
        if !inner.enabled { return Err(CuaError::plain(codes::DISABLED)); }
        if inner.target.is_none() { return Err(CuaError::plain(codes::NO_TARGET)); }
        let text = raw_text.trim();
        if text.is_empty() { return Err(CuaError::new(codes::INVALID_TEXT, "empty command")); }
        if text.chars().count() > MAX_TEXT_CHARS {
            return Err(CuaError::new(codes::INVALID_TEXT, "command is longer than 2000 characters"));
        }
        if text.chars().any(|c| c == '\0' || (c.is_control() && c != '\n' && c != '\t')) {
            return Err(CuaError::new(codes::INVALID_TEXT, "command contains a control character"));
        }
        self.cancel_locked(&mut inner, "new_command", now_ms);
        let generation = self.cancel_epoch.load(Ordering::SeqCst);
        inner.transcript.on_final(text);
        inner.next_task_id += 1;
        let task = TaskInfo { id: inner.next_task_id, generation, transcript: text.to_string(), source, started_ms: now_ms };
        inner.task = Some(task.clone());
        Ok(task)
    }

    pub fn active_task(&self) -> Option<TaskInfo> { self.lock().task.clone() }
    pub fn model_observation(&self) -> Option<Observation> { self.lock().model_obs.clone() }
    pub fn pending_card(&self) -> Option<Value> { self.lock().pending_card.as_ref().map(|p| p.card.clone()) }
    pub fn action_log(&self) -> Vec<ActionRecord> { self.lock().action_log.iter().cloned().collect() }

    /// User stop button / cancel. Cancels the active task, pending card and confirmed-ready action
    /// and bumps the cancel epoch; the action record stays visible.
    pub fn cancel(&self, reason: &str, now_ms: u64) -> bool {
        let mut inner = self.lock();
        self.cancel_locked(&mut inner, reason, now_ms)
    }

    pub fn stop(&self, now_ms: u64) -> bool { self.cancel("stop", now_ms) }

    /// The Live call ended: nothing dispatched afterwards, pending cards expire. The chosen target
    /// stays selected for the next call while the feature remains enabled.
    pub fn call_ended(&self, now_ms: u64) -> bool {
        let mut inner = self.lock();
        let had = self.cancel_locked(&mut inner, "call_end", now_ms);
        inner.transcript.clear_speculative();
        had
    }

    /// Feed an OS input sample: recent mouse/keyboard activity pauses (dispatch is blocked while
    /// `idle_ms < quiet_ms`), Esc cancels the active task/card and stays latched until released.
    pub fn on_input_sample(&self, sample: InputState, now_ms: u64) -> InputEffect {
        let mut inner = self.lock();
        let active = sample.idle_ms < self.quiet_ms;
        let changed = inner.user_active != active || inner.esc_down != sample.esc_down;
        inner.user_active = active;
        inner.esc_down = sample.esc_down;
        let mut cancelled = false;
        let mut cancel_reason = None;
        if sample.esc_down && (inner.task.is_some() || inner.pending_card.is_some() || inner.ready.is_some()) {
            self.cancel_locked(&mut inner, "esc", now_ms);
            cancelled = true;
            cancel_reason = Some("esc".to_string());
        }
        InputEffect { paused: active, changed, cancelled, cancel_reason }
    }

    /// Read-only fresh observation for the active task. Blocked while paused/cancelled/off.
    pub fn observe(&self, _now_ms: u64) -> Result<ObservedTurn, CuaError> {
        let (target, task) = {
            let inner = self.lock();
            self.gate_locked(&inner)?;
            let target = inner.target.clone().unwrap();
            let task = inner.task.clone().unwrap();
            (target, task)
        };
        let obs_id = self.next_obs_id();
        let obs = match self.backend().observe(&target, obs_id, true) {
            Ok(o) => finalize_obs(o, obs_id),
            Err(e) => {
                let mut inner = self.lock();
                if e.is_target_lost() {
                    self.invalidate_target_locked(&mut inner, &e.code, _now_ms);
                }
                return Err(e);
            }
        };
        let mut inner = self.lock();
        self.gate_locked(&inner)?;
        let same = inner.task.as_ref().is_some_and(|t| t.id == task.id && t.generation == task.generation)
            && inner.target.as_ref() == Some(&target);
        if !same { return Err(CuaError::plain(codes::CANCELLED)); }
        inner.model_obs = Some(obs.clone());
        Ok(ObservedTurn {
            obs_id: obs.obs_id,
            window: obs.window.clone(),
            rendered: render_observation(&obs),
            nodes: obs.nodes.len(),
            screenshot_b64: obs.screenshot_b64.clone(),
        })
    }

    fn record_early_block(&self, inner: &mut Inner, action_name: &str, target_ref: &str, text_chars: Option<usize>, code: &str, now_ms: u64) -> u64 {
        inner.record(now_ms, action_name, ElementRole::Other, target_ref, "", ActionStatus::Blocked, None, Some(code), None, text_chars, false)
    }

    pub fn click(&self, target_ref: &str, now_ms: u64) -> ToolOutcome {
        self.request_action("click", target_ref, None, now_ms)
    }

    pub fn type_text(&self, target_ref: &str, text: &str, now_ms: u64) -> ToolOutcome {
        self.request_action("type", target_ref, Some(text.to_string()), now_ms)
    }

    fn request_action(&self, action_name: &str, target_ref: &str, text: Option<String>, now_ms: u64) -> ToolOutcome {
        let text_chars = text.as_ref().map(|t| t.chars().count());
        let action = match action_name {
            "click" => NativeAction::Click,
            _ => NativeAction::Type { text: text.clone().unwrap_or_default() },
        };
        if let NativeAction::Type { text } = &action {
            if text.chars().count() > MAX_TEXT_CHARS || text.contains('\0') || text.chars().any(|c| c.is_control() && c != '\n' && c != '\t') {
                return ToolOutcome::error(codes::INVALID_TEXT, "text is empty/too long or has a control character", None);
            }
        }
        // Phase 1: gate, pending card check and ref lookup from the latest observation only.
        let prep = {
            let mut inner = self.lock();
            if let Err(e) = self.gate_locked(&inner) {
                if inner.task.is_some() || matches!(e.code.as_str(), codes::PAUSED | codes::ESC) {
                    if inner.task.is_some() {
                        self.record_early_block(&mut inner, action_name, target_ref, text_chars, &e.code, now_ms);
                    }
                }
                return ToolOutcome::blocked(&e.code, None, e.code == codes::PAUSED);
            }
            if inner.pending_card.is_some() || inner.ready.is_some() {
                let target = inner.target.clone().unwrap();
                let task = inner.task.clone().unwrap();
                let _ = (&task, &target);
                return ToolOutcome::blocked(codes::CONFIRM_PENDING, None, false);
            }
            let task = inner.task.clone().unwrap();
            let target = inner.target.clone().unwrap();
            let node_opt = inner.model_obs.as_ref().and_then(|obs| obs.nodes.iter().find(|n| n.id == target_ref).cloned());
            let Some(node) = node_opt else {
                inner.record(now_ms, action_name, ElementRole::Other, target_ref, "", ActionStatus::Error, None, Some(codes::INVALID_REF), None, text_chars, false);
                return ToolOutcome::error(codes::INVALID_REF, "call cua_observe first and use an id from the latest observation", None);
            };
            if node.password {
                inner.record(now_ms, action_name, node.role, "", "", ActionStatus::Blocked, None, Some(codes::PASSWORD_FIELD), None, text_chars, false);
                return ToolOutcome::blocked(codes::PASSWORD_FIELD, None, false);
            }
            let sig = node.signature();
            let source_name = node.name.clone();
            (task, target, sig, source_name)
        };
        let (task, target, sig, source_name) = prep;

        // Phase 2: fresh re-observe before the action (UIA tree only; no model observation updated yet).
        let pre_id = self.next_obs_id();
        let fresh = match self.backend().observe(&target, pre_id, false) {
            Ok(o) => finalize_obs(o, pre_id),
            Err(e) => {
                let mut inner = self.lock();
                let code = e.code.clone();
                let status = if e.is_target_lost() { self.invalidate_target_locked(&mut inner, &code, now_ms); ActionStatus::Blocked } else { ActionStatus::Error };
                inner.record(now_ms, action_name, ElementRole::Other, &source_name, &sig.automation_id, status, None, Some(&code), None, text_chars, false);
                return if e.is_target_lost() { ToolOutcome::blocked(&code, Some(sanitize_untrusted(&source_name, 80)), false) } else { ToolOutcome::error(&code, &e.detail, Some(sanitize_untrusted(&source_name, 80))) };
            }
        };

        // Phase 3: revalidate gate/task/target, resolve signature in fresh tree, classify policy.
        enum Decision {
            Confirm(ConfirmReason, ObservedNode),
            Allow(ObservedNode),
        }
        let (decision, target_name) = {
            let mut inner = self.lock();
            if let Err(e) = self.gate_locked(&inner) {
                let code = if e.code == codes::NO_TASK { codes::CANCELLED.to_string() } else { e.code.clone() };
                if inner.task.is_some() || code == codes::CANCELLED {
                    inner.record(now_ms, action_name, ElementRole::Other, &source_name, &sig.automation_id, ActionStatus::Blocked, None, Some(&code), None, text_chars, false);
                }
                return ToolOutcome::blocked(&code, Some(sanitize_untrusted(&source_name, 80)), code == codes::PAUSED);
            }
            let same = inner.task.as_ref().is_some_and(|t| t.id == task.id && t.generation == task.generation)
                && inner.target.as_ref() == Some(&target);
            if !same {
                inner.record(now_ms, action_name, ElementRole::Other, &source_name, &sig.automation_id, ActionStatus::Blocked, None, Some(codes::CANCELLED), None, text_chars, false);
                return ToolOutcome::blocked(codes::CANCELLED, Some(sanitize_untrusted(&source_name, 80)), false);
            }
            if inner.pending_card.is_some() || inner.ready.is_some() {
                return ToolOutcome::blocked(codes::CONFIRM_PENDING, None, false);
            }
            let node = match match_signature(&fresh, &sig) {
                SignatureMatch::Found(n) => n.clone(),
                SignatureMatch::Missing => {
                    inner.record(now_ms, action_name, ElementRole::Other, &source_name, &sig.automation_id, ActionStatus::Blocked, None, Some(codes::TARGET_MISSING), None, text_chars, false);
                    return ToolOutcome::blocked(codes::TARGET_MISSING, Some(sanitize_untrusted(&source_name, 80)), false);
                }
                SignatureMatch::Disabled(n) => {
                    inner.record(now_ms, action_name, ElementRole::Other, &n.name, &n.automation_id, ActionStatus::Blocked, None, Some(codes::TARGET_DISABLED), None, text_chars, false);
                    return ToolOutcome::blocked(codes::TARGET_DISABLED, Some(sanitize_untrusted(&n.name, 80)), false);
                }
                SignatureMatch::Ambiguous => {
                    inner.record(now_ms, action_name, ElementRole::Other, &source_name, &sig.automation_id, ActionStatus::Blocked, None, Some(codes::TARGET_AMBIGUOUS), None, text_chars, false);
                    return ToolOutcome::blocked(codes::TARGET_AMBIGUOUS, Some(sanitize_untrusted(&source_name, 80)), false);
                }
            };
            let policy = match &action {
                NativeAction::Click => click_policy(&node),
                NativeAction::Type { text } => type_policy(&node, text),
            };
            let display_name = sanitize_untrusted(&node.name, 80);
            match policy {
                ActionPolicy::Refuse(code) => {
                    inner.record(now_ms, action_name, node.role, &node.name, &node.automation_id, ActionStatus::Blocked, None, Some(code), None, text_chars, false);
                    return ToolOutcome::blocked(code, Some(display_name), false);
                }
                ActionPolicy::Confirm(reason) => (Decision::Confirm(reason, node), display_name),
                ActionPolicy::Allow => (Decision::Allow(node), display_name),
            }
        };

        match decision {
            Decision::Confirm(reason, node) => {
                let mut inner = self.lock();
                if let Err(e) = self.gate_locked(&inner) {
                    inner.record(now_ms, action_name, node.role, &node.name, &node.automation_id, ActionStatus::Blocked, None, Some(&e.code), None, text_chars, false);
                    return ToolOutcome::blocked(&e.code, Some(target_name), e.code == codes::PAUSED);
                }
                let same = inner.task.as_ref().is_some_and(|t| t.id == task.id && t.generation == task.generation)
                    && inner.target.as_ref() == Some(&target);
                if !same {
                    inner.record(now_ms, action_name, node.role, &node.name, &node.automation_id, ActionStatus::Blocked, None, Some(codes::CANCELLED), None, text_chars, false);
                    return ToolOutcome::blocked(codes::CANCELLED, Some(target_name), false);
                }
                inner.next_card_id += 1;
                let card_id = format!("cua-{}", inner.next_card_id);
                let card = json!({
                    "id": card_id,
                    "kind": "cua_action",
                    "action": action_name,
                    "reason": reason.as_str(),
                    "target": target_name,
                    "target_role": node.role.as_str(),
                    "window": sanitize_untrusted(&target.title, 80),
                    "default": "deny",
                    "text_chars": text_chars,
                });
                let seq = inner.record(now_ms, action_name, node.role, &node.name, &node.automation_id, ActionStatus::PendingConfirmation, Some(reason.as_str()), None, None, text_chars, false);
                let pending = PendingAction {
                    action: action_name.to_string(),
                    signature: node.signature(),
                    text: text.clone().unwrap_or_default(),
                    reason,
                    target_name: target_name.clone(),
                    target_role: node.role,
                    target_aid: node.automation_id.clone(),
                    task_generation: task.generation,
                    record_seq: seq,
                };
                inner.pending_card = Some(PendingConfirm { id: card_id.clone(), card: card.clone(), action: pending });
                ToolOutcome::awaiting_confirmation(card, &card_id, &target_name)
            }
            Decision::Allow(node) => {
                // Clear stale model refs before dispatch: any later tool call must observe again.
                {
                    let mut inner = self.lock();
                    if let Err(e) = self.gate_locked(&inner) {
                        inner.record(now_ms, action_name, node.role, &node.name, &node.automation_id, ActionStatus::Blocked, None, Some(&e.code), None, text_chars, false);
                        return ToolOutcome::blocked(&e.code, Some(target_name), e.code == codes::PAUSED);
                    }
                    if inner.pending_card.is_some() || inner.ready.is_some() {
                        return ToolOutcome::blocked(codes::CONFIRM_PENDING, None, false);
                    }
                    inner.model_obs = None;
                }
                let req = NativeActRequest {
                    target: target.clone(),
                    signature: node.signature(),
                    action: action.clone(),
                    gate: ActGate { cancel_epoch: self.cancel_epoch.clone(), expected_epoch: task.generation, quiet_ms: self.quiet_ms },
                    approved_reason: None,
                };
                let act_out = self.backend().act(req);
                self.finish_untracked_act(act_out, action_name, target, task, node.role, node.automation_id.clone(), node.name.clone(), text_chars, now_ms)
            }
        }
    }

    fn finish_untracked_act(
        &self,
        act_out: ActOutcome,
        action_name: &str,
        target: WindowTarget,
        task: TaskInfo,
        role: ElementRole,
        aid: String,
        name: String,
        text_chars: Option<usize>,
        now_ms: u64,
    ) -> ToolOutcome {
        let display_name = sanitize_untrusted(&name, 80);
        match act_out {
            Ok(success) => {
                {
                    let mut inner = self.lock();
                    inner.record(now_ms, action_name, role, &name, &aid, ActionStatus::Ok, None, None, Some(&success.pattern), text_chars, true);
                }
                let obs = self.observe_after_action(&target, &task, now_ms);
                ToolOutcome::ok(action_name, &display_name, &success.pattern, obs.as_ref())
            }
            Err(fail) => {
                let code = fail.code.clone();
                let dispatched = fail.dispatched;
                let detail = fail.detail.clone();
                let (status, retry) = {
                    let mut inner = self.lock();
                    let mut status = if dispatched {
                        ActionStatus::Error
                    } else if matches!(code.as_str(), codes::CANCELLED | codes::ESC | codes::PAUSED | codes::TARGET_MISSING | codes::TARGET_DISABLED | codes::TARGET_AMBIGUOUS | codes::PASSWORD_FIELD | codes::CONFIRM_REQUIRED) {
                        ActionStatus::Blocked
                    } else {
                        ActionStatus::Error
                    };
                    if code == codes::ESC {
                        inner.esc_down = true;
                        self.cancel_locked(&mut inner, "esc", now_ms);
                        status = ActionStatus::Cancelled;
                    } else if code == codes::PAUSED {
                        inner.user_active = true;
                    } else if code == codes::CANCELLED {
                        // Only cancel the task this action belonged to; a new command may already
                        // have replaced it with a fresh generation.
                        if inner.task.as_ref().is_some_and(|t| t.id == task.id && t.generation == task.generation) {
                            self.cancel_locked(&mut inner, "cancelled", now_ms);
                        }
                    } else if code == codes::TARGET_MISSING || code == codes::TARGET_DISABLED || code == codes::TARGET_AMBIGUOUS || code == codes::PASSWORD_FIELD {
                        // keep task alive; the model sees a fresh observation next
                    }
                    inner.record(now_ms, action_name, role, &name, &aid, status, None, Some(&code), None, text_chars, dispatched);
                    (status, code == codes::PAUSED)
                };
                if dispatched {
                    ToolOutcome::error(&code, detail, Some(display_name))
                } else if status == ActionStatus::Cancelled {
                    ToolOutcome::blocked(&code, Some(display_name), false)
                } else if retry {
                    ToolOutcome::blocked(&code, Some(display_name), true)
                } else if code == codes::TARGET_MISSING || code == codes::TARGET_DISABLED || code == codes::TARGET_AMBIGUOUS || code == codes::PASSWORD_FIELD || code == codes::CONFIRM_REQUIRED {
                    ToolOutcome::blocked(&code, Some(display_name), false)
                } else {
                    ToolOutcome::error(&code, detail, Some(display_name))
                }
            }
        }
    }

    fn observe_after_action(&self, target: &WindowTarget, task: &TaskInfo, now_ms: u64) -> Option<ObservedTurn> {
        let post_id = self.next_obs_id();
        let post = match self.backend().observe(target, post_id, true) {
            Ok(o) => finalize_obs(o, post_id),
            Err(e) => {
                let mut inner = self.lock();
                if e.is_target_lost() { self.invalidate_target_locked(&mut inner, &e.code, now_ms); }
                return None;
            }
        };
        let mut inner = self.lock();
        if self.gate_locked(&inner).is_err() { return None; }
        let same = inner.task.as_ref().is_some_and(|t| t.id == task.id && t.generation == task.generation)
            && inner.target.as_ref() == Some(target);
        if !same { return None; }
        // Only hand fresh refs to the model if its observation slot is empty (no newer observation).
        if inner.model_obs.is_none() {
            inner.model_obs = Some(post.clone());
        }
        Some(ObservedTurn {
            obs_id: post.obs_id,
            window: post.window.clone(),
            rendered: render_observation(&post),
            nodes: post.nodes.len(),
            screenshot_b64: post.screenshot_b64.clone(),
        })
    }

    /// Answer a confirmation card. Deny is explicit and default: nothing executes without allow.
    /// An allowed card becomes a ready action that still waits for quiet and revalidation in
    /// `execute_confirmed`.
    pub fn confirm_card(&self, id: &str, allow: bool, now_ms: u64) -> Result<ConfirmResolution, CuaError> {
        let mut inner = self.lock();
        let Some(pc) = inner.pending_card.as_ref() else { return Err(CuaError::plain(codes::CONFIRM_EXPIRED)); };
        if pc.id != id { return Err(CuaError::new(codes::CONFIRM_UNKNOWN, "confirmation id does not match the open card")); }
        let valid_task = inner.task.as_ref().is_some_and(|t| t.generation == pc.action.task_generation)
            && self.cancel_epoch.load(Ordering::SeqCst) == pc.action.task_generation;
        if !valid_task {
            let pc = inner.pending_card.take().unwrap();
            inner.update_record(pc.action.record_seq, |r| { r.status = ActionStatus::Expired; r.outcome = Some("expired".into()); });
            return Err(CuaError::plain(codes::CONFIRM_EXPIRED));
        }
        let pc = inner.pending_card.take().unwrap();
        if !allow {
            inner.update_record(pc.action.record_seq, |r| { r.status = ActionStatus::Declined; r.outcome = Some("declined".into()); });
            return Ok(ConfirmResolution { status: "declined".into(), id: id.to_string() });
        }
        inner.update_record(pc.action.record_seq, |r| { r.status = ActionStatus::ConfirmedWaiting; r.outcome = None; });
        let _ = now_ms;
        inner.ready = Some(ReadyAction { id: pc.id.clone(), action: pc.action });
        Ok(ConfirmResolution { status: "allowed".into(), id: id.to_string() })
    }

    /// Expire a confirmed action that was armed but never dispatched (for example the retry
    /// deadline passed while the user kept using the mouse/keyboard). The active task stays.
    pub fn expire_ready(&self, id: &str, outcome: &str) -> bool {
        let mut inner = self.lock();
        if !inner.ready.as_ref().is_some_and(|r| r.id == id) { return false; }
        let ready = inner.ready.take().unwrap();
        inner.update_record(ready.action.record_seq, |r| {
            r.status = ActionStatus::Expired;
            r.outcome = Some(outcome.to_string());
        });
        true
    }

    /// Execute an allowed confirmation card after the user input has gone quiet. Re-observes
    /// fresh, revalidates signature/security/password, rechecks the gate and dispatches once.
    /// While paused the ready action is kept (retry=true); cancel/Esc/target loss drops it.
    pub fn execute_confirmed(&self, id: &str, now_ms: u64) -> ToolOutcome {
        let prep = {
            let mut inner = self.lock();
            let Some((ready_id, ready_target_name)) = inner.ready.as_ref().map(|r| (r.id.clone(), r.action.target_name.clone())) else {
                return ToolOutcome::error(codes::CONFIRM_EXPIRED, "no confirmed action is waiting", None);
            };
            if ready_id != id {
                return ToolOutcome::error(codes::CONFIRM_UNKNOWN, "confirmation id does not match", None);
            }
            if let Err(e) = self.gate_locked(&inner) {
                if e.code == codes::PAUSED {
                    return ToolOutcome::blocked(codes::PAUSED, Some(ready_target_name), true);
                }
                // Cancel / Esc / task gone: the ready action has been dropped by cancel_locked;
                // if Esc is latched without a cancel yet, drop it explicitly.
                if e.code == codes::ESC {
                    inner.esc_down = true;
                    if let Some(ready) = inner.ready.take() {
                        inner.update_record(ready.action.record_seq, |r| { r.status = ActionStatus::Cancelled; r.outcome = Some("esc".into()); });
                    }
                }
                return ToolOutcome::blocked(&e.code, Some(ready_target_name), false);
            }
            let task = inner.task.clone().unwrap();
            let target = inner.target.clone().unwrap();
            let ready_action = inner.ready.as_ref().unwrap().action.clone();
            if task.generation != ready_action.task_generation || self.cancel_epoch.load(Ordering::SeqCst) != task.generation {
                let ready = inner.ready.take().unwrap();
                inner.update_record(ready.action.record_seq, |r| { r.status = ActionStatus::Expired; r.outcome = Some("expired".into()); });
                return ToolOutcome::blocked(codes::CANCELLED, Some(ready_action.target_name.clone()), false);
            }
            (task, target, ready_action)
        };
        let (task, target, pending) = prep;
        let action_name = pending.action.clone();
        let action = match action_name.as_str() {
            "click" => NativeAction::Click,
            _ => NativeAction::Type { text: pending.text.clone() },
        };
        let _text_chars = if action_name == "type" { Some(pending.text.chars().count()) } else { None };

        // Fresh re-observe before the confirmed action.
        let pre_id = self.next_obs_id();
        let fresh = match self.backend().observe(&target, pre_id, false) {
            Ok(o) => finalize_obs(o, pre_id),
            Err(e) => {
                let mut inner = self.lock();
                let ready = inner.ready.take();
                if let Some(r) = ready {
                    inner.update_record(r.action.record_seq, |rec| { rec.status = ActionStatus::Blocked; rec.outcome = Some(e.code.clone()); });
                }
                if e.is_target_lost() { self.invalidate_target_locked(&mut inner, &e.code, now_ms); }
                return ToolOutcome::blocked(&e.code, Some(pending.target_name.clone()), false);
            }
        };

        let resolved_node = {
            let mut inner = self.lock();
            if let Err(e) = self.gate_locked(&inner) {
                if e.code == codes::PAUSED {
                    return ToolOutcome::blocked(codes::PAUSED, Some(pending.target_name.clone()), true);
                }
                if let Some(r) = inner.ready.take() {
                    inner.update_record(r.action.record_seq, |rec| { rec.status = ActionStatus::Cancelled; rec.outcome = Some(e.code.clone()); });
                }
                return ToolOutcome::blocked(&e.code, Some(pending.target_name.clone()), false);
            }
            let same = inner.task.as_ref().is_some_and(|t| t.id == task.id && t.generation == task.generation)
                && inner.target.as_ref() == Some(&target);
            if !same {
                if let Some(r) = inner.ready.take() {
                    inner.update_record(r.action.record_seq, |rec| { rec.status = ActionStatus::Cancelled; rec.outcome = Some(codes::CANCELLED.into()); });
                }
                return ToolOutcome::blocked(codes::CANCELLED, Some(pending.target_name.clone()), false);
            }
            let node = match match_signature(&fresh, &pending.signature) {
                SignatureMatch::Found(n) => n.clone(),
                SignatureMatch::Missing => {
                    if let Some(r) = inner.ready.take() {
                        inner.update_record(r.action.record_seq, |rec| { rec.status = ActionStatus::Blocked; rec.outcome = Some(codes::TARGET_MISSING.into()); });
                    }
                    return ToolOutcome::blocked(codes::TARGET_MISSING, Some(pending.target_name.clone()), false);
                }
                SignatureMatch::Disabled(n) => {
                    if let Some(r) = inner.ready.take() {
                        inner.update_record(r.action.record_seq, |rec| { rec.status = ActionStatus::Blocked; rec.outcome = Some(codes::TARGET_DISABLED.into()); });
                    }
                    return ToolOutcome::blocked(codes::TARGET_DISABLED, Some(sanitize_untrusted(&n.name, 80)), false);
                }
                SignatureMatch::Ambiguous => {
                    if let Some(r) = inner.ready.take() {
                        inner.update_record(r.action.record_seq, |rec| { rec.status = ActionStatus::Blocked; rec.outcome = Some(codes::TARGET_AMBIGUOUS.into()); });
                    }
                    return ToolOutcome::blocked(codes::TARGET_AMBIGUOUS, Some(pending.target_name.clone()), false);
                }
            };
            let policy = match &action {
                NativeAction::Click => click_policy(&node),
                NativeAction::Type { text } => type_policy(&node, text),
            };
            if let ActionPolicy::Refuse(code) = policy {
                if let Some(r) = inner.ready.take() {
                    inner.update_record(r.action.record_seq, |rec| { rec.status = ActionStatus::Blocked; rec.outcome = Some(code.into()); });
                }
                return ToolOutcome::blocked(code, Some(pending.target_name.clone()), false);
            }
            // Consume the ready slot and clear stale model refs before dispatch.
            inner.ready = None;
            inner.model_obs = None;
            node
        };

        let req = NativeActRequest {
            target: target.clone(),
            signature: resolved_node.signature(),
            action: action.clone(),
            gate: ActGate { cancel_epoch: self.cancel_epoch.clone(), expected_epoch: task.generation, quiet_ms: self.quiet_ms },
            approved_reason: Some(pending.reason.as_str()),
        };
        let act_out = self.backend().act(req);
        match act_out {
            Ok(success) => {
                {
                    let mut inner = self.lock();
                    inner.update_record(pending.record_seq, |r| {
                        r.status = ActionStatus::Ok;
                        r.pattern = Some(success.pattern.clone());
                        r.dispatched = true;
                        r.outcome = None;
                    });
                }
                let obs = self.observe_after_action(&target, &task, now_ms);
                ToolOutcome::ok(&action_name, &pending.target_name, &success.pattern, obs.as_ref())
            }
            Err(fail) => {
                let mut inner = self.lock();
                let code = fail.code.clone();
                if code == codes::PAUSED {
                    // User input resumed between revalidation and dispatch; nothing was dispatched.
                    // Re-arm the same confirmed action so the quiet retry can execute it once.
                    inner.user_active = true;
                    if inner.ready.is_none()
                        && inner.target.as_ref() == Some(&target)
                        && inner.task.as_ref().is_some_and(|t| t.id == task.id && t.generation == task.generation)
                    {
                        inner.ready = Some(ReadyAction { id: id.to_string(), action: pending.clone() });
                    }
                    return ToolOutcome::blocked(codes::PAUSED, Some(pending.target_name.clone()), true);
                }
                let status = if fail.dispatched {
                    ActionStatus::Error
                } else if code == codes::ESC || code == codes::CANCELLED {
                    ActionStatus::Cancelled
                } else {
                    ActionStatus::Blocked
                };
                if code == codes::ESC {
                    inner.esc_down = true;
                    self.cancel_locked(&mut inner, "esc", now_ms);
                } else if code == codes::CANCELLED
                    && inner.task.as_ref().is_some_and(|t| t.id == task.id && t.generation == task.generation)
                {
                    self.cancel_locked(&mut inner, "cancelled", now_ms);
                }
                inner.update_record(pending.record_seq, |r| {
                    r.status = status;
                    r.outcome = Some(code.clone());
                    r.dispatched = fail.dispatched;
                });
                if fail.dispatched {
                    ToolOutcome::error(&code, &fail.detail, Some(pending.target_name.clone()))
                } else {
                    ToolOutcome::blocked(&code, Some(pending.target_name.clone()), false)
                }
            }
        }
    }
}

