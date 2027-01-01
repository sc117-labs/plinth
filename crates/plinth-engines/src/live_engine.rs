//! Plinth Live engine component.
//!
//! The engine is the Windows x64 release of `sc117-labs/plinth-live-engine`
//! (`v0.1.1`, multi-arch Turing through Blackwell), pinned here by exact URL, byte size and SHA-256. Installing it reuses the
//! existing engine downloader (configured GitHub mirrors first, proxy, progress, cancellation
//! and resumable `.part`/`.part.json` state), checks the archive bytes against the pin again,
//! extracts through [`crate::extract`] (no absolute paths, `..` or links), verifies the two
//! engine executables, and publishes a complete folder atomically:
//!
//! * final folder: `<library>/components/live-engine/<version>/<platform>/` (the engine
//!   executables sit at its root, beside `licenses/`)
//! * staging folder: `<final>.partial` (removed on failure/cancel)
//! * receipt: `<final>/component.json`, written last
//!
//! A healthy installation is reused; concurrent installs are serialised by one library lock
//! file. The archive is kept while an install is cancelled or fails so the next attempt resumes.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use plinth_runtime::filelock::FileIdentity;
use plinth_runtime::hardware::{GpuVendor, HardwareProfile};
use serde::{Deserialize, Serialize};

use crate::adapter::{Progress, ProgressEvent};
use crate::download::{sha256_file, DownloadRequest, Downloader, RuntimeDownloader};
use crate::error::{Error, IoContext, Result};
use crate::extract;
use crate::fsretry;
use crate::library::{utc_iso, Library};
use crate::mirrors::EngineMirrors;
use crate::platform;
use crate::reparse;

pub const COMPONENT_ID: &str = "live-engine";
pub const RECEIPT: &str = "component.json";
pub const VERSION: &str = "0.1.1";
pub const TAG: &str = "v0.1.1";
pub const REPO: &str = "sc117-labs/plinth-live-engine";

/// The exact release asset that passed the latest real-GPU smoke test (and the integrated
/// desktop smoke), pinned by name, size and SHA-256. Never read a version or checksum from the
/// network: the downloader only uses the bytes available at this address and checks the pin.
pub const ASSET_NAME: &str = "plinth-live-engine-windows-x64-cuda13.4-sm75-sm80-sm86-sm89-sm120.zip";
pub const ASSET_URL: &str = "https://github.com/sc117-labs/plinth-live-engine/releases/download/v0.1.1/plinth-live-engine-windows-x64-cuda13.4-sm75-sm80-sm86-sm89-sm120.zip";
pub const ASSET_SIZE: u64 = 784_559_643;
pub const ASSET_SHA256: &str = "02f44374888689236f72e1cf7d3ca378d63872cb4ecdc8b3d3c49718874fa798";

/// Total unpacked size of the pinned archive (sum of the 55 file entries), used for the
/// pre-download free-space check together with the archive size and the downloader reserve.
pub const UNPACKED_BYTES: u64 = 1_153_170_073;

pub const WINDOWS_X64_PLATFORM: &str = "windows-x64";

pub const SERVER_EXE: &str = "llama-omni-server.exe";
pub const SERVER_EXE_SIZE: u64 = 1_130_496;
pub const SERVER_EXE_SHA256: &str = "429a1dcef801a08a76653c43e25437a6a52604525b30004f81fd559d24ba2e67";
pub const POLY_EXE: &str = "strata-poly.exe";
pub const POLY_EXE_SIZE: u64 = 358_277_632;
pub const POLY_EXE_SHA256: &str = "7041abb3d8bc877059d543c095b351eed06a81755074ef1dd4fd1a48533e6553";

const LOCK_FILE: &str = "live-engine.lock";
const LOCK_DIR: &str = ".locks";

/// Why the pinned engine cannot run on this PC, or `None` when it can; and whether the card is one
/// the bundled kernels were actually tested on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Support {
    pub supported: bool,
    /// One short machine-readable reason: `unsupported_os` or `unsupported_gpu`.
    pub reason: Option<&'static str>,
    /// One short machine-readable warning when the card can run the bundle but was not tested on it
    /// here: `untested_gpu`. A warning only: download and start stay available.
    pub warning: Option<&'static str>,
}

fn parse_cc(raw: Option<&str>) -> Option<(u32, u32)> {
    let (major, minor) = raw?.trim().split_once('.')?;
    Some((major.trim().parse().ok()?, minor.trim().parse().ok()?))
}

