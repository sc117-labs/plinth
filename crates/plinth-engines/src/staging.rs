//! Private staging folders for engine/component installs.
//!
//! A staging folder must never be a predictable sibling a person might also have created: the
//! installer creates a fresh hidden folder with `create_dir` (never deleting/reusing an existing
//! name), and only removes the exact plain folder it created when the
//! attempt fails. A pre-existing `.installing` / `.partial` directory is left alone and a new
//! unique stage is used instead.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::{Error, IoContext, Result};

pub(crate) struct StagingDir {
    path: PathBuf,
    armed: bool,
}

impl StagingDir {
    pub(crate) fn new(parent: &Path, what: &str) -> Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        fs::create_dir_all(parent).at(parent)?;
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        for _ in 0..64 {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let name = format!(".plinth-staging-{what}-{}-{nanos:x}-{n}", std::process::id());
            let path = parent.join(name);
            match fs::create_dir(&path) {
                Ok(()) => return Ok(StagingDir { path, armed: true }),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(Error::Io { path, source: e }),
            }
        }
        Err(Error::Io { path: parent.to_path_buf(), source: std::io::Error::other("could not create a private staging folder") })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// The folder was successfully moved/published at its final name; never remove it on drop.
    pub(crate) fn disarm(mut self) {
        self.armed = false;
    }
}

impl Drop for StagingDir {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if plinth_runtime::path_safe::is_plain_directory(&self.path) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}
