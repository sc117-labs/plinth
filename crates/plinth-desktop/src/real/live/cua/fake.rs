//! Test double for the native UIA backend. It records every backend call so the state
//! machine tests can assert observe/act order, exact target use and last-moment gate checks.

use super::types::*;
use base64::Engine as _;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct FakeInner {
    windows: Vec<WindowInfo>,
    probes: HashMap<i64, WindowInfo>,
    observations: VecDeque<Observation>,
    observe_errors: VecDeque<CuaError>,
    act_outcomes: VecDeque<ActOutcome>,
    input: InputState,
    sequence: Vec<String>,
    act_requests: Vec<NativeActRequest>,
    observe_targets: Vec<WindowTarget>,
    observe_screenshots: Vec<bool>,
    observe_hook: Option<Arc<dyn Fn() + Send + Sync>>,
}

pub struct FakeBackend {
    inner: Mutex<FakeInner>,
}

pub fn fake_window(hwnd: i64, title: &str) -> WindowInfo {
    WindowInfo {
        hwnd, pid: 1000 + hwnd as u32, title: title.into(), process_name: format!("app{hwnd}.exe"),
        class_name: "App".into(), visible: true, elevated: false, security: false, own: false, eligible: true, refuse_code: None,
    }
}

pub fn fake_node(id: &str, role: ElementRole, name: &str, aid: &str) -> ObservedNode {
    ObservedNode {
        id: id.into(), role, name: name.into(), automation_id: aid.into(), enabled: true, offscreen: false,
        password: false, value: None, selected: None, checked: None, help_text: None,
    }
}

pub fn fake_obs(nodes: Vec<ObservedNode>) -> Observation {
    Observation {
        obs_id: 0,
        window: WindowTarget { hwnd: 0, pid: 0, title: String::new(), process_name: String::new() },
        nodes, captured_ms: 1, truncated: false, screenshot_b64: None,
    }
}

impl FakeBackend {
    pub fn new(windows: Vec<WindowInfo>) -> Arc<Self> {
        let mut probes = HashMap::new();
        for w in &windows { probes.insert(w.hwnd, w.clone()); }
        Arc::new(Self { inner: Mutex::new(FakeInner { windows, probes, input: InputState { idle_ms: u32::MAX, esc_down: false }, ..Default::default() }) })
    }
    fn lock(&self) -> std::sync::MutexGuard<'_, FakeInner> { self.inner.lock().unwrap_or_else(|p| p.into_inner()) }
    pub fn set_probe(&self, info: WindowInfo) { self.lock().probes.insert(info.hwnd, info); }
    pub fn push_observation(&self, obs: Observation) { self.lock().observations.push_back(obs); }
    pub fn push_observe_error(&self, err: CuaError) { self.lock().observe_errors.push_back(err); }
    pub fn push_act_outcome(&self, out: ActOutcome) { self.lock().act_outcomes.push_back(out); }
    pub fn set_input(&self, input: InputState) { self.lock().input = input; }
    pub fn set_observe_hook(&self, hook: Arc<dyn Fn() + Send + Sync>) { self.lock().observe_hook = Some(hook); }
    pub fn sequence(&self) -> Vec<String> { self.lock().sequence.clone() }
    pub fn act_requests(&self) -> Vec<NativeActRequest> { self.lock().act_requests.clone() }
    pub fn observe_targets(&self) -> Vec<WindowTarget> { self.lock().observe_targets.clone() }
    pub fn observe_calls(&self) -> usize { self.lock().sequence.iter().filter(|s| *s == "observe").count() }
    pub fn act_calls(&self) -> usize { self.lock().sequence.iter().filter(|s| *s == "act").count() }
}

impl CuaBackend for FakeBackend {
    fn list_windows(&self) -> Result<Vec<WindowInfo>, CuaError> {
        Ok(self.lock().windows.clone())
    }
    fn probe_window(&self, hwnd: i64) -> Result<WindowInfo, CuaError> {
        self.lock().probes.get(&hwnd).cloned().ok_or_else(|| CuaError::plain(codes::INVALID_WINDOW))
    }
    fn observe(&self, target: &WindowTarget, _obs_id: u64, include_screenshot: bool) -> Result<Observation, CuaError> {
        let (result, hook) = {
            let mut inner = self.lock();
            inner.sequence.push("observe".into());
            inner.observe_targets.push(target.clone());
            inner.observe_screenshots.push(include_screenshot);
            let result = if let Some(err) = inner.observe_errors.pop_front() {
                Err(err)
            } else {
                let mut obs = inner.observations.pop_front().unwrap_or_else(|| fake_obs(vec![]));
                obs.window = target.clone();
                if include_screenshot && obs.screenshot_b64.is_none() {
                    obs.screenshot_b64 = Some(base64::engine::general_purpose::STANDARD.encode(b"\x89PNG\r\n\x1a\n"));
                }
                Ok(obs)
            };
            (result, inner.observe_hook.clone())
        };
        if let Some(h) = hook { h(); }
        result
    }
    fn act(&self, req: NativeActRequest) -> ActOutcome {
        let (hook_result, outcome, seq_input) = {
            let mut inner = self.lock();
            inner.sequence.push("act".into());
            inner.act_requests.push(req.clone());
            if req.gate.cancel_epoch.load(Ordering::SeqCst) != req.gate.expected_epoch {
                (Some(ActFailure::blocked(codes::CANCELLED, "cancel epoch changed")), None, None)
            } else if req.gate.quiet_ms > 0 && inner.input.idle_ms < req.gate.quiet_ms {
                (Some(ActFailure::blocked(codes::PAUSED, "recent user input")), None, None)
            } else if inner.input.esc_down {
                (Some(ActFailure::blocked(codes::ESC, "Esc is down")), None, None)
            } else {
                (None, inner.act_outcomes.pop_front(), Some(inner.input.clone()))
            }
        };
        let _ = seq_input;
        if let Some(f) = hook_result { return Err(f); }
        if let Some(out) = outcome { return out; }
        let pattern = match req.action {
            NativeAction::Click => match req.signature.role {
                ElementRole::Button => "Invoke",
                ElementRole::CheckBox | ElementRole::ToggleButton => "Toggle",
                ElementRole::RadioButton | ElementRole::ListItem => "SelectionItem",
                ElementRole::ComboBox => "ExpandCollapse",
                ElementRole::Edit => "SetFocus",
                _ => "Invoke",
            },
            NativeAction::Type { .. } => "Value",
        };
        Ok(ActSuccess {
            pattern: pattern.into(), role: req.signature.role, name: req.signature.name.clone(),
            automation_id: req.signature.automation_id.clone(), offscreen_scrolled: false,
        })
    }
    fn input_state(&self) -> Result<InputState, CuaError> { Ok(self.lock().input.clone()) }
}
