//! The `BPDELTA1` binary delta: one pinned patch rebuilds a file in place, byte for byte.
//!
//! The format, little-endian: a header `<8s32s32sQQ` (`BPDELTA1`, the source SHA-256 as 32 raw bytes, the output SHA-256, the
//! file size (the same for source and output), the number of chunks), then that many records `<QQ>` (`offset`, `length`) in
//! strictly ascending, non-overlapping order, each followed by `length` payload bytes. Bytes no record covers are copied from the
//! source. There are no trailing bytes. A patch is a third or less of the file it rebuilds, which is why it is published beside
//! the file instead of a new upload.
//!
//! What this module holds: the header and record parsing (strict, nothing is written for a malformed patch), and the streaming
//! applier: the source is only read, the output is hashed while it is written to a fresh hidden staging file beside the target
//! and renamed only when its SHA-256 is the expected one, so an interrupted or wrong run leaves no file that looks finished and
//! any pre-existing `<name>.partial` file or directory the person had is never deleted or overwritten. Staging files carry a
//! private ownership sidecar; the next apply reclaims abandoned owned staging files from an interrupted run (only plain files
//! with that sidecar and no active owner lock), without touching user or foreign paths. The write cap, the free-space reserve and
//! `PLINTH_MAX_NEW_BYTES` apply, and the bytes are charged on the staging file with the record moved to the final name by the
//! rename.
//!
//! Two callers use it: the native Basalt pack (a 4.17 GB patch from the official base, or the 34.4 GB pack) and the MTP upgrade of
//! an SF117 GGUF shard (`crate::mtp`). The reference applier this was written from is the Python `apply_basalt_delta.py` Gemini酱
//! used for the upload; it is not shipped.

use std::fs::{File, OpenOptions};
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::adapter::{Progress, ProgressEvent};
use crate::convert::{CAP_SLACK, SPACE_MARGIN};
use crate::error::{Error, IoContext, Result};
use plinth_runtime::budget::{Budget, Deleted, Tally};

// ---- the BPDELTA1 format -------------------------------------------------------------------------------------------------------

/// The magic of the patch header.
pub const MAGIC: &[u8; 8] = b"BPDELTA1";
/// 8 magic + 32 source SHA-256 + 32 output SHA-256 + 8 file size + 8 chunk count.
pub const HEADER_BYTES: u64 = 88;
/// Two `u64`s: offset and length.
pub const RECORD_BYTES: u64 = 16;
/// Streaming buffer for the source, the patch payloads and the output.
pub(crate) const BUF: usize = 8 << 20;
/// How often the free space and the cap are checked while the output is written.
const CHECK_EVERY: u64 = 256 << 20;
/// Reserved prefix/suffix for private hidden staging files beside the target. Only plain files
/// with this pattern and a matching ownership sidecar are ever cleaned up as abandoned outputs.
const STAGING_PREFIX: &str = ".plinth-bpdelta-";
const STAGING_SUFFIX: &str = ".partial";
const STAGING_OWNER_SUFFIX: &str = ".owner";
const STAGING_OWNER_TEXT: &[u8] = b"plinth-bpdelta-staging-v1\n";

/// A parsed `BPDELTA1` header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchHeader {
    pub src_sha256: [u8; 32],
    pub dst_sha256: [u8; 32],
    pub file_size: u64,
    pub num_chunks: u64,
}

impl PatchHeader {
    pub fn src_hex(&self) -> String {
        hex::encode(self.src_sha256)
    }
    pub fn dst_hex(&self) -> String {
        hex::encode(self.dst_sha256)
    }
}

fn bad(patch: &Path, why: impl Into<String>) -> Error {
    Error::Unsupported(format!("{} is not a usable BPDELTA1 patch: {}", patch.display(), why.into()))
}

fn read_exact_at(f: &mut File, patch: &Path, buf: &mut [u8], what: &str) -> Result<()> {
    f.read_exact(buf).map_err(|e| {
        if e.kind() == std::io::ErrorKind::UnexpectedEof {
            bad(patch, format!("it ends before {what} is complete"))
        } else {
            Error::Io { path: patch.to_path_buf(), source: e }
        }
    })
}

