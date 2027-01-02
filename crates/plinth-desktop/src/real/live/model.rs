//! Downloading MiniCPM-o 5.5 through Plinth's existing HF / ModelScope downloader into the
//! library layout `models/openbmb/MiniCPM-o-5_5-gguf/<revision>/...` with every component folder
//! kept as published (`audio/`, `vision/`, `tts/`, `token2wav-gguf/`).

use super::super::state::{now_ms, App, TaskCtl};
use super::engine::{
    FitTier, ModelVariant, ABLITERATED_FIT_MODEL_REPO, ABLITERATED_FIT_MODEL_REVISION, FIT_MODEL_FILE,
    FIT_MODEL_REPO, FIT_MODEL_REVISION, LIVE_MODEL_FILES, MODEL_COMPONENTS, MODEL_FILE, MODEL_REPO,
};
use plinth_runtime::progress::FnSink;
use plinth_runtime::{
    DownloadPlacement, DownloadRequest, Downloader, DownloaderConfig, Library, TaskProgress, TaskState,
};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{atomic::Ordering, Arc, Mutex},
    time::Duration,
};
use tauri::{AppHandle, Emitter};

#[derive(Clone, Debug)]
pub struct LiveModelPlan {
    pub repo: String,
    pub revision: String,
    pub source: String,
    pub files: Vec<(String, u64, Option<String>)>,
    pub total_bytes: u64,
    /// The model file whose presence (with the component files) means the folder is complete.
    pub main_file: String,
    /// When set, progress is also kept in `app.live.downloads` under this key, so a reloaded page finds the run again.
    pub record_key: Option<String>,
    /// Set when the companion files come from a sub-folder of the repository (`Q8_0/`): after the download they are put beside the model
    /// without that prefix, where the engine looks for them.
    pub stage_prefix: Option<String>,
    /// The model choice this plan installs.
    pub variant: ModelVariant,
    /// When set, every file except the main model file is fetched from this other repository/revision
    /// (the abliterated release shares the byte-identical companion set of the original FIT repository).
    pub companion_source: Option<(String, String)>,
}

fn emit(h: &AppHandle, task: &str, state: &str, pct: f64, extra: Value) {
    let mut p = json!({
        "task_id": task, "kind": "live_model", "step": "download", "state": state,
        "pct": pct, "ts_ms": now_ms(),
    });
    if let (Some(o), Some(e)) = (p.as_object_mut(), extra.as_object()) {
        for (k, v) in e {
            o.insert(k.clone(), v.clone());
        }
    }
    let _ = h.emit("task://progress", p);
}

/// Reads the repository listing once for the confirmation card and returns the exact files to fetch.
pub async fn plan_live_model(app: &Arc<App>) -> Result<LiveModelPlan, String> {
    plan_repo_at(app, MODEL_REPO, "main", LIVE_MODEL_FILES, MODEL_FILE).await
}

/// The one-click download: the FIT model file and every component file from the FIT repository, pinned to
/// [`super::engine::FIT_MODEL_REVISION`]. The source (Hugging Face or its mirror / ModelScope) is chosen by the same
/// probe as every other download, so it works where Hugging Face is not reachable; the pinned commit and every file's
/// SHA-256 are checked on every source.
/// The error prefix of a tier that is not published on Hugging Face yet; the commands turn it into
/// the short `live_model_tier_unavailable` message before anything is written to disk.
pub const TIER_UNAVAILABLE_PREFIX: &str = "live_tier_unavailable:";

pub fn tier_unavailable(err: &str) -> Option<&str> {
    err.strip_prefix(TIER_UNAVAILABLE_PREFIX)
}

pub async fn plan_fit_model(app: &Arc<App>, tier: Option<&str>) -> Result<LiveModelPlan, String> {
    let variant = super::engine::selected_model_variant(app);
    plan_fit_model_for_variant(app, tier, false, variant).await
}

/// The same plan, with a preference for the F16 companion set when the target folder already holds
/// F16 companions (so only the missing ones are fetched instead of switching the whole set to Q8_0).
pub async fn plan_fit_model_with_preference(app: &Arc<App>, tier: Option<&str>, prefer_f16: bool) -> Result<LiveModelPlan, String> {
    let variant = super::engine::selected_model_variant(app);
    plan_fit_model_for_variant(app, tier, prefer_f16, variant).await
}

fn chosen_tier(hw: &plinth_runtime::hardware::HardwareProfile, tier: Option<&str>) -> Result<&'static FitTier, String> {
    // the tier chosen from the card's VRAM unless one of the published tiers is named ("auto" uses the VRAM choice)
    match tier.map(str::trim).filter(|t| !t.is_empty() && !t.eq_ignore_ascii_case("auto")) {
        None => Ok(super::engine::recommended_tier(hw)),
        Some(id) => super::engine::fit_tier(id).ok_or_else(|| format!("unknown model tier {id}")),
    }
}

