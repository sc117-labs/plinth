//! PiHost: the lazy, per-conversation owner of one Pi RPC child process. It clears the environment of secrets,
//! starts Pi in an isolated agent directory with host-fixed arguments and a loopback model bridge, keeps the process
//! tree under a Job Object (Windows) or process group (Linux), fences late events by process generation, and kills
//! the whole tree on stop/exit/delete. The conversation store remains the only source of truth.

pub(super) mod bridge;
pub(super) mod changes;
pub(super) mod search;
pub(super) mod session;
pub(super) mod shell;
pub(super) mod turn;

use super::{super::state::App, own::Own};
use plinth_chatstore::{ChatStore, ConversationId, Message, RequestPath, Target};
use plinth_core::msg::{Code, Coded};
use plinth_engines::{job::JobObject, pi_component::LocalPi};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    ffi::OsString,
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, RwLock,
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::{ChildStdin, ChildStderr, ChildStdout, Command},
    sync::{mpsc, watch},
};

/// Missing configuration or executable is a fixed error; nothing falls back to ordinary chat.
fn unavailable() -> Coded {
    Coded::new(Code::PiUnavailable)
}

/// The process-tree cleanup after an abort on stop. Production gives Pi five seconds to settle, then kills its tree.
const STOP_GRACE: Duration = Duration::from_secs(5);
const KILL_WAIT: Duration = Duration::from_secs(3);
/// How long a tool call outside the working folder waits for the person's answer before it is denied.
const CONFIRM_TIMEOUT: Duration = Duration::from_secs(120);
/// The extension embedded into the executable and written into each isolated agent directory.
pub(super) const PI_EXTENSION_JS: &str = include_str!("extension.js");
/// A single JSONL write is bounded so a child that never reads its stdin cannot hang a turn forever.
const SEND_LIMIT: Duration = Duration::from_secs(15);
const LONGEST_LINE: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone)]
enum PiExec {
    /// The pinned component binary, verified by size and SHA-256 before every launch.
    Pinned(PathBuf),
    /// A Pi CLI already installed on this PC, checked by version when it is wired in.
    Local(LocalPi),
}

pub(super) struct PiHost {
    data_dir: PathBuf,
    executable: RwLock<Option<PiExec>>,
    runtimes: Mutex<HashMap<ConversationId, Arc<PiRuntime>>>,
    generations: AtomicU64,
    shells: shell::ShellRegistry,
    #[cfg(test)]
    test_program: Mutex<Option<(String, Vec<OsString>)>>,
    #[cfg(test)]
    test_exe_pin: Mutex<Option<(u64, String)>>,
    #[cfg(test)]
    stop_grace: AtomicU64,
    #[cfg(test)]
    confirm_timeout: AtomicU64,
}

/// The pinned executable opened for verification. On Windows the handle is kept open with FILE_SHARE_READ only until
/// the child process has been spawned, so another handle cannot replace the bytes between verifying and launching.
#[cfg(windows)]
pub(super) struct VerifiedExe {
    _handle: std::fs::File,
}

#[cfg(not(windows))]
pub(super) struct VerifiedExe;

pub(super) struct PiRuntime {
    state: Mutex<RuntimeState>,
    /// Bumped by a forced stop/delete so a process spawned meanwhile is never kept as the current one.
    epoch: AtomicU64,
}

struct RuntimeState {
    process: Option<Arc<PiProcess>>,
    generation: u64,
    config_key: String,
    history_key: Option<String>,
    context_files: Vec<String>,
}

/// A process whose history matches the store's current branch and can take the next prompt.
pub(super) struct Prepared {
    pub runtime: Arc<PiRuntime>,
    pub process: Arc<PiProcess>,
    pub generation: u64,
    pub workspace: PathBuf,
    pub shell: shell::ShellSpec,
}

pub(super) struct PiProcess {
    pub pid: u32,
    job: Arc<JobObject>,
    stdin: tokio::sync::Mutex<Option<ChildStdin>>,
    pub events: tokio::sync::Mutex<mpsc::UnboundedReceiver<Value>>,
    exited: watch::Receiver<bool>,
    bridge: Mutex<Option<bridge::Bridge>>,
}

impl PiHost {
    pub fn new(data_dir: PathBuf) -> PiHost {
        sweep_runs(&data_dir);
        PiHost {
            data_dir,
            executable: RwLock::new(None),
            runtimes: Mutex::new(HashMap::new()),
            generations: AtomicU64::new(1),
            shells: shell::ShellRegistry::new(),
            #[cfg(test)]
            test_program: Mutex::new(None),
            #[cfg(test)]
            test_exe_pin: Mutex::new(None),
            #[cfg(test)]
            stop_grace: AtomicU64::new(STOP_GRACE.as_millis() as u64),
            #[cfg(test)]
            confirm_timeout: AtomicU64::new(CONFIRM_TIMEOUT.as_millis() as u64),
        }
    }

    /// The pinned executable path is given by the caller (the Pi component backend); this PR never downloads or guesses one.
    pub fn set_executable(&self, path: Option<PathBuf>) {
        *self.executable.write().unwrap_or_else(|p| p.into_inner()) = path.map(PiExec::Pinned);
    }

