//! Downloading MiniCPM-o 5.5 through Plinth's existing HF / ModelScope downloader into the
//! library layout `models/openbmb/MiniCPM-o-5_5-gguf/<revision>/...` with every component folder
//! kept as published (`audio/`, `vision/`, `tts/`, `token2wav-gguf/`).

use super::super::state::{now_ms, App, TaskCtl};
use super::engine::{FIT_MODEL_FILE, FIT_MODEL_REPO, LIVE_MODEL_FILES, MODEL_COMPONENTS, MODEL_FILE, MODEL_REPO};
use plinth_runtime::progress::FnSink;
use plinth_runtime::{
    DownloadPlacement, DownloadRequest, Downloader, DownloaderConfig, Library, TaskProgress, TaskState,
};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{atomic::Ordering, Arc, Mutex},
    time::Duration,
};
use tauri::{AppHandle, Emitter};

#[derive(Clone)]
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
pub async fn plan_fit_model(app: &Arc<App>, tier: Option<&str>) -> Result<LiveModelPlan, String> {
    // the tier chosen from the card's VRAM unless one of the published tiers is named ("auto" uses the VRAM choice)
    let hw = app.hardware().await;
    let file = match tier.map(str::trim).filter(|t| !t.is_empty() && !t.eq_ignore_ascii_case("auto")) {
        None => super::engine::recommended_tier(&hw).file,
        Some(id) => super::engine::fit_tier(id).map(|t| t.file).ok_or_else(|| format!("unknown model tier {id}"))?,
    };
    let (rep, _) = super::super::hubmap::probe_cached_source(app, FIT_MODEL_REPO, super::engine::FIT_MODEL_REVISION, None).await?;
    let listed: Vec<String> = rep.repo_files.iter().map(|f| f.path.clone()).collect();
    if !listed.iter().any(|p| p == file) {
        return Err(format!("{file} is not published in {FIT_MODEL_REPO} at {} yet", super::engine::FIT_MODEL_REVISION));
    }
    let mut wanted: Vec<&str> = vec![file];
    let companions = companion_set(&listed, super::engine::COMPANIONS_Q8, MODEL_COMPONENTS);
    let q8 = companions.first().is_some_and(|f| f.starts_with(super::engine::Q8_PREFIX));
    wanted.extend(companions);
    let mut plan = plan_repo_at(app, FIT_MODEL_REPO, super::engine::FIT_MODEL_REVISION, &wanted, file).await?;
    plan.record_key = Some("live-model-fit".to_string());
    plan.stage_prefix = q8.then(|| super::engine::Q8_PREFIX.to_string());
    Ok(plan)
}

/// SHA-256 and size of the two non-GGUF companion files in the pinned FIT repository. The tree API publishes only a
/// git blob id for these plain files (not a content digest), so they are pinned here; a model GGUF without a published
/// SHA-256 is refused instead of being downloaded unverified.
const PINNED_EXTRA_FILES: &[(&str, u64, &str)] = &[
    ("Q8_0/LICENSE", 11_358, "cfc7749b96f63bd31c3c42b5c471bf756814053e847c10f3eb003417bc523d30"),
    ("Q8_0/ATTRIBUTION.txt", 1_282, "54ec8e84ba328a53fefb67c830e96f17447fa09ec845f3340ba2a2a9f941a44f"),
];

fn pinned_extra(path: &str, size: u64) -> Option<&'static str> {
    PINNED_EXTRA_FILES.iter().find(|(p, s, _)| *p == path && *s == size).map(|(_, _, sha)| *sha)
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