/// The one-click plan for one model variant. The original uses the pinned FIT repository as before.
/// The abliterated release lists its published tiers on `main`; its model file is pinned by exact
/// size and SHA-256, and its companions are the byte-identical files of the original FIT repository
/// at its pinned commit, so they are shared with (and reused from) the original download.
pub async fn plan_fit_model_for_variant(app: &Arc<App>, tier: Option<&str>, prefer_f16: bool, variant: ModelVariant) -> Result<LiveModelPlan, String> {
    let hw = app.hardware().await;
    let chosen = chosen_tier(&hw, tier)?;
    match variant {
        ModelVariant::Original => {
            let file = chosen.file;
            let (rep, _) = super::super::hubmap::probe_cached_source(app, FIT_MODEL_REPO, FIT_MODEL_REVISION, None).await?;
            let listed: Vec<String> = rep.repo_files.iter().map(|f| f.path.clone()).collect();
            if !listed.iter().any(|p| p == file) {
                return Err(format!("{file} is not published in {FIT_MODEL_REPO} at {FIT_MODEL_REVISION} yet"));
            }
            let mut wanted: Vec<&str> = vec![file];
            let q8_list: &[&str] = if prefer_f16 { &[] } else { super::engine::COMPANIONS_Q8 };
            let companions = companion_set(&listed, q8_list, MODEL_COMPONENTS);
            let q8 = companions.first().is_some_and(|f| f.starts_with(super::engine::Q8_PREFIX));
            wanted.extend(companions);
            let mut plan = plan_repo_at(app, FIT_MODEL_REPO, FIT_MODEL_REVISION, &wanted, file).await?;
            plan.record_key = Some("live-model-fit".to_string());
            plan.stage_prefix = q8.then(|| super::engine::Q8_PREFIX.to_string());
            plan.variant = variant;
            Ok(plan)
        }
        ModelVariant::Abliterated => {
            let file = chosen.abliterated_file;
            let expected_bytes = chosen.abliterated_bytes;
            let expected_sha = chosen.abliterated_sha256;
            let (abl_rep, _) = super::super::hubmap::probe_cached_source(app, ABLITERATED_FIT_MODEL_REPO, ABLITERATED_FIT_MODEL_REVISION, None).await?;
            let Some(entry) = abl_rep.repo_files.iter().find(|f| f.path == file) else {
                return Err(format!("{TIER_UNAVAILABLE_PREFIX}{}", chosen.id));
            };
            if entry.size != expected_bytes {
                return Err(format!(
                    "{ABLITERATED_FIT_MODEL_REPO} lists {file} as {} bytes, pinned {expected_bytes}; refusing an inconsistent download",
                    entry.size
                ));
            }
            if let Some(listed_sha) = entry.sha256.as_deref() {
                if !listed_sha.eq_ignore_ascii_case(expected_sha) {
                    return Err(format!(
                        "{ABLITERATED_FIT_MODEL_REPO} lists a different SHA-256 for {file} than the pinned one; refusing an inconsistent download"
                    ));
                }
            }
            let (fit_rep, _) = super::super::hubmap::probe_cached_source(app, FIT_MODEL_REPO, FIT_MODEL_REVISION, None).await?;
            let listed: Vec<String> = fit_rep.repo_files.iter().map(|f| f.path.clone()).collect();
            let q8_list: &[&str] = if prefer_f16 { &[] } else { super::engine::COMPANIONS_Q8 };
            let companions = companion_set(&listed, q8_list, MODEL_COMPONENTS);
            let q8 = companions.first().is_some_and(|f| f.starts_with(super::engine::Q8_PREFIX));
            let companion_files = entries_from_report(FIT_MODEL_REPO, FIT_MODEL_REVISION, &companions, &fit_rep)?;
            let mut files = vec![(file.to_string(), expected_bytes, Some(expected_sha.to_string()))];
            files.extend(companion_files);
            let total_bytes: u64 = files.iter().map(|f| f.1).sum();
            Ok(LiveModelPlan {
                repo: ABLITERATED_FIT_MODEL_REPO.to_string(),
                revision: ABLITERATED_FIT_MODEL_REVISION.to_string(),
                source: abl_rep.source.as_str().to_string(),
                files,
                total_bytes,
                main_file: file.to_string(),
                record_key: Some("live-model-fit".to_string()),
                stage_prefix: q8.then(|| super::engine::Q8_PREFIX.to_string()),
                variant,
                companion_source: Some((FIT_MODEL_REPO.to_string(), FIT_MODEL_REVISION.to_string())),
            })
        }
    }
}

/// The published FIT tier whose model file of this variant is already lying in `dir` (or `dir-q8` beside it), if any.
/// Used to reuse a partial download of another tier instead of fetching the recommended one over it.
pub fn existing_tier_in_dir_for(dir: &Path, variant: ModelVariant) -> Option<&'static FitTier> {
    let sibling = sibling_q8_dir(dir);
    for d in [dir, sibling.as_path()] {
        for tier in super::engine::FIT_TIERS {
            if d.join(variant.tier_file(tier)).is_file() {
                return Some(tier);
            }
        }
        // The legacy name was the original Q4_K_S file under its old name.
        if variant == ModelVariant::Original && d.join(super::engine::LEGACY_FIT_MODEL_FILE).is_file() {
            return super::engine::fit_tier("Q4_K_S");
        }
    }
    None
}

/// The original variant's existing tier, kept for callers/tests before the abliterated choice existed.
pub fn existing_tier_in_dir(dir: &Path) -> Option<&'static FitTier> {
    existing_tier_in_dir_for(dir, ModelVariant::Original)
}

pub(crate) fn sibling_q8_dir(dir: &Path) -> PathBuf {
    let name = dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    dir.with_file_name(format!("{name}-q8"))
}

/// True when the folder already holds F16 companion files (so the F16 set is completed rather than
/// downloading the whole Q8_0 set into a sibling folder).
pub fn prefer_f16_companions(dir: &Path) -> bool {
    let sibling = sibling_q8_dir(dir);
    for d in [dir, sibling.as_path()] {
        for folder in ["vision", "audio", "tts"] {
            if std::fs::read_dir(d.join(folder)).ok().is_some_and(|rd| {
                rd.flatten().any(|e| e.file_name().to_string_lossy().to_ascii_uppercase().contains("F16"))
            }) {
                return true;
            }
        }
    }
    false
}

/// The files already on this machine that can be reused for `plan`, after checking their size and
/// SHA-256 (a recorded digest from an earlier verified download answers without reading the bytes
/// again). A wrong-sized or corrupt file is never counted as reused.
#[derive(Clone, Debug, Default)]
pub struct ModelReuse {
    pub skip: HashSet<String>,
    pub reused_files: usize,
    pub reused_bytes: u64,
    pub missing_files: usize,
    pub missing_bytes: u64,
}

fn verify_existing_file_uncached(path: &Path, size: u64, sha: &str) -> bool {
    if !std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() == size) {
        return false;
    }
    let before = plinth_runtime::digests::stat(path);
    let Ok((actual, len)) = plinth_core::hash::sha256_file(path) else { return false };
    len == size && before == plinth_runtime::digests::stat(path) && actual.eq_ignore_ascii_case(sha)
}

fn verify_existing_file(root: &Path, path: &Path, size: u64, sha: &str) -> bool {
    if !std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() == size) {
        return false;
    }
    if let Some(recorded) = plinth_runtime::digests::recorded(root, path) {
        return recorded.eq_ignore_ascii_case(sha);
    }
    let before = plinth_runtime::digests::stat(path);
    let Ok((actual, len)) = plinth_core::hash::sha256_file(path) else { return false };
    if len != size || before != plinth_runtime::digests::stat(path) || !actual.eq_ignore_ascii_case(sha) {
        return false;
    }
    if let Some(at) = before {
        let _ = plinth_runtime::digests::record_at(root, path, &actual, plinth_runtime::digests::Origin::Local, at);
    }
    true
}

fn reuse_candidates(dir: &Path, plan: &LiveModelPlan, path: &str) -> Vec<PathBuf> {
    let sibling = sibling_q8_dir(dir);
    let mut out = vec![dir.join(path)];
    if let Some(prefix) = plan.stage_prefix.as_deref() {
        if let Some(rel) = path.strip_prefix(prefix) {
            out.push(dir.join(rel));
            out.push(sibling.join(rel));
            out.push(sibling.join(path));
        }
    } else {
        out.push(sibling.join(path));
    }
    // A legacy Q4_K_S main file still counts when its bytes are the same file.
    if path == plan.main_file && plan.main_file == FIT_MODEL_FILE {
        out.push(dir.join(super::engine::LEGACY_FIT_MODEL_FILE));
    }
    out.sort();
    out.dedup();
    out
}

