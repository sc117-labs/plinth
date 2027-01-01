//! Preset voices for Plinth Live: the catalogue of pinned voice files (size and SHA-256), download on
//! demand through the shared HF / ModelScope downloader and a per-call model folder that swaps only
//! `token2wav-gguf/prompt_cache.gguf`. The built-in voice stays the default and the model folder in
//! the library is never modified.

use super::super::state::{now_ms, App, TaskCtl};
use super::model::model_dir_for_repo;
use plinth_runtime::progress::FnSink;
use plinth_runtime::{DownloadRequest, Downloader, DownloaderConfig, Library, TaskProgress, TaskState};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{atomic::Ordering, Arc, Mutex};
use tauri::{AppHandle, Emitter};

pub const VOICE_DEFAULT: &str = "default";
/// The repository the pinned voice files are published to (Hugging Face, reachable directly and
/// through the configured hf-mirror endpoint; ModelScope-first falls back to Hugging Face). The
/// revision is the immutable commit that first published all eight voices; the size and SHA-256
/// below are pinned too, so a later commit or mirror serving other bytes cannot change a download.
pub const VOICE_REPO: &str = "SC117/Plinth-Live-Voices";
pub const VOICE_REPO_REVISION: &str = "8d4a2eaa653556685b32a76ae96f7a1c15e8220f";
pub const VOICE_PROMPT_CACHE: &str = "prompt_cache.gguf";
pub const VOICE_REFERENCE: &str = "reference.wav";
pub const SELECTED_VOICE_KEY: &str = "live_voice_selected";

#[derive(Debug, Clone, Copy)]
pub struct VoiceFile {
    pub name: &'static str,
    pub bytes: u64,
    pub sha256: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct VoicePreset {
    pub id: &'static str,
    pub files: &'static [VoiceFile],
}

const FILES_QINGLING: &[VoiceFile] = &[
    VoiceFile { name: VOICE_PROMPT_CACHE, bytes: 229_717_216, sha256: "20a77c306c3ee12ddbe5beed5e3d1590ec8cc80af0cec94350ddc7f77e78c679" },
    VoiceFile { name: VOICE_REFERENCE, bytes: 314_924, sha256: "f27dcdb2c1b7ed3aba17f6f77442635c51e4afe814b7e2a125ce2a9c866613ce" },
];
const FILES_XIYIN: &[VoiceFile] = &[
    VoiceFile { name: VOICE_PROMPT_CACHE, bytes: 302_134_496, sha256: "b910e667e41c243a72139499e5ccff467d6d700cd0ed0f56978208e2a4f8920c" },
    VoiceFile { name: VOICE_REFERENCE, bytes: 414_764, sha256: "05cc52cb354b73774b5360c715e7500224b5a0f446a670c4706e93d03784f4fe" },
];
const FILES_LIVELY_GIRL: &[VoiceFile] = &[
    VoiceFile { name: VOICE_PROMPT_CACHE, bytes: 232_502_496, sha256: "69156edfe44d7878c820eabb77ca3033d94a951d9fa9f14c6ea32cf4755b4210" },
    VoiceFile { name: VOICE_REFERENCE, bytes: 318_764, sha256: "7680034f1e8c0229cb9157f8f12685211b0ef2b5e2e0ffcfe14ff8a49a97d233" },
];
const FILES_WARM_FEMALE: &[VoiceFile] = &[
    VoiceFile { name: VOICE_PROMPT_CACHE, bytes: 243_643_616, sha256: "95b42f8cbae13dfc3053e7111d34c49b901a7b17146bb2369c6f7177b5a7028c" },
    VoiceFile { name: VOICE_REFERENCE, bytes: 334_124, sha256: "f80875ce0710e6b97424c364c7adb417f94982155758b7c468ad4491aa38f918" },
];
const FILES_COOL_FEMALE: &[VoiceFile] = &[
    VoiceFile { name: VOICE_PROMPT_CACHE, bytes: 279_852_256, sha256: "05dfba2a7f610f75d5af2249dfa31925b762ef359048116bf3df0a1f279e0adf" },
    VoiceFile { name: VOICE_REFERENCE, bytes: 384_044, sha256: "69303aab77ceefc60af7094bd3cdc7e380cad79bea33c61a7d5e826021b86120" },
];
const FILES_CALM_MALE: &[VoiceFile] = &[
    VoiceFile { name: VOICE_PROMPT_CACHE, bytes: 201_864_416, sha256: "08faf25c27faa548de4f8668235662b477c944bf52685958610c8e91d349d7c6" },
    VoiceFile { name: VOICE_REFERENCE, bytes: 276_524, sha256: "6c03cdaae9a6fcbc5a3f0aa335ec658392f03e93c2addc3d2bd6a20fda5722b4" },
];
const FILES_BRIGHT_MALE: &[VoiceFile] = &[
    VoiceFile { name: VOICE_PROMPT_CACHE, bytes: 193_508_576, sha256: "823d70f71e3be49648e97a1916758b57c75e33b1a4dabf6b5523a392dcae8380" },
    VoiceFile { name: VOICE_REFERENCE, bytes: 265_004, sha256: "de96516422f2ac36a12c27e43135f4438c24cc28baa8d386b25b002db0ea6c5a" },
];
const FILES_NEUTRAL: &[VoiceFile] = &[
    VoiceFile { name: VOICE_PROMPT_CACHE, bytes: 265_925_856, sha256: "075c1fcf926120bf97025458d0b99ffa1674bb2b1f355a69ebf171abfca24d15" },
    VoiceFile { name: VOICE_REFERENCE, bytes: 364_844, sha256: "61c5d7dff246abee31fd639f0048bfd5d20a0647326ed4e2b5f939a1a6475271" },
];

/// The selectable voices, in the order of the picker. The built-in voice is not listed here: it uses
/// the model folder's own `token2wav-gguf/prompt_cache.gguf` and stays the default.
pub const VOICE_PRESETS: &[VoicePreset] = &[
    VoicePreset { id: "qingling", files: FILES_QINGLING },
    VoicePreset { id: "xiyin", files: FILES_XIYIN },
    VoicePreset { id: "lively_girl", files: FILES_LIVELY_GIRL },
    VoicePreset { id: "warm_female", files: FILES_WARM_FEMALE },
    VoicePreset { id: "cool_female", files: FILES_COOL_FEMALE },
    VoicePreset { id: "calm_male", files: FILES_CALM_MALE },
    VoicePreset { id: "bright_male", files: FILES_BRIGHT_MALE },
    VoicePreset { id: "neutral", files: FILES_NEUTRAL },
];

pub fn find_voice(id: &str) -> Option<&'static VoicePreset> {
    VOICE_PRESETS.iter().find(|v| v.id == id)
}

