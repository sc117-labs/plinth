//! Plinth Live engine component.
//!
//! The engine is the Windows x64 release of `sc117-labs/plinth-live-engine` (`v0.1.1`,
//! multi-arch Turing through Blackwell, or the experimental Vulkan standalone bundle), pinned
//! here by exact URL, byte size and SHA-256. Installing it reuses the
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
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use plinth_runtime::filelock::FileIdentity;
use plinth_runtime::hardware::{GpuInfo, GpuVendor, HardwareProfile};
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
pub const ASSET_SIZE: u64 = 784_531_297;
pub const ASSET_SHA256: &str = "bddcac68f7e77354354a5c263e219df8ded139e222ec21b6809c76c87ac70ada";

/// Total unpacked size of the pinned archive (sum of the 55 file entries), used for the
/// pre-download free-space check together with the archive size and the downloader reserve.
pub const UNPACKED_BYTES: u64 = 1_153_142_425;

pub const WINDOWS_X64_PLATFORM: &str = "windows-x64";

pub const SERVER_EXE: &str = "llama-omni-server.exe";
pub const SERVER_EXE_SIZE: u64 = 1_130_496;
pub const SERVER_EXE_SHA256: &str = "488b671f285453ec94d3b12002cb7e574b681c05937720fad8b08f6c8c33a72a";
pub const POLY_EXE: &str = "strata-poly.exe";
pub const POLY_EXE_SIZE: u64 = 358_276_096;
pub const POLY_EXE_SHA256: &str = "e433771fe0f484df11725daae059ce3404ee60448ad1acc88dc91714371c95f6";

// --- Draft vendor-neutral Vulkan standalone bundle (llama.cpp-omni only, no PolyStrata) ---
// Built reproducibly from a neutral root (R:\vulkan-src\llama.cpp-omni) at the pinned upstream
// base 93d02467 plus llama.cpp-omni.patch (10 commits, final 1d53405c; includes the Vulkan audio
// IGPU/CPU fallback fixes, conv_1d im2col type, RAM-bounded mmap prefetch and Windows HIP HANDLE
// compare) with scripts/build-windows-llama-omni-vulkan.cmd: -DGGML_VULKAN=ON -DGGML_CUDA=OFF,
// deterministic path mapping, no local paths embedded. It is NOT published yet; the pin below is
// the prepared local artifact `R:\plinth-live-engine-windows-x64-vulkan.zip`. Publish that exact
// asset at the draft tag `v0.1.2` before merging, or update the URL/pin together.
pub const VULKAN_BUNDLE_ID: &str = "vulkan_standalone";
pub const VULKAN_VERSION: &str = "0.1.2";
pub const VULKAN_TAG: &str = "v0.1.2";
pub const VULKAN_ASSET_NAME: &str = "plinth-live-engine-windows-x64-vulkan.zip";
pub const VULKAN_ASSET_URL: &str = "https://github.com/sc117-labs/plinth-live-engine/releases/download/v0.1.2/plinth-live-engine-windows-x64-vulkan.zip";
pub const VULKAN_ASSET_SIZE: u64 = 25_936_288;
pub const VULKAN_ASSET_SHA256: &str = "1096ed3681f4d7cfd15713e32933f3a27e1ee46a1db724947d8c3bc7bda7d169";
pub const VULKAN_UNPACKED_BYTES: u64 = 86_180_890;
pub const VULKAN_SERVER_EXE_SIZE: u64 = 1_035_776;
pub const VULKAN_SERVER_EXE_SHA256: &str = "16c833ffff471da1ed7f5be66b8dc9cbac1580769409ff9cfb4930c470549cea";

const LOCK_FILE: &str = "live-engine.lock";
const LOCK_DIR: &str = ".locks";
/// Rough free system RAM below which an integrated GPU (which shares system RAM instead of owning
/// dedicated VRAM) gets `igpu_ram_short`: model GPU buffers + CPU MoE experts + OS headroom.
pub const IGPU_RAM_NEED_MIB: u64 = 29_000;

/// Which pinned engine bundle a PC should download and run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BundleId {
    /// NVIDIA sm_89 / sm_120: PolyStrata CUDA LLM + llama.cpp-omni CUDA controller.
    CudaHybrid,
    /// Vendor-neutral Vulkan llama.cpp-omni standalone (no PolyStrata), for AMD, Intel and
    /// NVIDIA cards outside the CUDA SASS set. Experimental until tested on real AMD/Intel cards.
    VulkanStandalone,
}

impl BundleId {
    pub fn id(self) -> &'static str {
        match self {
            BundleId::CudaHybrid => "cuda_hybrid",
            BundleId::VulkanStandalone => VULKAN_BUNDLE_ID,
        }
    }
    pub fn kind(self) -> &'static str {
        match self {
            BundleId::CudaHybrid => "hybrid",
            BundleId::VulkanStandalone => "llama_cpp",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "cuda_hybrid" => Some(BundleId::CudaHybrid),
            VULKAN_BUNDLE_ID | "vulkan" => Some(BundleId::VulkanStandalone),
            _ => None,
        }
    }
    pub fn spec(self) -> &'static BundleSpec {
        match self {
            BundleId::CudaHybrid => &CUDA_HYBRID,
            BundleId::VulkanStandalone => &VULKAN_STANDALONE,
        }
    }
}

/// One pinned engine bundle: archive identity, executables, license files and layout.
pub struct BundleSpec {
    pub id: BundleId,
    pub version: &'static str,
    pub tag: &'static str,
    pub asset_name: &'static str,
    pub asset_url: &'static str,
    pub asset_size: u64,
    pub asset_sha256: &'static str,
    pub unpacked_bytes: u64,
    pub platform_dir: &'static str,
    pub server_size: u64,
    pub server_sha256: &'static str,
    /// PolyStrata executable for the hybrid bundle: (name, size, sha256).
    pub poly: Option<(&'static str, u64, &'static str)>,
    pub required_files: &'static [&'static str],
}

pub const CUDA_HYBRID: BundleSpec = BundleSpec {
    id: BundleId::CudaHybrid,
    version: VERSION,
    tag: TAG,
    asset_name: ASSET_NAME,
    asset_url: ASSET_URL,
    asset_size: ASSET_SIZE,
    asset_sha256: ASSET_SHA256,
    unpacked_bytes: UNPACKED_BYTES,
    platform_dir: WINDOWS_X64_PLATFORM,
    server_size: SERVER_EXE_SIZE,
    server_sha256: SERVER_EXE_SHA256,
    poly: Some((POLY_EXE, POLY_EXE_SIZE, POLY_EXE_SHA256)),
    required_files: &["THIRD_PARTY_NOTICES.md", "licenses/Plinth-Live-Engine-LICENSE.txt", "licenses/runtime/NVIDIA-CUDA-EULA.txt"],
};

pub const VULKAN_STANDALONE: BundleSpec = BundleSpec {
    id: BundleId::VulkanStandalone,
    version: VULKAN_VERSION,
    tag: VULKAN_TAG,
    asset_name: VULKAN_ASSET_NAME,
    asset_url: VULKAN_ASSET_URL,
    asset_size: VULKAN_ASSET_SIZE,
    asset_sha256: VULKAN_ASSET_SHA256,
    unpacked_bytes: VULKAN_UNPACKED_BYTES,
    platform_dir: "windows-x64-vulkan",
    server_size: VULKAN_SERVER_EXE_SIZE,
    server_sha256: VULKAN_SERVER_EXE_SHA256,
    poly: None,
    required_files: &[
        "THIRD_PARTY_NOTICES.md",
        "licenses/Plinth-Live-Engine-LICENSE.txt",
        "licenses/llama.cpp-omni/LICENSE",
        "licenses/runtime/OpenSSL-LICENSE.txt",
        "licenses/vulkan/shaderc-LICENSE.txt",
    ],
};

