//! Originals of files before Pi's `write` and `edit`, display diffs, post-write hashes and undo for one reply.
//!
//! Snapshots live under the application data folder (`pi-snapshots/`), never in the chat database and never in an export.
//! Before a write or edit is allowed the original bytes (or the fact that the file did not exist yet) are saved and the
//! index is synced; if that fails the tool is not allowed to run. After the tool ends the current file is hashed. Undo
//! restores the earliest original of every file changed in a reply only when the file still matches the last recorded
//! post state; otherwise it refuses and lists the conflicting files. A total size cap evicts whole old replies and keeps
//! their paths so the page can say which old changes can no longer be undone. This is a safety net for Pi's own file
//! tools, not an OS sandbox and not a replacement for version control.

use plinth_chatstore::{now_ms, ConversationId, MessageId};
use plinth_runtime::path_safe::{is_plain_directory, metadata_is_link};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

/// Total bytes of saved originals and diffs across all conversations. Old replies are evicted whole when it is exceeded.
pub(crate) const DEFAULT_MAX_BYTES: u64 = 64 * 1024 * 1024;
const INDEX: &str = "index.json";
/// Counter for undo temporary file names, short and independent of the (possibly very long) target file name.
static UNDO_TMP_NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ChangeState {
    Prepared,
    Done,
    Undone,
    Evicted,
}

impl Default for ChangeState {
    fn default() -> Self {
        ChangeState::Prepared
    }
}

impl ChangeState {
    fn as_str(self) -> &'static str {
        match self {
            ChangeState::Prepared => "prepared",
            ChangeState::Done => "done",
            ChangeState::Undone => "undone",
            ChangeState::Evicted => "evicted",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub(crate) struct FileChange {
    #[serde(default)]
    pub id: u64,
    #[serde(default)]
    pub seq: i64,
    #[serde(default)]
    pub call_id: String,
    #[serde(default)]
    pub tool: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub resolved_path: String,
    #[serde(default)]
    pub inside: bool,
    #[serde(default)]
    pub new_file: bool,
    #[serde(default)]
    pub pre_present: bool,
    #[serde(default)]
    pub pre_size: u64,
    #[serde(default)]
    pub pre_hash: Option<String>,
    /// Original permission bits on Unix, restored with the bytes so an executable script stays executable.
    #[serde(default)]
    pub pre_mode: Option<u32>,
    #[serde(default)]
    pub store_file: Option<String>,
    #[serde(default)]
    pub post_present: Option<bool>,
    #[serde(default)]
    pub post_hash: Option<String>,
    #[serde(default)]
    pub post_identity: Option<FileIdentity>,
    /// Final path of the opened file handle after the change (for example the underlying path of a subst or mapped
    /// network drive, or \\?\UNC\... stripped). Undo compares the handle's final path against this recorded spelling so
    /// drive aliases still undo while a parent swapped for a junction/symlink is refused.
    #[serde(default)]
    pub expected_final: Option<String>,
    #[serde(default)]
    pub state: ChangeState,
    #[serde(default)]
    pub diff: String,
    #[serde(default)]
    pub created_at: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
struct ReplyChanges {
    #[serde(default)]
    changes: Vec<FileChange>,
    /// `undone` or `conflict` after an undo attempt; cleared when a later attempt succeeds.
    #[serde(default)]
    undo_state: Option<String>,
    #[serde(default)]
    conflicts: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
struct Index {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    next_id: u64,
    #[serde(default)]
    conversations: BTreeMap<i64, BTreeMap<i64, ReplyChanges>>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct Preview {
    pub seq: i64,
    pub tool: String,
    pub path: String,
    pub inside: bool,
    pub can_remember: bool,
    pub new_file: bool,
    pub diff: String,
}

#[derive(Clone, Debug, Default, Serialize)]
pub(crate) struct FileStatus {
    pub path: String,
    pub new_file: bool,
    pub status: String,
}

#[derive(Clone, Debug, Default, Serialize)]
pub(crate) struct CallView {
    pub diff: String,
    pub new_file: bool,
    pub path: String,
    pub inside: bool,
    pub change_state: String,
    pub applied: bool,
    pub undo_state: String,
}

#[derive(Clone, Debug, Default, Serialize)]
pub(crate) struct ReplyView {
    pub files: Vec<FileStatus>,
    pub undo_state: String,
    pub conflicts: Vec<String>,
    pub evicted: Vec<String>,
    #[serde(skip)]
    pub calls: BTreeMap<i64, CallView>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub(crate) struct UndoResult {
    pub ok: bool,
    pub reason: String,
    pub files: Vec<String>,
    pub conflicts: Vec<String>,
    pub unavailable: Vec<String>,
    pub failed: Vec<String>,
    pub restored: Vec<String>,
    pub deleted: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct EvictedNotice {
    pub conversation: i64,
    pub reply: i64,
    pub files: Vec<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct Prepared {
    pub evicted: Vec<EvictedNotice>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ChangeError {
    Unsafe,
    Changed,
    Apply,
    Encoding,
    Snapshot,
    TooLarge,
    InvalidInput,
}

impl ChangeError {
    /// Shown in the tool card and in the log when a write was not executed. Kept in both languages because it stands
    /// in a stored tool result, unlike the page labels around it.
    pub fn message(self) -> &'static str {
        match self {
            ChangeError::Unsafe => "路径不安全或无法确认，未执行写入 / Unsafe or unverifiable path; nothing was written.",
            ChangeError::Changed => "确认后路径发生了变化，未执行写入 / The path changed after confirmation; nothing was written.",
            ChangeError::Apply => "写入或修改没有成功，文件未按请求改动 / The write or edit could not be applied; the file was not changed as requested.",
            ChangeError::Encoding => "文件不是 UTF-8 文本，不能安全修改，未执行 / Not a UTF-8 text file; the edit was refused and nothing was written.",
            ChangeError::Snapshot => "无法保存原文件快照，未执行写入 / Could not save the original file snapshot; nothing was written.",
            ChangeError::TooLarge => "原文件超过快照总量上限，未执行写入 / The file exceeds the snapshot limit; nothing was written.",
            ChangeError::InvalidInput => "写入参数无效，未执行 / Invalid write input; nothing was executed.",
        }
    }
}

/// Identity of an open file object (not just its pathname): used to verify that the file the host opened for a
/// brokered write/edit is still the same file it resolved and snapshotted.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(from = "String", into = "String")]
pub(crate) struct FileIdentity {
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    #[cfg(windows)]
    volume: u32,
    #[cfg(windows)]
    index: u64,
}

impl From<String> for FileIdentity {
    fn from(s: String) -> Self {
        let mut parts = s.split(':');
        #[cfg(unix)]
        {
            let dev = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0);
            let ino = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0);
            FileIdentity { dev, ino }
        }
        #[cfg(windows)]
        {
            let volume = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0);
            let index = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0);
            FileIdentity { volume, index }
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = parts.next();
            FileIdentity {}
        }
    }
}

impl From<FileIdentity> for String {
    fn from(id: FileIdentity) -> Self {
        #[cfg(unix)]
        {
            format!("{}:{}", id.dev, id.ino)
        }
        #[cfg(windows)]
        {
            format!("{}:{}", id.volume, id.index)
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = id;
            String::new()
        }
    }
}

fn identity_of_file(file: &fs::File) -> Option<FileIdentity> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = file.metadata().ok()?;
        Some(FileIdentity { dev: meta.dev(), ino: meta.ino() })
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::HANDLE;
        use windows_sys::Win32::Storage::FileSystem::{GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION};
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle() as HANDLE, &mut info) };
        if ok == 0 {
            return None;
        }
        let index = ((info.nFileIndexHigh as u64) << 32) | info.nFileIndexLow as u64;
        Some(FileIdentity { volume: info.dwVolumeSerialNumber, index })
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = file;
        None
    }
}

/// The destination key remembered grants are bound to: the canonical workspace path plus the directory object identity, so
/// replacing the workspace folder (even at the same path spelling) invalidates earlier "allow in this conversation".
pub(crate) fn workspace_destination(workspace: &Path) -> String {
    let canonical = strip_verbatim_path(fs::canonicalize(workspace).unwrap_or_else(|_| normalize_lexical(workspace)));
    match identity_of_dir(&canonical) {
        Some(id) => format!("pi|{}|{:?}", canonical.to_string_lossy(), id),
        None => format!("pi|{}", canonical.to_string_lossy()),
    }
}

fn identity_of_dir(path: &Path) -> Option<FileIdentity> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = fs::metadata(path).ok()?;
        if !meta.is_dir() {
            return None;
        }
        Some(FileIdentity { dev: meta.dev(), ino: meta.ino() })
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let mut open = fs::OpenOptions::new();
        open.access_mode(0x80).custom_flags(0x0200_0000);
        let file = open.open(path).ok()?;
        identity_of_file(&file)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        None
    }
}

fn identity_of_path(path: &Path) -> Option<FileIdentity> {
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }
    let file = fs::File::open(path).ok()?;
    identity_of_file(&file)
}

#[derive(Clone, Debug)]
pub(crate) struct TargetInfo {
    pub path: String,
    pub resolved: PathBuf,
    pub inside: bool,
    pub lexical: PathBuf,
    pub identity: Option<FileIdentity>,
    /// State observed when the confirmation preview was made (existence, content hash, canonical parent directory).
    pub pre_present: bool,
    pub pre_hash: Option<String>,
    pub parent_canonical: Option<PathBuf>,
}

struct State {
    index: Index,
    previews: HashMap<(i64, i64, i64), Preview>,
}

pub(crate) struct Changes {
    root: PathBuf,
    state: Mutex<State>,
    #[cfg(test)]
    max_bytes: std::sync::atomic::AtomicU64,
    #[cfg(test)]
    fail_persist: std::sync::atomic::AtomicBool,
}

/// A path that is a UNC share or a device path is refused before anything on disk is touched.
pub(crate) fn is_remote_or_device(p: &str) -> bool {
    let p = p.trim();
    p.starts_with("\\\\") || p.starts_with("//")
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn path_key(path: &Path) -> String {
    let s = path.to_string_lossy().replace('\\', "/");
    #[cfg(windows)]
    let s = s.to_lowercase();
    let trimmed = s.trim_end_matches('/');
    if trimmed.is_empty() && s.starts_with('/') {
        "/".to_string()
    } else {
        trimmed.to_string()
    }
}

fn is_inside_root(root: &Path, target: &Path) -> bool {
    let r = path_key(root);
    let t = path_key(target);
    if r.is_empty() {
        return false;
    }
    if t == r {
        return true;
    }
    let prefix = if r == "/" { "/".to_string() } else { format!("{r}/") };
    t.starts_with(&prefix)
}

/// Resolves the path of a write/edit for the host's snapshot step. The extension already resolved links and decided
/// containment; the host checks the answer again, refuses UNC/device paths outright and never treats a path as inside
/// unless its resolved target is inside the configured or canonical working folder.
pub(crate) fn resolve_target(workspace: &Path, raw: &str, extension_resolved: Option<&str>, extension_inside: Option<bool>, extension_lexical: Option<&str>) -> Result<TargetInfo, ChangeError> {
    if raw.trim().is_empty() || raw.contains('\0') {
        return Err(ChangeError::InvalidInput);
    }
    if is_remote_or_device(raw) {
        return Err(ChangeError::Unsafe);
    }
    let resolved = match extension_resolved.filter(|s| !s.is_empty() && Path::new(s).is_absolute()) {
        Some(s) => {
            if is_remote_or_device(s) {
                return Err(ChangeError::Unsafe);
            }
            normalize_lexical(Path::new(s))
        }
        None => {
            let p = Path::new(raw);
            let joined = if p.is_absolute() {
                p.to_path_buf()
            } else if let Ok(cwd) = std::env::current_dir() {
                let base = if workspace.is_absolute() { workspace.to_path_buf() } else { cwd.join(workspace) };
                base.join(p)
            } else {
                workspace.join(p)
            };
            let resolved = normalize_lexical(&joined);
            if is_remote_or_device(&resolved.to_string_lossy()) {
                return Err(ChangeError::Unsafe);
            }
            resolved
        }
    };
    let lexical = match extension_lexical.filter(|s| !s.is_empty() && Path::new(s).is_absolute()) {
        Some(s) => {
            if is_remote_or_device(s) {
                return Err(ChangeError::Unsafe);
            }
            normalize_lexical(Path::new(s))
        }
        None => resolved.clone(),
    };
    let inside = inside_workspace(workspace, &resolved, extension_inside)?;
    let path = resolved.to_string_lossy().into_owned();
    let identity = identity_of_path(&resolved);
    Ok(TargetInfo { path, resolved, inside, lexical, identity, pre_present: false, pre_hash: None, parent_canonical: None })
}

fn inside_workspace(workspace: &Path, resolved: &Path, extension_inside: Option<bool>) -> Result<bool, ChangeError> {
    if workspace.to_string_lossy().starts_with("\\\\") || workspace.to_string_lossy().starts_with("//") {
        return Err(ChangeError::Unsafe);
    }
    let canonical_ws = strip_verbatim_path(fs::canonicalize(workspace).unwrap_or_default());
    let lexical_ws = if workspace.is_absolute() {
        normalize_lexical(workspace)
    } else {
        std::env::current_dir().map(|c| normalize_lexical(&c.join(workspace))).unwrap_or_else(|_| workspace.to_path_buf())
    };
    let inside = (is_inside_root(&lexical_ws, resolved) || (!canonical_ws.as_os_str().is_empty() && is_inside_root(&canonical_ws, resolved)))
        && extension_inside != Some(false);
    Ok(inside)
}

#[cfg(windows)]
fn is_reparse_link(path: &Path, meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::Storage::FileSystem::{FileAttributeTagInfo, GetFileInformationByHandleEx, FILE_ATTRIBUTE_TAG_INFO};
    let attrs = meta.file_attributes();
    if attrs & 0x400 == 0 {
        return false;
    }
    let mut open = fs::OpenOptions::new();
    open.access_mode(0x80).custom_flags(0x0200_0000 | 0x0020_0000);
    let Ok(file) = open.open(path) else { return true };
    let mut info: FILE_ATTRIBUTE_TAG_INFO = unsafe { std::mem::zeroed() };
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle() as HANDLE,
            FileAttributeTagInfo,
            &mut info as *mut FILE_ATTRIBUTE_TAG_INFO as *mut std::ffi::c_void,
            std::mem::size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
        )
    };
    if ok == 0 {
        return true;
    }
    let tag = info.ReparseTag;
    let cloud = tag == 0x8000_0021 || (tag & 0xFFFF_0FFF) == 0x9000_001A;
    !(tag & 0x2000_0000 == 0 && cloud)
}

