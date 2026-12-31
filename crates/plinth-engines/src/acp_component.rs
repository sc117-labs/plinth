//! ACP adapter components for Plinth Live's agent bridge.
//!
//! Each adapter is pinned in this file by exact URL, size and SHA-256 (archive and launcher file).
//! Installation follows [`crate::pi_component`]: the existing downloader (mirrors, proxy, progress,
//! cancel, resume), the archive is verified again before it is unpacked, extraction goes through
//! [`crate::extract`] (no absolute paths, `..`, links), the folder is published atomically:
//!
//! * final folder: `<library>/components/<id>/<version>/<platform>/`
//! * staging folder: `<final>.partial` (removed on failure or cancel)
//! * receipt: `<final>/component.json`, written last
//!
//! Nothing is downloaded unless [`install`] is called (the user clicked connect), nothing runs here,
//! and a floating version is never resolved: the version is part of the pin.

use std::fs::{self, File, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use plinth_runtime::filelock::FileIdentity;
use serde::{Deserialize, Serialize};

use crate::adapter::Progress;
use crate::download::{sha256_file, DownloadRequest, Downloader, RuntimeDownloader};
use crate::error::{Error, IoContext, Result};
use crate::extract;
use crate::fsretry;
use crate::library::{utc_iso, Library};
use crate::pi_component::InstallOptions;
use crate::platform;
use crate::reparse;

pub const RECEIPT: &str = "component.json";
pub const NOTICE_FILE: &str = "NOTICE.txt";
const LOCK_DIR: &str = ".locks";

pub const CLAUDE_ID: &str = "claude-agent-acp";
pub const CODEX_ID: &str = "codex-acp";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveKind {
    Zip,
    TarGz,
}

/// One pinned adapter package for one platform.
#[derive(Debug, Clone, Copy)]
pub struct Spec {
    pub id: &'static str,
    pub version: &'static str,
    /// `windows-x64`, `linux-x64` or `any` (a JavaScript bundle that only needs Node.js).
    pub platform: &'static str,
    pub kind: ArchiveKind,
    pub asset_name: &'static str,
    pub url: &'static str,
    pub size: u64,
    pub sha256: &'static str,
    /// Zip: the only entries that are unpacked (the rest of the archive is skipped, so a bundled
    /// copy of the agent CLI is never written to disk). Tar.gz: unused.
    pub only: &'static [&'static str],
    /// Tar.gz: strip the archive's one top-level folder (`package/` of an npm tarball).
    pub strip_top: bool,
    /// Files removed after unpacking (a tar.gz cannot be unpacked selectively).
    pub prune: &'static [&'static str],
    /// The file the launcher runs or passes to Node.js, relative to the component folder.
    pub entry: &'static str,
    pub entry_size: u64,
    pub entry_sha256: &'static str,
    pub notice: &'static str,
}

const CLAUDE_NOTICE: &str = "claude-agent-acp 0.120.1, Apache-2.0, https://github.com/agentclientprotocol/claude-agent-acp\nPlinth installed only this launcher from the official release archive. The Claude Code program it drives is the one already installed on this PC.\n";
const CODEX_NOTICE: &str = "@agentclientprotocol/codex-acp 2.18.0, Apache-2.0, https://github.com/agentclientprotocol/codex-acp\nPlinth installed this single bundled file from the official npm tarball. It needs Node.js and drives the Codex already installed on this PC.\n";

pub const CLAUDE_WINDOWS_X64: Spec = Spec {
    id: CLAUDE_ID,
    version: "0.120.1",
    platform: "windows-x64",
    kind: ArchiveKind::Zip,
    asset_name: "claude-agent-acp-windows-x64.zip",
    url: "https://github.com/agentclientprotocol/claude-agent-acp/releases/download/v0.120.1/claude-agent-acp-windows-x64.zip",
    size: 253_990_082,
    sha256: "feb1396b8a1d9db2b535350752d8f5529fd6f2da94f3d5b719b9f4b9e2522f6f",
    only: &["claude-agent-acp.exe"],
    strip_top: false,
    prune: &[],
    entry: "claude-agent-acp.exe",
    entry_size: 166_387_200,
    entry_sha256: "01b2d02f598c04a458b0e7fec4cfb696c1bc73265415ac0e69400b57ce3de56c",
    notice: CLAUDE_NOTICE,
};