/// Why the pinned engine cannot run on this PC, plus the chosen bundle and one short warning.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Support {
    pub supported: bool,
    /// One short machine-readable reason: `unsupported_os` or `unsupported_gpu`.
    pub reason: Option<&'static str>,
    /// One short warning when the card can run a bundle but was not tested on it here
    /// (`untested_gpu` for untested CUDA cards, `vulkan_experimental` for Vulkan).
    pub warning: Option<&'static str>,
    /// Chosen bundle id (`cuda_hybrid` or `vulkan_standalone`), None when unsupported.
    pub bundle: Option<&'static str>,
    /// `hybrid` or `llama_cpp`.
    pub kind: Option<&'static str>,
}

fn unsupported(reason: &'static str) -> Support {
    Support { supported: false, reason: Some(reason), warning: None, bundle: None, kind: None }
}

fn parse_cc(raw: Option<&str>) -> Option<(u32, u32)> {
    let (major, minor) = raw?.trim().split_once('.')?;
    Some((major.trim().parse().ok()?, minor.trim().parse().ok()?))
}

/// The bundled CUDA SASS/PTX covers Turing (sm_75), Ampere/Ada (sm_80, sm_86, sm_89) and
/// Blackwell (sm_120/sm_120a). CUDA binary compatibility lets an sm_80 cubin run on any 8.x card
/// and the sm_120 cubin on 12.x; a 7.x card must be 7.5. CUDA 13 itself cannot target Pascal or
/// older (or Volta sm_70); those cards fall through to the experimental Vulkan bundle.
fn runs_bundled_kernels((major, minor): (u32, u32)) -> bool {
    (major == 7 && minor == 5) || major == 8 || major == 12
}

/// True when a card name, on a probe that could not read the compute capability, is clearly older
/// than Turing and therefore not covered by the CUDA bundle.
fn looks_pre_turing(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    ["GTX 10", "GTX 9", "GTX 7", "GT 10", "GT 9", "P100", "P40", "P4", "V100", "TITAN V", "TITAN X", "QUADRO P", "QUADRO V", "TESLA P", "TESLA V", "TESLA K", "MX", "K80", "K40", "K20"]
        .iter()
        .any(|old| name.contains(old))
}

/// A card's vendor and architecture choose its bundle. Windows x64 + an NVIDIA card on GPU0
/// whose compute capability the CUDA bundle covers keeps the hybrid CUDA bundle: the tested
/// cards sm_89 (RTX 40) and sm_120 (RTX 50) have no warning, every other covered card gets the
/// one-line `untested_gpu` warning (Turing RTX 20/16 and Ampere RTX 30 / A-series, multi-arch
/// v0.1.1). AMD, Intel, pre-Turing NVIDIA (Pascal/Volta/Maxwell,
/// which CUDA 13 cannot target) and any other real NVIDIA card get the vendor-neutral Vulkan
/// standalone bundle with the one-line `vulkan_experimental` warning instead of a refusal; the
/// chosen card is the best discrete card (integrated is a fallback). No real GPU, unknown vendor
/// or another OS gets one short reason.
pub fn support(hw: &HardwareProfile) -> Support {
    if !cfg!(all(windows, target_arch = "x86_64")) {
        return unsupported("unsupported_os");
    }
    // The managed hybrid stack always runs on GPU0 (the first real card), so CUDA support is decided by GPU0.
    let primary = hw.gpus.iter().find(|g| !g.virtual_display);
    let Some(gpu) = primary else { return unsupported("unsupported_gpu") };
    if gpu.vendor == GpuVendor::Nvidia {
        let cuda: Option<Option<&'static str>> = match parse_cc(gpu.compute_capability.as_deref()) {
            Some(cc) if runs_bundled_kernels(cc) => Some(if cc == (8, 9) || cc == (12, 0) { None } else { Some("untested_gpu") }),
            Some(_) => None, // pre-Turing CUDA (Pascal/Volta/Maxwell): Vulkan experimental
            None if looks_pre_turing(&gpu.name) => None,
            // Unknown compute capability and not clearly older: let CUDA try with the warning, as before.
            None => Some(Some("untested_gpu")),
        };
        if let Some(warning) = cuda {
            return Support {
                supported: true,
                reason: None,
                warning,
                bundle: Some(BundleId::CudaHybrid.id()),
                kind: Some(BundleId::CudaHybrid.kind()),
            };
        }
    }
    let real: Vec<&GpuInfo> = hw.gpus.iter().filter(|g| !g.virtual_display).collect();
    let Some(card) = hw.best_gpu().or_else(|| real.first().copied()) else { return unsupported("unsupported_gpu") };
    if !matches!(card.vendor, GpuVendor::Nvidia | GpuVendor::Amd | GpuVendor::Intel) {
        return unsupported("unsupported_gpu");
    }
    // An integrated GPU reports shared system RAM as its VRAM (e.g. Radeon 610M shows ~16 GB);
    // the model still needs ~28 GiB of real RAM for GPU buffers plus CPU/offloaded MoE experts.
    let available_ram_mib = hw
        .memory
        .as_ref()
        .map(|m| m.free_bytes / (1024 * 1024))
        .unwrap_or_else(|| card.vram_total_mib.unwrap_or(0));
    let warning = if card.integrated && available_ram_mib < IGPU_RAM_NEED_MIB {
        "igpu_ram_short"
    } else {
        "vulkan_experimental"
    };
    Support {
        supported: true,
        reason: None,
        warning: Some(warning),
        bundle: Some(BundleId::VulkanStandalone.id()),
        kind: Some(BundleId::VulkanStandalone.kind()),
    }
}

/// The GPU the Vulkan bundle will run on: the best discrete real card, else the first real card.
pub fn selected_gpu<'a>(hw: &'a HardwareProfile) -> Option<&'a GpuInfo> {
    hw.best_gpu().or_else(|| hw.gpus.iter().find(|g| !g.virtual_display))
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
    /// Whether this PC/OS can run a pinned release at all.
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
    /// Bundle chosen for this PC: `cuda_hybrid` or `vulkan_standalone`.
    pub bundle: Option<&'static str>,
    /// `hybrid` or `llama_cpp`.
    pub kind: Option<&'static str>,
    /// One short warning when supported but experimental (`vulkan_experimental`).
    pub warning: Option<&'static str>,
}

fn asset_info(spec: &BundleSpec) -> AssetInfo {
    AssetInfo { name: spec.asset_name.to_string(), url: spec.asset_url.to_string(), size: spec.asset_size, sha256: spec.asset_sha256.to_string() }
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
    /// Empty on receipts written before bundle selection (schema 1 = CUDA hybrid).
    #[serde(default)]
    bundle: String,
    asset: ReceiptAsset,
    server_exe: String,
    server_size: u64,
    server_sha256: String,
    #[serde(default)]
    poly_exe: Option<String>,
    #[serde(default)]
    poly_size: Option<u64>,
    #[serde(default)]
    poly_sha256: Option<String>,
    installed_at: String,
}

impl Receipt {
    fn expected(spec: &BundleSpec) -> Receipt {
        Receipt {
            schema: 2,
            component: COMPONENT_ID.into(),
            version: spec.version.into(),
            tag: spec.tag.into(),
            platform: WINDOWS_X64_PLATFORM.into(),
            bundle: spec.id.id().into(),
            asset: ReceiptAsset { name: spec.asset_name.into(), size: spec.asset_size, sha256: spec.asset_sha256.into() },
            server_exe: SERVER_EXE.into(),
            server_size: spec.server_size,
            server_sha256: spec.server_sha256.into(),
            poly_exe: spec.poly.map(|(n, _, _)| n.to_string()),
            poly_size: spec.poly.map(|(_, s, _)| s),
            poly_sha256: spec.poly.map(|(_, _, h)| h.to_string()),
            installed_at: String::new(),
        }
    }

    fn proves(&self, spec: &BundleSpec) -> bool {
        let want = Receipt::expected(spec);
        let bundle_ok = self.bundle == want.bundle
            || (self.bundle.is_empty() && spec.id == BundleId::CudaHybrid && self.schema == 1);
        self.component == want.component
            && self.version == want.version
            && self.tag == want.tag
            && self.platform == want.platform
            && bundle_ok
            && self.asset == want.asset
            && self.server_exe == want.server_exe
            && self.server_size == want.server_size
            && self.server_sha256 == want.server_sha256
            && self.poly_exe == want.poly_exe
            && self.poly_size == want.poly_size
            && self.poly_sha256 == want.poly_sha256
            && (self.schema == 1 || self.schema == want.schema)
    }
}

