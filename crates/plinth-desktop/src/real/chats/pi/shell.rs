//! Host side of Pi's command tool: the Pi child never runs a command itself. The extension asks the host for each call,
//! the host confirms it in the chat page, and after the person allows it the host runs the command in the conversation's
//! working folder with the user's normal environment, stdin closed and no console window. Windows uses PowerShell (pwsh
//! when installed, otherwise the system Windows PowerShell); Linux uses bash. Every command is its own Job Object
//! (Windows) or process group (Linux): timeout, stop, a finished command and app exit all end the whole tree, so no
//! background process is left behind. Output is combined stdout/stderr, bounded to the last 2000 lines / 50 KB with a
//! notice, and returned with the exit code. This is not a sandbox.

use super::changes;
use plinth_chatstore::{ConversationId, ToolCall};
use plinth_engines::job::JobObject;
use serde_json::{json, Map, Value};
#[cfg(windows)]
use std::os::windows::io::AsRawHandle;
use std::{
    collections::VecDeque,
    ffi::OsString,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

pub(crate) const DEFAULT_TIMEOUT_SECS: u64 = 120;
pub(crate) const MAX_TIMEOUT_SECS: u64 = 600;
pub(crate) const MAX_OUTPUT_LINES: usize = 2000;
pub(crate) const MAX_OUTPUT_BYTES: usize = 50 * 1024;
/// The title of the RPC input request the extension uses to ask the host to run the approved command.
pub(crate) const RUN_TITLE: &str = "plinth:shell-run";

#[cfg(windows)]
pub(crate) const TOOL_NAME: &str = "powershell";
#[cfg(not(windows))]
pub(crate) const TOOL_NAME: &str = "bash";

pub(crate) fn tool_name() -> &'static str {
    TOOL_NAME
}

