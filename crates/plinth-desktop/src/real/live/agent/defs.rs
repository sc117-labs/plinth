//! The agents Live can hand work to, how each one is found on this PC and how it is launched.
//!
//! Claude Code and Codex are driven through a pinned ACP adapter (`plinth_engines::acp_component`)
//! that reuses the CLI the user already installed. Kiro, Gemini CLI and OpenCode speak ACP natively
//! and run the user's own install. Plinth never reads an agent's credentials: login stays in the
//! agent's own CLI.

use plinth_engines::{acp_component, Library};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

/// What the user lets the agents do: ask before every step (default), or full access (no cards; the agent is put into its full
/// mode and that is read back).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Access {
    #[default]
    Ask,
    Full,
}

impl Access {
    pub fn parse(s: &str) -> Option<Access> {
        match s {
            "ask" => Some(Access::Ask),
            "full" => Some(Access::Full),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Access::Ask => "ask",
            Access::Full => "full",
        }
    }
}

/// How the agent is told to ask before it acts (or, for the full plans, not to).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AskPlan {
    /// `session/set_mode` to this mode id.
    Mode(&'static str),
    /// `session/set_config_option` to this value.
    Option { id: &'static str, value: &'static str },
    /// Plinth's own Pi agent: the conversation is created with `pi_permission: ask` and that is read back before every turn.
    Pi,
    /// Pi with `pi_permission: full`.
    PiFull,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// A pinned adapter component launched directly (`claude-agent-acp`).
    AdapterExe(&'static str),
    /// A pinned adapter component run by Node.js (`codex-acp`).
    AdapterNode(&'static str),
    /// The agent's own CLI speaks ACP.
    Native,
    /// Plinth's own Pi agent (the Chat page's Pi mode); no ACP process.
    Pi,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cli {
    Claude,
    Codex,
    Plain(&'static str),
    /// Built into Plinth.
    Builtin,
}

#[derive(Debug, PartialEq)]
pub struct AgentDef {
    pub id: &'static str,
    pub name: &'static str,
    pub cli: Cli,
    pub source: Source,
    /// Extra arguments of a native agent.
    pub args: &'static [&'static str],
    /// `None`: no way to force and verify ask-first mode was found, so the agent is never offered.
    pub ask: Option<AskPlan>,
    /// The agent's full-access mode, tried when the user chose full access; `None`: the agent has none.
    pub full: Option<AskPlan>,
    pub min_version: Option<&'static str>,
}

pub const AGENTS: &[AgentDef] = &[
    AgentDef { id: "claude", name: "Claude Code", cli: Cli::Claude, source: Source::AdapterExe(acp_component::CLAUDE_ID), args: &[], ask: Some(AskPlan::Mode("default")), full: Some(AskPlan::Mode("bypassPermissions")), min_version: None },
    AgentDef { id: "codex", name: "Codex", cli: Cli::Codex, source: Source::AdapterNode(acp_component::CODEX_ID), args: &[], ask: Some(AskPlan::Mode("read-only")), full: Some(AskPlan::Mode("agent-full-access")), min_version: Some("0.166.0") },
    AgentDef { id: "kiro", name: "Kiro", cli: Cli::Plain("kiro-cli"), source: Source::Native, args: &["acp"], ask: Some(AskPlan::Option { id: "autopilot", value: "off" }), full: Some(AskPlan::Option { id: "autopilot", value: "on" }), min_version: None },
    AgentDef { id: "pi", name: "Pi", cli: Cli::Builtin, source: Source::Pi, args: &[], ask: Some(AskPlan::Pi), full: Some(AskPlan::PiFull), min_version: None },
    AgentDef { id: "gemini", name: "Gemini CLI", cli: Cli::Plain("gemini"), source: Source::Native, args: &["--acp"], ask: None, full: None, min_version: None },
    AgentDef { id: "opencode", name: "OpenCode", cli: Cli::Plain("opencode"), source: Source::Native, args: &["acp"], ask: None, full: None, min_version: None },
];

pub fn def(id: &str) -> Option<&'static AgentDef> {
    AGENTS.iter().find(|d| d.id == id)
}

/// Maps what the voice model wrote ("claude code", "Codex", "kiro") to an agent id.
pub fn match_agent(raw: &str) -> Option<&'static AgentDef> {
    let k: String = raw.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
    AGENTS.iter().find(|d| {
        let name: String = d.name.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
        k == d.id
            || k == name
            || (d.id == "claude" && k.starts_with("claude"))
            || (d.id == "gemini" && k.starts_with("gemini"))
            || (d.id == "pi" && matches!(k.as_str(), "派" | "派智能体" | "piagent"))
    })
}

#[derive(Debug, Clone)]
pub struct AgentInfo {
    pub id: &'static str,
    pub name: &'static str,
    pub found: bool,
    pub connected: bool,
    pub version: Option<String>,
    pub note: Option<String>,
    pub note_code: Option<&'static str>,
    /// Connected, found and its ask-first mode can be enforced: the voice model may use it.
    pub ready: bool,
    /// What connecting downloads (the pinned adapter archive); `None` when nothing is downloaded.
    pub download_bytes: Option<u64>,
}

// ---- finding programs ------------------------------------------------------------------------------

fn path_exts() -> Vec<String> {
    if cfg!(windows) {
        vec![".exe".into(), ".cmd".into(), ".bat".into()]
    } else {
        vec![String::new()]
    }
}

/// First match of `name` on PATH (`.exe`, then `.cmd`/`.bat` on Windows).
pub fn which(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&paths) {
        for ext in path_exts() {
            let cand = dir.join(format!("{name}{ext}"));
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

fn is_script_shim(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"))
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from)
}

fn exe_name(base: &str) -> String {
    if cfg!(windows) { format!("{base}.exe") } else { base.to_string() }
}

/// The user's own Claude Code program: a native `claude(.exe)` on PATH, the npm package's native
/// binary behind a `claude.cmd` shim, or the native installer's folders.
pub fn resolve_claude() -> Option<PathBuf> {
    if let Some(p) = which("claude") {
        if !is_script_shim(&p) {
            return Some(p);
        }
        if let Some(dir) = p.parent() {
            let native = dir.join("node_modules").join("@anthropic-ai").join("claude-code").join("bin").join(exe_name("claude"));
            if native.is_file() {
                return Some(native);
            }
        }
    }
    let home = home_dir()?;
    [home.join(".local").join("bin").join(exe_name("claude")), home.join(".claude").join("local").join(exe_name("claude"))].into_iter().find(|p| p.is_file())
}

/// The user's own Codex program. The npm package ships the native binary in a per-platform
/// sub-package; it must stay where it is (Codex finds its tools relative to itself).
pub fn resolve_codex() -> Option<PathBuf> {
    let from_shim = |dir: &Path| -> Option<PathBuf> {
        let scope = dir.join("node_modules").join("@openai").join("codex").join("node_modules").join("@openai");
        for entry in std::fs::read_dir(scope).ok()?.flatten() {
            if !entry.file_name().to_string_lossy().starts_with("codex-") {
                continue;
            }
            let vendor = entry.path().join("vendor");
            for triple in std::fs::read_dir(&vendor).ok()?.flatten() {
                for rel in [Path::new("bin").join(exe_name("codex")), Path::new("codex").join(exe_name("codex")), PathBuf::from(exe_name("codex"))] {
                    let cand = triple.path().join(rel);
                    if cand.is_file() {
                        return Some(cand);
                    }
                }
            }
        }
        None
    };
    if let Some(p) = which("codex") {
        if !is_script_shim(&p) {
            return Some(p);
        }
        if let Some(found) = p.parent().and_then(from_shim) {
            return Some(found);
        }
    }
    None
}

pub fn resolve_cli(d: &AgentDef) -> Option<PathBuf> {
    match d.cli {
        Cli::Claude => resolve_claude(),
        Cli::Codex => resolve_codex(),
        Cli::Plain(name) => which(name),
        Cli::Builtin => None,
    }
}

pub fn resolve_node() -> Option<PathBuf> {
    which("node")
}

// ---- versions ------------------------------------------------------------------------------------

type VersionCache = Mutex<HashMap<(PathBuf, u64, u64), Option<String>>>;
static VERSIONS: OnceLock<VersionCache> = OnceLock::new();

/// First `1.2.3`-looking token of a `--version` line.
pub fn parse_version(line: &str) -> Option<String> {
    line.split(|c: char| c.is_whitespace() || c == '(' || c == ')' || c == ',')
        .map(|t| t.trim_start_matches('v'))
        .find(|t| t.split('.').count() >= 2 && t.split('.').all(|p| !p.is_empty() && p.chars().take_while(|c| c.is_ascii_digit()).count() > 0) && t.chars().next().is_some_and(|c| c.is_ascii_digit()))
        .map(str::to_string)
}

/// `--version` of a program, cached by path, size and modification time. Blocking: at most 5 seconds.
pub fn version_of(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
    let key = (path.to_path_buf(), meta.len(), mtime);
    let cache = VERSIONS.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(v) = cache.lock().unwrap_or_else(|p| p.into_inner()).get(&key) {
        return v.clone();
    }
    let mut cmd = Command::new(path);
    cmd.arg("--version").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let value = (|| {
        let mut child = cmd.spawn().ok()?;
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() >= deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(25)),
                Err(_) => return None,
            }
        }
        let mut out = String::new();
        use std::io::Read;
        child.stdout.take()?.read_to_string(&mut out).ok()?;
        parse_version(out.lines().next().unwrap_or(""))
    })();
    cache.lock().unwrap_or_else(|p| p.into_inner()).insert(key, value.clone());
    value
}

