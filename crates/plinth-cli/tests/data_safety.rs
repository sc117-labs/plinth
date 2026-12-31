//! Cross-process user-data safety: a CLI import/removal must not race a library move that holds the
//! cross-process exclusive library gate. All fixtures are isolated temporary folders and lock/profile dirs,
//! on both Windows and Unix, never the real user library or profile.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;

/// The process-wide lock directory hook is shared by every test in this binary.
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|p| p.into_inner())
}

fn scratch(name: &str) -> PathBuf {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("data-safety-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn run_plinth(locks: &Path, profile: &Path, library: &Path, args: &[&str]) -> (bool, String, String) {
    let o = run_bare(locks, profile, args, Some(library));
    o
}

fn run_bare(locks: &Path, profile: &Path, args: &[&str], library: Option<&Path>) -> (bool, String, String) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_plinth"));
    cmd.args(args);
    if let Some(library) = library {
        cmd.arg("--library").arg(library);
    }
    let o = cmd
        .arg("--json")
        .env("PLINTH_DATA_DIR", profile)
        .env("PLINTH_LOCK_DIR", locks)
        .env_remove("PLINTH_MAX_NEW_BYTES")
        .env_remove("PLINTH_JSON")
        .env_remove("PLINTH_LIBRARY")
        .stdin(Stdio::null())
        .output()
        .expect("start plinth");
    (
        o.status.success(),
        String::from_utf8_lossy(&o.stdout).into_owned(),
        String::from_utf8_lossy(&o.stderr).into_owned(),
    )
}

#[test]
fn a_library_move_gate_blocks_cli_import_and_removal_across_processes() {
    let _serial = serial();
    let root = scratch("gates");
    let lib = root.join("lib");
    let profile = root.join("profile");
    let locks = root.join("locks");
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::create_dir_all(&profile).unwrap();
    std::fs::create_dir_all(&locks).unwrap();
    plinth_runtime::filelock::test_hooks::use_lock_dir(locks.clone());
    let src = root.join("source").join("Model");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("model-Q4_K_M.gguf"), b"weights fixture bytes").unwrap();
    let model_id = "local/Model@imported";

    // Simulate the desktop app in the middle of moving the library: it holds the exclusive move gate.
    let move_target = root.join("moved-library");
    let gate = plinth_runtime::library::gate::LibraryGate::exclusive_move(&lib, &move_target).unwrap();
    let (ok, out, err) = run_plinth(&locks, &profile, &lib, &["library", "import", src.to_str().unwrap()]);
    assert!(!ok, "import must be refused while a library move runs: out={out} err={err}");
    assert!(err.contains("moving the model library"), "the refusal names the move: {err}");
    assert!(!lib.join("models/local/Model/imported").exists(), "nothing was imported while the gate was held");
    assert_eq!(std::fs::read(src.join("model-Q4_K_M.gguf")).unwrap(), b"weights fixture bytes");
    drop(gate);

    let (ok, out, err) = run_plinth(&locks, &profile, &lib, &["library", "import", src.to_str().unwrap()]);
    assert!(ok, "import succeeds after the move gate is released: out={out} err={err}");
    let model_dir = lib.join("models/local/Model/imported");
    assert!(model_dir.join("model-Q4_K_M.gguf").is_file());

    let gate = plinth_runtime::library::gate::LibraryGate::exclusive_move(&lib, &move_target).unwrap();
    let (ok, out, err) = run_plinth(&locks, &profile, &lib, &["library", "remove", model_id, "--yes"]);
    assert!(!ok, "removal must be refused while a library move runs: out={out} err={err}");
    assert!(err.contains("moving the model library"), "the refusal names the move: {err}");
    assert!(model_dir.join("plinth.manifest.json").is_file(), "the model record is intact after the refused removal");
    assert!(model_dir.join("model-Q4_K_M.gguf").is_file());
    drop(gate);

    let (ok, out, err) = run_plinth(&locks, &profile, &lib, &["library", "remove", model_id, "--yes"]);
    assert!(ok, "removal succeeds after the move gate is released: out={out} err={err}");
    assert!(!model_dir.exists(), "the record and links are gone");
    assert_eq!(std::fs::read(src.join("model-Q4_K_M.gguf")).unwrap(), b"weights fixture bytes", "the source is untouched");
}

