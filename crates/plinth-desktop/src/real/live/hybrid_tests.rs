//! Hybrid engine tests: contract budget, layout/model preference, fake PolyStrata + omni server
//! processes covering readiness order, failures, mutual kill, full start/WS/stop and tray hide.
//! The fake executable is compiled from `tools/fake-live-hybrid-engine.rs` with rustc at test time.

use super::super::engine::*;
use super::super::hybrid;
use super::super::{start, status, stop, stop_for_window_hide};
use super::{real_handle, wait_events_until};
use crate::real::state::App;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{atomic::Ordering, Arc, Mutex};
use std::time::Duration;
use tauri::Listener;

const FAKE_HYBRID_SRC: &str = include_str!("../../../tools/fake-live-hybrid-engine.rs");

fn compile_fake_engines(root: &Path) -> EngineLayout {
    std::fs::create_dir_all(root).unwrap();
    let src = root.join("fake-live-hybrid-engine.rs");
    std::fs::write(&src, FAKE_HYBRID_SRC).unwrap();
    let exe = root.join(if cfg!(windows) { "fake-engine-build.exe" } else { "fake-engine-build" });
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let out = std::process::Command::new(rustc)
        .args(["--edition=2021", "-C", "debuginfo=0"])
        .arg(&src)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("rustc must be available to build the fake hybrid engine");
    assert!(out.status.success(), "fake hybrid engine failed to compile: {}", String::from_utf8_lossy(&out.stderr));
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let poly_name = if cfg!(windows) { "strata-poly.exe" } else { "strata-poly" };
    let server_name = if cfg!(windows) { "llama-omni-server.exe" } else { "llama-omni-server" };
    std::fs::copy(&exe, bin.join(poly_name)).unwrap();
    std::fs::copy(&exe, bin.join(server_name)).unwrap();
    resolve_layout(&bin)
}

fn write_model_dir(root: &Path) -> PathBuf {
    let dir = root.join("models_fit");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(FIT_MODEL_FILE), b"fake fit").unwrap();
    std::fs::write(dir.join(MODEL_FILE), b"fake official").unwrap();
    for rel in MODEL_COMPONENTS {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"fake").unwrap();
    }
    dir
}

fn fake_app(profile: &Path, engine_dir: &Path, model_dir: &Path) -> Arc<App> {
    let app = Arc::new(App::for_test(profile));
    {
        let mut ui = app.ui.lock().unwrap();
        ui["notifications"] = json!(false);
        ui["live_engine_dir"] = json!(engine_dir.display().to_string());
        ui["live_model_dir"] = json!(model_dir.display().to_string());
    }
    app
}

fn free_port_pair() -> (u16, u16) {
    let a = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let b = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let pa = a.local_addr().unwrap().port();
    let pb = b.local_addr().unwrap().port();
    drop(a);
    drop(b);
    (pa, pb)
}

fn read_pid(temp: &Path, name: &str) -> u32 {
    std::fs::read_to_string(temp.join(name)).unwrap_or_else(|e| panic!("missing pid file {name}: {e}")).trim().parse().unwrap()
}

fn pid_alive(pid: u32) -> bool {
    #[cfg(windows)]
    {
        let out = std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
            .output();
        match out {
            Ok(o) => String::from_utf8_lossy(&o.stdout).lines().any(|line| {
                line.split(',').any(|field| field.trim().trim_matches('"') == pid.to_string())
            }),
            Err(_) => false,
        }
    }
    #[cfg(target_os = "linux")]
    {
        Path::new(&format!("/proc/{pid}")).exists()
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        std::process::Command::new("kill").args(["-0", &pid.to_string()]).status().map(|s| s.success()).unwrap_or(false)
    }
}

async fn wait_pid_dead(pid: u32) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
    while pid_alive(pid) && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
}

