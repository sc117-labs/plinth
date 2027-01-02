//! Deleting old llama.cpp builds after a successful update.
//!
//! Rule: for each backend keep the two newest builds, and always keep the active build and the one
//! `rollback` returns to. Everything older goes, but only when all of this holds:
//!
//! * it was downloaded by Plinth (`mode == Downloaded`). Builds that were hardlinked or referenced
//!   from another folder are the user's own files and are never touched, and nothing outside the
//!   library is ever deleted;
//! * its folder and every folder between it and the library root are ordinary directories (links,
//!   junctions and escapes are refused) and its canonical path is exactly inside
//!   `<library>/engines/llama_cpp`;
//! * its server program is not running (on Unix a write-open of a running executable fails with
//!   `ETXTBSY`, matching Windows sharing/lock errors 32/33);
//! * it is moved atomically into a private quarantine name in that trusted folder, re-verified by
//!   identity, canonical path and install-record content, and then only its verified installed
//!   entries are removed one by one through stable directory handles. On Unix every open/list/
//!   unlink is relative to the held directory handle (`openat`/`fstatat`/`unlinkat`); on Windows
//!   directory handles refuse delete sharing and the validated lineage handles are held so the
//!   quarantine path cannot be renamed away and replaced by a junction during deletion. A
//!   directory is never handed to unconditional recursive deletion after validation: unexpected,
//!   added or changed content is preserved and the remaining folder is put back.
//!
//! A same-user process that already holds an open file descriptor can still change bytes between
//! the final per-entry hash and the unlink; no cooperative lock can prevent a non-cooperating
//! writer on Unix. Every unchecked tree entry is refused before it is touched, and each file is
//! re-verified through its no-follow handle immediately before deletion to keep that residual
//! window as small as the operating system allows.
//!
//! Pruning runs only after an update has passed its start-up test and `active.json` was written,
//! and a problem while pruning never turns a good update into a failure.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::time::{SystemTime, UNIX_EPOCH};

use plinth_runtime::filelock::FileIdentity;
use sha2::{Digest, Sha256};

use super::*;
use crate::active;
use crate::llama_cpp::builds;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PrunedBuild {
    pub folder: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PruneReport {
    pub removed: Vec<PrunedBuild>,
    pub reclaimed_bytes: u64,
    /// Folder names that stay.
    pub kept: Vec<String>,
    /// Old builds that were not deleted, each with the reason in plain words.
    pub skipped: Vec<String>,
}

/// One build as the selection sees it.
#[derive(Debug, Clone)]
pub struct Row {
    pub folder: String,
    pub version: String,
    pub backend: Backend,
}

/// The folders to delete: not among the two newest of their backend, not active, not previous.
pub fn select(rows: &[Row], active: Option<&str>, previous: Option<&str>) -> Vec<String> {
    let mut keep: Vec<&str> = active.into_iter().chain(previous).collect();
    for backend in [Backend::Cpu, Backend::Vulkan, Backend::Cuda12, Backend::Cuda13] {
        let mut group: Vec<&Row> = rows.iter().filter(|r| r.backend == backend).collect();
        group.sort_by(|a, b| issues::compare_versions(&b.version, &a.version).unwrap_or(Ordering::Equal));
        keep.extend(group.iter().take(2).map(|r| r.folder.as_str()));
    }
    rows.iter().filter(|r| !keep.contains(&r.folder.as_str())).map(|r| r.folder.clone()).collect()
}

use crate::managed::{directory_identity, plain_directory};

fn is_already_exists(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::AlreadyExists || matches!(e.raw_os_error(), Some(17 | 80 | 183))
}

/// A fresh hidden sibling name for the private quarantine folder. Only a name, not yet created or
/// verified as free of races: the atomic no-replace rename below is what owns it.
fn fresh_quarantine_path(parent: &Path) -> std::result::Result<PathBuf, String> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    for _ in 0..64 {
        let n = NEXT.fetch_add(1, AtomicOrdering::Relaxed);
        let name = format!(".plinth-prune-{}-{nanos:x}-{n}", std::process::id());
        let path = parent.join(name);
        match std::fs::symlink_metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(path),
            Ok(_) => continue,
            Err(e) => return Err(format!("could not choose a private quarantine name in {} ({e})", parent.display())),
        }
    }
    Err(format!("could not choose a free private quarantine name in {}", parent.display()))
}

/// Atomically moves `dir` to a fresh private quarantine name directly inside the validated parent.
/// A failure leaves `dir` untouched; no check-then-delete path is ever taken.
fn quarantine_candidate(dir: &Path, parent: &Path) -> std::result::Result<PathBuf, String> {
    for _ in 0..16 {
        let quarantine = fresh_quarantine_path(parent)?;
        match crate::fsretry::rename_no_replace_atomic(dir, &quarantine) {
            Ok(()) => return Ok(quarantine),
            Err(e) if is_already_exists(&e.error) => continue,
            Err(e) => return Err(format!("it could not be moved aside atomically ({})", e.error)),
        }
    }
    Err("no free private quarantine name could be chosen".into())
}

#[cfg(test)]
std::thread_local! {
    static BEFORE_ISOLATE_HOOK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = std::cell::RefCell::new(None);
    static AFTER_ISOLATE_HOOK: std::cell::RefCell<Option<Box<dyn FnOnce(&Path)>>> = std::cell::RefCell::new(None);
    static BEFORE_DELETE_HOOK: std::cell::RefCell<Option<Box<dyn FnOnce(&Path)>>> = std::cell::RefCell::new(None);
}

#[cfg(test)]
fn set_before_isolate_hook(hook: impl FnOnce() + 'static) {
    BEFORE_ISOLATE_HOOK.with(|slot| {
        *slot.borrow_mut() = Some(Box::new(hook));
    });
}

#[cfg(test)]
fn clear_before_isolate_hook() {
    BEFORE_ISOLATE_HOOK.with(|slot| {
        *slot.borrow_mut() = None;
    });
}

fn run_before_isolate_hook() {
    #[cfg(test)]
    BEFORE_ISOLATE_HOOK.with(|slot| {
        if let Some(hook) = slot.borrow_mut().take() {
            hook();
        }
    });
}

#[cfg(test)]
fn set_after_isolate_hook(hook: impl FnOnce(&Path) + 'static) {
    AFTER_ISOLATE_HOOK.with(|slot| {
        *slot.borrow_mut() = Some(Box::new(hook));
    });
}

#[cfg(test)]
fn clear_after_isolate_hook() {
    AFTER_ISOLATE_HOOK.with(|slot| {
        *slot.borrow_mut() = None;
    });
}

fn run_after_isolate_hook(quarantine: &Path) {
    #[cfg(test)]
    AFTER_ISOLATE_HOOK.with(|slot| {
        if let Some(hook) = slot.borrow_mut().take() {
            hook(quarantine);
        }
    });
    #[cfg(not(test))]
    let _ = quarantine;
}

#[cfg(test)]
fn set_before_delete_hook(hook: impl FnOnce(&Path) + 'static) {
    BEFORE_DELETE_HOOK.with(|slot| {
        *slot.borrow_mut() = Some(Box::new(hook));
    });
}

#[cfg(test)]
fn clear_before_delete_hook() {
    BEFORE_DELETE_HOOK.with(|slot| {
        *slot.borrow_mut() = None;
    });
}

fn run_before_delete_hook(quarantine: &Path) {
    #[cfg(test)]
    BEFORE_DELETE_HOOK.with(|slot| {
        if let Some(hook) = slot.borrow_mut().take() {
            hook(quarantine);
        }
    });
    #[cfg(not(test))]
    let _ = quarantine;
}

#[cfg(test)]
std::thread_local! {
    static BEFORE_FILE_OPEN_HOOK: std::cell::RefCell<Option<Box<dyn FnOnce(&Path)>>> = std::cell::RefCell::new(None);
}

#[cfg(all(test, windows))]
fn set_before_file_open_hook(hook: impl FnOnce(&Path) + 'static) {
    BEFORE_FILE_OPEN_HOOK.with(|slot| {
        *slot.borrow_mut() = Some(Box::new(hook));
    });
}

#[cfg(all(test, windows))]
fn clear_before_file_open_hook() {
    BEFORE_FILE_OPEN_HOOK.with(|slot| {
        *slot.borrow_mut() = None;
    });
}

#[cfg(windows)]
fn run_before_file_open_hook(dir: &Path) {
    #[cfg(test)]
    BEFORE_FILE_OPEN_HOOK.with(|slot| {
        if let Some(hook) = slot.borrow_mut().take() {
            hook(dir);
        }
    });
    #[cfg(not(test))]
    let _ = dir;
}

const ENGINE_JSON_NAME: &str = "engine.json";

#[derive(Debug, Clone)]
enum ExpectedNode {
    File(builds::FileRecord),
    Dir(BTreeMap<String, ExpectedNode>),
}

