//! TinyASR behind the [`SpeechRecognizer`] seam.
//!
//! One model pack is loaded per language the first time a sentence in that language is heard. The loaded
//! [`tinyasr::Models`] values live for the process (they are read-only and shared by every session), so a lease is
//! leaked once per pack: at most two small packs (~100 MB working set total) and no unsafe code.
//!
//! Language is chosen by tinylid from the opening speech, so dictation works in Chinese and English without a manual
//! switch. Audio is buffered only until that choice is made; then it flows through TinyASR's streaming `Session`
//! (partial text while speaking) and its `finish()` full-context pass (the final text on stop). Nothing here touches
//! the disk.

use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use tinyasr::lid;
use tinyasr::{Event, Models, Options, Session, Vad, VadState, Word};

use crate::{AsrError, RecognizerSession, SessionOptions, SpeechRecognizer, HOTWORD_SCORE, SAMPLE_RATE};

/// Unpacked model files on disk (downloaded and verified by the caller).
#[derive(Clone, Debug)]
pub struct ModelPaths {
    pub zh: PathBuf,
    pub en: PathBuf,
    pub vad: PathBuf,
    pub tinylid: PathBuf,
}

impl ModelPaths {
    pub fn pack_path(&self, lang: &str) -> Option<&PathBuf> {
        match lang {
            "zh" => Some(&self.zh),
            "en" => Some(&self.en),
            _ => None,
        }
    }
}

struct Loaded {
    lid: Option<&'static lid::Model>,
    vad: Option<&'static Vad>,
    zh: Option<&'static Models>,
    en: Option<&'static Models>,
}

struct Inner {
    paths: ModelPaths,
    threads: usize,
    loaded: Mutex<Loaded>,
}

impl Inner {
    fn lid(&self) -> Result<&'static lid::Model, AsrError> {
        let mut loaded = self.loaded.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(l) = loaded.lid {
            return Ok(l);
        }
        let bytes = fs::read(&self.paths.tinylid).map_err(|e| AsrError::Model(format!("tinylid.bin: {e}")))?;
        let vad_bytes = fs::read(&self.paths.vad).map_err(|e| AsrError::Model(format!("silero_vad.onnx: {e}")))?;
        let mut model = lid::Model::from_bytes(&bytes).map_err(|e| AsrError::Model(format!("tinylid.bin: {e}")))?;
        model.set_threads(self.threads);
        model.set_vad(&vad_bytes).map_err(|e| AsrError::Model(format!("silero_vad.onnx: {e}")))?;
        let leaked: &'static lid::Model = Box::leak(Box::new(model));
        loaded.lid = Some(leaked);
        Ok(leaked)
    }

    fn vad(&self) -> Result<&'static Vad, AsrError> {
        let mut loaded = self.loaded.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(v) = loaded.vad {
            return Ok(v);
        }
        let bytes = fs::read(&self.paths.vad).map_err(|e| AsrError::Model(format!("silero_vad.onnx: {e}")))?;
        let vad = Vad::from_onnx(&bytes).map_err(|e| AsrError::Model(format!("silero_vad.onnx: {e}")))?;
        let leaked: &'static Vad = Box::leak(Box::new(vad));
        loaded.vad = Some(leaked);
        Ok(leaked)
    }

    fn pack(&self, lang: &str) -> Result<&'static Models, AsrError> {
        let mut loaded = self.loaded.lock().unwrap_or_else(|p| p.into_inner());
        let slot = match lang {
            "zh" => &mut loaded.zh,
            "en" => &mut loaded.en,
            other => return Err(AsrError::Backend(format!("language not supported: {other}"))),
        };
        if let Some(m) = *slot {
            return Ok(m);
        }
        let path = self.paths.pack_path(lang).ok_or_else(|| AsrError::Backend(format!("no pack for {lang}")))?;
        let mut models = Models::load_file(path, &self.paths.vad).map_err(|e| AsrError::Model(format!("{}: {e}", path.display())))?;
        models.set_threads(self.threads);
        // Validate the language code now instead of at the first session.
        if !models.langs().iter().any(|l| l.eq_ignore_ascii_case(lang) || l.split(['-', '_']).next().is_some_and(|b| b.eq_ignore_ascii_case(lang))) {
            return Err(AsrError::Model(format!("{} has no language {lang}", path.display())));
        }
        let leaked: &'static Models = Box::leak(Box::new(models));
        *slot = Some(leaked);
        Ok(leaked)
    }
}

/// TinyASR recognizer. Cloneable and thread-safe: one instance can serve chat dictation and Live at once.
#[derive(Clone)]
pub struct TinyAsrRecognizer {
    inner: Arc<Inner>,
}

impl TinyAsrRecognizer {
    pub fn new(paths: ModelPaths, threads: usize) -> Self {
        TinyAsrRecognizer { inner: Arc::new(Inner { paths, threads: threads.max(1), loaded: Mutex::new(Loaded { lid: None, vad: None, zh: None, en: None }) }) }
    }
}

