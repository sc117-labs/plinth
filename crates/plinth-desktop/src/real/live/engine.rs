//! Local MiniCPM-o 5.5 engine directory resolution, launch parameters and the loopback
//! llama-omni-server HTTP / WebSocket bridge.
//!
//! The webview never opens a network socket for Live: Rust starts the engine on 127.0.0.1,
//! calls `POST /v1/stream/omni_init` first, and only after it answers `{"success":true}` opens
//! `WS /backend`. Audio and frames stay in memory between IPC and that loopback socket.

use super::super::state::{gib, App};
use futures_util::{SinkExt, StreamExt};
use plinth_runtime::HardwareProfile;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::sync::{mpsc, Mutex};
use tokio_tungstenite::tungstenite::Message;

pub const MODEL_FILE: &str = "MiniCPM-o-5_5-Q4_K_M.gguf";
pub const FIT_MODEL_FILE: &str = "MiniCPM-o-5_5-FIT-Q4_K_S.gguf";
pub const LEGACY_FIT_MODEL_FILE: &str = "FIT-Q4-Min.gguf";
pub const FIT_MODEL_FILES: &[&str] = &[FIT_MODEL_FILE, LEGACY_FIT_MODEL_FILE];
pub const ABLITERATED_FIT_MODEL_FILE: &str = "MiniCPM-o-5_5-abliterated-FIT-Q4_K_S.gguf";

/// The two Live model choices: the original FIT release (the default) and the optional abliterated FIT release.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelVariant {
    Original,
    Abliterated,
}

impl ModelVariant {
    pub const ALL: &'static [ModelVariant] = &[ModelVariant::Original, ModelVariant::Abliterated];

    pub fn id(self) -> &'static str {
        match self {
            ModelVariant::Original => "original",
            ModelVariant::Abliterated => "abliterated",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "original" | "standard" => Some(ModelVariant::Original),
            "abliterated" => Some(ModelVariant::Abliterated),
            _ => None,
        }
    }

    pub fn repo(self) -> &'static str {
        match self {
            ModelVariant::Original => FIT_MODEL_REPO,
            ModelVariant::Abliterated => ABLITERATED_FIT_MODEL_REPO,
        }
    }

    pub fn revision(self) -> &'static str {
        match self {
            ModelVariant::Original => FIT_MODEL_REVISION,
            ModelVariant::Abliterated => ABLITERATED_FIT_MODEL_REVISION,
        }
    }

    pub fn default_file(self) -> &'static str {
        match self {
            ModelVariant::Original => FIT_MODEL_FILE,
            ModelVariant::Abliterated => ABLITERATED_FIT_MODEL_FILE,
        }
    }

    pub fn tier_file(self, tier: &FitTier) -> &'static str {
        match self {
            ModelVariant::Original => tier.file,
            ModelVariant::Abliterated => tier.abliterated_file,
        }
    }

    pub fn tier_bytes(self, tier: &FitTier) -> u64 {
        match self {
            ModelVariant::Original => tier.bytes,
            ModelVariant::Abliterated => tier.abliterated_bytes,
        }
    }

    pub fn tier_sha256(self, tier: &FitTier) -> Option<&'static str> {
        match self {
            ModelVariant::Original => None,
            ModelVariant::Abliterated => Some(tier.abliterated_sha256),
        }
    }
}

/// One published quantization of the FIT models. `bytes` is exact when `exact` is set and the published size otherwise
/// (the tiers still uploading); the download reads the true size from the repository listing. The abliterated
/// fields pin the same tier of `SC117/MiniCPM-o-5_5-abliterated-FIT-GGUF` by exact size and SHA-256.
pub struct FitTier {
    pub id: &'static str,
    pub file: &'static str,
    pub bytes: u64,
    pub exact: bool,
    /// Shown as the one for little memory.
    pub low_memory: bool,
    /// Minimum / recommended video memory in GB from the simulated five-tier benchmark (`VRAM_BENCH_REPORT.md`).
    /// These are hints only: nothing is refused because of them.
    pub min_vram_gb: u32,
    pub recommended_vram_gb: u32,
    /// Below the recommended card size the experts spill to system RAM; these low tiers also need about this much
    /// free system RAM on a small card.
    pub small_card_ram_gb: Option<u32>,
    pub abliterated_file: &'static str,
    pub abliterated_bytes: u64,
    pub abliterated_sha256: &'static str,
}

/// The tiers the one-click download offers, in the order of the picker. The default is `FIT_MODEL_FILE` (Q4_K_S). Adding a tier is
/// one line here; the recognition below does not depend on this list. The abliterated release publishes the same five tiers.
pub const FIT_TIERS: &[FitTier] = &[
    FitTier { id: "Q4_K_S", file: FIT_MODEL_FILE, bytes: 18_391_250_208, exact: true, low_memory: false, min_vram_gb: 8, recommended_vram_gb: 16, small_card_ram_gb: Some(16), abliterated_file: "MiniCPM-o-5_5-abliterated-FIT-Q4_K_S.gguf", abliterated_bytes: 18_391_250_208, abliterated_sha256: "ffcd0a800720de8f106b673e086f33c74417e793d15b7d3346a61480f18f330c" },
    FitTier { id: "Q3_K_M", file: "MiniCPM-o-5_5-FIT-Q3_K_M.gguf", bytes: 15_503_491_360, exact: true, low_memory: true, min_vram_gb: 8, recommended_vram_gb: 12, small_card_ram_gb: Some(16), abliterated_file: "MiniCPM-o-5_5-abliterated-FIT-Q3_K_M.gguf", abliterated_bytes: 15_503_491_360, abliterated_sha256: "ffc1d9800f71c35b67fcc677d794763b1f788cc69ca1ae5d1c105af493af4e98" },
    FitTier { id: "Q4_K_M", file: "MiniCPM-o-5_5-FIT-Q4_K_M.gguf", bytes: 21_134_325_024, exact: true, low_memory: false, min_vram_gb: 10, recommended_vram_gb: 16, small_card_ram_gb: Some(16), abliterated_file: "MiniCPM-o-5_5-abliterated-FIT-Q4_K_M.gguf", abliterated_bytes: 21_134_325_024, abliterated_sha256: "f89359af3f61a5321e1c07d7f95ad6caf0ac92e3c6aa0400db8d2e89351f2994" },
    FitTier { id: "Q5_K_M", file: "MiniCPM-o-5_5-FIT-Q5_K_M.gguf", bytes: 24_563_168_576, exact: true, low_memory: false, min_vram_gb: 10, recommended_vram_gb: 24, small_card_ram_gb: None, abliterated_file: "MiniCPM-o-5_5-abliterated-FIT-Q5_K_M.gguf", abliterated_bytes: 24_563_168_544, abliterated_sha256: "20947c46aa0e1e8eecfb8c54865279fb7d625efea48c7f6cdb42251ab6adc6a4" },
    FitTier { id: "Q6_K", file: "MiniCPM-o-5_5-FIT-Q6_K.gguf", bytes: 28_358_161_088, exact: true, low_memory: false, min_vram_gb: 12, recommended_vram_gb: 24, small_card_ram_gb: None, abliterated_file: "MiniCPM-o-5_5-abliterated-FIT-Q6_K.gguf", abliterated_bytes: 28_358_161_056, abliterated_sha256: "fe288d43fa559f06c2408fc6521cefcc99556348644b560f4f01a1071aa453d4" },
];

/// The tier chosen from the card's total VRAM: a 16 GB card gets Q4_K_S, a 12 GB (or smaller) card
/// gets the low-memory Q3_K_M so it can spill fewer experts, and a 24 GB+ card gets Q5_K_M. Unknown
/// hardware keeps the historical default Q4_K_S. The person can still pick any tier.
pub fn recommended_tier(hw: &HardwareProfile) -> &'static FitTier {
    let card_mib = hw.gpus.iter().find(|g| !g.virtual_display).and_then(|g| g.vram_total_mib);
    let id = match card_mib {
        None => "Q4_K_S",
        // Driver-reported capacities sit a little below the nominal size (e.g. 16,303 MiB for a
        // 16 GB card, 24,564 MiB for 24 GB): use tolerant bands so the default matches the label.
        Some(m) if m < 15 * 1024 => "Q3_K_M",
        Some(m) if m < 23 * 1024 => "Q4_K_S",
        Some(_) => "Q5_K_M",
    };
    fit_tier(id).unwrap_or(&FIT_TIERS[0])
}

/// The picker of the one-click download for one model variant: every tier with its size and, when the hardware is known,
/// measured minimum/recommended VRAM hints plus the small-card RAM hint for low tiers. Hints only: nothing is refused.
pub fn tiers_json_for(hw: &HardwareProfile, variant: ModelVariant) -> Value {
    let card_mib = hw.gpus.iter().find(|g| !g.virtual_display).and_then(|g| g.vram_total_mib);
    let ram_free = hw.memory.as_ref().map(|m| m.free_bytes);
    let recommended = recommended_tier(hw).id;
    json!(FIT_TIERS.iter().map(|t| {
        let vram_hint = match card_mib {
            None => "unknown",
            Some(m) if m >= t.recommended_vram_gb as u64 * 1024 => "recommended",
            Some(m) if m >= t.min_vram_gb as u64 * 1024 => "minimum",
            Some(_) => "below_minimum",
        };
        let fits = card_mib.map(|m| m >= t.min_vram_gb as u64 * 1024);
        let small_card_ram_gb = t.small_card_ram_gb.filter(|_| vram_hint != "recommended");
        let ram_hint_ok = match (small_card_ram_gb, ram_free) {
            (Some(g), Some(free)) => Some(free >= g as u64 * 1024 * 1024 * 1024),
            _ => None,
        };
        json!({
            "id": t.id, "file": variant.tier_file(t), "bytes": variant.tier_bytes(t), "exact": t.exact, "default": t.id == recommended,
            "low_memory": t.low_memory, "fits": fits,
            "min_vram_gb": t.min_vram_gb, "recommended_vram_gb": t.recommended_vram_gb, "vram_hint": vram_hint,
            "small_card_ram_gb": small_card_ram_gb, "ram_hint_ok": ram_hint_ok,
        })
    }).collect::<Vec<_>>())
}

/// The picker for the default (original) model.
pub fn tiers_json(hw: &HardwareProfile) -> Value {
    tiers_json_for(hw, ModelVariant::Original)
}

pub fn fit_tier(id: &str) -> Option<&'static FitTier> {
    FIT_TIERS.iter().find(|t| t.id.eq_ignore_ascii_case(id))
}

/// An original FIT file, whatever its tier: `MiniCPM-o-5_5-FIT-<tier>.gguf`, or the legacy name.
pub fn is_original_fit_file_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n == LEGACY_FIT_MODEL_FILE.to_ascii_lowercase() || (n.starts_with("minicpm-o-5_5-fit-") && n.ends_with(".gguf"))
}

/// An abliterated FIT file: `MiniCPM-o-5_5-abliterated-FIT-<tier>.gguf`.
pub fn is_abliterated_fit_file_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.starts_with("minicpm-o-5_5-abliterated-fit-") && n.ends_with(".gguf")
}

/// Any FIT file, whatever the variant or tier.
pub fn is_fit_file_name(name: &str) -> bool {
    is_original_fit_file_name(name) || is_abliterated_fit_file_name(name)
}

pub fn fit_variant_of_file_name(name: &str) -> Option<ModelVariant> {
    if is_original_fit_file_name(name) {
        Some(ModelVariant::Original)
    } else if is_abliterated_fit_file_name(name) {
        Some(ModelVariant::Abliterated)
    } else {
        None
    }
}

/// The newest FIT file of one variant in a folder (a tier just downloaded is the one meant), ties by the default tier first.
pub fn find_fit_file_for(dir: &Path, variant: ModelVariant) -> Option<PathBuf> {
    let matches = |name: &str| match variant {
        ModelVariant::Original => is_original_fit_file_name(name),
        ModelVariant::Abliterated => is_abliterated_fit_file_name(name),
    };
    let mut found: Vec<(std::time::SystemTime, bool, PathBuf)> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|e| e.path().is_file() && e.file_name().to_str().is_some_and(matches))
        .map(|e| {
            let at = e.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
            let is_default = e.file_name().to_str() == Some(variant.default_file());
            (at, is_default, e.path())
        })
        .collect();
    found.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)).then(a.2.cmp(&b.2)));
    found.into_iter().next().map(|f| f.2)
}