fn expected_tree(install: &builds::DownloadInstall) -> std::result::Result<BTreeMap<String, ExpectedNode>, String> {
    fn insert(
        map: &mut BTreeMap<String, ExpectedNode>,
        parts: &[&str],
        file: &builds::FileRecord,
        full: &str,
    ) -> std::result::Result<(), String> {
        let Some((head, rest)) = parts.split_first() else {
            return Err(format!("its install record lists an unsafe path `{full}`"));
        };
        if rest.is_empty() {
            if map.contains_key(*head) {
                return Err(format!("its install record lists `{full}` more than once"));
            }
            map.insert((*head).to_owned(), ExpectedNode::File(file.clone()));
            return Ok(());
        }
        match map.get_mut(*head) {
            Some(ExpectedNode::Dir(children)) => insert(children, rest, file, full),
            Some(ExpectedNode::File(_)) => {
                Err(format!("its install record lists both a file and a folder at `{head}`"))
            }
            None => {
                let mut children = BTreeMap::new();
                insert(&mut children, rest, file, full)?;
                map.insert((*head).to_owned(), ExpectedNode::Dir(children));
                Ok(())
            }
        }
    }
    let mut root = BTreeMap::new();
    for file in install.files.iter().chain(install.metadata.iter()) {
        let path = file.path.as_str();
        if path.is_empty() || path.contains('\\') {
            return Err(format!("its install record lists an unsafe path `{path}`"));
        }
        let parts: Vec<&str> = path.split('/').collect();
        if parts.iter().any(|part| part.is_empty() || *part == "." || *part == "..") {
            return Err(format!("its install record lists an unsafe path `{path}`"));
        }
        insert(&mut root, &parts, file, path)?;
    }
    Ok(root)
}

enum DeleteOp {
    File { dir: Vec<String>, name: String, expected: builds::FileRecord, shown: String },
    Dir { parent: Vec<String>, name: String, shown: String },
}

fn deletion_priority(name: &str) -> u8 {
    if name == ENGINE_JSON_NAME {
        2
    } else if crate::caps::record::is_record_name(name) {
        1
    } else {
        0
    }
}

fn collect_delete_ops(prefix: &[String], tree: &BTreeMap<String, ExpectedNode>, ops: &mut Vec<DeleteOp>) {
    let mut files: Vec<(&String, &builds::FileRecord)> = tree
        .iter()
        .filter_map(|(name, node)| match node {
            ExpectedNode::File(record) => Some((name, record)),
            ExpectedNode::Dir(_) => None,
        })
        .collect();
    files.sort_by(|(a_name, _), (b_name, _)| deletion_priority(a_name).cmp(&deletion_priority(b_name)).then(a_name.cmp(b_name)));
    let shown_for = |name: &str| {
        if prefix.is_empty() {
            name.to_owned()
        } else {
            format!("{}/{}", prefix.join("/"), name)
        }
    };
    for (name, record) in files.iter().filter(|(name, _)| deletion_priority(name) < 2) {
        ops.push(DeleteOp::File {
            dir: prefix.to_vec(),
            name: (*name).clone(),
            expected: (*record).clone(),
            shown: shown_for(name),
        });
    }
    for (name, node) in tree {
        if let ExpectedNode::Dir(children) = node {
            let mut child_prefix = prefix.to_vec();
            child_prefix.push(name.clone());
            collect_delete_ops(&child_prefix, children, ops);
            ops.push(DeleteOp::Dir { parent: prefix.to_vec(), name: name.clone(), shown: shown_for(name) });
        }
    }
    for (name, record) in files.iter().filter(|(name, _)| deletion_priority(name) >= 2) {
        ops.push(DeleteOp::File {
            dir: prefix.to_vec(),
            name: (*name).clone(),
            expected: (*record).clone(),
            shown: shown_for(name),
        });
    }
}

fn hash_reader(mut reader: impl Read) -> std::io::Result<(String, u64)> {
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 128 * 1024];
    let mut total = 0u64;
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total = total.checked_add(n as u64).ok_or_else(|| std::io::Error::other("file is too large"))?;
    }
    Ok((hex::encode(hasher.finalize()), total))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EntryKind {
    File(u64),
    Dir,
    LinkOrOther,
}

#[cfg(unix)]
unsafe fn errno_location() -> *mut libc::c_int {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        libc::__errno_location()
    }
    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "dragonfly",
        target_os = "netbsd",
        target_os = "openbsd"
    ))]
    {
        libc::__error()
    }
    #[cfg(not(any(
        target_os = "linux",
        target_os = "android",
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "dragonfly",
        target_os = "netbsd",
        target_os = "openbsd"
    )))]
    {
        std::ptr::null_mut()
    }
}

#[cfg(unix)]
struct DirectoryHandle {
    file: std::fs::File,
    identity: FileIdentity,
}