/// The bundled SASS/PTX covers Turing (sm_75), Ampere/Ada (sm_80, sm_86, sm_89) and Blackwell
/// (sm_120/sm_120a). CUDA binary compatibility lets an sm_80 cubin run on any 8.x card and the
/// sm_120 cubin on 12.x; a 7.x card must be 7.5. CUDA 13 itself cannot target Pascal or older
/// (or Volta sm_70), so those cards are structurally impossible for this bundle.
fn runs_bundled_kernels((major, minor): (u32, u32)) -> bool {
    (major == 7 && minor == 5) || major == 8 || major == 12
}

/// True when a card name, on a probe that could not read the compute capability, is clearly older
/// than Turing and therefore cannot run this bundle.
fn looks_pre_turing(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    ["GTX 10", "GTX 9", "GTX 7", "GT 10", "GT 9", "P100", "P40", "P4", "V100", "TITAN V", "TITAN X", "QUADRO P", "QUADRO V", "TESLA P", "TESLA V", "TESLA K", "MX", "K80", "K40", "K20"]
        .iter()
        .any(|old| name.contains(old))
}

/// The release supports Windows x64 on NVIDIA cards whose compute capability is covered by the
/// bundled kernels: Turing (sm_75), Ampere/Ada (sm_80, sm_86, sm_89) and Blackwell (sm_120). The
/// only card the bundle was tested on is sm_89 (RTX 40); every other supported card downloads and
/// starts with one short "not tested on this card" warning. Only an operating system other than
/// Windows x64, a non-NVIDIA GPU, no real GPU, or a card older than Turing (structurally
/// impossible: CUDA 13 cannot target it and the bundle has no kernels for it) is refused.
pub fn support(hw: &HardwareProfile) -> Support {
    if !cfg!(all(windows, target_arch = "x86_64")) {
        return Support { supported: false, reason: Some("unsupported_os"), warning: None };
    }
    // The managed hybrid stack always runs on GPU0 (the first real card), so only that card decides support.
    let Some(gpu) = hw.gpus.iter().find(|g| !g.virtual_display) else {
        return Support { supported: false, reason: Some("unsupported_gpu"), warning: None };
    };
    if gpu.vendor != GpuVendor::Nvidia {
        return Support { supported: false, reason: Some("unsupported_gpu"), warning: None };
    }
    match parse_cc(gpu.compute_capability.as_deref()) {
        Some(cc) if !runs_bundled_kernels(cc) => Support { supported: false, reason: Some("unsupported_gpu"), warning: None },
        Some((8, 9)) => Support { supported: true, reason: None, warning: None },
        Some(_) => Support { supported: true, reason: None, warning: Some("untested_gpu") },
        None if looks_pre_turing(&gpu.name) => Support { supported: false, reason: Some("unsupported_gpu"), warning: None },
        // The probe could not read the compute capability and the name is not known to be older:
        // nothing structural rules the card out, so let the person try with the same warning.
        None => Support { supported: true, reason: None, warning: Some("untested_gpu") },
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct AssetInfo {
    pub name: String,
    pub url: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct LiveEngineStatus {
    /// True only when a complete installation is present (the pinned engine folder or a dev folder
    /// is merged in by the desktop layer).
    pub installed: bool,
    /// Whether this PC/OS can run the pinned release at all.
    pub supported: bool,
    /// `installed`, `not_installed`, `incomplete`, `corrupt` or `unsupported`.
    pub state: String,
    pub pinned_version: String,
    pub version: Option<String>,
    /// Folder the component is (or would be) installed into.
    pub dir: PathBuf,
    pub component_dir: PathBuf,
    pub platform: Option<&'static str>,
    pub license: Option<PathBuf>,
    pub download_bytes: u64,
    pub asset: AssetInfo,
    /// Short reason when `supported` is false.
    pub reason: Option<&'static str>,
    /// Short warning when the card is supported but was not tested on this bundle (`untested_gpu`).
    pub warning: Option<&'static str>,
}

fn asset_info() -> AssetInfo {
    AssetInfo { name: ASSET_NAME.to_string(), url: ASSET_URL.to_string(), size: ASSET_SIZE, sha256: ASSET_SHA256.to_string() }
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
    tag: String,
    platform: String,
    asset: ReceiptAsset,
    server_exe: String,
    server_size: u64,
    server_sha256: String,
    poly_exe: String,
    poly_size: u64,
    poly_sha256: String,
    installed_at: String,
}

impl Receipt {
    fn expected() -> Receipt {
        Receipt {
            schema: 1,
            component: COMPONENT_ID.into(),
            version: VERSION.into(),
            tag: TAG.into(),
            platform: WINDOWS_X64_PLATFORM.into(),
            asset: ReceiptAsset { name: ASSET_NAME.into(), size: ASSET_SIZE, sha256: ASSET_SHA256.into() },
            server_exe: SERVER_EXE.into(),
            server_size: SERVER_EXE_SIZE,
            server_sha256: SERVER_EXE_SHA256.into(),
            poly_exe: POLY_EXE.into(),
            poly_size: POLY_EXE_SIZE,
            poly_sha256: POLY_EXE_SHA256.into(),
            installed_at: String::new(),
        }
    }

    fn proves(&self) -> bool {
        let want = Receipt::expected();
        self.schema == want.schema
            && self.component == want.component
            && self.version == want.version
            && self.tag == want.tag
            && self.platform == want.platform
            && self.asset == want.asset
            && self.server_exe == want.server_exe
            && self.server_size == want.server_size
            && self.server_sha256 == want.server_sha256
            && self.poly_exe == want.poly_exe
            && self.poly_size == want.poly_size
            && self.poly_sha256 == want.poly_sha256
    }
}

/// `<library>/components/live-engine`: the component's own root.
pub fn component_root(lib: &Library) -> PathBuf {
    lib.root().join("components").join(COMPONENT_ID)
}

/// Where the pinned version installs for Windows x64. Empty until installed.
pub fn target_dir(lib: &Library) -> PathBuf {
    component_root(lib).join(VERSION).join(WINDOWS_X64_PLATFORM)
}

fn partial_dir_for(target: &Path) -> PathBuf {
    PathBuf::from(format!("{}.partial", target.display()))
}

fn status_from(dir: PathBuf, installed: bool, state: &str, support: &Support) -> LiveEngineStatus {
    let license = installed.then(|| dir.join("licenses").join("Plinth-Live-Engine-LICENSE.txt"));
    LiveEngineStatus {
        installed,
        supported: support.supported,
        state: if !support.supported && !installed { "unsupported".into() } else { state.to_string() },
        pinned_version: VERSION.to_string(),
        version: installed.then(|| VERSION.to_string()),
        dir,
        component_dir: PathBuf::new(),
        platform: support.supported.then_some(WINDOWS_X64_PLATFORM),
        license,
        download_bytes: if support.supported { ASSET_SIZE } else { 0 },
        asset: asset_info(),
        reason: support.reason,
        warning: support.warning,
    }
}

fn installed_status(lib: &Library) -> LiveEngineStatus {
    let dir = target_dir(lib);
    let sup = Support { supported: true, reason: None, warning: None };
    let mut st = status_from(dir, true, "installed", &sup);
    st.component_dir = component_root(lib);
    st
}

fn is_real_dir(path: &Path) -> std::result::Result<bool, Error> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if reparse::metadata_is_link(path, &meta) {
                return Err(Error::Unsupported(format!("{} is a link, not the Live engine folder; Plinth left it in place and did not follow it", path.display())));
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

fn check_real_dir_if_exists(path: &Path) -> std::result::Result<bool, Error> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if reparse::metadata_is_link(path, &meta) {
                return Err(Error::Unsupported(format!("{} is a link, not a Live engine folder; Plinth left it in place and did not follow it", path.display())));
            }
            if !meta.is_dir() {
                return Err(Error::Unsupported(format!("{} is a file, not a Live engine folder; Plinth left it in place", path.display())));
            }
            Ok(true)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(source) => Err(Error::Io { path: path.to_path_buf(), source }),
    }
}

fn ensure_real_dir(path: &Path) -> Result<()> {
    for _ in 0..5 {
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
        Err(Error::Unsupported(format!("could not create the Live engine folder {}", path.display())))
    }
}

fn read_receipt(dir: &Path) -> Option<Receipt> {
    serde_json::from_slice(&fs::read(dir.join(RECEIPT)).ok()?).ok()
}

/// A healthy copy has a matching receipt and regular executables of the pinned sizes.
fn healthy(dir: &Path) -> std::result::Result<bool, Error> {
    if !is_real_dir(dir)? {
        return Ok(false);
    }
    let Some(receipt) = read_receipt(dir) else { return Ok(false) };
    if !receipt.proves() {
        return Ok(false);
    }
    for (name, size) in [(SERVER_EXE, SERVER_EXE_SIZE), (POLY_EXE, POLY_EXE_SIZE)] {
        let path = dir.join(name);
        if !is_regular_file(&path)? {
            return Ok(false);
        }
        let meta = fs::symlink_metadata(&path).at(&path)?;
        if meta.len() != size {
            return Ok(false);
        }
    }
    if !is_regular_file(&dir.join("THIRD_PARTY_NOTICES.md"))? || !is_regular_file(&dir.join("licenses/Plinth-Live-Engine-LICENSE.txt"))? {
        return Ok(false);
    }
    Ok(true)
}

/// Current state of the pinned Live engine in `lib`. Reads the library only; starts nothing.
pub fn status(lib: &Library, hw: &HardwareProfile) -> LiveEngineStatus {
    let sup = support(hw);
    let dir = target_dir(lib);
    let mut st = if check_real_dir_if_exists(&lib.root().join("components")).is_err()
        || check_real_dir_if_exists(&component_root(lib)).is_err()
        || check_real_dir_if_exists(&component_root(lib).join(VERSION)).is_err()
    {
        status_from(dir, false, "corrupt", &sup)
    } else {
        match fs::symlink_metadata(&dir) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let partial = partial_dir_for(&dir);
                let state = if fs::symlink_metadata(&partial).is_ok() { "incomplete" } else { "not_installed" };
                status_from(dir, false, state, &sup)
            }
            Err(_) => status_from(dir, false, "corrupt", &sup),
            Ok(_) => match healthy(&dir) {
                Ok(true) => status_from(dir, true, "installed", &sup),
                _ => status_from(dir, false, "corrupt", &sup),
            },
        }
    };
    st.component_dir = component_root(lib);
    if !st.supported && !st.installed {
        st.state = "unsupported".into();
    }
    st
}