    /// A compatible Pi CLI found on this PC runs instead of downloading the pinned component.
    pub fn set_local_executable(&self, local: Option<LocalPi>) {
        *self.executable.write().unwrap_or_else(|p| p.into_inner()) = local.map(PiExec::Local);
    }

    pub(super) fn executable(&self) -> Option<PathBuf> {
        self.executable.read().unwrap_or_else(|p| p.into_inner()).clone().map(|e| match e {
            PiExec::Pinned(path) => path,
            PiExec::Local(local) => local.path,
        })
    }

    pub(super) fn stop_grace(&self) -> Duration {
        #[cfg(test)]
        {
            Duration::from_millis(self.stop_grace.load(Ordering::SeqCst).max(1))
        }
        #[cfg(not(test))]
        {
            STOP_GRACE
        }
    }

    #[cfg(test)]
    pub(super) fn set_test_program(&self, program: &str, prefix: Vec<OsString>) {
        *self.test_program.lock().unwrap_or_else(|p| p.into_inner()) = Some((program.to_string(), prefix));
    }

    /// Tests only: verify a small stand-in executable against this size/SHA instead of the pinned Pi binary.
    #[cfg(test)]
    pub(super) fn set_test_exe_pin(&self, size: u64, sha256: &str) {
        *self.test_exe_pin.lock().unwrap_or_else(|p| p.into_inner()) = Some((size, sha256.to_string()));
    }

    #[cfg(test)]
    pub(super) fn set_stop_grace(&self, d: Duration) {
        self.stop_grace.store(d.as_millis().max(1) as u64, Ordering::SeqCst);
    }

    pub(super) fn confirm_timeout(&self) -> Duration {
        #[cfg(test)]
        {
            Duration::from_millis(self.confirm_timeout.load(Ordering::SeqCst).max(1))
        }
        #[cfg(not(test))]
        {
            CONFIRM_TIMEOUT
        }
    }

    #[cfg(test)]
    pub(super) fn set_confirm_timeout(&self, d: Duration) {
        self.confirm_timeout.store(d.as_millis().max(1) as u64, Ordering::SeqCst);
    }

    /// The context files the current Pi process reported it loaded, as paths only.
    pub(super) fn context_files(&self, id: ConversationId) -> Vec<String> {
        let Some(rt) = self.runtimes.lock().unwrap_or_else(|p| p.into_inner()).get(&id).cloned() else { return Vec::new() };
        let st = rt.state.lock().unwrap_or_else(|p| p.into_inner());
        st.context_files.clone()
    }

    #[cfg(test)]
    pub(super) fn debug_pid(&self, id: ConversationId) -> Option<u32> {
        let rt = self.runtimes.lock().unwrap_or_else(|p| p.into_inner()).get(&id).cloned()?;
        let st = rt.state.lock().unwrap_or_else(|p| p.into_inner());
        st.process.as_ref().map(|p| p.pid)
    }

    #[cfg(test)]
    pub(super) fn debug_bridge(&self, id: ConversationId) -> Option<(u16, String)> {
        let rt = self.runtimes.lock().unwrap_or_else(|p| p.into_inner()).get(&id).cloned()?;
        let st = rt.state.lock().unwrap_or_else(|p| p.into_inner());
        let process = st.process.clone()?;
        let out = process.bridge.lock().unwrap_or_else(|p| p.into_inner()).as_ref().map(|b| (b.port, b.cap.clone()));
        out
    }

    pub(super) fn runtime(&self, id: ConversationId) -> Arc<PiRuntime> {
        let mut map = self.runtimes.lock().unwrap_or_else(|p| p.into_inner());
        map.entry(id).or_insert_with(|| {
            Arc::new(PiRuntime {
                state: Mutex::new(RuntimeState { process: None, generation: 0, config_key: String::new(), history_key: None, context_files: Vec::new() }),
                epoch: AtomicU64::new(0),
            })
        })
        .clone()
    }

    fn next_generation(&self) -> u64 {
        self.generations.fetch_add(1, Ordering::SeqCst)
    }

    /// The tracked command trees this host started for Pi turns.
    pub(super) fn shells(&self) -> shell::ShellRegistry {
        self.shells.clone()
    }

    /// Kills everything this conversation's runtime currently owns, synchronously, when the conversation is deleted.
    pub(super) fn stop_conversation_now(&self, id: ConversationId) {
        self.shells.cancel_conversation(id);
        let rt = self.runtimes.lock().unwrap_or_else(|p| p.into_inner()).remove(&id);
        if let Some(rt) = rt {
            rt.epoch.fetch_add(1, Ordering::SeqCst);
            let old = {
                let mut st = rt.state.lock().unwrap_or_else(|p| p.into_inner());
                st.generation = 0;
                st.history_key = None;
                st.process.take()
            };
            if let Some(p) = old {
                p.kill_now();
            }
        }
    }

    /// Forced stop for all conversations (Plinth quit/close). Active turn runners also finish as stopped.
    pub(super) async fn shutdown(&self) {
        self.shells.cancel_all();
        let runtimes: Vec<Arc<PiRuntime>> = self.runtimes.lock().unwrap_or_else(|p| p.into_inner()).drain().map(|(_, r)| r).collect();
        let mut processes = Vec::new();
        for rt in runtimes {
            rt.epoch.fetch_add(1, Ordering::SeqCst);
            let old = {
                let mut st = rt.state.lock().unwrap_or_else(|p| p.into_inner());
                st.generation = 0;
                st.history_key = None;
                st.process.take()
            };
            if let Some(p) = old {
                p.kill_now();
                processes.push(p);
            }
        }
        for p in processes {
            p.wait_exit(KILL_WAIT).await;
        }
    }

