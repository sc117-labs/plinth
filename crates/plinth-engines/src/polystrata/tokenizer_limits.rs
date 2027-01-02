//! Bounded input and output limits for PolyStrata's automatic tokenizer preparation.
//!
//! PolyStrata's tokenizer is the one conversion that may run by itself (the first start after an update, an
//! approved prepare, or the restart after an in-place Control repair). Its converter (`tools/strata_tokenizer.py`,
//! upstream code Plinth does not modify) reads the tokenizer/config metadata of the model's first GGUF file and
//! writes a tokenizer folder. An abnormal model header or converter output must not be able to consume
//! unbounded disk or memory, so this module checks the input before a process is started and the conversion
//! executor holds the output folder to a hard ceiling.
//!
//! The limits are deliberately far above real tokenizers:
//!
//! * The verified Qwen4 tokenizer folder is about 14 MB (`write_estimate::POLYSTRATA_VERIFIED`) and the generic
//!   estimate for a model outside the verified set is 128 MiB (`write_estimate::TOKENIZER_BYTES`, room for "a
//!   converted tokenizer of any model"). The hard output ceiling is that same 128 MiB.
//! * Real GGUF tokenizers in common use hold up to a few hundred thousand tokens and merges and their metadata is
//!   well under 20 MB. The metadata byte limit is 64 MiB, the token limit 1,000,000 entries, the merge limit
//!   2,000,000 entries, and one metadata string (for example a chat template or tokenizer config) may be at most
//!   16 MiB.
//!
//! Nothing here reads tokenizer rules, changes GGUF tokenizer tags or decides whether a tokenizer is supported:
//! unknown pre-tokenizer rules are still refused by the pinned converter itself (for example `UnknownPreTokenizer`
//! for a rule it does not implement), and the model file is only opened read-only.
//!
//! The scanner is separate from [`crate::gguf`] on purpose: `gguf.rs` source is hashed into a Basalt pack's
//! identity (`gguf::code_digest`), so adding metadata scanning there would make existing packs stale. This module
//! only validates sizes while skipping the header; it never materialises a metadata value, array or template.

use std::fs::File;
use std::io::{BufReader, Read, Seek};
use std::path::Path;

use crate::error::{Error, Result};

/// Hard ceiling on the bytes the automatic PolyStrata tokenizer preparation may leave in its work/output folder.
/// This equals the generic estimate for a converted tokenizer of any model (`write_estimate::TOKENIZER_BYTES`) and
/// is about nine times the verified Qwen4 output (14 MB).
pub const TOKENIZER_MAX_OUTPUT_BYTES: u64 = 128 << 20;
/// Maximum total serialized bytes of all GGUF metadata key/value records (keys, scalar values and array payloads).
/// Covers normal tokenizer/config metadata with several times headroom.
pub const TOKENIZER_MAX_METADATA_BYTES: u64 = 64 << 20;
/// Maximum bytes of one GGUF metadata string value (for example `tokenizer.chat_template` or a tokenizer config blob).
pub const TOKENIZER_MAX_CONFIG_STRING_BYTES: u64 = 16 << 20;
/// Maximum entries in `tokenizer.ggml.tokens` (real vocabularies are at most a few hundred thousand entries).
pub const TOKENIZER_MAX_TOKENS: u64 = 1_000_000;
/// Maximum entries in `tokenizer.ggml.merges` (real merge tables are at most a few hundred thousand entries).
pub const TOKENIZER_MAX_MERGES: u64 = 2_000_000;
/// Maximum entries in any other GGUF metadata array.
const TOKENIZER_MAX_ARRAY_ENTRIES: u64 = 2_000_000;
/// Maximum length of one GGUF metadata key (real keys are a few dozen bytes).
const TOKENIZER_MAX_KEY_BYTES: u64 = 1 << 20;
/// Same ceiling as the general GGUF header reader uses for implausible counts.
const TOKENIZER_MAX_TENSORS: u64 = 1_000_000;
const TOKENIZER_MAX_KV_RECORDS: u64 = 1_000_000;

