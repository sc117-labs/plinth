//! Shared local speech recognition.
//!
//! Both chat dictation and Plinth Live talk to [`SpeechRecognizer`] only; TinyASR is one implementation
//! ([`TinyAsrRecognizer`]) and can be replaced without touching either feature. Audio is 16 kHz mono f32 in memory:
//! this crate never reads or writes audio files. Model packs are handed in as paths; downloading and unpacking them is
//! the desktop service's job (see [`packs`] for the pins).

pub mod packs;
mod tiny;
mod vad;

use std::fmt;
use std::sync::Arc;

pub const SAMPLE_RATE: u32 = 16_000;
/// TinyASR's documented default for context biasing (`DEFAULT_CONTEXT_SCORE`). Kept at 1.3: higher values start
/// replacing one hotword with another (`Plinth` -> `Claude` at 1.8 in the evaluation).
pub const HOTWORD_SCORE: f32 = 1.3;
/// Upper bound of hotword phrases handed to the recognizer.
pub const MAX_HOTWORDS: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AsrError {
    /// A model file is missing or does not match its pin.
    Model(String),
    /// The recognizer could not load or decode.
    Backend(String),
    Cancelled,
}

impl fmt::Display for AsrError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AsrError::Model(s) => write!(f, "speech model unavailable: {s}"),
            AsrError::Backend(s) => write!(f, "speech recognition failed: {s}"),
            AsrError::Cancelled => write!(f, "speech recognition cancelled"),
        }
    }
}

impl std::error::Error for AsrError {}

/// Settings for one recognition session.
#[derive(Debug, Clone)]
pub struct SessionOptions {
    /// Context phrases from app data (app/engine/tool/model names). Already sanitized by [`sanitize_hotwords`].
    pub hotwords: Vec<String>,
    /// Beam width of the full-context pass (TinyASR default 4; 1 is greedy).
    pub beam: usize,
}

impl Default for SessionOptions {
    fn default() -> Self {
        SessionOptions { hotwords: Vec::new(), beam: 4 }
    }
}

/// One running recognition session (one dictation or one Live utterance stream).
pub trait RecognizerSession {
    /// Feed mono 16 kHz f32 samples. Returns the updated partial text when it changed.
    fn push(&mut self, pcm: &[f32]) -> Result<Option<String>, AsrError>;
    /// End the input and run the final full-context pass; returns the final transcript.
    fn finish(&mut self) -> Result<String, AsrError>;
    /// Drop the session without a final transcript.
    fn cancel(&mut self);
    /// Language picked for this session, once known.
    fn language(&self) -> Option<&str>;
}

/// The replaceable recognizer seam.
pub trait SpeechRecognizer: Send + Sync {
    /// Short name of the implementation (`tinyasr`).
    fn name(&self) -> &'static str;
    /// Language codes this recognizer ships packs for.
    fn supported_languages(&self) -> &'static [&'static str];
    /// Start a session. Loading a language pack may happen on the first audio (or eagerly in an implementation).
    fn start_session(&self, options: SessionOptions) -> Result<Box<dyn RecognizerSession>, AsrError>;
}

/// Clean a hotword list before handing it to a recognizer: trim, drop empties/control characters, bound length,
/// de-duplicate case-insensitively and keep at most [`MAX_HOTWORDS`] phrases.
pub fn sanitize_hotwords(raw: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for item in raw {
        let clean: String = item
            .trim()
            .chars()
            .filter(|c| !c.is_control())
            .take(64)
            .collect::<String>()
            .trim()
            .to_string();
        if clean.chars().count() < 2 {
            continue;
        }
        let key = clean.to_lowercase();
        if seen.insert(key) {
            out.push(clean);
            if out.len() >= MAX_HOTWORDS {
                break;
            }
        }
    }
    out
}

/// Build a recognizer with the default implementation (currently TinyASR).
pub fn tiny_recognizer(paths: tiny::ModelPaths, threads: usize) -> Arc<dyn SpeechRecognizer> {
    Arc::new(TinyAsrRecognizer::new(paths, threads))
}

pub use tiny::{join_words, ModelPaths, TinyAsrRecognizer};
pub use vad::{SpeechDetector, VAD_CHUNK, VAD_OFF, VAD_ON};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotwords_are_trimmed_deduped_and_bounded() {
        let raw = [" Plinth ", "plinth", "GitHub", "", "x", "Claude", "Kiro", "commit", "pull request"];
        let got = sanitize_hotwords(&raw.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(got, ["Plinth", "GitHub", "Claude", "Kiro", "commit", "pull request"]);
        let many: Vec<String> = (0..80).map(|i| format!("tool{i}")).collect();
        assert_eq!(sanitize_hotwords(&many).len(), MAX_HOTWORDS);
    }
}