fn is_link_meta(path: &Path, meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        return is_reparse_link(path, meta);
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        false
    }
}

/// Resolves symlinks/junctions one component at a time without following a UNC/device target, mirroring the extension's
/// gate. Used to re-check the path after confirmation and to verify handle identity before a host-brokered write.
fn resolve_links_fresh(start: &Path) -> Result<PathBuf, ChangeError> {
    let mut abs = normalize_lexical(start);
    if is_remote_or_device(&abs.to_string_lossy()) {
        return Err(ChangeError::Unsafe);
    }
    for _ in 0..80 {
        let comps: Vec<Component> = abs.components().collect();
        let mut i = 0;
        let mut prefix = PathBuf::new();
        while i < comps.len() && matches!(comps[i], Component::Prefix(_) | Component::RootDir) {
            prefix.push(comps[i].as_os_str());
            i += 1;
        }
        if prefix.as_os_str().is_empty() {
            return Err(ChangeError::Unsafe);
        }
        let mut current = prefix;
        let mut redirected: Option<PathBuf> = None;
        for (j, comp) in comps[i..].iter().enumerate() {
            match comp {
                Component::CurDir => continue,
                Component::ParentDir => {
                    current.pop();
                    continue;
                }
                Component::Prefix(_) | Component::RootDir => return Err(ChangeError::Unsafe),
                Component::Normal(name) => {
                    let next = current.join(name);
                    if is_remote_or_device(&next.to_string_lossy()) {
                        return Err(ChangeError::Unsafe);
                    }
                    let meta = match fs::symlink_metadata(&next) {
                        Ok(m) => m,
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                            let mut tail = next;
                            for rest in &comps[i + j + 1..] {
                                match rest {
                                    Component::CurDir => {}
                                    Component::ParentDir => {
                                        tail.pop();
                                    }
                                    other => tail.push(other.as_os_str()),
                                }
                            }
                            let tail = normalize_lexical(&tail);
                            if is_remote_or_device(&tail.to_string_lossy()) {
                                return Err(ChangeError::Unsafe);
                            }
                            return Ok(tail);
                        }
                        Err(_) => return Err(ChangeError::Unsafe),
                    };
                    if is_link_meta(&next, &meta) {
                        let link = fs::read_link(&next).map_err(|_| ChangeError::Unsafe)?;
                        if is_remote_or_device(&link.to_string_lossy()) {
                            return Err(ChangeError::Unsafe);
                        }
                        let mut joined = if link.is_absolute() { link } else { current.join(link) };
                        for rest in &comps[i + j + 1..] {
                            match rest {
                                Component::CurDir => {}
                                Component::ParentDir => {
                                    joined.pop();
                                }
                                other => joined.push(other.as_os_str()),
                            }
                        }
                        let joined = normalize_lexical(&joined);
                        if is_remote_or_device(&joined.to_string_lossy()) {
                            return Err(ChangeError::Unsafe);
                        }
                        redirected = Some(joined);
                        break;
                    }
                    current = next;
                }
            }
        }
        match redirected {
            Some(next) => {
                if next == abs {
                    return Ok(abs);
                }
                abs = next;
            }
            None => return Ok(normalize_lexical(&current)),
        }
    }
    Err(ChangeError::Unsafe)
}

/// Re-resolves the path from its lexical spelling and checks it still points to the same resolved target and identity
/// after the confirmation dialog. A parent directory swapped for a junction/symlink is refused here.
/// Captures the preview-time state of a target: whether it exists, the hash of its bytes, and the canonical path of its
/// parent directory (or nearest existing ancestor plus the missing tail). Rejects a file over the snapshot limit before
/// reading its bytes.
pub(crate) fn capture_state(resolved: &Path, max_bytes: u64) -> Result<(bool, Option<String>, Option<PathBuf>, Option<Vec<u8>>), ChangeError> {
    let parent = canonical_parent_of(resolved);
    let meta = match fs::symlink_metadata(resolved) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((false, None, parent, None)),
        Err(_) => return Err(ChangeError::Snapshot),
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(ChangeError::Unsafe);
    }
    if meta.len() > max_bytes {
        return Err(ChangeError::TooLarge);
    }
    let bytes = fs::read(resolved).map_err(|_| ChangeError::Snapshot)?;
    if bytes.len() as u64 > max_bytes {
        return Err(ChangeError::TooLarge);
    }
    let hash = sha256_hex(&bytes);
    Ok((true, Some(hash), parent, Some(bytes)))
}

#[cfg(windows)]
fn strip_verbatim(path: &str) -> String {
    if let Some(rest) = path.strip_prefix("\\\\?\\UNC\\") {
        format!("\\\\{}", rest)
    } else if let Some(rest) = path.strip_prefix("\\\\?\\") {
        rest.to_string()
    } else {
        path.to_string()
    }
}

fn strip_verbatim_path(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let s = path.to_string_lossy();
        return PathBuf::from(strip_verbatim(&s));
    }
    #[cfg(not(windows))]
    {
        path
    }
}

fn canonical_parent_of(path: &Path) -> Option<PathBuf> {
    let mut cur = path.parent()?;
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if let Ok(canonical) = fs::canonicalize(cur) {
            let mut out = strip_verbatim_path(canonical);
            for part in tail.iter().rev() {
                out.push(part);
            }
            return Some(normalize_lexical(&out));
        }
        tail.push(cur.file_name()?.to_os_string());
        cur = cur.parent()?;
    }
}

/// Sets the preview state on a freshly resolved target, rejecting an oversized file before any full read.
pub(crate) fn record_preview_state(target: &mut TargetInfo, max_bytes: u64) -> Result<Option<Vec<u8>>, ChangeError> {
    let (present, hash, parent, bytes) = capture_state(&target.resolved, max_bytes)?;
    target.pre_present = present;
    target.pre_hash = hash;
    target.parent_canonical = parent;
    Ok(bytes)
}

pub(crate) fn revalidate_target(workspace: &Path, target: &TargetInfo, max_bytes: u64) -> Result<TargetInfo, ChangeError> {
    let lexical_str = target.lexical.to_string_lossy();
    if lexical_str.contains('\0') || is_remote_or_device(&lexical_str) || !target.lexical.is_absolute() {
        return Err(ChangeError::Unsafe);
    }
    let fresh = resolve_links_fresh(&target.lexical)?;
    if path_key(&fresh) != path_key(&target.resolved) {
        return Err(ChangeError::Changed);
    }
    let inside = inside_workspace(workspace, &fresh, None)?;
    if inside != target.inside {
        return Err(ChangeError::Changed);
    }
    let (pre_present, pre_hash, parent, _) = capture_state(&fresh, max_bytes)?;
    if pre_present != target.pre_present || pre_hash != target.pre_hash || parent != target.parent_canonical {
        return Err(ChangeError::Changed);
    }
    let identity = identity_of_path(&fresh);
    Ok(TargetInfo {
        path: target.path.clone(),
        resolved: fresh,
        inside,
        lexical: target.lexical.clone(),
        identity,
        pre_present,
        pre_hash,
        parent_canonical: parent,
    })
}

fn open_existing_nofollow(path: &Path) -> Result<Option<fs::File>, ChangeError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(ChangeError::Apply),
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(ChangeError::Unsafe);
    }
    let mut open = fs::OpenOptions::new();
    open.read(true).write(true);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open.custom_flags(libc::O_NOFOLLOW);
    }
    let file = open.open(path).map_err(|_| ChangeError::Apply)?;
    Ok(Some(file))
}

fn verify_identity(file: &fs::File, expected: Option<FileIdentity>) -> Result<(), ChangeError> {
    let actual = identity_of_file(file);
    if expected.is_none() || actual != expected {
        return Err(ChangeError::Changed);
    }
    Ok(())
}

fn normalize_to_lf(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

fn line_ending_at(content: &str, offset: usize) -> &'static str {
    let bytes = content.as_bytes();
    let offset = offset.min(bytes.len());
    let after = content[offset..].find('\n').map(|p| offset + p);
    let nl = after.or_else(|| content[..offset].rfind('\n'));
    match nl {
        Some(i) if i > 0 && bytes[i - 1] == b'\r' => "\r\n",
        _ => "\n",
    }
}

fn push_with_cr_seam(out: &mut Vec<u8>, ends_with_cr: &mut bool, part: &[u8]) {
    if part.is_empty() {
        return;
    }
    if *ends_with_cr && part[0] == b'\n' {
        out.push(b'\n');
    }
    out.extend_from_slice(part);
    *ends_with_cr = part[part.len() - 1] == b'\r';
}