impl SpeechRecognizer for TinyAsrRecognizer {
    fn name(&self) -> &'static str {
        "tinyasr"
    }

    fn supported_languages(&self) -> &'static [&'static str] {
        &["zh", "en"]
    }

    fn start_session(&self, options: SessionOptions) -> Result<Box<dyn RecognizerSession>, AsrError> {
        // Load the small routing pieces now so a missing/corrupt file fails at start instead of mid-sentence.
        let lid = self.inner.lid()?;
        let vad = self.inner.vad()?;
        Ok(Box::new(TinyAsrSession {
            inner: self.inner.clone(),
            hotwords: crate::sanitize_hotwords(&options.hotwords),
            beam: options.beam.max(1),
            lid,
            vad,
            stage: Stage::Detect(DetectState::new()),
        }))
    }
}

struct DetectState {
    audio: Vec<f32>,
    vad_state: VadState,
    carry: Vec<f32>,
    speech_chunks: usize,
}

impl DetectState {
    fn new() -> Self {
        DetectState { audio: Vec::new(), vad_state: VadState::new(), carry: Vec::new(), speech_chunks: 0 }
    }
}

struct Streaming {
    lang: &'static str,
    session: Session<'static>,
    committed: Vec<Word>,
    open: Vec<Word>,
    tail: Vec<Word>,
    last_partial: String,
}

enum Stage {
    Detect(DetectState),
    Stream(Streaming),
    Done,
}

struct TinyAsrSession {
    inner: Arc<Inner>,
    hotwords: Vec<String>,
    beam: usize,
    lid: &'static lid::Model,
    vad: &'static Vad,
    stage: Stage,
}

const VAD_ON: f32 = 0.5;
/// Speech chunks of 32 ms that trigger language detection even before a full second has arrived (~0.64 s speech).
const DETECT_SPEECH_CHUNKS: usize = 20;
/// With at least this much audio and some speech, detect early enough for partial text to appear quickly.
const DETECT_MIN_SAMPLES: usize = SAMPLE_RATE as usize; // 1.0 s
const DETECT_MIN_CHUNKS: usize = 6; // 192 ms of voiced audio

impl TinyAsrSession {
    fn lang_static(&self, lang: &str) -> Result<&'static str, AsrError> {
        match lang {
            "zh" => Ok("zh"),
            "en" => Ok("en"),
            other => Err(AsrError::Backend(format!("language not supported: {other}"))),
        }
    }

    /// Turn the buffered opening into a streaming session. `force` is used by `finish()` so even a very short
    /// utterance (or one below the streaming detection threshold) gets recognized once the speaker stops.
    fn start_stream(&mut self, force: bool) -> Result<Option<String>, AsrError> {
        let Stage::Detect(d) = &mut self.stage else { return Ok(None) };
        let audio = std::mem::take(&mut d.audio);
        d.carry.clear();
        if audio.is_empty() {
            return Ok(None);
        }
        // Only packs whose file is present can be picked. On first use the preferred-language pack may be ready
        // before the other one arrives: then the opening audio is recognized in that language, and later sessions
        // auto-detect again once the second pack's atomic unpack has landed.
        let candidates: Vec<&str> = ["zh", "en"].into_iter().filter(|code| self.inner.paths.pack_path(code).is_some_and(|p| p.is_file())).collect();
        if candidates.is_empty() {
            return Err(AsrError::Model("no speech language packs are installed".into()));
        }
        let fallback = candidates[0];
        let detected = if candidates.len() == 1 { Some((fallback.to_string(), 1.0)) } else { self.lid.detect(&audio, &candidates) };
        let lang = match detected {
            Some((code, _p)) if candidates.iter().any(|c| *c == code) => self.lang_static(&code)?,
            Some(_) => self.lang_static(fallback)?,
            None if force && d.speech_chunks > 0 => self.lang_static(fallback)?,
            None if force => {
                // Silence: nothing to transcribe, and no reason to load a pack.
                self.stage = Stage::Done;
                return Ok(None);
            }
            None => {
                // Not enough certainty yet: keep the audio (bounded) and wait for more.
                if let Stage::Detect(d) = &mut self.stage {
                    d.audio = audio;
                }
                return Ok(None);
            }
        };
        let model = self.inner.pack(lang)?;
        let mut session = Session::new(model, lang, Options { beam: self.beam, ..Default::default() }).map_err(AsrError::Backend)?;
        if !self.hotwords.is_empty() {
            let refs: Vec<&str> = self.hotwords.iter().map(|s| s.as_str()).collect();
            session.set_context_phrases(&refs, HOTWORD_SCORE);
        }
        let mut streaming = Streaming {
            lang,
            session,
            committed: Vec::new(),
            open: Vec::new(),
            tail: Vec::new(),
            last_partial: String::new(),
        };
        // Push everything heard so far in one go; the streaming session frames it internally.
        let events = streaming.session.push(&audio);
        apply_events(&mut streaming, events);
        let partial = partial_text(&streaming);
        streaming.last_partial = partial.clone();
        self.stage = Stage::Stream(streaming);
        Ok((!partial.is_empty()).then_some(partial))
    }

    fn push_stream(&mut self, pcm: &[f32]) -> Result<Option<String>, AsrError> {
        let Stage::Stream(s) = &mut self.stage else { return Ok(None) };
        let events = s.session.push(pcm);
        apply_events(s, events);
        let text = partial_text(s);
        if text != s.last_partial {
            s.last_partial = text.clone();
            Ok((!text.is_empty()).then_some(text))
        } else {
            Ok(None)
        }
    }

    fn finish_stream(&mut self) -> Result<String, AsrError> {
        let Stage::Stream(s) = &mut self.stage else { return Ok(String::new()) };
        let events = s.session.finish();
        apply_events(s, events);
        let mut text = join_words(&s.committed);
        if text.is_empty() {
            text = partial_text(s);
        }
        // Keep the model reference alive until the session is dropped, then release the pack lease to the cache.
        let lang = s.lang;
        self.stage = Stage::Done;
        let _ = lang;
        Ok(text.trim().to_string())
    }
}

