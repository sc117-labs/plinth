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

pub(super) fn compile_fake_engines(root: &Path) -> EngineLayout {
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

pub(super) fn write_model_dir(root: &Path) -> PathBuf {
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

pub(super) fn free_port_pair() -> (u16, u16) {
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
fn model_selection_accepts_public_fit_and_legacy_fit_names() {
    assert_eq!(FIT_MODEL_FILE, "MiniCPM-o-5_5-FIT-Q4_K_S.gguf");
    assert_eq!(LEGACY_FIT_MODEL_FILE, "FIT-Q4-Min.gguf");
    assert_eq!(FIT_MODEL_FILES, &[FIT_MODEL_FILE, LEGACY_FIT_MODEL_FILE]);
    let d = tempfile::tempdir().unwrap();
    let legacy_dir = d.path().join("legacy");
    std::fs::create_dir_all(&legacy_dir).unwrap();
    std::fs::write(legacy_dir.join(LEGACY_FIT_MODEL_FILE), b"legacy fit").unwrap();
    for rel in MODEL_COMPONENTS {
        let p = legacy_dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"fake").unwrap();
    }
    assert!(model_layout_problems(&legacy_dir).is_empty());
    let app = Arc::new(App::for_test(&d.path().join("profile")));
    app.ui.lock().unwrap()["live_model_dir"] = json!(legacy_dir.display().to_string());
    let empty_lib = d.path().join("library");
    std::fs::create_dir_all(&empty_lib).unwrap();
    let loc = locate_model(&app, &empty_lib, None).unwrap();
    assert_eq!(loc.file.as_deref().and_then(|p| p.file_name()).and_then(|n| n.to_str()), Some(LEGACY_FIT_MODEL_FILE));
    assert_eq!(model_kind_of(loc.file.as_ref().unwrap()), "fit");
    // Both names in one folder: the public name wins; legacy is still accepted when alone.
    std::fs::write(legacy_dir.join(FIT_MODEL_FILE), b"public fit").unwrap();
    let loc_both = locate_model(&app, &empty_lib, None).unwrap();
    assert_eq!(loc_both.file.as_deref().and_then(|p| p.file_name()).and_then(|n| n.to_str()), Some(FIT_MODEL_FILE));
    assert_eq!(model_kind_of(Path::new(LEGACY_FIT_MODEL_FILE)), "fit");
    assert_eq!(model_kind_of(Path::new(FIT_MODEL_FILE)), "fit");
    // Engine-root probing accepts the legacy name under models_fit/ too.
    let root = d.path().join("root");
    std::fs::create_dir_all(root.join("models_fit")).unwrap();
    std::fs::write(root.join("models_fit").join(LEGACY_FIT_MODEL_FILE), b"legacy").unwrap();
    let app2 = Arc::new(App::for_test(&d.path().join("profile2")));
    let lib2 = d.path().join("library2");
    std::fs::create_dir_all(&lib2).unwrap();
    let loc2 = locate_model(&app2, &lib2, Some(&root)).unwrap();
    assert_eq!(loc2.source, "engine");
    assert_eq!(loc2.file.as_ref().and_then(|p| p.file_name()).and_then(|n| n.to_str()), Some(LEGACY_FIT_MODEL_FILE));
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

    // Library official Q4_K_M must not override FIT-Q4-Min found under the engine root.
    let official_lib = d.path().join("official-library");
    let rev = official_lib.join("models").join("openbmb").join("MiniCPM-o-5_5-gguf").join("rev1");
    std::fs::create_dir_all(&rev).unwrap();
    std::fs::write(rev.join(MODEL_FILE), b"official").unwrap();
    let loc3 = locate_model(&app2, &official_lib, Some(&root)).unwrap();
    assert_eq!(loc3.source, "engine");
    assert_eq!(loc3.file.as_ref().and_then(|p| p.file_name()).and_then(|n| n.to_str()), Some(FIT_MODEL_FILE));

    // A specifically named file in settings wins even if its filename is custom or official.
    let custom_dir = d.path().join("custom-model");
    std::fs::create_dir_all(&custom_dir).unwrap();
    for rel in MODEL_COMPONENTS {
        let p = custom_dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"fake").unwrap();
    }
    let custom_file = custom_dir.join("MyCustom-Model.gguf");
    std::fs::write(&custom_file, b"custom").unwrap();
    let app3 = Arc::new(App::for_test(&d.path().join("profile3")));
    app3.ui.lock().unwrap()["live_model_dir"] = json!(custom_file.display().to_string());
    let lib3 = d.path().join("library3");
    std::fs::create_dir_all(&lib3).unwrap();
    let loc4 = locate_model(&app3, &lib3, Some(&root)).unwrap();
    assert_eq!(loc4.source, "settings");
    assert!(loc4.explicit_file);
    assert_eq!(loc4.file, Some(custom_file.clone()));
    assert!(model_layout_problems_for(&loc4).is_empty(), "{:?}", model_layout_problems_for(&loc4));
}

#[test]
fn hybrid_plan_builds_contract_args_env_and_loopback_only() {
    let eff = hybrid::plan_params(Some(20_000.0), &json!({
        "max_spoken_tokens": 30, "http_port": 19095, "poly_port": 19096
    })).unwrap();
    let plan = hybrid::HybridPlan::from_effective(&eff).unwrap();
    let model = Path::new("C:/models_fit/FIT-Q4-Min.gguf");
    let temp = Path::new("C:/tmp/live-engine");
    let poly = hybrid::build_poly_args(model, &plan).join(" ");
    assert!(poly.contains("--model C:/models_fit/FIT-Q4-Min.gguf"));
    assert!(poly.contains("--serve"));
    assert!(poly.contains("--kv q8_0"));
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
    assert_eq!(penv.get("CUDA_DEVICE_ORDER").map(String::as_str), Some("PCI_BUS_ID"));
    assert_eq!(penv.get("STRATA_HYBRID_PORT").map(String::as_str), Some("19096"));
    assert_eq!(penv.get("TEMP").map(String::as_str), Some("C:/tmp/live-engine"));
    assert_eq!(penv.get("TMP").map(String::as_str), Some("C:/tmp/live-engine"));
    assert!(!penv.contains_key("PLINTH_POLY"));
    assert!(!penv.contains_key("PLINTH_POLY_PORT"));
    assert!(!penv.contains_key("OMNI_O5_WINDOW_MODE"));
    let senv: HashMap<String, String> = hybrid::server_env(temp, &plan).into_iter().collect();
    assert_eq!(senv.get("CUDA_VISIBLE_DEVICES").map(String::as_str), Some("0"));
    assert_eq!(senv.get("CUDA_DEVICE_ORDER").map(String::as_str), Some("PCI_BUS_ID"));
    assert_eq!(senv.get("PLINTH_POLY").map(String::as_str), Some("1"));
    assert_eq!(senv.get("PLINTH_POLY_PORT").map(String::as_str), Some("19096"));
    assert!(!senv.contains_key("STRATA_HYBRID_PORT"));
    assert_eq!(senv.get("OMNI_O5_WINDOW_MODE").map(String::as_str), Some("capacity"));
    assert_eq!(senv.get("OMNI_SLICE_CAP").map(String::as_str), Some(super::engine::SCREEN_DETAIL_SLICES.to_string().as_str()));
    assert_eq!(senv.get("LLAMA_MOE_LOOKAHEAD_PREFETCH_DEPTH").map(String::as_str), Some("8"));
}

#[test]
fn q8_companions_size_the_tower_reserve_so_an_8gb_card_can_start() {
    let d = tempfile::tempdir().unwrap();
    let f16 = d.path().join("f16");
    let q8 = d.path().join("q8");
    for (dir, suffix) in [(&f16, "F16"), (&q8, "Q8_0")] {
        for rel in [format!("vision/vision-{suffix}.gguf"), format!("audio/audio-{suffix}.gguf"), format!("tts/tts-{suffix}.gguf")] {
            let p = dir.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, b"fake").unwrap();
        }
    }
    let model = d.path().join("model-Q4_K_S.gguf");
    let f16_model = f16.join("model-Q4_K_S.gguf");
    let q8_model = q8.join("model-Q4_K_S.gguf");
    for p in [&model, &f16_model, &q8_model] {
        std::fs::write(p, b"fake").unwrap();
    }
    assert_eq!(hybrid::tower_reserve_for_model(&f16_model), hybrid::TOWER_RESERVE_MIB);
    assert_eq!(hybrid::tower_reserve_for_model(&q8_model), hybrid::TOWER_RESERVE_Q8_MIB);
    assert_eq!(hybrid::tower_reserve_for_model(&model), hybrid::TOWER_RESERVE_MIB, "no companions -> conservative F16 reserve");
    // A completely free 8 GB card is rejected with the F16 reserve but accepted with the 8 GB advertised Q8 set.
    assert!(hybrid::plan_params(Some(8192.0), &json!({})).is_err());
    let eff = hybrid::plan_params_with_tower(Some(8192.0), &json!({}), hybrid::tower_reserve_for_model(&q8_model)).unwrap();
    assert_eq!(eff["max_vram_mib"], 8192 - 3942 - 900 - 512);
    assert_eq!(eff["hybrid_budget"]["tower_reserve_mib"], 3942);
    // A folder with both F16 and Q8 keeps F16 (the engine selects F16), so the higher reserve stays.
    let pp = q8.join("vision/mixed-F16.gguf");
    std::fs::write(pp, b"fake").unwrap();
    assert_eq!(hybrid::tower_reserve_for_model(&q8_model), hybrid::TOWER_RESERVE_MIB);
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
    let log_dir = hybrid::logs_root_for(&app);
    for (case, extra, expected) in cases {
        gen += 1;
        let temp = root.join(case);
        let (hp, pp) = free_port_pair();
        let mut ov = extra.clone();
        ov["http_port"] = json!(hp);
        ov["poly_port"] = json!(pp);
        let eff = hybrid::plan_params(Some(20_000.0), &ov).unwrap();
        app.live.gen.store(gen, Ordering::SeqCst);
        let before_logs: Vec<String> = std::fs::read_dir(&log_dir).ok().into_iter().flatten().flatten()
            .filter_map(|e| e.file_name().to_str().map(str::to_string)).collect();
        let err = match hybrid::launch(&app, &handle, &layout, &model, &eff, &temp, gen, None, None).await {
            Ok(_) => panic!("{case} should fail"),
            Err(e) => e,
        };
        assert!(err.contains(expected), "{case}: unexpected error: {err}");
        assert!(app.live.engine.lock().await.is_none(), "{case}: failed launch leaves no engine in the slot");
        assert!(!temp.exists(), "{case}: private temp folder removed after cleanup");
        let new_logs: Vec<std::path::PathBuf> = std::fs::read_dir(&log_dir).ok().into_iter().flatten().flatten()
            .map(|e| e.path())
            .filter(|p| !before_logs.contains(&p.file_name().unwrap().to_string_lossy().to_string()))
            .collect();
        let mut pids: Vec<u32> = Vec::new();
        for log in &new_logs {
            let text = std::fs::read_to_string(log).unwrap_or_default();
            for part in text.split("started pid=").skip(1) {
                let digits: String = part.chars().take_while(|c| c.is_ascii_digit()).collect();
                if let Ok(pid) = digits.parse() { pids.push(pid); }
            }
        }
        let has_server_log = new_logs.iter().any(|p| p.file_name().unwrap().to_string_lossy().ends_with("_server.log"));
        let has_poly_log = new_logs.iter().any(|p| p.file_name().unwrap().to_string_lossy().ends_with("_poly.log"));
        assert!(has_poly_log, "{case}: retained poly log exists");
        if *case == "case-poly-fail" || *case == "case-poly-noready" {
            assert!(!has_server_log, "{case}: omni server was not started after poly failed");
            assert!(err.contains(".log"), "{case}: error points at a retained log: {err}");
            assert!(hybrid::logs_root_for(&app).is_dir(), "{case}: log folder kept for diagnosis");
        } else {
            assert!(has_server_log, "{case}: retained server log exists");
        }
        assert!(!pids.is_empty(), "{case}: fake processes logged their pids");
        for pid in pids {
            wait_pid_dead(pid).await;
            assert!(!pid_alive(pid), "{case}: process {pid} was cleaned up");
        }
        if *case == "case-init-fail" {
            assert!(err.contains("_server.log"), "{case}: error points at the server log: {err}");
        }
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
    let launched = hybrid::launch(app, handle, layout, model, &eff, temp, gen, None, None).await.expect("fake hybrid launch");
    let poly_pid = launched.poly_pid;
    let server_pid = launched.server_pid;
    assert!(app.live.engine.lock().await.is_some(), "launch kept the engine in the shared slot");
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
        poly_job: None,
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
        voice_root: None,
        voice_id: None,
    });
    stop_for_window_hide(&app, &handle);
    let evs = wait_events_until(&events, Duration::from_secs(5), |evs| evs.iter().any(|e| e["type"] == "live.stopped")).await;
    assert!(evs.iter().any(|e| e["type"] == "live.stopped"));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while app.live.engine.lock().await.is_some() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert!(app.live.engine.lock().await.is_none());
    wait_pid_dead(server_pid).await;
    wait_pid_dead(poly_pid).await;
    assert!(!pid_alive(server_pid), "omni server child killed on tray hide");
    assert!(!pid_alive(poly_pid), "PolyStrata child killed on tray hide");
    assert!(!temp.exists());
}