fn engine_from_launch(launched: hybrid::LaunchedHybrid, model: &Path, layout: &EngineLayout, eff: &Value, gen: u64, temp_dir: &Path) -> LiveEngine {
    let server_pid = launched.server.id();
    let poly_pid = launched.poly.id();
    LiveEngine {
        child: Some(launched.server),
        poly: Some(launched.poly),
        job: Some(launched.job),
        kind: "hybrid",
        pid: server_pid,
        poly_pid: Some(poly_pid),
        port: launched.http_port,
        poly_port: Some(launched.poly_port),
        exe: layout.server_exe.clone().unwrap_or_default(),
        model: model.to_path_buf(),
        poly_log: Some(launched.poly_log),
        server_log: Some(launched.server_log),
        temp_dir: temp_dir.to_path_buf(),
        params: eff.clone(),
        generation: gen,
    }
}

#[test]
fn hybrid_budget_formula_manual_override_and_validation_follow_contract() {
    let raw = 10_000.0 - (5471.0 + 900.0 + 512.0);
    let b = hybrid::compute_budget(10_000.0, 16384).unwrap();
    assert_eq!(b.max_vram_mib as f64, raw);
    assert_eq!(b.tower_reserve_mib, 5471);
    assert_eq!(b.poly_extra_mib, 900);
    assert_eq!(b.safety_mib, 512);
    assert_eq!(b.source, "auto");
    assert_eq!(b.cap_mib, 16384);
    let capped = hybrid::compute_budget(30_000.0, 16384).unwrap();
    assert_eq!(capped.max_vram_mib, 16384);
    assert_eq!(capped.raw_budget_mib, Some(23117.0));
    let min_free = (5471 + 900 + 512 + 2400) as f64;
    assert_eq!(hybrid::compute_budget(min_free, 16384).unwrap().max_vram_mib, 2400);
    let low = hybrid::compute_budget(min_free - 1.0, 16384).unwrap_err();
    assert!(low.contains("too low") && low.contains("2400"), "{low}");

    // Manual override does not read free VRAM and records source=cli.
    let manual = hybrid::plan_params(None, &json!({
        "max_vram_mib": 4096, "ram_experts_mib": 1024, "http_port": 19195, "poly_port": 19196
    })).unwrap();
    assert_eq!(manual["max_vram_mib"], 4096);
    assert_eq!(manual["hybrid_budget"]["source"], "cli");
    assert_eq!(manual["hybrid_budget"]["gpu_free_mib"], Value::Null);
    assert_eq!(manual["ram_experts_mib"], 1024);
    assert_eq!(manual["threads"], 8);
    assert_eq!(manual["max_spoken_tokens"], 24);

    let auto = hybrid::plan_params(Some(20_000.0), &json!({ "poly_max_vram_cap_mib": 5000 })).unwrap();
    assert_eq!(auto["max_vram_mib"], 5000);
    assert_eq!(auto["hybrid_budget"]["source"], "auto");
    assert_eq!(auto["hybrid_budget"]["raw_budget_mib"], 13117.0);

    assert!(hybrid::plan_params(None, &json!({})).is_err());
    assert!(hybrid::plan_params(Some(20_000.0), &json!({ "ram_experts_mib": -5 })).is_err());
    assert!(hybrid::plan_params(Some(20_000.0), &json!({ "bogus": 1 })).is_err());
    assert!(hybrid::plan_params(Some(20_000.0), &json!({ "http_port": 1, "poly_port": 1 })).is_err());
    assert!(hybrid::plan_params(Some(20_000.0), &json!({ "ready_timeout_ms": 0 })).is_err());
}