pub const CLAUDE_LINUX_X64: Spec = Spec {
    id: CLAUDE_ID,
    version: "0.120.1",
    platform: "linux-x64",
    kind: ArchiveKind::TarGz,
    asset_name: "claude-agent-acp-linux-x64.tar.gz",
    url: "https://github.com/agentclientprotocol/claude-agent-acp/releases/download/v0.120.1/claude-agent-acp-linux-x64.tar.gz",
    size: 244_064_373,
    sha256: "2822464cf5d98510b2e46c8dee2586e0947236dc78f5e28d3cd47ea698a2327f",
    only: &[],
    strip_top: false,
    prune: &["claude"],
    entry: "claude-agent-acp",
    entry_size: 164_977_168,
    entry_sha256: "3a9422ed0ba5f3e66a6596dc03f1147b8a226f54871911a644168a2e33377aea",
    notice: CLAUDE_NOTICE,
};

pub const CODEX_ANY: Spec = Spec {
    id: CODEX_ID,
    version: "2.18.0",
    platform: "any",
    kind: ArchiveKind::TarGz,
    asset_name: "agentclientprotocol-codex-acp-2.18.0.tgz",
    url: "https://registry.npmjs.org/@agentclientprotocol/codex-acp/-/codex-acp-2.18.0.tgz",
    size: 483_396,
    sha256: "f48fb195c509ddff3e9f881470bb96398f9decf449a87cb02f92567110aceb13",
    only: &[],
    strip_top: true,
    prune: &[],
    entry: "dist/index.js",
    entry_size: 2_452_749,
    entry_sha256: "7ea64affa5f661e208d8a13edc14283d557331ccc0ca0f67daa721d1e787301f",
    notice: CODEX_NOTICE,
};

/// The pinned package of an adapter for this host, `None` when the adapter has no package here.
pub fn spec_for(id: &str) -> Option<Spec> {
    match id {
        CLAUDE_ID => {
            #[cfg(all(windows, target_arch = "x86_64"))]
            {
                return Some(CLAUDE_WINDOWS_X64);
            }
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            {
                return Some(CLAUDE_LINUX_X64);
            }
            #[allow(unreachable_code)]
            None
        }
        CODEX_ID => Some(CODEX_ANY),
        _ => None,
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Status {
    pub id: String,
    pub installed: bool,
    pub supported: bool,
    /// `installed`, `not_installed`, `incomplete`, `corrupt` or `unsupported`.
    pub state: String,
    pub pinned_version: String,
    pub version: Option<String>,
    /// The launcher file, present only for an installed component.
    pub entry: Option<PathBuf>,
    pub dir: PathBuf,
    pub download_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct Receipt {
    schema: u32,
    component: String,
    version: String,
    platform: String,
    asset: String,
    asset_size: u64,
    asset_sha256: String,
    entry: String,
    entry_size: u64,
    entry_sha256: String,
    installed_at: String,
}

impl Receipt {
    fn for_spec(s: &Spec) -> Receipt {
        Receipt {
            schema: 1,
            component: s.id.to_string(),
            version: s.version.to_string(),
            platform: s.platform.to_string(),
            asset: s.asset_name.to_string(),
            asset_size: s.size,
            asset_sha256: s.sha256.to_string(),
            entry: s.entry.to_string(),
            entry_size: s.entry_size,
            entry_sha256: s.entry_sha256.to_string(),
            installed_at: utc_iso(SystemTime::now()),
        }
    }
    fn proves(&self, s: &Spec) -> bool {
        self.schema == 1
            && self.component == s.id
            && self.version == s.version
            && self.platform == s.platform
            && self.asset == s.asset_name
            && self.asset_size == s.size
            && self.asset_sha256 == s.sha256
            && self.entry == s.entry
            && self.entry_size == s.entry_size
            && self.entry_sha256 == s.entry_sha256
    }
}

pub fn component_root(lib: &Library, id: &str) -> PathBuf {
    lib.root().join("components").join(id)
}

fn target_dir(lib: &Library, s: &Spec) -> PathBuf {
    component_root(lib, s.id).join(s.version).join(s.platform)
}

fn partial_dir_for(target: &Path) -> PathBuf {
    PathBuf::from(format!("{}.partial", target.display()))
}

fn entry_path(dir: &Path, s: &Spec) -> PathBuf {
    s.entry.split('/').fold(dir.to_path_buf(), |p, part| p.join(part))
}

fn check_real_dir_if_exists(path: &Path) -> std::result::Result<bool, Error> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if reparse::metadata_is_link(path, &meta) {
                return Err(Error::Unsupported(format!("{} is a link, not an agent component folder; Plinth left it in place and did not follow it", path.display())));
            }
            if !meta.is_dir() {
                return Err(Error::Unsupported(format!("{} is a file, not an agent component folder; Plinth left it in place", path.display())));
            }
            Ok(true)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(source) => Err(Error::Io { path: path.to_path_buf(), source }),
    }
}

fn is_regular_file(path: &Path) -> std::result::Result<bool, Error> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if reparse::metadata_is_link(path, &meta) {
                return Ok(false);
            }
            Ok(meta.is_file())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(source) => Err(Error::Io { path: path.to_path_buf(), source }),
    }
}