/// Folder of a healthy pinned installation, for starting Live. `None` until installed.
pub fn installed_dir(lib: &Library) -> Option<PathBuf> {
    let dir = target_dir(lib);
    healthy(&dir).ok().filter(|ok| *ok).map(|_| dir)
}

/// Where the pinned engine executable lives, without reading/hashing the component.
pub fn installed_server_exe(lib: &Library) -> Option<PathBuf> {
    installed_dir(lib).map(|d| d.join(SERVER_EXE))
}

/// Options for the real downloader: configured GitHub mirrors, proxy and an optional injected
/// downloader (tests).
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

fn clean_partial(partial: &Path) -> Result<()> {
    match fs::symlink_metadata(partial) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(Error::Io { path: partial.to_path_buf(), source }),
        Ok(meta) if reparse::metadata_is_link(partial, &meta) => Err(Error::Unsupported(format!("{} is a link, not Live engine's staging folder; Plinth did not follow it", partial.display()))),
        Ok(meta) if !meta.is_dir() => Err(Error::Unsupported(format!("{} is a file, not Live engine's staging folder", partial.display()))),
        Ok(_) => fsretry::remove_dir_all(partial).at(partial),
    }
}

/// How many bytes the install still needs on the library volume: the archive (when it is not
/// already complete or preallocated) plus the unpacked files. `reserve` keeps the downloader's
/// free-space reserve.
pub fn bytes_needed_for_install_with_archive(archive_present: bool, archive_allocated: u64) -> u64 {
    UNPACKED_BYTES + if archive_present { 0 } else { ASSET_SIZE.saturating_sub(archive_allocated.min(ASSET_SIZE)) }
}