#[test]
fn hybrid_engine_layout_prefers_fit_and_reports_kind() {
    let d = tempfile::tempdir().unwrap();
    let engine = d.path().join("bin");
    std::fs::create_dir_all(&engine).unwrap();
    let server_name = if cfg!(windows) { "llama-omni-server.exe" } else { "llama-omni-server" };
    let poly_name = if cfg!(windows) { "strata-poly.exe" } else { "strata-poly" };
    std::fs::write(engine.join(server_name), b"fake server").unwrap();
    let profile = d.path().join("profile");
    let app = Arc::new(App::for_test(&profile));
    app.ui.lock().unwrap()["live_engine_dir"] = json!(engine.display().to_string());
    let layout = resolve_layout(&engine);
    assert!(layout.server_exe.is_some());
    assert!(layout.poly_exe.is_none(), "no strata-poly -> pure llama.cpp path");
    let pure_status = component_status(&app);
    assert_eq!(pure_status["kind"], "llama_cpp");
    assert_eq!(pure_status["hybrid"], false);

    std::fs::write(engine.join(poly_name), b"fake poly").unwrap();
    let layout = resolve_layout(&engine);
    assert!(layout.poly_exe.is_some());
    let hybrid_status = component_status(&app);
    assert_eq!(hybrid_status["kind"], "hybrid");
    assert_eq!(hybrid_status["hybrid"], true);

    // Model probing: FIT preferred over the official file in the same folder.
    let mdir = write_model_dir(d.path());
    app.ui.lock().unwrap()["live_model_dir"] = json!(mdir.display().to_string());
    let empty_lib = d.path().join("library");
    std::fs::create_dir_all(&empty_lib).unwrap();
    let loc = locate_model(&app, &empty_lib, None).unwrap();
    assert_eq!(loc.source, "settings");
    assert_eq!(loc.file.as_deref().and_then(|p| p.file_name()).and_then(|n| n.to_str()), Some(FIT_MODEL_FILE));
    assert_eq!(model_kind_of(loc.file.as_ref().unwrap()), "fit");
    assert!(model_layout_problems(&mdir).is_empty());

    // Official-only folder falls back to Q4_K_M.
    let official_dir = d.path().join("official-only");
    std::fs::create_dir_all(&official_dir).unwrap();
    std::fs::write(official_dir.join(MODEL_FILE), b"fake").unwrap();
    for rel in MODEL_COMPONENTS {
        let p = official_dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"fake").unwrap();
    }
    app.ui.lock().unwrap()["live_model_dir"] = json!(official_dir.display().to_string());
    let loc = locate_model(&app, &empty_lib, None).unwrap();
    assert_eq!(loc.file.as_deref().and_then(|p| p.file_name()).and_then(|n| n.to_str()), Some(MODEL_FILE));
    assert_eq!(model_kind_of(loc.file.as_ref().unwrap()), "official");

    // Engine root probe order: models/FIT, models_fit/FIT, models/official.
    let root = d.path().join("root");
    std::fs::create_dir_all(root.join("models_fit")).unwrap();
    std::fs::write(root.join("models_fit").join(FIT_MODEL_FILE), b"fit").unwrap();
    let app2 = Arc::new(App::for_test(&d.path().join("profile2")));
    let lib2 = d.path().join("library2");
    std::fs::create_dir_all(&lib2).unwrap();
    let loc2 = locate_model(&app2, &lib2, Some(&root)).unwrap();
    assert_eq!(loc2.source, "engine");
    assert_eq!(loc2.file.as_ref().and_then(|p| p.file_name()).and_then(|n| n.to_str()), Some(FIT_MODEL_FILE));
}

#[test]
fn hybrid_plan_builds_contract_args_env_and_loopback_only() {
    let eff = hybrid::plan_params(Some(20_000.0), &json!({ "max_spoken_tokens": 30 })).unwrap();
    let plan = hybrid::HybridPlan::from_effective(&eff).unwrap();
    let model = Path::new("C:/models_fit/FIT-Q4-Min.gguf");
    let temp = Path::new("C:/tmp/live-engine");
    let poly = hybrid::build_poly_args(model, &plan).join(" ");
    assert!(poly.contains("--model C:/models_fit/FIT-Q4-Min.gguf"));
    assert!(poly.contains("--serve"));
    assert!(poly.contains("--max-vram-mib 13117"));
    assert!(poly.contains("--max-context 32768"));
    assert!(poly.contains("--threads 8"));
    assert!(poly.contains("--ram-experts-mib 4096"));
    let server = hybrid::build_server_args(model, &plan).join(" ");
    assert!(server.contains("--host 127.0.0.1"));
    assert!(server.contains("-ngl 0"));
    assert!(server.contains("-c 32768"));
    assert!(server.contains("-b 2048"));
    assert!(server.contains("-ub 512"));
    assert!(server.contains("-t 8"));
    assert!(server.contains("--seed 123"));
    assert!(!server.contains("0.0.0.0"));
    assert!(!server.contains("-ngl 99"));

    let penv: HashMap<String, String> = hybrid::poly_env(temp, &plan).into_iter().collect();
    assert_eq!(penv.get("CUDA_VISIBLE_DEVICES").map(String::as_str), Some("0"));
    assert_eq!(penv.get("STRATA_HYBRID_PORT").map(String::as_str), Some("19096"));
    assert_eq!(penv.get("TEMP").map(String::as_str), Some("C:/tmp/live-engine"));
    assert_eq!(penv.get("TMP").map(String::as_str), Some("C:/tmp/live-engine"));
    assert!(!penv.contains_key("PLINTH_POLY"));
    assert!(!penv.contains_key("PLINTH_POLY_PORT"));
    assert!(!penv.contains_key("OMNI_O5_WINDOW_MODE"));
    let senv: HashMap<String, String> = hybrid::server_env(temp, &plan).into_iter().collect();
    assert_eq!(senv.get("CUDA_VISIBLE_DEVICES").map(String::as_str), Some("0"));
    assert_eq!(senv.get("PLINTH_POLY").map(String::as_str), Some("1"));
    assert_eq!(senv.get("PLINTH_POLY_PORT").map(String::as_str), Some("19096"));
    assert!(!senv.contains_key("STRATA_HYBRID_PORT"));
    assert_eq!(senv.get("OMNI_O5_WINDOW_MODE").map(String::as_str), Some("capacity"));
    assert_eq!(senv.get("LLAMA_MOE_LOOKAHEAD_PREFETCH_DEPTH").map(String::as_str), Some("8"));
}

