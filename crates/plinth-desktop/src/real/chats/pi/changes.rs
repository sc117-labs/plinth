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
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{Read, Write};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

/// Total bytes of saved originals and diffs across all conversations. Old replies are evicted whole when it is exceeded.
pub(crate) const DEFAULT_MAX_BYTES: u64 = 64 * 1024 * 1024;
const INDEX: &str = "index.json";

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
            ChangeError::Snapshot => "无法保存原文件快照，未执行写入 / Could not save the original file snapshot; nothing was written.",
            ChangeError::TooLarge => "原文件超过快照总量上限，未执行写入 / The file exceeds the snapshot limit; nothing was written.",
            ChangeError::InvalidInput => "写入参数无效，未执行 / Invalid write input; nothing was executed.",
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct TargetInfo {
    pub path: String,
    pub resolved: PathBuf,
    pub inside: bool,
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
pub(crate) fn resolve_target(workspace: &Path, raw: &str, extension_resolved: Option<&str>, extension_inside: Option<bool>) -> Result<TargetInfo, ChangeError> {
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
    if workspace.to_string_lossy().starts_with("\\\\") || workspace.to_string_lossy().starts_with("//") {
        return Err(ChangeError::Unsafe);
    }
    let canonical_ws = fs::canonicalize(workspace).unwrap_or_default();
    let lexical_ws = if workspace.is_absolute() {
        normalize_lexical(workspace)
    } else {
        std::env::current_dir().map(|c| normalize_lexical(&c.join(workspace))).unwrap_or_else(|_| workspace.to_path_buf())
    };
    let inside = (is_inside_root(&lexical_ws, &resolved) || (!canonical_ws.as_os_str().is_empty() && is_inside_root(&canonical_ws, &resolved)))
        && extension_inside != Some(false);
    let path = resolved.to_string_lossy().into_owned();
    Ok(TargetInfo { path, resolved, inside })
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn hash_file_strict(path: &Path) -> Result<Option<(String, u64)>, ()> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(()),
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(());
    }
    let mut file = fs::File::open(path).map_err(|_| ())?;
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
    Ok(Some((hex, size)))
}

fn observe_path(path: &Path) -> Result<Option<String>, ()> {
    match hash_file_strict(path)? {
        Some((hash, _)) => Ok(Some(hash)),
        None => Ok(None),
    }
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

fn read_original(path: &Path) -> Result<(Option<Vec<u8>>, Option<String>, Option<u32>), ChangeError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((None, None, None)),
        Err(_) => return Err(ChangeError::Snapshot),
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(ChangeError::Snapshot);
    }
    let mode = file_mode(&meta);
    let bytes = fs::read(path).map_err(|_| ChangeError::Snapshot)?;
    let hash = sha256_hex(&bytes);
    Ok((Some(bytes), Some(hash), mode))
}

/// The confirmation preview of a `write`. Reads the current file (not a link target; links were resolved already) so the
/// dialog can show the before/after lines and whether the file is new.
pub(crate) fn preview_write(path: &Path, content: &str) -> Result<(String, bool), ChangeError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((added_only(content), true)),
        Err(_) => return Err(ChangeError::Snapshot),
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(ChangeError::Unsafe);
    }
    let bytes = fs::read(path).map_err(|_| ChangeError::Snapshot)?;
    match std::str::from_utf8(&bytes) {
        Ok(text) => Ok((line_diff(text, content), false)),
        Err(_) => {
            let mut diff = String::from("- [binary file]\n");
            diff.push_str(&added_only(content));
            Ok((diff, false))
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
    Ok((parts.join("\n"), false))
}

fn write_atomic(path: &Path, bytes: &[u8], mode: Option<u32>) -> std::io::Result<()> {
    let parent = path.parent().ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "no parent"))?;
    let stamp = now_ms();
    let mut tmp = parent.join(format!(".plinth-undo-{}-{stamp}.tmp", std::process::id()));
    let mut n = 0;
    while tmp.exists() {
        n += 1;
        tmp = parent.join(format!(".plinth-undo-{}-{stamp}-{n}.tmp", std::process::id()));
    }
    let made = (|| {
        let mut file = fs::File::create(&tmp)?;
        #[cfg(unix)]
        if let Some(mode) = mode {
            file.set_permissions(fs::Permissions::from_mode(mode))?;
        }
        #[cfg(not(unix))]
        let _ = mode;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path)
    })();
    if made.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    made
}

