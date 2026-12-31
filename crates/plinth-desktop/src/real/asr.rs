//! Local speech recognition shared by chat dictation and Plinth Live.
//!
//! The recognizer itself lives in `plinth-asr` behind `SpeechRecognizer`. This service owns the desktop side:
//! pinned model packs downloaded on first use through the configured Hugging Face endpoints (hf-mirror first by
//! default), verified and unpacked under the app data folder, hotwords built from app data, and the chat dictation
//! worker commands. Audio buffers stay in memory; nothing here writes audio to disk.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use plinth_asr::packs::{self, ModelFile};
use plinth_asr::{sanitize_hotwords, AsrError, ModelPaths, SessionOptions, SpeechRecognizer, TinyAsrRecognizer};
use plinth_core::msg::Code;
use plinth_engines::download::{DownloadRequest as AssetDownload, Downloader, RuntimeDownloader};
use plinth_engines::NoProgress;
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

/// App-level speech recognition service, created once with the data folder (`<data>/speech`).
pub struct AsrService {
    dir: PathBuf,
    ready: Mutex<Option<Arc<dyn SpeechRecognizer>>>,
    preparing: Mutex<()>,
    seq: AtomicU64,
    dictations: Mutex<HashMap<String, mpsc::Sender<DictationMsg>>>,
}

enum DictationMsg {
    Audio(Vec<f32>),
    Stop(tokio::sync::oneshot::Sender<Result<String, AsrError>>),
    Cancel,
}