    pub(super) fn ensure_executable(&self) -> Result<(PathBuf, Vec<OsString>), Coded> {
        #[cfg(test)]
        let test_program = self.test_program.lock().unwrap_or_else(|p| p.into_inner()).clone();
        #[cfg(not(test))]
        let test_program: Option<(String, Vec<OsString>)> = None;
        if let Some((program, prefix)) = test_program {
            return Ok((PathBuf::from(&program), prefix));
        }
        let exec = self.executable.read().unwrap_or_else(|p| p.into_inner()).clone().ok_or_else(|| unavailable())?;
        match exec {
            PiExec::Pinned(path) => {
                if !path.is_file() {
                    return Err(unavailable());
                }
                Ok((path, Vec::new()))
            }
            PiExec::Local(local) => {
                if !local.program.is_file() || !local.path.is_file() {
                    return Err(unavailable());
                }
                Ok((local.program, local.prefix))
            }
        }
    }

    fn has_test_program(&self) -> bool {
        #[cfg(test)]
        {
            self.test_program.lock().unwrap_or_else(|p| p.into_inner()).is_some()
        }
        #[cfg(not(test))]
        {
            false
        }
    }

    fn expected_exe_pin(&self) -> Option<(u64, String)> {
        #[cfg(test)]
        if let Some(pin) = self.test_exe_pin.lock().unwrap_or_else(|p| p.into_inner()).clone() {
            return Some(pin);
        }
        pinned_exe_pin().map(|(size, sha)| (size, sha.to_string()))
    }

    fn clear_executable_if(&self, failed: &Path) {
        let mut current = self.executable.write().unwrap_or_else(|p| p.into_inner());
        let matches = current.as_ref().is_some_and(|exec| match exec {
            PiExec::Pinned(path) => path == failed,
            PiExec::Local(local) => local.path == failed,
        });
        if matches {
            *current = None;
        }
    }

    fn live_process(&self, id: ConversationId) -> bool {
        let rt = self.runtimes.lock().unwrap_or_else(|p| p.into_inner()).get(&id).cloned();
        rt.is_some_and(|rt| {
            let st = rt.state.lock().unwrap_or_else(|p| p.into_inner());
            st.generation != 0 && st.process.as_ref().is_some_and(|p| p.alive())
        })
    }

    /// Verifies the pinned executable again on a blocking thread immediately before a new process may start. A
    /// mismatch is the fixed Pi-unavailable error and clears the host path. Test stand-in programs skip this check.
    pub(super) async fn verify_launch_executable(&self) -> Result<Option<VerifiedExe>, Coded> {
        if self.has_test_program() {
            return Ok(None);
        }
        let exec = self.executable.read().unwrap_or_else(|p| p.into_inner()).clone().ok_or_else(unavailable)?;
        match exec {
            PiExec::Local(local) => {
                let prefix_ok = local.prefix.first().is_none_or(|arg| {
                    let p = Path::new(arg);
                    !p.is_absolute() || p.is_file()
                });
                if !local.compatible || !local.program.is_file() || !local.path.is_file() || !prefix_ok {
                    self.clear_executable_if(&local.path);
                    return Err(unavailable());
                }
                Ok(None)
            }
            PiExec::Pinned(path) => {
                if !path.is_file() {
                    self.clear_executable_if(&path);
                    return Err(unavailable());
                }
                let Some((size, sha256)) = self.expected_exe_pin() else { return Err(unavailable()) };
                let candidate = path.clone();
                let checked = tokio::task::spawn_blocking(move || verify_pinned_exe(&candidate, size, &sha256)).await.unwrap_or(Err(()));
                match checked {
                    Ok(verified) => Ok(Some(verified)),
                    Err(()) => {
                        self.clear_executable_if(&path);
                        Err(unavailable())
                    }
                }
            }
        }
    }

    /// Before saving a turn, reject a missing/mismatched executable at once when no live Pi process can be reused.
    pub(super) async fn check_executable_before_turn(&self, conversation: ConversationId) -> Result<(), Coded> {
        self.ensure_executable()?;
        if self.live_process(conversation) {
            return Ok(());
        }
        self.verify_launch_executable().await.map(|_| ())
    }

