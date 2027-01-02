//! Issue #863: bounded input and output limits for PolyStrata's automatic tokenizer preparation.
//!
//! These are isolated fixtures (a tiny GGUF, a stand-in `strata_tokenizer.py`, a temporary library) and need no
//! downloaded model, engine package or real library. The input tests run everywhere; the converter-output tests use
//! a real Python found through `PLINTH_TEST_PYTHON` (preferred) or the usual names and say so when none is present.

use std::path::{Path, PathBuf};

use plinth_engines::adapter::{EngineAdapter, NoProgress};
use plinth_engines::engine_build;
use plinth_engines::gguf::GgufFacts;
use plinth_engines::polystrata::PolyStrataAdapter;
use plinth_engines::*;
use plinth_hub::gguf::builder::{GgufBuilder, V};

fn test_python() -> Option<PathBuf> {
    let candidates = std::env::var("PLINTH_TEST_PYTHON").ok().into_iter().chain(["python3".to_string(), "python".to_string(), "py".to_string()]);
    plinth_runtime::dialogs::no_system_error_dialogs();
    candidates
        .into_iter()
        .find(|c| std::process::Command::new(c).arg("--version").output().is_ok_and(|o| o.status.success()))
        .map(PathBuf::from)
}

fn snapshot_files(root: &Path) -> Vec<(String, Vec<u8>)> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        let mut es: Vec<_> = rd.flatten().collect();
        es.sort_by_key(|e| e.file_name());
        for e in es {
            let p = e.path();
            if p.is_dir() {
                walk(base, &p, out);
            } else if p.is_file() {
                out.push((p.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/"), std::fs::read(&p).unwrap()));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out
}

struct Fixture {
    _dir: tempfile::TempDir,
    lib: Library,
    adapter: PolyStrataAdapter,
    build: InstalledBuild,
}

fn fixture(python: &Path, tokenizer_script: &str) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let lib = Library::new(dir.path().join("lib"));
    let build_dir = lib.build_dir(EngineId::Polystrata, "0.1.66-cuda13");
    let control = dir.path().join("control");
    std::fs::create_dir_all(control.join("serve")).unwrap();
    std::fs::create_dir_all(control.join("tools")).unwrap();
    std::fs::write(control.join("serve").join("server.py"), "# serves strata-poly\n").unwrap();
    std::fs::write(control.join("tools").join("strata_tokenizer.py"), tokenizer_script).unwrap();
    std::fs::create_dir_all(&build_dir).unwrap();
    std::fs::write(build_dir.join("strata-poly.exe"), b"exe").unwrap();
    std::fs::write(
        build_dir.join("engine.json"),
        serde_json::json!({
            "engine": "polystrata", "version": "0.1.66", "backend": "cuda13", "commit": null, "mode": "downloaded",
            "server_exe": "strata-poly.exe", "bin_dir": "", "imported_from": null, "created_at": "2026-01-01T00:00:00.000Z",
            "components": { "python": python.to_string_lossy(), "control_dir": control.to_string_lossy() }
        })
        .to_string(),
    )
    .unwrap();
    let build = engine_build::installed_from(&build_dir).expect("fixture build is complete");
    let adapter = PolyStrataAdapter::new(lib.clone());
    Fixture { _dir: dir, lib, adapter, build }
}

fn gguf_file(dir: &Path, name: &str, bytes: &[u8]) -> ModelFiles {
    let path = dir.join(name);
    std::fs::write(&path, bytes).unwrap();
    ModelFiles {
        name: name.into(),
        shards: vec![path],
        total_bytes: bytes.len() as u64,
        facts: GgufFacts { architecture: Some("qwen4exp".into()), block_count: Some(40), ..Default::default() },
        companions: vec![],
    }
}

fn valid_gguf() -> Vec<u8> {
    GgufBuilder::new()
        .kv("general.architecture", V::Str("qwen4exp".into()))
        .kv("qwen4exp.block_count", V::U32(40))
        .kv("tokenizer.ggml.tokens", V::ArrStr(vec!["a".into(), "bb".into(), "ccc".into()]))
        .kv("tokenizer.ggml.merges", V::ArrStr(vec!["a b".into()]))
        .kv("tokenizer.chat_template", V::Str("<|im_start|>".into()))
        .build(0)
}

fn raw_gguf_one_kv(key: &str, value_type: u32, body: &[u8]) -> Vec<u8> {
    let mut b = b"GGUF".to_vec();
    b.extend(3u32.to_le_bytes());
    b.extend(0u64.to_le_bytes());
    b.extend(1u64.to_le_bytes());
    b.extend((key.len() as u64).to_le_bytes());
    b.extend(key.as_bytes());
    b.extend(value_type.to_le_bytes());
    b.extend(body);
    b
}

fn opts(build: &InstalledBuild) -> LaunchOptions {
    LaunchOptions { build: Some(build.build.clone()), ..Default::default() }
}

fn plan_for(f: &Fixture, model: &ModelFiles) -> PrepPlan {
    f.adapter.plan(model, &opts(&f.build)).expect("fixture plan")
}

/// Normal input passes: the bounded scan accepts a realistic small tokenizer/config header, the converter runs and the
/// resulting tokenizer is stamped and usable. (Regression: the old code also passed this.)
#[test]
fn normal_tokenizer_input_passes_and_produces_a_usable_tokenizer() {
    let Some(python) = test_python() else {
        eprintln!("no Python here: normal_tokenizer_input_passes_and_produces_a_usable_tokenizer is skipped");
        return;
    };
    let script = r#"
import os, sys
out = sys.argv[sys.argv.index("--out") + 1]
d = os.path.join(out, "tokenizer")
os.makedirs(d, exist_ok=True)
with open(os.path.join(d, "tokenizer.json"), "w", encoding="ascii") as f:
    f.write('{"version":"1.0","model":{"type":"BPE"},"added_tokens":[]}')
"#;
    let f = fixture(&python, script);
    let model = gguf_file(f._dir.path(), "normal.gguf", &valid_gguf());
    let model_before = std::fs::read(&model.shards[0]).unwrap();
    let plan = f.adapter.resolve_inputs(plan_for(&f, &model), &NoProgress).unwrap();
    let prepared = f.adapter.prepare(&plan, &NoProgress).unwrap();
    let tokenizer = prepared.artifacts.get("tokenizer").expect("tokenizer artifact");
    assert!(tokenizer.join("tokenizer.json").is_file(), "{}", tokenizer.display());
    assert_eq!(std::fs::read(&model.shards[0]).unwrap(), model_before, "the model file is only read, never changed");
    let (_, status) = f.adapter.tokenizer_status_for(&f.build, &model).unwrap();
    assert!(status.usable(), "the completed tokenizer is stamped and usable: {status:?}");
    let derived_dir = f.lib.root().join("derived").join("polystrata");
    assert!(!std::fs::read_dir(&derived_dir).unwrap().flatten().any(|e| e.file_name().to_string_lossy().contains(".partial")), "no unfinished work folder remains");
}

/// Oversized tokenizer/config headers are refused before any converter process starts: no output, no partial folder and
/// the library tree is unchanged. (Fails on main 6489b62b, whose tokenizer_job only built the job and started the converter.)
#[test]
fn oversized_tokenizer_input_is_refused_with_no_writes_and_old_state_intact() {
    let f = fixture(&std::env::current_exe().unwrap(), "# never run");
    let lib_before = snapshot_files(&f.lib.root());

    // A vocabulary count above the 1,000,000 entry limit: the declared header alone is refused.
    let mut body = Vec::new();
    body.extend(8u32.to_le_bytes()); // string element type
    body.extend(1_000_001u64.to_le_bytes());
    let tokens = raw_gguf_one_kv("tokenizer.ggml.tokens", 9, &body);
    let model = gguf_file(f._dir.path(), "huge-tokens.gguf", &tokens);
    let err = f.adapter.plan(&model, &opts(&f.build)).expect_err("an oversized tokenizer vocabulary is refused").to_string();
    assert!(err.contains("tokenizer.ggml.tokens") && err.contains("entry limit") && err.contains("Nothing was converted"), "{err}");
    let job_err = f.adapter.tokenizer_job(&f.build, &model).expect_err("the job itself also refuses it").to_string();
    assert!(job_err.contains("tokenizer.ggml.tokens") && job_err.contains("entry limit"), "{job_err}");
    assert_eq!(snapshot_files(&f.lib.root()), lib_before, "a refused input writes nothing");

    // One tokenizer config/template string above the 16 MiB per-value limit.
    let mut body = Vec::new();
    body.extend(((16u64 << 20) + 1).to_le_bytes());
    let chat = raw_gguf_one_kv("tokenizer.chat_template", 8, &body);
    let model = gguf_file(f._dir.path(), "huge-template.gguf", &chat);
    let err = f.adapter.plan(&model, &opts(&f.build)).expect_err("an oversized tokenizer config string is refused").to_string();
    assert!(err.contains("tokenizer.chat_template") && err.contains("MiB limit") && err.contains("Nothing was converted"), "{err}");
    assert_eq!(snapshot_files(&f.lib.root()), lib_before, "a refused config writes nothing");
}

/// The converter output is held to the 128 MiB hard ceiling: a run that crosses it is stopped, its unfinished folder is
/// removed and an unrelated existing tokenizer folder is left byte-for-byte intact. (Fails on main 6489b62b, which had
/// no output ceiling and published the oversized tokenizer.)
#[test]
fn oversized_tokenizer_output_is_stopped_and_leaves_no_partial_or_changed_old_state() {
    let Some(python) = test_python() else {
        eprintln!("no Python here: oversized_tokenizer_output_is_stopped_and_leaves_no_partial_or_changed_old_state is skipped");
        return;
    };
    let script = r#"
import os, sys
out = sys.argv[sys.argv.index("--out") + 1]
d = os.path.join(out, "tokenizer")
os.makedirs(d, exist_ok=True)
with open(os.path.join(d, "tokenizer.json"), "wb") as f:
    f.truncate(129 * 1024 * 1024)
"#;
    let f = fixture(&python, script);
    // A pre-existing unrelated tokenizer artifact: the hard-limit cleanup must never delete or overwrite it.
    let old = f.lib.root().join("derived").join("polystrata").join("tokenizer-0123456789abcdef");
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join("keep.txt"), b"existing tokenizer state").unwrap();
    let old_before = snapshot_files(&old);
    let model = gguf_file(f._dir.path(), "big-output.gguf", &valid_gguf());
    let plan = f.adapter.resolve_inputs(plan_for(&f, &model), &NoProgress).unwrap();
    assert!(plan.write_cap.is_none(), "automatic prepare has no user-approved cap");
    let lib_before = snapshot_files(&f.lib.root());
    let err = f.adapter.prepare(&plan, &NoProgress).expect_err("129 MiB crosses the 128 MiB hard ceiling").to_string();
    assert!(err.contains("128 MiB hard limit") && err.contains("unfinished folder was removed") && err.contains("left unchanged"), "{err}");
    assert_eq!(snapshot_files(&f.lib.root()), lib_before, "the refused output leaves no partial/output files and no library change");
    assert_eq!(snapshot_files(&old), old_before, "pre-existing tokenizer state is intact");
    let derived_dir = f.lib.root().join("derived").join("polystrata");
    assert!(!derived_dir.exists() || std::fs::read_dir(&derived_dir).unwrap().flatten().all(|e| e.path() == old), "no new tokenizer or .partial folder remains");
}

/// A smaller approved cap (below the 128 MiB hard ceiling) keeps the resumable retry metadata (`steps/tokenizer.reached`)
/// instead of discarding the partial folder, so a new larger approval can continue. (Regression: main 6489b62b also kept
/// approved-cap partial state.)
#[test]
fn an_approved_cap_below_the_hard_ceiling_keeps_retry_metadata_for_a_larger_approval() {
    let Some(python) = test_python() else {
        eprintln!("no Python here: an_approved_cap_below_the_hard_ceiling_keeps_retry_metadata_for_a_larger_approval is skipped");
        return;
    };
    let script = r#"
import os, sys
out = sys.argv[sys.argv.index("--out") + 1]
d = os.path.join(out, "tokenizer")
os.makedirs(d, exist_ok=True)
with open(os.path.join(d, "tokenizer.json"), "wb") as f:
    f.write(b"x" * (2 * 1024 * 1024))
"#;
    let f = fixture(&python, script);
    let model = gguf_file(f._dir.path(), "approved-cap.gguf", &valid_gguf());
    let mut plan = f.adapter.resolve_inputs(plan_for(&f, &model), &NoProgress).unwrap();
    plan.write_cap = Some(1_000_000);
    let err = f.adapter.prepare(&plan, &NoProgress).expect_err("2 MiB crosses the 1 MB approved cap").to_string();
    assert!(err.contains("approved") && !err.contains("hard limit"), "{err}");
    let job = f.adapter.tokenizer_job(&f.build, &model).unwrap();
    let partial = job.partial_dir(&f.lib).unwrap();
    assert!(partial.join("steps").join("tokenizer.reached").is_file(), "the reached note for a larger approval is kept");
    assert!(!partial.join("tokenizer").exists(), "the stopped step's output is removed");
    let (_, status) = f.adapter.tokenizer_status_for(&f.build, &model).unwrap();
    assert!(!status.usable(), "no tokenizer is stamped from the stopped run");
}

/// Unknown tokenizer rules are still rejected by the pinned converter itself, with no GGUF tokenizer-tag changes and no
/// partial/output left behind. (Regression: main 6489b62b also passed this boundary.)
#[test]
fn unknown_tokenizer_rule_is_still_rejected_without_touching_the_gguf_or_leaving_residue() {
    let Some(python) = test_python() else {
        eprintln!("no Python here: unknown_tokenizer_rule_is_still_rejected_without_touching_the_gguf_or_leaving_residue is skipped");
        return;
    };
    let script = r#"
import sys
sys.stderr.write("UnknownPreTokenizer: tokenizer rule 'llama4' is not supported by this converter\n")
sys.exit(2)
"#;
    let f = fixture(&python, script);
    let bytes = GgufBuilder::new()
        .kv("general.architecture", V::Str("qwen4exp".into()))
        .kv("qwen4exp.block_count", V::U32(40))
        .kv("tokenizer.ggml.pre", V::Str("llama4".into()))
        .kv("tokenizer.ggml.tokens", V::ArrStr(vec!["a".into(), "bb".into()]))
        .kv("tokenizer.ggml.merges", V::ArrStr(vec!["a b".into()]))
        .build(0);
    let model = gguf_file(f._dir.path(), "unknown-rule.gguf", &bytes);
    let before = std::fs::read(&model.shards[0]).unwrap();
    let plan = f.adapter.resolve_inputs(plan_for(&f, &model), &NoProgress).unwrap();
    let err = f.adapter.prepare(&plan, &NoProgress).expect_err("the converter's unknown-rule refusal propagates").to_string();
    assert!(err.contains("UnknownPreTokenizer") && err.contains("llama4"), "{err}");
    assert_eq!(std::fs::read(&model.shards[0]).unwrap(), before, "the GGUF file and its tokenizer tag are untouched");
    let derived_dir = f.lib.root().join("derived").join("polystrata");
    assert!(!derived_dir.exists() || std::fs::read_dir(&derived_dir).unwrap().flatten().next().is_none(), "no tokenizer result or .partial folder remains");
}