pub fn bytes_needed_for_install(archive_present: bool) -> u64 {
    bytes_needed_for_install_with_archive(archive_present, 0)
}

/// Checks free space before a byte is written, with a readable refusal instead of a failure in
/// the middle of allocating a multi-hundred-megabyte archive.
pub fn check_free_space(dir: &Path, needed: u64, reserve: u64) -> Result<()> {
    fs::create_dir_all(dir).at(dir)?;
    let available = fs4::available_space(dir).at(dir)?;
    if available < needed.saturating_add(reserve) {
        return Err(Error::Download {
            url: ASSET_URL.to_string(),
            reason: format!(
                "not enough free disk space in {}: need {:.2} GB (download + unpacked engine, {:.2} GB reserve), only {:.2} GB free",
                dir.display(),
                needed.saturating_add(reserve) as f64 / 1e9,
                reserve as f64 / 1e9,
                available as f64 / 1e9,
            ),
        });
    }
    Ok(())
}

fn fetch_archive(lib: &Library, options: &InstallOptions, sink: &dyn Progress) -> Result<PathBuf> {
    let dest = lib.downloads_dir().join(ASSET_NAME);
    fs::create_dir_all(lib.downloads_dir()).at(&lib.downloads_dir())?;
    if reparse::cache_file_kind(&dest) == reparse::CacheFileKind::Protected {
        return Err(Error::Unsupported(format!(
            "The cached archive {} is a link or an unconfirmed filesystem entry; Plinth left it in place and did not download over it.",
            dest.display()
        )));
    }
    if sink.cancelled() {
        return Err(Error::Cancelled);
    }
    let archive_ready = fs::metadata(&dest).is_ok_and(|m| m.is_file() && m.len() == ASSET_SIZE);
    let downloads = lib.downloads_dir();
    let (part_path, _) = plinth_runtime::download::state::part_paths(&downloads, "asset", &ASSET_SHA256[..16], ASSET_NAME);
    let archive_allocated = fs::metadata(&part_path).map(|m| m.len()).unwrap_or(0);
    let reserve = plinth_runtime::download::DEFAULT_SPACE_RESERVE_BYTES;
    check_free_space(&downloads, bytes_needed_for_install_with_archive(archive_ready, archive_allocated), reserve)?;
    let request = DownloadRequest {
        urls: options.mirrors.candidates(ASSET_URL),
        dest: dest.clone(),
        expected_sha256: ASSET_SHA256.to_string(),
        expected_size: ASSET_SIZE,
    };
    let result = match &options.downloader {
        Some(dl) => dl.download(&request, sink),
        None => {
            let cfg = crate::download::engine_asset_config_with_proxy(options.proxy.as_deref());
            RuntimeDownloader::with_config(lib.root(), cfg)?.download(&request, sink)
        }
    };
    result.map_err(|e| match e {
        Error::Download { url, reason } => Error::Download { url, reason: format!("{} ({}) could not be fetched: {reason}", ASSET_NAME, ASSET_SIZE) },
        other => other,
    })?;
    Ok(dest)
}