    /// The process for the next turn, reused only when alive and its stored history key equals the store's current
    /// branch before the new prompt; otherwise a fresh isolated process and rebuilt session.
    pub(super) async fn prepare(
        &self,
        app: &Arc<App>,
        store: &Arc<ChatStore>,
        conversation: ConversationId,
        target: &Target,
        inst: &super::super::state::Instance,
        own: &Own,
        path: &RequestPath,
        prompt: &Message,
        tools: &[String],
    ) -> Result<Prepared, Coded> {
        let (program, prefix) = self.ensure_executable()?;
        let workspace = self.resolve_workspace(own, conversation)?;
        let shell = shell::resolve_shell();
        let history = session::history_without_prompt(path, Some(prompt));
        let history_key = session::history_key(&history, target, &workspace);
        let effective = serde_json::to_string(&json!({
            "own": own,
            "params": own.params(app),
            "system_prompt": own.system(None),
            "tools": tools,
            "shell": shell.gate_json(),
        }))
        .unwrap_or_default();
        let config_key = format!("{program:?}|{prefix:?}|{}|{target:?}|{}|{effective}", inst.instance_id, workspace.to_string_lossy());
        let rt = self.runtime(conversation);

        {
            let st = rt.state.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(process) = st.process.clone() {
                if st.generation != 0
                    && process.alive()
                    && st.config_key == config_key
                    && st.history_key.as_deref() == Some(history_key.as_str())
                {
                    return Ok(Prepared { runtime: rt.clone(), process, generation: st.generation, workspace, shell });
                }
            }
        }

        let old = rt.invalidate();
        if let Some(old) = old {
            old.terminate().await;
        }
        let epoch = rt.epoch.load(Ordering::SeqCst);
        let generation = self.next_generation();
        let process = self
            .spawn_process(app, store, conversation, target, inst, own, &workspace, &history, &program, &prefix, tools, &shell)
            .await?;
        if rt.epoch.load(Ordering::SeqCst) != epoch {
            // Deleted/shut down while the process was starting: it must not survive.
            let _ = (process.kill_now(), process.terminate().await);
            return Err(unavailable());
        }
        {
            let mut st = rt.state.lock().unwrap_or_else(|p| p.into_inner());
            st.process = Some(process.clone());
            st.generation = generation;
            st.config_key = config_key;
            st.history_key = None;
            st.context_files.clear();
        }
        Ok(Prepared { runtime: rt, process, generation, workspace, shell })
    }

    pub(super) fn resolve_workspace(&self, own: &Own, conversation: ConversationId) -> Result<PathBuf, Coded> {
        if let Some(ws) = own.workspace() {
            let path = PathBuf::from(ws);
            if changes::is_remote_or_device(ws) || !path.is_absolute() || !path.is_dir() {
                return Err(Coded::new(Code::PiWorkspaceUnsupported).with("path", ws));
            }
            return Ok(path);
        }
        let dir = self.data_dir.join("agent-workspaces").join(conversation.0.to_string());
        std::fs::create_dir_all(&dir).map_err(|_| Coded::new(Code::PiFailed))?;
        Ok(dir)
    }