async fn plan_repo_at(app: &Arc<App>, repo: &str, revision: &str, wanted_files: &[&str], main_file: &str) -> Result<LiveModelPlan, String> {
    let (rep, _) = super::super::hubmap::probe_cached_source(app, repo, revision, None).await?;
    let pinned = revision.len() == 40 && revision.bytes().all(|b| b.is_ascii_hexdigit());
    let revision = if pinned { revision.to_string() } else if rep.revision.is_empty() { "main".to_string() } else { rep.revision.clone() };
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
    let total_bytes: u64 = files.iter().map(|f| f.1).sum();
    Ok(LiveModelPlan { repo: repo.to_string(), revision, source: rep.source.as_str().to_string(), files, total_bytes, main_file: main_file.to_string(), record_key: None, stage_prefix: None })
}

/// The local folder the plan installs into.
pub fn model_dir_for(root: &std::path::Path, revision: &str) -> PathBuf {
    model_dir_for_repo(root, MODEL_REPO, revision)
}

/// `models/<owner>/<name>/<revision>` of a repository.
pub fn model_dir_for_repo(root: &std::path::Path, repo: &str, revision: &str) -> PathBuf {
    repo.split('/').fold(root.join("models"), |p, part| p.join(part)).join(revision)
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
    let mut needed = 0u64;
    for (path, size, sha) in &plan.files {
        if std::fs::metadata(dir.join(path)).is_ok_and(|m| m.is_file() && m.len() == *size) {
            continue;
        }
        if let (Some(cas), Some(hash)) = (store, sha.as_deref()) {
            if cas.has_blob(hash, *size) {
                continue;
            }
        }
        let (part_path, _) = plinth_runtime::download::state::part_paths(downloads_dir, &plan.repo, &plan.revision, path);
        let allocated = std::fs::metadata(&part_path).map(|m| m.len()).unwrap_or(0).min(*size);
        needed = needed.saturating_add(size.saturating_sub(allocated));
    }
    needed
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

/// Runs the existing resumable downloader for all files of the plan, with pause/cancel controls and
/// `task://progress` events, and leaves the model folder on success.
pub async fn download_live_model(app: Arc<App>, h: AppHandle, task: String, ctl: Arc<TaskCtl>, plan: LiveModelPlan) -> Result<PathBuf, String> {
    let root = app.library_root().await;
    let dir = model_dir_for_repo(&root, &plan.repo, &plan.revision);
    emit(&h, &task, "running", 0.0, json!({ "message": "Starting Live model download", "bytes_done": 0, "bytes_total": plan.total_bytes }));
    app.log(&h, "info", "live", format!("Downloading MiniCPM-o 5.5 ({} files, {:.2} GB) into {}", plan.files.len(), plan.total_bytes as f64 / 1e9, dir.display()));
    let lib = match Library::open(&root) {
        Ok(l) => l,
        Err(e) => {
            let msg = format!("cannot open the library: {e}");
            emit(&h, &task, "error", 0.0, json!({ "message": msg, "error": msg }));
            return Err(msg);
        }
    };
    let downloads_dir = lib.downloads_dir();
    if let Err(e) = std::fs::create_dir_all(&downloads_dir) {
        let msg = format!("cannot create the downloads folder: {e}");
        emit(&h, &task, "error", 0.0, json!({ "message": msg, "error": msg }));
        return Err(msg);
    }
    let store = lib.open_cas().ok();
    let needed = remaining_bytes_for_plan_with_store(&plan, &dir, &downloads_dir, store.as_ref());
    let free = match fs4::available_space(&downloads_dir) {
        Ok(n) => n,
        Err(e) => {
            let msg = format!("cannot read free disk space: {e}");
            emit(&h, &task, "error", 0.0, json!({ "message": msg, "error": msg }));
            return Err(msg);
        }
    };
    if let Err(msg) = check_plan_space(free, needed, plinth_runtime::download::DEFAULT_SPACE_RESERVE_BYTES) {
        app.log(&h, "error", "live", format!("Live model download refused: {msg}"));
        emit(&h, &task, "error", 0.0, json!({ "message": msg, "error": msg }));
        return Err(msg);
    }
    let settings = app.settings();
    let cfg = DownloaderConfig::from_settings(&settings);
    let per: Arc<Mutex<HashMap<String, TaskProgress>>> = Arc::new(Mutex::new(HashMap::new()));
    let total = plan.total_bytes.max(1);
    let sink = {
        let (h2, t2, info, per, app2) = (h.clone(), task.clone(), plan.clone(), per.clone(), app.clone());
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
            let _ = h2.emit(
                "task://progress",
                json!({
                    "task_id": t2, "kind": "live_model", "step": "download", "state": state,
                    "pct": pct, "bytes_done": done, "bytes_total": info.total_bytes,
                    "rate_bps": rate, "file": p.label, "endpoint": p.endpoint,
                    "ts_ms": now_ms(),
                }),
            );
        })
    };
    let dl = match Downloader::new(lib, cfg, Arc::new(sink)) {
        Ok(d) => d,
        Err(e) => {
            let msg = format!("download could not start: {e}");
            emit(&h, &task, "error", 0.0, json!({ "message": msg, "error": msg }));
            return Err(msg);
        }
    };
    let mut handles = Vec::new();
    for (path, size, sha) in &plan.files {
        let req = DownloadRequest {
            repo: plan.repo.clone(),
            revision: plan.revision.clone(),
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
                emit(&h, &task, "error", 0.0, json!({ "message": msg, "error": msg }));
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
        emit(&h, &task, "cancelled", 0.0, json!({ "message": "Live model download cancelled" }));
        return Err("Live model download cancelled".into());
    }
    if let Some(err) = first_err {
        app.log(&h, "error", "live", format!("Live model download failed: {err}"));
        emit(&h, &task, "error", 0.0, json!({ "message": err, "error": err }));
        return Err(err);
    }
    // the Q8_0 companions are put beside the model under the names the engine looks for (nothing existing is overwritten or removed)
    let dir = match plan.stage_prefix.as_deref() {
        Some(prefix) => match stage_companions(&dir, prefix, &plan.files, &plan.main_file) {
            Ok(staged) => staged,
            Err(e) => {
                let msg = format!("could not place the companion files: {e}");
                emit(&h, &task, "error", 0.0, json!({ "message": msg, "error": msg }));
                return Err(msg);
            }
        },
        None => dir,
    };
    if !model_present_with(&dir, &plan.main_file) {
        let msg = format!("model folder is incomplete after download: {}", dir.display());
        emit(&h, &task, "error", 0.0, json!({ "message": msg, "error": msg }));
        return Err(msg);
    }
    let _ = reused;
    emit(&h, &task, "done", 1.0, json!({ "message": "Live model ready", "model_dir": dir.display().to_string(), "finished": true }));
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

/// Puts the files of `<prefix>vision/...` etc. beside the model as `vision/...`, where the engine looks for them. When the model folder
/// already holds the F16 companions (a user's own or an earlier download) they stay untouched: the Q8 set and a link to the model go
/// into a sibling folder `<name>-q8` instead. A file that is already there is never replaced. Returns the folder to use.
pub fn stage_companions(dir: &std::path::Path, prefix: &str, files: &[(String, u64, Option<String>)], main_file: &str) -> Result<PathBuf, String> {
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
    if target != dir {
        link_or_copy(&dir.join(main_file), &target.join(main_file)).map_err(|e| format!("{main_file}: {e}"))?;
    }
    for (path, _, _) in files {
        let Some(rel) = path.strip_prefix(prefix) else { continue };
        if !rel.to_ascii_lowercase().ends_with(".gguf") {
            continue;
        }
        link_or_copy(&dir.join(path), &target.join(rel)).map_err(|e| format!("{rel}: {e}"))?;
    }
    Ok(target)
}

/// Where a finished one-click download can be: the repository folder, or its `-q8` sibling.
pub fn finished_dir(dir: &std::path::Path, main_file: &str) -> Option<PathBuf> {
    let name = dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    [dir.to_path_buf(), dir.with_file_name(format!("{name}-q8"))].into_iter().find(|d| model_present_with(d, main_file))
}