/// `<library>/components/live-engine`: the component's own root.
pub fn component_root(lib: &Library) -> PathBuf {
    lib.root().join("components").join(COMPONENT_ID)
}

/// Where a pinned bundle installs for Windows x64. Empty until installed.
pub fn target_dir_for(lib: &Library, spec: &BundleSpec) -> PathBuf {
    component_root(lib).join(spec.version).join(spec.platform_dir)
}

/// Where the CUDA hybrid bundle installs (kept for existing callers/tests).
pub fn target_dir(lib: &Library) -> PathBuf {
    target_dir_for(lib, &CUDA_HYBRID)
}

fn partial_dir_for(target: &Path) -> PathBuf {
    PathBuf::from(format!("{}.partial", target.display()))
}

fn status_from(dir: PathBuf, installed: bool, state: &str, support: &Support, spec: &BundleSpec) -> LiveEngineStatus {
    let license = installed.then(|| dir.join("licenses").join("Plinth-Live-Engine-LICENSE.txt"));
    LiveEngineStatus {
        installed,
        supported: support.supported,
        state: if !support.supported && !installed { "unsupported".into() } else { state.to_string() },
        pinned_version: spec.version.to_string(),
        version: installed.then(|| spec.version.to_string()),
        dir,
        component_dir: PathBuf::new(),
        platform: support.supported.then_some(spec.platform_dir),
        license,
        download_bytes: if support.supported { spec.asset_size } else { 0 },
        asset: asset_info(spec),
        reason: support.reason,
        bundle: support.bundle,
        kind: support.kind,
        warning: support.warning,
    }
}

fn installed_status(lib: &Library, spec: &BundleSpec) -> LiveEngineStatus {
    let dir = target_dir_for(lib, spec);
    let sup = Support {
        supported: true,
        reason: None,
        warning: if spec.id == BundleId::VulkanStandalone { Some("vulkan_experimental") } else { None },
        bundle: Some(spec.id.id()),
        kind: Some(spec.id.kind()),
    };
    let mut st = status_from(dir, true, "installed", &sup, spec);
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

/// A healthy copy has a matching receipt, regular executables of the pinned sizes and the
/// bundle's required notice files.
fn healthy(dir: &Path, spec: &BundleSpec) -> std::result::Result<bool, Error> {
    if !is_real_dir(dir)? {
        return Ok(false);
    }
    let Some(receipt) = read_receipt(dir) else { return Ok(false) };
    if !receipt.proves(spec) {
        return Ok(false);
    }
    let mut exes = vec![(SERVER_EXE, spec.server_size)];
    if let Some((name, size, _)) = spec.poly {
        exes.push((name, size));
    }
    for (name, size) in exes {
        let path = dir.join(name);
        if !is_regular_file(&path)? {
            return Ok(false);
        }
        let meta = fs::symlink_metadata(&path).at(&path)?;
        if meta.len() != size {
            return Ok(false);
        }
    }
    for rel in spec.required_files {
        if !is_regular_file(&dir.join(rel))? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Current state of the pinned Live engine in `lib`. Reads the library only; starts nothing.
pub fn status(lib: &Library, hw: &HardwareProfile) -> LiveEngineStatus {
    let sup = support(hw);
    let spec = sup.bundle.and_then(BundleId::parse).map(|b| b.spec()).unwrap_or(&CUDA_HYBRID);
    let dir = target_dir_for(lib, spec);
    let mut st = if check_real_dir_if_exists(&lib.root().join("components")).is_err()
        || check_real_dir_if_exists(&component_root(lib)).is_err()
        || check_real_dir_if_exists(&component_root(lib).join(spec.version)).is_err()
    {
        status_from(dir, false, "corrupt", &sup, spec)
    } else {
        match fs::symlink_metadata(&dir) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let partial = partial_dir_for(&dir);
                let state = if fs::symlink_metadata(&partial).is_ok() { "incomplete" } else { "not_installed" };
                status_from(dir, false, state, &sup, spec)
            }
            Err(_) => status_from(dir, false, "corrupt", &sup, spec),
            Ok(_) => match healthy(&dir, spec) {
                Ok(true) => status_from(dir, true, "installed", &sup, spec),
                _ => status_from(dir, false, "corrupt", &sup, spec),
            },
        }
    };
    st.component_dir = component_root(lib);
    if !st.supported && !st.installed {
        st.state = "unsupported".into();
    }
    st
}

/// Folder of the healthy pinned bundle chosen for this hardware, for starting Live.
pub fn installed_dir_for(lib: &Library, hw: &HardwareProfile) -> Option<PathBuf> {
    let sup = support(hw);
    let spec = sup.bundle.and_then(BundleId::parse).map(|b| b.spec())?;
    let dir = target_dir_for(lib, spec);
    healthy(&dir, spec).ok().filter(|ok| *ok).map(|_| dir)
}

/// Folder of a healthy pinned CUDA hybrid installation (kept for existing callers).
pub fn installed_dir(lib: &Library) -> Option<PathBuf> {
    let dir = target_dir(lib);
    healthy(&dir, &CUDA_HYBRID).ok().filter(|ok| *ok).map(|_| dir)
}

/// Where the pinned engine executable lives, without reading/hashing the component.
pub fn installed_server_exe(lib: &Library) -> Option<PathBuf> {
    installed_dir(lib).map(|d| d.join(SERVER_EXE))
}

/// The version folder names of every engine bundle Plinth currently pins (CUDA hybrid and
/// experimental Vulkan). Any other version folder under `components/live-engine` is superseded.
pub fn current_bundle_versions() -> [&'static str; 2] {
    [CUDA_HYBRID.version, VULKAN_STANDALONE.version]
}

/// Files the v0.1.0 archive carries after extraction strips its top-level `engine/` folder.
/// Used only to remove a superseded v0.1.0 install when its receipt does not list its files.
const V0_1_0_ARCHIVE_FILES: &[&str] = &[
    "LICENSE-PolyStrata.txt",
    "LICENSE-llama.cpp-omni.txt",
    "THIRD_PARTY_NOTICES.md",
    "cublas64_13.dll",
    "cublasLt64_13.dll",
    "cudart64_13.dll",
    "default_ref_audio.wav",
    "ggml-base.dll",
    "ggml-cpu.dll",
    "ggml-cuda.dll",
    "ggml.dll",
    "libcrypto-4-x64.dll",
    "libssl-4-x64.dll",
    "licenses/Plinth-Live-Engine-LICENSE.txt",
    "licenses/Plinth-Live-Engine-NOTICE.txt",
    "licenses/PolyStrata/LICENSE",
    "licenses/PolyStrata/engine/third_party/ggml/LICENSE",
    "licenses/PolyStrata/engine/third_party/gufo/NOTICE.md",
    "licenses/PolyStrata/engine/third_party/libstrix/NOTICE.md",
    "licenses/PolyStrata/engine/third_party/sfnx/LICENSE",
    "licenses/PolyStrata/engine/third_party/sfnx/NOTICE.md",
    "licenses/PolyStrata/engine/third_party/stb/LICENSE",
    "licenses/PolyStrata/engine/third_party/strata-ggml/LICENSE",
    "licenses/PolyStrata/engine/third_party/strata-gguf-py/LICENSE",
    "licenses/PolyStrata/engine/third_party/strata-gguf-py/converter/LICENSE",
    "licenses/PolyStrata/engine/third_party/strata-llama/LICENSE",
    "licenses/PolyStrata/engine/third_party/strata-llama/licenses/LICENSE-jsonhpp",
    "licenses/PolyStrata/engine/third_party/strata-llama/vendor/hash/rotate-bits/LICENSE.md",
    "licenses/PolyStrata/engine/third_party/strata-llama/vendor/hash/sha256/LICENSE",
    "licenses/PolyStrata/engine/third_party/strata-llama/vendor/hash/xxhash/LICENSE",
    "licenses/PolyStrata/engine/third_party/xgrammar/3rdparty/dlpack/LICENSE",
    "licenses/PolyStrata/engine/third_party/xgrammar/LICENSE",
    "licenses/PolyStrata/engine/third_party/xgrammar/NOTICE",
    "licenses/PolyStrata/engine/third_party/zstd-dec/LICENSE",
    "licenses/llama.cpp-omni/LICENSE",
    "licenses/llama.cpp-omni/gguf-py/LICENSE",
    "licenses/llama.cpp-omni/licenses/LICENSE-curl",
    "licenses/llama.cpp-omni/licenses/LICENSE-httplib",
    "licenses/llama.cpp-omni/licenses/LICENSE-jsonhpp",
    "licenses/llama.cpp-omni/licenses/LICENSE-linenoise",
    "licenses/llama.cpp-omni/vendor/cpp-httplib/LICENSE",
    "licenses/runtime/MICROSOFT-VC-RUNTIME.md",
    "licenses/runtime/Microsoft-Redist.txt",
    "licenses/runtime/NVIDIA-CUDA-EULA.txt",
    "licenses/runtime/OpenSSL-ACKNOWLEDGEMENTS.txt",
    "licenses/runtime/OpenSSL-AUTHORS.txt",
    "licenses/runtime/OpenSSL-LICENSE.txt",
    "llama-common.dll",
    "llama-omni-server.exe",
    "llama.dll",
    "msvcp140.dll",
    "omni.dll",
    "strata-poly.exe",
    "vcruntime140.dll",
    "vcruntime140_1.dll",
];

#[derive(Deserialize)]
struct InstalledReceipt {
    component: String,
    version: String,
    tag: String,
    platform: String,
    /// Optional list of installer-written paths relative to the platform folder. Older receipts
    /// (including v0.1.0) have no list and fall back to [`V0_1_0_ARCHIVE_FILES`] for v0.1.0 only.
    #[serde(default, alias = "installed_files", alias = "file_list")]
    files: Vec<String>,
}

struct SupersededInstall {
    platform_dir: PathBuf,
    files: Vec<String>,
}

/// Returns the installer-written file lists for matching platform folders under `version_dir`, or
/// None when there is no matching Plinth receipt or ownership cannot be determined safely.
fn superseded_install_files(version_dir: &Path, version: &str) -> Option<Vec<SupersededInstall>> {
    let entries = fs::read_dir(version_dir).ok()?;
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let platform_dir = entry.path();
        let Ok(meta) = fs::symlink_metadata(&platform_dir) else { continue };
        if reparse::metadata_is_link(&platform_dir, &meta) || !meta.is_dir() {
            continue;
        }
        let Some(platform_name) = platform_dir.file_name().and_then(|n| n.to_str()) else { continue };
        let receipt_path = platform_dir.join(RECEIPT);
        let Ok(meta) = fs::symlink_metadata(&receipt_path) else { continue };
        if reparse::metadata_is_link(&receipt_path, &meta) || !meta.is_file() {
            continue;
        }
        let Ok(bytes) = fs::read(&receipt_path) else { continue };
        let Ok(receipt) = serde_json::from_slice::<InstalledReceipt>(&bytes) else { continue };
        if receipt.component != COMPONENT_ID
            || receipt.version != version
            || receipt.tag != format!("v{version}")
            || !(receipt.platform == platform_name || receipt.platform == WINDOWS_X64_PLATFORM)
        {
            continue;
        }
        let files = if !receipt.files.is_empty() {
            receipt.files
        } else if version == "0.1.0" {
            V0_1_0_ARCHIVE_FILES.iter().map(|s| (*s).to_string()).collect()
        } else {
            // No ownership list for this old version: leave it untouched rather than delete
            // files that may include user data.
            continue;
        };
        found.push(SupersededInstall { platform_dir, files });
    }
    (!found.is_empty()).then_some(found)
}