/// Checks the archive bytes against the compile-time pin after the downloader returned.
fn verify_archive(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path).at(path)?;
    if reparse::metadata_is_link(path, &meta) || !meta.is_file() {
        return Err(Error::Unsupported(format!("{} is not a regular downloaded archive", path.display())));
    }
    let actual_size = meta.len();
    if actual_size != ASSET_SIZE {
        return Err(Error::SizeMismatch { path: path.to_path_buf(), expected: ASSET_SIZE, actual: actual_size });
    }
    let actual_sha = sha256_file(path)?;
    if !actual_sha.eq_ignore_ascii_case(ASSET_SHA256) {
        return Err(Error::HashMismatch { path: path.to_path_buf(), expected: ASSET_SHA256.to_string(), actual: actual_sha });
    }
    Ok(())
}

fn verify_exe(dir: &Path, name: &str, size: u64, sha: &str) -> Result<()> {
    let exe = dir.join(name);
    let meta = fs::symlink_metadata(&exe).map_err(|e| Error::Archive { archive: PathBuf::from(ASSET_NAME), reason: format!("the archive has no {name} ({e})") })?;
    if reparse::metadata_is_link(&exe, &meta) || !meta.is_file() {
        return Err(Error::Archive { archive: PathBuf::from(ASSET_NAME), reason: format!("{name} is not a regular file in the archive") });
    }
    if meta.len() != size {
        return Err(Error::SizeMismatch { path: exe, expected: size, actual: meta.len() });
    }
    let actual = sha256_file(&exe)?;
    if !actual.eq_ignore_ascii_case(sha) {
        return Err(Error::HashMismatch { path: exe, expected: sha.to_string(), actual });
    }
    platform::make_executable(&exe);
    Ok(())
}

fn verify_extracted(dir: &Path) -> Result<()> {
    verify_exe(dir, SERVER_EXE, SERVER_EXE_SIZE, SERVER_EXE_SHA256)?;
    verify_exe(dir, POLY_EXE, POLY_EXE_SIZE, POLY_EXE_SHA256)?;
    for rel in ["THIRD_PARTY_NOTICES.md", "licenses/Plinth-Live-Engine-LICENSE.txt", "licenses/runtime/NVIDIA-CUDA-EULA.txt"] {
        let p = dir.join(rel);
        let meta = fs::symlink_metadata(&p).map_err(|e| Error::Archive { archive: PathBuf::from(ASSET_NAME), reason: format!("the archive has no {rel} ({e})") })?;
        if reparse::metadata_is_link(&p, &meta) || !meta.is_file() {
            return Err(Error::Archive { archive: PathBuf::from(ASSET_NAME), reason: format!("{rel} is not a regular file in the archive") });
        }
    }
    Ok(())
}

