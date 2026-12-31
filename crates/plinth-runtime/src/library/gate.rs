//! Cross-process gates for one model library.
//!
//! Two kinds of exclusion live here, both in the shared per-user lock directory (never inside the
//! library, which may be moving), keyed by the canonical root they protect:
//!
//! * **move gate**: keyed by the library root; an exclusive lock held by a library move for the
//!   whole plan/copy/settings switch; ordinary CLI writers/readers take it shared, so a move
//!   cannot overlap a CLI import/removal/download/engine write, and those commands refuse cleanly
//!   while a move runs.
//! * **store gate**: keyed by the CAS store root; an exclusive lock around every content-store
//!   mutation (`Library::lock_store` and the low-level `cas` / `manifest register` CLI commands),
//!   so two Plinth processes (or the CLI and the desktop app) cannot read-modify-write the CAS
//!   index, blobs or staging files at once.

use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::error::{Error, Result};

const SUBDIR: &str = "library-gates";
const TIMEOUT: Duration = Duration::from_secs(5);

/// A held cross-process gate. Dropping it releases the locks.
pub struct LibraryGate {
    _files: Vec<File>,
}

impl LibraryGate {
    /// Shared use of a library: allowed alongside other users, refused while a library move holds the exclusive gate.
    pub fn shared(root: &Path) -> Result<Self> {
        Self::acquire(&[root], "move", false, "moving")
    }

    /// Exclusive library move over the source and target roots (ordered to avoid deadlock).
    pub fn exclusive_move(source: &Path, target: &Path) -> Result<Self> {
        Self::acquire(&[source, target], "move", true, "using")
    }

    /// Exclusive content-store mutation for one CAS store root (`<library>/store` in a library).
    pub fn store(root: &Path) -> Result<Self> {
        Self::acquire(&[root], "store", true, "writing")
    }