/// The FIT file of a folder of either variant: the newest one, ties by the default tiers first.
pub fn find_fit_file(dir: &Path) -> Option<PathBuf> {
    let mut found: Vec<(std::time::SystemTime, bool, PathBuf)> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|e| e.path().is_file() && e.file_name().to_str().is_some_and(is_fit_file_name))
        .map(|e| {
            let at = e.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
            let name = e.file_name();
            let is_default = name.to_str() == Some(FIT_MODEL_FILE) || name.to_str() == Some(ABLITERATED_FIT_MODEL_FILE);
            (at, is_default, e.path())
        })
        .collect();
    found.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)).then(a.2.cmp(&b.2)));
    found.into_iter().next().map(|f| f.2)
}
pub const MODEL_REPO: &str = "openbmb/MiniCPM-o-5_5-gguf";
/// The repository of the one-click download: the FIT model with the audio, vision, TTS and token2wav files the pilot needs.
pub const FIT_MODEL_REPO: &str = "SC117/MiniCPM-o-5_5-FIT-GGUF";
/// The commit the one-click model download is pinned to. Every file is requested at this commit
/// and checked against the SHA-256 the repository listing publishes for it; a moving branch can
/// never change what a fresh profile downloads.
pub const FIT_MODEL_REVISION: &str = "f0e75ebe7854ab8b4bb1455212127e2c04110512";
/// The optional abliterated FIT release. It is still uploading, so the branch stays `main` while every
/// model file is pinned by exact size and SHA-256 in `FIT_TIERS` and the byte-identical companions are
/// shared from `FIT_MODEL_REPO` at its pinned commit.
pub const ABLITERATED_FIT_MODEL_REPO: &str = "SC117/MiniCPM-o-5_5-abliterated-FIT-GGUF";
pub const ABLITERATED_FIT_MODEL_REVISION: &str = "main";
pub const PINNED_VERSION: &str = "o5.5-93d02467";
pub const VRAM_FULL_GPU_GIB: f64 = 27.5;
pub const CONTEXT_SIZE: u32 = 32768;
/// The context length is the person's to choose; these bounds only keep the number a number the engine can be given. Nothing here
/// blocks a start for memory reasons: `context_warning` only says so.
pub const CONTEXT_MIN: u64 = 1024;
pub const CONTEXT_MAX: u64 = 4_194_304;
/// What the model was trained for (its GGUF says 262144); beyond it quality, not memory, is the doubt.
pub const CONTEXT_TRAINED: u64 = 262_144;
/// From this length on the KV cache alone takes noticeably more memory than the default.
pub const CONTEXT_HEAVY: u64 = 98_304;

/// The context lengths of the picker (Auto and these). 262144 is what the model was trained for.
pub const CONTEXT_CHOICES: &[u32] = &[16_384, 32_768, 65_536, 131_072, 262_144];
/// What a context length costs in VRAM on the hybrid stack: PolyStrata runs with `--kv q8_0` (measured in
/// `I:/worker/o55-vram-bench/VRAM_BENCH_REPORT.md`): 10,714 bytes per token from the linear fit (256K recalled all
/// facts and tools; p95 434 ms vs 428 ms for fp16), plus the fixed GDN recurrent state (65,863,680 B ≈ 63 MiB).
/// llama-omni-server loads only the vocabulary in hybrid mode (`vocab_only` in `omni.cpp`), so `-c` allocates no KV there.
pub const CONTEXT_FIXED_MIB: u64 = 63;
pub const CONTEXT_BYTES_PER_TOKEN: u64 = 10_714;
/// The share of the card's free VRAM room the context may take; the rest stays for the towers, the dense weights and the expert
/// cache that every 1 s unit reads (1.5 GiB more expert VRAM measured 437 → 368 ms p50 on the 15.5 GiB tier).
pub const CONTEXT_AUTO_SHARE_PERCENT: u64 = 25;
/// VRAM kept outside the context when the room is worked out: the towers, the PolyStrata runtime buffers and the safety reserve,
/// the same figures the hybrid launch budget subtracts (`hybrid.rs`). System RAM is never added: the cache lives in video memory.
pub const CONTEXT_VRAM_RESERVE_MIB: u64 =
    super::hybrid::TOWER_RESERVE_MIB as u64 + super::hybrid::POLY_EXTRA_MIB as u64 + super::hybrid::SAFETY_MIB as u64;
/// Measured q8_0 card ceilings: 256K latency was only measured with all experts cached, so Auto never chooses above these
/// ceilings: (largest card total VRAM in MiB, longest choice). 8 GB→32K, 12 GB→64K, 16 GB→128K, 24 GB and more→256K.
/// Every row is data, not a special case; a manual length is only warned about, never refused.
pub const CONTEXT_AUTO_CEILINGS: &[(u64, u32)] = &[
    (8 * 1024, 32_768),
    (12 * 1024, 65_536),
    (16 * 1024, 131_072),
    (23 * 1024, 131_072),
    (u64::MAX, 262_144),
];

/// The memory (MiB) a context length takes.
pub fn context_cost_mib(tokens: u64) -> u64 {
    CONTEXT_FIXED_MIB + (tokens * CONTEXT_BYTES_PER_TOKEN).div_ceil(1024 * 1024)
}

/// The first real card: the one Live runs on (GPU0 for the hybrid stack).
fn live_card(hw: &HardwareProfile) -> Option<&plinth_runtime::hardware::GpuInfo> {
    hw.gpus.iter().find(|g| !g.virtual_display)
}

/// The card's total VRAM (MiB), when the probe read it.
pub fn context_card_total_mib(hw: &HardwareProfile) -> Option<u64> {
    live_card(hw).and_then(|g| g.vram_total_mib)
}

/// The memory (MiB) Auto lets a context use: `CONTEXT_AUTO_SHARE_PERCENT` of the first card's free VRAM less the stack's VRAM
/// reserve. `None` when the card's free VRAM is unknown; system RAM is never counted because the context cache lives in video memory.
pub fn context_headroom_mib(hw: &HardwareProfile) -> Option<u64> {
    let free = live_card(hw).and_then(|g| g.vram_free_mib)?;
    let room = free.saturating_sub(CONTEXT_VRAM_RESERVE_MIB);
    Some(room * CONTEXT_AUTO_SHARE_PERCENT / 100)
}

/// The longest choice Auto allows on a card of this total VRAM (MiB); the trained length when the card is unknown.
pub fn auto_context_ceiling(card_total_mib: Option<u64>) -> u32 {
    let Some(total) = card_total_mib else { return CONTEXT_TRAINED as u32 };
    CONTEXT_AUTO_CEILINGS.iter().find(|(limit, _)| total <= *limit).map(|(_, cap)| *cap).unwrap_or(CONTEXT_TRAINED as u32)
}

/// Auto: the longest choice whose memory is within the headroom, never above the card's temporary ceiling and never below the
/// shortest choice; the default when the room is not known (a start is never refused for it).
pub fn auto_context(headroom_mib: Option<u64>, card_total_mib: Option<u64>) -> u32 {
    let choice = match headroom_mib {
        Some(room) => CONTEXT_CHOICES.iter().rev().copied().find(|c| context_cost_mib(*c as u64) <= room).unwrap_or(CONTEXT_CHOICES[0]),
        None => CONTEXT_SIZE,
    };
    choice.min(auto_context_ceiling(card_total_mib))
}

/// Auto context for the selected bundle. The CUDA hybrid stack keeps its q8_0 KV estimate; the
/// experimental Vulkan standalone path defaults to the 32k length it was measured at (its F16 KV
/// grows ~20 KiB/token and `plan_params_vulkan` charges explicit longer contexts against VRAM).
/// A manual longer context is still allowed, only warned about.
pub fn auto_context_for(bundle: plinth_engines::live_engine::BundleId, headroom_mib: Option<u64>, card_total_mib: Option<u64>) -> u32 {
    match bundle {
        plinth_engines::live_engine::BundleId::VulkanStandalone => CONTEXT_SIZE.min(auto_context_ceiling(card_total_mib)),
        plinth_engines::live_engine::BundleId::CudaHybrid => auto_context(headroom_mib, card_total_mib),
    }
}

/// Whether the chosen context asks for Auto: nothing chosen, `"auto"` or 0.
pub fn context_is_auto(params: &Value) -> bool {
    match params.get("context") {
        None | Some(Value::Null) => true,
        Some(Value::String(s)) => s.eq_ignore_ascii_case("auto") || s.is_empty(),
        Some(v) => v.as_u64() == Some(0),
    }
}

/// The context length a launch uses: the chosen one, else the default.
pub fn context_from(params: &Value) -> u32 {
    params.get("context").and_then(Value::as_u64).filter(|n| (CONTEXT_MIN..=CONTEXT_MAX).contains(n)).map(|n| n as u32).unwrap_or(CONTEXT_SIZE)
}

/// A warning for a context length that may not fit or may not help; never a refusal. With the headroom known, "more_memory" means
/// the length takes more than the VRAM room kept for the context; without it, a long length (from `CONTEXT_HEAVY`) is called heavy.
pub fn context_warning(ctx: u64) -> Option<&'static str> {
    context_warning_for(ctx, None)
}

pub fn context_warning_for(ctx: u64, headroom_mib: Option<u64>) -> Option<&'static str> {
    if ctx > CONTEXT_TRAINED {
        Some("beyond_trained")
    } else if headroom_mib.map(|room| context_cost_mib(ctx) > room).unwrap_or(ctx >= CONTEXT_HEAVY) {
        Some("more_memory")
    } else {
        None
    }
}

/// Files copied with their repository layout; `token2wav-gguf` is the engine's fixed folder name.
pub const MODEL_COMPONENTS: &[&str] = &[
    "audio/MiniCPM-o-5_5-audio-F16.gguf",
    "vision/MiniCPM-o-5_5-vision-F16.gguf",
    "tts/MiniCPM-o-5_5-tts-F16.gguf",
    "tts/MiniCPM-o-5_5-projector-F16.gguf",
    "token2wav-gguf/encoder.gguf",
    "token2wav-gguf/flow_matching.gguf",
    "token2wav-gguf/flow_extra.gguf",
    "token2wav-gguf/causal_hift.gguf",
    "token2wav-gguf/prompt_cache.gguf",
];

/// The Q8_0 companion files (audio, vision, TTS, projector, Token2Wav) that are being uploaded to the FIT repository: about 1.4 GB
/// less to download and 1.2 GiB less video memory. This is the only place to fill in when they are published: write the paths as the
/// repository lists them. While it is empty (or a listed file is missing in the repository) the one-click download takes
/// `MODEL_COMPONENTS` (F16), and a folder with either set is accepted (see `component_present`).
/// They sit under `Q8_0/` in the repository; the engine wants them as `vision/`, `audio/`, `tts/` and `token2wav-gguf/` beside the model,
/// so the download puts them there without the prefix (see `model::stage_companions`). Sizes and SHA-256 come from the repository listing
/// (the upload report: F:\Workspace\plinth-live\results\quant\HF_Q8_UPLOAD_REPORT.md).
pub const COMPANIONS_Q8: &[&str] = &[
    "Q8_0/vision/MiniCPM-o-5_5-vision-Q8_0.gguf",
    "Q8_0/audio/MiniCPM-o-5_5-audio-Q8_0.gguf",
    "Q8_0/tts/MiniCPM-o-5_5-tts-Q8_0.gguf",
    "Q8_0/tts/MiniCPM-o-5_5-projector-Q8_0.gguf",
    "Q8_0/token2wav-gguf/flow_matching.gguf",
    "Q8_0/token2wav-gguf/encoder.gguf",
    "Q8_0/token2wav-gguf/flow_extra.gguf",
    "Q8_0/token2wav-gguf/causal_hift.gguf",
    "Q8_0/token2wav-gguf/prompt_cache.gguf",
    "Q8_0/LICENSE",
    "Q8_0/ATTRIBUTION.txt",
];
/// The folder of the Q8 set in the repository.
pub const Q8_PREFIX: &str = "Q8_0/";

/// Every file of the pinned Live model repository, downloaded with the existing HF/ModelScope
/// downloader into `models/openbmb/MiniCPM-o-5_5-gguf/<revision>/...` without renaming folders.
pub const LIVE_MODEL_FILES: &[&str] = &[
    "MiniCPM-o-5_5-Q4_K_M.gguf",
    "audio/MiniCPM-o-5_5-audio-F16.gguf",
    "vision/MiniCPM-o-5_5-vision-F16.gguf",
    "tts/MiniCPM-o-5_5-tts-F16.gguf",
    "tts/MiniCPM-o-5_5-projector-F16.gguf",
    "token2wav-gguf/causal_hift.gguf",
    "token2wav-gguf/encoder.gguf",
    "token2wav-gguf/flow_extra.gguf",
    "token2wav-gguf/flow_matching.gguf",
    "token2wav-gguf/prompt_cache.gguf",
];

fn exe_name() -> &'static str {
    if cfg!(windows) { "llama-omni-server.exe" } else { "llama-omni-server" }
}
fn poly_exe_name() -> &'static str {
    if cfg!(windows) { "strata-poly.exe" } else { "strata-poly" }
}