fn apply_edit_bytes(raw: &[u8], input: &Value) -> Result<Vec<u8>, ChangeError> {
    let edits = parse_edits(input).ok_or(ChangeError::InvalidInput)?;
    let raw_text = std::str::from_utf8(raw).map_err(|_| ChangeError::Encoding)?;
    let original = raw_text;
    let (bom, text) = match original.strip_prefix('\u{FEFF}') {
        Some(rest) => ("\u{FEFF}", rest),
        None => ("", original),
    };
    // Map every boundary of the LF-normalized text back to the original bytes, so untouched ranges keep their exact
    // line endings (including a lone CR inside a line) while CRLF files stay CRLF.
    let orig_bytes = text.as_bytes();
    let mut norm_bytes: Vec<u8> = Vec::with_capacity(orig_bytes.len());
    let mut map: Vec<usize> = Vec::with_capacity(orig_bytes.len() + 1);
    let mut i = 0usize;
    while i < orig_bytes.len() {
        map.push(i);
        if orig_bytes[i] == b'\r' && i + 1 < orig_bytes.len() && orig_bytes[i + 1] == b'\n' {
            norm_bytes.push(b'\n');
            i += 2;
        } else if orig_bytes[i] == b'\r' {
            norm_bytes.push(b'\n');
            i += 1;
        } else {
            norm_bytes.push(orig_bytes[i]);
            i += 1;
        }
    }
    map.push(orig_bytes.len());
    let normalized = String::from_utf8(norm_bytes).map_err(|_| ChangeError::Encoding)?;
    let mut replacements: Vec<(usize, usize, String)> = Vec::new();
    for (old, new) in &edits {
        let old = normalize_to_lf(old);
        let new = normalize_to_lf(new);
        if old.is_empty() {
            return Err(ChangeError::Apply);
        }
        let mut found: Option<usize> = None;
        let mut from = 0usize;
        while let Some(pos) = normalized[from..].find(old.as_str()) {
            let abs = from + pos;
            if found.is_some() {
                return Err(ChangeError::Apply);
            }
            found = Some(abs);
            from = abs + old.len();
            if from > normalized.len() {
                break;
            }
        }
        let start = found.ok_or(ChangeError::Apply)?;
        replacements.push((start, start + old.len(), new));
    }
    replacements.sort_by_key(|r| r.0);
    for pair in replacements.windows(2) {
        if pair[0].1 > pair[1].0 {
            return Err(ChangeError::Apply);
        }
    }
    let mut body: Vec<u8> = Vec::with_capacity(orig_bytes.len());
    let mut ends_with_cr = false;
    let mut orig_pos = 0usize;
    for (start, end, new) in &replacements {
        let o_start = map[*start];
        let o_end = map[*end];
        push_with_cr_seam(&mut body, &mut ends_with_cr, &orig_bytes[orig_pos..o_start]);
        let ending = line_ending_at(text, o_start);
        let replacement = if ending == "\n" { new.clone() } else { new.replace('\n', ending) };
        push_with_cr_seam(&mut body, &mut ends_with_cr, replacement.as_bytes());
        orig_pos = o_end;
    }
    push_with_cr_seam(&mut body, &mut ends_with_cr, &orig_bytes[orig_pos..]);
    let mut out = Vec::with_capacity(bom.len() + body.len());
    out.extend_from_slice(bom.as_bytes());
    out.extend_from_slice(&body);
    Ok(out)
}

/// Applies a confirmed write/edit in the host itself (brokered mutation). The file is opened without following a final
/// symlink and its open handle's identity is checked against the identity captured when the path was revalidated, so a
/// parent directory swapped after confirmation cannot redirect the write to another file.
pub(crate) fn apply_change(target: &TargetInfo, tool: &str, input: &Value) -> Result<(), ChangeError> {
    let resolved_str = target.resolved.to_string_lossy();
    if resolved_str.contains('\0') || is_remote_or_device(&resolved_str) || !target.resolved.is_absolute() {
        return Err(ChangeError::Unsafe);
    }
    match tool {
        "write" => {
            let content = input.get("content").and_then(Value::as_str).ok_or(ChangeError::InvalidInput)?;
            match open_existing_nofollow(&target.resolved)? {
                Some(mut file) => {
                    verify_identity(&file, target.identity)?;
                    file.set_len(0).map_err(|_| ChangeError::Apply)?;
                    file.seek(SeekFrom::Start(0)).map_err(|_| ChangeError::Apply)?;
                    file.write_all(content.as_bytes()).map_err(|_| ChangeError::Apply)?;
                    file.sync_all().map_err(|_| ChangeError::Apply)?;
                    Ok(())
                }
                None => {
                    if target.identity.is_some() {
                        return Err(ChangeError::Changed);
                    }
                    let parent = target.resolved.parent().ok_or(ChangeError::Apply)?;
                    if !parent.exists() {
                        fs::create_dir_all(parent).map_err(|_| ChangeError::Apply)?;
                    }
                    let fresh_parent = resolve_links_fresh(parent)?;
                    if path_key(&fresh_parent) != path_key(parent) {
                        return Err(ChangeError::Changed);
                    }
                    let mut open = fs::OpenOptions::new();
                    open.write(true).create_new(true);
                    #[cfg(windows)]
                    {
                        use std::os::windows::fs::OpenOptionsExt;
                        // DELETE access lets a verified mismatch clean up through the created handle.
                        open.access_mode(0x4000_0000 | 0x0001_0000);
                    }
                    #[cfg(target_os = "linux")]
                    {
                        use std::os::unix::fs::OpenOptionsExt;
                        open.custom_flags(libc::O_NOFOLLOW);
                    }
                    let mut file = match open.open(&target.resolved) {
                        Ok(f) => f,
                        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Err(ChangeError::Changed),
                        Err(_) => return Err(ChangeError::Apply),
                    };
                    // Verify the created handle is really at the expected canonical path before writing any content; a
                    // parent swapped between the check and creation is detected and the empty file is removed by handle.
                    if let (Some(parent_canonical), Some(actual)) = (&target.parent_canonical, final_path_of_handle(&file)) {
                        if let Some(name) = target.resolved.file_name() {
                            let expected = parent_canonical.join(name);
                            if path_key(&actual) != path_key(&expected) {
                                dispose_created_handle(file);
                                return Err(ChangeError::Changed);
                            }
                        }
                    }
                    file.write_all(content.as_bytes()).map_err(|_| ChangeError::Apply)?;
                    file.sync_all().map_err(|_| ChangeError::Apply)?;
                    Ok(())
                }
            }
        }
        "edit" => {
            let Some(mut file) = open_existing_nofollow(&target.resolved)? else {
                return Err(ChangeError::Apply);
            };
            verify_identity(&file, target.identity)?;
            let mut raw = Vec::new();
            file.read_to_end(&mut raw).map_err(|_| ChangeError::Apply)?;
            let updated = apply_edit_bytes(&raw, input)?;
            file.set_len(0).map_err(|_| ChangeError::Apply)?;
            file.seek(SeekFrom::Start(0)).map_err(|_| ChangeError::Apply)?;
            file.write_all(&updated).map_err(|_| ChangeError::Apply)?;
            file.sync_all().map_err(|_| ChangeError::Apply)?;
            Ok(())
        }
        _ => Err(ChangeError::InvalidInput),
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn hash_file_strict(path: &Path) -> Result<Option<(String, u64, PathBuf)>, ()> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(()),
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(());
    }
    let mut file = fs::File::open(path).map_err(|_| ())?;
    let final_path = final_path_of_handle(&file)
        .map(|p| normalize_lexical(&strip_verbatim_path(p)))
        .unwrap_or_else(|| normalize_lexical(path));
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut size = 0u64;
    loop {
        let n = file.read(&mut buf).map_err(|_| ())?;
        if n == 0 {
            break;
        }
        size += n as u64;
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    Ok(Some((hex, size, final_path)))
}

fn observe_path(path: &Path) -> Result<Option<(String, PathBuf)>, ()> {
    match hash_file_strict(path)? {
        Some((hash, _, final_path)) => Ok(Some((hash, final_path))),
        None => Ok(None),
    }
}

fn harden_dir(path: &Path) {
    #[cfg(unix)]
    {
        if fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink()) {
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

fn harden_file(path: &Path) {
    #[cfg(unix)]
    {
        if fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && !m.file_type().is_symlink()) {
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

fn create_private_dir(path: &Path) -> std::io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if metadata_is_link(&meta) || !meta.is_dir() {
                return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "not a plain directory"));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let mut builder = fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            match builder.create(path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
            let meta = fs::symlink_metadata(path)?;
            if metadata_is_link(&meta) || !meta.is_dir() {
                return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "not a plain directory"));
            }
        }
        Err(e) => return Err(e),
    }
    harden_dir(path);
    Ok(())
}

fn create_private_file(path: &Path) -> std::io::Result<fs::File> {
    // Temporary files are opened without following an existing link/hardlink in their place.
    if let Ok(meta) = fs::symlink_metadata(path) {
        if metadata_is_link(&meta) || !meta.is_file() {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "temporary path is not a plain file"));
        }
        if fs::remove_file(path).is_err() {
            return Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "stale temporary file is still there"));
        }
    }
    let mut open = fs::OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open.mode(0o600);
    }
    let file = open.open(path)?;
    harden_file(path);
    Ok(file)
}

fn file_mode(meta: &fs::Metadata) -> Option<u32> {
    #[cfg(unix)]
    {
        Some(meta.permissions().mode() & 0o7777)
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        None
    }
}

const MAX_DIFF_BYTES: usize = 256 * 1024;

fn cap_diff(text: String) -> String {
    if text.len() <= MAX_DIFF_BYTES {
        return text;
    }
    let mut end = MAX_DIFF_BYTES;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!(
        "{}\n… [diff truncated: showing {end} of {} bytes; the full input is shown above / 差异过长已截断，完整输入见上方]",
        &text[..end],
        text.len()
    )
}

fn read_original(path: &Path, max_bytes: u64, target: &TargetInfo) -> Result<(Option<Vec<u8>>, Option<String>, Option<u32>), ChangeError> {
    let parent = canonical_parent_of(path);
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if target.pre_present || target.pre_hash.is_some() || parent != target.parent_canonical {
                return Err(ChangeError::Changed);
            }
            return Ok((None, None, None));
        }
        Err(_) => return Err(ChangeError::Snapshot),
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(ChangeError::Snapshot);
    }
    if meta.len() > max_bytes {
        return Err(ChangeError::TooLarge);
    }
    let mode = file_mode(&meta);
    let bytes = fs::read(path).map_err(|_| ChangeError::Snapshot)?;
    if bytes.len() as u64 > max_bytes {
        return Err(ChangeError::TooLarge);
    }
    let hash = sha256_hex(&bytes);
    if !target.pre_present || target.pre_hash.as_deref() != Some(hash.as_str()) || parent != target.parent_canonical {
        return Err(ChangeError::Changed);
    }
    Ok((Some(bytes), Some(hash), mode))
}

/// The confirmation preview of a `write`. Reads the current file (not a link target; links were resolved already) so the
/// dialog can show the before/after lines and whether the file is new. Oversized files are refused before reading.
pub(crate) fn preview_write(path: &Path, content: &str, max_bytes: u64) -> Result<(String, bool), ChangeError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((cap_diff(added_only(content)), true)),
        Err(_) => return Err(ChangeError::Snapshot),
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(ChangeError::Unsafe);
    }
    if meta.len() > max_bytes {
        return Err(ChangeError::TooLarge);
    }
    let bytes = fs::read(path).map_err(|_| ChangeError::Snapshot)?;
    if bytes.len() as u64 > max_bytes {
        return Err(ChangeError::TooLarge);
    }
    match std::str::from_utf8(&bytes) {
        Ok(text) => Ok((cap_diff(line_diff(text, content)), false)),
        Err(_) => {
            let mut diff = String::from("- [binary file]\n");
            diff.push_str(&added_only(content));
            Ok((cap_diff(diff), false))
        }
    }
}

fn added_only(content: &str) -> String {
    content.lines().map(|line| format!("+{}", line.trim_end_matches('\r'))).collect::<Vec<_>>().join("\n")
}