    #[allow(clippy::too_many_arguments)]
    async fn spawn_process(
        &self,
        app: &Arc<App>,
        store: &Arc<ChatStore>,
        conversation: ConversationId,
        target: &Target,
        inst: &super::super::state::Instance,
        own: &Own,
        workspace: &Path,
        history: &session::History<'_>,
        program: &Path,
        prefix: &[OsString],
        tools: &[String],
        shell: &shell::ShellSpec,
    ) -> Result<Arc<PiProcess>, Coded> {
        let parent = self.data_dir.join("pi");
        std::fs::create_dir_all(&parent).map_err(|_| Coded::new(Code::PiFailed))?;
        let agent = tempfile::Builder::new().prefix("run-").tempdir_in(&parent).map_err(|_| Coded::new(Code::PiFailed))?;
        let agent_dir = agent.path().to_path_buf();
        let home = agent_dir.join("home");
        let tmp = agent_dir.join("tmp");
        let sessions = agent_dir.join("sessions");
        for dir in [&home, &tmp, &sessions] {
            std::fs::create_dir_all(dir).map_err(|_| Coded::new(Code::PiFailed))?;
        }
        let session_path = sessions.join("rebuild.jsonl");
        // The store is the only source: rebuild before the process starts.
        let session_store = store.clone();
        let path_clone = history.messages.to_vec();
        let summary_clone = history.summary.cloned();
        let covered_clone = history.covered.to_vec();
        let target_clone = target.clone();
        let workspace_clone = workspace.to_path_buf();
        let session_path_clone = session_path.clone();
        let rebuilt = tokio::task::spawn_blocking(move || {
            let owned = session::History { summary: summary_clone.as_ref(), covered: &covered_clone, messages: &path_clone };
            session::write_session(&session_store, conversation, &owned, &target_clone, &workspace_clone, &session_path_clone)
        })
        .await
        .unwrap_or(Err(plinth_chatstore::Error::Database(0)));
        let rebuilt = rebuilt.map_err(|_| Coded::new(Code::PiSessionFailed))?;

        let cap = plinth_runtime::local_token::LocalToken::generate().map_err(|_| Coded::new(Code::PiFailed))?.expose().to_string();
        let listener = bridge::start(app.clone(), target.clone(), own.clone(), cap.clone(), tools.to_vec()).await.map_err(|_| Coded::new(Code::PiFailed))?;
        let host_header = format!("127.0.0.1:{}", listener.bridge.port);
        let context = if inst.ctx > 0 { inst.ctx } else { 8192 };
        let params = own.params(app);
        let max_tokens = params.max_tokens.map(|n| n.get()).unwrap_or(1024).min(context.saturating_sub(4096).max(1));
        let models = json!({
            "providers": {
                "plinth-host": {
                    "baseUrl": format!("http://{host_header}/v1"),
                    "api": "openai-completions",
                    "apiKey": cap,
                    "models": [{
                        "id": target.model,
                        "name": target.model,
                        "reasoning": false,
                        "input": ["text", "image"],
                        "contextWindow": context,
                        "maxTokens": max_tokens,
                        "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0 }
                    }]
                }
            }
        });
        let settings = json!({
            "quietStartup": true,
            "defaultProjectTrust": "never",
            "compaction": { "enabled": false },
            "retry": { "enabled": false },
            "cacheWarming": "off",
        });
        if std::fs::write(agent_dir.join("models.json"), models.to_string()).is_err() || std::fs::write(agent_dir.join("settings.json"), settings.to_string()).is_err() {
            listener.bridge.stop();
            return Err(Coded::new(Code::PiFailed));
        }
        let extension_path = agent_dir.join("plinth-pi-extension.js");
        let gate_config = json!({
            "enabled": tools,
            "workspace": workspace.to_string_lossy(),
            "shell": shell.gate_json(),
        });
        if std::fs::write(&extension_path, PI_EXTENSION_JS).is_err()
            || std::fs::write(agent_dir.join("plinth-pi-gate.json"), gate_config.to_string()).is_err()
        {
            listener.bridge.stop();
            return Err(Coded::new(Code::PiFailed));
        }

        let args = pi_args(&agent_dir, target, &session_path, &extension_path, tools);
        let env = isolated_env(&agent_dir, &home, &tmp);
        plinth_runtime::dialogs::no_system_error_dialogs();
        let job = match JobObject::new() {
            Ok(job) => Arc::new(job),
            Err(_) => {
                listener.bridge.stop();
                return Err(Coded::new(Code::PiFailed));
            }
        };
        let mut cmd = Command::new(program);
        cmd.args(prefix);
        cmd.args(&args);
        cmd.current_dir(workspace);
        cmd.env_clear();
        cmd.envs(env);
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        {
            // Started suspended so the process joins its Job Object before it runs a single instruction.
            cmd.creation_flags(0x0800_0000 | 0x0000_0004);
        }
        #[cfg(unix)]
        {
            cmd.process_group(0);
        }
        // Verify the pinned executable again right before spawning the new Pi process; on Windows the handle stays
        // open with FILE_SHARE_READ only until the child is spawned. A test stand-in program skips this check.
        let _verified = match self.verify_launch_executable().await {
            Ok(verified) => verified,
            Err(e) => {
                listener.bridge.stop();
                return Err(e);
            }
        };
        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(_) => {
                listener.bridge.stop();
                return Err(unavailable());
            }
        };
        let pid = child.id().unwrap_or_default();
        #[cfg(windows)]
        {
            let attached = {
                let Some(raw) = child.raw_handle() else {
                    listener.bridge.stop();
                    let _ = job.terminate();
                    let _ = child.start_kill();
                    return Err(Coded::new(Code::PiFailed));
                };
                let raw = raw as *mut std::ffi::c_void;
                job.assign(raw).and_then(|()| plinth_engines::job::resume_process(raw))
            };
            if attached.is_err() {
                listener.bridge.stop();
                let _ = job.terminate();
                let _ = child.start_kill();
                let _ = tokio::time::timeout(Duration::from_secs(1), child.wait()).await;
                return Err(Coded::new(Code::PiFailed));
            }
        }
        #[cfg(not(windows))]
        {
            job.set_leader(pid);
        }
        let (Some(stdin), Some(stdout), Some(stderr)) = (child.stdin.take(), child.stdout.take(), child.stderr.take()) else {
            listener.bridge.stop();
            let _ = job.terminate();
            let _ = child.start_kill();
            let _ = child.wait().await;
            return Err(Coded::new(Code::PiFailed));
        };
        let (event_tx, event_rx) = mpsc::unbounded_channel::<Value>();
        tokio::spawn(read_stdout(stdout, event_tx));
        tokio::spawn(read_stderr(stderr));
        let (exit_tx, exit_rx) = watch::channel(false);
        let bridge_cancel = listener.bridge.cancel.clone();
        let guard = agent;
        tokio::spawn(async move {
            let mut child = child;
            let _ = child.wait().await;
            exit_tx.send_replace(true);
            bridge_cancel.send_replace(true);
            drop(guard);
        });
        let _ = rebuilt.entries;
        Ok(Arc::new(PiProcess {
            pid,
            job,
            stdin: tokio::sync::Mutex::new(Some(stdin)),
            events: tokio::sync::Mutex::new(event_rx),
            exited: exit_rx,
            bridge: Mutex::new(Some(listener.bridge)),
        }))
    }
}

impl PiRuntime {
    pub(super) fn generation(&self) -> u64 {
        self.state.lock().unwrap_or_else(|p| p.into_inner()).generation
    }

    pub(super) fn is_current(&self, generation: u64) -> bool {
        generation != 0 && self.generation() == generation
    }

    /// Marks the process as not reusable, without waiting for cleanup.
    pub(super) fn fence(&self, generation: u64) -> bool {
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if st.generation == generation {
            st.generation = 0;
            true
        } else {
            false
        }
    }

    /// Records the context files the extension reported loading for this process generation, as paths only.
    /// Returns whether the list changed.
    pub(super) fn set_context_files(&self, generation: u64, files: Vec<String>) -> bool {
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if st.generation == generation && st.process.as_ref().is_some_and(|p| p.alive()) && st.context_files != files {
            st.context_files = files;
            true
        } else {
            false
        }
    }