#[tokio::test(flavor = "multi_thread")]
async fn hybrid_fake_start_runs_poly_then_server_init_ws_and_stop_kills_both() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    let layout = compile_fake_engines(root);
    let model_dir = write_model_dir(root);
    let profile = root.join("profile");
    let app = fake_app(&profile, layout.dir.as_ref().unwrap(), &model_dir);
    let handle = real_handle(&app).await;
    let events = Arc::new(Mutex::new(Vec::<Value>::new()));
    let sink = events.clone();
    handle.listen("live://event", move |event| {
        if let Ok(v) = serde_json::from_str::<Value>(event.payload()) {
            sink.lock().unwrap().push(v);
        }
    });
    let (hp, pp) = free_port_pair();
    let started = start(&app, &handle, "audio", &json!({
        "max_vram_mib": 4096,
        "ram_experts_mib": 1024,
        "http_port": hp,
        "poly_port": pp,
        "ready_timeout_ms": 5000,
        "health_timeout_ms": 5000,
        "init_timeout_ms": 5000,
    }))
    .await
    .expect("fake hybrid start succeeds");
    assert_eq!(started["engine"]["kind"], "hybrid");
    assert_eq!(started["engine"]["running"], true);
    assert_eq!(started["engine"]["poly_pid"].as_u64().is_some_and(|v| v > 0), true);
    assert_eq!(started["engine"]["params"]["http_port"], hp);
    assert_eq!(started["engine"]["params"]["hybrid_budget"]["source"], "cli");
    assert_eq!(started["model"]["file"], FIT_MODEL_FILE);
    assert_eq!(started["model"]["kind"], "fit");
    assert!(started["model"]["model_file"].as_str().unwrap_or("").ends_with(FIT_MODEL_FILE));

    let seen = wait_events_until(&events, Duration::from_secs(5), |evs| evs.iter().any(|e| e["type"] == "session.created")).await;
    assert!(seen.iter().any(|e| e["type"] == "session.created"), "no session.created: {:?}", seen.iter().map(|e| e["type"].clone()).collect::<Vec<_>>());
    let live_started = seen.iter().find(|e| e["type"] == "live.started").expect("live.started event");
    assert_eq!(live_started["kind"], "hybrid");
    assert!(live_started["model"].as_str().unwrap_or("").ends_with(FIT_MODEL_FILE));

    let temp = { app.live.engine.lock().await.as_ref().unwrap().temp_dir.clone() };
    let poly_pid = read_pid(&temp, "fake_poly.pid");
    let server_pid = read_pid(&temp, "fake_server.pid");
    assert!(temp.join("fake_poly_ready").is_file(), "PolyStrata logged ready before server start");
    assert!(temp.join("fake_init_ok").is_file(), "omni_init payload passed contract checks");
    assert!(temp.join("fake_ws_ready").is_file(), "WS session.init reached /backend");
    let ws_init = std::fs::read_to_string(temp.join("fake_ws_init")).unwrap();
    assert!(ws_init.contains("\"session.init\""), "{ws_init}");
    assert!(pid_alive(poly_pid) && pid_alive(server_pid), "both processes are running");
    let log_dir = hybrid::logs_root_for(&app);
    let poly_log = std::fs::read_dir(&log_dir).unwrap().flatten().map(|e| e.path())
        .find(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.ends_with("_poly.log")))
        .expect("persistent poly log exists");
    assert!(std::fs::read_to_string(&poly_log).unwrap().contains("listening on"));

    stop(&app, &handle).await;
    wait_pid_dead(poly_pid).await;
    wait_pid_dead(server_pid).await;
    assert!(!pid_alive(poly_pid), "PolyStrata stopped by Live stop");
    assert!(!pid_alive(server_pid), "omni server stopped by Live stop");
    assert!(!temp.exists(), "private temp folder removed on stop");
    let after = status(&app).await;
    assert_eq!(after["engine"]["running"], false);
    assert_eq!(after["engine"]["kind"], "hybrid");
    assert_eq!(after["model"]["file"], FIT_MODEL_FILE);
    let evs = events.lock().unwrap().clone();
    assert!(evs.iter().any(|e| e["type"] == "live.stopped"));
}