/// The header of a patch, without applying it.
pub fn read_header(patch: &Path) -> Result<PatchHeader> {
    let mut f = File::open(patch).at(patch)?;
    let mut b = [0u8; HEADER_BYTES as usize];
    read_exact_at(&mut f, patch, &mut b, "the header")?;
    header_from(&b, patch)
}

pub(crate) fn header_from(b: &[u8; HEADER_BYTES as usize], patch: &Path) -> Result<PatchHeader> {
    if &b[..8] != MAGIC {
        return Err(bad(patch, "its first eight bytes are not BPDELTA1"));
    }
    let mut src = [0u8; 32];
    src.copy_from_slice(&b[8..40]);
    let mut dst = [0u8; 32];
    dst.copy_from_slice(&b[40..72]);
    let file_size = u64::from_le_bytes(b[72..80].try_into().expect("8 bytes"));
    let num_chunks = u64::from_le_bytes(b[80..88].try_into().expect("8 bytes"));
    Ok(PatchHeader { src_sha256: src, dst_sha256: dst, file_size, num_chunks })
}

/// One record: `length` output bytes at `offset`, taken from the patch instead of the source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Record {
    pub offset: u64,
    pub length: u64,
}

/// Reads and validates every record (each followed by its payload) and the exact patch length (no trailing bytes). Nothing is
/// written. The returned records are in the order the file holds them.
pub fn read_records(patch: &Path, header: &PatchHeader) -> Result<Vec<Record>> {
    let patch_len = std::fs::metadata(patch).at(patch)?.len();
    if header.num_chunks > header.file_size {
        return Err(bad(patch, format!("it names {} chunks for a {} byte file", header.num_chunks, header.file_size)));
    }
    let records_end = HEADER_BYTES.checked_add(header.num_chunks.checked_mul(RECORD_BYTES).ok_or_else(|| bad(patch, "the chunk count is too large"))?).ok_or_else(|| bad(patch, "the chunk count is too large"))?;
    if patch_len < records_end {
        return Err(bad(patch, format!("it is {patch_len} bytes, shorter than its {} records ({records_end} bytes)", header.num_chunks)));
    }
    let mut f = File::open(patch).at(patch)?;
    f.seek(SeekFrom::Start(HEADER_BYTES)).at(patch)?;
    let mut records = Vec::with_capacity(header.num_chunks.min(1 << 20) as usize);
    let mut cursor = 0u64;
    let mut offset_in_file = HEADER_BYTES;
    let mut b = [0u8; RECORD_BYTES as usize];
    for i in 0..header.num_chunks {
        read_exact_at(&mut f, patch, &mut b, &format!("record {i} is complete"))?;
        let offset = u64::from_le_bytes(b[..8].try_into().expect("8 bytes"));
        let length = u64::from_le_bytes(b[8..].try_into().expect("8 bytes"));
        if length == 0 {
            return Err(bad(patch, format!("record {i} has no length")));
        }
        if offset < cursor {
            return Err(bad(patch, format!("record {i} starts at {offset}, before the end of the one before it ({cursor}): the records overlap or are out of order")));
        }
        let end = offset.checked_add(length).ok_or_else(|| bad(patch, format!("record {i} runs past the end of a 64-bit file")))?;
        if end > header.file_size {
            return Err(bad(patch, format!("record {i} ends at {end}, past the {}-byte file", header.file_size)));
        }
        // the payload follows the record, so the next record's header is past it
        offset_in_file = offset_in_file
            .checked_add(RECORD_BYTES)
            .and_then(|p| p.checked_add(length))
            .ok_or_else(|| bad(patch, "its payload lengths are too large"))?;
        if offset_in_file > patch_len {
            return Err(bad(patch, format!("it is {patch_len} bytes but record {i} is cut short")));
        }
        f.seek(SeekFrom::Start(offset_in_file)).at(patch)?;
        cursor = end;
        records.push(Record { offset, length });
    }
    if offset_in_file != patch_len {
        return Err(bad(
            patch,
            if offset_in_file > patch_len {
                format!("it is {patch_len} bytes but {offset_in_file} are needed for the header, the records and the payloads: it is truncated")
            } else {
                format!("it has {} trailing bytes after its last payload", patch_len - offset_in_file)
            },
        ));
    }
    Ok(records)
}