fn line_diff(old: &str, new: &str) -> String {
    let a: Vec<&str> = old.lines().map(|l| l.trim_end_matches('\r')).collect();
    let b: Vec<&str> = new.lines().map(|l| l.trim_end_matches('\r')).collect();
    let mut prefix = 0;
    while prefix < a.len() && prefix < b.len() && a[prefix] == b[prefix] {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < a.len() - prefix && suffix < b.len() - prefix && a[a.len() - 1 - suffix] == b[b.len() - 1 - suffix] {
        suffix += 1;
    }
    let mut out: Vec<String> = Vec::new();
    for line in &a[..prefix] {
        out.push(format!(" {line}"));
    }
    for line in &a[prefix..a.len() - suffix] {
        out.push(format!("-{line}"));
    }
    for line in &b[prefix..b.len() - suffix] {
        out.push(format!("+{line}"));
    }
    if suffix > 0 {
        for line in &a[a.len() - suffix..] {
            out.push(format!(" {line}"));
        }
    }
    if out.is_empty() {
        out.push(" (no change)".to_string());
    }
    out.join("\n")
}

fn parse_edits(input: &Value) -> Option<Vec<(String, String)>> {
    let mut edits_value = input.get("edits").cloned();
    if let Some(Value::String(text)) = &edits_value {
        if let Ok(parsed) = serde_json::from_str::<Value>(text) {
            edits_value = Some(parsed);
        }
    }
    if let Some(Value::Object(map)) = &edits_value {
        if map.get("oldText").is_some() || map.get("newText").is_some() {
            edits_value = Some(Value::Array(vec![Value::Object(map.clone())]));
        }
    }
    let mut out: Vec<(String, String)> = Vec::new();
    if let Some(Value::Array(list)) = &edits_value {
        for item in list {
            let old = item.get("oldText").and_then(Value::as_str)?;
            let new = item.get("newText").and_then(Value::as_str)?;
            out.push((old.to_string(), new.to_string()));
        }
    }
    if out.is_empty() {
        if let (Some(old), Some(new)) = (input.get("oldText").and_then(Value::as_str), input.get("newText").and_then(Value::as_str)) {
            out.push((old.to_string(), new.to_string()));
        }
    }
    if out.is_empty() {
        return None;
    }
    Some(out)
}

/// The confirmation preview of an `edit`, built from its `oldText`/`newText` blocks.
pub(crate) fn preview_edit(input: &Value) -> Result<(String, bool), ChangeError> {
    let edits = parse_edits(input).ok_or(ChangeError::InvalidInput)?;
    let mut parts: Vec<String> = Vec::new();
    for (i, (old, new)) in edits.iter().enumerate() {
        if i > 0 && !parts.is_empty() {
            parts.push(String::new());
        }
        for line in old.lines() {
            parts.push(format!("-{}", line.trim_end_matches('\r')));
        }
        for line in new.lines() {
            parts.push(format!("+{}", line.trim_end_matches('\r')));
        }
        if old.is_empty() && new.is_empty() {
            parts.push(" (empty change)".to_string());
        }
    }
    Ok((cap_diff(parts.join("\n")), false))
}

fn final_path_of_handle(file: &fs::File) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::HANDLE;
        use windows_sys::Win32::Storage::FileSystem::{GetFinalPathNameByHandleW, VOLUME_NAME_DOS};
        let mut buf = vec![0u16; 32 * 1024];
        let n = unsafe {
            GetFinalPathNameByHandleW(
                file.as_raw_handle() as HANDLE,
                buf.as_mut_ptr(),
                buf.len() as u32,
                VOLUME_NAME_DOS,
            )
        };
        if n == 0 || n as usize >= buf.len() {
            return None;
        }
        let s = String::from_utf16_lossy(&buf[..n as usize]);
        return Some(normalize_lexical(Path::new(&strip_verbatim(&s))));
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::io::AsRawFd;
        let p = fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd())).ok()?;
        Some(normalize_lexical(&p))
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = file;
        None
    }
}

fn dispose_created_handle(file: fs::File) {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::HANDLE;
        use windows_sys::Win32::Storage::FileSystem::{FileDispositionInfo, SetFileInformationByHandle, FILE_DISPOSITION_INFO};
        let info = FILE_DISPOSITION_INFO { DeleteFile: 1 };
        unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle() as HANDLE,
                FileDispositionInfo,
                &info as *const FILE_DISPOSITION_INFO as *const std::ffi::c_void,
                std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
            );
        }
        drop(file);
    }
    #[cfg(not(windows))]
    {
        if let Some(actual) = final_path_of_handle(&file) {
            drop(file);
            let _ = fs::remove_file(actual);
        } else {
            drop(file);
        }
    }
}

/// Expand Windows 8.3 short names without following symlinks/junctions: GetLongPathNameW maps each component's long
/// name in place and leaves reparse points as named, so a parent replaced by a junction to another folder cannot make
/// two different files look equal.
#[cfg(windows)]
fn long_path_no_follow(path: &Path) -> PathBuf {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows_sys::Win32::Storage::FileSystem::GetLongPathNameW;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let mut buf = vec![0u16; 32768];
    let n = unsafe { GetLongPathNameW(wide.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
    if n == 0 || n as usize >= buf.len() {
        return normalize_lexical(path);
    }
    let os = std::ffi::OsString::from_wide(&buf[..n as usize]);
    normalize_lexical(Path::new(&strip_verbatim(&os.to_string_lossy())))
}

/// Canonical spelling of a path for comparisons without resolving links: short 8.3 names on Windows expand to the
/// handle's final long path spelling, while a parent swapped for a junction/symlink keeps its own spelling so the
/// opened handle's final path (which goes elsewhere) no longer matches.
fn canonical_key(path: &Path) -> String {
    #[cfg(windows)]
    {
        path_key(&long_path_no_follow(path))
    }
    #[cfg(not(windows))]
    {
        path_key(&normalize_lexical(path))
    }
}

/// Verifies that an opened handle still reaches the expected path (not a link target or another file that took the
/// name). Undo compares this final path instead of the file identity so an atomic replacement with identical bytes is
/// still undoable; the content hash is checked separately.
fn verify_handle_at_path(file: &fs::File, target: &Path, expected_final: Option<&str>) -> Result<(), ChangeError> {
    let actual = final_path_of_handle(file).ok_or(ChangeError::Apply)?;
    let expected = match expected_final.filter(|p| !p.is_empty()) {
        Some(recorded) => path_key(&normalize_lexical(Path::new(recorded))),
        None => canonical_key(target),
    };
    if path_key(&actual) != expected {
        return Err(ChangeError::Apply);
    }
    Ok(())
}

/// Copies the original file's DACL (and protection flag) to the temporary file before any bytes are written, so an
/// owner-only or otherwise restricted Windows ACL is never widened to the parent directory's inherited ACL. On other
/// platforms the Unix mode is applied separately.
#[cfg(windows)]
fn copy_file_dacl(from: &fs::File, to: &fs::File) -> Result<(), ChangeError> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{LocalFree, HANDLE};
    use windows_sys::Win32::Security::Authorization::{GetSecurityInfo, SetSecurityInfo, SE_FILE_OBJECT};
    use windows_sys::Win32::Security::{
        GetSecurityDescriptorControl, ACL, DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
        PSECURITY_DESCRIPTOR, SE_DACL_PROTECTED,
    };
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: valid handles from live File objects; the returned descriptor and DACL pointer stay valid until LocalFree.
    let err = unsafe {
        GetSecurityInfo(
            from.as_raw_handle() as HANDLE,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut dacl,
            std::ptr::null_mut(),
            &mut sd,
        )
    };
    if err != 0 || sd.is_null() {
        return Err(ChangeError::Apply);
    }
    let mut control: u16 = 0;
    let mut revision: u32 = 0;
    let got_control = unsafe { GetSecurityDescriptorControl(sd, &mut control, &mut revision) };
    let info = if got_control != 0 && (control & SE_DACL_PROTECTED) != 0 {
        DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION
    } else {
        DACL_SECURITY_INFORMATION
    };
    // SAFETY: `to` is our live temporary file handle opened with WRITE_DAC; `dacl` points into the descriptor block.
    let set = unsafe {
        SetSecurityInfo(
            to.as_raw_handle() as HANDLE,
            SE_FILE_OBJECT,
            info,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            dacl,
            std::ptr::null_mut(),
        )
    };
    // SAFETY: the descriptor was allocated by GetSecurityInfo and is freed once here.
    unsafe {
        LocalFree(sd as _);
    }
    if set != 0 {
        return Err(ChangeError::Apply);
    }
    Ok(())
}

#[cfg(not(windows))]
fn copy_file_dacl(_from: &fs::File, _to: &fs::File) -> Result<(), ChangeError> {
    Ok(())
}

fn next_undo_tmp_path(parent: &Path) -> PathBuf {
    let n = UNDO_TMP_NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    parent.join(format!(".plinth-undo-{}-{}.tmp", std::process::id(), n))
}

fn restore_file_handle(
    target: &Path,
    bytes: &[u8],
    mode: Option<u32>,
    expected_post_hash: Option<&str>,
    expected_final: Option<&str>,
) -> Result<(), ChangeError> {
    let Some(mut file) = open_existing_nofollow(target)? else {
        return Err(ChangeError::Apply);
    };
    verify_handle_at_path(&file, target, expected_final)?;
    let mut current = Vec::new();
    file.read_to_end(&mut current).map_err(|_| ChangeError::Apply)?;
    if expected_post_hash.map(|h| sha256_hex(&current) == h) != Some(true) {
        return Err(ChangeError::Apply);
    }
    let current_mode = file.metadata().ok().and_then(|m| file_mode(&m));
    let write_mode = mode.or(current_mode);

    // Never truncate the file before the new bytes are safely on disk: write a private temporary file in the same folder,
    // sync it and replace the original atomically. A full disk or a failed write leaves the original file untouched instead
    // of half a file. The opened handle's final path was checked above so a swapped parent or link cannot redirect this.
    let parent = target.parent().ok_or(ChangeError::Apply)?;
    let mut tmp_path: Option<PathBuf> = None;
    let mut tmp_file: Option<fs::File> = None;
    for _ in 0..32u32 {
        let candidate = next_undo_tmp_path(parent);
        let mut open = fs::OpenOptions::new();
        open.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            open.mode(0o600);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // GENERIC_WRITE | WRITE_DAC | READ_CONTROL: the original DACL is applied before any bytes are written.
            open.access_mode(0x4000_0000 | 0x0004_0000 | 0x0002_0000);
        }
        match open.open(&candidate) {
            Ok(file) => {
                tmp_path = Some(candidate);
                tmp_file = Some(file);
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return Err(ChangeError::Apply),
        }
    }
    let (tmp_path, mut tmp_file) = match (tmp_path, tmp_file) {
        (Some(path), Some(file)) => (path, file),
        _ => return Err(ChangeError::Apply),
    };
    if let Err(e) = copy_file_dacl(&file, &tmp_file) {
        drop(tmp_file);
        drop(file);
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }
    drop(file);
    let written = (|| -> Result<(), ChangeError> {
        if let Some(actual) = final_path_of_handle(&tmp_file) {
            let expected_parent = match expected_final.filter(|p| !p.is_empty()) {
                Some(recorded) => Path::new(recorded).parent().map(|p| path_key(&normalize_lexical(p))),
                None => Some(canonical_key(parent)),
            };
            let same_parent = actual.parent().map(|p| path_key(&normalize_lexical(p))) == expected_parent;
            if !same_parent {
                return Err(ChangeError::Apply);
            }
        }
        tmp_file.write_all(bytes).map_err(|_| ChangeError::Apply)?;
        #[cfg(unix)]
        if let Some(mode) = write_mode {
            tmp_file.set_permissions(fs::Permissions::from_mode(mode)).map_err(|_| ChangeError::Apply)?;
        }
        #[cfg(not(unix))]
        let _ = write_mode;
        tmp_file.sync_all().map_err(|_| ChangeError::Apply)?;
        Ok(())
    })();
    drop(tmp_file);
    if written.is_err() {
        let _ = fs::remove_file(&tmp_path);
        return Err(ChangeError::Apply);
    }
    if fs::rename(&tmp_path, target).is_err() {
        let _ = fs::remove_file(&tmp_path);
        return Err(ChangeError::Apply);
    }
    Ok(())
}

#[cfg(windows)]
fn delete_verified_file(target: &Path, expected_post_hash: Option<&str>, expected_final: Option<&str>) -> Result<(), ChangeError> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::Storage::FileSystem::{FileDispositionInfo, SetFileInformationByHandle, FILE_DISPOSITION_INFO};
    let mut open = fs::OpenOptions::new();
    // GENERIC_READ | GENERIC_WRITE | DELETE
    open.read(true).access_mode(0x0001_0000 | 0x8000_0000 | 0x4000_0000);
    let mut file = open.open(target).map_err(|_| ChangeError::Apply)?;
    verify_handle_at_path(&file, target, expected_final)?;
    let mut current = Vec::new();
    file.read_to_end(&mut current).map_err(|_| ChangeError::Apply)?;
    if expected_post_hash.map(|h| sha256_hex(&current) == h) != Some(true) {
        return Err(ChangeError::Apply);
    }
    let info = FILE_DISPOSITION_INFO { DeleteFile: 1 };
    let ok = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle() as HANDLE,
            FileDispositionInfo,
            &info as *const FILE_DISPOSITION_INFO as *const std::ffi::c_void,
            std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(ChangeError::Apply);
    }
    drop(file);
    Ok(())
}