/// The active library root without going async (component status is a synchronous snapshot).
pub fn active_library_root_sync(app: &App) -> PathBuf {
    if let Some(p) = app.settings().active_library {
        return p;
    }
    let hw = app.hardware_blocking();
    plinth_runtime::Library::default_root(&hw).unwrap_or_else(|| {
        #[cfg(windows)]
        {
            PathBuf::from("D:\\Plinth")
        }
        #[cfg(not(windows))]
        {
            PathBuf::new()
        }
    })
}

/// An explicitly configured engine folder: settings first, then PLINTH_LIVE_ENGINE_DIR.
pub fn configured_dir_override(app: &App) -> (Option<PathBuf>, &'static str) {
    let from_ui = app.ui.lock().ok().and_then(|u| u.get("live_engine_dir").and_then(Value::as_str).map(|s| s.trim().to_string())).filter(|s| !s.is_empty());
    if let Some(dir) = from_ui {
        return (Some(PathBuf::from(dir)), "settings");
    }
    if let Some(dir) = std::env::var_os("PLINTH_LIVE_ENGINE_DIR").map(PathBuf::from).filter(|p| !p.as_os_str().is_empty()) {
        return (Some(dir), "env");
    }
    (None, "none")
}

/// A configured engine folder, else the managed component installed in the active library.
pub fn configured_engine_dir(app: &App) -> (Option<PathBuf>, &'static str) {
    let (dir, source) = configured_dir_override(app);
    if dir.is_some() {
        return (dir, source);
    }
    let root = active_library_root_sync(app);
    let hw = app.hardware_blocking();
    if let Some(dir) = plinth_engines::live_engine::installed_dir_for(&plinth_engines::Library::new(root), &hw) {
        return (Some(dir), "component");
    }
    (None, "none")
}

/// Where the two Live engines and the model live. Supported layouts: a flat bin folder, a
/// trial-package root with bin/, a single engine build folder with build/bin/, and the
/// development workspace root with engine/llama.cpp-omni/... and engine/PolyStrata/....
#[derive(Debug, Clone, Default)]
pub struct EngineLayout {
    pub dir: Option<PathBuf>,
    pub root: Option<PathBuf>,
    pub server_exe: Option<PathBuf>,
    pub poly_exe: Option<PathBuf>,
    pub server_dir: Option<PathBuf>,
    pub poly_dir: Option<PathBuf>,
}

pub fn resolve_layout(dir: &Path) -> EngineLayout {
    let base = if dir.is_file() { dir.parent().unwrap_or(dir) } else { dir };
    let server_candidates = [
        base.join(exe_name()),
        base.join("bin").join(exe_name()),
        base.join("build").join("bin").join(exe_name()),
        base.join("engine").join("llama.cpp-omni").join("build_hybrid").join("bin").join(exe_name()),
        base.join("engine").join("llama.cpp-omni").join("build").join("bin").join(exe_name()),
    ];
    let server_exe = server_candidates.iter().find(|p| p.is_file()).cloned();
    let server_dir = server_exe.as_ref().and_then(|p| p.parent().map(Path::to_path_buf));
    let mut poly_candidates: Vec<PathBuf> = Vec::new();
    if let Some(sd) = &server_dir {
        poly_candidates.push(sd.join(poly_exe_name()));
        if let Some(parent) = sd.parent() {
            poly_candidates.push(parent.join(poly_exe_name()));
        }
    }
    poly_candidates.extend([
        base.join(poly_exe_name()),
        base.join("bin").join(poly_exe_name()),
        base.join("engine").join("PolyStrata").join("engine").join("build_hybrid").join(poly_exe_name()),
        base.join("engine").join("PolyStrata").join("engine").join("build").join(poly_exe_name()),
        base.join("engine").join("PolyStrata").join("engine").join("build").join("bin").join(poly_exe_name()),
    ]);
    let poly_exe = poly_candidates.into_iter().find(|p| p.is_file());
    let poly_dir = poly_exe.as_ref().and_then(|p| p.parent().map(Path::to_path_buf));
    let root = if base.join("engine").is_dir() {
        Some(base.to_path_buf())
    } else if base.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.eq_ignore_ascii_case("bin")) {
        base.parent().map(Path::to_path_buf).or_else(|| Some(base.to_path_buf()))
    } else {
        Some(base.to_path_buf())
    };
    EngineLayout { dir: Some(base.to_path_buf()), root, server_exe, poly_exe, server_dir, poly_dir }
}

/// Resolves the executable under an engine folder (kept for existing callers).
pub fn resolve_server_exe(dir: &Path) -> Option<PathBuf> {
    resolve_layout(dir).server_exe
}

/// The engine component status in the shape Pi uses, now with the pinned v0.1.1 release asset
/// and one short reason when the PC's hardware or OS cannot run it. A dev folder chosen in the
/// settings or PLINTH_LIVE_ENGINE_DIR still wins over the managed component.
pub fn component_status(app: &App) -> Value {
    let hw = app.hardware_blocking();
    let support = plinth_engines::live_engine::support(&hw);
    let root = active_library_root_sync(app);
    let lib = plinth_engines::Library::new(&root);
    let managed = plinth_engines::live_engine::status(&lib, &hw);
    let (override_dir, override_source) = configured_dir_override(app);
    let (dir, source, layout, installed) = if let Some(d) = override_dir {
        let layout = resolve_layout(&d);
        let installed = layout.server_exe.is_some();
        (Some(d), override_source, layout, installed)
    } else if managed.installed {
        let layout = resolve_layout(&managed.dir);
        (Some(managed.dir.clone()), "component", layout, true)
    } else {
        (None, "none", EngineLayout::default(), false)
    };
    let exe = layout.server_exe.clone();
    // Installed folder decides hybrid vs standalone; before install the bundle chosen for the hardware does.
    let kind = if installed {
        if layout.poly_exe.is_some() { "hybrid" } else { "llama_cpp" }
    } else {
        support.kind.unwrap_or("llama_cpp")
    };
    let bundle = bundle_for_engine(&hw, dir.as_deref());
    let warning = if support.bundle == Some("cuda_hybrid") && bundle == plinth_engines::live_engine::BundleId::VulkanStandalone {
        Some("vulkan_experimental")
    } else {
        support.warning
    };
    let state = if installed {
        "installed"
    } else if !support.supported {
        "unsupported"
    } else if dir.is_some() {
        "incomplete"
    } else {
        managed.state.as_str()
    };
    let dir_json = match (installed, dir.as_ref()) {
        (true, Some(d)) => json!(d.display().to_string()),
        (_, _) => Value::Null,
    };
    let exe_json = if installed { json!(exe.as_ref().map(|p| p.display().to_string())) } else { Value::Null };
    let version_json = if installed { json!(managed.pinned_version) } else { Value::Null };
    let license_json = if installed {
        dir.as_ref().map(|d| json!(d.join("licenses").join("Plinth-Live-Engine-LICENSE.txt").display().to_string())).unwrap_or(Value::Null)
    } else {
        Value::Null
    };
    let download_bytes = if support.supported { managed.download_bytes } else { 0 };
    json!({
        "installed": installed,
        "supported": support.supported,
        "reason": support.reason,
        "warning": warning,
        "state": state,
        "kind": kind,
        "hybrid": layout.poly_exe.is_some(),
        "bundle": bundle.id(),
        "poly_exe": layout.poly_exe.as_ref().map(|p| p.display().to_string()),
        "bin_dir": layout.server_dir.as_ref().map(|p| p.display().to_string()),
        "pinned_version": managed.pinned_version,
        "version": version_json,
        "exe": exe_json,
        "dir": dir_json,
        "source": source,
        "platform": if cfg!(windows) { "windows-x64" } else { "linux-x64" },
        "license": license_json,
        "download_bytes": download_bytes,
        "asset": serde_json::to_value(&managed.asset).unwrap_or(Value::Null),
        "dev_dir_env": "PLINTH_LIVE_ENGINE_DIR",
    })
}

/// The model file chosen in a folder for one variant: a FIT file of that variant (any tier), else the official Q4_K_M for
/// the original choice, else the one other .gguf lying there (the person put it there; it is not turned away because of
/// its name). A folder holding only abliterated files does not resolve for the original choice, and vice versa.
pub fn select_model_file_for(dir: &Path, variant: ModelVariant) -> Option<PathBuf> {
    if dir.is_file() {
        return Some(dir.to_path_buf());
    }
    if let Some(p) = find_fit_file_for(dir, variant) {
        return Some(p);
    }
    if variant == ModelVariant::Original {
        let official = dir.join(MODEL_FILE);
        if official.is_file() {
            return Some(official);
        }
    }
    let mut others: Vec<(u64, PathBuf)> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|e| {
            let path = e.path();
            let name = e.file_name().to_string_lossy().to_string();
            let is_gguf = path.is_file() && path.extension().and_then(|x| x.to_str()).is_some_and(|x| x.eq_ignore_ascii_case("gguf"));
            is_gguf && match variant {
                ModelVariant::Original => !is_abliterated_fit_file_name(&name),
                ModelVariant::Abliterated => !is_original_fit_file_name(&name) && !name.eq_ignore_ascii_case(MODEL_FILE),
            }
        })
        .map(|e| (e.metadata().map(|m| m.len()).unwrap_or(0), e.path()))
        .collect();
    others.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    others.into_iter().next().map(|f| f.1)
}

/// The model file chosen in a folder for the default (original) choice.
pub fn select_model_file(dir: &Path) -> Option<PathBuf> {
    select_model_file_for(dir, ModelVariant::Original)
}

/// The FIT file the user last chose in the Live settings picker; selection must survive the
/// newest-file heuristic when several tiers are installed.
pub const SELECTED_MODEL_KEY: &str = "live_model_selected";
/// The abliterated choice remembers its own tier so switching back and forth keeps each model's
/// last selected tier (the original keeps using `live_model_selected` as before).
pub const SELECTED_MODEL_KEY_ABLITERATED: &str = "live_model_selected_abliterated";
/// The model choice the user last made in the Live settings: absent means the original model.
pub const SELECTED_MODEL_VARIANT_KEY: &str = "live_model_variant";

fn selected_key_for(variant: ModelVariant) -> &'static str {
    match variant {
        ModelVariant::Original => SELECTED_MODEL_KEY,
        ModelVariant::Abliterated => SELECTED_MODEL_KEY_ABLITERATED,
    }
}

pub fn remember_selected_model(app: &App, file_name: &str) {
    let name = Path::new(file_name).file_name().and_then(|n| n.to_str()).unwrap_or("").trim();
    if name.is_empty() {
        return;
    }
    if let Ok(mut ui) = app.ui.lock() {
        // Keep one remembered tier per variant: an abliterated choice/download must not overwrite
        // the original variant's saved tier (and vice versa).
        match fit_variant_of_file_name(name) {
            Some(variant) => ui[selected_key_for(variant)] = json!(name),
            None => ui[SELECTED_MODEL_KEY] = json!(name),
        }
    }
    app.save_ui();
}

pub fn selected_model_variant(app: &App) -> ModelVariant {
    app.ui.lock().ok()
        .and_then(|ui| ui.get(SELECTED_MODEL_VARIANT_KEY).and_then(Value::as_str).and_then(ModelVariant::parse))
        .unwrap_or(ModelVariant::Original)
}

pub fn remember_selected_model_variant(app: &App, variant: ModelVariant) {
    if let Ok(mut ui) = app.ui.lock() {
        ui[SELECTED_MODEL_VARIANT_KEY] = json!(variant.id());
    }
    app.save_ui();
}

fn selected_model_file_for(app: &App, dir: &Path, variant: ModelVariant) -> Option<PathBuf> {
    let ui = app.ui.lock().ok()?;
    let keys: &[&str] = match variant {
        ModelVariant::Original => &[SELECTED_MODEL_KEY],
        // The abliterated key is its own; the legacy global key is only read when it names an
        // abliterated file (older profiles), so the original's filename can never match here.
        ModelVariant::Abliterated => &[SELECTED_MODEL_KEY_ABLITERATED, SELECTED_MODEL_KEY],
    };
    for key in keys {
        let Some(raw) = ui.get(*key).and_then(Value::as_str) else { continue };
        let name = raw.trim();
        if name.is_empty() || name.contains(['/', '\\']) {
            continue;
        }
        let belongs = match variant {
            ModelVariant::Original => is_original_fit_file_name(name),
            ModelVariant::Abliterated => is_abliterated_fit_file_name(name),
        };
        let p = dir.join(name);
        if belongs && p.is_file() {
            return Some(p);
        }
    }
    None
}

pub fn model_kind_of(path: &Path) -> &'static str {
    match path.file_name().and_then(|n| n.to_str()) {
        Some(n) if is_fit_file_name(n) => "fit",
        Some(n) if n.eq_ignore_ascii_case(MODEL_FILE) => "official",
        _ => "custom",
    }
}