#[cfg(unix)]
impl DirectoryHandle {
    fn open_plain_dir(path: &Path) -> std::result::Result<Self, String> {
        use std::ffi::CString;
        use std::os::fd::FromRawFd;
        use std::os::unix::ffi::OsStrExt;
        let bytes = path.as_os_str().as_bytes();
        let c = CString::new(bytes).map_err(|_| format!("{} contains a NUL byte", path.display()))?;
        let fd = unsafe {
            libc::open(
                c.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(format!("{} could not be opened safely ({})", path.display(), std::io::Error::last_os_error()));
        }
        let file = unsafe { std::fs::File::from_raw_fd(fd) };
        let meta = file.metadata().map_err(|e| format!("{} could not be inspected ({e})", path.display()))?;
        if !meta.is_dir() {
            return Err(format!("{} is not an ordinary folder", path.display()));
        }
        let identity = plinth_runtime::filelock::file_identity(&file)
            .ok_or_else(|| format!("{} identity could not be confirmed", path.display()))?;
        Ok(Self { file, identity })
    }

    fn open_verified(path: &Path, expected: FileIdentity) -> std::result::Result<Self, String> {
        let handle = Self::open_plain_dir(path)?;
        if handle.identity != expected {
            return Err(format!("{} was replaced", path.display()));
        }
        Ok(handle)
    }

    fn open_child_dir(&self, name: &str) -> std::result::Result<Self, String> {
        use std::ffi::CString;
        use std::os::fd::{AsRawFd, FromRawFd};
        let c = CString::new(name).map_err(|_| format!("`{name}` is not a valid folder name"))?;
        let fd = unsafe {
            libc::openat(
                self.file.as_raw_fd(),
                c.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(format!("`{name}` is not an ordinary folder ({})", std::io::Error::last_os_error()));
        }
        let file = unsafe { std::fs::File::from_raw_fd(fd) };
        let meta = file.metadata().map_err(|e| format!("`{name}` could not be inspected ({e})"))?;
        if !meta.is_dir() {
            return Err(format!("`{name}` is not an ordinary folder"));
        }
        let identity = plinth_runtime::filelock::file_identity(&file)
            .ok_or_else(|| format!("`{name}` identity could not be confirmed"))?;
        Ok(Self { file, identity })
    }

    fn with_relative<T>(&self, components: &[String], f: impl FnOnce(&Self) -> std::result::Result<T, String>) -> std::result::Result<T, String> {
        match components.split_first() {
            Some((name, rest)) => self.open_child_dir(name)?.with_relative(rest, f),
            None => f(self),
        }
    }

    fn list_names(&self) -> std::result::Result<Vec<String>, String> {
        use std::os::fd::AsRawFd;
        let dup = unsafe { libc::dup(self.file.as_raw_fd()) };
        if dup < 0 {
            return Err(format!("a folder could not be opened for listing ({})", std::io::Error::last_os_error()));
        }
        let dir = unsafe { libc::fdopendir(dup) };
        if dir.is_null() {
            let e = std::io::Error::last_os_error();
            unsafe { libc::close(dup) };
            return Err(format!("a folder could not be opened for listing ({e})"));
        }
        let result = (|| -> std::result::Result<Vec<String>, String> {
            let mut names = Vec::new();
            loop {
                unsafe { *errno_location() = 0 };
                let entry = unsafe { libc::readdir(dir) };
                if entry.is_null() {
                    let e = std::io::Error::last_os_error();
                    if e.raw_os_error().unwrap_or(0) != 0 {
                        return Err(format!("a folder could not be read ({e})"));
                    }
                    break;
                }
                let bytes = unsafe { std::ffi::CStr::from_ptr((*entry).d_name.as_ptr()) }.to_bytes();
                if bytes == b"." || bytes == b".." {
                    continue;
                }
                let name = std::str::from_utf8(bytes)
                    .map_err(|_| "a folder entry has a non-UTF-8 name that cannot be removed safely".to_string())?;
                names.push(name.to_owned());
            }
            names.sort();
            Ok(names)
        })();
        unsafe { libc::closedir(dir) };
        result
    }

    fn entry_kind(&self, name: &str) -> std::result::Result<EntryKind, String> {
        use std::ffi::CString;
        use std::os::fd::AsRawFd;
        let c = CString::new(name).map_err(|_| format!("`{name}` is not a valid name"))?;
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        let rc = unsafe {
            libc::fstatat(self.file.as_raw_fd(), c.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW)
        };
        if rc != 0 {
            return Err(format!("`{name}` could not be inspected ({})", std::io::Error::last_os_error()));
        }
        match st.st_mode & libc::S_IFMT {
            libc::S_IFREG => {
                let size = u64::try_from(st.st_size).map_err(|_| format!("`{name}` has an invalid size"))?;
                Ok(EntryKind::File(size))
            }
            libc::S_IFDIR => Ok(EntryKind::Dir),
            _ => Ok(EntryKind::LinkOrOther),
        }
    }

    fn delete_verified_file(&self, name: &str, expected: &builds::FileRecord) -> std::result::Result<u64, String> {
        use std::ffi::CString;
        use std::os::fd::{AsRawFd, FromRawFd};
        use std::os::unix::fs::MetadataExt;
        let c = CString::new(name).map_err(|_| format!("`{name}` is not a valid name"))?;
        let fd = unsafe {
            libc::openat(
                self.file.as_raw_fd(),
                c.as_ptr(),
                libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
            )
        };
        if fd < 0 {
            return Err(format!("`{name}` could not be opened safely ({})", std::io::Error::last_os_error()));
        }
        let mut file = unsafe { std::fs::File::from_raw_fd(fd) };
        let meta = file.metadata().map_err(|e| format!("`{name}` could not be inspected ({e})"))?;
        if !meta.is_file() {
            return Err(format!("`{name}` is not a plain file"));
        }
        if meta.len() != expected.size {
            return Err(format!("`{name}` changed size before it could be deleted"));
        }
        let (sha, size) = hash_reader(&mut file).map_err(|e| format!("`{name}` could not be read for verification ({e})"))?;
        if size != expected.size || !sha.eq_ignore_ascii_case(&expected.sha256) {
            return Err(format!("`{name}` changed before it could be deleted"));
        }
        let after = file.metadata().map_err(|e| format!("`{name}` could not be checked again ({e})"))?;
        if after.len() != expected.size || after.dev() != meta.dev() || after.ino() != meta.ino() {
            return Err(format!("`{name}` changed while it was being verified"));
        }
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        let rc = unsafe {
            libc::fstatat(self.file.as_raw_fd(), c.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW)
        };
        if rc != 0 {
            return Err(format!("`{name}` could not be confirmed at its path ({})", std::io::Error::last_os_error()));
        }
        if st.st_dev as u64 != meta.dev() || st.st_ino as u64 != meta.ino() || st.st_size as u64 != expected.size {
            return Err(format!("`{name}` was replaced before it could be deleted"));
        }
        let rc = unsafe { libc::unlinkat(self.file.as_raw_fd(), c.as_ptr(), 0) };
        if rc != 0 {
            return Err(format!("`{name}` could not be deleted ({})", std::io::Error::last_os_error()));
        }
        Ok(size)
    }

    fn remove_empty_dir(&self, name: &str) -> std::result::Result<(), String> {
        use std::ffi::CString;
        use std::os::fd::AsRawFd;
        let c = CString::new(name).map_err(|_| format!("`{name}` is not a valid folder name"))?;
        let rc = unsafe { libc::unlinkat(self.file.as_raw_fd(), c.as_ptr(), libc::AT_REMOVEDIR) };
        if rc != 0 {
            return Err(format!("`{name}` could not be removed ({})", std::io::Error::last_os_error()));
        }
        Ok(())
    }
}

#[cfg(windows)]
struct DirectoryHandle {
    path: PathBuf,
    file: std::fs::File,
    #[allow(dead_code)]
    identity: FileIdentity,
}

#[cfg(windows)]
impl DirectoryHandle {
    fn open_verified(path: &Path, expected: FileIdentity) -> std::result::Result<Self, String> {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE};
        const FILE_LIST_DIRECTORY: u32 = 0x0001;
        const FILE_READ_ATTRIBUTES: u32 = 0x0080;
        const SYNCHRONIZE: u32 = 0x0010_0000;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        const FILE_FLAG_OPEN_NO_RECALL: u32 = 0x0010_0000;
        let mut open = std::fs::OpenOptions::new();
        // DELETE access is what Windows checks against the share mode when another handle tries to
        // rename or delete this directory; refusing FILE_SHARE_DELETE then keeps the verified name
        // held while we delete. Every child operation is also handle-relative (see `nt_open`), so
        // even a path swap could not redirect deletion outside this validated directory.
        open.access_mode(DELETE | FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | SYNCHRONIZE);
        open.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
        open.custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OPEN_NO_RECALL);
        let file = open
            .open(path)
            .map_err(|e| format!("{} could not be opened safely ({e})", path.display()))?;
        let meta = file.metadata().map_err(|e| format!("{} could not be inspected ({e})", path.display()))?;
        if crate::reparse::handle_is_link(path, &file, &meta) || !meta.is_dir() {
            return Err(format!("{} is a link or not an ordinary folder", path.display()));
        }
        let identity = plinth_runtime::filelock::file_identity(&file)
            .ok_or_else(|| format!("{} identity could not be confirmed", path.display()))?;
        if identity != expected {
            return Err(format!("{} was replaced", path.display()));
        }
        Ok(Self { path: path.to_path_buf(), file, identity })
    }