pub fn is_known_voice(id: &str) -> bool {
    id == VOICE_DEFAULT || find_voice(id).is_some()
}

pub fn total_bytes(preset: &VoicePreset) -> u64 {
    preset.files.iter().map(|f| f.bytes).sum()
}

/// The voice chosen in Live settings; an absent or unknown value keeps the built-in default.
pub fn selected_voice(app: &App) -> String {
    let id = app.ui.lock().ok().and_then(|u| u.get(SELECTED_VOICE_KEY).and_then(Value::as_str).map(str::to_string)).unwrap_or_default();
    if is_known_voice(&id) { id } else { VOICE_DEFAULT.to_string() }
}

pub fn remember_selected_voice(app: &App, id: &str) {
    if !is_known_voice(id) {
        return;
    }
    if let Ok(mut ui) = app.ui.lock() {
        ui[SELECTED_VOICE_KEY] = json!(id);
    }
    app.save_ui();
}

/// Where the pinned files of one voice live in the active library (the downloader's repository layout).
pub fn voice_dir(root: &Path, id: &str) -> PathBuf {
    model_dir_for_repo(root, VOICE_REPO, VOICE_REPO_REVISION).join(id)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoiceCheck {
    Ready,
    Missing,
    Invalid(String),
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|e| format!("{}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Presence and exact size of every pinned file (cheap; used for the status snapshot).
pub fn files_present(dir: &Path, preset: &VoicePreset) -> bool {
    preset.files.iter().all(|f| std::fs::metadata(dir.join(f.name)).is_ok_and(|m| m.is_file() && m.len() == f.bytes))
}

/// Full size and SHA-256 verification of every pinned file (used before an engine starts with the voice).
pub fn check_voice_dir(dir: &Path, preset: &VoicePreset) -> VoiceCheck {
    let mut missing = false;
    for f in preset.files {
        let path = dir.join(f.name);
        let meta = match std::fs::metadata(&path) {
            Ok(m) if m.is_file() => m,
            _ => {
                missing = true;
                continue;
            }
        };
        if meta.len() != f.bytes {
            return VoiceCheck::Invalid(format!("{} is {} bytes, expected {}", f.name, meta.len(), f.bytes));
        }
        match sha256_file(&path) {
            Ok(sha) if sha.eq_ignore_ascii_case(f.sha256) => {}
            Ok(sha) => return VoiceCheck::Invalid(format!("{} checksum {} does not match {}", f.name, &sha[..sha.len().min(12)], &f.sha256[..12])),
            Err(e) => return VoiceCheck::Invalid(e),
        }
    }
    if missing { VoiceCheck::Missing } else { VoiceCheck::Ready }
}

/// The snapshot the Live page reads: the selected voice, the built-in default and every preset with
/// its pinned size and whether its files are present.
pub fn status_json(app: &App, root: &Path) -> Value {
    let selected = selected_voice(app);
    let mut items = vec![json!({
        "id": VOICE_DEFAULT, "builtin": true, "installed": true, "bytes": 0,
    })];
    for preset in VOICE_PRESETS {
        let dir = voice_dir(root, preset.id);
        // The selected voice is fully verified so a same-size corrupt cache shows as not ready and
        // can be repaired with the download button; other voices only pay the cheap size check.
        let installed = if preset.id == selected { check_voice_dir(&dir, preset) == VoiceCheck::Ready } else { files_present(&dir, preset) };
        items.push(json!({
            "id": preset.id,
            "builtin": false,
            "installed": installed,
            "bytes": total_bytes(preset),
            "files": preset.files.iter().map(|f| json!({ "name": f.name, "bytes": f.bytes, "sha256": f.sha256 })).collect::<Vec<_>>(),
        }));
    }
    json!({
        "selected": selected,
        "default": VOICE_DEFAULT,
        "repo": VOICE_REPO,
        "items": items,
    })
}

/// The reference WAV of a voice as base64 for the `session.init` system audio segment.
pub fn reference_b64(root: &Path, id: &str) -> Result<String, String> {
    use base64::Engine as _;
    let path = voice_dir(root, id).join(VOICE_REFERENCE);
    let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
}

/// Reference WAV of the selected voice, if a non-default voice is selected and its file is readable.
pub fn selected_reference_b64(app: &App, root: &Path) -> Option<String> {
    let id = selected_voice(app);
    if id == VOICE_DEFAULT {
        return None;
    }
    reference_b64(root, &id).ok()
}

/// A staged model folder for one voice: hard links of the user's model and companions plus the
/// selected pinned `prompt_cache.gguf`. Temporary (removed when the engine stops); the real model
/// folder is never modified.
#[derive(Debug, Clone)]
pub struct VoiceOverlay {
    pub model_path: PathBuf,
    pub root: PathBuf,
}

/// Why a voice overlay could not be staged. `Unlinkable` is the friendly "this drive cannot
/// switch voices" case: a large file needs a hard link and the filesystem does not provide one
/// (e.g. exFAT) or it is on another device; large files are never copied silently.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoiceStageError {
    Unlinkable(String),
    Failed(String),
}

/// Only files at or below this size may be copied when hard links are unavailable. Every real
/// model/tower/cache file is larger; the copy path exists for tiny companion files and tests.
const MAX_STAGE_COPY_BYTES: u64 = 32 * 1024 * 1024;

impl VoiceOverlay {
    pub fn cleanup(&self) {
        remove_overlay(&self.root);
    }
}

pub fn remove_overlay(root: &Path) {
    let _ = std::fs::remove_dir_all(root);
    if let Some(parent) = root.parent() {
        let _ = std::fs::remove_dir(parent);
    }
}

pub fn prepare_overlay(model: &Path, voice_id: &str, voice_cache: &Path, generation: u64) -> Result<VoiceOverlay, VoiceStageError> {
    prepare_overlay_with(model, voice_id, voice_cache, generation, MAX_STAGE_COPY_BYTES, |from, to| std::fs::hard_link(from, to))
}

fn prepare_overlay_with<F>(
    model: &Path, voice_id: &str, voice_cache: &Path, generation: u64, max_copy_bytes: u64, link: F,
) -> Result<VoiceOverlay, VoiceStageError>
where
    F: Fn(&Path, &Path) -> std::io::Result<()>,
{
    let failed = |msg: String| VoiceStageError::Failed(msg);
    let model_dir = if model.is_file() { model.parent().unwrap_or(Path::new(".")) } else { model };
    let model_name = model.file_name().ok_or_else(|| failed(format!("model path has no file name: {}", model.display())))?;
    let stem: String = model_name.to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    // Keep the overlay inside the model folder: it is then on the same filesystem even when the
    // model folder itself is a mount point (a sibling under its parent could be another device and
    // fail hard links with EXDEV). The generation keeps two starts of the same model and voice
    // apart so a stale start's cleanup can never delete the overlay a newer start is using.
    let root = model_dir.join(".plinth-live-voice-roots").join(format!("{stem}-{voice_id}-g{generation}"));
    if root.exists() {
        std::fs::remove_dir_all(&root).map_err(|e| failed(format!("cannot clear old voice folder {}: {e}", root.display())))?;
    }
    std::fs::create_dir_all(&root).map_err(|e| failed(format!("cannot create voice folder {}: {e}", root.display())))?;
    let stage = |from: &Path, to: &Path| -> Result<(), VoiceStageError> {
        if let Some(p) = to.parent() {
            std::fs::create_dir_all(p).map_err(|e| failed(format!("cannot create {}: {e}", p.display())))?;
        }
        let link_err = match link(from, to) {
            Ok(()) => return Ok(()),
            Err(e) => e,
        };
        let size = std::fs::metadata(from).map(|m| m.len()).unwrap_or(0);
        if size > max_copy_bytes {
            let name = from.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| from.display().to_string());
            return Err(VoiceStageError::Unlinkable(format!("{name} ({:.1} MiB): hard link unavailable: {link_err}", size as f64 / 1048576.0)));
        }
        // Only small files may be copied when hard links are unavailable (e.g. exFAT); large model,
        // tower and cache files are never copied silently.
        if let Err(copy_err) = std::fs::copy(from, to) {
            let _ = std::fs::remove_file(to);
            return Err(failed(format!("cannot stage {} -> {}: hard link failed ({link_err}); copy failed: {copy_err}", from.display(), to.display())));
        }
        Ok(())
    };
    let result: Result<(), VoiceStageError> = (|| {
        stage(model, &root.join(model_name))?;
        for folder in ["vision", "audio", "tts", "token2wav-gguf"] {
            let src_dir = model_dir.join(folder);
            let Ok(rd) = std::fs::read_dir(&src_dir) else { continue };
            for entry in rd.flatten() {
                if !entry.path().is_file() {
                    continue;
                }
                let name = entry.file_name();
                if folder == "token2wav-gguf" && name.to_string_lossy().eq_ignore_ascii_case(VOICE_PROMPT_CACHE) {
                    continue;
                }
                stage(&entry.path(), &root.join(folder).join(&name))?;
            }
        }
        stage(voice_cache, &root.join("token2wav-gguf").join(VOICE_PROMPT_CACHE))?;
        Ok(())
    })();
    if let Err(e) = result {
        remove_overlay(&root);
        return Err(e);
    }
    Ok(VoiceOverlay { model_path: root.join(model_name), root })
}

/// Verified files already in the voice folder (exact size and SHA-256). Used by the one-click setup
/// so only the missing voice files are fetched.
pub fn reuse_voice_files(dir: &Path, preset: &VoicePreset) -> HashSet<String> {
    let mut skip = HashSet::new();
    for f in preset.files {
        let path = dir.join(f.name);
        let ok = std::fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() == f.bytes)
            && sha256_file(&path).is_ok_and(|s| s.eq_ignore_ascii_case(f.sha256));
        if ok {
            skip.insert(f.name.to_string());
        }
    }
    skip
}

