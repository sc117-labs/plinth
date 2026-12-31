//! Local speech recognition shared by chat dictation and Plinth Live.
//!
//! The recognizer itself lives in `plinth-asr` behind `SpeechRecognizer`. This service owns the desktop side:
//! pinned model packs downloaded on first use through the configured Hugging Face endpoints (hf-mirror first by
//! default), verified and unpacked under the app data folder, hotwords built from app data, and the chat dictation
//! worker commands. Audio buffers stay in memory; nothing here writes audio to disk.
//!
//! First use downloads the shared files (Silero VAD, tinylid) and the preferred-language pack in parallel, then starts
//! dictation as soon as those are ready; the other language pack keeps downloading in the background. Progress is
//! emitted as `asr://prep` events (`done_bytes` / `total_bytes`, about 75 MB total) and partial `.part` files are
//! kept for resume on cancel or retry. A download that makes no progress for 25 s is reported as stalled.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use plinth_asr::packs::{self, ModelFile};
use plinth_asr::{sanitize_hotwords, AsrError, ModelPaths, SessionOptions, SpeechRecognizer, TinyAsrRecognizer};
use plinth_core::msg::Code;
use plinth_runtime::progress::{ProgressSink, TaskProgress};
use plinth_runtime::settings::Settings;
use plinth_runtime::DownloaderConfig;
use serde::Deserialize;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, State};

use super::state::App;
use super::{errors, library};

type A<'a> = State<'a, Arc<App>>;
type R<T> = Result<T, String>;

/// Up to 3 s of 16 kHz mono float32 in one IPC call (192 KiB raw, 256 KiB base64).
const MAX_AUDIO_BYTES: usize = 192_000;
const MAX_AUDIO_B64: usize = 280_000;
/// Four decoding threads, the measured sweet spot for 2-4 cores without starving the engine.
const ASR_THREADS: usize = 4;
/// No new bytes for this long during a pack download is reported as stalled (partial file is kept for retry).
const STALL_TIMEOUT: Duration = Duration::from_secs(25);
const PROGRESS_EMIT_INTERVAL: Duration = Duration::from_millis(200);

/// App-level speech recognition service, created once with the data folder (`<data>/speech`).
#[derive(Clone)]
pub struct AsrService {
    inner: Arc<AsrInner>,
}

struct AsrInner {
    ctx: PackCtx,
    engine: Mutex<Option<Arc<dyn SpeechRecognizer>>>,
    /// Serializes unpack/download work across chat preparation, Live `ensure_ready` and background packs.
    preparing: Mutex<()>,
    seq: AtomicU64,
    dictations: Mutex<HashMap<String, mpsc::Sender<DictationMsg>>>,
    prep_jobs: Mutex<HashMap<String, Arc<PrepControl>>>,
    /// One background other-language pack download at a time.
    background: AtomicBool,
}

#[derive(Clone)]
struct PackCtx {
    dir: PathBuf,
    /// Set once an unpacked model passed its pinned size + SHA-256 check.
    verified: Arc<[AtomicBool; 4]>,
}

struct FileProgress {
    done: AtomicU64,
    last: Mutex<Instant>,
}

/// Shared progress, cancel and stall state for one preparation attempt.
struct PrepControl {
    cancel: AtomicBool,
    stalled: AtomicBool,
    files: [FileProgress; 4],
    stall_after: Duration,
}

impl PrepControl {
    fn new(initial: [u64; 4], stall_after: Duration) -> Self {
        PrepControl {
            cancel: AtomicBool::new(false),
            stalled: AtomicBool::new(false),
            files: std::array::from_fn(|i| FileProgress { done: AtomicU64::new(initial[i]), last: Mutex::new(Instant::now()) }),
            stall_after,
        }
    }

