//! Live user-speech captions and transcript for the rollover recap.
//!
//! Live has no VAD of its own: its page sends one-second microphone units. This worker runs the shared Silero VAD
//! (`plinth_asr::SpeechDetector`) over those units to cut an utterance after a short silence, feeds the speech to
//! the shared recognizer for partial captions while the user talks, and runs the final full-context pass on the
//! last pause. Audio lives only in memory here and in the recognizer.
//!
//! The model's own voice is never transcribed: the page marks units sent while its Web Audio playback is active,
//! and `response.spoken.delta` events also keep an estimated audible-until window in the backend as a fallback.
//! While the model speaks, units are dropped and an open user utterance is finalized first.

use std::collections::VecDeque;
use std::fs;
use std::path::PathBuf;
use std::sync::{mpsc, Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use plinth_asr::packs;
use plinth_asr::{sanitize_hotwords, SessionOptions, SpeechDetector, SpeechRecognizer};
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter};

use super::super::state::App;

/// 512 samples of silence at 32 ms each = 448 ms, the same pause TinyASR waits for after speech.
const END_SILENCE_FRAMES: usize = 14;
/// 5 voiced frames (~160 ms) before a sound is taken as speech and a recognizer session starts.
const MIN_SPEECH_FRAMES: usize = 5;
/// 8 frames (~256 ms) kept before speech onset so the first word has its consonant and lead-in.
const PRE_ROLL_FRAMES: usize = 8;
/// Cut very long monologues so the session stays bounded; the next frames start a new utterance.
const MAX_UTTERANCE_FRAMES: usize = 30 * 1000 / 32;
const VAD_CHUNK: usize = plinth_asr::VAD_CHUNK;
const VAD_ON: f32 = plinth_asr::VAD_ON;
const VAD_OFF: f32 = plinth_asr::VAD_OFF;

enum Msg {
    Audio(Vec<f32>),
    Flush(Option<tokio::sync::oneshot::Sender<()>>),
    Stop,
}

/// Bridge between the Live audio/event loop and its speech worker.
pub struct SpeechBridge {
    tx: Mutex<Option<mpsc::Sender<Msg>>>,
    playback_until: Mutex<Option<Instant>>,
    app: Mutex<Option<Weak<App>>>,
    prep_id: Mutex<Option<String>>,
}

impl Default for SpeechBridge {
    fn default() -> Self {
        Self::new()
    }
}

impl SpeechBridge {
    pub fn new() -> Self {
        SpeechBridge { tx: Mutex::new(None), playback_until: Mutex::new(None), app: Mutex::new(None), prep_id: Mutex::new(None) }
    }

    /// Start the speech worker for one Live call. It prepares/downloads the pinned packs on first use; if that
    /// fails, Live continues without captions and a warning is logged.
    pub fn start(&self, app: &Arc<App>, handle: &AppHandle, gen: u64, conversation_id: &str, root: PathBuf) {
        self.stop();
        *self.playback_until.lock().unwrap_or_else(|p| p.into_inner()) = None;
        if cfg!(test) && std::env::var_os("PLINTH_ASR_TEST_MODELS").is_none() {
            let _ = (app, handle, gen, conversation_id, root);
            return;
        }
        let prep_id = format!("live-speech-{gen}");
        *self.prep_id.lock().unwrap_or_else(|p| p.into_inner()) = Some(prep_id.clone());
        *self.app.lock().unwrap_or_else(|p| p.into_inner()) = Some(Arc::downgrade(app));
        let (tx, rx) = mpsc::channel();
        *self.tx.lock().unwrap_or_else(|p| p.into_inner()) = Some(tx);
        let (app, handle, cid) = (app.clone(), handle.clone(), conversation_id.to_string());
        let _ = std::thread::Builder::new().name("plinth-live-speech".into()).spawn(move || {
            worker_main(app, handle, gen, cid, root, prep_id, rx);
        });
    }

