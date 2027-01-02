//! Deleting old llama.cpp builds after a successful update.
//!
//! Rule: for each backend keep the two newest builds, and always keep the active build and the one
//! `rollback` returns to. Everything older goes, but only when all of this holds:
//!
//! * it was downloaded by Plinth (`mode == Downloaded`). Builds that were hardlinked or referenced
//!   from another folder are the user's own files and are never touched, and nothing outside the
//!   library is ever deleted;
//! * its folder and every folder between it and the library root are ordinary directories (links,
//!   junctions and escapes are refused) and its canonical path is exactly inside
//!   `<library>/engines/llama_cpp`;
//! * its server program is not running;
//! * it is moved atomically into a private quarantine name in that trusted folder, re-verified by
//!   identity, canonical path and install-record content, and only then recursively deleted.
//!
//! Pruning runs only after an update has passed its start-up test and `active.json` was written,
//! and a problem while pruning never turns a good update into a failure.

use std::cmp::Ordering;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::time::{SystemTime, UNIX_EPOCH};

use plinth_runtime::filelock::FileIdentity;

use super::*;
use crate::active;
use crate::llama_cpp::builds;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PrunedBuild {
    pub folder: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PruneReport {
    pub removed: Vec<PrunedBuild>,
    pub reclaimed_bytes: u64,
    /// Folder names that stay.
    pub kept: Vec<String>,
    /// Old builds that were not deleted, each with the reason in plain words.
    pub skipped: Vec<String>,
}

/// One build as the selection sees it.
#[derive(Debug, Clone)]
pub struct Row {
    pub folder: String,
    pub version: String,
    pub backend: Backend,
}

/// The folders to delete: not among the two newest of their backend, not active, not previous.
pub fn select(rows: &[Row], active: Option<&str>, previous: Option<&str>) -> Vec<String> {
    let mut keep: Vec<&str> = active.into_iter().chain(previous).collect();
    for backend in [Backend::Cpu, Backend::Vulkan, Backend::Cuda12, Backend::Cuda13] {
        let mut group: Vec<&Row> = rows.iter().filter(|r| r.backend == backend).collect();
        group.sort_by(|a, b| issues::compare_versions(&b.version, &a.version).unwrap_or(Ordering::Equal));
        keep.extend(group.iter().take(2).map(|r| r.folder.as_str()));
    }
    rows.iter().filter(|r| !keep.contains(&r.folder.as_str())).map(|r| r.folder.clone()).collect()
}

fn plain_directory(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir() && !crate::reparse::metadata_is_link(path, &meta))
}

/// The identity of the directory at `path`, without following a link in its last component.
/// `None` for a link, a file, an unreadable path or a platform that cannot tell the identity.
fn directory_identity(path: &Path) -> Option<FileIdentity> {
    let mut open = std::fs::OpenOptions::new();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Attributes only; never recall a cloud directory just to read its identity.
        open.access_mode(0x0080); // FILE_READ_ATTRIBUTES
        open.custom_flags(0x0200_0000 | 0x0020_0000 | 0x0010_0000); // BACKUP_SEMANTICS | OPEN_REPARSE_POINT | OPEN_NO_RECALL
    }
    #[cfg(not(windows))]
    {
        open.read(true);
    }
    let file = open.open(path).ok()?;
    let meta = file.metadata().ok()?;
    if crate::reparse::handle_is_link(path, &file, &meta) || !meta.is_dir() {
        return None;
    }
    plinth_runtime::filelock::file_identity(&file)
}

fn is_already_exists(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::AlreadyExists || matches!(e.raw_os_error(), Some(17 | 80 | 183))
}

/// A fresh hidden sibling name for the private quarantine folder. Only a name, not yet created or
/// verified as free of races: the atomic no-replace rename below is what owns it.
fn fresh_quarantine_path(parent: &Path) -> std::result::Result<PathBuf, String> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    for _ in 0..64 {
        let n = NEXT.fetch_add(1, AtomicOrdering::Relaxed);
        let name = format!(".plinth-prune-{}-{nanos:x}-{n}", std::process::id());
        let path = parent.join(name);
        match std::fs::symlink_metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(path),
            Ok(_) => continue,
            Err(e) => return Err(format!("could not choose a private quarantine name in {} ({e})", parent.display())),
        }
    }
    Err(format!("could not choose a free private quarantine name in {}", parent.display()))
}