    /// Opens one plain path component relative to this directory handle using `NtCreateFile` with
    /// `RootDirectory` set to the held handle. The absolute path is never re-resolved, so renaming
    /// the directory or replacing its path with a junction cannot redirect this open elsewhere.
    fn nt_open(&self, name: &str, access: u32, share: u32, options: u32) -> std::io::Result<std::fs::File> {
        use std::os::windows::io::{AsRawHandle, FromRawHandle};
        use windows_sys::Win32::Foundation::{RtlNtStatusToDosError, HANDLE, OBJ_CASE_INSENSITIVE, UNICODE_STRING};
        use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;
        use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
        use windows_sys::Wdk::Storage::FileSystem::{NtCreateFile, FILE_OPEN};
        if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', '\0']) {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "not one plain folder entry name"));
        }
        let mut wide: Vec<u16> = name.encode_utf16().collect();
        wide.push(0);
        let name_len = (wide.len() - 1) * 2;
        let unicode = UNICODE_STRING {
            Length: name_len as u16,
            MaximumLength: (wide.len() * 2) as u16,
            Buffer: wide.as_mut_ptr(),
        };
        let attributes = OBJECT_ATTRIBUTES {
            Length: std::mem::size_of::<OBJECT_ATTRIBUTES>() as u32,
            RootDirectory: self.file.as_raw_handle() as HANDLE,
            ObjectName: &unicode,
            Attributes: OBJ_CASE_INSENSITIVE,
            SecurityDescriptor: std::ptr::null(),
            SecurityQualityOfService: std::ptr::null(),
        };
        let mut iosb = IO_STATUS_BLOCK::default();
        let mut handle: HANDLE = std::ptr::null_mut();
        // SAFETY: `unicode` and `attributes` live for the call; `RootDirectory` is `self.file`'s live
        // handle; the remaining optional inputs are null/zero as NtCreateFile accepts.
        let status = unsafe {
            NtCreateFile(
                &mut handle,
                access,
                &attributes,
                &mut iosb,
                std::ptr::null(),
                0,
                share,
                FILE_OPEN,
                options,
                std::ptr::null(),
                0,
            )
        };
        if status < 0 {
            // SAFETY: pure status mapping call.
            let code = unsafe { RtlNtStatusToDosError(status) };
            return Err(std::io::Error::from_raw_os_error(code as i32));
        }
        if handle.is_null() {
            return Err(std::io::Error::other("NtCreateFile returned no handle"));
        }
        // SAFETY: NtCreateFile returned ownership of this fresh handle.
        Ok(unsafe { std::fs::File::from_raw_handle(handle) })
    }

    fn open_child_dir(&self, name: &str) -> std::result::Result<Self, String> {
        const DELETE: u32 = 0x0001_0000;
        const FILE_LIST_DIRECTORY: u32 = 0x0001;
        const FILE_READ_ATTRIBUTES: u32 = 0x0080;
        const SYNCHRONIZE: u32 = 0x0010_0000;
        const FILE_SHARE_READ: u32 = 0x0001;
        const FILE_SHARE_WRITE: u32 = 0x0002;
        const FILE_DIRECTORY_FILE: u32 = 0x0000_0001;
        const FILE_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        const FILE_OPEN_FOR_BACKUP_INTENT: u32 = 0x0000_4000;
        let label = self.path.join(name);
        let file = self
            .nt_open(
                name,
                DELETE | FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                FILE_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_OPEN_FOR_BACKUP_INTENT,
            )
            .map_err(|e| format!("`{name}` could not be opened safely ({e})"))?;
        let meta = file.metadata().map_err(|e| format!("`{name}` could not be inspected ({e})"))?;
        if crate::reparse::handle_is_link(&label, &file, &meta) || !meta.is_dir() {
            return Err(format!("`{name}` is a link or not an ordinary folder"));
        }
        let identity = plinth_runtime::filelock::file_identity(&file)
            .ok_or_else(|| format!("`{name}` identity could not be confirmed"))?;
        Ok(Self { path: label, file, identity })
    }

    fn with_relative<T>(&self, components: &[String], f: impl FnOnce(&Self) -> std::result::Result<T, String>) -> std::result::Result<T, String> {
        match components.split_first() {
            Some((name, rest)) => self.open_child_dir(name)?.with_relative(rest, f),
            None => f(self),
        }
    }

    fn list_names(&self) -> std::result::Result<Vec<String>, String> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::{RtlNtStatusToDosError, HANDLE, STATUS_BUFFER_OVERFLOW, STATUS_NO_MORE_FILES};
        use windows_sys::Wdk::Storage::FileSystem::FILE_DIRECTORY_INFORMATION;
        use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;
        use windows_sys::Wdk::Storage::FileSystem::{FileDirectoryInformation, NtQueryDirectoryFile};
        let mut buf = [0u64; 4096];
        let byte_len = buf.len() * std::mem::size_of::<u64>();
        let name_field = std::mem::offset_of!(FILE_DIRECTORY_INFORMATION, FileName);
        let len_field = std::mem::offset_of!(FILE_DIRECTORY_INFORMATION, FileNameLength);
        let next_field = std::mem::offset_of!(FILE_DIRECTORY_INFORMATION, NextEntryOffset);
        let mut names = Vec::new();
        let mut restart = 1u8;
        loop {
            let mut iosb = IO_STATUS_BLOCK::default();
            // SAFETY: `buf` is aligned and `byte_len` bytes long; the handle is live for the call.
            let status = unsafe {
                NtQueryDirectoryFile(
                    self.file.as_raw_handle() as HANDLE,
                    std::ptr::null_mut(),
                    None,
                    std::ptr::null(),
                    &mut iosb,
                    buf.as_mut_ptr().cast(),
                    byte_len as u32,
                    FileDirectoryInformation,
                    0,
                    std::ptr::null(),
                    restart,
                )
            };
            restart = 0;
            if status == STATUS_NO_MORE_FILES {
                break;
            }
            if status != 0 && status != STATUS_BUFFER_OVERFLOW {
                // SAFETY: pure status mapping call.
                let code = unsafe { RtlNtStatusToDosError(status) };
                let e = std::io::Error::from_raw_os_error(code as i32);
                return Err(format!("{} could not be listed ({e})", self.path.display()));
            }
            let filled = iosb.Information.min(byte_len);
            let bytes_ptr = buf.as_ptr() as *const u8;
            let mut offset = 0usize;
            while offset < filled {
                if offset + next_field + 4 > filled || offset + len_field + 4 > filled {
                    return Err(format!("{} returned an invalid directory entry", self.path.display()));
                }
                // SAFETY: bounds checked above against `filled` for these record fields; `bytes_ptr`
                // is a byte pointer into the aligned buffer.
                let next = unsafe { (bytes_ptr.add(offset + next_field) as *const u32).read_unaligned() } as usize;
                let fn_len = unsafe { (bytes_ptr.add(offset + len_field) as *const u32).read_unaligned() } as usize;
                if fn_len % 2 != 0 || offset + name_field > filled || offset + name_field + fn_len > filled {
                    return Err(format!("{} returned an invalid directory entry", self.path.display()));
                }
                if fn_len > 0 {
                    // SAFETY: bounds checked above; the name is UTF-16 code units inside the returned record.
                    let raw = unsafe {
                        std::slice::from_raw_parts(bytes_ptr.add(offset + name_field) as *const u16, fn_len / 2)
                    };
                    let name = String::from_utf16(raw)
                        .map_err(|_| "a folder entry has a name that cannot be removed safely".to_string())?;
                    if name != "." && name != ".." {
                        names.push(name);
                    }
                }
                if next == 0 {
                    break;
                }
                offset = offset
                    .checked_add(next)
                    .ok_or_else(|| "a folder listing overflowed".to_string())?;
                if offset >= filled {
                    return Err(format!("{} returned an invalid directory entry", self.path.display()));
                }
            }
        }
        names.sort();
        Ok(names)
    }

    fn entry_kind(&self, name: &str) -> std::result::Result<EntryKind, String> {
        const FILE_READ_ATTRIBUTES: u32 = 0x0080;
        const FILE_SHARE_READ: u32 = 0x0001;
        const FILE_SHARE_WRITE: u32 = 0x0002;
        const FILE_SHARE_DELETE: u32 = 0x0004;
        const FILE_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        const FILE_OPEN_FOR_BACKUP_INTENT: u32 = 0x0000_4000;
        let label = self.path.join(name);
        let file = self
            .nt_open(
                name,
                FILE_READ_ATTRIBUTES,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                FILE_OPEN_REPARSE_POINT | FILE_OPEN_FOR_BACKUP_INTENT,
            )
            .map_err(|e| format!("`{name}` could not be inspected ({e})"))?;
        let meta = file.metadata().map_err(|e| format!("`{name}` could not be inspected ({e})"))?;
        if crate::reparse::handle_is_link(&label, &file, &meta) {
            return Ok(EntryKind::LinkOrOther);
        }
        if meta.is_file() {
            Ok(EntryKind::File(meta.len()))
        } else if meta.is_dir() {
            Ok(EntryKind::Dir)
        } else {
            Ok(EntryKind::LinkOrOther)
        }
    }

    fn delete_verified_file(&self, name: &str, expected: &builds::FileRecord) -> std::result::Result<u64, String> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::HANDLE;
        use windows_sys::Win32::Storage::FileSystem::{
            FileDispositionInfo, SetFileInformationByHandle, FILE_DISPOSITION_INFO,
        };
        const DELETE: u32 = 0x0001_0000;
        const FILE_READ_DATA: u32 = 0x0001;
        const FILE_READ_ATTRIBUTES: u32 = 0x0080;
        const SYNCHRONIZE: u32 = 0x0010_0000;
        const FILE_SHARE_READ: u32 = 0x0001;
        const FILE_SHARE_WRITE: u32 = 0x0002;
        const FILE_SHARE_DELETE: u32 = 0x0004;
        const FILE_NON_DIRECTORY_FILE: u32 = 0x0000_0040;
        const FILE_SYNCHRONOUS_IO_NONALERT: u32 = 0x0000_0020;
        const FILE_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        const FILE_OPEN_FOR_BACKUP_INTENT: u32 = 0x0000_4000;
        let label = self.path.join(name);
        run_before_file_open_hook(&self.path);
        let mut file = self
            .nt_open(
                name,
                DELETE | FILE_READ_DATA | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
                0,
                FILE_NON_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_REPARSE_POINT | FILE_OPEN_FOR_BACKUP_INTENT,
            )
            .map_err(|e| format!("`{name}` could not be opened safely ({e})"))?;
        let meta = file.metadata().map_err(|e| format!("`{name}` could not be inspected ({e})"))?;
        if crate::reparse::handle_is_link(&label, &file, &meta) || !meta.is_file() {
            return Err(format!("`{name}` is a link or not a plain file"));
        }
        if meta.len() != expected.size {
            return Err(format!("`{name}` changed size before it could be deleted"));
        }
        let (sha, size) = hash_reader(&mut file).map_err(|e| format!("`{name}` could not be read for verification ({e})"))?;
        if size != expected.size || !sha.eq_ignore_ascii_case(&expected.sha256) {
            return Err(format!("`{name}` changed before it could be deleted"));
        }
        let after = file.metadata().map_err(|e| format!("`{name}` could not be checked again ({e})"))?;
        if after.len() != expected.size {
            return Err(format!("`{name}` changed while it was being verified"));
        }
        let mut disposition = FILE_DISPOSITION_INFO { DeleteFile: 1 };
        // SAFETY: `file` is a live handle, and `disposition` is a valid `FILE_DISPOSITION_INFO` for the call.
        let ok = unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle() as HANDLE,
                FileDispositionInfo,
                &mut disposition as *mut FILE_DISPOSITION_INFO as *mut core::ffi::c_void,
                std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        };
        if ok == 0 {
            return Err(format!("`{name}` could not be deleted ({})", std::io::Error::last_os_error()));
        }
        drop(file);
        // Confirm through the bound directory handle, never by re-resolving the original path.
        match self.nt_open(
            name,
            FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            FILE_OPEN_REPARSE_POINT | FILE_OPEN_FOR_BACKUP_INTENT,
        ) {
            Err(e) if matches!(e.raw_os_error(), Some(2) | Some(3)) => Ok(size),
            Ok(_) => Err(format!("`{name}` remained after it was marked for deletion")),
            Err(e) => Err(format!("`{name}` could not be confirmed deleted ({e})")),
        }
    }

    fn delete_self(&self) -> std::result::Result<(), String> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::HANDLE;
        use windows_sys::Win32::Storage::FileSystem::{
            FileDispositionInfo, SetFileInformationByHandle, FILE_DISPOSITION_INFO,
        };
        let mut disposition = FILE_DISPOSITION_INFO { DeleteFile: 1 };
        // SAFETY: `self.file` is a live directory handle opened with DELETE access, and
        // `disposition` is a valid `FILE_DISPOSITION_INFO` for the call.
        let ok = unsafe {
            SetFileInformationByHandle(
                self.file.as_raw_handle() as HANDLE,
                FileDispositionInfo,
                &mut disposition as *mut FILE_DISPOSITION_INFO as *mut core::ffi::c_void,
                std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        };
        if ok == 0 {
            return Err(format!("{} could not be deleted ({})", self.path.display(), std::io::Error::last_os_error()));
        }
        Ok(())
    }
}