#[tokio::test(flavor = "multi_thread")]
async fn hybrid_fake_without_poly_keeps_pure_llama_cpp_start_path() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    let layout = compile_fake_engines(root);
    // Remove strata-poly so only the pure llama.cpp path remains.
    if let Some(poly) = layout.poly_exe.as_ref() {
        std::fs::remove_file(poly).unwrap();
    }
    let model_dir = write_model_dir(root);
    let profile = root.join("case-pure-profile");
    let app = fake_app(&profile, layout.dir.as_ref().unwrap(), &model_dir);
    let handle = real_handle(&app).await;
    let before = status(&app).await;
    assert_eq!(before["engine"]["component"]["kind"], "llama_cpp");
    assert_eq!(before["engine"]["kind"], "llama_cpp");
    let started = start(&app, &handle, "audio", &json!({ "max_spoken_tokens": 24 })).await.expect("pure llama.cpp fake start succeeds");
    assert_eq!(started["engine"]["kind"], "llama_cpp");
    assert_eq!(started["engine"]["running"], true);
    assert_eq!(started["model"]["file"], FIT_MODEL_FILE);
    let temp = { app.live.engine.lock().await.as_ref().unwrap().temp_dir.clone() };
    let server_pid = read_pid(&temp, "fake_server.pid");
    assert!(pid_alive(server_pid));
    stop(&app, &handle).await;
    wait_pid_dead(server_pid).await;
    assert!(!pid_alive(server_pid));
    assert!(!temp.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn hybrid_fake_failures_are_readable_and_clean_up_the_other_process() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    let layout = compile_fake_engines(root);
    let model_dir = write_model_dir(root);
    let app = fake_app(&root.join("profile"), layout.dir.as_ref().unwrap(), &model_dir);
    let handle = real_handle(&app).await;
    let model = model_dir.join(FIT_MODEL_FILE);
    let mut gen = 0u64;
    let cases: &[(&str, Value, &str)] = &[
        ("case-poly-fail", json!({"ready_timeout_ms": 2000, "health_timeout_ms": 2000, "init_timeout_ms": 2000}), "PolyStrata exited early code=3"),
        ("case-poly-noready", json!({"ready_timeout_ms": 400, "health_timeout_ms": 500, "init_timeout_ms": 1000}), "PolyStrata not ready"),
        ("case-server-exit", json!({"ready_timeout_ms": 2000, "health_timeout_ms": 2000, "init_timeout_ms": 2000}), "omni server exited early code=5"),
        ("case-server-nolisten", json!({"ready_timeout_ms": 2000, "health_timeout_ms": 400, "init_timeout_ms": 1000}), "omni server health timeout"),
        ("case-health-fail", json!({"ready_timeout_ms": 2000, "health_timeout_ms": 400, "init_timeout_ms": 1000}), "omni server health timeout"),
        ("case-init-fail", json!({"ready_timeout_ms": 2000, "health_timeout_ms": 2000, "init_timeout_ms": 1500}), "omni_init failed"),
    ];
    for (case, extra, expected) in cases {
        gen += 1;
        let temp = root.join(case);
        let (hp, pp) = free_port_pair();
        let mut ov = extra.clone();
        ov["http_port"] = json!(hp);
        ov["poly_port"] = json!(pp);
        let eff = hybrid::plan_params(Some(20_000.0), &ov).unwrap();
        app.live.gen.store(gen, Ordering::SeqCst);
        let err = match hybrid::launch(&app, &handle, &layout, &model, &eff, &temp, gen).await {
            Ok(_) => panic!("{case} should fail"),
            Err(e) => e,
        };
        assert!(err.contains(expected), "{case}: unexpected error: {err}");
        if let Ok(pid) = std::fs::read_to_string(temp.join("fake_poly.pid")) {
            let pid: u32 = pid.trim().parse().unwrap();
            wait_pid_dead(pid).await;
            assert!(!pid_alive(pid), "{case}: poly process was cleaned up");
        }
        if let Ok(pid) = std::fs::read_to_string(temp.join("fake_server.pid")) {
            let pid: u32 = pid.trim().parse().unwrap();
            wait_pid_dead(pid).await;
            assert!(!pid_alive(pid), "{case}: server process was cleaned up");
        }
        if *case == "case-poly-fail" || *case == "case-poly-noready" {
            assert!(!temp.join("fake_server.pid").exists(), "{case}: omni server was not started after poly failed");
            assert!(err.contains(".log"), "{case}: error points at a retained log: {err}");
            assert!(hybrid::logs_root_for(&app).is_dir(), "{case}: log folder kept for diagnosis");
        }
        if *case == "case-init-fail" {
            assert!(err.contains("omni_init failed"), "{case}: {err}");
            assert!(err.contains("_server.log"), "{case}: error points at the server log: {err}");
        }
        let _ = std::fs::remove_dir_all(&temp);
    }
}

