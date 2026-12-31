//! Opt-in, external Strata installation rows. Older readers ignore dot-prefixed
//! rows; current engine discovery validates the out-of-package record against
//! the two installed packages before listing it. Package operations, activation
//! and verified reopen still require the signed snapshot; only the production
//! updater for this library can supply it to the public entry points.
use super::{installed_record, EngineJson, ENGINE_JSON};
use crate::{
    engine_manifest::TrustedManifest,
    library::{utc_iso, Library},
    strata::{
        package_host::{current_sequence as current, install_lock, plain_path, VerifiedPackageHost},
        package_policy::SignedPackagePolicy,
        packages::{manifest_aliases, Activation, Asset, FileEntry, Key, Kind, Store},
    },
    types::{Backend, EngineId, InstallMode, InstalledBuild},
    update::Updater,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Result, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};

// Hidden from ordinary version/backend discovery, including older readers.
pub(crate) const PREFIX: &str = ".strata-pair-";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Pair {
    engine: Key,
    control: Key,
    sources: String,
    files: BTreeMap<String, String>,
}

fn directory(engine: &Key, control: &Key) -> String {
    let keys = format!("{}\0{}", engine.directory(), control.directory());
    format!("{PREFIX}{}", plinth_core::hash::sha256_bytes(keys.as_bytes()))
}

