//! Pinned model packs for the local speech recognizer.
//!
//! The packs live on Hugging Face (`TelegramMessenger/TinyASR`) at the commit below. Every gzip file and
//! the unpacked model inside it are pinned by SHA-256 and size; a download that does not match is never used.
//! The optional paragraph model (`tinypar`) is not shipped: neither dictation nor sub-second live captions need it.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};

/// Upstream TinyASR source pin (crates/tinyasr).
pub const TINYASR_COMMIT: &str = "c2e03f26442ab2e4b9e14c3919a85eede2f86d84";
/// Hugging Face revision that holds the pinned gzip files.
pub const HF_REPO: &str = "TelegramMessenger/TinyASR";
pub const HF_REVISION: &str = "0b8ad96c026b90e3d47e20fa2b3d7b0c87a68239";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelFile {
    /// File name inside the Hugging Face repository (`models/...`).
    pub repo_path: &'static str,
    /// Plain file name used in the local cache (the `.gz` download and the unpacked file).
    pub compressed_name: &'static str,
    pub unpacked_name: &'static str,
    /// SHA-256 and size of the gzip file served by the pinned revision.
    pub compressed_sha256: &'static str,
    pub compressed_size: u64,
    /// SHA-256 and size after decompression: what the recognizer actually reads.
    pub unpacked_sha256: &'static str,
    pub unpacked_size: u64,
}

pub const VAD: ModelFile = ModelFile {
    repo_path: "models/silero_vad.onnx.gz",
    compressed_name: "silero_vad.onnx.gz",
    unpacked_name: "silero_vad.onnx",
    compressed_sha256: "4f4fd094f7d05a852d037c5c190c91fd2c0b87047f4f788da63ad7322e7fbc13",
    compressed_size: 1_936_861,
    unpacked_sha256: "f6f4407b41e05e277e7f5cfd9b9ae957b1dfe763c6076a934734c0b448e09b31",
    unpacked_size: 2_204_103,
};

pub const TINYLID: ModelFile = ModelFile {
    repo_path: "models/tinylid.bin.gz",
    compressed_name: "tinylid.bin.gz",
    unpacked_name: "tinylid.bin",
    compressed_sha256: "40237963d6012b31ac8a62a3efe887f0a1a1a07ed6dd99bf0b3e48b739029876",
    compressed_size: 3_877_996,
    unpacked_sha256: "fd4535843d26625a3267b5ca269e145007c62188da718672930bb409653e64bc",
    unpacked_size: 4_443_098,
};

pub const ZH: ModelFile = ModelFile {
    repo_path: "models/zh.tzf.gz",
    compressed_name: "zh.tzf.gz",
    unpacked_name: "zh.tzf",
    compressed_sha256: "533cd1ccf30fc6f4e0308dfa81f80f0323bacc51a927c1850a24e7a8e176bb59",
    compressed_size: 37_248_428,
    unpacked_sha256: "77e634e6b16298862169df056b9f279dc9d4fd13f982eccc4f690c86a35e1bdd",
    unpacked_size: 49_852_403,
};

pub const EN: ModelFile = ModelFile {
    repo_path: "models/en-es-it-pt.tzf.gz",
    compressed_name: "en-es-it-pt.tzf.gz",
    unpacked_name: "en-es-it-pt.tzf",
    compressed_sha256: "7f2dcfcf16abd076769291aff538afa48ae08697c1ec69b90c7b9896f28b2e20",
    compressed_size: 32_201_841,
    unpacked_sha256: "93d31b5893148bc52012611ad0075fd84d1b51eee5b32bac8fca39fa1c8afdf3",
    unpacked_size: 36_923_569,
};

/// Everything the recognizer needs on first use: the language router, VAD and both language packs (zh, en).
pub const REQUIRED: [ModelFile; 4] = [VAD, TINYLID, ZH, EN];

/// Compressed bytes of all four required files on first use: 75,265,126 B (about 75 MB decimal / 71.8 MiB).
pub const REQUIRED_TOTAL_BYTES: u64 = VAD.compressed_size + TINYLID.compressed_size + ZH.compressed_size + EN.compressed_size;

/// The recognizable language packs: TinyASR code -> pinned file.
pub const LANGUAGE_PACKS: [(&str, ModelFile); 2] = [("zh", ZH), ("en", EN)];

impl ModelFile {
    /// Complete URL at one configured Hugging Face endpoint (the mirror comes first in the settings list).
    pub fn url(&self, endpoint: &str) -> String {
        format!("{}/{}/resolve/{}/{}", endpoint.trim_end_matches('/'), HF_REPO, HF_REVISION, self.repo_path)
    }
}

#[derive(Debug)]
pub enum UnpackError {
    Io(io::Error),
    Size { expected: u64, actual: u64 },
    Hash { expected: &'static str, actual: String },
}

impl std::fmt::Display for UnpackError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UnpackError::Io(e) => write!(f, "{e}"),
            UnpackError::Size { expected, actual } => write!(f, "unpacked size {actual} does not match the pinned {expected}"),
            UnpackError::Hash { expected, actual } => write!(f, "unpacked SHA-256 {actual} does not match the pinned {expected}"),
        }
    }
}