/// The variant of a model file: the fit variant for FIT names, the original choice for the official file, `custom` otherwise.
pub fn model_file_variant(path: &Path) -> &'static str {
    match path.file_name().and_then(|n| n.to_str()) {
        Some(n) if is_abliterated_fit_file_name(n) => "abliterated",
        Some(n) if is_original_fit_file_name(n) || n.eq_ignore_ascii_case(MODEL_FILE) => "original",
        _ => "custom",
    }
}

#[derive(Debug, Clone)]
pub struct ModelLocation {
    pub dir: PathBuf,
    pub file: Option<PathBuf>,
    pub source: &'static str,
    /// True when the user pointed the model path directly at a .gguf file; its filename is then
    /// authoritative and is not checked against the FIT / official Q4_K_M names.
    pub explicit_file: bool,
    /// The model choice this location was resolved for.
    pub variant: ModelVariant,
}

fn model_location(app: &App, raw: &Path, source: &'static str, variant: ModelVariant) -> ModelLocation {
    if raw.is_file() {
        return ModelLocation { dir: raw.parent().unwrap_or(raw).to_path_buf(), file: Some(raw.to_path_buf()), source, explicit_file: true, variant };
    }
    let file = selected_model_file_for(app, raw, variant).or_else(|| select_model_file_for(raw, variant));
    ModelLocation { dir: raw.to_path_buf(), file, source, explicit_file: false, variant }
}

/// Configured local model folder/file, then engine-root FIT, then the active library, then the
/// engine-root official fallback. An explicit settings file always wins; a library official file
/// never overrides a FIT file found in a model folder or under the engine root.
pub fn locate_model(app: &App, library_root: &Path, engine_root: Option<&Path>) -> Option<ModelLocation> {
    locate_model_for_variant(app, library_root, engine_root, selected_model_variant(app))
}

/// True when the folder holds a model of the other variant (used to let a per-folder preference
/// for Original not hide a freshly downloaded Abliterated copy in the library, and vice versa).
fn dir_has_other_variant_model(dir: &Path, variant: ModelVariant) -> bool {
    match variant {
        ModelVariant::Original => find_fit_file_for(dir, ModelVariant::Abliterated).is_some(),
        ModelVariant::Abliterated => {
            find_fit_file_for(dir, ModelVariant::Original).is_some() || dir.join(MODEL_FILE).is_file()
        }
    }
}

/// A configured directory wins when it has a file for the chosen variant, is an explicit .gguf
/// file, or holds no other-variant model (a broken/empty preference stays visible as missing).
/// When it holds only the other variant's model, the search continues so a downloaded model of the
/// selected variant in the library/env/engine root is found; if none is found the configured
/// location is returned so the page still says which file is missing.
fn configured_location_or_fallback(
    app: &App,
    raw: &Path,
    source: &'static str,
    library_root: &Path,
    engine_root: Option<&Path>,
    variant: ModelVariant,
) -> Option<ModelLocation> {
    let loc = model_location(app, raw, source, variant);
    if loc.file.is_some() || loc.explicit_file || !dir_has_other_variant_model(&loc.dir, variant) {
        return Some(loc);
    }
    locate_model_fallback(app, library_root, engine_root, variant).or(Some(loc))
}

fn locate_model_fallback(app: &App, library_root: &Path, engine_root: Option<&Path>, variant: ModelVariant) -> Option<ModelLocation> {
    if let Some(root) = engine_root {
        for folder in ["models", "models_fit"] {
            let dir = root.join(folder);
            if let Some(cand) = selected_model_file_for(app, &dir, variant).or_else(|| find_fit_file_for(&dir, variant)) {
                return Some(ModelLocation { dir, file: Some(cand), source: "engine", explicit_file: false, variant });
            }
        }
    }
    // the one-click downloads first (original FIT, then the abliterated FIT), then the official repository
    let repo_ids = match variant {
        ModelVariant::Original => vec![FIT_MODEL_REPO, MODEL_REPO],
        // A local abliterated file placed in the original FIT library folder is still recognised.
        ModelVariant::Abliterated => vec![ABLITERATED_FIT_MODEL_REPO, FIT_MODEL_REPO],
    };
    for repo_id in repo_ids {
        let repo = repo_id.split('/').fold(library_root.join("models"), |p, part| p.join(part));
        if let Ok(rd) = std::fs::read_dir(&repo) {
            let mut dirs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
            dirs.sort();
            // The tier the user last downloaded/chose wins when it is complete, then a FIT file of any tier,
            // then the official file (a folder with all companions comes before a model-only sibling).
            if let Some(d) = dirs.iter().find(|d| selected_model_file_for(app, d, variant).is_some() && missing_components(d).is_empty()) {
                return Some(ModelLocation { dir: d.clone(), file: selected_model_file_for(app, d, variant), source: "library", explicit_file: false, variant });
            }
            let fit: Vec<(&PathBuf, PathBuf)> = dirs.iter().filter_map(|d| find_fit_file_for(d, variant).map(|f| (d, f))).collect();
            if let Some((d, f)) = fit.iter().find(|(d, _)| missing_components(d).is_empty()).or_else(|| fit.first()) {
                return Some(ModelLocation { dir: (*d).clone(), file: Some(f.clone()), source: "library", explicit_file: false, variant });
            }
            if variant == ModelVariant::Original {
                if let Some(d) = dirs.iter().find(|d| d.join(MODEL_FILE).is_file()) {
                    return Some(ModelLocation { dir: d.clone(), file: Some(d.join(MODEL_FILE)), source: "library", explicit_file: false, variant });
                }
            }
        }
    }
    if variant == ModelVariant::Original {
        if let Some(root) = engine_root {
            let cand = root.join("models").join(MODEL_FILE);
            if cand.is_file() {
                return Some(ModelLocation { dir: cand.parent().unwrap_or(root).to_path_buf(), file: Some(cand), source: "engine", explicit_file: false, variant });
            }
        }
    }
    None
}

/// The model location for one explicit variant, independent of the currently selected preference
/// (used by setup to finish a planned variant while the person switches the choice meanwhile).
pub fn locate_model_for_variant(app: &App, library_root: &Path, engine_root: Option<&Path>, variant: ModelVariant) -> Option<ModelLocation> {
    let from_ui = app.ui.lock().ok().and_then(|u| u.get("live_model_dir").and_then(Value::as_str).map(|s| s.trim().to_string())).filter(|s| !s.is_empty());
    if let Some(dir) = from_ui {
        return configured_location_or_fallback(app, Path::new(&dir), "settings", library_root, engine_root, variant);
    }
    if let Some(dir) = std::env::var_os("PLINTH_LIVE_MODEL_DIR").map(PathBuf::from).filter(|p| !p.as_os_str().is_empty()) {
        return configured_location_or_fallback(app, &dir, "env", library_root, engine_root, variant);
    }
    locate_model_fallback(app, library_root, engine_root, variant)
}

/// Configured local model folder (legacy signature without the engine root hint).
pub fn configured_model_dir(app: &App, library_root: &Path) -> (Option<PathBuf>, &'static str) {
    match locate_model(app, library_root, None) {
        Some(l) => (Some(l.dir), l.source),
        None => (None, "none"),
    }
}

pub fn model_path_of(dir: &Path) -> Option<PathBuf> {
    select_model_file(dir)
}

/// A companion file counts when its own name is there or the same file in another precision (`...-audio-Q8_0.gguf` for
/// `...-audio-F16.gguf`, `encoder-Q8_0.gguf` for `encoder.gguf`): same folder, same name up to the precision.
pub fn component_present(base: &Path, rel: &str) -> bool {
    if base.join(rel).is_file() {
        return true;
    }
    let Some((folder, name)) = rel.rsplit_once('/') else { return false };
    let stem = name.strip_suffix("-F16.gguf").or_else(|| name.strip_suffix(".gguf")).unwrap_or(name).to_ascii_lowercase();
    std::fs::read_dir(base.join(folder)).ok().is_some_and(|rd| {
        rd.flatten().any(|e| {
            let n = e.file_name().to_string_lossy().to_ascii_lowercase();
            n.ends_with(".gguf") && n.starts_with(&stem) && e.path().is_file()
        })
    })
}

pub fn missing_components(base: &Path) -> Vec<String> {
    MODEL_COMPONENTS.iter().filter(|rel| !component_present(base, rel)).map(|rel| (*rel).to_string()).collect()
}

pub fn model_layout_problems(dir: &Path) -> Vec<String> {
    let base = if dir.is_file() { dir.parent().unwrap_or(dir) } else { dir };
    let mut missing = Vec::new();
    if select_model_file(dir).is_none() {
        missing.push(FIT_MODEL_FILE.to_string());
        missing.push(LEGACY_FIT_MODEL_FILE.to_string());
        missing.push(MODEL_FILE.to_string());
    }
    missing.extend(missing_components(base));
    missing
}

/// Checks a resolved model location: an explicitly named .gguf file is accepted as-is (no main
/// filename check); a directory must contain a FIT file (public or legacy name) or the official Q4_K_M.gguf.
pub fn model_layout_problems_for(loc: &ModelLocation) -> Vec<String> {
    let base = if loc.dir.is_file() { loc.dir.parent().unwrap_or(&loc.dir) } else { &loc.dir };
    let mut missing = Vec::new();
    if loc.explicit_file {
        if !loc.file.as_ref().is_some_and(|p| p.is_file()) {
            missing.push(loc.file.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "model file".to_string()));
        }
    } else if select_model_file_for(&loc.dir, loc.variant).is_none() {
        match loc.variant {
            ModelVariant::Original => {
                missing.push(FIT_MODEL_FILE.to_string());
                missing.push(LEGACY_FIT_MODEL_FILE.to_string());
                missing.push(MODEL_FILE.to_string());
            }
            ModelVariant::Abliterated => missing.push(ABLITERATED_FIT_MODEL_FILE.to_string()),
        }
    }
    missing.extend(missing_components(base));
    missing
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GpuChoice {
    pub index: usize,
    pub name: String,
    pub uuid: Option<String>,
    pub free_gib: Option<f64>,
    pub total_gib: Option<f64>,
}

/// Validates the shared Live parameter object before any running engine is stopped or any GPU
/// memory is read. Types/ranges match the documented tuning fields.
pub fn validate_overrides(overrides: &Value) -> Result<(), String> {
    let Some(obj) = overrides.as_object() else {
        if overrides.is_null() {
            return Ok(());
        }
        return Err("Live parameters must be an object".to_string());
    };
    if let Some(k) = obj.keys().find(|k| !matches!(k.as_str(), "n_cpu_moe" | "no_mmap" | "ngl" | "threads" | "gpu_index" | "max_spoken_tokens" | "context")) {
        return Err(format!("unknown Live parameter: {k}"));
    }
    let int_range = |key: &str, min: u64, max: u64| -> Result<(), String> {
        match obj.get(key) {
            None | Some(Value::Null) => Ok(()),
            Some(v) => {
                let n = v.as_u64().ok_or_else(|| format!("{key} must be an integer"))?;
                if n < min || n > max {
                    return Err(format!("{key} must be between {min} and {max}"));
                }
                Ok(())
            }
        }
    };
    int_range("n_cpu_moe", 0, 128)?;
    int_range("ngl", 0, 999)?;
    int_range("threads", 1, 256)?;
    int_range("max_spoken_tokens", 1, 512)?;
    int_range("context", CONTEXT_MIN, CONTEXT_MAX)?;
    int_range("gpu_index", 0, u32::MAX as u64)?;
    match obj.get("no_mmap") {
        None | Some(Value::Null) => Ok(()),
        Some(Value::Bool(_)) => Ok(()),
        Some(_) => Err("no_mmap must be a boolean".to_string()),
    }
}

/// Which bundle/backend the hardware (or an explicit test override) selects.
pub fn default_bundle(hw: &HardwareProfile) -> plinth_engines::live_engine::BundleId {
    if std::env::var_os("PLINTH_LIVE_USE_VULKAN").is_some_and(|v| !v.is_empty() && v != "0") {
        return plinth_engines::live_engine::BundleId::VulkanStandalone;
    }
    plinth_engines::live_engine::support(hw)
        .bundle
        .and_then(plinth_engines::live_engine::BundleId::parse)
        .unwrap_or(plinth_engines::live_engine::BundleId::CudaHybrid)
}