    fn acquire(roots: &[&Path], kind: &str, exclusive: bool, what: &str) -> Result<Self> {
        let base = crate::filelock::lock_directory().ok_or_else(|| {
            Error::Internal("cannot find this user's local app-data folder for the library lock files".into())
        })?;
        let dir = base.join(SUBDIR);
        std::fs::create_dir_all(&dir).map_err(|e| Error::Io { path: dir.clone(), source: e })?;
        let mut entries: Vec<(String, PathBuf)> = roots
            .iter()
            .map(|r| (gate_key(r), (*r).to_path_buf()))
            .collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        entries.dedup_by(|a, b| a.0 == b.0);
        let mut files = Vec::with_capacity(entries.len());
        let deadline = Instant::now() + TIMEOUT;
        for (key, root) in entries {
            let path = dir.join(format!("{key}.{kind}.lock"));
            let file = OpenOptions::new()
                .create(true)
                .read(true)
                .write(true)
                .truncate(false)
                .open(&path)
                .map_err(|e| Error::Io { path: path.clone(), source: e })?;
            loop {
                let tried = if exclusive { file.try_lock() } else { file.try_lock_shared() };
                match tried {
                    Ok(()) => break,
                    Err(std::fs::TryLockError::WouldBlock) => {
                        if Instant::now() >= deadline {
                            return Err(Error::Unsupported(format!(
                                "another Plinth process is {what} the model library {}; wait for it to finish, then try again. Nothing was changed.",
                                root.display()
                            )));
                        }
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(std::fs::TryLockError::Error(e)) => return Err(Error::Io { path: path.clone(), source: e }),
                }
            }
            files.push(file);
        }
        Ok(LibraryGate { _files: files })
    }
}

fn canonical_with_missing(path: &Path) -> PathBuf {
    // One spelling for a root before and after it exists: lexical cleanup first, then strip the
    // Windows `\?\` prefix from canonical paths so a missing relative root (falling back to
    // `std::path::absolute`) and the same root after creation hash to the same gate file.
    let cleaned = clean_lexically(path);
    if let Ok(canonical) = std::fs::canonicalize(&cleaned) {
        return super::strip_verbatim(canonical);
    }
    let mut suffix = Vec::new();
    let mut current = cleaned.clone();
    loop {
        if let Some(name) = current.file_name() {
            suffix.push(name.to_os_string());
        }
        if !current.pop() {
            break;
        }
        if let Ok(mut base) = std::fs::canonicalize(&current) {
            base = super::strip_verbatim(base);
            for name in suffix.iter().rev() {
                base.push(name);
            }
            return base;
        }
        if current.as_os_str().is_empty() {
            break;
        }
    }
    super::strip_verbatim(std::path::absolute(&cleaned).unwrap_or(cleaned))
}

fn clean_lexically(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut prefix: Option<std::ffi::OsString> = None;
    let mut rooted = false;
    let mut parts: Vec<std::ffi::OsString> = Vec::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => prefix = Some(p.as_os_str().to_owned()),
            Component::RootDir => rooted = true,
            Component::CurDir => {}
            Component::ParentDir => {
                if parts.last().is_some_and(|p| p.as_os_str() != std::ffi::OsStr::new("..")) {
                    parts.pop();
                } else if !rooted {
                    parts.push(std::ffi::OsString::from(".."));
                }
            }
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

fn gate_key(path: &Path) -> String {
    let text = canonical_with_missing(path).to_string_lossy().into_owned();
    #[cfg(windows)]
    let text = text.replace('/', "\\").to_ascii_lowercase();
    plinth_core::hash::sha256_bytes(text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_use_and_exclusive_move_conflict_and_store_is_exclusive() {
        crate::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("a");
        let b = d.path().join("b");
        std::fs::create_dir_all(&a).unwrap();
        let dir = crate::filelock::lock_directory().unwrap().join(SUBDIR);
        std::fs::create_dir_all(&dir).unwrap();
        let move_probe = OpenOptions::new().read(true).write(true).create(true).open(dir.join(format!("{}.move.lock", gate_key(&a)))).unwrap();
        let store_probe = OpenOptions::new().read(true).write(true).create(true).open(dir.join(format!("{}.store.lock", gate_key(&a)))).unwrap();

        let shared = LibraryGate::shared(&a).unwrap();
        assert!(move_probe.try_lock().is_err(), "shared use blocks an exclusive move");
        let store = LibraryGate::store(&a).unwrap();
        assert!(store_probe.try_lock().is_err(), "the store gate is held exclusively");
        drop(shared);
        assert!(move_probe.try_lock().is_ok(), "dropping shared use releases the move gate");
        drop(move_probe_guard(move_probe));

        let exclusive = LibraryGate::exclusive_move(&a, &b).unwrap();
        let move_probe = OpenOptions::new().read(true).write(true).open(dir.join(format!("{}.move.lock", gate_key(&a)))).unwrap();
        assert!(move_probe.try_lock().is_err(), "an exclusive move blocks shared use");
        drop(exclusive);
        assert!(move_probe.try_lock().is_ok(), "dropping the move releases the gate");
        drop(move_probe);

        drop(store);
        assert!(store_probe.try_lock().is_ok(), "dropping the guard releases the store gate");
        drop(store_probe);
    }

    fn move_probe_guard(file: File) -> File {
        // Dropping the probe releases the lock it just took.
        file
    }

    #[test]
    fn gate_key_is_identical_before_and_after_a_missing_relative_root_is_created() {
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let cwd = std::env::current_dir().unwrap();
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let name = format!(".plinth-gate-key-test-{}-{nanos:x}", std::process::id());
        let relative = PathBuf::from(&name);
        let absolute = cwd.join(&name);
        assert!(!absolute.exists());
        let before = gate_key(&relative);
        std::fs::create_dir(&absolute).unwrap();
        let _cleanup = Cleanup(absolute.clone());
        let after = gate_key(&relative);
        assert_eq!(before, after, "the gate key of a missing relative root must match the one after creation");
        assert_eq!(gate_key(&absolute), after, "absolute and relative spellings name the same store");
        let dotted = PathBuf::from(format!("{name}/."));
        assert_eq!(gate_key(&dotted), after, "trailing dot or separator does not change the store gate");
    }
}