fn ensure_real_dir(path: &Path) -> Result<()> {
    for _ in 0..4 {
        if check_real_dir_if_exists(path)? {
            return Ok(());
        }
        match fs::create_dir(path) {
            Ok(()) => {
                if check_real_dir_if_exists(path)? {
                    return Ok(());
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(source) => return Err(Error::Io { path: path.to_path_buf(), source }),
        }
    }
    Err(Error::Unsupported(format!("could not create the component folder {}", path.display())))
}

fn refuse_links_in_tree(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path).at(path)?;
    if reparse::metadata_is_link(path, &meta) {
        return Err(Error::Unsupported(format!("{} is a link, not an agent component folder; Plinth refused to remove it or follow it", path.display())));
    }
    if meta.is_dir() {
        for entry in fs::read_dir(path).at(path)? {
            let entry = entry.at(path)?;
            refuse_links_in_tree(&entry.path())?;
        }
    }
    Ok(())
}

fn read_receipt(dir: &Path) -> Option<Receipt> {
    serde_json::from_slice(&fs::read(dir.join(RECEIPT)).ok()?).ok()
}

/// Cheap check used for status: real folder, matching receipt, a regular launcher file of the pinned size.
fn present(dir: &Path, s: &Spec) -> std::result::Result<bool, Error> {
    if !check_real_dir_if_exists(dir)? {
        return Ok(false);
    }
    let Some(receipt) = read_receipt(dir) else { return Ok(false) };
    if !receipt.proves(s) {
        return Ok(false);
    }
    let exe = entry_path(dir, s);
    if !is_regular_file(&exe)? {
        return Ok(false);
    }
    Ok(fs::symlink_metadata(&exe).at(&exe)?.len() == s.entry_size)
}

/// Full integrity check: [`present`] plus the launcher's SHA-256. Called right before a launch.
fn healthy(dir: &Path, s: &Spec) -> std::result::Result<bool, Error> {
    if !present(dir, s)? {
        return Ok(false);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let exe = entry_path(dir, s);
        if s.id == CLAUDE_ID && fs::metadata(&exe).at(&exe)?.permissions().mode() & 0o100 == 0 {
            return Ok(false);
        }
    }
    let exe = entry_path(dir, s);
    Ok(sha256_file(&exe)?.eq_ignore_ascii_case(s.entry_sha256))
}

fn status_of(lib: &Library, s: &Spec, installed: bool, state: &str) -> Status {
    let dir = target_dir(lib, s);
    Status {
        id: s.id.to_string(),
        installed,
        supported: true,
        state: state.to_string(),
        pinned_version: s.version.to_string(),
        version: installed.then(|| s.version.to_string()),
        entry: installed.then(|| entry_path(&dir, s)),
        dir,
        download_bytes: s.size,
    }
}

/// Current state of an adapter. Reads the library only (no hashing of the launcher): use
/// [`verified_entry`] before running it.
pub fn status(lib: &Library, id: &str) -> Status {
    let Some(s) = spec_for(id) else {
        let root = component_root(lib, id);
        return Status { id: id.to_string(), installed: false, supported: false, state: "unsupported".into(), pinned_version: String::new(), version: None, entry: None, dir: root, download_bytes: 0 };
    };
    let dir = target_dir(lib, &s);
    let root = component_root(lib, id);
    let version = root.join(s.version);
    let components = lib.root().join("components");
    if check_real_dir_if_exists(&components).is_err() || check_real_dir_if_exists(&root).is_err() || check_real_dir_if_exists(&version).is_err() {
        return status_of(lib, &s, false, "corrupt");
    }
    match fs::symlink_metadata(&dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let state = if fs::symlink_metadata(partial_dir_for(&dir)).is_ok() { "incomplete" } else { "not_installed" };
            status_of(lib, &s, false, state)
        }
        Err(_) => status_of(lib, &s, false, "corrupt"),
        Ok(_) => match present(&dir, &s) {
            Ok(true) => status_of(lib, &s, true, "installed"),
            _ => status_of(lib, &s, false, "corrupt"),
        },
    }
}