#[test]
fn the_store_gate_blocks_low_level_cas_import_gc_and_manifest_register_across_processes() {
    let _serial = serial();
    let root = scratch("cas-gates");
    let profile = root.join("profile");
    let locks = root.join("locks");
    std::fs::create_dir_all(&profile).unwrap();
    std::fs::create_dir_all(&locks).unwrap();
    plinth_runtime::filelock::test_hooks::use_lock_dir(locks.clone());

    let src = root.join("model.bin");
    std::fs::write(&src, b"model bytes behind the store gate").unwrap();
    let import_root = root.join("cas-import");
    let gc_root = root.join("cas-gc");
    let manifest_root = root.join("cas-manifest");
    let leftover = gc_root.join("tmp").join("leftover");
    std::fs::create_dir_all(leftover.parent().unwrap()).unwrap();
    std::fs::write(&leftover, b"unowned leftover").unwrap();
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/validation/artifacts/qwen4-35b-a3b__abliterated__strata-compact.manifest.json");

    // Each command's --root is the CAS root the cross-process store gate is keyed on.
    let gate = plinth_runtime::library::gate::LibraryGate::store(&import_root).unwrap();
    let (ok, out, err) = run_bare(&locks, &profile, &["cas", "--root", import_root.to_str().unwrap(), "import", src.to_str().unwrap()], None);
    assert!(!ok, "cas import must be refused while the store gate is held: out={out} err={err}");
    assert!(err.contains("another Plinth process"), "the refusal names the concurrent writer: {err}");
    assert!(!import_root.join("index.json").exists() && !import_root.join("sha256").exists(), "nothing was imported under the held gate");
    assert_eq!(std::fs::read(&src).unwrap(), b"model bytes behind the store gate");
    drop(gate);
    let (ok, out, err) = run_bare(&locks, &profile, &["cas", "--root", import_root.to_str().unwrap(), "import", src.to_str().unwrap()], None);
    assert!(ok, "import succeeds after the gate is released: out={out} err={err}");
    assert!(import_root.join("index.json").is_file());

    let gate = plinth_runtime::library::gate::LibraryGate::store(&gc_root).unwrap();
    let (ok, out, err) = run_bare(&locks, &profile, &["cas", "--root", gc_root.to_str().unwrap(), "gc", "--delete"], None);
    assert!(!ok, "cas gc must be refused while the gate for its root is held: out={out} err={err}");
    assert!(err.contains("another Plinth process"), "the refusal names the concurrent writer: {err}");
    assert_eq!(std::fs::read(&leftover).unwrap(), b"unowned leftover", "gc did not delete under the held gate");
    assert!(!gc_root.join("sha256").exists(), "gc did not create the store skeleton under the held gate");
    drop(gate);
    let (ok, out, err) = run_bare(&locks, &profile, &["cas", "--root", gc_root.to_str().unwrap(), "gc", "--delete"], None);
    assert!(ok, "gc succeeds after the gate is released: out={out} err={err}");
    assert!(!leftover.exists(), "the leftover is removed once the gate is free");

    let gate = plinth_runtime::library::gate::LibraryGate::store(&manifest_root).unwrap();
    let (ok, out, err) = run_bare(&locks, &profile, &["manifest", "register", manifest.to_str().unwrap(), "--root", manifest_root.to_str().unwrap()], None);
    assert!(!ok, "manifest register must be refused while the gate is held: out={out} err={err}");
    assert!(err.contains("another Plinth process"), "the refusal names the concurrent writer: {err}");
    assert!(!err.contains("blob_missing"), "the gate is checked before registering anything: {err}");
    assert!(!manifest_root.join("index.json").exists());
    drop(gate);
    let (ok, _out, err) = run_bare(&locks, &profile, &["manifest", "register", manifest.to_str().unwrap(), "--root", manifest_root.to_str().unwrap()], None);
    assert!(!ok && err.contains("blob_missing"), "after release the command reaches its normal missing-blob refusal: {err}");
}