/// Checks every planned file against the files already on disk in `dir`, its `-q8` sibling and
/// any extra partial folders already chosen on this PC (a configured/dev model folder, for
/// example), and returns which repository paths can be skipped. A verified file found outside the
/// target folder is linked (or copied) into the repository layout under `dir`, so the shared
/// downloader/staging and the final completeness check see it. Runs on a blocking thread: hashes
/// only files without a still-valid recorded digest.
pub fn reuse_existing(root: &Path, dir: &Path, plan: &LiveModelPlan) -> ModelReuse {
    reuse_existing_with_dirs(root, dir, &[], plan)
}

pub fn reuse_existing_with_dirs(root: &Path, dir: &Path, extra_dirs: &[PathBuf], plan: &LiveModelPlan) -> ModelReuse {
    let mut out = ModelReuse::default();
    for (path, size, sha) in &plan.files {
        let sha = sha.as_deref();
        let hit = sha.and_then(|sha| {
            std::iter::once(dir).chain(extra_dirs.iter().map(PathBuf::as_path)).find_map(|base| {
                reuse_candidates(base, plan, path).into_iter().find(|cand| verify_existing_file(root, cand, *size, sha))
            })
        });
        if let Some(found) = hit {
            // A legacy main file, or a file reused from another partial folder, is linked under the
            // repository path the downloader's staging and the completeness check use. A cross-volume
            // or filesystem without hard links is not copied here (that would bypass the disk-space
            // check before any byte is written): such a file is simply fetched into the library.
            let target = dir.join(path);
            if found != target && (path == &plan.main_file || !found.starts_with(dir)) {
                if target.exists() && std::fs::remove_file(&target).is_err() {
                    out.missing_files += 1;
                    out.missing_bytes = out.missing_bytes.saturating_add(*size);
                    continue;
                }
                if let Some(parent) = target.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                if std::fs::hard_link(&found, &target).is_err() {
                    out.missing_files += 1;
                    out.missing_bytes = out.missing_bytes.saturating_add(*size);
                    continue;
                }
            }
            out.skip.insert(path.clone());
            out.reused_files += 1;
            out.reused_bytes = out.reused_bytes.saturating_add(*size);
        } else {
            out.missing_files += 1;
            out.missing_bytes = out.missing_bytes.saturating_add(*size);
        }
    }
    out
}

/// Pinned size and SHA-256 of the shared F16 companion files published at the pinned FIT commit.
/// The pre-click setup estimate uses these to avoid counting a short or wrong local file as reusable
/// without hashing gigabytes; the download plan still verifies every byte against its listing.
pub const F16_COMPANION_PINS: &[(&str, u64, &str)] = &[
    ("audio/MiniCPM-o-5_5-audio-F16.gguf", 630_791_392, "b7e0f0c105a0acfd4da33c858c50e69a2bb57f68f81d8fdf89f26cd386f45cef"),
    ("vision/MiniCPM-o-5_5-vision-F16.gguf", 1_106_898_496, "f7db92342114362372ad502159ff1ed2f457c04d2de0145a48ad57bfed8c7d6b"),
    ("tts/MiniCPM-o-5_5-tts-F16.gguf", 837_197_888, "124ecc2d496e5cd44a694bb47db9fbc2247d73be987e77ce979591f9be03f521"),
    ("tts/MiniCPM-o-5_5-projector-F16.gguf", 4_331_808, "3e60e7ecb957016c24c502f23358af95127116e6010445439ef063176f7353fd"),
    ("token2wav-gguf/encoder.gguf", 151_338_848, "b8184d7a78d5bc40ae88aee946fdec898f4dd07f10fc966258dc951dc5db93b8"),
    ("token2wav-gguf/flow_matching.gguf", 458_250_144, "f8d710a1bd986f2a4e8e826df42580f10b7f700150a653c4f6534d0bb8b00ad7"),
    ("token2wav-gguf/flow_extra.gguf", 13_663_232, "df73ff4e43f7b1f96b8ffcf546c5d0fc49fa177c3d9f6d5c4b9acfe9e61c4905"),
    ("token2wav-gguf/causal_hift.gguf", 83_079_104, "9bbba4ea8d102c6c31d20d889c054c3845eb99c5180959acd8b5f234a8415a73"),
    ("token2wav-gguf/prompt_cache.gguf", 211_612_928, "419aeed1da6d65e37453b93e3f71637176ac3fc04900f59151b8dd0aa6ed3486"),
];

/// Pinned size and SHA-256 of the shared Q8_0 companion set (including its licence and attribution).
pub const Q8_COMPANION_PINS: &[(&str, u64, &str)] = &[
    ("Q8_0/vision/MiniCPM-o-5_5-vision-Q8_0.gguf", 720_327_616, "974f9d5cd7b78d3a590a2d6080e39f715f20a04d8eb4384c7ffbe06d88385e90"),
    ("Q8_0/audio/MiniCPM-o-5_5-audio-Q8_0.gguf", 341_777_632, "241eef69a30dfdcf256eb16b5682c84167df51776ae20ed6f1d1aeb09851c1f1"),
    ("Q8_0/tts/MiniCPM-o-5_5-tts-Q8_0.gguf", 637_210_688, "2d819cbefda5cd41e56350403358d9c0e5f069d1cab3849d4fdaea8b54bc5c41"),
    ("Q8_0/tts/MiniCPM-o-5_5-projector-Q8_0.gguf", 2_304_288, "73e0cb59fc4028d7cc32e81d3ec4405647da81a46b31ed39dbc77a87b983b7c8"),
    ("Q8_0/token2wav-gguf/flow_matching.gguf", 196_337_568, "32c9bee81798eaa1ac4023ae3dc8a05e0b2e54b3bb546bc9b3bf1517d4b1890b"),
    ("Q8_0/token2wav-gguf/encoder.gguf", 49_692_512, "8596bff6de2388bf30402c37b789664d12d521d44288bc7f30372f4f1539d994"),
    ("Q8_0/token2wav-gguf/flow_extra.gguf", 3_795_488, "9f30d2e3b092abb58269a8b26ded39f5c6f8e2f07fa50d72bba5588e97b5085b"),
    ("Q8_0/token2wav-gguf/causal_hift.gguf", 83_079_104, "9bbba4ea8d102c6c31d20d889c054c3845eb99c5180959acd8b5f234a8415a73"),
    ("Q8_0/token2wav-gguf/prompt_cache.gguf", 211_612_928, "419aeed1da6d65e37453b93e3f71637176ac3fc04900f59151b8dd0aa6ed3486"),
    ("Q8_0/LICENSE", 11_358, "cfc7749b96f63bd31c3c42b5c471bf756814053e847c10f3eb003417bc523d30"),
    ("Q8_0/ATTRIBUTION.txt", 1_282, "54ec8e84ba328a53fefb67c830e96f17447fa09ec845f3340ba2a2a9f941a44f"),
];