/// The launcher path after a full SHA-256 check against the pin; `None` when the component is missing or damaged.
pub fn verified_entry(lib: &Library, id: &str) -> Option<PathBuf> {
    let s = spec_for(id)?;
    let dir = target_dir(lib, &s);
    healthy(&dir, &s).ok().filter(|ok| *ok).map(|_| entry_path(&dir, &s))
}

fn lock_component(lib: &Library, id: &str) -> Result<File> {
    let dir = lib.root().join(LOCK_DIR);
    fs::create_dir_all(&dir).at(&dir)?;
    let path = dir.join(format!("{id}-component.lock"));
    let file = OpenOptions::new().create(true).read(true).write(true).truncate(false).open(&path).at(&path)?;
    fs4::FileExt::lock(&file).at(&path)?;
    Ok(file)
}

fn clean_partial(partial: &Path) -> Result<()> {
    match fs::symlink_metadata(partial) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(Error::Io { path: partial.to_path_buf(), source }),
        Ok(meta) if reparse::metadata_is_link(partial, &meta) => Err(Error::Unsupported(format!("{} is a link, not a staging folder; Plinth did not follow it", partial.display()))),
        Ok(meta) if !meta.is_dir() => Err(Error::Unsupported(format!("{} is a file, not a staging folder", partial.display()))),
        Ok(_) => fsretry::remove_dir_all(partial).at(partial),
    }
}

fn fetch_archive(lib: &Library, s: &Spec, options: &InstallOptions, sink: &dyn Progress) -> Result<PathBuf> {
    let dest = lib.downloads_dir().join(s.asset_name);
    if reparse::cache_file_kind(&dest) == reparse::CacheFileKind::Protected {
        return Err(Error::Unsupported(format!("The cached archive {} is a link or an unconfirmed filesystem entry; Plinth left it in place and did not download over it.", dest.display())));
    }
    if sink.cancelled() {
        return Err(Error::Cancelled);
    }
    let request = DownloadRequest { urls: options.mirrors.candidates(s.url), dest: dest.clone(), expected_sha256: s.sha256.to_string(), expected_size: s.size };
    let result = match &options.downloader {
        Some(dl) => dl.download(&request, sink),
        None => {
            let cfg = crate::download::engine_asset_config_with_proxy(options.proxy.as_deref());
            RuntimeDownloader::with_config(lib.root(), cfg)?.download(&request, sink)
        }
    };
    result.map_err(|e| match e {
        Error::Download { url, reason } => Error::Download { url, reason: format!("{} ({}) could not be fetched: {reason}", s.asset_name, s.size) },
        other => other,
    })?;
    Ok(dest)
}

fn verify_archive(path: &Path, s: &Spec) -> Result<()> {
    let meta = fs::symlink_metadata(path).at(path)?;
    if reparse::metadata_is_link(path, &meta) || !meta.is_file() {
        return Err(Error::Unsupported(format!("{} is not a regular downloaded archive", path.display())));
    }
    if meta.len() != s.size {
        return Err(Error::SizeMismatch { path: path.to_path_buf(), expected: s.size, actual: meta.len() });
    }
    let actual = sha256_file(path)?;
    if !actual.eq_ignore_ascii_case(s.sha256) {
        return Err(Error::HashMismatch { path: path.to_path_buf(), expected: s.sha256.to_string(), actual });
    }
    Ok(())
}

fn verify_extracted(s: &Spec, dir: &Path) -> Result<()> {
    let exe = entry_path(dir, s);
    let meta = fs::symlink_metadata(&exe).map_err(|e| Error::Archive { archive: PathBuf::from(s.asset_name), reason: format!("the archive has no {} ({e})", s.entry) })?;
    if reparse::metadata_is_link(&exe, &meta) || !meta.is_file() {
        return Err(Error::Archive { archive: PathBuf::from(s.asset_name), reason: format!("{} is not a regular file in the archive", s.entry) });
    }
    if meta.len() != s.entry_size {
        return Err(Error::SizeMismatch { path: exe, expected: s.entry_size, actual: meta.len() });
    }
    let actual = sha256_file(&exe)?;
    if !actual.eq_ignore_ascii_case(s.entry_sha256) {
        return Err(Error::HashMismatch { path: exe, expected: s.entry_sha256.to_string(), actual });
    }
    platform::make_executable(&exe);
    Ok(())
}