pub struct VoiceProgressEvent {
    pub state: &'static str,
    pub pct: f64,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub rate_bps: u64,
    pub file: String,
}

pub trait VoiceObserver: Send + Sync {
    fn start(&self, bytes_total: u64);
    fn progress(&self, ev: &VoiceProgressEvent);
    fn done(&self, dir: &Path, bytes_total: u64);
    fn error(&self, message: &str);
    fn cancelled(&self);
}

struct LegacyVoiceObserver {
    h: AppHandle,
    task: String,
    voice_id: String,
}

impl VoiceObserver for LegacyVoiceObserver {
    fn start(&self, total: u64) {
        emit(&self.h, &self.task, "running", 0.0, json!({ "voice_id": self.voice_id, "bytes_done": 0, "bytes_total": total }));
    }
    fn progress(&self, ev: &VoiceProgressEvent) {
        emit(&self.h, &self.task, ev.state, ev.pct, json!({
            "voice_id": self.voice_id, "bytes_done": ev.bytes_done, "bytes_total": ev.bytes_total,
            "rate_bps": ev.rate_bps, "file": ev.file,
        }));
    }
    fn done(&self, _dir: &Path, total: u64) {
        emit(&self.h, &self.task, "done", 1.0, json!({ "voice_id": self.voice_id, "bytes_done": total, "bytes_total": total, "finished": true }));
    }
    fn error(&self, msg: &str) {
        emit(&self.h, &self.task, "error", 0.0, json!({ "voice_id": self.voice_id, "message": msg, "error": msg }));
    }
    fn cancelled(&self) {
        emit(&self.h, &self.task, "cancelled", 0.0, json!({ "voice_id": self.voice_id, "message": "Voice download cancelled" }));
    }
}

