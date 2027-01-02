//! The one-click Live setup: detect what is already on this PC, fetch only what is missing,
//! verify it, configure Live and leave the page ready to start. One backend task, one progress
//! stream (`live_setup` on `task://progress`), cancellable and resumable, and the last snapshot is
//! kept in `Live.setup` so a reloaded page finds it again.

use super::super::state::{now_ms, App, TaskCtl};
use super::{engine, model, voices};
use plinth_engines::{
    adapter::{Progress, ProgressEvent},
    live_engine, pi_component,
    Library as EngLibrary,
};
use plinth_runtime::download::DEFAULT_SPACE_RESERVE_BYTES;
use plinth_runtime::hardware::HardwareProfile;
use plinth_runtime::Library;
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    fs,
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{
        atomic::Ordering,
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter};

pub type Fut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Clone, Debug)]
pub struct SetupError {
    pub code: &'static str,
    pub params: Value,
    pub detail: String,
}

impl SetupError {
    pub fn new(code: &'static str, params: Value, detail: impl Into<String>) -> Self {
        SetupError { code, params, detail: detail.into() }
    }
    pub fn bounded(code: &'static str, detail: impl Into<String>) -> Self {
        SetupError { code, params: json!({}), detail: detail.into() }
    }
    pub fn to_json(&self) -> Value {
        json!({ "code": self.code, "params": self.params, "detail": self.detail })
    }
}

fn bytes_text(n: u64) -> String {
    if n >= 1_000_000_000 {
        format!("{:.1} GB", n as f64 / 1e9)
    } else if n >= 1_000_000 {
        format!("{} MB", (n as f64 / 1e6).round() as u64)
    } else if n >= 1_000 {
        format!("{} KB", (n as f64 / 1e3).round() as u64)
    } else {
        format!("{} B", n)
    }
}

/// Refuses a setup that cannot fit on the active library's drive before any byte is written,
/// keeping the same reserve the shared downloader keeps for every file.
pub fn check_setup_space(free: u64, needed: u64, reserve: u64) -> Result<(), SetupError> {
    let required = needed.saturating_add(reserve);
    if free < required {
        return Err(SetupError::new(
            "live_setup_no_space",
            json!({ "needed": bytes_text(required), "free": bytes_text(free) }),
            format!("not enough free disk space: need {} (including {} reserve), only {} free", bytes_text(required), bytes_text(reserve), bytes_text(free)),
        ));
    }
    Ok(())
}

/// The pieces a one-click setup fetches, in the order they run; configure is always last.
pub fn steps_for(engine_needed: bool, model_needed: bool, pi_needed: bool, voice_needed: bool) -> Vec<&'static str> {
    let mut steps = Vec::new();
    if engine_needed {
        steps.push("engine");
    }
    if model_needed {
        steps.push("model");
    }
    if pi_needed {
        steps.push("pi");
    }
    if voice_needed {
        steps.push("voice");
    }
    steps.push("configure");
    steps
}

#[derive(Clone, Debug)]
pub struct EngineSetup {
    pub needed: bool,
    pub bundle: live_engine::BundleId,
    /// The archive download size shown in the size line.
    pub bytes: u64,
    /// Additional disk space the engine needs: the missing archive tail plus the unpacked files.
    pub disk_bytes: u64,
}

#[derive(Clone, Debug)]
pub struct ModelSetup {
    pub needed: bool,
    pub plan: Option<model::LiveModelPlan>,
    pub dir: PathBuf,
    pub skip: HashSet<String>,
    /// The model download size shown in the size line: the missing main model file plus every
    /// planned companion file that is not already reusable on this PC.
    pub bytes: u64,
    /// Bytes still to fetch (all missing planned files, before `.part` allocation).
    pub fetch_bytes: u64,
    /// Additional disk space needed for the missing files (minus already allocated `.part`s).
    pub disk_bytes: u64,
    pub reused_files: usize,
    pub tier_id: String,
}

#[derive(Clone, Debug)]
pub struct PiSetup {
    pub needed: bool,
    pub reused: Option<&'static str>,
    pub bytes: u64,
    pub disk_bytes: u64,
    pub supported: bool,
}

#[derive(Clone, Debug)]
pub struct VoiceSetup {
    pub needed: bool,
    pub id: String,
    pub preset: &'static voices::VoicePreset,
    pub bytes: u64,
    pub fetch_bytes: u64,
    pub disk_bytes: u64,
    pub skip: HashSet<String>,
}

#[derive(Clone, Debug)]
pub struct SetupPlan {
    /// The library root captured at planning time; every step of this task uses it even if the
    /// active library changes while the task runs.
    pub root: PathBuf,
    pub engine: EngineSetup,
    pub model: ModelSetup,
    pub pi: PiSetup,
    pub voice: Option<VoiceSetup>,
    pub steps: Vec<&'static str>,
    pub weights: Vec<(&'static str, u64)>,
    pub total_bytes: u64,
    pub disk_needed: u64,
    /// The model variant this plan was prepared for (the person may switch while it runs).
    pub variant: engine::ModelVariant,
}

impl SetupPlan {
    fn weight(&self, step: &str) -> u64 {
        self.weights.iter().find(|(s, _)| *s == step).map(|(_, w)| *w).unwrap_or(1).max(1)
    }
}

/// Additional disk space the missing voice files still need: already verified files,
/// CAS blobs and preallocated voice `.part` files need no new allocation.
pub fn voice_disk_needed(
    preset: &'static voices::VoicePreset,
    skip: &HashSet<String>,
    downloads: &Path,
    store: Option<&plinth_core::cas::Cas>,
) -> u64 {
    let mut disk = 0u64;
    for file in preset.files {
        if skip.contains(file.name) {
            continue;
        }
        if let Some(cas) = store {
            if cas.has_blob(file.sha256, file.bytes) {
                continue;
            }
        }
        let repo_file = format!("{}/{}", preset.id, file.name);
        let (part_path, _) = plinth_runtime::download::state::part_paths(downloads, voices::VOICE_REPO, voices::VOICE_REPO_REVISION, &repo_file);
        let allocated = fs::metadata(&part_path).map(|m| m.len()).unwrap_or(0).min(file.bytes);
        disk = disk.saturating_add(file.bytes.saturating_sub(allocated));
    }
    disk
}

/// Reads what the machine already has and plans only the missing pieces. The model plan uses the
/// existing repository probe (configured HF mirrors / ModelScope endpoints and source order) and
/// the engine/Pi plans use the existing hardware bundle selection and local Pi discovery.
pub async fn build_plan(app: &Arc<App>, tier: Option<&str>) -> Result<SetupPlan, SetupError> {
    build_plan_with_free_space(app, tier, None).await
}

/// The same plan, with an explicit free-space figure for tests (the real path reads the active
/// library drive before any byte is written).
async fn build_plan_with_free_space(app: &Arc<App>, tier: Option<&str>, free_override: Option<u64>) -> Result<SetupPlan, SetupError> {
    let hw = app.hardware().await;
    let root = app.library_root().await;
    let lib = Library::open(&root)
        .map_err(|e| SetupError::bounded("live_setup_config_failed", format!("cannot open the library {}: {e}", root.display())))?;
    let downloads = lib.downloads_dir();
    let _ = fs::create_dir_all(&downloads);

    // Engine: reuse a configured folder or the managed component when one is healthy; otherwise
    // install the pinned bundle for this GPU (the same hardware selection as before).
    let component = engine::component_status(app);
    let managed = live_engine::status(&EngLibrary::new(root.clone()), &hw);
    let support = live_engine::support(&hw);
    let engine_installed = component["installed"].as_bool().unwrap_or(false) || managed.installed;
    let bundle = component["bundle"].as_str().and_then(live_engine::BundleId::parse)
        .or_else(|| support.bundle.and_then(live_engine::BundleId::parse))
        .unwrap_or(live_engine::BundleId::CudaHybrid);
    let spec = bundle.spec();
    let archive_path = downloads.join(spec.asset_name);
    let archive_ready = fs::metadata(&archive_path).is_ok_and(|m| m.is_file() && m.len() == spec.asset_size);
    let (part_path, _) = plinth_runtime::download::state::part_paths(&downloads, "asset", &spec.asset_sha256[..16], spec.asset_name);
    let allocated = fs::metadata(&part_path).map(|m| m.len()).unwrap_or(0).min(spec.asset_size);
    let engine_disk = live_engine::bytes_needed_for_install_with_archive_for(spec, archive_ready, allocated);
    let engine = if engine_installed {
        EngineSetup { needed: false, bundle, bytes: 0, disk_bytes: 0 }
    } else {
        if !support.supported {
            let reason = support.reason.unwrap_or("unsupported");
            return Err(SetupError::new("live_component_unsupported", json!({ "detail": reason, "reason": reason }), reason));
        }
        EngineSetup { needed: true, bundle, bytes: spec.asset_size, disk_bytes: engine_disk }
    };

    // Model: a complete local folder (any FIT tier, companion set, engine root, dev folder) is reused
    // as-is. For a partial folder, only the missing planned files are fetched: existing main and
    // companion files are verified (size + SHA-256) and skipped, and an existing F16 companion set
    // stays F16 instead of being replaced by Q8_0.
    let layout = engine::configured_engine_dir(app).0.as_deref().map(engine::resolve_layout).unwrap_or_default();
    let variant = engine::selected_model_variant(app);
    let model_location = engine::locate_model(app, &root, layout.root.as_deref());
    let model_installed = model_location.as_ref().is_some_and(location_ready);
    let recommended = engine::recommended_tier(&hw);
    let dir = model::model_dir_for_repo(&root, variant.repo(), variant.revision());
    let mut model = ModelSetup {
        needed: false,
        plan: None,
        dir: dir.clone(),
        skip: HashSet::new(),
        bytes: 0,
        fetch_bytes: 0,
        disk_bytes: 0,
        reused_files: 0,
        tier_id: recommended.id.to_string(),
    };
    if !model_installed {
        // An incomplete folder already chosen on this PC (settings, env or engine root) is a reuse
        // source too: its valid main/companion files are verified and linked into the library layout.
        let mut extra_dirs: Vec<PathBuf> = model_location
            .as_ref()
            .filter(|loc| !location_ready(loc))
            .map(|loc| loc.dir.clone())
            .filter(|d| *d != dir)
            .into_iter()
            .collect();
        // Both FIT releases share the same companion files, so either library folder (and the
        // engine-root model folders) can lend verified companions in either direction without a
        // second download; the main model file is always the selected variant's own.
        extra_dirs.extend(model::companion_reuse_dirs(&root, layout.root.as_deref()));
        extra_dirs.retain(|d| *d != dir);
        extra_dirs.sort();
        extra_dirs.dedup();
        let requested = tier.map(str::trim).filter(|t| !t.is_empty() && !t.eq_ignore_ascii_case("auto"));
        let chosen = if let Some(id) = requested {
            engine::fit_tier(id).ok_or_else(|| SetupError::bounded("live_setup_model_failed", format!("unknown model tier {id}")))?
        } else {
            model::existing_tier_in_dir_for(&dir, variant)
                .or_else(|| extra_dirs.iter().find_map(|d| model::existing_tier_in_dir_for(d, variant)))
                .unwrap_or(recommended)
        };
        let prefer_f16 = model::prefer_f16_companions(&dir)
            || extra_dirs.iter().any(|d| model::prefer_f16_companions(d));
        let plan = model::plan_fit_model_for_variant(app, Some(chosen.id), prefer_f16, variant)
            .await
            .map_err(|e| {
                if let Some(tier_id) = model::tier_unavailable(&e) {
                    SetupError::new(
                        "live_model_tier_unavailable",
                        json!({ "tier": tier_id }),
                        format!("{tier_id} is not on Hugging Face yet"),
                    )
                } else {
                    SetupError::bounded("live_setup_model_failed", e)
                }
            })?;
        let plan_for_reuse = plan.clone();
        let root_for_reuse = root.clone();
        let dir_for_reuse = dir.clone();
        let extras_for_reuse = extra_dirs.clone();
        let reuse = tokio::task::spawn_blocking(move || {
            model::reuse_existing_with_dirs(&root_for_reuse, &dir_for_reuse, &extras_for_reuse, &plan_for_reuse)
        })
        .await
        .map_err(|e| SetupError::bounded("live_setup_model_failed", e.to_string()))?;
        let complete = model_complete(&root, &reuse, &dir, &plan);
        let store = lib.open_cas().ok();
        let disk_bytes = model::remaining_bytes_for_plan_subset(&plan, &reuse.skip, &dir, &downloads, store.as_ref());
        model = ModelSetup {
            needed: !complete,
            plan: Some(plan),
            dir,
            skip: reuse.skip,
            bytes: if complete { 0 } else { reuse.missing_bytes },
            fetch_bytes: if complete { 0 } else { reuse.missing_bytes },
            disk_bytes: if complete { 0 } else { disk_bytes },
            reused_files: reuse.reused_files,
            tier_id: chosen.id.to_string(),
        };
    }

    // Pi: a healthy installed component or a compatible local Pi is reused and downloads nothing;
    // an unsupported platform skips the Pi step entirely.
    let pi_status = pi_component::status(&EngLibrary::new(root.clone()));
    let local_pi = pi_component::local_pi().filter(|l| l.compatible).is_some();
    let pi_reused = if pi_status.installed { Some("component") } else if local_pi { Some("local") } else { None };
    let pi_needed = pi_reused.is_none() && pi_status.supported;
    let pi_bytes = if pi_needed { pi_status.download_bytes } else { 0 };
    let pi_disk = if pi_needed { pi_component::space_needed_for_install().unwrap_or(pi_status.download_bytes) } else { 0 };
    let pi = PiSetup { needed: pi_needed, reused: pi_reused, bytes: pi_bytes, disk_bytes: pi_disk, supported: pi_status.supported };

    // Selected preset voice (the built-in default needs nothing).
    let selected_voice = voices::selected_voice(app);
    let voice = if selected_voice == voices::VOICE_DEFAULT {
        None
    } else {
        let preset = voices::find_voice(&selected_voice).ok_or_else(|| {
            SetupError::bounded("live_setup_voice_failed", format!("unknown voice {selected_voice}"))
        })?;
        let vdir = voices::voice_dir(&root, preset.id);
        let ready = tokio::task::spawn_blocking(move || voices::check_voice_dir(&vdir, preset) == voices::VoiceCheck::Ready)
            .await
            .unwrap_or(false);
        if ready {
            Some(VoiceSetup {
                needed: false,
                id: preset.id.to_string(),
                preset,
                bytes: 0,
                fetch_bytes: 0,
                disk_bytes: 0,
                skip: HashSet::new(),
            })
        } else {
            let vdir = voices::voice_dir(&root, preset.id);
            let skip = tokio::task::spawn_blocking(move || voices::reuse_voice_files(&vdir, preset)).await.unwrap_or_default();
            let total = voices::total_bytes(preset);
            let fetch: u64 = preset.files.iter().filter(|f| !skip.contains(f.name)).map(|f| f.bytes).sum();
            let store = lib.open_cas().ok();
            let disk = voice_disk_needed(preset, &skip, &downloads, store.as_ref());
            Some(VoiceSetup {
                needed: true,
                id: preset.id.to_string(),
                preset,
                bytes: total,
                fetch_bytes: fetch,
                disk_bytes: disk,
                skip,
            })
        }
    };

    let voice_needed = voice.as_ref().is_some_and(|v| v.needed);
    let steps = steps_for(engine.needed, model.needed, pi.needed, voice_needed);
    let mut disk_needed = 0u64;
    if engine.needed {
        disk_needed = disk_needed.saturating_add(engine.disk_bytes);
    }
    if model.needed {
        disk_needed = disk_needed.saturating_add(model.disk_bytes);
    }
    if pi.needed {
        disk_needed = disk_needed.saturating_add(pi.disk_bytes);
    }
    if let Some(v) = &voice {
        if v.needed {
            disk_needed = disk_needed.saturating_add(v.disk_bytes);
        }
    }
    let free = match free_override {
        Some(free) => free,
        None => fs4::available_space(&downloads)
            .map_err(|e| SetupError::bounded("live_setup_config_failed", format!("cannot read free disk space: {e}")))?,
    };
    check_setup_space(free, disk_needed, DEFAULT_SPACE_RESERVE_BYTES)?;

    let mut total_bytes = 0u64;
    if engine.needed {
        total_bytes = total_bytes.saturating_add(engine.bytes);
    }
    if model.needed {
        total_bytes = total_bytes.saturating_add(model.bytes);
    }
    if pi.needed {
        total_bytes = total_bytes.saturating_add(pi.bytes);
    }
    if let Some(v) = &voice {
        if v.needed {
            total_bytes = total_bytes.saturating_add(v.bytes);
        }
    }
    let mut weights: Vec<(&'static str, u64)> = Vec::new();
    for step in &steps {
        let w = match *step {
            "engine" => engine.disk_bytes.max(engine.bytes).max(1),
            "model" => model.fetch_bytes.max(model.disk_bytes).max(1),
            "pi" => pi.disk_bytes.max(pi.bytes).max(1),
            "voice" => voice.as_ref().map(|v| v.fetch_bytes.max(v.disk_bytes)).unwrap_or(1).max(1),
            _ => 1,
        };
        weights.push((*step, w));
    }
    Ok(SetupPlan { root, engine, model, pi, voice, steps, weights, total_bytes, disk_needed, variant })
}

/// A planned model is complete only when reuse verified every planned file (nothing was counted
/// as missing/corrupt), the finished folder is present, and the engine-facing staged companions
/// verify; presence alone must not skip a repair.
/// Library folders of both FIT repositories (the pinned revision and any sibling revision
/// folders) that hold the shared companion set either choice reuses.
pub(crate) fn shared_companion_dirs(root: &Path) -> Vec<PathBuf> {
    model::fit_repo_revision_dirs(root)
}

fn model_complete(root: &Path, reuse: &model::ModelReuse, dir: &Path, plan: &model::LiveModelPlan) -> bool {
    reuse.missing_files == 0
        && model::finished_dir(dir, &plan.main_file).is_some()
        && model::staged_companions_complete(root, dir, plan)
}

fn location_ready(loc: &engine::ModelLocation) -> bool {
    let missing = engine::model_layout_problems_for(loc);
    let selected = loc.file.clone().or_else(|| engine::select_model_file_for(&loc.dir, loc.variant));
    missing.is_empty() && selected.is_some()
}

fn model_installed_at(app: &Arc<App>, root: &Path) -> bool {
    let layout = engine::configured_engine_dir(app).0.as_deref().map(engine::resolve_layout).unwrap_or_default();
    engine::locate_model(app, root, layout.root.as_deref()).as_ref().is_some_and(location_ready)
}

fn voice_ready_now(app: &Arc<App>, root: &Path) -> bool {
    let selected = voices::selected_voice(app);
    if selected == voices::VOICE_DEFAULT {
        return true;
    }
    match voices::find_voice(&selected) {
        Some(preset) => voices::check_voice_dir(&voices::voice_dir(root, preset.id), preset) == voices::VoiceCheck::Ready,
        None => true,
    }
}

/// Pinned companion files of the set the pre-click size line counts.
fn summary_companion_pins(prefer_f16: bool) -> &'static [(&'static str, u64, &'static str)] {
    if prefer_f16 {
        model::F16_COMPANION_PINS
    } else {
        model::Q8_COMPANION_PINS
    }
}

fn companion_file_present(
    root: &Path,
    dirs: &[PathBuf],
    rel: &str,
    size: u64,
    sha: &str,
    prefix: Option<&str>,
) -> bool {
    let valid = |path: &Path| {
        if !std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() == size) {
            return false;
        }
        // A recorded digest answers without rereading the bytes; a stale or different record rejects
        // the file, and a file without one is accepted only on its pinned size for this estimate.
        match plinth_runtime::digests::recorded(root, path) {
            Some(recorded) => recorded.eq_ignore_ascii_case(sha),
            None => true,
        }
    };
    dirs.iter().any(|base| {
        if valid(&base.join(rel)) {
            return true;
        }
        if let Some(prefix) = prefix {
            if let Some(stripped) = rel.strip_prefix(prefix) {
                if valid(&base.join(stripped)) {
                    return true;
                }
            }
        }
        false
    })
}