fn extract_spec(archive: &Path, dest: &Path, s: &Spec, sink: &dyn Progress, budget: Option<&plinth_runtime::budget::Budget>) -> Result<()> {
    let task = format!("unpack {}", s.id);
    match s.kind {
        ArchiveKind::Zip => {
            let only = s.only;
            extract::extract_zip(archive, dest, &|n| only.contains(&n).then(|| PathBuf::from(n)), &task, sink, budget)?;
        }
        ArchiveKind::TarGz if s.strip_top => {
            extract::extract_tar_gz_flat(archive, dest, &task, sink, budget)?;
        }
        ArchiveKind::TarGz => {
            extract::extract_tar_gz(archive, dest, &task, sink, budget)?;
        }
    }
    for p in s.prune {
        let path = dest.join(p);
        if let Ok(meta) = fs::symlink_metadata(&path) {
            if meta.is_file() && !reparse::metadata_is_link(&path, &meta) {
                let _ = fs::remove_file(&path);
            }
        }
    }
    Ok(())
}

fn unique_backup(target: &Path) -> Result<PathBuf> {
    let parent = target.parent().ok_or_else(|| Error::Unsupported(format!("cannot choose a recovery name for {}", target.display())))?;
    let name = target.file_name().ok_or_else(|| Error::Unsupported(format!("cannot choose a recovery name for {}", target.display())))?;
    for n in 0u64.. {
        let mut hidden = std::ffi::OsString::from(".");
        hidden.push(name);
        hidden.push(format!(".replaced-{}-{n}", std::process::id()));
        let candidate = parent.join(hidden);
        match fs::symlink_metadata(&candidate) {
            Ok(_) => continue,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(candidate),
            Err(source) => return Err(Error::Io { path: candidate, source }),
        }
    }
    unreachable!()
}

fn directory_identity(path: &Path) -> Option<FileIdentity> {
    let mut open = OpenOptions::new();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        open.access_mode(0x0080);
        open.custom_flags(0x0200_0000 | 0x0020_0000 | 0x0010_0000);
    }
    #[cfg(not(windows))]
    {
        open.read(true);
    }
    let file = open.open(path).ok()?;
    let meta = file.metadata().ok()?;
    if reparse::handle_is_link(path, &file, &meta) || !meta.is_dir() {
        return None;
    }
    plinth_runtime::filelock::file_identity(&file)
}

fn move_dir(operation: &'static str, from: &Path, to: &Path, sink: &dyn Progress) -> Result<()> {
    match fsretry::rename_no_replace_cancellable(from, to, &|| sink.cancelled()) {
        Ok(()) => Ok(()),
        Err(fsretry::MoveError::Cancelled) => Err(Error::Cancelled),
        Err(fsretry::MoveError::Io(e)) => Err(Error::InstallMove { operation, from: from.to_path_buf(), to: to.to_path_buf(), os_error: e.raw_os_error, source: e.error }),
    }
}

fn remove_parked(path: &Path, expected: Option<FileIdentity>) {
    let Ok(meta) = fs::symlink_metadata(path) else { return };
    if reparse::metadata_is_link(path, &meta) || !meta.is_dir() {
        return;
    }
    if let Some(expected) = expected {
        if directory_identity(path) != Some(expected) {
            return;
        }
    }
    let _ = fsretry::remove_dir_all(path);
}