/// Atomically moves `dir` to a fresh private quarantine name directly inside the validated parent.
/// A failure leaves `dir` untouched; no check-then-delete path is ever taken.
fn quarantine_candidate(dir: &Path, parent: &Path) -> std::result::Result<PathBuf, String> {
    for _ in 0..16 {
        let quarantine = fresh_quarantine_path(parent)?;
        match crate::fsretry::rename_no_replace_atomic(dir, &quarantine) {
            Ok(()) => return Ok(quarantine),
            Err(e) if is_already_exists(&e.error) => continue,
            Err(e) => return Err(format!("it could not be moved aside atomically ({})", e.error)),
        }
    }
    Err("no free private quarantine name could be chosen".into())
}

#[cfg(test)]
std::thread_local! {
    static BEFORE_ISOLATE_HOOK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = std::cell::RefCell::new(None);
    static AFTER_ISOLATE_HOOK: std::cell::RefCell<Option<Box<dyn FnOnce(&Path)>>> = std::cell::RefCell::new(None);
}

#[cfg(test)]
fn set_before_isolate_hook(hook: impl FnOnce() + 'static) {
    BEFORE_ISOLATE_HOOK.with(|slot| {
        *slot.borrow_mut() = Some(Box::new(hook));
    });
}

#[cfg(test)]
fn clear_before_isolate_hook() {
    BEFORE_ISOLATE_HOOK.with(|slot| {
        *slot.borrow_mut() = None;
    });
}

fn run_before_isolate_hook() {
    #[cfg(test)]
    BEFORE_ISOLATE_HOOK.with(|slot| {
        if let Some(hook) = slot.borrow_mut().take() {
            hook();
        }
    });
}

#[cfg(test)]
fn set_after_isolate_hook(hook: impl FnOnce(&Path) + 'static) {
    AFTER_ISOLATE_HOOK.with(|slot| {
        *slot.borrow_mut() = Some(Box::new(hook));
    });
}

#[cfg(test)]
fn clear_after_isolate_hook() {
    AFTER_ISOLATE_HOOK.with(|slot| {
        *slot.borrow_mut() = None;
    });
}

fn run_after_isolate_hook(quarantine: &Path) {
    #[cfg(test)]
    AFTER_ISOLATE_HOOK.with(|slot| {
        if let Some(hook) = slot.borrow_mut().take() {
            hook(quarantine);
        }
    });
    #[cfg(not(test))]
    let _ = quarantine;
}