/// The archive has one top-level `engine/` folder; the component target holds the engine
/// executables and `licenses/` directly at its root, which is what `resolve_layout` expects.
fn extract_package(archive: &Path, dest: &Path, sink: &dyn Progress, budget: Option<&plinth_runtime::budget::Budget>) -> Result<()> {
    extract::extract_zip(
        archive,
        dest,
        &|name| {
            let rest = name.strip_prefix("engine/")?;
            if rest.is_empty() || rest.contains("..") || rest.starts_with('/') || rest.contains(':') {
                None
            } else {
                Some(PathBuf::from(rest))
            }
        },
        "unpack live engine",
        sink,
        budget,
    )?;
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
            if reparse::metadata_is_link(target, &meta) {
                return Err(Error::Unsupported(format!("{} is a link, not a Live engine folder; Plinth left it in place and did not follow it", target.display())));
            }
            if !meta.is_dir() {
                return Err(Error::Unsupported(format!("{} is a file, not a Live engine folder; Plinth left it in place", target.display())));
            }
            let backup = unique_backup(target)?;
            move_dir("move the damaged Live engine aside", target, &backup, sink)?;
            Some(backup)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(source) => return Err(Error::Io { path: target.to_path_buf(), source }),
    };
    match move_dir("move the Live engine into place", partial, target, sink) {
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
                    Err(Error::InstallNeedsRecovery { operation: "move the Live engine into place", destination: target.to_path_buf(), backup, os_error: os_error.or(rollback.raw_os_error), reason })
                }
            }
        }
    }
}

fn install_package(lib: &Library, sink: &dyn Progress, options: &InstallOptions) -> Result<LiveEngineStatus> {
    let _lock = lock_component(lib)?;
    let components = lib.root().join("components");
    let root = component_root(lib);
    let version_dir = root.join(VERSION);
    check_real_dir_if_exists(&components)?;
    check_real_dir_if_exists(&root)?;
    check_real_dir_if_exists(&version_dir)?;
    let target = target_dir(lib);
    let partial = partial_dir_for(&target);

    if healthy(&target)? {
        clean_partial(&partial)?;
        return Ok(installed_status(lib));
    }
    if sink.cancelled() {
        return Err(Error::Cancelled);
    }
    ensure_real_dir(&components)?;
    ensure_real_dir(&root)?;
    ensure_real_dir(&version_dir)?;
    let exists = is_real_dir(&target)?;
    if fs::symlink_metadata(&target).is_ok() && !exists {
        return Err(Error::Unsupported(format!("{} is a file, not a Live engine folder; Plinth left it in place", target.display())));
    }
    clean_partial(&partial)?;
    fs::create_dir(&partial).at(&partial)?;

    let result = (|| -> Result<()> {
        let archive = fetch_archive(lib, options, sink)?;
        verify_archive(&archive)?;
        if sink.cancelled() {
            return Err(Error::Cancelled);
        }
        let budget = lib.budget()?;
        extract_package(&archive, &partial, sink, budget.as_ref())?;
        if sink.cancelled() {
            return Err(Error::Cancelled);
        }
        verify_extracted(&partial)?;
        let mut receipt = Receipt::expected();
        receipt.installed_at = utc_iso(SystemTime::now());
        let receipt_path = partial.join(RECEIPT);
        fs::write(&receipt_path, serde_json::to_vec_pretty(&receipt).expect("json")).at(&receipt_path)?;
        if sink.cancelled() {
            return Err(Error::Cancelled);
        }
        publish(&partial, &target, sink)
    })();

    if result.is_err() {
        let _ = clean_partial(&partial);
    }
    result?;

    // A completed install removes its verified archive; a cancelled/failed one keeps it so the
    // next attempt can reuse or resume it.
    let archive = lib.downloads_dir().join(ASSET_NAME);
    if reparse::cache_file_kind(&archive) != reparse::CacheFileKind::Protected {
        let _ = fs::remove_file(&archive);
    }
    Ok(installed_status(lib))
}

/// Installs the pinned engine component into `<library>/components/live-engine`. A healthy copy
/// makes this a no-op; a cancelled/failed attempt leaves the verified partial archive for resume.
pub fn install(lib: &Library, sink: &dyn Progress, options: &InstallOptions) -> Result<LiveEngineStatus> {
    if !cfg!(all(windows, target_arch = "x86_64")) {
        return Err(Error::Unsupported("The Live engine is available only for Windows x64".into()));
    }
    install_package(lib, sink, options)
}

#[cfg(test)]
mod tests {
    use super::*;
    use plinth_runtime::hardware::{GpuInfo, GpuSource, HardwareSummary, MemoryInfo};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    fn gpu(name: &str, vendor: GpuVendor, cc: Option<&str>) -> GpuInfo {
        GpuInfo {
            name: name.into(),
            vendor,
            integrated: false,
            virtual_display: false,
            vram_total_mib: Some(16_384),
            vram_free_mib: Some(15_000),
            driver_version: Some("617.42".into()),
            compute_capability: cc.map(str::to_string),
            pci_bus_id: None,
            uuid: Some("GPU-test".into()),
            source: GpuSource::NvidiaSmi,
        }
    }

    fn hw(gpus: Vec<GpuInfo>) -> HardwareProfile {
        HardwareProfile {
            cpu: None,
            memory: Some(MemoryInfo { total_bytes: 32 << 30, free_bytes: 16 << 30 }),
            gpus,
            cuda_driver_version: Some("13.4".into()),
            volumes: vec![],
            os: None,
            summary: HardwareSummary::default(),
            notes: vec![],
            probe_ms: 0,
        }
    }