/// What the applier may write: the approved cap, the free space kept, a disk budget, and a fixed free-space reading for tests.
#[derive(Clone)]
pub struct Limits {
    pub cap: Option<u64>,
    pub reserve: u64,
    pub budget: Option<Budget>,
    /// A free-space reading instead of the drive's own (tests).
    pub free_space: Option<u64>,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { cap: None, reserve: SPACE_MARGIN, budget: None, free_space: None }
    }
}

impl Limits {
    /// The cap the desktop/CLI approve for the output: its size plus the small allowance the plan shows.
    pub fn capped(write_bytes: u64) -> Self {
        Limits { cap: Some(write_bytes.saturating_add(CAP_SLACK)), ..Default::default() }
    }

    pub fn with_budget(mut self, budget: Option<Budget>) -> Self {
        self.budget = budget;
        self
    }

    pub fn with_free_space(mut self, free: u64) -> Self {
        self.free_space = Some(free);
        self
    }
}

fn free_space(limits: &Limits, dir: &Path) -> Result<u64> {
    if let Some(f) = limits.free_space {
        return Ok(f);
    }
    fs4::available_space(dir).map_err(|e| {
        let mut params = serde_json::Map::new();
        params.insert("dir".into(), dir.display().to_string().into());
        Error::refused(
            plinth_core::msg::Code::ConvertFreeSpaceUnreadable,
            format!("Plinth could not read the free space of the drive of {}, so it cannot guarantee the space it keeps free and does not apply the patch without that guarantee ({e}).", dir.display()),
            params,
        )
    })
}

fn cap_refusal(written: u64, cap: u64) -> Error {
    let mut params = serde_json::Map::new();
    params.insert("written".into(), written.into());
    params.insert("cap".into(), cap.into());
    Error::refused(
        plinth_core::msg::Code::ConvertWriteCapReached,
        format!(
            "Applying the patch had written {:.2} GB, over the {:.2} GB that was approved. It was stopped and its unfinished output was removed. Raise the approved size and run it again.",
            written as f64 / 1e9,
            cap as f64 / 1e9
        ),
        params,
    )
}

fn reserve_refusal(written: u64, free: u64, reserve: u64) -> Error {
    let mut params = serde_json::Map::new();
    params.insert("written".into(), written.into());
    params.insert("free".into(), free.into());
    params.insert("reserve".into(), reserve.into());
    Error::refused(
        plinth_core::msg::Code::ConvertSpaceReserveReached,
        format!(
            "Applying the patch had written {:.2} GB and the drive was down to {:.2} GB free, less than the {:.2} GB Plinth keeps free. It was stopped and its unfinished output was removed.",
            written as f64 / 1e9,
            free as f64 / 1e9,
            reserve as f64 / 1e9
        ),
        params,
    )
}

/// The streaming state of one application: the hashes, the bytes written, the periodic checks and the progress events.
struct Stream<'a> {
    src: &'a Path,
    dst: &'a Path,
    /// The private staging file being written beside `dst`: the charge is recorded on it and moves to `dst` with the rename.
    partial: &'a Path,
    limits: &'a Limits,
    tally: Option<&'a plinth_runtime::budget::Tally>,
    sink: &'a dyn Progress,
    src_h: Sha256,
    dst_h: Sha256,
    out: BufWriter<File>,
    written: u64,
    total: u64,
    next_check: u64,
    last: Instant,
    task: String,
    what: String,
}

impl<'a> Stream<'a> {
    fn emit(&mut self, force: bool) {
        if force || self.last.elapsed() >= Duration::from_millis(250) {
            self.last = Instant::now();
            self.sink.event(ProgressEvent { task: self.task.clone(), done_bytes: self.written, total_bytes: Some(self.total), message: Some(self.what.clone()) });
        }
    }