#[cfg(not(windows))]
fn delete_verified_file(target: &Path, expected_post_hash: Option<&str>, expected_final: Option<&str>) -> Result<(), ChangeError> {
    let Some(mut file) = open_existing_nofollow(target)? else {
        return Err(ChangeError::Apply);
    };
    verify_handle_at_path(&file, target, expected_final)?;
    let mut current = Vec::new();
    file.read_to_end(&mut current).map_err(|_| ChangeError::Apply)?;
    if expected_post_hash.map(|h| sha256_hex(&current) == h) != Some(true) {
        return Err(ChangeError::Apply);
    }
    drop(file);
    fs::remove_file(target).map_err(|_| ChangeError::Apply)
}

impl Changes {
    pub(crate) fn new(data_dir: &Path) -> Changes {
        let root = data_dir.join("pi-snapshots");
        Self::harden_existing(&root);
        let mut index = Self::load_index(&root).unwrap_or_default();
        let mut max_id = index.next_id;
        for conv in index.conversations.values() {
            for reply in conv.values() {
                for change in &reply.changes {
                    max_id = max_id.max(change.id.saturating_add(1));
                }
            }
        }
        // Never hand out an id whose {id}.bin already exists (for example after a quarantined bad index).
        max_id = max_id.max(Self::max_snapshot_file_id(&root).saturating_add(1)).max(1);
        index.next_id = max_id;
        let changes = Changes {
            root,
            state: Mutex::new(State { index, previews: HashMap::new() }),
            #[cfg(test)]
            max_bytes: std::sync::atomic::AtomicU64::new(DEFAULT_MAX_BYTES),
            #[cfg(test)]
            fail_persist: std::sync::atomic::AtomicBool::new(false),
        };
        changes.reconcile_all();
        changes
    }

    #[cfg(test)]
    pub(crate) fn set_max_bytes(&self, bytes: u64) {
        self.max_bytes.store(bytes, std::sync::atomic::Ordering::SeqCst);
    }

    #[cfg(test)]
    pub(crate) fn fail_next_persist(&self) {
        self.fail_persist.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    pub(crate) fn max_bytes(&self) -> u64 {
        #[cfg(test)]
        {
            self.max_bytes.load(std::sync::atomic::Ordering::SeqCst)
        }
        #[cfg(not(test))]
        {
            DEFAULT_MAX_BYTES
        }
    }

    fn load_index(root: &Path) -> Option<Index> {
        // Never read through a symlinked/junction root: it could belong to another directory outside the data folder.
        if fs::symlink_metadata(root).is_ok_and(|m| metadata_is_link(&m) || !m.is_dir()) {
            return None;
        }
        let path = root.join(INDEX);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
            Err(_) => {
                Self::quarantine_index(root);
                return None;
            }
        };
        match serde_json::from_slice::<Index>(&bytes) {
            Ok(index) => Some(index),
            Err(_) => {
                // Keep the unreadable index for diagnosis instead of overwriting it with a fresh one.
                Self::quarantine_index(root);
                None
            }
        }
    }

    fn harden_existing(root: &Path) {
        let Ok(meta) = fs::symlink_metadata(root) else { return };
        if metadata_is_link(&meta) {
            return;
        }
        if meta.is_dir() {
            harden_dir(root);
        } else if meta.is_file() {
            harden_file(root);
            return;
        } else {
            return;
        }
        let Ok(dirs) = fs::read_dir(root) else { return };
        for dir in dirs.flatten() {
            let path = dir.path();
            let Ok(meta) = fs::symlink_metadata(&path) else { continue };
            if metadata_is_link(&meta) {
                continue;
            }
            if meta.is_dir() {
                harden_dir(&path);
                if let Ok(files) = fs::read_dir(&path) {
                    for file in files.flatten() {
                        let p = file.path();
                        if fs::symlink_metadata(&p).is_ok_and(|m| m.is_file() && !metadata_is_link(&m)) {
                            harden_file(&p);
                        }
                    }
                }
            } else if meta.is_file() {
                harden_file(&path);
            }
        }
    }

    fn quarantine_index(root: &Path) {
        if fs::symlink_metadata(root).is_ok_and(|m| metadata_is_link(&m) || !m.is_dir()) {
            return;
        }
        let path = root.join(INDEX);
        if fs::symlink_metadata(&path).is_err() {
            return;
        }
        let stamp = now_ms();
        let mut dest = root.join(format!("{INDEX}.bad-{stamp}"));
        let mut n = 0u32;
        while dest.exists() {
            n += 1;
            dest = root.join(format!("{INDEX}.bad-{stamp}-{n}"));
        }
        if fs::rename(&path, &dest).is_ok() {
            harden_file(&dest);
        }
    }

    fn max_snapshot_file_id(root: &Path) -> u64 {
        if !is_plain_directory(root) {
            return 0;
        }
        let mut max = 0u64;
        let Ok(dirs) = fs::read_dir(root) else { return 0 };
        for dir in dirs.flatten() {
            if !is_plain_directory(&dir.path()) {
                continue;
            }
            let Ok(files) = fs::read_dir(dir.path()) else { continue };
            for file in files.flatten() {
                let name = file.file_name();
                let Some(stem) = name.to_string_lossy().strip_suffix(".bin").map(str::to_string) else { continue };
                if let Ok(id) = stem.parse::<u64>() {
                    if id >= max {
                        max = id.saturating_add(1);
                    }
                }
            }
        }
        max
    }

    fn persist(&self, index: &Index) -> Result<(), ()> {
        #[cfg(test)]
        if self.fail_persist.swap(false, std::sync::atomic::Ordering::SeqCst) {
            return Err(());
        }
        create_private_dir(&self.root).map_err(|_| ())?;
        let text = serde_json::to_vec(index).map_err(|_| ())?;
        let tmp = self.root.join(format!("{INDEX}.tmp"));
        {
            let mut file = create_private_file(&tmp).map_err(|_| ())?;
            file.write_all(&text).map_err(|_| ())?;
            file.sync_all().map_err(|_| ())?;
        }
        if fs::rename(&tmp, self.root.join(INDEX)).is_err() {
            let _ = fs::remove_file(&tmp);
            return Err(());
        }
        harden_file(&self.root.join(INDEX));
        Ok(())
    }

    fn conv_dir(&self, conversation: ConversationId) -> PathBuf {
        self.root.join(conversation.0.to_string())
    }

    /// A snapshot file path only when the snapshot root and this conversation folder are plain directories
    /// (not links/junctions) and the stored file name is a plain file name. `None` otherwise, so reads,
    /// removals and evictions never follow a redirected folder outside `pi-snapshots`.
    fn safe_store_path(&self, conversation: ConversationId, file: &str) -> Option<PathBuf> {
        if !is_plain_directory(&self.root) {
            return None;
        }
        let dir = self.conv_dir(conversation);
        if !is_plain_directory(&dir) {
            return None;
        }
        let mut p = dir;
        for part in Path::new(file).components() {
            let Component::Normal(name) = part else { return None };
            p.push(name);
        }
        Some(p)
    }

    pub(crate) fn set_preview(&self, conversation: ConversationId, reply: MessageId, preview: Preview) {
        self.state.lock().unwrap_or_else(|p| p.into_inner()).previews.insert((conversation.0, reply.0, preview.seq), preview);
    }

    pub(crate) fn clear_preview(&self, conversation: ConversationId, reply: MessageId, seq: i64) {
        self.state.lock().unwrap_or_else(|p| p.into_inner()).previews.remove(&(conversation.0, reply.0, seq));
    }

    pub(crate) fn clear_previews_for_reply(&self, conversation: ConversationId, reply: MessageId) {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .previews
            .retain(|(c, r, _), _| *c != conversation.0 || *r != reply.0);
    }

    fn used_bytes(index: &Index) -> u64 {
        let mut total = 0u64;
        for conv in index.conversations.values() {
            for reply in conv.values() {
                for change in &reply.changes {
                    if matches!(change.state, ChangeState::Prepared | ChangeState::Done) {
                        total = total.saturating_add(change.pre_size).saturating_add(change.diff.len() as u64);
                    }
                }
            }
        }
        total
    }

    /// Saves the original (or its absence) for one allowed write/edit. Nothing in memory or on disk changes when this
    /// returns an error, so the caller can refuse the tool call without having touched the target file.
    pub(crate) fn prepare(
        &self,
        conversation: ConversationId,
        reply: MessageId,
        seq: i64,
        call_id: &str,
        tool: &str,
        target: &TargetInfo,
        new_file: bool,
        diff: &str,
    ) -> Result<Prepared, ChangeError> {
        if target.path.is_empty() || target.path.contains('\0') || is_remote_or_device(&target.path) {
            return Err(ChangeError::Unsafe);
        }
        let max = self.max_bytes();
        let (pre_bytes, pre_hash, pre_mode) = read_original(&target.resolved, max, target)?;
        let pre_present = pre_bytes.is_some();
        let pre_size = pre_bytes.as_ref().map_or(0, |b| b.len() as u64);
        let diff = cap_diff(diff.to_string());
        let own_size = pre_size.saturating_add(diff.len() as u64);
        if own_size > max {
            return Err(ChangeError::TooLarge);
        }

        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let mut index = state.index.clone();
        let mut notices: Vec<EvictedNotice> = Vec::new();
        // Old files are removed only after the new snapshot and index are safely written; a failed persist leaves them
        // undoable exactly as they were.
        let mut evicted_files: Vec<(i64, String)> = Vec::new();
        let mut used = Self::used_bytes(&index);
        while used.saturating_add(own_size) > max {
            let mut candidates: Vec<(u64, i64, i64)> = Vec::new();
            for (cid, replies) in &index.conversations {
                for (rid, rc) in replies {
                    if *cid == conversation.0 && *rid == reply.0 {
                        continue;
                    }
                    if rc.changes.iter().any(|c| c.state == ChangeState::Prepared) {
                        continue;
                    }
                    let contributes = rc.changes.iter().any(|c| matches!(c.state, ChangeState::Prepared | ChangeState::Done));
                    if contributes {
                        let oldest = rc.changes.iter().map(|c| c.id).min().unwrap_or(u64::MAX);
                        candidates.push((oldest, *cid, *rid));
                    }
                }
            }
            candidates.sort();
            let Some((_, cid, rid)) = candidates.first().copied() else {
                return Err(ChangeError::TooLarge);
            };
            let rc = index.conversations.get_mut(&cid).and_then(|c| c.get_mut(&rid)).expect("candidate exists");
            let mut files: Vec<String> = Vec::new();
            for change in &mut rc.changes {
                if matches!(change.state, ChangeState::Prepared | ChangeState::Done) {
                    if let Some(file) = change.store_file.take() {
                        evicted_files.push((cid, file));
                    }
                    change.state = ChangeState::Evicted;
                    change.diff.clear();
                    files.push(change.path.clone());
                }
            }
            files.sort();
            files.dedup();
            if !files.is_empty() {
                notices.push(EvictedNotice { conversation: cid, reply: rid, files });
            }
            // keep any previous undo wording from claiming the snapshots are still there
            rc.undo_state = None;
            rc.conflicts.clear();
            used = Self::used_bytes(&index);
        }

        let id = index.next_id.max(1);
        index.next_id = id.saturating_add(1);
        let store_file = if pre_present { Some(format!("{id}.bin")) } else { None };
        if let (Some(file), Some(bytes)) = (&store_file, &pre_bytes) {
            let dir = self.conv_dir(conversation);
            if create_private_dir(&self.root).is_err() || create_private_dir(&dir).is_err() {
                return Err(ChangeError::Snapshot);
            }
            let path = dir.join(file);
            let tmp = dir.join(format!("{file}.tmp"));
            let saved = (|| {
                let mut f = create_private_file(&tmp)?;
                f.write_all(bytes)?;
                f.sync_all()?;
                drop(f);
                fs::rename(&tmp, &path)
            })();
            if saved.is_err() {
                let _ = fs::remove_file(&tmp);
                return Err(ChangeError::Snapshot);
            }
            harden_file(&path);
        }
        let change = FileChange {
            id,
            seq,
            call_id: call_id.to_string(),
            tool: tool.to_string(),
            path: target.path.clone(),
            resolved_path: target.resolved.to_string_lossy().into_owned(),
            inside: target.inside,
            new_file,
            pre_present,
            pre_size,
            pre_hash,
            pre_mode,
            store_file,
            post_present: None,
            post_hash: None,
            post_identity: None,
            expected_final: None,
            state: ChangeState::Prepared,
            diff: diff.clone(),
            created_at: now_ms(),
        };
        let rc = index
            .conversations
            .entry(conversation.0)
            .or_default()
            .entry(reply.0)
            .or_default();
        // A new change in the same reply must not inherit an earlier "undone" or conflict wording.
        rc.undo_state = None;
        rc.conflicts.clear();
        rc.changes.push(change);
        if self.persist(&index).is_err() {
            if let Some(file) = index
                .conversations
                .get(&conversation.0)
                .and_then(|c| c.get(&reply.0))
                .and_then(|r| r.changes.last())
                .and_then(|c| c.store_file.clone())
            {
                if let Some(p) = self.safe_store_path(conversation, &file) {
                    let _ = fs::remove_file(p);
                }
            }
            return Err(ChangeError::Snapshot);
        }
        state.index = index;
        state.previews.remove(&(conversation.0, reply.0, seq));
        drop(state);
        for (cid, file) in evicted_files {
            if let Some(p) = self.safe_store_path(ConversationId(cid), &file) {
                let _ = fs::remove_file(p);
            }
        }
        Ok(Prepared { evicted: notices })
    }

