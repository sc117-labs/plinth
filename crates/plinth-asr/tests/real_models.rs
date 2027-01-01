//! Manual check against real packs and a WAV file (skipped unless `PLINTH_ASR_TEST_MODELS` and `PLINTH_ASR_TEST_WAV` are set).
//! Example:
//!   PLINTH_ASR_TEST_MODELS=F:/Workspace/plinth-live/tinyasr-eval/models_unpacked \
//!   PLINTH_ASR_TEST_WAV=F:/Workspace/plinth-live/tinyasr-eval/eval-data/zh_mixed_terms_1.wav \
//!   cargo test -p plinth-asr --test real_models -- --nocapture

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use plinth_asr::{ModelPaths, SessionOptions, SpeechRecognizer, TinyAsrRecognizer};

fn read_wav_16k_mono(path: &PathBuf) -> Vec<f32> {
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
    assert_eq!((rate, bits, channels), (16000, 16, 1), "test wav should be 16 kHz mono PCM16");
    data.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0).collect()
}

#[test]
fn real_pack_streams_partials_and_final_text() {
    let Ok(dir) = std::env::var("PLINTH_ASR_TEST_MODELS") else {
        eprintln!("skipped: PLINTH_ASR_TEST_MODELS not set");
        return;
    };
    let Ok(wav) = std::env::var("PLINTH_ASR_TEST_WAV") else {
        eprintln!("skipped: PLINTH_ASR_TEST_WAV not set");
        return;
    };
    let dir = PathBuf::from(dir);
    let paths = ModelPaths {
        zh: dir.join("zh.tzf"),
        en: dir.join("en-es-it-pt.tzf"),
        vad: dir.join("silero_vad.onnx"),
        tinylid: dir.join("tinylid.bin"),
    };
    let engine: Arc<dyn SpeechRecognizer> = Arc::new(TinyAsrRecognizer::new(paths, 4));
    let audio = read_wav_16k_mono(&PathBuf::from(wav));
    let mut session = engine
        .start_session(SessionOptions {
            hotwords: plinth_asr::sanitize_hotwords(
                &["Plinth", "GitHub", "Claude", "Kiro", "commit", "pull request"].iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            ),
            beam: 4,
        })
        .expect("start session");
    let mut partials = Vec::new();
    for chunk in audio.chunks(4000) {
        if let Some(p) = session.push(chunk).expect("push") {
            partials.push(p);
        }
    }
    assert!(!partials.is_empty(), "streaming produced no partial text");
    let final_text = session.finish().expect("finish");
    eprintln!("language={:?} partials={} final={}", session.language(), partials.len(), final_text);
    assert!(!final_text.trim().is_empty(), "final transcript is empty");
}