/// UNC and device working folders are never accepted for a Pi turn or a command.
pub(crate) fn is_remote_workspace(workspace: &str) -> bool {
    changes::is_remote_or_device(workspace)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ShellKind {
    Pwsh,
    WindowsPowerShell,
    Bash,
}

impl ShellKind {
    fn as_str(self) -> &'static str {
        match self {
            ShellKind::Pwsh => "pwsh",
            ShellKind::WindowsPowerShell => "powershell",
            ShellKind::Bash => "bash",
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ShellSpec {
    pub tool_name: &'static str,
    pub kind: ShellKind,
    pub program: PathBuf,
    pub display: String,
    pub description: String,
}

impl ShellSpec {
    /// The part of the gate config the extension reads: the tool name and a model-facing description naming the actual
    /// shell, its default/max timeout, output limit, process-tree cleanup and that command changes are not undoable.
    pub(crate) fn gate_json(&self) -> Value {
        json!({
            "name": self.tool_name,
            "kind": self.kind.as_str(),
            "display": self.display,
            "description": self.description,
        })
    }
}

/// Resolves the shell once per Pi launch. Tests may point `PLINTH_TEST_PWSH` at a synthetic executable to exercise the
/// "pwsh present" branch without touching the machine's PATH; production ignores it (only tests set it).
fn resolve_pwsh() -> Option<PathBuf> {
    #[cfg(test)]
    if let Some(path) = std::env::var_os("PLINTH_TEST_PWSH") {
        let p = PathBuf::from(path);
        if p.is_file() {
            return Some(p);
        }
        return None;
    }
    find_in_path("pwsh.exe").or_else(|| {
        #[cfg(windows)]
        {
            for base in [std::env::var_os("ProgramFiles"), std::env::var_os("ProgramW6432")].into_iter().flatten() {
                for rel in ["PowerShell\\7\\pwsh.exe", "PowerShell\\7-preview\\pwsh.exe"] {
                    let p = PathBuf::from(&base).join(rel);
                    if p.is_file() {
                        return Some(p);
                    }
                }
            }
        }
        None
    })
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn shell_description(kind: ShellKind, display: &str, program: &Path) -> String {
    let exe = program.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let shell_label = match kind {
        ShellKind::Pwsh => "Windows PowerShell 7 (pwsh.exe)",
        ShellKind::WindowsPowerShell => "Windows PowerShell 5.1 (powershell.exe)",
        ShellKind::Bash => "bash",
    };
    let cleanup = match kind {
        ShellKind::Bash => "on timeout, stop, app exit, and after the command returns, the whole process group is killed with SIGKILL",
        _ => "on timeout, stop, app exit, and after the command returns, the whole Job Object process tree is killed",
    };
    format!(
        "Run a command with {shell_label} ({display}) in the conversation's working folder. Tool name {name}; actual program: {exe}. \
Provide the complete {shell} command. Optional timeout in seconds: default {default} s, maximum {max} s (a larger value is clamped to {max}). \
{cleanup}, so background processes started by the command are never left running. \
Output combines stdout and stderr, includes the exit code, and keeps only the last {lines} lines or {kb} KB (whichever is hit first); when truncated, a notice says so. \
The working folder is only the starting directory: this is not a sandbox and the command can read/write files outside it and use the network. \
Changes made by commands are not tracked and cannot be undone by Plinth.",
        shell = match kind { ShellKind::Bash => "bash", _ => "PowerShell" },
        name = TOOL_NAME,
        default = DEFAULT_TIMEOUT_SECS,
        max = MAX_TIMEOUT_SECS,
        lines = MAX_OUTPUT_LINES,
        kb = MAX_OUTPUT_BYTES / 1024,
    )
}

pub(crate) fn resolve_shell() -> ShellSpec {
    #[cfg(windows)]
    {
        if let Some(program) = resolve_pwsh() {
            let display = "PowerShell 7 (pwsh.exe)".to_string();
            let description = shell_description(ShellKind::Pwsh, &display, &program);
            return ShellSpec { tool_name: TOOL_NAME, kind: ShellKind::Pwsh, program, display, description };
        }
        let program = std::env::var_os("SystemRoot")
            .map(|root| PathBuf::from(root).join("System32\\WindowsPowerShell\\v1.0\\powershell.exe"))
            .filter(|p| p.is_file())
            .or_else(|| find_in_path("powershell.exe"))
            .unwrap_or_else(|| PathBuf::from("powershell.exe"));
        let display = "Windows PowerShell 5.1 (powershell.exe)".to_string();
        let description = shell_description(ShellKind::WindowsPowerShell, &display, &program);
        ShellSpec { tool_name: TOOL_NAME, kind: ShellKind::WindowsPowerShell, program, display, description }
    }
    #[cfg(not(windows))]
    {
        let program = find_in_path("bash").unwrap_or_else(|| PathBuf::from("/bin/bash"));
        let display = format!("bash ({})", program.to_string_lossy());
        let description = shell_description(ShellKind::Bash, &display, &program);
        ShellSpec { tool_name: TOOL_NAME, kind: ShellKind::Bash, program, display, description }
    }
}

/// A request the host approved for one tool call. `destination` binds it to the exact working-folder identity.
#[derive(Clone, Debug)]
pub(crate) struct ApprovedShell {
    pub call_id: String,
    pub command: String,
    pub timeout_secs: u64,
    pub destination: String,
}

impl ApprovedShell {
    pub(crate) fn new(call_id: String, command: String, timeout_secs: u64, destination: String) -> Self {
        Self { call_id, command, timeout_secs, destination }
    }
}

/// Normalizes the model's `timeout` argument: default 120 seconds, at most 600. Returns the normalized seconds and the
/// clamped value; rejects non-number, non-finite and non-positive values before any confirmation.
pub(crate) fn normalize_timeout(input: &Value) -> Result<u64, String> {
    let Some(raw) = input.get("timeout") else { return Ok(DEFAULT_TIMEOUT_SECS) };
    if raw.is_null() {
        return Ok(DEFAULT_TIMEOUT_SECS);
    }
    let secs = raw.as_f64().filter(|n| n.is_finite() && *n > 0.0).ok_or_else(|| "timeout must be a positive number of seconds".to_string())?;
    let bounded = secs.ceil().min(MAX_TIMEOUT_SECS as f64) as u64;
    Ok(bounded.max(1))
}

/// Validates the command input and working folder before a confirmation dialog is shown. Any UNC/device working folder,
/// missing/changed folder or empty/invalid command is refused; nothing is executed and no dialog is offered.
pub(crate) fn prepare_request(input: &Value, workspace: &Path, expected_destination: &str) -> Result<ApprovedShell, String> {
    let command = input
        .get("command")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty() && !s.contains('\0'))
        .ok_or_else(|| "The command is empty or invalid; nothing was run.".to_string())?
        .to_string();
    let timeout_secs = normalize_timeout(input).map_err(|e| format!("Invalid timeout: {e}; nothing was run."))?;
    let destination = validate_workspace(workspace, expected_destination)?;
    Ok(ApprovedShell::new(String::new(), command, timeout_secs, destination))
}

/// Re-checks the working folder identity right before running an approved command (or before accepting the allow
/// decision): a folder replaced at the same path, a missing folder, or a UNC/device folder refuses to run.
pub(crate) fn validate_workspace(workspace: &Path, expected_destination: &str) -> Result<String, String> {
    let text = workspace.to_string_lossy();
    if changes::is_remote_or_device(&text) {
        return Err("UNC and device working folders are not allowed for commands; nothing was run.".to_string());
    }
    if !workspace.is_absolute() || !workspace.is_dir() {
        return Err("The working folder is not available; the command was not run.".to_string());
    }
    let fresh = changes::workspace_destination(workspace);
    if fresh != expected_destination {
        return Err("The working folder changed after confirmation; the command was not run.".to_string());
    }
    Ok(fresh)
}

/// The environment of a command is the user's normal environment, without Plinth's own internal variables.
pub(crate) fn shell_env_from<I>(vars: I) -> Vec<(OsString, OsString)>
where
    I: IntoIterator<Item = (OsString, OsString)>,
{
    vars.into_iter()
        .filter(|(key, _)| {
            let upper = key.to_string_lossy().to_ascii_uppercase();
            !upper.starts_with("PLINTH_")
        })
        .collect()
}

pub(crate) fn shell_env() -> Vec<(OsString, OsString)> {
    shell_env_from(std::env::vars_os())
}

/// Kills the process tree below a root PID (and the root when `include_root`). A Windows Job Object plus the Toolhelp
/// snapshot pass are both used: the Job ends ordinary children, while the snapshot pass also cleans up descendants that
/// escaped the job (observed with PowerShell/.NET child processes in a host that allows silent breakaway). Every
/// candidate is opened as a handle and its creation time is verified against its still-open parent handle; a candidate
/// created before its parent, or whose creation time cannot be read, is never terminated. Holding the root handle (or
/// passing the live `Child` handle) also prevents its PID from being reused during cleanup.
#[cfg(windows)]
fn process_creation_time(handle: windows_sys::Win32::Foundation::HANDLE) -> Option<u64> {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::GetProcessTimes;
    let mut created = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let mut exited = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let mut kernel = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let mut user = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let ok = unsafe { GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user) };
    if ok == 0 {
        return None;
    }
    Some(((created.dwHighDateTime as u64) << 32) | created.dwLowDateTime as u64)
}

#[cfg(windows)]
fn creation_not_before_parent(candidate_created: u64, parent_created: u64) -> bool {
    candidate_created >= parent_created
}

#[cfg(windows)]
fn kill_process_tree(root: u32, root_created: u64, include_root: bool, root_handle: Option<*mut std::ffi::c_void>) {
    use std::collections::{HashMap, HashSet, VecDeque};
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, TerminateProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
    };
    if root_created == 0 {
        // The root creation time could not be captured; without it no PID-based fallback is safe.
        return;
    }
    let mut owned_root: Option<HANDLE> = None;
    let root_h: HANDLE = match root_handle {
        Some(handle) => handle as HANDLE,
        None => {
            let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE, 0, root) };
            if handle.is_null() {
                return;
            }
            owned_root = Some(handle);
            handle
        }
    };
    let close_owned_root = || {
        if let Some(handle) = owned_root {
            unsafe {
                CloseHandle(handle);
            }
        }
    };
    let Some(actual_root_created) = process_creation_time(root_h) else {
        close_owned_root();
        return;
    };
    if actual_root_created != root_created {
        // The PID no longer names the process this host spawned.
        close_owned_root();
        return;
    }
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        close_owned_root();
        return;
    }
    let mut pe: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    let mut list: Vec<(u32, u32)> = Vec::new();
    if unsafe { Process32FirstW(snapshot, &mut pe) } != 0 {
        loop {
            list.push((pe.th32ProcessID, pe.th32ParentProcessID));
            if unsafe { Process32NextW(snapshot, &mut pe) } == 0 {
                break;
            }
        }
    }
    unsafe {
        CloseHandle(snapshot);
    }
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for (pid, ppid) in list {
        children.entry(ppid).or_default().push(pid);
    }
    // Every handle opened during validation stays open until the tree has been terminated, so no parent PID can be
    // reused while its children are being matched. The borrowed root handle is owned by the caller's `Child`.
    let mut open_handles: Vec<(HANDLE, bool)> = vec![(root_h, owned_root.is_some())];
    let mut victims: Vec<(HANDLE, usize)> = Vec::new();
    let mut seen: HashSet<u32> = HashSet::new();
    seen.insert(root);
    let mut queue = VecDeque::from([(root, actual_root_created, 0usize)]);
    while let Some((parent, parent_created, depth)) = queue.pop_front() {
        let Some(kids) = children.get(&parent) else { continue };
        for &kid in kids {
            if kid == parent || !seen.insert(kid) {
                continue;
            }
            let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE, 0, kid) };
            if handle.is_null() {
                continue;
            }
            let Some(created) = process_creation_time(handle) else {
                unsafe {
                    CloseHandle(handle);
                }
                continue;
            };
            if !creation_not_before_parent(created, parent_created) {
                unsafe {
                    CloseHandle(handle);
                }
                continue;
            }
            open_handles.push((handle, true));
            victims.push((handle, depth + 1));
            queue.push_back((kid, created, depth + 1));
        }
    }
    victims.sort_by_key(|(_, depth)| *depth);
    for (handle, _) in victims.into_iter().rev() {
        unsafe {
            TerminateProcess(handle, 1);
        }
    }
    if include_root {
        unsafe {
            TerminateProcess(root_h, 1);
        }
    }
    for (handle, owned) in open_handles {
        if owned {
            unsafe {
                CloseHandle(handle);
            }
        }
    }
}

