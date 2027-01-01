//! Pi coding-agent runtime component.
//!
//! The official Pi v1.12.0 standalone archives are pinned in [`crate::assets`] by URL, exact size
//! and SHA-256. Installation reuses the existing engine downloader (mirrors, proxy, progress,
//! cancellation and resumable `.part`/`.part.json` state), verifies the archive again before
//! unpacking, extracts through [`crate::extract`] (refusing absolute paths, `..`, links and
//! reparse points), and publishes a complete folder atomically:
//!
//! * final folder: `<library>/components/pi/<version>/<platform>/`
//! * staging folder: a private hidden `.plinth-staging-pi-component-*` directory beside the final
//!   folder (removed only on failure/cancel; any pre-existing `<final>.partial` is untouched)
//! * receipt: `<final>/component.json`, written last
//! * license: `<final>/LICENSE` (MIT text, included in this crate)
//!
//! Nothing is downloaded by default and nothing here runs or updates Pi. A half-installed or
//! corrupt folder is replaced by a fresh build; concurrent installs and uninstall are serialised
//! across processes by one library lock file.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use plinth_runtime::filelock::FileIdentity;
use serde::{Deserialize, Serialize};

use crate::adapter::Progress;
use crate::assets::{self, Asset};
use crate::download::{sha256_file, DownloadRequest, Downloader, RuntimeDownloader};
use crate::error::{Error, IoContext, Result};
use crate::extract;
use crate::fsretry;
use crate::library::{utc_iso, Library};
use crate::mirrors::EngineMirrors;
use crate::platform;
use crate::reparse;
use crate::staging::StagingDir;

pub const COMPONENT_ID: &str = "pi";
pub const RECEIPT: &str = "component.json";
pub const LICENSE_FILE: &str = "LICENSE";
pub const VERSION: &str = assets::PI_VERSION;
pub const WINDOWS_X64_PLATFORM: &str = "windows-x64";
pub const LINUX_X64_PLATFORM: &str = "linux-x64";
pub const LICENSE_TEXT: &str = include_str!("pi_component/LICENSE.txt");

/// The executable inside the pinned Windows x64 archive and its own pin. The archive is pinned in
/// `assets.rs`; these extra pins let a damaged installed copy be detected and repaired.
pub const WINDOWS_X64_EXE: &str = "pi.exe";
pub const WINDOWS_X64_EXE_SIZE: u64 = 129_911_296;
pub const WINDOWS_X64_EXE_SHA256: &str = "bc222e799a8aee4d6e358744a55c6f49792ea0a8580cc64232f835ce5fc85bcb";

/// The executable inside the pinned Linux x64 archive and its own pin.
pub const LINUX_X64_EXE: &str = "pi";
pub const LINUX_X64_EXE_SIZE: u64 = 123_758_768;
pub const LINUX_X64_EXE_SHA256: &str = "2d007aff676b071f630ec3e4f9aa8a2cff265a284cc83eac3a421e041bac6dbe";

const LOCK_FILE: &str = "pi-component.lock";
const LOCK_DIR: &str = ".locks";
const STAGE_PREFIX: &str = ".plinth-staging-pi-component-";
const STAGE_OWNER_SUFFIX: &str = ".owner";
const STAGE_OWNER_TEXT: &[u8] = b"plinth-pi-staging-v1
";

/// The oldest Pi CLI found on this PC that Plinth drives with its fixed RPC arguments, extension hooks and models.json.
/// 1.10.0 is the laptop build; 1.11 and 1.12 add model types and fixes without changing that surface. Older copies
/// still show their version, but are not launched (the pinned component can be installed on connect).
pub const LOCAL_MIN_VERSION: &str = "1.10.0";

/// A Pi program already installed on this PC (an npm global shim or a standalone executable).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalPi {
    /// The launcher found on PATH or in a usual npm global folder (`pi.cmd`, `pi.exe` or `pi`).
    pub path: PathBuf,
    /// The program spawned: the launcher itself, or Node.js with the package's JavaScript entry.
    pub program: PathBuf,
    /// Arguments before Pi's own fixed arguments (the package entry for an npm shim).
    pub prefix: Vec<OsString>,
    /// The version the launcher reported; `None` when it could not be read.
    pub version: Option<String>,
    /// True when the version is at least [`LOCAL_MIN_VERSION`] and the launcher can be spawned.
    pub compatible: bool,
    /// Why an existing launcher cannot be used: `too_old`, `version_unreadable`, `node_missing` or `entry_missing`.
    pub reason: Option<&'static str>,
}

fn local_version_tuple(v: &str) -> Vec<u64> {
    v.split('.').map(|p| p.chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().unwrap_or(0)).collect()
}

fn local_version_at_least(a: &str, b: &str) -> bool {
    let (x, y) = (local_version_tuple(a), local_version_tuple(b));
    for i in 0..x.len().max(y.len()) {
        let (p, q) = (x.get(i).copied().unwrap_or(0), y.get(i).copied().unwrap_or(0));
        if p != q {
            return p > q;
        }
    }
    true
}

/// First `1.2.3`-looking token of a `--version` line.
pub fn parse_local_version(line: &str) -> Option<String> {
    line.split(|c: char| c.is_whitespace() || c == '(' || c == ')' || c == ',')
        .map(|t| t.trim_start_matches('v'))
        .find(|t| {
            t.split('.').count() >= 2
                && t.split('.').all(|p| !p.is_empty() && p.chars().take_while(|c| c.is_ascii_digit()).count() > 0)
                && t.chars().next().is_some_and(|c| c.is_ascii_digit())
        })
        .map(str::to_string)
}

fn local_command_env(cmd: &mut Command) {
    cmd.env_clear();
    #[cfg(windows)]
    let keep = ["PATH", "PATHEXT", "SYSTEMROOT", "WINDIR", "COMSPEC", "TEMP", "TMP", "NUMBER_OF_PROCESSORS", "PROCESSOR_ARCHITECTURE", "SYSTEMDRIVE"];
    #[cfg(not(windows))]
    let keep = ["PATH", "LANG", "LC_ALL", "LC_CTYPE"];
    for (key, value) in std::env::vars_os() {
        let name = key.to_string_lossy();
        if keep.iter().any(|k| name.eq_ignore_ascii_case(k)) {
            cmd.env(key, value);
        }
    }
}

