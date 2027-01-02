//! Content-addressed store.
//!
//! Layout under the store root:
//!
//! ```text
//! <root>/sha256/<first 2 hex>/<64 hex>   blobs
//! <root>/index.json                      size, storage kind and referencing manifests
//! <root>/tmp/                            staging area for imports and gc leftovers
//! ```
//!
//! The store only ever creates, renames and deletes paths inside its root. Importing a file
//! makes a hardlink of it; the original is read, never written, renamed or deleted.
//! The store is single-writer: do not run two mutating processes against one root.

mod index;

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use crate::error::{Error, IoContext, Result};
use crate::hash::{check_sha256, sha256_file, BUF_SIZE};

pub use index::{BlobEntry, Index, Storage, INDEX_VERSION};

/// Space that must stay free after a fallback copy. A half GiB is still far more than a write needs to fail safely, and the
/// old 1 GiB refused copies a drive with room for them (see the download reserve in plinth-runtime, same value).
pub const DEFAULT_COPY_RESERVE: u64 = 512 << 20;

/// Creates hardlinks. A trait so tests can force the failure path.
pub trait Linker: Send + Sync {
    fn hard_link(&self, original: &Path, link: &Path) -> std::io::Result<()>;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct StdLinker;

impl Linker for StdLinker {
    fn hard_link(&self, original: &Path, link: &Path) -> std::io::Result<()> {
        fs::hard_link(original, link)
    }
}

/// Whether a failed hardlink may fall back to a copy.
#[derive(Debug, Clone, Copy)]
pub struct CopyPolicy {
    pub allow: bool,
    /// Free space that must remain on the target volume after the copy.
    pub reserve_bytes: u64,
}

impl CopyPolicy {
    pub const fn forbid() -> Self {
        CopyPolicy { allow: false, reserve_bytes: DEFAULT_COPY_RESERVE }
    }
    pub const fn allow() -> Self {
        CopyPolicy { allow: true, reserve_bytes: DEFAULT_COPY_RESERVE }
    }
}

impl Default for CopyPolicy {
    fn default() -> Self {
        CopyPolicy::forbid()
    }
}

#[derive(Debug, Default, Clone)]
pub struct ImportOptions {
    pub copy: CopyPolicy,
    /// Fail (and store nothing) unless the file hashes to this value.
    pub expect_sha256: Option<String>,
    /// Record a reference from this manifest id to the blob.
    pub manifest: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    Hardlinked,
    Copied,
    /// The blob was already in the store; nothing new was stored.
    AlreadyPresent,
}

#[derive(Debug, Clone)]
pub struct ImportOutcome {
    pub hash: String,
    pub size: u64,
    pub blob: PathBuf,
    pub placement: Placement,
    /// Human-readable notes. Non-empty whenever extra disk space was used.
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct MaterializeOutcome {
    pub dest: PathBuf,
    pub placement: Placement,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlobProblem {
    pub hash: String,
    pub problem: String,
}

#[derive(Debug, Clone, Default)]
pub struct VerifyReport {
    pub checked: usize,
    pub bytes: u64,
    pub problems: Vec<BlobProblem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GcKind {
    /// In the index with no referencing manifest.
    Unreferenced,
    /// A blob file the index does not know about.
    Untracked,
    /// A leftover of an interrupted import.
    TmpLeftover,
}

#[derive(Debug, Clone)]
pub struct GcItem {
    pub kind: GcKind,
    pub hash: Option<String>,
    pub path: PathBuf,
    pub size: u64,
}

#[derive(Debug, Clone, Default)]
pub struct GcReport {
    pub items: Vec<GcItem>,
    /// Sum of `items[..].size`. Disk space is only released for blobs that no other hardlink
    /// (for example the original file) still points at.
    pub bytes: u64,
    /// `true` when files were actually deleted.
    pub deleted: bool,
}

pub struct Cas {
    root: PathBuf,
    linker: Box<dyn Linker>,
    index: Index,
}

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Removes a staging file on drop unless it was handed over. When `root` is set, the file is
/// only removed while every directory between the store root and it is still a plain directory,
/// so a redirected store folder cannot turn cleanup into an outside delete.
struct TmpGuard {
    path: Option<PathBuf>,
    root: Option<PathBuf>,
}

impl TmpGuard {
    fn new(path: PathBuf, root: Option<PathBuf>) -> Self {
        TmpGuard { path: Some(path), root }
    }
    fn path(&self) -> &Path {
        self.path.as_deref().expect("guard already disarmed")
    }
    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for TmpGuard {
    fn drop(&mut self) {
        let Some(p) = &self.path else { return };
        if let Some(root) = &self.root {
            if !path_under_plain_dirs(root, p) {
                return;
            }
        }
        let _ = fs::remove_file(p);
    }
}

impl Cas {
    /// Open the store at `root`, creating the directory skeleton if needed.
    pub fn open(root: impl Into<PathBuf>) -> Result<Cas> {
        Cas::open_with_linker(root, Box::new(StdLinker))
    }

    pub fn open_with_linker(root: impl Into<PathBuf>, linker: Box<dyn Linker>) -> Result<Cas> {
        let root = normalize_root_path(&root.into());
        let mut cas = Cas { root, linker, index: Index::default() };
        cas.ensure_skeleton()?;
        cas.index = Index::load(&cas.root.join("index.json"))?;
        Ok(cas)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn index(&self) -> &Index {
        &self.index
    }

    pub fn entry(&self, hash: &str) -> Option<&BlobEntry> {
        self.index.blobs.get(hash)
    }

    /// Path of a blob. The hash is validated, so this can never leave `<root>/sha256`.
    pub fn blob_path(&self, hash: &str) -> Result<PathBuf> {
        check_sha256(hash)?;
        Ok(self.root.join("sha256").join(&hash[..2]).join(hash))
    }

    /// `true` when the blob file exists with exactly `size` bytes. Metadata only, no hashing.
    pub fn has_blob(&self, hash: &str, size: u64) -> bool {
        matches!(self.stored_size(hash), Some(s) if s == size)
    }

    /// Size of the blob file on disk, if it exists as a plain file reached through plain folders
    /// and the index knows it. Links and junctions are never followed.
    pub fn stored_size(&self, hash: &str) -> Option<u64> {
        let entry = self.index.blobs.get(hash)?;
        let path = self.existing_plain_blob(hash).ok().flatten()?;
        let meta = fs::symlink_metadata(&path).ok()?;
        let len = meta.len();
        (len == entry.size).then_some(len)
    }

    fn save(&self) -> Result<()> {
        // The index lives directly under the root; its temp is staged under plain `tmp/` only when
        // that directory is a plain directory, otherwise beside the index, so a linked `tmp` can
        // never redirect the write outside the store. (GC may run with a linked shard/tmp that it
        // skips, and still saves its index update safely.)
        self.require_root_plain()?;
        let path = self.root.join("index.json");
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() && !is_link_meta(&meta) => {}
            Ok(_) => return Err(Error::OutsideRoot { path, root: self.root.clone() }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(Error::Io { path, source: e }),
        }
        self.index.save_atomic(&path)
    }

    fn new_tmp(&self) -> Result<PathBuf> {
        self.ensure_skeleton()?;
        let n = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        for attempt in 0..64u64 {
            let path = self.root.join("tmp").join(format!("import-{}-{nanos:x}-{n}-{attempt}", std::process::id()));
            match fs::symlink_metadata(&path) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(path),
                Ok(_) => continue,
                Err(e) => return Err(Error::Io { path, source: e }),
            }
        }
        Err(Error::Io {
            path: self.root.join("tmp"),
            source: std::io::Error::other("could not choose a private import staging name"),
        })
    }

    // ---------------------------------------------------------------- import

    /// Hash `src` (streaming), then store it by hardlink.
    ///
    /// The hardlink is made first, into the staging area, and the staged name is what gets
    /// hashed. A cross-volume source therefore fails immediately, before anything is read.
    pub fn import(&mut self, src: &Path, opts: &ImportOptions) -> Result<ImportOutcome> {
        if let Some(h) = &opts.expect_sha256 {
            check_sha256(h)?;
        }
        self.ensure_skeleton()?;
        // A symbolic link is resolved to the regular file it names before it is hashed and linked.
        // Hard-linking the link itself would put a link in the store: deleting the source link, or
        // its target, would then break the blob even though its bytes were verified.
        let link_meta = fs::symlink_metadata(src).at(src)?;
        let source = if link_meta.file_type().is_symlink() {
            let target = fs::canonicalize(src).at(src)?;
            let target_meta = fs::metadata(&target).at(src)?;
            if !target_meta.is_file() {
                return Err(Error::NotAFile { path: src.into() });
            }
            target
        } else {
            src.to_path_buf()
        };
        let before = fs::metadata(&source).at(src)?;
        if !before.is_file() {
            return Err(Error::NotAFile { path: src.into() });
        }

        let tmp_path = self.new_tmp()?;
        let mut warnings = Vec::new();

        let (hash, size, mut placement, mut tmp) = match self.linker.hard_link(&source, &tmp_path) {
            Ok(()) => {
                let guard = TmpGuard::new(tmp_path.clone(), Some(self.root.clone()));
                let linked = fs::symlink_metadata(guard.path()).at(src)?;
                if linked.file_type().is_symlink() || !linked.file_type().is_file() {
                    return Err(Error::NotAFile { path: src.into() });
                }
                let (h, n) = sha256_file(guard.path())?;
                (h, n, Placement::Hardlinked, guard)
            }
            Err(e) => {
                let reason = describe_link_error(&e);
                if !opts.copy.allow {
                    return Err(Error::LinkFailed {
                        src: src.into(),
                        dst: tmp_path.into(),
                        reason,
                        cross_volume: is_cross_volume(&e),
                        size: before.len(),
                    });
                }
                ensure_space(&self.root, before.len(), opts.copy.reserve_bytes)?;
                let (h, n) = copy_hashing(&source, &tmp_path).at(src)?;
                let guard = TmpGuard::new(tmp_path.clone(), Some(self.root.clone()));
                warnings.push(format!(
                    "hardlink failed ({reason}); copied {n} bytes into the store,                      this uses extra disk space"
                ));
                (h, n, Placement::Copied, guard)
            }
        };

        // The source must not have been modified while we read it.
        let after = fs::metadata(&source).at(src)?;
        if after.len() != before.len() || size != before.len() || after.modified().ok() != before.modified().ok() {
            return Err(Error::SourceChanged { path: src.into() });
        }
        if let Some(expected) = &opts.expect_sha256 {
            if *expected != hash {
                return Err(Error::HashMismatch {
                    path: src.into(),
                    expected: expected.clone(),
                    actual: hash,
                });
            }
        }

        let blob = self.blob_path(&hash)?;
        let parent = self.ensure_shard_dir(&hash)?;
        self.assert_canonical_beneath_root(&parent)?;
        match fs::symlink_metadata(&blob) {
            Ok(meta) if meta.is_file() && !is_link_meta(&meta) => {
                let have = meta.len();
                if have != size {
                    return Err(Error::CorruptBlob {
                        hash,
                        problem: format!(
                            "stored blob has {have} bytes but the imported file has {size};                              run verify and gc before importing again"
                        ),
                    });
                }
                // Same size is not the same content: a damaged blob under this name must not be reused.
                // The incoming file was just hashed as `hash`, so replacing the corrupt stored copy with
                // it repairs the entry instead of silently accepting damaged bytes.
                let (stored_hash, _) = sha256_file(&blob)?;
                if stored_hash == hash {
                    placement = Placement::AlreadyPresent;
                    warnings.clear();
                } else {
                    self.move_staged_blob(&mut tmp, &blob)?;
                    warnings.push(format!(
                        "the stored blob for {hash} was corrupt (its content hashed to {stored_hash});                          replaced it with the verified import"
                    ));
                }
            }
            Ok(_) => return Err(Error::OutsideRoot { path: blob, root: self.root.clone() }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                self.move_staged_blob(&mut tmp, &blob)?;
            }
            Err(e) => return Err(Error::Io { path: blob, source: e }),
        }

        let storage = match placement {
            Placement::Copied => Storage::Copy,
            _ => Storage::Hardlink,
        };
        self.index.blobs.entry(hash.clone()).or_insert_with(|| BlobEntry {
            size,
            storage,
            added_unix: index::now_unix(),
            manifests: Default::default(),
        });
        if let Some(m) = &opts.manifest {
            if let Some(e) = self.index.blobs.get_mut(&hash) {
                e.manifests.insert(m.clone());
            }
        }
        self.save()?;

        Ok(ImportOutcome { hash, size, blob, placement, warnings })
    }

    /// Move one verified staging file to a blob path, rechecking that both ends still live through
    /// plain folders inside the root and that the staged entry is a regular file.
    fn move_staged_blob(&self, tmp: &mut TmpGuard, blob: &Path) -> Result<()> {
        let parent = blob.parent().ok_or_else(|| Error::OutsideRoot { path: blob.into(), root: self.root.clone() })?;
        if !path_under_plain_dirs(&self.root, blob)
            || !path_under_plain_dirs(&self.root, tmp.path())
            || !plain_file(tmp.path())
        {
            return Err(Error::OutsideRoot { path: tmp.path().into(), root: self.root.clone() });
        }
        self.assert_canonical_beneath_root(parent)?;
        fs::rename(tmp.path(), blob).at(blob)?;
        tmp.disarm();
        Ok(())
    }

    // ----------------------------------------------------------- materialize

    /// Make blob `hash` appear at `dest`, by hardlink if possible.
    ///
    /// Never overwrites: if `dest` exists it must already be a link to the same blob.
    pub fn materialize(
        &self,
        hash: &str,
        dest: &Path,
        copy: CopyPolicy,
    ) -> Result<MaterializeOutcome> {
        self.existing_plain_blob(hash)?.ok_or(Error::BlobMissing { hash: hash.into() })?;
        // Verify the stored bytes before linking them anywhere. Size alone cannot tell a same-size
        // corrupted blob from the content its name promises.
        self.verify_blob(hash)?;
        // Recheck after the read: the blob must still be a plain file reached through plain folders.
        let blob = self.existing_plain_blob(hash)?.ok_or(Error::BlobMissing { hash: hash.into() })?;
        let parent_of_blob = blob.parent().ok_or_else(|| Error::OutsideRoot { path: blob.clone(), root: self.root.clone() })?;
        self.assert_canonical_beneath_root(parent_of_blob)?;
        let meta = fs::symlink_metadata(&blob).at(&blob)?;

        // Check the directory entry itself (without following symlinks or junctions): a dangling
        // link still exists and must never be replaced. Metadata errors other than NotFound are
        // reported instead of being treated as "missing".
        match fs::symlink_metadata(dest) {
            Ok(_) => {
                if same_file::is_same_file(&blob, dest).unwrap_or(false) {
                    return Ok(MaterializeOutcome {
                        dest: dest.into(),
                        placement: Placement::AlreadyPresent,
                        warnings: vec![],
                    });
                }
                return Err(Error::DestinationExists { path: dest.into() });
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(Error::Io { path: dest.into(), source: e }),
        }
        let parent = dest.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        fs::create_dir_all(parent).at(parent)?;

        match self.linker.hard_link(&blob, dest) {
            Ok(()) => Ok(MaterializeOutcome {
                dest: dest.into(),
                placement: Placement::Hardlinked,
                warnings: vec![],
            }),
            Err(e) => {
                let reason = describe_link_error(&e);
                if !copy.allow {
                    return Err(Error::LinkFailed {
                        src: blob,
                        dst: dest.into(),
                        reason,
                        cross_volume: is_cross_volume(&e),
                        size: meta.len(),
                    });
                }
                ensure_space(parent, meta.len(), copy.reserve_bytes)?;
                // Copy into a fresh, owned hidden sibling in the same folder instead of a predictable
                // `<dest>.plinth-partial`: an existing user file or directory is never opened, overwritten
                // or removed, and cleanup only removes the exact file this invocation created.
                let mut partial = create_partial_beside(dest).at(dest)?;
                let (actual, n) = copy_hashing_to(&blob, partial.file_mut()).at(&blob)?;
                if actual != hash {
                    return Err(Error::CorruptBlob {
                        hash: hash.into(),
                        problem: format!("content hashes to {actual}; the copy was discarded"),
                    });
                }
                publish_partial_no_replace(&mut partial, dest)?;
                Ok(MaterializeOutcome {
                    dest: dest.into(),
                    placement: Placement::Copied,
                    warnings: vec![format!(
                        "hardlink failed ({reason}); copied {n} bytes to {},                          this uses extra disk space",
                        dest.display()
                    )],
                })
            }
        }
    }

    // ------------------------------------------------------------ references

    /// Record that `manifest` references each blob in `hashes`. Every blob must exist.
    pub fn add_refs<'a>(&mut self, manifest: &str, hashes: impl IntoIterator<Item = &'a str>) -> Result<()> {
        let hashes: Vec<&str> = hashes.into_iter().collect();
        for h in &hashes {
            check_sha256(h)?;
            if !self.index.blobs.contains_key(*h) {
                return Err(Error::BlobMissing { hash: (*h).into() });
            }
        }
        for h in hashes {
            self.index.blobs.get_mut(h).unwrap().manifests.insert(manifest.into());
        }
        self.save()
    }

    /// Drop a manifest's reference to only the specified blobs.
    pub fn remove_refs<'a>(&mut self, manifest: &str, hashes: impl IntoIterator<Item = &'a str>) -> Result<()> {
        for hash in hashes {
            if let Some(entry) = self.index.blobs.get_mut(hash) {
                entry.manifests.remove(manifest);
            }
        }
        self.save()
    }

    /// Drop every reference held by `manifest`. Returns how many blobs it referenced.
    pub fn remove_manifest(&mut self, manifest: &str) -> Result<usize> {
        let mut n = 0;
        for e in self.index.blobs.values_mut() {
            if e.manifests.remove(manifest) {
                n += 1;
            }
        }
        self.save()?;
        Ok(n)
    }

    // ----------------------------------------------------------- path checks

    fn require_root_plain(&self) -> Result<()> {
        if !plain_dir(&self.root) {
            return Err(Error::OutsideRoot { path: self.root.clone(), root: self.root.clone() });
        }
        Ok(())
    }

    fn ensure_root_dir(&self) -> Result<()> {
        match fs::symlink_metadata(&self.root) {
            Ok(meta) if meta.is_dir() && !is_link_meta(&meta) => Ok(()),
            Ok(_) => Err(Error::OutsideRoot { path: self.root.clone(), root: self.root.clone() }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir_all(&self.root).at(&self.root)?;
                self.require_root_plain()
            }
            Err(e) => Err(Error::Io { path: self.root.clone(), source: e }),
        }
    }

    /// Ensure a direct child directory is a plain directory, creating the entry atomically with
    /// `create_dir` if missing. Anything already at the path that is not a plain directory is refused.
    fn ensure_child_plain_dir(&self, path: &Path) -> Result<()> {
        for _ in 0..8 {
            match fs::symlink_metadata(path) {
                Ok(meta) if meta.is_dir() && !is_link_meta(&meta) => return Ok(()),
                Ok(_) => return Err(Error::OutsideRoot { path: path.into(), root: self.root.clone() }),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => match fs::create_dir(path) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(e) => return Err(Error::Io { path: path.into(), source: e }),
                },
                Err(e) => return Err(Error::Io { path: path.into(), source: e }),
            }
        }
        if plain_dir(path) {
            Ok(())
        } else {
            Err(Error::OutsideRoot { path: path.into(), root: self.root.clone() })
        }
    }

    fn ensure_skeleton(&self) -> Result<()> {
        self.ensure_root_dir()?;
        self.ensure_child_plain_dir(&self.root.join("sha256"))?;
        self.ensure_child_plain_dir(&self.root.join("tmp"))?;
        Ok(())
    }

    fn assert_canonical_beneath_root(&self, path: &Path) -> Result<()> {
        let root_canon = fs::canonicalize(&self.root).at(&self.root)?;
        let canon = fs::canonicalize(path).at(path)?;
        if !canon.starts_with(&root_canon) {
            return Err(Error::OutsideRoot { path: path.into(), root: self.root.clone() });
        }
        Ok(())
    }

    fn ensure_shard_dir(&self, hash: &str) -> Result<PathBuf> {
        check_sha256(hash)?;
        self.ensure_skeleton()?;
        let shard = self.root.join("sha256").join(&hash[..2]);
        self.ensure_child_plain_dir(&shard)?;
        Ok(shard)
    }

    /// Every existing ancestor between root and `path` must be a plain directory. A missing
    /// ancestor means the leaf is missing too and is left for the caller to report as not found.
    fn check_existing_parents_plain(&self, path: &Path) -> Result<()> {
        if !plain_dir(&self.root) {
            return Err(Error::OutsideRoot { path: self.root.clone(), root: self.root.clone() });
        }
        let rel = path.strip_prefix(&self.root).map_err(|_| Error::OutsideRoot { path: path.into(), root: self.root.clone() })?;
        let comps: Vec<Component> = rel.components().collect();
        let Some((_, dirs)) = comps.split_last() else {
            return Err(Error::OutsideRoot { path: path.into(), root: self.root.clone() });
        };
        let mut cur = self.root.clone();
        for part in dirs {
            let Component::Normal(name) = part else {
                return Err(Error::OutsideRoot { path: path.into(), root: self.root.clone() });
            };
            cur.push(name);
            match fs::symlink_metadata(&cur) {
                Ok(meta) if meta.is_dir() && !is_link_meta(&meta) => {}
                Ok(_) => return Err(Error::OutsideRoot { path: cur, root: self.root.clone() }),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(e) => return Err(Error::Io { path: cur, source: e }),
            }
        }
        Ok(())
    }

    /// The blob path when it exists as a plain regular file through plain folders; a missing blob
    /// is `None`; a link/junction/reparse point or redirected ancestor is an error.
    fn existing_plain_blob(&self, hash: &str) -> Result<Option<PathBuf>> {
        let blob = self.blob_path(hash)?;
        self.check_existing_parents_plain(&blob)?;
        match fs::symlink_metadata(&blob) {
            Ok(meta) if meta.is_file() && !is_link_meta(&meta) => {
                if let Some(parent) = blob.parent() {
                    self.assert_canonical_beneath_root(parent)?;
                }
                Ok(Some(blob))
            }
            Ok(_) => Err(Error::OutsideRoot { path: blob, root: self.root.clone() }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(Error::Io { path: blob, source: e }),
        }
    }

    // ---------------------------------------------------------------- verify

    /// Re-hash one blob. `Ok` means the bytes still match their name. The blob and every folder
    /// between it and the root must be plain (no symlink, junction or reparse point).
    pub fn verify_blob(&self, hash: &str) -> Result<()> {
        let blob = self.existing_plain_blob(hash)?.ok_or(Error::BlobMissing { hash: hash.into() })?;
        let meta = fs::symlink_metadata(&blob).at(&blob)?;
        if let Some(entry) = self.index.blobs.get(hash) {
            if entry.size != meta.len() {
                return Err(Error::CorruptBlob {
                    hash: hash.into(),
                    problem: format!("index says {} bytes, file has {}", entry.size, meta.len()),
                });
            }
        }
        let (actual, _) = sha256_file(&blob)?;
        if actual != hash {
            return Err(Error::CorruptBlob {
                hash: hash.into(),
                problem: format!("content hashes to {actual}"),
            });
        }
        Ok(())
    }

    /// Re-hash every indexed blob.
    pub fn verify_all(&self) -> VerifyReport {
        let mut report = VerifyReport::default();
        for (hash, entry) in &self.index.blobs {
            report.checked += 1;
            report.bytes += entry.size;
            if let Err(e) = self.verify_blob(hash) {
                let problem = match e {
                    Error::BlobMissing { .. } => "blob file is missing".to_string(),
                    Error::CorruptBlob { problem, .. } => problem,
                    other => other.to_string(),
                };
                report.problems.push(BlobProblem { hash: hash.clone(), problem });
            }
        }
        report
    }

    // -------------------------------------------------------------------- gc

    /// List blobs no manifest references, blob files the index lost track of, and staging
    /// leftovers. Nothing is deleted unless `delete` is `true`.
    ///
    /// Every directory walked or removed must be a plain directory: a symlink or Windows junction
    /// at `sha256`, a shard or `tmp` redirects the walk outside the store root and is skipped (or
    /// refused on deletion) instead of collecting or deleting files there.
    pub fn gc(&mut self, delete: bool) -> Result<GcReport> {
        if !plain_dir(&self.root) {
            return Err(Error::OutsideRoot { path: self.root.clone(), root: self.root.clone() });
        }
        let mut report = GcReport::default();

        for (hash, entry) in &self.index.blobs {
            if entry.manifests.is_empty() {
                let path = self.blob_path(hash)?;
                if !plain_file(&path) || !self.under_plain_dirs(&path) {
                    continue;
                }
                report.items.push(GcItem {
                    kind: GcKind::Unreferenced,
                    hash: Some(hash.clone()),
                    path,
                    size: entry.size,
                });
            }
        }

        let sha_dir = self.root.join("sha256");
        if plain_dir(&sha_dir) {
            for shard in read_dir_sorted(&sha_dir)? {
                if !plain_dir(&shard) {
                    continue;
                }
                for file in read_dir_sorted(&shard)? {
                    if !plain_file(&file) {
                        continue;
                    }
                    let Some(name) = file.file_name().and_then(|n| n.to_str()) else { continue };
                    if !crate::hash::is_valid_sha256(name)
                        || shard.file_name().and_then(|n| n.to_str()) != Some(&name[..2])
                        || self.index.blobs.contains_key(name)
                    {
                        continue;
                    }
                    let size = fs::metadata(&file).at(&file)?.len();
                    report.items.push(GcItem {
                        kind: GcKind::Untracked,
                        hash: Some(name.to_string()),
                        path: file,
                        size,
                    });
                }
            }
        }

        let tmp_dir = self.root.join("tmp");
        if plain_dir(&tmp_dir) {
            for file in read_dir_sorted(&tmp_dir)? {
                if plain_file(&file) {
                    let size = fs::metadata(&file).at(&file)?.len();
                    report.items.push(GcItem { kind: GcKind::TmpLeftover, hash: None, path: file, size });
                }
            }
        }

        report.bytes = report.items.iter().map(|i| i.size).sum();

        if delete {
            for item in &report.items {
                self.remove_inside_root(&item.path)?;
                if let Some(h) = &item.hash {
                    self.index.blobs.remove(h);
                }
                if let Some(parent) = item.path.parent() {
                    if parent != self.root.join("tmp") && plain_dir(parent) {
                        // Only succeeds when the two-hex directory is empty.
                        let _ = fs::remove_dir(parent);
                    }
                }
            }
            self.save()?;
            report.deleted = true;
        }
        Ok(report)
    }

    /// Delete the named blobs when no manifest references them any more, and nothing else: a blob another manifest
    /// still references stays, and a hash that is not in the index is left alone. Returns how many blobs and bytes left
    /// the disk.
    pub fn delete_unreferenced<'a>(&mut self, hashes: impl IntoIterator<Item = &'a str>) -> Result<(usize, u64)> {
        let mut deleted = 0usize;
        let mut bytes = 0u64;
        let mut saved = false;
        for hash in hashes {
            let Some(entry) = self.index.blobs.get(hash) else { continue };
            if !entry.manifests.is_empty() {
                continue;
            }
            let size = entry.size;
            let path = self.blob_path(hash)?;
            self.remove_inside_root(&path)?;
            if let Some(parent) = path.parent() {
                // Only succeeds when the two-hex directory is empty.
                let _ = fs::remove_dir(parent);
            }
            self.index.blobs.remove(hash);
            deleted += 1;
            bytes += size;
            saved = true;
        }
        if saved {
            self.save()?;
        }
        Ok((deleted, bytes))
    }

    /// The path is lexically below the root and every ancestor directory between them is a plain
    /// directory (no symlink/junction), so listing or deleting it can never follow a redirected folder.
    fn under_plain_dirs(&self, path: &Path) -> bool {
        path_under_plain_dirs(&self.root, path)
    }

    /// The only delete in this crate. Refuses anything that is not lexically inside the root,
    /// and refuses any link/junction along the path (the resolved parent must stay inside the
    /// canonical root) so a redirected directory can never delete a file outside the store.
    fn remove_inside_root(&self, path: &Path) -> Result<()> {
        let escapes = path.components().any(|c| matches!(c, Component::ParentDir));
        if escapes || !path.starts_with(&self.root) || path == self.root || !plain_dir(&self.root) {
            return Err(Error::OutsideRoot { path: path.into(), root: self.root.clone() });
        }
        let rel = path.strip_prefix(&self.root).map_err(|_| Error::OutsideRoot { path: path.into(), root: self.root.clone() })?;
        let mut cur = self.root.clone();
        let comps: Vec<Component> = rel.components().collect();
        let Some((last, dirs)) = comps.split_last() else {
            return Err(Error::OutsideRoot { path: path.into(), root: self.root.clone() });
        };
        for part in dirs {
            let Component::Normal(name) = part else {
                return Err(Error::OutsideRoot { path: path.into(), root: self.root.clone() });
            };
            cur.push(name);
            if !plain_dir(&cur) {
                return Err(Error::OutsideRoot { path: path.into(), root: self.root.clone() });
            }
        }
        let Component::Normal(name) = last else {
            return Err(Error::OutsideRoot { path: path.into(), root: self.root.clone() });
        };
        cur.push(name);
        match fs::symlink_metadata(&cur) {
            Ok(meta) if meta.file_type().is_file() && !is_link_meta(&meta) => {}
            Ok(_) => return Err(Error::OutsideRoot { path: path.into(), root: self.root.clone() }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(Error::Io { path: path.into(), source: e }),
        }
        let root_canon = fs::canonicalize(&self.root).at(&self.root)?;
        let parent = path.parent().ok_or_else(|| Error::OutsideRoot { path: path.into(), root: self.root.clone() })?;
        let parent_canon = fs::canonicalize(parent).at(parent)?;
        if !parent_canon.starts_with(&root_canon) {
            return Err(Error::OutsideRoot { path: path.into(), root: self.root.clone() });
        }
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(Error::Io { path: path.into(), source: e }),
        }
    }
}

pub(super) fn is_link_meta(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

pub(super) fn plain_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && !is_link_meta(&m))
}

pub(super) fn plain_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && !is_link_meta(&m))
}

