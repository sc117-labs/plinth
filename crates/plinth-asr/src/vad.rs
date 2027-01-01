//! Silero VAD (the ONNX file TinyASR ships) behind a small streaming interface.
//!
//! Chat dictation lets the recognizer decide when speech ends. Plinth Live receives audio in one-second units and
//! has no VAD of its own, so its segmenter runs this detector over those units and cuts an utterance after a short
//! silence. The detector is independent of the recognizer implementation.

use crate::AsrError;

/// Samples per Silero chunk at 16 kHz (32 ms).
pub const VAD_CHUNK: usize = 512;
/// Speech probability at or above this starts speech (same threshold as TinyASR / tinylid).
pub const VAD_ON: f32 = 0.5;
/// Speech probability at or below this counts as quiet once speech has started.
pub const VAD_OFF: f32 = 0.35;

pub struct SpeechDetector {
    vad: tinyasr::Vad,
    state: tinyasr::VadState,
    carry: Vec<f32>,
}

impl SpeechDetector {
    /// Load Silero VAD from `silero_vad.onnx` bytes (v5 or v6, the same file the recognizer uses).
    pub fn from_onnx(bytes: &[u8]) -> Result<Self, AsrError> {
        let vad = tinyasr::Vad::from_onnx(bytes).map_err(|e| AsrError::Model(format!("silero_vad.onnx: {e}")))?;
        Ok(SpeechDetector { vad, state: tinyasr::VadState::new(), carry: Vec::new() })
    }

    /// Probability for exactly one 512-sample chunk.
    pub fn chunk(&mut self, pcm: &[f32]) -> f32 {
        assert_eq!(pcm.len(), VAD_CHUNK, "VAD chunks are 512 samples");
        self.vad.chunk(&mut self.state, pcm)
    }

    /// Probabilities for every complete 512-sample chunk in `pcm`; the unused tail waits for the next call.
    pub fn push(&mut self, pcm: &[f32]) -> Vec<f32> {
        self.carry.extend_from_slice(pcm);
        let full = self.carry.len() / VAD_CHUNK * VAD_CHUNK;
        let mut out = Vec::with_capacity(full / VAD_CHUNK);
        let (vad, state) = (&self.vad, &mut self.state);
        for block in self.carry[..full].chunks_exact(VAD_CHUNK) {
            out.push(vad.chunk(state, block));
        }
        self.carry.drain(..full);
        out
    }

    /// Drop buffered samples and the recurrent state (between calls or after discarded audio).
    pub fn reset(&mut self) {
        self.state = tinyasr::VadState::new();
        self.carry.clear();
    }
}