/// What the Live page needs before the click: the missing pieces with their sizes and the last
/// setup task snapshot, computed from the already gathered status without touching the network.
pub fn summary(
    app: &Arc<App>,
    root: &Path,
    hw: &HardwareProfile,
    component: &Value,
    model_status: &Value,
    voices_status: &Value,
) -> Value {
    let engine_installed = component["installed"].as_bool().unwrap_or(false);
    let engine_supported = component["supported"].as_bool().unwrap_or(true);
    // A healthy managed component hidden behind a broken manual folder still needs no download;
    // the configure step clears the broken preference.
    let managed_installed = live_engine::status(&EngLibrary::new(root.to_path_buf()), hw).installed;
    let engine_needed = !engine_installed && !managed_installed && engine_supported;
    let engine_bytes = if engine_needed {
        component["asset"]["size"].as_u64()
            .or_else(|| component["download_bytes"].as_u64())
            .unwrap_or(0)
    } else {
        0
    };

    let model_installed = model_status["installed"].as_bool().unwrap_or(false);
    let model_needed = !model_installed;
    let tier = engine::recommended_tier(hw);
    let variant = engine::selected_model_variant(app);
    let variant_matches = model_status["variant"].as_str().map(|v| v == variant.id()).unwrap_or(true);
    let main_present = variant_matches && model_status["file"].as_str().is_some_and(|s| !s.is_empty());
    let main_tier = if main_present {
        model_status["file"].as_str().and_then(|name| {
            engine::FIT_TIERS
                .iter()
                .find(|t| {
                    name.eq_ignore_ascii_case(variant.tier_file(t))
                        || (variant == engine::ModelVariant::Original
                            && name.eq_ignore_ascii_case(engine::LEGACY_FIT_MODEL_FILE)
                            && t.id == "Q4_K_S")
                })
                .map(|t| t.id)
        })
    } else {
        None
    };
    let (model_bytes, model_main_bytes, model_companions_bytes, model_approx) = if !model_needed {
        (0, 0, 0, false)
    } else {
        let main_bytes = if main_present { 0 } else { variant.tier_bytes(tier) };
        let mut dirs: Vec<PathBuf> = Vec::new();
        if let Some(dir) = model_status["dir"].as_str().filter(|s| !s.is_empty()) {
            dirs.push(PathBuf::from(dir));
        }
        let engine_root = engine::configured_engine_dir(app).0.as_deref().map(engine::resolve_layout).and_then(|l| l.root);
        dirs.extend(model::companion_reuse_dirs(root, engine_root.as_deref()));
        let mut expanded = Vec::with_capacity(dirs.len() * 2);
        for dir in dirs {
            expanded.push(model::sibling_q8_dir(&dir));
            expanded.push(dir);
        }
        expanded.sort();
        expanded.dedup();
        let prefer_f16 = expanded.iter().any(|d| model::prefer_f16_companions(d));
        // A folder on another volume cannot be hard-linked into the active library; the plan
        // downloads those companions again, so the estimate must not subtract them.
        expanded.retain(|d| model::same_filesystem(root, d));
        let pins = summary_companion_pins(prefer_f16);
        let prefix = if prefer_f16 { None } else { Some(engine::Q8_PREFIX) };
        let companions_bytes: u64 = pins
            .iter()
            .filter(|(rel, size, sha)| !companion_file_present(root, &expanded, rel, *size, sha, prefix))
            .map(|(_, size, _)| *size)
            .sum();
        (main_bytes.saturating_add(companions_bytes), main_bytes, companions_bytes, companions_bytes > 0)
    };

    let pi_status = pi_component::status(&EngLibrary::new(root.to_path_buf()));
    let local_pi = pi_component::local_pi().filter(|l| l.compatible).is_some();
    let pi_reused = if pi_status.installed { Some("component") } else if local_pi { Some("local") } else { None };
    let pi_installed = pi_reused.is_some();
    let pi_needed = !pi_installed && pi_status.supported;
    let pi_bytes = if pi_needed { pi_status.download_bytes } else { 0 };

    let selected_voice = voices_status["selected"].as_str().unwrap_or(voices::VOICE_DEFAULT);
    let voice_item = voices_status["items"].as_array().and_then(|items| items.iter().find(|x| x["id"].as_str() == Some(selected_voice)));
    let voice_needed = selected_voice != voices::VOICE_DEFAULT && voice_item.is_some_and(|item| item["installed"].as_bool() != Some(true));
    let voice_bytes = if voice_needed { voice_item.and_then(|item| item["bytes"].as_u64()).unwrap_or(0) } else { 0 };

    let task = app.live.setup.lock().unwrap_or_else(|p| p.into_inner()).clone().filter(|t| {
        let state = t["state"].as_str().unwrap_or("");
        state == "running" || state == "failed" || state == "cancelled" || (state == "done" && t["pi_failed"].as_bool() == Some(true))
    });
    let pi_error = task.as_ref().and_then(|t| {
        if t["pi_failed"].as_bool() == Some(true) && pi_needed {
            t.get("pi_error").cloned().filter(|v| !v.is_null())
        } else {
            None
        }
    });
    let talk_ready = engine_installed && model_installed && !voice_needed;
    let needed = engine_needed || model_needed || pi_needed || voice_needed;
    let total_bytes = engine_bytes.saturating_add(model_bytes).saturating_add(pi_bytes).saturating_add(voice_bytes);
    json!({
        "needed": needed,
        "ready": talk_ready,
        "engine": {
            "needed": engine_needed,
            "installed": engine_installed,
            "supported": engine_supported,
            "reason": component["reason"].clone(),
            "bytes": engine_bytes,
        },
        "model": {
            "needed": model_needed,
            "installed": model_installed,
            "bytes": model_bytes,
            "main_bytes": model_main_bytes,
            "companions_bytes": model_companions_bytes,
            "exact": !model_approx,
            "approx": model_approx,
            "tier": tier.id,
            "variant": variant.id(),
            "main_present": main_present,
            "main_tier": main_tier,
        },
        "pi": {
            "needed": pi_needed,
            "installed": pi_installed,
            "supported": pi_status.supported,
            "reused": pi_reused,
            "bytes": pi_bytes,
            "error": pi_error,
        },
        "voice": {
            "needed": voice_needed,
            "id": selected_voice,
            "bytes": voice_bytes,
        },
        "total_bytes": total_bytes,
        "task": task,
    })
}