/// The output/work-folder cap for a PolyStrata tokenizer run: the approved cap when it is smaller, otherwise the
/// hard ceiling. The conversion executor enforces this cap while the converter runs and before it stamps a result.
pub fn tokenizer_output_cap(approved: Option<u64>) -> u64 {
    approved.map_or(TOKENIZER_MAX_OUTPUT_BYTES, |cap| cap.min(TOKENIZER_MAX_OUTPUT_BYTES))
}

struct R<'a> {
    inner: BufReader<File>,
    path: &'a Path,
    metadata_bytes: u64,
    /// Bytes consumed from the file so far, checked against its length so a truncated payload is refused instead of being
    /// skipped past the end of the file.
    position: u64,
    file_len: u64,
}

impl R<'_> {
    fn not_gguf(&self, reason: impl Into<String>) -> Error {
        Error::NotGguf { path: self.path.to_path_buf(), reason: reason.into() }
    }

    fn too_large(&self, what: &str, observed: u64, limit: u64) -> Error {
        Error::Unsupported(format!(
            "The PolyStrata tokenizer input {} is too large to prepare safely: {what} is {observed} bytes, above the {} MiB limit. Nothing was converted and the model file was not changed.",
            self.path.display(),
            limit >> 20
        ))
    }

    fn too_many(&self, what: &str, observed: u64, limit: u64) -> Error {
        Error::Unsupported(format!(
            "The PolyStrata tokenizer input {} is too large to prepare safely: {what} has {observed} entries, above the {limit} entry limit. Nothing was converted and the model file was not changed.",
            self.path.display()
        ))
    }

    fn exact(&mut self, buf: &mut [u8]) -> Result<()> {
        self.inner.read_exact(buf).map_err(|e| {
            if e.kind() == std::io::ErrorKind::UnexpectedEof {
                self.not_gguf("the file ends inside the header")
            } else {
                Error::Io { path: self.path.to_path_buf(), source: e }
            }
        })?;
        self.position = self.position.saturating_add(buf.len() as u64);
        Ok(())
    }

    fn u32(&mut self) -> Result<u32> {
        let mut b = [0u8; 4];
        self.exact(&mut b)?;
        Ok(u32::from_le_bytes(b))
    }

    fn u64(&mut self) -> Result<u64> {
        let mut b = [0u8; 8];
        self.exact(&mut b)?;
        Ok(u64::from_le_bytes(b))
    }

    fn add_metadata(&mut self, n: u64, what: &str) -> Result<()> {
        self.metadata_bytes = self.metadata_bytes.checked_add(n).ok_or_else(|| self.too_large(what, u64::MAX, TOKENIZER_MAX_METADATA_BYTES))?;
        if self.metadata_bytes > TOKENIZER_MAX_METADATA_BYTES {
            return Err(self.too_large(what, self.metadata_bytes, TOKENIZER_MAX_METADATA_BYTES));
        }
        Ok(())
    }

    fn skip(&mut self, n: u64) -> Result<()> {
        let end = self.position.checked_add(n).ok_or_else(|| self.not_gguf("implausible length in header"))?;
        if end > self.file_len {
            return Err(self.not_gguf("the file ends inside the header"));
        }
        let n = i64::try_from(n).map_err(|_| self.not_gguf("implausible length in header"))?;
        self.inner.seek_relative(n).map_err(|source| Error::Io { path: self.path.to_path_buf(), source })?;
        self.position = end;
        Ok(())
    }

    fn key(&mut self) -> Result<String> {
        let len = self.u64()?;
        if len > TOKENIZER_MAX_KEY_BYTES {
            return Err(self.not_gguf(format!("implausibly long metadata key ({len} bytes)")));
        }
        self.add_metadata(8, "GGUF metadata")?;
        self.add_metadata(len, "GGUF metadata")?;
        let mut b = vec![0u8; len as usize];
        self.exact(&mut b)?;
        Ok(String::from_utf8_lossy(&b).into_owned())
    }

    /// One string value: bounded per value and counted in the metadata total. Rejects before allocating or reading.
    fn string(&mut self, what: &str) -> Result<()> {
        let len = self.u64()?;
        if len > TOKENIZER_MAX_CONFIG_STRING_BYTES {
            return Err(self.too_large(&format!("{what} (one metadata string)"), len, TOKENIZER_MAX_CONFIG_STRING_BYTES));
        }
        self.add_metadata(8, "GGUF metadata")?;
        self.add_metadata(len, "GGUF metadata")?;
        self.skip(len)
    }

    /// A scalar value of one of the fixed-size GGUF types, skipped after counting it.
    fn scalar(&mut self, size: u64) -> Result<()> {
        self.add_metadata(size, "GGUF metadata")?;
        self.skip(size)
    }

    fn array(&mut self, key: &str) -> Result<()> {
        let elem_type = self.u32()?;
        let count = self.u64()?;
        self.add_metadata(4, "GGUF metadata")?;
        self.add_metadata(8, "GGUF metadata")?;
        if key == "tokenizer.ggml.tokens" && count > TOKENIZER_MAX_TOKENS {
            return Err(self.too_many("the GGUF tokenizer vocabulary (tokenizer.ggml.tokens)", count, TOKENIZER_MAX_TOKENS));
        }
        if key == "tokenizer.ggml.merges" && count > TOKENIZER_MAX_MERGES {
            return Err(self.too_many("the GGUF tokenizer merge table (tokenizer.ggml.merges)", count, TOKENIZER_MAX_MERGES));
        }
        if count > TOKENIZER_MAX_ARRAY_ENTRIES {
            return Err(self.too_many(&format!("the GGUF metadata array {key}"), count, TOKENIZER_MAX_ARRAY_ENTRIES));
        }
        match scalar_size(elem_type) {
            Some(size) => {
                let bytes = count.checked_mul(size).ok_or_else(|| self.not_gguf("array too large"))?;
                self.add_metadata(bytes, "GGUF metadata")?;
                self.skip(bytes)
            }
            None if elem_type == 8 => {
                for _ in 0..count {
                    let len = self.u64()?;
                    if len > TOKENIZER_MAX_CONFIG_STRING_BYTES {
                        return Err(self.too_large(&format!("one string in the GGUF metadata array {key}"), len, TOKENIZER_MAX_CONFIG_STRING_BYTES));
                    }
                    self.add_metadata(8, "GGUF metadata")?;
                    self.add_metadata(len, &format!("the GGUF metadata array {key}"))?;
                    self.skip(len)?;
                }
                Ok(())
            }
            _ => Err(self.not_gguf(format!("unsupported metadata array element type {elem_type}"))),
        }
    }
}