    /// Stop the worker, cancel an in-flight first-use pack preparation (partial files stay for retry),
    /// and forget any playback estimate.
    pub fn stop(&self) {
        *self.playback_until.lock().unwrap_or_else(|p| p.into_inner()) = None;
        if let Some(id) = self.prep_id.lock().unwrap_or_else(|p| p.into_inner()).take() {
            if let Some(app) = self.app.lock().unwrap_or_else(|p| p.into_inner()).take().and_then(|w| w.upgrade()) {
                app.asr.cancel_live_prep(&id);
            }
        }
        if let Some(tx) = self.tx.lock().unwrap_or_else(|p| p.into_inner()).take() {
            let _ = tx.send(Msg::Stop);
        }
    }

    pub fn on_barge_in(&self) {
        *self.playback_until.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }

    /// True while the model's own TTS audio is estimated to still be playing.
    pub fn is_audible(&self) -> bool {
        let mut g = self.playback_until.lock().unwrap_or_else(|p| p.into_inner());
        match *g {
            Some(t) if t > Instant::now() => true,
            Some(_) => {
                *g = None;
                false
            }
            None => false,
        }
    }

    /// Track model speech from server events; the first audible chunk finalizes any open user utterance.
    pub fn on_server_event(&self, event: &Value) {
        if event["type"].as_str() != Some("response.spoken.delta") {
            return;
        }
        let audio = event["audio"].as_str().unwrap_or("");
        let has_text = event["steps"].as_array().is_some_and(|steps| steps.iter().any(|s| s["text"].as_str().is_some_and(|t| !t.is_empty())));
        if audio.is_empty() && !has_text {
            return;
        }
        let duration = if !audio.is_empty() {
            // Base64 characters -> bytes (3/4) -> 24 kHz float32 samples -> seconds, plus a small playback margin.
            (audio.len() as f64 * 0.75 / (4.0 * 24_000.0)).clamp(0.05, 30.0)
        } else {
            0.6
        };
        let was = self.is_audible();
        let now = Instant::now();
        {
            let mut g = self.playback_until.lock().unwrap_or_else(|p| p.into_inner());
            let start = g.filter(|t| *t > now).unwrap_or(now);
            // One margin per turn (receiver latency); consecutive chunks in the same turn add audio time only.
            let margin = if was { 0.03 } else { 0.15 };
            *g = Some(start + Duration::from_secs_f64(duration + margin));
        }
        if !was {
            self.flush(None);
        }
    }

    /// Feed one user audio unit unless the model is speaking; audio from the model's voice is dropped.
    pub fn audio(&self, pcm: Vec<f32>, model_speaking: bool) {
        if model_speaking || self.is_audible() {
            self.flush(None);
            return;
        }
        if let Some(tx) = self.tx.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
            let _ = tx.send(Msg::Audio(pcm));
        }
    }

    fn flush(&self, ack: Option<tokio::sync::oneshot::Sender<()>>) {
        if let Some(tx) = self.tx.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
            let _ = tx.send(Msg::Flush(ack));
        }
    }

    /// Finalize an open utterance and wait briefly (used before a context_full recap is built).
    pub async fn flush_and_wait(&self, timeout: Duration) {
        let tx = self.tx.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let Some(tx) = tx else { return };
        let (ack_tx, ack_rx) = tokio::sync::oneshot::channel();
        if tx.send(Msg::Flush(Some(ack_tx))).is_err() {
            return;
        }
        let _ = tokio::time::timeout(timeout, ack_rx).await;
    }

    /// Finalize the open utterance while the generation is still current, then stop the worker (call end).
    pub async fn stop_and_wait(&self, timeout: Duration) {
        self.flush_and_wait(timeout).await;
        self.stop();
    }
}