fn scan_expected_shape(
    dir: &DirectoryHandle,
    tree: &BTreeMap<String, ExpectedNode>,
    prefix: &str,
) -> std::result::Result<(), String> {
    let actual = dir.list_names()?;
    let expected_names: Vec<String> = tree.keys().cloned().collect();
    if actual != expected_names {
        if let Some(unexpected) = actual.iter().find(|name| !tree.contains_key(*name)) {
            let shown = if prefix.is_empty() { unexpected.clone() } else { format!("{prefix}/{unexpected}") };
            return Err(format!("{shown} was added"));
        }
        if let Some(missing) = expected_names.iter().find(|name| !actual.contains(name)) {
            let shown = if prefix.is_empty() { missing.clone() } else { format!("{prefix}/{missing}") };
            return Err(format!("{shown} is missing"));
        }
        return Err(format!("{} changed", if prefix.is_empty() { "the isolated folder" } else { prefix }));
    }
    for (name, node) in tree {
        let shown = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };
        match node {
            ExpectedNode::File(record) => match dir.entry_kind(name)? {
                EntryKind::File(size) if size == record.size => {}
                EntryKind::File(_) => return Err(format!("{shown} changed size before deletion")),
                EntryKind::Dir | EntryKind::LinkOrOther => {
                    return Err(format!("{shown} is a link or not a plain file"));
                }
            },
            ExpectedNode::Dir(children) => {
                if dir.entry_kind(name)? != EntryKind::Dir {
                    return Err(format!("{shown} is a link or not an ordinary folder"));
                }
                let child = dir.open_child_dir(name)?;
                scan_expected_shape(&child, children, &shown)?;
            }
        }
    }
    Ok(())
}

fn delete_verified_quarantine(
    quarantine: &Path,
    parent: &Path,
    expected_id: FileIdentity,
    parent_id: FileIdentity,
    install: &builds::DownloadInstall,
) -> std::result::Result<u64, String> {
    let tree = expected_tree(install)?;
    // On Unix the parent and root directory handles are openat-relative; on Windows the root
    // handle is held with DELETE access/no delete sharing (so its name cannot be renamed away)
    // and every child open, list, verification and delete is relative to that held handle.
    #[cfg(unix)]
    let (parent_handle, _library_guard, _engines_guard) = {
        let canonical_parent = std::fs::canonicalize(parent).map_err(|e| format!("its engines folder could not be resolved ({e})"))?;
        let engines_path = canonical_parent
            .parent()
            .ok_or_else(|| "its engines folder has no library parent".to_string())?;
        let library_path = engines_path
            .parent()
            .ok_or_else(|| "its engines folder has no library root".to_string())?;
        let library_guard = DirectoryHandle::open_plain_dir(library_path)?;
        let engines_guard = DirectoryHandle::open_plain_dir(engines_path)?;
        let parent_handle = DirectoryHandle::open_verified(parent, parent_id)?;
        (parent_handle, library_guard, engines_guard)
    };
    #[cfg(windows)]
    let _ = (parent, parent_id);
    let root = DirectoryHandle::open_verified(quarantine, expected_id)?;
    let quarantine_name = quarantine
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty() && *name != "." && *name != ".." && !name.contains(['/', '\\']))
        .ok_or_else(|| "the isolated folder name is not a plain name".to_string())?;
    scan_expected_shape(&root, &tree, "")?;
    let mut ops = Vec::new();
    collect_delete_ops(&[], &tree, &mut ops);
    let mut bytes = 0u64;
    for op in ops {
        match op {
            DeleteOp::File { dir, name, expected, shown } => {
                let deleted = root
                    .with_relative(&dir, |handle| handle.delete_verified_file(&name, &expected))
                    .map_err(|why| format!("{shown}: {why}"))?;
                bytes = bytes.checked_add(deleted).ok_or_else(|| "the removed size overflowed".to_string())?;
            }
            DeleteOp::Dir { parent: dir, name, shown } => {
                root.with_relative(&dir, |parent| {
                    let child = parent.open_child_dir(&name)?;
                    if !child.list_names()?.is_empty() {
                        return Err(format!("{shown} received an unexpected entry during deletion"));
                    }
                    #[cfg(unix)]
                    {
                        drop(child);
                        parent.remove_empty_dir(&name).map_err(|why| format!("{shown}: {why}"))?;
                    }
                    #[cfg(windows)]
                    {
                        child.delete_self().map_err(|why| format!("{shown}: {why}"))?;
                        drop(child);
                    }
                    Ok(())
                })?;
            }
        }
    }
    if !root.list_names()?.is_empty() {
        return Err("the isolated folder received an unexpected entry during deletion".into());
    }
    #[cfg(unix)]
    {
        let current_at_name = parent_handle.open_child_dir(quarantine_name)?;
        if current_at_name.identity != root.identity {
            return Err("its isolated folder was replaced before it could be removed".into());
        }
        drop(current_at_name);
        drop(root);
        parent_handle
            .remove_empty_dir(quarantine_name)
            .map_err(|why| format!("its isolated folder could not be removed ({why})"))?;
    }
    #[cfg(windows)]
    {
        let _ = quarantine_name;
        root.delete_self()
            .map_err(|why| format!("its isolated folder could not be removed ({why})"))?;
        drop(root);
        match std::fs::symlink_metadata(quarantine) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Ok(_) => return Err("its isolated folder remained after it was marked for deletion".into()),
            Err(e) => return Err(format!("its isolated folder could not be confirmed removed ({e})")),
        }
    }
    Ok(bytes)
}