impl Pair {
    pub(super) fn directory(&self) -> String {
        directory(&self.engine, &self.control)
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn identity(path: &Path) -> Result<String> {
    plain_path(path)?;
    if !path.is_file() {
        return Err(invalid("missing paired installation file"));
    }
    plinth_runtime::filelock::identity_of(path)
        .map(|id| id.token())
        .map_err(|_| invalid("cannot identify paired installation file"))
}

fn text(path: &Path) -> Result<String> {
    path.to_str().map(str::to_owned).ok_or_else(|| invalid("unrepresentable installation path"))
}

fn control(a: &Activation) -> Result<&crate::strata::packages::Installed> {
    a.control.as_ref().ok_or_else(|| invalid("explicit Strata Control required"))
}

// Call only after Store::assess has reopened both canonical roots, including
// their archive proofs. Do not follow any path supplied by an engine.json.
fn record(a: &Activation, backend: Backend, created_at: String) -> Result<EngineJson> {
    let engine = &a.package;
    let ctl = control(a)?;
    let windows = engine.key.track.platform.as_deref() == Some("windows-x86_64");
    let python = ctl.root.join(if windows { "python/python.exe" } else { "python/bin/python" });
    let exe = engine.root.join(&engine.entry);
    let metadata = crate::control::release_json_path(&ctl.root);
    let mut components = BTreeMap::from([
        ("python".into(), text(&python)?),
        ("control_dir".into(), text(&ctl.root)?),
        ("release_json".into(), text(&metadata)?),
    ]);
    let mut files = BTreeMap::new();
    for (role, path) in [
        ("entry", exe.clone()),
        ("manifest", engine.root.join("engine-component.json")),
        ("python", python),
        ("bundle", metadata),
        ("control", ctl.root.join(&ctl.entry)),
        ("server", ctl.root.join("serve/server.py")),
    ] {
        files.insert(role.to_owned(), identity(&path)?);
    }
    if engine.key.track.kind == Kind::Q4Lite {
        let gguf = engine.root.join(if windows { "strata.exe" } else { "strata" });
        files.insert("gguf".into(), identity(&gguf)?);
        components.insert("gguf_exe".into(), text(&gguf)?);
    }
    let sources = serde_json::to_vec(&(&engine.source, &ctl.source))?;
    Ok(EngineJson {
        engine: EngineId::Strata,
        version: engine.key.version.clone(),
        backend,
        commit: None,
        mode: InstallMode::Referenced,
        server_exe: text(&exe)?,
        bin_dir: text(&engine.root)?,
        components,
        imported_from: Some(engine.root.clone()),
        created_at,
        // No ordinary build manifest. Trust comes from both verified archives.
        manifest: Some(false),
        strata_pair: Some(Pair {
            engine: engine.key.clone(),
            control: ctl.key.clone(),
            sources: plinth_core::hash::sha256_bytes(&sources),
            files,
        }),
    })
}

struct Locks {
    // Fields drop in this order: registration, package destinations, host keys.
    _row: File,
    _destinations: [File; 2],
    _keys: [File; 2],
}

fn acquire(store: &Store<'_>, a: &Activation, backend: Backend) -> Result<(Locks, PathBuf)> {
    let engine = &a.package;
    let ctl = control(a)?;
    if !engine.key.track.kind.executable()
        || ctl.key.track.kind != Kind::Control
        || engine.root != store.destination(&engine.key)
        || ctl.root != store.destination(&ctl.key)
        || engine.source.is_none()
        || !ctl.source.as_ref().is_some_and(|asset| {
            asset.source.sha256 == ctl.key.fingerprint && asset.source.sha256 == ctl.key.build_id
        })
        || !engine.aliases.iter().any(|alias| alias == backend.as_str())
    {
        return Err(invalid("expected two exact release destinations and the selected backend"));
    }
    let mut keys = [&engine.key, &ctl.key];
    keys.sort_by_key(|key| key.directory());
    let lib = store.library_root();
    let host = [install_lock(lib, keys[0])?, install_lock(lib, keys[1])?];
    let destinations = [store.lock(&keys[0].directory())?, store.lock(&keys[1].directory())?];
    let name = directory(&engine.key, &ctl.key);
    let row = store.lock(&name)?;
    let dir = Library::new(lib).build_dir(EngineId::Strata, &name);
    plain_path(&dir)?;
    Ok((Locks { _row: row, _destinations: destinations, _keys: host }, dir))
}

fn read(dir: &Path, a: &Activation, backend: Backend) -> Result<(InstalledBuild, String)> {
    let file = dir.join(ENGINE_JSON);
    let id = identity(&file)?;
    if fs::metadata(&file)?.len() > 1024 * 1024 || fs::read_dir(dir)?.count() != 1 {
        return Err(invalid("unexpected Strata pair registration layout"));
    }
    let bytes = fs::read(&file)?;
    let stored: EngineJson = serde_json::from_slice(&bytes)?;
    // A multi-architecture package can be reopened with any backend alias it
    // declares. The persisted locator keeps its creator's backend byte-for-byte;
    // validate that complete row against the stored backend, then return the
    // explicitly requested backend without rewriting the existing record.
    if !a.package.aliases.iter().any(|alias| alias == stored.backend.as_str())
        || !a.package.aliases.iter().any(|alias| alias == backend.as_str())
    {
        return Err(invalid("Strata pair registration uses an undeclared backend"));
    }
    let persisted = record(a, stored.backend, stored.created_at.clone())?;
    if bytes != serde_json::to_vec_pretty(&persisted)? || identity(&file)? != id {
        return Err(invalid("Strata pair registration changed or belongs to another selection"));
    }
    let expected = record(a, backend, stored.created_at)?;
    let build = installed_record(dir, expected).ok_or_else(|| invalid("missing registered entry"))?;
    Ok((build, format!("{id}:{}", plinth_core::hash::sha256_bytes(&bytes))))
}

const RECEIPT_FILE: &str = "strata-package.json";

fn ensure(condition: bool, message: &str) -> Result<()> {
    if condition {
        Ok(())
    } else {
        Err(invalid(message))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LocalReceipt {
    schema: u32,
    key: Key,
    source: Option<Asset>,
    files: Vec<FileEntry>,
}

fn local_package(lib: &Library, key: &Key) -> Result<(PathBuf, Asset)> {
    let root = lib.engines_dir(EngineId::Strata).join(key.directory());
    plain_path(&root)?;
    ensure(
        fs::symlink_metadata(&root).is_ok_and(|m| m.is_dir()),
        "missing paired package destination",
    )?;
    let path = root.join(RECEIPT_FILE);
    plain_path(&path)?;
    let meta = fs::metadata(&path)?;
    ensure(
        meta.is_file() && meta.len() <= 8 * 1024 * 1024,
        "invalid paired package receipt",
    )?;
    let receipt: LocalReceipt = serde_json::from_slice(&fs::read(&path)?)
        .map_err(|error| invalid(&format!("invalid paired package receipt: {error}")))?;
    ensure(
        receipt.schema == 1 && receipt.key == *key,
        "paired package receipt differs from the registration",
    )?;
    ensure(!receipt.files.is_empty(), "paired package receipt has no file table")?;
    let source = receipt
        .source
        .ok_or_else(|| invalid("paired package receipt has no verified source"))?;
    ensure(
        source.key == *key,
        "paired package source differs from the registration",
    )?;
    ensure(
        !source.source.name.is_empty()
            && !source.source.url.is_empty()
            && source.source.size > 0
            && plinth_core::hash::is_valid_sha256(&source.source.sha256),
        "paired package source is incomplete",
    )?;
    Ok((root, source))
}

/// Hidden out-of-package pair registrations belonging to this library. Older
/// readers still ignore dot-prefixed rows; current discovery validates each row
/// below before returning it as an installed build.
pub(crate) fn registered_dirs(lib: &Library) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = fs::read_dir(lib.engines_dir(EngineId::Strata))
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|entry| {
                    let name = entry.file_name();
                    if !name.to_string_lossy().starts_with(PREFIX) {
                        return None;
                    }
                    let path = entry.path();
                    fs::symlink_metadata(&path)
                        .ok()
                        .filter(|meta| {
                            !crate::reparse::metadata_is_link(&path, meta) && meta.is_dir()
                        })
                        .map(|_| path)
                })
                .collect()
        })
        .unwrap_or_default();
    dirs.sort();
    dirs
}