/// `TEST_GPU0_FREE_MIB` is shared by the whole test process, so a hook holds this lock until it is
/// dropped. Without it, parallel tests overwrite or clear each other's value.
pub(super) struct FreeHook {
    _exclusive: tokio::sync::MutexGuard<'static, ()>,
}
impl FreeHook {
    pub(super) async fn set(value: f64) -> Self {
        static EXCLUSIVE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let guard = EXCLUSIVE.lock().await;
        *hybrid::TEST_GPU0_FREE_MIB.lock().unwrap() = Some(value);
        FreeHook { _exclusive: guard }
    }
}
impl Drop for FreeHook {
    fn drop(&mut self) {
        *hybrid::TEST_GPU0_FREE_MIB.lock().unwrap() = None;
    }
}

fn spawn_sleeper() -> std::process::Child {
    let mut c = {
        #[cfg(windows)]
        { let mut c = std::process::Command::new("cmd"); c.args(["/C", "ping", "-n", "40", "127.0.0.1"]); c }
        #[cfg(not(windows))]
        { let mut c = std::process::Command::new("sleep"); c.arg("40"); c }
    };
    c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    c.spawn().unwrap()
}

async fn wait_engine_cleared(app: &Arc<App>, timeout: Duration) {
    let deadline = tokio::time::Instant::now() + timeout;
    while app.live.engine.lock().await.is_some() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert!(app.live.engine.lock().await.is_none(), "engine slot cleared");
}

#[test]
fn hybrid_plan_defaults_pick_distinct_free_loopback_ports() {
    let p = hybrid::plan_params(Some(20_000.0), &json!({})).unwrap();
    let h = p["http_port"].as_u64().unwrap() as u16;
    let pp = p["poly_port"].as_u64().unwrap() as u16;
    assert_ne!(h, pp);
    let hold_h = std::net::TcpListener::bind(("127.0.0.1", h)).unwrap();
    let hold_pp = std::net::TcpListener::bind(("127.0.0.1", pp)).unwrap();
    drop(hold_h);
    drop(hold_pp);
    // With one explicit port, the other still picks a free loopback port distinct from it.
    let p2 = hybrid::plan_params(Some(20_000.0), &json!({ "poly_port": h })).unwrap();
    assert_eq!(p2["poly_port"].as_u64().unwrap() as u16, h);
    let h2 = p2["http_port"].as_u64().unwrap() as u16;
    assert_ne!(h2, h);
    let _hold = std::net::TcpListener::bind(("127.0.0.1", h2)).unwrap();
    assert!(hybrid::plan_params(Some(20_000.0), &json!({ "http_port": h, "poly_port": h })).is_err());
}