/// The progress reporter shared by the runner and the real/fake operations. It maps each step's
/// progress into the single overall percentage, keeps the current step, bytes and measured speed,
/// and hands both the event (`task://progress`) and the snapshot (`Live.setup`) to the caller.
#[derive(Clone)]
pub struct Reporter {
    state: Arc<Mutex<ReporterState>>,
    on_change: Arc<dyn Fn(&Value, &Value) + Send + Sync>,
    ctl: Arc<TaskCtl>,
}

struct ReporterState {
    task_id: String,
    /// The model tier chosen for this setup (kept across cancel/reload so Resume uses it).
    tier: String,
    steps: Vec<String>,
    weights: HashMap<String, u64>,
    total_weight: u64,
    completed_weight: u64,
    step: String,
    step_index: usize,
    step_total: usize,
    step_pct: f64,
    pct: f64,
    bytes_done: u64,
    bytes_total: u64,
    rate_bps: u64,
    state: String,
    error: Option<Value>,
    pi_failed: bool,
    pi_error: Option<Value>,
    started_ms: u64,
    updated_ms: u64,
    last_sample: Option<(Instant, u64)>,
    last_publish: Instant,
}

impl Reporter {
    pub(crate) fn new(task_id: String, on_change: Arc<dyn Fn(&Value, &Value) + Send + Sync>, ctl: Arc<TaskCtl>) -> Self {
        let now = now_ms();
        Reporter {
            state: Arc::new(Mutex::new(ReporterState {
                task_id,
                tier: String::new(),
                steps: Vec::new(),
                weights: HashMap::new(),
                total_weight: 1,
                completed_weight: 0,
                step: "prepare".into(),
                step_index: 0,
                step_total: 0,
                step_pct: 0.0,
                pct: 0.0,
                bytes_done: 0,
                bytes_total: 0,
                rate_bps: 0,
                state: "running".into(),
                error: None,
                pi_failed: false,
                pi_error: None,
                started_ms: now,
                updated_ms: now,
                last_sample: None,
                last_publish: Instant::now(),
            })),
            on_change,
            ctl,
        }
    }

    fn publish(&self, s: &mut ReporterState) {
        s.last_publish = Instant::now();
        let error = s.error.clone().unwrap_or(Value::Null);
        let pi_error = s.pi_error.clone().unwrap_or(Value::Null);
        let event = json!({
            "task_id": s.task_id,
            "kind": "live_setup",
            "tier": s.tier,
            "state": s.state,
            "step": s.step,
            "step_index": s.step_index,
            "step_total": s.step_total,
            "steps": s.steps,
            "pct": s.pct,
            "step_pct": s.step_pct,
            "bytes_done": s.bytes_done,
            "bytes_total": s.bytes_total,
            "rate_bps": s.rate_bps,
            "error": error,
            "pi_failed": s.pi_failed,
            "pi_error": pi_error,
            "ts_ms": s.updated_ms,
        });
        let snapshot = json!({
            "task_id": s.task_id,
            "tier": s.tier,
            "state": s.state,
            "step": s.step,
            "step_index": s.step_index,
            "step_total": s.step_total,
            "steps": s.steps,
            "pct": s.pct,
            "step_pct": s.step_pct,
            "bytes_done": s.bytes_done,
            "bytes_total": s.bytes_total,
            "rate_bps": s.rate_bps,
            "error": error,
            "pi_failed": s.pi_failed,
            "pi_error": pi_error,
            "started_ms": s.started_ms,
            "updated_ms": s.updated_ms,
        });
        (self.on_change)(&event, &snapshot);
    }

    pub(crate) fn snapshot(&self) -> Value {
        let s = self.state.lock().unwrap_or_else(|p| p.into_inner());
        json!({
            "task_id": s.task_id,
            "tier": s.tier,
            "state": s.state,
            "step": s.step,
            "step_index": s.step_index,
            "step_total": s.step_total,
            "steps": s.steps,
            "pct": s.pct,
            "step_pct": s.step_pct,
            "bytes_done": s.bytes_done,
            "bytes_total": s.bytes_total,
            "rate_bps": s.rate_bps,
            "error": s.error,
            "pi_failed": s.pi_failed,
            "pi_error": s.pi_error,
            "started_ms": s.started_ms,
            "updated_ms": s.updated_ms,
        })
    }

    pub(crate) fn cancelled(&self) -> bool {
        self.ctl.cancelled.load(Ordering::SeqCst)
    }

    pub(crate) fn set_requested_tier(&self, tier: Option<&str>) {
        if let Some(tier) = tier.map(str::trim).filter(|t| !t.is_empty() && !t.eq_ignore_ascii_case("auto")) {
            let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
            s.tier = tier.to_string();
        }
    }

    fn prepare_running(&self) {
        let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
        s.steps = vec!["prepare".into()];
        s.weights = HashMap::from([("prepare".to_string(), 1)]);
        s.total_weight = 1;
        s.completed_weight = 0;
        s.step = "prepare".into();
        s.step_index = 1;
        s.step_total = 1;
        s.step_pct = 0.0;
        s.pct = 0.0;
        s.bytes_done = 0;
        s.bytes_total = 0;
        s.rate_bps = 0;
        s.last_sample = None;
        s.updated_ms = now_ms();
        self.publish(&mut s);
    }

    fn set_plan(&self, plan: &SetupPlan) {
        let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let mut steps = vec!["prepare".to_string()];
        let mut weights = HashMap::from([("prepare".to_string(), 1u64)]);
        for step in &plan.steps {
            steps.push((*step).to_string());
            weights.insert((*step).to_string(), plan.weight(step));
        }
        let total_weight = weights.values().sum::<u64>().max(1);
        s.steps = steps;
        s.weights = weights;
        s.total_weight = total_weight;
        s.tier = plan.model.tier_id.clone();
        s.completed_weight = 1;
        s.step_total = s.steps.len();
        s.step = plan.steps.first().copied().unwrap_or("configure").to_string();
        s.step_index = 2.min(s.step_total.max(1));
        s.step_pct = 0.0;
        s.pct = (s.completed_weight as f64 / s.total_weight as f64).min(1.0);
        s.bytes_done = 0;
        s.bytes_total = 0;
        s.rate_bps = 0;
        s.last_sample = None;
        s.updated_ms = now_ms();
        self.publish(&mut s);
    }

    pub(crate) fn step_start(&self, step: &str, _weight: u64) {
        let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(idx) = s.steps.iter().position(|x| x == step) {
            s.step_index = idx + 1;
        }
        s.step = step.to_string();
        s.step_pct = 0.0;
        s.bytes_done = 0;
        s.bytes_total = 0;
        s.rate_bps = 0;
        s.last_sample = None;
        s.pct = (s.completed_weight as f64 / s.total_weight as f64).min(1.0);
        s.updated_ms = now_ms();
        self.publish(&mut s);
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn step_progress(&self, step: &str, step_pct: f64, bytes_done: u64, bytes_total: u64, rate_bps: u64, _message: Option<&str>) {
        let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let changed_step = s.step != step;
        let previous_step_pct = s.step_pct;
        if changed_step {
            s.step = step.to_string();
        }
        s.step_pct = if step_pct.is_finite() { step_pct.clamp(0.0, 1.0) } else { 0.0 };
        s.bytes_done = bytes_done;
        s.bytes_total = bytes_total;
        let now = Instant::now();
        if rate_bps > 0 {
            s.rate_bps = rate_bps;
            s.last_sample = Some((now, bytes_done));
        } else if let Some((at, prev)) = s.last_sample {
            let dt = now.duration_since(at).as_secs_f64();
            if dt >= 0.2 && bytes_done > prev {
                let measured = ((bytes_done - prev) as f64 / dt) as u64;
                s.rate_bps = if s.rate_bps == 0 { measured } else { (s.rate_bps * 2 + measured) / 3 };
                s.last_sample = Some((now, bytes_done));
            }
        } else {
            s.last_sample = Some((now, bytes_done));
        }
        let weight = *s.weights.get(step).unwrap_or(&1) as f64;
        s.pct = ((s.completed_weight as f64 + weight * s.step_pct) / s.total_weight as f64).clamp(0.0, 1.0);
        s.updated_ms = now_ms();
        let publish = changed_step || s.step_pct >= 1.0 || (s.step_pct - previous_step_pct).abs() >= 0.02 || s.last_publish.elapsed() >= Duration::from_millis(120);
        if publish {
            self.publish(&mut s);
        }
    }

    pub(crate) fn step_done(&self, step: &str) {
        let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let weight = *s.weights.get(step).unwrap_or(&1);
        s.step = step.to_string();
        s.step_pct = 1.0;
        s.completed_weight = s.completed_weight.saturating_add(weight).min(s.total_weight);
        s.pct = (s.completed_weight as f64 / s.total_weight as f64).clamp(0.0, 1.0);
        s.rate_bps = 0;
        s.updated_ms = now_ms();
        self.publish(&mut s);
    }

    fn finish(&self, state: &str, error: Option<SetupError>, pi: Option<&SetupError>) {
        let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
        s.state = state.to_string();
        s.error = error.as_ref().map(|e| e.to_json());
        s.pi_failed = pi.is_some();
        s.pi_error = pi.map(|e| e.to_json());
        if state == "done" {
            s.pct = 1.0;
            s.step_pct = 1.0;
        }
        if state != "running" {
            s.rate_bps = 0;
        }
        s.updated_ms = now_ms();
        self.publish(&mut s);
    }
}

pub trait SetupOps: Send + Sync {
    fn install_engine<'a>(&'a self, app: &'a Arc<App>, handle: &'a AppHandle, plan: &'a SetupPlan, ctl: &'a Arc<TaskCtl>, rep: &'a Reporter) -> Fut<'a, Result<(), SetupError>>;
    fn download_model<'a>(&'a self, app: &'a Arc<App>, handle: &'a AppHandle, task: &'a str, plan: &'a SetupPlan, ctl: &'a Arc<TaskCtl>, rep: &'a Reporter) -> Fut<'a, Result<(), SetupError>>;
    fn install_pi<'a>(&'a self, app: &'a Arc<App>, handle: &'a AppHandle, plan: &'a SetupPlan, ctl: &'a Arc<TaskCtl>, rep: &'a Reporter) -> Fut<'a, Result<(), SetupError>>;
    fn download_voice<'a>(&'a self, app: &'a Arc<App>, handle: &'a AppHandle, task: &'a str, plan: &'a SetupPlan, ctl: &'a Arc<TaskCtl>, rep: &'a Reporter) -> Fut<'a, Result<(), SetupError>>;
    fn configure<'a>(&'a self, app: &'a Arc<App>, handle: &'a AppHandle, plan: &'a SetupPlan, rep: &'a Reporter) -> Fut<'a, Result<(), SetupError>>;
}

struct EngineSink {
    ctl: Arc<TaskCtl>,
    rep: Reporter,
    spec: &'static live_engine::BundleSpec,
}

impl Progress for EngineSink {
    fn event(&self, ev: ProgressEvent) {
        let unpacking = ev.task.starts_with("unpack");
        let total = ev.total_bytes.unwrap_or(if unpacking { self.spec.unpacked_bytes } else { self.spec.asset_size }).max(1);
        let step_pct = if unpacking {
            0.85 + 0.15 * (ev.done_bytes as f64 / total as f64).min(1.0)
        } else {
            0.85 * (ev.done_bytes as f64 / self.spec.asset_size.max(1) as f64).min(1.0)
        };
        self.rep.step_progress("engine", step_pct, ev.done_bytes, total, 0, ev.message.as_deref());
    }
    fn cancelled(&self) -> bool {
        self.ctl.cancelled.load(Ordering::SeqCst)
    }
}

struct SetupModelObserver {
    rep: Reporter,
}

impl model::ModelObserver for SetupModelObserver {
    fn start(&self, bytes_total: u64) {
        self.rep.step_progress("model", 0.0, 0, bytes_total, 0, None);
    }
    fn progress(&self, ev: &model::ModelProgressEvent) {
        self.rep.step_progress("model", ev.pct, ev.bytes_done, ev.bytes_total, ev.rate_bps, None);
    }
    fn done(&self, _dir: &Path, bytes_total: u64) {
        self.rep.step_progress("model", 1.0, bytes_total, bytes_total, 0, None);
    }
    fn error(&self, _message: &str) {}
    fn cancelled(&self) {}
}