/// Bundle for a chosen engine folder when there is one, else the hardware default. A development
/// or installed folder that carries `ggml-vulkan.dll` (and no CUDA DLL) is the Vulkan standalone
/// build even on a supported RTX card; a folder with `ggml-cuda.dll` or `strata-poly.exe` is CUDA.
pub fn bundle_for_engine(hw: &HardwareProfile, engine_dir: Option<&Path>) -> plinth_engines::live_engine::BundleId {
    use plinth_engines::live_engine::BundleId;
    if std::env::var_os("PLINTH_LIVE_USE_VULKAN").is_some_and(|v| !v.is_empty() && v != "0") {
        return BundleId::VulkanStandalone;
    }
    if let Some(dir) = engine_dir {
        let layout = resolve_layout(dir);
        let dirs: Vec<PathBuf> = [layout.server_dir.clone(), layout.dir.clone()].into_iter().flatten().collect();
        let has = |name: &str| dirs.iter().any(|d| d.join(name).is_file());
        if has("ggml-vulkan.dll") && !has("ggml-cuda.dll") {
            return BundleId::VulkanStandalone;
        }
        if has("ggml-cuda.dll") || layout.poly_exe.is_some() {
            return BundleId::CudaHybrid;
        }
    }
    default_bundle(hw)
}

/// Launch parameters for the selected bundle. The CUDA hybrid / pure CUDA path keeps the
/// 27.5 GiB threshold and `n_cpu_moe` 26 behaviour; the Vulkan standalone bundle sizes
/// `n_cpu_moe` from the card's dedicated VRAM (measured on a 32 GB RTX 4080 SUPER).
pub fn plan_params_for(
    hw: &HardwareProfile,
    overrides: &Value,
    bundle: plinth_engines::live_engine::BundleId,
) -> Result<Value, String> {
    plan_params_for_model(hw, overrides, bundle, None)
}

/// Same as [`plan_params_for`], with the selected model file: the Vulkan planner scales its
/// measured Q4_K_M process peak and per-layer offload saving by that GGUF's size so a larger tier
/// (Q5/Q6_K) does not keep a Q4-sized estimate and report a fit that exhausts VRAM.
pub fn plan_params_for_model(
    hw: &HardwareProfile,
    overrides: &Value,
    bundle: plinth_engines::live_engine::BundleId,
    model_path: Option<&Path>,
) -> Result<Value, String> {
    match bundle {
        plinth_engines::live_engine::BundleId::VulkanStandalone => {
            let bytes = model_path.and_then(|p| std::fs::metadata(p).ok()).map(|m| m.len());
            plan_params_vulkan_with_size(hw, overrides, bytes)
        }
        plinth_engines::live_engine::BundleId::CudaHybrid => plan_params_cuda(hw, overrides),
    }
}

/// Parameters used when no explicit bundle was resolved yet (hardware decides).
pub fn plan_params(hw: &HardwareProfile, overrides: &Value) -> Result<Value, String> {
    match default_bundle(hw) {
        plinth_engines::live_engine::BundleId::VulkanStandalone => plan_params_vulkan(hw, overrides),
        plinth_engines::live_engine::BundleId::CudaHybrid => plan_params_cuda(hw, overrides),
    }
}

/// Measured peak process VRAM of the full-GPU Vulkan standalone stack on an RTX 4080 SUPER
/// 32 GB (Q4_K_M + F16 towers, 32768 context): 27,832 MiB (nvidia-smi peak 31,050 minus the
/// 3,218 MiB another process held). Each MoE layer kept on the CPU removes about 440 MiB:
/// measured 16,028 (n=26), 14,339 (n=30), 11,549 (n=36), 9,862 (n=40).
const VULKAN_FULL_PROCESS_MIB: f64 = 27_832.0;
const VULKAN_PER_MOE_LAYER_MIB: f64 = 440.0;
const VULKAN_MAX_N_CPU_MOE: u32 = 40;
/// Desktop/other-app VRAM kept aside on top of the card's reported free memory.
const VULKAN_HEADROOM_MIB: u64 = 1_024;
/// The measured full-process peak above is at 32,768 tokens; longer contexts add F16 KV cache
/// (MiniCPM-o 5.5: 2 KV heads x 256 key + 256 value, ~10 full-attention layers -> ~20 KiB/token;
/// the hybrid q8_0 fit is 10,714 B/token). Charged conservatively so long Auto/manual contexts
/// increase `n_cpu_moe` instead of silently exhausting VRAM.
const VULKAN_BASE_CONTEXT_TOKENS: u64 = 32_768;
const VULKAN_KV_BYTES_PER_TOKEN: f64 = 20_480.0;
/// Measured Q4_K_M MiniCPM-o 5.5 GGUF size. The fixed 7,646 MiB overhead is the measured
/// non-LLM part of the process peak at 32k tokens: F16 companion files (vision ~1,056 MiB, audio,
/// TTS, projector and Token2Wav flow/encoder/vocoder), 32k F16 KV cache and runtime buffers. The
/// companion set is the same for every LLM tier, so it is covered by this fixed term and only the
/// LLM weight portion scales with the selected tier's GGUF size. Q8 companions would only make
/// the real footprint smaller than this F16-based estimate.
const VULKAN_Q4KM_MODEL_BYTES: u64 = 21_166_323_776;
const VULKAN_Q4KM_MODEL_MIB: f64 = 20_186.0;
pub(crate) const VULKAN_FIXED_OVERHEAD_MIB: f64 = VULKAN_FULL_PROCESS_MIB - VULKAN_Q4KM_MODEL_MIB;

/// Scales the base process estimate and per-MoE-layer offload saving for a model file size
/// (`None` keeps the measured Q4_K_M baseline), clamped to 0.5..2.5 for odd files.
pub(crate) fn vulkan_model_baseline_mib(model_bytes: Option<u64>) -> (f64, f64) {
    let weights_mib = model_bytes.map(|b| b as f64 / (1024.0 * 1024.0)).unwrap_or(VULKAN_Q4KM_MODEL_MIB);
    let base = VULKAN_FIXED_OVERHEAD_MIB + weights_mib;
    let scale = (weights_mib / VULKAN_Q4KM_MODEL_MIB).clamp(0.5, 2.5);
    (base, VULKAN_PER_MOE_LAYER_MIB * scale)
}

/// Vulkan standalone launch parameters using the measured Q4_K_M baseline (model size unknown).
pub fn plan_params_vulkan(hw: &HardwareProfile, overrides: &Value) -> Result<Value, String> {
    plan_params_vulkan_with_size(hw, overrides, None)
}

/// Vulkan standalone launch parameters (llama.cpp-omni only, no PolyStrata). Picks the best
/// discrete card, sizes `n_cpu_moe` so the estimated process peak fits the card's dedicated
/// VRAM, and warns (never refuses) when even n=40 is tight (8 GB cards need smaller context
/// and/or Q8 towers). Overrides (`n_cpu_moe`, `no_mmap`, `ngl`, `threads`, ...) still win.
/// `model_bytes` is the selected GGUF's byte size (None keeps the measured Q4_K_M baseline).
pub(crate) fn plan_params_vulkan_with_size(hw: &HardwareProfile, overrides: &Value, model_bytes: Option<u64>) -> Result<Value, String> {
    validate_overrides(overrides)?;
    let cards: Vec<&plinth_runtime::hardware::GpuInfo> = hw.gpus.iter().filter(|g| !g.virtual_display).collect();
    let ov = overrides.as_object();
    let context = ov.and_then(|m| m.get("context")).and_then(Value::as_u64).unwrap_or(CONTEXT_SIZE as u64) as u32;
    let chosen_index = match ov.and_then(|m| m.get("gpu_index")) {
        Some(v) if v.is_null() => None,
        Some(v) => {
            let i = v.as_u64().ok_or_else(|| "gpu_index must be a non-negative integer".to_string())? as usize;
            if !cards.iter().enumerate().any(|(n, _)| n == i) {
                return Err(format!("gpu_index {i} is not an available graphics card"));
            }
            Some(i)
        }
        None => None,
    };
    let chosen: Option<(usize, &plinth_runtime::hardware::GpuInfo)> = match chosen_index {
        Some(i) => cards.get(i).copied().map(|g| (i, g)),
        None => cards
            .iter()
            .enumerate()
            .max_by_key(|(_, g)| (!g.integrated, g.vram_total_mib.unwrap_or(0), g.vram_free_mib.unwrap_or(0)))
            .map(|(i, g)| (i, *g)),
    };
    let chosen_card = chosen.map(|(_, g)| g);
    let free_mib = chosen_card.and_then(|g| g.vram_free_mib);
    let total_mib = chosen_card.and_then(|g| g.vram_total_mib);
    // Integrated GPUs share system RAM and report it as VRAM (Radeon 610M: ~16 GiB); budget
    // against free system RAM instead of trusting the reported VRAM. Discrete cards use dedicated
    // free/total VRAM.
    let integrated = chosen_card.is_some_and(|g| g.integrated);
    let ram_free_mib = hw.memory.as_ref().map(|m| m.free_bytes / (1024 * 1024));
    let ram_total_mib = hw.memory.as_ref().map(|m| m.total_bytes / (1024 * 1024));
    let budget_mib = if integrated {
        ram_free_mib.unwrap_or_else(|| total_mib.unwrap_or(8 * 1024)).saturating_sub(VULKAN_HEADROOM_MIB)
    } else {
        match (free_mib, total_mib) {
            (Some(f), _) => f.saturating_sub(VULKAN_HEADROOM_MIB),
            (None, Some(t)) => t.saturating_sub(VULKAN_HEADROOM_MIB),
            (None, None) => 8 * 1024 - VULKAN_HEADROOM_MIB,
        }
    };
    let extra_context_mib = context.saturating_sub(VULKAN_BASE_CONTEXT_TOKENS as u32) as f64 * VULKAN_KV_BYTES_PER_TOKEN / (1024.0 * 1024.0);
    let (model_base_mib, model_layer_mib) = vulkan_model_baseline_mib(model_bytes);
    let base_process_mib = model_base_mib + extra_context_mib;
    let need_mib = (base_process_mib - budget_mib as f64).max(0.0);
    let auto_moe = ((need_mib / model_layer_mib).ceil() as u32).min(VULKAN_MAX_N_CPU_MOE);
    let default_no_mmap = auto_moe > 0;
    let get_u32 = |key: &str, default: u32, max: u32| -> Result<u32, String> {
        match ov.and_then(|m| m.get(key)) {
            None | Some(Value::Null) => Ok(default),
            Some(v) => {
                let n = v.as_u64().ok_or_else(|| format!("{key} must be an integer"))?;
                if n > max as u64 {
                    return Err(format!("{key} must be between 0 and {max}"));
                }
                Ok(n as u32)
            }
        }
    };
    let n_cpu_moe = get_u32("n_cpu_moe", auto_moe, 128)?;
    let no_mmap = match ov.and_then(|m| m.get("no_mmap")) {
        Some(Value::Null) | None => default_no_mmap,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err("no_mmap must be a boolean".to_string()),
    };
    let ngl = get_u32("ngl", 99, 999)?;
    let threads = match ov.and_then(|m| m.get("threads")) {
        None | Some(Value::Null) => 8,
        Some(v) => {
            let n = v.as_u64().ok_or_else(|| "threads must be an integer".to_string())?;
            if n == 0 || n > 256 {
                return Err("threads must be between 1 and 256".to_string());
            }
            n as u32
        }
    };
    let max_spoken_tokens = match ov.and_then(|m| m.get("max_spoken_tokens")) {
        None | Some(Value::Null) => 24,
        Some(v) => {
            let n = v.as_u64().ok_or_else(|| "max_spoken_tokens must be an integer".to_string())?;
            if n == 0 || n > 512 {
                return Err("max_spoken_tokens must be between 1 and 512".to_string());
            }
            n as u32
        }
    };
    let choice = chosen.map(|(index, g)| GpuChoice {
        index,
        name: g.name.clone(),
        uuid: g.uuid.clone(),
        free_gib: g.vram_free_mib.map(|m| (m as f64 / 1024.0 * 10.0).round() / 10.0),
        total_gib: g.vram_total_mib.map(|m| (m as f64 / 1024.0 * 10.0).round() / 10.0),
    });
    let estimate_mib = (base_process_mib - model_layer_mib * n_cpu_moe as f64).max(0.0).round() as u32;
    // CPU/offloaded MoE experts live in normal RAM (~0.454 GiB per layer). On an integrated GPU
    // the GPU buffers and these experts compete for the same system RAM.
    const CPU_MOE_LAYER_MIB: f64 = 465.0;
    let cpu_moe_ram_mib = (CPU_MOE_LAYER_MIB * n_cpu_moe as f64).round() as u32;
    let ram_estimate_mib = estimate_mib.saturating_add(cpu_moe_ram_mib);
    let ram_avail_mib = ram_free_mib.or(ram_total_mib).unwrap_or(0);
    let ram_short = integrated && u64::from(ram_estimate_mib.saturating_add(VULKAN_HEADROOM_MIB as u32)) > ram_avail_mib;
    let mut notes = vec![];
    notes.push("Vulkan standalone: llama.cpp-omni only (no PolyStrata), experimental on AMD/Intel and older NVIDIA cards.".to_string());
    if cards.is_empty() {
        notes.push("No graphics card was found; the engine will run on the CPU.".to_string());
    } else if integrated {
        let card = chosen_card.map(|g| format!("{} (integrated GPU, {} MiB reported shared memory)", g.name, g.vram_total_mib.unwrap_or(0))).unwrap_or_else(|| "unknown integrated card".into());
        notes.push(format!("{}; shared-RAM budget {} MiB from free system RAM ({} MiB free / {} MiB total), GPU buffer estimate {} MiB + CPU MoE estimate {} MiB = ~{} MiB RAM needed, n_cpu_moe {} (context {} tokens).", card, budget_mib, ram_free_mib.unwrap_or(0), ram_total_mib.unwrap_or(0), estimate_mib, cpu_moe_ram_mib, ram_estimate_mib, n_cpu_moe, context));
        if ram_short {
            notes.push("WARNING: integrated GPU shares system RAM and free RAM is short for this 35B MoE model (about 28 GiB needed): expect swapping, very slow units or OOM. Close other apps or use a smaller model. This is a warning only; the engine will still try.".to_string());
        }
    } else {
        let card = chosen_card.map(|g| format!("{} ({} MiB total, {} MiB free reported)", g.name, g.vram_total_mib.unwrap_or(0), g.vram_free_mib.map(|m| m.to_string()).unwrap_or_else(|| "unknown".into()))).unwrap_or_else(|| "unknown card".into());
        let model_note = model_bytes.map(|b| format!(" model {} MiB (~{:.2}x Q4_K_M),", b / (1024 * 1024), model_base_mib / VULKAN_FULL_PROCESS_MIB)).unwrap_or_default();
        notes.push(format!("{}; dedicated-VRAM budget {} MiB, estimated process peak {} MiB with n_cpu_moe {} (includes F16 vision/audio/TTS/Token2Wav companions + 32k KV + runtime in the fixed 7646 MiB; context {} tokens, extra KV estimate {} MiB,{} per-layer saving {:.0} MiB).", card, budget_mib, estimate_mib, n_cpu_moe, context, extra_context_mib.round() as u32, model_note, model_layer_mib));
    }
    if estimate_mib as u64 > budget_mib && n_cpu_moe >= VULKAN_MAX_N_CPU_MOE {
        notes.push("This card is below the ~10 GiB the F16 tower stack needs even with every MoE layer on the CPU; expect swapping or OOM. Use Q8 towers and a smaller context, or a bigger card.".to_string());
    } else if n_cpu_moe > 0 && !integrated {
        notes.push(format!("{} MoE layers stay in system RAM without mmap; expect ~{} GB extra RAM and CPU-bound units.", n_cpu_moe, (12.0 + 0.45 * n_cpu_moe as f64).round()));
    }
    // This planner is the Vulkan standalone path itself, so the warning is independent of the
    // managed-install OS gate (planning stays usable for Linux dev folders; tests run on Linux too).
    let warning = Some(if ram_short { "igpu_ram_short" } else { "vulkan_experimental" });
    Ok(json!({
        "backend": "vulkan",
        "bundle": "vulkan_standalone",
        "gpu": choice,
        "cards": cards.iter().enumerate().map(|(i, g)| json!({
            "index": i, "name": g.name,
            "free_gib": g.vram_free_mib.map(|m| (m as f64 / 1024.0 * 10.0).round() / 10.0),
            "total_gib": g.vram_total_mib.map(|m| (m as f64 / 1024.0 * 10.0).round() / 10.0),
        })).collect::<Vec<_>>(),
        "mode": if n_cpu_moe == 0 { "full_gpu" } else { "cpu_moe" },
        "full_gpu": n_cpu_moe == 0,
        "n_cpu_moe": n_cpu_moe,
        "n_cpu_moe_auto": auto_moe,
        "no_mmap": no_mmap,
        "ngl": ngl,
        "threads": threads,
        "context": context,
        "context_warning": context_warning(context as u64),
        "max_spoken_tokens": max_spoken_tokens,
        "threshold_gib": (model_base_mib + VULKAN_HEADROOM_MIB as f64) / 1024.0,
        "model_bytes": model_bytes,
        "model_process_base_mib": model_base_mib.round() as u32,
        "model_layer_saving_mib": model_layer_mib.round() as u32,
        "context_kv_extra_mib": extra_context_mib.round() as u32,
        "vram_free_gib": free_mib.map(|m| (m as f64 / 1024.0 * 10.0).round() / 10.0),
        "vram_budget_mib": budget_mib,
        "vram_estimate_mib": estimate_mib,
        "integrated_gpu": integrated,
        "ram_free_mib": ram_free_mib,
        "ram_total_mib": ram_total_mib,
        "cpu_moe_ram_mib": cpu_moe_ram_mib,
        "ram_estimate_mib": ram_estimate_mib,
        "ram_short": ram_short,
        "warning": warning,
        "notes": notes,
    }))
}