/// Validates, isolates, re-verifies and deletes one doomed build. `Err` is a plain reason why the
/// folder (or its user's files) stayed untouched; deletion only removes verified entries through
/// stable directory handles and never recursively deletes a folder that gained unexpected content.
fn prune_one(lib: &Library, engine: EngineId, name: &str, build: &InstalledBuild) -> std::result::Result<u64, String> {
    let Some(managed) = builds::managed_engine_dir(lib, engine) else {
        return Err("the library's engines folder is a link or not an ordinary folder inside the library, so it was not deleted.".into());
    };
    if name.is_empty() || name.contains('.') || name.contains('/') || name.contains('\\') {
        return Err("it is not an ordinary folder inside the library's engines folder, so it was not deleted.".into());
    }
    let dir = managed.path.join(name);
    if !builds::is_plain_managed_child(&managed, &dir) {
        return Err("it is not an ordinary folder inside the library's engines folder, so it was not deleted.".into());
    }
    let Some(expected_id) = directory_identity(&dir) else {
        return Err("its folder identity could not be confirmed, so it was not deleted.".into());
    };
    // Only a folder that still holds exactly the files Plinth installed may be pruned. A file the
    // person added, a changed file, a missing file or any link leaves the whole old build in place.
    // Keep the verified file list and metadata snapshots: cleanup removes only these verified
    // entries and re-verifies each one immediately before deleting it.
    let install = match builds::verify_download_install(&dir) {
        Ok(install) => install,
        Err(why) => return Err(format!("its folder no longer matches its install record ({why}), so it was not deleted.")),
    };
    if super::apply::exe_in_use(&build.server_exe) {
        return Err("it is running right now.".into());
    }
    let rel_exe = build
        .server_exe
        .strip_prefix(&dir)
        .map_err(|_| "its server program is not inside its folder, so it was not deleted.".to_string())?;
    if rel_exe.as_os_str().is_empty() || rel_exe.components().any(|component| !matches!(component, Component::Normal(_))) {
        return Err("its server program path is not inside its folder, so it was not deleted.".into());
    }
    let Some(parent_id) = directory_identity(&managed.path) else {
        return Err("the engines folder identity could not be confirmed, so nothing was deleted.".into());
    };

    run_before_isolate_hook();

    let quarantine = match quarantine_candidate(&dir, &managed.path) {
        Ok(path) => path,
        Err(why) => {
            if super::apply::exe_in_use(&build.server_exe) {
                return Err("it is running right now.".into());
            }
            return Err(format!("{why}, so it was not deleted."));
        }
    };
    run_after_isolate_hook(&quarantine);

    let verified = (|| -> std::result::Result<u64, String> {
        if !plain_directory(&quarantine) {
            return Err("its folder changed into a link or non-folder while it was moved aside".into());
        }
        if directory_identity(&quarantine).as_ref() != Some(&expected_id) {
            return Err("its folder was replaced while it was moved aside".into());
        }
        let Some(current) = builds::managed_engine_dir(lib, engine) else {
            return Err("the library's engines folder is no longer an ordinary folder inside the library".into());
        };
        if current != managed || directory_identity(&current.path).as_ref() != Some(&parent_id) {
            return Err("the library's engines folder changed while the build was being isolated".into());
        }
        let canonical = std::fs::canonicalize(&quarantine).map_err(|e| format!("its isolated path could not be resolved ({e})"))?;
        if canonical.parent() != Some(current.canonical.as_path()) {
            return Err("its isolated path no longer resolves inside the library's engines folder".into());
        }
        if super::apply::exe_in_use(&quarantine.join(rel_exe)) {
            return Err("it is running right now".into());
        }
        run_before_delete_hook(&quarantine);
        // Re-check after the hook window too: a process started after isolation has ETXTBSY on
        // Unix (and Windows refuses even the handle open), so the build is restored instead of
        // deleting its running files.
        if super::apply::exe_in_use(&quarantine.join(rel_exe)) {
            return Err("it is running right now".into());
        }
        delete_verified_quarantine(&quarantine, &current.path, expected_id, parent_id, &install)
    })();

    match verified {
        Ok(bytes) => Ok(bytes),
        Err(why) => {
            let restored = crate::fsretry::rename_no_replace_atomic(&quarantine, &dir).is_ok();
            Err(if restored {
                format!("{why}; it was left in place and what remained was not deleted.")
            } else {
                format!(
                    "{why}; it could not be put back and what remained is kept at {} for recovery.",
                    quarantine.display()
                )
            })
        }
    }
}

impl Updater {
    /// Deletes the llama.cpp builds the rule above gives up. Never fails because of one folder.
    pub fn prune_old_builds(&self, engine: EngineId) -> Result<PruneReport> {
        if engine != EngineId::LlamaCpp {
            return Err(Error::Unsupported(format!("{} has no older builds that Plinth keeps.", engine.label())));
        }
        let managed_ok = builds::managed_engine_dir(&self.lib, engine).is_some();
        let list = if managed_ok { builds::installed(&self.lib) } else { Vec::new() };
        let ptr = if managed_ok { active::read(&self.lib, engine) } else { None };
        let active_name = list.first().map(active::dir_name);
        let previous = ptr.and_then(|p| p.previous);
        let rows: Vec<Row> = list
            .iter()
            .map(|b| Row { folder: active::dir_name(b), version: b.build.version.clone(), backend: b.build.backend })
            .collect();
        let doomed = select(&rows, active_name.as_deref(), previous.as_deref());
        let mut rep = PruneReport { kept: rows.iter().filter(|r| !doomed.contains(&r.folder)).map(|r| r.folder.clone()).collect(), ..Default::default() };
        if !managed_ok && std::fs::symlink_metadata(self.lib.engines_dir(engine)).is_ok() {
            rep.skipped.push("the library's engines folder is a link or not an ordinary folder inside the library, so no old build was deleted.".into());
        }
        for name in doomed {
            let Some(b) = list.iter().find(|b| active::dir_name(b) == name) else { continue };
            if b.mode != InstallMode::Downloaded {
                rep.skipped.push(format!("{name}: it was imported from another folder, so Plinth leaves it alone."));
                continue;
            }
            match prune_one(&self.lib, engine, &name, b) {
                Ok(bytes) => {
                    rep.reclaimed_bytes += bytes;
                    rep.removed.push(PrunedBuild { folder: name, bytes });
                }
                Err(why) => rep.skipped.push(format!("{name}: {why}")),
            }
        }
        Ok(rep)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(folder: &str, version: &str, backend: Backend) -> Row {
        Row { folder: folder.into(), version: version.into(), backend }
    }

    #[test]
    fn two_newest_per_backend_plus_active_and_previous_are_kept() {
        let rows = vec![
            row("b300-cuda12", "b300", Backend::Cuda12),
            row("b200-cuda12", "b200", Backend::Cuda12),
            row("b100-cuda12", "b100", Backend::Cuda12),
            row("b90-cuda12", "b90", Backend::Cuda12),
            row("b250-cpu", "b250", Backend::Cpu),
            row("b50-cpu", "b50", Backend::Cpu),
        ];
        let del = select(&rows, Some("b300-cuda12"), Some("b200-cuda12"));
        assert_eq!(del, vec!["b100-cuda12", "b90-cuda12"], "numbers compare as numbers, b90 is older than b100");
        // a previous build that is not among the two newest is still kept
        let del = select(&rows, Some("b300-cuda12"), Some("b90-cuda12"));
        assert_eq!(del, vec!["b100-cuda12"]);
    }

    fn updater_for(lib: &Library) -> Updater {
        Updater::new(lib.clone(), &[], None).unwrap()
    }

    fn fixture_library(t: &tempfile::TempDir) -> Library {
        let lib = Library::new(t.path().join("lib"));
        for version in ["b100", "b120", "b200"] {
            builds::test_build(&lib, version, Backend::Cpu, &[]);
        }
        lib
    }

    fn quarantine_entries(lib: &Library) -> Vec<PathBuf> {
        std::fs::read_dir(lib.engines_dir(EngineId::LlamaCpp))
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(".plinth-prune-"))
            .map(|e| e.path())
            .collect()
    }

    #[test]
    fn a_file_written_after_validation_is_not_deleted_and_the_old_build_is_left_in_place() {
        let t = tempfile::tempdir().unwrap();
        let lib = fixture_library(&t);
        let old = lib.build_dir(EngineId::LlamaCpp, "b100-cpu");
        let note = old.join("added-after-validation.txt");
        let note_for_hook = note.clone();
        set_before_isolate_hook(move || {
            std::fs::write(&note_for_hook, b"user bytes written after validation").unwrap();
        });
        let rep = updater_for(&lib).prune_old_builds(EngineId::LlamaCpp).unwrap();
        clear_before_isolate_hook();
        assert!(rep.removed.is_empty(), "the changed build is not reported as removed: {rep:?}");
        assert!(rep.skipped.iter().any(|s| s.contains("b100-cpu")), "the changed build is reported as skipped: {rep:?}");
        assert_eq!(
            std::fs::read(&note).unwrap(),
            b"user bytes written after validation",
            "the user file added after validation is back at the old build path, not deleted"
        );
        assert!(old.join(crate::llama_cpp::builds::server_exe_name()).is_file(), "the old build's own files stay too");
        assert!(quarantine_entries(&lib).is_empty(), "the verified-and-restored folder is not left quarantined");
    }