    fn finish_locked(&self, state: &mut State, conversation: ConversationId, reply: MessageId, seq: Option<i64>) -> bool {
        let mut changed = false;
        let Some(replies) = state.index.conversations.get_mut(&conversation.0) else { return false };
        let Some(rc) = replies.get_mut(&reply.0) else { return false };
        for change in &mut rc.changes {
            if change.state != ChangeState::Prepared {
                continue;
            }
            if let Some(want) = seq {
                if change.seq != want {
                    continue;
                }
            }
            let path = PathBuf::from(&change.resolved_path);
            match observe_path(&path) {
                Ok(Some((hash, final_path))) => {
                    change.post_identity = identity_of_path(&path);
                    change.post_present = Some(true);
                    change.post_hash = Some(hash);
                    change.expected_final = Some(final_path.to_string_lossy().into_owned());
                    change.state = ChangeState::Done;
                    changed = true;
                }
                Ok(None) => {
                    change.post_identity = None;
                    change.post_present = Some(false);
                    change.post_hash = None;
                    change.expected_final = None;
                    change.state = ChangeState::Done;
                    changed = true;
                }
                Err(()) => {
                    // The entry stays `prepared`: it is never reported as "nothing written" when the file cannot be read.
                }
            }
        }
        changed
    }

    /// Records the actual post-write state of a call after Pi's tool execution ended (or was stopped).
    pub(crate) fn finish(&self, conversation: ConversationId, reply: MessageId, seq: i64) {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if self.finish_locked(&mut state, conversation, reply, Some(seq)) {
            let index = state.index.clone();
            if self.persist(&index).is_err() {
                eprintln!("could not record the post-write state of a Pi file change");
            }
        }
    }

    /// Observes every still-prepared change of one reply. Called after Pi's tree is gone on stop/end, and at startup.
    pub(crate) fn reconcile_reply(&self, conversation: ConversationId, reply: MessageId) {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if self.finish_locked(&mut state, conversation, reply, None) {
            let index = state.index.clone();
            if self.persist(&index).is_err() {
                eprintln!("could not reconcile Pi file changes");
            }
        }
    }

    /// Startup recovery: a process killed between allowing a write and recording its result still has the original
    /// snapshot, so the current file is observed and the change stays undoable.
    pub(crate) fn reconcile_all(&self) {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let mut changed = false;
        let keys: Vec<(i64, i64)> = state
            .index
            .conversations
            .iter()
            .flat_map(|(cid, replies)| replies.keys().map(move |rid| (*cid, *rid)))
            .collect();
        for (cid, rid) in keys {
            if self.finish_locked(&mut state, ConversationId(cid), MessageId(rid), None) {
                changed = true;
            }
        }
        if changed {
            let index = state.index.clone();
            if self.persist(&index).is_err() {
                eprintln!("could not reconcile Pi file changes at startup");
            }
        }
    }

    fn build_view(rc: &ReplyChanges) -> ReplyView {
        let mut view = ReplyView::default();
        let undone = rc.undo_state.as_deref() == Some("undone") || (!rc.changes.is_empty() && rc.changes.iter().all(|c| c.state == ChangeState::Undone));
        let mut groups: Vec<(String, Vec<&FileChange>)> = Vec::new();
        let mut order: HashMap<String, usize> = HashMap::new();
        for change in &rc.changes {
            let key = path_group_key(&change.resolved_path);
            if let Some(i) = order.get(&key) {
                groups[*i].1.push(change);
            } else {
                order.insert(key.clone(), groups.len());
                groups.push((key, vec![change]));
            }
        }
        let mut any_effective = false;
        let mut any_evicted = false;
        for (_, group) in &groups {
            let earliest = group.iter().min_by_key(|c| c.id).copied().expect("non-empty");
            let last = group.iter().max_by_key(|c| c.id).copied().expect("non-empty");
            let group_undone = group.iter().all(|c| c.state == ChangeState::Undone);
            if group_undone && !undone {
                // Restored by an earlier partial undo: keep the card state, but do not offer it again.
                for change in group {
                    view.calls.insert(
                        change.seq,
                        CallView {
                            diff: change.diff.clone(),
                            new_file: change.new_file,
                            path: change.path.clone(),
                            inside: change.inside,
                            change_state: change.state.as_str().to_string(),
                            applied: true,
                            undo_state: String::new(),
                        },
                    );
                }
                continue;
            }
            let Some(post_present) = last.post_present else {
                for change in group {
                    view.calls.insert(
                        change.seq,
                        CallView {
                            diff: change.diff.clone(),
                            new_file: change.new_file,
                            path: change.path.clone(),
                            inside: change.inside,
                            change_state: change.state.as_str().to_string(),
                            applied: false,
                            undo_state: "none".to_string(),
                        },
                    );
                }
                continue;
            };
            let effective = earliest.pre_present != post_present || earliest.pre_hash != last.post_hash;
            let evicted = group.iter().any(|c| c.state == ChangeState::Evicted);
            let new_file = !earliest.pre_present && post_present;
            let status = if undone {
                "undone"
            } else if evicted {
                "evicted"
            } else if new_file {
                "new"
            } else {
                "changed"
            };
            if evicted {
                any_evicted = true;
            }
            if effective {
                any_effective = true;
                view.files.push(FileStatus { path: earliest.path.clone(), new_file, status: status.to_string() });
                if evicted {
                    view.evicted.push(earliest.path.clone());
                }
            }
            for change in group {
                let applied = match change.post_present {
                    Some(p) => change.pre_present != p || change.pre_hash != change.post_hash,
                    None => false,
                };
                view.calls.insert(
                    change.seq,
                    CallView {
                        diff: change.diff.clone(),
                        new_file: change.new_file,
                        path: change.path.clone(),
                        inside: change.inside,
                        change_state: change.state.as_str().to_string(),
                        applied,
                        undo_state: String::new(),
                    },
                );
            }
        }
        view.files.sort_by(|a, b| a.path.to_lowercase().cmp(&b.path.to_lowercase()));
        view.files.dedup_by(|a, b| path_group_key(&a.path) == path_group_key(&b.path));
        view.evicted.sort();
        view.evicted.dedup();
        view.undo_state = if undone {
            "undone".to_string()
        } else if any_evicted {
            "evicted".to_string()
        } else if rc.undo_state.as_deref() == Some("conflict") && !rc.conflicts.is_empty() {
            "conflict".to_string()
        } else if any_effective {
            "available".to_string()
        } else {
            "none".to_string()
        };
        view.conflicts = if view.undo_state == "conflict" { rc.conflicts.clone() } else { Vec::new() };
        for call in view.calls.values_mut() {
            call.undo_state = view.undo_state.clone();
        }
        view
    }

    pub(crate) fn reply_view(&self, conversation: ConversationId, reply: MessageId) -> ReplyView {
        let state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let Some(rc) = state.index.conversations.get(&conversation.0).and_then(|r| r.get(&reply.0)) else {
            return ReplyView { undo_state: "none".to_string(), ..ReplyView::default() };
        };
        Self::build_view(rc)
    }

    /// What the page merges into a tool call: a preview while the dialog waits, or the recorded diff/state afterwards.
    pub(crate) fn call_fields(&self, conversation: ConversationId, reply: MessageId, seq: i64) -> Option<Value> {
        let state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(p) = state.previews.get(&(conversation.0, reply.0, seq)) {
            return Some(json!({
                "diff": p.diff,
                "new_file": p.new_file,
                "path": p.path,
                "inside": p.inside,
                "can_remember": p.can_remember,
                "change_state": "preview",
            }));
        }
        let rc = state.index.conversations.get(&conversation.0).and_then(|r| r.get(&reply.0))?;
        let change = rc.changes.iter().find(|c| c.seq == seq)?;
        let view = Self::build_view(rc);
        let call = view.calls.get(&seq)?;
        Some(json!({
            "diff": if change.state == ChangeState::Evicted { "" } else { &change.diff },
            "new_file": call.new_file,
            "path": call.path,
            "inside": call.inside,
            "change_state": call.change_state,
            "applied": call.applied,
            "undo_state": view.undo_state,
        }))
    }

    /// All paths of this conversation whose originals were evicted by the total size cap, for the page's notice.
    pub(crate) fn conversation_evicted(&self, conversation: ConversationId) -> Vec<String> {
        let state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let mut out: Vec<String> = Vec::new();
        if let Some(replies) = state.index.conversations.get(&conversation.0) {
            for rc in replies.values() {
                let view = Self::build_view(rc);
                out.extend(view.evicted);
            }
        }
        out.sort();
        out.dedup();
        out
    }