fn pinned_extra(path: &str, size: u64) -> Option<&'static str> {
    Q8_COMPANION_PINS.iter().find(|(p, s, _)| *p == path && *s == size).map(|(_, _, sha)| *sha)
}

/// The companion files to download: the Q8_0 set when it is filled in and every model file of it is in the repository (the licence and
/// attribution texts come along when listed), otherwise the F16 set.
pub fn companion_set<'a>(listed: &[String], q8: &'a [&'a str], f16: &'a [&'a str]) -> Vec<&'a str> {
    let there = |f: &str| listed.iter().any(|l| l == f);
    if !q8.is_empty() && q8.iter().filter(|f| f.ends_with(".gguf")).all(|f| there(f)) {
        q8.iter().copied().filter(|f| f.ends_with(".gguf") || there(f)).collect()
    } else {
        f16.to_vec()
    }
}

fn entries_from_report(repo: &str, revision: &str, wanted_files: &[&str], rep: &plinth_hub::ProbeReport) -> Result<Vec<(String, u64, Option<String>)>, String> {
    let pinned = revision.len() == 40 && revision.bytes().all(|b| b.is_ascii_hexdigit());
    let mut files = Vec::new();
    for wanted in wanted_files {
        let Some(f) = rep.repo_files.iter().find(|f| f.path == *wanted) else {
            return Err(format!("{repo} is missing required file {wanted}"));
        };
        let sha = f.sha256.clone().or_else(|| pinned_extra(&f.path, f.size).map(str::to_string));
        let Some(sha) = sha else {
            return Err(format!("{repo} listing at {revision} has no SHA-256 for required file {wanted}; refusing an unverified download"));
        };
        files.push((f.path.clone(), f.size, Some(sha)));
    }
    Ok(files)
}

async fn plan_repo_at(app: &Arc<App>, repo: &str, revision: &str, wanted_files: &[&str], main_file: &str) -> Result<LiveModelPlan, String> {
    let (rep, _) = super::super::hubmap::probe_cached_source(app, repo, revision, None).await?;
    let pinned = revision.len() == 40 && revision.bytes().all(|b| b.is_ascii_hexdigit());
    let revision = if pinned { revision.to_string() } else if rep.revision.is_empty() { "main".to_string() } else { rep.revision.clone() };
    let files = entries_from_report(repo, &revision, wanted_files, &rep)?;
    let total_bytes: u64 = files.iter().map(|f| f.1).sum();
    Ok(LiveModelPlan {
        repo: repo.to_string(), revision, source: rep.source.as_str().to_string(), files, total_bytes,
        main_file: main_file.to_string(), record_key: None, stage_prefix: None,
        variant: ModelVariant::Original, companion_source: None,
    })
}

/// The local folder the plan installs into.
pub fn model_dir_for(root: &std::path::Path, revision: &str) -> PathBuf {
    model_dir_for_repo(root, MODEL_REPO, revision)
}

/// `models/<owner>/<name>/<revision>` of a repository.
pub fn model_dir_for_repo(root: &std::path::Path, repo: &str, revision: &str) -> PathBuf {
    repo.split('/').fold(root.join("models"), |p, part| p.join(part)).join(revision)
}

/// Library revision folders of both Live FIT releases. Their companion sets are byte-identical
/// and are reused in either direction (original companions for the abliterated choice and
/// abliterated companions for the original choice) instead of being downloaded twice.
pub fn fit_repo_revision_dirs(root: &std::path::Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for repo in [FIT_MODEL_REPO, ABLITERATED_FIT_MODEL_REPO] {
        let base = repo.split('/').fold(root.join("models"), |p, part| p.join(part));
        if let Ok(rd) = std::fs::read_dir(&base) {
            for e in rd.flatten() {
                if e.path().is_dir() {
                    dirs.push(e.path());
                }
            }
        }
    }
    dirs.sort();
    dirs.dedup();
    dirs
}

/// Every folder a one-click or settings download can reuse companion files from: both FIT
/// library repositories, the engine-root model folders (`models` and `models_fit` when an engine
/// folder is given), and any configured/incomplete model folder. Absent folders are skipped.
pub fn companion_reuse_dirs(root: &std::path::Path, engine_root: Option<&std::path::Path>) -> Vec<PathBuf> {
    let mut dirs = fit_repo_revision_dirs(root);
    if let Some(engine_root) = engine_root {
        for folder in ["models", "models_fit"] {
            let dir = engine_root.join(folder);
            if dir.is_dir() {
                dirs.push(dir);
            }
        }
    }
    dirs.sort();
    dirs.dedup();
    dirs
}

/// True when both paths resolve to the same filesystem. Reusing a companion from an external
/// folder hard-links it into the active library, so a folder on another volume is downloaded again
/// and must not be counted as reusable in the pre-click estimate.
pub fn same_filesystem(a: &std::path::Path, b: &std::path::Path) -> bool {
    fn ancestor(p: &std::path::Path) -> Option<PathBuf> {
        let mut p = p.to_path_buf();
        loop {
            if p.exists() {
                return Some(p);
            }
            p = p.parent()?.to_path_buf();
        }
    }
    #[cfg(windows)]
    {
        fn volume(p: &std::path::Path) -> Option<String> {
            let resolved = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
            let s = resolved.to_string_lossy();
            let s = s.strip_prefix(r"\\?\").unwrap_or(&s);
            if let Some(rest) = s.strip_prefix(r"\\") {
                let mut parts = rest.split('\\');
                let server = parts.next()?;
                let share = parts.next()?;
                Some(format!("\\\\{}\\{}", server.to_ascii_lowercase(), share.to_ascii_lowercase()))
            } else {
                s.chars().next().map(|c| c.to_ascii_uppercase().to_string())
            }
        }
        match (ancestor(a).and_then(|p| volume(&p)), ancestor(b).and_then(|p| volume(&p))) {
            (Some(x), Some(y)) => x == y,
            _ => false,
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match (
            ancestor(a).and_then(|p| std::fs::metadata(p).ok()).map(|m| m.dev()),
            ancestor(b).and_then(|p| std::fs::metadata(p).ok()).map(|m| m.dev()),
        ) {
            (Some(x), Some(y)) => x == y,
            _ => false,
        }
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = (a, b);
        false
    }
}

pub fn model_present(dir: &std::path::Path) -> bool {
    model_present_with(dir, MODEL_FILE)
}

pub fn model_present_with(dir: &std::path::Path, main_file: &str) -> bool {
    dir.join(main_file).is_file() && super::engine::missing_components(dir).is_empty()
}

/// Additional disk space a plan still needs: files already complete in the model folder are skipped, and a
/// preallocated `.part` file in the library's downloads folder is subtracted by its allocated size (the
/// shared downloader preallocates the full size before transferring; free space already reflects that).
pub fn remaining_bytes_for_plan(plan: &LiveModelPlan, dir: &std::path::Path, downloads_dir: &std::path::Path) -> u64 {
    remaining_bytes_for_plan_with_store(plan, dir, downloads_dir, None)
}

/// The same estimate, but files already verified in the library's CAS (an earlier revision or a
/// matching import) are reused by the downloader through links, so they need no new disk space.
/// For each missing file only bytes beyond the already allocated `.part` count as additional space.
pub fn remaining_bytes_for_plan_with_store(
    plan: &LiveModelPlan,
    dir: &std::path::Path,
    downloads_dir: &std::path::Path,
    store: Option<&plinth_core::cas::Cas>,
) -> u64 {
    remaining_bytes_for_plan_subset(plan, &HashSet::new(), dir, downloads_dir, store)
}

/// Like [`remaining_bytes_for_plan_with_store`](remaining_bytes_for_plan_with_store), with the set of
/// repository paths already verified on disk (`skip`) counted as no new bytes.
pub fn remaining_bytes_for_plan_subset(
    plan: &LiveModelPlan,
    skip: &HashSet<String>,
    dir: &std::path::Path,
    downloads_dir: &std::path::Path,
    store: Option<&plinth_core::cas::Cas>,
) -> u64 {
    let mut needed = 0u64;
    for (path, size, sha) in &plan.files {
        if skip.contains(path) {
            continue;
        }
        if std::fs::metadata(dir.join(path)).is_ok_and(|m| m.is_file() && m.len() == *size) {
            continue;
        }
        if let (Some(cas), Some(hash)) = (store, sha.as_deref()) {
            if cas.has_blob(hash, *size) {
                continue;
            }
        }
        let (repo, revision) = plan_file_source(plan, path);
        let (part_path, _) = plinth_runtime::download::state::part_paths(downloads_dir, repo, revision, path);
        let allocated = std::fs::metadata(&part_path).map(|m| m.len()).unwrap_or(0).min(*size);
        needed = needed.saturating_add(size.saturating_sub(allocated));
    }
    needed
}

/// The repository/revision a plan file comes from: the main model file from the plan's repository and
/// every companion from the shared companion source when one is set.
fn plan_file_source<'a>(plan: &'a LiveModelPlan, path: &str) -> (&'a str, &'a str) {
    if path != plan.main_file {
        if let Some((repo, revision)) = &plan.companion_source {
            return (repo.as_str(), revision.as_str());
        }
    }
    (plan.repo.as_str(), plan.revision.as_str())
}

/// Refuses a download that cannot fit on the library drive before it starts, keeping the same reserve the
/// downloader keeps for every file.
pub fn check_plan_space(free_bytes: u64, needed: u64, reserve: u64) -> Result<(), String> {
    let required = needed.saturating_add(reserve);
    if free_bytes < required {
        return Err(format!(
            "not enough free disk space for the model: need {:.1} GB (including {:.1} GB reserve), only {:.1} GB free",
            required as f64 / 1e9,
            reserve as f64 / 1e9,
            free_bytes as f64 / 1e9
        ));
    }
    Ok(())
}

/// What the shared model downloader reports. A caller that emits the old `live_model` events and
/// the one-click setup (which needs one combined progress view) both subscribe through this.
pub struct ModelProgressEvent {
    pub state: &'static str,
    pub pct: f64,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub rate_bps: u64,
    pub file: String,
    pub endpoint: Option<String>,
}

pub trait ModelObserver: Send + Sync {
    fn start(&self, bytes_total: u64);
    fn progress(&self, ev: &ModelProgressEvent);
    fn done(&self, dir: &Path, bytes_total: u64);
    fn error(&self, message: &str);
    fn cancelled(&self);
}

struct LegacyModelObserver {
    h: AppHandle,
    task: String,
    _plan_total: u64,
}

impl ModelObserver for LegacyModelObserver {
    fn start(&self, bytes_total: u64) {
        emit(&self.h, &self.task, "running", 0.0, json!({ "message": "Starting Live model download", "bytes_done": 0, "bytes_total": bytes_total }));
    }
    fn progress(&self, ev: &ModelProgressEvent) {
        let _ = self.h.emit(
            "task://progress",
            json!({
                "task_id": self.task, "kind": "live_model", "step": "download", "state": ev.state,
                "pct": ev.pct, "bytes_done": ev.bytes_done, "bytes_total": ev.bytes_total,
                "rate_bps": ev.rate_bps, "file": ev.file, "endpoint": ev.endpoint,
                "ts_ms": now_ms(),
            }),
        );
    }
    fn done(&self, dir: &Path, bytes_total: u64) {
        emit(&self.h, &self.task, "done", 1.0, json!({ "message": "Live model ready", "model_dir": dir.display().to_string(), "finished": true, "bytes_done": bytes_total, "bytes_total": bytes_total }));
    }
    fn error(&self, message: &str) {
        emit(&self.h, &self.task, "error", 0.0, json!({ "message": message, "error": message }));
    }
    fn cancelled(&self) {
        emit(&self.h, &self.task, "cancelled", 0.0, json!({ "message": "Live model download cancelled" }));
    }
}

/// Runs the existing resumable downloader for all files of the plan, with pause/cancel controls and
/// `task://progress` events, and leaves the model folder on success.
pub async fn download_live_model(app: Arc<App>, h: AppHandle, task: String, ctl: Arc<TaskCtl>, plan: LiveModelPlan) -> Result<PathBuf, String> {
    download_live_model_with_skip(app, h, task, ctl, plan, None, HashSet::new()).await
}

/// Like [`download_live_model`], starting with files already verified on disk (`skip`) and one
/// explicit library root, so a standalone settings download can reuse a local model or the shared
/// original companions without fetching them again.
pub async fn download_live_model_with_skip(
    app: Arc<App>,
    h: AppHandle,
    task: String,
    ctl: Arc<TaskCtl>,
    plan: LiveModelPlan,
    root: Option<PathBuf>,
    skip: HashSet<String>,
) -> Result<PathBuf, String> {
    let total = plan.total_bytes;
    let obs = Arc::new(LegacyModelObserver { h: h.clone(), task: task.clone(), _plan_total: total });
    download_live_model_observed(app, h, task, ctl, plan, root, skip, obs).await
}

/// The shared downloader behind [`download_live_model`](download_live_model): files in `skip` were
/// already verified on disk and are not fetched again; only the missing files start downloader
/// handles. The final folder staging and completeness check still run, so a partial folder is
/// completed around the files that were reused.
pub async fn download_live_model_observed(
    app: Arc<App>,
    h: AppHandle,
    _task: String,
    ctl: Arc<TaskCtl>,
    plan: LiveModelPlan,
    root: Option<PathBuf>,
    skip: HashSet<String>,
    observer: Arc<dyn ModelObserver>,
) -> Result<PathBuf, String> {
    let root = match root {
        Some(root) => root,
        None => app.library_root().await,
    };
    let dir = model_dir_for_repo(&root, &plan.repo, &plan.revision);
    let fetch_total: u64 = plan.files.iter().filter(|(path, _, _)| !skip.contains(path)).map(|(_, size, _)| *size).sum();
    observer.start(plan.total_bytes);
    app.log(&h, "info", "live", format!("Downloading MiniCPM-o 5.5 ({} files, {:.2} GB, {} already present) into {}", plan.files.len(), plan.total_bytes as f64 / 1e9, skip.len(), dir.display()));
    let lib = match Library::open(&root) {
        Ok(l) => l,
        Err(e) => {
            let msg = format!("cannot open the library: {e}");
            observer.error(&msg);
            return Err(msg);
        }
    };
    let downloads_dir = lib.downloads_dir();
    if let Err(e) = std::fs::create_dir_all(&downloads_dir) {
        let msg = format!("cannot create the downloads folder: {e}");
        observer.error(&msg);
        return Err(msg);
    }
    let store = lib.open_cas().ok();
    let needed = remaining_bytes_for_plan_subset(&plan, &skip, &dir, &downloads_dir, store.as_ref());
    let free = match fs4::available_space(&downloads_dir) {
        Ok(n) => n,
        Err(e) => {
            let msg = format!("cannot read free disk space: {e}");
            observer.error(&msg);
            return Err(msg);
        }
    };
    if let Err(msg) = check_plan_space(free, needed, plinth_runtime::download::DEFAULT_SPACE_RESERVE_BYTES) {
        app.log(&h, "error", "live", format!("Live model download refused: {msg}"));
        observer.error(&msg);
        return Err(msg);
    }
    let settings = app.settings();
    let cfg = DownloaderConfig::from_settings(&settings);
    let per: Arc<Mutex<HashMap<String, TaskProgress>>> = Arc::new(Mutex::new(HashMap::new()));
    let total = fetch_total.max(1);
    let sink = {
        let (info, per, app2, obs2) = (plan.clone(), per.clone(), app.clone(), observer.clone());
        FnSink(move |p: &TaskProgress| {
            if !info.files.iter().any(|(name, _, _)| p.label == format!("{}/{}", info.repo, name)) && p.label != info.repo {
                // Downloader labels a file as repo/file; accept both forms for robustness.
                if !info.files.iter().any(|(name, _, _)| p.label.ends_with(name)) {
                    return;
                }
            }
            let mut g = per.lock().unwrap();
            g.insert(p.task_id.clone(), p.clone());
            let done: u64 = g.values().map(|x| x.bytes_done.min(x.bytes_total.max(x.bytes_done))).sum();
            let rate: u64 = g.values().map(|x| x.rate_bps).sum();
            let pct = (done as f64 / total as f64).min(1.0);
            if let Some(key) = info.record_key.as_deref() {
                if let Some(r) = app2.live.downloads.lock().unwrap_or_else(|p| p.into_inner()).get_mut(key) {
                    r.bytes_done = done.min(info.total_bytes);
                    r.updated_ms = now_ms();
                }
            }
            let state = match p.state {
                TaskState::Paused => "paused",
                TaskState::Failed | TaskState::Cancelled => return,
                _ => "running",
            };
            obs2.progress(&ModelProgressEvent {
                state,
                pct,
                bytes_done: done,
                bytes_total: total,
                rate_bps: rate,
                file: p.label.clone(),
                endpoint: p.endpoint.clone(),
            });
        })
    };
    let dl = match Downloader::new(lib, cfg, Arc::new(sink)) {
        Ok(d) => d,
        Err(e) => {
            let msg = format!("download could not start: {e}");
            observer.error(&msg);
            return Err(msg);
        }
    };
    let mut handles = Vec::new();
    for (path, size, sha) in &plan.files {
        if skip.contains(path) {
            continue;
        }
        let (file_repo, file_revision) = plan_file_source(&plan, path);
        let req = DownloadRequest {
            repo: file_repo.to_string(),
            revision: file_revision.to_string(),
            file: path.clone(),
            expected_sha256: sha.clone(),
            expected_size: Some(*size),
            preferred_source: None,
        };
        match dl.start(req) {
            Ok(hd) => handles.push((path.clone(), hd)),
            Err(e) => {
                for (_, hd) in &handles {
                    hd.cancel_keep_partial();
                }
                for (_, hd) in handles {
                    let _ = hd.wait().await;
                }
                let msg = format!("cannot start {path}: {e}");
                observer.error(&msg);
                return Err(msg);
            }
        }
    }
    let mut was_paused = false;
    loop {
        if handles.iter().all(|(_, hd)| hd.is_finished()) {
            break;
        }
        let (p, c) = (ctl.paused.load(Ordering::SeqCst), ctl.cancelled.load(Ordering::SeqCst));
        if c {
            for (_, hd) in &handles {
                hd.cancel_keep_partial();
            }
        } else if p != was_paused {
            was_paused = p;
            for (_, hd) in &handles {
                if p {
                    hd.pause();
                } else {
                    hd.resume();
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let mut first_err: Option<String> = None;
    let mut cancelled = false;
    let mut reused: u64 = 0;
    for (path, hd) in handles {
        match hd.wait().await {
            Ok(o) => {
                if o.placement == DownloadPlacement::AlreadyInStore {
                    reused += o.size;
                }
                app.log(&h, "info", "live", format!("Live model file ready: {path} ({:.2} GB)", o.size as f64 / 1e9));
            }
            Err(plinth_runtime::Error::Cancelled) => cancelled = true,
            Err(e) => {
                first_err.get_or_insert(format!("{path}: {e}"));
            }
        }
    }
    if ctl.cancelled.load(Ordering::SeqCst) || cancelled {
        observer.cancelled();
        return Err("Live model download cancelled".into());
    }
    if let Some(err) = first_err {
        app.log(&h, "error", "live", format!("Live model download failed: {err}"));
        observer.error(&err);
        return Err(err);
    }
    // Shared companions downloaded through the original FIT repository are linked into this model
    // folder (same bytes, no second download), where staging and the completeness check expect them.
    if let Err(e) = place_shared_companions(&root, &dir, &plan) {
        let msg = format!("could not share the companion files: {e}");
        observer.error(&msg);
        return Err(msg);
    }
    // the Q8_0 companions are put beside the model under the names the engine looks for (nothing existing is overwritten or removed)
    let dir = match plan.stage_prefix.as_deref() {
        Some(prefix) => match stage_companions_impl(Some(&root), &dir, prefix, &plan.files, &plan.main_file) {
            Ok(staged) => staged,
            Err(e) => {
                let msg = format!("could not place the companion files: {e}");
                observer.error(&msg);
                return Err(msg);
            }
        },
        None => dir,
    };
    if !model_present_with(&dir, &plan.main_file) {
        let msg = format!("model folder is incomplete after download: {}", dir.display());
        observer.error(&msg);
        return Err(msg);
    }
    let _ = reused;
    observer.done(&dir, plan.total_bytes);
    Ok(dir)
}

fn link_or_copy(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    if to.exists() {
        return Ok(());
    }
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::hard_link(from, to).or_else(|_| std::fs::copy(from, to).map(|_| ()))
}

/// Links the verified companion files from the shared companion repository folder into the model
/// folder of a plan with `companion_source`. A companion already present and valid is left alone.
fn place_shared_companions(root: &Path, dir: &Path, plan: &LiveModelPlan) -> Result<(), String> {
    let Some((repo, revision)) = &plan.companion_source else { return Ok(()) };
    let source_dir = model_dir_for_repo(root, repo, revision);
    for (path, size, sha) in &plan.files {
        if path == &plan.main_file {
            continue;
        }
        let target = dir.join(path);
        let matches = |path: &Path| match sha.as_deref() {
            Some(sha) => verify_existing_file(root, path, *size, sha),
            None => std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() == *size),
        };
        if matches(&target) {
            continue;
        }
        // A compact-layout companion (`audio/...` without the repository's `Q8_0/` prefix) that
        // reuse_existing_with_dirs already verified is usable as-is by staging; no prefixed link or
        // shared source is needed for it.
        if let Some(rel) = plan.stage_prefix.as_deref().and_then(|prefix| path.strip_prefix(prefix)) {
            if matches(&dir.join(rel)) {
                continue;
            }
        }
        let from = source_dir.join(path);
        if !matches(&from) {
            return Err(format!("{path}: verified shared companion is missing at {}", from.display()));
        }
        if target.exists() {
            std::fs::remove_file(&target).map_err(|e| format!("{path}: {e}"))?;
        }
        link_or_copy(&from, &target).map_err(|e| format!("{path}: {e}"))?;
    }
    Ok(())
}

/// Puts the files of `<prefix>vision/...` etc. beside the model as `vision/...`, where the engine looks for them. When the model folder
/// already holds the F16 companions (a user's own or an earlier download) they stay untouched: the Q8 set and a link to the model go
/// into a sibling folder `<name>-q8` instead. A destination that is already there is verified (size and SHA-256) before it is skipped;
/// a truncated or corrupt staged companion is replaced from the verified source under the repository prefix. Returns the folder to use.
pub fn stage_companions(dir: &std::path::Path, prefix: &str, files: &[(String, u64, Option<String>)], main_file: &str) -> Result<PathBuf, String> {
    stage_companions_impl(None, dir, prefix, files, main_file)
}

fn stage_companions_impl(
    root: Option<&Path>,
    dir: &std::path::Path,
    prefix: &str,
    files: &[(String, u64, Option<String>)],
    main_file: &str,
) -> Result<PathBuf, String> {
    let has_f16 = ["vision", "audio", "tts"].iter().any(|folder| {
        std::fs::read_dir(dir.join(folder)).ok().is_some_and(|rd| rd.flatten().any(|e| e.file_name().to_string_lossy().to_ascii_uppercase().contains("F16")))
    });
    let target = if has_f16 {
        let name = dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        dir.with_file_name(format!("{name}-q8"))
    } else {
        dir.to_path_buf()
    };
    std::fs::create_dir_all(&target).map_err(|e| e.to_string())?;
    let matches = |path: &Path, size: u64, sha: Option<&str>| -> bool {
        match sha {
            Some(sha) => root.map_or_else(|| verify_existing_file_uncached(path, size, sha), |root| verify_existing_file(root, path, size, sha)),
            None => std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() == size),
        }
    };
    if target != dir {
        let to = target.join(main_file);
        let main_entry = files.iter().find(|(path, _, _)| path == main_file);
        let valid = match main_entry {
            Some((_, size, sha)) => matches(&to, *size, sha.as_deref()),
            None => to.is_file(),
        };
        if !valid {
            let from = dir.join(main_file);
            if !from.is_file() {
                return Err(format!("{main_file}: verified model file is missing from {}", dir.display()));
            }
            if to.exists() {
                std::fs::remove_file(&to).map_err(|e| format!("{main_file}: {e}"))?;
            }
            link_or_copy(&from, &to).map_err(|e| format!("{main_file}: {e}"))?;
        }
    }
    for (path, size, sha) in files {
        let Some(rel) = path.strip_prefix(prefix) else { continue };
        if !rel.to_ascii_lowercase().ends_with(".gguf") {
            continue;
        }
        let to = target.join(rel);
        if matches(&to, *size, sha.as_deref()) {
            continue;
        }
        let from = dir.join(path);
        if !from.is_file() {
            return Err(format!("{rel}: verified downloaded file is missing at {}", from.display()));
        }
        if to.exists() {
            std::fs::remove_file(&to).map_err(|e| format!("{rel}: {e}"))?;
        }
        link_or_copy(&from, &to).map_err(|e| format!("{rel}: {e}"))?;
    }
    Ok(target)
}

/// Where a finished one-click download can be: the repository folder, or its `-q8` sibling.
pub fn finished_dir(dir: &std::path::Path, main_file: &str) -> Option<PathBuf> {
    let name = dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    [dir.to_path_buf(), dir.with_file_name(format!("{name}-q8"))].into_iter().find(|d| model_present_with(d, main_file))
}

/// Verifies the engine-facing files that `stage_companions` places for `plan` (the Q8 set under
/// the compact layout, and the staged main file when the target is the `-q8` sibling). Setup uses
/// this before calling a reused model complete: a corrupt staged companion must keep the model
/// step so staging can replace it from the verified repository-layout source.
pub(crate) fn staged_companions_complete(root: &Path, dir: &Path, plan: &LiveModelPlan) -> bool {
    let Some(prefix) = plan.stage_prefix.as_deref() else { return true };
    let has_f16 = ["vision", "audio", "tts"].iter().any(|folder| {
        std::fs::read_dir(dir.join(folder)).ok().is_some_and(|rd| {
            rd.flatten().any(|e| e.file_name().to_string_lossy().to_ascii_uppercase().contains("F16"))
        })
    });
    let target = if has_f16 { sibling_q8_dir(dir) } else { dir.to_path_buf() };
    let matches = |path: &Path, size: u64, sha: Option<&str>| -> bool {
        match sha {
            Some(sha) => verify_existing_file(root, path, size, sha),
            None => std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() == size),
        }
    };
    if target != dir {
        let to = target.join(&plan.main_file);
        let valid = match plan.files.iter().find(|(path, _, _)| path == &plan.main_file) {
            Some((_, size, sha)) => matches(&to, *size, sha.as_deref()),
            None => to.is_file(),
        };
        if !valid {
            return false;
        }
    }
    for (path, size, sha) in &plan.files {
        let Some(rel) = path.strip_prefix(prefix) else { continue };
        if !rel.to_ascii_lowercase().ends_with(".gguf") {
            continue;
        }
        if !matches(&target.join(rel), *size, sha.as_deref()) {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::real::live::engine::{
        ABLITERATED_FIT_MODEL_FILE, ABLITERATED_FIT_MODEL_REPO, ABLITERATED_FIT_MODEL_REVISION, FIT_MODEL_REPO,
        FIT_MODEL_REVISION, Q8_PREFIX,
    };

    #[test]
    fn abliterated_plan_files_use_the_shared_companion_source() {
        let plan = LiveModelPlan {
            repo: ABLITERATED_FIT_MODEL_REPO.into(),
            revision: ABLITERATED_FIT_MODEL_REVISION.into(),
            source: "huggingface".into(),
            files: vec![
                (ABLITERATED_FIT_MODEL_FILE.into(), 10, Some("aa".repeat(32))),
                ("Q8_0/audio/MiniCPM-o-5_5-audio-Q8_0.gguf".into(), 5, Some("bb".repeat(32))),
            ],
            total_bytes: 15,
            main_file: ABLITERATED_FIT_MODEL_FILE.into(),
            record_key: Some("live-model-fit".into()),
            stage_prefix: Some(Q8_PREFIX.into()),
            variant: ModelVariant::Abliterated,
            companion_source: Some((FIT_MODEL_REPO.into(), FIT_MODEL_REVISION.into())),
        };
        assert_eq!(plan_file_source(&plan, ABLITERATED_FIT_MODEL_FILE), (ABLITERATED_FIT_MODEL_REPO, ABLITERATED_FIT_MODEL_REVISION));
        assert_eq!(
            plan_file_source(&plan, "Q8_0/audio/MiniCPM-o-5_5-audio-Q8_0.gguf"),
            (FIT_MODEL_REPO, FIT_MODEL_REVISION)
        );
    }

    #[test]
    fn verified_local_main_and_original_companions_are_reused_and_shared_without_fetching() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        let main_bytes = b"abliterated-model-bytes";
        let comp_bytes = b"shared-audio-companion";
        let main_sha = plinth_core::hash::sha256_bytes(main_bytes);
        let comp_sha = plinth_core::hash::sha256_bytes(comp_bytes);
        let main_name = "MiniCPM-o-5_5-abliterated-FIT-Q4_K_S.gguf";
        let comp_rel = "Q8_0/audio/MiniCPM-o-5_5-audio-Q8_0.gguf";
        assert_eq!(main_name, ABLITERATED_FIT_MODEL_FILE);

        let local = d.path().join("local-model");
        std::fs::create_dir_all(&local).unwrap();
        std::fs::write(local.join(main_name), main_bytes).unwrap();
        let fit_dir = model_dir_for_repo(root, FIT_MODEL_REPO, FIT_MODEL_REVISION);
        let comp_path = fit_dir.join(comp_rel);
        std::fs::create_dir_all(comp_path.parent().unwrap()).unwrap();
        std::fs::write(&comp_path, comp_bytes).unwrap();

        let plan = LiveModelPlan {
            repo: ABLITERATED_FIT_MODEL_REPO.into(),
            revision: ABLITERATED_FIT_MODEL_REVISION.into(),
            source: "huggingface".into(),
            files: vec![
                (main_name.into(), main_bytes.len() as u64, Some(main_sha)),
                (comp_rel.into(), comp_bytes.len() as u64, Some(comp_sha)),
            ],
            total_bytes: (main_bytes.len() + comp_bytes.len()) as u64,
            main_file: main_name.into(),
            record_key: Some("live-model-fit".into()),
            stage_prefix: Some(Q8_PREFIX.into()),
            variant: ModelVariant::Abliterated,
            companion_source: Some((FIT_MODEL_REPO.into(), FIT_MODEL_REVISION.into())),
        };
        let target = model_dir_for_repo(root, ABLITERATED_FIT_MODEL_REPO, ABLITERATED_FIT_MODEL_REVISION);
        let reuse = reuse_existing_with_dirs(root, &target, &[local.clone(), fit_dir.clone()], &plan);
        assert_eq!(reuse.missing_files, 0, "local main + original companion need no download: {reuse:?}");
        assert_eq!(reuse.reused_files, 2);
        assert!(reuse.skip.contains(main_name));
        assert!(reuse.skip.contains(comp_rel));
        assert_eq!(std::fs::read(target.join(main_name)).unwrap(), main_bytes);
        assert_eq!(std::fs::read(target.join(comp_rel)).unwrap(), comp_bytes);
        assert!(local.join(main_name).is_file(), "reuse links, never moves, the local model");

        std::fs::remove_file(target.join(comp_rel)).unwrap();
        place_shared_companions(root, &target, &plan).unwrap();
        assert_eq!(std::fs::read(target.join(comp_rel)).unwrap(), comp_bytes);
        assert_eq!(std::fs::read(&comp_path).unwrap(), comp_bytes, "the shared source stays untouched");
        assert!(fit_dir.join(comp_rel).is_file());
    }

    #[test]
    fn staged_compact_companion_is_accepted_without_a_prefixed_source() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        let target = model_dir_for_repo(root, ABLITERATED_FIT_MODEL_REPO, ABLITERATED_FIT_MODEL_REVISION);
        let rel = "audio/MiniCPM-o-5_5-audio-Q8_0.gguf";
        let bytes = b"compact-q8-audio";
        let sha = plinth_core::hash::sha256_bytes(bytes);
        std::fs::create_dir_all(target.join("audio")).unwrap();
        std::fs::write(target.join(rel), bytes).unwrap();
        let plan = LiveModelPlan {
            repo: ABLITERATED_FIT_MODEL_REPO.into(),
            revision: ABLITERATED_FIT_MODEL_REVISION.into(),
            source: "huggingface".into(),
            files: vec![
                (ABLITERATED_FIT_MODEL_FILE.into(), 1, Some("aa".repeat(32))),
                (format!("Q8_0/{rel}"), bytes.len() as u64, Some(sha)),
            ],
            total_bytes: 1 + bytes.len() as u64,
            main_file: ABLITERATED_FIT_MODEL_FILE.into(),
            record_key: None,
            stage_prefix: Some(Q8_PREFIX.into()),
            variant: ModelVariant::Abliterated,
            companion_source: Some((FIT_MODEL_REPO.into(), FIT_MODEL_REVISION.into())),
        };
        place_shared_companions(root, &target, &plan).expect("verified compact companion needs no shared prefixed source");
        assert_eq!(std::fs::read(target.join(rel)).unwrap(), bytes);
    }

    #[test]
    fn tier_unavailable_code_is_recognized() {
        let err = format!("{TIER_UNAVAILABLE_PREFIX}Q4_K_S");
        assert_eq!(tier_unavailable(&err), Some("Q4_K_S"));
        assert_eq!(tier_unavailable("some other error"), None);
    }
}