/// Whether `path` is lexically below `root` and every directory between them is still a plain
/// directory (no symlink, junction or reparse point).
fn path_under_plain_dirs(root: &Path, path: &Path) -> bool {
    if !plain_dir(root) {
        return false;
    }
    let Ok(rel) = path.strip_prefix(root) else { return false };
    let comps: Vec<Component> = rel.components().collect();
    let Some((_, dirs)) = comps.split_last() else { return false };
    let mut cur = root.to_path_buf();
    for part in dirs {
        let Component::Normal(name) = part else { return false };
        cur.push(name);
        if !plain_dir(&cur) {
            return false;
        }
    }
    true
}

/// An owned temporary file created beside `dest` for materialize's copy fallback. It holds the
/// created file's identity, so dropping it removes the path only while it still names this exact
/// file; a pre-existing entry (including `<dest>.plinth-partial`) is never touched.
struct PartialFile {
    path: PathBuf,
    owner: Option<same_file::Handle>,
    armed: bool,
}

impl PartialFile {
    fn create(path: PathBuf, file: File) -> std::io::Result<Self> {
        let owner = match same_file::Handle::from_file(file) {
            Ok(handle) => handle,
            Err(e) => {
                // `create_new` made this path exclusively for us; remove that fresh file again.
                let _ = fs::remove_file(&path);
                return Err(e);
            }
        };
        Ok(PartialFile { path, owner: Some(owner), armed: true })
    }
    fn path(&self) -> &Path {
        &self.path
    }
    fn file_mut(&mut self) -> &mut File {
        self.owner.as_mut().expect("partial file is owned").as_file_mut()
    }
    fn disarm(&mut self) {
        self.armed = false;
    }
    fn cleanup_if_owned(&mut self) {
        let Some(owner) = &self.owner else { return };
        let still_ours = same_file::Handle::from_path(&self.path).is_ok_and(|current| &current == owner);
        if still_ours {
            let _ = fs::remove_file(&self.path);
        }
    }
    /// After a publish, remove the old partial name only if it still names this owned file (a
    /// hard-link publish leaves it behind; a moved publish already removed it), then disarm.
    fn finish_published(&mut self) {
        self.cleanup_if_owned();
        self.disarm();
    }
}

