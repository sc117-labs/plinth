//! Shared data types and the platform backend boundary for Pilot command mode.
//!
//! The safety rules live in `state`, `policy` and `transcript`; this module only defines
//! plain data so the same state machine runs against the native Windows UIA helper or a fake
//! backend in tests.

use serde::{Deserialize, Serialize};
use std::sync::atomic::AtomicU64;
use std::sync::Arc;

/// How long mouse/keyboard input must be quiet before Pilot resumes autonomous dispatch.
pub const QUIET_MS: u32 = 650;
/// Maximum typed text sent to a target field.
pub const MAX_TEXT_CHARS: usize = 2000;
/// Maximum nodes kept per observation (the tree is truncated and marked when exceeded).
pub const MAX_OBSERVATION_NODES: usize = 120;
/// Maximum characters kept from one untrusted window string.
pub const MAX_UNTRUSTED_CHARS: usize = 120;

pub mod codes {
    pub const DISABLED: &str = "cua_disabled";
    pub const NO_TARGET: &str = "cua_no_target";
    pub const NO_TASK: &str = "cua_no_task";
    pub const CANCELLED: &str = "cua_cancelled";
    pub const ESC: &str = "cua_esc";
    pub const PAUSED: &str = "cua_user_input";
    pub const NOT_FINAL_TRANSCRIPT: &str = "cua_not_final_transcript";
    pub const INVALID_REF: &str = "cua_invalid_ref";
    pub const TARGET_MISSING: &str = "cua_target_missing";
    pub const TARGET_DISABLED: &str = "cua_target_disabled";
    pub const TARGET_AMBIGUOUS: &str = "cua_target_ambiguous";
    pub const PASSWORD_FIELD: &str = "cua_password_field";
    pub const SECURITY_REFUSED: &str = "cua_security_refused";
    pub const ELEVATED_REFUSED: &str = "cua_elevated_refused";
    pub const OWN_WINDOW: &str = "cua_own_window";
    pub const TARGET_LOST: &str = "cua_target_lost";
    pub const TARGET_CHANGED: &str = "cua_target_changed";
    pub const SECURITY_DESKTOP: &str = "cua_security_desktop";
    pub const UNCONFIRMED_TARGET: &str = "cua_unconfirmed_target";
    pub const INVALID_TEXT: &str = "cua_invalid_text";
    pub const NOT_EDITABLE: &str = "cua_not_editable";
    pub const READ_ONLY: &str = "cua_read_only";
    pub const PATTERN_NOT_SUPPORTED: &str = "cua_pattern_not_supported";
    pub const PATTERN_FAILED: &str = "cua_pattern_failed";
    pub const CONFIRM_EXPIRED: &str = "cua_confirm_expired";
    pub const CONFIRM_UNKNOWN: &str = "cua_confirm_unknown";
    pub const WINDOWS_ONLY: &str = "cua_windows_only";
    pub const INVALID_WINDOW: &str = "cua_invalid_window";
    pub const INVALID_ARG: &str = "cua_invalid_arg";
    pub const UNSUPPORTED: &str = "cua_unsupported";
    pub const CONFIRM_REJECTED: &str = "cua_confirm_rejected";
    pub const CONFIRM_PENDING: &str = "cua_confirm_pending";
    pub const CONFIRM_REQUIRED: &str = "cua_confirm_required";
    pub const TARGET_INVALID: &str = "cua_target_invalid";
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CuaError {
    pub code: String,
    pub detail: String,
}

impl CuaError {
    pub fn new(code: &str, detail: impl Into<String>) -> Self {
        Self { code: code.to_string(), detail: detail.into() }
    }
    pub fn plain(code: &str) -> Self {
        Self { code: code.to_string(), detail: String::new() }
    }
    pub fn is_target_lost(&self) -> bool {
        matches!(self.code.as_str(), codes::TARGET_LOST | codes::TARGET_CHANGED | codes::SECURITY_REFUSED | codes::ELEVATED_REFUSED | codes::SECURITY_DESKTOP | codes::OWN_WINDOW)
    }
}

impl std::fmt::Display for CuaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.detail.is_empty() { write!(f, "{}", self.code) } else { write!(f, "{}: {}", self.code, self.detail) }
    }
}
impl std::error::Error for CuaError {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowInfo {
    pub hwnd: i64,
    pub pid: u32,
    pub title: String,
    pub process_name: String,
    pub class_name: String,
    pub visible: bool,
    pub elevated: bool,
    pub security: bool,
    pub own: bool,
    pub eligible: bool,
    /// Stable refusal code when not eligible (own_window, elevated_window, security_window, hidden_window, untitled_window, security_desktop).
    pub refuse_code: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowTarget {
    pub hwnd: i64,
    pub pid: u32,
    pub title: String,
    pub process_name: String,
}

impl WindowTarget {
    pub fn matches(&self, info: &WindowInfo) -> bool {
        info.hwnd == self.hwnd && info.pid == self.pid && info.eligible
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ElementRole {
    Button,
    CheckBox,
    RadioButton,
    Edit,
    List,
    ListItem,
    ComboBox,
    ComboBoxItem,
    Tab,
    TabItem,
    ToggleButton,
    Text,
    Other,
}

impl ElementRole {
    pub fn as_str(self) -> &'static str {
        match self {
            ElementRole::Button => "button",
            ElementRole::CheckBox => "checkbox",
            ElementRole::RadioButton => "radio",
            ElementRole::Edit => "edit",
            ElementRole::List => "list",
            ElementRole::ListItem => "listitem",
            ElementRole::ComboBox => "combobox",
            ElementRole::ComboBoxItem => "comboitem",
            ElementRole::Tab => "tab",
            ElementRole::TabItem => "tabitem",
            ElementRole::ToggleButton => "toggle",
            ElementRole::Text => "text",
            ElementRole::Other => "other",
        }
    }
    pub fn is_actionable(self) -> bool {
        matches!(self, ElementRole::Button | ElementRole::CheckBox | ElementRole::RadioButton | ElementRole::Edit | ElementRole::ListItem | ElementRole::ComboBox | ElementRole::ComboBoxItem | ElementRole::ToggleButton)
    }
    pub fn is_selection(self) -> bool {
        matches!(self, ElementRole::ListItem | ElementRole::RadioButton | ElementRole::TabItem)
    }
    pub fn is_toggle(self) -> bool {
        matches!(self, ElementRole::CheckBox | ElementRole::ToggleButton)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObservedNode {
    /// Observation-local reference, assigned by the manager (e.g. `o3e12`). Never reused across observations.
    pub id: String,
    pub role: ElementRole,
    pub name: String,
    pub automation_id: String,
    pub enabled: bool,
    pub offscreen: bool,
    pub password: bool,
    pub value: Option<String>,
    pub selected: Option<bool>,
    pub checked: Option<bool>,
    pub help_text: Option<String>,
}

impl ObservedNode {
    pub fn signature(&self) -> ElementSignature {
        ElementSignature {
            role: self.role,
            automation_id: self.automation_id.clone(),
            name: self.name.clone(),
            password: self.password,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ElementSignature {
    pub role: ElementRole,
    pub automation_id: String,
    pub name: String,
    /// Password fields are never displayed to the model; the flag keeps a hidden ref from
    /// matching a normal field with an empty name.
    pub password: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Observation {
    pub obs_id: u64,
    pub window: WindowTarget,
    pub nodes: Vec<ObservedNode>,
    pub captured_ms: u64,
    pub truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub screenshot_b64: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputState {
    pub idle_ms: u32,
    pub esc_down: bool,
}

impl Default for InputState {
    fn default() -> Self {
        Self { idle_ms: u32::MAX, esc_down: false }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NativeAction {
    Click,
    Type { text: String },
}

#[derive(Clone)]
pub struct ActGate {
    pub cancel_epoch: Arc<AtomicU64>,
    pub expected_epoch: u64,
    pub quiet_ms: u32,
}

impl std::fmt::Debug for ActGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ActGate")
            .field("expected_epoch", &self.expected_epoch)
            .field("quiet_ms", &self.quiet_ms)
            .finish()
    }
}

#[derive(Clone, Debug)]
pub struct NativeActRequest {
    pub target: WindowTarget,
    pub signature: ElementSignature,
    pub action: NativeAction,
    pub gate: ActGate,
    /// Confirmation reason the user approved for this action (`None` for an action the manager
    /// allowed without a card). The native backend re-evaluates the policy on its own fresh node
    /// and refuses when a confirmation reason is required that was not approved here.
    pub approved_reason: Option<&'static str>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActSuccess {
    pub pattern: String,
    pub role: ElementRole,
    pub name: String,
    pub automation_id: String,
    pub offscreen_scrolled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActFailure {
    pub code: String,
    pub detail: String,
    /// True only when a UI Automation pattern call already went out before the failure.
    pub dispatched: bool,
}

impl ActFailure {
    pub fn blocked(code: &str, detail: impl Into<String>) -> Self {
        Self { code: code.to_string(), detail: detail.into(), dispatched: false }
    }
    pub fn failed(code: &str, detail: impl Into<String>, dispatched: bool) -> Self {
        Self { code: code.to_string(), detail: detail.into(), dispatched }
    }
}

pub type ActOutcome = Result<ActSuccess, ActFailure>;

pub trait CuaBackend: Send + Sync {
    /// Visible top-level windows. Must mark own, elevated, security and secure-desktop refusal.
    fn list_windows(&self) -> Result<Vec<WindowInfo>, CuaError>;
    /// Probe one window identity/security without touching its content.
    fn probe_window(&self, hwnd: i64) -> Result<WindowInfo, CuaError>;
    /// Read-only UIA observation of the chosen window; must not read password field values.
    fn observe(&self, target: &WindowTarget, obs_id: u64, include_screenshot: bool) -> Result<Observation, CuaError>;
    /// Fresh re-observe, signature resolution, last-moment gate check and one UIA pattern call.
    fn act(&self, req: NativeActRequest) -> ActOutcome;
    /// Read-only OS input state used for pause and Esc.
    fn input_state(&self) -> Result<InputState, CuaError>;
}