impl Changes {
    pub(crate) fn new(data_dir: &Path) -> Changes {
        let root = data_dir.join("pi-snapshots");
        let mut index = Self::load_index(&root).unwrap_or_default();
        let mut max_id = index.next_id;
        for conv in index.conversations.values() {
            for reply in conv.values() {
                for change in &reply.changes {
                    if change.id >= max_id {
                        max_id = change.id.saturating_add(1);
                    }
                }
            }
        }
        index.next_id = max_id;
        let changes = Changes {
            root,
            state: Mutex::new(State { index, previews: HashMap::new() }),
            #[cfg(test)]
            max_bytes: std::sync::atomic::AtomicU64::new(DEFAULT_MAX_BYTES),
        };
        changes.reconcile_all();
        changes
    }

    #[cfg(test)]
    pub(crate) fn set_max_bytes(&self, bytes: u64) {
        self.max_bytes.store(bytes, std::sync::atomic::Ordering::SeqCst);
    }

    fn max_bytes(&self) -> u64 {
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
        let bytes = fs::read(root.join(INDEX)).ok()?;
        serde_json::from_slice::<Index>(&bytes).ok()
    }

    fn persist(&self, index: &Index) -> Result<(), ()> {
        fs::create_dir_all(&self.root).map_err(|_| ())?;
        let text = serde_json::to_vec(index).map_err(|_| ())?;
        let tmp = self.root.join(format!("{INDEX}.tmp"));
        {
            let mut file = fs::File::create(&tmp).map_err(|_| ())?;
            file.write_all(&text).map_err(|_| ())?;
            file.sync_all().map_err(|_| ())?;
        }
        if fs::rename(&tmp, self.root.join(INDEX)).is_err() {
            let _ = fs::remove_file(&tmp);
            return Err(());
        }
        Ok(())
    }

    fn conv_dir(&self, conversation: ConversationId) -> PathBuf {
        self.root.join(conversation.0.to_string())
    }