impl Drop for PartialFile {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        self.cleanup_if_owned();
    }
}

/// Publish the completed partial at `dest` without replacing any existing directory entry.
/// `no_replace_publish` uses an atomic no-replace move or hard link; when the destination exists
/// (including dangling symlinks/junctions created during the copy), the destination is preserved
/// and the owned partial is cleaned by its guard.
fn publish_partial_no_replace(partial: &mut PartialFile, dest: &Path) -> Result<()> {
    match no_replace_publish(partial.path(), dest) {
        Ok(()) => {
            partial.finish_published();
            Ok(())
        }
        Err(e) => {
            let destination_now_exists = fs::symlink_metadata(dest).is_ok();
            if destination_now_exists || e.kind() == std::io::ErrorKind::AlreadyExists {
                Err(Error::DestinationExists { path: dest.into() })
            } else {
                Err(Error::Io { path: dest.into(), source: e })
            }
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn no_replace_publish(src: &Path, dest: &Path) -> std::io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let src_c = CString::new(src.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "source path contains a NUL byte"))?;
    let dst_c = CString::new(dest.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "destination path contains a NUL byte"))?;
    let rc = unsafe { libc::renameat2(libc::AT_FDCWD, src_c.as_ptr(), libc::AT_FDCWD, dst_c.as_ptr(), libc::RENAME_NOREPLACE) };
    if rc == 0 {
        return Ok(());
    }
    let err = std::io::Error::last_os_error();
    match err.raw_os_error() {
        Some(libc::ENOSYS) | Some(libc::EINVAL) | Some(libc::EOPNOTSUPP) => publish_by_hardlink(src, dest),
        _ => Err(err),
    }
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
fn no_replace_publish(src: &Path, dest: &Path) -> std::io::Result<()> {
    publish_by_hardlink(src, dest)
}

/// A hard link is an atomic no-replace publication on the Unix fallback when a filesystem does not
/// support `RENAME_NOREPLACE` (or on Unix platforms without `renameat2`). The partial name is
/// cleaned by `finish_published`; if hard links are unsupported too, publication fails safely
/// instead of falling back to a replacing rename.
#[cfg(unix)]
fn publish_by_hardlink(src: &Path, dest: &Path) -> std::io::Result<()> {
    fs::hard_link(src, dest)
}

#[cfg(windows)]
fn no_replace_publish(src: &Path, dest: &Path) -> std::io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
    let src = win_wide_path(src);
    let dest = win_wide_path(dest);
    // No MOVEFILE_REPLACE_EXISTING: an existing destination (file, directory, symlink or
    // junction, even when dangling) makes the move fail instead of replacing it.
    let ok = unsafe { MoveFileExW(src.as_ptr(), dest.as_ptr(), 0) };
    if ok != 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// Convert a path to a NUL-terminated wide Windows path in verbatim form, so long destination
/// names and forward-slash spellings work with MoveFileExW without resolving links or `..`.
#[cfg(windows)]
fn win_wide_path(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut units: Vec<u16> = absolute.as_os_str().encode_wide().collect();
    for unit in &mut units {
        if *unit == b'/' as u16 {
            *unit = b'\\' as u16;
        }
    }
    let is_unc = units.starts_with(&[b'\\' as u16, b'\\' as u16]);
    let already_verbatim = units.starts_with(&[b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16]);
    let mut out = Vec::with_capacity(units.len() + 8);
    if already_verbatim {
        out.extend(units);
    } else if is_unc {
        out.extend("\\\\?\\UNC\\".encode_utf16());
        out.extend(&units[2..]);
    } else if units.len() >= 2 && units[1] == b':' as u16 {
        let first = units[0];
        if (b'A' as u16..=b'Z' as u16).contains(&first) || (b'a' as u16..=b'z' as u16).contains(&first) {
            out.extend("\\\\?\\".encode_utf16());
            out.extend(units);
        } else {
            out.extend(units);
        }
    } else {
        out.extend(units);
    }
    out.push(0);
    out
}

#[cfg(not(any(unix, windows)))]
fn no_replace_publish(_src: &Path, _dest: &Path) -> std::io::Result<()> {
    Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "atomic no-replace publish is not supported on this platform"))
}