    /// Clears the reuse key of the live process (for example when a steering line changes the
    /// session history outside the store path the key was computed from).
    pub(super) fn forget_reusable(&self, generation: u64) {
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if st.generation == generation {
            st.history_key = None;
        }
    }

    /// Records that a finished, healthy turn is now reflected in the live Pi session.
    pub(super) fn mark_reusable(&self, generation: u64, history_key: String) {
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if st.generation == generation && st.process.as_ref().is_some_and(|p| p.alive()) {
            st.history_key = Some(history_key);
        }
    }

    /// Makes sure this runtime cannot be reused and returns the process to terminate.
    pub(super) fn invalidate(&self) -> Option<Arc<PiProcess>> {
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        st.generation = 0;
        st.history_key = None;
        st.process.take()
    }

    pub(super) fn invalidate_generation(&self, generation: u64) -> Option<Arc<PiProcess>> {
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if st.generation != generation {
            return None;
        }
        st.generation = 0;
        st.history_key = None;
        st.process.take()
    }
}

impl PiProcess {
    pub(super) fn alive(&self) -> bool {
        !*self.exited.borrow()
    }

    /// The host's only stdin writer. `bash` is a host RPC command, never a model tool action: this host refuses to
    /// send it even if a future caller asks. The write is asynchronous and bounded, so a child that stops reading does
    /// not block the runtime or cleanup.
    pub(super) async fn send(&self, record: Value) -> std::io::Result<()> {
        if record.get("type").and_then(Value::as_str) == Some("bash") {
            return Err(std::io::Error::new(ErrorKind::InvalidInput, "the Pi host never sends bash"));
        }
        let mut line = serde_json::to_vec(&record).map_err(std::io::Error::other)?;
        line.push(b'\n');
        let mut guard = tokio::time::timeout(SEND_LIMIT, self.stdin.lock())
            .await
            .map_err(|_| std::io::Error::new(ErrorKind::TimedOut, "the Pi stdin stayed busy"))?;
        let Some(pipe) = guard.as_mut() else { return Err(std::io::Error::new(ErrorKind::BrokenPipe, "stdin closed")) };
        tokio::time::timeout(SEND_LIMIT, async {
            pipe.write_all(&line).await?;
            pipe.flush().await
        })
        .await
        .map_err(|_| std::io::Error::new(ErrorKind::TimedOut, "the Pi stdin write timed out"))??;
        Ok(())
    }

    /// Closes stdin only if nobody is writing right now. Cleanup never waits for a blocked writer; the process tree
    /// is killed first, which makes any pending pipe write fail and release its handle.
    fn try_close_stdin(&self) {
        if let Ok(mut guard) = self.stdin.try_lock() {
            if let Some(pipe) = guard.take() {
                drop(pipe);
            }
        }
    }

    pub(super) fn cancel_bridge(&self) {
        if let Some(b) = self.bridge.lock().unwrap_or_else(|p| p.into_inner()).take() {
            b.stop();
        }
    }

    pub(super) fn kill_now(&self) {
        // Kill the tree before touching stdin: a writer blocked on a full pipe holds the stdin lock otherwise.
        let _ = self.job.terminate();
        self.cancel_bridge();
        self.try_close_stdin();
    }

    pub(super) async fn wait_exit(&self, limit: Duration) -> bool {
        let mut rx = self.exited.clone();
        if *rx.borrow() {
            return true;
        }
        tokio::time::timeout(limit, async move {
            let _ = rx.wait_for(|v| *v).await;
        })
        .await
        .is_ok()
    }

    /// Ends the whole process tree (Job Object on Windows, process group on Linux), closes the bridge and waits a
    /// bounded time for the wait task. Killing the tree comes before any stdin cleanup, so a blocked writer cannot
    /// hold stop/exit indefinitely. Repeated calls are harmless.
    pub(super) async fn terminate(&self) {
        let _ = self.job.terminate();
        self.cancel_bridge();
        self.try_close_stdin();
        let _ = self.wait_exit(KILL_WAIT).await;
    }
}

impl Drop for PiProcess {
    fn drop(&mut self) {
        // Kill first: closing or locking stdin must never wait on a blocked writer. On Windows closing the Job Object
        // handle also kills the job; on Unix terminate sends SIGKILL to the process group.
        let _ = self.job.terminate();
        self.cancel_bridge();
        self.try_close_stdin();
    }
}

/// The pinned executable size and SHA-256 for this host platform, matching `plinth_engines::pi_component`.
fn pinned_exe_pin() -> Option<(u64, &'static str)> {
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        Some((plinth_engines::pi_component::WINDOWS_X64_EXE_SIZE, plinth_engines::pi_component::WINDOWS_X64_EXE_SHA256))
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        Some((plinth_engines::pi_component::LINUX_X64_EXE_SIZE, plinth_engines::pi_component::LINUX_X64_EXE_SHA256))
    }
    #[cfg(not(any(all(windows, target_arch = "x86_64"), all(target_os = "linux", target_arch = "x86_64"))))]
    {
        None
    }
}

