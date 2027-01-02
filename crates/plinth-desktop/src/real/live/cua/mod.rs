//! Plinth Pilot command mode (Windows UI Automation only, no global mouse/keyboard input).
//!
//! New modules:
//! - `types`: shared data and the `CuaBackend` boundary;
//! - `policy`: window eligibility, untrusted text cleaning, send/delete/pay/overwrite and password rules;
//! - `transcript`: final-transcript-only gate (issue 28) with exact speculative plan reuse;
//! - `prompt`: bounded untrusted `<window_data>` boundary, `<user_command>` boundary and CUA tool schemas;
//! - `state`: `CuaManager` safety state machine (off by default, one confirmed target, re-observe,
//!   cancel/Esc/call-end epochs, input pause, deny-by-default confirmation cards, action log);
//! - `png`: minimal screenshot encoder;
//! - `windows`: native Windows UI Automation/GDI helper implementing `CuaBackend` (cfg windows);
//! - `fake`: deterministic backend used by the unit tests.

pub mod bridge;
pub mod png;
pub mod policy;
pub mod prompt;
pub mod state;
pub mod transcript;
pub mod types;

pub use state::CuaManager;

#[cfg(windows)]
pub mod windows;

#[cfg(test)]
pub mod fake;

#[cfg(test)]
mod state_tests;

#[cfg(all(test, windows))]
mod windows_tests;

/// Backend used when Pilot command mode is not on Windows: all observations/actions return
/// `cua_windows_only` and input state stays idle.
pub struct UnsupportedBackend;

impl types::CuaBackend for UnsupportedBackend {
    fn list_windows(&self) -> Result<Vec<types::WindowInfo>, types::CuaError> { Err(types::CuaError::plain(types::codes::WINDOWS_ONLY)) }
    fn probe_window(&self, _hwnd: i64) -> Result<types::WindowInfo, types::CuaError> { Err(types::CuaError::plain(types::codes::WINDOWS_ONLY)) }
    fn observe(&self, _target: &types::WindowTarget, _obs_id: u64, _include_screenshot: bool) -> Result<types::Observation, types::CuaError> {
        Err(types::CuaError::plain(types::codes::WINDOWS_ONLY))
    }
    fn act(&self, _req: types::NativeActRequest) -> types::ActOutcome {
        Err(types::ActFailure::blocked(types::codes::WINDOWS_ONLY, "Pilot command mode uses Windows UI Automation"))
    }
    fn input_state(&self) -> Result<types::InputState, types::CuaError> { Ok(types::InputState::default()) }
}

pub fn default_backend() -> std::sync::Arc<dyn types::CuaBackend> {
    #[cfg(windows)]
    {
        std::sync::Arc::new(windows::WindowsBackend::new())
    }
    #[cfg(not(windows))]
    {
        std::sync::Arc::new(UnsupportedBackend)
    }
}

#[cfg(test)]
mod bridge_tests;