/// Re-read a pair registration as a local installed build for ordinary engine
/// listing, planning and launch. This does not authorize package operations:
/// package install/update/reopen still require the signed manifest and archive
/// proofs. It checks the exact out-of-package record against the two canonical
/// package receipts, manifest metadata and recorded file identities.
pub(crate) fn installed_registered(dir: &Path) -> Result<InstalledBuild> {
    plain_path(dir)?;
    let name = dir
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| invalid("invalid pair registration name"))?;
    ensure(
        name.starts_with(PREFIX),
        "not a Strata pair registration",
    )?;
    let meta = fs::symlink_metadata(dir)?;
    ensure(
        !crate::reparse::metadata_is_link(dir, &meta) && meta.is_dir(),
        "Strata pair registration is not a plain directory",
    )?;
    let record_path = dir.join(ENGINE_JSON);
    plain_path(&record_path)?;
    let bytes = fs::read(&record_path)
        .map_err(|_| invalid("missing Strata pair registration"))?;
    let j: EngineJson = serde_json::from_slice(&bytes)?;
    let pair = j
        .strata_pair
        .as_ref()
        .ok_or_else(|| invalid("Strata pair registration is missing its locator"))?;
    ensure(
        pair.directory() == name,
        "Strata pair registration belongs to another selection",
    )?;
    let root = dir
        .ancestors()
        .nth(3)
        .ok_or_else(|| invalid("Strata pair registration is outside a library"))?;
    let lib = Library::new(root.to_path_buf());
    ensure(
        lib.engines_dir(EngineId::Strata).join(name) == dir,
        "Strata pair registration is outside this library",
    )?;
    ensure(
        j.engine == EngineId::Strata
            && j.commit.is_none()
            && j.mode == InstallMode::Referenced
            && j.manifest == Some(false)
            && !j.created_at.trim().is_empty(),
        "unexpected Strata pair registration fields",
    )?;
    let engine_key = &pair.engine;
    let control_key = &pair.control;
    ensure(
        engine_key.track.kind.executable()
            && control_key.track.kind == Kind::Control
            && engine_key.track.platform.is_some()
            && engine_key.track.platform == control_key.track.platform,
        "Strata pair registration does not name an executable package and its Control",
    )?;
    ensure(
        j.version == engine_key.version,
        "Strata pair version differs from its engine package",
    )?;
    let (engine_root, engine_source) = local_package(&lib, engine_key)?;
    let (control_root, control_source) = local_package(&lib, control_key)?;
    ensure(
        engine_root != control_root,
        "Strata pair packages share one destination",
    )?;
    ensure(
        control_source.source.sha256 == control_key.fingerprint
            && control_source.source.sha256 == control_key.build_id,
        "paired Control source differs from its key",
    )?;
    let sources = plinth_core::hash::sha256_bytes(
        &serde_json::to_vec(&(&engine_source, &control_source))?,
    );
    ensure(
        sources == pair.sources,
        "Strata pair sources differ from the installed packages",
    )?;

    let platform = engine_key.track.platform.as_deref().unwrap_or_default();
    let windows = platform == "windows-x86_64";
    let manifest_path = engine_root.join("engine-component.json");
    plain_path(&manifest_path)?;
    let manifest_bytes = fs::read(&manifest_path)?;
    ensure(
        manifest_bytes.len() <= 8 * 1024 * 1024,
        "invalid paired engine manifest",
    )?;
    let manifest: serde_json::Value = serde_json::from_slice(&manifest_bytes)?;
    ensure(
        manifest.get("version").and_then(|v| v.as_str()) == Some(engine_key.version.as_str())
            && manifest.get("platform").and_then(|v| v.as_str()) == Some(platform),
        "paired engine manifest differs from the registration",
    )?;
    let aliases = manifest_aliases(&engine_root, &engine_key.track)?;
    ensure(
        aliases.iter().any(|alias| alias == j.backend.as_str()),
        "Strata pair backend is not declared by its engine package",
    )?;
    let exe = |name: &str| {
        if windows {
            format!("{name}.exe")
        } else {
            name.to_string()
        }
    };
    let mut entry = manifest
        .get("entrypoint")
        .and_then(|v| v.as_str())
        .ok_or_else(|| invalid("paired engine manifest has no entrypoint"))?
        .to_string();
    if engine_key.track.kind == Kind::Q4Lite {
        let dual = exe("strata-q4-lite");
        if manifest
            .get("files")
            .and_then(|v| v.as_array())
            .is_some_and(|files| {
                files.iter().any(|file| {
                    file.get("path").and_then(|v| v.as_str()) == Some(dual.as_str())
                        && file.get("bytes").and_then(|v| v.as_u64()).unwrap_or(0) > 0
                })
            })
        {
            entry = dual;
        }
    }
    let exe_path = engine_root.join(&entry);
    let python = control_root.join(if windows {
        "python/python.exe"
    } else {
        "python/bin/python"
    });
    let metadata = crate::control::release_json_path(&control_root);
    let control_entry = control_root.join("strata.py");
    let server = control_root.join("serve/server.py");
    let gguf = engine_root.join(if windows { "strata.exe" } else { "strata" });
    let mut components = BTreeMap::from([
        ("python".to_string(), text(&python)?),
        ("control_dir".to_string(), text(&control_root)?),
        ("release_json".to_string(), text(&metadata)?),
    ]);
    let mut expected_files = BTreeMap::from([
        ("entry".to_string(), identity(&exe_path)?),
        ("manifest".to_string(), identity(&manifest_path)?),
        ("python".to_string(), identity(&python)?),
        ("bundle".to_string(), identity(&metadata)?),
        ("control".to_string(), identity(&control_entry)?),
        ("server".to_string(), identity(&server)?),
    ]);
    if engine_key.track.kind == Kind::Q4Lite {
        expected_files.insert("gguf".to_string(), identity(&gguf)?);
        components.insert("gguf_exe".to_string(), text(&gguf)?);
    }
    ensure(
        pair.files == expected_files,
        "Strata pair file identities differ from the installed packages",
    )?;
    if metadata.file_name().is_some_and(|n| n == "BUNDLE.json") {
        let bundle_json: serde_json::Value = serde_json::from_slice(&fs::read(&metadata)?)?;
        ensure(
            bundle_json.get("component").and_then(|v| v.as_str()) == Some("strata-control")
                && bundle_json.get("version").and_then(|v| v.as_str())
                    == Some(control_key.version.as_str())
                && bundle_json
                    .get("platform")
                    .and_then(|v| v.as_str())
                    .is_none_or(|value| value == platform),
            "paired Control manifest differs from its package",
        )?;
    } else {
        ensure(
            crate::control::control_version_from_release(&metadata).as_deref()
                == Some(control_key.version.as_str()),
            "paired Control manifest differs from its package",
        )?;
    }
    let expected = EngineJson {
        engine: EngineId::Strata,
        version: engine_key.version.clone(),
        backend: j.backend,
        commit: None,
        mode: InstallMode::Referenced,
        server_exe: text(&exe_path)?,
        bin_dir: text(&engine_root)?,
        components,
        imported_from: Some(engine_root),
        created_at: j.created_at.clone(),
        manifest: Some(false),
        strata_pair: Some(pair.clone()),
    };
    ensure(
        bytes == serde_json::to_vec_pretty(&expected)?,
        "Strata pair registration changed or belongs to another selection",
    )?;
    installed_record(dir, expected).ok_or_else(|| invalid("missing registered entry"))
}