/// Choose a fresh hidden partial name in `dest`'s own folder (so the final rename is atomic). The
/// name is random plus process/time/counter and independent of the destination basename, so a valid
/// long destination never fails with a too-long temporary component.
fn partial_candidate_beside(dest: &Path, attempt: u64) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let mut random = [0u8; 8];
    let _ = getrandom::fill(&mut random);
    let parent = dest.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    parent.join(format!(".plinth-partial-{}-{nanos:x}-{n}-{attempt}-{}", std::process::id(), hex::encode(random)))
}

/// Create the hidden partial file beside `dest`, retrying with a fresh name if a concurrent or
/// pre-existing entry already occupies a candidate. `create_new` never opens or truncates an
/// existing file or directory.
fn create_partial_beside(dest: &Path) -> std::io::Result<PartialFile> {
    create_owned_partial(|attempt| partial_candidate_beside(dest, attempt))
}

fn create_owned_partial(mut candidate: impl FnMut(u64) -> PathBuf) -> std::io::Result<PartialFile> {
    for attempt in 0..64u64 {
        let path = candidate(attempt);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return PartialFile::create(path, file),
            // Windows reports an existing directory as PermissionDenied, so retry whenever the
            // candidate path already exists, not only on AlreadyExists.
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists || fs::symlink_metadata(&path).is_ok() => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "could not choose a fresh temporary file beside the destination"))
}