/// Convert a receipt/archive relative path to a plain relative path; refuse `..`, roots, prefixes
/// and any other component that could escape the platform folder.
fn safe_installer_rel(rel: &str) -> Option<PathBuf> {
    let path = Path::new(rel);
    if path.is_absolute() {
        return None;
    }
    let mut clean = PathBuf::new();
    for comp in path.components() {
        match comp {
            std::path::Component::Normal(part) => clean.push(part),
            _ => return None,
        }
    }
    (!clean.as_os_str().is_empty()).then_some(clean)
}

/// Join a validated relative path without traversing any link or junction inside the installed
/// folder, so an installer-listed path can never point outside the version folder.
fn installer_file_path(platform_dir: &Path, rel: &Path) -> Option<PathBuf> {
    let comps: Vec<_> = rel.components().collect();
    let mut cur = platform_dir.to_path_buf();
    for (i, comp) in comps.iter().enumerate() {
        let std::path::Component::Normal(part) = comp else { return None };
        cur.push(part);
        if i + 1 < comps.len() {
            let meta = fs::symlink_metadata(&cur).ok()?;
            if reparse::metadata_is_link(&cur, &meta) || !meta.is_dir() {
                return None;
            }
        }
    }
    Some(cur)
}

/// Remove empty directories bottom-up inside `dir`; true only when `dir` itself was removed.
fn prune_empty_dirs(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else { return false };
    let mut empty = true;
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else { empty = false; continue };
        if reparse::metadata_is_link(&path, &meta) || !meta.is_dir() || !prune_empty_dirs(&path) {
            empty = false;
        }
    }
    empty && fs::remove_dir(dir).is_ok()
}

/// Removes only installer-written files of one superseded install, then prunes directories left
/// empty. User files are never touched and keep their directories. Returns true when every
/// installer file (including the receipt) was removed.
fn clean_superseded_install(version_dir: &Path, install: &SupersededInstall) -> bool {
    let mut rels: Vec<PathBuf> = Vec::new();
    for rel in &install.files {
        let Some(clean) = safe_installer_rel(rel) else { continue };
        if clean != Path::new(RECEIPT) && !rels.contains(&clean) {
            rels.push(clean);
        }
    }
    rels.sort();
    let mut failed = false;
    for rel in rels {
        let Some(path) = installer_file_path(&install.platform_dir, &rel) else { continue };
        let Ok(meta) = fs::symlink_metadata(&path) else { continue };
        if reparse::metadata_is_link(&path, &meta) || !meta.is_file() {
            continue;
        }
        if fs::remove_file(&path).is_err() {
            failed = true;
        }
    }
    // Remove the receipt last; if an earlier file could not be removed keep it so the next run can
    // retry instead of losing the ownership record.
    if !failed {
        let receipt_path = install.platform_dir.join(RECEIPT);
        if let Ok(meta) = fs::symlink_metadata(&receipt_path) {
            if !reparse::metadata_is_link(&receipt_path, &meta) && meta.is_file() {
                failed = fs::remove_file(&receipt_path).is_err();
            }
        }
    }
    prune_empty_dirs(version_dir);
    !failed
}

/// Resolve symlinks/junctions in `path` without requiring the leaf to exist: canonicalize the
/// longest existing ancestor and re-append the remaining components. `None` means the path exists
/// but could not be resolved safely (or has no resolvable ancestor); callers then refuse to delete.
fn resolve_path_aliases(path: &Path) -> Option<PathBuf> {
    if let Ok(resolved) = fs::canonicalize(path) {
        return Some(resolved);
    }
    if fs::symlink_metadata(path).is_ok() {
        return None;
    }
    let absolute = std::path::absolute(path).ok()?;
    let mut tail: Vec<OsString> = Vec::new();
    let mut cur = absolute.as_path();
    loop {
        if let Ok(resolved) = fs::canonicalize(cur) {
            let mut out = resolved;
            for name in tail.iter().rev() {
                out.push(name);
            }
            return Some(out);
        }
        let parent = cur.parent()?;
        let name = cur.file_name()?.to_os_string();
        tail.push(name);
        cur = parent;
    }
}