impl AsrService {
    pub fn new(dir: PathBuf) -> Self {
        AsrService {
            dir,
            ready: Mutex::new(None),
            preparing: Mutex::new(()),
            seq: AtomicU64::new(0),
            dictations: Mutex::new(HashMap::new()),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Download/unpack the pinned packs on first use and return the ready recognizer. Blocking: call from a
    /// blocking thread or a worker, never directly on an async runtime thread.
    pub fn ensure_ready(&self, settings: &Settings) -> Result<Arc<dyn SpeechRecognizer>, AsrError> {
        if let Some(engine) = self.ready.lock().unwrap_or_else(|p| p.into_inner()).clone() {
            return Ok(engine);
        }
        let _guard = self.preparing.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(engine) = self.ready.lock().unwrap_or_else(|p| p.into_inner()).clone() {
            return Ok(engine);
        }
        let models_dir = self.dir.join("models");
        let packs_dir = self.dir.join("packs");
        std::fs::create_dir_all(&models_dir).map_err(|e| AsrError::Model(format!("{}: {e}", models_dir.display())))?;
        std::fs::create_dir_all(&packs_dir).map_err(|e| AsrError::Model(format!("{}: {e}", packs_dir.display())))?;

        // Missing files only: keep one downloader for the whole first-use set.
        let mut downloader: Option<RuntimeDownloader> = None;
        for file in packs::REQUIRED {
            let unpacked = models_dir.join(file.unpacked_name);
            if packs::is_unpacked(&unpacked, &file) {
                continue;
            }
            let compressed = packs_dir.join(file.compressed_name);
            if !is_verified_compressed(&compressed, &file) {
                let _ = std::fs::remove_file(&compressed);
                let dl = match downloader.as_ref() {
                    Some(d) => d,
                    None => {
                        let mut cfg = DownloaderConfig::from_settings(settings);
                        cfg.retries_per_endpoint = 1;
                        cfg.http.connect_timeout = Duration::from_secs(15);
                        cfg.http.read_timeout = Duration::from_secs(60);
                        let root = self.dir.join("download-root");
                        let d = RuntimeDownloader::with_config(root, cfg)
                            .map_err(|e| AsrError::Model(format!("could not start the model downloader: {e}")))?;
                        downloader.insert(d)
                    }
                };
                let endpoints: Vec<String> = if settings.endpoints.is_empty() {
                    plinth_runtime::settings::DEFAULT_ENDPOINTS.iter().map(|s| s.to_string()).collect()
                } else {
                    settings.endpoints.clone()
                };
                let urls: Vec<String> = endpoints.iter().map(|ep| file.url(ep)).collect();
                let req = AssetDownload {
                    urls,
                    dest: compressed.clone(),
                    expected_sha256: file.compressed_sha256.to_string(),
                    expected_size: file.compressed_size,
                };
                dl.download(&req, &NoProgress).map_err(|e| {
                    AsrError::Model(format!("{}: {e}", file.compressed_name))
                })?;
            }
            if let Err(e) = packs::unpack_pack(&compressed, &unpacked, &file) {
                // The gzip was verified, so an unpack error means the archive is unusable; do not keep it for a retry.
                let _ = std::fs::remove_file(&compressed);
                return Err(AsrError::Model(format!("{}: {e}", file.unpacked_name)));
            }
            let _ = std::fs::remove_file(&compressed);
        }

        let paths = ModelPaths {
            zh: models_dir.join(packs::ZH.unpacked_name),
            en: models_dir.join(packs::EN.unpacked_name),
            vad: models_dir.join(packs::VAD.unpacked_name),
            tinylid: models_dir.join(packs::TINYLID.unpacked_name),
        };
        let engine: Arc<dyn SpeechRecognizer> = Arc::new(TinyAsrRecognizer::new(paths, ASR_THREADS));
        *self.ready.lock().unwrap_or_else(|p| p.into_inner()) = Some(engine.clone());
        Ok(engine)
    }

    fn next_id(&self) -> String {
        format!("asr-{}", self.seq.fetch_add(1, Ordering::SeqCst) + 1)
    }
}

fn is_verified_compressed(path: &Path, file: &ModelFile) -> bool {
    let Ok(meta) = std::fs::metadata(path) else { return false };
    if !meta.is_file() || meta.len() != file.compressed_size {
        return false;
    }
    packs::sha256_file(path).is_ok_and(|hash| hash.eq_ignore_ascii_case(file.compressed_sha256))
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

/// Start a chat dictation session. Waits until the pinned packs are present (downloaded on first use).
#[tauri::command]
pub async fn asr_dictation_start(handle: AppHandle, app: A<'_>) -> R<Value> {
    let app = app.inner().clone();
    let settings = app.settings();
    let engine_app = app.clone();
    let engine = tokio::task::spawn_blocking(move || engine_app.asr.ensure_ready(&settings))
        .await
        .map_err(coded_detail)?
        .map_err(coded_detail)?;
    let hotwords = collect_hotwords(&app).await;
    let id = app.asr.next_id();
    let (tx, rx) = mpsc::channel::<DictationMsg>();
    app.asr.dictations.lock().unwrap_or_else(|p| p.into_inner()).insert(id.clone(), tx.clone());
    let worker_id = id.clone();
    let handle_worker = handle.clone();
    std::thread::Builder::new()
        .name("plinth-asr-dictation".into())
        .spawn(move || {
            let mut session = match engine.start_session(SessionOptions { hotwords, beam: 4 }) {
                Ok(s) => s,
                Err(e) => {
                    // Keep the channel alive so stop reports the same error instead of "session not found".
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
                            None => session.finish().and_then(|text| Ok(text)),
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
        })
        .map_err(|e| coded_detail(format!("could not start the dictation worker: {e}")))?;
    Ok(json!({ "id": id }))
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
    let sender = app.asr.dictations.lock().unwrap_or_else(|p| p.into_inner()).get(&req.id).cloned();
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
    let sender = app.asr.dictations.lock().unwrap_or_else(|p| p.into_inner()).remove(&req.id);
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

/// Cancel and discard a dictation without a final pass.
#[tauri::command]
pub async fn asr_dictation_cancel(app: A<'_>, req: AsrIdReq) -> R<Value> {
    if !valid_id(&req.id) {
        return Err(coded_detail("invalid dictation id"));
    }
    if let Some(sender) = app.asr.dictations.lock().unwrap_or_else(|p| p.into_inner()).remove(&req.id) {
        let _ = sender.send(DictationMsg::Cancel);
    }
    Ok(json!({ "ok": true }))
}

/// State of the local speech packs (for tests/diagnostics; never triggers a download).
#[tauri::command]
pub fn asr_status(app: A<'_>) -> Value {
    let models = app.asr.dir().join("models");
    let present = packs::REQUIRED.iter().all(|f| packs::is_unpacked(&models.join(f.unpacked_name), f));
    json!({ "ready": present, "languages": ["zh", "en"], "packs": packs::REQUIRED.iter().map(|f| f.unpacked_name).collect::<Vec<_>>() })
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    #[ignore = "downloads the pinned ~76 MB packs from the configured mirror"]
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