fn worker_main(app: Arc<App>, handle: AppHandle, gen: u64, conversation_id: String, root: PathBuf, prep_id: String, rx: mpsc::Receiver<Msg>) {
    let settings = app.settings();
    let engine = match app.asr.prepare_live(&handle, &prep_id, &settings) {
        Ok(e) => e,
        Err(plinth_asr::AsrError::Cancelled) => return,
        Err(e) => {
            app.log(&handle, "warn", "live", format!("Live user captions are unavailable: {e}"));
            return;
        }
    };
    let vad_path = app.asr.dir().join("models").join(packs::VAD.unpacked_name);
    let vad_bytes = match fs::read(&vad_path) {
        Ok(b) => b,
        Err(e) => {
            app.log(&handle, "warn", "live", format!("Live user captions could not read {}: {e}", vad_path.display()));
            return;
        }
    };
    let detector = match SpeechDetector::from_onnx(&vad_bytes) {
        Ok(d) => d,
        Err(e) => {
            app.log(&handle, "warn", "live", format!("Live user captions could not load Silero VAD: {e}"));
            return;
        }
    };
    let hotwords = sanitize_hotwords(&super::super::asr::hotwords_for_root(&root));
    let mut worker = Worker {
        app,
        handle,
        gen,
        conversation_id,
        engine,
        detector,
        hotwords,
        carry: Vec::new(),
        pre_roll: VecDeque::new(),
        candidate: Vec::new(),
        voiced: 0,
        quiet: 0,
        frames: 0,
        session: None,
        last_partial: String::new(),
    };
    loop {
        match rx.recv() {
            Ok(Msg::Audio(pcm)) => worker.audio(&pcm),
            Ok(Msg::Flush(ack)) => {
                worker.finish_current();
                if let Some(ack) = ack {
                    let _ = ack.send(());
                }
            }
            Ok(Msg::Stop) => {
                worker.finish_current();
                break;
            }
            Err(_) => {
                worker.finish_current();
                break;
            }
        }
    }
}

struct Worker {
    app: Arc<App>,
    handle: AppHandle,
    gen: u64,
    conversation_id: String,
    engine: Arc<dyn SpeechRecognizer>,
    detector: SpeechDetector,
    hotwords: Vec<String>,
    carry: Vec<f32>,
    pre_roll: VecDeque<Vec<f32>>,
    candidate: Vec<Vec<f32>>,
    voiced: usize,
    quiet: usize,
    frames: usize,
    session: Option<Box<dyn plinth_asr::RecognizerSession>>,
    last_partial: String,
}

impl Worker {
    fn audio(&mut self, pcm: &[f32]) {
        self.carry.extend_from_slice(pcm);
        let full = self.carry.len() / VAD_CHUNK * VAD_CHUNK;
        if full == 0 {
            return;
        }
        let frames: Vec<Vec<f32>> = self.carry[..full].chunks_exact(VAD_CHUNK).map(|c| c.to_vec()).collect();
        self.carry.drain(..full);
        for frame in frames {
            let p = self.detector.chunk(&frame);
            self.step(frame, p);
        }
    }

    fn step(&mut self, frame: Vec<f32>, p: f32) {
        if self.session.is_some() {
            self.frames += 1;
            self.quiet = if p > VAD_OFF { 0 } else { self.quiet + 1 };
            self.push_to_session(&frame);
            if self.session.is_some() && (self.quiet >= END_SILENCE_FRAMES || self.frames >= MAX_UTTERANCE_FRAMES) {
                self.finish_session();
            }
            return;
        }
        if !self.candidate.is_empty() {
            self.candidate.push(frame);
            if p > VAD_OFF {
                self.voiced += 1;
                self.quiet = 0;
            } else {
                self.quiet += 1;
            }
            if self.voiced >= MIN_SPEECH_FRAMES {
                let batch = std::mem::take(&mut self.candidate);
                self.frames = batch.len();
                self.last_partial.clear();
                let started = self.start_session();
                if started {
                    for f in &batch {
                        self.push_to_session(f);
                        if self.session.is_none() {
                            break;
                        }
                    }
                } else {
                    self.reset_utterance();
                }
            } else if self.quiet >= END_SILENCE_FRAMES || self.candidate.len() >= MAX_UTTERANCE_FRAMES {
                self.reset_utterance();
            }
            return;
        }
        if p > VAD_ON {
            self.candidate = self.pre_roll.drain(..).collect();
            self.candidate.push(frame);
            self.voiced = 1;
            self.quiet = 0;
        } else {
            self.pre_roll.push_back(frame);
            while self.pre_roll.len() > PRE_ROLL_FRAMES {
                self.pre_roll.pop_front();
            }
        }
    }