    /// Undoes the file changes of one reply after checking every file still matches its recorded post state. Any
    /// conflict refuses the whole undo and lists the files; it never overwrites a file someone else changed.
    pub(crate) fn undo(&self, conversation: ConversationId, reply: MessageId) -> UndoResult {
        self.reconcile_reply(conversation, reply);
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let mut result = UndoResult::default();
        let Some(rc) = state.index.conversations.get(&conversation.0).and_then(|r| r.get(&reply.0)).cloned() else {
            result.reason = "nothing".to_string();
            return result;
        };
        if rc.changes.is_empty() || rc.undo_state.as_deref() == Some("undone") || rc.changes.iter().all(|c| c.state == ChangeState::Undone) {
            result.reason = "already_undone".to_string();
            return result;
        }
        let view = Self::build_view(&rc);
        result.files = view.files.iter().map(|f| f.path.clone()).collect();
        if view.files.is_empty() {
            result.reason = "nothing".to_string();
            return result;
        }

        let mut groups: Vec<(String, Vec<&FileChange>)> = Vec::new();
        let mut order: HashMap<String, usize> = HashMap::new();
        for change in &rc.changes {
            let key = path_group_key(&change.resolved_path);
            if let Some(i) = order.get(&key) {
                groups[*i].1.push(change);
            } else {
                order.insert(key.clone(), groups.len());
                groups.push((key, vec![change]));
            }
        }
        // Effective files only: a write that left identical bytes needs no undo and no conflict check.
        let mut work: Vec<(&FileChange, &FileChange, Option<Vec<u8>>, Option<u32>, String, Option<String>)> = Vec::new();
        let mut already: Vec<String> = Vec::new();
        for (key, group) in &groups {
            if group.iter().all(|c| c.state == ChangeState::Undone) {
                continue;
            }
            let earliest = group.iter().min_by_key(|c| c.id).copied().expect("non-empty");
            let last = group.iter().max_by_key(|c| c.id).copied().expect("non-empty");
            let Some(post_present) = last.post_present else {
                result.unavailable.push(earliest.path.clone());
                continue;
            };
            if earliest.pre_present == post_present && earliest.pre_hash == last.post_hash {
                continue;
            }
            if group.iter().any(|c| c.state == ChangeState::Evicted) {
                result.unavailable.push(earliest.path.clone());
                continue;
            }
            // Check the target path itself (never a link, never a UNC/device path).
            let target = PathBuf::from(&last.resolved_path);
            if is_remote_or_device(&last.resolved_path) || !target.is_absolute() {
                result.conflicts.push(last.path.clone());
                continue;
            }
            let current = observe_path(&target);
            // A previous undo may have restored some files before its index write failed or the app stopped. Those files
            // already equal their original state: treat them as undone instead of reporting a conflict.
            let at_original = match &current {
                Ok(Some((hash, _))) => earliest.pre_present && earliest.pre_hash.as_deref() == Some(hash.as_str()),
                Ok(None) => !earliest.pre_present,
                Err(()) => false,
            };
            if at_original {
                already.push(key.clone());
                continue;
            }
            let pre_bytes = if earliest.pre_present {
                let Some(file) = earliest.store_file.as_deref() else {
                    result.unavailable.push(earliest.path.clone());
                    continue;
                };
                let snapshot = self.safe_store_path(conversation, file);
                match snapshot.and_then(|p| fs::read(p).ok()) {
                    Some(bytes) if Some(sha256_hex(&bytes)) == earliest.pre_hash => Some(bytes),
                    _ => {
                        result.unavailable.push(earliest.path.clone());
                        continue;
                    }
                }
            } else {
                None
            };
            if earliest.pre_present && pre_bytes.is_none() {
                result.unavailable.push(earliest.path.clone());
                continue;
            }
            let matches_post = match &current {
                Ok(Some((hash, _))) => post_present && Some(hash) == last.post_hash.as_ref(),
                Ok(None) => !post_present,
                Err(()) => false,
            };
            if !matches_post {
                result.conflicts.push(last.path.clone());
                continue;
            }
            work.push((earliest, last, pre_bytes, earliest.pre_mode, last.path.clone(), last.expected_final.clone()));
        }
        result.unavailable.sort();
        result.unavailable.dedup();
        result.conflicts.sort();
        result.conflicts.dedup();
        let persist_progress = |state: &mut State, keys: &[String], all: bool, reply_changes_undo: Option<String>| -> (bool, Vec<String>) {
            let mut remove_after = Vec::new();
            if let Some(reply_changes) = state.index.conversations.get_mut(&conversation.0).and_then(|r| r.get_mut(&reply.0)) {
                remove_after = mark_undone(reply_changes, keys, all);
                if let Some(undo_state) = reply_changes_undo {
                    reply_changes.undo_state = Some(undo_state);
                }
                reply_changes.conflicts.clear();
            }
            let index = state.index.clone();
            (self.persist(&index).is_ok(), remove_after)
        };
        if !result.unavailable.is_empty() {
            result.reason = "unavailable".to_string();
            if !already.is_empty() {
                let (_, remove_after) = persist_progress(&mut state, &already, false, None);
                for file in remove_after {
                    if let Some(p) = self.safe_store_path(conversation, &file) { let _ = fs::remove_file(p); }
                }
            }
            if let Some(reply_changes) = state.index.conversations.get_mut(&conversation.0).and_then(|r| r.get_mut(&reply.0)) {
                if reply_changes.changes.iter().any(|c| c.state == ChangeState::Evicted) {
                    reply_changes.undo_state = None;
                    reply_changes.conflicts.clear();
                }
            }
            return result;
        }
        if !result.conflicts.is_empty() {
            result.reason = "conflict".to_string();
            let (_, remove_after) = persist_progress(&mut state, &already, false, Some("conflict".to_string()));
            if let Some(reply_changes) = state.index.conversations.get_mut(&conversation.0).and_then(|r| r.get_mut(&reply.0)) {
                reply_changes.conflicts = result.conflicts.clone();
            }
            let index = state.index.clone();
            let _ = self.persist(&index);
            for file in remove_after {
                if let Some(p) = self.safe_store_path(conversation, &file) { let _ = fs::remove_file(p); }
            }
            return result;
        }

        let mut succeeded: Vec<String> = already.clone();
        for (earliest, last, pre_bytes, mode, display, expected_final) in work {
            let target = PathBuf::from(&last.resolved_path);
            let applied = if earliest.pre_present {
                match pre_bytes {
                    Some(bytes) => restore_file_handle(&target, &bytes, mode, last.post_hash.as_deref(), expected_final.as_deref()).map(|()| {
                        result.restored.push(display.clone());
                    }),
                    None => Err(ChangeError::Apply),
                }
            } else {
                delete_verified_file(&target, last.post_hash.as_deref(), expected_final.as_deref()).map(|()| {
                    result.deleted.push(display.clone());
                })
            };
            if applied.is_ok() {
                succeeded.push(path_group_key(&last.resolved_path));
            } else {
                result.failed.push(display);
            }
        }

        let all_ok = result.failed.is_empty();
        let (persisted, remove_after) = persist_progress(&mut state, &succeeded, all_ok, if all_ok { Some("undone".to_string()) } else { None });
        drop(state);
        if persisted {
            for file in remove_after {
                if let Some(p) = self.safe_store_path(conversation, &file) { let _ = fs::remove_file(p); }
            }
        }
        if !all_ok || !persisted {
            result.ok = false;
            result.reason = "failed".to_string();
            return result;
        }
        result.ok = true;
        result.reason = "ok".to_string();
        result
    }

    /// Removes snapshots of conversations that are no longer in the chat database at all (purged or gone). Called after
    /// the store opens so a deleted conversation's originals do not linger past its undo window or across restarts.
    pub(crate) fn retain_conversations(&self, keep: &[ConversationId]) {
        let keep_ids: HashSet<i64> = keep.iter().map(|c| c.0).collect();
        {
            let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
            let before = state.index.conversations.len();
            state.index.conversations.retain(|cid, _| keep_ids.contains(cid));
            state.previews.retain(|(cid, _, _), _| keep_ids.contains(cid));
            if state.index.conversations.len() != before {
                let index = state.index.clone();
                let _ = self.persist(&index);
            }
        }
        if !is_plain_directory(&self.root) {
            return;
        }
        let Ok(entries) = fs::read_dir(&self.root) else { return };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Ok(cid) = name.to_string_lossy().parse::<i64>() else { continue };
            if keep_ids.contains(&cid) {
                continue;
            }
            let path = entry.path();
            if is_plain_directory(&path) {
                let _ = fs::remove_dir_all(&path);
            }
        }
    }

    /// Deleting a conversation removes every original snapshot it holds.
    pub(crate) fn delete_conversation(&self, conversation: ConversationId) {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        state.previews.retain(|(c, _, _), _| *c != conversation.0);
        let removed = state.index.conversations.remove(&conversation.0);
        if removed.is_some() {
            let index = state.index.clone();
            let _ = self.persist(&index);
        }
        drop(state);
        if !is_plain_directory(&self.root) {
            return;
        }
        let dir = self.conv_dir(conversation);
        if is_plain_directory(&dir) {
            let _ = fs::remove_dir_all(&dir);
        }
    }
}

fn mark_undone(reply_changes: &mut ReplyChanges, keys: &[String], all: bool) -> Vec<String> {
    let mut remove_after = Vec::new();
    for change in &mut reply_changes.changes {
        if change.state == ChangeState::Undone {
            continue;
        }
        let touched = all || keys.iter().any(|key| *key == path_group_key(&change.resolved_path));
        if touched {
            change.state = ChangeState::Undone;
            if let Some(file) = change.store_file.take() {
                remove_after.push(file);
            }
        }
    }
    remove_after
}