fn path_components(path: &Path) -> Vec<String> {
    path.components()
        .map(|c| {
            let s = c.as_os_str().to_string_lossy().into_owned();
            if cfg!(windows) { s.to_ascii_lowercase() } else { s }
        })
        .collect()
}

fn components_within(path: &[String], dir: &[String]) -> bool {
    path.len() >= dir.len() && path[..dir.len()] == dir[..]
}

/// True when any protected path equals, contains or lies inside `version_dir`, comparing both
/// resolved filesystem paths (junctions/symlinks) and path spellings. If a path cannot be resolved
/// safely, returns true so the folder is not deleted.
fn is_protected_folder(version_dir: &Path, protected: &[PathBuf]) -> bool {
    let Some(version_real) = resolve_path_aliases(version_dir) else { return true };
    let version_real = path_components(&version_real);
    let version_abs = path_components(&std::path::absolute(version_dir).unwrap_or_else(|_| version_dir.to_path_buf()));
    for p in protected {
        let Some(p_real) = resolve_path_aliases(p) else { return true };
        let p_real = path_components(&p_real);
        let p_abs = path_components(&std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf()));
        for (a, b) in [(&p_real, &version_real), (&p_abs, &version_abs), (&p_real, &version_abs), (&p_abs, &version_real)] {
            if components_within(a, b) || components_within(b, a) {
                return true;
            }
        }
    }
    false
}