struct PiSink {
    ctl: Arc<TaskCtl>,
    rep: Reporter,
    asset_size: u64,
}

impl Progress for PiSink {
    fn event(&self, ev: ProgressEvent) {
        let unpacking = ev.task.starts_with("extract") || ev.task.starts_with("unpack");
        let total = ev.total_bytes.unwrap_or(if unpacking { self.asset_size * 2 } else { self.asset_size }).max(1);
        let step_pct = if unpacking {
            0.85 + 0.15 * (ev.done_bytes as f64 / total as f64).min(1.0)
        } else {
            0.85 * (ev.done_bytes as f64 / self.asset_size.max(1) as f64).min(1.0)
        };
        self.rep.step_progress("pi", step_pct, ev.done_bytes, total, 0, ev.message.as_deref());
    }
    fn cancelled(&self) -> bool {
        self.ctl.cancelled.load(Ordering::SeqCst)
    }
}

struct SetupVoiceObserver {
    rep: Reporter,
}

impl voices::VoiceObserver for SetupVoiceObserver {
    fn start(&self, bytes_total: u64) {
        self.rep.step_progress("voice", 0.0, 0, bytes_total, 0, None);
    }
    fn progress(&self, ev: &voices::VoiceProgressEvent) {
        self.rep.step_progress("voice", ev.pct, ev.bytes_done, ev.bytes_total, ev.rate_bps, None);
    }
    fn done(&self, _dir: &Path, bytes_total: u64) {
        self.rep.step_progress("voice", 1.0, bytes_total, bytes_total, 0, None);
    }
    fn error(&self, _message: &str) {}
    fn cancelled(&self) {}
}

/// Applies the post-download configuration so the Live page ends in the ready-to-start state:
/// remembers the planned model tier before locating the final model, clears a broken manual
/// engine/model folder preference when the verified managed/library copy is complete, falls back
/// to the verified library model when a higher-priority engine-root copy is incomplete, verifies
/// the final status and runs the existing superseded engine cleanup. Valid user folders are left
/// alone, and every check uses the planned library root.
async fn configure_live(app: &Arc<App>, handle: &AppHandle, plan: &SetupPlan) -> Result<(), SetupError> {
    let root = plan.root.clone();
    let current_variant = engine::selected_model_variant(app);
    let planned_variant = plan.variant;
    let hw = app.hardware().await;
    let (override_dir, override_source) = engine::configured_dir_override(app);
    let override_valid = override_dir.as_deref().and_then(engine::resolve_server_exe).is_some();
    let managed_dir = live_engine::installed_dir_for(&EngLibrary::new(root.clone()), &hw);
    if !override_valid {
        if let Some(dir) = &managed_dir {
            if override_source == "settings" {
                if let Ok(mut ui) = app.ui.lock() {
                    if let Some(obj) = ui.as_object_mut() {
                        obj.remove("live_engine_dir");
                    }
                }
                app.save_ui();
            }
            // An invalid PLINTH_LIVE_ENGINE_DIR would keep winning over the managed component;
            // persist the verified managed folder as the settings choice so it takes precedence.
            if override_source == "env" || engine::configured_dir_override(app).1 == "env" {
                if let Ok(mut ui) = app.ui.lock() {
                    if let Some(obj) = ui.as_object_mut() {
                        obj.insert("live_engine_dir".into(), json!(dir.display().to_string()));
                    }
                }
                app.save_ui();
            }
        }
    }
    let engine_ok = engine::configured_dir_override(app).0.as_deref().and_then(engine::resolve_server_exe).is_some()
        || live_engine::installed_dir_for(&EngLibrary::new(root.clone()), &hw).is_some();
    if !engine_ok {
        return Err(SetupError::bounded("live_setup_config_failed", "the Live engine is not installed after setup"));
    }

    let planned_model = plan.model.plan.as_ref();
    let verified_library_dir = planned_model.and_then(|p| model::finished_dir(&plan.model.dir, &p.main_file));
    if let (Some(planned), Some(_)) = (planned_model, &verified_library_dir) {
        // Only the planned variant's remembered tier changes; the model choice stays whatever the
        // person selected (a choice switched while setup runs must not be overwritten).
        engine::remember_selected_model(app, &planned.main_file);
    }
    let locate = |app: &Arc<App>, root: &Path| {
        let layout = engine::configured_engine_dir(app).0.as_deref().map(engine::resolve_layout).unwrap_or_default();
        engine::locate_model_for_variant(app, root, layout.root.as_deref(), planned_variant)
    };
    let mut loc = locate(app, &root);
    let mut ready = loc.as_ref().is_some_and(location_ready);
    if !ready {
        if let Ok(mut ui) = app.ui.lock() {
            if let Some(obj) = ui.as_object_mut() {
                if obj.get("live_model_dir").and_then(Value::as_str).is_some_and(|s| !s.trim().is_empty()) {
                    obj.remove("live_model_dir");
                }
            }
        }
        app.save_ui();
        loc = locate(app, &root);
        ready = loc.as_ref().is_some_and(location_ready);
    }
    if !ready {
        // A higher-priority engine-root (or env) FIT folder can be incomplete while the library copy
        // just prepared is complete: point the model folder at the verified library copy explicitly,
        // unless the person switched the choice meanwhile (then the planned model is complete in the
        // library without writing a folder preference that belongs to another variant).
        if let Some(done) = &verified_library_dir {
            if let Some(planned) = planned_model {
                if planned_variant == current_variant {
                    if let Ok(mut ui) = app.ui.lock() {
                        if let Some(obj) = ui.as_object_mut() {
                            obj.insert("live_model_dir".into(), json!(done.display().to_string()));
                        }
                    }
                    app.save_ui();
                    engine::remember_selected_model(app, &planned.main_file);
                    loc = locate(app, &root);
                    ready = loc.as_ref().is_some_and(location_ready);
                } else {
                    engine::remember_selected_model(app, &planned.main_file);
                    ready = true;
                }
            }
        }
    }
    if !ready {
        return Err(SetupError::bounded("live_setup_config_failed", "the Live model folder is not complete after setup"));
    }
    if let Some(planned) = planned_model {
        if verified_library_dir.is_some() {
            engine::remember_selected_model(app, &planned.main_file);
        }
    }
    if let Some(file) = loc.as_ref().and_then(|l| l.file.as_ref()).and_then(|p| p.file_name()).and_then(|n| n.to_str()) {
        // Keep the planned tier authoritative when it is the verified library file; otherwise the located file.
        if planned_model.is_none() || verified_library_dir.is_none() {
            engine::remember_selected_model(app, file);
        }
    }
    if !voice_ready_now(app, &root) {
        return Err(SetupError::bounded("live_setup_voice_failed", "the selected voice is not ready after setup"));
    }
    super::cleanup_superseded_engine_folders_at(app, Some(handle), root).await;
    Ok(())
}

struct RealOps;

impl SetupOps for RealOps {
    fn install_engine<'a>(&'a self, app: &'a Arc<App>, handle: &'a AppHandle, plan: &'a SetupPlan, ctl: &'a Arc<TaskCtl>, rep: &'a Reporter) -> Fut<'a, Result<(), SetupError>> {
        let app = app.clone();
        let handle = handle.clone();
        let ctl = ctl.clone();
        let rep = rep.clone();
        let bundle = plan.engine.bundle;
        let root = plan.root.clone();
        Box::pin(async move {
            if !plan.engine.needed {
                return Ok(());
            }
            let options = live_engine::InstallOptions::with_settings(&app.settings());
            let (app2, handle2) = (app.clone(), handle.clone());
            let root_for_cleanup = root.clone();
            let sink = EngineSink { ctl: ctl.clone(), rep: rep.clone(), spec: bundle.spec() };
            let result = tokio::task::spawn_blocking(move || {
                let lib = EngLibrary::new(root);
                live_engine::install_bundle(&lib, &sink, &options, bundle)
            })
            .await
            .map_err(|e| SetupError::bounded("live_setup_engine_failed", e.to_string()))?;
            result.map_err(|e| SetupError::bounded("live_setup_engine_failed", e.to_string()))?;
            super::cleanup_superseded_engine_folders_at(&app2, Some(&handle2), root_for_cleanup).await;
            Ok(())
        })
    }

    fn download_model<'a>(&'a self, app: &'a Arc<App>, handle: &'a AppHandle, task: &'a str, plan: &'a SetupPlan, ctl: &'a Arc<TaskCtl>, rep: &'a Reporter) -> Fut<'a, Result<(), SetupError>> {
        let app = app.clone();
        let handle = handle.clone();
        let task = task.to_string();
        let ctl = ctl.clone();
        let rep = rep.clone();
        let model_plan = plan.model.plan.clone();
        let skip = plan.model.skip.clone();
        let needed = plan.model.needed;
        let root = Some(plan.root.clone());
        Box::pin(async move {
            if !needed {
                return Ok(());
            }
            let Some(plan) = model_plan else {
                return Err(SetupError::bounded("live_setup_model_failed", "no model download plan"));
            };
            let observer = Arc::new(SetupModelObserver { rep: rep.clone() });
            model::download_live_model_observed(app, handle, task, ctl, plan, root, skip, observer)
                .await
                .map_err(|e| SetupError::bounded("live_setup_model_failed", e))?;
            Ok(())
        })
    }

    fn install_pi<'a>(&'a self, app: &'a Arc<App>, _handle: &'a AppHandle, plan: &'a SetupPlan, ctl: &'a Arc<TaskCtl>, rep: &'a Reporter) -> Fut<'a, Result<(), SetupError>> {
        let app = app.clone();
        let ctl = ctl.clone();
        let rep = rep.clone();
        let asset_size = plan.pi.bytes.max(1);
        let needed = plan.pi.needed;
        let root = plan.root.clone();
        Box::pin(async move {
            if !needed {
                return Ok(());
            }
            let options = pi_component::InstallOptions::with_settings(&app.settings());
            let sink = PiSink { ctl: ctl.clone(), rep: rep.clone(), asset_size };
            let result = tokio::task::spawn_blocking(move || {
                pi_component::install(&EngLibrary::new(root), &sink, &options)
            })
            .await
            .map_err(|e| SetupError::bounded("live_setup_pi_failed", e.to_string()))?;
            result.map(|_| ()).map_err(|e| SetupError::bounded("live_setup_pi_failed", e.to_string()))
        })
    }

    fn download_voice<'a>(&'a self, app: &'a Arc<App>, handle: &'a AppHandle, task: &'a str, plan: &'a SetupPlan, ctl: &'a Arc<TaskCtl>, rep: &'a Reporter) -> Fut<'a, Result<(), SetupError>> {
        let app = app.clone();
        let handle = handle.clone();
        let task = task.to_string();
        let ctl = ctl.clone();
        let rep = rep.clone();
        let voice = plan.voice.clone();
        let root = Some(plan.root.clone());
        Box::pin(async move {
            let Some(voice) = voice else { return Ok(()) };
            if !voice.needed {
                return Ok(());
            }
            let id: &'static str = voice.preset.id;
            let observer = Arc::new(SetupVoiceObserver { rep: rep.clone() });
            voices::download_voice_observed(app, handle, task, ctl, id, root, voice.skip, observer)
                .await
                .map_err(|e| SetupError::bounded("live_setup_voice_failed", e))?;
            Ok(())
        })
    }

    fn configure<'a>(&'a self, app: &'a Arc<App>, handle: &'a AppHandle, plan: &'a SetupPlan, _rep: &'a Reporter) -> Fut<'a, Result<(), SetupError>> {
        let app = app.clone();
        let handle = handle.clone();
        let plan = plan.clone();
        Box::pin(async move { configure_live(&app, &handle, &plan).await })
    }
}

/// Runs the planned steps in order. An engine/model/voice/configure error stops the task with
/// one short coded reason; a Pi error is kept as a non-blocking failure so the call can still
/// start and the page offers a small retry for Pi.
pub async fn execute_plan(
    app: &Arc<App>,
    handle: &AppHandle,
    task: &str,
    ctl: Arc<TaskCtl>,
    plan: SetupPlan,
    ops: Arc<dyn SetupOps>,
    rep: Reporter,
) -> Value {
    let mut pi_error: Option<SetupError> = None;
    for step in plan.steps.clone() {
        if ctl.cancelled.load(Ordering::SeqCst) {
            rep.finish("cancelled", None, pi_error.as_ref());
            return rep.snapshot();
        }
        rep.step_start(step, plan.weight(step));
        let result: Result<(), SetupError> = match step {
            "engine" => ops.install_engine(app, handle, &plan, &ctl, &rep).await,
            "model" => ops.download_model(app, handle, task, &plan, &ctl, &rep).await,
            "pi" => ops.install_pi(app, handle, &plan, &ctl, &rep).await,
            "voice" => ops.download_voice(app, handle, task, &plan, &ctl, &rep).await,
            "configure" => ops.configure(app, handle, &plan, &rep).await,
            _ => Ok(()),
        };
        match result {
            Ok(()) => rep.step_done(step),
            Err(e) => {
                if ctl.cancelled.load(Ordering::SeqCst) {
                    rep.finish("cancelled", None, pi_error.as_ref());
                    return rep.snapshot();
                }
                if step == "pi" {
                    let detail = e.detail.clone();
                    let code = e.code;
                    pi_error = Some(SetupError::new(code, e.params.clone(), detail));
                    rep.step_done(step);
                    continue;
                }
                rep.finish("failed", Some(e), pi_error.as_ref());
                return rep.snapshot();
            }
        }
    }
    rep.finish("done", None, pi_error.as_ref());
    rep.snapshot()
}