/// Default launch parameters from the single card with the most free VRAM. On a multi-GPU
/// machine only one card is used for the estimate and for the child (`CUDA_VISIBLE_DEVICES`);
/// the two cards' free VRAM is never summed.
fn plan_params_cuda(hw: &HardwareProfile, overrides: &Value) -> Result<Value, String> {
    validate_overrides(overrides)?;
    let cards: Vec<&plinth_runtime::hardware::GpuInfo> = hw.gpus.iter().filter(|g| !g.virtual_display).collect();
    let nvidia: Vec<&plinth_runtime::hardware::GpuInfo> = cards
        .iter()
        .copied()
        .filter(|g| matches!(g.vendor, plinth_runtime::hardware::GpuVendor::Nvidia))
        .collect();
    let pool: Vec<&plinth_runtime::hardware::GpuInfo> = if nvidia.is_empty() { cards.clone() } else { nvidia };
    let ov = overrides.as_object();
    let unknown = ov.map(|m| m.keys().filter(|k| !matches!(k.as_str(), "n_cpu_moe" | "no_mmap" | "ngl" | "threads" | "gpu_index" | "max_spoken_tokens" | "context")).cloned().collect::<Vec<_>>()).unwrap_or_default();
    let context = ov.and_then(|m| m.get("context")).and_then(Value::as_u64).unwrap_or(CONTEXT_SIZE as u64) as u32;
    if !unknown.is_empty() {
        return Err(format!("unknown Live parameter: {}", unknown.join(", ")));
    }
    let chosen_index = match ov.and_then(|m| m.get("gpu_index")) {
        Some(v) if v.is_null() => None,
        Some(v) => {
            let i = v.as_u64().ok_or_else(|| "gpu_index must be a non-negative integer".to_string())? as usize;
            if !pool.iter().enumerate().any(|(n, _)| n == i) {
                return Err(format!("gpu_index {i} is not an available graphics card"));
            }
            Some(i)
        }
        None => None,
    };
    let chosen: Option<(usize, &plinth_runtime::hardware::GpuInfo)> = match chosen_index {
        Some(i) => pool.get(i).copied().map(|g| (i, g)),
        None => pool.iter().enumerate().filter(|(_, g)| g.vram_free_mib.is_some()).max_by_key(|(_, g)| g.vram_free_mib.unwrap_or(0)).map(|(i, g)| (i, *g)),
    };
    let free_gib = chosen.and_then(|(_, g)| g.vram_free_mib.map(|m| m as f64 / 1024.0));
    let full = free_gib.is_some_and(|f| f >= VRAM_FULL_GPU_GIB);
    let default_moe = if full { 0 } else { 26 };
    let default_no_mmap = !full;
    let get_u32 = |key: &str, default: u32, max: u32| -> Result<u32, String> {
        match ov.and_then(|m| m.get(key)) {
            None | Some(Value::Null) => Ok(default),
            Some(v) => {
                let n = v.as_u64().ok_or_else(|| format!("{key} must be an integer"))?;
                if n > max as u64 {
                    return Err(format!("{key} must be between 0 and {max}"));
                }
                Ok(n as u32)
            }
        }
    };
    let n_cpu_moe = if !full && !ov.map(|m| m.contains_key("n_cpu_moe")).unwrap_or(false) {
        26
    } else {
        match ov.and_then(|m| m.get("n_cpu_moe")) {
            Some(Value::Null) | None => default_moe,
            Some(v) => {
                let n = v.as_u64().ok_or_else(|| "n_cpu_moe must be an integer".to_string())?;
                if n > 128 {
                    return Err("n_cpu_moe must be between 0 and 128".to_string());
                }
                n as u32
            }
        }
    };
    let no_mmap = match ov.and_then(|m| m.get("no_mmap")) {
        Some(Value::Null) | None => default_no_mmap,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err("no_mmap must be a boolean".to_string()),
    };
    let ngl = get_u32("ngl", 99, 999)?;
    let threads = match ov.and_then(|m| m.get("threads")) {
        None | Some(Value::Null) => 8,
        Some(v) => {
            let n = v.as_u64().ok_or_else(|| "threads must be an integer".to_string())?;
            if n == 0 || n > 256 {
                return Err("threads must be between 1 and 256".to_string());
            }
            n as u32
        }
    };
    let max_spoken_tokens = match ov.and_then(|m| m.get("max_spoken_tokens")) {
        None | Some(Value::Null) => 24,
        Some(v) => {
            let n = v.as_u64().ok_or_else(|| "max_spoken_tokens must be an integer".to_string())?;
            if n == 0 || n > 512 {
                return Err("max_spoken_tokens must be between 1 and 512".to_string());
            }
            n as u32
        }
    };
    let choice = chosen.map(|(index, g)| GpuChoice {
        index,
        name: g.name.clone(),
        uuid: g.uuid.clone(),
        free_gib: g.vram_free_mib.map(|m| (m as f64 / 1024.0 * 10.0).round() / 10.0),
        total_gib: g.vram_total_mib.map(|m| (m as f64 / 1024.0 * 10.0).round() / 10.0),
    });
    let mut notes = vec![];
    if cards.is_empty() {
        notes.push("No graphics card was found; the engine will run on the CPU.".to_string());
    } else if !full {
        notes.push(format!(
            "This card has {} GiB free, below the {VRAM_FULL_GPU_GIB} GiB target for all layers in VRAM; the default keeps 26 MoE layers on the CPU without mmap. You can change it.",
            free_gib.map(|f| format!("{f:.1}")).unwrap_or_else(|| "an unknown amount of".to_string())
        ));
    } else {
        notes.push(format!(
            "This card has {:.1} GiB free; enough for the model in VRAM (above {VRAM_FULL_GPU_GIB} GiB).",
            free_gib.unwrap_or(0.0)
        ));
    }
    Ok(json!({
        "gpu": choice,
        "cards": pool.iter().enumerate().map(|(i, g)| json!({
            "index": i, "name": g.name,
            "free_gib": g.vram_free_mib.map(|m| (m as f64 / 1024.0 * 10.0).round() / 10.0),
            "total_gib": g.vram_total_mib.map(|m| (m as f64 / 1024.0 * 10.0).round() / 10.0),
        })).collect::<Vec<_>>(),
        "mode": if full { "full_gpu" } else { "cpu_moe" },
        "full_gpu": full,
        "n_cpu_moe": n_cpu_moe,
        "no_mmap": no_mmap,
        "ngl": ngl,
        "threads": threads,
        "context": context,
        "context_warning": context_warning(context as u64),
        "max_spoken_tokens": max_spoken_tokens,
        "threshold_gib": VRAM_FULL_GPU_GIB,
        "vram_free_gib": free_gib.map(|f| (f * 10.0).round() / 10.0),
        "notes": notes,
    }))
}

/// Builds the engine command line. `--host 127.0.0.1`, `-c 32768`, `--seed 123` and the port are
/// fixed here; only the documented tuning fields can be changed by a person.
pub fn build_server_args(model: &Path, port: u16, params: &Value) -> Vec<String> {
    let n = |key: &str, default: u64| params.get(key).and_then(Value::as_u64).unwrap_or(default);
    let mut args = vec![
        "-m".to_string(),
        model.display().to_string(),
        "--host".to_string(),
        "127.0.0.1".to_string(),
        "--port".to_string(),
        port.to_string(),
        "-ngl".to_string(),
        n("ngl", 99).to_string(),
        "-c".to_string(),
        context_from(params).to_string(),
        "-b".to_string(),
        "2048".to_string(),
        "-ub".to_string(),
        "512".to_string(),
        "-t".to_string(),
        n("threads", 8).to_string(),
        "--seed".to_string(),
        "123".to_string(),
    ];
    let moe = n("n_cpu_moe", 0);
    if moe > 0 {
        args.push("--n-cpu-moe".to_string());
        args.push(moe.to_string());
    }
    if params.get("no_mmap").and_then(Value::as_bool).unwrap_or(false) {
        args.push("--no-mmap".to_string());
    }
    args
}