#[cfg(test)]
std::thread_local! {
    static AFTER_PAIR_STAGE_HOOK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        std::cell::RefCell::new(None);
}

#[cfg(test)]
fn set_after_pair_stage_hook(hook: impl FnOnce() + 'static) {
    AFTER_PAIR_STAGE_HOOK.with(|slot| {
        *slot.borrow_mut() = Some(Box::new(hook));
    });
}

#[cfg(test)]
fn clear_after_pair_stage_hook() {
    AFTER_PAIR_STAGE_HOOK.with(|slot| {
        *slot.borrow_mut() = None;
    });
}

fn run_after_pair_stage_hook() {
    #[cfg(test)]
    AFTER_PAIR_STAGE_HOOK.with(|slot| {
        if let Some(hook) = slot.borrow_mut().take() {
            hook();
        }
    });
}

fn publish(store: &Store<'_>, dir: &Path, a: &Activation, backend: Backend) -> Result<()> {
    match fs::symlink_metadata(dir) {
        Ok(_) => return read(dir, a, backend).map(|_| ()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    let row = record(a, backend, utc_iso(SystemTime::now()))?;
    let bytes = serde_json::to_vec_pretty(&row)?;
    let locks = store.library_root().join(".locks");
    plain_path(&locks)?;
    fs::create_dir_all(&locks)?;
    plain_path(&locks)?;
    // Stage a complete directory, then publish the whole slot with one
    // no-replace rename. A stop before the rename leaves only hidden staging,
    // never a final empty directory that blocks later registrations.
    let staged = tempfile::Builder::new()
        .prefix(".strata-pair-stage-")
        .tempdir_in(&locks)?;
    plain_path(staged.path())?;
    let staged_file = staged.path().join(ENGINE_JSON);
    let mut file = File::create(&staged_file)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    drop(file);
    run_after_pair_stage_hook();
    commit(staged.path(), dir)?;
    let _ = staged.keep();
    Ok(())
}

fn commit(staged: &Path, dir: &Path) -> Result<()> {
    // Publish only a complete staged directory. Never replace an old,
    // empty, or unrecognised slot.
    plain_path(staged)?;
    plain_path(dir)?;
    crate::fsretry::move_file_no_replace(staged, dir)?;
    Ok(())
}

#[derive(Clone)]
struct PairSources {
    manifest: Option<TrustedManifest>,
    accepted_sequence: Option<u64>,
    feed: Option<crate::strata::publisher_feed::TrustedPublisherFeed>,
    #[cfg(test)]
    test_keys: Option<Vec<(&'static str, &'static str)>>,
}

impl PairSources {
    #[cfg(test)]
    fn manifest_sources(manifest: &TrustedManifest, accepted_sequence: u64) -> Self {
        Self {
            manifest: Some(manifest.clone()),
            accepted_sequence: Some(accepted_sequence),
            feed: None,
            test_keys: None,
        }
    }

    fn check_current(&self, lib: &Library) -> Result<()> {
        if let Some(manifest) = &self.manifest {
            current(lib, manifest)?;
        }
        Ok(())
    }

    fn host(&self, lib: &Library) -> Result<VerifiedPackageHost> {
        let host = VerifiedPackageHost::new_with_sources(
            lib.root(),
            self.manifest.as_ref(),
            self.accepted_sequence,
            self.feed.as_ref(),
        )?;
        #[cfg(test)]
        if let Some(keys) = self.test_keys.as_deref() {
            return Ok(host.with_test_publisher_keys(keys));
        }
        Ok(host)
    }

    fn policy<'a>(&self, host: &'a VerifiedPackageHost) -> Result<SignedPackagePolicy<'a>> {
        SignedPackagePolicy::new_optional(
            self.manifest.as_ref(),
            self.feed.as_ref(),
            self.accepted_sequence,
            host,
        )
    }
}

