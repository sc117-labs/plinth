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

pub mod png;
pub mod policy;
pub mod prompt;
pub mod state;
pub mod transcript;
pub mod types;

#[cfg(windows)]
pub mod windows;

#[cfg(test)]
pub mod fake;

#[cfg(test)]
mod state_tests;

#[cfg(all(test, windows))]
mod windows_tests;