#[cfg(not(windows))]
fn kill_process_tree(_root: u32, _root_created: u64, _include_root: bool, _root_handle: Option<*mut std::ffi::c_void>) {}

/// Tracks the command trees Plinth started for Pi turns, so stop/delete/app exit can end them before or independent of
/// the Pi child. Every entry is one command this host spawned.
#[derive(Clone, Default)]
pub(crate) struct ShellRegistry {
    inner: Arc<Mutex<RegistryInner>>,
}

#[derive(Default)]
struct RegistryInner {
    next: u64,
    active: std::collections::HashMap<u64, ActiveShell>,
}

struct ActiveShell {
    conversation: ConversationId,
    cancel: Arc<AtomicBool>,
    root: Arc<AtomicU32>,
    root_created: Arc<AtomicU64>,
    job: Arc<JobObject>,
}

impl ShellRegistry {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn register(
        &self,
        conversation: ConversationId,
        job: Arc<JobObject>,
        cancel: Arc<AtomicBool>,
        root: Arc<AtomicU32>,
        root_created: Arc<AtomicU64>,
    ) -> u64 {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        inner.next = inner.next.wrapping_add(1).max(1);
        let id = inner.next;
        inner.active.insert(id, ActiveShell { conversation, cancel, root, root_created, job });
        id
    }