fn version_tuple(v: &str) -> Vec<u64> {
    v.split('.').map(|p| p.chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().unwrap_or(0)).collect()
}

/// `a >= b` for dotted versions.
pub fn version_at_least(a: &str, b: &str) -> bool {
    let (x, y) = (version_tuple(a), version_tuple(b));
    for i in 0..x.len().max(y.len()) {
        let (p, q) = (x.get(i).copied().unwrap_or(0), y.get(i).copied().unwrap_or(0));
        if p != q {
            return p > q;
        }
    }
    true
}

pub const NODE_MIN_MAJOR: u64 = 22;

fn node_ok(node: &Path) -> Result<(), String> {
    match version_of(node) {
        Some(v) if version_tuple(&v).first().copied().unwrap_or(0) >= NODE_MIN_MAJOR => Ok(()),
        Some(v) => Err(format!("Node.js {v} is older than the {NODE_MIN_MAJOR} the Codex bridge needs.")),
        None => Err("Node.js could not be started.".to_string()),
    }
}

// ---- status of every agent -------------------------------------------------------------------------

/// `connected_ids` are the agents whose connect check (start, session, ask-first mode read back) passed.
/// Blocking: reads the library, runs `--version` of found programs (cached).
pub fn snapshot(library_root: &Path, connected_ids: &[String]) -> Vec<AgentInfo> {
    let lib = Library::new(library_root);
    AGENTS
        .iter()
        .filter(|d| d.source != Source::Pi) // Pi has its own readiness (`pi::info`)
        .map(|d| {
            let cli = resolve_cli(d);
            let found = cli.is_some();
            let version = cli.as_deref().and_then(version_of);
            let mut note: Option<(&'static str, String)> = None;
            let mut connected = false;
            // What Connect would download now: nothing once the adapter is installed, nothing for a native CLI or Pi.
            let mut download_bytes: Option<u64> = None;
            if !found {
                note = Some(("cli_not_found", format!("{} was not found on this PC; Live uses the copy you already installed.", d.name)));
            } else if let (Some(min), Some(v)) = (d.min_version, version.as_deref()) {
                if !version_at_least(v, min) {
                    note = Some(("cli_too_old", format!("{} {v} is older than the bridge needs ({min}).", d.name)));
                }
            }
            match d.source {
                Source::AdapterExe(id) | Source::AdapterNode(id) => {
                    let st = acp_component::status(&lib, id);
                    if !st.supported {
                        note.get_or_insert(("unsupported_platform", format!("The {} bridge has no package for this platform.", d.name)));
                    } else if !st.installed {
                        download_bytes = acp_component::spec_for(id).map(|s| s.size);
                        let mb = st.download_bytes / 1_000_000;
                        note.get_or_insert(("not_connected", format!("Click connect to install the {} bridge ({mb} MB, checked against a pinned SHA-256).", d.name)));
                    }
                    if matches!(d.source, Source::AdapterNode(_)) && found && note.is_none() {
                        match resolve_node() {
                            None => note = Some(("node_missing", format!("Node.js {NODE_MIN_MAJOR} or newer is needed for the {} bridge.", d.name))),
                            Some(n) => {
                                if let Err(e) = node_ok(&n) {
                                    note = Some(("node_too_old", e));
                                }
                            }
                        }
                    }
                    // installed and checked: the check result is remembered per agent
                    if st.installed && found && note.is_none() {
                        connected = connected_ids.iter().any(|c| c == d.id);
                        if !connected {
                            note = Some(("not_connected", format!("Click connect to check {} once (the bridge is installed; nothing is sent).", d.name)));
                        }
                    }
                }
                Source::Pi => {}
                Source::Native => {
                    if found && note.is_none() {
                        connected = connected_ids.iter().any(|c| c == d.id);
                        if !connected {
                            note = Some(("not_connected", format!("Click connect to check {} once; nothing is installed.", d.name)));
                        }
                    }
                }
            }
            // no way to force and read back its ask-first mode: found, but never connected or offered
            if d.ask.is_none() && found {
                connected = false;
                note = Some(("ask_mode_unverified", format!("{} is found, but a way to force its ask-first mode is not verified, so Live does not use it.", d.name)));
            }
            let ready = connected && d.ask.is_some();
            AgentInfo { id: d.id, name: d.name, found, connected, version, note: note.as_ref().map(|n| n.1.clone()), note_code: note.map(|n| n.0), ready, download_bytes }
        })
        .collect()
}

// ---- launching ------------------------------------------------------------------------------------

pub struct Resolved {
    pub exe: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

/// What to run for an agent. For an adapter this hashes the installed launcher against its pin.
/// Blocking.
pub fn launch_for(library_root: &Path, d: &AgentDef) -> Result<Resolved, String> {
    if d.source == Source::Pi {
        return Err("Pi is not started as a program".to_string());
    }
    let cli = resolve_cli(d).ok_or_else(|| format!("{} was not found on this PC", d.name))?;
    match d.source {
        Source::Pi => unreachable!("handled above"),
        Source::Native => Ok(Resolved { exe: cli, args: d.args.iter().map(|s| s.to_string()).collect(), env: Vec::new() }),
        Source::AdapterExe(id) => {
            let lib = Library::new(library_root);
            let entry = acp_component::verified_entry(&lib, id).ok_or_else(|| format!("the {} bridge is not installed or failed its integrity check; connect it again", d.name))?;
            Ok(Resolved { exe: entry, args: Vec::new(), env: vec![("CLAUDE_CODE_EXECUTABLE".into(), cli.display().to_string())] })
        }
        Source::AdapterNode(id) => {
            let lib = Library::new(library_root);
            let entry = acp_component::verified_entry(&lib, id).ok_or_else(|| format!("the {} bridge is not installed or failed its integrity check; connect it again", d.name))?;
            let node = resolve_node().ok_or_else(|| format!("Node.js {NODE_MIN_MAJOR} or newer is needed for the {} bridge", d.name))?;
            node_ok(&node)?;
            Ok(Resolved {
                exe: node,
                args: vec![entry.display().to_string()],
                env: vec![("CODEX_PATH".into(), cli.display().to_string()), ("NO_BROWSER".into(), "1".into())],
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_lines_of_the_installed_clis_parse() {
        assert_eq!(parse_version("2.1.353 (Claude Code)").as_deref(), Some("2.1.353"));
        assert_eq!(parse_version("codex-cli 0.179.0").as_deref(), Some("0.179.0"));
        assert_eq!(parse_version("kiro-cli 3.7.1").as_deref(), Some("3.7.1"));
        assert_eq!(parse_version("v24.16.0").as_deref(), Some("24.16.0"));
        assert_eq!(parse_version("no numbers"), None);
    }

    #[test]
    fn version_comparison_is_numeric() {
        assert!(version_at_least("0.179.0", "0.166.0"));
        assert!(version_at_least("0.166.0", "0.166.0"));
        assert!(!version_at_least("0.99.0", "0.166.0"));
        assert!(version_at_least("1.0", "0.999.9"));
    }

    #[test]
    fn the_model_can_name_an_agent_loosely() {
        assert_eq!(match_agent("Claude Code").map(|d| d.id), Some("claude"));
        assert_eq!(match_agent("claude").map(|d| d.id), Some("claude"));
        assert_eq!(match_agent(" CODEX ").map(|d| d.id), Some("codex"));
        assert_eq!(match_agent("gemini cli").map(|d| d.id), Some("gemini"));
        assert_eq!(match_agent("rm -rf"), None);
    }

    #[test]
    fn only_agents_with_an_enforceable_ask_mode_can_be_ready() {
        for d in AGENTS {
            if let Some(AskPlan::Mode(m)) = d.ask {
                assert!(!matches!(m, "acceptEdits" | "bypassPermissions" | "agent-full-access" | "workspace-write" | "auto" | "agent" | "yolo" | "autoEdit"), "{} must not use {m}", d.id);
            }
        }
        assert_eq!(def("claude").unwrap().ask, Some(AskPlan::Mode("default")));
        assert_eq!(def("codex").unwrap().ask, Some(AskPlan::Mode("read-only")));
        assert_eq!(def("kiro").unwrap().ask, Some(AskPlan::Option { id: "autopilot", value: "off" }));
    }
}