    fn done_total(&self) -> u64 {
        self.files.iter().map(|f| f.done.load(Ordering::Relaxed)).sum()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PrepSnapshot {
    done: u64,
    total: u64,
    state: &'static str,
}

#[derive(Debug)]
enum PrepError {
    Cancelled,
    Stalled,
    Failed(String),
}

impl PrepError {
    fn asr(self) -> AsrError {
        match self {
            PrepError::Cancelled => AsrError::Cancelled,
            PrepError::Stalled => AsrError::Model(format!("the download made no progress for {} s", STALL_TIMEOUT.as_secs())),
            PrepError::Failed(detail) => AsrError::Model(detail),
        }
    }

    fn message(&self) -> String {
        match self {
            PrepError::Cancelled => "cancelled".into(),
            PrepError::Stalled => format!("stalled (no progress for {} s)", STALL_TIMEOUT.as_secs()),
            PrepError::Failed(detail) => detail.clone(),
        }
    }
}

enum DictationMsg {
    Audio(Vec<f32>),
    Stop(tokio::sync::oneshot::Sender<Result<String, AsrError>>),
    Cancel,
}

impl PackCtx {
    fn models_dir(&self) -> PathBuf {
        self.dir.join("models")
    }
    fn packs_dir(&self) -> PathBuf {
        self.dir.join("packs")
    }
    fn download_root(&self) -> PathBuf {
        self.dir.join("download-root")
    }
    fn downloads_dir(&self) -> PathBuf {
        self.download_root().join("downloads")
    }

    fn file_ready(&self, index: usize, file: &ModelFile) -> bool {
        if self.verified[index].load(Ordering::Relaxed) {
            return true;
        }
        let ok = packs::is_unpacked(&self.models_dir().join(file.unpacked_name), file);
        if ok {
            self.verified[index].store(true, Ordering::Relaxed);
        }
        ok
    }

    fn initial_done(&self) -> [u64; 4] {
        std::array::from_fn(|i| initial_done_for(self, i, &packs::REQUIRED[i]))
    }

    fn model_paths(&self) -> ModelPaths {
        let models = self.models_dir();
        ModelPaths {
            zh: models.join(packs::ZH.unpacked_name),
            en: models.join(packs::EN.unpacked_name),
            vad: models.join(packs::VAD.unpacked_name),
            tinylid: models.join(packs::TINYLID.unpacked_name),
        }
    }
}

impl AsrService {
    pub fn new(dir: PathBuf) -> Self {
        let verified: [AtomicBool; 4] = std::array::from_fn(|_| AtomicBool::new(false));
        AsrService {
            inner: Arc::new(AsrInner {
                ctx: PackCtx { dir, verified: Arc::new(verified) },
                engine: Mutex::new(None),
                preparing: Mutex::new(()),
                seq: AtomicU64::new(0),
                dictations: Mutex::new(HashMap::new()),
                prep_jobs: Mutex::new(HashMap::new()),
                background: AtomicBool::new(false),
            }),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.inner.ctx.dir
    }

    fn next_id(&self) -> String {
        format!("asr-{}", self.inner.seq.fetch_add(1, Ordering::SeqCst) + 1)
    }

    fn install_engine(&self) -> Arc<dyn SpeechRecognizer> {
        let mut slot = self.inner.engine.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(engine) = slot.as_ref() {
            return engine.clone();
        }
        let engine: Arc<dyn SpeechRecognizer> = Arc::new(TinyAsrRecognizer::new(self.inner.ctx.model_paths(), ASR_THREADS));
        *slot = Some(engine.clone());
        engine
    }

    /// Ready engine for dictation in `preferred`, when the shared files and that language pack are on disk.
    /// The other language pack may still be downloading; the recognizer picks among packs whose files exist.
    fn engine_for(&self, preferred: &str) -> Option<Arc<dyn SpeechRecognizer>> {
        let ctx = &self.inner.ctx;
        let common = ctx.file_ready(0, &packs::VAD) && ctx.file_ready(1, &packs::TINYLID);
        let lang = ctx.file_ready(lang_index(preferred), &packs::LANGUAGE_PACKS[lang_index(preferred) - 2].1);
        (common && lang).then(|| self.install_engine())
    }

    fn all_ready(&self) -> bool {
        packs::REQUIRED.iter().enumerate().all(|(i, f)| self.inner.ctx.file_ready(i, f))
    }

    /// Download/unpack all pinned packs (parallel) and return the ready recognizer. Blocking: call from a
    /// blocking thread or a worker, never directly on an async runtime thread. Used by tests.
    pub fn ensure_ready(&self, settings: &Settings) -> Result<Arc<dyn SpeechRecognizer>, AsrError> {
        if self.all_ready() {
            return Ok(self.install_engine());
        }
        let _guard = self.inner.preparing.lock().unwrap_or_else(|p| p.into_inner());
        if self.all_ready() {
            return Ok(self.install_engine());
        }
        let initial = self.inner.ctx.initial_done();
        let control = Arc::new(PrepControl::new(initial, STALL_TIMEOUT));
        let files: Vec<(usize, ModelFile)> = packs::REQUIRED.iter().copied().enumerate().collect();
        prepare_files(&self.inner.ctx, &files, settings, control, None).map_err(PrepError::asr)?;
        Ok(self.install_engine())
    }

    /// Live captions' first-use preparation, on the shared progress/cancel/retry path: progress goes out as
    /// `asr://prep` under `id`, the job is listed in `prep_jobs` (so the cancel command can reach it), and
    /// cancelling keeps partial files for the next start. Blocking; called from Live's speech worker.
    pub fn prepare_live(&self, handle: &AppHandle, id: &str, settings: &Settings) -> Result<Arc<dyn SpeechRecognizer>, AsrError> {
        if self.all_ready() {
            return Ok(self.install_engine());
        }
        let _guard = self.inner.preparing.lock().unwrap_or_else(|p| p.into_inner());
        if self.all_ready() {
            return Ok(self.install_engine());
        }
        let initial = self.inner.ctx.initial_done();
        let control = Arc::new(PrepControl::new(initial, STALL_TIMEOUT));
        self.inner.prep_jobs.lock().unwrap_or_else(|p| p.into_inner()).insert(id.to_string(), control.clone());
        let files: Vec<(usize, ModelFile)> = packs::REQUIRED.iter().copied().enumerate().collect();
        let lang = preferred_lang(None);
        emit_prep(handle, id, lang, snapshot(&control).state, Some(snapshot(&control)), None);
        let res = prepare_files(&self.inner.ctx, &files, settings, control.clone(), Some(&|snap| {
            emit_prep(handle, id, lang, snap.state, Some(snap), None);
        }));
        self.inner.prep_jobs.lock().unwrap_or_else(|p| p.into_inner()).remove(id);
        match res {
            Ok(()) => {
                let total = packs::REQUIRED_TOTAL_BYTES;
                emit_prep(handle, id, lang, "ready", Some(PrepSnapshot { done: total, total, state: "ready" }), None);
                Ok(self.install_engine())
            }
            Err(e) => {
                let error = match &e {
                    PrepError::Cancelled => None,
                    PrepError::Stalled => Some(download_stalled_coded(STALL_TIMEOUT.as_secs())),
                    PrepError::Failed(detail) => Some(download_failed_coded(detail)),
                };
                if let Some(error) = error {
                    emit_prep(handle, id, lang, "error", Some(snapshot(&control)), Some(error));
                }
                Err(e.asr())
            }
        }
    }

    /// Cancels a Live preparation job by id, keeping partial files for retry.
    pub fn cancel_live_prep(&self, id: &str) {
        if let Some(control) = self.inner.prep_jobs.lock().unwrap_or_else(|p| p.into_inner()).remove(id) {
            control.cancel.store(true, Ordering::SeqCst);
        }
    }

    fn spawn_background(&self, app: Arc<App>, handle: AppHandle, settings: Settings, lang: &'static str) {
        let idx = lang_index(lang);
        if self.inner.ctx.file_ready(idx, &pack_file(idx)) {
            return;
        }
        if self.inner.background.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_err() {
            return;
        }
        let service = self.clone();
        let spawned = std::thread::Builder::new().name("plinth-asr-background-pack".into()).spawn(move || {
            let res = {
                let _guard = service.inner.preparing.lock().unwrap_or_else(|p| p.into_inner());
                if service.inner.ctx.file_ready(idx, &pack_file(idx)) {
                    Ok(())
                } else {
                    let initial = service.inner.ctx.initial_done();
                    let control = Arc::new(PrepControl::new(initial, STALL_TIMEOUT));
                    prepare_files(&service.inner.ctx, &[(idx, pack_file(idx))], &settings, control, None)
                }
            };
            if let Err(e) = res {
                if !matches!(e, PrepError::Cancelled) {
                    app.log(&handle, "warn", "asr", format!("Background speech pack download failed: {}", e.message()));
                }
            }
            service.inner.background.store(false, Ordering::SeqCst);
        });
        if spawned.is_err() {
            self.inner.background.store(false, Ordering::SeqCst);
        }
    }
}

fn pack_index(file: &ModelFile) -> usize {
    packs::REQUIRED.iter().position(|f| f.compressed_name == file.compressed_name).unwrap_or(0)
}

fn pack_file(index: usize) -> ModelFile {
    packs::REQUIRED[index]
}

fn lang_index(lang: &str) -> usize {
    if lang == "zh" {
        2
    } else {
        3
    }
}

fn other_lang(lang: &str) -> &'static str {
    if lang == "zh" {
        "en"
    } else {
        "zh"
    }
}

fn preferred_lang(requested: Option<&str>) -> &'static str {
    let lower = requested.unwrap_or("").trim().to_ascii_lowercase();
    if lower.starts_with("en") {
        "en"
    } else if lower.starts_with("zh") {
        "zh"
    } else if crate::i18n::lang().starts_with("zh") {
        "zh"
    } else {
        "en"
    }
}

fn initial_done_for(ctx: &PackCtx, index: usize, file: &ModelFile) -> u64 {
    if ctx.file_ready(index, file) {
        return file.compressed_size;
    }
    let compressed = ctx.packs_dir().join(file.compressed_name);
    if is_verified_compressed(&compressed, file) {
        return file.compressed_size;
    }
    partial_done(&ctx.downloads_dir(), file)
}

fn is_verified_compressed(path: &Path, file: &ModelFile) -> bool {
    let Ok(meta) = std::fs::metadata(path) else { return false };
    if !meta.is_file() || meta.len() != file.compressed_size {
        return false;
    }
    packs::sha256_file(path).is_ok_and(|hash| hash.eq_ignore_ascii_case(file.compressed_sha256))
}

/// Bytes already kept in a `.part.json` state for this pinned asset (resume position).
fn partial_done(downloads: &Path, file: &ModelFile) -> u64 {
    let revision = &file.compressed_sha256[..16];
    let (_part, state_path) = plinth_runtime::download::state::part_paths(downloads, "asset", revision, file.compressed_name);
    plinth_runtime::download::state::PartState::load(&state_path)
        .filter(|s| s.belongs_to("asset", revision, file.compressed_name, Some(file.compressed_size), Some(file.compressed_sha256)))
        .map(|s| s.done_total().min(file.compressed_size))
        .unwrap_or(0)
}

fn snapshot(control: &PrepControl) -> PrepSnapshot {
    let total = packs::REQUIRED_TOTAL_BYTES;
    let done = control.done_total().min(total);
    PrepSnapshot { done, total, state: if done >= total { "unpacking" } else { "downloading" } }
}

/// Download progress wired to one file's slot: written bytes move the progress counter, while every incoming
/// network chunk refreshes the stall clock even before the downloader's write buffer flushes.
struct PackSink {
    control: Arc<PrepControl>,
    index: usize,
    total: u64,
    last_done: Arc<AtomicU64>,
}

impl ProgressSink for PackSink {
    fn emit(&self, p: &TaskProgress) {
        let cur = p.bytes_done.min(self.total);
        let prev = self.last_done.load(Ordering::Relaxed);
        if cur > prev {
            self.last_done.store(cur, Ordering::Relaxed);
            self.control.files[self.index].done.store(cur, Ordering::Relaxed);
            *self.control.files[self.index].last.lock().unwrap_or_else(|p| p.into_inner()) = Instant::now();
        }
    }