fn publish(partial: &Path, target: &Path, sink: &dyn Progress) -> Result<()> {
    if sink.cancelled() {
        return Err(Error::Cancelled);
    }
    if let Some(version_dir) = target.parent() {
        check_real_dir_if_exists(version_dir)?;
        if let Some(root) = version_dir.parent() {
            check_real_dir_if_exists(root)?;
            if let Some(components) = root.parent() {
                check_real_dir_if_exists(components)?;
            }
        }
    }
    let backup = match fs::symlink_metadata(target) {
        Ok(meta) => {
            if reparse::metadata_is_link(target, &meta) || !meta.is_dir() {
                return Err(Error::Unsupported(format!("{} is not a plain component folder; Plinth left it in place", target.display())));
            }
            let backup = unique_backup(target)?;
            move_dir("move the damaged agent component aside", target, &backup, sink)?;
            Some(backup)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(source) => return Err(Error::Io { path: target.to_path_buf(), source }),
    };
    match move_dir("move the agent component into place", partial, target, sink) {
        Ok(()) => {
            if let Some(backup) = backup {
                let expected = directory_identity(&backup);
                remove_parked(&backup, expected);
            }
            Ok(())
        }
        Err(error) => {
            let Some(backup) = backup else { return Err(error) };
            match fsretry::rename_no_replace(&backup, target) {
                Ok(()) => Err(error),
                Err(rollback) => {
                    let (os_error, reason) = match &error {
                        Error::InstallMove { os_error, source, .. } => (*os_error, format!("{source}; putting the previous folder back failed: {}", rollback.error)),
                        other => (None, format!("{other}; putting the previous folder back failed: {}", rollback.error)),
                    };
                    Err(Error::InstallNeedsRecovery { operation: "move the agent component into place", destination: target.to_path_buf(), backup, os_error: os_error.or(rollback.raw_os_error), reason })
                }
            }
        }
    }
}

fn install_spec(lib: &Library, s: &Spec, sink: &dyn Progress, options: &InstallOptions) -> Result<Status> {
    let _lock = lock_component(lib, s.id)?;
    let components = lib.root().join("components");
    let root = components.join(s.id);
    let version_dir = root.join(s.version);
    check_real_dir_if_exists(&components)?;
    check_real_dir_if_exists(&root)?;
    check_real_dir_if_exists(&version_dir)?;
    let target = version_dir.join(s.platform);
    let partial = partial_dir_for(&target);

    if healthy(&target, s)? {
        clean_partial(&partial)?;
        return Ok(status_of(lib, s, true, "installed"));
    }
    if sink.cancelled() {
        return Err(Error::Cancelled);
    }
    ensure_real_dir(&components)?;
    ensure_real_dir(&root)?;
    ensure_real_dir(&version_dir)?;
    if fs::symlink_metadata(&target).is_ok() && !check_real_dir_if_exists(&target)? {
        return Err(Error::Unsupported(format!("{} is not a plain component folder; Plinth left it in place", target.display())));
    }
    clean_partial(&partial)?;
    fs::create_dir(&partial).at(&partial)?;

    let result = (|| -> Result<()> {
        let archive = fetch_archive(lib, s, options, sink)?;
        verify_archive(&archive, s)?;
        if sink.cancelled() {
            return Err(Error::Cancelled);
        }
        let budget = lib.budget()?;
        extract_spec(&archive, &partial, s, sink, budget.as_ref())?;
        if sink.cancelled() {
            return Err(Error::Cancelled);
        }
        verify_extracted(s, &partial)?;
        {
            let notice_path = partial.join(NOTICE_FILE);
            let mut notice = File::create(&notice_path).at(&notice_path)?;
            notice.write_all(s.notice.as_bytes()).at(&notice_path)?;
            notice.flush().at(&notice_path)?;
        }
        let receipt_path = partial.join(RECEIPT);
        fs::write(&receipt_path, serde_json::to_vec_pretty(&Receipt::for_spec(s)).expect("json")).at(&receipt_path)?;
        if sink.cancelled() {
            return Err(Error::Cancelled);
        }
        publish(&partial, &target, sink)
    })();
    if result.is_err() {
        let _ = clean_partial(&partial);
    }
    result?;
    let archive = lib.downloads_dir().join(s.asset_name);
    if reparse::cache_file_kind(&archive) != reparse::CacheFileKind::Protected {
        let _ = fs::remove_file(&archive);
    }
    Ok(status_of(lib, s, true, "installed"))
}

/// Installs the pinned adapter for this host into `<library>/components/<id>`. A healthy copy is a no-op,
/// a damaged one is rebuilt, concurrent calls are serialised by one library lock file.
pub fn install(lib: &Library, id: &str, sink: &dyn Progress, options: &InstallOptions) -> Result<Status> {
    let s = spec_for(id).ok_or_else(|| Error::Unsupported(format!("{id} has no pinned package for this platform")))?;
    install_spec(lib, &s, sink, options)
}

/// Same as [`install`] for an explicit spec (tests use a fixture spec and an injected downloader).
pub fn install_with_spec(lib: &Library, s: &Spec, sink: &dyn Progress, options: &InstallOptions) -> Result<Status> {
    install_spec(lib, s, sink, options)
}

/// Removes `<library>/components/<id>` and nothing else. A link or file at that path is refused.
pub fn uninstall(lib: &Library, id: &str) -> Result<bool> {
    let _lock = lock_component(lib, id)?;
    let components = lib.root().join("components");
    if !check_real_dir_if_exists(&components)? {
        return Ok(false);
    }
    let root = component_root(lib, id);
    if !check_real_dir_if_exists(&root)? {
        return Ok(false);
    }
    refuse_links_in_tree(&root)?;
    fsretry::remove_dir_all(&root).at(&root)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    fn sha(bytes: &[u8]) -> String {
        let mut h = Sha256::new();
        h.update(bytes);
        h.finalize().iter().map(|b| format!("{b:02x}")).collect()
    }

    fn make_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        use std::io::Write;
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut z = zip::ZipWriter::new(&mut buf);
            for (n, b) in entries {
                z.start_file(*n, zip::write::SimpleFileOptions::default()).unwrap();
                z.write_all(b).unwrap();
            }
            z.finish().unwrap();
        }
        buf.into_inner()
    }

    struct Bytes(Vec<u8>);
    impl Downloader for Bytes {
        fn download(&self, req: &DownloadRequest, _sink: &dyn Progress) -> Result<()> {
            fs::create_dir_all(req.dest.parent().unwrap()).unwrap();
            fs::write(&req.dest, &self.0).unwrap();
            Ok(())
        }
    }

    struct Cancel(AtomicBool);
    impl Progress for Cancel {
        fn event(&self, _: crate::ProgressEvent) {}
        fn cancelled(&self) -> bool {
            self.0.load(Ordering::SeqCst)
        }
    }

    /// Leaks the owned strings: a test spec needs `&'static str` fields.
    fn fixture(exe: &[u8], extra: &[u8]) -> (Spec, Vec<u8>) {
        let archive = make_zip(&[("agent.exe", exe), ("bundled-claude.exe", extra)]);
        let leak = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
        let spec = Spec {
            id: "fixture-acp",
            version: "1.0.0",
            platform: "any",
            kind: ArchiveKind::Zip,
            asset_name: "fixture-acp.zip",
            url: "https://example.invalid/fixture-acp.zip",
            size: archive.len() as u64,
            sha256: leak(sha(&archive)),
            only: &["agent.exe"],
            strip_top: false,
            prune: &[],
            entry: "agent.exe",
            entry_size: exe.len() as u64,
            entry_sha256: leak(sha(exe)),
            notice: "fixture\n",
        };
        (spec, archive)
    }

    fn opts(bytes: Vec<u8>) -> InstallOptions {
        InstallOptions { downloader: Some(Arc::new(Bytes(bytes))), ..InstallOptions::default() }
    }

    fn spec_status(lib: &Library, s: &Spec) -> (bool, Option<PathBuf>) {
        let dir = target_dir(lib, s);
        (present(&dir, s).unwrap_or(false), healthy(&dir, s).ok().filter(|v| *v).map(|_| entry_path(&dir, s)))
    }

    #[test]
    fn every_pin_is_an_exact_official_url_with_a_version_and_a_sha() {
        for s in [CLAUDE_WINDOWS_X64, CLAUDE_LINUX_X64, CODEX_ANY] {
            assert!(s.url.starts_with("https://github.com/agentclientprotocol/") || s.url.starts_with("https://registry.npmjs.org/@agentclientprotocol/"), "{}", s.url);
            assert!(s.url.contains(s.version), "{} carries its pinned version", s.url);
            assert_eq!(s.sha256.len(), 64);
            assert_eq!(s.entry_sha256.len(), 64);
            assert!(s.sha256.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
            assert!(!s.url.contains("latest") && !s.url.contains("@preview"));
        }
        assert_eq!(CLAUDE_WINDOWS_X64.only, ["claude-agent-acp.exe"], "the bundled claude.exe is never unpacked");
    }

    #[test]
    fn install_unpacks_only_the_pinned_launcher_and_a_second_install_is_a_noop() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::new(d.path());
        let (spec, archive) = fixture(b"adapter-bytes", &[7u8; 4096]);
        let st = install_with_spec(&lib, &spec, &Cancel(AtomicBool::new(false)), &opts(archive.clone())).unwrap();
        assert!(st.installed && st.state == "installed");
        let dir = target_dir(&lib, &spec);
        assert!(dir.join("agent.exe").is_file());
        assert!(!dir.join("bundled-claude.exe").exists(), "entries outside the pin are skipped");
        assert!(dir.join(RECEIPT).is_file() && dir.join(NOTICE_FILE).is_file());
        assert_eq!(spec_status(&lib, &spec).0, true);
        assert!(spec_status(&lib, &spec).1.is_some(), "hash check passes");
        let again = install_with_spec(&lib, &spec, &Cancel(AtomicBool::new(false)), &opts(Vec::new())).unwrap();
        assert!(again.installed, "healthy copy is not downloaded again");
    }

    #[test]
    fn a_wrong_archive_is_refused_and_nothing_is_installed() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::new(d.path());
        let (spec, mut archive) = fixture(b"adapter-bytes", b"x");
        let last = archive.len() - 1;
        archive[last] ^= 0xff;
        let err = install_with_spec(&lib, &spec, &Cancel(AtomicBool::new(false)), &opts(archive)).unwrap_err();
        assert!(matches!(err, Error::HashMismatch { .. }), "{err:?}");
        assert!(!target_dir(&lib, &spec).exists());
        assert!(!partial_dir_for(&target_dir(&lib, &spec)).exists(), "the staging folder is removed");
    }

    #[test]
    fn a_launcher_that_differs_from_its_pin_is_refused() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::new(d.path());
        let (mut spec, archive) = fixture(b"adapter-bytes", b"x");
        spec.entry_sha256 = "0000000000000000000000000000000000000000000000000000000000000000";
        let err = install_with_spec(&lib, &spec, &Cancel(AtomicBool::new(false)), &opts(archive)).unwrap_err();
        assert!(matches!(err, Error::HashMismatch { .. }), "{err:?}");
        assert!(!target_dir(&lib, &spec).exists());
    }

    #[test]
    fn a_modified_launcher_is_detected_before_launch_and_reinstall_repairs_it() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::new(d.path());
        let (spec, archive) = fixture(b"adapter-bytes", b"x");
        install_with_spec(&lib, &spec, &Cancel(AtomicBool::new(false)), &opts(archive.clone())).unwrap();
        let exe = entry_path(&target_dir(&lib, &spec), &spec);
        fs::write(&exe, b"adapter-bytez").unwrap(); // same size, other bytes
        assert!(spec_status(&lib, &spec).0, "the cheap status check cannot see it");
        assert!(spec_status(&lib, &spec).1.is_none(), "the pre-launch hash check can");
        let st = install_with_spec(&lib, &spec, &Cancel(AtomicBool::new(false)), &opts(archive)).unwrap();
        assert!(st.installed);
        assert!(spec_status(&lib, &spec).1.is_some());
    }

    #[test]
    fn cancel_leaves_nothing_behind() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::new(d.path());
        let (spec, archive) = fixture(b"adapter-bytes", b"x");
        let err = install_with_spec(&lib, &spec, &Cancel(AtomicBool::new(true)), &opts(archive)).unwrap_err();
        assert!(matches!(err, Error::Cancelled));
        assert!(!target_dir(&lib, &spec).exists());
    }

    #[test]
    fn uninstall_removes_only_the_adapter_folder() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::new(d.path());
        let (spec, archive) = fixture(b"adapter-bytes", b"x");
        install_with_spec(&lib, &spec, &Cancel(AtomicBool::new(false)), &opts(archive)).unwrap();
        let other = lib.root().join("components").join("pi");
        fs::create_dir_all(&other).unwrap();
        fs::write(other.join("keep.txt"), b"keep").unwrap();
        assert!(uninstall(&lib, spec.id).unwrap());
        assert!(!component_root(&lib, spec.id).exists());
        assert_eq!(fs::read(other.join("keep.txt")).unwrap(), b"keep");
        assert!(!uninstall(&lib, spec.id).unwrap(), "nothing left to remove");
    }

    #[test]
    fn unknown_adapters_are_unsupported() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::new(d.path());
        let st = status(&lib, "no-such-adapter");
        assert!(!st.supported && st.state == "unsupported");
        assert!(install(&lib, "no-such-adapter", &Cancel(AtomicBool::new(false)), &InstallOptions::default()).is_err());
    }
}