    fn check(&mut self) -> Result<()> {
        if self.written < self.next_check {
            return Ok(());
        }
        self.next_check = self.written.saturating_add(CHECK_EVERY);
        let dir = self.dst.parent().unwrap_or(Path::new("."));
        let free = free_space(self.limits, dir)?;
        if free < self.limits.reserve {
            return Err(reserve_refusal(self.written, free, self.limits.reserve));
        }
        if let Some(cap) = self.limits.cap {
            if self.written > cap {
                return Err(cap_refusal(self.written, cap));
            }
        }
        Ok(())
    }

    fn write(&mut self, buf: &[u8]) -> Result<()> {
        self.dst_h.update(buf);
        self.out.write_all(buf).at(self.dst)?;
        self.written += buf.len() as u64;
        if let Some(t) = self.tally {
            t.wrote(buf.len() as u64)?;
            // the bytes land in the partial file, so that is the path the ledger charges (the rename moves the record)
            t.charge_path(self.partial, buf.len() as u64).map_err(Error::from)?;
        }
        self.check()
    }

    /// Copies `n` bytes of the source, always hashing them; writes (and hashes) them too when `write` is set.
    fn from_src(&mut self, f: &mut BufReader<File>, n: u64, write: bool) -> Result<()> {
        let mut left = n;
        let mut buf = vec![0u8; BUF];
        while left > 0 {
            if self.sink.cancelled() {
                return Err(Error::Cancelled);
            }
            let take = left.min(buf.len() as u64) as usize;
            let read = f.read(&mut buf[..take]).at(self.src)?;
            if read == 0 {
                return Err(Error::Unsupported(format!("{} ended before the patch's file size", self.src.display())));
            }
            self.src_h.update(&buf[..read]);
            if write {
                self.write(&buf[..read])?;
            }
            left -= read as u64;
        }
        self.emit(false);
        Ok(())
    }
}

/// What one applied patch produced.
#[derive(Debug, Clone, PartialEq)]
pub struct ApplyReport {
    pub output: PathBuf,
    pub bytes: u64,
    pub chunks: u64,
    pub src_sha256: String,
    pub dst_sha256: String,
    pub seconds: f64,
}