    pub(crate) fn unregister(&self, id: u64) {
        self.inner.lock().unwrap_or_else(|p| p.into_inner()).active.remove(&id);
    }

    pub(crate) fn cancel_conversation(&self, conversation: ConversationId) {
        let jobs: Vec<(Arc<AtomicBool>, Arc<AtomicU32>, Arc<AtomicU64>, Arc<JobObject>)> = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            inner
                .active
                .values()
                .filter(|a| a.conversation == conversation)
                .map(|a| (a.cancel.clone(), a.root.clone(), a.root_created.clone(), a.job.clone()))
                .collect()
        };
        for (cancel, root, root_created, job) in jobs {
            cancel.store(true, Ordering::SeqCst);
            let pid = root.load(Ordering::SeqCst);
            if pid != 0 {
                kill_process_tree(pid, root_created.load(Ordering::SeqCst), true, None);
            }
            let _ = job.terminate();
        }
    }

    pub(crate) fn cancel_all(&self) {
        let jobs: Vec<(Arc<AtomicBool>, Arc<AtomicU32>, Arc<AtomicU64>, Arc<JobObject>)> = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            inner
                .active
                .values()
                .map(|a| (a.cancel.clone(), a.root.clone(), a.root_created.clone(), a.job.clone()))
                .collect()
        };
        for (cancel, root, root_created, job) in jobs {
            cancel.store(true, Ordering::SeqCst);
            let pid = root.load(Ordering::SeqCst);
            if pid != 0 {
                kill_process_tree(pid, root_created.load(Ordering::SeqCst), true, None);
            }
            let _ = job.terminate();
        }
    }
}

/// What a command returned. The text is what the model gets; details travel back in the same JSON to the extension,
/// which puts them on the tool result so the host can show exit code/timeout/stopped state on the card.
#[derive(Clone, Debug)]
pub(crate) struct ShellResult {
    pub shell: String,
    pub command: String,
    pub cwd: String,
    pub timeout_secs: u64,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub stopped: bool,
    pub output: String,
    pub truncated: bool,
    pub total_bytes: u64,
    pub total_lines: u64,
    pub kept_bytes: usize,
    pub kept_lines: usize,
    pub error: Option<String>,
}

impl ShellResult {
    pub(crate) fn failure(spec: &ShellSpec, command: &str, cwd: &str, timeout_secs: u64, reason: String) -> Self {
        Self {
            shell: spec.tool_name.to_string(),
            command: command.to_string(),
            cwd: cwd.to_string(),
            timeout_secs,
            exit_code: None,
            timed_out: false,
            stopped: false,
            output: String::new(),
            truncated: false,
            total_bytes: 0,
            total_lines: 0,
            kept_bytes: 0,
            kept_lines: 0,
            error: Some(reason),
        }
    }

    pub(crate) fn is_error(&self) -> bool {
        self.error.is_some() || self.timed_out || self.stopped || self.exit_code != Some(0)
    }

    pub(crate) fn text(&self) -> String {
        let mut body = if let Some(err) = &self.error {
            format!("[Command could not be run: {err}]")
        } else if self.output.is_empty() {
            "(no output)".to_string()
        } else {
            self.output.clone()
        };
        if self.error.is_none() {
            if self.timed_out {
                body.push_str(&format!(
                    "\n\n[Command timed out after {} seconds; the process tree was killed.]",
                    self.timeout_secs
                ));
            } else if self.stopped {
                body.push_str("\n\n[Command stopped; the process tree was killed.]");
            } else {
                body.push_str(&format!("\n\n[exit code: {}]", self.exit_code.unwrap_or(1)));
            }
        }
        body
    }