impl std::error::Error for UnpackError {}

impl From<io::Error> for UnpackError {
    fn from(e: io::Error) -> Self {
        UnpackError::Io(e)
    }
}

/// SHA-256 of a file as lowercase hex.
pub fn sha256_file(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 1 << 16];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// True when `path` exists with the pin's exact unpacked size and SHA-256.
pub fn is_unpacked(path: &Path, file: &ModelFile) -> bool {
    let Ok(meta) = fs::metadata(path) else { return false };
    if !meta.is_file() || meta.len() != file.unpacked_size {
        return false;
    }
    sha256_file(path).is_ok_and(|hash| hash.eq_ignore_ascii_case(file.unpacked_sha256))
}

/// Decompress a verified gzip download into `dest`, checking the unpacked size and SHA-256 before it replaces
/// anything. The temporary file stays beside `dest` and is removed on failure; no partial model is ever used.
pub fn unpack_pack(gz_path: &Path, dest: &Path, file: &ModelFile) -> Result<(), UnpackError> {
    let parent = dest.parent().ok_or_else(|| UnpackError::Io(io::Error::new(io::ErrorKind::InvalidInput, "model path has no parent")))?;
    fs::create_dir_all(parent)?;
    let tmp = temp_sibling(dest);
    let result = (|| -> Result<(), UnpackError> {
        let src = File::open(gz_path)?;
        let mut decoder = GzDecoder::new(io::BufReader::new(src));
        let mut out = File::create(&tmp)?;
        let mut hasher = Sha256::new();
        let mut total = 0u64;
        let mut buf = [0u8; 1 << 16];
        loop {
            let n = decoder.read(&mut buf)?;
            if n == 0 {
                break;
            }
            total += n as u64;
            if total > file.unpacked_size {
                return Err(UnpackError::Size { expected: file.unpacked_size, actual: total });
            }
            hasher.update(&buf[..n]);
            out.write_all(&buf[..n])?;
        }
        out.flush()?;
        drop(out);
        if total != file.unpacked_size {
            return Err(UnpackError::Size { expected: file.unpacked_size, actual: total });
        }
        let actual = hex::encode(hasher.finalize());
        if !actual.eq_ignore_ascii_case(file.unpacked_sha256) {
            return Err(UnpackError::Hash { expected: file.unpacked_sha256, actual });
        }
        fs::rename(&tmp, dest)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

fn temp_sibling(dest: &Path) -> PathBuf {
    let name = dest.file_name().and_then(|n| n.to_str()).unwrap_or("model");
    let seq = std::sync::atomic::AtomicU64::new(0).fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = dest.with_file_name(format!(".{name}.tmp-{}-{seq}", std::process::id()));
    tmp
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use flate2::Compression;

    #[test]
    fn pinned_files_carry_full_hashes_and_sizes() {
        for f in REQUIRED {
            assert_eq!(f.compressed_sha256.len(), 64, "{}", f.compressed_name);
            assert_eq!(f.unpacked_sha256.len(), 64, "{}", f.unpacked_name);
            assert!(f.compressed_size > 0 && f.unpacked_size >= f.compressed_size, "{}", f.compressed_name);
            assert!(f.url("https://hf-mirror.com").starts_with("https://hf-mirror.com/TelegramMessenger/TinyASR/resolve/"));
        }
        assert_eq!(LANGUAGE_PACKS.map(|(code, _)| code), ["zh", "en"]);
        assert_eq!(REQUIRED_TOTAL_BYTES, 75_265_126, "the first-use total shown in the UI includes both packs and shared files");
    }

    #[test]
    fn unpack_verifies_size_and_hash_before_replacing_the_destination() {
        let dir = std::env::temp_dir().join(format!("plinth-asr-pack-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let raw = b"tinyasr model test bytes repeated repeated repeated";
        let gz = dir.join("fixture.tzf.gz");
        let mut enc = GzEncoder::new(File::create(&gz).unwrap(), Compression::default());
        enc.write_all(raw).unwrap();
        enc.finish().unwrap();
        let mut h = Sha256::new();
        h.update(raw);
        let hash: &'static str = Box::leak(hex::encode(h.finalize()).into_boxed_str());
        let good = ModelFile {
            repo_path: "models/fixture.tzf.gz",
            compressed_name: "fixture.tzf.gz",
            unpacked_name: "fixture.tzf",
            compressed_sha256: "0",
            compressed_size: 1,
            unpacked_sha256: hash,
            unpacked_size: raw.len() as u64,
        };
        let dest = dir.join("models/fixture.tzf");
        unpack_pack(&gz, &dest, &good).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), raw);
        assert!(is_unpacked(&dest, &good));

        let bad_hash: &'static str = Box::leak("0".repeat(64).into_boxed_str());
        let bad = ModelFile { unpacked_sha256: bad_hash, ..good };
        let dest2 = dir.join("models/bad.tzf");
        assert!(matches!(unpack_pack(&gz, &dest2, &bad), Err(UnpackError::Hash { .. })));
        assert!(!dest2.exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