    fn bytes_received(&self, _task_id: &str, bytes: u64) {
        if bytes > 0 {
            *self.control.files[self.index].last.lock().unwrap_or_else(|p| p.into_inner()) = Instant::now();
        }
    }
}

/// Download (resuming `.part` when present) and unpack one pinned file. Runs on its own thread so files download
/// in parallel; a cancelled or stalled transfer keeps its partial file for a later retry.
fn prepare_file(ctx: &PackCtx, file: ModelFile, index: usize, settings: &Settings, control: &Arc<PrepControl>) -> Result<(), PrepError> {
    if ctx.file_ready(index, &file) {
        control.files[index].done.store(file.compressed_size, Ordering::Relaxed);
        return Ok(());
    }
    let models_dir = ctx.models_dir();
    let packs_dir = ctx.packs_dir();
    std::fs::create_dir_all(&models_dir).map_err(|e| PrepError::Failed(format!("{}: {e}", models_dir.display())))?;
    std::fs::create_dir_all(&packs_dir).map_err(|e| PrepError::Failed(format!("{}: {e}", packs_dir.display())))?;
    let unpacked = models_dir.join(file.unpacked_name);
    let compressed = packs_dir.join(file.compressed_name);

    if !is_verified_compressed(&compressed, &file) {
        let _ = std::fs::remove_file(&compressed);
        if control.cancel.load(Ordering::Relaxed) {
            return Err(PrepError::Cancelled);
        }
        let initial = control.files[index].done.load(Ordering::Relaxed);
        let mut cfg = DownloaderConfig::from_settings(settings);
        cfg.retries_per_endpoint = 1;
        cfg.http.connect_timeout = Duration::from_secs(15);
        cfg.http.read_timeout = Duration::from_secs(45);
        let endpoints: Vec<String> = if settings.endpoints.is_empty() {
            plinth_runtime::settings::DEFAULT_ENDPOINTS.iter().map(|s| s.to_string()).collect()
        } else {
            settings.endpoints.clone()
        };
        let urls: Vec<String> = endpoints.iter().map(|ep| file.url(ep)).collect();
        plinth_runtime::download::remote::init_tls();
        let library = plinth_runtime::Library::open(ctx.download_root()).map_err(|e| PrepError::Failed(format!("{}: {e}", file.compressed_name)))?;
        let sink = Arc::new(PackSink {
            control: control.clone(),
            index,
            total: file.compressed_size,
            last_done: Arc::new(AtomicU64::new(initial)),
        });
        let dl = plinth_runtime::Downloader::new(library, cfg, sink).map_err(|e| PrepError::Failed(format!("{}: {e}", file.compressed_name)))?;
        let asset = plinth_runtime::AssetRequest {
            name: file.compressed_name.to_string(),
            urls,
            sha256: file.compressed_sha256.to_string(),
            size: file.compressed_size,
            dest: compressed.clone(),
        };
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|e| PrepError::Failed(format!("{}: could not start download runtime: {e}", file.compressed_name)))?;
        let handle = {
            let _enter = rt.enter();
            dl.start_asset(&asset).map_err(|e| PrepError::Failed(format!("{}: {e}", file.compressed_name)))?
        };
        let mut cancel_sent = false;
        let mut cancel_at: Option<Instant> = None;
        let mut aborted = false;
        while !handle.is_finished() {
            if !cancel_sent {
                let idle = control.files[index].last.lock().unwrap_or_else(|p| p.into_inner()).elapsed();
                let stalled = control.stalled.load(Ordering::Relaxed) || idle > control.stall_after;
                if stalled {
                    control.stalled.store(true, Ordering::SeqCst);
                }
                if control.cancel.load(Ordering::Relaxed) || stalled {
                    handle.cancel_keep_partial();
                    cancel_sent = true;
                    cancel_at = Some(Instant::now());
                }
            } else if !aborted && cancel_at.is_some_and(|at| at.elapsed() >= Duration::from_millis(500)) {
                handle.abort();
                aborted = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let result = rt.block_on(handle.wait());
        match result {
            Ok(_) => {}
            Err(plinth_runtime::Error::Cancelled) => return Err(PrepError::Cancelled),
            Err(plinth_runtime::Error::Internal(_)) if aborted && (control.cancel.load(Ordering::Relaxed) || control.stalled.load(Ordering::Relaxed)) => return Err(PrepError::Cancelled),
            Err(e) => return Err(PrepError::Failed(format!("{}: {e}", file.compressed_name))),
        }
        if control.cancel.load(Ordering::Relaxed) {
            return Err(PrepError::Cancelled);
        }
        if control.stalled.load(Ordering::Relaxed) {
            return Err(PrepError::Cancelled);
        }
    }
    if control.cancel.load(Ordering::Relaxed) {
        return Err(PrepError::Cancelled);
    }
    if let Err(e) = packs::unpack_pack(&compressed, &unpacked, &file) {
        // The gzip was verified by the downloader, so an unpack error means the archive is unusable; retry downloads it.
        let _ = std::fs::remove_file(&compressed);
        return Err(PrepError::Failed(format!("{}: {e}", file.unpacked_name)));
    }
    let _ = std::fs::remove_file(&compressed);
    ctx.verified[index].store(true, Ordering::Relaxed);
    control.files[index].done.store(file.compressed_size, Ordering::Relaxed);
    Ok(())
}

/// Run up to `files.len()` downloads in parallel and report aggregate progress. Stops all on first failure, on
/// user cancel, or when any file stalls; already unpacked files are skipped and count as done.
fn prepare_files(
    ctx: &PackCtx,
    files: &[(usize, ModelFile)],
    settings: &Settings,
    control: Arc<PrepControl>,
    progress: Option<&(dyn Fn(PrepSnapshot) + Sync)>,
) -> Result<(), PrepError> {
    let (tx, rx) = mpsc::channel::<(usize, Result<(), PrepError>)>();
    let mut handles: Vec<std::thread::JoinHandle<()>> = Vec::new();
    let mut pending = 0usize;
    for &(index, file) in files {
        if ctx.file_ready(index, &file) {
            control.files[index].done.store(file.compressed_size, Ordering::Relaxed);
            continue;
        }
        if control.cancel.load(Ordering::Relaxed) {
            continue;
        }
        let ctx2 = ctx.clone();
        let settings2 = settings.clone();
        let control2 = control.clone();
        let tx2 = tx.clone();
        match std::thread::Builder::new().name(format!("plinth-asr-pack-{index}")).spawn(move || {
            let res = prepare_file(&ctx2, file, index, &settings2, &control2);
            let _ = tx2.send((index, res));
        }) {
            Ok(handle) => {
                handles.push(handle);
                pending += 1;
            }
            Err(e) => {
                control.cancel.store(true, Ordering::SeqCst);
                for h in handles {
                    let _ = h.join();
                }
                return Err(PrepError::Failed(format!("could not start a download thread for {}: {e}", file.compressed_name)));
            }
        }
    }
    drop(tx);
    if let Some(cb) = progress {
        cb(snapshot(&control));
    }
    let mut remaining = pending;
    let mut first_err: Option<PrepError> = None;
    let mut last_emit = Instant::now();
    while remaining > 0 {
        if control.stalled.load(Ordering::Relaxed) {
            control.cancel.store(true, Ordering::SeqCst);
        }
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok((_index, Ok(()))) => remaining -= 1,
            Ok((_index, Err(PrepError::Cancelled))) => remaining -= 1,
            Ok((_index, Err(e))) => {
                if first_err.is_none() {
                    first_err = Some(e);
                }
                control.cancel.store(true, Ordering::SeqCst);
                remaining -= 1;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        if let Some(cb) = progress {
            if last_emit.elapsed() >= PROGRESS_EMIT_INTERVAL {
                cb(snapshot(&control));
                last_emit = Instant::now();
            }
        }
    }
    for handle in handles {
        let _ = handle.join();
    }
    if let Some(cb) = progress {
        cb(snapshot(&control));
    }
    if control.stalled.load(Ordering::Relaxed) {
        return Err(PrepError::Stalled);
    }
    if let Some(err) = first_err {
        return Err(err);
    }
    if control.cancel.load(Ordering::Relaxed) {
        return Err(PrepError::Cancelled);
    }
    for &(index, file) in files {
        if !ctx.file_ready(index, &file) {
            return Err(PrepError::Failed(format!("{} is not ready after download", file.unpacked_name)));
        }
        control.files[index].done.store(file.compressed_size, Ordering::Relaxed);
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AsrStartReq {
    /// Preferred language pack to prepare first (`zh` or `en`); falls back to the interface language.
    #[serde(default)]
    pub lang: Option<String>,
}

fn download_failed_coded(detail: &str) -> String {
    let short: String = detail.chars().take(320).collect();
    errors::err(Code::AsrDownloadFailed, &[("detail", json!(short))])
}

fn download_stalled_coded(seconds: u64) -> String {
    errors::err(Code::AsrDownloadStalled, &[("seconds", json!(seconds))])
}

fn emit_prep(handle: &AppHandle, id: &str, lang: &str, state: &str, snap: Option<PrepSnapshot>, error: Option<String>) {
    let total = packs::REQUIRED_TOTAL_BYTES;
    let done = snap.map_or(0, |s| s.done);
    let mut v = json!({
        "id": id,
        "lang": lang,
        "state": state,
        "done_bytes": done,
        "total_bytes": total,
    });
    if let Some(error) = error {
        v["error"] = json!(error);
    }
    let _ = handle.emit("asr://prep", v);
}

/// Hotwords from app data: the app itself, engine names, tool names, then library model names, bounded and deduped.
pub fn hotwords_from_app_data(models: &[String]) -> Vec<String> {
    let mut raw: Vec<String> = Vec::with_capacity(40);
    raw.push("Plinth".into());
    raw.extend(models.iter().take(8).cloned());
    raw.extend(
        [
            "llama.cpp",
            "NInfer",
            "Strata",
            "PolyStrata",
            "Basalt",
            "Basalt-Ada",
            "KVMem",
            "get_hardware",
            "list_local_models",
            "search_models",
            "list_engines",
            "download_model",
            "start_engine",
            "stop_engine",
            "deploy_model",
            "answer_confirm",
            "agent_task",
            "agent_status",
            "agent_stop",
            "agent_permission",
            "web_search",
            "powershell",
            "bash",
        ]
        .into_iter()
        .map(String::from),
    );
    sanitize_hotwords(&raw)
}

/// Names visible in the model library rows (`library::list`): repository folder names and GGUF stems.
pub fn model_hotwords(rows: &[Value]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    fn push(out: &mut Vec<String>, seen: &mut std::collections::HashSet<String>, s: &str) {
        let clean = s.trim();
        if clean.chars().count() < 2 || clean.chars().count() > 64 {
            return;
        }
        if seen.insert(clean.to_lowercase()) {
            out.push(clean.to_string());
        }
    }
    for row in rows {
        if out.len() >= 24 {
            break;
        }
        if let Some(name) = row["name"].as_str() {
            push(&mut out, &mut seen, name);
        }
        if let Some(files) = row["files"].as_array() {
            for f in files {
                if out.len() >= 24 {
                    break;
                }
                if let Some(name) = f["name"].as_str() {
                    let base = name.rsplit('/').next().unwrap_or(name);
                    let stem = base.strip_suffix(".gguf").or_else(|| base.strip_suffix(".GGUF")).unwrap_or(base);
                    push(&mut out, &mut seen, stem);
                }
            }
        }
    }
    out
}

/// Same list for a caller that already has the library root (a Live worker thread, no async runtime).
pub fn hotwords_for_root(root: &Path) -> Vec<String> {
    let rows = library::list(root);
    hotwords_from_app_data(&model_hotwords(&rows))
}

/// Gather the hotword list on a blocking thread: library names first, then the static app vocabulary.
pub async fn collect_hotwords(app: &Arc<App>) -> Vec<String> {
    let root = app.library_root().await;
    tokio::task::spawn_blocking(move || hotwords_for_root(&root)).await.unwrap_or_default()

}

fn coded_detail(e: impl std::fmt::Display) -> String {
    errors::err(Code::AsrFailed, &[("detail", json!(e.to_string()))])
}

fn decode_pcm(data: &str) -> Result<Vec<f32>, String> {
    if data.is_empty() || data.len() > MAX_AUDIO_B64 {
        return Err(coded_detail("audio chunk is empty or too large"));
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(data))
        .map_err(|_| coded_detail("audio is not valid base64"))?;
    if bytes.len() < 4 || bytes.len() % 4 != 0 || bytes.len() > MAX_AUDIO_BYTES {
        return Err(coded_detail("audio must be 16 kHz mono float32 little-endian PCM up to 3 seconds"));
    }
    let samples: Vec<f32> = bytes
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect();
    if samples.iter().any(|s| !s.is_finite()) {
        return Err(coded_detail("audio contains a non-finite sample"));
    }
    Ok(samples)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AsrIdReq {
    pub id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AsrAudioReq {
    pub id: String,
    pub data: String,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 80 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn emit_partial(handle: &AppHandle, id: &str, text: &str) {
    let _ = handle.emit("asr://partial", json!({ "id": id, "text": text }));
}

fn spawn_dictation_worker(service: &AsrService, handle: &AppHandle, id: String, engine: Arc<dyn SpeechRecognizer>, hotwords: Vec<String>) -> Result<(), String> {
    let (tx, rx) = mpsc::channel::<DictationMsg>();
    service.inner.dictations.lock().unwrap_or_else(|p| p.into_inner()).insert(id.clone(), tx);
    let worker_id = id.clone();
    let handle_worker = handle.clone();
    let spawned = std::thread::Builder::new().name("plinth-asr-dictation".into()).spawn(move || {
        let mut session = match engine.start_session(SessionOptions { hotwords, beam: 4 }) {
            Ok(s) => s,
            Err(e) => {
                let _ = engine_error_loop(rx, worker_id, handle_worker, e);
                return;
            }
        };
        let mut failure: Option<AsrError> = None;
        loop {
            match rx.recv() {
                Ok(DictationMsg::Audio(pcm)) => {
                    if failure.is_some() {
                        continue;
                    }
                    match session.push(&pcm) {
                        Ok(Some(text)) => emit_partial(&handle_worker, &worker_id, &text),
                        Ok(None) => {}
                        Err(e) => failure = Some(e),
                    }
                }
                Ok(DictationMsg::Stop(reply)) => {
                    let result = match failure.take() {
                        Some(e) => Err(e),
                        None => session.finish(),
                    };
                    let _ = reply.send(result);
                    break;
                }
                Ok(DictationMsg::Cancel) | Err(_) => {
                    session.cancel();
                    break;
                }
            }
        }
    });
    if let Err(e) = spawned {
        service.inner.dictations.lock().unwrap_or_else(|p| p.into_inner()).remove(&id);
        return Err(format!("could not start the dictation worker: {e}"));
    }
    Ok(())
}

/// Start a chat dictation session. Returns immediately: `{ id, ready, lang, prep }`. When the preferred language's
/// packs are already unpacked, dictation is ready at once (and the other pack downloads in the background).
/// Otherwise `asr://prep` progress events lead to `state: "ready"` (or a coded `state: "error"`), and
/// `asr_dictation_cancel` stops preparation keeping partial files for retry.
#[tauri::command]
pub async fn asr_dictation_start(handle: AppHandle, app: A<'_>, req: AsrStartReq) -> R<Value> {
    let app = app.inner().clone();
    let service = app.asr.clone();
    let settings = app.settings();
    let lang = preferred_lang(req.lang.as_deref());
    let id = service.next_id();
    let hotwords = collect_hotwords(&app).await;
    let total = packs::REQUIRED_TOTAL_BYTES;

    if let Some(engine) = service.engine_for(lang) {
        spawn_dictation_worker(&service, &handle, id.clone(), engine, hotwords).map_err(coded_detail)?;
        if !service.inner.ctx.file_ready(lang_index(other_lang(lang)), &pack_file(lang_index(other_lang(lang)))) {
            service.spawn_background(app.clone(), handle.clone(), settings.clone(), other_lang(lang));
        }
        return Ok(json!({
            "id": id,
            "ready": true,
            "lang": lang,
            "total_bytes": total,
            "prep": { "state": "ready", "done_bytes": total, "total_bytes": total },
        }));
    }

    let initial = service.inner.ctx.initial_done();
    let control = Arc::new(PrepControl::new(initial, STALL_TIMEOUT));
    service.inner.prep_jobs.lock().unwrap_or_else(|p| p.into_inner()).insert(id.clone(), control.clone());
    let done = control.done_total().min(total);
    let app2 = app.clone();
    let handle2 = handle.clone();
    let id2 = id.clone();
    let spawned = std::thread::Builder::new().name("plinth-asr-prepare".into()).spawn(move || {
        let service = app2.asr.clone();
        let phase1 = [0usize, 1, lang_index(lang)];
        let files: Vec<(usize, ModelFile)> = phase1.into_iter().map(|i| (i, pack_file(i))).collect();
        let res = {
            let _guard = service.inner.preparing.lock().unwrap_or_else(|p| p.into_inner());
            if service.engine_for(lang).is_some() {
                Ok(())
            } else {
                let emit_handle = handle2.clone();
                let emit_id = id2.clone();
                prepare_files(&service.inner.ctx, &files, &settings, control.clone(), Some(&|snap| {
                    emit_prep(&emit_handle, &emit_id, lang, snap.state, Some(snap), None);
                }))
            }
        };
        match res {
            Ok(()) => {}
            Err(PrepError::Cancelled) => {
                service.inner.prep_jobs.lock().unwrap_or_else(|p| p.into_inner()).remove(&id2);
                return;
            }
            Err(PrepError::Stalled) => {
                service.inner.prep_jobs.lock().unwrap_or_else(|p| p.into_inner()).remove(&id2);
                app2.log(&handle2, "warn", "asr", format!("Speech pack download stalled: {}", PrepError::Stalled.message()));
                emit_prep(&handle2, &id2, lang, "error", Some(snapshot(&control)), Some(download_stalled_coded(STALL_TIMEOUT.as_secs())));
                return;
            }
            Err(PrepError::Failed(detail)) => {
                service.inner.prep_jobs.lock().unwrap_or_else(|p| p.into_inner()).remove(&id2);
                app2.log(&handle2, "warn", "asr", format!("Speech pack download failed: {detail}"));
                emit_prep(&handle2, &id2, lang, "error", Some(snapshot(&control)), Some(download_failed_coded(&detail)));
                return;
            }
        }
        if control.cancel.load(Ordering::Relaxed) {
            service.inner.prep_jobs.lock().unwrap_or_else(|p| p.into_inner()).remove(&id2);
            return;
        }
        let Some(engine) = service.engine_for(lang) else {
            service.inner.prep_jobs.lock().unwrap_or_else(|p| p.into_inner()).remove(&id2);
            emit_prep(&handle2, &id2, lang, "error", Some(snapshot(&control)), Some(download_failed_coded("the preferred speech pack is not readable")));
            return;
        };
        if let Err(e) = spawn_dictation_worker(&service, &handle2, id2.clone(), engine, hotwords) {
            service.inner.prep_jobs.lock().unwrap_or_else(|p| p.into_inner()).remove(&id2);
            emit_prep(&handle2, &id2, lang, "error", Some(snapshot(&control)), Some(download_failed_coded(&e)));
            return;
        }
        if control.cancel.load(Ordering::Relaxed) {
            if let Some(tx) = service.inner.dictations.lock().unwrap_or_else(|p| p.into_inner()).remove(&id2) {
                let _ = tx.send(DictationMsg::Cancel);
            }
            service.inner.prep_jobs.lock().unwrap_or_else(|p| p.into_inner()).remove(&id2);
            return;
        }
        emit_prep(&handle2, &id2, lang, "ready", Some(PrepSnapshot { done: total, total, state: "ready" }), None);
        service.inner.prep_jobs.lock().unwrap_or_else(|p| p.into_inner()).remove(&id2);
        let other = other_lang(lang);
        if !service.inner.ctx.file_ready(lang_index(other), &pack_file(lang_index(other))) {
            service.spawn_background(app2, handle2, settings, other);
        }
    });
    if spawned.is_err() {
        service.inner.prep_jobs.lock().unwrap_or_else(|p| p.into_inner()).remove(&id);
        return Err(coded_detail("could not start speech pack preparation"));
    }
    Ok(json!({
        "id": id,
        "ready": false,
        "lang": lang,
        "total_bytes": total,
        "prep": { "state": "downloading", "done_bytes": done, "total_bytes": total },
    }))
}

/// Resolve audio messages without a session after a failed start: wait for Stop and answer with the error.
fn engine_error_loop(rx: mpsc::Receiver<DictationMsg>, id: String, handle: AppHandle, error: AsrError) -> Result<(), AsrError> {
    let _ = (&id, &handle);
    loop {
        match rx.recv() {
            Ok(DictationMsg::Stop(reply)) => {
                let _ = reply.send(Err(error));
                return Ok(());
            }
            Ok(DictationMsg::Cancel) | Err(_) => return Ok(()),
            Ok(DictationMsg::Audio(_)) => {}
        }
    }
}

/// Append one in-memory audio chunk (16 kHz mono float32) to a running dictation. Partial text arrives on
/// `asr://partial` as `{ id, text }`.
#[tauri::command]
pub async fn asr_dictation_audio(app: A<'_>, req: AsrAudioReq) -> R<Value> {
    if !valid_id(&req.id) {
        return Err(coded_detail("invalid dictation id"));
    }
    let pcm = decode_pcm(&req.data)?;
    let sender = app.asr.inner.dictations.lock().unwrap_or_else(|p| p.into_inner()).get(&req.id).cloned();
    let Some(sender) = sender else { return Err(coded_detail("no dictation session is running")); };
    sender.send(DictationMsg::Audio(pcm)).map_err(|_| coded_detail("the dictation session has ended"))?;
    Ok(json!({ "ok": true }))
}

/// Stop a dictation: run the full-context final pass and return `{ id, text }`. Never sends anything itself.
#[tauri::command]
pub async fn asr_dictation_stop(app: A<'_>, req: AsrIdReq) -> R<Value> {
    if !valid_id(&req.id) {
        return Err(coded_detail("invalid dictation id"));
    }
    let sender = app.asr.inner.dictations.lock().unwrap_or_else(|p| p.into_inner()).remove(&req.id);
    let Some(sender) = sender else { return Err(coded_detail("no dictation session is running")); };
    let (tx, rx) = tokio::sync::oneshot::channel();
    if sender.send(DictationMsg::Stop(tx)).is_err() {
        return Err(coded_detail("the dictation session has ended"));
    }
    match tokio::time::timeout(Duration::from_secs(30), rx).await {
        Ok(Ok(Ok(text))) => Ok(json!({ "id": req.id, "text": text })),
        Ok(Ok(Err(e))) => Err(coded_detail(e)),
        Ok(Err(_)) => Err(coded_detail("the dictation worker stopped before finishing")),
        Err(_) => Err(coded_detail("the final transcript took too long")),
    }
}

/// Cancel a dictation or an in-progress pack preparation. Downloads stop early and keep their `.part` files so the
/// next attempt resumes; an audio session is discarded without a final pass.
#[tauri::command]
pub async fn asr_dictation_cancel(app: A<'_>, req: AsrIdReq) -> R<Value> {
    if !valid_id(&req.id) {
        return Err(coded_detail("invalid dictation id"));
    }
    if let Some(control) = app.asr.inner.prep_jobs.lock().unwrap_or_else(|p| p.into_inner()).remove(&req.id) {
        control.cancel.store(true, Ordering::SeqCst);
    }
    if let Some(sender) = app.asr.inner.dictations.lock().unwrap_or_else(|p| p.into_inner()).remove(&req.id) {
        let _ = sender.send(DictationMsg::Cancel);
    }
    Ok(json!({ "ok": true }))
}

/// State of the local speech packs (for tests/diagnostics; never triggers a download).
#[tauri::command]
pub fn asr_status(app: A<'_>) -> Value {
    let ready = packs::REQUIRED.iter().enumerate().map(|(i, f)| (f.unpacked_name, app.asr.inner.ctx.file_ready(i, f))).collect::<Vec<_>>();
    json!({
        "ready": ready.iter().all(|(_, ok)| *ok),
        "languages": ["zh", "en"],
        "total_bytes": packs::REQUIRED_TOTAL_BYTES,
        "packs": ready.into_iter().map(|(name, _)| name).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use sha2::Digest;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn app_hotwords_start_with_plinth_and_include_engines_tools_and_models() {
        let words = hotwords_from_app_data(&["Qwen4-35B-A3B".into(), "MiniCPM-o-5_5".into()]);
        assert_eq!(words[0], "Plinth");
        for expected in ["Qwen4-35B-A3B", "llama.cpp", "PolyStrata", "get_hardware", "deploy_model", "web_search"] {
            assert!(words.iter().any(|w| w == expected), "missing {expected}: {words:?}");
        }
        assert!(words.len() <= plinth_asr::MAX_HOTWORDS);
        assert_eq!(words.iter().filter(|w| w.eq_ignore_ascii_case("plinth")).count(), 1);
    }

    #[test]
    fn library_rows_give_repo_and_gguf_names() {
        let rows = vec![json!({
            "name": "Qwen4-35B-A3B",
            "files": [{"name": "sub/Qwen4-35B-A3B-Q4_K_M.gguf"}, {"name": "mmproj-F16.gguf"}]
        })];
        let names = model_hotwords(&rows);
        assert_eq!(names, ["Qwen4-35B-A3B", "Qwen4-35B-A3B-Q4_K_M", "mmproj-F16"]);
    }

    #[test]
    fn pcm_decoder_checks_shape_and_size() {
        let raw: Vec<u8> = [0.25f32, -0.5].iter().flat_map(|f| f.to_le_bytes()).collect();
        let b64 = base64::engine::general_purpose::STANDARD.encode(&raw);
        assert_eq!(decode_pcm(&b64).unwrap(), vec![0.25, -0.5]);
        assert!(decode_pcm("").is_err());
        assert!(decode_pcm("AAAA").is_err()); // 3 bytes, not float aligned
        let huge = "A".repeat(MAX_AUDIO_B64 + 1);
        assert!(decode_pcm(&huge).is_err());
    }

    /// Tiny loopback HTTP server for the slow-mirror tests: supports HEAD and Range GET, throttles each body chunk.
    struct TestMirror {
        addr: String,
        stop: Arc<AtomicBool>,
        ranges: Arc<Mutex<Vec<u64>>>,
        max_concurrency: Arc<AtomicUsize>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl TestMirror {
        /// `bodies` maps a path suffix (the fake ModelFile's `repo_path`) to the bytes served.
        fn start_multi(bodies: Vec<(&'static str, Vec<u8>)>, delay: Duration, status: u16) -> TestMirror {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap().to_string();
            listener.set_nonblocking(true).unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let ranges = Arc::new(Mutex::new(Vec::new()));
            let max_concurrency = Arc::new(AtomicUsize::new(0));
            let active = Arc::new(AtomicUsize::new(0));
            let map: HashMap<String, Arc<Vec<u8>>> = bodies.into_iter().map(|(k, v)| (k.to_string(), Arc::new(v))).collect();
            let map = Arc::new(map);
            let (stop2, ranges2, max2, active2) = (stop.clone(), ranges.clone(), max_concurrency.clone(), active.clone());
            let thread = std::thread::spawn(move || {
                while !stop2.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let (map, ranges, max, active) = (map.clone(), ranges2.clone(), max2.clone(), active2.clone());
                            std::thread::spawn(move || serve_conn(stream, &map, delay, status, &ranges, &max, &active));
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(5)),
                        Err(_) => break,
                    }
                }
            });
            TestMirror { addr, stop, ranges, max_concurrency, thread: Some(thread) }
        }
        fn url(&self) -> String {
            format!("http://{}", self.addr)
        }
    }

    impl Drop for TestMirror {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            let _ = TcpStream::connect(&self.addr);
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }

    fn serve_conn(mut stream: TcpStream, bodies: &HashMap<String, Arc<Vec<u8>>>, delay: Duration, status: u16, ranges: &Mutex<Vec<u64>>, max: &AtomicUsize, active: &AtomicUsize) {
        let mut buf = Vec::new();
        let mut tmp = [0u8; 2048];
        while !buf.windows(4).any(|w| w == b"\r\n\r\n") && buf.len() < 8192 {
            match stream.read(&mut tmp) {
                Ok(0) | Err(_) => return,
                Ok(n) => buf.extend_from_slice(&tmp[..n]),
            }
        }
        let text = String::from_utf8_lossy(&buf);
        let first = text.lines().next().unwrap_or("");
        let method = first.split_whitespace().next().unwrap_or("");
        let path = first.split_whitespace().nth(1).unwrap_or("");
        if status != 200 {
            let _ = stream.write_all(format!("HTTP/1.1 {status} Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes());
            return;
        }
        let body = bodies.iter().find(|(k, _)| path.ends_with(k.as_str())).map(|(_, v)| v.clone()).or_else(|| bodies.values().next().cloned());
        let Some(body) = body else { return };
        if method == "HEAD" {
            let _ = stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n", body.len()).as_bytes());
            return;
        }
        let mut start = 0usize;
        let mut end = body.len().saturating_sub(1);
        for line in text.lines() {
            let lower = line.to_ascii_lowercase();
            if let Some(rest) = lower.strip_prefix("range: bytes=") {
                let mut parts = rest.split('-');
                if let Some(a) = parts.next().and_then(|x| x.trim().parse::<usize>().ok()) {
                    start = a;
                }
                if let Some(b) = parts.next().and_then(|x| x.trim().parse::<usize>().ok()) {
                    end = b.min(body.len().saturating_sub(1));
                }
            }
        }
        if start >= body.len() {
            let _ = stream.write_all(b"HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            return;
        }
        ranges.lock().unwrap().push(start as u64);
        let current = active.fetch_add(1, Ordering::SeqCst) + 1;
        max.fetch_max(current, Ordering::SeqCst);
        let slice = &body[start..=end.min(body.len().saturating_sub(1))];
        let header = format!(
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {}-{}/{}\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n",
            start,
            start + slice.len() - 1,
            body.len(),
            slice.len()
        );
        let _ = stream.write_all(header.as_bytes());
        for chunk in slice.chunks(1024) {
            if stream.write_all(chunk).is_err() {
                break;
            }
            let _ = stream.flush();
            if !delay.is_zero() {
                std::thread::sleep(delay);
            }
        }
        active.fetch_sub(1, Ordering::SeqCst);
    }

    fn fake_file(tag: &str, raw: &[u8]) -> (ModelFile, Vec<u8>) {
        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        enc.write_all(raw).unwrap();
        let gz = enc.finish().unwrap();
        let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let mut h1 = sha2::Sha256::new();
        h1.update(&gz);
        let comp_sha: &'static str = Box::leak(hex(&h1.finalize()).into_boxed_str());
        let mut h2 = sha2::Sha256::new();
        h2.update(raw);
        let raw_sha: &'static str = Box::leak(hex(&h2.finalize()).into_boxed_str());
        let compressed_name: &'static str = Box::leak(format!("{tag}.gz").into_boxed_str());
        let unpacked_name: &'static str = Box::leak(format!("{tag}.bin").into_boxed_str());
        let repo_path: &'static str = Box::leak(format!("models/{tag}.gz").into_boxed_str());
        let f = ModelFile {
            repo_path,
            compressed_name,
            unpacked_name,
            compressed_sha256: comp_sha,
            compressed_size: gz.len() as u64,
            unpacked_sha256: raw_sha,
            unpacked_size: raw.len() as u64,
        };
        (f, gz)
    }

    fn test_ctx(_files: &[ModelFile]) -> (tempfile::TempDir, PackCtx) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let verified: [AtomicBool; 4] = std::array::from_fn(|_| AtomicBool::new(false));
        (dir, PackCtx { dir: path, verified: Arc::new(verified) })
    }

    fn test_settings(mirror: &TestMirror) -> Settings {
        let mut s = Settings::default();
        s.endpoints = vec![mirror.url()];
        s
    }

    fn varied_bytes(seed: u32, len: usize) -> Vec<u8> {
        let mut x = seed.wrapping_mul(2654435761).wrapping_add(1);
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            out.push((x & 0xff) as u8);
        }
        out
    }

    #[test]
    fn progress_runs_files_in_parallel_and_unpacks_them() {
        let (f1, gz1) = fake_file("one", &varied_bytes(1, 60_000));
        let (f2, gz2) = fake_file("two", &varied_bytes(2, 60_000));
        assert!(gz1.len() > 20_000 && gz2.len() > 20_000, "test archives should be big enough to stream: {} {}", gz1.len(), gz2.len());
        let mirror = TestMirror::start_multi(vec![(f1.repo_path, gz1), (f2.repo_path, gz2)], Duration::from_millis(5), 200);
        let (_dir, ctx) = test_ctx(&[f1, f2]);
        let settings = test_settings(&mirror);
        let control = Arc::new(PrepControl::new([0, 0, 0, 0], Duration::from_secs(5)));
        let snapshots = Arc::new(Mutex::new(Vec::<PrepSnapshot>::new()));
        let snaps = snapshots.clone();
        let progress = move |s: PrepSnapshot| snaps.lock().unwrap().push(s);
        let started = Instant::now();
        prepare_files(&ctx, &[(0, f1), (1, f2)], &settings, control, Some(&progress)).expect("parallel download");
        let elapsed = started.elapsed();
        assert!(ctx.file_ready(0, &f1) && ctx.file_ready(1, &f2), "both files unpacked");
        assert!(mirror.max_concurrency.load(Ordering::SeqCst) >= 2, "both files should download at once (max {})", mirror.max_concurrency.load(Ordering::SeqCst));
        let snaps = snapshots.lock().unwrap().clone();
        assert!(!snaps.is_empty(), "progress snapshots were emitted");
        assert!(snaps.windows(2).all(|w| w[0].done <= w[1].done), "progress is monotonic: {snaps:?}");
        assert!(snaps.last().unwrap().done >= f1.compressed_size + f2.compressed_size);
        assert!(elapsed < Duration::from_millis(1800), "parallel slow mirror should finish promptly: {elapsed:?}");
    }

    #[test]
    fn cancel_keeps_the_partial_file_and_retry_resumes_it() {
        let (f, gz) = fake_file("resume", &varied_bytes(9, 2_500_000));
        let mirror = TestMirror::start_multi(vec![(f.repo_path, gz)], Duration::from_millis(1), 200);
        assert!(f.compressed_size > 1_048_576, "more than one write buffer so progress is flushed before EOF: {}", f.compressed_size);
        let (_dir, ctx) = test_ctx(&[f]);
        let settings = test_settings(&mirror);
        let control = Arc::new(PrepControl::new([0, 0, 0, 0], Duration::from_secs(5)));
        let (tx, rx) = mpsc::channel();
        let ctx2 = ctx.clone();
        let settings2 = settings.clone();
        let control2 = control.clone();
        std::thread::spawn(move || {
            let res = prepare_file(&ctx2, f, 0, &settings2, &control2);
            let _ = tx.send(res);
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        while control.files[0].done.load(Ordering::Relaxed) < 1_000_000 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        control.cancel.store(true, Ordering::SeqCst);
        let first = rx.recv_timeout(Duration::from_secs(10)).expect("first download returns");
        assert!(matches!(first, Err(PrepError::Cancelled)), "cancel stops the download: {:?}", first.err().map(|_| "err"));
        let downloads = ctx.downloads_dir();
        let revision = &f.compressed_sha256[..16];
        let (_part, state_path) = plinth_runtime::download::state::part_paths(&downloads, "asset", revision, f.compressed_name);
        let partial = partial_done(&downloads, &f);
        assert!(state_path.is_file(), "partial state is kept for resume");
        assert!(partial > 0 && partial < f.compressed_size, "partial bytes are recorded: {partial} / {}", f.compressed_size);

        // Retry from the recorded position; the server must receive a Range starting beyond zero.
        mirror.ranges.lock().unwrap().clear();
        let resumed = initial_done_for(&ctx, 0, &f);
        assert!(resumed >= partial, "initial progress includes the resumed bytes: {} vs {}", resumed, partial);
        let retry = Arc::new(PrepControl::new([resumed, 0, 0, 0], Duration::from_secs(5)));
        prepare_file(&ctx, f, 0, &settings, &retry).expect("resumed download completes");
        assert!(ctx.file_ready(0, &f));
        let ranges = mirror.ranges.lock().unwrap().clone();
        assert!(ranges.iter().any(|&r| r > 0), "retry resumed from a Range offset: {ranges:?}");
    }

    #[test]
    fn slow_live_transfer_does_not_stall_before_the_first_write_flush() {
        let (f, gz) = fake_file("slow-live", &varied_bytes(6, 60_000));
        assert!(gz.len() > 20_000, "archive should take longer than the stall window to trickle in: {}", gz.len());
        // Smaller than the downloader's 1 MiB write buffer, so no write progress is reported until EOF;
        // the 25 ms gap between network chunks is well inside the 300 ms stall timeout.
        let mirror = TestMirror::start_multi(vec![(f.repo_path, gz)], Duration::from_millis(25), 200);
        let (_dir, ctx) = test_ctx(&[f]);
        let settings = test_settings(&mirror);
        let control = Arc::new(PrepControl::new([0, 0, 0, 0], Duration::from_millis(300)));
        let started = Instant::now();
        prepare_file(&ctx, f, 0, &settings, &control).expect("incoming bytes keep a slow transfer alive");
        let elapsed = started.elapsed();
        assert!(elapsed > Duration::from_millis(300), "transfer outlasted the stall window: {elapsed:?}");
        assert!(!control.stalled.load(Ordering::SeqCst), "a working slow mirror is not marked stalled");
        assert!(ctx.file_ready(0, &f), "the slow download still unpacks");
    }

    #[test]
    fn stall_is_reported_and_failure_is_readable() {
        let (f, gz) = fake_file("stall", &varied_bytes(4, 60_000));
        // The slow mirror delays after every 1 KiB chunk; a 300 ms stall threshold trips during the transfer.
        let mirror = TestMirror::start_multi(vec![(f.repo_path, gz.clone())], Duration::from_millis(250), 200);
        let (_dir, ctx) = test_ctx(&[f]);
        let settings = test_settings(&mirror);
        let control = Arc::new(PrepControl::new([0, 0, 0, 0], Duration::from_millis(150)));
        let res = prepare_file(&ctx, f, 0, &settings, &control);
        assert!(matches!(res, Err(PrepError::Cancelled)) && control.stalled.load(Ordering::SeqCst), "stall flag set: {:?}", res.err().map(|_| "err"));
        assert_eq!(snapshot(&control).total, packs::REQUIRED_TOTAL_BYTES);

        // A failing mirror returns a readable download error (no stall flag).
        let (f2, gz2) = fake_file("fail", &varied_bytes(5, 20_000));
        let failing = TestMirror::start_multi(vec![(f2.repo_path, gz2)], Duration::from_millis(0), 404);
        let (_dir2, ctx2) = test_ctx(&[f2]);
        let cfg = test_settings(&failing);
        let control2 = Arc::new(PrepControl::new([0, 0, 0, 0], Duration::from_secs(5)));
        let err = prepare_file(&ctx2, f2, 0, &cfg, &control2).err().expect("404 fails");
        assert!(matches!(err, PrepError::Failed(ref detail) if !detail.is_empty()), "readable failure detail");
        assert!(download_failed_coded(&err.message()).contains("asr_download_failed"));
        assert!(download_stalled_coded(25).contains("asr_download_stalled"));
    }

    #[test]
    #[ignore = "downloads the pinned ~75 MB packs from the configured mirror"]
    fn first_use_downloads_unpacks_and_verifies_the_pinned_packs() {
        let dir = std::env::temp_dir().join(format!("plinth-asr-service-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let service = AsrService::new(dir.clone());
        let settings = Settings::default();
        let engine = service.ensure_ready(&settings).expect("packs download and load");
        assert_eq!(engine.name(), "tinyasr");
        for f in packs::REQUIRED {
            assert!(packs::is_unpacked(&dir.join("models").join(f.unpacked_name), &f), "{} is missing or wrong", f.unpacked_name);
            assert!(!dir.join("packs").join(f.compressed_name).exists(), "gzip is removed after unpack");
        }
        assert!(service.ensure_ready(&settings).is_ok(), "second call reuses the ready engine");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