fn find_on_path(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    let exts: &[&str] = if cfg!(windows) { &["exe", "cmd", "bat"] } else { &[""] };
    for dir in std::env::split_paths(&paths) {
        for ext in exts {
            let cand = if ext.is_empty() { dir.join(name) } else { dir.join(format!("{name}.{ext}")) };
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

fn find_local_launcher() -> Option<PathBuf> {
    if let Some(p) = find_on_path("pi") {
        return Some(p);
    }
    #[cfg(windows)]
    {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            let npm = PathBuf::from(appdata).join("npm");
            for name in ["pi.exe", "pi.cmd", "pi.bat"] {
                let cand = npm.join(name);
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let cand = PathBuf::from(local).join("pnpm").join("pi.cmd");
            if cand.is_file() {
                return Some(cand);
            }
        }
        if let Some(home) = std::env::var_os("USERPROFILE") {
            let cand = PathBuf::from(home).join(".pi").join("agent").join("bin").join("pi.cmd");
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    #[cfg(not(windows))]
    {
        if let Some(home) = std::env::var_os("HOME") {
            let home = PathBuf::from(home);
            for rel in [".local/bin/pi", ".npm-global/bin/pi", ".pi/agent/bin/pi"] {
                let cand = home.join(rel);
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
    }
    None
}

/// The npm package beside a shim: its declared `pi` entry and package.json version.
fn npm_package_beside(launcher: &Path) -> Option<(PathBuf, Option<String>)> {
    let dir = launcher.parent()?;
    let pkg = dir.join("node_modules").join("@earendil-works").join("pi-coding-agent");
    let json: serde_json::Value = serde_json::from_slice(&fs::read(pkg.join("package.json")).ok()?).ok()?;
    let version = json.get("version").and_then(|v| v.as_str()).map(str::to_string);
    let bin = json.get("bin")?;
    let rel = bin.as_str().or_else(|| bin.get("pi").and_then(|v| v.as_str()))?;
    let script = pkg.join(rel);
    script.is_file().then_some((script, version))
}

/// Resolves how to spawn a discovered Pi launcher. An npm `.cmd` shim is run as Node.js with the package's bin
/// script; a standalone executable is run directly. Returns the program, its leading arguments and a package.json
/// version when it can be read without starting anything.
fn resolve_local_launcher(path: &Path) -> std::result::Result<(PathBuf, Vec<OsString>, Option<String>), &'static str> {
    let script_shim = path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"));
    if !script_shim {
        return Ok((path.to_path_buf(), Vec::new(), None));
    }
    #[cfg(windows)]
    {
        let dir = path.parent().ok_or("entry_missing")?;
        let (script, version) = match npm_package_beside(path) {
            Some(found) => found,
            None => {
                let launcher = dir.join("pi-launcher.js");
                if launcher.is_file() {
                    (launcher, None)
                } else {
                    return Err("entry_missing");
                }
            }
        };
        let node = find_on_path("node").ok_or("node_missing")?;
        Ok((node, vec![script.into_os_string()], version))
    }
    #[cfg(not(windows))]
    {
        let _ = script_shim;
        Ok((path.to_path_buf(), Vec::new(), None))
    }
}

fn run_local_version(program: &Path, prefix: &[OsString]) -> Option<String> {
    let mut cmd = Command::new(program);
    cmd.args(prefix).arg("--version").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    local_command_env(&mut cmd);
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
        parse_local_version(out.lines().next().unwrap_or(""))
    })();
    value
}

/// Inspects one discovered Pi launcher (without PATH lookup or caching). Always returns a record when a file exists;
/// `compatible` says whether Plinth may launch it, and `reason` why not when it may not.
pub fn inspect_local_pi(path: &Path) -> LocalPi {
    let mut out = LocalPi {
        path: path.to_path_buf(),
        program: path.to_path_buf(),
        prefix: Vec::new(),
        version: None,
        compatible: false,
        reason: None,
    };
    match resolve_local_launcher(path) {
        Ok((program, prefix, package_version)) => {
            out.program = program;
            out.prefix = prefix;
            out.version = run_local_version(&out.program, &out.prefix).or(package_version);
            match out.version.as_deref() {
                None => {
                    out.reason = Some("version_unreadable");
                    return out;
                }
                Some(v) if !local_version_at_least(v, LOCAL_MIN_VERSION) => {
                    out.reason = Some("too_old");
                    return out;
                }
                Some(_) => out.compatible = true,
            }
        }
        Err(reason) => {
            out.reason = Some(reason);
            out.version = npm_package_beside(path).and_then(|(_, v)| v);
        }
    }
    if !out.program.is_file() && out.compatible {
        out.compatible = false;
        out.reason = Some("entry_missing");
    }
    out
}

/// A Pi CLI on this PC that Plinth can run instead of installing its pinned component. `None` when no `pi` is found.
/// The quick one-run PC installed 1.10.0 under the npm global folder; 1.7.0 on another PC is returned with
/// `compatible: false, reason: Some("too_old")` so the card can show its version and why it is not used.
pub fn local_pi() -> Option<LocalPi> {
    type Cache = Mutex<HashMap<(String, PathBuf, u64, u64), LocalPi>>;
    static CACHE: OnceLock<Cache> = OnceLock::new();
    let path = find_local_launcher()?;
    let meta = fs::metadata(&path).ok()?;
    let mtime = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis()).unwrap_or(0) as u64;
    let path_env = std::env::var("PATH").unwrap_or_default();
    let key = (path_env, path.clone(), meta.len(), mtime);
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(found) = cache.lock().unwrap_or_else(|p| p.into_inner()).get(&key) {
        return Some(found.clone());
    }
    let found = inspect_local_pi(&path);
    cache.lock().unwrap_or_else(|p| p.into_inner()).insert(key, found.clone());
    Some(found)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ArchiveKind {
    Zip,
    TarGz,
}

/// One pinned Pi package: the archive pin, the executable expected inside it and the folder
/// layout it installs to.
#[derive(Debug, Clone)]
struct Package {
    version: String,
    platform: &'static str,
    kind: ArchiveKind,
    asset_name: String,
    official_url: String,
    size: u64,
    sha256: String,
    exe_name: String,
    exe_size: u64,
    exe_sha256: String,
}

impl Package {
    fn asset_urls(&self, mirrors: &EngineMirrors) -> Vec<String> {
        mirrors.candidates(&self.official_url)
    }

    fn asset_info(&self) -> PiAssetInfo {
        PiAssetInfo { name: self.asset_name.clone(), url: self.official_url.clone(), size: self.size, sha256: self.sha256.clone() }
    }
}

fn host_platform() -> Option<&'static str> {
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        return Some(WINDOWS_X64_PLATFORM);
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        return Some(LINUX_X64_PLATFORM);
    }
    #[cfg(not(any(all(windows, target_arch = "x86_64"), all(target_os = "linux", target_arch = "x86_64"))))]
    {
        None
    }
}

fn pinned_package() -> Option<Package> {
    match host_platform()? {
        WINDOWS_X64_PLATFORM => Some(package_from_asset(
            ArchiveKind::Zip,
            assets::PI_WINDOWS_X64,
            WINDOWS_X64_EXE,
            WINDOWS_X64_EXE_SIZE,
            WINDOWS_X64_EXE_SHA256,
            WINDOWS_X64_PLATFORM,
        )),
        LINUX_X64_PLATFORM => Some(package_from_asset(
            ArchiveKind::TarGz,
            assets::PI_LINUX_X64,
            LINUX_X64_EXE,
            LINUX_X64_EXE_SIZE,
            LINUX_X64_EXE_SHA256,
            LINUX_X64_PLATFORM,
        )),
        _ => None,
    }
}

/// Rough extra disk space needed while installing the pinned Pi component: the archive plus its
/// unpacked executable (the archive stays in downloads while it is extracted).
pub fn space_needed_for_install() -> Option<u64> {
    pinned_package().map(|p| p.size.saturating_add(p.exe_size))
}

fn package_from_asset(kind: ArchiveKind, asset: Asset, exe_name: &str, exe_size: u64, exe_sha256: &str, platform: &'static str) -> Package {
    Package {
        version: assets::PI_VERSION.to_string(),
        platform,
        kind,
        asset_name: asset.name.to_string(),
        official_url: asset.url.to_string(),
        size: asset.size,
        sha256: asset.sha256.to_string(),
        exe_name: exe_name.to_string(),
        exe_size,
        exe_sha256: exe_sha256.to_string(),
    }
}

/// What the window asks for: supported platform, pinned version, download pin and, when a healthy
/// copy is installed, the executable path and installed version.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct PiAssetInfo {
    pub name: String,
    pub url: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct PiStatus {
    /// True only when the pinned version is installed, its receipt matches the pins and its files
    /// pass the integrity check.
    pub installed: bool,
    /// Whether this host has a pinned Pi package (Windows x64 and Linux x64 only).
    pub supported: bool,
    /// `installed`, `not_installed`, `incomplete`, `corrupt` or `unsupported`.
    pub state: String,
    /// The version compiled into this Plinth release.
    pub pinned_version: String,
    /// The installed version, present only for a healthy installation.
    pub version: Option<String>,
    /// The executable to launch, present only for a healthy installation.
    pub exe: Option<PathBuf>,
    /// The platform folder the component lives (or would live) in.
    pub dir: PathBuf,
    /// The component's own root (`<library>/components/pi`).
    pub component_dir: PathBuf,
    pub platform: Option<&'static str>,
    /// The MIT license file inside an installed component.
    pub license: Option<PathBuf>,
    /// Exact archive size the install downloads.
    pub download_bytes: u64,
    /// The pinned archive for this host.
    pub asset: Option<PiAssetInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct ReceiptAsset {
    name: String,
    size: u64,
    sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct Receipt {
    schema: u32,
    component: String,
    version: String,
    platform: String,
    assets: Vec<ReceiptAsset>,
    exe: String,
    exe_size: u64,
    exe_sha256: String,
    license: String,
    installed_at: String,
}

impl Receipt {
    fn for_package(pkg: &Package) -> Receipt {
        Receipt {
            schema: 1,
            component: COMPONENT_ID.to_string(),
            version: pkg.version.clone(),
            platform: pkg.platform.to_string(),
            assets: vec![ReceiptAsset { name: pkg.asset_name.clone(), size: pkg.size, sha256: pkg.sha256.clone() }],
            exe: pkg.exe_name.clone(),
            exe_size: pkg.exe_size,
            exe_sha256: pkg.exe_sha256.clone(),
            license: LICENSE_FILE.to_string(),
            installed_at: utc_iso(SystemTime::now()),
        }
    }

    fn proves(&self, pkg: &Package) -> bool {
        self.schema == 1
            && self.component == COMPONENT_ID
            && self.version == pkg.version
            && self.platform == pkg.platform
            && self.assets == vec![ReceiptAsset { name: pkg.asset_name.clone(), size: pkg.size, sha256: pkg.sha256.clone() }]
            && self.exe == pkg.exe_name
            && self.exe_size == pkg.exe_size
            && self.exe_sha256 == pkg.exe_sha256
            && self.license == LICENSE_FILE
    }
}

/// `<library>/components/pi`: the component's own root. Uninstall removes only this folder.
pub fn component_root(lib: &Library) -> PathBuf {
    lib.root().join("components").join(COMPONENT_ID)
}

fn target_dir(lib: &Library, pkg: &Package) -> PathBuf {
    component_root(lib).join(&pkg.version).join(pkg.platform)
}

fn partial_dir_for(target: &Path) -> PathBuf {
    PathBuf::from(format!("{}.partial", target.display()))
}

fn is_real_dir(path: &Path) -> std::result::Result<bool, Error> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if reparse::metadata_is_link(path, &meta) {
                return Err(Error::Unsupported(format!("{} is a link, not a component folder; Plinth left it in place and did not follow it", path.display())));
            }
            Ok(meta.is_dir())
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

/// Checks an existing path is a plain folder (not a link/junction/reparse point and not a file);
/// a missing path is allowed. This guards every ancestor of the component target so a linked
/// `components/pi` or version folder can never redirect an install, replacement or removal outside
/// the library.
fn check_real_dir_if_exists(path: &Path) -> std::result::Result<bool, Error> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if reparse::metadata_is_link(path, &meta) {
                return Err(Error::Unsupported(format!(
                    "{} is a link, not a Pi component folder; Plinth left it in place and did not follow it",
                    path.display()
                )));
            }
            if !meta.is_dir() {
                return Err(Error::Unsupported(format!("{} is a file, not a Pi component folder; Plinth left it in place", path.display())));
            }
            Ok(true)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(source) => Err(Error::Io { path: path.to_path_buf(), source }),
    }
}

/// Creates one level of the component folder chain, never following or replacing a link or file.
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
    if check_real_dir_if_exists(path)? {
        Ok(())
    } else {
        Err(Error::Unsupported(format!("could not create the Pi component folder {}", path.display())))
    }
}

/// Refuses to remove a tree that contains any link or reparse point, so removal can never walk
/// through a linked version folder (or a link inside one) into a folder outside the library.
fn refuse_links_in_tree(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path).at(path)?;
    if reparse::metadata_is_link(path, &meta) {
        return Err(Error::Unsupported(format!(
            "{} is a link, not a Pi component folder; Plinth refused to remove it or follow it",
            path.display()
        )));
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
    let bytes = fs::read(dir.join(RECEIPT)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Whether `dir` is a complete, healthy installation of `pkg`: real folder, matching receipt,
/// regular executable of the pinned size and SHA-256, and the MIT license file.
fn healthy(dir: &Path, pkg: &Package) -> std::result::Result<bool, Error> {
    if !is_real_dir(dir)? {
        return Ok(false);
    }
    let Some(receipt) = read_receipt(dir) else { return Ok(false) };
    if !receipt.proves(pkg) {
        return Ok(false);
    }
    let exe = dir.join(&pkg.exe_name);
    if !is_regular_file(&exe)? {
        return Ok(false);
    }
    let meta = fs::symlink_metadata(&exe).at(&exe)?;
    if meta.len() != pkg.exe_size {
        return Ok(false);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // The owner must be able to execute it; a copy/migration that lost the bit is a corrupt install.
        if meta.permissions().mode() & 0o100 == 0 {
            return Ok(false);
        }
    }
    if sha256_file(&exe)? != pkg.exe_sha256 {
        return Ok(false);
    }
    let license = dir.join(LICENSE_FILE);
    if !is_regular_file(&license)? {
        return Ok(false);
    }
    Ok(fs::read(&license).at(&license)? == LICENSE_TEXT.as_bytes())
}

fn status_from(lib: &Library, pkg: &Package, dir: PathBuf, installed: bool, state: &str) -> PiStatus {
    let license = installed.then(|| dir.join(LICENSE_FILE));
    PiStatus {
        installed,
        supported: true,
        state: state.to_string(),
        pinned_version: pkg.version.clone(),
        version: installed.then(|| pkg.version.clone()),
        exe: installed.then(|| dir.join(&pkg.exe_name)),
        dir,
        component_dir: component_root(lib),
        platform: Some(pkg.platform),
        license,
        download_bytes: pkg.size,
        asset: Some(pkg.asset_info()),
    }
}

fn status_for(lib: &Library, pkg: &Package) -> PiStatus {
    let dir = target_dir(lib, pkg);
    let components = lib.root().join("components");
    let root = components.join(COMPONENT_ID);
    let version = root.join(&pkg.version);
    if check_real_dir_if_exists(&components).is_err() || check_real_dir_if_exists(&root).is_err() || check_real_dir_if_exists(&version).is_err() {
        return status_from(lib, pkg, dir, false, "corrupt");
    }
    match fs::symlink_metadata(&dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let partial = partial_dir_for(&dir);
            let stale_stage = fs::read_dir(&version)
                .map(|rd| rd.flatten().any(|entry| entry.file_name().to_string_lossy().starts_with(".plinth-staging-pi-component-")))
                .unwrap_or(false);
            let state = if fs::symlink_metadata(&partial).is_ok() || stale_stage { "incomplete" } else { "not_installed" };
            status_from(lib, pkg, dir, false, state)
        }
        Err(_) => status_from(lib, pkg, dir, false, "corrupt"),
        Ok(_) => match healthy(&dir, pkg) {
            Ok(true) => status_from(lib, pkg, dir, true, "installed"),
            _ => status_from(lib, pkg, dir, false, "corrupt"),
        },
    }
}

/// Current state of the pinned Pi component. Reads the library only; starts no download or process.
pub fn status(lib: &Library) -> PiStatus {
    match pinned_package() {
        Some(pkg) => status_for(lib, &pkg),
        None => {
            let root = component_root(lib);
            PiStatus {
                installed: false,
                supported: false,
                state: "unsupported".into(),
                pinned_version: assets::PI_VERSION.to_string(),
                version: None,
                exe: None,
                dir: root.clone(),
                component_dir: root,
                platform: None,
                license: None,
                download_bytes: 0,
                asset: None,
            }
        }
    }
}

/// Where the pinned executable is, without reading/hashing the component. `None` until installed.
pub fn installed_exe(lib: &Library) -> Option<PathBuf> {
    let pkg = pinned_package()?;
    let dir = target_dir(lib, &pkg);
    healthy(&dir, &pkg).ok().filter(|ok| *ok).map(|_| dir.join(&pkg.exe_name))
}

/// Options for the real downloader: mirrors, proxy and an optional injected downloader (tests).
#[derive(Clone, Default)]
pub struct InstallOptions {
    pub downloader: Option<Arc<dyn Downloader>>,
    pub mirrors: EngineMirrors,
    pub proxy: Option<String>,
}

impl InstallOptions {
    pub fn with_settings(settings: &plinth_runtime::settings::Settings) -> Self {
        InstallOptions { downloader: None, mirrors: EngineMirrors::of_settings(settings), proxy: settings.proxy.clone() }
    }
}

fn lock_component(lib: &Library) -> Result<File> {
    let dir = lib.root().join(LOCK_DIR);
    fs::create_dir_all(&dir).at(&dir)?;
    let path = dir.join(LOCK_FILE);
    let file = OpenOptions::new().create(true).read(true).write(true).truncate(false).open(&path).at(&path)?;
    fs4::FileExt::lock(&file).at(&path)?;
    Ok(file)
}

fn stage_owner_path(stage: &Path) -> PathBuf {
    let mut name = stage.file_name().unwrap_or_default().to_os_string();
    name.push(STAGE_OWNER_SUFFIX);
    stage.with_file_name(name)
}

fn plain_stage_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && !reparse::metadata_is_link(path, &m))
}