#[test]
fn hybrid_logs_keep_only_recent_runs() {
    let d = tempfile::tempdir().unwrap();
    let dir = d.path();
    for run in 0..10 {
        std::fs::write(dir.join(format!("launcher_{:013}_{}_poly.log", run, run)), b"p").unwrap();
        std::fs::write(dir.join(format!("launcher_{:013}_{}_server.log", run, run)), b"s").unwrap();
        std::thread::sleep(Duration::from_millis(12));
    }
    std::fs::write(dir.join("notes.txt"), b"keep").unwrap();
    hybrid::prune_logs(dir, 4, &[]);
    let runs: Vec<u32> = std::fs::read_dir(dir).unwrap().flatten()
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().to_string();
            if !n.starts_with("launcher_") { return None; }
            n.split('_').nth(1).and_then(|v| v.parse().ok())
        }).collect();
    assert_eq!(runs.len(), 8);
    assert!(runs.iter().all(|r| *r >= 6), "{runs:?}");
    // A protected new pair reserves one of the four run slots: only three old runs remain.
    let protected = [dir.join("launcher_9999999999999_99_poly.log"), dir.join("launcher_9999999999999_99_server.log")];
    hybrid::prune_logs(dir, 4, &protected);
    let old_runs: Vec<u32> = std::fs::read_dir(dir).unwrap().flatten()
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().to_string();
            if !n.starts_with("launcher_") { return None; }
            n.split('_').nth(1).and_then(|v| v.parse().ok())
        }).collect();
    assert_eq!(old_runs.len(), 6, "{old_runs:?}");
    assert!(old_runs.iter().all(|r| *r >= 7), "{old_runs:?}");
    assert!(dir.join("notes.txt").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn custom_named_model_file_is_not_rejected_as_incomplete() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    let layout = compile_fake_engines(root);
    let model_dir = root.join("custom_model");
    std::fs::create_dir_all(&model_dir).unwrap();
    let custom_file = model_dir.join("MyCustom-Model.gguf");
    std::fs::write(&custom_file, b"custom").unwrap();
    for rel in MODEL_COMPONENTS {
        let p = model_dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"fake").unwrap();
    }
    let app = fake_app(&root.join("profile-custom"), layout.dir.as_ref().unwrap(), &model_dir);
    app.ui.lock().unwrap()["live_model_dir"] = json!(custom_file.display().to_string());
    let handle = real_handle(&app).await;
    let before = status(&app).await;
    assert_eq!(before["model"]["installed"], true);
    assert_eq!(before["model"]["file"], "MyCustom-Model.gguf");
    assert_eq!(before["model"]["kind"], "custom");
    assert_eq!(before["model"]["missing"].as_array().map(|a| a.len()), Some(0));
    let (hp, pp) = free_port_pair();
    let started = start(&app, &handle, "audio", &json!({
        "max_vram_mib": 4096, "http_port": hp, "poly_port": pp,
        "ready_timeout_ms": 4000, "health_timeout_ms": 4000, "init_timeout_ms": 4000,
    })).await.expect("explicit custom .gguf file start succeeds");
    assert!(started["engine"]["model"].as_str().unwrap_or("").ends_with("MyCustom-Model.gguf"));
    stop(&app, &handle).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn start_validates_before_stop_and_stops_old_engine_before_gpu_free_read() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    let layout = compile_fake_engines(root);
    let model_dir = write_model_dir(root);
    let app = fake_app(&root.join("profile-order"), layout.dir.as_ref().unwrap(), &model_dir);
    let handle = real_handle(&app).await;
    let model = model_dir.join(FIT_MODEL_FILE);
    let old = spawn_sleeper();
    let old_pid = old.id();
    let old_tmp = root.join("old-temp");
    std::fs::create_dir_all(&old_tmp).unwrap();
    *app.live.engine.lock().await = Some(LiveEngine {
        child: Some(old),
        poly: None,
        job: None,
        poly_job: None,
        kind: "hybrid",
        pid: old_pid,
        poly_pid: None,
        port: 1,
        poly_port: None,
        exe: layout.server_exe.clone().unwrap(),
        model: model.clone(),
        poly_log: None,
        server_log: None,
        temp_dir: old_tmp.clone(),
        params: json!({}),
        generation: 1,
        voice_root: None,
        voice_id: None,
    });
    app.live.gen.store(1, Ordering::SeqCst);

    // Invalid input is rejected before stopping the old engine.
    let err = start(&app, &handle, "audio", &json!({ "bogus": 1 })).await.unwrap_err();
    assert!(err.contains("live_invalid_params"), "{err}");
    assert!(app.live.engine.lock().await.is_some(), "old engine survives validation failure");
    assert!(pid_alive(old_pid));
    assert!(old_tmp.exists());

    // With an old engine holding VRAM, the free-memory read happens only after stopping it.
    let _low = FreeHook::set(1000.0).await;
    let err = start(&app, &handle, "audio", &json!({})).await.unwrap_err();
    assert!(err.contains("live_hybrid_vram_too_low"), "{err}");
    assert!(app.live.engine.lock().await.is_none(), "old engine stopped before the GPU0 read failed");
    wait_pid_dead(old_pid).await;
    assert!(!pid_alive(old_pid), "old engine child is dead");
    assert!(!old_tmp.exists());
    drop(_low);

    // Auto budget and free loopback ports work through the full fake hybrid start.
    let _ok = FreeHook::set(20_000.0).await;
    let started = start(&app, &handle, "audio", &json!({
        "ready_timeout_ms": 4000, "health_timeout_ms": 4000, "init_timeout_ms": 4000,
    })).await.expect("auto hybrid start with free ports succeeds");
    assert_eq!(started["engine"]["params"]["hybrid_budget"]["source"], "auto");
    assert_eq!(started["engine"]["params"]["hybrid_budget"]["gpu_free_mib"], 20_000.0);
    assert_eq!(started["engine"]["params"]["max_vram_mib"], 13_117);
    let hp = started["engine"]["params"]["http_port"].as_u64().unwrap() as u16;
    let pp = started["engine"]["params"]["poly_port"].as_u64().unwrap() as u16;
    assert_ne!(hp, pp);
    stop(&app, &handle).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn hybrid_launch_checks_generation_after_omni_init_and_kills_both() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    let layout = compile_fake_engines(root);
    let model_dir = write_model_dir(root);
    let app = fake_app(&root.join("profile-init-race"), layout.dir.as_ref().unwrap(), &model_dir);
    let handle = real_handle(&app).await;
    let model = model_dir.join(FIT_MODEL_FILE);
    let (hp, pp) = free_port_pair();
    let eff = hybrid::plan_params(Some(20_000.0), &json!({
        "http_port": hp, "poly_port": pp, "ready_timeout_ms": 4000,
        "health_timeout_ms": 4000, "init_timeout_ms": 4000,
    })).unwrap();
    app.live.gen.store(1, Ordering::SeqCst);
    let gate = app.test_gate("live_hybrid_after_omni_init");
    let temp = root.join("init-race-temp");
    let task = {
        let (a, h) = (app.clone(), handle.clone());
        let (layout_c, model_c, temp_c, eff_c) = (layout.clone(), model.clone(), temp.clone(), eff.clone());
        tokio::spawn(async move { hybrid::launch(&a, &h, &layout_c, &model_c, &eff_c, &temp_c, 1, None, None).await })
    };
    tokio::time::timeout(Duration::from_secs(15), gate.reached()).await.expect("reached post-omni_init gate");
    let poly_pid = read_pid(&temp, "fake_poly.pid");
    let server_pid = read_pid(&temp, "fake_server.pid");
    assert!(pid_alive(poly_pid) && pid_alive(server_pid));
    app.live.gen.fetch_add(1, Ordering::SeqCst);
    gate.open();
    let res = tokio::time::timeout(Duration::from_secs(10), task).await.expect("launch finishes").unwrap();
    let err = match res { Ok(_) => panic!("stale launch after omni_init returned Ok"), Err(e) => e };
    assert_eq!(err, hybrid::CANCELLED);
    assert!(app.live.engine.lock().await.is_none(), "stale launch did not store an engine");
    wait_pid_dead(poly_pid).await;
    wait_pid_dead(server_pid).await;
    assert!(!pid_alive(poly_pid) && !pid_alive(server_pid), "both processes killed after stale omni_init");
    assert!(!temp.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn stale_start_after_init_kills_engine_and_returns_cancelled() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    let layout = compile_fake_engines(root);
    let model_dir = write_model_dir(root);
    let app = fake_app(&root.join("profile-stale-start"), layout.dir.as_ref().unwrap(), &model_dir);
    let handle = real_handle(&app).await;
    let (hp, pp) = free_port_pair();
    let gate = app.test_gate("live_after_init_before_connect");
    let task = {
        let (a, h) = (app.clone(), handle.clone());
        tokio::spawn(async move {
            start(&a, &h, "audio", &json!({
                "max_vram_mib": 4096, "http_port": hp, "poly_port": pp,
                "ready_timeout_ms": 4000, "health_timeout_ms": 4000, "init_timeout_ms": 4000,
            })).await
        })
    };
    tokio::time::timeout(Duration::from_secs(15), gate.reached()).await.expect("reached pre-connect gate");
    let (temp, poly_pid, server_pid) = {
        let slot = app.live.engine.lock().await;
        let eng = slot.as_ref().expect("fake hybrid engine stored");
        (eng.temp_dir.clone(), eng.poly_pid.unwrap(), eng.pid)
    };
    assert_eq!(poly_pid, read_pid(&temp, "fake_poly.pid"));
    assert_eq!(server_pid, read_pid(&temp, "fake_server.pid"));
    assert!(pid_alive(poly_pid) && pid_alive(server_pid));
    app.live.gen.fetch_add(1, Ordering::SeqCst);
    gate.open();
    let res = tokio::time::timeout(Duration::from_secs(10), task).await.expect("start finishes").unwrap();
    let err = res.expect_err("stale start returns cancelled");
    assert!(err.contains("live_start_cancelled"), "{err}");
    assert!(app.live.engine.lock().await.is_none(), "stale engine removed from the slot");
    wait_pid_dead(poly_pid).await;
    wait_pid_dead(server_pid).await;
    assert!(!pid_alive(poly_pid) && !pid_alive(server_pid), "both processes killed on cancelled start");
    assert!(!temp.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_and_shutdown_find_hybrid_children_during_early_startup() {
    for shutdown_mode in [false, true] {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        let layout = compile_fake_engines(root);
        let model_dir = write_model_dir(root);
        let profile = root.join(if shutdown_mode { "case-slow-ready-shutdown" } else { "case-slow-ready-stop" });
        let app = fake_app(&profile, layout.dir.as_ref().unwrap(), &model_dir);
        let handle = real_handle(&app).await;
        let (hp, pp) = free_port_pair();
        let task = {
            let (a, h) = (app.clone(), handle.clone());
            tokio::spawn(async move {
                start(&a, &h, "audio", &json!({
                    "max_vram_mib": 4096, "http_port": hp, "poly_port": pp,
                    "ready_timeout_ms": 6000, "health_timeout_ms": 2000, "init_timeout_ms": 2000,
                })).await
            })
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(6);
        let mut poly_pid = 0u32;
        let mut temp = PathBuf::new();
        while tokio::time::Instant::now() < deadline {
            if let Some(eng) = app.live.engine.lock().await.as_ref() {
                if let Some(pid) = eng.poly_pid {
                    poly_pid = pid;
                    temp = eng.temp_dir.clone();
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(poly_pid > 0, "PolyStrata is in the engine slot during the first readiness wait");
        assert!(pid_alive(poly_pid));
        if shutdown_mode {
            super::super::shutdown(&app).await;
        } else {
            stop(&app, &handle).await;
        }
        let res = tokio::time::timeout(Duration::from_secs(10), task).await.expect("cancelled start ends").unwrap();
        let err = res.expect_err("stop/shutdown cancels startup");
        assert!(err.contains("live_start_cancelled"), "{err}");
        assert!(app.live.engine.lock().await.is_none());
        wait_pid_dead(poly_pid).await;
        assert!(!pid_alive(poly_pid), "PolyStrata killed before first read (shutdown={shutdown_mode})");
        assert!(!temp.exists());
        let log_dir = hybrid::logs_root_for(&app);
        let log_names: Vec<String> = std::fs::read_dir(&log_dir).ok().into_iter().flatten().flatten()
            .map(|e| e.file_name().to_string_lossy().to_string()).collect();
        assert!(log_names.iter().any(|n| n.ends_with("_poly.log")), "poly log exists: {log_names:?}");
        assert!(!log_names.iter().any(|n| n.ends_with("_server.log")), "omni server was never spawned: {log_names:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn tray_hide_emits_live_stopped_before_waiting_for_both_processes() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    let layout = compile_fake_engines(root);
    let model_dir = write_model_dir(root);
    let app = fake_app(&root.join("profile-hide-order"), layout.dir.as_ref().unwrap(), &model_dir);
    let handle = real_handle(&app).await;
    let events = Arc::new(Mutex::new(Vec::<Value>::new()));
    let sink = events.clone();
    handle.listen("live://event", move |event| {
        if let Ok(v) = serde_json::from_str::<Value>(event.payload()) {
            sink.lock().unwrap().push(v);
        }
    });
    let (hp, pp) = free_port_pair();
    start(&app, &handle, "audio", &json!({
        "max_vram_mib": 4096, "http_port": hp, "poly_port": pp,
        "ready_timeout_ms": 4000, "health_timeout_ms": 4000, "init_timeout_ms": 4000,
    })).await.expect("fake hybrid start");
    let seen = wait_events_until(&events, Duration::from_secs(5), |evs| evs.iter().any(|e| e["type"] == "session.created")).await;
    assert!(seen.iter().any(|e| e["type"] == "session.created"));
    let (temp, poly_pid, server_pid) = {
        let slot = app.live.engine.lock().await;
        let eng = slot.as_ref().expect("engine running");
        (eng.temp_dir.clone(), eng.poly_pid.unwrap(), eng.pid)
    };
    assert!(pid_alive(poly_pid) && pid_alive(server_pid));
    let gate = app.test_gate("live_after_stopped_before_kill");
    stop_for_window_hide(&app, &handle);
    tokio::time::timeout(Duration::from_secs(5), gate.reached()).await.expect("stop paused before process kill");
    let evs = wait_events_until(&events, Duration::from_secs(3), |evs| evs.iter().any(|e| e["type"] == "live.stopped")).await;
    assert!(evs.iter().any(|e| e["type"] == "live.stopped"), "live.stopped arrives before processes are waited on");
    assert!(app.live.session.lock().await.is_none(), "session stopped first");
    assert!(pid_alive(poly_pid) && pid_alive(server_pid), "both children still alive while stop waits after live.stopped");
    gate.open();
    wait_engine_cleared(&app, Duration::from_secs(5)).await;
    wait_pid_dead(poly_pid).await;
    wait_pid_dead(server_pid).await;
    assert!(!pid_alive(poly_pid) && !pid_alive(server_pid));
    assert!(!temp.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn start_reserves_generation_before_probes_and_cancels_if_stopped() {
    for gate_name in ["live_start_after_hardware", "live_start_after_gpu_free_read"] {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        let layout = compile_fake_engines(root);
        let model_dir = write_model_dir(root);
        let app = fake_app(&root.join(format!("profile-{gate_name}")), layout.dir.as_ref().unwrap(), &model_dir);
        let handle = real_handle(&app).await;
        let _hook = FreeHook::set(20_000.0).await;
        let gate = app.test_gate(gate_name);
        let task = {
            let (a, h) = (app.clone(), handle.clone());
            tokio::spawn(async move {
                start(&a, &h, "audio", &json!({
                    "ready_timeout_ms": 4000, "health_timeout_ms": 4000, "init_timeout_ms": 4000,
                })).await
            })
        };
        tokio::time::timeout(Duration::from_secs(15), gate.reached()).await
            .unwrap_or_else(|_| panic!("{gate_name}: start reached the probe gate"));
        // A stop/leave/tray action during the async probe increments live.gen.
        app.live.gen.fetch_add(1, Ordering::SeqCst);
        gate.open();
        let joined = tokio::time::timeout(Duration::from_secs(10), task).await.expect("start ends");
        let res = joined.expect("start task joined");
        let err = res.expect_err("cancelled probe never starts an engine");
        assert!(err.contains("live_start_cancelled"), "{gate_name}: {err}");
        assert!(app.live.engine.lock().await.is_none(), "{gate_name}: no engine created after cancellation");
        assert!(app.live.session.lock().await.is_none(), "{gate_name}: no session created after cancellation");
        assert!(!hybrid::logs_root_for(&app).exists(), "{gate_name}: launch never ran (no launch logs)");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn pure_start_checks_generation_under_engine_lock_and_kills_stale_child() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    let layout = compile_fake_engines(root);
    if let Some(poly) = layout.poly_exe.as_ref() {
        std::fs::remove_file(poly).unwrap();
    }
    let model_dir = write_model_dir(root);
    let app = fake_app(&root.join("case-pure-order"), layout.dir.as_ref().unwrap(), &model_dir);
    let handle = real_handle(&app).await;
    let gate = app.test_gate("live_pure_before_register");
    let task = {
        let (a, h) = (app.clone(), handle.clone());
        tokio::spawn(async move { start(&a, &h, "audio", &json!({})).await })
    };
    tokio::time::timeout(Duration::from_secs(15), gate.reached()).await.expect("pure start reached pre-register gate");
    app.live.gen.fetch_add(1, Ordering::SeqCst);
    gate.open();
    let joined = tokio::time::timeout(Duration::from_secs(10), task).await.expect("pure start ends");
    let res = joined.expect("pure start task joined");
    let err = res.expect_err("stale pure start returns cancelled");
    assert!(err.contains("live_start_cancelled"), "{err}");
    let slot_present = app.live.engine.lock().await.is_some();
    if slot_present {
        // Clean up the stale child before failing the assertion so a reverted fix cannot orphan it.
        let _ = stop(&app, &handle).await;
    }
    assert!(!slot_present, "stale pure llama.cpp start never registers a child");
}

#[tokio::test(flavor = "multi_thread")]
async fn live_started_reaches_page_before_any_buffered_backend_event() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    let layout = compile_fake_engines(root);
    let model_dir = write_model_dir(root);
    let app = fake_app(&root.join("profile-event-order"), layout.dir.as_ref().unwrap(), &model_dir);
    let handle = real_handle(&app).await;
    let events = Arc::new(Mutex::new(Vec::<Value>::new()));
    let sink = events.clone();
    handle.listen("live://event", move |event| {
        if let Ok(v) = serde_json::from_str::<Value>(event.payload()) {
            sink.lock().unwrap().push(v);
        }
    });
    let (hp, pp) = free_port_pair();
    let gate = app.test_gate("live_after_init_before_connect");
    let task = {
        let (a, h) = (app.clone(), handle.clone());
        tokio::spawn(async move {
            start(&a, &h, "audio", &json!({
                "max_vram_mib": 4096, "http_port": hp, "poly_port": pp,
                "ready_timeout_ms": 4000, "health_timeout_ms": 4000, "init_timeout_ms": 4000,
            })).await
        })
    };
    tokio::time::timeout(Duration::from_secs(15), gate.reached()).await.expect("start reached pre-connect gate");
    // Hold the session lock so install_started_session cannot publish live.started yet. A fast
    // backend sends session.created as soon as session.init arrives; it must stay buffered.
    let session_guard = app.live.session.lock().await;
    gate.open();
    let temp = {
        let mut temp = PathBuf::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            if let Some(eng) = app.live.engine.lock().await.as_ref() {
                temp = eng.temp_dir.clone();
                if temp.join("fake_ws_ready").is_file() {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(temp.join("fake_ws_ready").is_file(), "fast backend sent session.created");
        temp
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    let before = events.lock().unwrap().clone();
    assert!(!before.iter().any(|e| e["type"] == "session.created"), "session.created forwarded before live.started: {:?}", before.iter().map(|e| e["type"].clone()).collect::<Vec<_>>());
    drop(session_guard);
    let joined = tokio::time::timeout(Duration::from_secs(10), task).await.expect("start ends").expect("start task joined");
    let started = joined.expect("start succeeds");
    assert_eq!(started["session"]["active"], true);
    let evs = wait_events_until(&events, Duration::from_secs(5), |evs| evs.iter().any(|e| e["type"] == "session.created")).await;
    let started_idx = evs.iter().position(|e| e["type"] == "live.started").expect("live.started emitted");
    let created_idx = evs.iter().position(|e| e["type"] == "session.created").expect("session.created emitted");
    assert!(started_idx < created_idx, "live.started must precede session.created: {:?}", evs.iter().map(|e| e["type"].clone()).collect::<Vec<_>>());
    stop(&app, &handle).await;
    assert!(!temp.exists(), "temp removed after stop");
}
#[test]
fn the_one_click_download_folder_is_found_in_the_library_before_the_official_one() {
    let d = tempfile::tempdir().unwrap();
    let lib = d.path().join("library");
    let fit = lib.join("models").join("SC117").join("MiniCPM-o-5_5-FIT-GGUF").join("rev1");
    let official = lib.join("models").join("openbmb").join("MiniCPM-o-5_5-gguf").join("rev2");
    for dir in [&fit, &official] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(official.join(MODEL_FILE), b"official").unwrap();
    let app = Arc::new(App::for_test(&d.path().join("profile")));
    let loc = locate_model(&app, &lib, None).unwrap();
    assert_eq!(loc.dir, official, "only the official file exists");
    std::fs::write(fit.join(FIT_MODEL_FILE), b"fit").unwrap();
    for rel in MODEL_COMPONENTS {
        let p = fit.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"fake").unwrap();
    }
    let loc = locate_model(&app, &lib, None).unwrap();
    assert_eq!((loc.dir.as_path(), loc.source), (fit.as_path(), "library"));
    assert!(model_layout_problems_for(&loc).is_empty());
    assert!(super::model::model_present_with(&fit, FIT_MODEL_FILE));
    assert!(!super::model::model_present_with(&official, FIT_MODEL_FILE));
    assert_eq!(super::model::model_dir_for_repo(&lib, super::engine::FIT_MODEL_REPO, "rev1"), fit);
}
#[tokio::test]
async fn settings_name_gpu0_for_the_hybrid_engine_and_the_roomiest_card_for_llama_cpp() {
    let d = tempfile::tempdir().unwrap();
    let engine = d.path().join("bin");
    std::fs::create_dir_all(&engine).unwrap();
    let (server, poly) = if cfg!(windows) { ("llama-omni-server.exe", "strata-poly.exe") } else { ("llama-omni-server", "strata-poly") };
    std::fs::write(engine.join(server), b"fake server").unwrap();
    let app = Arc::new(App::for_test(&d.path().join("profile")));
    app.ui.lock().unwrap()["live_engine_dir"] = json!(engine.display().to_string());
    // GPU0 has little free memory, the second card a lot: llama.cpp may use the roomy one, the hybrid engine only runs on GPU0
    let cards = vec![super::gpu("GPU zero", 5_000, "GPU-0"), super::gpu("GPU one", 30_000, "GPU-1")];
    *app.hw.lock().unwrap() = Some(Arc::new(super::hw(cards)));
    let plain = status(&app).await;
    assert_eq!(plain["defaults"]["gpu"]["index"], 1, "llama.cpp: the card with the most free memory");
    std::fs::write(engine.join(poly), b"fake poly").unwrap();
    let hybrid = status(&app).await;
    assert_eq!(hybrid["engine"]["component"]["kind"], "hybrid");
    assert_eq!(hybrid["defaults"]["gpu"]["index"], 0, "the hybrid engine runs on GPU0 only, so Settings names GPU0");
    assert_eq!(hybrid["defaults"]["gpu"]["name"], "GPU zero");
}
#[test]
fn every_fit_tier_and_any_other_model_file_is_recognised() {
    let d = tempfile::tempdir().unwrap();
    let put = |dir: &Path, name: &str, bytes: usize| {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join(name), vec![0u8; bytes]).unwrap();
        dir.join(name)
    };
    // every published tier is a FIT file, the legacy name too; the official file is not
    for tier in FIT_TIERS {
        assert!(is_fit_file_name(tier.file), "{}", tier.file);
    }
    assert!(is_fit_file_name("FIT-Q4-Min.gguf") && is_fit_file_name("MiniCPM-o-5_5-FIT-Q8_0.gguf"));
    assert!(!is_fit_file_name("MiniCPM-o-5_5-Q4_K_M.gguf") && !is_fit_file_name("notes.txt"));
    assert_eq!(FIT_TIERS[0].file, FIT_MODEL_FILE, "the picker starts with the default");
    assert!(fit_tier("q3_k_m").is_some_and(|t| t.low_memory));
    // measured hints: tier → min / recommended VRAM (GB), and the small-card RAM note for low tiers
    let hints: Vec<(&str, u32, u32, Option<u32>)> = FIT_TIERS.iter().map(|t| (t.id, t.min_vram_gb, t.recommended_vram_gb, t.small_card_ram_gb)).collect();
    assert_eq!(hints, vec![
        ("Q4_K_S", 8, 16, Some(16)), ("Q3_K_M", 8, 12, Some(16)), ("Q4_K_M", 10, 16, Some(16)),
        ("Q5_K_M", 10, 24, None), ("Q6_K", 12, 24, None),
    ]);
    let card = |total_gb: u64| {
        let mut g = super::gpu("GPU", total_gb * 1024, "GPU-0");
        g.vram_total_mib = Some(total_gb * 1024);
        g
    };
    let big = super::hw(vec![card(32)]);
    let j = tiers_json(&big);
    let tier = |id: &str| j.as_array().unwrap().iter().find(|x| x["id"] == id).unwrap().clone();
    assert_eq!(super::engine::recommended_tier(&big).id, "Q5_K_M");
    assert_eq!(tier("Q4_K_S")["vram_hint"], "recommended");
    assert_eq!(tier("Q4_K_S")["small_card_ram_gb"], Value::Null, "a recommended card needs no RAM-spill hint");
    assert_eq!(tier("Q5_K_M")["default"], true, "24 GB and more picks Q5_K_M");
    assert_eq!(tier("Q4_K_S")["default"], false);
    let mid = super::hw(vec![card(16)]);
    assert_eq!(super::engine::recommended_tier(&mid).id, "Q4_K_S");
    let mid_j = tiers_json(&mid);
    assert_eq!(mid_j.as_array().unwrap().iter().find(|x| x["id"] == "Q4_K_S").unwrap()["default"], true);
    assert_eq!(mid_j.as_array().unwrap().iter().find(|x| x["id"] == "Q3_K_M").unwrap()["default"], false);
    let mut small_hw = super::hw(vec![card(8)]);
    small_hw.memory = Some(plinth_runtime::hardware::MemoryInfo { total_bytes: 32 << 30, free_bytes: 8 << 30 });
    let small = tiers_json(&small_hw);
    let small_tier = |id: &str| small.as_array().unwrap().iter().find(|x| x["id"] == id).unwrap().clone();
    assert_eq!(super::engine::recommended_tier(&small_hw).id, "Q3_K_M");
    assert_eq!(small_tier("Q3_K_M")["default"], true, "a small card picks the low-memory tier");
    assert_eq!(small_tier("Q3_K_M")["vram_hint"], "minimum");
    assert_eq!(small_tier("Q3_K_M")["fits"], true);
    assert_eq!(small_tier("Q3_K_M")["small_card_ram_gb"], 16);
    assert_eq!(small_tier("Q3_K_M")["ram_hint_ok"], false, "8 GB free RAM is below the small-card hint");
    assert_eq!(small_tier("Q4_K_M")["vram_hint"], "below_minimum");
    assert_eq!(small_tier("Q4_K_M")["fits"], false);
    assert_eq!(small_tier("Q5_K_M")["fits"], false);
    assert_eq!(small_tier("Q6_K")["small_card_ram_gb"], Value::Null);
    let unknown = tiers_json(&super::hw(vec![]));
    assert_eq!(super::engine::recommended_tier(&super::hw(vec![])).id, "Q4_K_S");
    assert_eq!(unknown[0]["vram_hint"], "unknown");
    assert_eq!(unknown[0]["fits"], Value::Null);
    assert_eq!(unknown[0]["default"], true);
    // a folder with a Q6_K file: that is the model, and it is a FIT one
    let q6 = d.path().join("q6");
    let file = put(&q6, "MiniCPM-o-5_5-FIT-Q6_K.gguf", 8);
    assert_eq!(select_model_file(&q6), Some(file.clone()));
    assert_eq!(model_kind_of(&file), "fit");
    // two tiers: the one that arrived last is the one meant
    let both = d.path().join("both");
    let old = put(&both, FIT_MODEL_FILE, 8);
    std::fs::File::options().write(true).open(&old).unwrap().set_modified(std::time::SystemTime::now() - Duration::from_secs(3600)).unwrap();
    let newer = put(&both, "MiniCPM-o-5_5-FIT-Q3_K_M.gguf", 8);
    assert_eq!(select_model_file(&both), Some(newer));
    // a model file with a name nobody knows is not turned away
    let odd = d.path().join("odd");
    let custom = put(&odd, "my-own-quant.gguf", 8);
    put(&odd, "readme.txt", 4);
    assert_eq!(select_model_file(&odd), Some(custom.clone()));
    assert_eq!(model_kind_of(&custom), "custom");
    // an empty folder has none
    assert_eq!(select_model_file(&d.path().join("nothing")), None);
}

#[test]
fn companion_files_in_q8_or_f16_are_both_accepted() {
    let d = tempfile::tempdir().unwrap();
    let f16 = d.path().join("f16");
    for rel in MODEL_COMPONENTS {
        let p = f16.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"x").unwrap();
    }
    assert!(missing_components(&f16).is_empty());
    // the same files in Q8_0 (names as a quantizer writes them)
    let q8 = d.path().join("q8");
    for rel in MODEL_COMPONENTS {
        let renamed = match rel.strip_suffix("-F16.gguf") {
            Some(stem) => format!("{stem}-Q8_0.gguf"),
            None => rel.replace(".gguf", "-Q8_0.gguf"),
        };
        let p = q8.join(renamed);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"x").unwrap();
    }
    assert!(missing_components(&q8).is_empty(), "{:?}", missing_components(&q8));
    // one companion gone is still reported by its F16 name
    std::fs::remove_file(q8.join("vision/MiniCPM-o-5_5-vision-Q8_0.gguf")).unwrap();
    assert_eq!(missing_components(&q8), vec!["vision/MiniCPM-o-5_5-vision-F16.gguf".to_string()]);
    assert_eq!(missing_components(&d.path().join("empty")).len(), MODEL_COMPONENTS.len());
    // what the one-click download takes: F16 until the Q8 list is filled in and all of it is published
    let listed: Vec<String> = MODEL_COMPONENTS.iter().map(|s| s.to_string()).chain(["a/q8-one.gguf".to_string(), "a/q8-two.gguf".to_string()]).collect();
    let q8_set: &[&str] = &["a/q8-one.gguf", "a/q8-two.gguf"];
    assert_eq!(super::super::model::companion_set(&listed, &[], MODEL_COMPONENTS), MODEL_COMPONENTS.to_vec(), "no Q8 list yet");
    assert_eq!(super::super::model::companion_set(&listed, q8_set, MODEL_COMPONENTS), q8_set.to_vec(), "all of the Q8 list is published");
    assert_eq!(super::super::model::companion_set(&listed[..listed.len() - 1], q8_set, MODEL_COMPONENTS), MODEL_COMPONENTS.to_vec(), "one is still missing: F16");
    assert!(COMPANIONS_Q8.iter().all(|p| p.starts_with(Q8_PREFIX)));
}

#[test]
fn the_context_length_is_chosen_and_reaches_both_engines_with_a_warning_never_a_refusal() {
    let model = Path::new("m.gguf");
    // default: 32768 everywhere, no warning
    let eff = hybrid::plan_params(Some(20_000.0), &json!({})).unwrap();
    assert_eq!((eff["context"].as_u64(), eff["context_warning"].is_null()), (Some(32768), true));
    let plan = hybrid::HybridPlan::from_effective(&eff).unwrap();
    assert!(hybrid::build_poly_args(model, &plan).windows(2).any(|w| w == ["--max-context", "32768"]));
    assert!(hybrid::build_server_args(model, &plan).windows(2).any(|w| w == ["-c", "32768"]));
    // a chosen length goes to the omni server (-c) and to PolyStrata (--max-context)
    let eff = hybrid::plan_params(Some(20_000.0), &json!({ "context": 131072 })).unwrap();
    assert_eq!((eff["context"].as_u64(), eff["context_warning"].as_str()), (Some(131072), Some("more_memory")));
    let plan = hybrid::HybridPlan::from_effective(&eff).unwrap();
    assert!(hybrid::build_poly_args(model, &plan).windows(2).any(|w| w == ["--max-context", "131072"]));
    assert!(hybrid::build_server_args(model, &plan).windows(2).any(|w| w == ["-c", "131072"]));
    // longer than the model was trained for: only a warning
    let eff = hybrid::plan_params(Some(20_000.0), &json!({ "context": 400000 })).unwrap();
    assert_eq!((eff["context"].as_u64(), eff["context_warning"].as_str()), (Some(400000), Some("beyond_trained")));
    // the llama.cpp engine takes it too
    let args = build_server_args(model, 8080, &json!({ "context": 65536 }));
    assert!(args.windows(2).any(|w| w == ["-c", "65536"]));
    assert!(build_server_args(model, 8080, &json!({})).windows(2).any(|w| w == ["-c", "32768"]));
    let planned = plan_params(&super::hw(vec![]), &json!({ "context": 200000 })).unwrap();
    assert_eq!((planned["context"].as_u64(), planned["context_warning"].as_str()), (Some(200000), Some("more_memory")));
    // only a number the engine can be given is refused
    assert!(hybrid::plan_params(Some(20_000.0), &json!({ "context": 10 })).is_err());
    assert!(plan_params(&super::hw(vec![]), &json!({ "context": "big" })).is_err());
    assert!(plan_params(&super::hw(vec![]), &json!({ "context": 99_999_999_999u64 })).is_err());
}
#[test]
fn auto_context_sizes_from_vram_only_with_a_card_ceiling_and_never_refuses() {
    // the measured q8_0 table: 10,714 B per token and 63 MiB fixed
    assert_eq!(CONTEXT_BYTES_PER_TOKEN, 10_714);
    assert_eq!(context_cost_mib(32_768), 398);
    assert_eq!(context_cost_mib(262_144), 2_742);
    assert!(CONTEXT_CHOICES.windows(2).all(|w| w[0] < w[1]) && CONTEXT_CHOICES.last() == Some(&(CONTEXT_TRAINED as u32)));
    assert_eq!(CONTEXT_VRAM_RESERVE_MIB, 5471 + 900 + 512);
    let card = |total_mib: u64, free_mib: u64| {
        let mut g = super::gpu("GPU", free_mib, "GPU-0");
        g.vram_total_mib = Some(total_mib);
        g
    };
    // headroom is the Auto share of the first card's free VRAM after the tower/runtime reserve; RAM never enters it
    let mut hw16 = super::hw(vec![card(16 * 1024, 15 * 1024)]);
    let expected = (15 * 1024u64 - CONTEXT_VRAM_RESERVE_MIB) * CONTEXT_AUTO_SHARE_PERCENT / 100;
    assert_eq!(context_headroom_mib(&hw16), Some(expected));
    hw16.memory = Some(plinth_runtime::hardware::MemoryInfo { total_bytes: 64 << 30, free_bytes: 60 << 30 });
    assert_eq!(context_headroom_mib(&hw16), Some(expected), "free system RAM is not counted");
    let mut no_gpu = super::hw(vec![]);
    no_gpu.memory = Some(plinth_runtime::hardware::MemoryInfo { total_bytes: 64 << 30, free_bytes: 60 << 30 });
    assert_eq!(context_headroom_mib(&no_gpu), None, "RAM alone is not a context cache");
    // Auto choices without a card ceiling: longest choice whose cost fits the headroom
    assert_eq!(auto_context(None, None), CONTEXT_SIZE);
    assert_eq!(auto_context(Some(0), None), 16_384);
    assert_eq!(auto_context(Some(383), None), 16_384);
    assert_eq!(auto_context(Some(703), None), 32_768);
    assert_eq!(auto_context(Some(2_623), None), 131_072);
    assert_eq!(auto_context(Some(5_183), None), 262_144);
    // measured q8_0 card ceilings: 8→32K, 12→64K, 16→128K, 24 and more→256K, even with a huge headroom
    assert_eq!(auto_context(Some(30_000), Some(8 * 1024)), 32_768);
    assert_eq!(auto_context(Some(30_000), Some(12 * 1024)), 65_536);
    assert_eq!(auto_context(Some(30_000), Some(16 * 1024)), 131_072);
    assert_eq!(auto_context(Some(30_000), Some(24 * 1024)), 262_144);
    assert_eq!(auto_context(Some(30_000), Some(32 * 1024)), 262_144);
    assert_eq!(auto_context(Some(30_000), Some(16_384)), 131_072, "a 16 GB card with all VRAM free still caps at 128K");
    // card sizes with a 1 GiB desktop: 8→16K (the 25% share after reserve is below 32K), 12→64K, 16→128K, 20→128K,
    // 24→256K, 32→256K
    let picked = |gb: u64| {
        let total = gb * 1024;
        let hw = super::hw(vec![card(total, total - 1024)]);
        auto_context(context_headroom_mib(&hw), context_card_total_mib(&hw))
    };
    assert_eq!([8, 12, 16, 20, 24, 32].map(picked), [16_384, 65_536, 131_072, 131_072, 262_144, 262_144]);
    // the 16 GB card + 32 GB RAM case: Auto is 128K, not 256K; a manual longer length is only warned, never refused
    let mut hw16_32ram = super::hw(vec![card(16 * 1024, 15 * 1024)]);
    hw16_32ram.memory = Some(plinth_runtime::hardware::MemoryInfo { total_bytes: 32 << 30, free_bytes: 30 << 30 });
    assert_eq!(auto_context(context_headroom_mib(&hw16_32ram), context_card_total_mib(&hw16_32ram)), 131_072);
    assert_eq!(context_warning_for(262_144, context_headroom_mib(&hw16_32ram)), Some("more_memory"));
    assert_eq!(context_warning_for(131_072, context_headroom_mib(&hw16_32ram)), None);
    assert!((CONTEXT_MIN..=CONTEXT_MAX).contains(&262_144) && context_from(&json!({ "context": 262_144 })) == 262_144);
    // Auto is asked for by nothing, "auto" or 0; a number is a choice
    assert!(context_is_auto(&json!({})) && context_is_auto(&json!({ "context": "auto" })) && context_is_auto(&json!({ "context": 0 })) && context_is_auto(&Value::Null));
    assert!(!context_is_auto(&json!({ "context": 65536 })));
    // warnings: only words. Headroom known: more than the room kept for the context; unknown: from the heavy length; beyond trained either way
    assert_eq!(context_warning_for(131_072, Some(1_000)), Some("more_memory"));
    assert_eq!(context_warning_for(32_768, Some(10_000)), None);
    assert_eq!(context_warning_for(131_072, None), Some("more_memory"));
    assert_eq!(context_warning_for(300_000, Some(100_000)), Some("beyond_trained"));
}

#[test]
fn q8_companions_are_put_beside_the_model_without_touching_f16_files() {
    let d = tempfile::tempdir().unwrap();
    let files: Vec<(String, u64, Option<String>)> = COMPANIONS_Q8.iter().map(|p| (p.to_string(), 1, None)).collect();
    let fake = |dir: &Path| {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join(FIT_MODEL_FILE), b"llm").unwrap();
        for (p, _, _) in &files {
            let at = dir.join(p);
            std::fs::create_dir_all(at.parent().unwrap()).unwrap();
            std::fs::write(at, b"q8").unwrap();
        }
    };
    // 1. nothing else there: the folders appear beside the model, the Q8_0 copies stay where they were downloaded
    let a = d.path().join("rev-a");
    fake(&a);
    let staged = super::super::model::stage_companions(&a, Q8_PREFIX, &files, FIT_MODEL_FILE).unwrap();
    assert_eq!(staged, a);
    assert!(a.join("vision/MiniCPM-o-5_5-vision-Q8_0.gguf").is_file() && a.join("token2wav-gguf/encoder.gguf").is_file() && a.join("tts/MiniCPM-o-5_5-projector-Q8_0.gguf").is_file());
    assert!(a.join("Q8_0/vision/MiniCPM-o-5_5-vision-Q8_0.gguf").is_file());
    assert!(!a.join("LICENSE").exists(), "only the model files are placed");
    assert!(missing_components(&a).is_empty());
    // staging again changes nothing and fails nothing
    assert_eq!(super::super::model::stage_companions(&a, Q8_PREFIX, &files, FIT_MODEL_FILE).unwrap(), a);
    // 2. the F16 files of the user are there: they stay byte for byte, the Q8 set goes to a sibling folder with a link to the model
    let b = d.path().join("rev-b");
    fake(&b);
    std::fs::create_dir_all(b.join("vision")).unwrap();
    std::fs::write(b.join("vision/MiniCPM-o-5_5-vision-F16.gguf"), b"mine").unwrap();
    let staged = super::super::model::stage_companions(&b, Q8_PREFIX, &files, FIT_MODEL_FILE).unwrap();
    assert_eq!(staged, d.path().join("rev-b-q8"));
    assert_eq!(std::fs::read(b.join("vision/MiniCPM-o-5_5-vision-F16.gguf")).unwrap(), b"mine");
    assert!(!b.join("vision/MiniCPM-o-5_5-vision-Q8_0.gguf").exists(), "nothing is mixed into the F16 folder");
    assert!(staged.join(FIT_MODEL_FILE).is_file() && missing_components(&staged).is_empty());
    assert_eq!(super::super::model::finished_dir(&b, FIT_MODEL_FILE), Some(staged.clone()), "the finished one is the sibling");
    // 3. the library search takes the folder that is complete, not the first one by name
    let lib = d.path().join("library");
    let repo = lib.join("models/SC117/MiniCPM-o-5_5-FIT-GGUF");
    std::fs::create_dir_all(repo.join("rev")).unwrap();
    std::fs::write(repo.join("rev").join(FIT_MODEL_FILE), b"llm").unwrap();
    std::fs::create_dir_all(repo.join("rev-q8")).unwrap();
    std::fs::write(repo.join("rev-q8").join(FIT_MODEL_FILE), b"llm").unwrap();
    for rel in MODEL_COMPONENTS {
        let p = repo.join("rev-q8").join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"x").unwrap();
    }
    let app = Arc::new(App::for_test(&d.path().join("profile")));
    let loc = locate_model(&app, &lib, None).unwrap();
    assert_eq!(loc.dir, repo.join("rev-q8"), "rev has only the model, so the complete sibling is taken");
    // the list: the Q8 files are the ones the report names
    assert_eq!(COMPANIONS_Q8.iter().filter(|p| p.ends_with(".gguf")).count(), 9);
    assert!(COMPANIONS_Q8.iter().all(|p| p.starts_with(Q8_PREFIX)));
}
#[test]
fn component_status_reports_the_pinned_release_and_hides_unsupported_hardware() {
    let d = tempfile::tempdir().unwrap();
    let app = Arc::new(App::for_test(&d.path().join("profile")));
    *app.hw.lock().unwrap() = Some(Arc::new(super::hw(vec![super::gpu("RTX 4080 SUPER", 30_000, "GPU-0")])));
    let lib = d.path().join("library");
    std::fs::create_dir_all(&lib).unwrap();
    app.settings.lock().unwrap().active_library = Some(lib);
    let st = component_status(&app);
    if cfg!(all(windows, target_arch = "x86_64")) {
        assert_eq!(st["supported"], true);
        assert_eq!(st["reason"], Value::Null);
        assert_eq!(st["warning"], Value::Null, "sm_89 is a tested card");
        assert_eq!(st["state"], "not_installed");
        assert_eq!(st["installed"], false);
        assert_eq!(st["kind"], "hybrid");
        assert_eq!(st["download_bytes"], 784_531_297u64);
        assert_eq!(st["asset"]["sha256"], "bddcac68f7e77354354a5c263e219df8ded139e222ec21b6809c76c87ac70ada");
        assert_eq!(st["asset"]["name"], "plinth-live-engine-windows-x64-cuda13.4-sm75-sm80-sm86-sm89-sm120.zip");
        assert!(st["asset"]["url"].as_str().unwrap().contains("/releases/download/v0.1.1/"));
    }
    // RTX 50 / sm_120 is tested too (sm_120 was tested on an RTX 5080 Laptop on 2027-01-01): no warning.
    let tested_50 = Arc::new(App::for_test(&d.path().join("profile-tested-50")));
    let mut rtx5080 = super::gpu("RTX 5080", 16_000, "GPU-tested-50");
    rtx5080.compute_capability = Some("12.0".into());
    *tested_50.hw.lock().unwrap() = Some(Arc::new(super::hw(vec![rtx5080])));
    tested_50.settings.lock().unwrap().active_library = Some(d.path().join("library-tested-50"));
    let st = component_status(&tested_50);
    assert_eq!(st["supported"], cfg!(all(windows, target_arch = "x86_64")));
    if cfg!(all(windows, target_arch = "x86_64")) {
        assert_eq!(st["warning"], Value::Null, "sm_120 / RTX 50 is tested too");
        assert_eq!(st["state"], "not_installed");
        assert_eq!(st["download_bytes"], 784_531_297u64);
        assert_eq!(st["kind"], "hybrid");
    }
    // RTX 20/16 (Turing) and RTX 30 (Ampere) are covered by the bundle but were not tested here:
    // they download with one short warning.
    let untested = Arc::new(App::for_test(&d.path().join("profile-untested")));
    let mut untested_gpu = super::gpu("RTX 3090", 20_000, "GPU-untested");
    untested_gpu.compute_capability = Some("8.6".into());
    *untested.hw.lock().unwrap() = Some(Arc::new(super::hw(vec![untested_gpu])));
    untested.settings.lock().unwrap().active_library = Some(d.path().join("library-untested"));
    let st = component_status(&untested);
    assert_eq!(st["supported"], cfg!(all(windows, target_arch = "x86_64")));
    if cfg!(all(windows, target_arch = "x86_64")) {
        assert_eq!(st["warning"], "untested_gpu");
        assert_eq!(st["state"], "not_installed");
        assert_eq!(st["download_bytes"], 784_531_297u64);
        assert_eq!(st["kind"], "hybrid");
    }
    // Pascal cannot run the CUDA 13 bundle; it falls back to the experimental Vulkan standalone bundle.
    let old = Arc::new(App::for_test(&d.path().join("profile-old")));
    let mut old_gpu = super::gpu("GTX 1080", 8_000, "GPU-old");
    old_gpu.compute_capability = Some("6.1".into());
    *old.hw.lock().unwrap() = Some(Arc::new(super::hw(vec![old_gpu])));
    old.settings.lock().unwrap().active_library = Some(d.path().join("library-old"));
    let st = component_status(&old);
    if cfg!(all(windows, target_arch = "x86_64")) {
        // Older NVIDIA cards now fall back to the vendor-neutral Vulkan standalone bundle with one
        // short experimental warning instead of being refused.
        assert_eq!(st["supported"], true);
        assert_eq!(st["reason"], Value::Null);
        assert_eq!(st["bundle"], "vulkan_standalone");
        assert_eq!(st["kind"], "llama_cpp");
        assert_eq!(st["warning"], "vulkan_experimental");
        assert_eq!(st["download_bytes"], plinth_engines::live_engine::VULKAN_ASSET_SIZE);
        assert_eq!(st["asset"]["name"], plinth_engines::live_engine::VULKAN_ASSET_NAME);
    } else {
        assert_eq!(st["supported"], false);
        assert_eq!(st["reason"], "unsupported_os");
        assert_eq!(st["download_bytes"], 0);
    }
}

fn write_superseded_live_engine(library: &Path, version: &str) -> PathBuf {
    let dir = library.join("components/live-engine").join(version).join("windows-x64");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("llama-omni-server.exe"), b"old engine").unwrap();
    let receipt = json!({
        "component": plinth_engines::live_engine::COMPONENT_ID,
        "version": version,
        "tag": format!("v{version}"),
        "platform": plinth_engines::live_engine::WINDOWS_X64_PLATFORM,
    });
    std::fs::write(dir.join("component.json"), serde_json::to_vec(&receipt).unwrap()).unwrap();
    dir.parent().unwrap().to_path_buf()
}

fn write_verified_current_vulkan(library: &Path) -> PathBuf {
    use plinth_engines::live_engine as le;
    let dir = library.join("components/live-engine").join(le::VULKAN_VERSION).join("windows-x64-vulkan");
    std::fs::create_dir_all(&dir).unwrap();
    let exe = std::fs::File::create(dir.join(le::SERVER_EXE)).unwrap();
    exe.set_len(le::VULKAN_SERVER_EXE_SIZE).unwrap();
    for rel in le::VULKAN_STANDALONE.required_files {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"notice").unwrap();
    }
    let receipt = json!({
        "schema": 2,
        "component": le::COMPONENT_ID,
        "version": le::VULKAN_VERSION,
        "tag": le::VULKAN_TAG,
        "platform": le::WINDOWS_X64_PLATFORM,
        "bundle": le::VULKAN_BUNDLE_ID,
        "asset": { "name": le::VULKAN_ASSET_NAME, "size": le::VULKAN_ASSET_SIZE, "sha256": le::VULKAN_ASSET_SHA256 },
        "server_exe": le::SERVER_EXE,
        "server_size": le::VULKAN_SERVER_EXE_SIZE,
        "server_sha256": le::VULKAN_SERVER_EXE_SHA256,
        "poly_exe": null,
        "poly_size": null,
        "poly_sha256": null,
        "installed_at": "2027-01-01T00:00:00Z",
    });
    std::fs::write(dir.join(le::RECEIPT), serde_json::to_vec(&receipt).unwrap()).unwrap();
    dir
}

#[tokio::test]
async fn superseded_live_engine_cleanup_removes_old_and_keeps_user_chosen() {
    let d = tempfile::tempdir().unwrap();
    let library = d.path().join("library");
    let old = write_superseded_live_engine(&library, "0.1.0");
    let current = write_verified_current_vulkan(&library);
    let app = Arc::new(App::for_test(&d.path().join("profile-cleanup")));
    app.settings.lock().unwrap().active_library = Some(library.clone());
    // A user-chosen engine folder pointing inside the old version folder must never be removed.
    app.ui.lock().unwrap()["live_engine_dir"] = json!(old.display().to_string());
    super::super::cleanup_superseded_engine_folders(&app, None).await;
    assert!(current.is_dir(), "current engine kept");
    assert!(old.is_dir(), "user-chosen folder kept");
    // With no user override and a verified current engine, the superseded folder is removed.
    app.ui.lock().unwrap().as_object_mut().unwrap().remove("live_engine_dir");
    super::super::cleanup_superseded_engine_folders(&app, None).await;
    assert!(!old.exists(), "superseded engine folder removed after current engine is verified");
    assert!(current.is_dir(), "current engine kept");
}

#[tokio::test]
async fn superseded_live_engine_cleanup_waits_for_path_gate_and_protects_new_choice() {
    let d = tempfile::tempdir().unwrap();
    let library = d.path().join("library");
    let old = write_superseded_live_engine(&library, "0.1.0");
    let current = write_verified_current_vulkan(&library);
    let app = Arc::new(App::for_test(&d.path().join("profile-gate")));
    app.settings.lock().unwrap().active_library = Some(library.clone());
    // Hold the same gate `live_set_paths` and cleanup share; cleanup must wait before snapshot/removal.
    let gate = app.live.path_gate.lock().await;
    let cleaner = app.clone();
    let task = tokio::spawn(async move { super::super::cleanup_superseded_engine_folders(&cleaner, None).await });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(old.is_dir(), "cleanup waits for the path gate");
    super::super::set_paths(&app, Some(&old.display().to_string()), None);
    drop(gate);
    task.await.unwrap();
    assert!(old.is_dir(), "newly chosen superseded folder is protected after cleanup resumes");
    assert!(current.is_dir(), "current engine kept");
}

#[test]
fn selecting_a_vulkan_engine_folder_on_a_cuda_card_reports_vulkan_backend() {
    let d = tempfile::tempdir().unwrap();
    let engine = d.path().join("vulkan-bin");
    std::fs::create_dir_all(&engine).unwrap();
    let server_name = if cfg!(windows) { "llama-omni-server.exe" } else { "llama-omni-server" };
    std::fs::write(engine.join(server_name), b"fake server").unwrap();
    if cfg!(windows) {
        std::fs::write(engine.join("ggml-vulkan.dll"), b"fake vulkan").unwrap();
    }
    let profile = d.path().join("profile");
    let app = Arc::new(App::for_test(&profile));
    let mut rtx4080 = super::gpu("RTX 4080 SUPER", 30_000, "GPU-0");
    rtx4080.compute_capability = Some("8.9".into());
    *app.hw.lock().unwrap() = Some(Arc::new(super::hw(vec![rtx4080])));
    app.ui.lock().unwrap()["live_engine_dir"] = json!(engine.display().to_string());
    let st = component_status(&app);
    assert_eq!(st["kind"], "llama_cpp");
    assert_eq!(st["hybrid"], false);
    if cfg!(windows) {
        assert_eq!(st["bundle"], "vulkan_standalone");
        assert_eq!(st["warning"], "vulkan_experimental");
        let bundle = plinth_engines::live_engine::BundleId::parse(st["bundle"].as_str().unwrap()).unwrap();
        assert_eq!(bundle, plinth_engines::live_engine::BundleId::VulkanStandalone);
    }
}

#[test]
fn model_plan_disk_check_counts_resume_bytes_and_refuses_short_space() {
    use super::super::model::{check_plan_space, remaining_bytes_for_plan, LiveModelPlan};
    let d = tempfile::tempdir().unwrap();
    let downloads = d.path().join("downloads");
    std::fs::create_dir_all(&downloads).unwrap();
    let plan = LiveModelPlan {
        repo: "SC117/MiniCPM-o-5_5-FIT-GGUF".into(),
        revision: "f0e75ebe7854ab8b4bb1455212127e2c04110512".into(),
        source: "huggingface".into(),
        files: vec![("MiniCPM-o-5_5-FIT-Q4_K_S.gguf".into(), 1000, Some("ab".repeat(32))), ("Q8_0/LICENSE".into(), 100, Some("cd".repeat(32)))],
        total_bytes: 1100,
        main_file: "MiniCPM-o-5_5-FIT-Q4_K_S.gguf".into(),
        record_key: None,
        stage_prefix: None,
        variant: ModelVariant::Original,
        companion_source: None,
    };
    let model_dir = d.path().join("models");
    assert_eq!(remaining_bytes_for_plan(&plan, &model_dir, &downloads), 1100);
    let (_, state_path) = plinth_runtime::download::state::part_paths(&downloads, &plan.repo, &plan.revision, &plan.files[0].0);
    let mut part = plinth_runtime::download::state::PartState::new(&plan.repo, &plan.revision, &plan.files[0].0, 1000, 100, plan.files[0].2.clone());
    part.chunks[0] = 100;
    part.chunks[1] = 100;
    part.chunks[2] = 100;
    part.save(&state_path).unwrap();
    // A `.part` file is preallocated at its full size, so its 1000 bytes are already off the free
    // space figure; only the second 100-byte file still needs additional space.
    let (part_path, _) = plinth_runtime::download::state::part_paths(&downloads, &plan.repo, &plan.revision, &plan.files[0].0);
    std::fs::File::create(&part_path).unwrap().set_len(1000).unwrap();
    assert_eq!(remaining_bytes_for_plan(&plan, &model_dir, &downloads), 100);
    std::fs::remove_file(&part_path).unwrap();
    assert_eq!(remaining_bytes_for_plan(&plan, &model_dir, &downloads), 1100, "no allocated part means full additional space");
    assert!(check_plan_space(10_000, 1_000, 512).is_ok());
    let err = check_plan_space(100, 1_000, 512).unwrap_err();
    assert!(err.contains("not enough free disk space"), "{err}");
    assert!(err.contains("GB"), "{err}");
}

#[test]
fn selected_model_tier_from_settings_wins_over_newest_mtime() {
    let d = tempfile::tempdir().unwrap();
    let app = App::for_test(d.path());
    let dir = d.path().join("models_fit");
    std::fs::create_dir_all(&dir).unwrap();
    let old = dir.join("MiniCPM-o-5_5-FIT-Q3_K_M.gguf");
    let newer = dir.join(FIT_MODEL_FILE);
    std::fs::write(&old, b"old").unwrap();
    std::fs::write(&newer, b"newer").unwrap();
    // Make the Q4_K_S file the newest by mtime; the old selection would otherwise lose.
    let _ = std::fs::File::options().write(true).open(&old).unwrap().set_modified(std::time::SystemTime::now() - Duration::from_secs(3600));
    app.ui.lock().unwrap()["live_model_dir"] = json!(dir.display().to_string());
    let loc = locate_model(&app, d.path(), None).unwrap();
    assert_eq!(loc.file, Some(newer.clone()), "without a pick the newest file is used");
    remember_selected_model(&app, "MiniCPM-o-5_5-FIT-Q3_K_M.gguf");
    let loc = locate_model(&app, d.path(), None).unwrap();
    assert_eq!(loc.file, Some(old.clone()), "the user's chosen downloaded tier is used again");
    remember_selected_model(&app, "missing.gguf");
    let loc = locate_model(&app, d.path(), None).unwrap();
    assert_eq!(loc.file, Some(newer), "a missing selection falls back to the normal scan");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires the real voice hosting package at F:/Workspace/plinth-live/voices/hosting"]
async fn in_app_voice_switch_restarts_the_engine_with_the_new_cache_and_reference() {
    use super::super::voices;
    use sha2::{Digest, Sha256};
    let host = Path::new("F:/Workspace/plinth-live/voices/hosting");
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    let layout = compile_fake_engines(root);
    let model_dir = write_model_dir(root);
    let app = fake_app(&root.join("profile"), layout.dir.as_ref().unwrap(), &model_dir);
    let lib = root.join("library");
    std::fs::create_dir_all(&lib).unwrap();
    app.settings.lock().unwrap().active_library = Some(lib.clone());
    for id in ["qingling", "xiyin"] {
        let dir = voices::voice_dir(&lib, id);
        std::fs::create_dir_all(&dir).unwrap();
        for (name, src) in [
            ("prompt_cache.gguf", host.join(id).join("prompt_cache.gguf")),
            ("reference.wav", host.join(id).join("reference.wav")),
        ] {
            assert!(src.is_file(), "voice package missing {}", src.display());
            let dst = dir.join(name);
            if !dst.exists() {
                std::fs::hard_link(&src, &dst).or_else(|_| std::fs::copy(&src, &dst).map(|_| ())).unwrap();
            }
        }
    }
    let handle = real_handle(&app).await;
    let events = Arc::new(Mutex::new(Vec::<Value>::new()));
    let sink = events.clone();
    handle.listen("live://event", move |event| {
        if let Ok(v) = serde_json::from_str::<Value>(event.payload()) {
            sink.lock().unwrap().push(v);
        }
    });
    let sha = |p: &Path| -> String {
        let bytes = std::fs::read(p).unwrap();
        Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect()
    };
    let (hp, pp) = free_port_pair();
    let overrides = json!({
        "max_vram_mib": 4096, "http_port": hp, "poly_port": pp,
        "ready_timeout_ms": 5000, "health_timeout_ms": 5000, "init_timeout_ms": 5000,
    });

    // First call with qingling: the engine launches from the staged root with its pinned cache and the
    // session.init system prompt carries qingling's reference WAV as an audio segment.
    voices::remember_selected_voice(&app, "qingling");
    let started_q = start(&app, &handle, "audio", &overrides).await.expect("start qingling");
    assert_eq!(started_q["voices"]["selected"], "qingling");
    let seen_q = wait_events_until(&events, Duration::from_secs(5), |evs| evs.iter().any(|e| e["type"] == "session.created")).await;
    let live_q = seen_q.iter().find(|e| e["type"] == "live.started").expect("live.started for qingling");
    assert_eq!(live_q["voice"], "qingling");
    let (overlay_q, temp_q, pid_q) = {
        let slot = app.live.engine.lock().await;
        let eng = slot.as_ref().expect("engine slot");
        (eng.voice_root.clone().expect("qingling overlay"), eng.temp_dir.clone(), eng.pid)
    };
    assert!(overlay_q.to_string_lossy().contains("qingling"), "{}", overlay_q.display());
    assert_eq!(sha(&overlay_q.join("token2wav-gguf/prompt_cache.gguf")), "20a77c306c3ee12ddbe5beed5e3d1590ec8cc80af0cec94350ddc7f77e78c679");
    let ws_q = std::fs::read_to_string(temp_q.join("fake_ws_init")).unwrap();
    assert!(ws_q.contains("\"kind\":\"audio\"") || ws_q.contains("\"kind\": \"audio\""), "qingling reference audio segment: {}", &ws_q[..ws_q.len().min(400)]);
    assert!(ws_q.contains("UklGR"), "reference WAV base64 in system.segments");

    // Selecting xiyin in settings and starting a new call restarts the engine with xiyin's overlay.
    stop(&app, &handle).await;
    assert!(!overlay_q.exists(), "qingling overlay is removed with its engine");
    voices::remember_selected_voice(&app, "xiyin");
    let started_x = start(&app, &handle, "audio", &overrides).await.expect("start xiyin");
    assert_eq!(started_x["voices"]["selected"], "xiyin");
    let seen_x = wait_events_until(&events, Duration::from_secs(5), |evs| evs.iter().any(|e| e["type"] == "live.started" && e["voice"] == "xiyin")).await;
    let live_x = seen_x.iter().find(|e| e["type"] == "live.started" && e["voice"] == "xiyin").expect("live.started for xiyin");
    assert_eq!(live_x["voice"], "xiyin");
    assert_ne!(live_x["pid"], pid_q, "a new engine process serves the new voice");
    let (overlay_x, temp_x) = {
        let slot = app.live.engine.lock().await;
        let eng = slot.as_ref().expect("engine slot");
        (eng.voice_root.clone().expect("xiyin overlay"), eng.temp_dir.clone())
    };
    assert!(overlay_x.to_string_lossy().contains("xiyin"), "{}", overlay_x.display());
    assert_eq!(sha(&overlay_x.join("token2wav-gguf/prompt_cache.gguf")), "b910e667e41c243a72139499e5ccff467d6d700cd0ed0f56978208e2a4f8920c");
    let ws_x = std::fs::read_to_string(temp_x.join("fake_ws_init")).unwrap();
    assert!(ws_x.contains("UklGR"));
    assert_ne!(ws_x, ws_q, "the session reference audio follows the selected voice");
    stop(&app, &handle).await;
    assert!(!overlay_x.exists(), "xiyin overlay is removed with its engine");
}

#[test]
fn abliterated_tiers_are_pinned_and_keep_the_same_choice_hints() {
    assert_eq!(ABLITERATED_FIT_MODEL_REPO, "SC117/MiniCPM-o-5_5-abliterated-FIT-GGUF");
    assert_eq!(ABLITERATED_FIT_MODEL_REVISION, "main");
    assert_eq!(ModelVariant::Original.id(), "original");
    assert_eq!(ModelVariant::Abliterated.id(), "abliterated");
    assert_eq!(ModelVariant::parse("original"), Some(ModelVariant::Original));
    assert_eq!(ModelVariant::parse("Abliterated"), Some(ModelVariant::Abliterated));
    assert_eq!(ModelVariant::parse("other"), None);
    assert_eq!(ModelVariant::Abliterated.repo(), ABLITERATED_FIT_MODEL_REPO);
    let expected = [
        ("Q4_K_S", 18_391_250_208u64, "ffcd0a800720de8f106b673e086f33c74417e793d15b7d3346a61480f18f330c"),
        ("Q3_K_M", 15_503_491_360, "ffc1d9800f71c35b67fcc677d794763b1f788cc69ca1ae5d1c105af493af4e98"),
        ("Q4_K_M", 21_134_325_024, "f89359af3f61a5321e1c07d7f95ad6caf0ac92e3c6aa0400db8d2e89351f2994"),
        ("Q5_K_M", 24_563_168_544, "20947c46aa0e1e8eecfb8c54865279fb7d625efea48c7f6cdb42251ab6adc6a4"),
        ("Q6_K", 28_358_161_056, "fe288d43fa559f06c2408fc6521cefcc99556348644b560f4f01a1071aa453d4"),
    ];
    assert_eq!(FIT_TIERS.len(), expected.len());
    for (tier, (id, bytes, sha)) in FIT_TIERS.iter().zip(expected) {
        assert_eq!(tier.id, id);
        assert_eq!(tier.abliterated_file, format!("MiniCPM-o-5_5-abliterated-FIT-{id}.gguf"));
        assert_eq!(tier.abliterated_bytes, bytes);
        assert_eq!(tier.abliterated_sha256, sha);
        assert_eq!(tier.abliterated_sha256.len(), 64);
        assert!(tier.abliterated_sha256.bytes().all(|b| b.is_ascii_hexdigit()));
        assert!(is_abliterated_fit_file_name(tier.abliterated_file));
        assert!(!is_original_fit_file_name(tier.abliterated_file));
        assert!(is_fit_file_name(tier.abliterated_file));
        assert_eq!(ModelVariant::Abliterated.tier_file(tier), tier.abliterated_file);
        assert_eq!(ModelVariant::Abliterated.tier_bytes(tier), bytes);
        assert_eq!(ModelVariant::Abliterated.tier_sha256(tier), Some(sha));
        assert_eq!(ModelVariant::Original.tier_file(tier), tier.file);
        assert_eq!(ModelVariant::Original.tier_bytes(tier), tier.bytes);
        assert_eq!(ModelVariant::Original.tier_sha256(tier), None);
    }
    assert_eq!(ABLITERATED_FIT_MODEL_FILE, "MiniCPM-o-5_5-abliterated-FIT-Q4_K_S.gguf");
    let card = |total_gb: u64| {
        let mut g = super::gpu("GPU", total_gb * 1024, "GPU-0");
        g.vram_total_mib = Some(total_gb * 1024);
        g
    };
    let profile = super::hw(vec![card(16)]);
    let original = tiers_json_for(&profile, ModelVariant::Original);
    let abliterated = tiers_json_for(&profile, ModelVariant::Abliterated);
    assert_eq!(original.as_array().unwrap().len(), abliterated.as_array().unwrap().len());
    for (o, a) in original.as_array().unwrap().iter().zip(abliterated.as_array().unwrap()) {
        assert_eq!(o["id"], a["id"]);
        assert_eq!(o["default"], a["default"]);
        let tier0 = FIT_TIERS.iter().find(|t| t.id == o["id"].as_str().unwrap()).unwrap();
        assert_eq!(o["bytes"], tier0.bytes);
        assert_eq!(a["bytes"], tier0.abliterated_bytes);
        assert_eq!(o["vram_hint"], a["vram_hint"]);
        assert_eq!(o["low_memory"], a["low_memory"]);
        assert_eq!(o["file"], FIT_TIERS.iter().find(|t| t.id == o["id"].as_str().unwrap()).unwrap().file);
        assert_eq!(a["file"], ModelVariant::Abliterated.tier_file(FIT_TIERS.iter().find(|t| t.id == a["id"].as_str().unwrap()).unwrap()));
    }
    let q5 = abliterated.as_array().unwrap().iter().find(|x| x["id"] == "Q5_K_M").unwrap();
    let q6 = abliterated.as_array().unwrap().iter().find(|x| x["id"] == "Q6_K").unwrap();
    assert_eq!(q5["bytes"], 24_563_168_544u64);
    assert_eq!(q6["bytes"], 28_358_161_056u64);
}

#[test]
fn abliterated_local_copy_is_recognised_and_switching_keeps_both_models() {
    let d = tempfile::tempdir().unwrap();
    let folder = d.path().join("local-model");
    std::fs::create_dir_all(&folder).unwrap();
    for rel in MODEL_COMPONENTS {
        let p = folder.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"companion").unwrap();
    }
    std::fs::write(folder.join(FIT_MODEL_FILE), b"original").unwrap();
    std::fs::write(folder.join(ABLITERATED_FIT_MODEL_FILE), b"abliterated").unwrap();
    let app = Arc::new(App::for_test(&d.path().join("profile")));
    app.ui.lock().unwrap()["live_model_dir"] = json!(folder.display().to_string());
    let lib = d.path().join("library");
    std::fs::create_dir_all(&lib).unwrap();
    assert_eq!(selected_model_variant(&app), ModelVariant::Original);
    let loc = locate_model(&app, &lib, None).unwrap();
    assert_eq!(loc.file.as_deref(), Some(folder.join(FIT_MODEL_FILE).as_path()));
    assert!(model_layout_problems_for(&loc).is_empty());
    remember_selected_model_variant(&app, ModelVariant::Abliterated);
    assert_eq!(selected_model_variant(&app), ModelVariant::Abliterated);
    let loc_a = locate_model(&app, &lib, None).unwrap();
    assert_eq!(loc_a.file.as_deref(), Some(folder.join(ABLITERATED_FIT_MODEL_FILE).as_path()));
    assert!(model_layout_problems_for(&loc_a).is_empty());
    assert_eq!(model_kind_of(loc_a.file.as_ref().unwrap()), "fit");
    assert_eq!(model_file_variant(loc_a.file.as_ref().unwrap()), "abliterated");
    remember_selected_model_variant(&app, ModelVariant::Original);
    assert!(folder.join(FIT_MODEL_FILE).is_file() && folder.join(ABLITERATED_FIT_MODEL_FILE).is_file());
    assert_eq!(locate_model(&app, &lib, None).unwrap().file.as_deref(), Some(folder.join(FIT_MODEL_FILE).as_path()));
    let tier = fit_tier("Q4_K_M").unwrap();
    std::fs::write(folder.join(tier.file), b"original-q4km").unwrap();
    std::fs::write(folder.join(tier.abliterated_file), b"abliterated-q4km").unwrap();
    remember_selected_model(&app, tier.file);
    remember_selected_model(&app, tier.abliterated_file);
    // A newer original tier must not override the remembered original choice when abliterated was
    // selected/downloaded afterwards.
    std::fs::write(folder.join(fit_tier("Q6_K").unwrap().file), b"newer-original").unwrap();
    std::fs::write(folder.join(fit_tier("Q6_K").unwrap().abliterated_file), b"newer-abliterated").unwrap();
    remember_selected_model_variant(&app, ModelVariant::Original);
    let loc_orig_tier = locate_model(&app, &lib, None).unwrap();
    assert_eq!(loc_orig_tier.file.as_deref().and_then(|p| p.file_name()).and_then(|n| n.to_str()), Some(tier.file));
    remember_selected_model_variant(&app, ModelVariant::Abliterated);
    let loc_abl_tier = locate_model(&app, &lib, None).unwrap();
    assert_eq!(loc_abl_tier.file.as_deref().and_then(|p| p.file_name()).and_then(|n| n.to_str()), Some(tier.abliterated_file));
    let only_original = d.path().join("only-original");
    std::fs::create_dir_all(&only_original).unwrap();
    for rel in MODEL_COMPONENTS {
        let p = only_original.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"companion").unwrap();
    }
    std::fs::write(only_original.join(FIT_MODEL_FILE), b"original").unwrap();
    app.ui.lock().unwrap()["live_model_dir"] = json!(only_original.display().to_string());
    let loc_missing = locate_model(&app, &lib, None).unwrap();
    assert_eq!(loc_missing.variant, ModelVariant::Abliterated);
    assert!(loc_missing.file.is_none());
    assert_eq!(model_layout_problems_for(&loc_missing), vec![ABLITERATED_FIT_MODEL_FILE.to_string()]);
    // After downloading Abliterated to the library, an old configured folder holding only Original
    // must not hide it: the selected variant resolves from the library.
    let lib_abl = lib.join("models").join("SC117").join("MiniCPM-o-5_5-abliterated-FIT-GGUF").join("main");
    std::fs::create_dir_all(&lib_abl).unwrap();
    std::fs::write(lib_abl.join(ABLITERATED_FIT_MODEL_FILE), b"downloaded-abliterated").unwrap();
    for rel in MODEL_COMPONENTS {
        let p = lib_abl.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"companion").unwrap();
    }
    let loc_library = locate_model(&app, &lib, None).unwrap();
    assert_eq!(loc_library.source, "library");
    assert_eq!(loc_library.variant, ModelVariant::Abliterated);
    assert_eq!(loc_library.file.as_deref(), Some(lib_abl.join(ABLITERATED_FIT_MODEL_FILE).as_path()));
    assert!(model_layout_problems_for(&loc_library).is_empty());
    // An explicit file path is still authoritative even though it names the other variant.
    app.ui.lock().unwrap()["live_model_dir"] = json!(only_original.join(FIT_MODEL_FILE).display().to_string());
    let explicit = locate_model(&app, &lib, None).unwrap();
    assert!(explicit.explicit_file);
    assert_eq!(explicit.file.as_deref(), Some(only_original.join(FIT_MODEL_FILE).as_path()));
}

#[tokio::test]
async fn status_reports_the_selected_variant_tiers_and_keeps_the_other_model() {
    let d = tempfile::tempdir().unwrap();
    let app = Arc::new(App::for_test(&d.path().join("profile")));
    app.settings.lock().unwrap().active_library = Some(d.path().join("library"));
    *app.hw.lock().unwrap() = Some(Arc::new(super::hw(vec![])));
    let st = status(&app).await;
    assert_eq!(st["model_variant"], "original");
    assert_eq!(st["model"]["variant"], "original");
    assert_eq!(st["model_tiers"][0]["file"], FIT_MODEL_FILE);
    assert_eq!(st["model_variants"].as_array().unwrap().len(), 2);
    remember_selected_model_variant(&app, ModelVariant::Abliterated);
    let st_a = status(&app).await;
    assert_eq!(st_a["model_variant"], "abliterated");
    assert_eq!(st_a["model"]["variant"], "abliterated");
    assert_eq!(st_a["model_tiers"][0]["file"], ABLITERATED_FIT_MODEL_FILE);
    assert_eq!(st_a["model_tiers"][0]["bytes"], 18_391_250_208u64);
    assert_eq!(st_a["model"]["missing"], json!([ABLITERATED_FIT_MODEL_FILE]));
    assert_eq!(st_a["setup"]["model"]["variant"], "abliterated");
}

#[tokio::test]
async fn selected_variant_never_starts_with_the_other_models_main_file() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    let engine_dir = root.join("engine-bin");
    std::fs::create_dir_all(&engine_dir).unwrap();
    let server = if cfg!(windows) { "llama-omni-server.exe" } else { "llama-omni-server" };
    std::fs::write(engine_dir.join(server), b"fake server").unwrap();
    let original_dir = write_model_dir(root);
    let app = fake_app(&root.join("profile-abl-missing"), &engine_dir, &original_dir);
    let handle = real_handle(&app).await;
    remember_selected_model_variant(&app, ModelVariant::Abliterated);
    let err = start(&app, &handle, "audio", &json!({})).await.expect_err("abliterated without its main must not start on the original file");
    assert!(err.contains("live_model_missing") || err.contains("live_model_incomplete"), "{err}");
    assert!(app.live.engine.lock().await.is_none(), "no engine is launched");
    let st = status(&app).await;
    assert_eq!(st["model_variant"], "abliterated");
    assert_eq!(st["model"]["installed"], false);
    assert_eq!(st["model"]["file"], Value::Null);

    // The other direction: only an abliterated model is configured and the original choice is selected.
    let abl_dir = root.join("only-abliterated");
    std::fs::create_dir_all(&abl_dir).unwrap();
    std::fs::write(abl_dir.join(ABLITERATED_FIT_MODEL_FILE), b"fake abliterated").unwrap();
    for rel in MODEL_COMPONENTS {
        let p = abl_dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"fake").unwrap();
    }
    let app2 = fake_app(&root.join("profile-orig-missing"), &engine_dir, &abl_dir);
    let handle2 = real_handle(&app2).await;
    remember_selected_model_variant(&app2, ModelVariant::Original);
    let err2 = start(&app2, &handle2, "audio", &json!({})).await.expect_err("original without its main must not start on the abliterated file");
    assert!(err2.contains("live_model_missing") || err2.contains("live_model_incomplete"), "{err2}");
    assert!(app2.live.engine.lock().await.is_none(), "no engine is launched");
    let st2 = status(&app2).await;
    assert_eq!(st2["model_variant"], "original");
    assert_eq!(st2["model"]["installed"], false);
    assert_eq!(st2["model"]["file"], Value::Null);
}

#[tokio::test]
#[ignore = "network: reads the live Hugging Face listing for the abliterated release"]
async fn live_hf_abliterated_plan_pins_sha_and_shares_original_companions() {
    let d = tempfile::tempdir().unwrap();
    let app = Arc::new(App::for_test(d.path()));
    *app.hw.lock().unwrap() = Some(Arc::new(super::hw(vec![])));
    let tier = fit_tier("Q5_K_M").unwrap();
    let plan = super::super::model::plan_fit_model_for_variant(&app, Some("Q5_K_M"), false, ModelVariant::Abliterated)
        .await
        .expect("Q5_K_M is published on Hugging Face");
    assert_eq!(plan.variant, ModelVariant::Abliterated);
    assert_eq!(plan.repo, ABLITERATED_FIT_MODEL_REPO);
    assert_eq!(plan.revision, ABLITERATED_FIT_MODEL_REVISION);
    assert_eq!(plan.main_file, tier.abliterated_file);
    assert_eq!(plan.files[0], (tier.abliterated_file.to_string(), tier.abliterated_bytes, Some(tier.abliterated_sha256.to_string())));
    assert_eq!(plan.companion_source.as_ref().map(|(r, v)| (r.as_str(), v.as_str())), Some((FIT_MODEL_REPO, FIT_MODEL_REVISION)));
    assert!(plan.files.len() > 1 && plan.files.iter().skip(1).all(|(p, _, s)| s.as_deref().is_some_and(|x| x.len() == 64) && p != tier.abliterated_file));
    assert_eq!(plan.total_bytes, plan.files.iter().map(|(_, n, _)| *n).sum::<u64>());
}