    fn start_session(&mut self) -> bool {
        match self.engine.start_session(SessionOptions { hotwords: self.hotwords.clone(), beam: 4 }) {
            Ok(s) => {
                self.session = Some(s);
                true
            }
            Err(e) => {
                self.warn(format!("Live caption session could not start: {e}"));
                false
            }
        }
    }

    fn push_to_session(&mut self, frame: &[f32]) {
        let result = self.session.as_mut().map(|s| s.push(frame));
        match result {
            Some(Ok(Some(text))) => {
                if text != self.last_partial {
                    self.last_partial = text.clone();
                    self.emit_transcript(&text, false);
                }
            }
            Some(Ok(None)) => {}
            Some(Err(e)) => {
                self.warn(format!("Live caption pass failed: {e}"));
                self.session = None;
                self.reset_utterance();
            }
            None => {}
        }
    }

    fn finish_current(&mut self) {
        if self.session.is_some() {
            self.finish_session();
        } else {
            self.reset_utterance();
        }
    }

    fn finish_session(&mut self) {
        let Some(mut session) = self.session.take() else { return };
        match session.finish() {
            Ok(text) => {
                let text = text.trim().to_string();
                if !text.is_empty() {
                    self.emit_transcript(&text, true);
                    if self.app.live.gen.load(std::sync::atomic::Ordering::SeqCst) == self.gen {
                        super::note_recent_user(&self.app, &text);
                        super::conversation::append_entry(&self.app, &self.conversation_id, "user", &text, None, None);
                        let (a, h, g, t) = (self.app.clone(), self.handle.clone(), self.gen, text.clone());
                        tauri::async_runtime::spawn(async move { super::cua::bridge::on_voice_final(&a, &h, g, &t).await; });
                    }
                }
            }
            Err(e) => self.warn(format!("Live caption final pass failed: {e}")),
        }
        self.reset_utterance();
    }

    fn reset_utterance(&mut self) {
        if let Some(session) = self.session.take() {
            let mut session = session;
            session.cancel();
        }
        self.candidate.clear();
        self.pre_roll.clear();
        self.voiced = 0;
        self.quiet = 0;
        self.frames = 0;
        self.last_partial.clear();
    }

    fn warn(&self, text: String) {
        self.app.log(&self.handle, "warn", "live", text);
    }

