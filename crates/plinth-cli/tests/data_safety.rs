//! Cross-process user-data safety: a CLI import/removal must not race a library move that holds the
//! cross-process exclusive library gate. All fixtures are isolated temporary folders and lock/profile dirs,
//! on both Windows and Unix, never the real user library or profile.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn scratch(name: &str) -> PathBuf {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("data-safety-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn run_plinth(locks: &Path, profile: &Path, library: &Path, args: &[&str]) -> (bool, String, String) {
    let o = Command::new(env!("CARGO_BIN_EXE_plinth"))
        .args(args)
        .arg("--library")
        .arg(library)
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