    #[test]
    fn pins_match_the_v0_1_1_release() {
        assert_eq!(VERSION, "0.1.1");
        assert_eq!(TAG, "v0.1.1");
        assert!(ASSET_URL.ends_with(&format!("/{TAG}/{ASSET_NAME}")));
        assert_eq!(ASSET_SHA256.len(), 64);
        assert_eq!(SERVER_EXE_SHA256.len(), 64);
        assert_eq!(POLY_EXE_SHA256.len(), 64);
        assert!(ASSET_SIZE > 600_000_000);
        assert_eq!(bytes_needed_for_install(false), ASSET_SIZE + UNPACKED_BYTES);
        assert_eq!(bytes_needed_for_install(true), UNPACKED_BYTES);
        assert_eq!(bytes_needed_for_install_with_archive(false, ASSET_SIZE), UNPACKED_BYTES, "a preallocated archive needs no extra space");
        assert_eq!(bytes_needed_for_install_with_archive(false, ASSET_SIZE / 2), UNPACKED_BYTES + ASSET_SIZE - ASSET_SIZE / 2, "only the unallocated archive tail counts");
    }

    #[test]
    fn support_is_windows_x64_turing_or_newer_with_untested_warning_except_sm89() {
        let windows = cfg!(all(windows, target_arch = "x86_64"));
        let rtx4080 = hw(vec![gpu("NVIDIA GeForce RTX 4080 SUPER", GpuVendor::Nvidia, Some("8.9"))]);
        if windows {
            assert_eq!(support(&rtx4080), Support { supported: true, reason: None, warning: None }, "sm_89 is the tested card");
        } else {
            assert_eq!(support(&rtx4080), Support { supported: false, reason: Some("unsupported_os"), warning: None });
        }
        for (name, cc) in [
            ("NVIDIA GeForce RTX 2080 Ti", "7.5"),
            ("NVIDIA GeForce GTX 1660", "7.5"),
            ("NVIDIA A100", "8.0"),
            ("NVIDIA GeForce RTX 3090", "8.6"),
            ("NVIDIA GeForce RTX 5070 Ti", "12.0"),
        ] {
            let st = support(&hw(vec![gpu(name, GpuVendor::Nvidia, Some(cc))]));
            if windows {
                assert_eq!(st, Support { supported: true, reason: None, warning: Some("untested_gpu") }, "{name} sm_{cc}");
            } else {
                assert_eq!(st, Support { supported: false, reason: Some("unsupported_os"), warning: None }, "{name} on non-Windows");
            }
        }
        for (name, cc) in [("NVIDIA GeForce GTX 1080", "6.1"), ("NVIDIA TITAN V", "7.0"), ("NVIDIA Tesla P100", "6.0")] {
            let old = support(&hw(vec![gpu(name, GpuVendor::Nvidia, Some(cc))]));
            assert!(!old.supported, "{name} sm_{cc} is structurally impossible for CUDA 13");
            assert_eq!(old.warning, None);
            if windows {
                assert_eq!(old.reason, Some("unsupported_gpu"));
            } else {
                assert_eq!(old.reason, Some("unsupported_os"));
            }
        }
        let mixed = hw(vec![gpu("RTX 3090", GpuVendor::Nvidia, Some("8.6")), gpu("RTX 4080", GpuVendor::Nvidia, Some("8.9"))]);
        let mixed_st = support(&mixed);
        assert_eq!(mixed_st.supported, windows, "the hybrid engine runs on GPU0, so GPU1 does not decide");
        if windows {
            assert_eq!(mixed_st.warning, Some("untested_gpu"), "GPU0 is the untested Ampere card");
        }
        let mixed_old = hw(vec![gpu("GTX 1080", GpuVendor::Nvidia, Some("6.1")), gpu("RTX 4080", GpuVendor::Nvidia, Some("8.9"))]);
        assert!(!support(&mixed_old).supported, "a supported GPU1 does not rescue an impossible GPU0");
        let amd = hw(vec![gpu("AMD Radeon RX 7900 XTX", GpuVendor::Amd, None)]);
        assert!(!support(&amd).supported);
        let none = hw(vec![]);
        assert!(!support(&none).supported);
    }