async fn run_task(app: &Arc<App>, handle: &AppHandle, task: &str, ctl: Arc<TaskCtl>, tier: Option<String>, rep: Reporter) {
    let plan = match build_plan(app, tier.as_deref()).await {
        Ok(plan) => plan,
        Err(e) => {
            if ctl.cancelled.load(Ordering::SeqCst) {
                rep.finish("cancelled", None, None);
            } else {
                rep.finish("failed", Some(e), None);
            }
            return;
        }
    };
    if ctl.cancelled.load(Ordering::SeqCst) {
        rep.set_plan(&plan);
        rep.finish("cancelled", None, None);
        return;
    }
    rep.set_plan(&plan);
    let ops: Arc<dyn SetupOps> = Arc::new(RealOps);
    let _ = execute_plan(app, handle, task, ctl, plan, ops, rep).await;
}

struct DoneGuard(Arc<TaskCtl>);
impl Drop for DoneGuard {
    fn drop(&mut self) {
        self.0.done.store(true, Ordering::SeqCst);
    }
}

pub async fn start(app: Arc<App>, handle: AppHandle, tier: Option<String>) -> Result<Value, SetupError> {
    // Held through the check and the first snapshot store; this function has no await, so a
    // second quick call waits here and then sees the running snapshot instead of starting a
    // second runner.
    let _start = app.live.setup_start.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(existing) = app.live.setup.lock().unwrap_or_else(|p| p.into_inner()).clone() {
        if existing["state"].as_str() == Some("running") {
            let id = existing["task_id"].as_str().unwrap_or_default().to_string();
            let active = app.tasks.lock().unwrap_or_else(|p| p.into_inner()).get(&id).is_some_and(|c| !c.done.load(Ordering::SeqCst));
            if active {
                return Ok(json!({ "status": "running", "task_id": id, "setup": existing }));
            }
        }
    }
    let (task, ctl) = app.register_task("live-setup").map_err(|e| SetupError::bounded("live_setup_config_failed", e))?;
    let emit_handle = handle.clone();
    let store_app = app.clone();
    let on_change = Arc::new(move |event: &Value, snapshot: &Value| {
        *store_app.live.setup.lock().unwrap_or_else(|p| p.into_inner()) = Some(snapshot.clone());
        let _ = emit_handle.emit("task://progress", event.clone());
    });
    let rep = Reporter::new(task.clone(), on_change, ctl.clone());
    rep.set_requested_tier(tier.as_deref());
    rep.prepare_running();
    let initial = rep.snapshot();
    *app.live.setup.lock().unwrap_or_else(|p| p.into_inner()) = Some(initial.clone());
    let app2 = app.clone();
    let handle2 = handle.clone();
    let task2 = task.clone();
    let ctl2 = ctl.clone();
    let rep2 = rep.clone();
    tauri::async_runtime::spawn(async move {
        let _done = DoneGuard(ctl2.clone());
        run_task(&app2, &handle2, &task2, ctl2.clone(), tier, rep2.clone()).await;
        let state = rep2.snapshot()["state"].as_str().unwrap_or("").to_string();
        app2.log(&handle2, if state == "failed" { "error" } else { "info" }, "live", format!("Live setup ended: {state}"));
    });
    Ok(json!({ "status": "started", "task_id": task, "setup": initial }))
}