fn verified_with_sources<T>(
    lib: &Library,
    sources: &PairSources,
    op: impl FnOnce(&Store<'_>) -> Result<T>,
) -> Result<T> {
    sources.check_current(lib)?;
    let host = sources.host(lib)?;
    let policy = sources.policy(&host)?;
    op(&Store::new(lib.root(), &policy)?)
}

fn stored_pair_feed(host: &VerifiedPackageHost, selected: &Activation) -> bool {
    let engine_ok = host.publisher_feed_path(&selected.package.key).is_file()
        && host
            .publisher_feed_signature_path(&selected.package.key)
            .is_file();
    let control_ok = selected.control.as_ref().is_none_or(|control| {
        host.publisher_feed_path(&control.key).is_file()
            && host.publisher_feed_signature_path(&control.key).is_file()
    });
    engine_ok && control_ok
}

fn resolve_sources(updater: &Updater, selected: &Activation) -> Result<PairSources> {
    let lib = updater.library();
    let feed = updater.verified_publisher_feed(crate::strata::publisher_feed::MAIN_FEED);
    let feed_covered = feed.as_ref().is_some_and(|feed| {
        selected
            .package
            .source
            .as_ref()
            .is_some_and(|asset| feed.matches_asset(asset))
            && selected.control.as_ref().is_none_or(|control| {
                control
                    .source
                    .as_ref()
                    .is_some_and(|asset| feed.matches_asset(asset))
            })
    });
    let stored_feed = VerifiedPackageHost::without_current_manifest(lib.root())
        .is_ok_and(|host| stored_pair_feed(&host, selected));
    // A verified publisher feed (or the feed stored with the installed pair) is a complete
    // release authority for Strata: skip the optional Plinth manifest entirely so register and
    // reopen work offline and do not depend on a manifest fetch or watermark.
    if feed_covered || stored_feed {
        return Ok(PairSources {
            manifest: None,
            accepted_sequence: None,
            feed,
            #[cfg(test)]
            test_keys: updater.test_publisher_feed_keys.clone(),
        });
    }
    match updater.trusted_manifest() {
        Ok(manifest) => match current(lib, &manifest) {
            Ok(sequence) => Ok(PairSources {
                manifest: Some(manifest),
                accepted_sequence: Some(sequence),
                feed,
                #[cfg(test)]
                test_keys: updater.test_publisher_feed_keys.clone(),
            }),
            Err(error) => Err(error),
        },
        Err(problem) => Err(invalid(&problem.sentence())),
    }
}

/// Explicitly register already installed packages. May load the signed index
/// before locking. Returns any compatibility advisory without activating either package.
pub fn register(updater: &Updater, selected: &Activation, backend: Backend) -> Result<Option<String>> {
    let sources = resolve_sources(updater, selected)?;
    let lib = updater.library();
    verified_with_sources(lib, &sources, |store| {
        register_in_optional(store, selected, backend, sources.manifest.as_ref())
    })
}

fn register_in_optional(
    store: &Store<'_>,
    selected: &Activation,
    backend: Backend,
    manifest: Option<&TrustedManifest>,
) -> Result<Option<String>> {
    let (_locks, dir) = acquire(store, selected, backend)?;
    let warning = store.assess(selected)?;
    if let Some(manifest) = manifest {
        current(&Library::new(store.library_root()), manifest)?;
    }
    publish(store, &dir, selected, backend)?;
    Ok(warning)
}

#[cfg(test)]
fn register_in(store: &Store<'_>, selected: &Activation, backend: Backend, manifest: &TrustedManifest) -> Result<Option<String>> {
    register_in_optional(store, selected, backend, Some(manifest))
}

/// Keep this guard until handoff. Drop it before awaiting user confirmation.
/// Reopen from the explicit selection after confirmation, then recheck again
/// under the launch file locks before passing the build to a runner.
pub struct LockedPair {
    _locks: Locks,
    lib: Library,
    sources: PairSources,
    selected: Activation,
    build: InstalledBuild,
    record_id: String,
    warning: Option<String>,
}

impl LockedPair {
    pub fn build(&self) -> &InstalledBuild {
        &self.build
    }

    pub fn warning(&self) -> Option<&str> {
        self.warning.as_deref()
    }

    pub fn recheck(&self) -> Result<()> {
        verified_with_sources(&self.lib, &self.sources, |store| self.recheck_in(store))
    }

    fn recheck_in(&self, store: &Store<'_>) -> Result<()> {
        store.assess(&self.selected)?;
        let (build, id) = read(&self.build.root, &self.selected, self.build.build.backend)?;
        if build != self.build || id != self.record_id {
            return Err(invalid("paired installation changed before handoff"));
        }
        self.sources.check_current(&self.lib)?;
        Ok(())
    }
}

/// Reopen exactly the independently selected packages, never a legacy alias or active pointer.
pub fn reopen(updater: &Updater, selected: &Activation, backend: Backend) -> Result<LockedPair> {
    let sources = resolve_sources(updater, selected)?;
    let lib = updater.library();
    verified_with_sources(lib, &sources, |store| {
        reopen_in_optional(store, selected, backend, &sources)
    })
}

fn reopen_in_optional(
    store: &Store<'_>,
    selected: &Activation,
    backend: Backend,
    sources: &PairSources,
) -> Result<LockedPair> {
    let lib = Library::new(store.library_root());
    let (locks, dir) = acquire(store, selected, backend)?;
    let before = identity(&dir.join(ENGINE_JSON))?;
    let warning = store.assess(selected)?;
    let (build, record_id) = read(&dir, selected, backend)?;
    if before != identity(&dir.join(ENGINE_JSON))? {
        return Err(invalid("registration replaced during package verification"));
    }
    sources.check_current(&lib)?;
    Ok(LockedPair {
        _locks: locks,
        lib,
        sources: sources.clone(),
        selected: selected.clone(),
        build,
        record_id,
        warning,
    })
}

#[cfg(test)]
fn reopen_in(store: &Store<'_>, selected: &Activation, backend: Backend, manifest: &TrustedManifest) -> Result<LockedPair> {
    let lib = Library::new(store.library_root());
    let sequence = current(&lib, manifest)?;
    let sources = PairSources::manifest_sources(manifest, sequence);
    reopen_in_optional(store, selected, backend, &sources)
}

#[cfg(test)]
mod tests;