/// Removes installer-written files of superseded Plinth Live engine versions under
/// `<library>/components/live-engine/<version>/`, then removes directories left empty.
///
/// Deliberately narrow:
/// * only runs when a current pinned bundle is installed and verified healthy;
/// * only acts on a direct version folder whose name is not pinned by any current bundle and
///   that carries a matching Plinth `live-engine` receipt; only files the installer wrote (the
///   receipt's own list when present, otherwise the known v0.1.0 archive list) are deleted;
///   any extra user file stays with its folder, and models/voices/arbitrary folders are never
///   touched;
/// * skips a folder containing or inside any `protected` path (a chosen or running engine folder);
/// * best effort: removal failures are ignored and never block Live; returns version folders
///   that were completely removed.
pub fn cleanup_superseded_versions(lib: &Library, protected: &[PathBuf]) -> Vec<PathBuf> {
    let specs = [&CUDA_HYBRID, &VULKAN_STANDALONE];
    let current = current_bundle_versions();
    if !specs.iter().any(|spec| healthy(&target_dir_for(lib, spec), spec).ok() == Some(true)) {
        return Vec::new();
    }
    let components = lib.root().join("components");
    let root = component_root(lib);
    if is_real_dir(&components).ok() != Some(true) || is_real_dir(&root).ok() != Some(true) {
        return Vec::new();
    }
    let Ok(entries) = fs::read_dir(&root) else { return Vec::new() };
    let mut removed = Vec::new();
    for entry in entries.flatten() {
        let version_dir = entry.path();
        let Ok(version) = entry.file_name().into_string() else { continue };
        if current.contains(&version.as_str()) {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&version_dir) else { continue };
        if reparse::metadata_is_link(&version_dir, &meta) || !meta.is_dir() {
            continue;
        }
        let Some(installs) = superseded_install_files(&version_dir, &version) else { continue };
        if is_protected_folder(&version_dir, protected) {
            continue;
        }
        for install in &installs {
            clean_superseded_install(&version_dir, install);
        }
        if !version_dir.exists() {
            removed.push(version_dir);
        }
    }
    removed.sort();
    removed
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
pub fn bytes_needed_for_install_with_archive_for(spec: &BundleSpec, archive_present: bool, archive_allocated: u64) -> u64 {
    spec.unpacked_bytes + if archive_present { 0 } else { spec.asset_size.saturating_sub(archive_allocated.min(spec.asset_size)) }
}

pub fn bytes_needed_for_install_with_archive(archive_present: bool, archive_allocated: u64) -> u64 {
    bytes_needed_for_install_with_archive_for(&CUDA_HYBRID, archive_present, archive_allocated)
}

pub fn bytes_needed_for_install_for(spec: &BundleSpec, archive_present: bool) -> u64 {
    bytes_needed_for_install_with_archive_for(spec, archive_present, 0)
}

pub fn bytes_needed_for_install(archive_present: bool) -> u64 {
    bytes_needed_for_install_for(&CUDA_HYBRID, archive_present)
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

fn fetch_archive(lib: &Library, options: &InstallOptions, sink: &dyn Progress, spec: &BundleSpec) -> Result<PathBuf> {
    let dest = lib.downloads_dir().join(spec.asset_name);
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
    let archive_ready = fs::metadata(&dest).is_ok_and(|m| m.is_file() && m.len() == spec.asset_size);
    let downloads = lib.downloads_dir();
    let (part_path, _) = plinth_runtime::download::state::part_paths(&downloads, "asset", &spec.asset_sha256[..16], spec.asset_name);
    let archive_allocated = fs::metadata(&part_path).map(|m| m.len()).unwrap_or(0);
    let reserve = plinth_runtime::download::DEFAULT_SPACE_RESERVE_BYTES;
    check_free_space(&downloads, bytes_needed_for_install_with_archive_for(spec, archive_ready, archive_allocated), reserve)?;
    let request = DownloadRequest {
        urls: options.mirrors.candidates(spec.asset_url),
        dest: dest.clone(),
        expected_sha256: spec.asset_sha256.to_string(),
        expected_size: spec.asset_size,
    };
    let result = match &options.downloader {
        Some(dl) => dl.download(&request, sink),
        None => {
            let cfg = crate::download::engine_asset_config_with_proxy(options.proxy.as_deref());
            RuntimeDownloader::with_config(lib.root(), cfg)?.download(&request, sink)
        }
    };
    result.map_err(|e| match e {
        Error::Download { url, reason } => Error::Download { url, reason: format!("{} ({}) could not be fetched: {reason}", spec.asset_name, spec.asset_size) },
        other => other,
    })?;
    Ok(dest)
}

/// Checks the archive bytes against the compile-time pin after the downloader returned.
fn verify_archive(path: &Path, spec: &BundleSpec) -> Result<()> {
    let meta = fs::symlink_metadata(path).at(path)?;
    if reparse::metadata_is_link(path, &meta) || !meta.is_file() {
        return Err(Error::Unsupported(format!("{} is not a regular downloaded archive", path.display())));
    }
    let actual_size = meta.len();
    if actual_size != spec.asset_size {
        return Err(Error::SizeMismatch { path: path.to_path_buf(), expected: spec.asset_size, actual: actual_size });
    }
    let actual_sha = sha256_file(path)?;
    if !actual_sha.eq_ignore_ascii_case(spec.asset_sha256) {
        return Err(Error::HashMismatch { path: path.to_path_buf(), expected: spec.asset_sha256.to_string(), actual: actual_sha });
    }
    Ok(())
}

fn verify_exe(dir: &Path, name: &str, size: u64, sha: &str, archive: &str) -> Result<()> {
    let exe = dir.join(name);
    let meta = fs::symlink_metadata(&exe).map_err(|e| Error::Archive { archive: PathBuf::from(archive), reason: format!("the archive has no {name} ({e})") })?;
    if reparse::metadata_is_link(&exe, &meta) || !meta.is_file() {
        return Err(Error::Archive { archive: PathBuf::from(archive), reason: format!("{name} is not a regular file in the archive") });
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

fn verify_extracted(dir: &Path, spec: &BundleSpec) -> Result<()> {
    verify_exe(dir, SERVER_EXE, spec.server_size, spec.server_sha256, spec.asset_name)?;
    if let Some((name, size, sha)) = spec.poly {
        verify_exe(dir, name, size, sha, spec.asset_name)?;
    }
    for rel in spec.required_files {
        let p = dir.join(rel);
        let meta = fs::symlink_metadata(&p).map_err(|e| Error::Archive { archive: PathBuf::from(spec.asset_name), reason: format!("the archive has no {rel} ({e})") })?;
        if reparse::metadata_is_link(&p, &meta) || !meta.is_file() {
            return Err(Error::Archive { archive: PathBuf::from(spec.asset_name), reason: format!("{rel} is not a regular file in the archive") });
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

fn install_package(lib: &Library, sink: &dyn Progress, options: &InstallOptions, spec: &BundleSpec) -> Result<LiveEngineStatus> {
    let _lock = lock_component(lib)?;
    let components = lib.root().join("components");
    let root = component_root(lib);
    let version_dir = root.join(spec.version);
    check_real_dir_if_exists(&components)?;
    check_real_dir_if_exists(&root)?;
    check_real_dir_if_exists(&version_dir)?;
    let target = target_dir_for(lib, spec);
    let partial = partial_dir_for(&target);

    if healthy(&target, spec)? {
        clean_partial(&partial)?;
        return Ok(installed_status(lib, spec));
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
        let archive = fetch_archive(lib, options, sink, spec)?;
        verify_archive(&archive, spec)?;
        if sink.cancelled() {
            return Err(Error::Cancelled);
        }
        let budget = lib.budget()?;
        extract_package(&archive, &partial, sink, budget.as_ref())?;
        if sink.cancelled() {
            return Err(Error::Cancelled);
        }
        verify_extracted(&partial, spec)?;
        let mut receipt = Receipt::expected(spec);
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
    let archive = lib.downloads_dir().join(spec.asset_name);
    if reparse::cache_file_kind(&archive) != reparse::CacheFileKind::Protected {
        let _ = fs::remove_file(&archive);
    }
    Ok(installed_status(lib, spec))
}

/// Installs the pinned bundle chosen for this hardware into `<library>/components/live-engine`.
/// A healthy copy makes this a no-op; a cancelled/failed attempt leaves the archive for resume.
pub fn install_bundle(lib: &Library, sink: &dyn Progress, options: &InstallOptions, bundle: BundleId) -> Result<LiveEngineStatus> {
    if !cfg!(all(windows, target_arch = "x86_64")) {
        return Err(Error::Unsupported("The Live engine is available only for Windows x64".into()));
    }
    install_package(lib, sink, options, bundle.spec())
}

/// Installs the CUDA hybrid bundle (kept for existing callers).
pub fn install(lib: &Library, sink: &dyn Progress, options: &InstallOptions) -> Result<LiveEngineStatus> {
    install_bundle(lib, sink, options, BundleId::CudaHybrid)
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
    fn pins_match_the_published_v0_1_1_cuda_release_and_the_draft_vulkan_bundle() {
        assert_eq!(VERSION, "0.1.1");
        assert_eq!(TAG, "v0.1.1");
        assert_eq!(VULKAN_VERSION, "0.1.2");
        assert_eq!(VULKAN_TAG, "v0.1.2");
        assert_eq!(current_bundle_versions(), ["0.1.1", "0.1.2"]);
        assert!(ASSET_URL.ends_with(&format!("/{TAG}/{ASSET_NAME}")));
        assert_eq!(ASSET_SHA256.len(), 64);
        assert_eq!(SERVER_EXE_SHA256.len(), 64);
        assert_eq!(POLY_EXE_SHA256.len(), 64);
        assert!(ASSET_SIZE > 700_000_000);
        assert_eq!(bytes_needed_for_install(false), ASSET_SIZE + UNPACKED_BYTES);
        assert_eq!(bytes_needed_for_install(true), UNPACKED_BYTES);
        assert_eq!(bytes_needed_for_install_with_archive(false, ASSET_SIZE), UNPACKED_BYTES, "a preallocated archive needs no extra space");
        assert_eq!(bytes_needed_for_install_with_archive(false, ASSET_SIZE / 2), UNPACKED_BYTES + ASSET_SIZE - ASSET_SIZE / 2, "only the unallocated archive tail counts");
        let vk = &VULKAN_STANDALONE;
        assert_eq!(vk.id, BundleId::VulkanStandalone);
        assert!(vk.poly.is_none());
        assert_eq!(vk.asset_sha256.len(), 64);
        assert_eq!(vk.server_sha256.len(), 64);
        assert!(vk.asset_size < ASSET_SIZE / 10, "Vulkan bundle is an order of magnitude smaller than the CUDA hybrid bundle");
        assert!(VULKAN_ASSET_URL.ends_with(&format!("/{VULKAN_TAG}/{VULKAN_ASSET_NAME}")));
        assert!(vk.required_files.contains(&"THIRD_PARTY_NOTICES.md"));
        assert!(vk.required_files.contains(&"licenses/Plinth-Live-Engine-LICENSE.txt"));
        assert!(vk.required_files.contains(&"licenses/vulkan/shaderc-LICENSE.txt"));
        assert_eq!(bytes_needed_for_install_for(vk, false), VULKAN_ASSET_SIZE + VULKAN_UNPACKED_BYTES);
        assert_eq!(bytes_needed_for_install_for(vk, true), VULKAN_UNPACKED_BYTES);
        assert_eq!(BundleId::parse("vulkan_standalone"), Some(BundleId::VulkanStandalone));
        assert_eq!(BundleId::parse("cuda_hybrid"), Some(BundleId::CudaHybrid));
    }

    #[test]
    fn support_keeps_cuda_for_covered_nvidia_and_sends_amd_intel_and_pre_turing_to_vulkan() {
        let windows = cfg!(all(windows, target_arch = "x86_64"));
        // Tested CUDA hybrid cards: RTX 40 sm_89 and RTX 50 sm_120 (tested on an RTX 5080 Laptop
        // on 2027-01-01) get no warning.
        for (name, cc) in [("NVIDIA GeForce RTX 4080 SUPER", "8.9"), ("NVIDIA GeForce RTX 5080", "12.0"), ("NVIDIA GeForce RTX 5070 Ti", "12.0")] {
            let st = support(&hw(vec![gpu(name, GpuVendor::Nvidia, Some(cc))]));
            if windows {
                assert_eq!(st, Support { supported: true, reason: None, warning: None, bundle: Some("cuda_hybrid"), kind: Some("hybrid") }, "{name}");
            } else {
                assert_eq!(st.reason, Some("unsupported_os"), "{name}");
                assert!(!st.supported, "{name}");
                assert_eq!(st.bundle, None, "{name}");
            }
        }
        // Turing RTX 20/16 and Ampere RTX 30 / A-series cards stay covered by the bundle but untested:
        // CUDA hybrid with the one-line untested_gpu warning.
        for (name, cc) in [("NVIDIA GeForce RTX 3080", "8.6"), ("NVIDIA GeForce RTX 3090", "8.6"), ("NVIDIA GeForce RTX 2080 Ti", "7.5"), ("NVIDIA GeForce GTX 1660", "7.5")] {
            let st = support(&hw(vec![gpu(name, GpuVendor::Nvidia, Some(cc))]));
            assert_eq!(st.supported, windows, "{name}");
            if windows {
                assert_eq!(st.bundle, Some("cuda_hybrid"), "{name}");
                assert_eq!(st.kind, Some("hybrid"), "{name}");
                assert_eq!(st.warning, Some("untested_gpu"), "{name}");
            }
        }
        // GPU0 covered CUDA card decides (PR #821 multi-GPU rule): 3090 + 4080 stays CUDA with warning.
        let mixed = hw(vec![gpu("RTX 3090", GpuVendor::Nvidia, Some("8.6")), gpu("RTX 4080", GpuVendor::Nvidia, Some("8.9"))]);
        if windows {
            assert_eq!(support(&mixed).bundle, Some("cuda_hybrid"));
            assert_eq!(support(&mixed).warning, Some("untested_gpu"));
        }
        // Pre-Turing NVIDIA (Pascal/Volta): CUDA 13 cannot target them, so Vulkan experimental instead of a refusal.
        for (name, cc) in [("NVIDIA GeForce GTX 1080", "6.1"), ("NVIDIA Tesla V100", "7.0"), ("NVIDIA GeForce GTX 1080", "6.1")] {
            let st = support(&hw(vec![gpu(name, GpuVendor::Nvidia, Some(cc))]));
            assert_eq!(st.supported, windows, "{name}");
            if windows {
                assert_eq!(st.bundle, Some("vulkan_standalone"), "{name}");
                assert_eq!(st.kind, Some("llama_cpp"), "{name}");
                assert_eq!(st.warning, Some("vulkan_experimental"), "{name}");
            }
        }
        // Unknown compute capability on a clearly old name also goes to Vulkan.
        let pre = support(&hw(vec![gpu("NVIDIA GeForce GTX 1080", GpuVendor::Nvidia, None)]));
        assert_eq!(pre.supported, windows);
        if windows {
            assert_eq!(pre.bundle, Some("vulkan_standalone"));
            assert_eq!(pre.warning, Some("vulkan_experimental"));
        }
        // Unknown compute capability and not clearly old: CUDA untested warning, as PR #821.
        let unknown = support(&hw(vec![gpu("NVIDIA Some New Card", GpuVendor::Nvidia, None)]));
        if windows {
            assert_eq!(unknown.bundle, Some("cuda_hybrid"));
            assert_eq!(unknown.warning, Some("untested_gpu"));
        }
        // AMD and Intel: experimental Vulkan standalone, best discrete card chosen.
        let amd = hw(vec![gpu("AMD Radeon RX 7900 XTX", GpuVendor::Amd, None)]);
        let st = support(&amd);
        assert_eq!(st.supported, windows);
        if windows {
            assert_eq!(st.bundle, Some("vulkan_standalone"));
            assert_eq!(st.kind, Some("llama_cpp"));
            assert_eq!(st.warning, Some("vulkan_experimental"));
            assert_eq!(selected_gpu(&amd).map(|g| g.name.as_str()), Some("AMD Radeon RX 7900 XTX"));
        }
        let intel = hw(vec![gpu("Intel(R) Arc(TM) A770 Graphics", GpuVendor::Intel, None)]);
        let st = support(&intel);
        assert_eq!(st.supported, windows);
        if windows {
            assert_eq!(st.bundle, Some("vulkan_standalone"));
            assert_eq!(st.warning, Some("vulkan_experimental"));
        }
        // AMD iGPU first plus RTX 4080: Vulkan chooses the best discrete card.
        let mut big = gpu("NVIDIA GeForce RTX 4080 SUPER", GpuVendor::Nvidia, Some("8.9"));
        big.vram_total_mib = Some(32_760);
        let mixed_vk = hw(vec![gpu("AMD Radeon(TM) 610M", GpuVendor::Amd, None), big]);
        if windows {
            assert_eq!(support(&mixed_vk).bundle, Some("vulkan_standalone"));
            assert_eq!(support(&mixed_vk).warning, Some("vulkan_experimental"));
            assert_eq!(selected_gpu(&mixed_vk).map(|g| g.name.as_str()), Some("NVIDIA GeForce RTX 4080 SUPER"));
        }
        // Integrated GPU reports shared RAM as VRAM; low free system RAM warns clearly (never refuses).
        let mut igpu = gpu("AMD Radeon(TM) 610M", GpuVendor::Amd, None);
        igpu.integrated = true;
        let mut laptop = hw(vec![igpu.clone()]);
        laptop.memory = Some(MemoryInfo { total_bytes: 32 << 30, free_bytes: 17 << 30 });
        let st = support(&laptop);
        assert_eq!(st.supported, windows);
        if windows {
            assert_eq!(st.bundle, Some("vulkan_standalone"));
            assert_eq!(st.warning, Some("igpu_ram_short"));
        }
        let mut desktop_igpu = hw(vec![igpu]);
        desktop_igpu.memory = Some(MemoryInfo { total_bytes: 64 << 30, free_bytes: 52 << 30 });
        if windows {
            assert_eq!(support(&desktop_igpu).warning, Some("vulkan_experimental"));
        }
        let none = hw(vec![]);
        assert!(!support(&none).supported);
        assert_eq!(support(&none).reason, Some(if windows { "unsupported_gpu" } else { "unsupported_os" }));
        let other = hw(vec![gpu("Some Accelerator", GpuVendor::Other, None)]);
        if windows {
            assert_eq!(support(&other).reason, Some("unsupported_gpu"));
        }
    }

    #[test]
    fn non_windows_hosts_report_unsupported_os_for_good_hardware() {
        if cfg!(all(windows, target_arch = "x86_64")) {
            return;
        }
        let st = support(&hw(vec![gpu("RTX 4080", GpuVendor::Nvidia, Some("8.9"))]));
        assert_eq!(st.reason, Some("unsupported_os"));
        assert!(!st.supported);
        assert_eq!(st.bundle, None);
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
            assert_eq!(st.bundle, Some("cuda_hybrid"));
            assert_eq!(st.warning, None);
            assert_eq!(st.dir, st.component_dir.join(VERSION).join(WINDOWS_X64_PLATFORM));
        } else {
            assert_eq!(st.state, "unsupported");
            assert_eq!(st.reason, Some("unsupported_os"));
            assert_eq!(st.download_bytes, 0);
        }
        assert_eq!(st.pinned_version, "0.1.1");
        assert_eq!(st.asset.sha256, ASSET_SHA256);
        assert_eq!(st.component_dir, lib.root().join("components").join(COMPONENT_ID));
        assert_eq!(installed_dir(&lib), None);

        // AMD/Intel get the Vulkan bundle instead of "unsupported": installable, with one warning.
        let amd = hw(vec![gpu("AMD Radeon RX 7900 XTX", GpuVendor::Amd, None)]);
        let st = status(&lib, &amd);
        assert_eq!(st.supported, cfg!(all(windows, target_arch = "x86_64")));
        if cfg!(all(windows, target_arch = "x86_64")) {
            assert_eq!(st.state, "not_installed");
            assert_eq!(st.bundle, Some("vulkan_standalone"));
            assert_eq!(st.kind, Some("llama_cpp"));
            assert_eq!(st.warning, Some("vulkan_experimental"));
            assert_eq!(st.asset.name, VULKAN_ASSET_NAME);
            assert_eq!(st.download_bytes, VULKAN_ASSET_SIZE);
            assert_eq!(st.pinned_version, VULKAN_VERSION);
            assert_eq!(st.dir, st.component_dir.join(VULKAN_VERSION).join("windows-x64-vulkan"));
        }
    }

    #[test]
    fn no_real_gpu_or_unknown_vendor_is_the_only_hardware_refusal() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let none = hw(vec![]);
        let st = status(&lib, &none);
        assert!(!st.supported);
        assert_eq!(st.state, "unsupported");
        assert_eq!(st.download_bytes, 0);
        if cfg!(all(windows, target_arch = "x86_64")) {
            assert_eq!(st.reason, Some("unsupported_gpu"));
        }
        let other = hw(vec![gpu("Some Accelerator", GpuVendor::Other, None)]);
        if cfg!(all(windows, target_arch = "x86_64")) {
            assert_eq!(support(&other).reason, Some("unsupported_gpu"));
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

    fn write_healthy_current_vulkan(lib: &Library) -> PathBuf {
        let dir = target_dir_for(lib, &VULKAN_STANDALONE);
        fs::create_dir_all(&dir).unwrap();
        let exe = File::create(dir.join(SERVER_EXE)).unwrap();
        exe.set_len(VULKAN_SERVER_EXE_SIZE).unwrap();
        for rel in VULKAN_STANDALONE.required_files {
            let p = dir.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, b"notice").unwrap();
        }
        let mut receipt = Receipt::expected(&VULKAN_STANDALONE);
        receipt.installed_at = "2027-01-01T00:00:00Z".into();
        fs::write(dir.join(RECEIPT), serde_json::to_vec_pretty(&receipt).unwrap()).unwrap();
        assert!(healthy(&dir, &VULKAN_STANDALONE).unwrap(), "test fixture must be a verified current install");
        dir
    }

    fn write_superseded_engine_folder(lib: &Library, version: &str, with_receipt: bool) -> PathBuf {
        let platform = WINDOWS_X64_PLATFORM;
        let dir = component_root(lib).join(version).join(platform);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(SERVER_EXE), b"old engine").unwrap();
        if with_receipt {
            let receipt = serde_json::json!({
                "schema": 1, "component": COMPONENT_ID, "version": version, "tag": format!("v{version}"),
                "platform": platform, "asset": { "name": "old.zip", "size": 10, "sha256": "00" },
                "server_exe": SERVER_EXE, "server_size": 10, "server_sha256": "00",
                "poly_exe": POLY_EXE, "poly_size": 10, "poly_sha256": "00",
                "installed_at": "2026-12-31T00:00:00Z",
            });
            fs::write(dir.join(RECEIPT), serde_json::to_vec(&receipt).unwrap()).unwrap();
        }
        component_root(lib).join(version)
    }

    #[test]
    fn cleanup_removes_nothing_without_a_verified_current_engine() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let old = write_superseded_engine_folder(&lib, "0.1.0", true);
        let removed = cleanup_superseded_versions(&lib, &[]);
        assert!(removed.is_empty(), "no current engine installed, nothing removed: {removed:?}");
        assert!(old.is_dir(), "superseded folder stays until a current engine is verified");
    }

    #[test]
    fn cleanup_removes_superseded_and_keeps_current_cuda_and_vulkan() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let old = write_superseded_engine_folder(&lib, "0.1.0", true);
        let cuda = component_root(&lib).join(VERSION);
        fs::create_dir_all(cuda.join(WINDOWS_X64_PLATFORM)).unwrap();
        fs::write(cuda.join("keep.txt"), b"current CUDA").unwrap();
        let vk = write_healthy_current_vulkan(&lib);
        let removed = cleanup_superseded_versions(&lib, &[]);
        assert_eq!(removed, vec![old.clone()]);
        assert!(!old.exists(), "superseded v0.1.0 removed");
        assert!(cuda.join("keep.txt").is_file(), "current CUDA version folder kept");
        assert!(healthy(&vk, &VULKAN_STANDALONE).unwrap(), "current Vulkan version folder kept and still verified");
        // A version-looking folder without a Plinth receipt is not ours and is left alone.
        let stray = component_root(&lib).join("0.0.9").join(WINDOWS_X64_PLATFORM);
        fs::create_dir_all(&stray).unwrap();
        fs::write(stray.join("mine.txt"), b"user data").unwrap();
        assert!(cleanup_superseded_versions(&lib, &[]).is_empty());
        assert!(stray.join("mine.txt").is_file());
    }

    #[test]
    fn cleanup_keeps_extra_user_files_in_a_superseded_engine_folder() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let old = write_superseded_engine_folder(&lib, "0.1.0", true);
        let platform = old.join(WINDOWS_X64_PLATFORM);
        fs::create_dir_all(platform.join("licenses/runtime")).unwrap();
        fs::write(platform.join("llama.dll"), b"installer dll").unwrap();
        fs::write(platform.join("licenses/runtime/OpenSSL-LICENSE.txt"), b"installer license").unwrap();
        let notes = platform.join("my-notes.txt");
        fs::write(&notes, b"user notes").unwrap();
        let custom = platform.join("my-models");
        fs::create_dir_all(&custom).unwrap();
        fs::write(custom.join("model.gguf"), b"user model").unwrap();
        let _vk = write_healthy_current_vulkan(&lib);
        let removed = cleanup_superseded_versions(&lib, &[]);
        assert!(removed.is_empty(), "the folder stays for the user's file: {removed:?}");
        assert!(!platform.join(SERVER_EXE).exists(), "installer executable removed");
        assert!(!platform.join("llama.dll").exists(), "installer dll removed");
        assert!(!platform.join("licenses").exists(), "empty installer directories removed");
        assert!(!platform.join(RECEIPT).exists(), "installer receipt removed");
        assert_eq!(fs::read(&notes).unwrap(), b"user notes", "user file stays with its folder");
        assert_eq!(fs::read(custom.join("model.gguf")).unwrap(), b"user model", "user folder stays");
        assert!(old.is_dir(), "superseded version folder is kept for the user's file");
        // Without the receipt the folder is not ours any more: another run leaves it alone.
        assert!(cleanup_superseded_versions(&lib, &[]).is_empty());
        assert_eq!(fs::read(&notes).unwrap(), b"user notes");
    }

    #[test]
    fn cleanup_uses_the_receipt_file_list_when_present() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let old = write_superseded_engine_folder(&lib, "0.1.0", true);
        let platform = old.join(WINDOWS_X64_PLATFORM);
        fs::write(platform.join("listed-installer.bin"), b"installer").unwrap();
        fs::write(platform.join("user-file.txt"), b"user").unwrap();
        let receipt = serde_json::json!({
            "component": COMPONENT_ID, "version": "0.1.0", "tag": "v0.1.0", "platform": WINDOWS_X64_PLATFORM,
            "files": [SERVER_EXE, "listed-installer.bin"],
        });
        fs::write(platform.join(RECEIPT), serde_json::to_vec(&receipt).unwrap()).unwrap();
        let _vk = write_healthy_current_vulkan(&lib);
        let removed = cleanup_superseded_versions(&lib, &[]);
        assert!(removed.is_empty(), "the folder stays for the user's file: {removed:?}");
        assert!(!platform.join(SERVER_EXE).exists(), "listed installer exe removed");
        assert!(!platform.join("listed-installer.bin").exists(), "listed installer file removed");
        assert!(!platform.join(RECEIPT).exists(), "installer receipt removed");
        assert_eq!(fs::read(platform.join("user-file.txt")).unwrap(), b"user", "unlisted user file stays");
        assert!(platform.join("user-file.txt").is_file());
    }

    #[cfg(windows)]
    fn directory_alias(link: &Path, target: &Path) -> bool {
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    #[cfg(unix)]
    fn directory_alias(link: &Path, target: &Path) -> bool {
        std::os::unix::fs::symlink(target, link).is_ok()
    }

    #[cfg(not(any(windows, unix)))]
    fn directory_alias(_link: &Path, _target: &Path) -> bool {
        false
    }

    #[test]
    fn cleanup_keeps_chosen_engine_selected_through_directory_alias() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let old = write_superseded_engine_folder(&lib, "0.1.0", true);
        let _vk = write_healthy_current_vulkan(&lib);
        let alias = t.path().join("chosen-engine-link");
        assert!(directory_alias(&alias, &old.join(WINDOWS_X64_PLATFORM)), "test needs a junction or symlink alias");
        let removed = cleanup_superseded_versions(&lib, &[alias.clone()]);
        assert!(removed.is_empty(), "a chosen alias protects the superseded folder: {removed:?}");
        assert!(old.is_dir());
        let alias_root = t.path().join("chosen-version-link");
        assert!(directory_alias(&alias_root, &old));
        assert!(cleanup_superseded_versions(&lib, &[alias_root]).is_empty());
        assert!(old.is_dir());
        assert!(cleanup_superseded_versions(&lib, &[alias]).is_empty());
        let removed = cleanup_superseded_versions(&lib, &[]);
        assert_eq!(removed, vec![old.clone()]);
        assert!(!old.exists());
    }

    #[test]
    fn cleanup_keeps_user_chosen_and_running_engine_folders() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let old = write_superseded_engine_folder(&lib, "0.1.0", true);
        let vk = write_healthy_current_vulkan(&lib);
        let chosen = old.join(WINDOWS_X64_PLATFORM);
        let removed = cleanup_superseded_versions(&lib, &[chosen.clone()]);
        assert!(removed.is_empty(), "a user-chosen engine folder inside a superseded version is kept");
        assert!(chosen.is_dir());
        let running = chosen.join(SERVER_EXE);
        let removed = cleanup_superseded_versions(&lib, &[old.clone(), running]);
        assert!(removed.is_empty(), "a running engine's folder is kept");
        assert!(old.is_dir());
        // Without protection the same superseded folder is removed, while the current one stays.
        let removed = cleanup_superseded_versions(&lib, &[]);
        assert_eq!(removed, vec![old.clone()]);
        assert!(!old.exists());
        assert!(vk.is_dir());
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
