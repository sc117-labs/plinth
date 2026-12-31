//! The blob index: `<root>/index.json`.
//!
//! One JSON document, rewritten atomically (write a sibling temp file, fsync, rename over the
//! old one). A crash leaves either the old or the new index, never a torn one. The blobs
//! themselves are the source of truth for existence; the index adds size and references.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::error::{Error, IoContext, Result};

pub const INDEX_VERSION: u32 = 1;

/// How a blob got into the store.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Storage {
    /// A second name for the imported file: no extra disk space.
    Hardlink,
    /// An independent copy: costs disk space.
    Copy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlobEntry {
    pub size: u64,
    pub storage: Storage,
    /// Seconds since the Unix epoch when the blob was first stored.
    pub added_unix: u64,
    /// Ids of the manifests that reference this blob. Empty means garbage-collectable.
    #[serde(default)]
    pub manifests: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Index {
    pub version: u32,
    pub blobs: BTreeMap<String, BlobEntry>,
}

impl Default for Index {
    fn default() -> Self {
        Index {
            version: INDEX_VERSION,
            blobs: BTreeMap::new(),
        }
    }
}

pub(crate) fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl Index {
    /// Load the index. A missing file is an empty index; an unreadable or redirected one is an
    /// error, so a damaged index is never silently replaced.
    pub fn load(path: &Path) -> Result<Index> {
        let bytes = match fs::symlink_metadata(path) {
            Ok(meta) => {
                if !meta.is_file() || super::is_link_meta(&meta) {
                    return Err(Error::OutsideRoot { path: path.into(), root: parent_dir(path).to_path_buf() });
                }
                check_plain_parent(path)?;
                match fs::read(path) {
                    Ok(b) => b,
                    Err(e) => return Err(Error::Io { path: path.into(), source: e }),
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Index::default()),
            Err(e) => return Err(Error::Io { path: path.into(), source: e }),
        };
        let index: Index = serde_json::from_slice(&bytes).map_err(|e| Error::BadIndex {
            path: path.into(),
            reason: e.to_string(),
        })?;
        if index.version != INDEX_VERSION {
            return Err(Error::BadIndex {
                path: path.into(),
                reason: format!(
                    "version {} is not supported (this build reads version {INDEX_VERSION})",
                    index.version
                ),
            });
        }
        Ok(index)
    }

    /// Write the index atomically through a fresh private sibling temp file, then rename it over
    /// `path`. A link/reparse point at `path` or its parent is refused, and a pre-existing temp name
    /// or user file is never overwritten or removed.
    pub fn save_atomic(&self, path: &Path) -> Result<()> {
        let parent = parent_dir(path);
        if !super::plain_dir(parent) {
            return Err(Error::OutsideRoot { path: path.into(), root: parent.to_path_buf() });
        }
        match fs::symlink_metadata(path) {
            Ok(meta) if meta.is_file() && !super::is_link_meta(&meta) => {}
            Ok(_) => return Err(Error::OutsideRoot { path: path.into(), root: parent.to_path_buf() }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(Error::Io { path: path.into(), source: e }),
        }
        let data = serde_json::to_vec_pretty(self).map_err(|source| Error::Json {
            path: path.into(),
            source,
        })?;
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let file_name = path.file_name().unwrap_or_else(|| std::ffi::OsStr::new("index.json"));
        // Stage the temp index inside the store's existing `tmp/` directory when it is a plain
        // directory, so an interrupted save leaves a GC-visible TmpLeftover instead of an
        // unbounded pile of hidden siblings. Fall back beside the index only when there is no
        // plain tmp directory (direct callers outside the CAS layout).
        let tmp_dir = parent.join("tmp");
        let staging = if super::plain_dir(&tmp_dir) { tmp_dir } else { parent.to_path_buf() };
        for attempt in 0..64u64 {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let mut name = OsString::from(".");
            name.push(file_name);
            name.push(format!(".tmp-{}-{nanos:x}-{n}-{attempt}", std::process::id()));
            let tmp = staging.join(name);
            let file = match OpenOptions::new().write(true).create_new(true).open(&tmp) {
                Ok(f) => f,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(Error::Io { path: tmp, source: e }),
            };
            let result = (|| -> Result<()> {
                let mut file = file;
                file.write_all(&data).at(&tmp)?;
                file.sync_all().at(&tmp)?;
                drop(file);
                match fs::symlink_metadata(path) {
                    Ok(meta) if meta.is_file() && !super::is_link_meta(&meta) => {}
                    Ok(_) => return Err(Error::OutsideRoot { path: path.into(), root: parent.to_path_buf() }),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(Error::Io { path: path.into(), source: e }),
                }
                fs::rename(&tmp, path).at(path)
            })();
            if result.is_err() {
                let _ = fs::remove_file(&tmp);
            }
            return result;
        }
        Err(Error::Io {
            path: parent.to_path_buf(),
            source: std::io::Error::other("could not create a private index temporary file"),
        })
    }
}

fn parent_dir(path: &Path) -> &Path {
    path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."))
}

fn check_plain_parent(path: &Path) -> Result<()> {
    let parent = parent_dir(path);
    if !super::plain_dir(parent) {
        return Err(Error::OutsideRoot { path: path.into(), root: parent.into() });
    }
    Ok(())
}