    #[test]
    fn a_normal_old_downloaded_build_is_removed_after_verification() {
        let t = tempfile::tempdir().unwrap();
        let lib = fixture_library(&t);
        let old = lib.build_dir(EngineId::LlamaCpp, "b100-cpu");
        std::fs::write(old.join("plinth-caps.json"), br#"{"schema":1,"probes":{}}"#).unwrap();
        let expected_bytes = builds::dir_size(&old);
        let rep = updater_for(&lib).prune_old_builds(EngineId::LlamaCpp).unwrap();
        assert_eq!(rep.removed.len(), 1, "only the old build is removed: {rep:?}");
        assert_eq!(rep.removed[0].folder, "b100-cpu");
        assert_eq!(rep.removed[0].bytes, expected_bytes, "the reported bytes are exactly what was removed");
        assert_eq!(rep.reclaimed_bytes, expected_bytes);
        assert!(rep.skipped.is_empty(), "a normal old downloaded build is not skipped: {rep:?}");
        assert!(!old.exists(), "the old downloaded build's folder is gone");
        assert!(lib.build_dir(EngineId::LlamaCpp, "b200-cpu").is_dir());
        assert!(lib.build_dir(EngineId::LlamaCpp, "b120-cpu").is_dir());
        assert!(quarantine_entries(&lib).is_empty(), "no quarantine folder is left behind");
    }

    #[test]
    fn a_recorded_file_changed_after_verification_is_preserved_and_put_back() {
        let t = tempfile::tempdir().unwrap();
        let lib = fixture_library(&t);
        let old = lib.build_dir(EngineId::LlamaCpp, "b100-cpu");
        let server_name = builds::server_exe_name();
        let server = old.join(&server_name);
        let server_for_hook = server_name.clone();
        set_before_delete_hook(move |quarantine| {
            let candidate = quarantine.join(&server_for_hook);
            assert!(candidate.is_file(), "the recorded server executable is in the isolated folder");
            std::fs::write(&candidate, b"user bytes written after verification").unwrap();
        });
        let rep = updater_for(&lib).prune_old_builds(EngineId::LlamaCpp).unwrap();
        clear_before_delete_hook();
        assert!(rep.removed.is_empty(), "the changed build is not reported as removed: {rep:?}");
        assert!(rep.skipped.iter().any(|s| s.contains("b100-cpu")), "the changed build is reported as skipped: {rep:?}");
        assert_eq!(
            std::fs::read(&server).unwrap(),
            b"user bytes written after verification",
            "the modified recorded file is back at the old build path with the user's bytes, not deleted"
        );
        assert!(old.join("engine.json").is_file(), "the rest of the old build is put back too");
        assert!(quarantine_entries(&lib).is_empty(), "the restored folder is not left quarantined");
    }

    #[test]
    fn a_file_added_after_verification_is_preserved_and_put_back() {
        let t = tempfile::tempdir().unwrap();
        let lib = fixture_library(&t);
        let old = lib.build_dir(EngineId::LlamaCpp, "b100-cpu");
        let note = old.join("added-after-verification.txt");
        set_before_delete_hook(move |quarantine| {
            std::fs::write(quarantine.join("added-after-verification.txt"), b"user bytes added after verification").unwrap();
        });
        let rep = updater_for(&lib).prune_old_builds(EngineId::LlamaCpp).unwrap();
        clear_before_delete_hook();
        assert!(rep.removed.is_empty(), "the changed candidate is not reported as removed: {rep:?}");
        assert!(rep.skipped.iter().any(|s| s.contains("b100-cpu")), "the changed candidate is reported as skipped: {rep:?}");
        assert_eq!(
            std::fs::read(&note).unwrap(),
            b"user bytes added after verification",
            "the user file added after verification is back at the old build path, not deleted"
        );
        assert!(old.join(builds::server_exe_name()).is_file(), "the whole old build is put back");
        assert!(quarantine_entries(&lib).is_empty(), "the restored folder is not left quarantined");
    }

    #[cfg(windows)]
    fn stub_holding_process() -> (PathBuf, Vec<String>) {
        let root = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let ping = root.join("System32").join("ping.exe");
        if ping.is_file() {
            return (ping, vec!["-n".into(), "30".into(), "127.0.0.1".into()]);
        }
        let cmd = root.join("System32").join("cmd.exe");
        if cmd.is_file() {
            return (cmd, vec!["/C".into(), "ping -n 30 127.0.0.1 > NUL".into()]);
        }
        panic!("no system stub process (System32\\ping.exe or System32\\cmd.exe) was found under {}", root.display());
    }

    #[test]
    fn a_user_created_empty_directory_in_an_old_build_is_not_pruned() {
        let t = tempfile::tempdir().unwrap();
        let lib = fixture_library(&t);
        let old = lib.build_dir(EngineId::LlamaCpp, "b100-cpu");
        let user_dir = old.join("my-empty-folder");
        std::fs::create_dir(&user_dir).unwrap();
        let rep = updater_for(&lib).prune_old_builds(EngineId::LlamaCpp).unwrap();
        assert!(rep.removed.is_empty(), "a build with a user-created directory is not pruned: {rep:?}");
        assert!(rep.skipped.iter().any(|s| s.contains("b100-cpu")), "the changed build is reported as skipped: {rep:?}");
        assert!(user_dir.is_dir(), "the user-created empty directory stays in place");
        assert!(old.join(builds::server_exe_name()).is_file(), "the old build stays intact");
        assert!(quarantine_entries(&lib).is_empty(), "the restored folder is not left quarantined");
    }

    fn replace_server_and_record(lib: &Library, version: &str, exe: &Path) {
        let root = lib.build_dir(EngineId::LlamaCpp, &format!("{version}-cpu"));
        std::fs::copy(exe, root.join(builds::server_exe_name())).unwrap();
        let files = builds::hash_tree(&root).unwrap();
        let record = root.join("engine.json");
        let mut json: serde_json::Value = serde_json::from_slice(&std::fs::read(&record).unwrap()).unwrap();
        json["source"]["files"] = serde_json::to_value(files).unwrap();
        std::fs::write(&record, serde_json::to_vec_pretty(&json).unwrap()).unwrap();
    }

    #[cfg(unix)]
    struct ChildGuard(Option<std::process::Child>);

    /// Runs the copied system sleep executable from its fixture path with argv[0] = `sleep`.
    /// Ubuntu 26.04 ships `/bin/sleep` as a multi-call coreutils binary that chooses its applet
    /// from argv[0]; the copied file is deliberately named after the server, so without `arg0`
    /// the multi-call binary would exit immediately instead of holding the fixture executable.
    #[cfg(unix)]
    fn spawn_sleep_holder(server: &Path) -> std::process::Child {
        use std::os::unix::process::CommandExt;
        std::process::Command::new(server)
            .arg0("sleep")
            .arg("30")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("the isolated copied executable starts from the old build")
    }

    #[cfg(unix)]
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            if let Some(mut child) = self.0.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_running_unix_build_is_not_pruned_until_it_stops() {
        let t = tempfile::tempdir().unwrap();
        let lib = fixture_library(&t);
        builds::test_build(&lib, "b90", Backend::Cpu, &[]);
        let sleep = ["/bin/sleep", "/usr/bin/sleep"]
            .iter()
            .map(Path::new)
            .find(|p| p.is_file())
            .expect("a real sleep executable is required for the isolated Unix running-build fixture");
        replace_server_and_record(&lib, "b100", sleep);
        let old = lib.build_dir(EngineId::LlamaCpp, "b100-cpu");
        let server = old.join(builds::server_exe_name());
        let child = spawn_sleep_holder(&server);
        let mut guard = ChildGuard(Some(child));
        std::thread::sleep(std::time::Duration::from_millis(150));
        assert!(guard.0.as_mut().unwrap().try_wait().unwrap().is_none(), "the fixture executable is still running");
        let rep = updater_for(&lib).prune_old_builds(EngineId::LlamaCpp).unwrap();
        let removed: Vec<_> = rep.removed.iter().map(|b| b.folder.as_str()).collect();
        assert_eq!(removed, vec!["b90-cpu"], "the idle old build is pruned while the running b100 is kept: {rep:?}");
        assert!(rep.skipped.iter().any(|s| s.contains("b100-cpu") && s.contains("running")), "the running build is reported as skipped: {rep:?}");
        assert!(server.is_file() && old.join("engine.json").is_file(), "the running build keeps its files");
        assert!(quarantine_entries(&lib).is_empty(), "the running build is not left quarantined");
        let mut child = guard.0.take().unwrap();
        let _ = child.kill();
        let _ = child.wait();
        drop(guard);
        let rep = updater_for(&lib).prune_old_builds(EngineId::LlamaCpp).unwrap();
        let removed: Vec<_> = rep.removed.iter().map(|b| b.folder.as_str()).collect();
        assert_eq!(removed, vec!["b100-cpu"], "once the process stops the old build is pruned normally: {rep:?}");
        assert!(rep.skipped.is_empty(), "nothing remains skipped: {rep:?}");
        assert!(!old.exists(), "the stopped old build folder is removed");
        assert!(quarantine_entries(&lib).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_unix_build_started_after_isolation_is_restored_and_not_deleted() {
        let t = tempfile::tempdir().unwrap();
        let lib = fixture_library(&t);
        builds::test_build(&lib, "b90", Backend::Cpu, &[]);
        let sleep = ["/bin/sleep", "/usr/bin/sleep"]
            .iter()
            .map(Path::new)
            .find(|p| p.is_file())
            .expect("a real sleep executable is required for the isolated Unix running-build fixture");
        replace_server_and_record(&lib, "b100", sleep);
        let old = lib.build_dir(EngineId::LlamaCpp, "b100-cpu");
        let server_name = builds::server_exe_name();
        let slot: std::sync::Arc<std::sync::Mutex<Option<std::process::Child>>> = std::sync::Arc::new(std::sync::Mutex::new(None));
        let slot_for_hook = slot.clone();
        let server_name_for_hook = server_name.clone();
        set_before_delete_hook(move |quarantine| {
            let server = quarantine.join(&server_name_for_hook);
            let child = spawn_sleep_holder(&server);
            *slot_for_hook.lock().unwrap() = Some(child);
            std::thread::sleep(std::time::Duration::from_millis(150));
        });
        let rep = updater_for(&lib).prune_old_builds(EngineId::LlamaCpp).unwrap();
        clear_before_delete_hook();
        let mut guard = ChildGuard(slot.lock().unwrap().take());
        if let Some(child) = guard.0.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
        guard.0 = None;
        assert_eq!(rep.removed.iter().map(|b| b.folder.as_str()).collect::<Vec<_>>(), vec!["b90-cpu"], "only the idle build is pruned: {rep:?}");
        assert!(rep.skipped.iter().any(|s| s.contains("b100-cpu") && s.contains("running")), "the build started after isolation is reported as running: {rep:?}");
        assert!(old.join(&server_name).is_file() && old.join("engine.json").is_file(), "the running build was restored in full");
        assert!(quarantine_entries(&lib).is_empty(), "the running build is not left quarantined");
    }

    #[cfg(windows)]
    #[test]
    fn a_build_started_after_validation_is_not_deleted() {
        let t = tempfile::tempdir().unwrap();
        let lib = fixture_library(&t);
        let old = lib.build_dir(EngineId::LlamaCpp, "b100-cpu");
        let server = old.join(builds::server_exe_name());
        let (stub, args) = stub_holding_process();
        replace_server_and_record(&lib, "b100", &stub);
        let slot: std::sync::Arc<std::sync::Mutex<Option<std::process::Child>>> = std::sync::Arc::new(std::sync::Mutex::new(None));
        let slot_for_hook = slot.clone();
        let server_for_hook = server.clone();
        let args_for_hook = args.clone();
        set_before_isolate_hook(move || {
            let child = std::process::Command::new(&server_for_hook)
                .args(&args_for_hook)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .expect("the isolated stub process starts from the old build");
            *slot_for_hook.lock().unwrap() = Some(child);
            // Let the process image load so Windows holds the server executable open.
            std::thread::sleep(std::time::Duration::from_millis(300));
        });
        let rep = updater_for(&lib).prune_old_builds(EngineId::LlamaCpp).unwrap();
        clear_before_isolate_hook();
        if let Some(mut child) = slot.lock().unwrap().take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        assert!(rep.removed.is_empty(), "a build started after validation is not pruned: {rep:?}");
        assert!(rep.skipped.iter().any(|s| s.contains("b100-cpu")), "the running build is reported as skipped: {rep:?}");
        assert!(server.is_file() && old.join("engine.json").is_file(), "the running build keeps its files");
        assert!(quarantine_entries(&lib).is_empty(), "the running build is not left quarantined");
    }

    #[cfg(windows)]
    fn make_junction(link: &Path, target: &Path) -> std::result::Result<(), String> {
        let out = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .map_err(|e| format!("could not run cmd mklink /J: {e}"))?;
        if out.status.success() && std::fs::symlink_metadata(link).is_ok() {
            Ok(())
        } else {
            Err(format!(
                "cmd mklink /J exited with {}: stdout={} stderr={}",
                out.status,
                String::from_utf8_lossy(&out.stdout).trim(),
                String::from_utf8_lossy(&out.stderr).trim()
            ))
        }
    }

    /// Deterministic rebind check: open a verified directory handle, then try both an ordinary
    /// victim-directory replacement and a junction replacement at its original path. The held
    /// handle must keep the name bound and leave both outside victims untouched.
    #[cfg(windows)]
    #[test]
    fn a_windows_verified_directory_handle_refuses_rebind_to_a_victim_directory() {
        let t = tempfile::tempdir().unwrap();
        let lib = fixture_library(&t);
        let old = lib.build_dir(EngineId::LlamaCpp, "b100-cpu");
        let id = directory_identity(&old).unwrap();
        let handle = DirectoryHandle::open_verified(&old, id).unwrap();
        let moved = t.path().join("moved-quarantine");
        let rename = std::fs::rename(&old, &moved);
        assert!(rename.is_err(), "the verified directory handle must refuse a rename/rebind: {rename:?}");
        let victim = t.path().join("ordinary-victim");
        std::fs::create_dir_all(&victim).unwrap();
        let victim_file = victim.join(builds::server_exe_name());
        std::fs::copy(old.join(builds::server_exe_name()), &victim_file).unwrap();
        let swap = std::fs::rename(&victim, &old);
        assert!(swap.is_err(), "the original path is still held by the verified directory: {swap:?}");
        let junction = t.path().join("junction-victim");
        std::fs::create_dir_all(&junction).unwrap();
        let junction_file = junction.join(builds::server_exe_name());
        std::fs::copy(old.join(builds::server_exe_name()), &junction_file).unwrap();
        let junction_at_old = make_junction(&old, &junction);
        assert!(junction_at_old.is_err(), "no junction may be placed over the held directory: {junction_at_old:?}");
        assert_eq!(std::fs::read(&victim_file).unwrap(), b"not a program", "the ordinary victim survives untouched");
        assert_eq!(std::fs::read(&junction_file).unwrap(), b"not a program", "the junction victim survives untouched");
        assert!(old.join(builds::server_exe_name()).is_file(), "the verified build itself is still in place");
        drop(handle);
        let _ = std::fs::remove_dir_all(&victim);
        let _ = std::fs::remove_dir_all(&junction);
    }

    /// Regression for the Windows prune directory-binding finding: while the verified quarantine
    /// directory handle is held, another process must not be able to rename the quarantine and
    /// replace its path with a junction to an outside folder whose file has the recorded content.
    #[cfg(windows)]
    #[test]
    fn a_windows_quarantine_cannot_be_renamed_to_a_junction_after_reattach() {
        let t = tempfile::tempdir().unwrap();
        let lib = fixture_library(&t);
        let old = lib.build_dir(EngineId::LlamaCpp, "b100-cpu");
        let server_name = builds::server_exe_name();
        let outside = t.path().join("outside-victim");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::copy(old.join(&server_name), outside.join(&server_name)).unwrap();
        let moved = t.path().join("moved-quarantine");
        let outside_for_hook = outside.clone();
        let moved_for_hook = moved.clone();
        let outcome: std::sync::Arc<std::sync::Mutex<Option<std::result::Result<(), String>>>> =
            std::sync::Arc::new(std::sync::Mutex::new(None));
        let outcome_for_hook = outcome.clone();
        set_before_file_open_hook(move |quarantine| {
            let attempt = (|| -> std::result::Result<(), String> {
                std::fs::rename(quarantine, &moved_for_hook)
                    .map_err(|e| format!("rename of the held quarantine directory failed: {e}"))?;
                if let Err(why) = make_junction(quarantine, &outside_for_hook) {
                    let _ = std::fs::rename(&moved_for_hook, quarantine);
                    return Err(why);
                }
                Ok(())
            })();
            *outcome_for_hook.lock().unwrap() = Some(attempt);
        });
        let rep = updater_for(&lib).prune_old_builds(EngineId::LlamaCpp).unwrap();
        clear_before_file_open_hook();
        let attempt = outcome.lock().unwrap().take().expect("the hook ran between reattach and the file open");
        assert!(attempt.is_err(), "the held directory handle must refuse a rename/reparse swap: {attempt:?}");
        assert_eq!(std::fs::read(outside.join(&server_name)).unwrap(), b"not a program", "the outside victim file is untouched");
        let removed: Vec<_> = rep.removed.iter().map(|b| b.folder.as_str()).collect();
        assert_eq!(removed, vec!["b100-cpu"], "the real quarantine build is still pruned normally: {rep:?}");
        assert!(!old.exists(), "the pruned build folder is gone");
        assert!(quarantine_entries(&lib).is_empty(), "no quarantine folder is left behind");
    }

    #[test]
    fn a_file_added_inside_the_isolated_candidate_is_caught_and_put_back() {
        let t = tempfile::tempdir().unwrap();
        let lib = fixture_library(&t);
        let old = lib.build_dir(EngineId::LlamaCpp, "b100-cpu");
        let note = old.join("written-after-isolation.txt");
        let old_for_hook = old.clone();
        set_after_isolate_hook(move |quarantine| {
            assert_ne!(quarantine, old_for_hook.as_path(), "the candidate is at its private quarantine path, not its public name");
            std::fs::write(quarantine.join("written-after-isolation.txt"), b"user bytes written after isolation").unwrap();
        });
        let rep = updater_for(&lib).prune_old_builds(EngineId::LlamaCpp).unwrap();
        clear_after_isolate_hook();
        assert!(rep.removed.is_empty(), "the changed candidate is not reported as removed: {rep:?}");
        assert!(rep.skipped.iter().any(|s| s.contains("b100-cpu")), "the changed candidate is reported as skipped: {rep:?}");
        assert_eq!(
            std::fs::read(&note).unwrap(),
            b"user bytes written after isolation",
            "the file added while the folder was isolated is restored with the folder at its original path, not deleted"
        );
        assert!(old.join(builds::server_exe_name()).is_file(), "the whole old build is put back");
        assert!(quarantine_entries(&lib).is_empty(), "the restored folder is not left quarantined");
    }
}