    fn emit_transcript(&self, text: &str, final_: bool) {
        if self.app.live.gen.load(std::sync::atomic::Ordering::SeqCst) != self.gen {
            return;
        }
        if !final_ {
            super::cua::bridge::on_voice_interim(&self.app, text);
        }
        let _ = self.handle.emit(
            "live://event",
            json!({
                "type": "live.transcript",
                "role": "user",
                "final": final_,
                "text": text,
                "generation": self.gen,
            }),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playback_window_is_reset_by_barge_in_and_expires() {
        let bridge = SpeechBridge::new();
        assert!(!bridge.is_audible());
        let base64_quarter_second = "A".repeat(24_000); // ~18 KB -> ~0.1875 s of 24 kHz float32
        bridge.on_server_event(&json!({"type":"response.spoken.delta","audio": base64_quarter_second}));
        assert!(bridge.is_audible());
        bridge.on_barge_in();
        assert!(!bridge.is_audible());
        *bridge.playback_until.lock().unwrap() = Some(Instant::now() - Duration::from_millis(1));
        assert!(!bridge.is_audible());
    }

    fn read_wav_16k_mono(path: &std::path::Path) -> Vec<f32> {
        let b = fs::read(path).expect("wav");
        assert_eq!(&b[0..4], b"RIFF");
        let mut pos = 12usize;
        let (mut rate, mut bits, mut channels, mut data) = (0u32, 0u16, 0u16, &b[0..0]);
        while pos + 8 <= b.len() {
            let len = u32::from_le_bytes(b[pos + 4..pos + 8].try_into().unwrap()) as usize;
            let start = pos + 8;
            match &b[pos..pos + 4] {
                b"fmt " => {
                    channels = u16::from_le_bytes(b[start + 2..start + 4].try_into().unwrap());
                    rate = u32::from_le_bytes(b[start + 4..start + 8].try_into().unwrap());
                    bits = u16::from_le_bytes(b[start + 14..start + 16].try_into().unwrap());
                }
                b"data" => {
                    data = &b[start..(start + len).min(b.len())];
                    break;
                }
                _ => {}
            }
            pos = start + len + (len & 1);
        }
        assert_eq!((rate, bits, channels), (16000, 16, 1));
        data.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0).collect()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn real_worker_captions_user_speech_and_ignores_model_gated_audio() {
        let Ok(models) = std::env::var("PLINTH_ASR_TEST_MODELS") else {
            eprintln!("skipped: PLINTH_ASR_TEST_MODELS not set");
            return;
        };
        let Ok(wav) = std::env::var("PLINTH_ASR_TEST_WAV") else {
            eprintln!("skipped: PLINTH_ASR_TEST_WAV not set");
            return;
        };
        use tauri::Listener;
        let d = tempfile::tempdir().unwrap();
        let models_src = std::path::PathBuf::from(models);
        let dst = d.path().join("speech/models");
        fs::create_dir_all(&dst).unwrap();
        for f in packs::REQUIRED {
            fs::copy(models_src.join(f.unpacked_name), dst.join(f.unpacked_name)).unwrap();
        }
        let app = Arc::new(App::for_test(d.path()));
        let handle = tauri::Builder::default().any_thread().manage(app.clone()).build(tauri::generate_context!()).expect("handle").handle().clone();
        let events = Arc::new(Mutex::new(Vec::<Value>::new()));
        let sink = events.clone();
        handle.listen("live://event", move |event| {
            if let Ok(v) = serde_json::from_str::<Value>(event.payload()) { sink.lock().unwrap().push(v); }
        });
        app.live.gen.store(1, std::sync::atomic::Ordering::SeqCst);
        super::super::conversation::ensure_doc(&app, "conv-live-asr").unwrap();
        app.live.speech.start(&app, &handle, 1, "conv-live-asr", d.path().join("library"));
        let pcm = read_wav_16k_mono(std::path::Path::new(&wav));

        // 1) An audio unit sent while the page is playing the model's voice never reaches the caption worker.
        app.live.speech.audio(pcm.clone(), true);
        app.live.speech.flush(None);
        // 2) Server speaking events also gate units until barge-in clears playback.
        app.live.speech.on_server_event(&json!({"type":"response.spoken.delta","audio": "A".repeat(24_000)}));
        app.live.speech.audio(pcm.clone(), false);
        tokio::time::sleep(Duration::from_millis(900)).await;
        let doc = super::super::conversation::get(&app, "conv-live-asr").unwrap();
        assert_eq!(doc["entries"].as_array().unwrap().len(), 0, "model speech must not become a user transcript: {doc}");

        // 3) Barge-in clears playback; real user speech is segmented by Silero VAD, streamed and finalized.
        app.live.speech.on_barge_in();
        for chunk in pcm.chunks(16000) {
            app.live.speech.audio(chunk.to_vec(), false);
        }
        app.live.speech.flush(None);
        let mut final_text = String::new();
        for _ in 0..160 {
            tokio::time::sleep(Duration::from_millis(250)).await;
            let doc = super::super::conversation::get(&app, "conv-live-asr").unwrap();
            if let Some(text) = doc["entries"].as_array().and_then(|a| a.iter().find(|e| e["kind"] == "user")).and_then(|e| e["text"].as_str()) {
                final_text = text.to_string();
                break;
            }
        }
        assert!(!final_text.trim().is_empty(), "the user utterance was not appended to the conversation");
        let evs = events.lock().unwrap().clone();
        assert!(evs.iter().any(|e| e["type"] == "live.transcript" && e["role"] == "user" && e["final"] == true && e["text"] == final_text), "{evs:?}");
        assert!(!doc_string(&app).contains("audio_base64"));
        app.live.speech.stop();
    }

    fn doc_string(app: &Arc<App>) -> String {
        super::super::conversation::get(app, "conv-live-asr").unwrap().to_string()
    }
}