async fn launch_fake_for_supervision(
    app: &Arc<App>,
    handle: &tauri::AppHandle,
    layout: &EngineLayout,
    model: &Path,
    temp: &Path,
    gen: u64,
) -> (u32, u32, PathBuf) {
    let (hp, pp) = free_port_pair();
    let eff = hybrid::plan_params(Some(20_000.0), &json!({
        "http_port": hp, "poly_port": pp, "ready_timeout_ms": 4000,
        "health_timeout_ms": 4000, "init_timeout_ms": 4000,
    })).unwrap();
    app.live.gen.store(gen, Ordering::SeqCst);
    let launched = hybrid::launch(app, handle, layout, model, &eff, temp, gen).await.expect("fake hybrid launch");
    let poly_pid = read_pid(temp, "fake_poly.pid");
    let server_pid = read_pid(temp, "fake_server.pid");
    let mut engine = engine_from_launch(launched, model, layout, &eff, gen, temp);
    *app.live.engine.lock().await = Some(engine);
    app.live.gen.store(gen, Ordering::SeqCst);
    {
        let (a, h) = (app.clone(), handle.clone());
        tokio::spawn(async move { hybrid::supervise(a, h, gen).await });
    }
    (poly_pid, server_pid, temp.to_path_buf())
}

#[tokio::test(flavor = "multi_thread")]
async fn hybrid_fake_mutual_kill_stops_the_other_process_when_either_exits() {
    for kill_poly in [true, false] {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        let layout = compile_fake_engines(root);
        let model_dir = write_model_dir(root);
        let app = fake_app(&root.join(if kill_poly { "profile-poly" } else { "profile-server" }), layout.dir.as_ref().unwrap(), &model_dir);
        let handle = real_handle(&app).await;
        let events = Arc::new(Mutex::new(Vec::<Value>::new()));
        let sink = events.clone();
        handle.listen("live://event", move |event| {
            if let Ok(v) = serde_json::from_str::<Value>(event.payload()) {
                sink.lock().unwrap().push(v);
            }
        });
        let model = model_dir.join(FIT_MODEL_FILE);
        let temp = root.join("run-tmp");
        let (poly_pid, server_pid, temp) = launch_fake_for_supervision(&app, &handle, &layout, &model, &temp, 1).await;
        assert!(pid_alive(poly_pid) && pid_alive(server_pid));
        {
            let mut slot = app.live.engine.lock().await;
            let eng = slot.as_mut().expect("engine stored");
            if kill_poly {
                eng.poly.as_mut().unwrap().kill().expect("kill fake poly");
            } else {
                eng.child.as_mut().unwrap().kill().expect("kill fake server");
            }
        }
        let evs = wait_events_until(&events, Duration::from_secs(6), |evs| evs.iter().any(|e| e["type"] == "live.failed")).await;
        let failed = evs.iter().find(|e| e["type"] == "live.failed").unwrap_or_else(|| panic!("no live.failed for kill_poly={kill_poly}: {:?}", evs.iter().map(|e| e["type"].clone()).collect::<Vec<_>>()));
        assert_eq!(failed["code"], "live_engine_exited");
        let detail = failed["detail"].as_str().unwrap_or("");
        if kill_poly {
            assert!(detail.contains("PolyStrata exited"), "{detail}");
        } else {
            assert!(detail.contains("omni server exited"), "{detail}");
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
        while app.live.engine.lock().await.is_some() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        assert!(app.live.engine.lock().await.is_none(), "supervisor took the dead engine");
        wait_pid_dead(poly_pid).await;
        wait_pid_dead(server_pid).await;
        assert!(!pid_alive(poly_pid), "poly is gone after mutual kill (kill_poly={kill_poly})");
        assert!(!pid_alive(server_pid), "server is gone after mutual kill (kill_poly={kill_poly})");
        assert!(!temp.exists(), "temp folder removed after mutual kill");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn hiding_to_tray_stops_both_hybrid_processes() {
    let d = tempfile::tempdir().unwrap();
    let app = Arc::new(App::for_test(d.path()));
    app.ui.lock().unwrap()["notifications"] = json!(false);
    app.live.gen.store(5, Ordering::SeqCst);
    let handle = real_handle(&app).await;
    let events = Arc::new(Mutex::new(Vec::<Value>::new()));
    let sink = events.clone();
    handle.listen("live://event", move |event| {
        if let Ok(v) = serde_json::from_str::<Value>(event.payload()) {
            sink.lock().unwrap().push(v);
        }
    });
    let spawn = || -> std::process::Child {
        let mut c = {
            #[cfg(windows)]
            { let mut c = std::process::Command::new("cmd"); c.args(["/C", "ping", "-n", "40", "127.0.0.1"]); c }
            #[cfg(not(windows))]
            { let mut c = std::process::Command::new("sleep"); c.arg("40"); c }
        };
        c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        c.spawn().unwrap()
    };
    let server = spawn();
    let poly = spawn();
    let server_pid = server.id();
    let poly_pid = poly.id();
    let temp = d.path().join("hybrid-hide-tmp");
    std::fs::create_dir_all(&temp).unwrap();
    *app.live.engine.lock().await = Some(LiveEngine {
        child: Some(server),
        poly: Some(poly),
        job: None,
        kind: "hybrid",
        pid: server_pid,
        poly_pid: Some(poly_pid),
        port: 1,
        poly_port: Some(2),
        exe: PathBuf::from("fake"),
        model: PathBuf::from("FIT-Q4-Min.gguf"),
        poly_log: None,
        server_log: None,
        temp_dir: temp.clone(),
        params: json!({}),
        generation: 5,
    });
    stop_for_window_hide(&app, &handle);
    let evs = wait_events_until(&events, Duration::from_secs(5), |evs| evs.iter().any(|e| e["type"] == "live.stopped")).await;
    assert!(evs.iter().any(|e| e["type"] == "live.stopped"));
    assert!(app.live.engine.lock().await.is_none());
    wait_pid_dead(server_pid).await;
    wait_pid_dead(poly_pid).await;
    assert!(!pid_alive(server_pid), "omni server child killed on tray hide");
    assert!(!pid_alive(poly_pid), "PolyStrata child killed on tray hide");
    assert!(!temp.exists());
}