fn emit(h: &AppHandle, task: &str, state: &str, pct: f64, extra: Value) {
    let mut p = json!({
        "task_id": task, "kind": "live_voice", "step": "download", "state": state,
        "pct": pct, "ts_ms": now_ms(),
    });
    if let (Some(o), Some(e)) = (p.as_object_mut(), extra.as_object()) {
        for (k, v) in e {
            o.insert(k.clone(), v.clone());
        }
    }
    let _ = h.emit("task://progress", p);
}

/// Downloads the pinned files of one preset voice through the shared downloader (the app's endpoint,
/// ModelScope and source-order settings), pausing/cancelling with the task controls and verifying
/// every file's exact size and SHA-256. Emits `task://progress` events with kind `live_voice`.
pub async fn download_voice(app: Arc<App>, h: AppHandle, task: String, ctl: Arc<TaskCtl>, id: &'static str) -> Result<PathBuf, String> {
    let obs = Arc::new(LegacyVoiceObserver { h: h.clone(), task: task.clone(), voice_id: id.to_string() });
    download_voice_observed(app, h.clone(), task, ctl, id, None, HashSet::new(), obs).await
}

/// The shared voice downloader behind [`download_voice`](download_voice): files in `skip` were
/// already verified on disk and are not fetched again.
pub async fn download_voice_observed(
    app: Arc<App>,
    h: AppHandle,
    task: String,
    ctl: Arc<TaskCtl>,
    id: &'static str,
    root: Option<PathBuf>,
    skip: HashSet<String>,
    observer: Arc<dyn VoiceObserver>,
) -> Result<PathBuf, String> {
    let Some(preset) = find_voice(id) else {
        let msg = format!("unknown voice {id}");
        observer.error(&msg);
        return Err(msg);
    };
    let root = match root {
        Some(root) => root,
        None => app.library_root().await,
    };
    let dir = voice_dir(&root, id);
    let total = total_bytes(preset).max(1);
    let fetch_total: u64 = preset.files.iter().filter(|f| !skip.contains(f.name)).map(|f| f.bytes).sum::<u64>().max(1);
    observer.start(total);
    let err_msg = |msg: String| -> String {
        observer.error(&msg);
        msg
    };
    app.log(&h, "info", "live", format!("Downloading voice {id} ({} files, {:.1} MB, {} already present) into {}", preset.files.len(), total as f64 / 1e6, skip.len(), dir.display()));
    let lib = match Library::open(&root) {
        Ok(l) => l,
        Err(e) => return Err(err_msg(format!("cannot open the library: {e}"))),
    };
    let downloads_dir = lib.downloads_dir();
    if let Err(e) = std::fs::create_dir_all(&downloads_dir) {
        return Err(err_msg(format!("cannot create the downloads folder: {e}")));
    }
    let cfg = DownloaderConfig::from_settings(&app.settings());
    let per: Arc<Mutex<HashMap<String, TaskProgress>>> = Arc::new(Mutex::new(HashMap::new()));
    let sink = {
        let (per, app2, obs2, t2) = (per.clone(), app.clone(), observer.clone(), task.clone());
        FnSink(move |p: &TaskProgress| {
            let belongs = preset.files.iter().any(|f| p.label.ends_with(&format!("{id}/{}", f.name))) || p.label.ends_with(id);
            if !belongs {
                return;
            }
            let mut g = per.lock().unwrap();
            g.insert(p.task_id.clone(), p.clone());
            let done: u64 = g.values().map(|x| x.bytes_done.min(x.bytes_total.max(x.bytes_done))).sum();
            let rate: u64 = g.values().map(|x| x.rate_bps).sum();
            let pct = (done as f64 / fetch_total as f64).min(1.0);
            if let Some(r) = app2.live.downloads.lock().unwrap_or_else(|p| p.into_inner()).values_mut().find(|r| !r.task_id.is_empty() && r.task_id == t2) {
                r.bytes_done = done.min(total);
                r.updated_ms = now_ms();
            }
            let state = match p.state {
                TaskState::Paused => "paused",
                TaskState::Failed | TaskState::Cancelled => return,
                _ => "running",
            };
            obs2.progress(&VoiceProgressEvent {
                state,
                pct,
                bytes_done: done,
                bytes_total: fetch_total,
                rate_bps: rate,
                file: p.label.clone(),
            });
        })
    };
    let dl = match Downloader::new(lib, cfg, Arc::new(sink)) {
        Ok(d) => d,
        Err(e) => return Err(err_msg(format!("download could not start: {e}"))),
    };
    let mut handles = Vec::new();
    for f in preset.files {
        if skip.contains(f.name) {
            continue;
        }
        let file = format!("{id}/{}", f.name);
        let req = DownloadRequest {
            repo: VOICE_REPO.to_string(),
            revision: VOICE_REPO_REVISION.to_string(),
            file: file.clone(),
            expected_sha256: Some(f.sha256.to_string()),
            expected_size: Some(f.bytes),
            preferred_source: None,
        };
        match dl.start(req) {
            Ok(hd) => handles.push((file, hd)),
            Err(e) => {
                for (_, hd) in &handles {
                    hd.cancel_keep_partial();
                }
                for (_, hd) in handles {
                    let _ = hd.wait().await;
                }
                let msg = format!("cannot start voice file {file}: {e}");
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
                if p { hd.pause(); } else { hd.resume(); }
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let mut first_err: Option<String> = None;
    let mut cancelled = false;
    for (file, hd) in handles {
        match hd.wait().await {
            Ok(_) => {}
            Err(plinth_runtime::Error::Cancelled) => cancelled = true,
            Err(e) => {
                first_err.get_or_insert(format!("{file}: {e}"));
            }
        }
    }
    if ctl.cancelled.load(Ordering::SeqCst) || cancelled {
        observer.cancelled();
        return Err("Voice download cancelled".into());
    }
    if let Some(err) = first_err {
        app.log(&h, "error", "live", format!("Voice {id} download failed: {err}"));
        observer.error(&err);
        return Err(err);
    }
    match check_voice_dir(&dir, preset) {
        VoiceCheck::Ready => {}
        VoiceCheck::Missing => {
            let msg = format!("voice files are missing after download: {}", dir.display());
            observer.error(&msg);
            return Err(msg);
        }
        VoiceCheck::Invalid(detail) => {
            let msg = format!("voice files failed verification: {detail}");
            observer.error(&msg);
            return Err(msg);
        }
    }
    observer.done(&dir, total);
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failing_link(_from: &Path, _to: &Path) -> std::io::Result<()> {
        Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "hard links are not supported"))
    }

    fn layout(root: &Path) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
        let model_dir = root.join("models_fit");
        for p in [
            model_dir.join("model.gguf"),
            model_dir.join("vision/v.gguf"),
            model_dir.join("tts/big.gguf"),
            model_dir.join("tts/small.gguf"),
            model_dir.join("token2wav-gguf/causal_hift.gguf"),
            model_dir.join("token2wav-gguf/prompt_cache.gguf"),
        ] {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        }
        std::fs::write(model_dir.join("model.gguf"), b"model").unwrap();
        std::fs::write(model_dir.join("vision/v.gguf"), b"vvvv").unwrap();
        std::fs::write(model_dir.join("tts/big.gguf"), vec![b'x'; 40]).unwrap();
        std::fs::write(model_dir.join("tts/small.gguf"), b"small").unwrap();
        std::fs::write(model_dir.join("token2wav-gguf/causal_hift.gguf"), b"hift").unwrap();
        std::fs::write(model_dir.join("token2wav-gguf/prompt_cache.gguf"), b"original").unwrap();
        let cache = root.join("voice_cache.gguf");
        std::fs::write(&cache, b"voice").unwrap();
        let overlay_parent = model_dir.join(".plinth-live-voice-roots");
        let model = model_dir.join("model.gguf");
        (model_dir, cache, overlay_parent, model)
    }

    #[test]
    fn overlay_copies_only_small_files_and_refuses_unlinkable_large_ones() {
        let d = tempfile::tempdir().unwrap();
        let (model_dir, cache, overlay_parent, model) = layout(d.path());
        // Limit 8 bytes: model/v/small/cache are copied; big.gguf (40 B) is refused, not copied.
        let err = prepare_overlay_with(&model, "lively_girl", &cache, 1, 8, failing_link).unwrap_err();
        match err {
            VoiceStageError::Unlinkable(detail) => assert!(detail.contains("big.gguf") && detail.contains("hard link unavailable"), "{detail}"),
            other => panic!("expected Unlinkable, got {other:?}"),
        }
        assert!(!overlay_parent.exists(), "failed staging removes the temporary overlay folder");
        assert_eq!(std::fs::read(&model).unwrap(), b"model", "the original model is unchanged");
        assert_eq!(std::fs::read(model_dir.join("tts/big.gguf")).unwrap(), vec![b'x'; 40], "the large file is left untouched");
        assert_eq!(std::fs::read(model_dir.join("token2wav-gguf/prompt_cache.gguf")).unwrap(), b"original");

        // With a limit above big.gguf, the synthetic small files are copied when hard links fail.
        let overlay = prepare_overlay_with(&model, "lively_girl", &cache, 2, 64, failing_link).unwrap();
        assert_eq!(std::fs::read(&overlay.model_path).unwrap(), b"model");
        assert_eq!(std::fs::read(overlay.root.join("tts/big.gguf")).unwrap(), vec![b'x'; 40]);
        assert_eq!(std::fs::read(overlay.root.join("token2wav-gguf/prompt_cache.gguf")).unwrap(), b"voice");
        assert_eq!(std::fs::read(model_dir.join("token2wav-gguf/prompt_cache.gguf")).unwrap(), b"original");
        let root = overlay.root.clone();
        remove_overlay(&root);
        assert!(!overlay_parent.exists(), "cleanup removes the overlay and its temporary parent");
        assert_eq!(std::fs::read(&model).unwrap(), b"model");
    }

    #[test]
    fn overlay_refuses_an_unlinkable_model_file_without_copying_it() {
        let d = tempfile::tempdir().unwrap();
        let (_model_dir, cache, overlay_parent, model) = layout(d.path());
        let err = prepare_overlay_with(&model, "lively_girl", &cache, 3, 2, failing_link).unwrap_err();
        match err {
            VoiceStageError::Unlinkable(detail) => assert!(detail.contains("model.gguf"), "{detail}"),
            other => panic!("expected Unlinkable, got {other:?}"),
        }
        assert!(!overlay_parent.exists(), "no partial overlay remains after a refused model copy");
        assert_eq!(std::fs::read(&model).unwrap(), b"model");
    }
}