/// Normalize a store root lexically (drop `.` and trailing separators) without resolving links or
/// collapsing `..` across unchecked ancestors. `symlink_metadata("link/.")` on Unix would otherwise
/// report the target directory and let a linked root pass the plain-directory check.
fn normalize_root_path(path: &Path) -> PathBuf {
    let mut prefix: Option<std::ffi::OsString> = None;
    let mut rooted = false;
    let mut parts: Vec<std::ffi::OsString> = Vec::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => prefix = Some(p.as_os_str().to_owned()),
            Component::RootDir => rooted = true,
            Component::CurDir => {}
            Component::ParentDir => parts.push(std::ffi::OsString::from("..")),
            Component::Normal(name) => parts.push(name.to_owned()),
        }
    }
    let mut out = PathBuf::new();
    if let Some(prefix) = prefix {
        out.push(prefix);
    }
    if rooted {
        out.push(if cfg!(windows) { "\\" } else { "/" });
    }
    for part in parts {
        out.push(part);
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    out
}

fn read_dir_sorted(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut v = Vec::new();
    for entry in fs::read_dir(dir).at(dir)? {
        v.push(entry.at(dir)?.path());
    }
    v.sort();
    Ok(v)
}

fn is_cross_volume(e: &std::io::Error) -> bool {
    if e.kind() == std::io::ErrorKind::CrossesDevices {
        return true;
    }
    // ERROR_NOT_SAME_DEVICE on Windows, EXDEV elsewhere.
    #[cfg(windows)]
    const NOT_SAME_DEVICE: i32 = 17;
    #[cfg(not(windows))]
    const NOT_SAME_DEVICE: i32 = 18;
    e.raw_os_error() == Some(NOT_SAME_DEVICE)
}