    fn store_path(&self, conversation: ConversationId, file: &str) -> PathBuf {
        self.conv_dir(conversation).join(file)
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
        let (pre_bytes, pre_hash, pre_mode) = read_original(&target.resolved)?;
        let pre_present = pre_bytes.is_some();
        let pre_size = pre_bytes.as_ref().map_or(0, |b| b.len() as u64);
        let max = self.max_bytes();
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
            if fs::create_dir_all(&dir).is_err() {
                return Err(ChangeError::Snapshot);
            }
            let path = dir.join(file);
            let tmp = dir.join(format!("{file}.tmp"));
            let saved = (|| {
                let mut f = fs::File::create(&tmp)?;
                f.write_all(bytes)?;
                f.sync_all()?;
                drop(f);
                fs::rename(&tmp, &path)
            })();
            if saved.is_err() {
                let _ = fs::remove_file(&tmp);
                return Err(ChangeError::Snapshot);
            }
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
            state: ChangeState::Prepared,
            diff: diff.to_string(),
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
                let _ = fs::remove_file(self.store_path(conversation, &file));
            }
            return Err(ChangeError::Snapshot);
        }
        state.index = index;
        state.previews.remove(&(conversation.0, reply.0, seq));
        drop(state);
        for (cid, file) in evicted_files {
            let _ = fs::remove_file(self.store_path(ConversationId(cid), &file));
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
                Ok(hash) => {
                    change.post_present = Some(hash.is_some());
                    change.post_hash = hash;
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
        let mut work: Vec<(&FileChange, &FileChange, Option<Vec<u8>>, Option<u32>, String)> = Vec::new();
        for (_, group) in &groups {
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
            let pre_bytes = if earliest.pre_present {
                let Some(file) = earliest.store_file.as_deref() else {
                    result.unavailable.push(earliest.path.clone());
                    continue;
                };
                match fs::read(self.store_path(conversation, file)) {
                    Ok(bytes) if Some(sha256_hex(&bytes)) == earliest.pre_hash => Some(bytes),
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
            // Check the target path itself (never a link, never a UNC/device path) and its current hash.
            let target = PathBuf::from(&last.resolved_path);
            if is_remote_or_device(&last.resolved_path) || !target.is_absolute() {
                result.conflicts.push(last.path.clone());
                continue;
            }
            match observe_path(&target) {
                Ok(Some(hash)) => {
                    if post_present == false || Some(&hash) != last.post_hash.as_ref() {
                        result.conflicts.push(last.path.clone());
                        continue;
                    }
                }
                Ok(None) => {
                    if post_present {
                        result.conflicts.push(last.path.clone());
                        continue;
                    }
                }
                Err(()) => {
                    result.conflicts.push(last.path.clone());
                    continue;
                }
            }
            work.push((earliest, last, pre_bytes, earliest.pre_mode, last.path.clone()));
        }
        result.unavailable.sort();
        result.unavailable.dedup();
        result.conflicts.sort();
        result.conflicts.dedup();
        if !result.unavailable.is_empty() {
            result.reason = "unavailable".to_string();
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
            if let Some(reply_changes) = state.index.conversations.get_mut(&conversation.0).and_then(|r| r.get_mut(&reply.0)) {
                reply_changes.undo_state = Some("conflict".to_string());
                reply_changes.conflicts = result.conflicts.clone();
            }
            let index = state.index.clone();
            let _ = self.persist(&index);
            return result;
        }

        let mut succeeded: Vec<String> = Vec::new();
        for (earliest, last, pre_bytes, mode, display) in work {
            let target = PathBuf::from(&last.resolved_path);
            let applied = if earliest.pre_present {
                match pre_bytes {
                    Some(bytes) => write_atomic(&target, &bytes, mode).map(|()| {
                        result.restored.push(display.clone());
                    }),
                    None => Err(std::io::Error::other("missing snapshot")),
                }
            } else {
                match fs::remove_file(&target) {
                    Ok(()) => {
                        result.deleted.push(display.clone());
                        Ok(())
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(e),
                    Err(e) => Err(e),
                }
            };
            if applied.is_ok() {
                succeeded.push(path_group_key(&last.resolved_path));
            } else {
                result.failed.push(display);
            }
        }

        let all_ok = result.failed.is_empty();
        let mut remove_after: Vec<String> = Vec::new();
        if let Some(reply_changes) = state.index.conversations.get_mut(&conversation.0).and_then(|r| r.get_mut(&reply.0)) {
            for change in &mut reply_changes.changes {
                if change.state == ChangeState::Undone {
                    continue;
                }
                let touched = all_ok || succeeded.iter().any(|key| *key == path_group_key(&change.resolved_path));
                if touched {
                    change.state = ChangeState::Undone;
                    if let Some(file) = change.store_file.take() {
                        remove_after.push(file);
                    }
                }
            }
            if all_ok {
                reply_changes.undo_state = Some("undone".to_string());
            } else {
                reply_changes.undo_state = None;
            }
            reply_changes.conflicts.clear();
        }
        let index = state.index.clone();
        let persisted = self.persist(&index);
        drop(state);
        if persisted.is_ok() {
            for file in remove_after {
                let _ = fs::remove_file(self.store_path(conversation, &file));
            }
        }
        if !all_ok || persisted.is_err() {
            result.ok = false;
            result.reason = "failed".to_string();
            return result;
        }
        result.ok = true;
        result.reason = "ok".to_string();
        result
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
        let dir = self.conv_dir(conversation);
        if fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink()) {
            let _ = fs::remove_dir_all(&dir);
        } else if fs::symlink_metadata(&dir).is_ok() {
            let _ = fs::remove_file(&dir);
        }
    }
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
        TargetInfo { path: dir.join(name).to_string_lossy().into_owned(), resolved: dir.join(name), inside: true }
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
        let t = resolve_target(&ws, "notes.txt ", Some(&resolved), Some(true)).unwrap();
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
}