/// Applies `patch` to `src`, writing `dst` through a fresh hidden staging file beside it and one rename, and checks every hash
/// first. `expected_dst` is the published SHA-256 of the output (the pack's known value): the patch's header must name it too.
/// `expected_src` is the published hash of the base pack when the caller knows it; the header must name it. Nothing is written
/// when the patch is malformed, and `dst` is never created unless the output hashes to `expected_dst`. Any pre-existing
/// `<dst>.partial` entry (file or directory) belongs to the caller/person and is never deleted or overwritten.
pub fn apply(src: &Path, patch: &Path, dst: &Path, expected_dst: &str, expected_src: Option<&str>, limits: &Limits, sink: &dyn Progress) -> Result<ApplyReport> {
    let started = Instant::now();
    let mut hf = File::open(patch).at(patch)?;
    let mut hb = [0u8; HEADER_BYTES as usize];
    read_exact_at(&mut hf, patch, &mut hb, "the header")?;
    let header = header_from(&hb, patch)?;
    let records = read_records(patch, &header)?;
    let src_len = std::fs::metadata(src).at(src)?.len();
    if src_len != header.file_size {
        return Err(Error::Unsupported(format!(
            "{} is {src_len} bytes but the patch is for a {} byte file: it is not the pack this patch applies to.",
            src.display(),
            header.file_size
        )));
    }
    if header.file_size == 0 {
        return Err(bad(patch, "it names a zero-byte file"));
    }
    if header.dst_hex() != expected_dst.to_ascii_lowercase() {
        return Err(Error::Unsupported(format!(
            "{} is a patch to a file with SHA-256 {}, not to the published pack ({expected_dst}). Nothing was written.",
            patch.display(),
            header.dst_hex()
        )));
    }
    if let Some(want) = expected_src {
        if header.src_hex() != want.to_ascii_lowercase() {
            return Err(Error::Unsupported(format!(
                "{} is a patch for a base pack with SHA-256 {}, not the official base pack ({want}). Nothing was written.",
                patch.display(),
                header.src_hex()
            )));
        }
    }
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent).at(parent)?;
    }
    let space_dir = dst.parent().unwrap_or(Path::new("."));
    // Reclaim large hidden staging files left by an interrupted earlier run before checking free
    // space; only files carrying our sidecar marker and no active owner lock are removed.
    cleanup_abandoned_staging(limits, space_dir);
    let free = free_space(limits, space_dir)?;
    if free < limits.reserve {
        return Err(reserve_refusal(0, free, limits.reserve));
    }
    if let Some(cap) = limits.cap {
        if header.file_size > cap {
            return Err(cap_refusal(header.file_size, cap));
        }
    }
    let tally = match &limits.budget {
        Some(b) => Some(b.begin("basalt native pack", header.file_size)?),
        None => None,
    };
    let (partial, out, owner_path, owner_file) = match create_staging_file(dst) {
        Ok(v) => v,
        Err(e) => {
            if let Some(t) = &tally {
                let _ = t.finish();
            }
            return Err(e);
        }
    };
    let inner = apply_inner(src, patch, dst, &partial, out, &header, &records, limits, tally.as_ref(), sink);
    match inner {
        Ok((src_sha, dst_sha)) => {
            drop(owner_file);
            let _ = std::fs::remove_file(&owner_path);
            Ok(ApplyReport {
                output: dst.to_path_buf(),
                bytes: header.file_size,
                chunks: header.num_chunks,
                src_sha256: src_sha,
                dst_sha256: dst_sha,
                seconds: started.elapsed().as_secs_f64(),
            })
        }
        Err(e) => {
            // Keep the sidecar lock held through deletion and tally/refund finalization so a
            // concurrent apply's abandoned-stage cleanup cannot delete this stage and refund
            // flushed charges while the tally still has bytes to settle.
            delete_unfinished(limits, &partial, tally.as_ref(), "a failed Basalt patch output was deleted");
            drop(owner_file);
            if !partial.exists() {
                let _ = std::fs::remove_file(&owner_path);
            }
            Err(e)
        }
    }
}

/// Create a fresh hidden staging file next to `dst` with `create_new`, plus a tiny ownership
/// sidecar kept locked while this attempt owns the staging file. Neither an existing entry nor a
/// user path is ever overwritten, and the caller owns exactly these two new files.
fn create_staging_file(dst: &Path) -> Result<(PathBuf, File, PathBuf, File)> {
    use std::ffi::OsString;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let parent = dst.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    for attempt in 0..64u64 {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let mut hidden = OsString::from(STAGING_PREFIX);
        hidden.push(format!("{}-{nanos:x}-{n}-{attempt}{STAGING_SUFFIX}", std::process::id()));
        let path = parent.join(hidden);
        let file = match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(source) => return Err(Error::Io { path, source }),
        };
        let owner_path = owner_marker_path(&path);
        match OpenOptions::new().write(true).create_new(true).open(&owner_path) {
            Ok(mut owner) => {
                let setup = (|| -> std::io::Result<()> {
                    // Take the sidecar lock before the ownership text exists: cleanup only deletes
                    // a stage whose sidecar carries the text and is unlocked, so it can never
                    // mistake a live stage for an abandoned one between write and lock.
                    match owner.try_lock() {
                        Ok(()) => {}
                        Err(std::fs::TryLockError::WouldBlock) => {
                            return Err(std::io::Error::new(std::io::ErrorKind::WouldBlock, "staging owner lock is busy"))
                        }
                        Err(std::fs::TryLockError::Error(e)) => return Err(e),
                    }
                    owner.write_all(STAGING_OWNER_TEXT)?;
                    owner.sync_all()
                })();
                if let Err(source) = setup {
                    drop(owner);
                    drop(file);
                    let _ = std::fs::remove_file(&path);
                    let _ = std::fs::remove_file(&owner_path);
                    return Err(Error::Io { path: owner_path, source });
                }
                return Ok((path, file, owner_path, owner));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                drop(file);
                let _ = std::fs::remove_file(&path);
                continue;
            }
            Err(source) => {
                drop(file);
                let _ = std::fs::remove_file(&path);
                return Err(Error::Io { path: owner_path, source });
            }
        }
    }
    Err(Error::Io {
        path: parent.to_path_buf(),
        source: std::io::Error::other("could not create a private Basalt staging file"),
    })
}