/// Validates, isolates, re-verifies and deletes one doomed build. `Err` is a plain reason why the
/// folder (or its user's files) stayed untouched; recursive deletion only ever runs on the
/// re-verified private quarantine path.
fn prune_one(lib: &Library, engine: EngineId, name: &str, build: &InstalledBuild) -> std::result::Result<u64, String> {
    let Some(managed) = builds::managed_engine_dir(lib, engine) else {
        return Err("the library's engines folder is a link or not an ordinary folder inside the library, so it was not deleted.".into());
    };
    if name.is_empty() || name.contains('.') || name.contains('/') || name.contains('\\') {
        return Err("it is not an ordinary folder inside the library's engines folder, so it was not deleted.".into());
    }
    let dir = managed.path.join(name);
    if !builds::is_plain_managed_child(&managed, &dir) {
        return Err("it is not an ordinary folder inside the library's engines folder, so it was not deleted.".into());
    }
    let Some(expected_id) = directory_identity(&dir) else {
        return Err("its folder identity could not be confirmed, so it was not deleted.".into());
    };
    // Only a folder that still holds exactly the files Plinth installed may be pruned. A file the
    // person added, a changed file, a missing file or any link leaves the whole old build in place.
    if let Err(why) = builds::folder_matches_install_record(&dir) {
        return Err(format!("its folder no longer matches its install record ({why}), so it was not deleted."));
    }
    if super::apply::exe_in_use(&build.server_exe) {
        return Err("it is running right now.".into());
    }
    let rel_exe = build
        .server_exe
        .strip_prefix(&dir)
        .map_err(|_| "its server program is not inside its folder, so it was not deleted.".to_string())?;
    if rel_exe.as_os_str().is_empty() || rel_exe.components().any(|component| !matches!(component, Component::Normal(_))) {
        return Err("its server program path is not inside its folder, so it was not deleted.".into());
    }
    let Some(parent_id) = directory_identity(&managed.path) else {
        return Err("the engines folder identity could not be confirmed, so nothing was deleted.".into());
    };

    run_before_isolate_hook();

    let quarantine = match quarantine_candidate(&dir, &managed.path) {
        Ok(path) => path,
        Err(why) => {
            if super::apply::exe_in_use(&build.server_exe) {
                return Err("it is running right now.".into());
            }
            return Err(format!("{why}, so it was not deleted."));
        }
    };
    run_after_isolate_hook(&quarantine);

    let verified = (|| -> std::result::Result<u64, String> {
        if !plain_directory(&quarantine) {
            return Err("its folder changed into a link or non-folder while it was moved aside".into());
        }
        if directory_identity(&quarantine).as_ref() != Some(&expected_id) {
            return Err("its folder was replaced while it was moved aside".into());
        }
        let Some(current) = builds::managed_engine_dir(lib, engine) else {
            return Err("the library's engines folder is no longer an ordinary folder inside the library".into());
        };
        if current != managed || directory_identity(&current.path).as_ref() != Some(&parent_id) {
            return Err("the library's engines folder changed while the build was being isolated".into());
        }
        let canonical = std::fs::canonicalize(&quarantine).map_err(|e| format!("its isolated path could not be resolved ({e})"))?;
        if canonical.parent() != Some(current.canonical.as_path()) {
            return Err("its isolated path no longer resolves inside the library's engines folder".into());
        }
        if let Err(why) = builds::folder_matches_install_record(&quarantine) {
            return Err(format!("its folder no longer matches its install record ({why})"));
        }
        if super::apply::exe_in_use(&quarantine.join(rel_exe)) {
            return Err("it is running right now".into());
        }
        Ok(builds::dir_size(&quarantine))
    })();

    let bytes = match verified {
        Ok(bytes) => bytes,
        Err(why) => {
            let restored = crate::fsretry::rename_no_replace_atomic(&quarantine, &dir).is_ok();
            return Err(if restored {
                format!("{why}; it was left in place and nothing was deleted.")
            } else {
                format!("{why}; it could not be put back and is kept at {} for recovery (nothing was deleted).", quarantine.display())
            });
        }
    };

    // One last identity/path check immediately before the only recursive deletion: it is the
    // isolated path we verified, inside the trusted parent, and never the original candidate path.
    if !plain_directory(&quarantine) || directory_identity(&quarantine).as_ref() != Some(&expected_id) {
        let restored = crate::fsretry::rename_no_replace_atomic(&quarantine, &dir).is_ok();
        return Err(if restored {
            "its isolated folder changed after verification; it was put back in place and nothing was deleted.".into()
        } else {
            format!(
                "its isolated folder changed after verification; it is kept at {} for recovery (nothing was deleted).",
                quarantine.display()
            )
        });
    }
    match crate::fsretry::remove_dir_all(&quarantine) {
        Ok(()) => Ok(bytes),
        Err(e) => Err(format!(
            "it could not be deleted after isolation ({e}); any remaining files are kept at {} and were not counted as removed.",
            quarantine.display()
        )),
    }
}

