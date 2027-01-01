//! Real-window tests for the native Windows UIA helper and the safety state machine.
//! A separate PowerShell WinForms fixture process provides the target window (so it is not
//! the Plinth process itself). No global mouse/keyboard input is ever injected.

use super::fake::fake_node;
use base64::Engine as _;
use super::state::*;
use super::types::*;
use super::windows::WindowsBackend;
use serde_json::Value;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

struct Fixture {
    child: Child,
    state_path: PathBuf,
    _tmp: tempfile::TempDir,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Fixture {
    fn spawn() -> Result<Self, String> {
        let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tools").join("cua_fixture.ps1");
        let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
        let state_path = tmp.path().join("state.json");
        let child = Command::new("powershell.exe")
            .args(["-NoProfile", "-STA", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(&script)
            .arg("-StatePath")
            .arg(&state_path)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("cannot start powershell fixture: {e}"))?;
        Ok(Self { child, state_path, _tmp: tmp })
    }
    fn state(&self) -> Option<Value> {
        let raw = std::fs::read_to_string(&self.state_path).ok()?;
        serde_json::from_str(raw.trim()).ok()
    }
    fn number(&self, key: &str) -> u64 { self.state().and_then(|v| v[key].as_u64()).unwrap_or(0) }
    fn string(&self, key: &str) -> String { self.state().and_then(|v| v[key].as_str().map(str::to_string)).unwrap_or_default() }
    fn wait_for(&self, what: &str, mut f: impl FnMut(&Value) -> bool) -> Value {
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(8) {
            if let Some(s) = self.state() {
                if f(&s) { return s; }
            }
            std::thread::sleep(Duration::from_millis(60));
        }
        panic!("fixture state did not reach {what}: {:?}", self.state());
    }
}

fn find_ref(rendered: &str, role: &str, name: &str) -> String {
    for line in rendered.lines() {
        if line.starts_with('[') && line.contains(&format!("{} \"{}\"", role, name)) {
            let end = line.find(']').unwrap_or(0);
            return line[1..end].to_string();
        }
    }
    panic!("no {} \"{}\" in rendered observation:\n{}", role, name, rendered);
}

fn find_ref_hidden(mgr: &CuaManager, aid_or_name: &str) -> String {
    let obs = mgr.model_observation().expect("model observation");
    obs.nodes.iter().find(|n| n.password && (n.name.contains(aid_or_name) || n.automation_id.contains(aid_or_name)))
        .or_else(|| obs.nodes.iter().find(|n| n.password))
        .expect("hidden password node tracked").id.clone()
}

#[test]
fn real_window_uia_observe_click_type_password_confirm_cancel_and_gates() {
    if cfg!(not(windows)) { return; }
    let backend = Arc::new(WindowsBackend::new());
    if let Err(e) = backend.list_windows() {
        eprintln!("skipping real-window test: no interactive desktop ({e})");
        return;
    }
    let fixture = match Fixture::spawn() {
        Ok(f) => f,
        Err(e) => { eprintln!("skipping real-window test: {e}"); return; }
    };
    // Wait for the fixture window to appear.
    let mut hwnd = None;
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(15) {
        if let Ok(list) = backend.list_windows() {
            if let Some(w) = list.into_iter().find(|w| w.title == "Plinth CUA fixture") {
                hwnd = Some(w);
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    let Some(info) = hwnd else {
        eprintln!("skipping real-window test: fixture window did not appear (no interactive desktop?)");
        return;
    };
    if info.elevated {
        eprintln!("skipping real-window test: fixture inherited an elevated token from the test host (policy refuses elevated targets)");
        return;
    }
    assert!(info.eligible, "fixture should be eligible: {info:?}");
    assert!(!info.own && !info.security);
    assert_eq!(info.process_name.to_ascii_lowercase(), "powershell.exe");

    let dyn_backend: Arc<dyn CuaBackend> = backend.clone();
    let mgr = CuaManager::with_quiet_ms(dyn_backend, 1);
    assert!(!mgr.is_enabled());
    assert_eq!(mgr.observe(0).unwrap_err().code, codes::DISABLED);
    mgr.set_enabled(true, 0);
    let chosen = mgr.choose_target(info.hwnd, true, 0).expect("choose fixture target");
    assert_eq!(chosen.hwnd, info.hwnd);
    assert!(mgr.choose_target(info.hwnd, false, 0).is_err());

    // Typed command starts a task; observe returns a real UIA tree + PrintWindow PNG.
    mgr.submit_typed_command("Click Refresh and type Mira into Name", 1).unwrap();
    let turn = mgr.observe(2).expect("observe fixture");
    assert!(turn.rendered.contains("Button \"Refresh\""), "{}", turn.rendered);
    assert!(turn.rendered.contains("Edit \"Name\""), "{}", turn.rendered);
    assert!(turn.rendered.contains("Edit \"Name\""), "{}", turn.rendered);
    assert!(!turn.rendered.contains("Edit \"Password\""), "password field must not be rendered: {}", turn.rendered);
    let shot = turn.screenshot_b64.as_deref().expect("PrintWindow screenshot");
    let png = base64::engine::general_purpose::STANDARD.decode(shot).unwrap();
    assert!(png.starts_with(&[0x89, b'P', b'N', b'G']), "screenshot should be a PNG");
    eprintln!("real-window evidence: window={} pid={} process={} nodes={} screenshot={} bytes printwindow-png", info.hwnd, info.pid, info.process_name, turn.nodes, png.len());

    let refresh_ref = find_ref(&turn.rendered, "Button", "Refresh");
    let out = mgr.click(&refresh_ref, 3);
    assert_eq!(out.status, "ok", "{out:?}");
    assert_eq!(out.pattern.as_deref(), Some("Invoke"));
    fixture.wait_for("refresh click", |s| s["refresh"].as_u64() == Some(1));

    let post = out.observation.as_deref().expect("post-action observation");
    let name_ref = find_ref(post, "Edit", "Name");
    let out = mgr.type_text(&name_ref, "Mira", 4);
    assert_eq!(out.status, "ok", "{out:?}");
    assert_eq!(out.pattern.as_deref(), Some("Value"));
    fixture.wait_for("name Mira", |s| s["name"].as_str() == Some("Mira"));

    // Delete needs a deny-by-default confirmation card; nothing happens until allow executes.
    let post = out.observation.as_deref().expect("post-type observation");
    let delete_ref = find_ref(post, "Button", "Delete");
    let out = mgr.click(&delete_ref, 5);
    assert_eq!(out.status, "awaiting_confirmation", "{out:?}");
    let card = out.card.clone().unwrap();
    assert_eq!(card["reason"], "delete");
    assert_eq!(card["default"], "deny");
    let card_id = out.card_id.clone().unwrap();
    std::thread::sleep(Duration::from_millis(250));
    assert_eq!(fixture.number("delete"), 0, "no dispatch before allow");
    let denied = mgr.confirm_card(&card_id, false, 6).unwrap();
    assert_eq!(denied.status, "declined");
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(fixture.number("delete"), 0);
    let out = mgr.click(&delete_ref, 7);
    assert_eq!(out.status, "awaiting_confirmation");
    let card_id = out.card_id.clone().unwrap();
    let allowed = mgr.confirm_card(&card_id, true, 8).unwrap();
    assert_eq!(allowed.status, "allowed");
    let done = mgr.execute_confirmed(&card_id, 9);
    assert_eq!(done.status, "ok", "{done:?}");
    fixture.wait_for("delete click", |s| s["delete"].as_u64() == Some(1));

    // Typing over an existing value is an overwrite confirmation.
    let post = done.observation.as_deref().expect("post-delete observation");
    let name_ref = find_ref(post, "Edit", "Name");
    let out = mgr.type_text(&name_ref, "Noah", 10);
    assert_eq!(out.status, "awaiting_confirmation", "{out:?}");
    assert_eq!(out.card.as_ref().unwrap()["reason"], "overwrite");
    let card_id = out.card_id.clone().unwrap();
    let _ = mgr.confirm_card(&card_id, true, 11).unwrap();
    let done = mgr.execute_confirmed(&card_id, 12);
    assert_eq!(done.status, "ok", "{done:?}");
    fixture.wait_for("name Noah", |s| s["name"].as_str() == Some("Noah"));

    // Native fresh-node policy recheck: Name now contains "Noah". A stale allowed write or a
    // mismatched approved reason must block without changing it (an approved overwrite is the
    // only way the earlier confirmed write, already covered above, reaches SetValue).
    let target_now = mgr.target().unwrap();
    let epoch = mgr.cancel_epoch().load(std::sync::atomic::Ordering::SeqCst);
    let name_sig = ElementSignature { role: ElementRole::Edit, automation_id: "Name".into(), name: "Name".into(), password: false };
    let stale_req = |approved_reason: Option<&'static str>| NativeActRequest {
        target: target_now.clone(), signature: name_sig.clone(), action: NativeAction::Type { text: "Racer".into() },
        gate: ActGate { cancel_epoch: mgr.cancel_epoch(), expected_epoch: epoch, quiet_ms: 0 }, approved_reason,
    };
    let failed = backend.act(stale_req(None)).unwrap_err();
    assert_eq!(failed.code, codes::CONFIRM_REQUIRED);
    assert!(!failed.dispatched);
    let failed = backend.act(stale_req(Some("send"))).unwrap_err();
    assert_eq!(failed.code, codes::CONFIRM_REQUIRED);
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(fixture.string("name"), "Noah", "unapproved fresh-node overwrite must not dispatch");

    // Password field: hidden from the model observation and refused for typing (fixture length stays 0).
    let post = done.observation.as_deref().expect("post-overwrite observation");
    assert!(!post.contains("Edit \"Password\""), "{}", post);
    mgr.observe(13).unwrap();
    let hidden_ref = find_ref_hidden(&mgr, "Password");
    let out = mgr.type_text(&hidden_ref, "hunter2", 14);
    assert_eq!(out.status, "blocked", "{out:?}");
    assert_eq!(out.code.as_deref(), Some(codes::PASSWORD_FIELD));
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(fixture.number("password_len"), 0, "password field never written");

    // User input pause blocks dispatch, then resumes after quiet; Esc cancels; call end clears.
    mgr.observe(15).unwrap();
    let turn_ref = find_ref(&mgrs_turn(&mgr), "Button", "Refresh");
    mgr.on_input_sample(InputState { idle_ms: 0, esc_down: false }, 16);
    let blocked = mgr.click(&turn_ref, 16);
    assert_eq!(blocked.code.as_deref(), Some(codes::PAUSED));
    assert_eq!(fixture.number("refresh"), 1);
    mgr.on_input_sample(InputState { idle_ms: 5000, esc_down: false }, 17);
    let ok = mgr.click(&turn_ref, 17);
    assert_eq!(ok.status, "ok", "{ok:?}");
    fixture.wait_for("refresh 2", |s| s["refresh"].as_u64() == Some(2));

    // Esc cancels active task/card; late confirm does not dispatch.
    let post = ok.observation.as_deref().expect("post refresh observation");
    let pay_ref = find_ref(post, "Button", "Pay now");
    let mut out = mgr.click(&pay_ref, 18);
    if out.status != "awaiting_confirmation" {
        // One UI settle retry if the freshly painted WinForms button was not yet in the tree.
        std::thread::sleep(Duration::from_millis(150));
        let turn = mgr.observe(18).unwrap();
        let pay_ref = find_ref(&turn.rendered, "Button", "Pay now");
        out = mgr.click(&pay_ref, 18);
    }
    assert_eq!(out.status, "awaiting_confirmation", "{out:?}");
    let card_id = out.card_id.clone().unwrap();
    mgr.on_input_sample(InputState { idle_ms: 5000, esc_down: true }, 19);
    assert!(mgr.active_task().is_none());
    assert!(mgr.confirm_card(&card_id, true, 20).is_err());
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(fixture.number("pay"), 0);

    // Backend last-moment gate: wrong cancel epoch and recent-input quiet gate both block before UIA.
    let sig = ElementSignature { role: ElementRole::Button, automation_id: "Refresh".into(), name: "Refresh".into(), password: false };
    let target = mgr.target().unwrap_or(WindowTarget { hwnd: info.hwnd, pid: info.pid, title: info.title.clone(), process_name: info.process_name.clone() });
    let token = Arc::new(std::sync::atomic::AtomicU64::new(5));
    let failed = backend.act(NativeActRequest {
        target: target.clone(), signature: sig.clone(), action: NativeAction::Click,
        gate: ActGate { cancel_epoch: token.clone(), expected_epoch: 4, quiet_ms: 0 }, approved_reason: None,
    }).unwrap_err();
    assert_eq!(failed.code, codes::CANCELLED);
    assert!(!failed.dispatched);
    let failed = backend.act(NativeActRequest {
        target: target.clone(), signature: sig, action: NativeAction::Click,
        gate: ActGate { cancel_epoch: token, expected_epoch: 5, quiet_ms: 2_000_000_000 }, approved_reason: None,
    }).unwrap_err();
    assert_eq!(failed.code, codes::PAUSED);
    assert!(!failed.dispatched);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(fixture.number("refresh"), 2, "blocked backend calls never dispatch");
    let final_state = fixture.state().unwrap_or_default();
    let log = mgr.action_log();
    eprintln!("real-window evidence: final fixture state={} actions={} last={:?}", final_state, log.len(), log.last().map(|r| (r.action.as_str(), r.status, r.pattern.as_deref())));
}

fn mgrs_turn(mgr: &CuaManager) -> String {
    super::prompt::render_observation(&mgr.model_observation().expect("model observation"))
}

// Keep fake_node referenced so the test module compiles if helper use changes.
#[test]
fn helper_compiles_fake_nodes_for_cross_checks() {
    let n = fake_node("x", ElementRole::Button, "Refresh", "Refresh");
    assert_eq!(n.signature().automation_id, "Refresh");
}