    pub(crate) fn details(&self) -> Value {
        let mut meta = json!({
            "shell": self.shell,
            "command": self.command,
            "cwd": self.cwd,
            "timeout_secs": self.timeout_secs,
            "exit_code": self.exit_code,
            "timed_out": self.timed_out,
            "stopped": self.stopped,
            "truncated": self.truncated,
            "total_bytes": self.total_bytes,
            "total_lines": self.total_lines,
            "kept_bytes": self.kept_bytes,
            "kept_lines": self.kept_lines,
            "started": true,
        });
        if let (Some(obj), Some(error)) = (meta.as_object_mut(), &self.error) {
            obj.insert("error".into(), json!(error));
        }
        json!({ "plinthShell": meta })
    }

    /// The JSON string the extension receives through `extension_ui_response.value`.
    pub(crate) fn to_json_string(&self) -> String {
        json!({
            "text": self.text(),
            "is_error": self.is_error(),
            "details": self.details(),
        })
        .to_string()
    }
}

/// One bounded tail buffer: memory stays at most `MAX_OUTPUT_BYTES` no matter how much a command writes. At the end it
/// keeps the last 2000 lines or 50 KB, trims a leading partial line/UTF-8 sequence, and adds a clear truncation notice.
struct TailBuffer {
    buf: VecDeque<u8>,
    total_bytes: u64,
    newlines: u64,
    last_byte: Option<u8>,
}

impl TailBuffer {
    fn new() -> Self {
        Self { buf: VecDeque::new(), total_bytes: 0, newlines: 0, last_byte: None }
    }

    fn push(&mut self, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        self.total_bytes = self.total_bytes.saturating_add(data.len() as u64);
        self.newlines = self.newlines.saturating_add(data.iter().filter(|&&b| b == b'\n').count() as u64);
        self.last_byte = data.last().copied().or(self.last_byte);
        self.buf.extend(data.iter().copied());
        if self.buf.len() > MAX_OUTPUT_BYTES {
            let excess = self.buf.len() - MAX_OUTPUT_BYTES;
            self.buf.drain(..excess);
        }
    }

    fn total_lines(&self) -> u64 {
        if self.total_bytes == 0 {
            0
        } else {
            self.newlines.saturating_add(u64::from(self.last_byte != Some(b'\n')))
        }
    }

    fn finish(self) -> (String, bool, u64, u64, usize, usize) {
        let total_bytes = self.total_bytes;
        let total_lines = self.total_lines();
        let truncated = total_bytes > self.buf.len() as u64 || total_lines > MAX_OUTPUT_LINES as u64;
        let raw: Vec<u8> = self.buf.into_iter().collect();
        if !truncated {
            let text = String::from_utf8_lossy(&raw).into_owned();
            let lines = if text.is_empty() { 0 } else { text.lines().count().max(1) };
            let kept_bytes = text.len();
            return (text, false, total_bytes, total_lines, kept_bytes, lines);
        }
        let mut bytes = raw;
        // A byte tail may begin in the middle of a line: drop that partial first line unless the output is one huge line.
        if total_bytes > bytes.len() as u64 {
            if let Some(pos) = bytes.iter().position(|&b| b == b'\n') {
                if pos + 1 < bytes.len() {
                    bytes.drain(..=pos);
                }
            }
        }
        while bytes.first().is_some_and(|b| (*b & 0xC0) == 0x80) {
            bytes.remove(0);
        }
        let mut text = String::from_utf8_lossy(&bytes).into_owned();
        let mut line_count = if text.is_empty() { 0 } else { text.split('\n').count() };
        if line_count > MAX_OUTPUT_LINES {
            let drop_lines = line_count - MAX_OUTPUT_LINES;
            let mut cut = 0usize;
            let mut seen = 0usize;
            for (idx, ch) in text.char_indices() {
                if ch == '\n' {
                    seen += 1;
                    if seen == drop_lines {
                        cut = idx + 1;
                        break;
                    }
                }
            }
            if cut > 0 && cut <= text.len() {
                text = text[cut..].to_string();
                line_count = text.split('\n').count();
            }
        }
        let kept_bytes = text.len();
        let kept_lines = line_count;
        let notice = format!(
            "[Output truncated: showing the last {kept_lines} lines / {kept_bytes} bytes of {total_lines} lines / {total_bytes} bytes (limit: {MAX_OUTPUT_LINES} lines or {MAX_OUTPUT_BYTES} bytes).]"
        );
        let output = if text.is_empty() { notice } else { format!("{notice}\n{text}") };
        (output, true, total_bytes, total_lines, kept_bytes, kept_lines)
    }
}