fn path_group_key(p: &str) -> String {
    #[cfg(windows)]
    {
        p.replace('/', "\\").to_lowercase()
    }
    #[cfg(not(windows))]
    {
        p.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(dir: &Path, name: &str) -> TargetInfo {
        let resolved = dir.join(name);
        let mut t = TargetInfo {
            path: resolved.to_string_lossy().into_owned(),
            resolved,
            inside: true,
            lexical: dir.join(name),
            identity: None,
            pre_present: false,
            pre_hash: None,
            parent_canonical: None,
        };
        record_preview_state(&mut t, u64::MAX).unwrap();
        t.identity = identity_of_path(&t.resolved);
        t
    }

    #[test]
    fn undo_temporary_names_are_short_and_independent_of_the_target_name() {
        let parent = Path::new("/tmp");
        let a = next_undo_tmp_path(parent);
        let b = next_undo_tmp_path(parent);
        assert_ne!(a, b);
        for p in [&a, &b] {
            let name = p.file_name().unwrap().to_string_lossy();
            assert!(name.starts_with(".plinth-undo-") && name.ends_with(".tmp"), "{name}");
            assert!(name.len() <= 64, "temporary name must stay well below filesystem limits: {name}");
            assert_eq!(p.parent(), Some(parent));
        }
    }

    #[test]
    fn startup_reconcile_records_the_actual_post_state_of_a_prepared_change() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        let file = dir.path().join("a.txt");
        fs::write(&file, b"before").unwrap();
        let changes = Changes::new(data);
        let t = target(dir.path(), "a.txt");
        changes.prepare(ConversationId(1), MessageId(2), 0, "call", "write", &t, false, "-before\n+after").unwrap();
        // App dies after the write but before tool_execution_end: the file is already "after".
        fs::write(&file, b"after").unwrap();
        drop(changes);
        let reopened = Changes::new(data);
        let view = reopened.reply_view(ConversationId(1), MessageId(2));
        assert_eq!(view.undo_state, "available", "{view:?}");
        assert_eq!(view.files.len(), 1);
        assert_eq!(view.files[0].status, "changed");
        let result = reopened.undo(ConversationId(1), MessageId(2));
        assert!(result.ok, "{result:?}");
        assert_eq!(fs::read(&file).unwrap(), b"before");
    }

    #[test]
    fn snapshot_failure_leaves_no_record_and_refuses_the_change() {
        let dir = tempfile::tempdir().unwrap();
        // A file where the snapshot folder belongs makes saving impossible.
        fs::write(dir.path().join("pi-snapshots"), b"not a folder").unwrap();
        let file = dir.path().join("a.txt");
        fs::write(&file, b"before").unwrap();
        let changes = Changes::new(dir.path());
        let t = target(dir.path(), "a.txt");
        let err = changes.prepare(ConversationId(1), MessageId(2), 0, "call", "write", &t, false, "-before\n+after").unwrap_err();
        assert_eq!(err, ChangeError::Snapshot);
        assert_eq!(changes.reply_view(ConversationId(1), MessageId(2)).undo_state, "none");
    }

    #[test]
    fn resolve_target_preserves_trailing_whitespace_in_a_resolved_path() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        fs::create_dir_all(&ws).unwrap();
        let file = ws.join("notes.txt ");
        let resolved = file.to_string_lossy().into_owned();
        let t = resolve_target(&ws, "notes.txt ", Some(&resolved), Some(true), None).unwrap();
        assert!(t.path.ends_with("notes.txt "), "trailing space kept: {:?}", t.path);
        assert!(t.inside);
    }

    #[cfg(unix)]
    #[test]
    fn undo_restores_unix_permissions_of_the_original() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("script.sh");
        fs::write(&file, b"#!/bin/sh\necho old\n").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
        let changes = Changes::new(dir.path());
        let t = target(dir.path(), "script.sh");
        changes.prepare(ConversationId(1), MessageId(2), 0, "call", "write", &t, false, "-old\n+new").unwrap();
        fs::write(&file, b"#!/bin/sh\necho new\n").unwrap();
        changes.finish(ConversationId(1), MessageId(2), 0);
        let result = changes.undo(ConversationId(1), MessageId(2));
        assert!(result.ok, "{result:?}");
        assert_eq!(fs::read(&file).unwrap(), b"#!/bin/sh\necho old\n");
        assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o755, "executable permission restored");
    }

    #[test]
    fn oversized_file_is_refused_before_reading_and_long_diffs_are_capped() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("big.txt");
        fs::write(&file, vec![b'x'; 40]).unwrap();
        assert_eq!(preview_write(&file, "y", 10).unwrap_err(), ChangeError::TooLarge);
        let changes = Changes::new(dir.path());
        changes.set_max_bytes(10);
        let t = target(dir.path(), "big.txt");
        let err = changes.prepare(ConversationId(1), MessageId(2), 0, "call", "write", &t, false, "-x").unwrap_err();
        assert_eq!(err, ChangeError::TooLarge);
        assert_eq!(fs::read(&file).unwrap().len(), 40, "the oversized file was not modified");
        // A long diff is cut and says so instead of blocking the page with megabytes of text.
        let new_file = dir.path().join("new.txt");
        let huge = "line\n".repeat(80_000);
        let (diff, is_new) = preview_write(&new_file, &huge, u64::MAX).unwrap();
        assert!(is_new);
        assert!(diff.len() < huge.len());
        assert!(diff.contains("diff truncated"), "capped diff says it was truncated");
    }

    #[test]
    fn undo_recovers_after_index_persist_failure_and_still_refuses_external_changes() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        let a = dir.path().join("a.txt");
        let b = dir.path().join("b.txt");
        fs::write(&a, b"a0").unwrap();
        fs::write(&b, b"b0").unwrap();
        let changes = Changes::new(data);
        let ta = target(dir.path(), "a.txt");
        let tb = target(dir.path(), "b.txt");
        changes.prepare(ConversationId(1), MessageId(2), 0, "ca", "write", &ta, false, "-a0\n+a1").unwrap();
        changes.prepare(ConversationId(1), MessageId(2), 1, "cb", "write", &tb, false, "-b0\n+b1").unwrap();
        fs::write(&a, b"a1").unwrap();
        fs::write(&b, b"b1").unwrap();
        changes.finish(ConversationId(1), MessageId(2), 0);
        changes.finish(ConversationId(1), MessageId(2), 1);
        changes.fail_next_persist();
        let failed = changes.undo(ConversationId(1), MessageId(2));
        assert!(!failed.ok, "index failure reports failed: {failed:?}");
        assert_eq!(fs::read(&a).unwrap(), b"a0");
        assert_eq!(fs::read(&b).unwrap(), b"b0");
        assert_eq!(failed.restored.len(), 2, "successful restorations are still listed");
        drop(changes);
        // Reopening sees the files already restored; retry marks them undone instead of reporting conflicts.
        let reopened = Changes::new(data);
        let done = reopened.undo(ConversationId(1), MessageId(2));
        assert!(done.ok, "retry after restart finishes: {done:?}");
        assert_eq!(fs::read(&a).unwrap(), b"a0");
        assert_eq!(fs::read(&b).unwrap(), b"b0");
        assert_eq!(reopened.reply_view(ConversationId(1), MessageId(2)).undo_state, "undone");
        drop(reopened);

        // Same crash, then someone else changes one file before the retry: that file is refused as a conflict and not
        // overwritten, while the already-restored file is recorded as undone.
        let dir2 = tempfile::tempdir().unwrap();
        let data2 = dir2.path();
        let a = dir2.path().join("a.txt");
        let b = dir2.path().join("b.txt");
        fs::write(&a, b"a0").unwrap();
        fs::write(&b, b"b0").unwrap();
        let changes = Changes::new(data2);
        let ta = target(dir2.path(), "a.txt");
        let tb = target(dir2.path(), "b.txt");
        changes.prepare(ConversationId(1), MessageId(2), 0, "ca", "write", &ta, false, "-a0\n+a1").unwrap();
        changes.prepare(ConversationId(1), MessageId(2), 1, "cb", "write", &tb, false, "-b0\n+b1").unwrap();
        fs::write(&a, b"a1").unwrap();
        fs::write(&b, b"b1").unwrap();
        changes.finish(ConversationId(1), MessageId(2), 0);
        changes.finish(ConversationId(1), MessageId(2), 1);
        changes.fail_next_persist();
        assert!(!changes.undo(ConversationId(1), MessageId(2)).ok);
        fs::write(&b, b"external").unwrap();
        drop(changes);
        let reopened = Changes::new(data2);
        let conflict = reopened.undo(ConversationId(1), MessageId(2));
        assert_eq!((conflict.ok, conflict.reason.as_str()), (false, "conflict"), "{conflict:?}");
        assert!(conflict.conflicts.iter().any(|p| p.ends_with("b.txt")));
        assert_eq!(fs::read(&a).unwrap(), b"a0", "already restored file stays restored");
        assert_eq!(fs::read(&b).unwrap(), b"external", "externally changed file is never overwritten");
        let view = reopened.reply_view(ConversationId(1), MessageId(2));
        assert_eq!(view.undo_state, "conflict");
        assert_eq!(view.files.len(), 1, "already-restored file is skipped: {view:?}");
    }

    #[test]
    fn corrupt_index_is_quarantined_and_old_snapshot_files_are_kept_and_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        let a = dir.path().join("a.txt");
        fs::write(&a, b"original-a").unwrap();
        let changes = Changes::new(data);
        let ta = target(dir.path(), "a.txt");
        changes.prepare(ConversationId(1), MessageId(2), 0, "ca", "write", &ta, false, "-original-a\n+changed-a").unwrap();
        fs::write(&a, b"changed-a").unwrap();
        changes.finish(ConversationId(1), MessageId(2), 0);
        drop(changes);
        let root = data.join("pi-snapshots");
        let old_bin = root.join("1").join("1.bin");
        let old_bytes = fs::read(&old_bin).unwrap();
        assert_eq!(old_bytes, b"original-a");
        fs::write(root.join("index.json"), b"{ not json").unwrap();
        let reopened = Changes::new(data);
        let mut bad: Vec<_> = fs::read_dir(&root).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with("index.json.bad-")).collect();
        bad.sort();
        assert_eq!(bad.len(), 1, "the corrupt index is kept aside: {bad:?}");
        assert_eq!(fs::read(root.join(&bad[0])).unwrap(), b"{ not json");
        assert_eq!(fs::read(&old_bin).unwrap(), old_bytes, "old snapshot bytes stay untouched");
        let b = dir.path().join("b.txt");
        fs::write(&b, b"original-b").unwrap();
        let tb = target(dir.path(), "b.txt");
        reopened.prepare(ConversationId(3), MessageId(4), 0, "cb", "write", &tb, false, "-original-b\n+changed-b").unwrap();
        assert_eq!(fs::read(&old_bin).unwrap(), old_bytes, "new snapshot does not overwrite the old {old_bin:?}");
        let entries: Vec<_> = fs::read_dir(root.join("3")).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(entries.len(), 1, "a new snapshot file was created for the new change");
        assert_ne!(entries[0], "1.bin");
    }

    #[test]
    fn edit_refuses_non_utf8_files_and_keeps_every_byte() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("gbk.txt");
        let gbk = b"old \xd6\xd0\xce\xc4\r\n".to_vec();
        fs::write(&file, &gbk).unwrap();
        let changes = Changes::new(dir.path());
        let t = target(dir.path(), "gbk.txt");
        let err = apply_change(&t, "edit", &json!({ "path": "gbk.txt", "edits": [{ "oldText": "old", "newText": "new" }] })).unwrap_err();
        assert_eq!(err, ChangeError::Encoding);
        assert_eq!(fs::read(&file).unwrap(), gbk, "GBK bytes are untouched when the edit is refused");
        assert_eq!(changes.reply_view(ConversationId(1), MessageId(2)).undo_state, "none");
    }

    #[test]
    fn edit_keeps_lone_cr_inside_an_lf_file_and_normalizes_crlf_inputs() {
        let dir = tempfile::tempdir().unwrap();
        let lf_file = dir.path().join("lf.txt");
        let lone = b"first\nkeep \r here\nlast\n".to_vec();
        fs::write(&lf_file, &lone).unwrap();
        let t_lf = target(dir.path(), "lf.txt");
        apply_change(&t_lf, "edit", &json!({ "path": "lf.txt", "edits": [{ "oldText": "here", "newText": "HERE" }] })).unwrap();
        assert_eq!(fs::read(&lf_file).unwrap(), b"first\nkeep \r HERE\nlast\n", "a lone CR is not a line ending and LF stays LF");
        let crlf_file = dir.path().join("crlf.txt");
        fs::write(&crlf_file, b"alpha\r\nold\r\nomega\r\n").unwrap();
        let t_crlf = target(dir.path(), "crlf.txt");
        apply_change(&t_crlf, "edit", &json!({ "path": "crlf.txt", "edits": [{ "oldText": "old\r\n", "newText": "new\r\nline\r\n" }] })).unwrap();
        let after = fs::read(&crlf_file).unwrap();
        assert_eq!(after, b"alpha\r\nnew\r\nline\r\nomega\r\n", "CRLF inputs are normalized once");
        assert!(!after.windows(3).any(|w| w == b"\r\r\n"), "no doubled carriage returns");
    }

    #[cfg(unix)]
    #[test]
    fn snapshot_storage_is_private_and_repairs_existing_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        fs::write(&file, b"secret").unwrap();
        let changes = Changes::new(dir.path());
        let t = target(dir.path(), "a.txt");
        changes.prepare(ConversationId(1), MessageId(2), 0, "call", "write", &t, false, "-secret\n+x").unwrap();
        let root = dir.path().join("pi-snapshots");
        let conv = root.join("1");
        let bin = conv.join("1.bin");
        let index = root.join("index.json");
        for (path, want) in [(&root, 0o700), (&conv, 0o700)] {
            assert_eq!(fs::metadata(path).unwrap().permissions().mode() & 0o777, want, "private dir {path:?}");
        }
        for path in [&bin, &index] {
            assert_eq!(fs::metadata(path).unwrap().permissions().mode() & 0o777, 0o600, "private file {path:?}");
        }
        // Simulate files created by the earlier version and reopen: permissions are repaired.
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&conv, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o644)).unwrap();
        fs::set_permissions(&index, fs::Permissions::from_mode(0o644)).unwrap();
        drop(changes);
        let _ = Changes::new(dir.path());
        assert_eq!(fs::metadata(&root).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(fs::metadata(&conv).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(fs::metadata(&bin).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(fs::metadata(&index).unwrap().permissions().mode() & 0o777, 0o600);
    }

    #[cfg(any(windows, unix))]
    fn make_private_dir_link(link: &Path, target: &Path) -> bool {
        if let Some(parent) = link.parent() {
            let _ = fs::create_dir_all(parent);
        }
        #[cfg(windows)]
        {
            assert!(target.is_dir(), "junction target must exist before creating a junction");
            std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(link.to_string_lossy().replace('/', "\\"))
                .arg(target.to_string_lossy().replace('/', "\\"))
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
    }

    #[cfg(any(windows, unix))]
    #[test]
    fn a_linked_snapshot_root_is_never_written_retained_or_deleted_outside_the_data_folder() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(data.join("work")).unwrap();
        std::fs::create_dir_all(outside.join("1")).unwrap();
        let keep = outside.join("1/keep.bin");
        fs::write(&keep, b"outside snapshot bytes").unwrap();
        if !make_private_dir_link(&data.join("pi-snapshots"), &outside) {
            return;
        }
        let changes = Changes::new(&data);
        changes.retain_conversations(&[]);
        assert_eq!(fs::read(&keep).unwrap(), b"outside snapshot bytes", "a linked snapshot root is not traversed for cleanup");
        let file = data.join("work/a.txt");
        fs::write(&file, b"original").unwrap();
        let t = target(&data.join("work"), "a.txt");
        let err = changes.prepare(ConversationId(1), MessageId(2), 0, "call", "write", &t, false, "-original\n+changed").unwrap_err();
        assert_eq!(err, ChangeError::Snapshot, "writing through a linked snapshot root is refused");
        assert_eq!(fs::read(&keep).unwrap(), b"outside snapshot bytes");
        assert_eq!(fs::read(&file).unwrap(), b"original");
    }

    #[cfg(any(windows, unix))]
    #[test]
    fn a_linked_conversation_folder_is_never_written_cleaned_or_deleted_outside_the_snapshot_root() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let outside = dir.path().join("outside-conv");
        std::fs::create_dir_all(data.join("work")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let keep = outside.join("victim.bin");
        fs::write(&keep, b"outside victim").unwrap();
        if !make_private_dir_link(&data.join("pi-snapshots/1"), &outside) {
            return;
        }
        let changes = Changes::new(&data);
        changes.retain_conversations(&[]);
        changes.delete_conversation(ConversationId(1));
        assert_eq!(fs::read(&keep).unwrap(), b"outside victim", "cleanup leaves a linked conversation folder and its target alone");
        let file = data.join("work/a.txt");
        fs::write(&file, b"original").unwrap();
        let t = target(&data.join("work"), "a.txt");
        let err = changes.prepare(ConversationId(1), MessageId(2), 0, "call", "write", &t, false, "-original\n+changed").unwrap_err();
        assert_eq!(err, ChangeError::Snapshot);
        assert_eq!(fs::read(&keep).unwrap(), b"outside victim");
    }
}