/// Used by the command to return a snapshot after a setup pass; also handy for tests.
pub fn current_snapshot(app: &App) -> Option<Value> {
    app.live.setup.lock().unwrap_or_else(|p| p.into_inner()).clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::real::live::status;
    use crate::real::state::App;
    fn empty_plan(steps: Vec<&'static str>, weights: Vec<(&'static str, u64)>) -> SetupPlan {
        SetupPlan {
            root: PathBuf::from("lib"),
            engine: EngineSetup { needed: steps.contains(&"engine"), bundle: live_engine::BundleId::CudaHybrid, bytes: 100, disk_bytes: 200 },
            model: ModelSetup { needed: steps.contains(&"model"), plan: None, dir: PathBuf::from("model"), skip: HashSet::new(), bytes: 50, fetch_bytes: 60, disk_bytes: 70, reused_files: 0, tier_id: "Q4_K_S".into() },
            pi: PiSetup { needed: steps.contains(&"pi"), reused: None, bytes: 10, disk_bytes: 20, supported: true },
            voice: if steps.contains(&"voice") {
                Some(VoiceSetup { needed: true, id: "warm_female".into(), preset: voices::find_voice("qingling").unwrap(), bytes: 5, fetch_bytes: 5, disk_bytes: 5, skip: HashSet::new() })
            } else {
                None
            },
            steps,
            weights,
            total_bytes: 165,
            disk_needed: 295,
            variant: engine::ModelVariant::Original,
        }
    }

    struct FakeState {
        calls: Mutex<Vec<&'static str>>,
        done: Mutex<HashSet<&'static str>>,
        fail: Option<&'static str>,
        pi_fail: bool,
        cancel_at: Option<&'static str>,
    }

    impl FakeState {
        fn new() -> Arc<Self> {
            Arc::new(FakeState { calls: Mutex::new(Vec::new()), done: Mutex::new(HashSet::new()), fail: None, pi_fail: false, cancel_at: None })
        }
    }

    struct FakeOps(Arc<FakeState>);

    impl FakeOps {
        fn step<'a>(&'a self, step: &'static str, rep: &'a Reporter, ctl: &'a Arc<TaskCtl>) -> Fut<'a, Result<(), SetupError>> {
            Box::pin(async move {
                self.0.calls.lock().unwrap().push(step);
                if self.0.cancel_at == Some(step) {
                    ctl.cancelled.store(true, Ordering::SeqCst);
                }
                if ctl.cancelled.load(Ordering::SeqCst) {
                    return Err(SetupError::bounded("cancelled", "cancelled"));
                }
                if self.0.fail == Some(step) {
                    return Err(SetupError::bounded("live_setup_model_failed", "boom"));
                }
                if step == "pi" && self.0.pi_fail {
                    return Err(SetupError::bounded("live_setup_pi_failed", "pi boom"));
                }
                rep.step_progress(step, 0.5, 50, 100, 10, None);
                rep.step_progress(step, 1.0, 100, 100, 10, None);
                self.0.done.lock().unwrap().insert(step);
                Ok(())
            })
        }
    }

    impl SetupOps for FakeOps {
        fn install_engine<'a>(&'a self, _app: &'a Arc<App>, _handle: &'a AppHandle, _plan: &'a SetupPlan, ctl: &'a Arc<TaskCtl>, rep: &'a Reporter) -> Fut<'a, Result<(), SetupError>> {
            self.step("engine", rep, ctl)
        }
        fn download_model<'a>(&'a self, _app: &'a Arc<App>, _handle: &'a AppHandle, _task: &'a str, _plan: &'a SetupPlan, ctl: &'a Arc<TaskCtl>, rep: &'a Reporter) -> Fut<'a, Result<(), SetupError>> {
            self.step("model", rep, ctl)
        }
        fn install_pi<'a>(&'a self, _app: &'a Arc<App>, _handle: &'a AppHandle, _plan: &'a SetupPlan, ctl: &'a Arc<TaskCtl>, rep: &'a Reporter) -> Fut<'a, Result<(), SetupError>> {
            self.step("pi", rep, ctl)
        }
        fn download_voice<'a>(&'a self, _app: &'a Arc<App>, _handle: &'a AppHandle, _task: &'a str, _plan: &'a SetupPlan, ctl: &'a Arc<TaskCtl>, rep: &'a Reporter) -> Fut<'a, Result<(), SetupError>> {
            self.step("voice", rep, ctl)
        }
        fn configure<'a>(&'a self, _app: &'a Arc<App>, _handle: &'a AppHandle, _plan: &'a SetupPlan, _rep: &'a Reporter) -> Fut<'a, Result<(), SetupError>> {
            Box::pin(async move {
                self.0.calls.lock().unwrap().push("configure");
                self.0.done.lock().unwrap().insert("configure");
                Ok(())
            })
        }
    }

    fn test_reporter(task: &str, events: Arc<Mutex<Vec<Value>>>, snapshots: Arc<Mutex<Vec<Value>>>) -> (Reporter, Arc<TaskCtl>) {
        let ctl = Arc::new(TaskCtl::default());
        let on_change = Arc::new(move |ev: &Value, snap: &Value| {
            events.lock().unwrap().push(ev.clone());
            snapshots.lock().unwrap().push(snap.clone());
        });
        (Reporter::new(task.to_string(), on_change, ctl.clone()), ctl)
    }

    #[test]
    fn step_order_skips_reused_pieces_and_ends_with_configure() {
        assert_eq!(steps_for(true, true, true, false), vec!["engine", "model", "pi", "configure"]);
        assert_eq!(steps_for(false, true, true, false), vec!["model", "pi", "configure"]);
        assert_eq!(steps_for(false, false, false, false), vec!["configure"]);
        assert_eq!(steps_for(true, false, true, true), vec!["engine", "pi", "voice", "configure"]);
    }

    #[test]
    fn free_space_is_checked_before_any_download() {
        assert!(check_setup_space(10_000, 1_000, 512).is_ok());
        let err = check_setup_space(100, 1_000, 512).unwrap_err();
        assert_eq!(err.code, "live_setup_no_space");
        assert_eq!(err.params["needed"], "2 KB");
        assert_eq!(err.params["free"], "100 B");
        assert!(err.detail.contains("not enough free disk space"));
        // Exact equality with the reserve is accepted; one byte less is refused.
        assert!(check_setup_space(1_512, 1_000, 512).is_ok());
        assert!(check_setup_space(1_511, 1_000, 512).is_err());
    }

    #[test]
    fn existing_files_are_reused_only_when_size_and_hash_match() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("lib");
        let dir = root.join("models/SC117/MiniCPM-o-5_5-FIT-GGUF/rev");
        std::fs::create_dir_all(&dir).unwrap();
        let good = b"good-model-bytes";
        let corrupt = b"corrupt-bytes!!";
        let good_sha = plinth_core::hash::sha256_bytes(good);
        let corrupt_sha = plinth_core::hash::sha256_bytes(b"expected-bytes!");
        std::fs::write(dir.join("MiniCPM-o-5_5-FIT-Q4_K_S.gguf"), good).unwrap();
        std::fs::create_dir_all(dir.join("vision")).unwrap();
        std::fs::write(dir.join("vision/MiniCPM-o-5_5-vision-F16.gguf"), corrupt).unwrap();
        std::fs::create_dir_all(dir.join("Q8_0/audio")).unwrap();
        std::fs::write(dir.join("Q8_0/audio/MiniCPM-o-5_5-audio-Q8_0.gguf"), good).unwrap();
        let plan = model::LiveModelPlan {
            repo: engine::FIT_MODEL_REPO.into(),
            revision: engine::FIT_MODEL_REVISION.into(),
            source: "huggingface".into(),
            files: vec![
                ("MiniCPM-o-5_5-FIT-Q4_K_S.gguf".into(), good.len() as u64, Some(good_sha.clone())),
                ("Q8_0/audio/MiniCPM-o-5_5-audio-Q8_0.gguf".into(), good.len() as u64, Some(good_sha.clone())),
                ("vision/MiniCPM-o-5_5-vision-F16.gguf".into(), 16, Some(corrupt_sha.clone())),
                ("token2wav-gguf/encoder.gguf".into(), 10, Some("ab".repeat(32))),
            ],
            total_bytes: (good.len() + good.len() + 16 + 10) as u64,
            main_file: "MiniCPM-o-5_5-FIT-Q4_K_S.gguf".into(),
            record_key: None,
            stage_prefix: Some("Q8_0/".into()),
            variant: engine::ModelVariant::Original,
            companion_source: None,
        };
        let reuse = model::reuse_existing(&root, &dir, &plan);
        assert!(reuse.skip.contains("MiniCPM-o-5_5-FIT-Q4_K_S.gguf"), "matching main file is reused");
        assert!(reuse.skip.contains("Q8_0/audio/MiniCPM-o-5_5-audio-Q8_0.gguf"), "matching companion in the repo layout is reused");
        assert!(!reuse.skip.contains("vision/MiniCPM-o-5_5-vision-F16.gguf"), "wrong content is never reused");
        assert!(!reuse.skip.contains("token2wav-gguf/encoder.gguf"));
        assert_eq!(reuse.reused_files, 2);
        assert_eq!(reuse.missing_files, 2);
    }

    #[tokio::test]
    async fn execute_plan_runs_in_order_and_stops_on_error() {
        let d = tempfile::tempdir().unwrap();
        let app = Arc::new(App::for_test(d.path()));
        let handle = crate::real::live::tests::real_handle(&app).await;
        let events = Arc::new(Mutex::new(Vec::new()));
        let snapshots = Arc::new(Mutex::new(Vec::new()));
        let (rep, ctl) = test_reporter("t-order", events.clone(), snapshots.clone());
        rep.prepare_running();
        let plan = empty_plan(vec!["engine", "model", "configure"], vec![("engine", 10), ("model", 10), ("configure", 1)]);
        rep.set_plan(&plan);
        let state = FakeState::new();
        let ops: Arc<dyn SetupOps> = Arc::new(FakeOps(state.clone()));
        let out = execute_plan(&app, &handle, "t-order", ctl, plan, ops, rep).await;
        assert_eq!(out["state"], "done");
        assert_eq!(*state.calls.lock().unwrap(), vec!["engine", "model", "configure"]);
        let events = events.lock().unwrap().clone();
        let kinds: Vec<&str> = events.iter().filter(|e| e["state"].as_str() == Some("running")).filter_map(|e| e["step"].as_str()).collect();
        assert!(kinds.windows(2).any(|w| w == ["engine", "model"]), "engine runs before model: {kinds:?}");
        assert!(kinds.windows(2).any(|w| w == ["model", "configure"]));
        assert!(events.last().is_some_and(|e| e["state"] == "done" && e["pct"] == 1.0));

        // An engine error stops before model/pi; a Pi error is non-blocking.
        let events_fail = Arc::new(Mutex::new(Vec::new()));
        let snapshots_fail = Arc::new(Mutex::new(Vec::new()));
        let mut state = FakeState::new();
        {
            let st = Arc::get_mut(&mut state).unwrap();
            st.fail = Some("engine");
        }
        let (rep, ctl) = test_reporter("t-fail", events_fail.clone(), snapshots_fail.clone());
        rep.prepare_running();
        let plan = empty_plan(vec!["engine", "model", "pi", "configure"], vec![("engine", 10), ("model", 10), ("pi", 5), ("configure", 1)]);
        rep.set_plan(&plan);
        let ops: Arc<dyn SetupOps> = Arc::new(FakeOps(state.clone()));
        let out = execute_plan(&app, &handle, "t-fail", ctl, plan, ops, rep).await;
        assert_eq!(out["state"], "failed");
        assert_eq!(out["error"]["code"], "live_setup_model_failed");
        assert_eq!(*state.calls.lock().unwrap(), vec!["engine"]);

        let events_pi = Arc::new(Mutex::new(Vec::new()));
        let snapshots_pi = Arc::new(Mutex::new(Vec::new()));
        let mut state = FakeState::new();
        {
            let st = Arc::get_mut(&mut state).unwrap();
            st.pi_fail = true;
        }
        let (rep, ctl) = test_reporter("t-pi", events_pi.clone(), snapshots_pi.clone());
        rep.prepare_running();
        let plan = empty_plan(vec!["engine", "model", "pi", "configure"], vec![("engine", 10), ("model", 10), ("pi", 5), ("configure", 1)]);
        rep.set_plan(&plan);
        let ops: Arc<dyn SetupOps> = Arc::new(FakeOps(state.clone()));
        let out = execute_plan(&app, &handle, "t-pi", ctl, plan, ops, rep).await;
        assert_eq!(out["state"], "done", "a Pi failure does not block talking");
        assert_eq!(out["pi_failed"], true);
        assert_eq!(out["pi_error"]["code"], "live_setup_pi_failed");
        assert_eq!(*state.calls.lock().unwrap(), vec!["engine", "model", "pi", "configure"]);
        let _ = handle;
    }

    #[tokio::test]
    async fn cancel_stops_the_task_and_a_second_plan_skips_reused_files() {
        let d = tempfile::tempdir().unwrap();
        let app = Arc::new(App::for_test(d.path()));
        let handle = crate::real::live::tests::real_handle(&app).await;
        let events = Arc::new(Mutex::new(Vec::new()));
        let snapshots = Arc::new(Mutex::new(Vec::new()));
        let mut state = FakeState::new();
        {
            let st = Arc::get_mut(&mut state).unwrap();
            st.cancel_at = Some("model");
        }

        // First run: cancelled during model -> pi and configure never run; partial files would be kept by the downloader.
        let (rep, ctl) = test_reporter("t-cancel", events.clone(), snapshots.clone());
        rep.prepare_running();
        let plan = empty_plan(vec!["engine", "model", "pi", "configure"], vec![("engine", 10), ("model", 10), ("pi", 5), ("configure", 1)]);
        rep.set_plan(&plan);
        let ops: Arc<dyn SetupOps> = Arc::new(FakeOps(state.clone()));
        let out = execute_plan(&app, &handle, "t-cancel", ctl.clone(), plan, ops, rep).await;
        assert_eq!(out["state"], "cancelled");
        assert_eq!(*state.calls.lock().unwrap(), vec!["engine", "model"]);
        let done = state.done.lock().unwrap().clone();
        assert!(done.contains("engine") && !done.contains("model") && !done.contains("configure"));

        // A second run (resume) rebuilds the plan and skips pieces already complete on disk; only the rest runs.
        let steps = steps_for(false, true, true, false);
        let plan2 = empty_plan(steps.clone(), vec![("model", 10), ("pi", 5), ("configure", 1)]);
        let (rep2, ctl2) = test_reporter("t-resume", events.clone(), snapshots.clone());
        rep2.prepare_running();
        rep2.set_plan(&plan2);
        let state2 = FakeState::new();
        let ops2: Arc<dyn SetupOps> = Arc::new(FakeOps(state2.clone()));
        let out2 = execute_plan(&app, &handle, "t-resume", ctl2, plan2, ops2, rep2).await;
        assert_eq!(out2["state"], "done");
        assert_eq!(*state2.calls.lock().unwrap(), vec!["model", "pi", "configure"]);
        let _ = handle;
    }
    #[test]
    fn reporter_remembers_the_requested_and_planned_tier_across_cancel_and_reload() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let snapshots = Arc::new(Mutex::new(Vec::new()));
        let (rep, _ctl) = test_reporter("t-tier", events, snapshots);
        rep.set_requested_tier(Some("Q3_K_M"));
        rep.prepare_running();
        assert_eq!(rep.snapshot()["tier"], "Q3_K_M");
        let mut plan = empty_plan(vec!["model", "configure"], vec![("model", 10), ("configure", 1)]);
        plan.model.tier_id = "Q4_K_S".into();
        rep.set_plan(&plan);
        assert_eq!(rep.snapshot()["tier"], "Q4_K_S");
        rep.finish("cancelled", None, None);
        assert_eq!(rep.snapshot()["tier"], "Q4_K_S", "the resume snapshot keeps the chosen tier");
    }

    #[test]
    fn partial_local_folder_files_are_reused_and_linked_into_the_library() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("lib");
        let dir = root.join("models/SC117/MiniCPM-o-5_5-FIT-GGUF/rev");
        let extra = d.path().join("configured");
        std::fs::create_dir_all(extra.join("audio")).unwrap();
        let main = b"main-model-bytes";
        let audio = b"audio-companion-bytes";
        let main_sha = plinth_core::hash::sha256_bytes(main);
        let audio_sha = plinth_core::hash::sha256_bytes(audio);
        std::fs::write(extra.join("MiniCPM-o-5_5-FIT-Q4_K_S.gguf"), main).unwrap();
        std::fs::write(extra.join("audio/MiniCPM-o-5_5-audio-F16.gguf"), audio).unwrap();
        // Corrupt same-size targets already in the library must be replaced by the verified copies.
        std::fs::create_dir_all(dir.join("audio")).unwrap();
        std::fs::write(dir.join("MiniCPM-o-5_5-FIT-Q4_K_S.gguf"), vec![b'x'; main.len()]).unwrap();
        std::fs::write(dir.join("audio/MiniCPM-o-5_5-audio-F16.gguf"), vec![b'y'; audio.len()]).unwrap();
        let plan = model::LiveModelPlan {
            repo: engine::FIT_MODEL_REPO.into(),
            revision: engine::FIT_MODEL_REVISION.into(),
            source: "huggingface".into(),
            files: vec![
                ("MiniCPM-o-5_5-FIT-Q4_K_S.gguf".into(), main.len() as u64, Some(main_sha)),
                ("audio/MiniCPM-o-5_5-audio-F16.gguf".into(), audio.len() as u64, Some(audio_sha)),
                ("vision/MiniCPM-o-5_5-vision-F16.gguf".into(), 10, Some("ab".repeat(32))),
            ],
            total_bytes: (main.len() + audio.len() + 10) as u64,
            main_file: "MiniCPM-o-5_5-FIT-Q4_K_S.gguf".into(),
            record_key: None,
            stage_prefix: None,
            variant: engine::ModelVariant::Original,
            companion_source: None,
        };
        let reuse = model::reuse_existing_with_dirs(&root, &dir, std::slice::from_ref(&extra), &plan);
        assert!(reuse.skip.contains("MiniCPM-o-5_5-FIT-Q4_K_S.gguf"));
        assert!(reuse.skip.contains("audio/MiniCPM-o-5_5-audio-F16.gguf"));
        assert_eq!(reuse.missing_files, 1);
        assert_eq!(std::fs::read(dir.join("MiniCPM-o-5_5-FIT-Q4_K_S.gguf")).unwrap(), main, "a corrupt main target is replaced by the verified copy");
        assert_eq!(std::fs::read(dir.join("audio/MiniCPM-o-5_5-audio-F16.gguf")).unwrap(), audio, "a corrupt companion target is replaced by the verified copy");
        assert!(model::prefer_f16_companions(&extra));
    }

    #[test]
    fn voice_disk_needed_subtracts_preallocated_part_files() {
        let preset = voices::find_voice("qingling").unwrap();
        let d = tempfile::tempdir().unwrap();
        let downloads = d.path().join("downloads");
        std::fs::create_dir_all(&downloads).unwrap();
        assert_eq!(voice_disk_needed(preset, &HashSet::new(), &downloads, None), voices::total_bytes(preset));
        let first = preset.files[0];
        let repo_file = format!("{}/{}", preset.id, first.name);
        let (part, _) = plinth_runtime::download::state::part_paths(&downloads, voices::VOICE_REPO, voices::VOICE_REPO_REVISION, &repo_file);
        std::fs::File::create(&part).unwrap().set_len(first.bytes).unwrap();
        assert_eq!(
            voice_disk_needed(preset, &HashSet::new(), &downloads, None),
            voices::total_bytes(preset) - first.bytes,
            "an already preallocated .part needs no new allocation"
        );
    }

    #[tokio::test]
    async fn configure_picks_the_planned_model_over_an_old_selection_and_an_incomplete_engine_root() {
        let d = tempfile::tempdir().unwrap();
        let app = Arc::new(App::for_test(d.path()));
        let lib = d.path().join("library");
        let other_lib = d.path().join("other-library");
        std::fs::create_dir_all(&other_lib).unwrap();
        app.settings.lock().unwrap().active_library = Some(other_lib.clone());
        let engine_dir = d.path().join("engine");
        std::fs::create_dir_all(&engine_dir).unwrap();
        std::fs::write(engine_dir.join("llama-omni-server.exe"), b"fake").unwrap();
        std::fs::write(engine_dir.join("strata-poly.exe"), b"fake").unwrap();
        // An incomplete FIT model under the engine root wins locate_model before the fallback.
        let engine_models = engine_dir.join("models");
        std::fs::create_dir_all(&engine_models).unwrap();
        std::fs::write(engine_models.join("MiniCPM-o-5_5-FIT-Q5_K_M.gguf"), b"engine-root-fake").unwrap();
        // The library holds the complete planned tier plus an older selected tier.
        let rev = engine::FIT_MODEL_REVISION;
        let target = lib.join("models").join("SC117").join("MiniCPM-o-5_5-FIT-GGUF").join(rev);
        std::fs::create_dir_all(&target).unwrap();
        let main_file = engine::FIT_MODEL_FILE;
        std::fs::write(target.join(main_file), b"planned-main").unwrap();
        std::fs::write(target.join("MiniCPM-o-5_5-FIT-Q3_K_M.gguf"), b"old-tier").unwrap();
        for rel in engine::MODEL_COMPONENTS {
            let p = target.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, b"companion").unwrap();
        }
        {
            let mut ui = app.ui.lock().unwrap();
            ui["live_engine_dir"] = json!(engine_dir.display().to_string());
            ui[engine::SELECTED_MODEL_KEY] = json!("MiniCPM-o-5_5-FIT-Q3_K_M.gguf");
        }
        let handle = crate::real::live::tests::real_handle(&app).await;
        let mut plan = empty_plan(vec!["configure"], vec![("configure", 1)]);
        plan.root = lib.clone();
        plan.model = ModelSetup {
            needed: false,
            plan: Some(model::LiveModelPlan {
                repo: engine::FIT_MODEL_REPO.into(),
                revision: rev.into(),
                source: "huggingface".into(),
                files: vec![(main_file.into(), 13, Some("ab".repeat(32)))],
                total_bytes: 13,
                main_file: main_file.into(),
                record_key: None,
                stage_prefix: None,
                variant: engine::ModelVariant::Original,
                companion_source: None,
            }),
            dir: target.clone(),
            skip: HashSet::new(),
            bytes: 0,
            fetch_bytes: 0,
            disk_bytes: 0,
            reused_files: 0,
            tier_id: "Q4_K_S".into(),
        };
        configure_live(&app, &handle, &plan).await.expect("configure succeeds with the verified library model");
        let ui = app.ui.lock().unwrap().clone();
        assert_eq!(ui[engine::SELECTED_MODEL_KEY], json!(main_file), "the planned tier is remembered over the old selection");
        assert_eq!(ui["live_model_dir"], json!(target.display().to_string()), "the verified library folder wins over the incomplete engine-root model");
        assert!(model_installed_at(&app, &lib), "the configured Live model is ready");
        assert!(!other_lib.join("models").exists(), "configuration used the planned library root, not the active library that changed meanwhile");
        assert!(!lib.join("models/local").exists());
    }

    #[tokio::test]
    async fn configure_keeps_a_model_variant_switched_while_setup_runs() {
        let d = tempfile::tempdir().unwrap();
        let app = Arc::new(App::for_test(d.path()));
        let lib = d.path().join("library");
        let engine_dir = d.path().join("engine");
        std::fs::create_dir_all(&engine_dir).unwrap();
        std::fs::write(engine_dir.join("llama-omni-server.exe"), b"fake").unwrap();
        let rev = engine::FIT_MODEL_REVISION;
        let target = lib.join("models").join("SC117").join("MiniCPM-o-5_5-FIT-GGUF").join(rev);
        std::fs::create_dir_all(&target).unwrap();
        let main_file = engine::FIT_MODEL_FILE;
        std::fs::write(target.join(main_file), b"planned-main").unwrap();
        for rel in engine::MODEL_COMPONENTS {
            let p = target.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, b"companion").unwrap();
        }
        {
            let mut ui = app.ui.lock().unwrap();
            ui["live_engine_dir"] = json!(engine_dir.display().to_string());
            ui[engine::SELECTED_MODEL_VARIANT_KEY] = json!("abliterated");
        }
        let handle = crate::real::live::tests::real_handle(&app).await;
        let mut plan = empty_plan(vec!["configure"], vec![("configure", 1)]);
        plan.root = lib.clone();
        plan.variant = engine::ModelVariant::Original;
        plan.model = ModelSetup {
            needed: false,
            plan: Some(model::LiveModelPlan {
                repo: engine::FIT_MODEL_REPO.into(),
                revision: rev.into(),
                source: "huggingface".into(),
                files: vec![(main_file.into(), 13, Some("ab".repeat(32)))],
                total_bytes: 13,
                main_file: main_file.into(),
                record_key: None,
                stage_prefix: None,
                variant: engine::ModelVariant::Original,
                companion_source: None,
            }),
            dir: target.clone(),
            skip: HashSet::new(),
            bytes: 0,
            fetch_bytes: 0,
            disk_bytes: 0,
            reused_files: 0,
            tier_id: "Q4_K_S".into(),
        };
        configure_live(&app, &handle, &plan).await.expect("configure finishes the planned original model");
        assert_eq!(engine::selected_model_variant(&app), engine::ModelVariant::Abliterated, "the newer explicit choice is not reversed");
        let ui = app.ui.lock().unwrap().clone();
        assert_eq!(ui[engine::SELECTED_MODEL_KEY], json!(main_file), "the planned original tier is remembered for Original");
        assert!(ui.get("live_model_dir").is_none(), "a folder preference for the other variant is not forced");
    }

    #[test]
    fn staging_verifies_an_existing_companion_and_replaces_a_corrupt_one() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("rev");
        let raw = "Q8_0/vision/MiniCPM-o-5_5-vision-Q8_0.gguf";
        let rel = "vision/MiniCPM-o-5_5-vision-Q8_0.gguf";
        std::fs::create_dir_all(dir.join(raw).parent().unwrap()).unwrap();
        let good = b"verified-companion-bytes";
        std::fs::write(dir.join(raw), good).unwrap();
        std::fs::create_dir_all(dir.join(rel).parent().unwrap()).unwrap();
        std::fs::write(dir.join(rel), b"corrupt").unwrap();
        let sha = plinth_core::hash::sha256_bytes(good);
        let files = vec![(raw.to_string(), good.len() as u64, Some(sha))];
        model::stage_companions(&dir, "Q8_0/", &files, "MiniCPM-o-5_5-FIT-Q4_K_S.gguf").unwrap();
        assert_eq!(std::fs::read(dir.join(rel)).unwrap(), good, "a corrupt staged companion is replaced from verified bytes");
        // A verified staged file is kept as it is.
        std::fs::write(dir.join(rel), good).unwrap();
        model::stage_companions(&dir, "Q8_0/", &files, "MiniCPM-o-5_5-FIT-Q4_K_S.gguf").unwrap();
        assert_eq!(std::fs::read(dir.join(rel)).unwrap(), good);
    }

    #[test]
    fn model_step_stays_when_reuse_rejects_a_corrupt_companion() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("lib");
        let dir = model::model_dir_for_repo(&root, engine::FIT_MODEL_REPO, engine::FIT_MODEL_REVISION);
        let extra = d.path().join("configured");
        std::fs::create_dir_all(&extra).unwrap();
        let main = b"main-from-configured-folder";
        std::fs::write(extra.join(engine::FIT_MODEL_FILE), main).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        let mut files = vec![(engine::FIT_MODEL_FILE.to_string(), main.len() as u64, Some(plinth_core::hash::sha256_bytes(main)))];
        for rel in engine::MODEL_COMPONENTS {
            let p = dir.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, b"corrupt").unwrap();
            files.push(((*rel).to_string(), 100, Some("ab".repeat(32))));
        }
        let plan = model::LiveModelPlan {
            repo: engine::FIT_MODEL_REPO.into(),
            revision: engine::FIT_MODEL_REVISION.into(),
            source: "huggingface".into(),
            total_bytes: files.iter().map(|f| f.1).sum(),
            files,
            main_file: engine::FIT_MODEL_FILE.into(),
            record_key: None,
            stage_prefix: None,
            variant: engine::ModelVariant::Original,
            companion_source: None,
        };
        let reuse = model::reuse_existing_with_dirs(&root, &dir, std::slice::from_ref(&extra), &plan);
        assert!(reuse.skip.contains(engine::FIT_MODEL_FILE), "the verified main file is reused");
        assert!(reuse.missing_files > 0, "the corrupt companions are not reused");
        assert!(model::finished_dir(&dir, engine::FIT_MODEL_FILE).is_some(), "the old presence-only check would call the folder complete");
        assert!(!model_complete(&root, &reuse, &dir, &plan), "setup must keep the model download/repair step");
    }

    #[test]
    fn model_step_stays_when_every_repo_file_is_reused_but_a_staged_companion_is_corrupt() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("lib");
        let dir = model::model_dir_for_repo(&root, engine::FIT_MODEL_REPO, engine::FIT_MODEL_REVISION);
        let extra = d.path().join("configured");
        std::fs::create_dir_all(&extra).unwrap();
        let main = b"main-from-configured-folder";
        std::fs::write(extra.join(engine::FIT_MODEL_FILE), main).unwrap();
        // Every repository-layout file is valid under Q8_0/ in the library; the main file is only in
        // the configured folder and is linked into the library by reuse.
        let mut files = vec![(engine::FIT_MODEL_FILE.to_string(), main.len() as u64, Some(plinth_core::hash::sha256_bytes(main)))];
        for repo_path in engine::COMPANIONS_Q8.iter().copied().filter(|p| p.ends_with(".gguf")) {
            let good = format!("verified-{repo_path}").into_bytes();
            let sha = plinth_core::hash::sha256_bytes(&good);
            let rel = repo_path.strip_prefix(engine::Q8_PREFIX).unwrap();
            let staged_path = dir.join(rel);
            std::fs::create_dir_all(staged_path.parent().unwrap()).unwrap();
            std::fs::create_dir_all(dir.join(repo_path).parent().unwrap()).unwrap();
            std::fs::write(dir.join(repo_path), &good).unwrap();
            // The engine-facing staged destination is present but corrupt (wrong bytes, same size).
            std::fs::write(&staged_path, vec![b'x'; good.len()]).unwrap();
            files.push((repo_path.to_string(), good.len() as u64, Some(sha)));
        }
        let plan = model::LiveModelPlan {
            repo: engine::FIT_MODEL_REPO.into(),
            revision: engine::FIT_MODEL_REVISION.into(),
            source: "huggingface".into(),
            total_bytes: files.iter().map(|f| f.1).sum(),
            files,
            main_file: engine::FIT_MODEL_FILE.into(),
            record_key: None,
            stage_prefix: Some(engine::Q8_PREFIX.into()),
            variant: engine::ModelVariant::Original,
            companion_source: None,
        };
        let reuse = model::reuse_existing_with_dirs(&root, &dir, std::slice::from_ref(&extra), &plan);
        assert_eq!(reuse.missing_files, 0, "every repository-layout file is reused or linked from the configured folder");
        assert!(model::finished_dir(&dir, engine::FIT_MODEL_FILE).is_some(), "presence alone finds a finished folder");
        assert!(!model_complete(&root, &reuse, &dir, &plan), "a corrupt staged companion keeps the model step for repair");
        let corr_vision = dir.join("vision/MiniCPM-o-5_5-vision-Q8_0.gguf");
        assert_ne!(std::fs::read(&corr_vision).unwrap(), std::fs::read(dir.join("Q8_0/vision/MiniCPM-o-5_5-vision-Q8_0.gguf")).unwrap());
        model::stage_companions(&dir, engine::Q8_PREFIX, &plan.files, &plan.main_file).unwrap();
        assert_eq!(std::fs::read(&corr_vision).unwrap(), std::fs::read(dir.join("Q8_0/vision/MiniCPM-o-5_5-vision-Q8_0.gguf")).unwrap(), "staging replaces the corrupt staged companion from the verified source");
        assert!(model_complete(&root, &reuse, &dir, &plan), "after staging repairs the destination the reused model is complete");
    }

    fn empty_hw() -> HardwareProfile {
        HardwareProfile {
            cpu: None,
            memory: None,
            gpus: vec![],
            cuda_driver_version: None,
            volumes: vec![],
            os: None,
            summary: Default::default(),
            notes: vec![],
            probe_ms: 0,
        }
    }

    fn fake_probe(repo: &str, revision: &str, files: Vec<(String, u64, Option<String>)>) -> plinth_hub::ProbeReport {
        let repo_files: Vec<plinth_hub::repo::RepoFile> = files
            .into_iter()
            .map(|(path, size, sha256)| plinth_hub::repo::RepoFile { path, size, sha256 })
            .collect();
        let total_bytes = repo_files.iter().map(|f| f.size).sum();
        plinth_hub::ProbeReport {
            schema: 1,
            label: "estimate",
            repo: repo.into(),
            revision: revision.into(),
            source: plinth_hub::RepoSource::HuggingFace,
            resolved_sha: None,
            endpoint: "http://127.0.0.1:9".into(),
            kind: plinth_hub::probe::RepoKind::Gguf,
            info: Default::default(),
            file_count: repo_files.len(),
            total_bytes,
            model: None,
            variants: vec![],
            recommended_variant: None,
            recommendation: None,
            compat: vec![],
            mmproj: vec![],
            other_gguf: vec![],
            native_packs: vec![],
            repo_files,
            safetensors: None,
            config_files: Default::default(),
            header: None,
            hardware: plinth_hub::Hardware::new(16.0, 32.0),
            llama_cpp_tag: "b12971".into(),
            usage: Default::default(),
            notes: vec![],
            plan_at: None,
            shape: None,
            profile: None,
        }
    }

    fn probe_cache_key(repo: &str, revision: &str) -> String {
        if revision == "main" {
            format!("{}#auto", repo.to_ascii_lowercase())
        } else {
            format!("{}@{}#auto", repo.to_ascii_lowercase(), revision)
        }
    }

    /// Seeds the two FIT repository listings (no network) with the real pinned main-model and
    /// companion sizes; local fixture companions are sparse files with the same pinned size and a
    /// recorded digest, so reuse and summary checks stay instant and write no gigabytes.
    fn seed_fit_probes(app: &Arc<App>) {
        let mut fit_files = vec![(
            engine::FIT_MODEL_FILE.to_string(),
            18_391_250_208u64,
            Some("11".repeat(32)),
        )];
        for (rel, size, sha) in model::F16_COMPANION_PINS {
            fit_files.push(((*rel).to_string(), *size, Some((*sha).to_string())));
        }
        let fit = fake_probe(engine::FIT_MODEL_REPO, engine::FIT_MODEL_REVISION, fit_files);
        let q4 = engine::fit_tier("Q4_K_S").unwrap();
        let abl = fake_probe(
            engine::ABLITERATED_FIT_MODEL_REPO,
            engine::ABLITERATED_FIT_MODEL_REVISION,
            vec![(
                engine::ABLITERATED_FIT_MODEL_FILE.to_string(),
                q4.abliterated_bytes,
                Some(q4.abliterated_sha256.to_string()),
            )],
        );
        let mut probes = app.probes.lock().unwrap();
        probes.insert(
            probe_cache_key(engine::FIT_MODEL_REPO, engine::FIT_MODEL_REVISION),
            (Instant::now(), Arc::new(fit), 0),
        );
        probes.insert(
            probe_cache_key(engine::ABLITERATED_FIT_MODEL_REPO, engine::ABLITERATED_FIT_MODEL_REVISION),
            (Instant::now(), Arc::new(abl), 0),
        );
    }

    fn sparse_file(path: &Path, size: u64) {
        let file = std::fs::File::create(path).unwrap();
        #[cfg(windows)]
        {
            drop(file);
            let status = std::process::Command::new("fsutil")
                .args(["sparse", "setflag", &path.display().to_string()])
                .status()
                .expect("fsutil sparse setflag");
            assert!(status.success(), "fsutil sparse setflag failed");
            std::fs::OpenOptions::new().write(true).open(path).unwrap().set_len(size).unwrap();
        }
        #[cfg(not(windows))]
        file.set_len(size).unwrap();
    }

    fn write_fit_companions(dir: &Path, root: &Path) {
        for (rel, size, sha) in model::F16_COMPANION_PINS {
            let p = dir.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            sparse_file(&p, *size);
            let at = plinth_runtime::digests::stat(&p).unwrap();
            plinth_runtime::digests::record_at(root, &p, sha, plinth_runtime::digests::Origin::Local, at).unwrap();
        }
    }

    fn setup_test_app(d: &Path, lib: &Path) -> Arc<App> {
        let app = Arc::new(App::for_test(&d.join("profile")));
        std::fs::create_dir_all(lib).unwrap();
        app.settings.lock().unwrap().active_library = Some(lib.to_path_buf());
        *app.hw.lock().unwrap() = Some(Arc::new(empty_hw()));
        let engine_dir = d.join("engine");
        std::fs::create_dir_all(&engine_dir).unwrap();
        let (server, poly) = if cfg!(windows) {
            ("llama-omni-server.exe", "strata-poly.exe")
        } else {
            ("llama-omni-server", "strata-poly")
        };
        std::fs::write(engine_dir.join(server), b"fake server").unwrap();
        std::fs::write(engine_dir.join(poly), b"fake poly").unwrap();
        app.ui.lock().unwrap()["live_engine_dir"] = json!(engine_dir.display().to_string());
        app
    }

    #[tokio::test]
    async fn abliterated_choice_with_only_the_original_installed_counts_its_missing_main() {
        let d = tempfile::tempdir().unwrap();
        let lib = d.path().join("library");
        let app = setup_test_app(d.path(), &lib);
        let original_dir = d.path().join("original-model");
        std::fs::create_dir_all(&original_dir).unwrap();
        std::fs::write(original_dir.join(engine::LEGACY_FIT_MODEL_FILE), b"fake original main").unwrap();
        write_fit_companions(&original_dir, &lib);
        app.ui.lock().unwrap()["live_model_dir"] = json!(original_dir.display().to_string());
        engine::remember_selected_model_variant(&app, engine::ModelVariant::Abliterated);

        let st = status(&app).await;
        assert_eq!(st["model_variant"], "abliterated");
        assert_eq!(st["model"]["variant"], "abliterated");
        assert_eq!(st["model"]["installed"], false);
        assert_eq!(st["model"]["file"], Value::Null, "the original main file must not be reported as the abliterated file");
        assert_eq!(st["model"]["file_variant"], Value::Null);
        assert_eq!(st["model"]["missing"], json!([engine::ABLITERATED_FIT_MODEL_FILE]));
        assert_eq!(st["setup"]["model"]["main_present"], false);
        assert_eq!(st["setup"]["model"]["main_tier"], Value::Null);
        assert_eq!(st["setup"]["model"]["companions_bytes"], 0, "all nine original F16 companions are reusable");
        assert_eq!(st["setup"]["model"]["bytes"], 18_391_250_208u64, "only the missing abliterated main is left");

        seed_fit_probes(&app);
        let plan = build_plan_with_free_space(&app, Some("Q4_K_S"), Some(u64::MAX)).await.expect("plan without network");
        assert_eq!(plan.variant, engine::ModelVariant::Abliterated);
        let model_plan = plan.model.plan.as_ref().expect("model plan");
        assert_eq!(model_plan.main_file, engine::ABLITERATED_FIT_MODEL_FILE);
        assert_eq!(plan.model.reused_files, 9);
        assert_eq!(plan.model.skip.len(), 9);
        assert!(!plan.model.skip.contains(&model_plan.main_file));
        assert_eq!(plan.model.bytes, 18_391_250_208u64);
        assert_eq!(plan.model.fetch_bytes, 18_391_250_208u64);
        assert!(plan.model.plan.as_ref().unwrap().files[1..].iter().all(|(p, _, _)| plan.model.skip.contains(p)));
    }

    #[tokio::test]
    async fn original_choice_with_only_the_abliterated_installed_does_not_substitute_it() {
        let d = tempfile::tempdir().unwrap();
        let lib = d.path().join("library");
        let app = setup_test_app(d.path(), &lib);
        let abl_dir = model::model_dir_for_repo(
            &lib,
            engine::ABLITERATED_FIT_MODEL_REPO,
            engine::ABLITERATED_FIT_MODEL_REVISION,
        );
        std::fs::create_dir_all(&abl_dir).unwrap();
        std::fs::write(abl_dir.join(engine::ABLITERATED_FIT_MODEL_FILE), b"fake abliterated main").unwrap();
        write_fit_companions(&abl_dir, &lib);
        engine::remember_selected_model_variant(&app, engine::ModelVariant::Original);

        let st = status(&app).await;
        assert_eq!(st["model_variant"], "original");
        assert_eq!(st["model"]["variant"], "original");
        assert_eq!(st["model"]["installed"], false);
        assert_eq!(st["model"]["file"], Value::Null, "the abliterated main file must not satisfy the original choice");
        assert_eq!(st["model"]["file_variant"], Value::Null);
        assert!(st["model"]["missing"].as_array().unwrap().iter().any(|x| x == engine::FIT_MODEL_FILE));
        assert_eq!(st["setup"]["model"]["main_present"], false);
        assert_eq!(st["setup"]["model"]["companions_bytes"], 0, "the abliterated folder's F16 companions are reusable");
        assert_eq!(st["setup"]["model"]["bytes"], 18_391_250_208u64);

        seed_fit_probes(&app);
        let plan = build_plan_with_free_space(&app, Some("Q4_K_S"), Some(u64::MAX)).await.expect("plan without network");
        assert_eq!(plan.variant, engine::ModelVariant::Original);
        let model_plan = plan.model.plan.as_ref().expect("model plan");
        assert_eq!(model_plan.main_file, engine::FIT_MODEL_FILE);
        assert_eq!(plan.model.reused_files, 9);
        assert_eq!(plan.model.skip.len(), 9);
        assert!(!plan.model.skip.contains(&model_plan.main_file));
        assert_eq!(plan.model.bytes, 18_391_250_208u64);
        assert_eq!(plan.model.fetch_bytes, 18_391_250_208u64);
        assert!(abl_dir.join(engine::ABLITERATED_FIT_MODEL_FILE).is_file(), "reuse never moves or deletes the abliterated model");
    }

    #[tokio::test]
    async fn both_variants_installed_select_their_own_main_file_and_need_no_download() {
        let d = tempfile::tempdir().unwrap();
        let lib = d.path().join("library");
        let app = setup_test_app(d.path(), &lib);
        let fit_dir = model::model_dir_for_repo(&lib, engine::FIT_MODEL_REPO, engine::FIT_MODEL_REVISION);
        std::fs::create_dir_all(&fit_dir).unwrap();
        std::fs::write(fit_dir.join(engine::FIT_MODEL_FILE), b"fake original main").unwrap();
        write_fit_companions(&fit_dir, &lib);
        let abl_dir = model::model_dir_for_repo(
            &lib,
            engine::ABLITERATED_FIT_MODEL_REPO,
            engine::ABLITERATED_FIT_MODEL_REVISION,
        );
        std::fs::create_dir_all(&abl_dir).unwrap();
        std::fs::write(abl_dir.join(engine::ABLITERATED_FIT_MODEL_FILE), b"fake abliterated main").unwrap();
        write_fit_companions(&abl_dir, &lib);

        engine::remember_selected_model_variant(&app, engine::ModelVariant::Original);
        let st = status(&app).await;
        assert_eq!(st["model"]["installed"], true);
        assert_eq!(st["model"]["file"], engine::FIT_MODEL_FILE);
        assert_eq!(st["setup"]["model"]["main_tier"], "Q4_K_S");
        assert_eq!(st["setup"]["model"]["bytes"], 0);

        engine::remember_selected_model_variant(&app, engine::ModelVariant::Abliterated);
        let st = status(&app).await;
        assert_eq!(st["model"]["installed"], true);
        assert_eq!(st["model"]["file"], engine::ABLITERATED_FIT_MODEL_FILE);
        assert_eq!(st["model"]["file_variant"], "abliterated");
        assert_eq!(st["setup"]["model"]["bytes"], 0);
    }

    #[tokio::test]
    async fn configure_after_abliterated_setup_keeps_the_abliterated_main_over_the_old_original_folder() {
        let d = tempfile::tempdir().unwrap();
        let lib = d.path().join("library");
        let app = setup_test_app(d.path(), &lib);
        let original_dir = d.path().join("original-model");
        std::fs::create_dir_all(&original_dir).unwrap();
        std::fs::write(original_dir.join(engine::LEGACY_FIT_MODEL_FILE), b"fake original main").unwrap();
        write_fit_companions(&original_dir, &lib);
        app.ui.lock().unwrap()["live_model_dir"] = json!(original_dir.display().to_string());
        engine::remember_selected_model_variant(&app, engine::ModelVariant::Abliterated);
        seed_fit_probes(&app);
        let plan = build_plan_with_free_space(&app, Some("Q4_K_S"), Some(u64::MAX)).await.expect("plan without network");
        std::fs::write(plan.model.dir.join(engine::ABLITERATED_FIT_MODEL_FILE), b"fake abliterated main").unwrap();
        let handle = crate::real::live::tests::real_handle(&app).await;
        configure_live(&app, &handle, &plan).await.expect("configure finishes the abliterated setup");
        let st = status(&app).await;
        assert_eq!(st["model_variant"], "abliterated");
        assert_eq!(st["model"]["installed"], true);
        assert_eq!(st["model"]["file"], engine::ABLITERATED_FIT_MODEL_FILE);
        assert_eq!(st["model"]["file_variant"], "abliterated");
        assert_eq!(st["model"]["source"], "library");
        assert!(original_dir.join(engine::LEGACY_FIT_MODEL_FILE).is_file(), "the original model is left on disk");
    }

    #[tokio::test]
    async fn summary_does_not_count_a_wrong_sized_companion_as_reusable() {
        let d = tempfile::tempdir().unwrap();
        let lib = d.path().join("library");
        let app = setup_test_app(d.path(), &lib);
        let original_dir = d.path().join("original-model");
        std::fs::create_dir_all(&original_dir).unwrap();
        std::fs::write(original_dir.join(engine::LEGACY_FIT_MODEL_FILE), b"fake original main").unwrap();
        write_fit_companions(&original_dir, &lib);
        let (rel, size, _) = model::F16_COMPANION_PINS[0];
        std::fs::write(original_dir.join(rel), b"short").unwrap();
        app.ui.lock().unwrap()["live_model_dir"] = json!(original_dir.display().to_string());
        engine::remember_selected_model_variant(&app, engine::ModelVariant::Abliterated);
        let st = status(&app).await;
        assert_eq!(st["setup"]["model"]["companions_bytes"], size);
        assert_eq!(st["setup"]["model"]["bytes"], 18_391_250_208u64 + size);
        assert_eq!(st["setup"]["model"]["approx"], true);
    }

    #[tokio::test]
    async fn fresh_profile_counts_missing_main_and_companions() {
        let d = tempfile::tempdir().unwrap();
        let lib = d.path().join("library");
        let app = setup_test_app(d.path(), &lib);
        let st = status(&app).await;
        assert_eq!(st["model_variant"], "original");
        assert_eq!(st["setup"]["model"]["main_present"], false);
        assert_eq!(st["setup"]["model"]["companions_bytes"], 2_246_150_464u64);
        assert_eq!(st["setup"]["model"]["bytes"], 18_391_250_208u64 + 2_246_150_464u64);
        assert_eq!(st["setup"]["model"]["approx"], true);
    }
}