/// Parses `llama-omni-server --list-devices` output (`Vulkan0: NVIDIA GeForce RTX ... (..)`).
pub fn parse_vulkan_devices(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        let Some((label, rest)) = line.split_once(": ") else { continue };
        if !label.to_ascii_lowercase().starts_with("vulkan") {
            continue;
        }
        let name = rest.split(" (").next().unwrap_or(rest).trim();
        if !name.is_empty() {
            out.push(name.to_string());
        }
    }
    out
}

/// Runs a short probe command with stdout captured and a hard deadline; on timeout the child is
/// killed and reaped, so a stalled GPU driver can never block the caller indefinitely.
pub(crate) fn run_capture_with_timeout(mut cmd: std::process::Command, timeout: std::time::Duration) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut child = cmd.spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        buf
    });
    let deadline = std::time::Instant::now() + timeout;
    let mut timed_out = false;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if std::time::Instant::now() < deadline => std::thread::sleep(std::time::Duration::from_millis(20)),
            Ok(None) => {
                timed_out = true;
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let out = reader.join().ok()?;
    if timed_out { None } else { Some(out) }
}

/// Finds the Vulkan device index for the selected card by asking the engine binary what it sees.
/// With several identical cards (e.g. two RTX 4080 SUPER) it falls back to the planned index.
pub fn resolve_vulkan_device(exe: &Path, gpu_name: &str, planned_index: usize) -> Option<usize> {
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("--list-devices").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let out = run_capture_with_timeout(cmd, std::time::Duration::from_millis(2000))?;
    let text = String::from_utf8_lossy(&out).into_owned();
    let names = parse_vulkan_devices(&text);
    if names.is_empty() {
        return None;
    }
    let want = gpu_name.trim().to_ascii_lowercase();
    if !want.is_empty() {
        let matches: Vec<usize> = names
            .iter()
            .enumerate()
            .filter(|(_, n)| {
                let n = n.to_ascii_lowercase();
                n == want || n.starts_with(&want) || want.starts_with(&n)
            })
            .map(|(i, _)| i)
            .collect();
        if matches.len() == 1 {
            return Some(matches[0]);
        }
    }
    Some(planned_index.min(names.len() - 1))
}

/// Fills in `gpu.vulkan_index` by probing the engine binary. Call this before taking the
/// `app.live.engine` lock so the (bounded) probe never blocks Stop or quit.
pub fn prepare_vulkan_params(exe: &Path, params: &Value) -> Value {
    let mut params = params.clone();
    if params.get("backend").and_then(Value::as_str) == Some("vulkan") && params.get("gpu").and_then(|g| g.get("vulkan_index")).is_none() {
        let name = params.get("gpu").and_then(|g| g.get("name")).and_then(Value::as_str).unwrap_or("");
        let planned = params.get("gpu").and_then(|g| g.get("index")).and_then(Value::as_u64).unwrap_or(0) as usize;
        if let Some(idx) = resolve_vulkan_device(exe, name, planned) {
            if let Some(g) = params.get_mut("gpu").and_then(Value::as_object_mut) {
                g.insert("vulkan_index".into(), json!(idx));
            }
        }
    }
    params
}

/// Maximum vision slices the omni server may use for a high-detail screen-sharing frame.
/// The server's per-image `max_slice_nums` is capped by `OMNI_SLICE_CAP` (default 1 in the
/// engine); Plinth sets the cap so ordinary units stay at 1 and detailed screen units can
/// reach this value. A 1440x810 screen frame becomes a 3x2 slice grid (7 chunks, 444 vision
/// tokens) at 6 slices; measured 29/30 reading accuracy on the small-text set, same as 9 slices.
pub const SCREEN_DETAIL_SLICES: u32 = 6;

pub fn child_env(selected: &Value, temp_dir: &Path) -> Vec<(String, String)> {
    let vulkan = selected.get("backend").and_then(Value::as_str) == Some("vulkan");
    let mut env = vec![
        ("OMNI_SLICE_CAP".into(), SCREEN_DETAIL_SLICES.to_string()),
        ("OMNI_TTS_RETRY_FIRST".into(), "1".into()),
        ("LLAMA_MOE_KEEP_DECODE".into(), "1".into()),
        ("LLAMA_MOE_LOOKAHEAD_PREFETCH".into(), "1".into()),
        ("LLAMA_MOE_LOOKAHEAD_PREFETCH_DEPTH".into(), "8".into()),
        ("LLAMA_MOE_IO_THREADS".into(), "8".into()),
        ("LLAMA_MOE_F_NOCACHE".into(), "0".into()),
        ("OMNI_O5_WINDOW_MODE".into(), "capacity".into()),
        ("OMNI_O5_CONTEXT_MAX_TOKENS".into(), "0".into()),
        ("OMNI_O5_CONTEXT_LOW_TOKENS".into(), "0".into()),
        ("OMNI_O5_EAGER_PCM".into(), "1".into()),
        ("OMNI_O5_AUDIO_GRACE_MS".into(), "120".into()),
        ("OMNI_O5_REQUIRE_PROMPT_CACHE".into(), "1".into()),
        ("TEMP".into(), temp_dir.display().to_string()),
        ("TMP".into(), temp_dir.display().to_string()),
        ("CUDA_DEVICE_ORDER".into(), "PCI_BUS_ID".into()),
    ];
    if vulkan {
        // Vulkan standalone: select the card by Vulkan device index, and put the Token2Wav
        // vocoder on the GPU (the non-CUDA build defaults it to CPU, measured 3-12 s per second
        // of audio vs 70-100 ms on the GPU).
        env.push(("OMNI_VOC_DEVICE".into(), "gpu".into()));
        let visible = selected
            .get("gpu")
            .and_then(|g| g.get("vulkan_index").and_then(Value::as_u64).or_else(|| g.get("index").and_then(Value::as_u64)));
        if let Some(v) = visible {
            env.push(("GGML_VK_VISIBLE_DEVICES".into(), v.to_string()));
        }
        return env;
    }
    // The product default uses one card only: the selected card's CUDA UUID when the probe gave
    // one, otherwise its index in the card list. An explicit environment choice is kept.
    if std::env::var_os("CUDA_VISIBLE_DEVICES").filter(|v| !v.is_empty()).is_none() {
        let visible = selected
            .get("gpu")
            .and_then(|g| g.get("uuid").and_then(Value::as_str).map(str::to_string).or_else(|| g.get("index").and_then(Value::as_u64).map(|i| i.to_string())));
        if let Some(v) = visible {
            env.push(("CUDA_VISIBLE_DEVICES".into(), v));
        }
    }
    env
}

pub const SYSTEM_PREFIX_ZH: &str = "你处于双工 Agent 模式，时间轴按约一秒一个的 unit 组织。你在 user_audio_slot 中接收当前 unit 的用户语音。若你需要说话，则在 ai_spoken_slot 中作出 speak 决策并生成当前 unit 要说的文本；否则作出 listen 决策。在 ai_non_spoken_slot 中，你可以生成 tool_call 内容；但不允许生成 think 内容；若无额外动作则生成 no_action。你在 input_event_slot 中接收工具返回结果或其他独立事件信息。若无其他特殊要求，你需要遵循以下交互原则：用户说话时你不应该 speak。你应该在用户意图表达完毕的那个 unit 中开始回复用户；若用户意图无需工具调用即可回复，你应该仅在 ai_spoken_slot 中生成要说的文本；若用户的需求需要使用工具调用来实现，你在这个 unit 的 ai_spoken_slot 中开始生成一句简短的填充句表明收到任务，同时开始在这个 unit 的 ai_non_spoken_slot 中开始生成工具调用内容。\n";
pub const SYSTEM_PREFIX_ZH_VIDEO: &str = "你处于双工 Agent 模式，时间轴按约一秒一个的 unit 组织。你在 user_video_slot 中接收当前 unit 的一帧用户视频画面。你在 user_audio_slot 中接收当前 unit 的用户语音。若你需要说话，则在 ai_spoken_slot 中作出 speak 决策并生成当前 unit 要说的文本；否则作出 listen 决策。在 ai_non_spoken_slot 中，你可以生成 tool_call 内容；但不允许生成 think 内容；若无额外动作则生成 no_action。你在 input_event_slot 中接收工具返回结果或其他独立事件信息。若无其他特殊要求，你需要遵循以下交互原则：用户说话时你不应该 speak。你应该在用户意图表达完毕的那个 unit 中开始回复用户；若用户意图无需工具调用即可回复，你应该仅在 ai_spoken_slot 中生成要说的文本；若用户的需求需要使用工具调用来实现，你在这个 unit 的 ai_spoken_slot 中开始生成一句简短的填充句表明收到任务，同时开始在这个 unit 的 ai_non_spoken_slot 中开始生成工具调用内容。收到 user_video_slot 里的画面时，就说明用户当前已经打开摄像头或屏幕共享；用户问摄像头或屏幕能看到什么时，请直接描述 user_video_slot 里当前画面的内容，不要回答没有打开摄像头或看不到画面；没有收到画面时不要声称看到了画面。\n";

pub fn system_prompt_for(selected: Option<&str>) -> String {
    let persona = selected.map(str::trim).filter(|s| !s.is_empty()).unwrap_or(super::super::chats::prompts::LIVE_DEFAULT_PROMPT);
    super::super::chats::prompts::live_system(persona)
}

/// The built-in Live system prompt: default persona plus the fixed code-appended rules.
pub fn system_task_prompt() -> String {
    system_prompt_for(None)
}

pub fn session_init_message(input_mode: &str, max_spoken_tokens: u32) -> Value {
    session_init_message_with_context(input_mode, max_spoken_tokens, None)
}

/// `session.init` with an optional short recap appended as a third text segment. Used when
/// `context_full` closes an old session and the same engine continues in a fresh one.
pub fn session_init_message_with_context(input_mode: &str, max_spoken_tokens: u32, context: Option<&str>) -> Value {
    session_init_message_with_voice(input_mode, max_spoken_tokens, context, None)
}

/// `session.init` with an optional recap and an explicitly selected persona. The persona replaces only the default
/// persona; the fixed Live rules and tool schemas are always appended by code.
pub fn session_init_message_with_context_prompt(input_mode: &str, max_spoken_tokens: u32, context: Option<&str>, prompt: Option<&str>) -> Value {
    session_init_message_with_voice_prompt(input_mode, max_spoken_tokens, context, None, prompt)
}

/// `session.init` with an optional reference WAV (base64) for a preset voice. The same reference is
/// used for the T2W prompt cache of the call; here it enters the LLM's voice-clone system prompt as
/// the `kind: "audio"` segment the FC protocol accepts (FC rejects `ref_audio_*` legacy fields).
pub fn session_init_message_with_voice(_input_mode: &str, max_spoken_tokens: u32, context: Option<&str>, voice_ref_wav_b64: Option<&str>) -> Value {
    session_init_message_with_voice_prompt(_input_mode, max_spoken_tokens, context, voice_ref_wav_b64, None)
}

/// The same with an explicitly selected Live prompt. Used at call start and context-full renewal with the call's
/// snapshot, so a selection change takes effect from the next call.
pub fn session_init_message_with_voice_prompt(_input_mode: &str, max_spoken_tokens: u32, context: Option<&str>, voice_ref_wav_b64: Option<&str>, prompt: Option<&str>) -> Value {
    // Sessions always open in omni mode so camera/screen can be switched mid-call; the engine
    // accepts units with or without a frame.
    let prefix = SYSTEM_PREFIX_ZH_VIDEO;
    let tools = super::tools::tool_schemas();
    let mut segments = vec![
        json!({ "kind": "text", "text": prefix }),
        json!({ "kind": "text", "text": system_prompt_for(prompt) + "\n" }),
    ];
    if let Some(ctx) = context.map(str::trim).filter(|s| !s.is_empty()) {
        let capped: String = ctx.chars().take(2500).collect();
        segments.push(json!({ "kind": "text", "text": capped }));
    }
    if let Some(ref_b64) = voice_ref_wav_b64.map(str::trim).filter(|s| !s.is_empty()) {
        segments.push(json!({ "kind": "text", "text": "模仿音频样本的音色并生成新的内容。\n" }));
        segments.push(json!({ "kind": "audio", "audio": { "source": "base64", "format": "wav", "data": ref_b64 } }));
        segments.push(json!({ "kind": "text", "text": "你的任务是用这种声音模式来当一个助手。请认真、高质量地回复用户的问题。请用高自然度的方式和你聊天。\n" }));
    }
    json!({
        "type": "session.init",
        "payload": {
            "mode": "full_duplex",
            "fc_duplex": true,
            "input_mode": "omni",
            "use_tts": true,
            "generate_audio": true,
            "max_spoken_tokens": max_spoken_tokens,
            "system": {
                "segments": segments,
                "tools": tools,
            },
            "config": { "decode_mode": "greedy", "decoding_policy": "constrained_decoding" },
            "max_slice_nums": SCREEN_DETAIL_SLICES
        }
    })
}