    #[test]
    fn a_missing_compute_capability_uses_the_name_only_to_refuse_cards_older_than_turing() {
        let windows = cfg!(all(windows, target_arch = "x86_64"));
        let old = support(&hw(vec![gpu("NVIDIA GeForce GTX 1080", GpuVendor::Nvidia, None)]));
        assert!(!old.supported);
        if windows {
            assert_eq!(old.reason, Some("unsupported_gpu"));
        }
        for name in ["NVIDIA GeForce RTX 4090", "NVIDIA GeForce RTX 3080", "NVIDIA GeForce RTX 2080"] {
            let st = support(&hw(vec![gpu(name, GpuVendor::Nvidia, None)]));
            assert_eq!(st.supported, windows, "{name}");
            if windows {
                assert_eq!(st.warning, Some("untested_gpu"), "{name} has no compute capability to confirm the tested card");
            }
        }
    }

    #[test]
    fn non_windows_hosts_report_unsupported_os_for_good_hardware() {
        if cfg!(all(windows, target_arch = "x86_64")) {
            return;
        }
        let st = support(&hw(vec![gpu("RTX 4080", GpuVendor::Nvidia, Some("8.9"))]));
        assert_eq!(st, Support { supported: false, reason: Some("unsupported_os"), warning: None });
    }

    #[test]
    fn status_on_an_empty_library_is_not_installed_and_starts_nothing() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let st = status(&lib, &hw(vec![gpu("RTX 4080", GpuVendor::Nvidia, Some("8.9"))]));
        assert!(!st.installed);
        if cfg!(all(windows, target_arch = "x86_64")) {
            assert_eq!(st.state, "not_installed");
            assert_eq!(st.download_bytes, ASSET_SIZE);
        } else {
            assert_eq!(st.state, "unsupported");
            assert_eq!(st.reason, Some("unsupported_os"));
            assert_eq!(st.download_bytes, 0);
        }
        assert_eq!(st.pinned_version, "0.1.1");
        assert_eq!(st.asset.sha256, ASSET_SHA256);
        assert_eq!(st.component_dir, lib.root().join("components").join(COMPONENT_ID));
        assert_eq!(st.dir, st.component_dir.join(VERSION).join(WINDOWS_X64_PLATFORM));
        assert_eq!(installed_dir(&lib), None);
    }

    #[test]
    fn unsupported_hardware_shows_one_short_reason_and_no_download_size() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let st = status(&lib, &hw(vec![gpu("GTX 1080", GpuVendor::Nvidia, Some("6.1"))]));
        assert!(!st.supported);
        assert_eq!(st.state, "unsupported");
        if cfg!(all(windows, target_arch = "x86_64")) {
            assert_eq!(st.reason, Some("unsupported_gpu"));
        }
        assert_eq!(st.warning, None);
        assert_eq!(st.download_bytes, 0);
    }

    #[test]
    fn untested_turing_and_newer_cards_still_offer_the_download_with_one_short_warning() {
        if !cfg!(all(windows, target_arch = "x86_64")) {
            return;
        }
        for (name, cc) in [("RTX 2080", "7.5"), ("RTX 3090", "8.6"), ("RTX 5070 Ti", "12.0")] {
            let t = tempfile::tempdir().unwrap();
            let lib = Library::new(t.path().join("lib"));
            let st = status(&lib, &hw(vec![gpu(name, GpuVendor::Nvidia, Some(cc))]));
            assert!(st.supported, "{name} sm_{cc}");
            assert_eq!(st.state, "not_installed", "{name} sm_{cc}");
            assert_eq!(st.reason, None);
            assert_eq!(st.warning, Some("untested_gpu"));
            assert_eq!(st.download_bytes, ASSET_SIZE);
        }
    }

    #[test]
    fn free_space_check_accepts_enough_and_refuses_short_with_the_numbers() {
        let t = tempfile::tempdir().unwrap();
        let free = fs4::available_space(t.path()).unwrap();
        assert!(check_free_space(t.path(), free / 4, free / 8).is_ok());
        let err = check_free_space(t.path(), u64::MAX / 4, 1).unwrap_err().to_string();
        assert!(err.contains("not enough free disk space"), "{err}");
        assert!(err.contains("GB"), "{err}");
    }

    #[test]
    fn engine_mirror_settings_put_the_mirror_first_and_the_official_release_last() {
        let mirrors = EngineMirrors::new(["https://gh-proxy.com"]);
        let urls = mirrors.candidates(ASSET_URL);
        assert_eq!(urls.len(), 2);
        assert_eq!(urls[0], format!("https://gh-proxy.com/{ASSET_URL}"));
        assert_eq!(urls[1], ASSET_URL);
        let mut s = plinth_runtime::settings::Settings::default();
        s.github_mirrors = vec!["https://mirror.example".into()];
        assert_eq!(EngineMirrors::of_settings(&s).candidates(ASSET_URL)[0], format!("https://mirror.example/{ASSET_URL}"));
    }
}