fn read_stream<R: Read + Send + 'static>(mut stream: R, tail: Arc<Mutex<TailBuffer>>, done: std::sync::mpsc::Sender<()>) {
    let mut chunk = [0u8; 8 * 1024];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let mut guard = tail.lock().unwrap_or_else(|p| p.into_inner());
                guard.push(&chunk[..n]);
            }
        }
    }
    let _ = done.send(());
}

fn encoded_powershell(command: &str) -> String {
    use base64::Engine as _;
    let wrapper = format!(
        "$ErrorActionPreference='Continue'\r\n\
try {{ $OutputEncoding = New-Object System.Text.UTF8Encoding $false }} catch {{}}\r\n\
try {{ [Console]::OutputEncoding = New-Object System.Text.UTF8Encoding $false }} catch {{}}\r\n\
try {{ [Console]::InputEncoding = New-Object System.Text.UTF8Encoding $false }} catch {{}}\r\n\
try {{ chcp 65001 > $null }} catch {{}}\r\n\
$LASTEXITCODE = $null\r\n\
& {{\r\n{command}\r\n}}\r\n\
$__plinth_ok = $?\r\n\
$__plinth_code = $LASTEXITCODE\r\n\
if ($null -ne $__plinth_code) {{ exit [int]$__plinth_code }}\r\n\
if ($__plinth_ok) {{ exit 0 }} else {{ exit 1 }}\r\n"
    );
    let mut utf16: Vec<u8> = Vec::with_capacity(wrapper.len() * 2);
    for unit in wrapper.encode_utf16() {
        utf16.extend_from_slice(&unit.to_le_bytes());
    }
    base64::engine::general_purpose::STANDARD.encode(utf16)
}

fn configure_command(spec: &ShellSpec, command: &str) -> Command {
    let mut cmd = Command::new(&spec.program);
    match spec.kind {
        ShellKind::Pwsh | ShellKind::WindowsPowerShell => {
            cmd.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-EncodedCommand", &encoded_powershell(command)]);
        }
        ShellKind::Bash => {
            cmd.args(["-c", command]);
        }
    }
    cmd
}

/// Runs one approved command on a blocking thread. The caller holds the Job Object and cancel flag in the registry, so
/// a stop/app exit can terminate the tree while this waits; this function also kills the tree on timeout, after a normal
/// root exit (to clean up background descendants), and when it returns.
pub(crate) fn execute(
    spec: &ShellSpec,
    job: Arc<JobObject>,
    cancel: Arc<AtomicBool>,
    root_pid: Arc<AtomicU32>,
    root_created: Arc<AtomicU64>,
    workspace: &Path,
    command: &str,
    timeout_secs: u64,
) -> ShellResult {
    let cwd = workspace.to_string_lossy().into_owned();
    let mut result = ShellResult {
        shell: spec.tool_name.to_string(),
        command: command.to_string(),
        cwd: cwd.clone(),
        timeout_secs,
        exit_code: None,
        timed_out: false,
        stopped: false,
        output: String::new(),
        truncated: false,
        total_bytes: 0,
        total_lines: 0,
        kept_bytes: 0,
        kept_lines: 0,
        error: None,
    };
    if cancel.load(Ordering::SeqCst) {
        result.stopped = true;
        return result;
    }
    plinth_runtime::dialogs::no_system_error_dialogs();
    let mut cmd = configure_command(spec, command);
    cmd.current_dir(workspace);
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd.env_clear();
    cmd.envs(shell_env());
    #[cfg(windows)]
    let spawn_result = job.spawn(&mut cmd, 0x0800_0000); // CREATE_NO_WINDOW (+ CREATE_SUSPENDED inside JobObject::spawn)
    #[cfg(not(windows))]
    let spawn_result = job.spawn(&mut cmd, 0);
    let mut child = match spawn_result {
        Ok(child) => child,
        Err(e) => {
            result.error = Some(format!("{e}"));
            return result;
        }
    };
    let root_id = child.id();
    root_pid.store(root_id, Ordering::SeqCst);
    #[cfg(windows)]
    let root_created_at = {
        let created = process_creation_time(child.as_raw_handle() as *mut std::ffi::c_void).unwrap_or(0);
        root_created.store(created, Ordering::SeqCst);
        created
    };
    #[cfg(not(windows))]
    let root_created_at = {
        let _ = &root_created;
        0u64
    };
    #[cfg(windows)]
    let child_handle = Some(child.as_raw_handle() as *mut std::ffi::c_void);
    #[cfg(not(windows))]
    let child_handle: Option<*mut std::ffi::c_void> = None;
    let tail = Arc::new(Mutex::new(TailBuffer::new()));
    let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
    let mut readers: Vec<std::thread::JoinHandle<()>> = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        let tail = tail.clone();
        let tx = done_tx.clone();
        readers.push(std::thread::spawn(move || read_stream(stdout, tail, tx)));
    }
    if let Some(stderr) = child.stderr.take() {
        let tail = tail.clone();
        let tx = done_tx.clone();
        readers.push(std::thread::spawn(move || read_stream(stderr, tail, tx)));
    }
    drop(done_tx);
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    let mut status = None;
    let mut spawn_failed = false;
    loop {
        if cancel.load(Ordering::SeqCst) {
            result.stopped = true;
            kill_process_tree(root_id, root_created_at, true, child_handle);
            let _ = job.terminate();
            break;
        }
        if Instant::now() >= deadline {
            result.timed_out = true;
            kill_process_tree(root_id, root_created_at, true, child_handle);
            let _ = job.terminate();
            break;
        }
        match child.try_wait() {
            Ok(Some(finished)) => {
                status = Some(finished);
                break;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => {
                spawn_failed = true;
                kill_process_tree(root_id, root_created_at, true, child_handle);
                let _ = job.terminate();
                break;
            }
        }
    }
    // Kill any background descendants still in the job/group even when the root shell exited normally or timed out.
    kill_process_tree(root_id, root_created_at, status.is_none(), child_handle);
    let _ = job.terminate();
    // Reap the root process; terminate should make this immediate.
    if status.is_none() {
        let reap_until = Instant::now() + Duration::from_secs(2);
        loop {
            match child.try_wait() {
                Ok(Some(finished)) => {
                    status = Some(finished);
                    break;
                }
                Ok(None) if Instant::now() < reap_until => std::thread::sleep(Duration::from_millis(20)),
                _ => {
                    let _ = child.kill();
                    status = child.wait().ok();
                    break;
                }
            }
        }
    }
    // Let the readers see EOF (after the whole tree is gone) and finish updating the bounded tail.
    let mut remaining = readers.len();
    let wait_until = Instant::now() + Duration::from_secs(1);
    while remaining > 0 {
        let left = wait_until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        match done_rx.recv_timeout(left) {
            Ok(()) => remaining -= 1,
            Err(_) => break,
        }
    }
    let (output, truncated, total_bytes, total_lines, kept_bytes, kept_lines) = {
        // Move the buffer out by replacing it with a fresh one; the readers are done (or about to stop).
        let mut guard = tail.lock().unwrap_or_else(|p| p.into_inner());
        let taken = std::mem::replace(&mut *guard, TailBuffer::new());
        drop(guard);
        taken.finish()
    };
    result.output = output;
    result.truncated = truncated;
    result.total_bytes = total_bytes;
    result.total_lines = total_lines;
    result.kept_bytes = kept_bytes;
    result.kept_lines = kept_lines;
    if let Some(finished) = status {
        if !result.timed_out && !result.stopped && !spawn_failed {
            result.exit_code = finished.code();
            if result.exit_code.is_none() {
                result.error = Some("the command ended without an exit code".to_string());
            }
        }
    }
    result
}