fn stage_owner_is_valid(path: &Path) -> bool {
    plain_stage_file(path)
        && fs::symlink_metadata(path).is_ok_and(|m| m.len() == STAGE_OWNER_TEXT.len() as u64)
        && fs::read(path).is_ok_and(|bytes| bytes == STAGE_OWNER_TEXT)
}

fn create_stage_owner(stage: &Path) -> Result<PathBuf> {
    let path = stage_owner_path(stage);
    let mut file = OpenOptions::new().write(true).create_new(true).open(&path).at(&path)?;
    let wrote = (|| -> std::io::Result<()> {
        file.write_all(STAGE_OWNER_TEXT)?;
        file.sync_all()
    })();
    if let Err(source) = wrote {
        drop(file);
        let _ = fs::remove_file(&path);
        return Err(Error::Io { path, source });
    }
    Ok(path)
}

/// Reclaim private Pi staging directories left by an interrupted install. Called under the
/// component lock, so no other Pi install can be using them. Only plain hidden directories with
/// our exact prefix and a valid ownership sidecar are removed; user `<target>.partial` entries
/// and unowned directories with similar names are left untouched.
fn recover_abandoned_pi_stages(version_dir: &Path) {
    let Ok(entries) = fs::read_dir(version_dir) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        if let Some(stage_name) = name.strip_suffix(STAGE_OWNER_SUFFIX) {
            if !stage_name.starts_with(STAGE_PREFIX) || version_dir.join(stage_name).exists() {
                continue;
            }
            if stage_owner_is_valid(&path) {
                let _ = fs::remove_file(&path);
            }
            continue;
        }
        if !name.starts_with(STAGE_PREFIX) {
            continue;
        }
        let is_plain_dir = fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir() && !reparse::metadata_is_link(&path, &m));
        if !is_plain_dir {
            continue;
        }
        let owner = stage_owner_path(&path);
        if !stage_owner_is_valid(&owner) {
            continue;
        }
        if refuse_links_in_tree(&path).is_ok() && fs::remove_dir_all(&path).is_ok() {
            let _ = fs::remove_file(&owner);
        }
    }
}

fn fetch_archive(lib: &Library, pkg: &Package, options: &InstallOptions, sink: &dyn Progress) -> Result<PathBuf> {
    let dest = lib.downloads_dir().join(&pkg.asset_name);
    if reparse::cache_file_kind(&dest) == reparse::CacheFileKind::Protected {
        return Err(Error::Unsupported(format!(
            "The cached archive {} is a link or an unconfirmed filesystem entry; Plinth left it in place and did not download over it.",
            dest.display()
        )));
    }
    if sink.cancelled() {
        return Err(Error::Cancelled);
    }
    let request = DownloadRequest {
        urls: pkg.asset_urls(&options.mirrors),
        dest: dest.clone(),
        expected_sha256: pkg.sha256.clone(),
        expected_size: pkg.size,
    };
    let result = match &options.downloader {
        Some(dl) => dl.download(&request, sink),
        None => {
            let cfg = crate::download::engine_asset_config_with_proxy(options.proxy.as_deref());
            RuntimeDownloader::with_config(lib.root(), cfg)?.download(&request, sink)
        }
    };
    result.map_err(|e| match e {
        Error::Download { url, reason } => Error::Download { url, reason: format!("{} ({}) could not be fetched: {reason}", pkg.asset_name, pkg.size) },
        other => other,
    })?;
    Ok(dest)
}