fn scalar_size(t: u32) -> Option<u64> {
    match t {
        0 | 1 | 7 => Some(1),
        2 | 3 => Some(2),
        4..=6 => Some(4),
        10..=12 => Some(8),
        _ => None,
    }
}

/// A brief summary of what the checked header holds (for tests and diagnostics).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TokenizerInputSummary {
    pub metadata_bytes: u64,
    pub key_values: u64,
}

/// Checks the first GGUF file PolyStrata's tokenizer converter reads, without reading its tensor data or
/// materialising any metadata value. Refuses an abnormally large tokenizer/config header before a converter
/// process is started. An invalid or truncated GGUF is refused as `NotGguf`, never converted.
pub(crate) fn check_gguf_tokenizer_input(path: &Path) -> Result<TokenizerInputSummary> {
    let f = File::open(path).map_err(|source| Error::Io { path: path.to_path_buf(), source })?;
    let file_len = f.metadata().map_err(|source| Error::Io { path: path.to_path_buf(), source })?.len();
    let mut r = R { inner: BufReader::with_capacity(1 << 20, f), path, metadata_bytes: 0, position: 0, file_len };
    let mut magic = [0u8; 4];
    r.exact(&mut magic)?;
    if &magic != b"GGUF" {
        return Err(r.not_gguf("missing the GGUF signature at the start of the file"));
    }
    let version = r.u32()?;
    if !(2..=3).contains(&version) {
        return Err(r.not_gguf(format!("unsupported GGUF version {version}")));
    }
    let tensor_count = r.u64()?;
    let kv_count = r.u64()?;
    if tensor_count > TOKENIZER_MAX_TENSORS {
        return Err(r.too_many("the GGUF tensor table", tensor_count, TOKENIZER_MAX_TENSORS));
    }
    if kv_count > TOKENIZER_MAX_KV_RECORDS {
        return Err(r.too_many("the GGUF metadata records", kv_count, TOKENIZER_MAX_KV_RECORDS));
    }
    for _ in 0..kv_count {
        let key = r.key()?;
        let t = r.u32()?;
        r.add_metadata(4, "GGUF metadata")?;
        match t {
            8 => r.string(&format!("the GGUF metadata value {key}"))?,
            9 => r.array(&key)?,
            0 | 1 | 2 | 3 | 4 | 5 | 6 | 7 | 10 | 11 | 12 => {
                let size = scalar_size(t).expect("fixed scalar type");
                r.scalar(size)?;
            }
            other => return Err(r.not_gguf(format!("unknown metadata value type {other}"))),
        }
    }
    Ok(TokenizerInputSummary { metadata_bytes: r.metadata_bytes, key_values: kv_count })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn kv_key(out: &mut Vec<u8>, k: &str) {
        out.extend_from_slice(&(k.len() as u64).to_le_bytes());
        out.extend_from_slice(k.as_bytes());
    }

    fn header(kvs: u64) -> Vec<u8> {
        let mut b = b"GGUF".to_vec();
        b.extend(3u32.to_le_bytes());
        b.extend(0u64.to_le_bytes());
        b.extend(kvs.to_le_bytes());
        b
    }

    fn write(t: &tempfile::TempDir, name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let p = t.path().join(name);
        std::fs::write(&p, bytes).unwrap();
        p
    }

    #[test]
    fn normal_tokenizer_metadata_passes_and_reports_its_size() {
        let t = tempfile::tempdir().unwrap();
        let mut b = header(3);
        kv_key(&mut b, "general.architecture");
        b.extend(8u32.to_le_bytes());
        let arch = "qwen4exp";
        b.extend((arch.len() as u64).to_le_bytes());
        b.extend(arch.as_bytes());
        kv_key(&mut b, "tokenizer.ggml.tokens");
        b.extend(9u32.to_le_bytes());
        b.extend(8u32.to_le_bytes());
        b.extend(3u64.to_le_bytes());
        for s in ["a", "bb", "ccc"] {
            b.extend((s.len() as u64).to_le_bytes());
            b.extend(s.as_bytes());
        }
        kv_key(&mut b, "tokenizer.ggml.merges");
        b.extend(9u32.to_le_bytes());
        b.extend(8u32.to_le_bytes());
        b.extend(2u64.to_le_bytes());
        for s in ["a b", "b c"] {
            b.extend((s.len() as u64).to_le_bytes());
            b.extend(s.as_bytes());
        }
        let p = write(&t, "normal.gguf", &b);
        let s = check_gguf_tokenizer_input(&p).unwrap();
        assert_eq!(s.key_values, 3);
        assert!(s.metadata_bytes > 0 && s.metadata_bytes < TOKENIZER_MAX_METADATA_BYTES);
    }

    #[test]
    fn oversized_tokenizer_entries_and_config_strings_are_refused_without_payloads() {
        let t = tempfile::tempdir().unwrap();
        // tokenizer.ggml.tokens with more than the entry limit: the header alone is enough to refuse it.
        let mut b = header(1);
        kv_key(&mut b, "tokenizer.ggml.tokens");
        b.extend(9u32.to_le_bytes());
        b.extend(8u32.to_le_bytes());
        b.extend((TOKENIZER_MAX_TOKENS + 1).to_le_bytes());
        let e = check_gguf_tokenizer_input(&write(&t, "tokens.gguf", &b)).unwrap_err().to_string();
        assert!(e.contains("tokenizer.ggml.tokens") && e.contains("entry limit"), "{e}");

        let mut b = header(1);
        kv_key(&mut b, "tokenizer.ggml.merges");
        b.extend(9u32.to_le_bytes());
        b.extend(8u32.to_le_bytes());
        b.extend((TOKENIZER_MAX_MERGES + 1).to_le_bytes());
        let e = check_gguf_tokenizer_input(&write(&t, "merges.gguf", &b)).unwrap_err().to_string();
        assert!(e.contains("tokenizer.ggml.merges") && e.contains("entry limit"), "{e}");

        // One config/template string over the per-value limit.
        let mut b = header(1);
        kv_key(&mut b, "tokenizer.chat_template");
        b.extend(8u32.to_le_bytes());
        b.extend((TOKENIZER_MAX_CONFIG_STRING_BYTES + 1).to_le_bytes());
        let e = check_gguf_tokenizer_input(&write(&t, "string.gguf", &b)).unwrap_err().to_string();
        assert!(e.contains("tokenizer.chat_template") && e.contains("MiB limit"), "{e}");

        // Another metadata array above the generic entry limit (for example a token_type array on a corrupt header).
        let mut b = header(1);
        kv_key(&mut b, "tokenizer.ggml.token_type");
        b.extend(9u32.to_le_bytes());
        b.extend(4u32.to_le_bytes());
        b.extend((TOKENIZER_MAX_ARRAY_ENTRIES + 1).to_le_bytes());
        let e = check_gguf_tokenizer_input(&write(&t, "array.gguf", &b)).unwrap_err().to_string();
        assert!(e.contains("token_type") && e.contains("entry limit"), "{e}");
    }

    #[test]
    fn a_truncated_or_non_gguf_input_is_refused_as_not_gguf() {
        let t = tempfile::tempdir().unwrap();
        let p = write(&t, "bad.gguf", b"NOPE");
        assert!(matches!(check_gguf_tokenizer_input(&p), Err(Error::NotGguf { .. })));
        let mut b = File::create(t.path().join("short.gguf")).unwrap();
        b.write_all(b"GGUF").unwrap();
        assert!(matches!(check_gguf_tokenizer_input(&t.path().join("short.gguf")), Err(Error::NotGguf { .. })));
        // A complete header whose declared scalar value is cut off is refused too (seek past EOF is not accepted).
        let mut b = header(1);
        kv_key(&mut b, "general.architecture");
        b.extend(8u32.to_le_bytes());
        b.extend((10u64).to_le_bytes());
        assert!(matches!(check_gguf_tokenizer_input(&write(&t, "truncated.gguf", &b)), Err(Error::NotGguf { .. })));
    }

    #[test]
    fn the_output_cap_never_exceeds_the_hard_ceiling_and_respects_a_smaller_approval() {
        assert_eq!(tokenizer_output_cap(None), TOKENIZER_MAX_OUTPUT_BYTES);
        assert_eq!(tokenizer_output_cap(Some(u64::MAX)), TOKENIZER_MAX_OUTPUT_BYTES);
        assert_eq!(tokenizer_output_cap(Some(4_000_000)), 4_000_000);
        assert_eq!(tokenizer_output_cap(Some(TOKENIZER_MAX_OUTPUT_BYTES)), TOKENIZER_MAX_OUTPUT_BYTES);
    }
}