impl Updater {
    /// Deletes the llama.cpp builds the rule above gives up. Never fails because of one folder.
    pub fn prune_old_builds(&self, engine: EngineId) -> Result<PruneReport> {
        if engine != EngineId::LlamaCpp {
            return Err(Error::Unsupported(format!("{} has no older builds that Plinth keeps.", engine.label())));
        }
        let managed_ok = builds::managed_engine_dir(&self.lib, engine).is_some();
        let list = if managed_ok { builds::installed(&self.lib) } else { Vec::new() };
        let ptr = if managed_ok { active::read(&self.lib, engine) } else { None };
        let active_name = list.first().map(active::dir_name);
        let previous = ptr.and_then(|p| p.previous);
        let rows: Vec<Row> = list
            .iter()
            .map(|b| Row { folder: active::dir_name(b), version: b.build.version.clone(), backend: b.build.backend })
            .collect();
        let doomed = select(&rows, active_name.as_deref(), previous.as_deref());
        let mut rep = PruneReport { kept: rows.iter().filter(|r| !doomed.contains(&r.folder)).map(|r| r.folder.clone()).collect(), ..Default::default() };
        if !managed_ok && std::fs::symlink_metadata(self.lib.engines_dir(engine)).is_ok() {
            rep.skipped.push("the library's engines folder is a link or not an ordinary folder inside the library, so no old build was deleted.".into());
        }
        for name in doomed {
            let Some(b) = list.iter().find(|b| active::dir_name(b) == name) else { continue };
            if b.mode != InstallMode::Downloaded {
                rep.skipped.push(format!("{name}: it was imported from another folder, so Plinth leaves it alone."));
                continue;
            }
            match prune_one(&self.lib, engine, &name, b) {
                Ok(bytes) => {
                    rep.reclaimed_bytes += bytes;
                    rep.removed.push(PrunedBuild { folder: name, bytes });
                }
                Err(why) => rep.skipped.push(format!("{name}: {why}")),
            }
        }
        Ok(rep)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(folder: &str, version: &str, backend: Backend) -> Row {
        Row { folder: folder.into(), version: version.into(), backend }
    }

    #[test]
    fn two_newest_per_backend_plus_active_and_previous_are_kept() {
        let rows = vec![
            row("b300-cuda12", "b300", Backend::Cuda12),
            row("b200-cuda12", "b200", Backend::Cuda12),
            row("b100-cuda12", "b100", Backend::Cuda12),
            row("b90-cuda12", "b90", Backend::Cuda12),
            row("b250-cpu", "b250", Backend::Cpu),
            row("b50-cpu", "b50", Backend::Cpu),
        ];
        let del = select(&rows, Some("b300-cuda12"), Some("b200-cuda12"));
        assert_eq!(del, vec!["b100-cuda12", "b90-cuda12"], "numbers compare as numbers, b90 is older than b100");
        // a previous build that is not among the two newest is still kept
        let del = select(&rows, Some("b300-cuda12"), Some("b90-cuda12"));
        assert_eq!(del, vec!["b100-cuda12"]);
    }

    fn updater_for(lib: &Library) -> Updater {
        Updater::new(lib.clone(), &[], None).unwrap()
    }

    fn fixture_library(t: &tempfile::TempDir) -> Library {
        let lib = Library::new(t.path().join("lib"));
        for version in ["b100", "b120", "b200"] {
            builds::test_build(&lib, version, Backend::Cpu, &[]);
        }
        lib
    }

    fn quarantine_entries(lib: &Library) -> Vec<PathBuf> {
        std::fs::read_dir(lib.engines_dir(EngineId::LlamaCpp))
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(".plinth-prune-"))
            .map(|e| e.path())
            .collect()
    }

    #[test]
    fn a_file_written_after_validation_is_not_deleted_and_the_old_build_is_left_in_place() {
        let t = tempfile::tempdir().unwrap();
        let lib = fixture_library(&t);
        let old = lib.build_dir(EngineId::LlamaCpp, "b100-cpu");
        let note = old.join("added-after-validation.txt");
        let note_for_hook = note.clone();
        set_before_isolate_hook(move || {
            std::fs::write(&note_for_hook, b"user bytes written after validation").unwrap();
        });
        let rep = updater_for(&lib).prune_old_builds(EngineId::LlamaCpp).unwrap();
        clear_before_isolate_hook();
        assert!(rep.removed.is_empty(), "the changed build is not reported as removed: {rep:?}");
        assert!(rep.skipped.iter().any(|s| s.contains("b100-cpu")), "the changed build is reported as skipped: {rep:?}");
        assert_eq!(
            std::fs::read(&note).unwrap(),
            b"user bytes written after validation",
            "the user file added after validation is back at the old build path, not deleted"
        );
        assert!(old.join(crate::llama_cpp::builds::SERVER_EXE).is_file(), "the old build's own files stay too");
        assert!(quarantine_entries(&lib).is_empty(), "the verified-and-restored folder is not left quarantined");
    }