fn owner_marker_path(staging: &Path) -> PathBuf {
    let mut name = staging.file_name().unwrap_or_default().to_os_string();
    name.push(STAGING_OWNER_SUFFIX);
    staging.with_file_name(name)
}

fn is_staging_name(name: &str) -> bool {
    let Some(mid) = name.strip_prefix(STAGING_PREFIX).and_then(|n| n.strip_suffix(STAGING_SUFFIX)) else { return false };
    let mut parts = mid.split('-');
    let (Some(pid), Some(nanos), Some(n), Some(attempt), None) = (parts.next(), parts.next(), parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    !pid.is_empty()
        && pid.bytes().all(|b| b.is_ascii_digit())
        && !nanos.is_empty()
        && nanos.bytes().all(|b| b.is_ascii_hexdigit())
        && !n.is_empty()
        && n.bytes().all(|b| b.is_ascii_digit())
        && !attempt.is_empty()
        && attempt.bytes().all(|b| b.is_ascii_digit())
}

fn plain_regular_file(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file() && !crate::reparse::metadata_is_link(path, &meta))
}

fn is_owned_owner_marker(path: &Path) -> bool {
    plain_regular_file(path)
        && std::fs::symlink_metadata(path).is_ok_and(|m| m.len() == STAGING_OWNER_TEXT.len() as u64)
        && std::fs::read(path).is_ok_and(|bytes| bytes == STAGING_OWNER_TEXT)
}

/// Remove abandoned hidden staging files from earlier interrupted runs in `parent`. A file is
/// only removed when its name is our reserved staging pattern, it is a plain regular file (no
/// link/reparse), its sidecar marker has the exact ownership text, and the marker is not locked by
/// a live attempt. User files (including `<dst>.partial`) and foreign files are never touched.
fn cleanup_abandoned_staging(limits: &Limits, parent: &Path) {
    let Ok(entries) = std::fs::read_dir(parent) else { return };
    let mut refunds: Vec<Deleted> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        if is_staging_name(&name) {
            if !plain_regular_file(&path) {
                continue;
            }
            let owner_path = owner_marker_path(&path);
            if !is_owned_owner_marker(&owner_path) {
                continue;
            }
            let Ok(owner_file) = OpenOptions::new().read(true).write(true).open(&owner_path) else { continue };
            if owner_file.try_lock().is_err() {
                continue;
            }
            let freed = std::fs::symlink_metadata(&path).map(|m| m.len()).unwrap_or(0);
            if std::fs::remove_file(&path).is_ok() {
                drop(owner_file);
                let _ = std::fs::remove_file(&owner_path);
                refunds.push(Deleted { path, freed });
            }
        } else if let Some(stage_name) = name.strip_suffix(STAGING_OWNER_SUFFIX) {
            // Orphan sidecar from a success/failure whose stage is already gone.
            if !is_staging_name(stage_name) || parent.join(stage_name).exists() || !is_owned_owner_marker(&path) {
                continue;
            }
            let Ok(owner_file) = OpenOptions::new().read(true).write(true).open(&path) else { continue };
            if owner_file.try_lock().is_ok() {
                drop(owner_file);
                let _ = std::fs::remove_file(&path);
            }
        }
    }
    if let Some(b) = &limits.budget {
        if !refunds.is_empty() {
            let _ = b.give_back_deleted(&refunds, "abandoned Basalt staging file was deleted");
        }
    }
}