/// Adds the page-facing fields of a shell call (no secret, command/working folder picked from the stored extra).
pub(crate) fn merge_page_fields(obj: &mut Map<String, Value>, call: &ToolCall) {
    if call.server == "shell" {
        obj.insert("can_remember".into(), json!(false));
    }
    if let Some(shell) = call.extra.as_ref().and_then(|extra| extra.get("plinth_shell")) {
        if shell.is_object() {
            obj.insert("shell".into(), shell.clone());
        }
    }
}

/// Merges shell result metadata from a Pi `tool_execution_end` event into a tool call's stored extra.
pub(crate) fn merge_result_details(call: &mut ToolCall, result: &Value) {
    let Some(details) = result.get("details").and_then(|d| d.get("plinthShell")).and_then(Value::as_object) else { return };
    let mut extra = call.extra.clone().unwrap_or_else(|| json!({}));
    let Some(obj) = extra.as_object_mut() else { return };
    let entry = obj.entry("plinth_shell").or_insert_with(|| json!({}));
    if let Some(map) = entry.as_object_mut() {
        for (key, value) in details {
            map.insert(key.clone(), value.clone());
        }
    }
    call.extra = Some(extra);
}

// A separate module keeps the helper imports out of the public surface of this file; private items above are reachable.

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeout_defaults_and_clamps_to_six_hundred_seconds() {
        assert_eq!(normalize_timeout(&json!({})).unwrap(), 120);
        assert_eq!(normalize_timeout(&json!({ "timeout": null })).unwrap(), 120);
        assert_eq!(normalize_timeout(&json!({ "timeout": 5 })).unwrap(), 5);
        assert_eq!(normalize_timeout(&json!({ "timeout": 1.2 })).unwrap(), 2);
        assert_eq!(normalize_timeout(&json!({ "timeout": 99999 })).unwrap(), 600);
        assert!(normalize_timeout(&json!({ "timeout": 0 })).is_err());
        assert!(normalize_timeout(&json!({ "timeout": -1 })).is_err());
        assert!(normalize_timeout(&json!({ "timeout": "10" })).is_err());
    }

    #[test]
    fn shell_environment_keeps_normal_variables_and_drops_plinth_internal_ones() {
        let vars = vec![
            (OsString::from("PATH"), OsString::from("/usr/bin")),
            (OsString::from("GIT_AUTHOR_NAME"), OsString::from("Synthetic User")),
            (OsString::from("plinth_data_dir"), OsString::from("C:/synthetic")),
            (OsString::from("PLINTH_MAX_NEW_BYTES"), OsString::from("1")),
            (OsString::from("plinth_test_python"), OsString::from("x")),
            (OsString::from("LANG"), OsString::from("C.UTF-8")),
        ];
        let kept = shell_env_from(vars);
        let names: Vec<String> = kept.iter().map(|(k, _)| k.to_string_lossy().into_owned()).collect();
        assert!(names.contains(&"PATH".to_string()));
        assert!(names.contains(&"GIT_AUTHOR_NAME".to_string()));
        assert!(names.contains(&"LANG".to_string()));
        assert_eq!(names.iter().filter(|n| n.to_ascii_uppercase().starts_with("PLINTH_")).count(), 0, "{names:?}");
    }

    #[test]
    fn output_tail_keeps_last_two_thousand_lines_and_fifty_kb_with_notice() {
        // 5000 lines > 2000 lines, each ~120 bytes so > 50 KB too; the tail keeps at most 2000 lines/50KB.
        let mut tail = TailBuffer::new();
        for i in 1..=5000u32 {
            tail.push(format!("line-{i:05} {}\n", "x".repeat(100)).as_bytes());
        }
        let (text, truncated, total_bytes, total_lines, kept_bytes, kept_lines) = tail.finish();
        assert!(truncated);
        assert!(total_bytes > 50 * 1024 as u64 && total_lines >= 5000, "{total_bytes} {total_lines}");
        assert!(kept_bytes <= 50 * 1024, "kept bytes {kept_bytes}");
        assert!(kept_lines <= 2000, "kept lines {kept_lines}");
        assert!(text.starts_with("[Output truncated:"), "{}", &text[..100.min(text.len())]);
        assert!(text.contains("line-05000"), "last line kept");
        assert!(!text.contains("line-00001"), "old start dropped");
        assert!(text.contains(&format!("{total_bytes} bytes")) && text.contains(&format!("{total_lines} lines")));
        // A single huge line keeps at most 50KB, and a no-newline output also gets a notice.
        let mut one = TailBuffer::new();
        one.push(&vec![b'y'; 300 * 1024]);
        let (text, truncated, _, _, kept_bytes, _) = one.finish();
        assert!(truncated && kept_bytes <= 50 * 1024);
        assert!(text.starts_with("[Output truncated:"));
        // Small outputs are untouched.
        let mut small = TailBuffer::new();
        small.push(b"hello\nworld\n");
        let (text, truncated, _, _, _, _) = small.finish();
        assert!(!truncated && text == "hello\nworld\n");
    }

    #[cfg(windows)]
    #[test]
    fn creation_time_earlier_than_parent_is_not_killed_as_a_child() {
        // kill_process_tree only terminates a snapshot candidate when this check accepts it.
        assert!(!creation_not_before_parent(100, 200), "an older record cannot be a child of the parent");
        assert!(creation_not_before_parent(200, 200));
        assert!(creation_not_before_parent(300, 200));
    }

    #[cfg(windows)]
    #[test]
    fn kill_process_tree_refuses_a_root_with_a_different_creation_time() {
        use std::os::windows::io::AsRawHandle;
        let mut child = Command::new("powershell.exe")
            .args(["-NoProfile", "-Command", "Start-Sleep -Seconds 30"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("a synthetic child starts");
        let created = process_creation_time(child.as_raw_handle() as *mut std::ffi::c_void).expect("creation time");
        // Simulate PID reuse: the stored creation time no longer matches the process now holding the PID.
        kill_process_tree(child.id(), created.wrapping_add(1), true, None);
        std::thread::sleep(Duration::from_millis(150));
        let alive = child.try_wait().expect("try_wait").is_none();
        let _ = child.kill();
        let _ = child.wait();
        assert!(alive, "a PID whose creation time differs from the recorded root must not be terminated");
    }

    #[test]
    fn shell_description_names_the_actual_shell_timeout_cleanup_and_output_limit() {
        for spec in [resolve_shell()] {
            let desc = &spec.description;
            assert!(desc.contains(spec.display.split_whitespace().next().unwrap_or("")), "actual shell named: {desc}");
            assert!(desc.contains("default 120") && desc.contains("maximum 600"), "{desc}");
            assert!(desc.contains("background processes") && desc.contains("2000 lines") && desc.contains("50 KB"), "{desc}");
            assert!(desc.contains("not a sandbox") && desc.contains("cannot be undone"), "{desc}");
            assert!(spec.gate_json()["description"].as_str().unwrap().contains(&spec.display));
        }
    }
}