fn describe_link_error(e: &std::io::Error) -> String {
    if is_cross_volume(e) {
        format!("different volume: {e}")
    } else {
        e.to_string()
    }
}

/// Fail unless `needed + reserve` bytes are free on the volume holding `dir`.
fn ensure_space(dir: &Path, needed: u64, reserve: u64) -> Result<()> {
    let available = fs4::available_space(dir).at(dir)?;
    if available < needed.saturating_add(reserve) {
        return Err(Error::InsufficientSpace {
            dir: dir.into(),
            needed,
            available,
            reserve,
        });
    }
    Ok(())
}

/// Copy `src` to a new file `dst`, hashing the bytes as they pass. Returns `(sha256, length)`.
/// On error the partial `dst` is removed (only if this call created it).
fn copy_hashing(src: &Path, dst: &Path) -> std::io::Result<(String, u64)> {
    let mut created = false;
    let result = (|| {
        let mut input = File::open(src)?;
        let mut output = OpenOptions::new().write(true).create_new(true).open(dst)?;
        created = true;
        copy_hashing_to_file(&mut input, &mut output)
    })();
    if result.is_err() && created {
        let _ = fs::remove_file(dst);
    }
    result
}

/// Copy `src` into an already-created, invocation-owned file, hashing the bytes as they pass.
fn copy_hashing_to(src: &Path, dst: &mut File) -> std::io::Result<(String, u64)> {
    let mut input = File::open(src)?;
    copy_hashing_to_file(&mut input, dst)
}