/// Deletes the unfinished output of a run (`dst.partial`) and gives back what the ledger charged for it - but only when it is
/// really gone: a partial whose delete failed still holds its bytes on disk, so they stay counted and keep their record, and a
/// later run (or the cache page) can give them back once it really deletes them. Bytes that were on disk before the ledger existed
/// have no record and are never given back; the meter is finished first, so what this run charged reaches the ledger before the
/// refund takes it out again.
pub(crate) fn delete_unfinished(limits: &Limits, partial: &Path, tally: Option<&Tally>, what: &str) {
    if !partial.exists() {
        return;
    }
    let freed = std::fs::metadata(partial).map(|m| m.len()).unwrap_or(0);
    let gone = match std::fs::remove_file(partial) {
        Ok(()) => true,
        Err(_) => !partial.exists(),
    };
    if !gone {
        return;
    }
    if let Some(t) = tally {
        let _ = t.finish();
    }
    if let Some(b) = &limits.budget {
        let _ = b.give_back_deleted(&[Deleted { path: partial.to_path_buf(), freed }], what);
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_inner(
    src: &Path,
    patch: &Path,
    dst: &Path,
    partial: &Path,
    out: File,
    header: &PatchHeader,
    records: &[Record],
    limits: &Limits,
    tally: Option<&plinth_runtime::budget::Tally>,
    sink: &dyn Progress,
) -> Result<(String, String)> {
    let task = "apply basalt delta".to_string();
    let what = format!("Applying {} to {} ({:.1} GB)", patch.display(), src.display(), header.file_size as f64 / 1e9);
    let mut s = Stream {
        src,
        dst,
        partial,
        limits,
        tally,
        sink,
        src_h: Sha256::new(),
        dst_h: Sha256::new(),
        out: BufWriter::with_capacity(BUF, out),
        written: 0,
        total: header.file_size,
        next_check: CHECK_EVERY,
        last: Instant::now() - Duration::from_secs(1),
        task: task.clone(),
        what: what.clone(),
    };
    sink.event(ProgressEvent { task: task.clone(), done_bytes: 0, total_bytes: Some(header.file_size), message: Some(what.clone()) });
    let mut src_f = BufReader::with_capacity(BUF, File::open(src).at(src)?);
    let mut patch_f = BufReader::with_capacity(BUF, File::open(patch).at(patch)?);
    patch_f.seek(SeekFrom::Start(HEADER_BYTES)).at(patch)?;
    let mut cursor = 0u64;
    let mut buf = vec![0u8; BUF];
    for r in records {
        // the record header comes right before its payload; `read_records` already checked both
        let mut rec = [0u8; RECORD_BYTES as usize];
        patch_f.read_exact(&mut rec).map_err(|e| Error::Io { path: patch.to_path_buf(), source: e })?;
        let gap = r.offset - cursor;
        s.from_src(&mut src_f, gap, true)?;
        // The source span the payload replaces is still read: its SHA-256 is checked over the whole file.
        s.from_src(&mut src_f, r.length, false)?;
        let mut left = r.length;
        while left > 0 {
            if sink.cancelled() {
                return Err(Error::Cancelled);
            }
            let take = left.min(buf.len() as u64) as usize;
            patch_f.read_exact(&mut buf[..take]).map_err(|e| Error::Io { path: patch.to_path_buf(), source: e })?;
            s.write(&buf[..take])?;
            left -= take as u64;
        }
        cursor = r.offset + r.length;
        s.emit(false);
    }
    let tail = header.file_size.saturating_sub(cursor);
    if tail > 0 {
        s.from_src(&mut src_f, tail, true)?;
    }
    if s.written != header.file_size {
        return Err(Error::Unsupported(format!("the patch rebuilt {} bytes, not the {} it names", s.written, header.file_size)));
    }
    let src_sha = hex::encode(s.src_h.finalize());
    let dst_sha = hex::encode(s.dst_h.finalize());
    if src_sha != header.src_hex() {
        return Err(Error::HashMismatch { path: src.to_path_buf(), expected: header.src_hex(), actual: src_sha });
    }
    if dst_sha != header.dst_hex() {
        return Err(Error::HashMismatch { path: dst.to_path_buf(), expected: header.dst_hex(), actual: dst_sha });
    }
    s.out.flush().at(dst)?;
    s.out.get_ref().sync_all().at(dst)?;
    drop(s.out);
    // The verified output takes the final name; an older file there (a wrong pack) is replaced only now.
    if dst.exists() {
        std::fs::remove_file(dst).at(dst)?;
    }
    std::fs::rename(partial, dst).at(dst)?;
    // The bytes were charged to `….partial`; the file that exists is `dst`, so the record follows the rename (before the meter
    // is finished, so the move lands in the same ledger as the charge).
    if let Some(t) = tally {
        let _ = t.rename_charged(partial, dst);
    }
    sink.event(ProgressEvent { task: task.clone(), done_bytes: header.file_size, total_bytes: Some(header.file_size), message: Some(format!("{} is verified and in place", dst.display())) });
    Ok((hex::encode(header.src_sha256), dst_sha))
}

/// The old predictable partial name `<name>.partial` for `dst`. `apply` no longer writes to or
/// deletes this path; it is kept for callers/tests that inspect or clean that legacy name, which
/// may belong to the person.
pub fn partial_path(dst: &Path) -> PathBuf {
    let mut name = dst.file_name().map(|n| n.to_os_string()).unwrap_or_else(|| "pack.basalt".into());
    name.push(".partial");
    dst.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abandoned_staging_cleanup_only_removes_owned_plain_stages() {
        let t = tempfile::tempdir().unwrap();
        let parent = t.path();
        let owned = parent.join(".plinth-bpdelta-1-abc-0-0.partial");
        std::fs::write(&owned, vec![7u8; 32]).unwrap();
        std::fs::write(owner_marker_path(&owned), STAGING_OWNER_TEXT).unwrap();
        let orphan_marker = parent.join(".plinth-bpdelta-2-abc-0-0.partial.owner");
        std::fs::write(&orphan_marker, STAGING_OWNER_TEXT).unwrap();
        let user_fixed = parent.join("out.basalt.partial");
        std::fs::write(&user_fixed, b"user fixed partial").unwrap();
        let foreign = parent.join(".plinth-bpdelta-not-a-stage.partial");
        std::fs::write(&foreign, b"foreign hidden file").unwrap();
        let no_owner = parent.join(".plinth-bpdelta-3-abc-0-0.partial");
        std::fs::write(&no_owner, b"no ownership sidecar").unwrap();
        let active = parent.join(".plinth-bpdelta-4-abc-0-0.partial");
        std::fs::write(&active, vec![9u8; 32]).unwrap();
        let active_owner = owner_marker_path(&active);
        std::fs::write(&active_owner, STAGING_OWNER_TEXT).unwrap();
        let held = OpenOptions::new().read(true).write(true).open(&active_owner).unwrap();
        held.try_lock().unwrap();

        let limits = Limits::default();
        cleanup_abandoned_staging(&limits, parent);
        assert!(!owned.exists() && !owner_marker_path(&owned).exists(), "abandoned owned stage reclaimed");
        assert!(!orphan_marker.exists(), "orphan owner marker reclaimed");
        assert_eq!(std::fs::read(&user_fixed).unwrap(), b"user fixed partial", "user .partial untouched");
        assert_eq!(std::fs::read(&foreign).unwrap(), b"foreign hidden file", "foreign hidden file untouched");
        assert_eq!(std::fs::read(&no_owner).unwrap(), b"no ownership sidecar", "unowned matching name untouched");
        assert!(active.exists(), "an actively locked stage is left alone");

        drop(held);
        cleanup_abandoned_staging(&limits, parent);
        assert!(!active.exists() && !active_owner.exists(), "released stage can be reclaimed on the next pass");
    }

    #[test]
    fn staging_file_names_stay_short_for_long_destination_names() {
        let t = tempfile::tempdir().unwrap();
        let dst = t.path().join(format!("{}.basalt", "a".repeat(248)));
        let (path, file, owner_path, owner_file) = create_staging_file(&dst).unwrap();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.len() <= 255, "staging component must fit the common filename limit: {} bytes", name.len());
        assert!(is_staging_name(&name), "{name}");
        drop(owner_file);
        drop(file);
        assert!(is_owned_owner_marker(&owner_path), "sidecar carries the ownership text");
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(&owner_path);
    }
}