pub fn omni_init_payload(output_dir: &Path) -> Value {
    json!({
        "media_type": 2,
        "duplex_mode": true,
        "use_tts": true,
        "fc_mode": true,
        "vision_backend": "metal",
        "vision_coreml_model_path": "",
        "output_dir": output_dir.display().to_string(),
        "tts_gpu_layers": 100,
        "token2wav_device": "gpu:0",
    })
}

/// Starts the process this app owns. The caller keeps its `Child` and is the only one that kills it.
pub async fn spawn_engine(exe: &Path, model: &Path, params: &Value, temp_dir: &Path) -> Result<(std::process::Child, u16, Arc<plinth_engines::job::JobObject>), String> {
    std::fs::create_dir_all(temp_dir).map_err(|e| format!("cannot create Live temp folder: {e}"))?;
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).map_err(|e| format!("cannot reserve a loopback port: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    drop(listener);
    let params = params.clone();
    let args = build_server_args(model, port, &params);
    let mut cmd = std::process::Command::new(exe);
    let debug_log = std::env::var_os("PLINTH_LIVE_ENGINE_LOG").map(std::path::PathBuf::from);
    let stderr = match &debug_log {
        Some(path) => std::fs::File::create(path).map(Stdio::from).map_err(|e| format!("cannot open Live debug log: {e}"))?,
        None => Stdio::null(),
    };
    let stdout = match &debug_log {
        Some(path) => {
            let p = path.with_extension("stdout.log");
            std::fs::File::create(p).map(Stdio::from).unwrap_or(Stdio::null())
        }
        None => Stdio::null(),
    };
    cmd.args(&args)
        .current_dir(exe.parent().unwrap_or(Path::new(".")))
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(stderr);
    for (k, v) in child_env(&params, temp_dir) {
        cmd.env(k, v);
    }
    // Do not inherit a proxy into the loopback engine child.
    for k in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "http_proxy", "https_proxy", "all_proxy"] {
        cmd.env_remove(k);
    }
    // One job owns the engine and its descendants from creation; closing the job (app quit, test
    // failure, panic, process death) kills the whole tree. Windows starts it suspended into the job.
    let job = Arc::new(plinth_engines::job::JobObject::new().map_err(|e| format!("cannot create the Live engine job: {e}"))?);
    #[cfg(windows)]
    let child = job.spawn(&mut cmd, 0x0800_0000).map_err(|e| format!("cannot start {}: {e}", exe.display()))?;
    #[cfg(not(windows))]
    let child = job.spawn(&mut cmd, 0).map_err(|e| format!("cannot start {}: {e}", exe.display()))?;
    Ok((child, port, job))
}

pub async fn wait_healthy(http: &reqwest::Client, port: u16, timeout: Duration) -> Result<(), String> {
    let url = format!("http://127.0.0.1:{port}/health");
    let deadline = tokio::time::Instant::now() + timeout;
    let mut last = String::new();
    loop {
        if tokio::time::Instant::now() >= deadline {
            return Err(format!("llama-omni-server did not answer /health in time{}{}", if last.is_empty() { "" } else { ": " }, last));
        }
        match http.get(&url).timeout(Duration::from_secs(2)).send().await {
            Ok(r) if r.status().is_success() => return Ok(()),
            Ok(r) => last = format!("HTTP {}", r.status()),
            Err(e) => last = e.to_string(),
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

pub async fn post_omni_init(http: &reqwest::Client, port: u16, payload: &Value) -> Result<(), String> {
    let url = format!("http://127.0.0.1:{port}/v1/stream/omni_init");
    let resp = http.post(&url).json(payload).send().await.map_err(|e| format!("omni_init request failed: {e}"))?;
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!("omni_init failed (HTTP {status}): {}", body.chars().take(300).collect::<String>()));
    }
    let v: Value = serde_json::from_str(&body).map_err(|e| format!("omni_init returned non-JSON: {e}"))?;
    if v.get("success").and_then(Value::as_bool) == Some(true) {
        Ok(())
    } else {
        Err(format!("omni_init did not succeed: {}", body.chars().take(300).collect::<String>()))
    }
}

/// An open `/backend` WebSocket: outbound frames go through `tx`, parsed server events arrive on
/// `events`. The tasks end when the socket closes or are aborted by the owner.
pub struct BackendClient {
    pub tx: mpsc::UnboundedSender<String>,
    pub events: mpsc::UnboundedReceiver<Value>,
    pub tasks: Vec<tokio::task::JoinHandle<()>>,
}

/// Opens `ws://127.0.0.1:<port>/backend`, sends `session.init` as the very first frame and starts
/// the reader/writer tasks. Only called after `/v1/stream/omni_init` answered success.
pub async fn connect_backend(port: u16, init: Value) -> Result<BackendClient, String> {
    let url = format!("ws://127.0.0.1:{port}/backend");
    let (ws, _) = tokio_tungstenite::connect_async(&url).await.map_err(|e| format!("cannot open the Live WebSocket: {e}"))?;
    let (mut sink, mut stream) = ws.split();
    let first = serde_json::to_string(&init).map_err(|e| e.to_string())?;
    sink.send(Message::Text(first.into())).await.map_err(|e| format!("cannot send session.init: {e}"))?;
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();
    let writer = tokio::spawn(async move {
        while let Some(line) = out_rx.recv().await {
            if sink.send(Message::Text(line.into())).await.is_err() {
                break;
            }
        }
        let _ = sink.close().await;
    });
    let (ev_tx, ev_rx) = mpsc::unbounded_channel::<Value>();
    let reader = tokio::spawn(async move {
        while let Some(msg) = stream.next().await {
            match msg {
                Ok(Message::Text(text)) => match serde_json::from_str::<Value>(&text) {
                    Ok(v) => {
                        if ev_tx.send(v).is_err() {
                            break;
                        }
                    }
                    Err(e) => {
                        let _ = ev_tx.send(json!({ "type": "live.protocol_error", "detail": format!("invalid JSON event: {e}") }));
                    }
                },
                Ok(Message::Close(frame)) => {
                    let _ = ev_tx.send(json!({ "type": "live.socket_closed", "detail": frame.map(|f| f.reason.to_string()).unwrap_or_default() }));
                    break;
                }
                Ok(_) => {}
                Err(e) => {
                    let _ = ev_tx.send(json!({ "type": "live.socket_closed", "detail": e.to_string() }));
                    break;
                }
            }
        }
    });
    Ok(BackendClient { tx: out_tx, events: ev_rx, tasks: vec![writer, reader] })
}

/// A process Live started itself. Stored in the app so only this owner can stop it.
pub struct LiveEngine {
    /// The llama-omni-server process (or the single child of the pure llama.cpp path).
    pub child: Option<std::process::Child>,
    /// The second engine process in hybrid mode (strata-poly); None for the pure llama.cpp path.
    pub poly: Option<std::process::Child>,
    /// Job Object (Windows) / process group (Unix) for the llama-omni-server child and its
    /// descendants. Closed with the engine.
    pub job: Option<Arc<plinth_engines::job::JobObject>>,
    /// Job Object / process group for the hybrid PolyStrata child and its descendants. A Unix
    /// JobObject tracks one process group per spawn, so the two hybrid processes each get their own.
    pub poly_job: Option<Arc<plinth_engines::job::JobObject>>,
    /// "llama_cpp" or "hybrid".
    pub kind: &'static str,
    pub pid: u32,
    pub poly_pid: Option<u32>,
    pub port: u16,
    pub poly_port: Option<u16>,
    pub exe: PathBuf,
    pub model: PathBuf,
    pub poly_log: Option<PathBuf>,
    pub server_log: Option<PathBuf>,
    pub temp_dir: PathBuf,
    pub params: Value,
    pub generation: u64,
    /// Temporary model folder staged for a preset voice (removed with the engine).
    pub voice_root: Option<PathBuf>,
    /// Preset voice id launched with this engine (None for the built-in default); renewal keeps its reference.
    pub voice_id: Option<String>,
}

pub async fn kill_child(child: &mut Option<std::process::Child>, timeout: Duration) {
    if let Some(mut c) = child.take() {
        let _ = c.kill();
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            match c.try_wait() {
                Ok(Some(_)) | Err(_) => break,
                Ok(None) if tokio::time::Instant::now() >= deadline => break,
                Ok(None) => tokio::time::sleep(Duration::from_millis(50)).await,
            }
        }
    }
}

impl Drop for LiveEngine {
    fn drop(&mut self) {
        // Unwind/panic/test teardown path: never leave this app's processes, their descendants or
        // its private temp folder behind. On Unix a JobObject only kills its process group when
        // terminate() is called (dropping it is a no-op), so terminate both managed groups first.
        if let Some(job) = self.job.as_ref() {
            let _ = job.terminate();
        }
        if let Some(job) = self.poly_job.as_ref() {
            let _ = job.terminate();
        }
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
        }
        if let Some(mut p) = self.poly.take() {
            let _ = p.kill();
        }
        self.job.take();
        self.poly_job.take();
        let _ = std::fs::remove_dir_all(&self.temp_dir);
        if let Some(root) = self.voice_root.take() {
            super::voices::remove_overlay(&root);
        }
        // On Windows the job drops next, closing the handle and killing anything still in it.
    }
}

impl LiveEngine {
    pub async fn kill_owned(&mut self) {
        // Stop omni server first, then PolyStrata, waiting up to 6 s each as in the launch contract.
        // terminate() kills the whole process group on Unix (descendants included) and the whole job
        // tree on Windows; each hybrid process owns a separate JobObject so both groups are covered.
        if let Some(job) = self.job.as_ref() {
            let _ = job.terminate();
        }
        kill_child(&mut self.child, Duration::from_secs(6)).await;
        if let Some(job) = self.poly_job.as_ref() {
            let _ = job.terminate();
        }
        kill_child(&mut self.poly, Duration::from_secs(6)).await;
        // Closing the job handles kills anything left in the trees, then remove this engine's temp media.
        self.job.take();
        self.poly_job.take();
        let _ = std::fs::remove_dir_all(&self.temp_dir);
        if let Some(root) = self.voice_root.take() {
            super::voices::remove_overlay(&root);
        }
    }
    pub fn server_alive(&mut self) -> bool {
        match self.child.as_mut() {
            Some(c) => matches!(c.try_wait(), Ok(None)),
            None => false,
        }
    }
    pub fn poly_alive(&mut self) -> bool {
        match self.poly.as_mut() {
            Some(c) => matches!(c.try_wait(), Ok(None)),
            None => false,
        }
    }
    pub fn alive(&mut self) -> bool {
        if !self.server_alive() {
            return false;
        }
        self.kind != "hybrid" || self.poly_alive()
    }
}

/// The current Live session's outbound channel and tasks.
pub struct LiveSession {
    pub generation: u64,
    pub input_mode: String,
    /// The saved conversation this session appends to; /backend events record text entries under it.
    pub conversation_id: String,
    pub tx: mpsc::UnboundedSender<String>,
    pub tasks: Vec<tokio::task::JoinHandle<()>>,
    pub input_seq: Arc<AtomicU64>,
    pub closed: Arc<std::sync::atomic::AtomicBool>,
    pub model: PathBuf,
    pub port: u16,
}

impl LiveSession {
    pub fn send(&self, v: &Value) -> Result<(), String> {
        let line = serde_json::to_string(v).map_err(|e| e.to_string())?;
        self.tx.send(line).map_err(|_| "The Live WebSocket is closed".to_string())
    }
    pub fn next_input_id(&self) -> String {
        format!("input_{:06}", self.input_seq.fetch_add(1, Ordering::SeqCst))
    }
    pub fn stop(self) {
        self.closed.store(true, Ordering::SeqCst);
        let _ = self.tx.send(serde_json::to_string(&json!({"type":"session.close"})).unwrap_or_default());
        for t in self.tasks {
            t.abort();
        }
    }
}

pub fn vram_gib(mib: u64) -> f64 {
    mib as f64 / 1024.0
}

pub fn gib_text(mib: u64) -> String {
    format!("{:.1} GiB", vram_gib(mib))
}

pub fn temp_root_for(app: &App, generation: u64) -> PathBuf {
    // Beside this profile's desktop-ui.json (PLINTH_DATA_DIR in tests), never the real user profile
    // when a throw-away profile runs.
    let base = app.ui_path.parent().unwrap_or_else(|| Path::new(".")).join("live-tmp");
    base.join(format!("{generation}"))
}

pub fn _gib_bytes(bytes: u64) -> f64 {
    gib(bytes)
}

pub fn shutdown_owned(app: &Arc<App>) -> impl std::future::Future<Output = ()> + Send {
    let app = app.clone();
    async move {
        super::shutdown_inner(&app, None).await;
    }
}

pub type SharedEngine = Mutex<Option<LiveEngine>>;