fn copy_hashing_to_file(input: &mut File, output: &mut File) -> std::io::Result<(String, u64)> {
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; BUF_SIZE];
    let mut total = 0u64;
    loop {
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        output.write_all(&buf[..n])?;
        total += n as u64;
    }
    output.sync_all()?;
    Ok((hex::encode(hasher.finalize()), total))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delete_guard_refuses_paths_outside_the_root() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("store");
        let outside = dir.path().join("precious.bin");
        fs::write(&outside, b"keep").unwrap();
        let cas = Cas::open(&root).unwrap();

        assert!(matches!(cas.remove_inside_root(&outside), Err(Error::OutsideRoot { .. })));
        let sneaky = root.join("sha256").join("..").join("..").join("precious.bin");
        assert!(matches!(cas.remove_inside_root(&sneaky), Err(Error::OutsideRoot { .. })));
        assert!(matches!(cas.remove_inside_root(&root), Err(Error::OutsideRoot { .. })));
        assert_eq!(fs::read(&outside).unwrap(), b"keep");

        let inside = root.join("tmp").join("x");
        fs::write(&inside, b"x").unwrap();
        cas.remove_inside_root(&inside).unwrap();
        assert!(!inside.exists());
    }

    #[test]
    fn materialize_copy_temp_name_is_short_even_for_a_long_destination_name() {
        let name = format!("{}.bin", "a".repeat(248));
        let dest = PathBuf::from("dir").join(&name);
        let tmp = partial_candidate_beside(&dest, 0);
        let tmp_name = tmp.file_name().unwrap().to_string_lossy();
        assert!(tmp_name.len() <= 255, "temp component must fit the common filename limit: {} bytes", tmp_name.len());
        assert!(tmp_name.starts_with(".plinth-partial-"), "{tmp_name}");
        assert_eq!(tmp.parent(), dest.parent());
    }

    #[test]
    fn partial_file_creation_retries_file_and_directory_collisions_without_removing_them() {
        let dir = tempfile::tempdir().unwrap();
        let taken_file = dir.path().join("taken-file");
        fs::write(&taken_file, b"user file").unwrap();
        let taken_dir = dir.path().join("taken-dir");
        fs::create_dir(&taken_dir).unwrap();
        fs::write(taken_dir.join("note.txt"), b"user note").unwrap();
        let fresh = dir.path().join("fresh-partial");
        let mut attempts = 0;
        let partial = create_owned_partial(|attempt| {
            attempts += 1;
            match attempt {
                0 => taken_file.clone(),
                1 => taken_dir.clone(),
                _ => fresh.clone(),
            }
        })
        .expect("a free candidate is chosen after collisions");
        assert_eq!(attempts, 3, "both an existing file and an existing directory are skipped");
        assert_eq!(partial.path(), fresh.as_path());
        assert_eq!(fs::read(&taken_file).unwrap(), b"user file");
        assert_eq!(fs::read(taken_dir.join("note.txt")).unwrap(), b"user note");
        drop(partial);
        assert!(!fresh.exists(), "the owned partial is cleaned up on drop");
        assert_eq!(fs::read(&taken_file).unwrap(), b"user file", "the pre-existing file is untouched");
        assert_eq!(fs::read(taken_dir.join("note.txt")).unwrap(), b"user note", "the pre-existing directory is untouched");
    }

    #[test]
    fn partial_file_drop_does_not_remove_a_replaced_entry() {
        let dir = tempfile::tempdir().unwrap();
        let partial = create_owned_partial(|attempt| dir.path().join(format!("partial-{attempt}"))).unwrap();
        let path = partial.path().to_path_buf();
        // Simulate another writer moving our temporary path away and putting its own file there.
        let moved = dir.path().join("moved-away");
        fs::rename(&path, &moved).unwrap();
        fs::write(&path, b"replacement user file").unwrap();
        drop(partial);
        assert_eq!(fs::read(&path).unwrap(), b"replacement user file", "cleanup must not delete a different file at the path");
        assert_eq!(fs::read(&moved).unwrap(), b"", "our own empty temporary file was only moved");
    }

    #[test]
    fn root_spelling_drops_dot_and_trailing_separator_without_resolving_links() {
        assert_eq!(normalize_root_path(Path::new("a/link/../store")), PathBuf::from("a/link/../store"));
        #[cfg(unix)]
        {
            assert_eq!(normalize_root_path(Path::new("/a/b/.")), PathBuf::from("/a/b"));
            assert_eq!(normalize_root_path(Path::new("/a/b/")), PathBuf::from("/a/b"));
            assert_eq!(normalize_root_path(Path::new("./a/./b")), PathBuf::from("a/b"));
            assert_eq!(normalize_root_path(Path::new("/a/link/../store")), PathBuf::from("/a/link/../store"));
        }
        #[cfg(windows)]
        {
            assert_eq!(normalize_root_path(Path::new(r"C:\a\b\.")), PathBuf::from(r"C:\a\b"));
            assert_eq!(normalize_root_path(Path::new(r"C:\a\b\")), PathBuf::from(r"C:\a\b"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_root_spelled_with_a_trailing_dot_or_slash_is_refused() {
        for suffix in ["/", "/."] {
            let dir = tempfile::tempdir().unwrap();
            let outside = dir.path().join("outside");
            fs::create_dir_all(&outside).unwrap();
            let link = dir.path().join("store-link");
            std::os::unix::fs::symlink(&outside, &link).unwrap();
            let spelling = PathBuf::from(format!("{}{suffix}", link.display()));
            let err = match Cas::open(&spelling) {
                Ok(_) => panic!("linked root with {suffix:?} must be refused"),
                Err(e) => e,
            };
            assert!(matches!(err, Error::OutsideRoot { .. }), "{suffix}: {err:?}");
            assert!(!outside.join("sha256").exists() && !outside.join("tmp").exists());
        }
    }

    #[cfg(unix)]
    #[test]
    fn root_with_a_symlinked_ancestor_and_parent_dir_keeps_os_meaning() {
        let dir = tempfile::tempdir().unwrap();
        let models = dir.path().join("models");
        let library = dir.path().join("disks").join("library");
        let subdir = library.join("subdir");
        fs::create_dir_all(&models).unwrap();
        fs::create_dir_all(&subdir).unwrap();
        std::os::unix::fs::symlink(&subdir, models.join("link")).unwrap();
        let spelled = models.join("link/../store");
        let cas = Cas::open(&spelled).unwrap();
        assert_eq!(cas.root(), spelled.as_path());
        let src = dir.path().join("src.bin");
        fs::write(&src, b"semantic store").unwrap();
        let mut cas = cas;
        let out = cas.import(&src, &ImportOptions::default()).unwrap();
        assert!(library.join("store").join("sha256").join(&out.hash[..2]).join(&out.hash).is_file());
        assert!(!models.join("store").exists(), "must not lexically collapse `..` into a different store");
    }
}