/// Checks the archive bytes against the compile-time pin after the downloader returned. This is
/// deliberately repeated here: a cached or injected source may not have gone through the runtime
/// downloader's own check, and nothing unverified may reach the extractor.
fn verify_archive(path: &Path, pkg: &Package) -> Result<()> {
    let meta = fs::symlink_metadata(path).at(path)?;
    if reparse::metadata_is_link(path, &meta) || !meta.is_file() {
        return Err(Error::Unsupported(format!("{} is not a regular downloaded archive", path.display())));
    }
    let actual_size = meta.len();
    if actual_size != pkg.size {
        return Err(Error::SizeMismatch { path: path.to_path_buf(), expected: pkg.size, actual: actual_size });
    }
    let actual_sha = sha256_file(path)?;
    if !actual_sha.eq_ignore_ascii_case(&pkg.sha256) {
        return Err(Error::HashMismatch { path: path.to_path_buf(), expected: pkg.sha256.clone(), actual: actual_sha });
    }
    Ok(())
}

fn verify_extracted(pkg: &Package, dir: &Path) -> Result<()> {
    let exe = dir.join(&pkg.exe_name);
    let meta = fs::symlink_metadata(&exe).map_err(|e| Error::Archive {
        archive: PathBuf::from(&pkg.asset_name),
        reason: format!("the archive has no {} ({e})", pkg.exe_name),
    })?;
    if reparse::metadata_is_link(&exe, &meta) || !meta.is_file() {
        return Err(Error::Archive { archive: PathBuf::from(&pkg.asset_name), reason: format!("{} is not a regular file in the archive", pkg.exe_name) });
    }
    if meta.len() != pkg.exe_size {
        return Err(Error::SizeMismatch { path: exe, expected: pkg.exe_size, actual: meta.len() });
    }
    let actual = sha256_file(&exe)?;
    if !actual.eq_ignore_ascii_case(&pkg.exe_sha256) {
        return Err(Error::HashMismatch { path: exe, expected: pkg.exe_sha256.clone(), actual });
    }
    platform::make_executable(&exe);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&exe).at(&exe)?.permissions().mode();
        if mode & 0o111 == 0 {
            return Err(Error::Archive { archive: PathBuf::from(&pkg.asset_name), reason: format!("{} is not executable after unpacking", pkg.exe_name) });
        }
    }
    Ok(())
}

fn extract_package(archive: &Path, dest: &Path, pkg: &Package, sink: &dyn Progress, budget: Option<&plinth_runtime::budget::Budget>) -> Result<()> {
    match pkg.kind {
        ArchiveKind::Zip => {
            extract::extract_zip(archive, dest, &|n| Some(PathBuf::from(n)), "unpack pi", sink, budget)?;
        }
        ArchiveKind::TarGz => {
            // The official Linux archive has one top-level `pi/` folder; strip it so the installed
            // layout matches the Windows archive (`pi` at the component root).
            extract::extract_tar_gz_flat(archive, dest, "unpack pi", sink, budget)?;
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

/// Publishes the completed staging folder at `target`. A real folder already at `target` is an
/// old, half-installed or corrupt copy of this component: it is parked under a hidden sibling
/// first, restored if publication fails, and removed only after the new folder is in place. A
/// link or a file at `target` is refused without following or replacing it.
fn publish(partial: &Path, target: &Path, sink: &dyn Progress) -> Result<()> {
    if sink.cancelled() {
        return Err(Error::Cancelled);
    }
    // Re-check the ancestors right before touching the target in case one was swapped to a link
    // while the archive was downloading/unpacking.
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
            if reparse::metadata_is_link(target, &meta) {
                return Err(Error::Unsupported(format!("{} is a link, not a Pi component folder; Plinth left it in place and did not follow it", target.display())));
            }
            if !meta.is_dir() {
                return Err(Error::Unsupported(format!("{} is a file, not a Pi component folder; Plinth left it in place", target.display())));
            }
            let backup = unique_backup(target)?;
            move_dir("move the damaged Pi component aside", target, &backup, sink)?;
            Some(backup)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(source) => return Err(Error::Io { path: target.to_path_buf(), source }),
    };
    match move_dir("move the Pi component into place", partial, target, sink) {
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
                    Err(Error::InstallNeedsRecovery { operation: "move the Pi component into place", destination: target.to_path_buf(), backup, os_error: os_error.or(rollback.raw_os_error), reason })
                }
            }
        }
    }
}

fn install_package(lib: &Library, pkg: &Package, sink: &dyn Progress, options: &InstallOptions) -> Result<PiStatus> {
    let _lock = lock_component(lib)?;
    let components = lib.root().join("components");
    let root = components.join(COMPONENT_ID);
    let version_dir = root.join(&pkg.version);
    // Refuse linked/junction ancestors before reading status, creating anything, downloading or moving.
    check_real_dir_if_exists(&components)?;
    check_real_dir_if_exists(&root)?;
    if check_real_dir_if_exists(&version_dir)? {
        // Recover only Plinth-owned private stages left by an interrupted install; never touch
        // user `.partial` paths or unowned entries.
        recover_abandoned_pi_stages(&version_dir);
    }
    let target = version_dir.join(pkg.platform);

    if healthy(&target, pkg)? {
        // A healthy component is a no-op. In particular, leave any user `<target>.partial`
        // directory or file alone: it is not ours to delete.
        return Ok(status_from(lib, pkg, target, true, "installed"));
    }
    if sink.cancelled() {
        return Err(Error::Cancelled);
    }

    ensure_real_dir(&components)?;
    ensure_real_dir(&root)?;
    ensure_real_dir(&version_dir)?;
    // A link or file at the target is refused before anything is downloaded or touched.
    let exists = is_real_dir(&target)?;
    if fs::symlink_metadata(&target).is_ok() && !exists {
        return Err(Error::Unsupported(format!("{} is a file, not a Pi component folder; Plinth left it in place", target.display())));
    }
    // A fresh hidden staging folder proves this attempt created it; a pre-existing
    // `<target>.partial` (file or directory) is never reused, overwritten or deleted.
    let stage = StagingDir::new(&version_dir, "pi-component")?;
    let stage_path = stage.path().to_path_buf();
    let owner_path = match create_stage_owner(&stage_path) {
        Ok(path) => path,
        Err(e) => {
            drop(stage);
            return Err(e);
        }
    };

    let result = (|| -> Result<()> {
        let archive = fetch_archive(lib, pkg, options, sink)?;
        verify_archive(&archive, pkg)?;
        if sink.cancelled() {
            return Err(Error::Cancelled);
        }
        let budget = lib.budget()?;
        extract_package(&archive, &stage_path, pkg, sink, budget.as_ref())?;
        if sink.cancelled() {
            return Err(Error::Cancelled);
        }
        verify_extracted(pkg, &stage_path)?;
        {
            let license_path = stage_path.join(LICENSE_FILE);
            let mut license = File::create(&license_path).at(&license_path)?;
            license.write_all(LICENSE_TEXT.as_bytes()).at(&license_path)?;
            license.flush().at(&license_path)?;
        }
        let receipt_path = stage_path.join(RECEIPT);
        let receipt = Receipt::for_package(pkg);
        fs::write(&receipt_path, serde_json::to_vec_pretty(&receipt).expect("json")).at(&receipt_path)?;
        if sink.cancelled() {
            return Err(Error::Cancelled);
        }
        publish(&stage_path, &target, sink)
    })();

    // `stage` stays armed until publication succeeds; on error its drop removes only the private
    // folder this attempt created. Keep the ownership sidecar if the folder could not be removed,
    // so a later install can recover it.
    if let Err(e) = result {
        drop(stage);
        if !stage_path.exists() {
            let _ = fs::remove_file(&owner_path);
        }
        return Err(e);
    }
    stage.disarm();
    let _ = fs::remove_file(&owner_path);

    // A completed install removes its verified archive; a cancelled/failed one keeps it so the next
    // attempt can reuse or resume it.
    let archive = lib.downloads_dir().join(&pkg.asset_name);
    if reparse::cache_file_kind(&archive) != reparse::CacheFileKind::Protected {
        let _ = fs::remove_file(&archive);
    }
    Ok(status_from(lib, pkg, target, true, "installed"))
}

/// Install the pinned Pi component for this host into `<library>/components/pi`. A healthy copy
/// makes this a no-op; a half-installed/corrupt copy is rebuilt; concurrent calls wait on the
/// component lock and the second one sees the first one's healthy installation.
pub fn install(lib: &Library, sink: &dyn Progress, options: &InstallOptions) -> Result<PiStatus> {
    let pkg = pinned_package().ok_or_else(|| Error::Unsupported("Pi v1.12.0 is available only as a Windows x64 or Linux x64 component".into()))?;
    install_package(lib, &pkg, sink, options)
}