    #[cfg(windows)]
    fn fake_server_exe() -> PathBuf {
        let me = std::env::current_exe().unwrap();
        for ancestor in me.ancestors().skip(1) {
            let candidate = ancestor.join("examples").join("fake_llama_server.exe");
            if candidate.is_file() {
                return candidate;
            }
        }
        panic!("fake_llama_server.exe was not found above {}: run `cargo test -p plinth-engines` so examples are built", me.display());
    }

    #[cfg(windows)]
    fn replace_server_and_record(lib: &Library, version: &str, exe: &Path) {
        let root = lib.build_dir(EngineId::LlamaCpp, &format!("{version}-cpu"));
        std::fs::copy(exe, root.join(crate::llama_cpp::builds::SERVER_EXE)).unwrap();
        let files = builds::hash_tree(&root).unwrap();
        let record = root.join("engine.json");
        let mut json: serde_json::Value = serde_json::from_slice(&std::fs::read(&record).unwrap()).unwrap();
        json["source"]["files"] = serde_json::to_value(files).unwrap();
        std::fs::write(&record, serde_json::to_vec_pretty(&json).unwrap()).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn a_build_started_after_validation_is_not_deleted() {
        let t = tempfile::tempdir().unwrap();
        let lib = fixture_library(&t);
        let old = lib.build_dir(EngineId::LlamaCpp, "b100-cpu");
        let server = old.join(crate::llama_cpp::builds::SERVER_EXE);
        replace_server_and_record(&lib, "b100", &fake_server_exe());
        let port = crate::supervisor::free_port().unwrap();
        let slot: std::sync::Arc<std::sync::Mutex<Option<std::process::Child>>> = std::sync::Arc::new(std::sync::Mutex::new(None));
        let slot_for_hook = slot.clone();
        let server_for_hook = server.clone();
        set_before_isolate_hook(move || {
            let child = std::process::Command::new(&server_for_hook)
                .args(["--port", &port.to_string(), "-m", "x"])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .expect("the fake server starts from the old build");
            *slot_for_hook.lock().unwrap() = Some(child);
            // Let the process image load so Windows holds the server executable open.
            std::thread::sleep(std::time::Duration::from_millis(300));
        });
        let rep = updater_for(&lib).prune_old_builds(EngineId::LlamaCpp).unwrap();
        clear_before_isolate_hook();
        if let Some(mut child) = slot.lock().unwrap().take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        assert!(rep.removed.is_empty(), "a build started after validation is not pruned: {rep:?}");
        assert!(rep.skipped.iter().any(|s| s.contains("b100-cpu")), "the running build is reported as skipped: {rep:?}");
        assert!(server.is_file() && old.join("engine.json").is_file(), "the running build keeps its files");
        assert!(quarantine_entries(&lib).is_empty(), "the running build is not left quarantined");
    }

    #[test]
    fn a_file_added_inside_the_isolated_candidate_is_caught_and_put_back() {
        let t = tempfile::tempdir().unwrap();
        let lib = fixture_library(&t);
        let old = lib.build_dir(EngineId::LlamaCpp, "b100-cpu");
        let note = old.join("written-after-isolation.txt");
        let old_for_hook = old.clone();
        set_after_isolate_hook(move |quarantine| {
            assert_ne!(quarantine, old_for_hook.as_path(), "the candidate is at its private quarantine path, not its public name");
            std::fs::write(quarantine.join("written-after-isolation.txt"), b"user bytes written after isolation").unwrap();
        });
        let rep = updater_for(&lib).prune_old_builds(EngineId::LlamaCpp).unwrap();
        clear_after_isolate_hook();
        assert!(rep.removed.is_empty(), "the changed candidate is not reported as removed: {rep:?}");
        assert!(rep.skipped.iter().any(|s| s.contains("b100-cpu")), "the changed candidate is reported as skipped: {rep:?}");
        assert_eq!(
            std::fs::read(&note).unwrap(),
            b"user bytes written after isolation",
            "the file added while the folder was isolated is restored with the folder at its original path, not deleted"
        );
        assert!(old.join(crate::llama_cpp::builds::SERVER_EXE).is_file(), "the whole old build is put back");
        assert!(quarantine_entries(&lib).is_empty(), "the restored folder is not left quarantined");
    }
}