/// Hashes an executable the host is about to launch against the pinned size and SHA-256. On Windows the file is opened
/// with FILE_SHARE_READ only and the handle is returned to stay open until the child process has been spawned; on Unix
/// the bytes are checked directly (a tiny verify-to-exec window remains). Other files in the component folder are
/// trusted like the library folder itself.
fn verify_pinned_exe(path: &Path, size: u64, expected: &str) -> Result<VerifiedExe, ()> {
    #[cfg(windows)]
    let mut file = {
        use std::os::windows::fs::OpenOptionsExt;
        // 1 = FILE_SHARE_READ only: other handles cannot write or delete the executable while this guard lives.
        std::fs::OpenOptions::new().read(true).share_mode(1).open(path).map_err(|_| ())?
    };
    #[cfg(not(windows))]
    let mut file = std::fs::File::open(path).map_err(|_| ())?;
    let meta = file.metadata().map_err(|_| ())?;
    if !meta.is_file() || meta.len() != size {
        return Err(());
    }
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 4 * 1024 * 1024];
    let mut total = 0u64;
    loop {
        let n = file.read(&mut buf).map_err(|_| ())?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > size {
            return Err(());
        }
        hasher.update(&buf[..n]);
    }
    if total != size {
        return Err(());
    }
    let digest = hasher.finalize();
    let actual: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    if !actual.eq_ignore_ascii_case(expected) {
        return Err(());
    }
    #[cfg(windows)]
    {
        Ok(VerifiedExe { _handle: file })
    }
    #[cfg(not(windows))]
    {
        drop(file);
        Ok(VerifiedExe)
    }
}