/// Remove the Pi component's own folder (`<library>/components/pi`) and nothing else. Returns
/// whether anything was removed. A link or file at that fixed component path is refused rather
/// than followed or deleted.
pub fn uninstall(lib: &Library) -> Result<bool> {
    let _lock = lock_component(lib)?;
    let components = lib.root().join("components");
    match fs::symlink_metadata(&components) {
        Ok(meta) => {
            if reparse::metadata_is_link(&components, &meta) {
                return Err(Error::Unsupported(format!(
                    "{} is a link, not a Pi component folder; Plinth refused to remove anything through it",
                    components.display()
                )));
            }
            if !meta.is_dir() {
                return Ok(false);
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(source) => return Err(Error::Io { path: components, source }),
    }
    let root = component_root(lib);
    match fs::symlink_metadata(&root) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(source) => Err(Error::Io { path: root, source }),
        Ok(meta) => {
            if reparse::metadata_is_link(&root, &meta) {
                return Err(Error::Unsupported(format!("{} is a link, not a Pi component folder; Plinth left it in place and did not follow it", root.display())));
            }
            if !meta.is_dir() {
                return Err(Error::Unsupported(format!("{} is a file, not a Pi component folder; Plinth left it in place", root.display())));
            }
            // A version folder (or anything below it) that is a link/junction must not be traversed or
            // removed: refuse the whole uninstall and leave both the link and its target untouched.
            refuse_links_in_tree(&root)?;
            fsretry::remove_dir_all(&root).at(&root)?;
            Ok(true)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    const EXE_BYTES: &[u8] = b"#!/bin/sh\necho pi-test 1.12.0\n";

    fn sha256_bytes(bytes: &[u8]) -> String {
        use sha2::{Digest, Sha256};
        hex::encode(Sha256::digest(bytes))
    }

    fn make_zip(path: &Path, entries: &[(&str, &[u8])], modes: &[(&str, u32)]) {
        let mut w = zip::ZipWriter::new(File::create(path).unwrap());
        for (name, body) in entries {
            let mode = modes.iter().find(|(n, _)| *n == *name).map(|(_, m)| *m).unwrap_or(0o644);
            let opts = zip::write::SimpleFileOptions::default().unix_permissions(mode);
            w.start_file(*name, opts).unwrap();
            w.write_all(body).unwrap();
        }
        w.finish().unwrap();
    }

    fn make_tar_gz(path: &Path, entries: &[(&str, &[u8], u32)]) {
        let gz = flate2::write::GzEncoder::new(File::create(path).unwrap(), flate2::Compression::fast());
        let mut b = tar::Builder::new(gz);
        for (name, body, mode) in entries {
            let mut h = tar::Header::new_gnu();
            h.set_size(body.len() as u64);
            h.set_mode(*mode);
            // Raw header name: `append_data` refuses `..` in test archives before extraction can.
            let raw = name.as_bytes();
            h.as_gnu_mut().unwrap().name[..raw.len()].copy_from_slice(raw);
            h.set_cksum();
            b.append(&h, *body).unwrap();
        }
        b.into_inner().unwrap().finish().unwrap();
    }

    struct FixtureFile {
        bytes: Vec<u8>,
        path: PathBuf,
        _dir: tempfile::TempDir,
    }

    impl FixtureFile {
        fn new(name: &str, bytes: Vec<u8>) -> FixtureFile {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join(name);
            fs::write(&path, &bytes).unwrap();
            FixtureFile { bytes, path, _dir: dir }
        }
    }

    fn host_kind() -> ArchiveKind {
        if cfg!(windows) { ArchiveKind::Zip } else { ArchiveKind::TarGz }
    }

    fn host_exe_name() -> &'static str {
        if cfg!(windows) { WINDOWS_X64_EXE } else { LINUX_X64_EXE }
    }

    fn package_with(kind: ArchiveKind, archive: &[u8], exe: &[u8], exe_name: &str) -> Package {
        Package {
            version: assets::PI_VERSION.to_string(),
            platform: host_platform().unwrap_or(WINDOWS_X64_PLATFORM),
            kind,
            asset_name: if kind == ArchiveKind::Zip { "pi-windows-x64.zip".into() } else { "pi-linux-x64.tar.gz".into() },
            official_url: "https://example.invalid/pi-test".into(),
            size: archive.len() as u64,
            sha256: sha256_bytes(archive),
            exe_name: exe_name.into(),
            exe_size: exe.len() as u64,
            exe_sha256: sha256_bytes(exe),
        }
    }

    fn make_dir_link(link: &Path, target: &Path) -> bool {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
        #[cfg(windows)]
        {
            if std::os::windows::fs::symlink_dir(target, link).is_ok() {
                return true;
            }
            std::process::Command::new("cmd")
                .arg("/C")
                .arg("mklink")
                .arg("/J")
                .arg(link)
                .arg(target)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
        }
    }

    fn valid_fixture() -> (FixtureFile, Package) {
        let kind = host_kind();
        let exe_name = host_exe_name();
        let entries: Vec<(&str, &[u8])> = vec![(exe_name, EXE_BYTES), ("package.json", br#"{"name":"pi","version":"1.12.0"}"#)];
        let dir = tempfile::tempdir().unwrap();
        let archive_path = dir.path().join("archive");
        if kind == ArchiveKind::Zip {
            make_zip(&archive_path, &entries, &[(exe_name, 0o755)]);
        } else {
            let tar_entries: Vec<(String, Vec<u8>, u32)> = entries
                .iter()
                .map(|(n, b)| (format!("pi/{n}"), b.to_vec(), if *n == exe_name { 0o755 } else { 0o644 }))
                .collect();
            let refs: Vec<(&str, &[u8], u32)> = tar_entries.iter().map(|(n, b, m)| (n.as_str(), b.as_slice(), *m)).collect();
            make_tar_gz(&archive_path, &refs);
        }
        let bytes = fs::read(&archive_path).unwrap();
        fs::remove_dir_all(dir.path()).unwrap();
        let file = FixtureFile::new("archive", bytes);
        let pkg = package_with(kind, &file.bytes, EXE_BYTES, exe_name);
        (file, pkg)
    }

    struct FileDownloader {
        bytes: Vec<u8>,
        calls: AtomicUsize,
        on_write: Option<Box<dyn Fn() + Send + Sync>>,
    }

    impl Downloader for FileDownloader {
        fn download(&self, req: &DownloadRequest, sink: &dyn Progress) -> Result<()> {
            if sink.cancelled() {
                return Err(Error::Cancelled);
            }
            self.calls.fetch_add(1, Ordering::SeqCst);
            std::fs::create_dir_all(req.dest.parent().unwrap()).unwrap();
            std::fs::write(&req.dest, &self.bytes).unwrap();
            if let Some(hook) = &self.on_write {
                hook();
            }
            Ok(())
        }
    }

    fn downloader(bytes: Vec<u8>) -> Arc<FileDownloader> {
        Arc::new(FileDownloader { bytes, calls: AtomicUsize::new(0), on_write: None })
    }

    struct CancelSink(Arc<AtomicBool>);
    impl Progress for CancelSink {
        fn event(&self, _: crate::ProgressEvent) {}
        fn cancelled(&self) -> bool {
            self.0.load(Ordering::SeqCst)
        }
    }

    fn opts(dl: Arc<dyn Downloader>) -> InstallOptions {
        InstallOptions { downloader: Some(dl), mirrors: EngineMirrors::none(), proxy: None }
    }

    #[test]
    fn status_is_not_installed_on_an_empty_library_and_downloads_nothing() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let st = status(&lib);
        assert_eq!(st.state, "not_installed");
        assert!(!st.installed);
        assert_eq!(st.pinned_version, "1.12.0");
        assert_eq!(st.download_bytes, if cfg!(windows) { 62_104_500 } else { 59_087_655 });
        assert_eq!(st.asset.as_ref().unwrap().sha256.len(), 64);
        assert!(!t.path().join("lib").exists(), "status creates nothing");
    }

    #[test]
    fn hash_mismatch_is_refused_and_leaves_nothing_installed() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let (_f, pkg) = valid_fixture();
        let dl = downloader(vec![b'x'; pkg.size as usize]);
        let err = install_package(&lib, &pkg, &crate::NoProgress, &opts(dl)).unwrap_err();
        match err {
            Error::HashMismatch { expected, actual, .. } => {
                assert_eq!(expected, pkg.sha256);
                assert_ne!(actual, expected);
            }
            other => panic!("expected hash mismatch, got {other:?}"),
        }
        let st = status(&lib);
        assert!(!st.installed && st.exe.is_none() && st.version.is_none());
        assert!(!target_dir(&lib, &pkg).exists());
        assert!(!partial_dir_for(&target_dir(&lib, &pkg)).exists());
    }

    #[test]
    fn size_mismatch_is_refused_before_unpacking() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let (_f, pkg) = valid_fixture();
        let dl = downloader(vec![b'x'; 7]);
        let err = install_package(&lib, &pkg, &crate::NoProgress, &opts(dl)).unwrap_err();
        match err {
            Error::SizeMismatch { expected, actual, .. } => {
                assert_eq!(expected, pkg.size);
                assert_eq!(actual, 7);
            }
            other => panic!("expected size mismatch, got {other:?}"),
        }
        assert!(!target_dir(&lib, &pkg).exists());
    }

    fn escape_archive(kind: ArchiveKind) -> Vec<u8> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("escape");
        if kind == ArchiveKind::Zip {
            make_zip(&path, &[("../escape.txt", b"escape"), ("pi.exe", EXE_BYTES)], &[]);
        } else {
            make_tar_gz(&path, &[("pi/../escape.txt", b"escape", 0o644), ("pi/pi", EXE_BYTES, 0o755)]);
        }
        let bytes = fs::read(&path).unwrap();
        fs::remove_dir_all(dir.path()).unwrap();
        bytes
    }

    #[test]
    fn archive_path_escape_is_refused_for_zip_and_tar_gz() {
        for kind in [ArchiveKind::Zip, ArchiveKind::TarGz] {
            let t = tempfile::tempdir().unwrap();
            let lib = Library::new(t.path().join("lib"));
            let bytes = escape_archive(kind);
            let exe_name = if kind == ArchiveKind::Zip { WINDOWS_X64_EXE } else { LINUX_X64_EXE };
            let pkg = package_with(kind, &bytes, EXE_BYTES, exe_name);
            let dl = downloader(bytes);
            let err = install_package(&lib, &pkg, &crate::NoProgress, &opts(dl)).unwrap_err();
            assert!(matches!(err, Error::Archive { .. }), "{kind:?}: {err}");
            assert!(!t.path().join("lib").join("escape.txt").exists(), "{kind:?} escaped into library");
            assert!(!component_root(&lib).join("escape.txt").exists(), "{kind:?} escaped into components");
            assert!(!target_dir(&lib, &pkg).exists(), "{kind:?} published a refused archive");
            assert!(!partial_dir_for(&target_dir(&lib, &pkg)).exists(), "{kind:?} left staging behind");
        }
    }

    #[test]
    fn cancelled_install_keeps_preexisting_partial_cleans_its_stage_and_reinstall_succeeds() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let (_f, pkg) = valid_fixture();
        let bytes = fs::read(&_f.path).unwrap();
        let target = target_dir(&lib, &pkg);
        let partial = partial_dir_for(&target);
        // A user directory already sits at the old predictable staging name.
        fs::create_dir_all(partial.join("junk")).unwrap();
        fs::write(partial.join("junk/user-notes.bin"), b"half").unwrap();

        let cancelled = Arc::new(AtomicBool::new(false));
        let dl = Arc::new(FileDownloader {
            bytes: bytes.clone(),
            calls: AtomicUsize::new(0),
            on_write: {
                let c = cancelled.clone();
                Some(Box::new(move || c.store(true, Ordering::SeqCst)))
            },
        });
        let err = install_package(&lib, &pkg, &CancelSink(cancelled.clone()), &opts(dl)).unwrap_err();
        assert!(matches!(err, Error::Cancelled), "{err:?}");
        assert!(!target.exists(), "cancelled install published nothing");
        assert_eq!(fs::read(partial.join("junk/user-notes.bin")).unwrap(), b"half", "user partial directory is preserved");
        let leftovers: Vec<String> = fs::read_dir(target.parent().unwrap()).unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(".plinth-staging-"))
            .collect();
        assert!(leftovers.is_empty(), "this attempt's private staging folder was cleaned: {leftovers:?}");
        assert!(!status_for(&lib, &pkg).installed);

        let dl = downloader(bytes);
        let st = install_package(&lib, &pkg, &crate::NoProgress, &opts(dl)).unwrap();
        assert!(st.installed && st.state == "installed");
        assert_eq!(st.version.as_deref(), Some("1.12.0"));
        let exe = st.exe.unwrap();
        assert_eq!(exe, target.join(pkg.exe_name.as_str()));
        assert_eq!(fs::read(&exe).unwrap(), EXE_BYTES);
        assert_eq!(fs::read(target.join(LICENSE_FILE)).unwrap(), LICENSE_TEXT.as_bytes());
        let receipt: Receipt = serde_json::from_slice(&fs::read(target.join(RECEIPT)).unwrap()).unwrap();
        assert!(receipt.proves(&pkg));
        assert_eq!(fs::read(partial.join("junk/user-notes.bin")).unwrap(), b"half", "reinstall also leaves the user partial directory alone");
    }

    #[test]
    fn corrupt_installation_is_rebuilt_and_reported_uninstalled() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let (_f, pkg) = valid_fixture();
        let bytes = fs::read(&_f.path).unwrap();
        let st = install_package(&lib, &pkg, &crate::NoProgress, &opts(downloader(bytes.clone()))).unwrap();
        let exe = st.exe.unwrap();
        // Damage the installed executable: same name, wrong bytes.
        fs::write(&exe, b"damaged").unwrap();
        let st = status_for(&lib, &pkg);
        assert!(!st.installed);
        assert_eq!(st.state, "corrupt");
        assert!(st.exe.is_none() && st.version.is_none());

        // Reinstall repairs the folder from a fresh verified archive.
        let st = install_package(&lib, &pkg, &crate::NoProgress, &opts(downloader(bytes))).unwrap();
        assert!(st.installed);
        assert_eq!(fs::read(&st.exe.unwrap()).unwrap(), EXE_BYTES);
        assert!(status_for(&lib, &pkg).installed);
    }

    #[test]
    fn concurrent_installs_are_serialised_and_download_once() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("lib");
        let lib1 = Library::new(root.clone());
        let lib2 = Library::new(root);
        let (_f, pkg1) = valid_fixture();
        let bytes = fs::read(&_f.path).unwrap();
        let pkg2 = pkg1.clone();
        let dl = downloader(bytes);
        let dl1: Arc<dyn Downloader> = dl.clone();
        let dl2: Arc<dyn Downloader> = dl.clone();
        let b = std::sync::Barrier::new(3);
        let barrier = Arc::new(b);
        let (b1, b2) = (barrier.clone(), barrier.clone());
        let h1 = std::thread::spawn(move || {
            b1.wait();
            install_package(&lib1, &pkg1, &crate::NoProgress, &opts(dl1))
        });
        let h2 = std::thread::spawn(move || {
            b2.wait();
            install_package(&lib2, &pkg2, &crate::NoProgress, &opts(dl2))
        });
        barrier.wait();
        let s1 = h1.join().unwrap().unwrap();
        let s2 = h2.join().unwrap().unwrap();
        assert!(s1.installed && s2.installed);
        assert_eq!(s1.exe, s2.exe);
        assert_eq!(dl.calls.load(Ordering::SeqCst), 1, "the second install saw the healthy folder and downloaded nothing");
    }

    #[test]
    fn uninstall_removes_only_the_pi_component_folder() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let (_f, pkg) = valid_fixture();
        let bytes = fs::read(&_f.path).unwrap();
        install_package(&lib, &pkg, &crate::NoProgress, &opts(downloader(bytes))).unwrap();
        let keep_dir = lib.root().join("components/other");
        fs::create_dir_all(&keep_dir).unwrap();
        fs::write(keep_dir.join("keep.txt"), b"keep").unwrap();
        fs::write(lib.root().join("components/keep.txt"), b"keep").unwrap();
        fs::create_dir_all(lib.downloads_dir()).unwrap();
        fs::write(lib.downloads_dir().join("keep.bin"), b"keep").unwrap();
        assert!(status_for(&lib, &pkg).installed);

        assert!(uninstall(&lib).unwrap());
        assert!(!component_root(&lib).exists());
        assert_eq!(fs::read(keep_dir.join("keep.txt")).unwrap(), b"keep");
        assert_eq!(fs::read(lib.root().join("components/keep.txt")).unwrap(), b"keep");
        assert_eq!(fs::read(lib.downloads_dir().join("keep.bin")).unwrap(), b"keep");
        let st = status_for(&lib, &pkg);
        assert!(!st.installed);
        assert_eq!(st.state, "not_installed");
        assert!(!uninstall(&lib).unwrap(), "a second uninstall is a no-op");
    }

    #[test]
    fn linux_archive_keeps_the_executable_bit_and_path() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let path = t.path().join("linux.tar.gz");
        make_tar_gz(&path, &[("pi/pi", EXE_BYTES, 0o755), ("pi/package.json", b"{}", 0o644)]);
        let bytes = fs::read(&path).unwrap();
        let pkg = package_with(ArchiveKind::TarGz, &bytes, EXE_BYTES, LINUX_X64_EXE);
        let st = install_package(&lib, &pkg, &crate::NoProgress, &opts(downloader(bytes))).unwrap();
        let exe = st.exe.unwrap();
        assert_eq!(exe.file_name().unwrap(), "pi");
        assert_eq!(fs::read(&exe).unwrap(), EXE_BYTES);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&exe).unwrap().permissions().mode();
            assert_ne!(mode & 0o100, 0, "owner execute bit kept: {mode:o}");
        }
    }

    #[test]
    fn library_move_keeps_the_pi_component_installed() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("lib");
        let lib = Library::new(&src);
        let (_f, pkg) = valid_fixture();
        let bytes = fs::read(&_f.path).unwrap();
        let installed = install_package(&lib, &pkg, &crate::NoProgress, &opts(downloader(bytes))).unwrap();
        let old_exe = installed.exe.unwrap();
        assert!(old_exe.starts_with(&src));
        let target = t.path().join("moved");
        let plan = plinth_runtime::library::plan_move(&src, &target).unwrap();
        assert!(plan.dirs.iter().any(|d| d == "components"), "migration takes components: {:?}", plan.dirs);
        plinth_runtime::library::move_library(&plan, &plinth_runtime::library::CollectMoveSink::default(), &plinth_runtime::library::CancelToken::default()).unwrap();
        let moved_lib = Library::new(&target);
        let st = status_for(&moved_lib, &pkg);
        assert!(st.installed, "Pi still reports installed at the new library root: {st:?}");
        let exe = st.exe.unwrap();
        assert!(exe.starts_with(&target) && exe.is_file());
        assert_eq!(fs::read(&exe).unwrap(), EXE_BYTES);
        assert_eq!(fs::read(target.join("components/pi/1.12.0").join(pkg.platform).join(LICENSE_FILE)).unwrap(), LICENSE_TEXT.as_bytes());
        assert!(!src.join("components").exists(), "the same-volume move renamed components out of the old root");
    }

    #[cfg(unix)]
    #[test]
    fn lost_execute_permission_is_corrupt_and_reinstall_repairs_it() {
        use std::os::unix::fs::PermissionsExt;
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let (_f, pkg) = valid_fixture();
        let bytes = fs::read(&_f.path).unwrap();
        let st = install_package(&lib, &pkg, &crate::NoProgress, &opts(downloader(bytes.clone()))).unwrap();
        let exe = st.exe.unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o644)).unwrap();
        let st = status_for(&lib, &pkg);
        assert!(!st.installed, "missing execute bit is a corrupt installation");
        assert_eq!(st.state, "corrupt");
        assert_eq!(installed_exe_for(&lib, &pkg), None);

        let repaired = install_package(&lib, &pkg, &crate::NoProgress, &opts(downloader(bytes))).unwrap();
        assert!(repaired.installed);
        let exe = repaired.exe.unwrap();
        assert_ne!(fs::metadata(&exe).unwrap().permissions().mode() & 0o100, 0, "reinstall restores execute permission");
        assert!(status_for(&lib, &pkg).installed);
    }

    #[cfg(unix)]
    fn installed_exe_for(lib: &Library, pkg: &Package) -> Option<PathBuf> {
        let dir = target_dir(lib, pkg);
        healthy(&dir, pkg).ok().filter(|ok| *ok).map(|_| dir.join(&pkg.exe_name))
    }

    #[test]
    fn links_at_the_component_root_or_version_folder_are_refused_by_install_and_uninstall() {
        for (label, at_version) in [("components/pi", false), ("version folder", true)] {
            let t = tempfile::tempdir().unwrap();
            let lib = Library::new(t.path().join("lib"));
            let (_f, pkg) = valid_fixture();
            let bytes = fs::read(&_f.path).unwrap();
            let outside = t.path().join("outside");
            fs::create_dir_all(&outside).unwrap();
            fs::write(outside.join("canary.txt"), b"keep").unwrap();
            let components = lib.root().join("components");
            fs::create_dir_all(&components).unwrap();
            let link = if at_version {
                fs::create_dir_all(components.join(COMPONENT_ID)).unwrap();
                components.join(COMPONENT_ID).join(&pkg.version)
            } else {
                components.join(COMPONENT_ID)
            };
            if !make_dir_link(&link, &outside) {
                eprintln!("skipping {label}: this system could not make a directory link");
                continue;
            }

            let err = install_package(&lib, &pkg, &crate::NoProgress, &opts(downloader(bytes))).unwrap_err();
            assert!(err.to_string().to_lowercase().contains("link"), "{label}: install refused a link, got {err}");
            assert_eq!(fs::read(outside.join("canary.txt")).unwrap(), b"keep", "{label}: outside folder untouched by install");
            assert!(!outside.join(&pkg.version).exists(), "{label}: no version folder created outside the library");
            assert!(!outside.join(pkg.platform).exists(), "{label}: no component installed outside the library");
            assert!(!outside.join(RECEIPT).exists() && !outside.join(LICENSE_FILE).exists(), "{label}: nothing written outside");

            let err = uninstall(&lib).unwrap_err();
            assert!(err.to_string().to_lowercase().contains("link"), "{label}: uninstall refused a link, got {err}");
            assert_eq!(fs::read(outside.join("canary.txt")).unwrap(), b"keep", "{label}: outside folder untouched by uninstall");
            let meta = fs::symlink_metadata(&link).unwrap();
            assert!(reparse::metadata_is_link(&link, &meta), "{label}: the link itself was not deleted");
            let st = status_for(&lib, &pkg);
            assert!(!st.installed, "{label}: status does not report an installation through a link");
        }
    }

    #[test]
    fn a_link_at_the_component_target_is_refused_and_not_followed() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let (_f, pkg) = valid_fixture();
        let bytes = fs::read(&_f.path).unwrap();
        let target = target_dir(&lib, &pkg);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        // A real directory holding a canary next to a symlinked target (or junction on Windows).
        let outside = t.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("canary.txt"), b"keep").unwrap();
        if !make_dir_link(&target, &outside) {
            eprintln!("skipping: this system could not make a directory link");
            return;
        }
        let err = install_package(&lib, &pkg, &crate::NoProgress, &opts(downloader(bytes))).unwrap_err();
        assert!(err.to_string().contains("link"), "{err}");
        assert_eq!(fs::read(outside.join("canary.txt")).unwrap(), b"keep");
        assert_eq!(status_for(&lib, &pkg).state, "corrupt");
    }

    #[test]
    fn preexisting_partial_directory_and_file_are_never_deleted_by_install() {
        // Fresh install with a user directory at the old predictable `<target>.partial` path.
        {
            let t = tempfile::tempdir().unwrap();
            let lib = Library::new(t.path().join("lib"));
            let (_f, pkg) = valid_fixture();
            let bytes = fs::read(&_f.path).unwrap();
            let target = target_dir(&lib, &pkg);
            let partial = partial_dir_for(&target);
            fs::create_dir_all(&partial).unwrap();
            fs::write(partial.join("user-notes.txt"), b"keep my notes").unwrap();
            let st = install_package(&lib, &pkg, &crate::NoProgress, &opts(downloader(bytes))).unwrap();
            assert!(st.installed && st.state == "installed");
            assert_eq!(fs::read(partial.join("user-notes.txt")).unwrap(), b"keep my notes", "fresh install must not delete the user's partial directory");
            assert!(target.join(RECEIPT).is_file());
        }
        // Fresh install with a user file at the old predictable `<target>.partial` path.
        {
            let t = tempfile::tempdir().unwrap();
            let lib = Library::new(t.path().join("lib"));
            let (_f, pkg) = valid_fixture();
            let bytes = fs::read(&_f.path).unwrap();
            let target = target_dir(&lib, &pkg);
            let partial = partial_dir_for(&target);
            fs::create_dir_all(partial.parent().unwrap()).unwrap();
            fs::write(&partial, b"user partial file").unwrap();
            let st = install_package(&lib, &pkg, &crate::NoProgress, &opts(downloader(bytes))).unwrap();
            assert!(st.installed && st.state == "installed");
            assert_eq!(fs::read(&partial).unwrap(), b"user partial file", "fresh install must not replace the user's partial file");
        }
    }

    #[test]
    fn a_healthy_component_keeps_a_preexisting_user_partial_directory() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let (_f, pkg) = valid_fixture();
        let bytes = fs::read(&_f.path).unwrap();
        let st = install_package(&lib, &pkg, &crate::NoProgress, &opts(downloader(bytes))).unwrap();
        assert!(st.installed);
        let partial = partial_dir_for(&target_dir(&lib, &pkg));
        fs::create_dir_all(&partial).unwrap();
        fs::write(partial.join("user-notes.txt"), b"still mine").unwrap();
        let st = install_package(&lib, &pkg, &crate::NoProgress, &opts(downloader(Vec::new()))).unwrap();
        assert!(st.installed, "a healthy component is a no-op");
        assert_eq!(fs::read(partial.join("user-notes.txt")).unwrap(), b"still mine", "healthy cleanup must not delete the user directory");
    }

    #[test]
    fn failed_install_keeps_the_user_partial_and_cleans_only_its_own_private_stage() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let (_f, pkg) = valid_fixture();
        let target = target_dir(&lib, &pkg);
        let partial = partial_dir_for(&target);
        fs::create_dir_all(&partial).unwrap();
        fs::write(partial.join("user-notes.txt"), b"keep on failure").unwrap();
        // Wrong bytes fail archive verification after the private stage was created.
        let bad = downloader(vec![b'x'; pkg.size as usize]);
        let err = install_package(&lib, &pkg, &crate::NoProgress, &opts(bad)).unwrap_err();
        assert!(matches!(err, Error::HashMismatch { .. }), "{err:?}");
        assert_eq!(fs::read(partial.join("user-notes.txt")).unwrap(), b"keep on failure", "a failed install must not delete the user's partial directory");
        assert!(!target.exists(), "nothing was published");
        let leftovers: Vec<String> = fs::read_dir(target.parent().unwrap()).unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(".plinth-staging-"))
            .collect();
        assert!(leftovers.is_empty(), "this run's private staging folder must be removed: {leftovers:?}");
    }

    #[test]
    fn abandoned_owned_pi_stage_is_reclaimed_on_retry_while_user_paths_stay() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let (_f, pkg) = valid_fixture();
        let bytes = fs::read(&_f.path).unwrap();
        let target = target_dir(&lib, &pkg);
        let version_dir = target.parent().unwrap().to_path_buf();
        fs::create_dir_all(&version_dir).unwrap();
        let partial = partial_dir_for(&target);
        fs::create_dir_all(&partial).unwrap();
        fs::write(partial.join("user-notes.txt"), b"keep my notes").unwrap();
        let abandoned = version_dir.join(format!("{STAGE_PREFIX}1-abc-0"));
        fs::create_dir_all(&abandoned).unwrap();
        fs::write(abandoned.join("half-extracted.bin"), b"junk").unwrap();
        let abandoned_owner = stage_owner_path(&abandoned);
        fs::write(&abandoned_owner, STAGE_OWNER_TEXT).unwrap();
        let unowned = version_dir.join(format!("{STAGE_PREFIX}unowned"));
        fs::create_dir_all(&unowned).unwrap();
        fs::write(unowned.join("note.txt"), b"not ours").unwrap();

        let st = install_package(&lib, &pkg, &crate::NoProgress, &opts(downloader(bytes))).unwrap();
        assert!(st.installed && st.state == "installed");
        assert!(!abandoned.exists() && !abandoned_owner.exists(), "owned abandoned stage reclaimed");
        assert_eq!(fs::read(partial.join("user-notes.txt")).unwrap(), b"keep my notes", "user partial preserved");
        assert_eq!(fs::read(unowned.join("note.txt")).unwrap(), b"not ours", "unowned similar name preserved");

        // A healthy reinstall also reclaims an owned abandoned stage left after interruption.
        let abandoned2 = version_dir.join(format!("{STAGE_PREFIX}2-abc-0"));
        fs::create_dir_all(&abandoned2).unwrap();
        fs::write(abandoned2.join("junk.bin"), b"junk").unwrap();
        let owner2 = stage_owner_path(&abandoned2);
        fs::write(&owner2, STAGE_OWNER_TEXT).unwrap();
        let st = install_package(&lib, &pkg, &crate::NoProgress, &opts(downloader(Vec::new()))).unwrap();
        assert!(st.installed);
        assert!(!abandoned2.exists() && !owner2.exists(), "healthy install reclaims owned abandoned stage");
        assert_eq!(fs::read(partial.join("user-notes.txt")).unwrap(), b"keep my notes", "user partial still preserved");
    }

    #[test]
    fn the_license_text_is_the_official_mit_license() {
        // Checkouts on Windows may rewrite the include file to CRLF; the license words are the same.
        let text = LICENSE_TEXT.replace("\r\n", "\n");
        assert!(text.starts_with("MIT License\n\nCopyright (c) 2026 Earendil Inc.\n"));
        assert!(text.contains("Permission is hereby granted, free of charge"));
        assert!(text.len() > 1000);
    }

    /// Explicit real-network verification (not run by CI): downloads both official v1.12.0
    /// archives through the real downloader, installs each through the same code path, checks the
    /// pinned sizes/SHA-256 values and the executable inside each archive, and runs `pi --version`
    /// for the host package. Run with:
    /// `cargo test -p plinth-engines --lib pi_component::tests::live_official_packages -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_official_packages_download_verify_and_install() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let windows = package_from_asset(
            ArchiveKind::Zip,
            assets::PI_WINDOWS_X64,
            WINDOWS_X64_EXE,
            WINDOWS_X64_EXE_SIZE,
            WINDOWS_X64_EXE_SHA256,
            WINDOWS_X64_PLATFORM,
        );
        let linux = package_from_asset(
            ArchiveKind::TarGz,
            assets::PI_LINUX_X64,
            LINUX_X64_EXE,
            LINUX_X64_EXE_SIZE,
            LINUX_X64_EXE_SHA256,
            LINUX_X64_PLATFORM,
        );
        let opts = InstallOptions { downloader: None, mirrors: EngineMirrors::defaults().honouring_no_mirror(), proxy: None };
        for pkg in [&windows, &linux] {
            let st = install_package(&lib, pkg, &crate::NoProgress, &opts).unwrap();
            assert!(st.installed, "{} not installed: {st:?}", pkg.platform);
            assert_eq!(st.version.as_deref(), Some(assets::PI_VERSION));
            let exe = st.exe.unwrap();
            assert_eq!(exe.file_name().unwrap().to_string_lossy(), pkg.exe_name);
            assert_eq!(fs::metadata(&exe).unwrap().len(), pkg.exe_size);
            println!("{} archive {} bytes sha256 {} -> exe {} ({} bytes)", pkg.platform, pkg.size, pkg.sha256, exe.display(), pkg.exe_size);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = fs::metadata(&exe).unwrap().permissions().mode();
                assert_ne!(mode & 0o111, 0, "{} executable mode {mode:o}", pkg.platform);
                println!("{} exe mode {:o}", pkg.platform, mode & 0o777);
            }
            if (cfg!(windows) && pkg.platform == WINDOWS_X64_PLATFORM) || (cfg!(target_os = "linux") && pkg.platform == LINUX_X64_PLATFORM) {
                let out = std::process::Command::new(&exe).arg("--version").output().unwrap();
                println!("{} --version -> status {:?}, stdout {:?}, stderr {:?}", exe.display(), out.status, String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
                assert!(out.status.success(), "{} --version failed", exe.display());
                assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), assets::PI_VERSION);
            }
        }
    }

    #[test]
    fn local_pi_version_lines_are_parsed_and_compared_to_the_minimum() {
        assert_eq!(parse_local_version("1.10.0"), Some("1.10.0".into()));
        assert_eq!(parse_local_version("pi v1.12.3"), Some("1.12.3".into()));
        assert_eq!(parse_local_version("0.66.1 (linux)"), Some("0.66.1".into()));
        assert_eq!(parse_local_version("unknown"), None);
        assert_eq!(parse_local_version(""), None);
        assert!(local_version_at_least("1.10.0", LOCAL_MIN_VERSION));
        assert!(local_version_at_least("1.12.0", LOCAL_MIN_VERSION));
        assert!(local_version_at_least("1.10", "1.10.0"));
        assert!(!local_version_at_least("1.9.9", LOCAL_MIN_VERSION));
        assert!(!local_version_at_least("1.7.0", LOCAL_MIN_VERSION));
        assert!(!local_version_at_least("2.0.0", "10.0.0"));
    }

    #[test]
    fn a_local_pi_shim_resolves_the_package_entry_and_reads_the_version() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        let pkg = root.join("node_modules").join("@earendil-works").join("pi-coding-agent");
        let dist = pkg.join("dist");
        fs::create_dir_all(&dist).unwrap();
        fs::write(pkg.join("package.json"), r#"{"name":"@earendil-works/pi-coding-agent","version":"1.10.0","bin":{"pi":"dist/cli.js"}}"#).unwrap();
        fs::write(dist.join("cli.js"), "console.log('1.10.0')\n").unwrap();

        #[cfg(windows)]
        {
            if find_on_path("node").is_none() {
                eprintln!("skipping local pi shim test: node is not on PATH");
                return;
            }
            let shim = root.join("pi.cmd");
            fs::write(&shim, "@echo off\r\n").unwrap();
            let local = inspect_local_pi(&shim);
            assert_eq!(local.path, shim);
            assert_eq!(local.version.as_deref(), Some("1.10.0"));
            assert!(local.compatible, "{local:?}");
            assert_eq!(local.reason, None);
            assert_eq!(local.prefix.len(), 1);
            assert_eq!(Path::new(&local.prefix[0]), dist.join("cli.js"));

            // An older npm package is reported with its version and not launched.
            let old = tempfile::tempdir().unwrap();
            let old_pkg = old.path().join("node_modules").join("@earendil-works").join("pi-coding-agent");
            fs::create_dir_all(old_pkg.join("dist")).unwrap();
            fs::write(old_pkg.join("package.json"), r#"{"name":"@earendil-works/pi-coding-agent","version":"1.7.0","bin":"dist/cli.js"}"#).unwrap();
            fs::write(old_pkg.join("dist/cli.js"), "console.log('1.7.0')\n").unwrap();
            let old_shim = old.path().join("pi.cmd");
            fs::write(&old_shim, "@echo off\r\n").unwrap();
            let old_local = inspect_local_pi(&old_shim);
            assert_eq!(old_local.version.as_deref(), Some("1.7.0"));
            assert!(!old_local.compatible);
            assert_eq!(old_local.reason, Some("too_old"));

            // A shim with no package or launcher beside it is not runnable.
            let empty = tempfile::tempdir().unwrap();
            let empty_shim = empty.path().join("pi.cmd");
            fs::write(&empty_shim, "@echo off\r\n").unwrap();
            let missing = inspect_local_pi(&empty_shim);
            assert!(!missing.compatible);
            assert_eq!(missing.reason, Some("entry_missing"));
            assert_eq!(missing.version, None);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let bin = root.join("pi");
            fs::write(&bin, "#!/bin/sh\necho 1.10.0\n").unwrap();
            fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
            let local = inspect_local_pi(&bin);
            assert_eq!(local.version.as_deref(), Some("1.10.0"));
            assert!(local.compatible, "{local:?}");
            assert_eq!(local.program, bin);
            assert!(local.prefix.is_empty());
            let old = root.join("pi-old");
            fs::write(&old, "#!/bin/sh\necho 1.7.0\n").unwrap();
            fs::set_permissions(&old, fs::Permissions::from_mode(0o755)).unwrap();
            let old_local = inspect_local_pi(&old);
            assert_eq!(old_local.version.as_deref(), Some("1.7.0"));
            assert!(!old_local.compatible);
            assert_eq!(old_local.reason, Some("too_old"));
        }
    }

    #[test]
    fn every_asset_pin_is_an_exact_official_v1_12_0_url() {
        for (asset, phrase) in [
            (assets::PI_WINDOWS_X64, "pi-windows-x64.zip"),
            (assets::PI_LINUX_X64, "pi-linux-x64.tar.gz"),
        ] {
            assert!(asset.url.starts_with("https://github.com/earendil-works/pi/releases/download/v1.12.0/"));
            assert!(asset.url.ends_with(phrase));
            assert_eq!(asset.name, phrase);
            assert_eq!(asset.sha256.len(), 64);
            assert!(asset.size > 50_000_000);
        }
        assert_eq!(assets::PI_VERSION, "1.12.0");
    }

}