fn apply_events(s: &mut Streaming, events: Vec<Event>) {
    for e in events {
        match e {
            Event::Commit(ws) => {
                s.committed.extend(ws);
                s.open.clear();
                s.tail.clear();
            }
            Event::Replace(ws) => {
                s.committed = ws;
                s.open.clear();
                s.tail.clear();
            }
            Event::Partial { open, tail } => {
                s.open = open;
                s.tail = tail;
            }
            Event::Eou { .. } => {}
        }
    }
}

fn partial_text(s: &Streaming) -> String {
    let mut all = Vec::with_capacity(s.committed.len() + s.open.len() + s.tail.len());
    all.extend(s.committed.iter().cloned());
    all.extend(s.open.iter().cloned());
    all.extend(s.tail.iter().cloned());
    join_words(&all).trim().to_string()
}

/// Join TinyASR words: `join` means written without a space before (Chinese characters, punctuation).
pub fn join_words(words: &[Word]) -> String {
    let mut out = String::new();
    for (i, w) in words.iter().enumerate() {
        if i > 0 && !w.join {
            out.push(' ');
        }
        out.push_str(&w.text);
    }
    out
}

impl RecognizerSession for TinyAsrSession {
    fn push(&mut self, pcm: &[f32]) -> Result<Option<String>, AsrError> {
        if pcm.is_empty() {
            return Ok(None);
        }
        match &mut self.stage {
            Stage::Done => Ok(None),
            Stage::Stream(_) => self.push_stream(pcm),
            Stage::Detect(_) => {
                let mut detect_now = false;
                if let Stage::Detect(d) = &mut self.stage {
                    d.audio.extend_from_slice(pcm);
                    // VAD runs on whole 512-sample chunks; the tail waits for the next push.
                    let vad = self.vad;
                    let (chunks, state) = (&mut d.carry, &mut d.vad_state);
                    let mut carry = std::mem::take(chunks);
                    carry.extend_from_slice(pcm);
                    const VAD_CHUNK: usize = 512;
                    let full = carry.len() / VAD_CHUNK * VAD_CHUNK;
                    for chunk in carry[..full].chunks_exact(VAD_CHUNK) {
                        let p = vad.chunk(state, chunk);
                        if p > VAD_ON {
                            d.speech_chunks += 1;
                        }
                    }
                    let rest = carry.split_off(full);
                    *chunks = rest;
                    detect_now = d.speech_chunks >= DETECT_SPEECH_CHUNKS
                        || (d.audio.len() >= DETECT_MIN_SAMPLES && d.speech_chunks >= DETECT_MIN_CHUNKS);
                    // Bound silence before the first sound: keep ~3 s around, VAD state keeps its context.
                    if !detect_now && d.speech_chunks == 0 && d.audio.len() > 3 * SAMPLE_RATE as usize {
                        let drop = d.audio.len() - 2 * SAMPLE_RATE as usize;
                        d.audio.drain(..drop);
                    }
                }
                if detect_now {
                    self.start_stream(false)
                } else {
                    Ok(None)
                }
            }
        }
    }

    fn finish(&mut self) -> Result<String, AsrError> {
        match &mut self.stage {
            Stage::Done => Ok(String::new()),
            Stage::Stream(_) => self.finish_stream(),
            Stage::Detect(_) => {
                self.start_stream(true)?;
                match self.stage {
                    Stage::Stream(_) => self.finish_stream(),
                    _ => Ok(String::new()),
                }
            }
        }
    }

    fn cancel(&mut self) {
        self.stage = Stage::Done;
    }

    fn language(&self) -> Option<&str> {
        match &self.stage {
            Stage::Stream(s) => Some(s.lang),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn join_words_respects_the_join_flag() {
        let w = |text: &str, join: bool| Word { text: text.into(), start: 0.0, end: 0.0, join };
        let words = vec![
            w("请把", false),
            w("Plinth", false),
            w("的", true),
            w("GitHub", false),
            w("仓库", true),
            w("里", true),
            w("，", true),
        ];
        assert_eq!(join_words(&words), "请把 Plinth的 GitHub仓库里，");
    }
}