/// Removes isolated agent directories left by a crashed Plinth. They hold session records, including those of
/// temporary conversations, so startup sweeps every `run-*` entry before any conversation store is opened. Only
/// entries under `data_dir/pi` with the prefix are touched; symlinks and plain files are removed without following.
fn sweep_runs(data_dir: &Path) {
    let parent = data_dir.join("pi");
    let Ok(entries) = std::fs::read_dir(&parent) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.to_string_lossy().starts_with("run-") {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
        if meta.is_dir() && !meta.file_type().is_symlink() {
            let _ = std::fs::remove_dir_all(&path);
        } else {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// The fixed arguments of an RPC child. Nothing from the page can add or replace one of these; the executable path and
/// target are given by the host's configuration, the enrichment extension is written by the host into the isolated agent
/// directory, and the session file is in that directory too.
pub(super) fn pi_args(agent_dir: &Path, target: &Target, session: &Path, extension: &Path, tools: &[String]) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec![
        "--mode", "rpc", "--session",
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    args.push(session.as_os_str().to_os_string());
    args.extend(["--offline", "--agent-dir"].into_iter().map(OsString::from));
    args.push(agent_dir.as_os_str().to_os_string());
    args.extend(["--provider", "plinth-host", "--model"].into_iter().map(OsString::from));
    args.push(OsString::from(&target.model));
    args.extend([
        "--thinking", "off", "--no-builtin-tools", "--tools",
    ]
    .into_iter()
    .map(OsString::from));
    args.push(OsString::from(tools.join(",")));
    args.extend([
        "--no-extensions", "-e",
    ]
    .into_iter()
    .map(OsString::from));
    args.push(extension.as_os_str().to_os_string());
    args.extend([
        "--no-skills", "--no-prompt-templates", "--no-themes", "--no-approve", "--no-mcp",
    ]
    .into_iter()
    .map(OsString::from));
    args
}

/// Only the minimal environment Pi needs, plus isolated HOME/TEMP/agent paths. No parent `*_API_KEY` or `*TOKEN`
/// variable can pass through, even if someone puts one in an allowlisted name shape.
pub(super) fn isolated_env(agent_dir: &Path, home: &Path, tmp: &Path) -> Vec<(OsString, OsString)> {
    let mut env: Vec<(OsString, OsString)> = Vec::new();
    for (key, value) in std::env::vars_os() {
        let name = key.to_string_lossy();
        if forbidden_env(&name) || !allowed_parent_env(&name) {
            continue;
        }
        env.push((key, value));
    }
    let mut set = |k: &str, v: OsString| {
        env.retain(|(key, _)| !key.to_string_lossy().eq_ignore_ascii_case(k));
        env.push((OsString::from(k), v));
    };
    set("HOME", home.as_os_str().to_os_string());
    set("USERPROFILE", home.as_os_str().to_os_string());
    set("TEMP", tmp.as_os_str().to_os_string());
    set("TMP", tmp.as_os_str().to_os_string());
    set("TMPDIR", tmp.as_os_str().to_os_string());
    set("PI_OFFLINE", OsString::from("1"));
    set("PI_CODING_AGENT_DIR", agent_dir.as_os_str().to_os_string());
    set("PI_CODING_AGENT_SESSION_DIR", agent_dir.join("sessions").into_os_string());
    env
}

fn forbidden_env(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    upper.ends_with("_API_KEY") || upper == "API_KEY" || upper.ends_with("_TOKEN") || upper == "TOKEN" || upper == "AUTH_TOKEN"
}

fn allowed_parent_env(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    #[cfg(windows)]
    {
        matches!(upper.as_str(), "PATH" | "PATHEXT" | "SYSTEMROOT" | "WINDIR" | "TEMP" | "TMP" | "COMSPEC" | "NUMBER_OF_PROCESSORS" | "PROCESSOR_ARCHITECTURE" | "SYSTEMDRIVE")
    }
    #[cfg(not(windows))]
    {
        matches!(upper.as_str(), "PATH" | "LANG" | "LC_ALL" | "LC_CTYPE")
    }
}

async fn read_stdout(mut stdout: ChildStdout, tx: mpsc::UnboundedSender<Value>) {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match stdout.read(&mut chunk).await {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                while let Some(pos) = buf.iter().position(|b| *b == b'\n') {
                    let mut line: Vec<u8> = buf.drain(..=pos).collect();
                    line.pop();
                    if line.last() == Some(&b'\r') {
                        line.pop();
                    }
                    if line.iter().all(|b| b.is_ascii_whitespace()) {
                        continue;
                    }
                    let value = serde_json::from_slice::<Value>(&line).unwrap_or_else(|_| json!({ "type": "__parse_error" }));
                    if tx.send(value).is_err() {
                        return;
                    }
                }
                if buf.len() > LONGEST_LINE {
                    let _ = tx.send(json!({ "type": "__parse_error" }));
                    return;
                }
            }
            Err(_) => break,
        }
    }
    if !buf.is_empty() && !buf.iter().all(|b| b.is_ascii_whitespace()) {
        let value = serde_json::from_slice::<Value>(&buf).unwrap_or_else(|_| json!({ "type": "__parse_error" }));
        let _ = tx.send(value);
    }
}

async fn read_stderr(mut stderr: ChildStderr) {
    // Drain stderr so a noisy child cannot block on a full pipe. Diagnostics are not echoed: they may quote the
    // conversation, and the host reports fixed coded errors instead.
    let mut sink = [0u8; 4096];
    while matches!(stderr.read(&mut sink).await, Ok(n) if n > 0) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_environment_keeps_only_what_pi_needs_and_never_an_api_key_or_token() {
        let dir = std::path::Path::new("/tmp/synthetic-agent");
        let env = isolated_env(dir, &dir.join("home"), &dir.join("tmp"));
        let keys: Vec<String> = env.iter().map(|(k, _)| k.to_string_lossy().to_string()).collect();
        assert!(keys.iter().all(|k| !k.to_ascii_uppercase().ends_with("_API_KEY") && !k.to_ascii_uppercase().ends_with("_TOKEN")), "{keys:?}");
        assert!(keys.iter().any(|k| k == "PI_OFFLINE"));
        assert!(keys.iter().any(|k| k == "PI_CODING_AGENT_DIR"));
        let home = env.iter().find(|(k, _)| k == "HOME").unwrap().1.to_string_lossy().to_string();
        assert!(home.contains("synthetic-agent"));
    }

    #[test]
    fn fixed_arguments_disable_tools_extensions_skills_templates_themes_and_approval() {
        let target = Target { kind: plinth_chatstore::TargetKind::Local, service_id: None, model: "local/m".into(), instance_alias: Some("m".into()), host: None };
        let ask_tools: Vec<String> = ["read", "ls", "write", "edit"].into_iter().map(str::to_string).collect();
        let args = pi_args(
            std::path::Path::new("/isolated/agent"),
            &target,
            std::path::Path::new("/isolated/agent/sessions/rebuild.jsonl"),
            std::path::Path::new("/isolated/agent/plinth-pi-extension.js"),
            &ask_tools,
        );
        let args: Vec<String> = args.iter().map(|a| a.to_string_lossy().to_string()).collect();
        for want in ["--mode", "rpc", "--offline", "--provider", "plinth-host", "--model", "local/m", "--thinking", "off", "--no-builtin-tools", "--tools", "read,ls,write,edit", "--no-extensions", "-e", "/isolated/agent/plinth-pi-extension.js", "--no-skills", "--no-prompt-templates", "--no-themes", "--no-approve", "--no-mcp"] {
            assert!(args.iter().any(|a| a == want), "missing {want} in {args:?}");
        }
        assert!(!args.iter().any(|a| a == "--no-context-files"), "project notes stay loadable, though untrusted");
        assert!(!args.iter().any(|a| a == "--approve"));
        let read_only: Vec<String> = ["read", "ls"].into_iter().map(str::to_string).collect();
        let ro = pi_args(
            std::path::Path::new("/isolated/agent"),
            &target,
            std::path::Path::new("/isolated/agent/sessions/rebuild.jsonl"),
            std::path::Path::new("/isolated/agent/plinth-pi-extension.js"),
            &read_only,
        );
        let ro: Vec<String> = ro.iter().map(|a| a.to_string_lossy().to_string()).collect();
        assert_eq!(ro[ro.iter().position(|a| a == "--tools").unwrap() + 1], "read,ls", "read-only keeps only read and ls");
        let off = pi_args(
            std::path::Path::new("/isolated/agent"),
            &target,
            std::path::Path::new("/isolated/agent/sessions/rebuild.jsonl"),
            std::path::Path::new("/isolated/agent/plinth-pi-extension.js"),
            &[],
        );
        let off: Vec<String> = off.iter().map(|a| a.to_string_lossy().to_string()).collect();
        let at = off.iter().position(|a| a == "--tools").unwrap();
        assert_eq!(off[at + 1], "", "tools off launches with an empty allowlist");
        assert!(off.iter().any(|a| a == "-e"), "the confirmation gate stays loaded even with tools off");
    }
}
