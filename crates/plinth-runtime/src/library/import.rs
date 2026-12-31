//! "I already have model files": what a folder holds, and importing the models the person picked.
//!
//! A folder is scanned by the **nearest folder that holds weights**: each folder that directly contains model
//! weights (GGUF shards, safetensors with their config, `.strata` or `.basalt` packs) is one candidate model, with
//! the files those formats need beside them (the other shards, the vision projector, the tokenizer and config
//! files). Importing a parent folder therefore lists the models in it instead of turning the whole folder into one
//! manifest (issue #39).
//!
//! A folder that holds weights directly is one model, exactly as it always was, and keeps its manifest id
//! `local/<folder name>`.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use plinth_core::cas::{Cas, CopyPolicy, ImportOptions, Placement};
use plinth_core::hash::{sha256_bytes, sha256_file};
use plinth_core::msg::{Code, Coded};
use plinth_core::manifest::{ManifestFile, Variant, VariantTag, MANIFEST_SCHEMA};
use plinth_core::Error as CoreError;
use serde::{Deserialize, Serialize};

use super::{
    binding_recovery, folder_files, forget_folder, guess_quant, guess_role, import_sidecar, rel_to_string, settings_lock, strip_verbatim, ImportPlacement, ImportSidecar, ImportedFile, ImportReport, Library,
    ReferencedFile, IMPORT_SIDECAR, MANIFEST_FILE,
};
use crate::digests;
use crate::error::{Error, IoContext, Result};
use crate::filelock::{self, FileIdentity, LockError, LockKind};
use crate::progress::{ProgressSink, TaskKind, TaskProgress, TaskState};
use crate::util::link_count;

/// The canonical source folder used by both the preview scan and the confirmed runtime scan:
/// resolves junctions/symlinks/short-name aliases and strips the Windows verbatim prefix.
/// Read-only: it does not open or create the library root; containment is checked by the runtime.
pub fn canonical_import_source(src: &Path) -> Result<PathBuf> {
    let src = strip_verbatim(fs::canonicalize(src).at(src)?);
    if !src.is_dir() {
        return Err(Error::InvalidRequest(format!("{} is not a folder", src.display())));
    }
    Ok(src)
}

impl Library {
    /// Import a model folder the user already has.
    ///
    /// Each file is hashed once and hardlinked into the store (same volume). A file on another volume is hashed in
    /// place and only referenced. The source folder is never moved, renamed or written; its only change is a higher
    /// hardlink count on the files that were linked. Afterwards `models/local/<folder>/imported/` holds
    /// `plinth.manifest.json` (plinth-core [`Variant`]) and hardlinks of the store blobs under their original paths.
    ///
    /// This is the one-model call: the folder is imported whole, under the name it has always had. A parent folder
    /// that holds several models is imported one candidate at a time, after [`scan_import`] listed them and the
    /// person (or `--only`/`--all`) picked some: [`Library::import_selected`].
    pub fn import_folder(&self, src: &Path, sink: &dyn ProgressSink) -> Result<ImportReport> {
        let _guard = self.lock_store()?;
        let cas = self.open_cas()?;
        self.import_inner(cas, src, OnConflict::Refuse, sink)
    }

    /// [`Library::import_folder`] for a person who was told which model is already in the library and chose to replace
    /// it (issue #145). A folder with the same content is never replaced: its record is refreshed instead, so the same
    /// call is safe to make twice.
    pub fn import_folder_replacing(&self, src: &Path, sink: &dyn ProgressSink) -> Result<ImportReport> {
        let _guard = self.lock_store()?;
        let cas = self.open_cas()?;
        self.import_inner(cas, src, OnConflict::Replace, sink)
    }

    /// Like [`Library::import_folder`] with a caller-supplied store handle (tests use it to force the cross-volume
    /// path).
    pub fn import_folder_with(&self, cas: Cas, src: &Path, sink: &dyn ProgressSink) -> Result<ImportReport> {
        let _guard = self.lock_store()?;
        self.import_inner(cas, src, OnConflict::Refuse, sink)
    }

    /// Test helper: replacement import with a caller-supplied store handle to exercise the
    /// cross-volume (referenced-in-place) crash recovery path.
    #[cfg(test)]
    pub(crate) fn import_folder_replacing_with(&self, cas: Cas, src: &Path, sink: &dyn ProgressSink) -> Result<ImportReport> {
        let _guard = self.lock_store()?;
        self.import_inner(cas, src, OnConflict::Replace, sink)
    }

    /// The models a folder holds, without importing anything: one candidate per nearest folder that holds weights.
    /// Read-only; nothing in the folder is touched.
    pub fn import_scan(&self, src: &Path) -> Result<ImportScan> {
        let src = self.import_source(src)?;
        scan_import(&src)
    }

    /// Import the candidates a scan listed, each as its own manifest `local/<its folder name>` (the id the scan
    /// assigned, disambiguated when two folders share a name). Files are hardlinked (or referenced in place on
    /// another volume) with the same rules as [`Library::import_folder`].
    ///
    /// `keys` are candidate ids, folder names or relative paths, as [`ImportScan::candidates`] lists them. A key
    /// that names no candidate refuses the whole import, so a typo never imports something else.
    pub fn import_selected(&self, src: &Path, keys: &[String], sink: &dyn ProgressSink) -> Result<Vec<ImportReport>> {
        let _guard = self.lock_store()?;
        let cas = self.open_cas()?;
        self.import_selected_inner(cas, src, keys, OnConflict::Refuse, sink, false)
    }

    /// [`Library::import_selected`] for a person who chose to replace a model that is already in the library with other
    /// files (issue #145). Same content is never replaced: its record is refreshed instead.
    pub fn import_selected_replacing(&self, src: &Path, keys: &[String], sink: &dyn ProgressSink) -> Result<Vec<ImportReport>> {
        let _guard = self.lock_store()?;
        let cas = self.open_cas()?;
        self.import_selected_inner(cas, src, keys, OnConflict::Replace, sink, false)
    }

    /// [`Library::import_selected`] with a caller-supplied store handle (tests).
    pub fn import_selected_with(&self, cas: Cas, src: &Path, keys: &[String], sink: &dyn ProgressSink) -> Result<Vec<ImportReport>> {
        let _guard = self.lock_store()?;
        self.import_selected_inner(cas, src, keys, OnConflict::Refuse, sink, false)
    }

    /// Desktop import with explicitly selected parent projectors. The fresh scan
    /// uses the same bounded walk and model IDs as the preview.
    pub fn import_with_projectors(&self, src: &Path, keys: &[String], replace: bool, sink: &dyn ProgressSink) -> Result<Vec<ImportReport>> {
        let _guard = self.lock_store()?;
        let on = if replace { OnConflict::Replace } else { OnConflict::Refuse };
        self.import_selected_inner(self.open_cas()?, src, keys, on, sink, true)
    }

    /// The canonical folder to import, refused when it is the library itself.
    fn import_source(&self, src: &Path) -> Result<PathBuf> {
        let src = canonical_import_source(src)?;
        let lib_root = strip_verbatim(fs::canonicalize(&self.root).at(&self.root)?);
        if src.starts_with(&lib_root) {
            return Err(Error::ImportInsideLibrary);
        }
        Ok(src)
    }

    fn import_inner(&self, mut cas: Cas, src: &Path, on: OnConflict, sink: &dyn ProgressSink) -> Result<ImportReport> {
        let src = self.import_source(src)?;
        let target = whole_folder_target(&src)?;
        let model_dir = self.model_dir("local", &target.repo, "imported")?;
        let _settings_lock = settings_lock::FolderSettingsLock::acquire_existing(&model_dir)
            .map_err(settings_lock::SettingsLockError::into_error)?;
        self.recover_pending_replacement_locked(&model_dir, &mut cas)?;
        self.import_one(&mut cas, &target, on, sink)
    }

    fn import_selected_inner(&self, mut cas: Cas, src: &Path, keys: &[String], on: OnConflict, sink: &dyn ProgressSink, projectors: bool) -> Result<Vec<ImportReport>> {
        let src = self.import_source(src)?;
        let (scan, models) = if projectors {
            scan_import_with_projectors(&src)?
        } else {
            let scan = scan_import(&src)?;
            let models = scan.candidates.len();
            (scan, models)
        };
        let picked = scan.pick(keys)?;
        if projectors && !picked.iter().any(|c| scan.candidates[..models].contains(c)) {
            return Err(Error::InvalidRequest("choose a model alongside the shared projector".into()));
        }
        let targets: Vec<_> = picked
            .iter()
            .map(|c| {
                let mut target = c.target(&src);
                target.projector_only = projectors && !scan.candidates[..models].contains(c);
                target
            })
            .collect();
        let model_dirs: Vec<PathBuf> = targets
            .iter()
            .map(|target| self.model_dir("local", &target.repo, "imported"))
            .collect::<Result<Vec<_>>>()?;
        let _settings_locks = settings_lock::FolderSettingsLock::acquire_many_existing(&model_dirs)
            .map_err(settings_lock::SettingsLockError::into_error)?;
        for model_dir in &model_dirs {
            self.recover_pending_replacement_locked(model_dir, &mut cas)?;
        }
        for target in &targets {
            self.check_import_target(target, on)?;
        }
        let mut out = Vec::with_capacity(targets.len());
        for target in targets {
            out.push(self.import_one(&mut cas, &target, on, sink)?);
        }
        Ok(out)
    }

    fn check_import_target(&self, target: &ImportTarget, on: OnConflict) -> Result<()> {
        if target.files.iter().any(|p| p.eq_ignore_ascii_case(MANIFEST_FILE) || p.eq_ignore_ascii_case(IMPORT_SIDECAR)) {
            return Err(Error::InvalidRequest(format!("{} contains a file name reserved for Plinth's import records", target.dir.display())));
        }
        // Standalone or ambiguous GGUF adapter imports are still refused (issue #81). The scanner
        // omits only adapters beside a confirmed base model (issue #334). Keep this check before
        // hashing or linking in case any selected file's contents changed after the scan.
        for rel in &target.files {
            if rel.to_ascii_lowercase().ends_with(".gguf") && !is_projector_file(rel) {
                let abs = target.dir.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
                if crate::gguf_peek::is_adapter(&abs) {
                    return Err(Error::AdapterFile { path: abs.file_name().map(|n| n.to_string_lossy().into_owned()).map(PathBuf::from).unwrap_or(abs) });
                }
            }
        }
        // The id is already a model in the library: the same files are fine (the record is refreshed, issue #145), and
        // other files are refused unless this caller is the person who chose to replace them.
        match self.existing_model(target)? {
            Existing::None => Ok(()),
            Existing::Same => {
                let model_dir = self.model_dir("local", &target.repo, "imported")?;
                self.validate_model_folder_path(&model_dir)?;
                Ok(())
            }
            Existing::Different(_) if target.projector_only => Err(Error::InvalidRequest(format!(
                "cannot replace the existing parent projector entry {} with different files: projector-only imports are never replaced automatically because other models may still be bound to it; nothing was changed. Keep the existing projector and choose a different projector, or remove the old entry manually after moving any needed copy outside the library.",
                target.id
            ))),
            Existing::Different(_) if on == OnConflict::Replace => {
                let model_dir = self.model_dir("local", &target.repo, "imported")?;
                // Validate every replacement destination during preflight, under the
                // same settings locks, before any target in the batch is imported.
                self.validate_model_folder_path(&model_dir)?;
                binding_recovery::refuse_delete(&model_dir)
            }
            Existing::Different(conflict) => Err(conflict.into_error(target)),
        }
    }

    /// What the library already holds under the id `target` imports as, decided by content and not by path (issue #145):
    /// the same relative files, the same sizes, the same sha256. A model imported by an older version has a manifest and
    /// no `.plinth-import.json`; one imported before the folder was moved or copied has a sidecar naming another path.
    /// Neither is a reason to refuse the same bytes.
    fn existing_model(&self, target: &ImportTarget) -> Result<Existing> {
        existing_model_at(&self.root, target, true)
    }

    /// One model: hash, link and record the files of `target`.
    fn import_one(&self, cas: &mut Cas, target: &ImportTarget, on: OnConflict, sink: &dyn ProgressSink) -> Result<ImportReport> {
        self.check_import_target(target, on)?;
        let started = Instant::now();
        let model_dir = self.model_dir("local", &target.repo, "imported")?;
        match self.existing_model(target)? {
            Existing::None => {}
            // The same model, picked again (a folder that was moved, renamed, or imported by an older Plinth, issue
            // #145): nothing is hashed again and the manifest stays as it is; the record is written and links repaired.
            Existing::Same => {
                // Never refresh links/sidecar through an ancestor junction or a
                // destination outside the library either; validation runs under
                // the settings lock held by the import caller.
                let _validated = self.validate_model_folder_path(&model_dir)?;
                return self.refresh_import(cas, target, &model_dir, sink);
            }
            Existing::Different(conflict) => {
                if on == OnConflict::Refuse {
                    return Err(conflict.into_error(target));
                }
                return self.import_replacing_staged(cas, target, &model_dir, &started, sink);
            }
        }

        fs::create_dir_all(&model_dir).at(&model_dir)?;
        let total_bytes: u64 = target
            .files
            .iter()
            .map(|r| fs::metadata(target.dir.join(r)).map(|m| m.len()).unwrap_or(0))
            .sum();
        let task_id = format!("import:{}", target.id);
        let mut files = Vec::new();
        self.import_files_into(cas, target, &model_dir, Some(target.id.clone()), sink, &task_id, total_bytes, &mut files)?;

        let rels: Vec<PathBuf> = target.files.iter().map(PathBuf::from).collect();
        let variant = Variant {
            schema: MANIFEST_SCHEMA,
            id: target.id.clone(),
            family: target.folder.to_lowercase(),
            variant: VariantTag::Custom,
            name: guess_quant(&target.folder, &rels).unwrap_or_else(|| target.folder.clone()),
            engines: vec![],
            files: files
                .iter()
                .map(|f| ManifestFile { path: f.path.clone(), role: f.role, size: f.size, sha256: f.sha256.clone(), shared: false })
                .collect(),
        };
        let manifest_path = model_dir.join(MANIFEST_FILE);
        variant.save(&manifest_path)?;
        write_sidecar(&model_dir, target, &files)?;
        // The folder is complete now: a listing kept for it (see folder_index) would miss the files just written.
        forget_folder(&self.root, &model_dir);

        sink.emit(&TaskProgress {
            task_id,
            kind: TaskKind::Import,
            state: TaskState::Done,
            label: target.id.clone(),
            bytes_done: total_bytes,
            bytes_total: total_bytes,
            rate_bps: 0,
            eta_secs: None,
            endpoint: None,
            message: Some(Coded::new(Code::ImportDone).with("count", files.len())),
        });

        let bytes_linked = files.iter().filter(|f| f.placement != ImportPlacement::ReferencedInPlace).map(|f| f.size).sum();
        let bytes_referenced = files.iter().filter(|f| f.placement == ImportPlacement::ReferencedInPlace).map(|f| f.size).sum();
        Ok(ImportReport {
            source: target.dir.clone(),
            model_dir,
            manifest_path,
            manifest_id: target.id.clone(),
            bytes_total: total_bytes,
            bytes_linked,
            bytes_referenced,
            elapsed_ms: started.elapsed().as_millis() as u64,
            refreshed: false,
            files,
        })
    }

    /// A replacement import uses a recoverable staged protocol: the complete new model is staged
    /// under a locked sibling transaction folder with a persistent journal, the old model's own
    /// files are backed up inside the same transaction, the staged files are published into the
    /// model folder (keeping any user files extra to the old record), and the CAS references are
    /// committed. Synchronous failures restore the old model and user files and discard the
    /// transaction; a crash leaves the journal and backup discoverable, and the next
    /// [`Library::open`] finishes or rolls back that state after validating old/new identities.
    /// This is not claimed to be a complete database transaction beyond the states and tests here.
    fn import_replacing_staged(
        &self,
        cas: &mut Cas,
        target: &ImportTarget,
        model_dir: &Path,
        started: &Instant,
        sink: &dyn ProgressSink,
    ) -> Result<ImportReport> {
        self.validate_model_folder_path(model_dir)?;
        binding_recovery::refuse_delete(model_dir)?;
        binding_recovery::test_hooks::run_after_recovery_check(model_dir);
        // Plan the old model before adding the staged temporary CAS references: this is the exact
        // old record/blob set, and a running/loading old model is refused before anything is staged.
        let old_plan = self.removal_plan_for(model_dir, false)?;
        if old_plan.blocked.is_some() {
            return Err(Error::ModelInUse(model_dir.to_string_lossy().into_owned()));
        }
        self.check_replacement_extras(target, model_dir)?;
        let parent = model_dir.parent().ok_or_else(|| Error::InvalidRequest("the model folder has no parent".into()))?;
        let token = replacement_token();
        let temp_manifest = format!("__plinth_importing__{}", token);
        let mut tx = ReplacementTx::begin(parent, self.root(), model_dir, token, target.id.clone(), temp_manifest.clone())?;
        let staging = tx.stage.clone();
        let backup_dir = tx.backup.clone();
        let total_bytes: u64 = target
            .files
            .iter()
            .map(|r| fs::metadata(target.dir.join(r)).map(|m| m.len()).unwrap_or(0))
            .sum();
        let task_id = format!("import:{}", target.id);
        let mut files = Vec::new();
        let staged = (|| -> Result<()> {
            self.import_files_into(cas, target, &staging, Some(temp_manifest.clone()), sink, &task_id, total_bytes, &mut files)?;
            let rels: Vec<PathBuf> = target.files.iter().map(PathBuf::from).collect();
            let variant = Variant {
                schema: MANIFEST_SCHEMA,
                id: target.id.clone(),
                family: target.folder.to_lowercase(),
                variant: VariantTag::Custom,
                name: guess_quant(&target.folder, &rels).unwrap_or_else(|| target.folder.clone()),
                engines: vec![],
                files: files
                    .iter()
                    .map(|f| ManifestFile { path: f.path.clone(), role: f.role, size: f.size, sha256: f.sha256.clone(), shared: false })
                    .collect(),
            };
            variant.save(&staging.join(MANIFEST_FILE))?;
            write_sidecar(&staging, target, &files)?;
            Ok(())
        })();
        if let Err(e) = staged {
            cleanup_temp_cas(cas, &temp_manifest, &files);
            tx.discard();
            return Err(e);
        }

        // Hold the old model's maintenance locks from before touching any old file through publication and
        // the CAS commit. A model that started loading while staging was in progress holds the shared start
        // lock: refuse now and leave the old model untouched; a start arriving later is refused until commit.
        let old_locks = match acquire_replacement_locks(&old_plan, model_dir) {
            Ok(locks) => locks,
            Err(e) => {
                cleanup_temp_cas(cas, &temp_manifest, &files);
                tx.discard();
                return Err(e);
            }
        };
        if let Err(e) = fill_replacement_journal(&mut tx.journal, self, model_dir, &old_plan, cas, &files, &staging) {
            cleanup_temp_cas(cas, &temp_manifest, &files);
            tx.discard();
            return Err(e);
        }
        if let Err(e) = replacement_sync_tree(&staging, true)
            .and_then(|()| replacement_sync_dir(&tx.dir))
            .and_then(|()| replacement_sync_dir(parent))
        {
            cleanup_temp_cas(cas, &temp_manifest, &files);
            tx.discard();
            return Err(e);
        }
        if let Err(e) = tx.update_state(ReplacementState::Staged) {
            cleanup_temp_cas(cas, &temp_manifest, &files);
            tx.discard();
            return Err(e);
        }
        replacement_crash_point(ReplacementCrashPoint::Staged);

        // Stage complete. Back up only the old model's Plinth-owned plain files (never user extras and
        // never the live settings-lock sidecar); this is reversible until the CAS commit succeeds.
        if let Err(e) = fs::create_dir(&backup_dir).at(&backup_dir) {
            cleanup_temp_cas(cas, &temp_manifest, &files);
            tx.discard();
            return Err(e);
        }
        if let Err(e) = tx.update_state(ReplacementState::BackingUp) {
            let _ = fs::remove_dir(&backup_dir);
            cleanup_temp_cas(cas, &temp_manifest, &files);
            tx.discard();
            return Err(e);
        }
        let mut backup = OldBackup::new(backup_dir.clone());
        let backed = backup_old_model(&old_plan, model_dir, &mut backup);
        if let Err(e) = backed {
            let rb = backup.restore(model_dir);
            cleanup_temp_cas(cas, &temp_manifest, &files);
            if let Err(rb) = rb {
                tx.keep_for_recovery();
                return Err(Error::Internal(format!("{e}; the old model's backup could not be restored ({rb}); backup kept at {}", backup_dir.display())));
            }
            tx.discard();
            return Err(e);
        }
        if let Err(e) = replacement_sync_tree(&backup_dir, false)
            .and_then(|()| replacement_sync_tree(model_dir, false))
            .and_then(|()| replacement_sync_dir(&tx.dir))
        {
            let rb = backup.restore(model_dir);
            cleanup_temp_cas(cas, &temp_manifest, &files);
            if let Err(rb) = rb {
                tx.keep_for_recovery();
                return Err(Error::Internal(format!("{e}; the old model could not be restored cleanly ({rb}); backup kept at {}", backup_dir.display())));
            }
            tx.discard();
            return Err(e);
        }
        if let Err(e) = tx.update_state(ReplacementState::Publishing) {
            let rb = backup.restore(model_dir);
            cleanup_temp_cas(cas, &temp_manifest, &files);
            if let Err(rb) = rb {
                tx.keep_for_recovery();
                return Err(Error::Internal(format!("{e}; the old model could not be restored cleanly ({rb}); backup kept at {}", backup_dir.display())));
            }
            tx.discard();
            return Err(e);
        }
        replacement_crash_point(ReplacementCrashPoint::BackedUp);

        // Publish the staged files into the model folder, creating/merging directories and never
        // overwriting an existing entry. Track every new file/dir so a failure can be rolled back.
        let mut published = PublishedStage::default();
        if let Err(e) = publish_stage_tracked(&staging, model_dir, &mut published) {
            let rb = published.rollback(model_dir)
                .and_then(|()| backup.restore(model_dir));
            cleanup_temp_cas(cas, &temp_manifest, &files);
            if let Err(rb) = rb {
                tx.keep_for_recovery();
                return Err(Error::Internal(format!("{e}; the old model could not be restored cleanly ({rb}); backup kept at {}", backup_dir.display())));
            }
            tx.discard();
            return Err(e);
        }
        // Files were moved out of the stage; remove the empty nested folders it leaves, keeping any
        // non-empty content a person may have placed inside.
        let _ = cleanup_empty_tree(&staging);
        if let Err(e) = replacement_sync_tree(model_dir, false).and_then(|()| replacement_sync_dir(&tx.dir)) {
            let rb = published.rollback(model_dir)
                .and_then(|()| backup.restore(model_dir));
            cleanup_temp_cas(cas, &temp_manifest, &files);
            if let Err(rb) = rb {
                tx.keep_for_recovery();
                return Err(Error::Internal(format!("{e}; the old model could not be restored cleanly ({rb}); backup kept at {}", backup_dir.display())));
            }
            tx.discard();
            return Err(e);
        }
        if let Err(e) = tx.update_state(ReplacementState::Committing) {
            let rb = published.rollback(model_dir)
                .and_then(|()| backup.restore(model_dir));
            cleanup_temp_cas(cas, &temp_manifest, &files);
            if let Err(rb) = rb {
                tx.keep_for_recovery();
                return Err(Error::Internal(format!("{e}; the old model could not be restored cleanly ({rb}); backup kept at {}", backup_dir.display())));
            }
            tx.discard();
            return Err(e);
        }
        replacement_crash_point(ReplacementCrashPoint::Committing(0));

        // Commit CAS references: drop old refs, keep new blobs referenced, swap temp id for the real id.
        // If any step fails, restore the old tree and best-effort restore the complete old CAS reference
        // mapping before reporting the error. Old blobs are collected only after this commit succeeds.
        let old_ref_ids = tx.journal.old_ref_ids.clone();
        let old_refs = tx.journal.old_refs.clone();
        let new_hashes = tx.journal.new_hashes.clone();
        let mut commit_step = 0usize;
        let committed = (|| -> Result<()> {
            for id in &old_ref_ids {
                cas.remove_manifest(id)?;
                commit_step += 1;
                replacement_commit_test_point(commit_step)?;
                replacement_crash_point(ReplacementCrashPoint::Committing(commit_step));
            }
            cas.add_refs(&target.id, new_hashes.iter().map(String::as_str))?;
            commit_step += 1;
            replacement_commit_test_point(commit_step)?;
            replacement_crash_point(ReplacementCrashPoint::Committing(commit_step));
            if !new_hashes.is_empty() {
                cas.remove_manifest(&temp_manifest)?;
                commit_step += 1;
                replacement_commit_test_point(commit_step)?;
                replacement_crash_point(ReplacementCrashPoint::Committing(commit_step));
            }
            Ok(())
        })();
        if let Err(e) = committed {
            let rb = published.rollback(model_dir)
                .and_then(|()| backup.restore(model_dir));
            // Best effort: put the complete old reference mapping back and drop the staged new references.
            for h in &new_hashes {
                let _ = cas.remove_refs(&target.id, [h.as_str()]);
            }
            let _ = cas.remove_manifest(&temp_manifest);
            for (id, hashes) in &old_refs {
                let surviving_old: Vec<&str> = hashes.iter().map(String::as_str).filter(|h| cas.entry(h).is_some()).collect();
                if !surviving_old.is_empty() {
                    let _ = cas.add_refs(id, surviving_old);
                }
            }
            let _ = cas.delete_unreferenced(new_hashes.iter().map(String::as_str));
            if let Err(rb) = rb {
                tx.keep_for_recovery();
                return Err(Error::Internal(format!("{e}; the old model could not be restored cleanly ({rb}); backup kept at {}", backup_dir.display())));
            }
            tx.discard();
            return Err(e);
        }
        if let Err(e) = (|| -> Result<()> {
            for hash in &new_hashes {
                let blob = cas.blob_path(hash)?;
                if let Some(parent) = blob.parent() {
                    if parent.exists() {
                        replacement_sync_dir(parent)?;
                    }
                }
            }
            replacement_sync_dir(&cas.root())?;
            replacement_sync_dir(&tx.dir)
        })() {
            tx.keep_for_recovery();
            return Err(e);
        }
        tx.journal.state = ReplacementState::Committed;
        if let Err(e) = tx.write_journal() {
            tx.keep_for_recovery();
            return Err(e);
        }
        replacement_crash_point(ReplacementCrashPoint::Committed);
        tx.finish_success(cas);
        drop(old_locks);
        // Final paths in the report point at the published folder, and linked files record their digest there.
        for f in &mut files {
            if let Some(dest) = f.materialized.take() {
                let rel = dest.strip_prefix(&staging).unwrap_or(&dest).to_path_buf();
                let final_dest = model_dir.join(rel);
                if f.placement == ImportPlacement::Hardlinked {
                    if let Some(at) = digests::stat(&final_dest) {
                        let _ = digests::record_at(&self.root, &final_dest, &f.sha256, digests::Origin::Import, at);
                    }
                }
                f.materialized = Some(final_dest);
            }
        }
        forget_folder(&self.root, model_dir);
        sink.emit(&TaskProgress {
            task_id,
            kind: TaskKind::Import,
            state: TaskState::Done,
            label: target.id.clone(),
            bytes_done: total_bytes,
            bytes_total: total_bytes,
            rate_bps: 0,
            eta_secs: None,
            endpoint: None,
            message: Some(Coded::new(Code::ImportDone).with("count", files.len())),
        });
        let bytes_linked = files.iter().filter(|f| f.placement != ImportPlacement::ReferencedInPlace).map(|f| f.size).sum();
        let bytes_referenced = files.iter().filter(|f| f.placement == ImportPlacement::ReferencedInPlace).map(|f| f.size).sum();
        Ok(ImportReport {
            source: target.dir.clone(),
            model_dir: model_dir.to_path_buf(),
            manifest_path: model_dir.join(MANIFEST_FILE),
            manifest_id: target.id.clone(),
            bytes_total: total_bytes,
            bytes_linked,
            bytes_referenced,
            elapsed_ms: started.elapsed().as_millis() as u64,
            refreshed: false,
            files,
        })
    }

    /// Before a mutation replaces or removes one model folder, finish any pending crash-recovery
    /// transaction for that folder under the caller's store gate and folder settings lock. Refuses
    /// when the files are still in use, so a pending publication is never overwritten by a second
    /// replacement or a removal.
    pub(crate) fn recover_pending_replacement_locked(&self, model_dir: &Path, cas: &mut Cas) -> Result<()> {
        let Some(parent) = model_dir.parent() else { return Ok(()) };
        let entries = match fs::read_dir(parent) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(Error::io(parent, e)),
        };
        let mut tx_dirs = Vec::new();
        let mut legacy_backup = false;
        for entry in entries {
            let entry = entry.map_err(|e| Error::io(parent, e))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.starts_with(REPLACE_LEGACY_PREFIX) {
                continue;
            }
            let path = entry.path();
            if name.starts_with(REPLACE_TX_PREFIX) && !name.ends_with(REPLACE_TX_LOCK_SUFFIX) && replacement_plain_dir(&path) {
                tx_dirs.push(path);
            } else if name.starts_with(".plinth-import-backup-") && replacement_plain_dir(&path) {
                legacy_backup = true;
            }
        }
        tx_dirs.sort();
        for tx_dir in tx_dirs {
            let Some(name) = tx_dir.file_name().and_then(|n| n.to_str()) else { continue };
            let lock_path = parent.join(format!("{}{}", name, REPLACE_TX_LOCK_SUFFIX));
            let Some(lock) = try_lock_replacement_file(&lock_path)? else {
                return Err(Error::ModelInUse(model_dir.to_string_lossy().into_owned()));
            };
            let result = recover_replacement_tx_locked(self.root(), &tx_dir, cas, true);
            drop(lock);
            match result {
                Ok(true) => {
                    let _ = fs::remove_file(&lock_path);
                }
                Ok(false) => return Err(Error::ModelInUse(model_dir.to_string_lossy().into_owned())),
                Err(e) => return Err(e),
            }
        }
        if legacy_backup {
            return Err(Error::InvalidRequest(format!(
                "{} has a legacy replacement backup awaiting recovery; stop any model using it and reopen the library before changing this model",
                model_dir.display()
            )));
        }
        Ok(())
    }

    /// Refuse a replacement whose target path would collide with anything in the old model folder that is not
    /// an old manifest-listed plain file. Walks EVERY ancestor component itself (never relies on
    /// `symlink_metadata(dest)` to report a missing child under an ordinary file), and rejects links, junctions,
    /// ordinary-file ancestors, directories at a file path, and user files not owned by the old model. Runs
    /// before anything is staged, backed up or deleted.
    fn check_replacement_extras(&self, target: &ImportTarget, model_dir: &Path) -> Result<()> {
        let old = Variant::load(&model_dir.join(MANIFEST_FILE)).ok();
        let old_paths: BTreeSet<String> = old
            .as_ref()
            .map(|m| m.files.iter().map(|f| normalize_rel(&f.path)).collect())
            .unwrap_or_default();
        for rel in &target.files {
            verify_replacement_target_path(model_dir, rel, old_paths.contains(&normalize_rel(rel)))?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn import_files_into(
        &self,
        cas: &mut Cas,
        target: &ImportTarget,
        dest_dir: &Path,
        manifest_ref: Option<String>,
        sink: &dyn ProgressSink,
        task_id: &str,
        total_bytes: u64,
        files: &mut Vec<ImportedFile>,
    ) -> Result<()> {
        let mut done_bytes = 0u64;
        for (i, rel) in target.files.iter().enumerate() {
            let abs = target.dir.join(rel);
            let rel_str = rel.clone();
            let size = fs::metadata(&abs).at(&abs)?.len();
            let emit = |state: TaskState, done: u64, msg: Option<Coded>| {
                sink.emit(&TaskProgress {
                    task_id: task_id.to_string(),
                    kind: TaskKind::Import,
                    state,
                    label: format!("{rel_str} ({}/{})", i + 1, target.files.len()),
                    bytes_done: done,
                    bytes_total: total_bytes,
                    rate_bps: 0,
                    eta_secs: None,
                    endpoint: None,
                    message: msg,
                });
            };
            emit(TaskState::Verifying, done_bytes, Some(Coded::new(Code::ImportHashing).with("file", rel_str.clone())));

            let opts = ImportOptions {
                copy: CopyPolicy::forbid(),
                expect_sha256: None,
                manifest: manifest_ref.clone(),
            };
            // the version of the file that is hashed: its size and modification time before the bytes are read
            let hashed_version = digests::stat(&abs);
            let file = match cas.import(&abs, &opts) {
                Ok(o) => {
                    let dest = dest_dir.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
                    let mat = cas.materialize(&o.hash, &dest, CopyPolicy::forbid())?;
                    // Plinth has just hashed this file: the digest is recorded for that version of it (and for the link under
                    // `models/`, which is the same file when it was hardlinked). A file that changed meanwhile records nothing.
                    if let Some(at) = hashed_version {
                        let _ = digests::record_at(&self.root, &abs, &o.hash, digests::Origin::Import, at);
                        if manifest_ref.as_deref() == Some(target.id.as_str()) && o.placement == Placement::Hardlinked {
                            let _ = digests::record_at(&self.root, &dest, &o.hash, digests::Origin::Import, at);
                        }
                    }
                    ImportedFile {
                        path: rel_str.clone(),
                        size: o.size,
                        sha256: o.hash,
                        role: guess_role(&rel_str),
                        placement: match o.placement {
                            Placement::AlreadyPresent => ImportPlacement::AlreadyInStore,
                            _ => ImportPlacement::Hardlinked,
                        },
                        source_link_count: link_count(&abs),
                        store_blob: Some(o.blob),
                        materialized: Some(mat.dest),
                        note: None,
                    }
                }
                Err(CoreError::LinkFailed { reason, .. }) => {
                    let (hash, n) = sha256_file(&abs)?;
                    if let Some(at) = hashed_version {
                        let _ = digests::record_at(&self.root, &abs, &hash, digests::Origin::Import, at);
                    }
                    ImportedFile {
                        path: rel_str.clone(),
                        size: n,
                        sha256: hash,
                        role: guess_role(&rel_str),
                        placement: ImportPlacement::ReferencedInPlace,
                        source_link_count: link_count(&abs),
                        store_blob: None,
                        materialized: None,
                        note: Some(Coded::new(Code::ImportNoHardlink).with("reason", reason)),
                    }
                }
                Err(e) => return Err(e.into()),
            };
            done_bytes += size;
            // The screen says what happened to this file: a file of another volume is not linked, and saying so is the
            // difference between "still importing" and "nothing happens any more".
            emit(TaskState::Verifying, done_bytes, file.note.clone());
            files.push(file);
        }
        Ok(())
    }

    /// The same model, picked again (issue #145): the picked folder holds exactly the files the manifest records, so
    /// nothing is imported and the manifest is kept. What is (re)written is the record of where the files are: a folder
    /// that was moved, renamed or copied to another disk, or a model an older Plinth imported without
    /// `.plinth-import.json` at all. A file whose link is gone is linked again, or referenced in place when it lives on
    /// another volume.
    fn refresh_import(&self, cas: &mut Cas, target: &ImportTarget, model_dir: &Path, sink: &dyn ProgressSink) -> Result<ImportReport> {
        let started = Instant::now();
        let manifest_path = model_dir.join(MANIFEST_FILE);
        let manifest = Variant::load(&manifest_path)?;
        let task_id = format!("import:{}", target.id);
        let total_bytes: u64 = manifest.files.iter().map(|f| f.size).sum();
        let mut done_bytes = 0u64;
        // A failed refresh must not shadow the previous sidecar with a partial set of links.
        // Only model links created by this attempt belong to the guard, never source files or blobs.
        #[derive(Default)]
        struct PendingLinks(Vec<PathBuf>);
        impl Drop for PendingLinks {
            fn drop(&mut self) {
                for link in &self.0 {
                    let _ = fs::remove_file(link);
                }
            }
        }
        let mut pending = PendingLinks::default();
        let mut files = Vec::with_capacity(manifest.files.len());
        for (i, f) in manifest.files.iter().enumerate() {
            let abs = target.dir.join(f.path.replace('/', std::path::MAIN_SEPARATOR_STR));
            let dest = model_dir.join(f.path.replace('/', std::path::MAIN_SEPARATOR_STR));
            // The link the earlier import made, or one made again now; a file on another volume stays where the person
            // keeps it, and one the earlier import only referenced is imported (linked) when its folder has moved to the
            // library's own disk since.
            let (placement, note) = refresh_placement(&self.root, cas, target, &abs, &dest, f)?;
            if placement == ImportPlacement::Hardlinked {
                pending.0.push(dest.clone());
            }
            done_bytes += f.size;
            sink.emit(&TaskProgress {
                task_id: task_id.clone(),
                kind: TaskKind::Import,
                state: TaskState::Verifying,
                label: format!("{} ({}/{})", f.path, i + 1, manifest.files.len()),
                bytes_done: done_bytes,
                bytes_total: total_bytes,
                rate_bps: 0,
                eta_secs: None,
                endpoint: None,
                message: note.clone(),
            });
            let linked = placement != ImportPlacement::ReferencedInPlace;
            files.push(ImportedFile {
                path: f.path.clone(),
                size: f.size,
                sha256: f.sha256.clone(),
                role: f.role,
                placement,
                source_link_count: link_count(&abs),
                store_blob: if linked { cas.blob_path(&f.sha256).ok() } else { None },
                materialized: if linked { Some(dest) } else { None },
                note,
            });
        }
        write_sidecar(model_dir, target, &files)?;
        pending.0.clear();
        forget_folder(&self.root, model_dir);
        sink.emit(&TaskProgress {
            task_id,
            kind: TaskKind::Import,
            state: TaskState::Done,
            label: target.id.clone(),
            bytes_done: total_bytes,
            bytes_total: total_bytes,
            rate_bps: 0,
            eta_secs: None,
            endpoint: None,
            message: Some(Coded::new(Code::ImportDone).with("count", files.len())),
        });
        let bytes_linked = files.iter().filter(|f| f.placement != ImportPlacement::ReferencedInPlace).map(|f| f.size).sum();
        let bytes_referenced = files.iter().filter(|f| f.placement == ImportPlacement::ReferencedInPlace).map(|f| f.size).sum();
        Ok(ImportReport {
            source: target.dir.clone(),
            model_dir: model_dir.to_path_buf(),
            manifest_path,
            manifest_id: target.id.clone(),
            bytes_total: total_bytes,
            bytes_linked,
            bytes_referenced,
            elapsed_ms: started.elapsed().as_millis() as u64,
            refreshed: true,
            files,
        })
    }
}

/// A private token for one staged replacement and its temporary CAS manifest reference.
fn replacement_token() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    format!("{}-{:x}-{:x}", std::process::id(), nanos, NEXT.fetch_add(1, Ordering::Relaxed))
}

/// Prefix of one recoverable replacement-import transaction directory beside the model folder.
const REPLACE_TX_PREFIX: &str = ".plinth-import-tx-";
const REPLACE_TX_LOCK_SUFFIX: &str = ".lock";
const REPLACE_JOURNAL_FILE: &str = "journal.json";
const REPLACE_STAGE_NAME: &str = "stage";
const REPLACE_BACKUP_NAME: &str = "backup";
const REPLACE_LEGACY_PREFIX: &str = ".plinth-import-";
const REPLACE_SCHEMA: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ReplacementState {
    Staging,
    Staged,
    BackingUp,
    Publishing,
    Committing,
    Committed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ReplacementFile {
    path: String,
    size: u64,
    #[serde(default)]
    identity: Option<String>,
    #[serde(default)]
    sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ReplacementReferencedFile {
    path: String,
    source_folder: PathBuf,
    absolute: PathBuf,
    size: u64,
    sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ReplacementJournal {
    schema: u32,
    token: String,
    model_rel: String,
    manifest_id: String,
    temp_manifest: String,
    state: ReplacementState,
    #[serde(default)]
    old_manifest_sha256: Option<String>,
    #[serde(default)]
    old_sidecar_sha256: Option<String>,
    #[serde(default)]
    new_manifest_sha256: Option<String>,
    #[serde(default)]
    new_sidecar_sha256: Option<String>,
    #[serde(default)]
    old_files: Vec<ReplacementFile>,
    #[serde(default)]
    new_files: Vec<ReplacementFile>,
    #[serde(default)]
    old_ref_ids: Vec<String>,
    #[serde(default)]
    old_refs: Vec<(String, Vec<String>)>,
    #[serde(default)]
    old_hashes: Vec<String>,
    #[serde(default)]
    new_hashes: Vec<String>,
    #[serde(default)]
    old_referenced: Vec<ReplacementReferencedFile>,
    #[serde(default)]
    new_referenced: Vec<ReplacementReferencedFile>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) enum ReplacementCrashPoint {
    Staged,
    BackingUp(usize),
    BackedUp,
    Publishing(usize),
    Committing(usize),
    Committed,
}

#[cfg(test)]
thread_local! {
    static REPLACEMENT_CRASH_AT: std::cell::Cell<Option<ReplacementCrashPoint>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub(crate) fn simulate_replacement_crash_at(point: ReplacementCrashPoint) {
    REPLACEMENT_CRASH_AT.with(|slot| slot.set(Some(point)));
}

#[cfg(test)]
fn replacement_crash_point(point: ReplacementCrashPoint) {
    let hit = REPLACEMENT_CRASH_AT.with(|slot| {
        if slot.get() == Some(point) {
            slot.set(None);
            true
        } else {
            false
        }
    });
    if hit {
        panic!("test: abrupt replacement crash at {point:?}");
    }
}

#[cfg(not(test))]
fn replacement_crash_point(_point: ReplacementCrashPoint) {}

/// One live replacement transaction: a locked sibling transaction directory holds the journal,
/// the new model stage and the old model backup until the CAS commit and cleanup finish.
struct ReplacementTx {
    dir: PathBuf,
    stage: PathBuf,
    backup: PathBuf,
    journal_path: PathBuf,
    lock_path: PathBuf,
    lock: Option<std::fs::File>,
    journal: ReplacementJournal,
}

impl ReplacementTx {
    fn begin(
        parent: &Path,
        root: &Path,
        model_dir: &Path,
        token: String,
        manifest_id: String,
        temp_manifest: String,
    ) -> Result<Self> {
        let lock_path = parent.join(format!("{}{}{}", REPLACE_TX_PREFIX, token, REPLACE_TX_LOCK_SUFFIX));
        let lock_file = match fs::OpenOptions::new().create_new(true).read(true).write(true).open(&lock_path) {
            Ok(file) => file,
            Err(e) => return Err(Error::io(&lock_path, e)),
        };
        match lock_file.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => {
                let _ = fs::remove_file(&lock_path);
                return Err(Error::Internal(format!("replacement transaction lock {} is already held", lock_path.display())));
            }
            Err(std::fs::TryLockError::Error(e)) => {
                let _ = fs::remove_file(&lock_path);
                return Err(Error::io(&lock_path, e));
            }
        }
        let dir = parent.join(format!("{}{}", REPLACE_TX_PREFIX, token));
        if let Err(e) = fs::create_dir(&dir) {
            drop(lock_file);
            let _ = fs::remove_file(&lock_path);
            return Err(Error::io(&dir, e));
        }
        let model_rel = match model_dir.strip_prefix(root) {
            Ok(rel) => rel_to_string(rel),
            Err(_) => {
                drop(lock_file);
                let _ = fs::remove_file(&lock_path);
                let _ = fs::remove_dir(&dir);
                return Err(Error::InvalidRequest(format!("{} is outside the library root", model_dir.display())));
            }
        };
        let journal = ReplacementJournal {
            schema: REPLACE_SCHEMA,
            token,
            model_rel,
            manifest_id,
            temp_manifest,
            state: ReplacementState::Staging,
            old_manifest_sha256: None,
            old_sidecar_sha256: None,
            new_manifest_sha256: None,
            new_sidecar_sha256: None,
            old_files: Vec::new(),
            new_files: Vec::new(),
            old_ref_ids: Vec::new(),
            old_refs: Vec::new(),
            old_hashes: Vec::new(),
            new_hashes: Vec::new(),
            old_referenced: Vec::new(),
            new_referenced: Vec::new(),
        };
        let tx = Self {
            stage: dir.join(REPLACE_STAGE_NAME),
            backup: dir.join(REPLACE_BACKUP_NAME),
            journal_path: dir.join(REPLACE_JOURNAL_FILE),
            lock_path,
            lock: Some(lock_file),
            journal,
            dir,
        };
        if let Err(e) = tx.write_journal() {
            tx.discard();
            return Err(e);
        }
        if let Err(e) = fs::create_dir(&tx.stage).at(&tx.stage) {
            tx.discard();
            return Err(e);
        }
        if let Err(e) = replacement_sync_dir(parent)
            .and_then(|()| replacement_sync_dir(&tx.dir))
            .and_then(|()| replacement_sync_dir(&tx.stage))
        {
            tx.discard();
            return Err(e);
        }
        Ok(tx)
    }

    fn write_journal(&self) -> Result<()> {
        write_replacement_journal(&self.journal_path, &self.journal)
    }

    fn update_state(&mut self, state: ReplacementState) -> Result<()> {
        self.journal.state = state;
        self.write_journal()
    }

    /// Remove a transaction whose stage/backup operations were rolled back or discarded in-process.
    fn discard(mut self) {
        let _ = remove_replacement_tree_safe(&self.stage);
        let _ = cleanup_empty_tree(&self.backup);
        let _ = fs::remove_file(&self.journal_path);
        let _ = cleanup_empty_tree(&self.dir);
        self.lock.take();
        let _ = fs::remove_file(&self.lock_path);
    }

    /// Leave the transaction directory and journal intact for startup recovery after an in-process rollback
    /// could not restore every file; dropping `self` releases only the transaction lock.
    fn keep_for_recovery(mut self) {
        self.lock.take();
    }

    /// Remove a committed transaction: old blobs are collected, the old backup is discarded and the
    /// journal/stage/empty transaction folder and lock are removed.
    fn finish_success(mut self, cas: &mut Cas) {
        if !self.journal.old_hashes.is_empty() {
            let _ = cas.delete_unreferenced(self.journal.old_hashes.iter().map(String::as_str));
        }
        let backup_clean = cleanup_replacement_backup_committed(&self.journal, &self.backup).is_ok();
        if backup_clean {
            // The published files have already left the stage; only empty nested folders remain.
            // Remove those without deleting unexpected non-empty user content.
            let _ = cleanup_empty_tree(&self.stage);
            let _ = retire_replacement_tx_leftovers(&self.dir);
        }
        self.lock.take();
        if backup_clean {
            let _ = fs::remove_file(&self.lock_path);
        }
    }
}

fn write_replacement_journal(path: &Path, journal: &ReplacementJournal) -> Result<()> {
    let data = serde_json::to_vec_pretty(journal).map_err(|source| Error::Json { path: path.to_path_buf(), source })?;
    crate::settings::atomic_write_bytes(path, &data).at(path)?;
    if let Some(parent) = path.parent() {
        replacement_sync_dir(parent)?;
    }
    Ok(())
}

fn replacement_plain_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir() && !crate::path_safe::metadata_is_link(&meta))
}

#[cfg(unix)]
fn replacement_sync_dir(path: &Path) -> Result<()> {
    let file = fs::File::open(path).at(path)?;
    file.sync_all().at(path)?;
    Ok(())
}

#[cfg(windows)]
fn replacement_sync_dir(path: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FlushFileBuffers, FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        OPEN_EXISTING,
    };
    const GENERIC_WRITE: u32 = 0x4000_0000;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(Error::io(path, std::io::Error::last_os_error()));
    }
    let flushed = unsafe { FlushFileBuffers(handle) };
    let error = (flushed == 0).then(|| std::io::Error::last_os_error());
    unsafe { CloseHandle(handle) };
    if let Some(error) = error {
        return Err(Error::io(path, error));
    }
    Ok(())
}

#[cfg(not(any(unix, windows)))]
fn replacement_sync_dir(_path: &Path) -> Result<()> {
    Ok(())
}

fn replacement_sync_file(path: &Path) -> Result<()> {
    let file = match fs::OpenOptions::new().read(true).write(true).open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            // A read-only hardlink (for example a read-only source file) cannot be opened for
            // write; its bytes already existed before the import and directory flushing still
            // protects the new directory entry.
            return Ok(());
        }
        Err(e) => return Err(Error::io(path, e)),
    };
    file.sync_all().at(path)?;
    Ok(())
}

fn replacement_sync_tree(root: &Path, sync_files: bool) -> Result<()> {
    if !replacement_plain_dir(root) {
        if fs::symlink_metadata(root).is_ok() {
            return Err(Error::Internal(format!("replacement recovery refuses non-plain folder {}", root.display())));
        }
        return Ok(());
    }
    fn walk(dir: &Path, dirs: &mut Vec<PathBuf>, sync_files: bool) -> Result<()> {
        dirs.push(dir.to_path_buf());
        let entries = fs::read_dir(dir).at(dir)?;
        for entry in entries {
            let entry = entry.map_err(|e| Error::io(dir, e))?;
            let path = entry.path();
            let meta = fs::symlink_metadata(&path).at(&path)?;
            if crate::path_safe::metadata_is_link(&meta) {
                continue;
            }
            if meta.is_dir() {
                walk(&path, dirs, sync_files)?;
            } else if meta.is_file() && sync_files {
                replacement_sync_file(&path)?;
            }
        }
        Ok(())
    }
    let mut dirs = Vec::new();
    walk(root, &mut dirs, sync_files)?;
    for dir in dirs.iter().rev() {
        replacement_sync_dir(dir)?;
    }
    Ok(())
}

/// Resolve a journal path below a plain root, checking every existing ancestor component for a
/// link/junction before returning it. Missing parents may be created only when requested, one
/// plain directory at a time.
fn replacement_safe_path(root: &Path, rel: &str, create_parents: bool) -> Result<PathBuf> {
    let target = inside(root, rel).ok_or_else(|| Error::Internal(format!("unsafe replacement path {rel:?}")))?;
    match fs::symlink_metadata(root) {
        Ok(meta) => {
            if crate::path_safe::metadata_is_link(&meta) || !meta.is_dir() {
                return Err(Error::Internal(format!("replacement recovery refuses non-folder root {}", root.display())));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if !create_parents {
                return Ok(target);
            }
            if let Some(parent) = root.parent() {
                fs::create_dir_all(parent).at(parent)?;
            }
            match fs::create_dir(root) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    let meta = fs::symlink_metadata(root).at(root)?;
                    if crate::path_safe::metadata_is_link(&meta) || !meta.is_dir() {
                        return Err(Error::Internal(format!("replacement recovery refuses non-folder root {}", root.display())));
                    }
                }
                Err(e) => return Err(Error::io(root, e)),
            }
        }
        Err(e) => return Err(Error::io(root, e)),
    }
    let rel_path = target
        .strip_prefix(root)
        .map_err(|_| Error::Internal(format!("unsafe replacement path {rel:?}")))?;
    let mut cur = root.to_path_buf();
    let components: Vec<_> = rel_path.components().collect();
    for (i, component) in components.iter().enumerate() {
        let std::path::Component::Normal(name) = component else {
            return Err(Error::Internal(format!("unsafe replacement path {rel:?}")));
        };
        cur.push(name);
        let last = i + 1 == components.len();
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if crate::path_safe::metadata_is_link(&meta) {
                    return Err(Error::Internal(format!("replacement recovery refuses link/junction at {}", cur.display())));
                }
                if !last && !meta.is_dir() {
                    return Err(Error::Internal(format!("replacement recovery refuses non-folder ancestor {}", cur.display())));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if last || !create_parents {
                    return Ok(target);
                }
                match fs::create_dir(&cur) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                        let meta = fs::symlink_metadata(&cur).at(&cur)?;
                        if crate::path_safe::metadata_is_link(&meta) || !meta.is_dir() {
                            return Err(Error::Internal(format!("replacement recovery refuses non-folder ancestor {}", cur.display())));
                        }
                    }
                    Err(e) => return Err(Error::io(&cur, e)),
                }
            }
            Err(e) => return Err(Error::io(&cur, e)),
        }
    }
    Ok(target)
}

/// Remove plain files and directories under root without following links/junctions; leaves any
/// link/special entry and its parent directories in place. Returns true when root was removed.
fn remove_replacement_tree_safe(root: &Path) -> Result<bool> {
    let meta = match fs::symlink_metadata(root) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(true),
        Err(e) => return Err(Error::io(root, e)),
    };
    if crate::path_safe::metadata_is_link(&meta) || !meta.is_dir() {
        return Ok(false);
    }
    let mut all_gone = true;
    for entry in fs::read_dir(root).at(root)? {
        let entry = entry.map_err(|e| Error::io(root, e))?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).at(&path)?;
        if meta.is_dir() && !crate::path_safe::metadata_is_link(&meta) {
            if !remove_replacement_tree_safe(&path)? {
                all_gone = false;
            }
        } else if meta.is_file() && !crate::path_safe::metadata_is_link(&meta) {
            fs::remove_file(&path).at(&path)?;
        } else {
            all_gone = false;
        }
    }
    if all_gone {
        fs::remove_dir(root).at(root)?;
        Ok(true)
    } else {
        Ok(false)
    }
}

/// Move any non-empty leftover transaction folder out of the transaction prefix so it is only
/// preserved user content, never retried as a pending recovery on the next mutation or open.
fn retire_replacement_tx_leftovers(tx_dir: &Path) -> Result<()> {
    let _ = fs::remove_file(tx_dir.join(REPLACE_JOURNAL_FILE));
    if cleanup_empty_tree(tx_dir) {
        return Ok(());
    }
    if !replacement_plain_dir(tx_dir) {
        return Ok(());
    }
    let Some(parent) = tx_dir.parent() else { return Ok(()) };
    let Some(name) = tx_dir.file_name().and_then(|n| n.to_str()) else { return Ok(()) };
    let token = name.strip_prefix(REPLACE_TX_PREFIX).unwrap_or(name);
    for attempt in 0..1024u32 {
        let candidate = if attempt == 0 {
            parent.join(format!(".plinth-import-kept-{}", token))
        } else {
            parent.join(format!(".plinth-import-kept-{}-{}", token, attempt))
        };
        match fs::symlink_metadata(&candidate) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                fs::rename(tx_dir, &candidate).at(&candidate)?;
                cleanup_empty_tree(&candidate);
                replacement_sync_dir(parent)?;
                return Ok(());
            }
            Ok(_) => continue,
            Err(e) => return Err(Error::io(&candidate, e)),
        }
    }
    Err(Error::Internal(format!("cannot choose a preservation name for replacement leftovers {}", tx_dir.display())))
}

fn sync_replacement_rollback_durability(cas: &Cas, model_dir: &Path, tx_dir: &Path) -> Result<()> {
    replacement_sync_tree(model_dir, true)?;
    let backup = tx_dir.join(REPLACE_BACKUP_NAME);
    if replacement_plain_dir(&backup) {
        replacement_sync_tree(&backup, false)?;
    }
    replacement_sync_dir(&cas.root())?;
    replacement_sync_dir(tx_dir)?;
    Ok(())
}

/// After a committed replacement, remove only old model backup files whose identity matches the
/// journal; unrecognized files a person placed in the backup stay in place.
fn cleanup_replacement_backup_committed(journal: &ReplacementJournal, backup: &Path) -> Result<()> {
    if !replacement_plain_dir(backup) {
        if fs::symlink_metadata(backup).is_ok() {
            return Ok(());
        }
        return Ok(());
    }
    let old_map: BTreeMap<String, &ReplacementFile> = journal.old_files.iter().map(|f| (normalize_rel(&f.path), f)).collect();
    fn walk(dir: &Path, backup: &Path, old_map: &BTreeMap<String, &ReplacementFile>) -> Result<()> {
        for entry in fs::read_dir(dir).at(dir)? {
            let entry = entry.map_err(|e| Error::io(dir, e))?;
            let path = entry.path();
            let meta = fs::symlink_metadata(&path).at(&path)?;
            if crate::path_safe::metadata_is_link(&meta) {
                continue;
            }
            if meta.is_dir() {
                walk(&path, backup, old_map)?;
            } else if meta.is_file() {
                let rel = path.strip_prefix(backup).map(rel_to_string).unwrap_or_default();
                if rel.is_empty() {
                    continue;
                }
                if let Some(old) = old_map.get(&normalize_rel(&rel)) {
                    if replacement_file_matches(&path, old) {
                        fs::remove_file(&path).at(&path)?;
                    }
                }
            }
        }
        Ok(())
    }
    walk(backup, backup, &old_map)?;
    cleanup_empty_tree(backup);
    Ok(())
}

/// Remove empty directories under `root` bottom-up and `root` itself if it becomes empty.
/// Files, links and directories holding any non-empty content (a user file) are kept.
fn cleanup_empty_tree(root: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(root) else { return false };
    if !meta.is_dir() || crate::path_safe::metadata_is_link(&meta) {
        return false;
    }
    let Ok(entries) = fs::read_dir(root) else { return false };
    let mut all_gone = true;
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            all_gone = false;
            continue;
        };
        if meta.is_dir() && !crate::path_safe::metadata_is_link(&meta) {
            if !cleanup_empty_tree(&path) {
                all_gone = false;
            }
        } else {
            all_gone = false;
        }
    }
    if all_gone && fs::remove_dir(root).is_ok() {
        true
    } else {
        false
    }
}

/// Only plain files, rejecting symlinks/junctions/special entries; used for staging and legacy trees.
fn replacement_walk_files(base: &Path, dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    let entries = fs::read_dir(dir).at(dir)?;
    for entry in entries {
        let entry = entry.map_err(|e| Error::io(dir, e))?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).at(&path)?;
        if crate::path_safe::metadata_is_link(&meta) || (!meta.is_dir() && !meta.is_file()) {
            return Err(Error::InvalidRequest(format!("{} is a link or special file and cannot be part of a replacement transaction", path.display())));
        }
        if meta.is_dir() {
            replacement_walk_files(base, &path, out)?;
        } else if meta.is_file() {
            out.push(path);
        }
    }
    let _ = base;
    Ok(())
}

fn replacement_file_matches(path: &Path, file: &ReplacementFile) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else { return false };
    if !meta.is_file() || crate::path_safe::metadata_is_link(&meta) || meta.len() != file.size {
        return false;
    }
    let mut identity_verified = false;
    if let Some(expected) = &file.identity {
        if !filelock::identity_of(path).ok().is_some_and(|id| id.token() == *expected) {
            return false;
        }
        identity_verified = true;
    }
    if let Some(expected) = &file.sha256 {
        return match sha256_file(path) {
            Ok((hash, size)) => hash == *expected && size == file.size,
            // On Windows our own held FolderSettingsLock sidecar (a manifest-owned file named
            // plinth.model.json.lock) cannot be read back while its byte lock is held; the
            // identity and size checks already passed and the lock prevents concurrent writes.
            Err(CoreError::Io { source, .. })
                if cfg!(windows)
                    && identity_verified
                    && matches!(source.raw_os_error(), Some(32) | Some(33))
                    && path.file_name().is_some_and(|name| name == "plinth.model.json.lock") =>
            {
                true
            }
            Err(_) => false,
        };
    }
    true
}

fn replacement_manifest_bytes_match(path: &Path, expected: &str) -> bool {
    crate::path_safe::is_plain_file(path) && fs::read(path).ok().is_some_and(|bytes| sha256_bytes(&bytes) == expected)
}

fn fill_replacement_journal(
    journal: &mut ReplacementJournal,
    lib: &Library,
    model_dir: &Path,
    old_plan: &super::RemovalPlan,
    cas: &Cas,
    files: &[ImportedFile],
    staging: &Path,
) -> Result<()> {
    let old_manifest_path = model_dir.join(MANIFEST_FILE);
    let old_manifest_bytes = crate::path_safe::is_plain_file(&old_manifest_path).then(|| fs::read(&old_manifest_path).ok()).flatten();
    let old_manifest_sha = old_manifest_bytes.as_ref().map(|bytes| sha256_bytes(bytes));
    let old_manifest: Option<Variant> = old_manifest_bytes
        .as_ref()
        .and_then(|bytes| serde_json::from_slice::<Variant>(bytes).ok());
    let old_sha_map: BTreeMap<String, String> = old_manifest
        .as_ref()
        .map(|m| m.files.iter().map(|f| (normalize_rel(&f.path), f.sha256.clone())).collect())
        .unwrap_or_default();
    let old_sidecar_path = model_dir.join(IMPORT_SIDECAR);
    let old_sidecar_bytes = crate::path_safe::is_plain_file(&old_sidecar_path)
        .then(|| fs::read(&old_sidecar_path).ok())
        .flatten();
    let old_sidecar_sha = old_sidecar_bytes.as_ref().map(|bytes| sha256_bytes(bytes));
    let mut old_referenced: Vec<ReplacementReferencedFile> = match old_sidecar_bytes
        .as_ref()
        .and_then(|bytes| serde_json::from_slice::<ImportSidecar>(bytes).ok())
    {
        Some(side) => {
            let source_folder = side.source_folder;
            side.referenced
                .into_iter()
                .map(|r| ReplacementReferencedFile {
                    path: r.path,
                    source_folder: source_folder.clone(),
                    absolute: r.absolute,
                    size: r.size,
                    sha256: r.sha256,
                })
                .collect()
        }
        None => Vec::new(),
    };
    old_referenced.sort_by(|a, b| normalize_rel(&a.path).cmp(&normalize_rel(&b.path)));

    let mut old_files = Vec::new();
    for f in &old_plan.library_files {
        if !crate::path_safe::is_plain_file(&f.path) {
            continue;
        }
        let rel = f.path.strip_prefix(model_dir).map_err(|_| {
            Error::InvalidRequest(format!("{} is outside the model folder", f.path.display()))
        })?;
        let rel_string = rel_to_string(rel);
        let meta = fs::metadata(&f.path).at(&f.path)?;
        let identity = filelock::identity_of(&f.path).ok().map(|id| id.token());
        let sha256 = if rel_string == MANIFEST_FILE {
            old_manifest_sha.clone()
        } else if rel_string == IMPORT_SIDECAR {
            old_sidecar_sha.clone()
        } else {
            match digests::recorded(lib.root(), &f.path) {
                Some(hash) => Some(hash),
                None => match sha256_file(&f.path) {
                    Ok((hash, _)) => Some(hash),
                    // The held settings lock sidecar named like a manifest file can be unreadable on
                    // Windows; fall back to its manifest digest when identity will still be checked.
                    Err(CoreError::Io { source, .. })
                        if cfg!(windows)
                            && matches!(source.raw_os_error(), Some(32) | Some(33))
                            && rel_string == "plinth.model.json.lock" =>
                    {
                        old_sha_map.get(&normalize_rel(&rel_string)).cloned()
                    }
                    Err(e) => return Err(e.into()),
                },
            }
        };
        old_files.push(ReplacementFile { path: rel_string, size: meta.len(), identity, sha256 });
    }
    old_files.sort_by(|a, b| a.path.cmp(&b.path));

    let new_manifest_path = staging.join(MANIFEST_FILE);
    let new_manifest_bytes = fs::read(&new_manifest_path).at(&new_manifest_path)?;
    let new_manifest_sha = sha256_bytes(&new_manifest_bytes);
    let new_manifest: Variant = serde_json::from_slice(&new_manifest_bytes).map_err(|source| Error::Json {
        path: new_manifest_path.clone(),
        source,
    })?;
    let new_sidecar_path = staging.join(IMPORT_SIDECAR);
    let new_sidecar_bytes = crate::path_safe::is_plain_file(&new_sidecar_path)
        .then(|| fs::read(&new_sidecar_path).ok())
        .flatten();
    let new_sidecar_sha = new_sidecar_bytes.as_ref().map(|bytes| sha256_bytes(bytes));
    let mut new_referenced: Vec<ReplacementReferencedFile> = match new_sidecar_bytes.as_ref() {
        Some(bytes) => {
            let side: ImportSidecar = serde_json::from_slice(bytes).map_err(|source| Error::Json {
                path: new_sidecar_path.clone(),
                source,
            })?;
            let source_folder = side.source_folder;
            side.referenced
                .into_iter()
                .map(|r| ReplacementReferencedFile {
                    path: r.path,
                    source_folder: source_folder.clone(),
                    absolute: r.absolute,
                    size: r.size,
                    sha256: r.sha256,
                })
                .collect()
        }
        None => Vec::new(),
    };
    new_referenced.sort_by(|a, b| normalize_rel(&a.path).cmp(&normalize_rel(&b.path)));
    let new_sha_map: BTreeMap<String, String> = files.iter().map(|f| (normalize_rel(&f.path), f.sha256.clone())).collect();
    let mut staged_paths = Vec::new();
    replacement_walk_files(staging, staging, &mut staged_paths)?;
    let mut new_files = Vec::new();
    for path in staged_paths {
        let rel = path.strip_prefix(staging).map(|p| rel_to_string(p)).unwrap_or_default();
        if rel.is_empty() {
            continue;
        }
        let meta = fs::metadata(&path).at(&path)?;
        let identity = filelock::identity_of(&path).ok().map(|id| id.token());
        let sha256 = if rel == MANIFEST_FILE {
            Some(new_manifest_sha.clone())
        } else if rel == IMPORT_SIDECAR {
            new_sidecar_sha.clone()
        } else {
            new_sha_map.get(&normalize_rel(&rel)).cloned()
        };
        new_files.push(ReplacementFile { path: rel, size: meta.len(), identity, sha256 });
    }
    new_files.sort_by(|a, b| a.path.cmp(&b.path));

    let old_ref_ids = lib.removal_ref_ids(model_dir, old_plan.manifest_id.as_deref());
    let old_refs: Vec<(String, Vec<String>)> = old_ref_ids
        .iter()
        .map(|id| {
            let mut hashes: Vec<String> = cas
                .index()
                .blobs
                .iter()
                .filter(|(_, e)| e.manifests.contains(id))
                .map(|(h, _)| h.clone())
                .collect();
            hashes.sort();
            (id.clone(), hashes)
        })
        .collect();
    let old_hashes: Vec<String> = old_plan
        .blobs
        .iter()
        .filter_map(|b| b.path.file_name().and_then(|n| n.to_str()).map(str::to_string))
        .collect();

    journal.old_manifest_sha256 = old_manifest_sha;
    journal.old_sidecar_sha256 = old_sidecar_sha;
    journal.new_manifest_sha256 = Some(new_manifest_sha);
    journal.new_sidecar_sha256 = new_sidecar_sha;
    journal.old_files = old_files;
    journal.new_files = new_files;
    journal.old_ref_ids = old_ref_ids;
    journal.old_refs = old_refs;
    journal.old_hashes = old_hashes;
    journal.new_hashes = blob_hashes(files);
    journal.old_referenced = old_referenced;
    journal.new_referenced = new_referenced;
    let _ = new_manifest;
    Ok(())
}

fn replacement_new_identity_ok(cas: &Cas, journal: &ReplacementJournal, model_dir: &Path) -> Result<()> {
    let Some(expected_manifest) = &journal.new_manifest_sha256 else {
        return Err(Error::Internal("replacement journal has no new manifest identity".into()));
    };
    let manifest_path = replacement_safe_path(model_dir, MANIFEST_FILE, false)?;
    if !replacement_manifest_bytes_match(&manifest_path, expected_manifest) {
        return Err(Error::Internal(format!("{} does not match the replacement's new manifest identity", manifest_path.display())));
    }
    if let Some(expected_sidecar) = &journal.new_sidecar_sha256 {
        let sidecar_path = replacement_safe_path(model_dir, IMPORT_SIDECAR, false)?;
        if !replacement_manifest_bytes_match(&sidecar_path, expected_sidecar) {
            return Err(Error::Internal(format!("{} does not match the replacement's new sidecar identity", sidecar_path.display())));
        }
    }
    replacement_referenced_identity_ok(journal, model_dir)?;
    for file in &journal.new_files {
        let path = replacement_safe_path(model_dir, &file.path, false)?;
        if !replacement_file_matches(&path, file) {
            return Err(Error::Internal(format!("{} does not match the replacement's new model identity", path.display())));
        }
    }
    for hash in &journal.new_hashes {
        let Some(entry) = cas.entry(hash) else {
            return Err(Error::Internal(format!("replacement new blob {hash} is missing from the store index")));
        };
        if !cas.has_blob(hash, entry.size) {
            return Err(Error::Internal(format!("replacement new blob {hash} is missing from the store")));
        }
    }
    Ok(())
}

fn replacement_sidecar_referenced_files_ok(sidecar: &ImportSidecar, manifest: &Variant) -> Result<()> {
    if sidecar.schema != 1 {
        return Err(Error::Internal(format!("replacement sidecar has unsupported schema {}", sidecar.schema)));
    }
    let manifest_files: BTreeMap<String, &ManifestFile> = manifest
        .files
        .iter()
        .map(|file| (normalize_rel(&file.path), file))
        .collect();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for referenced in &sidecar.referenced {
        let norm = normalize_rel(&referenced.path);
        if !seen.insert(norm.clone()) {
            return Err(Error::Internal(format!("replacement sidecar references {:?} twice", referenced.path)));
        }
        let Some(manifest_file) = manifest_files.get(&norm) else {
            return Err(Error::Internal(format!(
                "replacement referenced file {:?} is not listed by the new manifest",
                referenced.path
            )));
        };
        if manifest_file.size != referenced.size || manifest_file.sha256 != referenced.sha256 {
            return Err(Error::Internal(format!(
                "replacement referenced file {:?} does not match the new manifest identity",
                referenced.path
            )));
        }
        let expected_path = inside(&sidecar.source_folder, &referenced.path).ok_or_else(|| {
            Error::Internal(format!("unsafe replacement referenced path {:?}", referenced.path))
        })?;
        if expected_path != referenced.absolute {
            return Err(Error::Internal(format!(
                "replacement referenced path {} is not the recorded source-relative path {}",
                referenced.absolute.display(),
                expected_path.display()
            )));
        }
        let source_root = fs::canonicalize(&sidecar.source_folder).map_err(|_| {
            Error::Internal(format!(
                "replacement referenced source folder {} is missing or unreadable; cannot verify new model identity",
                sidecar.source_folder.display()
            ))
        })?;
        let meta = fs::metadata(&referenced.absolute).map_err(|_| {
            Error::Internal(format!(
                "replacement referenced file {} is missing; cannot verify new model identity",
                referenced.absolute.display()
            ))
        })?;
        if !meta.is_file() {
            return Err(Error::Internal(format!(
                "replacement referenced path {} is not a plain file",
                referenced.absolute.display()
            )));
        }
        if meta.len() != referenced.size {
            return Err(Error::Internal(format!(
                "replacement referenced file {} size changed (expected {}, got {})",
                referenced.absolute.display(),
                referenced.size,
                meta.len()
            )));
        }
        let real = fs::canonicalize(&referenced.absolute).map_err(|_| {
            Error::Internal(format!(
                "replacement referenced file {} cannot be resolved; cannot verify source containment",
                referenced.absolute.display()
            ))
        })?;
        if !real.starts_with(&source_root) {
            return Err(Error::Internal(format!(
                "replacement referenced file {} resolves outside its source folder {}",
                referenced.absolute.display(),
                sidecar.source_folder.display()
            )));
        }
        let (actual, size) = sha256_file(&referenced.absolute).map_err(|e| {
            Error::Internal(format!(
                "cannot hash replacement referenced file {} during recovery: {e}",
                referenced.absolute.display()
            ))
        })?;
        if size != referenced.size || actual != referenced.sha256 {
            return Err(Error::Internal(format!(
                "replacement referenced file {} content changed (expected sha256 {}, got {})",
                referenced.absolute.display(),
                referenced.sha256,
                actual
            )));
        }
    }
    Ok(())
}

fn replacement_referenced_identity_ok(journal: &ReplacementJournal, model_dir: &Path) -> Result<()> {
    let sidecar_path = replacement_safe_path(model_dir, IMPORT_SIDECAR, false)?;
    if !crate::path_safe::is_plain_file(&sidecar_path) {
        return Err(Error::Internal(format!(
            "replacement recovery cannot find the new import sidecar {}; refusing to trust referenced-in-place files",
            sidecar_path.display()
        )));
    }
    let sidecar_bytes = fs::read(&sidecar_path).at(&sidecar_path)?;
    let sidecar: ImportSidecar = serde_json::from_slice(&sidecar_bytes).map_err(|source| Error::Json {
        path: sidecar_path.clone(),
        source,
    })?;
    if sidecar.schema != 1 {
        return Err(Error::Internal(format!(
            "replacement sidecar {} has unsupported schema {}",
            sidecar_path.display(),
            sidecar.schema
        )));
    }
    if sidecar.referenced.len() != journal.new_referenced.len() {
        return Err(Error::Internal(format!(
            "replacement journal records {} referenced-in-place files but its sidecar records {}",
            journal.new_referenced.len(),
            sidecar.referenced.len()
        )));
    }
    let mut journal_refs: BTreeMap<String, &ReplacementReferencedFile> = BTreeMap::new();
    for entry in &journal.new_referenced {
        let norm = normalize_rel(&entry.path);
        if journal_refs.insert(norm, entry).is_some() {
            return Err(Error::Internal(format!("replacement journal lists referenced file {:?} twice", entry.path)));
        }
    }
    for referenced in &sidecar.referenced {
        let norm = normalize_rel(&referenced.path);
        let Some(entry) = journal_refs.remove(&norm) else {
            return Err(Error::Internal(format!(
                "replacement sidecar references {:?} but the journal has no matching identity",
                referenced.path
            )));
        };
        if entry.path != referenced.path
            || entry.absolute != referenced.absolute
            || entry.source_folder != sidecar.source_folder
            || entry.size != referenced.size
            || entry.sha256 != referenced.sha256
        {
            return Err(Error::Internal(format!(
                "replacement journal identity for referenced file {:?} does not match its sidecar",
                referenced.path
            )));
        }
    }
    if !journal_refs.is_empty() {
        return Err(Error::Internal("replacement journal lists referenced files missing from its sidecar".into()));
    }

    let manifest_path = replacement_safe_path(model_dir, MANIFEST_FILE, false)?;
    let manifest = Variant::load(&manifest_path)?;
    let manifest_files: BTreeMap<String, &ManifestFile> = manifest
        .files
        .iter()
        .map(|file| (normalize_rel(&file.path), file))
        .collect();
    let materialized: BTreeSet<String> = journal
        .new_files
        .iter()
        .map(|file| normalize_rel(&file.path))
        .filter(|path| path != &normalize_rel(MANIFEST_FILE) && path != &normalize_rel(IMPORT_SIDECAR))
        .collect();
    let referenced_paths: BTreeSet<String> = journal.new_referenced.iter().map(|entry| normalize_rel(&entry.path)).collect();
    for (path, _) in &manifest_files {
        if !materialized.contains(path) && !referenced_paths.contains(path) {
            return Err(Error::Internal(format!(
                "replacement manifest file {path:?} is neither materialized nor recorded as referenced-in-place"
            )));
        }
    }
    replacement_sidecar_referenced_files_ok(&sidecar, &manifest)
}

fn replacement_rollback_files(journal: &ReplacementJournal, tx_dir: &Path, model_dir: &Path) -> Result<()> {
    let backup_dir = tx_dir.join(REPLACE_BACKUP_NAME);
    if let Some(sha) = &journal.old_manifest_sha256 {
        let backup_manifest = replacement_safe_path(&backup_dir, MANIFEST_FILE, false)?;
        let model_manifest = replacement_safe_path(model_dir, MANIFEST_FILE, false)?;
        let in_backup = replacement_manifest_bytes_match(&backup_manifest, sha);
        let in_model = replacement_manifest_bytes_match(&model_manifest, sha);
        if !in_backup && !in_model {
            return Err(Error::Internal(format!(
                "replacement recovery cannot verify the old manifest identity (sha256 {sha}); keeping {} for inspection",
                tx_dir.display()
            )));
        }
    }
    if let Some(sha) = &journal.old_sidecar_sha256 {
        let backup_sidecar = replacement_safe_path(&backup_dir, IMPORT_SIDECAR, false)?;
        let model_sidecar = replacement_safe_path(model_dir, IMPORT_SIDECAR, false)?;
        let in_backup = replacement_manifest_bytes_match(&backup_sidecar, sha);
        let in_model = replacement_manifest_bytes_match(&model_sidecar, sha);
        if !in_backup && !in_model {
            return Err(Error::Internal(format!(
                "replacement recovery cannot verify the old sidecar identity (sha256 {sha}); keeping {} for inspection",
                tx_dir.display()
            )));
        }
    }
    let old_map: BTreeMap<String, &ReplacementFile> = journal.old_files.iter().map(|f| (normalize_rel(&f.path), f)).collect();
    let new_map: BTreeMap<String, &ReplacementFile> = journal.new_files.iter().map(|f| (normalize_rel(&f.path), f)).collect();

    // Remove new files that were published before the crash, but leave any old file that is still
    // in the model folder untouched: a crash during backup can happen before an old file was moved.
    let mut removed = Vec::new();
    for file in &journal.new_files {
        let dest = replacement_safe_path(model_dir, &file.path, false)?;
        let meta = match fs::symlink_metadata(&dest) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(Error::io(&dest, e)),
        };
        if crate::path_safe::metadata_is_link(&meta) || !meta.is_file() {
            return Err(Error::Internal(format!("replacement recovery found a non-plain entry at {}; keeping {}", dest.display(), tx_dir.display())));
        }
        let norm = normalize_rel(&file.path);
        let is_old = old_map.get(&norm).is_some_and(|old| replacement_file_matches(&dest, old));
        if is_old {
            continue;
        }
        if replacement_file_matches(&dest, file) {
            fs::remove_file(&dest).at(&dest)?;
            removed.push(dest);
        } else {
            return Err(Error::Internal(format!(
                "replacement recovery found an unrecognized file at {}; keeping {} for inspection",
                dest.display(),
                tx_dir.display()
            )));
        }
    }
    prune_empty_parents(model_dir, &removed);

    // Restore every old Plinth-owned file from the backup (or prove it never left the model folder).
    for file in &journal.old_files {
        let dest = replacement_safe_path(model_dir, &file.path, true)?;
        let backup = replacement_safe_path(&backup_dir, &file.path, false)?;
        let backup_exists = match fs::symlink_metadata(&backup) {
            Ok(meta) => {
                if crate::path_safe::metadata_is_link(&meta) || !meta.is_file() {
                    return Err(Error::Internal(format!("replacement backup {} is not a plain file; keeping {}", backup.display(), tx_dir.display())));
                }
                true
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => return Err(Error::io(&backup, e)),
        };
        if backup_exists {
            if !replacement_file_matches(&backup, file) {
                return Err(Error::Internal(format!(
                    "replacement backup file {} does not match the old model identity; keeping {} for inspection",
                    backup.display(),
                    tx_dir.display()
                )));
            }
            match fs::symlink_metadata(&dest) {
                Ok(meta) => {
                    if crate::path_safe::metadata_is_link(&meta) || !meta.is_file() {
                        return Err(Error::Internal(format!("replacement recovery found a non-plain entry at {}; keeping {}", dest.display(), tx_dir.display())));
                    }
                    if replacement_file_matches(&dest, file) {
                        fs::remove_file(&backup).at(&backup)?;
                        continue;
                    }
                    let norm = normalize_rel(&file.path);
                    let is_new = new_map.get(&norm).is_some_and(|new| replacement_file_matches(&dest, new));
                    if !is_new {
                        return Err(Error::Internal(format!(
                            "replacement recovery found an unexpected file at {} while restoring the old model; keeping {} for inspection",
                            dest.display(),
                            tx_dir.display()
                        )));
                    }
                    fs::remove_file(&dest).at(&dest)?;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(Error::io(&dest, e)),
            }
            let dest = replacement_safe_path(model_dir, &file.path, true)?;
            fs::rename(&backup, &dest).at(&dest)?;
        } else if !replacement_file_matches(&dest, file) {
            return Err(Error::Internal(format!(
                "old model file {} is missing from both the backup and the model folder; keeping {} for inspection",
                dest.display(),
                tx_dir.display()
            )));
        }
    }

    if let Some(sha) = &journal.old_manifest_sha256 {
        let path = replacement_safe_path(model_dir, MANIFEST_FILE, false)?;
        if !replacement_manifest_bytes_match(&path, sha) {
            return Err(Error::Internal(format!("restored old manifest {} does not match its recorded identity", path.display())));
        }
    }
    if let Some(sha) = &journal.old_sidecar_sha256 {
        let path = replacement_safe_path(model_dir, IMPORT_SIDECAR, false)?;
        if !replacement_manifest_bytes_match(&path, sha) {
            return Err(Error::Internal(format!("restored old sidecar {} does not match its recorded identity", path.display())));
        }
    }
    for file in &journal.old_files {
        let dest = replacement_safe_path(model_dir, &file.path, false)?;
        if !replacement_file_matches(&dest, file) {
            return Err(Error::Internal(format!("restored old model file {} does not match its recorded identity", dest.display())));
        }
    }
    Ok(())
}

fn replacement_temp_hashes(cas: &Cas, temp_manifest: &str) -> Vec<String> {
    let mut hashes: Vec<String> = cas
        .index()
        .blobs
        .iter()
        .filter(|(_, entry)| entry.manifests.contains(temp_manifest))
        .map(|(hash, _)| hash.clone())
        .collect();
    hashes.sort();
    hashes
}

fn replacement_rollback_cas(cas: &mut Cas, journal: &ReplacementJournal) -> Result<()> {
    let temp_hashes = replacement_temp_hashes(cas, &journal.temp_manifest);
    let restoring_commit = matches!(journal.state, ReplacementState::Committing | ReplacementState::Committed);
    if restoring_commit {
        for id in &journal.old_ref_ids {
            cas.remove_manifest(id)?;
        }
        for hash in &journal.new_hashes {
            cas.remove_refs(&journal.manifest_id, [hash.as_str()])?;
        }
        cas.remove_manifest(&journal.temp_manifest)?;
        for (id, hashes) in &journal.old_refs {
            let surviving: Vec<&str> = hashes.iter().map(String::as_str).filter(|hash| cas.entry(hash).is_some()).collect();
            if !surviving.is_empty() {
                cas.add_refs(id, surviving)?;
            }
        }
    } else {
        cas.remove_manifest(&journal.temp_manifest)?;
    }
    let mut cleanup: Vec<String> = temp_hashes;
    cleanup.extend(journal.new_hashes.iter().cloned());
    cleanup.sort();
    cleanup.dedup();
    if !cleanup.is_empty() {
        let _ = cas.delete_unreferenced(cleanup.iter().map(String::as_str))?;
    }
    Ok(())
}

fn replacement_complete_commit(cas: &mut Cas, journal: &mut ReplacementJournal, model_dir: &Path, tx_dir: &Path) -> Result<()> {
    for id in &journal.old_ref_ids {
        cas.remove_manifest(id)?;
    }
    if !journal.new_hashes.is_empty() {
        cas.add_refs(&journal.manifest_id, journal.new_hashes.iter().map(String::as_str))?;
    }
    cas.remove_manifest(&journal.temp_manifest)?;
    for hash in &journal.new_hashes {
        if let Ok(blob) = cas.blob_path(hash) {
            if let Some(parent) = blob.parent() {
                if parent.exists() {
                    replacement_sync_dir(parent)?;
                }
            }
        }
    }
    replacement_sync_dir(&cas.root())?;
    replacement_sync_tree(model_dir, false)?;
    replacement_sync_dir(tx_dir)?;
    journal.state = ReplacementState::Committed;
    write_replacement_journal(&tx_dir.join(REPLACE_JOURNAL_FILE), journal)
}

fn replacement_cleanup_committed(cas: &mut Cas, journal: &ReplacementJournal, tx_dir: &Path) -> Result<()> {
    if !journal.old_hashes.is_empty() {
        let _ = cas.delete_unreferenced(journal.old_hashes.iter().map(String::as_str));
    }
    let backup = tx_dir.join(REPLACE_BACKUP_NAME);
    cleanup_replacement_backup_committed(journal, &backup)?;
    let stage = tx_dir.join(REPLACE_STAGE_NAME);
    if replacement_plain_dir(&stage) {
        // Normally only empty nested folders are left; preserve any unexpected non-empty content.
        let _ = cleanup_empty_tree(&stage);
    }
    retire_replacement_tx_leftovers(tx_dir)?;
    Ok(())
}

fn replacement_cleanup_rolled_back(tx_dir: &Path) -> Result<()> {
    let stage = tx_dir.join(REPLACE_STAGE_NAME);
    if replacement_plain_dir(&stage) {
        let _ = remove_replacement_tree_safe(&stage)?;
    }
    let backup = tx_dir.join(REPLACE_BACKUP_NAME);
    if replacement_plain_dir(&backup) && !cleanup_empty_tree(&backup) && fs::symlink_metadata(&backup).is_ok() {
        return Err(Error::Internal(format!(
            "replacement recovery restored the old model but the backup folder {} still holds unrecognized content; keeping it for inspection",
            backup.display()
        )));
    }
    let _ = fs::remove_file(tx_dir.join(REPLACE_JOURNAL_FILE));
    cleanup_empty_tree(tx_dir);
    Ok(())
}

fn replacement_dir_has_files(dir: &Path) -> Result<bool> {
    if !replacement_plain_dir(dir) {
        return Ok(false);
    }
    let mut files = Vec::new();
    match replacement_walk_files(dir, dir, &mut files) {
        Ok(()) => Ok(!files.is_empty()),
        Err(_) => Ok(true),
    }
}

fn recover_replacement_tx_without_journal(tx_dir: &Path) -> Result<bool> {
    let mut changed = false;
    let entries = fs::read_dir(tx_dir).at(tx_dir)?;
    for entry in entries {
        let entry = entry.map_err(|e| Error::io(tx_dir, e))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        if name.starts_with(".plinth-write-") && name.ends_with(".tmp") && crate::path_safe::is_plain_file(&path) {
            if fs::remove_file(&path).is_ok() {
                changed = true;
            }
        }
    }
    if cleanup_empty_tree(tx_dir) {
        changed = true;
    } else if replacement_plain_dir(tx_dir) {
        retire_replacement_tx_leftovers(tx_dir)?;
        changed = true;
    }
    Ok(changed)
}

fn recover_replacement_tx_locked(root: &Path, tx_dir: &Path, cas: &mut Cas, settings_locked: bool) -> Result<bool> {
    let journal_path = tx_dir.join(REPLACE_JOURNAL_FILE);
    let bytes = match fs::read(&journal_path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return recover_replacement_tx_without_journal(tx_dir),
        Err(e) => return Err(Error::io(&journal_path, e)),
    };
    let mut journal: ReplacementJournal = serde_json::from_slice(&bytes).map_err(|source| Error::Json {
        path: journal_path.clone(),
        source,
    })?;
    if journal.schema != REPLACE_SCHEMA {
        return Err(Error::InvalidRequest(format!(
            "replacement journal {} has unsupported schema {}; keeping it for inspection",
            journal_path.display(),
            journal.schema
        )));
    }
    let name = tx_dir
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| Error::InvalidRequest(format!("invalid replacement transaction path {}", tx_dir.display())))?;
    let token = name
        .strip_prefix(REPLACE_TX_PREFIX)
        .ok_or_else(|| Error::InvalidRequest(format!("{} is not a replacement transaction folder", tx_dir.display())))?;
    if journal.token != token {
        return Err(Error::InvalidRequest(format!(
            "replacement journal token does not match its folder {}; keeping it for inspection",
            tx_dir.display()
        )));
    }
    let parent = tx_dir
        .parent()
        .ok_or_else(|| Error::InvalidRequest(format!("replacement transaction {} has no parent", tx_dir.display())))?;
    let model_dir = parent.join("imported");
    let Ok(model_rel) = model_dir.strip_prefix(root) else {
        return Err(Error::InvalidRequest(format!("replacement target {} is outside the library", model_dir.display())));
    };
    if journal.model_rel != rel_to_string(model_rel) {
        return Err(Error::InvalidRequest(format!(
            "replacement journal model path {} does not match {}; keeping it for inspection",
            journal.model_rel,
            model_rel.display()
        )));
    }
    let _settings_lock = if settings_locked {
        None
    } else {
        Some(match settings_lock::FolderSettingsLock::acquire_existing(&model_dir) {
            Ok(lock) => lock,
            Err(settings_lock::SettingsLockError::Busy(_)) | Err(settings_lock::SettingsLockError::Nested(_)) => return Ok(false),
            Err(e) => return Err(e.into_error()),
        })
    };
    if !replacement_plain_dir(&model_dir) && fs::symlink_metadata(&model_dir).is_ok() {
        return Err(Error::InvalidRequest(format!("replacement target {} is not a plain folder", model_dir.display())));
    }
    let stage = tx_dir.join(REPLACE_STAGE_NAME);
    let backup = tx_dir.join(REPLACE_BACKUP_NAME);
    for path in [&stage, &backup] {
        match fs::symlink_metadata(path) {
            Ok(meta) if crate::path_safe::metadata_is_link(&meta) || !meta.is_dir() => {
                return Err(Error::InvalidRequest(format!("{} is not a plain folder in a replacement transaction", path.display())))
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(Error::io(path, e)),
        }
    }
    let lock_paths = replacement_journal_lock_paths(&journal, tx_dir, &model_dir, cas);
    let Some(_maintenance_locks) = acquire_replacement_recovery_locks(lock_paths)? else {
        return Ok(false);
    };
    match journal.state {
        ReplacementState::Staging | ReplacementState::Staged => {
            let backup_has_files = replacement_dir_has_files(&backup)?;
            if backup_has_files && !journal.old_files.is_empty() {
                replacement_rollback_files(&journal, tx_dir, &model_dir)?;
                replacement_rollback_cas(cas, &journal)?;
                sync_replacement_rollback_durability(cas, &model_dir, tx_dir)?;
                replacement_cleanup_rolled_back(tx_dir)?;
            } else if backup_has_files {
                return Err(Error::Internal(format!(
                    "replacement transaction {} holds backup data but no old model identity; keeping it for inspection",
                    tx_dir.display()
                )));
            } else {
                replacement_rollback_cas(cas, &journal)?;
                if replacement_plain_dir(&stage) {
                    let _ = remove_replacement_tree_safe(&stage)?;
                }
                if replacement_plain_dir(&backup) {
                    cleanup_empty_tree(&backup);
                }
                let _ = fs::remove_file(&journal_path);
                cleanup_empty_tree(tx_dir);
            }
        }
        ReplacementState::BackingUp | ReplacementState::Publishing => {
            replacement_rollback_files(&journal, tx_dir, &model_dir)?;
            replacement_rollback_cas(cas, &journal)?;
            sync_replacement_rollback_durability(cas, &model_dir, tx_dir)?;
            replacement_cleanup_rolled_back(tx_dir)?;
        }
        ReplacementState::Committing | ReplacementState::Committed => match replacement_new_identity_ok(cas, &journal, &model_dir) {
            Ok(()) => {
                // Replay the final CAS reference mapping even for a Committed journal: a power loss
                // may have kept the journal while the last CAS index save/rename was not durable.
                replacement_complete_commit(cas, &mut journal, &model_dir, tx_dir)?;
                replacement_cleanup_committed(cas, &journal, tx_dir)?;
            }
            Err(new_error) => {
                let rollback = replacement_rollback_files(&journal, tx_dir, &model_dir)
                    .and_then(|()| replacement_rollback_cas(cas, &journal))
                    .and_then(|()| sync_replacement_rollback_durability(cas, &model_dir, tx_dir))
                    .and_then(|()| replacement_cleanup_rolled_back(tx_dir));
                if let Err(old_error) = rollback {
                    return Err(Error::Internal(format!(
                        "replacement recovery could not verify the new model ({new_error}) and could not restore the old model ({old_error}); keeping {} for inspection",
                        tx_dir.display()
                    )));
                }
            }
        },
    }
    Ok(true)
}

fn try_lock_replacement_file(path: &Path) -> Result<Option<std::fs::File>> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if crate::path_safe::metadata_is_link(&meta) || !meta.is_file() {
            return Err(Error::InvalidRequest(format!("{} is not a plain file", path.display())));
        }
    }
    let file = fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path).at(path)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(Error::io(path, e)),
    }
}

fn recover_replacement_tx_dir(lib: &Library, tx_dir: &Path) -> Result<bool> {
    let Some(parent) = tx_dir.parent() else { return Ok(false) };
    let Some(name) = tx_dir.file_name().and_then(|n| n.to_str()) else { return Ok(false) };
    let lock_path = parent.join(format!("{}{}", name, REPLACE_TX_LOCK_SUFFIX));
    let Some(lock) = try_lock_replacement_file(&lock_path)? else { return Ok(false) };
    if !replacement_plain_dir(tx_dir) {
        drop(lock);
        let _ = fs::remove_file(&lock_path);
        return Ok(true);
    }
    let store = match lib.lock_store() {
        Ok(store) => store,
        // Another live Plinth process is writing the library: leave this recoverable transaction
        // for the next open instead of failing to open the library while that writer is running.
        Err(Error::Unsupported(_)) => {
            drop(lock);
            return Ok(false);
        }
        Err(e) => {
            drop(lock);
            return Err(e);
        }
    };
    let mut cas = match lib.open_cas() {
        Ok(cas) => cas,
        Err(e) => {
            drop(store);
            drop(lock);
            return Err(e);
        }
    };
    let result = recover_replacement_tx_locked(lib.root(), tx_dir, &mut cas, false);
    drop(cas);
    drop(store);
    drop(lock);
    match result {
        Ok(true) => {
            let _ = fs::remove_file(&lock_path);
            Ok(true)
        }
        Ok(false) => Ok(false),
        Err(e) => Err(e),
    }
}

fn recover_stale_replacement_lock(lock_path: &Path) -> Result<bool> {
    let Some(parent) = lock_path.parent() else { return Ok(false) };
    let Some(name) = lock_path.file_name().and_then(|n| n.to_str()) else { return Ok(false) };
    let Some(stem) = name.strip_suffix(REPLACE_TX_LOCK_SUFFIX) else { return Ok(false) };
    let tx_dir = parent.join(stem);
    if fs::symlink_metadata(&tx_dir).is_ok() {
        return Ok(false);
    }
    let Some(lock) = try_lock_replacement_file(lock_path)? else { return Ok(false) };
    let still_absent = fs::symlink_metadata(&tx_dir).is_err();
    if still_absent {
        let _ = fs::remove_file(lock_path);
    }
    drop(lock);
    Ok(still_absent)
}

fn replacement_journal_lock_paths(
    journal: &ReplacementJournal,
    tx_dir: &Path,
    model_dir: &Path,
    cas: &Cas,
) -> Vec<PathBuf> {
    let stage = tx_dir.join(REPLACE_STAGE_NAME);
    let backup = tx_dir.join(REPLACE_BACKUP_NAME);
    let mut paths = Vec::new();
    for file in journal.old_files.iter().chain(journal.new_files.iter()) {
        for base in [model_dir, &backup, &stage] {
            if let Ok(path) = replacement_safe_path(base, &file.path, false) {
                paths.push(path);
            }
        }
    }
    for entry in journal.old_referenced.iter().chain(journal.new_referenced.iter()) {
        if inside(&entry.source_folder, &entry.path).is_some_and(|expected| expected == entry.absolute) {
            paths.push(entry.absolute.clone());
        }
    }
    for hash in journal.old_hashes.iter().chain(journal.new_hashes.iter()) {
        if let Ok(path) = cas.blob_path(hash) {
            paths.push(path);
        }
    }
    paths
}

fn legacy_recovery_lock_paths(
    backup: &Path,
    staging: &Path,
    model_dir: &Path,
    old_manifest: Option<&Variant>,
    new_manifest: Option<&Variant>,
    old_hashes: &BTreeSet<String>,
    new_hashes: &BTreeSet<String>,
    cas: &Cas,
) -> Vec<PathBuf> {
    let mut rels: BTreeSet<String> = [
        MANIFEST_FILE,
        IMPORT_SIDECAR,
        "plinth.model.json",
        "plinth.model.json.lock",
        "plinth.model.json.tmp",
    ]
    .iter()
    .map(|name| name.to_string())
    .collect();
    for manifest in [old_manifest, new_manifest].into_iter().flatten() {
        for file in &manifest.files {
            rels.insert(file.path.clone());
        }
    }
    let mut paths = Vec::new();
    for rel in rels {
        for base in [model_dir, backup, staging] {
            if let Ok(path) = replacement_safe_path(base, &rel, false) {
                paths.push(path);
            }
        }
    }
    let hashes: BTreeSet<&String> = old_hashes.iter().chain(new_hashes.iter()).collect();
    for hash in hashes {
        if let Ok(path) = cas.blob_path(hash) {
            paths.push(path);
        }
    }
    paths
}

/// Take the same exclusive maintenance locks ordinary replacement uses on every existing old/new
/// model file identity (and CAS blob). Returns None when a surviving process holds a shared start
/// lock or the file is open, so recovery must defer instead of changing files underneath it.
fn acquire_replacement_recovery_locks(paths: Vec<PathBuf>) -> Result<Option<Vec<filelock::FileLock>>> {
    let mut locks = Vec::new();
    let mut locked: HashSet<FileIdentity> = HashSet::new();
    for path in paths {
        match fs::metadata(&path) {
            Ok(meta) if meta.is_dir() => continue,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            _ => {}
        }
        let id = match filelock::identity_of(&path) {
            Ok(id) => id,
            Err(LockError::Refused(_)) => return Ok(None),
            Err(LockError::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => continue,
            Err(LockError::Io { path, source }) => return Err(Error::Io { path, source }),
        };
        if locked.contains(&id) {
            continue;
        }
        match filelock::acquire(&path, LockKind::Maintenance) {
            Ok(lock) => {
                locked.insert(lock.identity());
                locks.push(lock);
            }
            Err(LockError::Refused(_)) => return Ok(None),
            Err(LockError::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => continue,
            Err(LockError::Io { path, source }) => return Err(Error::Io { path, source }),
        }
    }
    Ok(Some(locks))
}

/// Remove recognized old files from a legacy backup after a committed replacement, first moving
/// the backup out of the backup prefix so preserved unknown user content is never retried as a
/// recovery backup on a later open.
fn cleanup_legacy_backup_committed(
    backup: &Path,
    repo_dir: &Path,
    token: &str,
    old_manifest: Option<&Variant>,
    old_manifest_bytes: Option<&[u8]>,
) -> Result<()> {
    if !replacement_plain_dir(backup) {
        return Ok(());
    }
    let mut kept = None;
    for attempt in 0..1024u32 {
        let candidate = if attempt == 0 {
            repo_dir.join(format!(".plinth-import-kept-{}", token))
        } else {
            repo_dir.join(format!(".plinth-import-kept-{}-{}", token, attempt))
        };
        match fs::symlink_metadata(&candidate) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                fs::rename(backup, &candidate).at(&candidate)?;
                kept = Some(candidate);
                break;
            }
            Ok(_) => continue,
            Err(e) => return Err(Error::io(&candidate, e)),
        }
    }
    let Some(kept) = kept else {
        return Err(Error::Internal(format!("cannot choose a preservation name for legacy backup {}", backup.display())));
    };
    let old_map = old_manifest.map(legacy_old_files_set).unwrap_or_default();
    let old_sha = old_manifest_bytes.map(sha256_bytes);
    let has_old_manifest = old_manifest.is_some();
    fn walk(dir: &Path, kept: &Path, old_map: &BTreeMap<String, (u64, String)>, old_sha: Option<&str>, has_old_manifest: bool) -> Result<()> {
        for entry in fs::read_dir(dir).at(dir)? {
            let entry = entry.map_err(|e| Error::io(dir, e))?;
            let path = entry.path();
            let meta = fs::symlink_metadata(&path).at(&path)?;
            if crate::path_safe::metadata_is_link(&meta) {
                continue;
            }
            if meta.is_dir() {
                walk(&path, kept, old_map, old_sha, has_old_manifest)?;
                continue;
            }
            if !meta.is_file() {
                continue;
            }
            let rel = path.strip_prefix(kept).map(rel_to_string).unwrap_or_default();
            if rel.is_empty() {
                continue;
            }
            let norm = normalize_rel(&rel);
            let recognized = if rel == MANIFEST_FILE {
                old_sha.is_some_and(|sha| fs::read(&path).ok().is_some_and(|bytes| sha256_bytes(&bytes) == sha))
            } else if rel == IMPORT_SIDECAR {
                serde_json::from_slice::<ImportSidecar>(&fs::read(&path).at(&path)?).is_ok_and(|side| side.schema == 1)
            } else if let Some((size, _)) = old_map.get(&norm) {
                meta.len() == *size
            } else {
                has_old_manifest
                    && matches!(
                        rel.as_str(),
                        "plinth.model.json" | "plinth.model.json.lock" | "plinth.model.json.tmp"
                    )
            };
            if recognized {
                fs::remove_file(&path).at(&path)?;
            }
        }
        Ok(())
    }
    walk(&kept, &kept, &old_map, old_sha.as_deref(), has_old_manifest)?;
    cleanup_empty_tree(&kept);
    Ok(())
}

fn legacy_old_files_set(manifest: &Variant) -> BTreeMap<String, (u64, String)> {
    manifest
        .files
        .iter()
        .map(|f| (normalize_rel(&f.path), (f.size, f.sha256.clone())))
        .collect()
}

fn legacy_staging_has_only_known(staging: &Path, manifest: Option<&Variant>) -> bool {
    let mut files = Vec::new();
    if replacement_walk_files(staging, staging, &mut files).is_err() {
        return false;
    }
    let allowed: BTreeSet<String> = manifest
        .map(|m| {
            m.files
                .iter()
                .map(|f| normalize_rel(&f.path))
                .chain([MANIFEST_FILE.to_string(), IMPORT_SIDECAR.to_string()])
                .collect()
        })
        .unwrap_or_else(|| [MANIFEST_FILE.to_string(), IMPORT_SIDECAR.to_string()].into_iter().collect());
    files.iter().all(|path| {
        path.strip_prefix(staging)
            .ok()
            .map(|rel| rel_to_string(rel))
            .is_some_and(|rel| allowed.contains(&normalize_rel(&rel)))
    })
}

fn cleanup_legacy_staging(staging: &Path, manifest: Option<&Variant>) -> Result<()> {
    if !replacement_plain_dir(staging) {
        return Ok(());
    }
    if legacy_staging_has_only_known(staging, manifest) {
        fs::remove_dir_all(staging).at(staging)?;
    } else {
        cleanup_empty_tree(staging);
    }
    Ok(())
}

fn recover_legacy_backup(lib: &Library, root: &Path, repo_dir: &Path, backup: &Path, cas: &mut Cas) -> Result<bool> {
    let name = backup
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| Error::InvalidRequest(format!("invalid legacy replacement backup {}", backup.display())))?;
    let token = name
        .strip_prefix(".plinth-import-backup-")
        .ok_or_else(|| Error::InvalidRequest(format!("{} is not a legacy replacement backup", backup.display())))?;
    let staging = repo_dir.join(format!("{}{}", REPLACE_LEGACY_PREFIX, token));
    let model_dir = repo_dir.join("imported");
    let _settings_lock = match settings_lock::FolderSettingsLock::acquire_existing(&model_dir) {
        Ok(lock) => lock,
        Err(settings_lock::SettingsLockError::Busy(_)) | Err(settings_lock::SettingsLockError::Nested(_)) => return Ok(false),
        Err(e) => return Err(e.into_error()),
    };
    match fs::symlink_metadata(&model_dir) {
        Ok(meta) if crate::path_safe::metadata_is_link(&meta) || !meta.is_dir() => {
            return Err(Error::InvalidRequest(format!("{} is not a plain model folder", model_dir.display())))
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(Error::io(&model_dir, e)),
    }
    let old_manifest_bytes = {
        let backup_path = backup.join(MANIFEST_FILE);
        if crate::path_safe::is_plain_file(&backup_path) {
            Some(fs::read(&backup_path).at(&backup_path)?)
        } else {
            let model_path = model_dir.join(MANIFEST_FILE);
            crate::path_safe::is_plain_file(&model_path).then(|| fs::read(&model_path).ok()).flatten()
        }
    };
    let old_manifest: Option<Variant> = old_manifest_bytes
        .as_ref()
        .and_then(|bytes| serde_json::from_slice::<Variant>(bytes).ok());
    let model_manifest_bytes = crate::path_safe::is_plain_file(&model_dir.join(MANIFEST_FILE))
        .then(|| fs::read(model_dir.join(MANIFEST_FILE)).ok())
        .flatten();
    let staging_manifest_bytes = crate::path_safe::is_plain_file(&staging.join(MANIFEST_FILE))
        .then(|| fs::read(staging.join(MANIFEST_FILE)).ok())
        .flatten();
    let new_manifest_bytes = staging_manifest_bytes.clone().or_else(|| {
        model_manifest_bytes
            .as_ref()
            .filter(|bytes| old_manifest_bytes.as_deref() != Some(bytes.as_slice()))
            .cloned()
    });
    let new_manifest: Option<Variant> = new_manifest_bytes
        .as_ref()
        .and_then(|bytes| serde_json::from_slice::<Variant>(bytes).ok());
    let new_sidecar: Option<ImportSidecar> = if crate::path_safe::is_plain_directory(&staging) {
        import_sidecar(&staging)
    } else {
        None
    }
    .or_else(|| import_sidecar(&model_dir));
    let new_referenced: BTreeSet<String> = new_sidecar
        .as_ref()
        .map(|side| side.referenced.iter().map(|r| normalize_rel(&r.path)).collect())
        .unwrap_or_default();

    let old_hashes: BTreeSet<String> = old_manifest
        .as_ref()
        .map(|m| m.files.iter().map(|f| f.sha256.clone()).collect())
        .unwrap_or_default();
    let new_hashes: BTreeSet<String> = new_manifest
        .as_ref()
        .map(|m| m.files.iter().map(|f| f.sha256.clone()).collect())
        .unwrap_or_default();
    let old_only: Vec<String> = old_hashes.iter().filter(|h| !new_hashes.contains(*h)).cloned().collect();
    let lock_paths = legacy_recovery_lock_paths(
        backup,
        &staging,
        &model_dir,
        old_manifest.as_ref(),
        new_manifest.as_ref(),
        &old_hashes,
        &new_hashes,
        cas,
    );
    let Some(_maintenance_locks) = acquire_replacement_recovery_locks(lock_paths)? else {
        return Ok(false);
    };
    let model_complete = new_manifest.as_ref().is_some_and(|new| {
        let Some(manifest_bytes) = &model_manifest_bytes else { return false };
        if new_manifest_bytes.as_deref() != Some(manifest_bytes.as_slice()) {
            return false;
        }
        new.files
            .iter()
            .filter(|f| !new_referenced.contains(&normalize_rel(&f.path)))
            .all(|f| {
                replacement_safe_path(&model_dir, &f.path, false)
                    .ok()
                    .is_some_and(|path| crate::path_safe::is_plain_file(&path) && fs::metadata(&path).ok().is_some_and(|m| m.len() == f.size))
            })
    });
    let old_ref_ids = lib.removal_ref_ids(&model_dir, old_manifest.as_ref().map(|m| m.id.as_str()));
    let new_live_hashes: Vec<String> = new_hashes.iter().filter(|hash| cas.entry(hash).is_some()).cloned().collect();
    let new_ref_present = new_manifest.as_ref().is_some_and(|new| {
        new_live_hashes
            .iter()
            .all(|hash| cas.entry(hash).is_some_and(|entry| entry.manifests.contains(&new.id)))
    });
    let old_refs_absent = old_manifest.as_ref().is_none_or(|_| {
        old_only
            .iter()
            .all(|hash| cas.entry(hash).is_none_or(|entry| !entry.manifests.iter().any(|id| old_ref_ids.contains(id))))
    });
    let referenced_ok = match (new_manifest.as_ref(), new_sidecar.as_ref()) {
        (Some(manifest), Some(sidecar)) => replacement_sidecar_referenced_files_ok(sidecar, manifest).is_ok(),
        _ => false,
    };
    let committed = model_complete && new_ref_present && old_refs_absent && referenced_ok;
    let temp_manifest = format!("__plinth_importing__{}", token);

    if committed {
        let temp_hashes = replacement_temp_hashes(cas, &temp_manifest);
        cas.remove_manifest(&temp_manifest)?;
        let mut cleanup: Vec<String> = old_hashes.iter().cloned().collect();
        cleanup.extend(temp_hashes);
        cleanup.sort();
        cleanup.dedup();
        if !cleanup.is_empty() {
            let _ = cas.delete_unreferenced(cleanup.iter().map(String::as_str));
        }
        cleanup_legacy_backup_committed(
            backup,
            repo_dir,
            token,
            old_manifest.as_ref(),
            old_manifest_bytes.as_deref(),
        )?;
        cleanup_legacy_staging(&staging, new_manifest.as_ref())?;
        return Ok(true);
    }

    // Not committed: validate the old identity and roll the old model back, preserving user extras.
    let Some(old) = old_manifest.as_ref() else {
        if replacement_dir_has_files(backup)? {
            return Err(Error::Internal(format!(
                "legacy replacement backup {} holds files but its old manifest cannot be read; keeping it for inspection",
                backup.display()
            )));
        }
        cleanup_empty_tree(backup);
        cleanup_legacy_staging(&staging, new_manifest.as_ref())?;
        return Ok(true);
    };
    let old_manifest_sha = old_manifest_bytes.as_ref().map(|bytes| sha256_bytes(bytes)).unwrap_or_default();
    let old_files_map = legacy_old_files_set(old);
    let mut backup_files = Vec::new();
    if replacement_plain_dir(backup) {
        replacement_walk_files(backup, backup, &mut backup_files)?;
    }
    let mut backup_rels = Vec::new();
    for path in &backup_files {
        let rel = path
            .strip_prefix(backup)
            .map(|r| rel_to_string(r))
            .map_err(|_| Error::Internal(format!("{} is outside the backup folder", path.display())))?;
        let norm = normalize_rel(&rel);
        if rel == MANIFEST_FILE {
            let bytes = fs::read(path).at(path)?;
            if sha256_bytes(&bytes) != old_manifest_sha {
                return Err(Error::Internal(format!("legacy backup manifest {} does not match the old model identity", path.display())));
            }
        } else if rel == IMPORT_SIDECAR {
            let side: ImportSidecar = serde_json::from_slice(&fs::read(path).at(path)?)
                .map_err(|_| Error::InvalidRequest(format!("legacy backup sidecar {} is unreadable", path.display())))?;
            if side.schema != 1 {
                return Err(Error::InvalidRequest(format!("legacy backup sidecar {} has unsupported schema", path.display())));
            }
        } else if let Some((size, _)) = old_files_map.get(&norm) {
            let meta = fs::metadata(path).at(path)?;
            if meta.len() != *size {
                return Err(Error::Internal(format!("legacy backup file {} does not match the old model size", path.display())));
            }
        } else if !matches!(rel.as_str(), "plinth.model.json" | "plinth.model.json.lock" | "plinth.model.json.tmp") {
            return Err(Error::Internal(format!("legacy backup holds an unrecognized file {}; keeping it for inspection", path.display())));
        }
        backup_rels.push((rel, path.clone()));
    }
    let backup_sidecar_bytes = {
        let backup_side = backup.join(IMPORT_SIDECAR);
        if crate::path_safe::is_plain_file(&backup_side) {
            Some(fs::read(&backup_side).at(&backup_side)?)
        } else {
            None
        }
    };
    let old_sidecar_bytes = backup_sidecar_bytes.clone().or_else(|| {
        if model_manifest_bytes.as_deref() == old_manifest_bytes.as_deref() {
            let model_side = model_dir.join(IMPORT_SIDECAR);
            crate::path_safe::is_plain_file(&model_side).then(|| fs::read(&model_side).ok()).flatten()
        } else {
            None
        }
    });
    let model_manifest_is_new = model_manifest_bytes.is_some()
        && new_manifest_bytes.is_some()
        && model_manifest_bytes.as_deref() == new_manifest_bytes.as_deref()
        && model_manifest_bytes.as_deref() != old_manifest_bytes.as_deref();

    if let Some(new) = new_manifest.as_ref() {
        let mut removed = Vec::new();
        for file in &new.files {
            let dest = match replacement_safe_path(&model_dir, &file.path, false) {
                Ok(path) => path,
                Err(_) => return Err(Error::Internal(format!("legacy recovery refuses unsafe path {:?}", file.path))),
            };
            let meta = match fs::symlink_metadata(&dest) {
                Ok(meta) => meta,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(Error::io(&dest, e)),
            };
            if crate::path_safe::metadata_is_link(&meta) || !meta.is_file() {
                return Err(Error::Internal(format!("legacy recovery found a non-plain entry at {}", dest.display())));
            }
            let norm = normalize_rel(&file.path);
            if let Some((old_size, old_sha)) = old_files_map.get(&norm) {
                let actual = sha256_file(&dest).map(|(hash, _)| hash).map_err(|e| Error::Internal(format!("cannot verify {} during legacy rollback: {e}", dest.display())))?;
                if actual == *old_sha && meta.len() == *old_size {
                    continue;
                }
                if actual == file.sha256 && meta.len() == file.size {
                    fs::remove_file(&dest).at(&dest)?;
                    removed.push(dest);
                } else {
                    return Err(Error::Internal(format!(
                        "legacy recovery found an unrecognized file at {}; keeping backup for inspection",
                        dest.display()
                    )));
                }
            } else {
                let (actual, size) = sha256_file(&dest).map_err(|e| Error::Internal(format!("cannot verify {} during legacy rollback: {e}", dest.display())))?;
                if actual == file.sha256 && size == file.size {
                    fs::remove_file(&dest).at(&dest)?;
                    removed.push(dest);
                } else {
                    return Err(Error::Internal(format!(
                        "legacy recovery found an unrecognized file at {}; keeping backup for inspection",
                        dest.display()
                    )));
                }
            }
        }
        prune_empty_parents(&model_dir, &removed);
        if model_manifest_is_new {
            let manifest_path = model_dir.join(MANIFEST_FILE);
            if crate::path_safe::is_plain_file(&manifest_path) {
                fs::remove_file(&manifest_path).at(&manifest_path)?;
            }
            let sidecar_path = model_dir.join(IMPORT_SIDECAR);
            if crate::path_safe::is_plain_file(&sidecar_path) {
                let bytes = fs::read(&sidecar_path).at(&sidecar_path)?;
                if old_sidecar_bytes.as_deref() != Some(bytes.as_slice()) {
                    fs::remove_file(&sidecar_path).at(&sidecar_path)?;
                }
            }
        }
    }
    if backup_sidecar_bytes.is_some() {
        let sidecar_path = model_dir.join(IMPORT_SIDECAR);
        if crate::path_safe::is_plain_file(&sidecar_path) {
            let bytes = fs::read(&sidecar_path).at(&sidecar_path)?;
            if backup_sidecar_bytes.as_deref() != Some(bytes.as_slice()) {
                // The old sidecar is in the backup, so a different file at the reserved sidecar path
                // can only be the newly published sidecar from the crashed publication.
                fs::remove_file(&sidecar_path).at(&sidecar_path)?;
            }
        }
    }
    if crate::path_safe::is_plain_file(&model_dir.join(MANIFEST_FILE)) {
        let bytes = fs::read(model_dir.join(MANIFEST_FILE)).at(&model_dir.join(MANIFEST_FILE))?;
        if sha256_bytes(&bytes) != old_manifest_sha {
            return Err(Error::Internal(format!(
                "legacy recovery found a manifest that is neither the old nor a removable new manifest in {}; keeping backup",
                model_dir.display()
            )));
        }
    }
    for (rel, backup_path) in &backup_rels {
        let dest = replacement_safe_path(&model_dir, rel, true)?;
        match fs::symlink_metadata(&dest) {
            Ok(meta) => {
                if crate::path_safe::metadata_is_link(&meta) || !meta.is_file() {
                    return Err(Error::Internal(format!("legacy recovery found a non-plain entry at {}", dest.display())));
                }
                let norm = normalize_rel(rel);
                let dest_matches_old = if *rel == MANIFEST_FILE {
                    fs::read(&dest).ok().is_some_and(|bytes| sha256_bytes(&bytes) == old_manifest_sha)
                } else if let Some((size, sha)) = old_files_map.get(&norm) {
                    fs::metadata(&dest).ok().is_some_and(|m| m.len() == *size)
                        && sha256_file(&dest).ok().is_some_and(|(hash, _)| hash == *sha)
                } else {
                    fs::read(&dest).ok().is_some_and(|bytes| fs::read(backup_path).ok().as_deref() == Some(bytes.as_slice()))
                };
                if dest_matches_old {
                    fs::remove_file(backup_path).at(backup_path)?;
                    continue;
                }
                return Err(Error::Internal(format!(
                    "legacy recovery found an unexpected file at {} while restoring the old model; keeping backup",
                    dest.display()
                )));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(Error::io(&dest, e)),
        }
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).at(parent)?;
        }
        fs::rename(backup_path, &dest).at(&dest)?;
    }
    if !replacement_manifest_bytes_match(&model_dir.join(MANIFEST_FILE), &old_manifest_sha) {
        return Err(Error::Internal(format!(
            "legacy recovery could not restore the old manifest {} from the backup",
            model_dir.join(MANIFEST_FILE).display()
        )));
    }
    let backup_after = backup.join(MANIFEST_FILE);
    if crate::path_safe::is_plain_file(&backup_after) {
        return Err(Error::Internal(format!("legacy backup {} still holds old model files after restore", backup.display())));
    }
    let _ = root;

    // Restore the old model's CAS references and drop new/temp ones.
    let temp_hashes = replacement_temp_hashes(cas, &temp_manifest);
    for id in &old_ref_ids {
        cas.remove_manifest(id)?;
    }
    if let Some(new) = new_manifest.as_ref() {
        for hash in &new_hashes {
            cas.remove_refs(&new.id, [hash.as_str()])?;
        }
    }
    cas.remove_manifest(&temp_manifest)?;
    let surviving_old: Vec<&str> = old_hashes.iter().map(String::as_str).filter(|hash| cas.entry(hash).is_some()).collect();
    if !surviving_old.is_empty() {
        cas.add_refs(&old.id, surviving_old)?;
    }
    let mut cleanup_hashes: Vec<String> = new_hashes.iter().cloned().collect();
    cleanup_hashes.extend(temp_hashes);
    cleanup_hashes.sort();
    cleanup_hashes.dedup();
    if !cleanup_hashes.is_empty() {
        let _ = cas.delete_unreferenced(cleanup_hashes.iter().map(String::as_str));
    }
    if replacement_plain_dir(backup) && !cleanup_empty_tree(backup) && fs::symlink_metadata(backup).is_ok() {
        return Err(Error::Internal(format!(
            "legacy recovery restored the old model but the backup folder {} still holds unexpected content",
            backup.display()
        )));
    }
    cleanup_legacy_staging(&staging, new_manifest.as_ref())?;
    Ok(true)
}

fn recover_legacy_repo(lib: &Library, root: &Path, repo_dir: &Path, entries: &[PathBuf]) -> Result<bool> {
    let mut backups: Vec<PathBuf> = Vec::new();
    let mut others: Vec<PathBuf> = Vec::new();
    for path in entries {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        if name.starts_with(".plinth-import-backup-") {
            backups.push(path.clone());
        } else {
            others.push(path.clone());
        }
    }
    backups.sort();
    if backups.is_empty() {
        for path in others {
            if replacement_plain_dir(&path) {
                cleanup_empty_tree(&path);
            }
        }
        return Ok(true);
    }
    let _store = lib.lock_store()?;
    let mut cas = lib.open_cas()?;
    let mut deferred = false;
    for backup in &backups {
        if replacement_plain_dir(backup) && !recover_legacy_backup(lib, root, repo_dir, backup, &mut cas)? {
            deferred = true;
            break;
        }
    }
    drop(cas);
    drop(_store);
    if deferred {
        return Ok(false);
    }
    for path in others {
        if replacement_plain_dir(&path) {
            // A paired staging folder was already handled by its backup; remove only empty
            // directories here and keep any non-empty content a person may have placed there.
            cleanup_empty_tree(&path);
        }
    }
    Ok(true)
}

/// Startup recovery for replacement imports (issue #803). Scans the model repositories for
/// transaction folders, stale transaction locks and legacy hidden staging/backup folders.
/// A transaction whose lock is held by a live process is skipped; a stale one is recovered under
/// the library's cross-process store gate, validating old/new model identities and preserving
/// user files that are not part of either model record.
pub(crate) fn recover_replacement_imports(lib: &Library) -> Result<usize> {
    let models = lib.models_dir();
    if !crate::path_safe::is_plain_directory(&models) {
        return Ok(0);
    }
    let mut tx_dirs = Vec::new();
    let mut lock_files = Vec::new();
    let mut legacy_by_repo: BTreeMap<PathBuf, Vec<PathBuf>> = BTreeMap::new();
    let owners = match fs::read_dir(&models) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(Error::io(&models, e)),
    };
    for owner in owners {
        let owner = owner.map_err(|e| Error::io(&models, e))?;
        let owner_path = owner.path();
        let owner_meta = match fs::symlink_metadata(&owner_path) {
            Ok(meta) => meta,
            Err(_) => continue,
        };
        if !owner_meta.is_dir() || crate::path_safe::metadata_is_link(&owner_meta) {
            continue;
        }
        let repos = match fs::read_dir(&owner_path) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        for repo in repos {
            let repo = match repo {
                Ok(entry) => entry,
                Err(_) => continue,
            };
            let repo_path = repo.path();
            let repo_meta = match fs::symlink_metadata(&repo_path) {
                Ok(meta) => meta,
                Err(_) => continue,
            };
            if !repo_meta.is_dir() || crate::path_safe::metadata_is_link(&repo_meta) {
                continue;
            }
            let entries = match fs::read_dir(&repo_path) {
                Ok(entries) => entries,
                Err(_) => continue,
            };
            for entry in entries {
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(_) => continue,
                };
                let name = entry.file_name().to_string_lossy().into_owned();
                if !name.starts_with(REPLACE_LEGACY_PREFIX) {
                    continue;
                }
                let path = entry.path();
                let meta = match fs::symlink_metadata(&path) {
                    Ok(meta) => meta,
                    Err(_) => continue,
                };
                if crate::path_safe::metadata_is_link(&meta) {
                    continue;
                }
                if meta.is_file()
                    && name.starts_with(REPLACE_TX_PREFIX)
                    && name.ends_with(REPLACE_TX_LOCK_SUFFIX)
                {
                    lock_files.push(path);
                } else if meta.is_dir() {
                    if name.starts_with(REPLACE_TX_PREFIX) {
                        tx_dirs.push(path);
                    } else {
                        legacy_by_repo.entry(repo_path.clone()).or_default().push(path);
                    }
                }
            }
        }
    }
    tx_dirs.sort();
    lock_files.sort();
    let mut changed = 0usize;
    for tx_dir in tx_dirs {
        if recover_replacement_tx_dir(lib, &tx_dir)? {
            changed += 1;
        }
    }
    for lock_file in lock_files {
        if recover_stale_replacement_lock(&lock_file)? {
            changed += 1;
        }
    }
    for (repo_dir, entries) in legacy_by_repo {
        if recover_legacy_repo(lib, lib.root(), &repo_dir, &entries)? {
            changed += 1;
        }
    }
    Ok(changed)
}


fn normalize_rel(rel: &str) -> String {
    let s = rel.replace('\\', "/");
    #[cfg(windows)]
    {
        s.to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        s
    }
}

fn blob_hashes(files: &[ImportedFile]) -> Vec<String> {
    let mut out: Vec<String> = files
        .iter()
        .filter_map(|f| f.store_blob.as_ref())
        .filter_map(|p| p.file_name().and_then(|n| n.to_str()).map(str::to_string))
        .collect();
    out.sort();
    out.dedup();
    out
}

#[cfg(test)]
thread_local! {
    /// Test-only one-shot failure point inside the replacement publication after N moved files.
    static REPLACEMENT_PUBLISH_FAIL_AFTER: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    /// Test-only one-shot failure after N replacement CAS commit steps.
    static REPLACEMENT_COMMIT_FAIL_AFTER: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub(crate) fn fail_replacement_publish_after(files: usize) {
    REPLACEMENT_PUBLISH_FAIL_AFTER.with(|f| f.set(Some(files)));
}

#[cfg(test)]
fn take_replacement_publish_failure(moved: usize) -> bool {
    REPLACEMENT_PUBLISH_FAIL_AFTER.with(|f| {
        if f.get() == Some(moved) {
            f.set(None);
            true
        } else {
            false
        }
    })
}

#[cfg(not(test))]
fn take_replacement_publish_failure(_moved: usize) -> bool {
    false
}

#[cfg(test)]
fn fail_replacement_commit_after(steps: usize) {
    REPLACEMENT_COMMIT_FAIL_AFTER.with(|f| f.set(Some(steps)));
}

#[cfg(test)]
fn replacement_commit_test_point(step: usize) -> Result<()> {
    let fail = REPLACEMENT_COMMIT_FAIL_AFTER.with(|f| {
        if f.get() == Some(step) {
            f.set(None);
            true
        } else {
            false
        }
    });
    if fail {
        Err(Error::Internal("injected replacement CAS commit failure".into()))
    } else {
        Ok(())
    }
}

#[cfg(not(test))]
fn replacement_commit_test_point(_step: usize) -> Result<()> {
    Ok(())
}

/// Verify every existing component of a new model path before touching the old model. A missing component
/// means the whole rest of the path is absent. Any existing ordinary-file ancestor, link/junction/reparse
/// point, directory at the file's own path, or user file not listed by the old manifest is refused.
fn verify_replacement_target_path(model_dir: &Path, rel: &str, owned_by_old: bool) -> Result<()> {
    let parts: Vec<&str> = rel.split(['/', '\\']).filter(|s| !s.is_empty()).collect();
    if parts.is_empty() || rel.starts_with('/') || rel.starts_with('\\') || parts.iter().any(|p| *p == "." || *p == ".." || p.contains(':')) {
        return Err(Error::InvalidRequest(format!("unsafe replacement path {rel:?}")));
    }
    let mut cur = model_dir.to_path_buf();
    for (i, part) in parts.iter().enumerate() {
        let next = cur.join(part);
        let last = i + 1 == parts.len();
        match fs::symlink_metadata(&next) {
            Ok(meta) => {
                if crate::path_safe::metadata_is_link(&meta) {
                    return Err(Error::InvalidRequest(format!(
                        "{} is a link or junction where the replacement needs an ordinary {}; nothing was changed",
                        next.display(),
                        if last { "file" } else { "folder" }
                    )));
                }
                if !last {
                    if !meta.is_dir() {
                        return Err(Error::InvalidRequest(format!(
                            "{} is a file where the replacement needs a folder; nothing was changed. Move that file out of the model folder first.",
                            next.display()
                        )));
                    }
                } else {
                    if !meta.is_file() {
                        return Err(Error::InvalidRequest(format!(
                            "{} is a folder where the replacement needs a file; nothing was changed.",
                            next.display()
                        )));
                    }
                    if !owned_by_old {
                        return Err(Error::InvalidRequest(format!(
                            "{} holds a file that is not part of the old model and would be overwritten by the replacement; nothing was changed. Move that file out of the model folder first.",
                            next.display()
                        )));
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotADirectory => {
                return Err(Error::InvalidRequest(format!(
                    "{} has a non-folder ancestor; nothing was changed. Move the conflicting file out of the model folder first.",
                    next.display()
                )))
            }
            Err(e) => return Err(Error::io(&next, e)),
        }
        cur = next;
    }
    Ok(())
}

fn cleanup_temp_cas(cas: &mut Cas, temp_manifest: &str, files: &[ImportedFile]) {
    let hashes = blob_hashes(files);
    let _ = cas.remove_manifest(temp_manifest);
    let _ = cas.delete_unreferenced(hashes.iter().map(String::as_str));
}

/// Acquire and retain exclusive maintenance locks on every existing old-model path (manifest-listed
/// files, CAS blobs and referenced-in-place source files). A launch holds shared start locks on these
/// identities, so this refuses with ModelInUse if any model is loading/running and blocks new starts
/// until the returned guards are dropped.
fn acquire_replacement_locks(plan: &super::RemovalPlan, model_dir: &Path) -> Result<Vec<filelock::FileLock>> {
    let references: Vec<PathBuf> = import_sidecar(model_dir)
        .map(|side| side.referenced.into_iter().map(|r| r.absolute).collect())
        .unwrap_or_default();
    let paths = plan
        .library_files
        .iter()
        .map(|f| &f.path)
        .chain(plan.blobs.iter().map(|b| &b.path))
        .chain(references.iter());
    let mut locks = Vec::new();
    let mut locked: HashSet<FileIdentity> = HashSet::new();
    for path in paths {
        let id = match filelock::identity_of(path) {
            Ok(id) => id,
            Err(LockError::Refused(_)) => return Err(Error::ModelInUse(path.display().to_string())),
            Err(LockError::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => continue,
            Err(LockError::Io { path, source }) => return Err(Error::Io { path, source }),
        };
        if locked.contains(&id) {
            continue;
        }
        match filelock::acquire(path, LockKind::Maintenance) {
            Ok(lock) => {
                locked.insert(lock.identity());
                locks.push(lock);
            }
            Err(LockError::Refused(_)) => return Err(Error::ModelInUse(path.display().to_string())),
            Err(LockError::Io { path, source }) => return Err(Error::Io { path, source }),
        }
    }
    Ok(locks)
}

/// A reversible backup of the old model's Plinth-owned files (never user files or the live lock sidecar).
struct OldBackup {
    dir: PathBuf,
    moved: Vec<(PathBuf, PathBuf)>,
}

impl OldBackup {
    fn new(dir: PathBuf) -> Self {
        Self { dir, moved: Vec::new() }
    }

    fn restore(&self, model_dir: &Path) -> std::result::Result<(), String> {
        let mut errors = Vec::new();
        for (original, backup) in self.moved.iter().rev() {
            if !backup.exists() {
                continue;
            }
            if let Some(parent) = original.parent() {
                if let Err(e) = fs::create_dir_all(parent) {
                    errors.push(format!("{}: {e}", parent.display()));
                    continue;
                }
            }
            if let Err(e) = fs::rename(backup, original) {
                errors.push(format!("{}: {e}", original.display()));
            }
        }
        if errors.is_empty() {
            let _ = fs::remove_dir_all(&self.dir);
            let _ = model_dir;
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }
}

fn backup_old_model(plan: &super::RemovalPlan, model_dir: &Path, backup: &mut OldBackup) -> Result<()> {
    let mut originals = Vec::new();
    let manifest_files: BTreeSet<String> = Variant::load(&model_dir.join(MANIFEST_FILE))
        .ok()
        .map(|m| m.files.iter().map(|f| normalize_rel(&f.path)).collect())
        .unwrap_or_default();
    for f in &plan.library_files {
        let rel = f.path.strip_prefix(model_dir).map_err(|_| {
            Error::InvalidRequest(format!("{} is outside the model folder; the old model was left untouched", f.path.display()))
        })?;
        // A live reusable settings-lock sidecar (not listed by the old manifest) is held by the caller's
        // FolderSettingsLock and stays in place. A file a person actually imported under that same name
        // is manifest-owned model data: it must be backed up/replaced like any other old model file.
        if f.path.file_name().is_some_and(|n| n == "plinth.model.json.lock")
            && !manifest_files.contains(&normalize_rel(&rel.to_string_lossy()))
        {
            continue;
        }
        match fs::symlink_metadata(&f.path) {
            Ok(meta) if meta.file_type().is_file() && !crate::path_safe::metadata_is_link(&meta) => {}
            Ok(_) => {
                return Err(Error::InvalidRequest(format!(
                    "{} is not a plain file; the old model was left untouched",
                    f.path.display()
                )))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(Error::io(&f.path, e)),
        }
        let bak = backup.dir.join(rel);
        if let Some(parent) = bak.parent() {
            fs::create_dir_all(parent).at(parent)?;
        }
        if let Err(e) = fs::rename(&f.path, &bak) {
            return Err(Error::io(&f.path, e));
        }
        backup.moved.push((f.path.clone(), bak));
        originals.push(f.path.clone());
        replacement_crash_point(ReplacementCrashPoint::BackingUp(backup.moved.len()));
    }
    // Remove directories emptied by moving only the old model's own files; never a non-empty user dir.
    prune_empty_parents(model_dir, &originals);
    Ok(())
}

fn prune_empty_parents(model_dir: &Path, files: &[PathBuf]) {
    let mut dirs: BTreeSet<PathBuf> = BTreeSet::new();
    for p in files {
        let mut parent = p.parent();
        while let Some(dir) = parent {
            if !dir.starts_with(model_dir) || dir == model_dir {
                break;
            }
            dirs.insert(dir.to_path_buf());
            parent = dir.parent();
        }
    }
    for dir in dirs.iter().rev() {
        let _ = fs::remove_dir(dir);
    }
}

#[derive(Default)]
struct PublishedStage {
    moved_files: Vec<PathBuf>,
    created_dirs: Vec<PathBuf>,
}

impl PublishedStage {
    fn rollback(&self, model_dir: &Path) -> std::result::Result<(), String> {
        let mut errors = Vec::new();
        for path in self.moved_files.iter().rev() {
            match fs::remove_file(path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => errors.push(format!("{}: {e}", path.display())),
            }
        }
        for dir in self.created_dirs.iter().rev() {
            let _ = fs::remove_dir(dir);
        }
        if errors.is_empty() { Ok(()) } else { Err(format!("{}: {}", model_dir.display(), errors.join("; "))) }
    }
}

/// Publish the staged folder into the existing plain model folder, merging directories and never
/// overwriting an existing entry. Tracks every file/directory created so the caller can roll back.
fn publish_stage_tracked(staging: &Path, model_dir: &Path, published: &mut PublishedStage) -> Result<()> {
    match fs::symlink_metadata(model_dir) {
        Ok(m) if m.is_dir() && !crate::path_safe::metadata_is_link(&m) => {}
        Ok(_) => return Err(Error::InvalidRequest(format!("{} is not a plain folder for the imported model", model_dir.display()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir(model_dir).at(model_dir)?;
            published.created_dirs.push(model_dir.to_path_buf());
        }
        Err(e) => return Err(Error::io(model_dir, e)),
    }
    move_stage_entries_tracked(staging, model_dir, published)?;
    Ok(())
}

fn move_stage_entries_tracked(from: &Path, to: &Path, published: &mut PublishedStage) -> Result<()> {
    replacement_crash_point(ReplacementCrashPoint::Publishing(published.moved_files.len()));
    if take_replacement_publish_failure(published.moved_files.len()) {
        return Err(Error::Internal("test: replacement publication interrupted".into()));
    }
    for e in fs::read_dir(from).at(from)? {
        let e = e.at(from)?;
        let src = e.path();
        let dest = to.join(e.file_name());
        let ft = e.file_type().at(&src)?;
        if ft.is_symlink() || (!ft.is_file() && !ft.is_dir()) {
            return Err(Error::InvalidRequest(format!("{} is a link or special file and cannot be published", src.display())));
        }
        if ft.is_dir() {
            match fs::symlink_metadata(&dest) {
                Ok(m) if m.is_dir() && !crate::path_safe::metadata_is_link(&m) => {}
                Ok(_) => return Err(Error::InvalidRequest(format!("{} already exists and is not a plain folder", dest.display()))),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    fs::create_dir(&dest).at(&dest)?;
                    published.created_dirs.push(dest.clone());
                }
                Err(e) => return Err(Error::io(&dest, e)),
            }
            move_stage_entries_tracked(&src, &dest, published)?;
        } else {
            if fs::symlink_metadata(&dest).is_ok() {
                return Err(Error::InvalidRequest(format!("{} already exists; nothing was overwritten", dest.display())));
            }
            fs::rename(&src, &dest).at(&dest)?;
            published.moved_files.push(dest);
            replacement_crash_point(ReplacementCrashPoint::Publishing(published.moved_files.len()));
            if take_replacement_publish_failure(published.moved_files.len()) {
                return Err(Error::Internal("test: replacement publication interrupted".into()));
            }
        }
    }
    Ok(())
}

/// How one file of a refreshed import is held: the link the earlier import made (its bytes are the blob of the hash the
/// manifest records, which the comparison proved the picked file holds), a link made now, or the file left where the
/// person keeps it on another volume. A file the earlier import only referenced has no blob in the store; it is imported
/// now, which links it once its folder is on the library's own disk.
fn refresh_placement(root: &Path, cas: &mut Cas, target: &ImportTarget, abs: &Path, dest: &Path, f: &ManifestFile) -> Result<(ImportPlacement, Option<Coded>)> {
    if let Ok(m) = fs::symlink_metadata(dest) {
        if m.is_file() && m.len() == f.size {
            let digest = match digests::recorded(root, dest) {
                Some(hash) => hash,
                None => {
                    // Capture the version before the read so a file changed during it is never recorded.
                    let at = digests::stat(dest);
                    let (hash, _) = sha256_file(dest)?;
                    if hash == f.sha256 {
                        if let Some(at) = at {
                            let _ = digests::record_at(root, dest, &hash, digests::Origin::Import, at);
                        }
                    }
                    hash
                }
            };
            if digest == f.sha256 {
                return Ok((ImportPlacement::AlreadyInStore, None));
            }
        }
        return Err(CoreError::DestinationExists { path: dest.into() }.into());
    }
    let materialized = match cas.materialize(&f.sha256, dest, CopyPolicy::forbid()) {
        Err(CoreError::BlobMissing { .. }) => {
            // Import only creates the store blob. The desktop resolves the model path, never the blob.
            let opts = ImportOptions { copy: CopyPolicy::forbid(), expect_sha256: Some(f.sha256.clone()), manifest: Some(target.id.clone()) };
            cas.import(abs, &opts).and_then(|_| cas.materialize(&f.sha256, dest, CopyPolicy::forbid()))
        }
        result => result,
    };
    match materialized {
        Ok(o) if o.placement == Placement::AlreadyPresent => Ok((ImportPlacement::AlreadyInStore, None)),
        Ok(_) => Ok((ImportPlacement::Hardlinked, None)),
        Err(CoreError::LinkFailed { reason, .. }) => Ok((ImportPlacement::ReferencedInPlace, Some(Coded::new(Code::ImportNoHardlink).with("reason", reason)))),
        Err(e) => Err(e.into()),
    }
}

/// The file `rel` names inside `dir`: a path made of plain names only, so a recorded path can never leave the folder
/// it belongs to (`..`, a drive prefix or a root is refused). `None` when `rel` is not such a path.
fn inside(dir: &Path, rel: &str) -> Option<PathBuf> {
    let mut out = dir.to_path_buf();
    for part in Path::new(rel).components() {
        match part {
            std::path::Component::Normal(name) => out.push(name),
            std::path::Component::CurDir => {}
            _ => return None,
        }
    }
    (out != dir).then_some(out)
}

/// Write `.plinth-import.json`: the folder this import's files came from, when, and the files that stay there (another
/// volume, referenced in place).
fn write_sidecar(model_dir: &Path, target: &ImportTarget, files: &[ImportedFile]) -> Result<()> {
    let referenced: Vec<&ImportedFile> = files.iter().filter(|f| f.placement == ImportPlacement::ReferencedInPlace).collect();
    let sidecar_path = model_dir.join(IMPORT_SIDECAR);
    let sidecar = ImportSidecar {
        schema: 1,
        source_folder: target.dir.clone(),
        imported_unix: now_unix(),
        referenced: referenced
            .iter()
            .map(|f| ReferencedFile {
                path: f.path.clone(),
                absolute: target.dir.join(f.path.replace('/', std::path::MAIN_SEPARATOR_STR)),
                size: f.size,
                sha256: f.sha256.clone(),
            })
            .collect(),
    };
    // Check the complete set immediately before replacing the old references: every destination the import recorded
    // is read back where the import put it. The listing `walk_folder_files` returns is a display listing (a folder is
    // cut at `FOLDER_MAX_FILES` and nothing below six levels is looked into), so it cannot prove that a file the
    // scanner accepted is missing; the old sidecar is not consulted either, so it can never mask a link that is not
    // there.
    let library_root = fs::canonicalize(model_dir).at(model_dir)?;
    let mut source_root: Option<PathBuf> = None;
    for f in files {
        let dest = inside(model_dir, &f.path).ok_or_else(|| Error::io(model_dir.join(&f.path), std::io::ErrorKind::NotFound.into()))?;
        let (path, root) = if f.placement == ImportPlacement::ReferencedInPlace {
            // A file that stays where the person keeps it must not also be a file of the library.
            if fs::symlink_metadata(&dest).is_ok() {
                return Err(CoreError::DestinationExists { path: dest }.into());
            }
            let path = inside(&target.dir, &f.path).ok_or_else(|| Error::io(target.dir.join(&f.path), std::io::ErrorKind::NotFound.into()))?;
            if source_root.is_none() {
                source_root = Some(fs::canonicalize(&target.dir).at(&target.dir)?);
            }
            (path, source_root.as_ref().expect("the source folder was just canonicalized"))
        } else {
            // The link the library holds: a file of its own, never a symlink standing in for one.
            match fs::symlink_metadata(&dest) {
                Ok(m) if m.is_file() => (dest, &library_root),
                _ => return Err(Error::io(dest, std::io::ErrorKind::NotFound.into())),
            }
        };
        let file = fs::File::open(&path).at(&path)?;
        let meta = file.metadata().at(&path)?;
        if !meta.is_file() || meta.len() != f.size {
            return Err(Error::io(path, std::io::ErrorKind::InvalidData.into()));
        }
        // The bytes are read from the folder they belong to: nothing along the way (a symlinked folder, a junction)
        // may lead out of it, which is what listing the folder's own entries used to guarantee.
        let real = fs::canonicalize(&path).at(&path)?;
        if !real.starts_with(root) {
            return Err(Error::io(path, std::io::ErrorKind::NotFound.into()));
        }
    }
    let data = serde_json::to_vec_pretty(&sidecar).map_err(|source| Error::Json { path: sidecar_path.clone(), source })?;
    use std::io::Write;
    let mut tmp = tempfile::NamedTempFile::new_in(model_dir).at(model_dir)?;
    tmp.write_all(&data).at(&sidecar_path)?;
    tmp.persist(&sidecar_path).map_err(|e| Error::io(&sidecar_path, e.error))?;
    Ok(())
}

fn now_unix() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// What an import does when the id it targets already holds a model with other files. Replacing only ever happens when
/// the caller says so: it is the person's choice, made after they were told which model is there (issue #145).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OnConflict {
    Refuse,
    Replace,
}

/// What the library already holds under the id an import targets.
enum Existing {
    /// No model has this id.
    None,
    /// The picked folder holds exactly the files the manifest records, byte for byte.
    Same,
    /// A model made from another folder, with other files.
    Different(Conflict),
}

/// The model that is already in the library, named for the person who has to choose (issue #145).
struct Conflict {
    id: String,
    /// The folder the earlier import recorded; `None` when an older Plinth wrote the manifest and no sidecar.
    source: Option<PathBuf>,
    /// How many files the model that is there has.
    files: usize,
}

impl Conflict {
    /// The conflict of the model in `model_dir`; `manifest` is `None` when it could not be read.
    fn of(target: &ImportTarget, model_dir: &Path, manifest: Option<&Variant>, sidecar: Option<ImportSidecar>) -> Conflict {
        let files = manifest.map(|m| m.files.len()).unwrap_or_else(|| folder_files(model_dir).len());
        Conflict { id: target.id.clone(), source: sidecar.map(|s| s.source_folder), files }
    }

    fn into_error(self, target: &ImportTarget) -> Error {
        match self.source {
            Some(from) => Error::ImportConflict { id: self.id, from, files: self.files, picked: target.dir.clone() },
            None => Error::ImportConflictLegacy { id: self.id, files: self.files, picked: target.dir.clone() },
        }
    }
}

/// Whether the picked folder holds the same files the manifest records: the same relative paths and the same sizes.
fn same_files_by_size(target: &ImportTarget, manifest: &Variant) -> bool {
    if manifest.files.len() != target.files.len() {
        return false;
    }
    let mut by_path: BTreeMap<String, u64> = BTreeMap::new();
    for f in &manifest.files {
        by_path.insert(f.path.to_lowercase(), f.size);
    }
    target.files.iter().all(|rel| {
        let size = fs::metadata(target.dir.join(rel)).map(|m| m.len()).ok();
        size.is_some() && by_path.get(&rel.to_lowercase()) == size.as_ref()
    })
}

/// One model to import: the folder whose files they are, the id its manifest gets, and its files (relative paths
/// with forward slashes, sorted).
#[derive(Debug, Clone, PartialEq)]
struct ImportTarget {
    dir: PathBuf,
    /// The manifest's repo segment: the folder's own name, or a disambiguated one.
    repo: String,
    id: String,
    files: Vec<String>,
    /// The folder's own name, for the manifest's family and display name.
    folder: String,
    /// True only for opt-in parent projector rows; they may refresh equal files but never replace different ones.
    projector_only: bool,
}

/// What the library already holds under the id `target` imports as, by content. With
/// `record_digests=false` this is read-only: it never creates the library root or writes a
/// digest record, so desktop preflight can use the exact same criterion before any side effect.
fn existing_model_at(root: &Path, target: &ImportTarget, record_digests: bool) -> Result<Existing> {
    let model_dir = Library::model_dir_at(root, "local", &target.repo, "imported")?;
    let manifest_path = model_dir.join(MANIFEST_FILE);
    if !manifest_path.exists() {
        return Ok(Existing::None);
    }
    let sidecar = import_sidecar(&model_dir);
    // A manifest that cannot be read is still a model that is there: it is treated as one made from other files.
    let manifest = Variant::load(&manifest_path).ok();
    let Some(manifest) = &manifest else {
        return Ok(Existing::Different(Conflict::of(target, &model_dir, None, sidecar)));
    };
    if !same_files_by_size(target, manifest) {
        return Ok(Existing::Different(Conflict::of(target, &model_dir, Some(manifest), sidecar)));
    }
    // The sizes and names are the same: only the bytes can tell a re-quantised file from the one that was imported.
    // The digest Plinth recorded for the file is used where there is one, so re-picking a folder it imported before
    // reads no file here.
    for f in &manifest.files {
        let abs = target.dir.join(f.path.replace('/', std::path::MAIN_SEPARATOR_STR));
        let sha256 = match digests::recorded(root, &abs) {
            Some(h) => h,
            None => {
                let at = digests::stat(&abs);
                let (hash, size) = sha256_file(&abs)?;
                if size != f.size {
                    return Ok(Existing::Different(Conflict::of(target, &model_dir, Some(manifest), sidecar)));
                }
                if record_digests {
                    if let Some(at) = at {
                        let _ = digests::record_at(root, &abs, &hash, digests::Origin::Import, at);
                    }
                }
                hash
            }
        };
        if sha256 != f.sha256 {
            return Ok(Existing::Different(Conflict::of(target, &model_dir, Some(manifest), sidecar)));
        }
    }
    Ok(Existing::Same)
}

/// The selected candidates (ids) whose import would destructively replace a *different* existing
/// library model. This mirrors `check_import_target` + `existing_model` exactly and is read-only:
/// it does not create/open the library root or write digest records. Candidate targets that are
/// only parent projectors are excluded because they never delete a different existing row.
/// Desktop preflight uses this to run the destructive recovery guard only for real replacements.
pub fn replacement_ids_at(root: &Path, src: &Path, keys: &[String], projectors: bool) -> Result<Vec<String>> {
    let src = canonical_import_source(src)?;
    let (scan, models) = if projectors {
        scan_import_with_projectors(&src)?
    } else {
        let scan = scan_import(&src)?;
        let models = scan.candidates.len();
        (scan, models)
    };
    let picked = scan.pick(keys)?;
    if projectors && !picked.iter().any(|c| scan.candidates[..models].contains(c)) {
        return Err(Error::InvalidRequest("choose a model alongside the shared projector".into()));
    }
    let mut ids = Vec::new();
    for candidate in picked {
        let projector_only = projectors && !scan.candidates[..models].contains(candidate);
        if projector_only {
            continue;
        }
        let target = candidate.target(&src);
        if matches!(existing_model_at(root, &target, false)?, Existing::Different(_)) {
            ids.push(candidate.id.clone());
        }
    }
    Ok(ids)
}

/// The single target [`Library::import_folder`] imports: the folder itself when it holds weights (its manifest id
/// does not change) — its files stop at the next model below it (issue #71), so importing the folder cannot
/// claim another model's bytes under a nested path. A folder that holds a collection of models and no weights of
/// its own is refused here: this one-model call would collapse the collection into one library entry, so the
/// caller lists the candidates to pick from instead ([`Library::import_scan`], [`Library::import_selected`]).
/// Only a folder with no weights anywhere falls back to every file below it under its own name, as it always did.
fn whole_folder_target(src: &Path) -> Result<ImportTarget> {
    let scan = scan_import(src)?;
    let folder = src
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| Error::InvalidRequest("folder has no usable name".into()))?
        .to_string();
    if let Some(c) = scan.candidates.iter().find(|c| c.rel.is_empty()) {
        return Ok(c.target(src));
    }
    if !scan.candidates.is_empty() {
        let have: Vec<&str> = scan.candidates.iter().map(|c| c.id.as_str()).collect();
        return Err(Error::InvalidRequest(format!(
            "{} holds {} models ({}) and no model of its own; import them one by one instead of as one folder",
            src.display(),
            scan.candidates.len(),
            have.join(", ")
        )));
    }
    // A folder that holds only companions (a projector, a pure MTP/draft layer, a native pack's sidecars) has no
    // model to import: keep the same protection as the preview instead of falling back to treating them as a model.
    let companions = super::pack_companions(src);
    if !companions.is_empty() {
        return Err(Error::InvalidRequest(format!(
            "{} holds only companion files ({}) and no model",
            src.display(),
            companions.join(", ")
        )));
    }
    let mut rels = Vec::new();
    let mut seen = 0usize;
    collect_files_capped(src, src, &mut rels, &mut seen, SCAN_MAX_FILES)?;
    rels.sort();
    if rels.is_empty() {
        return Err(Error::InvalidRequest(format!("{} contains no files", src.display())));
    }
    Ok(ImportTarget { dir: src.to_path_buf(), repo: folder.clone(), id: format!("local/{folder}"), files: rels, folder, projector_only: false })
}

/// How deep the import scan walks and how many files it looks at before it gives up. A model folder holds a
/// handful of files; a folder this large is the wrong one ("all my downloads"), and scanning it would only make
/// the screen wait.
pub const SCAN_MAX_DEPTH: u32 = 8;
pub const SCAN_MAX_FILES: usize = 20_000;

/// The format of a model's weights, from the files in its folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelFormat {
    Gguf,
    Safetensors,
    Strata,
    Basalt,
    Ninfer,
}

impl ModelFormat {
    pub const fn as_str(self) -> &'static str {
        match self {
            ModelFormat::Gguf => "gguf",
            ModelFormat::Safetensors => "safetensors",
            ModelFormat::Strata => "strata",
            ModelFormat::Basalt => "basalt",
            ModelFormat::Ninfer => "ninfer",
        }
    }

    /// The format a file's name gives, when it is a weight file at all.
    pub fn of(name: &str) -> Option<ModelFormat> {
        let n = name.to_ascii_lowercase();
        if n.ends_with(".ninfer") {
            if plinth_core::native::is_ninfer_override_table(name) {
                None
            } else {
                Some(ModelFormat::Ninfer)
            }
        } else if n.ends_with(".basalt") {
            Some(ModelFormat::Basalt)
        } else if n.ends_with(".strata") {
            Some(ModelFormat::Strata)
        } else if n.ends_with(".safetensors") {
            Some(ModelFormat::Safetensors)
        } else if n.ends_with(".gguf") && !is_projector_file(&n) {
            Some(ModelFormat::Gguf)
        } else {
            None
        }
    }
}

/// One model a folder holds: the nearest folder that holds weights, with the files that go with them (the split
/// shards, the projector, the tokenizer and config files beside them).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImportCandidate {
    /// The folder, relative to the scanned folder, forward slashes. Empty for the scanned folder itself.
    pub rel: String,
    /// The folder's own name, and with it the manifest's repo segment unless it was disambiguated.
    pub folder: String,
    /// The manifest id this candidate imports as: `local/<folder>`, disambiguated (see [`assign_ids`]).
    pub id: String,
    /// The weights' format.
    pub format: ModelFormat,
    /// The family or quantisation the file names give (`Q4_K_M`, `BF16` ...), empty when they say nothing.
    pub family: String,
    /// The files that belong to it, relative to its folder, forward slashes, sorted.
    pub files: Vec<String>,
    pub file_count: usize,
    pub bytes: u64,
    /// What a native Strata package still lacks before it can run (issues #75 and #94): the main pack, its PLE table,
    /// its four tokenizer files. The import is **allowed** either way — the person may add the files later — so these are
    /// coded warnings for the preview, never a refusal. Empty for every other format and for a complete package.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<Coded>,
    /// Name-only preview evidence from this scan: for one incomplete standard GGUF split group in
    /// this candidate's own directory, the part numbers the scan did not list. Never proof that
    /// files are missing on disk, and never registration/import/selection/launch data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_listed_shard_parts: Option<StandardSplitNotListed>,
}

/// Bounds for the optional `not_listed_shard_parts` hint. These mirror the existing missing-shard
/// UI limits (`MISSING_SHARD_LIMITS`: files 256, total 64, parts 4, base 64); exceeding any bound
/// suppresses the hint. The scanner's own `SCAN_MAX_FILES = 20_000` already bounds the complete walk.
const STANDARD_SPLIT_MAX_DIRECT_FILES: usize = 256;
const STANDARD_SPLIT_MAX_TOTAL: u32 = 64;
const STANDARD_SPLIT_MAX_NOT_LISTED: usize = 4;
const STANDARD_SPLIT_MAX_BASE: usize = 64;

/// Part numbers not listed in the current scan for one incomplete standard GGUF split group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StandardSplitNotListed {
    pub total: u32,
    pub not_listed_parts: Vec<u32>,
}

impl ImportCandidate {
    /// The import this candidate names, for the folder the scan was made from.
    fn target(&self, root: &Path) -> ImportTarget {
        ImportTarget {
            dir: root.join(self.rel.replace('/', std::path::MAIN_SEPARATOR_STR)),
            repo: self.id.strip_prefix("local/").unwrap_or(&self.folder).to_string(),
            id: self.id.clone(),
            files: self.files.clone(),
            folder: self.folder.clone(),
            projector_only: false,
        }
    }

    /// Whether `needle` names this candidate: its id (`local/Qwen3 8B`), its folder name, or its path below the
    /// scanned folder. Case-insensitive, as Windows paths are.
    pub fn matches(&self, needle: &str) -> bool {
        let n = needle.trim().trim_end_matches(['/', '\\']);
        let l = n.replace('\\', "/").to_ascii_lowercase();
        !l.is_empty()
            && (self.id.to_ascii_lowercase() == l || self.rel.to_ascii_lowercase() == l || self.folder.to_ascii_lowercase() == l)
    }
}

/// An optional parent projector candidate that could not be inspected or
/// content-hashed during the projector-aware scan. It is reported separately so
/// readable models remain importable; selecting its stale id is rejected explicitly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnavailableProjector {
    /// Folder relative to the scanned root, forward slashes; empty for the root itself.
    pub rel: String,
    /// The folder's own name.
    pub folder: String,
    /// The projector files the candidate would have contained, relative to its folder.
    pub files: Vec<String>,
    /// File-specific reason (for example an unreadable file or its I/O error).
    pub reason: String,
}

/// What [`scan_import`] found: the models a folder holds, each one a candidate to import.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImportScan {
    pub candidates: Vec<ImportCandidate>,
    /// How many files the walk looked at (the cap is [`SCAN_MAX_FILES`]).
    pub files_scanned: usize,
    /// Retained for clients of the preview. An incomplete scan now returns an error.
    pub depth_limited: bool,
    /// Optional parent projectors that could not be hashed; readable models stay available.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unavailable_projectors: Vec<UnavailableProjector>,
}

impl ImportScan {
    /// The candidates `keys` name, in the scan's order. A key that names none is refused, so a typo never imports a
    /// folder the person did not mean.
    pub fn pick<'a>(&'a self, keys: &[String]) -> Result<Vec<&'a ImportCandidate>> {
        let mut out: Vec<&ImportCandidate> = Vec::new();
        for k in keys {
            let normalized = k.trim().trim_end_matches(['/', '\\']).replace('\\', "/");
            let exact = self.candidates.iter().find(|c| c.id.eq_ignore_ascii_case(&normalized));
            let candidate = if let Some(exact) = exact {
                exact
            } else {
                let mut matches = self.candidates.iter().filter(|c| c.matches(k));
                let Some(first) = matches.next() else {
                    let key = normalized.to_ascii_lowercase();
                    if let Some(projector) = self.unavailable_projectors.iter().find(|projector| {
                        let prefix = format!("local/{}-projectors", projector.folder).to_ascii_lowercase();
                        key == prefix || key.strip_prefix(&prefix).is_some_and(|tail| tail.starts_with('-'))
                    }) {
                        return Err(Error::InvalidRequest(format!(
                            "the optional parent projector {k:?} in {} is unavailable: {}; readable models remain selectable without it; choose a different companion or fix access and re-check",
                            if projector.rel.is_empty() { "." } else { &projector.rel },
                            projector.reason
                        )));
                    }
                    let have: Vec<&str> = self.candidates.iter().map(|c| c.id.as_str()).collect();
                    return Err(Error::InvalidRequest(format!("no model {k:?} in this folder; it holds {}", have.join(", "))));
                };
                if matches.next().is_some() {
                    return Err(Error::InvalidRequest(format!("{k:?} names more than one model; use a candidate ID or relative folder path")));
                }
                first
            };
            if !out.contains(&candidate) {
                out.push(candidate);
            }
        }
        Ok(out)
    }

    /// The ids every candidate gets, in the scan's order (the default selection of a screen).
    pub fn ids(&self) -> Vec<String> {
        self.candidates.iter().map(|c| c.id.clone()).collect()
    }
}

/// A file name is a vision projector, which goes with the weights of its folder and is never a model of its own.
/// The spellings are [`plinth_core::projector::is_projector`]'s, the same rule the repository listing reads.
pub fn is_projector_file(name: &str) -> bool {
    plinth_core::projector::is_projector(name)
}

/// Whether a file is model weights on its own: a GGUF (a split shard included) that is not a projector or a draft
/// layer, a safetensors file, or a `.strata`/`.basalt` pack.
///
/// A companion of a model family is not weights of its own (issues #75, #94 and #163): the `Vision.strata` picture
/// file, an `MTP/` draft layer, a GGUF `mmproj` and a GGUF `*-MTP.gguf` draft belong to the model beside them, so a
/// folder that holds one of those is a support folder of the model above it, never a second model. The name-only
/// form is the fallback; callers with the file's path use [`is_weight_file_at`], which also checks a draft-named
/// GGUF's header to keep a full model whose name mentions MTP.
pub fn is_weight_file(name: &str) -> bool {
    ModelFormat::of(name).is_some() && !plinth_core::native::is_companion(name)
}

/// Whether the file at `path` is model weights on its own, using its header when its name suggests a draft.
pub fn is_weight_file_at(path: &Path) -> bool {
    let name = path.file_name().and_then(|n| n.to_str()).map(str::to_owned).unwrap_or_else(|| path.to_string_lossy().into_owned());
    ModelFormat::of(&name).is_some() && !crate::gguf_peek::is_companion(path)
}

/// What a native Strata package still lacks before it can run, as coded warnings for the import preview (issues #75
/// and #94). The import itself is allowed either way: the person may add the files later, and Plinth names exactly
/// which files and which folder, so the preview is not a dead end. Empty for every other format and for a complete
/// package.
///
/// `dir` is the folder the pack itself is in — the package root, where the PLE table and the `tokenizer/` folder go.
fn native_companion_warnings(candidate: &ImportCandidate, dir: &Path) -> Vec<Coded> {
    use plinth_core::native;
    if candidate.format != ModelFormat::Strata {
        return Vec::new();
    }
    let base = |f: &String| f.rsplit('/').next().unwrap_or(f).to_string();
    let packs: Vec<&String> = candidate.files.iter().filter(|f| native::is_pack(f)).collect();
    let Some(main) = packs.iter().find(|f| native::pack_role(f) == native::PackRole::Main) else {
        // companions alone: there is no model here to prepare, so the preview says which files these are
        let files = packs.iter().map(|f| base(f)).collect::<Vec<_>>().join(", ");
        return vec![Coded::new(Code::ImportStrataSidecarOnly).with("folder", dir.to_string_lossy().into_owned()).with("files", files)];
    };
    let mut missing: Vec<String> = Vec::new();
    if !candidate.files.iter().any(|f| native::ple_file(f).is_some()) {
        missing.push(native::PLE_FILES[0].to_string());
    }
    let has_all = |dir: &str| native::TOKENIZER_FILES.iter().all(|n| candidate.files.iter().any(|f| f.eq_ignore_ascii_case(&format!("{dir}/{n}"))));
    let mut dirs: Vec<String> = candidate.files.iter().filter(|f| native::is_tokenizer_path(f)).filter_map(|f| f.rsplit_once('/').map(|(d, _)| d.to_string())).collect();
    dirs.sort();
    dirs.dedup();
    if !dirs.iter().any(|d| has_all(d)) {
        missing.extend(native::TOKENIZER_FILES.iter().map(|n| format!("{}/{n}", native::TOKENIZER_DIR)));
    }
    if missing.is_empty() {
        return Vec::new();
    }
    if let Some(shape) = native::non_qwen4_pack_shape_hint(&format!("{}/{}", candidate.folder, *main)) {
        return vec![Coded::new(Code::StrataShapeUnsupported)
            .with("shape", shape.label())
            .with("file", base(*main))
            .with("missing", missing.join(", "))];
    }
    vec![Coded::new(Code::ImportStrataCompanions).with("folder", dir.to_string_lossy().into_owned()).with("files", missing.join(", "))]
}

/// `name-00002-of-00005.gguf` -> (index, count, "name"): the shards of one split GGUF model.
///
/// One parser for every crate (`plinth_core::shard::parse_shard_name`), downloader suffixes
/// included: a renamed copy (`...-00002-of-00002-2.gguf`, issue #81) is still that part.
pub fn shard_of(file_name: &str) -> Option<(u32, u32, &str)> {
    let parsed = plinth_core::shard::parse_shard_name(file_name)?;
    // the base is the head of the given name (the parser keeps it verbatim)
    Some((parsed.index, parsed.total, &file_name[..parsed.base.len()]))
}

/// The models a folder holds, grouped by the nearest folder that holds weights. Read-only.
///
/// A folder that holds weights directly is one model: the files in it and in the folders below it that hold no
/// weights of their own (the split shards, the projector, the tokenizer and config files) belong to it, so a
/// model is never split into pieces. A folder below it that holds weights is the next model, and its files are
/// its own (issue #71): an ancestor candidate never also claims a descendant model's files, and a collection
/// root that happens to hold a stray weight file is a candidate of its own beside the models it holds. A folder
/// that holds no weights is looked into. Symlinks are not followed, and the walk stops at [`SCAN_MAX_DEPTH`]
/// levels and [`SCAN_MAX_FILES`] files.
pub fn scan_import(src: &Path) -> Result<ImportScan> {
    scan_import_limits(src, SCAN_MAX_FILES)
}

/// `scan_import` with the file cap a test can reach (the shipped cap is `SCAN_MAX_FILES`).
fn scan_import_limits(src: &Path, max_files: usize) -> Result<ImportScan> {
    Ok(scan_candidates(src, max_files, false)?.0)
}

/// Preserve ordinary model IDs and append optional projector-only entries after
/// them. The returned count separates the default selection from opt-in files.
pub fn scan_import_with_projectors(src: &Path) -> Result<(ImportScan, usize)> {
    scan_candidates(src, SCAN_MAX_FILES, true)
}

/// Content identity of one parent projector-only candidate (relative names, sizes and sha256 of every
/// projector file). Two collections with the same folder name but different projector bytes get different
/// library ids, while the same projector bytes keep the same id when reimported from the same folder name
/// (including a moved or copied collection). The first 16 hex chars match the library's native-pack ids.
fn projector_identity_suffix(dir: &Path, files: &[String]) -> Result<String> {
    let mut members = files.to_vec();
    members.sort();
    let mut material = Vec::new();
    for rel in members {
        let path = dir.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        let (digest, size) = sha256_file(&path)?;
        material.extend((rel.len() as u64).to_le_bytes());
        material.extend(rel.as_bytes());
        material.extend(size.to_le_bytes());
        material.extend(digest.as_bytes());
    }
    Ok(sha256_bytes(&material)[..16].to_string())
}

fn scan_candidates(src: &Path, max_files: usize, include_projectors: bool) -> Result<(ImportScan, usize)> {
    let mut st = Scan { candidates: vec![], files: 0, dirs: 0, max_files, include_projectors, projectors: vec![], unavailable_projectors: vec![], direct_listings: vec![] };
    walk_models(src, src, "", 0, None, &mut st)?;
    // Name-only missing-part evidence uses only the direct regular filenames already collected by
    // list_dir during the walk; no additional I/O. Any incomplete/unknown listing or a directory
    // over the existing hint bound suppresses every hint.
    let not_listed_by_rel = not_listed_shard_parts_by_rel(&st.direct_listings);
    for candidate in &mut st.candidates {
        if candidate.format == ModelFormat::Gguf {
            candidate.not_listed_shard_parts = not_listed_by_rel.get(&candidate.rel).cloned();
        }
        candidate.files.sort();
        candidate.file_count = candidate.files.len();
        candidate.family = guess_quant(&candidate.folder, &candidate.files.iter().map(PathBuf::from).collect::<Vec<_>>()).unwrap_or_default();
    }
    let mut candidates: Vec<ImportCandidate> = st.candidates;
    assign_ids(&mut candidates);
    candidates.sort_by(|a, b| a.rel.cmp(&b.rel));
    for candidate in &mut candidates {
        let dir = if candidate.rel.is_empty() { src.to_path_buf() } else { src.join(candidate.rel.replace('/', std::path::MAIN_SEPARATOR_STR)) };
        candidate.warnings = native_companion_warnings(candidate, &dir);
    }
    let models = candidates.len();
    let mut taken: BTreeSet<_> = candidates.iter().map(|c| c.id.to_ascii_lowercase()).collect();
    let mut unavailable_projectors = std::mem::take(&mut st.unavailable_projectors);
    for mut c in st.projectors {
        let dir = if c.rel.is_empty() { src.to_path_buf() } else { src.join(c.rel.replace('/', std::path::MAIN_SEPARATOR_STR)) };
        let identity = match projector_identity_suffix(&dir, &c.files) {
            Ok(identity) => identity,
            Err(e) => {
                unavailable_projectors.push(UnavailableProjector {
                    rel: c.rel,
                    folder: c.folder,
                    files: c.files,
                    reason: e.to_string(),
                });
                continue;
            }
        };
        let base = format!("local/{}-projectors-{identity}", c.folder);
        c.id = base.clone();
        let mut suffix = 1;
        while !taken.insert(c.id.to_ascii_lowercase()) {
            suffix += 1;
            c.id = format!("{base}-{suffix}");
        }
        candidates.push(c);
    }
    Ok((ImportScan { candidates, files_scanned: st.files, depth_limited: false, unavailable_projectors }, models))
}

struct Scan {
    include_projectors: bool,
    projectors: Vec<ImportCandidate>,
    unavailable_projectors: Vec<UnavailableProjector>,
    candidates: Vec<ImportCandidate>,
    files: usize,
    dirs: usize,
    max_files: usize,
    /// Direct regular filenames of every visited directory, captured from the existing list_dir call
    /// so split evidence needs no extra directory reads.
    direct_listings: Vec<(String, Vec<String>, bool)>,
}

fn too_big(path: &Path, files: usize) -> Error {
    Error::ImportTooBig { path: path.to_path_buf(), files }
}

/// The names directly in `dir` (files and folders apart), without following symlinks.
/// The third result is false when a non-regular/special entry (for example a symlink) was skipped;
/// such an unknown listing must not produce a name-only missing-part hint.
fn list_dir(root: &Path, dir: &Path, st: &mut Scan) -> Result<(Vec<String>, Vec<String>, bool)> {
    let mut files = Vec::new();
    let mut dirs = Vec::new();
    let mut complete = true;
    for e in fs::read_dir(dir).at(dir)? {
        let e = e.at(dir)?;
        let name = e.file_name().to_string_lossy().into_owned();
        match e.file_type().at(e.path())? {
            t if t.is_dir() => {
                if !name.starts_with('.') {
                    st.dirs += 1;
                    dirs.push(name);
                }
            }
            t if t.is_file() => {
                st.files += 1;
                files.push(name);
            }
            _ => complete = false,
        }
        if st.files > st.max_files || st.dirs > st.max_files {
            return Err(too_big(root, st.max_files));
        }
    }
    files.sort();
    dirs.sort();
    Ok((files, dirs, complete))
}

/// Whether `name` is `expected` with only the `.gguf` extension's ASCII case different. The full
/// stem (base, part number and total) must match exactly: `parse_shard_name` reads numeric fields
/// with `u32::from_str`, which accepts a leading `+`, so `Base-+0002-of-00002.GGUF` must not stand
/// in for the canonical `Base-00002-of-00002.gguf`.
fn extension_case_variant(name: &str, expected: &str) -> bool {
    let Some(stem) = expected.strip_suffix(".gguf") else { return false };
    let Some((name_stem, ext)) = name.rsplit_once('.') else { return false };
    name_stem == stem && ext.eq_ignore_ascii_case("gguf")
}

/// Strict selectability rule shared with the desktop preview's complete-split helper: a downloader
/// renamed part must start with the expected stem; an unrenamed part must be exact or differ only
/// in the .gguf extension's ASCII case. Leading-plus decoys and other noncanonical spellings fail.
fn standard_part_name_is_selectable(name: &str, parsed: &plinth_core::shard::ShardName) -> bool {
    let Some(expected_stem) = parsed.expected.strip_suffix(".gguf") else { return false };
    if parsed.renamed {
        return name.starts_with(expected_stem);
    }
    name == parsed.expected || extension_case_variant(name, &parsed.expected)
}

/// Pure, no-I/O analysis of one directory's complete direct regular filenames. Returns the group
/// key only when there is exactly one selectable standard multi-part GGUF group, no duplicate
/// part/base/total conflict, no extra weight/companion/sidecar extension, and bounded sizes.
fn standard_split_not_listed_with_key(names: &[String]) -> Option<(String, StandardSplitNotListed)> {
    if names.is_empty() || names.len() > STANDARD_SPLIT_MAX_DIRECT_FILES {
        return None;
    }
    struct Group {
        bases: BTreeSet<String>,
        totals: BTreeSet<u32>,
        parts: BTreeMap<u32, usize>,
    }
    let mut groups: BTreeMap<String, Group> = BTreeMap::new();
    for name in names {
        if name.is_empty()
            || name.contains('/')
            || name.contains('\\')
            || name.contains(':')
            || name.contains('\0')
            || name.contains('\u{FFFD}')
        {
            return None;
        }
        let lower = name.to_ascii_lowercase();
        if let Some(parsed) = plinth_core::shard::parse_shard_name(name) {
            if parsed.total < 2
                || parsed.total > STANDARD_SPLIT_MAX_TOTAL
                || parsed.base.len() > STANDARD_SPLIT_MAX_BASE
            {
                return None;
            }
            if !standard_part_name_is_selectable(name, &parsed) {
                return None;
            }
            let key = parsed.base.to_ascii_lowercase();
            let group = groups.entry(key.clone()).or_insert_with(|| Group {
                bases: BTreeSet::new(),
                totals: BTreeSet::new(),
                parts: BTreeMap::new(),
            });
            group.bases.insert(parsed.base);
            group.totals.insert(parsed.total);
            *group.parts.entry(parsed.index).or_insert(0) += 1;
        } else if lower.ends_with(".gguf")
            || lower.ends_with(".safetensors")
            || lower.ends_with(".strata")
            || lower.ends_with(".basalt")
            || lower.ends_with(".ninfer")
        {
            return None;
        }
    }
    if groups.len() != 1 {
        return None;
    }
    let (key, group) = groups.into_iter().next()?;
    if group.bases.len() != 1 || group.totals.len() != 1 {
        return None;
    }
    let total = *group.totals.iter().next()?;
    if group.parts.values().any(|&count| count != 1) {
        return None;
    }
    let not_listed: Vec<u32> = (1..=total).filter(|part| !group.parts.contains_key(part)).collect();
    if not_listed.is_empty() || not_listed.len() > STANDARD_SPLIT_MAX_NOT_LISTED {
        return None;
    }
    Some((key, StandardSplitNotListed { total, not_listed_parts: not_listed }))
}

/// Apply the pure per-directory analysis to the direct listings already collected by `walk_models`.
/// No extra I/O: only the existing `list_dir` names and completeness flags are inspected. A global
/// incomplete/unknown/truncated listing suppresses every hint; a shard base appearing in another
/// visited directory suppresses the affected group (no cross-directory pairing or guessing).
fn not_listed_shard_parts_by_rel(
    direct_listings: &[(String, Vec<String>, bool)],
) -> BTreeMap<String, StandardSplitNotListed> {
    if !direct_listings
        .iter()
        .all(|(_, names, complete)| *complete && names.len() <= STANDARD_SPLIT_MAX_DIRECT_FILES)
    {
        return BTreeMap::new();
    }
    let mut split_dirs: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (rel, names, _) in direct_listings {
        for name in names {
            if let Some(parsed) = plinth_core::shard::parse_shard_name(name) {
                split_dirs.entry(parsed.base.to_ascii_lowercase()).or_default().insert(rel.clone());
            }
        }
    }
    let mut out = BTreeMap::new();
    for (rel, names, _) in direct_listings {
        if let Some((base, evidence)) = standard_split_not_listed_with_key(names) {
            if split_dirs.get(&base).is_some_and(|dirs| dirs.len() == 1) {
                out.insert(rel.clone(), evidence);
            }
        }
    }
    out
}

/// Return header-identified adapters to leave out of a folder that also holds a confirmed GGUF base.
fn gguf_adapters_beside_model<'a>(dir: &Path, files: &'a [String]) -> BTreeSet<&'a str> {
    let weights = || files.iter().filter(|f| ModelFormat::of(f) == Some(ModelFormat::Gguf) && is_weight_file_at(&dir.join(f)));
    if weights().take(2).count() < 2 {
        return BTreeSet::new();
    }
    #[derive(Default)]
    struct Copies<'a> {
        canonical: Vec<(&'a str, ImportRole)>,
        renamed: BTreeMap<String, Option<ImportRole>>,
    }

    use crate::gguf_peek::ImportRole;
    let mut has_model = false;
    let mut adapters = BTreeSet::new();
    let mut split_groups = BTreeMap::<(String, u32), BTreeMap<u32, Copies<'a>>>::new();
    for name in weights() {
        let role = crate::gguf_peek::import_role(&dir.join(name));
        match role {
            ImportRole::Adapter => {
                adapters.insert(name.as_str());
            }
            ImportRole::PrimaryModel => has_model = true,
            // A weighted first shard only establishes a base once its complete split is confirmed
            // below; otherwise a sibling LoRA must stay in the candidate so the adapter guard applies.
            ImportRole::WeightedFirst { .. } => {}
            _ => {}
        }
        if let Some(part) = plinth_core::shard::parse_shard_name(name) {
            let key = if cfg!(windows) { part.base.to_ascii_lowercase() } else { part.base.clone() };
            let copies = split_groups.entry((key, part.total)).or_default().entry(part.index).or_default();
            if part.renamed {
                copies.renamed.entry(part.base).and_modify(|slot| *slot = None).or_insert(Some(role));
            } else if name == &part.expected
                || (cfg!(windows) && name.eq_ignore_ascii_case(&part.expected))
                || extension_case_variant(name, &part.expected)
            {
                // An unrenamed shard is canonical when its stem is the expected stem and only the
                // `.gguf` extension may differ in case (or the Windows filesystem matches it).
                copies.canonical.push((name, role));
            }
        }
    }

    let regular_file = |name: &str| fs::symlink_metadata(dir.join(name)).is_ok_and(|meta| meta.file_type().is_file());
    // Pick the canonical copy of a later part without letting a differently cased copy mask a
    // broken exact shard. Exact expected names win; otherwise a unique extension-case variant is
    // accepted only when its full stem matches (ASCII case may differ only in `.gguf`), or a
    // filesystem match resolves the expected name (an NTFS directory may be case-insensitive).
    let canonical_role = |copies: &Copies<'a>, expected: &str| -> std::result::Result<Option<ImportRole>, ()> {
        if let Some((_, role)) = copies.canonical.iter().find(|(name, _)| *name == expected) {
            return Ok(Some(*role));
        }
        if copies.canonical.len() == 1 {
            let (name, role) = copies.canonical[0];
            if extension_case_variant(name, expected) || regular_file(expected) {
                return Ok(Some(role));
            }
            return Ok(None);
        }
        if copies.canonical.is_empty() { Ok(None) } else { Err(()) }
    };
    // Anchor the engine's expected names to the first part. Canonical Windows names may differ
    // in case; require that the actual filesystem resolves them, since NTFS directories can be
    // case-sensitive. Downloader renames still use the engine's exact-base matching.
    let complete_split_first = split_groups.iter().any(|((_, count), parts)| {
        if *count < 2 || parts.len() != *count as usize {
            return false;
        }
        let Some(first) = parts.get(&1) else { return false };
        let mut first_candidates: Vec<(String, ImportRole)> = Vec::new();
        if !first.canonical.is_empty() {
            let Some((first_name, _)) = first.canonical.first() else { return false };
            let Some(parsed) = plinth_core::shard::parse_shard_name(first_name) else { return false };
            let base = parsed.base;
            if !first.canonical.iter().all(|(name, _)| plinth_core::shard::parse_shard_name(name).is_some_and(|p| p.base == base)) {
                return false;
            }
            let expected = format!("{base}-00001-of-{count:05}.gguf");
            let role = if let Some((_, role)) = first.canonical.iter().find(|(name, _)| *name == expected) {
                *role
            } else if first.canonical.len() == 1 {
                first.canonical[0].1
            } else {
                return false;
            };
            first_candidates.push((base, role));
        } else {
            // Distinct downloader-renamed first shards have their own exact bases; each can
            // establish a complete split independently instead of making the whole group ambiguous.
            for (base, role) in &first.renamed {
                if let Some(role) = role {
                    first_candidates.push((base.clone(), *role));
                }
            }
        }
        if first_candidates.is_empty() {
            return false;
        }

        first_candidates.into_iter().any(|(base, first_role)| {
            if !matches!(
                first_role,
                ImportRole::MetadataOnlyFirst { count: declared } | ImportRole::WeightedFirst { count: declared }
                    if declared == u64::from(*count)
            ) {
                return false;
            }
            parts.range(2..).all(|(&part, copies)| {
                let expected = format!("{base}-{part:05}-of-{count:05}.gguf");
                let role = match canonical_role(copies, &expected) {
                    Ok(Some(role)) => Some(role),
                    Ok(None) => copies.renamed.get(&base).copied().flatten(),
                    Err(()) => None,
                };
                matches!(role, Some(ImportRole::WeightShard { index, count: declared })
                    if index + 1 == u64::from(part) && declared == u64::from(*count))
            })
        })
    });
    if has_model || complete_split_first { adapters } else { BTreeSet::new() }
}

/// Whether the files directly in one folder make it a model: weights, or safetensors beside their config.
fn holds_weights(dir: &Path, files: &[String]) -> bool {
    let mut config = false;
    let mut safetensors = false;
    for f in files {
        let n = f.to_ascii_lowercase();
        if n == "config.json" || n.ends_with(".safetensors.index.json") {
            config = true;
        } else if n.ends_with(".safetensors") {
            safetensors = true;
        } else if is_weight_file_at(&dir.join(f)) {
            return true;
        }
    }
    // A lone `.safetensors` can be anything (a LoRA adapter, one file of a set kept elsewhere): it is a model of its
    // own only beside its config. A parent folder's weights must never be cut up by an adapter folder below it.
    safetensors && config
}

fn walk_models(root: &Path, dir: &Path, rel: &str, depth: u32, parent: Option<usize>, st: &mut Scan) -> Result<()> {
    let (files, dirs, complete) = list_dir(root, dir, st)?;
    if depth >= SCAN_MAX_DEPTH && !dirs.is_empty() {
        return Err(Error::InvalidRequest(format!("{} exceeds the import scan depth of {SCAN_MAX_DEPTH}; choose a folder closer to the model", root.display())));
    }
    st.direct_listings.push((rel.to_string(), files.clone(), complete));
    let owner = if holds_weights(dir, &files) {
        let folder = dir.file_name().and_then(|n| n.to_str())
            .ok_or_else(|| Error::InvalidRequest(format!("{} has no usable folder name", dir.display())))?;
        let format = files.iter().find_map(|f| ModelFormat::of(f)).expect("a model folder has recognised weights");
        let index = st.candidates.len();
        st.candidates.push(ImportCandidate {
            rel: rel.to_string(), folder: folder.to_string(), id: String::new(), format,
            family: String::new(), files: Vec::new(), file_count: 0, bytes: 0, warnings: Vec::new(),
            not_listed_shard_parts: None,
        });
        Some(index)
    } else {
        parent
    };
    if let Some(index) = owner {
        // This model's files, and only this model's: a child folder that holds weights owns the files below it
        // (issue #71), so they are not claimed here as well. Plain support folders below stay with this model.
        let candidate = &mut st.candidates[index];
        let base = root.join(&candidate.rel);
        let adapters = if candidate.rel == rel && candidate.format == ModelFormat::Gguf {
            gguf_adapters_beside_model(dir, &files)
        } else {
            BTreeSet::new()
        };
        for f in &files {
            if adapters.contains(&f.as_str()) {
                continue;
            }
            let path = dir.join(f);
            let relative = path.strip_prefix(&base).expect("a model owns files below its folder");
            candidate.files.push(rel_to_string(relative));
            candidate.bytes += fs::metadata(&path).at(&path)?.len();
        }
    }
    let before_children = st.candidates.len();
    for child in dirs {
        let child_dir = dir.join(&child);
        let child_rel = join_rel(rel, &child);
        // Whether the child folder starts the next model is decided in its own walk; what must stop here is this
        // model's claim on its subtree. A weights-holding child replaces the owner there, so the ancestor never
        // claims the descendant model's files as well (issue #71); a plain folder passes the claim on, so one
        // model's support files stay with it.
        let child_files = list_dir_names(&child_dir)?;
        let child_owner = if holds_weights(&child_dir, &child_files) { None } else { owner };
        walk_models(root, &child_dir, &child_rel, depth + 1, child_owner, st)?;
    }
    // Only unowned GGUF projectors directly above model subtrees qualify.
    // Never claim adjacent documents, links or a standalone companion folder.
    if st.include_projectors && owner.is_none() && st.candidates.len() > before_children {
        let candidate_files: Vec<String> = files
            .into_iter()
            .filter(|file| {
                let path = dir.join(file);
                file.to_ascii_lowercase().ends_with(".gguf")
                    && crate::gguf_peek::file_role(&path) == plinth_core::native::PackRole::Vision
                    && !crate::gguf_peek::is_adapter(&path)
            })
            .collect();
        if !candidate_files.is_empty() {
            let folder = dir.file_name().and_then(|n| n.to_str()).unwrap_or("shared");
            let mut assets = Vec::new();
            let mut bytes = 0;
            let mut failure = None;
            for file in &candidate_files {
                let path = dir.join(file);
                match fs::metadata(&path) {
                    Ok(meta) => {
                        bytes += meta.len();
                        assets.push(file.clone());
                    }
                    Err(e) => {
                        failure.get_or_insert_with(|| format!("cannot inspect {}: {e}", path.display()));
                    }
                }
            }
            if let Some(reason) = failure {
                st.unavailable_projectors.push(UnavailableProjector {
                    rel: rel.to_string(),
                    folder: folder.to_string(),
                    files: candidate_files,
                    reason,
                });
            } else {
                st.projectors.push(ImportCandidate {
                    rel: rel.to_string(), folder: folder.to_string(), id: String::new(),
                    format: ModelFormat::Gguf, family: String::new(),
                    file_count: assets.len(), files: assets, bytes, warnings: Vec::new(),
                    not_listed_shard_parts: None,
                });
            }
        }
    }
    Ok(())
}

/// The file names directly in `dir`, without following symlinks (the look-ahead [`walk_models`] needs).
fn list_dir_names(dir: &Path) -> Result<Vec<String>> {
    let mut files = Vec::new();
    for e in fs::read_dir(dir).at(dir)? {
        let e = e.at(dir)?;
        if e.file_type().at(e.path())?.is_file() {
            files.push(e.file_name().to_string_lossy().into_owned());
        }
    }
    files.sort();
    Ok(files)
}

fn join_rel(base: &str, name: &str) -> String {
    if base.is_empty() {
        name.to_string()
    } else {
        format!("{base}/{name}")
    }
}

/// Give every candidate its manifest id: `local/<folder name>`, and where two folders share a name, the parent
/// folder's name in front (`local/one-Model`, `local/two-Model`) so the two stay apart. A name that is still taken
/// gets `-2`, `-3`.
fn assign_ids(candidates: &mut [ImportCandidate]) {
    use std::collections::HashMap;
    candidates.sort_by(|a, b| a.rel.cmp(&b.rel));
    let mut shared: HashMap<String, usize> = HashMap::new();
    for c in candidates.iter() {
        *shared.entry(c.folder.to_lowercase()).or_insert(0) += 1;
    }
    let mut taken: HashMap<String, ()> = HashMap::new();
    // The names that are unique first, so a shared name can never take one of them away.
    for c in candidates.iter_mut().filter(|c| shared[&c.folder.to_lowercase()] == 1) {
        let base = format!("local/{}", c.folder);
        taken.insert(base.to_lowercase(), ());
        c.id = base;
    }
    for c in candidates.iter_mut().filter(|c| shared[&c.folder.to_lowercase()] > 1) {
        let parent = c.rel.rsplit_once('/').map(|(p, _)| p.rsplit('/').next().unwrap_or(p)).unwrap_or("").to_string();
        let base = if parent.is_empty() { c.folder.clone() } else { format!("{parent}-{}", c.folder) };
        let mut id = format!("local/{base}");
        let mut n = 1usize;
        while taken.contains_key(&id.to_lowercase()) {
            n += 1;
            id = format!("local/{base}-{n}");
        }
        taken.insert(id.to_lowercase(), ());
        c.id = id;
    }
}

/// Every regular file below `dir`, relative to `base`, forward slashes. Symlinks and `.git`/`.cache` are skipped, and
/// the walk gives up (with a clear error) once more than [`SCAN_MAX_FILES`] files have been counted.
pub(crate) fn collect_files_capped(base: &Path, dir: &Path, out: &mut Vec<String>, seen: &mut usize, max_files: usize) -> Result<()> {
    for entry in fs::read_dir(dir).at(dir)? {
        let entry = entry.at(dir)?;
        let ft = entry.file_type().at(entry.path())?;
        let name = entry.file_name();
        if ft.is_dir() {
            if name.to_string_lossy().starts_with('.') {
                continue;
            }
            collect_files_capped(base, &entry.path(), out, seen, max_files)?;
        } else if ft.is_file() {
            let p = entry.path();
            let rel = p.strip_prefix(base).expect("entry is below base");
            out.push(rel_to_string(rel));
            *seen += 1;
            if *seen > max_files {
                return Err(too_big(base, max_files));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::pack_companions;

    fn write(p: &Path, bytes: &[u8]) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, bytes).unwrap();
    }

    /// A small valid GGUF v3 header: enough metadata and tensor names for the import peek (no tensor data).
    fn gguf_fixture(
        arch: &str, kind: Option<&str>, block_count: Option<u32>, nextn: Option<u32>,
        split: Option<(u32, u32)>, tensors: &[&str],
    ) -> Vec<u8> {
        fn string(out: &mut Vec<u8>, v: &str) {
            out.extend((v.len() as u64).to_le_bytes());
            out.extend(v.as_bytes());
        }
        let mut kvs: Vec<(String, u32, Vec<u8>)> = Vec::new();
        let push_string = |key: String, value: &str, kvs: &mut Vec<(String, u32, Vec<u8>)>| {
            let mut v = Vec::new();
            string(&mut v, value);
            kvs.push((key, 8, v));
        };
        let push_u32 = |key: String, value: u32, kvs: &mut Vec<(String, u32, Vec<u8>)>| {
            kvs.push((key, 4, value.to_le_bytes().to_vec()));
        };
        if let Some(kind) = kind { push_string("general.type".into(), kind, &mut kvs); }
        push_string("general.architecture".into(), arch, &mut kvs);
        if let Some(blocks) = block_count { push_u32(format!("{arch}.block_count"), blocks, &mut kvs); }
        if let Some(layers) = nextn { push_u32(format!("{arch}.nextn_predict_layers"), layers, &mut kvs); }
        if let Some((no, count)) = split {
            push_u32("split.no".into(), no, &mut kvs);
            push_u32("split.count".into(), count, &mut kvs);
        }
        let mut out = b"GGUF".to_vec();
        out.extend(3u32.to_le_bytes());
        out.extend((tensors.len() as u64).to_le_bytes());
        out.extend((kvs.len() as u64).to_le_bytes());
        for (key, t, value) in &kvs {
            string(&mut out, key);
            out.extend(t.to_le_bytes());
            out.extend(value);
        }
        for (i, name) in tensors.iter().enumerate() {
            string(&mut out, name);
            out.extend(1u32.to_le_bytes());
            out.extend(4u64.to_le_bytes());
            out.extend(0u32.to_le_bytes());
            out.extend((i as u64 * 16).to_le_bytes());
        }
        out
    }

    /// The reported Windows whole-folder layout: the full Q8_0 model's name contains `MTP` as a word, and
    /// `mmproj-BF16.gguf` sits beside it. The model header has a full qwen35 trunk plus one next-token layer;
    /// it must be a model, not a `strata_sidecar_only` folder, and the projector stays attached.
    #[test]
    fn reported_mtp_named_full_model_with_projector_imports() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("Qwen3.8-27B-Repro");
        let model = "Qwen3.8-27B-TBrill-TurboFCFusion-735-882-Here-Uncen-NEO-CODER-MAX-MTP-Q8_0.gguf";
        write(
            &src.join(model),
            &gguf_fixture(
                "qwen35", Some("model"), Some(65), Some(1), None,
                &["token_embd.weight", "output.weight", "blk.0.attn_q.weight", "blk.64.nextn.eh_proj.weight", "blk.64.nextn.enorm.weight", "blk.64.attn_q.weight"],
            ),
        );
        write(&src.join("mmproj-BF16.gguf"), &gguf_fixture("clip", Some("mmproj"), None, None, None, &["mm.0.weight", "v.blk.0.attn_qkv.weight"]));
        let scan = scan_import(&src).unwrap();
        assert_eq!(ids(&scan), ["local/Qwen3.8-27B-Repro"], "{scan:?}");
        let c = &scan.candidates[0];
        assert_eq!(c.format, ModelFormat::Gguf);
        assert_eq!(c.files, [model, "mmproj-BF16.gguf"]);
        assert_eq!(c.file_count, 2);
        assert_eq!(c.bytes, fs::metadata(src.join(model)).unwrap().len() + fs::metadata(src.join("mmproj-BF16.gguf")).unwrap().len());
        assert_eq!(pack_companions(&src), ["mmproj-BF16.gguf"], "the full model is not a companion");
        let before = [fs::read(src.join(model)).unwrap(), fs::read(src.join("mmproj-BF16.gguf")).unwrap()];
        // Direct whole-folder import and selective import both keep the model and its projector.
        let direct = Library::open(d.path().join("lib-direct")).unwrap();
        let report = direct.import_folder(&src, &crate::progress::NullSink).unwrap();
        assert_eq!(report.manifest_id, "local/Qwen3.8-27B-Repro");
        assert!(report.model_dir.join(model).is_file());
        assert!(report.model_dir.join("mmproj-BF16.gguf").is_file());
        let selected = Library::open(d.path().join("lib-selected")).unwrap();
        let reports = selected.import_selected(&src, &scan.ids(), &crate::progress::NullSink).unwrap();
        assert_eq!(reports.len(), 1);
        assert!(reports[0].model_dir.join(model).is_file());
        assert!(reports[0].model_dir.join("mmproj-BF16.gguf").is_file());
        assert_eq!(fs::read(src.join(model)).unwrap(), before[0]);
        assert_eq!(fs::read(src.join("mmproj-BF16.gguf")).unwrap(), before[1]);
        // The same full model header without `general.type` is still a model, not the sidecar-only case.
        let plain = d.path().join("Qwen3.8-27B-NoType");
        write(&plain.join(model), &gguf_fixture("qwen35", None, Some(65), Some(1), None, &["blk.0.attn_q.weight", "blk.64.nextn.eh_proj.weight"]));
        write(&plain.join("mmproj-BF16.gguf"), &gguf_fixture("clip", Some("mmproj"), None, None, None, &["mm.0.weight"]));
        let plain_scan = scan_import(&plain).unwrap();
        assert_eq!(ids(&plain_scan), ["local/Qwen3.8-27B-NoType"], "{plain_scan:?}");
        assert_eq!(plain_scan.candidates[0].files, [model, "mmproj-BF16.gguf"]);
    }

    /// A complete MTP-named model beside its projector and a sibling GGUF LoRA adapter: the model and projector
    /// import as one model, the header-identified adapter is left out of the import, and the source LoRA stays
    /// untouched. Regression for the #340/#335 integration (`gguf_adapters_beside_model` must use the path-aware
    /// weight check, not the name-only one that treats the MTP-named model as a draft companion).
    #[test]
    fn full_mtp_model_with_mmproj_imports_beside_lora_adapter() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("Qwen3.8-27B-WithLoRA");
        let model = "Qwen3.8-27B-TBrill-TurboFCFusion-735-882-Here-Uncen-NEO-CODER-MAX-MTP-Q8_0.gguf";
        let projector = "mmproj-BF16.gguf";
        let adapter_name = "A-Repair.gguf";
        write(
            &src.join(model),
            &gguf_fixture(
                "qwen35", Some("model"), Some(65), Some(1), None,
                &["token_embd.weight", "output.weight", "blk.0.attn_q.weight", "blk.64.nextn.eh_proj.weight"],
            ),
        );
        write(&src.join(projector), &gguf_fixture("clip", Some("mmproj"), None, None, None, &["mm.0.weight", "v.blk.0.attn_qkv.weight"]));
        let adapter = gguf(&[("general.architecture", "qwen3"), ("general.type", "adapter")]);
        write(&src.join(adapter_name), &adapter);
        let lib = Library::open(d.path().join("library")).unwrap();
        let scan = lib.import_scan(&src).unwrap();
        assert_eq!(ids(&scan), ["local/Qwen3.8-27B-WithLoRA"], "{scan:?}");
        let selected = lib.import_selected(&src, &scan.ids(), &crate::progress::NullSink).unwrap();
        assert_eq!(selected.len(), 1);
        assert_eq!(scan.candidates[0].files, [model, projector]);
        assert!(selected[0].model_dir.join(model).is_file());
        assert!(selected[0].model_dir.join(projector).is_file());
        assert!(!selected[0].model_dir.join(adapter_name).exists());
        assert_eq!(fs::read(src.join(adapter_name)).unwrap(), adapter);
        let direct = Library::open(d.path().join("direct-library")).unwrap();
        let report = direct.import_folder(&src, &crate::progress::NullSink).unwrap();
        assert!(report.model_dir.join(model).is_file());
        assert!(report.model_dir.join(projector).is_file());
        assert!(!report.model_dir.join(adapter_name).exists());
        assert_eq!(fs::read(src.join(adapter_name)).unwrap(), adapter);
    }

    /// Issue #163/#170 protection: a pure MTP draft (only `mtp.*` tensors, only next-token layers, or an
    /// assistant architecture whose next-token layers are all its blocks) stays a companion, alone with a projector it
    /// still names no model.
    #[test]
    fn pure_mtp_drafts_stay_companions_and_a_companion_only_folder_still_has_no_model() {
        let d = tempfile::tempdir().unwrap();
        let mtp_only = gguf_fixture(
            "qwen4exp-mtp", None, Some(1), None, None,
            &["mtp.fc_embedding.weight", "mtp.layers.0.self_attn.q_proj.weight", "mtp.layers.0.self_attn.k_proj.weight"],
        );
        let nextn_only = gguf_fixture(
            "qwen35", None, Some(1), Some(1), None,
            &["token_embd.weight", "blk.0.nextn.eh_proj.weight", "blk.0.nextn.enorm.weight"],
        );
        let assistant = gguf_fixture(
            "gemma4-assistant", Some("model"), Some(2), Some(2), None,
            &["token_embd.weight", "output_norm.weight", "nextn.pre_projection.weight", "blk.0.attn_norm.weight", "blk.1.ffn_up.weight"],
        );
        let src = d.path().join("OnlyDrafts");
        write(&src.join("Qwen3.8-27B-MTP-Q8_0.gguf"), &mtp_only);
        write(&src.join("draft-nextn-Q8_0.gguf"), &nextn_only);
        write(&src.join("assistant-mtp-draft-Q8_0.gguf"), &assistant);
        write(&src.join("mmproj-BF16.gguf"), &gguf_fixture("clip", Some("mmproj"), None, None, None, &["mm.0.weight"]));
        assert!(scan_import(&src).unwrap().candidates.is_empty(), "no draft is a model of its own");
        for name in ["Qwen3.8-27B-MTP-Q8_0.gguf", "draft-nextn-Q8_0.gguf", "assistant-mtp-draft-Q8_0.gguf", "mmproj-BF16.gguf"] {
            assert!(!is_weight_file_at(&src.join(name)), "{name} is a companion");
        }
        assert_eq!(
            pack_companions(&src),
            ["Qwen3.8-27B-MTP-Q8_0.gguf", "assistant-mtp-draft-Q8_0.gguf", "draft-nextn-Q8_0.gguf", "mmproj-BF16.gguf"]
        );
        // The direct one-folder call refuses a companion-only folder too (no model directory is made).
        let lib = Library::open(d.path().join("lib-pure")).unwrap();
        let err = lib.import_folder(&src, &crate::progress::NullSink).unwrap_err();
        assert!(err.to_string().contains("companion files") && err.to_string().contains("Qwen3.8-27B-MTP-Q8_0.gguf"), "{err}");
        assert!(!d.path().join("lib-pure/models/local").exists());
        // Native packs keep their name rule untouched.
        let native = d.path().join("Native");
        write(&native.join("Qwen4-35B-A3B-Compact-abliterated.strata"), &[1u8; 32]);
        write(&native.join("MTP/Qwen4-35B-A3B-MTP-ptq-Q4_K_M.strata"), &[2u8; 32]);
        assert_eq!(ids(&scan_import(&native).unwrap()), ["local/Native"]);
        assert_eq!(pack_companions(&native), ["MTP/Qwen4-35B-A3B-MTP-ptq-Q4_K_M.strata"]);
    }

    /// A NInfer n-gram table override belongs to its base `.ninfer` pack and is never a standalone model.
    #[test]
    fn ninfer_ngram_table_stays_a_companion_of_its_pack() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("NinferPack");
        write(&src.join("demo.ninfer"), b"NINFER\0\0");
        write(&src.join("demo.ngram-q8.ninfer"), b"NINFER\0\0");
        assert!(is_weight_file_at(&src.join("demo.ninfer")));
        assert!(!is_weight_file_at(&src.join("demo.ngram-q8.ninfer")));
        assert_eq!(pack_companions(&src), ["demo.ngram-q8.ninfer"]);
        let scan = scan_import(&src).unwrap();
        assert_eq!(ids(&scan), ["local/NinferPack"]);
        assert_eq!(scan.candidates[0].files, ["demo.ngram-q8.ninfer", "demo.ninfer"], "the companion still imports with its pack");
        assert_eq!(scan.candidates[0].format, ModelFormat::Ninfer, "the pack, not its companion, names the format");
        assert_eq!(ModelFormat::of("demo.ngram-q8.ninfer"), None);

        let only = d.path().join("OnlyTable");
        write(&only.join("demo.ngram-q8.ninfer"), b"NINFER\0\0");
        assert!(scan_import(&only).unwrap().candidates.is_empty(), "a table alone is not a model");
        assert_eq!(pack_companions(&only), ["demo.ngram-q8.ninfer"], "and the preview can name the companion");
    }

    /// A true draft layer beside a base model stays in the same family: the base is the model, the draft is its
    /// companion, and both import together (issue #163).
    #[test]
    fn a_base_model_with_a_true_draft_stays_one_family() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("Family");
        let base = "Qwen3.8-27B-Q4_K_M.gguf";
        let draft = "Qwen3.8-27B-MTP-Q8_0.gguf";
        write(&src.join(base), &gguf_fixture("qwen35", Some("model"), Some(32), Some(1), None, &["blk.0.attn_q.weight", "blk.31.ffn_up.weight", "blk.31.nextn.eh_proj.weight"]));
        write(&src.join(draft), &gguf_fixture("qwen35", None, Some(1), Some(1), None, &["blk.0.nextn.eh_proj.weight", "blk.0.nextn.enorm.weight"]));
        assert!(is_weight_file_at(&src.join(base)));
        assert!(!is_weight_file_at(&src.join(draft)));
        let scan = scan_import(&src).unwrap();
        assert_eq!(ids(&scan), ["local/Family"]);
        assert_eq!(scan.candidates[0].files, [draft, base]);
        assert_eq!(pack_companions(&src), [draft]);
        let lib = Library::open(d.path().join("lib")).unwrap();
        let report = lib.import_selected(&src, &scan.ids(), &crate::progress::NullSink).unwrap();
        assert_eq!(report[0].files.len(), 2, "the true draft stays attached to its model");
        assert!(report[0].model_dir.join(base).is_file() && report[0].model_dir.join(draft).is_file());
    }

    /// Split shards of an MTP-named full model are one model; a metadata-only first shard and a missing later
    /// shard are still recognised as the model (the import does not claim all shards are present).
    #[test]
    fn split_mtp_named_full_model_and_missing_shard_keep_their_role() {
        let d = tempfile::tempdir().unwrap();
        let complete = d.path().join("SplitMTP");
        let first = "Qwen3.8-27B-MTP-Q8_0-00001-of-00002.gguf";
        let second = "Qwen3.8-27B-MTP-Q8_0-00002-of-00002.gguf";
        write(&complete.join(first), &gguf_fixture("qwen35", Some("model"), Some(2), Some(1), Some((0, 2)), &["blk.0.attn_q.weight", "blk.1.nextn.eh_proj.weight"]));
        write(&complete.join(second), &gguf_fixture("qwen35", Some("model"), Some(2), Some(1), Some((1, 2)), &["blk.1.attn_q.weight"]));
        let scan = scan_import(&complete).unwrap();
        assert_eq!(ids(&scan), ["local/SplitMTP"]);
        assert_eq!(scan.candidates[0].files, [first, second]);
        assert!(is_weight_file_at(&complete.join(first)) && is_weight_file_at(&complete.join(second)));

        // Metadata-only first shard of a 2-part split, the second part is absent: still the model, never a draft.
        let missing = d.path().join("MissingShard");
        write(&missing.join(first), &gguf_fixture("qwen35", Some("model"), Some(64), Some(1), Some((0, 2)), &[]));
        assert!(is_weight_file_at(&missing.join(first)), "metadata says this is the trunk of a 64-block model");
        let scan = scan_import(&missing).unwrap();
        assert_eq!(ids(&scan), ["local/MissingShard"]);
        assert_eq!(scan.candidates[0].files, [first]);
        let lib = Library::open(d.path().join("lib")).unwrap();
        assert!(lib.import_folder(&missing, &crate::progress::NullSink).is_ok(), "importing a kept shard is allowed; the engine reports the missing part");
    }

    /// Actual runtime scan with a Unix sibling symlink beside a real second-shard file. The
    /// regular file remains the one real candidate, the skipped link makes the direct listing
    /// incomplete (suppressing the hint the link-free fixture reports), and neither a symlinked
    /// directory nor a symlinked file is followed, counted or opened. Link and targets are all
    /// inside this synthetic temp root.
    #[cfg(unix)]
    #[test]
    fn unix_sibling_symlink_keeps_real_candidate_suppresses_not_listed_and_is_not_followed() {
        use std::os::unix::fs::symlink;
        let d = tempfile::tempdir().unwrap();
        let root = d.path();

        // Control: the same real only-second-shard fixture without a link reports part 1.
        let clean = root.join("Clean");
        write(&clean.join("Model-00002-of-00002.gguf"), b"clean second shard bytes");
        let clean_scan = scan_import(&clean).unwrap();
        assert_eq!(clean_scan.candidates.len(), 1, "one real clean candidate: {clean_scan:?}");
        assert_eq!(clean_scan.candidates[0].id, "local/Clean");
        assert_eq!(
            clean_scan.candidates[0].not_listed_shard_parts,
            Some(StandardSplitNotListed { total: 2, not_listed_parts: vec![1] }),
            "without a link the only-second-shard scan reports the not-listed part"
        );

        let target = root.join("link-target");
        let target_dir_file = target.join("Linked-00001-of-00002.gguf");
        let target_file = target.join("Linked-00002-of-00002.gguf");
        write(&target_dir_file, b"linked directory target first");
        write(&target_file, b"linked file target second");
        let src = root.join("WithLink");
        let regular = src.join("Model-00002-of-00002.gguf");
        write(&regular, b"regular second shard bytes");
        let dir_link = src.join("linked-target");
        let file_link = src.join("linked-file.gguf");
        assert!(target.starts_with(root) && target_file.starts_with(root), "targets stay in the synthetic temp root");
        symlink(&target, &dir_link).unwrap();
        symlink(&target_file, &file_link).unwrap();
        assert!(dir_link.starts_with(root) && file_link.starts_with(root), "links stay in the synthetic temp root");
        assert!(std::fs::symlink_metadata(&dir_link).unwrap().file_type().is_symlink());
        assert!(std::fs::symlink_metadata(&file_link).unwrap().file_type().is_symlink());

        let scan = scan_import(&src).unwrap();
        assert_eq!(scan.candidates.len(), 1, "the real second-shard file is one existing candidate; the linked target is not: {scan:?}");
        let candidate = &scan.candidates[0];
        assert_eq!(candidate.id, "local/WithLink");
        assert_eq!(candidate.rel, "");
        assert_eq!(candidate.format, ModelFormat::Gguf);
        assert_eq!(candidate.files, ["Model-00002-of-00002.gguf"]);
        assert_eq!(candidate.file_count, 1);
        assert_eq!(candidate.bytes, b"regular second shard bytes".len() as u64, "only the regular file's bytes are counted");
        assert_eq!(scan.files_scanned, 1, "the linked directory/file are not walked or counted");
        assert_eq!(
            candidate.not_listed_shard_parts,
            None,
            "the skipped symlink makes the direct listing incomplete, suppressing the not-listed hint"
        );
        assert!(
            !candidate.files.iter().any(|f| f.contains("linked") || f.contains("Linked")),
            "no linked name enters the candidate files: {scan:?}"
        );
        assert_eq!(std::fs::read(&regular).unwrap(), b"regular second shard bytes");
        assert_eq!(std::fs::read(&target_dir_file).unwrap(), b"linked directory target first");
        assert_eq!(std::fs::read(&target_file).unwrap(), b"linked file target second");
        assert!(std::fs::symlink_metadata(&dir_link).unwrap().file_type().is_symlink());
        assert!(std::fs::symlink_metadata(&file_link).unwrap().file_type().is_symlink());
    }

    #[test]
    fn the_library_and_its_children_get_an_actionable_import_error() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("library");
        let lib = Library::open(&root).unwrap();
        let child = root.join("manual-model");
        let outside = d.path().join("library-source");
        write(&child.join("model.gguf"), b"keep this file");
        write(&outside.join("model.gguf"), b"outside");
        let sink = crate::progress::NullSink;
        for folder in [&root, &child] {
            assert!(matches!(lib.import_folder(folder, &sink), Err(Error::ImportInsideLibrary)));
        }
        assert_eq!(fs::read(child.join("model.gguf")).unwrap(), b"keep this file");
        assert!(lib.import_source(&outside).is_ok());
    }

    fn ids(scan: &ImportScan) -> Vec<&str> {
        scan.candidates.iter().map(|c| c.id.as_str()).collect()
    }

    fn named<'a>(scan: &'a ImportScan, id: &str) -> &'a ImportCandidate {
        scan.candidates.iter().find(|c| c.id == id).unwrap_or_else(|| panic!("no {id} in {scan:?}"))
    }

    /// A folder that holds weights directly is one model, exactly as before: its id does not change, and the files
    /// below it (a subfolder included) stay with it.
    #[test]
    fn a_folder_that_holds_weights_is_one_candidate_and_keeps_its_name() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("Qwen3-8B-Q4_K_M");
        write(&src.join("Qwen3-8B-Q4_K_M.gguf"), &[1u8; 1000]);
        write(&src.join("tokenizer.json"), b"{}");
        write(&src.join("sub/extra.txt"), b"x");
        let scan = scan_import(&src).unwrap();
        assert_eq!(ids(&scan), ["local/Qwen3-8B-Q4_K_M"]);
        let c = &scan.candidates[0];
        assert_eq!(c.rel, "");
        assert_eq!(c.file_count, 3);
        assert_eq!(c.bytes, 1003);
        assert_eq!(c.format, ModelFormat::Gguf);
        assert_eq!(c.family, "Q4_K_M");
        assert_eq!(c.files, ["Qwen3-8B-Q4_K_M.gguf", "sub/extra.txt", "tokenizer.json"]);
        // the whole-folder import is that one candidate, so the manifest id is the one it always had
        let t = whole_folder_target(&src).unwrap();
        assert_eq!(t.id, "local/Qwen3-8B-Q4_K_M");
        assert_eq!(t.files.len(), 3);
    }

    /// A parent folder splits into one candidate per nearest folder that holds weights, at any depth.
    #[test]
    fn nested_folders_become_one_candidate_each() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("models");
        write(&src.join("A/model.gguf"), &[0u8; 10]);
        write(&src.join("A/tokenizer.json"), b"{}");
        write(&src.join("B/deep/model.gguf"), &[0u8; 20]);
        write(&src.join("readme.md"), b"hi");
        let scan = scan_import(&src).unwrap();
        assert_eq!(ids(&scan), ["local/A", "local/deep"]);
        assert_eq!(named(&scan, "local/A").rel, "A");
        let deep = named(&scan, "local/deep");
        assert_eq!(deep.rel, "B/deep");
        assert_eq!(deep.folder, "deep");
        assert_eq!(deep.files, ["model.gguf"]);
        assert_eq!(deep.bytes, 20);
    }

    #[test]
    fn nested_weights_belong_to_their_own_model_even_when_the_parent_has_weights() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("Parent");
        write(&src.join("parent.gguf"), b"parent");
        write(&src.join("support/extra.txt"), b"support");
        write(&src.join("Child/child.gguf"), b"child");
        let scan = scan_import(&src).unwrap();
        assert_eq!(ids(&scan), ["local/Parent", "local/Child"]);
        assert_eq!(named(&scan, "local/Parent").files, ["parent.gguf", "support/extra.txt"]);
        assert_eq!(named(&scan, "local/Child").files, ["child.gguf"]);
        let deep = (0..=SCAN_MAX_DEPTH).fold(src, |p, _| p.join("more"));
        fs::create_dir_all(&deep).unwrap();
        assert!(scan_import(&d.path().join("Parent")).unwrap_err().to_string().contains("scan depth"));
    }

    #[test]
    fn an_import_cannot_replace_another_source_or_overwrite_its_own_reserved_file() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::open(d.path().join("library")).unwrap();
        let a = d.path().join("A/Model");
        let b = d.path().join("B/Model");
        write(&a.join("a.gguf"), b"a");
        write(&b.join("b.gguf"), b"b");
        let sink = crate::progress::NullSink;
        let first = lib.import_folder(&a, &sink).unwrap();
        assert!(lib.import_folder(&b, &sink).is_err());
        assert!(!first.model_dir.join("b.gguf").exists());
        write(&a.join(MANIFEST_FILE), b"user's existing file");
        assert!(lib.import_folder(&a, &sink).is_err());
        assert_eq!(fs::read(a.join(MANIFEST_FILE)).unwrap(), b"user's existing file");
    }

    /// The reported layout of issue #71: a `models` collection whose children are model folders, one holding a
    /// native `.basalt` pack one level down under a folder that also holds its GGUF and tokenizer. Each model is
    /// its own candidate, and no candidate claims another model's files: the ancestor's file list stops at the
    /// pack folder, whose plain neighbour files are its wrapper's, not the pack's.
    #[test]
    fn a_models_collection_with_a_pack_one_level_down_splits_into_its_models() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("models");
        write(&src.join("Qwen4-35B-A3B-abliterated-Basalt/Qwen4-35B-A3B-Q4_K_M.gguf"), &[0u8; 100]);
        write(&src.join("Qwen4-35B-A3B-abliterated-Basalt/tokenizer.json"), b"{}");
        write(&src.join("Qwen4-35B-A3B-abliterated-Basalt/NVFP4/Qwen4-35B-A3B-abliterated-NVFP4.basalt"), &[0u8; 500]);
        write(&src.join("Qwen4-35B-A3B-abliterated-Basalt/NVFP4/notes.txt"), b"pack notes");
        write(&src.join("Llama-3.2-3B-Q8_0/llama-3.2-3b-q8_0.gguf"), &[0u8; 200]);
        let scan = scan_import(&src).unwrap();
        assert_eq!(ids(&scan), ["local/Llama-3.2-3B-Q8_0", "local/Qwen4-35B-A3B-abliterated-Basalt", "local/NVFP4"], "{scan:?}");
        let gguf = named(&scan, "local/Qwen4-35B-A3B-abliterated-Basalt");
        assert_eq!(gguf.format, ModelFormat::Gguf);
        assert_eq!(gguf.files, ["Qwen4-35B-A3B-Q4_K_M.gguf", "tokenizer.json"], "the GGUF model does not claim the pack below it");
        assert_eq!(gguf.bytes, 102);
        let pack = named(&scan, "local/NVFP4");
        assert_eq!(pack.format, ModelFormat::Basalt);
        assert_eq!(pack.rel, "Qwen4-35B-A3B-abliterated-Basalt/NVFP4");
        assert_eq!(pack.files, ["Qwen4-35B-A3B-abliterated-NVFP4.basalt", "notes.txt"]);
        assert_eq!(pack.bytes, 510);
        assert_eq!(named(&scan, "local/Llama-3.2-3B-Q8_0").files, ["llama-3.2-3b-q8_0.gguf"]);
        // no file is claimed twice: every byte of the collection is counted once across the candidates
        let total: u64 = scan.candidates.iter().map(|c| c.bytes).sum();
        assert_eq!(total, 812, "{scan:?}");
        // the one-model call refuses the collection instead of collapsing it into one entry (issue #71)
        let lib = Library::open(d.path().join("library")).unwrap();
        let err = lib.import_folder(&src, &crate::progress::NullSink).unwrap_err();
        assert!(err.to_string().contains("one by one"), "{err}");
        assert!(err.to_string().contains("local/NVFP4"), "{err}");
    }

    /// A collection root that happens to hold a stray weight file is a candidate of its own beside the models it
    /// holds (issue #71): the stray does not swallow the children, and the children are not claimed by the root.
    #[test]
    fn a_collection_root_with_a_stray_weight_does_not_swallow_its_models() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("models");
        write(&src.join("stray.gguf"), &[0u8; 10]);
        write(&src.join("ModelA/a-Q4_K_M.gguf"), &[0u8; 20]);
        write(&src.join("ModelB/packed/b.basalt"), &[0u8; 30]);
        let scan = scan_import(&src).unwrap();
        assert_eq!(ids(&scan), ["local/models", "local/ModelA", "local/packed"], "{scan:?}");
        assert_eq!(named(&scan, "local/models").files, ["stray.gguf"], "the root model is only the stray file");
        assert_eq!(named(&scan, "local/ModelA").files, ["a-Q4_K_M.gguf"]);
        assert_eq!(named(&scan, "local/packed").files, ["b.basalt"]);
        // importing the root folder whole imports only the root's own model, never the children inside it
        let t = whole_folder_target(&src).unwrap();
        assert_eq!(t.id, "local/models");
        assert_eq!(t.files, ["stray.gguf"]);
    }

    /// The split shards and the projector of one model stay with it, and a projector is never a model of its own.
    #[test]
    fn split_shards_and_projectors_stay_with_their_model() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("models");
        write(&src.join("Big/big-00001-of-00002.gguf"), &[0u8; 100]);
        write(&src.join("Big/big-00002-of-00002.gguf"), &[0u8; 50]);
        write(&src.join("Big/mmproj-big-F16.gguf"), &[0u8; 5]);
        write(&src.join("OnlyProjector/mmproj-x.gguf"), &[0u8; 3]);
        let scan = scan_import(&src).unwrap();
        assert_eq!(ids(&scan), ["local/Big"], "one shard set is one candidate, and a projector alone is none");
        let c = named(&scan, "local/Big");
        assert_eq!(c.file_count, 3);
        assert_eq!(c.bytes, 155);
        assert_eq!(c.files, ["big-00001-of-00002.gguf", "big-00002-of-00002.gguf", "mmproj-big-F16.gguf"]);
        assert_eq!(shard_of("big-00001-of-00002.gguf"), Some((1, 2, "big")));
        // a downloader-renamed copy is still that part (issue #81)
        assert_eq!(shard_of("big-00002-of-00002-2.gguf"), Some((2, 2, "big")));
        assert_eq!(shard_of("big-00002-of-00002 (1).gguf"), Some((2, 2, "big")));
        assert_eq!(shard_of("big-00002-of-00002 copy.gguf"), Some((2, 2, "big")));
    }

    #[test]
    fn named_other_strata_pack_is_not_told_to_add_qwen4_companions() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("Inkling");
        write(&src.join("Inkling-2-Mini-SQ-10-abliterated.strata"), &[0u8; 4000]);
        let scan = scan_import(&src).unwrap();
        let c = &scan.candidates[0];
        assert_eq!(c.warnings.len(), 1, "{:?}", c.warnings);
        let w = &c.warnings[0];
        assert_eq!(w.code, Code::StrataShapeUnsupported, "{w:?}");
        assert_eq!(w.params["shape"], serde_json::json!("Inkling 2"));
        assert_eq!(w.params["file"], serde_json::json!("Inkling-2-Mini-SQ-10-abliterated.strata"));
        assert!(w.params["missing"].as_str().is_some_and(|m| m.contains(plinth_core::native::PLE_FILES[0])), "{w:?}");
    }

    #[test]
    fn complete_qwen4_in_a_misleading_import_directory_has_no_warning() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("Inkling");
        write(&src.join("model.strata"), &[0u8; 4000]);
        write(&src.join(plinth_core::native::PLE_FILES[0]), &[0u8; 300]);
        for name in plinth_core::native::TOKENIZER_FILES {
            write(&src.join("tokenizer").join(name), b"{}");
        }
        let scan = scan_import(&src).unwrap();
        assert_eq!(scan.candidates.len(), 1);
        assert!(scan.candidates[0].warnings.is_empty(), "{:?}", scan.candidates[0].warnings);
    }

    #[test]
    fn ambiguous_strata_name_keeps_the_existing_companion_warning() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("Inkling");
        write(&src.join("Qwen4-Inkling.strata"), &[0u8; 4000]);
        let scan = scan_import(&src).unwrap();
        let w = &scan.candidates[0].warnings[0];
        assert_eq!(w.code, Code::ImportStrataCompanions, "{w:?}");
        assert!(w.params["files"].as_str().is_some_and(|f| f.contains(plinth_core::native::PLE_FILES[0])), "{w:?}");
    }

    /// Issues #75 and #94: a Strata package is one model. Its `MTP/` draft layer and its `Vision.strata` picture file
    /// are companions, never models of their own, and a package that misses its tokenizer folder still imports — with a
    /// coded warning that names the files and the folder they belong in.
    #[test]
    fn a_strata_package_is_one_model_and_its_missing_companions_are_a_warning_not_a_refusal() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("Qwen4-35B-A3B-abliterated-Strata");
        write(&src.join(plinth_core::native::PACK), &[0u8; 4000]);
        write(&src.join(plinth_core::native::PLE_FILES[0]), &[0u8; 300]);
        write(&src.join(plinth_core::native::VISION_PACK), &[0u8; 200]);
        write(&src.join("MTP/Qwen4-35B-A3B-MTP-ptq-Q4_K_M.strata"), &[0u8; 38]);
        let scan = scan_import(&src).unwrap();
        assert_eq!(ids(&scan), ["local/Qwen4-35B-A3B-abliterated-Strata"], "the MTP and Vision files are companions, not models");
        let c = &scan.candidates[0];
        assert_eq!(c.format, ModelFormat::Strata);
        assert_eq!(c.warnings.len(), 1, "{:?}", c.warnings);
        let w = &c.warnings[0];
        assert_eq!(w.code, Code::ImportStrataCompanions);
        assert_eq!(w.params["folder"], serde_json::json!(src.to_string_lossy()), "the warning names the folder to add them in");
        let files = w.params["files"].as_str().unwrap_or_default();
        for name in plinth_core::native::TOKENIZER_FILES {
            assert!(files.contains(name), "{files}");
        }
        // the import goes ahead as it is: the files may be added later
        let lib = Library::open(d.path().join("library")).unwrap();
        let report = lib.import_folder(&src, &crate::progress::NullSink).unwrap();
        assert!(report.model_dir.join(plinth_core::native::PACK).is_file());
        // once the four files are in the package's tokenizer folder, the preview has nothing to warn about
        for name in plinth_core::native::TOKENIZER_FILES {
            write(&src.join("tokenizer").join(name), b"{}");
        }
        assert!(scan_import(&src).unwrap().candidates[0].warnings.is_empty());
    }

    /// A folder that holds only the companions of a package holds no model (issue #75: the selection pointed at
    /// `MTP/Qwen4-...-MTP-ptq-*.strata`, 0.38 GB). The companions are listed by name, so the screen can say what they
    /// are instead of "no weights here".
    #[test]
    fn a_folder_of_companions_alone_lists_them_and_holds_no_model() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("package");
        write(&src.join("main.m.strata"), &[0u8; 10]);
        write(&src.join("MTP/draft.strata"), &[0u8; 20]);
        assert_eq!(pack_companions(&src), vec!["MTP/draft.strata".to_string()]);
        // the package itself is a model (its missing companions are the other warning), and the draft layer is not
        let scan = scan_import(&src).unwrap();
        assert_eq!(scan.candidates.len(), 1, "{scan:?}");
        assert_eq!(scan.candidates[0].warnings[0].code, Code::ImportStrataCompanions);
        assert_eq!(pack_companions(&src.join("MTP")), vec!["draft.strata".to_string()], "the folder alone holds no model");
        assert!(pack_companions(&d.path().join("nothing")).is_empty());
    }

    /// Issue #163: a GGUF draft layer is a companion of its model family, never a model of its own. A folder with a
    /// model, a sibling `*-MTP.gguf` and an `MTP/` subfolder of draft layers is one candidate; a folder that holds only
    /// companion files holds no model and names them instead.
    #[test]
    fn gguf_draft_layers_stay_with_their_model_family() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("Qwen3.8-27B");
        write(&src.join("Qwen3.8-27B-Q4_K_M-00001-of-00002.gguf"), &[0u8; 100]);
        write(&src.join("Qwen3.8-27B-Q4_K_M-00002-of-00002.gguf"), &[0u8; 50]);
        write(&src.join("Qwen3.8-27B-Q4_K_M-MTP-Q8_0.gguf"), &[0u8; 20]);
        write(&src.join("mmproj-Qwen3.8-27B-F16.gguf"), &[0u8; 10]);
        write(&src.join("MTP/draft-Qwen3.8-27B-Q8_0.gguf"), &[0u8; 30]);
        let scan = scan_import(&src).unwrap();
        assert_eq!(ids(&scan), ["local/Qwen3.8-27B"], "the draft layer and the projector are companions, not models");
        let c = &scan.candidates[0];
        assert_eq!(c.format, ModelFormat::Gguf);
        assert_eq!(
            c.files,
            ["MTP/draft-Qwen3.8-27B-Q8_0.gguf", "Qwen3.8-27B-Q4_K_M-00001-of-00002.gguf", "Qwen3.8-27B-Q4_K_M-00002-of-00002.gguf", "Qwen3.8-27B-Q4_K_M-MTP-Q8_0.gguf", "mmproj-Qwen3.8-27B-F16.gguf"]
        );
        assert_eq!(c.bytes, 210, "every companion byte belongs to the family");
        // a folder of companions alone: no candidate, and the screen can name what the files are
        let only = d.path().join("MTP");
        write(&only.join("draft-Qwen3.8-27B-Q8_0.gguf"), &[0u8; 30]);
        write(&only.join("mmproj-F16.gguf"), &[0u8; 10]);
        assert!(scan_import(&only).unwrap().candidates.is_empty());
        assert_eq!(
            pack_companions(&only),
            vec!["draft-Qwen3.8-27B-Q8_0.gguf".to_string(), "mmproj-F16.gguf".to_string()]
        );
    }

    /// Two folders with the same name stay apart: the parent's name goes in front, in the same way every time.
    #[test]
    fn two_candidates_with_the_same_name_get_apart() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("models");
        write(&src.join("one/Model/m.gguf"), &[0u8; 1]);
        write(&src.join("two/Model/m.gguf"), &[0u8; 2]);
        let scan = scan_import(&src).unwrap();
        assert_eq!(ids(&scan), ["local/one-Model", "local/two-Model"]);
        // the same folder scanned again gives the same ids
        assert_eq!(ids(&scan_import(&src).unwrap()), ids(&scan));
        // and a key names its candidate by id, folder name or relative path
        assert!(scan.candidates[0].matches("local/one-Model"));
        assert!(scan.candidates[0].matches("one/Model"));
        assert!(scan.candidates[0].matches(r"ONE\MODEL"));
        assert_eq!(scan.pick(&["two/Model".to_string()]).unwrap()[0].id, "local/two-Model");
        assert!(scan.pick(&["nope".to_string()]).is_err(), "a typo imports nothing");
        assert!(scan.pick(&["Model".to_string()]).is_err(), "an ambiguous name imports nothing");
    }

    /// A folder with a lone safetensors file is not a model of its own (an adapter, or part of a set kept
    /// elsewhere); beside its config it is.
    #[test]
    fn safetensors_count_beside_their_config() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("models");
        write(&src.join("Base/model-00001-of-00002.safetensors"), &[0u8; 4]);
        write(&src.join("Base/model-00002-of-00002.safetensors"), &[0u8; 4]);
        write(&src.join("Base/config.json"), b"{}");
        write(&src.join("Adapters/adapter_model.safetensors"), &[0u8; 8]);
        let scan = scan_import(&src).unwrap();
        assert_eq!(ids(&scan), ["local/Base"]);
        assert_eq!(named(&scan, "local/Base").format, ModelFormat::Safetensors);
    }

    /// The walk stops at the file cap with an error that names the folder and the cap, instead of walking forever.
    #[test]
    fn the_scan_stops_at_the_file_cap() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("huge");
        for i in 0..6 {
            write(&src.join(format!("f{i}.bin")), b"x");
        }
        let e = scan_import_limits(&src, 3).unwrap_err();
        match e {
            Error::ImportTooBig { files, .. } => assert_eq!(files, 3),
            other => panic!("{other}"),
        }
        assert_eq!(scan_import_limits(&src, 10).unwrap().files_scanned, 6);
    }

    fn gguf(kv: &[(&str, &str)]) -> Vec<u8> {
        gguf_with_split(kv, None, None)
    }

    fn gguf_with_split(kv: &[(&str, &str)], part: Option<u16>, count: Option<u16>) -> Vec<u8> {
        gguf_with_tensors(kv, part, count, true)
    }

    fn gguf_with_tensors(kv: &[(&str, &str)], part: Option<u16>, count: Option<u16>, tensor: bool) -> Vec<u8> {
        fn s(out: &mut Vec<u8>, v: &str) {
            out.extend((v.len() as u64).to_le_bytes());
            out.extend(v.as_bytes());
        }
        let mut out = b"GGUF".to_vec();
        out.extend(3u32.to_le_bytes());
        out.extend(u64::from(tensor).to_le_bytes());
        out.extend((kv.len() as u64 + u64::from(part.is_some()) + u64::from(count.is_some())).to_le_bytes());
        for (k, v) in kv {
            s(&mut out, k);
            out.extend(8u32.to_le_bytes());
            s(&mut out, v);
        }
        for (key, value) in [("split.no", part), ("split.count", count)] {
            if let Some(value) = value {
                s(&mut out, key);
                out.extend(2u32.to_le_bytes()); // GGUF UINT16
                out.extend(value.to_le_bytes());
            }
        }
        if tensor {
            s(&mut out, "blk.0.w");
            out.extend(2u32.to_le_bytes());
            out.extend(4u64.to_le_bytes());
            out.extend(4u64.to_le_bytes());
            out.extend(0u32.to_le_bytes());
            out.extend(0u64.to_le_bytes());
        }
        out
    }

    /// A folder whose only weight file is a LoRA adapter is refused as an adapter, not imported as a
    /// model (issue #81): the header's `general.type=adapter` names it before anything is hashed.
    #[test]
    fn an_adapter_only_folder_is_refused_as_an_adapter() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::open(d.path().join("library")).unwrap();
        let src = d.path().join("P3");
        write(&src.join("P3-LoRA-r2-F16.gguf"), &gguf(&[("general.architecture", "llama"), ("general.type", "adapter")]));
        let e = lib.import_folder(&src, &crate::progress::NullSink).unwrap_err();
        assert!(matches!(e, Error::AdapterFile { .. }), "{e:?}");
        let text = e.to_string();
        assert!(text.contains("LoRA adapter") && text.contains("not a model"), "{text}");
        use plinth_core::msg::HasCode;
        assert_eq!(e.coded().code, plinth_core::msg::Code::AdapterFile);
        assert!(e.coded().missing().is_empty());
        // nothing was imported
        assert!(!d.path().join("library/models/local/P3").exists());
        // the same file as a model (no type) imports as before
        let plain = d.path().join("Plain");
        write(&plain.join("plain.gguf"), &gguf(&[("general.architecture", "llama"), ("general.type", "model")]));
        assert!(lib.import_folder(&plain, &crate::progress::NullSink).is_ok());
    }

    #[test]
    fn a_sidecar_adapter_does_not_block_a_split_model_import() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("Mixed");
        let lib = Library::open(d.path().join("library")).unwrap();
        let primary = gguf_with_split(&[("general.architecture", "qwen4exp"), ("general.type", "model")], Some(0), Some(2));
        let later = gguf_with_split(&[], Some(1), Some(2));
        let adapter = gguf(&[("general.architecture", "qwen3"), ("general.type", "adapter")]);
        let files = ["Base-Q4_K_M-00001-of-00002.gguf", "Base-Q4_K_M-00002-of-00002.gguf", "mmproj-Base-F16.gguf"];
        write(&src.join(files[0]), &primary);
        write(&src.join(files[1]), &later);
        write(&src.join(files[2]), b"projector");
        // Use no name-based hint: the actual GGUF header must decide.
        write(&src.join("A-Repair.gguf"), &adapter);
        let scan = lib.import_scan(&src).unwrap();
        let imported = lib.import_selected(&src, &scan.ids(), &crate::progress::NullSink).unwrap();
        assert_eq!(imported.len(), 1);
        assert_eq!(scan.candidates[0].files, files);
        assert_eq!(scan.candidates[0].file_count, 3);
        assert_eq!(scan.candidates[0].bytes, (primary.len() + later.len()) as u64 + 9);
        for f in files {
            assert!(imported[0].model_dir.join(f).is_file());
        }
        assert!(!imported[0].model_dir.join("A-Repair.gguf").exists());
        assert_eq!(fs::read(src.join("A-Repair.gguf")).unwrap(), adapter);
        let direct = Library::open(d.path().join("direct-library")).unwrap();
        let second = direct.import_folder(&src, &crate::progress::NullSink).unwrap();
        assert!(second.model_dir.join(files[0]).is_file());
        assert!(!second.model_dir.join("A-Repair.gguf").exists());
    }

    #[test]
    fn standalone_gguf_with_a_display_suffix_can_still_import_beside_an_adapter() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("Standalone");
        let lib = Library::open(d.path().join("library")).unwrap();
        let base = "Base [Q4] (backup).gguf";
        write(&src.join(base), &gguf(&[("general.type", "model")]));
        write(&src.join("Addon.gguf"), &gguf(&[("general.type", "adapter")]));
        assert_eq!(lib.import_scan(&src).unwrap().candidates[0].files, [base]);
    }

    #[test]
    fn an_untyped_model_header_still_identifies_the_base_beside_an_adapter() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::open(d.path().join("library")).unwrap();
        let src = d.path().join("PlainBase");
        let base = "Base-Q4_K_M.gguf";
        // Most model GGUFs carry no general.type; only general.architecture.
        write(&src.join(base), &gguf(&[("general.architecture", "llama")]));
        write(&src.join("Addon.gguf"), &gguf(&[("general.type", "adapter")]));
        let preview = lib.import_scan(&src).unwrap();
        assert_eq!(preview.candidates[0].files, [base]);
        let imported = lib.import_selected(&src, &preview.ids(), &crate::progress::NullSink).unwrap();
        assert!(imported[0].model_dir.join(base).is_file());
        assert!(!imported[0].model_dir.join("Addon.gguf").exists());

        // A metadata-only first shard without general.type plus matching weight siblings.
        let split = d.path().join("PlainSplit");
        let first = "Base-00001-of-00002.gguf";
        let second = "Base-00002-of-00002.gguf";
        write(&split.join(first), &gguf_with_tensors(&[], Some(0), Some(2), false));
        write(&split.join(second), &gguf_with_split(&[], Some(1), Some(2)));
        write(&split.join("Addon.gguf"), &gguf(&[("general.type", "adapter")]));
        let preview = lib.import_scan(&split).unwrap();
        assert_eq!(preview.candidates[0].files, [first, second]);
        let direct = Library::open(d.path().join("direct-library")).unwrap();
        let report = direct.import_folder(&split, &crate::progress::NullSink).unwrap();
        assert!(report.model_dir.join(first).is_file());
        assert!(!report.model_dir.join("Addon.gguf").exists());

        // A weighted first shard without general.type (the ordinary four-file split layout).
        let weighted = d.path().join("PlainWeightedSplit");
        let (w1, w2) = ("Weighted-00001-of-00002.gguf", "Weighted-00002-of-00002.gguf");
        write(&weighted.join(w1), &gguf_with_tensors(&[("general.architecture", "llama")], Some(0), Some(2), true));
        write(&weighted.join(w2), &gguf_with_split(&[], Some(1), Some(2)));
        write(&weighted.join("Addon.gguf"), &gguf(&[("general.type", "adapter")]));
        let preview = lib.import_scan(&weighted).unwrap();
        assert_eq!(preview.candidates[0].files, [w1, w2]);
        assert!(lib.import_selected(&weighted, &preview.ids(), &crate::progress::NullSink).is_ok());
    }

    #[test]
    fn metadata_only_first_shard_is_kept_but_an_empty_standalone_is_not_a_base() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::open(d.path().join("library")).unwrap();
        let src = d.path().join("Split");
        let first = "Base-00001-of-00002.gguf";
        let second = "Base-00002-of-00002.gguf";
        let adapter = gguf(&[("general.type", "adapter")]);
        write(&src.join(first), &gguf_with_tensors(&[("general.type", "model")], Some(0), Some(2), false));
        write(&src.join(second), &gguf_with_split(&[], Some(1), Some(2)));
        write(&src.join("Addon.gguf"), &adapter);
        let preview = lib.import_scan(&src).unwrap();
        assert_eq!(preview.candidates[0].files, [first, second]);
        let imported = lib.import_folder(&src, &crate::progress::NullSink).unwrap();
        assert!(imported.model_dir.join(first).is_file());
        assert!(imported.model_dir.join(second).is_file());
        assert!(!imported.model_dir.join("Addon.gguf").exists());

        let empty = d.path().join("EmptyStandalone");
        write(&empty.join("Base.gguf"), &gguf_with_tensors(&[("general.type", "model")], None, None, false));
        write(&empty.join("Addon.gguf"), &adapter);
        assert!(matches!(lib.import_folder(&empty, &crate::progress::NullSink), Err(Error::AdapterFile { .. })));
    }

    #[test]
    fn metadata_only_first_shard_without_matching_weights_keeps_adapter_guard() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::open(d.path().join("library")).unwrap();
        let src = d.path().join("Incomplete");
        let first = "Base-00001-of-00003.gguf";
        let second = "Base-00002-of-00003.gguf";
        let third = "Base-00003-of-00003.gguf";
        write(&src.join(first), &gguf_with_tensors(&[("general.type", "model")], Some(0), Some(3), false));
        write(&src.join("Addon.gguf"), &gguf(&[("general.type", "adapter")]));
        let rejected = || {
            let preview = lib.import_scan(&src).unwrap();
            assert!(preview.candidates[0].files.iter().any(|file| file == "Addon.gguf"));
            assert!(matches!(lib.import_selected(&src, &preview.ids(), &crate::progress::NullSink), Err(Error::AdapterFile { .. })));
            assert!(matches!(lib.import_folder(&src, &crate::progress::NullSink), Err(Error::AdapterFile { .. })));
        };
        rejected();
        write(&src.join(second), &gguf_with_split(&[], Some(1), Some(3)));
        write(&src.join(third), &gguf_with_split(&[], Some(1), Some(3))); // Wrong position.
        rejected();
        write(&src.join(third), &gguf_with_split(&[], Some(2), Some(3)));
        assert_eq!(lib.import_scan(&src).unwrap().candidates[0].files, [first, second, third]);
    }

    #[test]
    fn weighted_first_shard_with_missing_later_part_keeps_adapter_guard_but_partial_import_stays_allowed() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::open(d.path().join("library")).unwrap();
        let first = "Weighted-00001-of-00002.gguf";
        let first_bytes = gguf_fixture(
            "qwen35", Some("model"), Some(2), None, Some((0, 2)),
            &["blk.0.attn_q.weight"],
        );
        let adapter_bytes = gguf(&[("general.architecture", "qwen3"), ("general.type", "adapter")]);

        // A weighted first shard declaring split.count=2, with the later part missing and a sibling LoRA:
        // the split is not confirmed, so the adapter must stay in the preview and the import must refuse
        // instead of registering an unusable model while silently dropping the adapter.
        let with_lora = d.path().join("WeightedMissingWithLoRA");
        write(&with_lora.join(first), &first_bytes);
        write(&with_lora.join("Addon.gguf"), &adapter_bytes);
        let preview = lib.import_scan(&with_lora).unwrap();
        assert_eq!(preview.candidates.len(), 1);
        assert!(
            preview.candidates[0].files.iter().any(|f| f == "Addon.gguf"),
            "incomplete weighted split must not omit the sibling LoRA: {:?}",
            preview.candidates[0].files
        );
        assert!(matches!(
            lib.import_selected(&with_lora, &preview.ids(), &crate::progress::NullSink),
            Err(Error::AdapterFile { .. })
        ));
        assert!(matches!(
            lib.import_folder(&with_lora, &crate::progress::NullSink),
            Err(Error::AdapterFile { .. })
        ));
        assert_eq!(fs::read(with_lora.join("Addon.gguf")).unwrap(), adapter_bytes, "source LoRA is untouched");
        assert!(!d.path().join("library/models/local/WeightedMissingWithLoRA").exists());

        // Without a LoRA the same incomplete weighted split is still an intentionally allowed partial
        // import (not a global refusal); the missing part stays for the engine / explicit PLE contract.
        let alone = d.path().join("WeightedMissingNoLoRA");
        write(&alone.join(first), &first_bytes);
        let scan = lib.import_scan(&alone).unwrap();
        assert_eq!(scan.candidates[0].files, [first]);
        let direct = Library::open(d.path().join("lib-direct")).unwrap();
        let report = direct.import_folder(&alone, &crate::progress::NullSink).unwrap();
        assert!(report.model_dir.join(first).is_file());
        let selected_lib = Library::open(d.path().join("lib-selected")).unwrap();
        let selected_scan = selected_lib.import_scan(&alone).unwrap();
        let selected = selected_lib.import_selected(&alone, &selected_scan.ids(), &crate::progress::NullSink).unwrap();
        assert!(selected[0].model_dir.join(first).is_file());
        assert_eq!(fs::read(alone.join(first)).unwrap(), first_bytes);
    }

    #[test]
    fn a_complete_weighted_split_beside_lora_still_imports_without_the_lora() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::open(d.path().join("library")).unwrap();
        let src = d.path().join("WeightedCompleteWithLoRA");
        let first = "Weighted-00001-of-00002.gguf";
        let second = "Weighted-00002-of-00002.gguf";
        write(&src.join(first), &gguf_fixture("qwen35", Some("model"), Some(2), None, Some((0, 2)), &["blk.0.attn_q.weight"]));
        write(&src.join(second), &gguf_fixture("qwen35", Some("model"), Some(2), None, Some((1, 2)), &["blk.1.attn_q.weight"]));
        write(&src.join("Addon.gguf"), &gguf(&[("general.architecture", "qwen3"), ("general.type", "adapter")]));
        let scan = lib.import_scan(&src).unwrap();
        assert_eq!(scan.candidates[0].files, [first, second]);
        let selected = lib.import_selected(&src, &scan.ids(), &crate::progress::NullSink).unwrap();
        assert!(selected[0].model_dir.join(first).is_file() && selected[0].model_dir.join(second).is_file());
        assert!(!selected[0].model_dir.join("Addon.gguf").exists());
        let direct = Library::open(d.path().join("lib-direct")).unwrap();
        let report = direct.import_folder(&src, &crate::progress::NullSink).unwrap();
        assert!(report.model_dir.join(first).is_file() && report.model_dir.join(second).is_file());
        assert!(!report.model_dir.join("Addon.gguf").exists());
        assert!(src.join("Addon.gguf").is_file());
    }

    #[test]
    fn a_clip_architecture_vision_tower_is_never_a_base_model_even_without_a_projector_name() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::open(d.path().join("library")).unwrap();
        let clip_tower = gguf_fixture("clip", None, None, None, None, &["mm.0.weight"]);
        let adapter_bytes = gguf(&[("general.architecture", "qwen3"), ("general.type", "adapter")]);

        // The supported projector filename is already excluded by name; keep that behaviour and the
        // adapter guard when no base weights exist.
        let supported = d.path().join("SupportedVisionTower");
        write(&supported.join("Qwen3.8-27B-Uncensored-vision-f16.gguf"), &clip_tower);
        write(&supported.join("Addon.gguf"), &adapter_bytes);
        let scan = lib.import_scan(&supported).unwrap();
        assert!(scan.candidates.iter().any(|c| c.files.iter().any(|f| f == "Addon.gguf")), "{scan:?}");
        assert!(matches!(lib.import_folder(&supported, &crate::progress::NullSink), Err(Error::AdapterFile { .. })));

        // Trigger condition: the filename lacks a projector keyword, but the GGUF header declares the
        // clip architecture of a vision tower. With a sibling LoRA and no base weights the adapter must
        // stay, and neither import route may register the tower as a model.
        let tower = d.path().join("ClipTowerWithLoRA");
        write(&tower.join("tower.gguf"), &clip_tower);
        write(&tower.join("Addon.gguf"), &adapter_bytes);
        let scan = lib.import_scan(&tower).unwrap();
        assert!(
            scan.candidates.iter().any(|c| c.files.iter().any(|f| f == "Addon.gguf")),
            "clip tower must not establish a base model and drop the LoRA: {scan:?}"
        );
        assert!(matches!(
            lib.import_selected(&tower, &scan.ids(), &crate::progress::NullSink),
            Err(Error::AdapterFile { .. })
        ));
        assert!(matches!(lib.import_folder(&tower, &crate::progress::NullSink), Err(Error::AdapterFile { .. })));
        assert_eq!(fs::read(tower.join("Addon.gguf")).unwrap(), adapter_bytes);
        assert!(!d.path().join("library/models/local/ClipTowerWithLoRA").exists());

        // A clip tower alone is a companion-only folder, not an importable model.
        let only = d.path().join("ClipTowerOnly");
        write(&only.join("tower.gguf"), &clip_tower);
        assert!(scan_import(&only).unwrap().candidates.is_empty(), "clip tower alone is not a model");
        assert!(lib.import_folder(&only, &crate::progress::NullSink).is_err());
        assert!(!d.path().join("library/models/local/ClipTowerOnly").exists());

        // Beside actual base weights the tower stays attached, the LoRA is left out, and source files
        // (including the LoRA) are untouched byte for byte.
        let with_base = d.path().join("BaseClipTowerLoRA");
        let base = "Base-Q4_K_M.gguf";
        let base_bytes = gguf_fixture("qwen35", None, Some(2), None, None, &["blk.0.attn_q.weight"]);
        write(&with_base.join(base), &base_bytes);
        write(&with_base.join("tower.gguf"), &clip_tower);
        write(&with_base.join("Addon.gguf"), &adapter_bytes);
        let scan = lib.import_scan(&with_base).unwrap();
        assert_eq!(scan.candidates[0].files, [base, "tower.gguf"]);
        let selected = lib.import_selected(&with_base, &scan.ids(), &crate::progress::NullSink).unwrap();
        assert!(selected[0].model_dir.join(base).is_file() && selected[0].model_dir.join("tower.gguf").is_file());
        assert!(!selected[0].model_dir.join("Addon.gguf").exists());
        let direct = Library::open(d.path().join("direct-library")).unwrap();
        let report = direct.import_folder(&with_base, &crate::progress::NullSink).unwrap();
        assert!(report.model_dir.join(base).is_file() && report.model_dir.join("tower.gguf").is_file());
        assert!(!report.model_dir.join("Addon.gguf").exists());
        assert_eq!(fs::read(with_base.join(base)).unwrap(), base_bytes);
        assert_eq!(fs::read(with_base.join("tower.gguf")).unwrap(), clip_tower);
        assert_eq!(fs::read(with_base.join("Addon.gguf")).unwrap(), adapter_bytes);
    }

    #[test]
    fn metadata_only_split_accepts_unique_renamed_parts_but_rejects_ambiguous_or_wrong_parts() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("RenamedSplit");
        let lib = Library::open(d.path().join("library")).unwrap();
        let first = "Base-00001-of-00002 (1).gguf";
        let second = "Base-00002-of-00002-2.gguf";
        let duplicate = "Base-00002-of-00002 copy.gguf";
        let canonical = "Base-00002-of-00002.gguf";
        let weights = gguf_with_split(&[], Some(1), Some(2));
        write(&src.join(first), &gguf_with_tensors(&[("general.type", "model")], Some(0), Some(2), false));
        write(&src.join(second), &weights);
        write(&src.join("Addon.gguf"), &gguf(&[("general.type", "adapter")]));
        let scan = lib.import_scan(&src).unwrap();
        assert_eq!(scan.candidates[0].files, [first, second]);
        assert!(lib.import_selected(&src, &scan.ids(), &crate::progress::NullSink).is_ok());
        let direct = Library::open(d.path().join("direct")).unwrap();
        assert!(direct.import_folder(&src, &crate::progress::NullSink).is_ok());

        let adapter_retained = || lib.import_scan(&src).unwrap().candidates[0].files.iter().any(|f| f == "Addon.gguf");
        write(&src.join(duplicate), &weights);
        assert!(adapter_retained());
        write(&src.join(canonical), &gguf_with_split(&[], Some(0), Some(2)));
        assert!(adapter_retained());
        write(&src.join(canonical), &weights);
        assert!(!adapter_retained());
    }

    #[test]
    fn mixed_case_canonical_shards_follow_filesystem_lookup() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("CaseSplit");
        let lib = Library::open(d.path().join("library")).unwrap();
        let first = "Base-00001-of-00002.gguf";
        let second = "base-00002-of-00002.GGUF";
        write(&src.join(first), &gguf_with_tensors(&[("general.type", "model")], Some(0), Some(2), false));
        write(&src.join(second), &gguf_with_split(&[], Some(1), Some(2)));
        write(&src.join("Addon.gguf"), &gguf(&[("general.type", "adapter")]));

        let preview = lib.import_scan(&src).unwrap();
        if cfg!(windows) && src.join("Base-00002-of-00002.gguf").is_file() {
            assert_eq!(preview.candidates[0].files, [first, second]);
            assert!(lib.import_selected(&src, &preview.ids(), &crate::progress::NullSink).is_ok());
        } else {
            assert!(preview.candidates[0].files.iter().any(|file| file == "Addon.gguf"));
            assert!(matches!(lib.import_folder(&src, &crate::progress::NullSink), Err(Error::AdapterFile { .. })));
        }
    }

    #[test]
    fn differently_cased_renamed_first_shards_are_not_ambiguous() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("RenamedFirsts");
        let lib = Library::open(d.path().join("library")).unwrap();
        let first_a = "Base-00001-of-00002 (1).gguf";
        let first_b = "base-00001-of-00002 (2).gguf";
        let second = "Base-00002-of-00002.gguf";
        let first_bytes = gguf_with_tensors(&[("general.type", "model")], Some(0), Some(2), false);
        let second_bytes = gguf_with_split(&[], Some(1), Some(2));
        write(&src.join(first_a), &first_bytes);
        write(&src.join(first_b), &first_bytes);
        write(&src.join(second), &second_bytes);
        write(&src.join("Addon.gguf"), &gguf(&[("general.type", "adapter")]));

        let preview = lib.import_scan(&src).unwrap();
        assert!(preview.candidates[0].files.contains(&first_a.to_string()));
        assert!(preview.candidates[0].files.contains(&first_b.to_string()));
        assert!(preview.candidates[0].files.contains(&second.to_string()));
        assert!(!preview.candidates[0].files.iter().any(|f| f == "Addon.gguf"), "differently cased renamed first shards must not be ambiguous: {:?}", preview.candidates[0].files);
        let direct = Library::open(d.path().join("direct")).unwrap();
        assert!(direct.import_folder(&src, &crate::progress::NullSink).is_ok());

        // Two renamed copies of the same exact base remain ambiguous.
        let dup = d.path().join("DuplicateFirst");
        write(&dup.join("Base-00001-of-00002 (1).gguf"), &first_bytes);
        write(&dup.join("Base-00001-of-00002 (2).gguf"), &first_bytes);
        write(&dup.join(second), &second_bytes);
        write(&dup.join("Addon.gguf"), &gguf(&[("general.type", "adapter")]));
        let scan = lib.import_scan(&dup).unwrap();
        assert!(scan.candidates[0].files.iter().any(|f| f == "Addon.gguf"));
        assert!(matches!(lib.import_folder(&dup, &crate::progress::NullSink), Err(Error::AdapterFile { .. })));
    }

    #[test]
    fn uppercase_gguf_extension_counts_for_unrenamed_split_shards() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::open(d.path().join("library")).unwrap();
        let first_bytes = gguf_with_tensors(&[("general.type", "model")], Some(0), Some(2), false);
        let second_bytes = gguf_with_split(&[], Some(1), Some(2));

        let upper_last = d.path().join("UpperLast");
        let first = "Case-00001-of-00002.gguf";
        let second = "Case-00002-of-00002.GGUF";
        write(&upper_last.join(first), &first_bytes);
        write(&upper_last.join(second), &second_bytes);
        write(&upper_last.join("Addon.gguf"), &gguf(&[("general.type", "adapter")]));
        let preview = lib.import_scan(&upper_last).unwrap();
        assert!(preview.candidates[0].files.contains(&first.to_string()));
        assert!(preview.candidates[0].files.contains(&second.to_string()));
        assert!(!preview.candidates[0].files.iter().any(|f| f == "Addon.gguf"));
        assert!(lib.import_selected(&upper_last, &preview.ids(), &crate::progress::NullSink).is_ok());

        let upper_first = d.path().join("UpperFirst");
        let first = "Case-00001-of-00002.GGUF";
        let second = "Case-00002-of-00002.gguf";
        write(&upper_first.join(first), &first_bytes);
        write(&upper_first.join(second), &second_bytes);
        write(&upper_first.join("Addon.gguf"), &gguf(&[("general.type", "adapter")]));
        let scan = lib.import_scan(&upper_first).unwrap();
        assert!(scan.candidates[0].files.contains(&first.to_string()));
        assert!(scan.candidates[0].files.contains(&second.to_string()));
        assert!(!scan.candidates[0].files.iter().any(|f| f == "Addon.gguf"));
        let direct = Library::open(d.path().join("direct")).unwrap();
        assert!(direct.import_folder(&upper_first, &crate::progress::NullSink).is_ok());
    }

    #[test]
    fn a_broken_uppercase_canonical_shard_is_not_masked_or_reordered() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::open(d.path().join("library")).unwrap();
        let first_bytes = gguf_with_tensors(&[("general.type", "model")], Some(0), Some(2), false);
        let broken = gguf_with_split(&[], Some(0), Some(2));
        let valid = gguf_with_split(&[], Some(1), Some(2));

        // A broken canonical .GGUF shard must not be hidden by a valid renamed copy.
        let src = d.path().join("BrokenUpper");
        let first = "Base-00001-of-00002.gguf";
        write(&src.join(first), &first_bytes);
        write(&src.join("Base-00002-of-00002.GGUF"), &broken);
        write(&src.join("Base-00002-of-00002-2.gguf"), &valid);
        write(&src.join("Addon.gguf"), &gguf(&[("general.type", "adapter")]));
        let scan = lib.import_scan(&src).unwrap();
        assert!(scan.candidates[0].files.iter().any(|f| f == "Addon.gguf"));
        assert!(matches!(lib.import_folder(&src, &crate::progress::NullSink), Err(Error::AdapterFile { .. })));

        // Where both spellings are distinct files, the exact lowercase canonical shard wins.
        let both = d.path().join("BothCases");
        let exact = both.join("Base-00002-of-00002.gguf");
        let upper = both.join("Base-00002-of-00002.GGUF");
        write(&both.join(first), &first_bytes);
        write(&exact, &broken);
        write(&upper, &valid);
        if fs::read(&exact).unwrap() != fs::read(&upper).unwrap() {
            write(&both.join("Addon.gguf"), &gguf(&[("general.type", "adapter")]));
            let scan = lib.import_scan(&both).unwrap();
            assert!(scan.candidates[0].files.iter().any(|f| f == "Addon.gguf"));
            assert!(matches!(lib.import_folder(&both, &crate::progress::NullSink), Err(Error::AdapterFile { .. })));
        }
    }

    #[test]
    fn a_leading_plus_shard_number_never_stands_in_for_the_canonical_shard() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::open(d.path().join("library")).unwrap();
        let first_bytes = gguf_with_tensors(&[("general.type", "model")], Some(0), Some(2), false);
        let weight_bytes = gguf_with_split(&[], Some(1), Some(2));
        let addon = gguf(&[("general.type", "adapter")]);

        // `Base-+0002-of-00002.GGUF` parses as part 2 numerically, but its stem is not the
        // canonical `Base-00002-of-00002`; it must not complete the split or hide the adapter.
        let plus_only = d.path().join("PlusOnly");
        let first = "Base-00001-of-00002.gguf";
        let plus = "Base-+0002-of-00002.GGUF";
        write(&plus_only.join(first), &first_bytes);
        write(&plus_only.join(plus), &weight_bytes);
        write(&plus_only.join("Addon.gguf"), &addon);
        let scan = lib.import_scan(&plus_only).unwrap();
        assert!(scan.candidates[0].files.iter().any(|f| f == "Addon.gguf"), "the +0002 file must not stand in for the missing canonical shard: {:?}", scan.candidates[0].files);
        assert!(matches!(lib.import_selected(&plus_only, &scan.ids(), &crate::progress::NullSink), Err(Error::AdapterFile { .. })));
        assert!(matches!(lib.import_folder(&plus_only, &crate::progress::NullSink), Err(Error::AdapterFile { .. })));

        // Beside a valid uppercase-extension sibling, the plus-named file is ignored: the valid
        // `.GGUF` shard completes the split and the adapter stays out.
        let mixed = d.path().join("PlusBesideUpper");
        let upper = "Base-00002-of-00002.GGUF";
        write(&mixed.join(first), &first_bytes);
        write(&mixed.join(upper), &weight_bytes);
        write(&mixed.join(plus), &weight_bytes);
        write(&mixed.join("Addon.gguf"), &addon);
        let scan = lib.import_scan(&mixed).unwrap();
        assert!(scan.candidates[0].files.contains(&upper.to_string()), "{:?}", scan.candidates[0].files);
        assert!(!scan.candidates[0].files.iter().any(|f| f == "Addon.gguf"), "a valid .GGUF sibling must still complete the split beside a +0002 decoy: {:?}", scan.candidates[0].files);
        let direct = Library::open(d.path().join("direct")).unwrap();
        assert!(direct.import_folder(&mixed, &crate::progress::NullSink).is_ok());
    }

    #[test]
    fn multiple_uppercase_extension_variants_are_ambiguous() {
        if cfg!(windows) {
            return;
        }
        let d = tempfile::tempdir().unwrap();
        let lib = Library::open(d.path().join("library")).unwrap();
        let src = d.path().join("AmbiguousUpper");
        let first = "Base-00001-of-00002.gguf";
        write(&src.join(first), &gguf_with_tensors(&[("general.type", "model")], Some(0), Some(2), false));
        write(&src.join("Base-00002-of-00002.GGUF"), &gguf_with_split(&[], Some(1), Some(2)));
        write(&src.join("Base-00002-of-00002.Gguf"), &gguf_with_split(&[], Some(1), Some(2)));
        write(&src.join("Addon.gguf"), &gguf(&[("general.type", "adapter")]));
        let scan = lib.import_scan(&src).unwrap();
        assert!(scan.candidates[0].files.iter().any(|f| f == "Addon.gguf"));
        assert!(matches!(lib.import_folder(&src, &crate::progress::NullSink), Err(Error::AdapterFile { .. })));
    }

    #[test]
    fn a_vision_file_or_unverified_neighbor_does_not_make_an_adapter_importable() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("NotABase");
        let lib = Library::open(d.path().join("library")).unwrap();
        write(&src.join("weights.gguf"), &gguf(&[("general.type", "adapter")]));
        write(&src.join("mmproj-F16.gguf"), &gguf(&[("general.type", "model")]));
        write(&src.join("Unknown.gguf"), b"not a declared GGUF model");
        // The GGUF metadata remains authoritative even when a file was renamed.
        write(&src.join("Renamed.gguf"), &gguf_with_split(&[("general.type", "model")], Some(1), Some(2)));
        write(&src.join("MissingPosition.gguf"), &gguf_with_split(&[("general.type", "model")], None, Some(2)));
        let e = lib.import_folder(&src, &crate::progress::NullSink).unwrap_err();
        assert!(matches!(e, Error::AdapterFile { .. }), "{e:?}");
        assert!(!d.path().join("library/models/local/NotABase").exists());
    }

    /// A `.basalt` pack is a model of its own and is recognised as such.
    #[test]
    fn a_basalt_pack_is_recognised() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("models");
        write(&src.join("Packed/qwen4.basalt"), &[0u8; 7]);
        let scan = scan_import(&src).unwrap();
        assert_eq!(ids(&scan), ["local/Packed"]);
        assert_eq!(named(&scan, "local/Packed").format, ModelFormat::Basalt);
    }

    /// Issue #145: a model an older Plinth imported has a manifest and no `.plinth-import.json`. Picking that folder
    /// again is the same model, not "already belongs to another import": the import finishes, the sidecar names the
    /// folder picked now, and the manifest is left as it was.
    #[test]
    fn a_folder_imported_without_a_sidecar_is_the_same_model_and_only_its_record_is_written() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::open(d.path().join("library")).unwrap();
        let sink = crate::progress::NullSink;
        let src = d.path().join("Galtransl-v4-4B-2601-GGUF");
        write(&src.join("Galtransl-v4-4B-2601-Q4_K_M.gguf"), b"the weights");
        write(&src.join("tokenizer.json"), b"{}");
        let first = lib.import_folder(&src, &sink).unwrap();
        // the state an older version left: the manifest, and no record of the folder it came from
        fs::remove_file(first.model_dir.join(IMPORT_SIDECAR)).unwrap();
        let manifest_before = fs::read(first.model_dir.join(MANIFEST_FILE)).unwrap();
        let again = lib.import_folder(&src, &sink).unwrap();
        assert!(again.refreshed, "the same files are accepted, never refused");
        assert_eq!(again.manifest_id, "local/Galtransl-v4-4B-2601-GGUF");
        assert_eq!(fs::read(again.model_dir.join(MANIFEST_FILE)).unwrap(), manifest_before, "the manifest is kept as it is");
        let side: ImportSidecar = serde_json::from_slice(&fs::read(again.model_dir.join(IMPORT_SIDECAR)).unwrap()).unwrap();
        assert_eq!(side.source_folder, strip_verbatim(fs::canonicalize(&src).unwrap()));
        assert!(side.imported_unix > 0);
        assert_eq!(again.files.len(), 2);
        assert!(again.files.iter().all(|f| f.placement != ImportPlacement::ReferencedInPlace));
    }

    /// A folder that was copied to another disk (or renamed) holds the same model: the import is accepted and the
    /// sidecar is refreshed to the folder picked now, so `.plinth-import.json` and the library agree again.
    #[test]
    fn the_same_model_picked_from_another_folder_refreshes_its_record_instead_of_refusing() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::open(d.path().join("library")).unwrap();
        let sink = crate::progress::NullSink;
        let a = d.path().join("elsewhere").join("Model");
        write(&a.join("model-Q4_K_M.gguf"), b"the same bytes");
        write(&a.join("tokenizer.json"), b"{}");
        let first = lib.import_folder(&a, &sink).unwrap();
        let manifest_before = fs::read(first.model_dir.join(MANIFEST_FILE)).unwrap();
        let b = d.path().join("moved").join("Model");
        for f in ["model-Q4_K_M.gguf", "tokenizer.json"] {
            write(&b.join(f), &fs::read(a.join(f)).unwrap());
        }
        let again = lib.import_folder(&b, &sink).unwrap();
        assert!(again.refreshed);
        assert_eq!(fs::read(again.model_dir.join(MANIFEST_FILE)).unwrap(), manifest_before, "the manifest is kept as it is");
        let side: ImportSidecar = serde_json::from_slice(&fs::read(again.model_dir.join(IMPORT_SIDECAR)).unwrap()).unwrap();
        assert_eq!(side.source_folder, strip_verbatim(fs::canonicalize(&b).unwrap()), "the record names the folder picked now");
        // the same call again changes nothing: the same content is never a conflict
        assert!(lib.import_folder(&b, &sink).unwrap().refreshed);
    }

    /// Another model under the same id is a real conflict: refused with its own code unless the caller asked to replace
    /// it, and a replacement goes through the library's removal, so no link or blob of the old model is left behind.
    #[test]
    fn a_folder_with_other_files_is_refused_by_default_and_replaced_only_when_asked() {
        use plinth_core::msg::HasCode;
        let d = tempfile::tempdir().unwrap();
        let lib = Library::open(d.path().join("library")).unwrap();
        let sink = crate::progress::NullSink;
        let a = d.path().join("A/Model");
        write(&a.join("a-Q4_K_M.gguf"), b"the first model");
        let first = lib.import_folder(&a, &sink).unwrap();
        let old_blob = lib.store_dir().join("sha256").join(&first.files[0].sha256[..2]).join(&first.files[0].sha256);
        assert!(old_blob.is_file());
        let b = d.path().join("B/Model");
        write(&b.join("b-Q8_0.gguf"), b"another model");

        let e = lib.import_folder(&b, &sink).unwrap_err();
        assert_eq!(e.coded().code, Code::ImportConflict, "{e}");
        assert!(e.coded().missing().is_empty(), "missing {:?}", e.coded().missing());
        assert_eq!(e.coded().params["id"], serde_json::json!("local/Model"));
        let named_source = e.coded().params["source"].as_str().expect("the message names the folder it came from").to_string();
        assert_eq!(
            strip_verbatim(fs::canonicalize(&named_source).unwrap()),
            strip_verbatim(fs::canonicalize(&a).unwrap()),
            "the refusing message names the folder the model came from"
        );
        assert_eq!(e.coded().params["files"], serde_json::json!(1));
        assert!(e.to_string().contains("already in the library"), "{e}");
        // The sentence counts the model's own files; it never claims that every one of them differs (only the whole model
        // is known not to match the folder picked).
        let said = e.coded().english();
        assert!(said.contains("holds 1 file") && said.contains("does not match the folder you picked"), "{said}");
        // neither the library nor the person's folder changed
        assert!(first.model_dir.join("a-Q4_K_M.gguf").is_file());
        assert_eq!(fs::read(a.join("a-Q4_K_M.gguf")).unwrap(), b"the first model");
        assert!(!first.model_dir.join("b-Q8_0.gguf").exists());

        // replacing is the explicit choice, and the old entry goes through the same removal `remove model` uses
        let rep = lib.import_folder_replacing(&b, &sink).unwrap();
        assert!(!rep.refreshed);
        assert_eq!(rep.manifest_id, "local/Model");
        assert!(rep.model_dir.join("b-Q8_0.gguf").is_file());
        assert!(!rep.model_dir.join("a-Q4_K_M.gguf").exists(), "the old model folder is gone");
        assert!(!old_blob.exists(), "the old model's blob is gone with it: no orphaned hardlink");
        assert_eq!(fs::read(a.join("a-Q4_K_M.gguf")).unwrap(), b"the first model", "the person's own file is never touched");
        let manifest = Variant::load(&rep.manifest_path).unwrap();
        assert_eq!(manifest.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["b-Q8_0.gguf"]);
        let side: ImportSidecar = serde_json::from_slice(&fs::read(rep.model_dir.join(IMPORT_SIDECAR)).unwrap()).unwrap();
        assert_eq!(side.source_folder, strip_verbatim(fs::canonicalize(&b).unwrap()));
        // and the new model's own bytes are in the store, referenced by it
        let new_hash = &rep.files[0].sha256;
        assert!(lib.store_dir().join("sha256").join(&new_hash[..2]).join(new_hash).is_file());
    }

    /// A replacement that fails after the preview (here a source file disappears while the new folder
    /// is being imported) must leave the old model complete and usable. The old code removed the old
    /// model before reading the new files, so the disappearance left nothing in the library.
    #[test]
    fn a_replacement_whose_source_disappears_keeps_the_old_model_complete() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::open(d.path().join("library")).unwrap();
        let old_src = d.path().join("old/Model");
        write(&old_src.join("old-Q4_K_M.gguf"), b"old model bytes");
        let first = lib.import_folder(&old_src, &crate::progress::NullSink).unwrap();
        let old_manifest = fs::read(first.model_dir.join(MANIFEST_FILE)).unwrap();
        let old_sidecar = fs::read(first.model_dir.join(IMPORT_SIDECAR)).unwrap();
        let old_link = first.model_dir.join("old-Q4_K_M.gguf");
        assert!(old_link.is_file());
        let old_blob = first.files[0].store_blob.clone().unwrap();
        assert!(old_blob.is_file());

        let new_src = d.path().join("new/Model");
        write(&new_src.join("new1-Q4_K_M.gguf"), b"new one");
        let second = new_src.join("new2-Q4_K_M.gguf");
        write(&second, b"new two");
        let sink = crate::progress::FnSink(move |p: &crate::progress::TaskProgress| {
            if p.state == crate::progress::TaskState::Verifying && p.label.contains("new2") {
                let _ = fs::remove_file(&second);
            }
        });
        let err = lib.import_folder_replacing(&new_src, &sink).unwrap_err();
        assert!(err.to_string().contains("new2"), "the failure names the missing source: {err}");
        assert_eq!(fs::read(first.model_dir.join(MANIFEST_FILE)).unwrap(), old_manifest, "the old manifest is untouched");
        assert_eq!(fs::read(first.model_dir.join(IMPORT_SIDECAR)).unwrap(), old_sidecar, "the old sidecar is untouched");
        assert!(old_link.is_file(), "the old model links are still there");
        assert!(old_blob.is_file(), "the old model's blob is still there");
        assert_eq!(fs::read(&old_link).unwrap(), b"old model bytes");
        let rows = lib.import_scan(&old_src).unwrap();
        assert_eq!(rows.candidates.len(), 1);
        // No half-made staging folder survives the failed attempt.
        let repo = first.model_dir.parent().unwrap();
        assert!(!fs::read_dir(repo).unwrap().any(|e| e.ok().is_some_and(|e| e.file_name().to_string_lossy().starts_with(".plinth-import-"))));
    }

    /// A replacement keeps a file the person placed in the old model folder, and never overwrites it.
    #[test]
    fn a_replacement_keeps_a_user_file_in_the_old_folder() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::open(d.path().join("library")).unwrap();
        let sink = crate::progress::NullSink;
        let old_src = d.path().join("old/Model");
        write(&old_src.join("old-Q4_K_M.gguf"), b"old model bytes");
        let first = lib.import_folder(&old_src, &sink).unwrap();
        fs::write(first.model_dir.join("notes.txt"), b"my notes").unwrap();
        let new_src = d.path().join("new/Model");
        write(&new_src.join("new-Q8_0.gguf"), b"new model bytes");
        let rep = lib.import_folder_replacing(&new_src, &sink).unwrap();
        assert!(rep.model_dir.join("new-Q8_0.gguf").is_file());
        assert!(!rep.model_dir.join("old-Q4_K_M.gguf").exists());
        assert_eq!(fs::read(rep.model_dir.join("notes.txt")).unwrap(), b"my notes", "the user's file in the folder is never deleted");
    }

    /// A replacement refuses to overwrite a user file whose name the new model also uses; the old
    /// model stays intact and nothing is changed.
    #[test]
    fn a_replacement_refuses_to_overwrite_a_user_file_with_a_new_model_file_name() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::open(d.path().join("library")).unwrap();
        let sink = crate::progress::NullSink;
        let old_src = d.path().join("old/Model");
        write(&old_src.join("old-Q4_K_M.gguf"), b"old model bytes");
        let first = lib.import_folder(&old_src, &sink).unwrap();
        fs::write(first.model_dir.join("new-Q8_0.gguf"), b"the person's own file").unwrap();
        let new_src = d.path().join("new/Model");
        write(&new_src.join("new-Q8_0.gguf"), b"new model bytes");
        let err = lib.import_folder_replacing(&new_src, &sink).unwrap_err();
        assert!(matches!(err, Error::InvalidRequest(_)), "{err}");
        assert_eq!(fs::read(first.model_dir.join("new-Q8_0.gguf")).unwrap(), b"the person's own file");
        assert!(first.model_dir.join("old-Q4_K_M.gguf").is_file(), "the old model was not removed");
        assert!(first.model_dir.join(MANIFEST_FILE).is_file());
    }

    /// A user's ordinary file named like an ancestor component of a new model path (`sub` while
    /// the new model has `sub/tokenizer.json`) must be detected before anything old is touched. The
    /// old code called `symlink_metadata(model_dir/sub/tokenizer.json)`, got NotADirectory, treated
    /// it as absent and later failed after deleting the old record.
    #[test]
    fn a_replacement_refuses_a_user_file_ancestor_and_keeps_the_old_model_usable() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::open(d.path().join("library")).unwrap();
        let sink = crate::progress::NullSink;
        let old_src = d.path().join("old/Model");
        write(&old_src.join("old-Q4_K_M.gguf"), b"old model bytes");
        let first = lib.import_folder(&old_src, &sink).unwrap();
        write(&first.model_dir.join("sub"), b"my plain file named sub");
        let before = tree_snapshot(&first.model_dir);
        let manifest_before = fs::read(first.model_dir.join(MANIFEST_FILE)).unwrap();
        let side_before = fs::read(first.model_dir.join(IMPORT_SIDECAR)).unwrap();

        let new_src = d.path().join("new/Model");
        write(&new_src.join("new-Q4_K_M.gguf"), b"new model bytes");
        write(&new_src.join("sub").join("tokenizer.json"), b"{}");
        // Make sure the scanner really lists the nested file that triggers the ancestor check.
        assert!(lib.import_scan(&new_src).unwrap().candidates[0].files.iter().any(|f| f == "sub/tokenizer.json"));

        let err = lib.import_folder_replacing(&new_src, &sink).unwrap_err();
        assert!(matches!(err, Error::InvalidRequest(_)), "{err}");
        assert!(err.to_string().contains("file where the replacement needs a folder"), "{err}");
        assert_eq!(tree_snapshot(&first.model_dir), before, "old files and the user's `sub` file are byte-for-byte unchanged");
        assert_eq!(fs::read(first.model_dir.join(MANIFEST_FILE)).unwrap(), manifest_before);
        assert_eq!(fs::read(first.model_dir.join(IMPORT_SIDECAR)).unwrap(), side_before);
        assert_eq!(fs::read(first.model_dir.join("sub")).unwrap(), b"my plain file named sub");
        assert_eq!(fs::read(first.model_dir.join("old-Q4_K_M.gguf")).unwrap(), b"old model bytes");
        // It is still a valid usable model row after the refused replacement.
        let plan = lib.model_removal("local/Model@imported", false).unwrap();
        assert!(plan.library_files.iter().any(|f| f.path.ends_with("old-Q4_K_M.gguf")));
        let repo = first.model_dir.parent().unwrap();
        assert!(!fs::read_dir(repo).unwrap().any(|e| e.ok().is_some_and(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.starts_with(".plinth-import-") || n.starts_with(".plinth-import-backup-")
        })), "no stage or backup is left after the refusal");
    }

    #[test]
    fn a_replacement_refuses_a_deeper_ordinary_file_ancestor_before_any_change() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::open(d.path().join("library")).unwrap();
        let sink = crate::progress::NullSink;
        let old_src = d.path().join("old/Model");
        write(&old_src.join("old-Q4_K_M.gguf"), b"old bytes");
        let first = lib.import_folder(&old_src, &sink).unwrap();
        write(&first.model_dir.join("a"), b"file at first level");
        let before = tree_snapshot(&first.model_dir);
        let new_src = d.path().join("new/Model");
        write(&new_src.join("new-Q4_K_M.gguf"), b"new bytes");
        write(&new_src.join("a").join("b").join("c").join("tokenizer.json"), b"{}");
        assert!(lib.import_scan(&new_src).unwrap().candidates[0].files.iter().any(|f| f == "a/b/c/tokenizer.json"));
        let err = lib.import_folder_replacing(&new_src, &sink).unwrap_err();
        assert!(matches!(err, Error::InvalidRequest(_)), "{err}");
        assert!(err.to_string().contains("file where the replacement needs a folder"), "{err}");
        assert_eq!(tree_snapshot(&first.model_dir), before);
    }

    /// A publication interruption after the old record was backed up and even after some new files
    /// were moved must restore the old manifest, links and the user's own files, leaving it usable.
    #[test]
    fn a_replacement_publication_failure_restores_the_old_model_and_user_files() {
        for (fail_after, label) in [(0usize, "before any file"), (1usize, "after one file")] {
            let d = tempfile::tempdir().unwrap();
            let lib = Library::open(d.path().join("library")).unwrap();
            let sink = crate::progress::NullSink;
            let old_src = d.path().join("old/Model");
            write(&old_src.join("old-Q4_K_M.gguf"), b"old bytes");
            let first = lib.import_folder(&old_src, &sink).unwrap();
            write(&first.model_dir.join("notes.txt"), b"my notes");
            write(&first.model_dir.join("subdir").join("keep.bin"), b"my subdir file");
            let before = tree_snapshot(&first.model_dir);
            let new_src = d.path().join("new/Model");
            write(&new_src.join("new1-Q4_K_M.gguf"), b"new one");
            write(&new_src.join("new2-Q8_0.gguf"), b"new two");
            super::fail_replacement_publish_after(fail_after);
            let err = lib.import_folder_replacing(&new_src, &sink).unwrap_err();
            assert!(matches!(err, Error::Internal(_)), "{label}: {err}");
            assert_eq!(tree_snapshot(&first.model_dir), before, "{label}: old model and user files are restored exactly");
            let repo = first.model_dir.parent().unwrap();
            assert!(!fs::read_dir(repo).unwrap().any(|e| e.ok().is_some_and(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                n.starts_with(".plinth-import-") || n.starts_with(".plinth-import-backup-")
            })), "{label}: no stage/backup left");
            // The old model is usable after the failed replacement, and a retry now succeeds.
            let plan = lib.model_removal("local/Model@imported", false).unwrap();
            assert!(plan.library_files.iter().any(|f| f.path.ends_with("old-Q4_K_M.gguf")), "{label}");
            let rep = lib.import_folder_replacing(&new_src, &sink).unwrap();
            assert!(rep.model_dir.join("new1-Q4_K_M.gguf").is_file(), "{label}");
            assert_eq!(fs::read(rep.model_dir.join("notes.txt")).unwrap(), b"my notes", "{label}");
            assert_eq!(fs::read(rep.model_dir.join("subdir").join("keep.bin")).unwrap(), b"my subdir file", "{label}");
        }
    }

    /// A model that starts loading while replacement is staged (or is already running) holds the shared
    /// start lock on its file identity; replacement must refuse and leave the old model intact, and clean
    /// its staged/CAS temporary state.
    #[test]
    fn a_replacement_refuses_while_the_old_model_holds_a_start_lock() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::open(d.path().join("library")).unwrap();
        let sink = crate::progress::NullSink;
        let old_src = d.path().join("old/Model");
        write(&old_src.join("old-Q4_K_M.gguf"), b"old bytes");
        let first = lib.import_folder(&old_src, &sink).unwrap();
        let before = tree_snapshot(&first.model_dir);
        let old_link = first.model_dir.join("old-Q4_K_M.gguf");
        let running = crate::filelock::start_lock(&old_link).unwrap();
        let new_src = d.path().join("new/Model");
        write(&new_src.join("new-Q4_K_M.gguf"), b"new bytes");
        let err = lib.import_folder_replacing(&new_src, &sink).unwrap_err();
        assert!(matches!(err, Error::ModelInUse(_)), "{err}");
        assert_eq!(tree_snapshot(&first.model_dir), before, "old model and its files are untouched while a start holds it");
        let repo = first.model_dir.parent().unwrap();
        assert!(!fs::read_dir(repo).unwrap().any(|e| e.ok().is_some_and(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.starts_with(".plinth-import-") || n.starts_with(".plinth-import-backup-")
        })), "the staged folder and temporary CAS references are cleaned after refusal");
        drop(running);
        let rep = lib.import_folder_replacing(&new_src, &sink).unwrap();
        assert!(rep.model_dir.join("new-Q4_K_M.gguf").is_file());
        assert!(!rep.model_dir.join("old-Q4_K_M.gguf").exists());
    }

    /// A CAS commit failure after old manifest refs were removed must restore the complete old
    /// manifest-to-blob mapping, including blobs shared with another model (which removal_plan's
    /// exclusive blob list omits), so a later deletion of the other model cannot collect them.
    #[test]
    fn a_replacement_commit_failure_restores_references_to_shared_blobs() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::open(d.path().join("library")).unwrap();
        let sink = crate::progress::NullSink;
        let shared = b"same weights shared by two models";
        let old_src = d.path().join("old/Shared");
        write(&old_src.join("weights.gguf"), shared);
        let first = lib.import_folder(&old_src, &sink).unwrap();
        let other_src = d.path().join("other/Other");
        write(&other_src.join("weights.gguf"), shared);
        let other = lib.import_folder(&other_src, &sink).unwrap();
        let shared_hash = sha256_bytes(shared);
        {
            let cas = lib.open_cas().unwrap();
            let entry = cas.entry(&shared_hash).expect("shared blob is indexed");
            assert!(entry.manifests.contains(&first.manifest_id), "{:?}", entry.manifests);
            assert!(entry.manifests.contains(&other.manifest_id), "{:?}", entry.manifests);
        }
        let old_manifest = Variant::load(&first.model_dir.join(MANIFEST_FILE)).unwrap();
        let old_id = old_manifest.id.clone();
        let before = tree_snapshot(&first.model_dir);
        // Fail after all old removes and add_refs but before delete_unreferenced, so every old ref
        // must be restored (including the shared blob's reference).
        let old_ref_ids = lib.removal_ref_ids(&first.model_dir, Some(&old_id));
        super::fail_replacement_commit_after(old_ref_ids.len() + 2);
        let new_src = d.path().join("new/Shared");
        write(&new_src.join("weights.gguf"), b"replacement bytes");
        let err = lib.import_folder_replacing(&new_src, &sink).unwrap_err();
        assert!(err.to_string().contains("injected replacement CAS commit failure"), "{err}");
        assert_eq!(tree_snapshot(&first.model_dir), before, "old model files and manifest are restored");
        {
            let cas = lib.open_cas().unwrap();
            let entry = cas.entry(&shared_hash).expect("shared blob stays indexed");
            assert!(entry.manifests.contains(&old_id), "old model's shared-blob reference is restored: {:?}", entry.manifests);
            assert!(entry.manifests.contains(&other.manifest_id), "{:?}", entry.manifests);
        }
        let repo = first.model_dir.parent().unwrap();
        assert!(!fs::read_dir(repo).unwrap().any(|e| e.ok().is_some_and(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.starts_with(".plinth-import-") || n.starts_with(".plinth-import-backup-")
        })));
        let rep = lib.import_folder_replacing(&new_src, &sink).unwrap();
        assert_eq!(rep.manifest_id, old_id);
        assert!(rep.model_dir.join("weights.gguf").is_file());
    }

    /// A manifest-owned file named like the live settings lock is real model data, not the reusable
    /// lock sidecar: replacement must back it up and publish the new model's version of that file.
    #[test]
    fn a_replacement_can_replace_a_manifest_owned_file_named_like_the_settings_lock() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::open(d.path().join("library")).unwrap();
        let sink = crate::progress::NullSink;
        let old_src = d.path().join("old/LockNamed");
        write(&old_src.join("weights.gguf"), b"old weights");
        write(&old_src.join("plinth.model.json.lock"), b"old user lock-named bytes");
        let first = lib.import_folder(&old_src, &sink).unwrap();
        assert_eq!(fs::read(first.model_dir.join("plinth.model.json.lock")).unwrap(), b"old user lock-named bytes");
        let new_src = d.path().join("new/LockNamed");
        write(&new_src.join("weights.gguf"), b"new weights");
        write(&new_src.join("plinth.model.json.lock"), b"new lock-named model bytes");
        let rep = lib.import_folder_replacing(&new_src, &sink).unwrap();
        assert_eq!(fs::read(rep.model_dir.join("weights.gguf")).unwrap(), b"new weights");
        assert_eq!(fs::read(rep.model_dir.join("plinth.model.json.lock")).unwrap(), b"new lock-named model bytes");
        let repo = rep.model_dir.parent().unwrap();
        let leftovers: Vec<String> = fs::read_dir(repo)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with(".plinth-import-") || n.starts_with(".plinth-import-backup-"))
            .collect();
        assert!(leftovers.is_empty(), "replacement leftovers: {leftovers:?}");
    }

    fn tree_snapshot(root: &Path) -> std::collections::BTreeMap<String, Vec<u8>> {
        fn walk(root: &Path, dir: &Path, out: &mut std::collections::BTreeMap<String, Vec<u8>>) {
            for e in fs::read_dir(dir).unwrap() {
                let e = e.unwrap();
                let p = e.path();
                let meta = fs::symlink_metadata(&p).unwrap();
                if meta.is_dir() {
                    walk(root, &p, out);
                } else {
                    let rel = p.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
                    out.insert(rel, fs::read(&p).unwrap());
                }
            }
        }
        let mut out = std::collections::BTreeMap::new();
        walk(root, root, &mut out);
        out
    }

    /// The same conflict for a model imported by an older Plinth: its message says the source folder was not recorded,
    /// because there is no name to show.
    #[test]
    fn a_conflict_with_a_model_of_an_older_plinth_names_the_missing_record() {
        use plinth_core::msg::HasCode;
        let d = tempfile::tempdir().unwrap();
        let lib = Library::open(d.path().join("library")).unwrap();
        let sink = crate::progress::NullSink;
        let a = d.path().join("A/Model");
        write(&a.join("a.gguf"), b"first");
        let first = lib.import_folder(&a, &sink).unwrap();
        fs::remove_file(first.model_dir.join(IMPORT_SIDECAR)).unwrap();
        let b = d.path().join("B/Model");
        write(&b.join("b.gguf"), b"second");
        let e = lib.import_folder(&b, &sink).unwrap_err();
        assert_eq!(e.coded().code, Code::ImportConflictLegacy, "{e}");
        assert!(e.coded().missing().is_empty(), "missing {:?}", e.coded().missing());
        assert!(e.coded().params.get("source").is_none(), "there is no source folder to name");
        assert!(e.to_string().contains("older Plinth"), "{e}");
        // and the same choice replaces it
        assert!(lib.import_folder_replacing(&b, &sink).is_ok());
    }

    #[cfg(any(windows, unix))]
    fn fix_make_dir_link(link: &Path, target: &Path) -> bool {
        #[cfg(windows)]
        {
            use std::process::Command;
            let win = |p: &Path| p.to_string_lossy().replace('/', "\\");
            Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(win(link))
                .arg(win(target))
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
        #[cfg(not(any(windows, unix)))]
        {
            let _ = (link, target);
            false
        }
    }

    #[cfg(windows)]
    fn fix_remove_dir_link(link: &Path) {
        let _ = std::fs::remove_dir(link);
    }

    #[cfg(unix)]
    fn fix_remove_dir_link(link: &Path) {
        let _ = std::fs::remove_file(link);
    }

    #[cfg(any(windows, unix))]
    fn fix_snapshot_tree(root: &Path) -> std::collections::BTreeMap<String, Vec<u8>> {
        fn walk(root: &Path, dir: &Path, out: &mut std::collections::BTreeMap<String, Vec<u8>>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                if path.is_dir() {
                    walk(root, &path, out);
                } else if path.is_file() {
                    let rel = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
                    out.insert(rel, std::fs::read(&path).unwrap());
                }
            }
        }
        let mut out = std::collections::BTreeMap::new();
        walk(root, root, &mut out);
        out
    }

    #[cfg(windows)]
    struct FixUnreadable {
        _file: std::fs::File,
    }

    #[cfg(windows)]
    fn fix_hold_unreadable(path: &Path) -> FixUnreadable {
        use std::os::windows::fs::OpenOptionsExt;
        FixUnreadable {
            _file: std::fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(path)
                .unwrap(),
        }
    }

    #[cfg(unix)]
    struct FixUnreadable {
        path: PathBuf,
        mode: u32,
    }

    #[cfg(unix)]
    impl Drop for FixUnreadable {
        fn drop(&mut self) {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(self.mode));
        }
    }

    #[cfg(unix)]
    fn fix_hold_unreadable(path: &Path) -> FixUnreadable {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(path).unwrap().permissions().mode();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o000)).unwrap();
        FixUnreadable { path: path.to_path_buf(), mode }
    }

    #[cfg(any(windows, unix))]
    #[test]
    fn replacement_refuses_a_redirected_repository_and_preserves_external_files() {
        let d = tempfile::tempdir().unwrap();
        let sink = crate::progress::NullSink;
        let lib = Library::open(d.path().join("library")).unwrap();
        let old_src = d.path().join("old-source/Model");
        write(&old_src.join("old-Q4_K_M.gguf"), b"old model bytes");
        let old = lib.import_folder(&old_src, &sink).unwrap();
        let repo_dir = old.model_dir.parent().unwrap().to_path_buf();
        let outside = d.path().join("outside-library/Model");
        fs::create_dir_all(outside.parent().unwrap()).unwrap();
        fs::rename(&repo_dir, &outside).unwrap();
        assert!(fix_make_dir_link(&repo_dir, &outside), "this test needs a directory junction/symlink");
        write(&outside.join("imported/sentinel.txt"), b"external sentinel bytes");
        let before = fix_snapshot_tree(&outside);
        let new_src = d.path().join("new-source/Model");
        write(&new_src.join("new-Q8_0.gguf"), b"new model bytes");

        let error = lib.import_folder_replacing(&new_src, &sink).unwrap_err();
        assert!(matches!(error, Error::InvalidRequest(_)), "{error}");
        let message = error.to_string();
        assert!(message.contains("redirected") || message.contains("outside the library"), "{message}");
        assert_eq!(fix_snapshot_tree(&outside), before, "redirected repository and sentinel must be untouched");
        assert!(outside.join("imported/sentinel.txt").is_file());
        assert_eq!(fs::read(&new_src.join("new-Q8_0.gguf")).unwrap(), b"new model bytes");

        // A batch replacement validates every destination before importing any other target.
        let batch_src = d.path().join("batch-source");
        write(&batch_src.join("Model/new-Q8_0.gguf"), b"new model bytes");
        write(&batch_src.join("Other/Q4.gguf"), b"other readable model bytes");
        let batch_error = lib
            .import_selected_replacing(&batch_src, &["local/Other".into(), "local/Model".into()], &sink)
            .unwrap_err();
        assert!(matches!(batch_error, Error::InvalidRequest(_)), "{batch_error}");
        assert_eq!(fix_snapshot_tree(&outside), before, "batch replacement must not touch the redirected repository");
        assert!(!lib.models_dir().join("local/Other").exists(), "no earlier target may be imported before a refused replacement");
        fix_remove_dir_link(&repo_dir);

        // Normal library path still replaces and leaves the source untouched.
        let d2 = tempfile::tempdir().unwrap();
        let lib2 = Library::open(d2.path().join("library")).unwrap();
        let old2_src = d2.path().join("old/Model");
        write(&old2_src.join("old.gguf"), b"old normal");
        lib2.import_folder(&old2_src, &sink).unwrap();
        let new2_src = d2.path().join("new/Model");
        write(&new2_src.join("new.gguf"), b"new normal");
        let replaced = lib2.import_folder_replacing(&new2_src, &sink).unwrap();
        assert!(replaced.model_dir.join("new.gguf").is_file());
        assert!(!replaced.model_dir.join("old.gguf").exists());
        assert_eq!(fs::read(old2_src.join("old.gguf")).unwrap(), b"old normal");
    }

    #[cfg(windows)]
    struct FixJunctionCleanup {
        link: PathBuf,
    }

    #[cfg(windows)]
    impl Drop for FixJunctionCleanup {
        fn drop(&mut self) {
            fix_remove_dir_link(&self.link);
        }
    }

    /// Windows actual runtime scan with a sibling directory junction beside a real second-shard
    /// file. Reuses this module's existing ordinary-permission `fix_make_dir_link` and link-only
    /// `fix_remove_dir_link` helper without changing either or adding a command/dependency; all
    /// fixed synthetic names stay inside one self-created tempdir. Creation failure fails the test
    /// (never skipped/green), the actual scan keeps the real candidate, suppresses the not-listed
    /// hint and does not follow/count the junction, and cleanup removes only the self-created link
    /// while preserving the target and source bytes.
    #[cfg(windows)]
    #[test]
    fn windows_junction_sibling_keeps_real_candidate_suppresses_not_listed_and_is_not_followed() {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        let d = tempfile::tempdir().unwrap();
        let root = d.path();

        // Control: the same real only-second-shard fixture without a junction reports part 1.
        let clean = root.join("Clean");
        write(&clean.join("Model-00002-of-00002.gguf"), b"clean second shard bytes");
        let clean_scan = scan_import(&clean).unwrap();
        assert_eq!(clean_scan.candidates.len(), 1, "one real clean candidate: {clean_scan:?}");
        assert_eq!(clean_scan.candidates[0].id, "local/Clean");
        assert_eq!(
            clean_scan.candidates[0].not_listed_shard_parts,
            Some(StandardSplitNotListed { total: 2, not_listed_parts: vec![1] }),
            "without a junction the only-second-shard scan reports the not-listed part"
        );

        let target = root.join("junction-target");
        let target_dir_file = target.join("Linked-00001-of-00002.gguf");
        let target_file = target.join("Linked-00002-of-00002.gguf");
        write(&target_dir_file, b"junction directory target first");
        write(&target_file, b"junction directory target second");
        let src = root.join("WithJunction");
        let regular = src.join("Model-00002-of-00002.gguf");
        write(&regular, b"regular second shard bytes");
        let link = src.join("linked-target");
        assert!(
            link.starts_with(root) && target.starts_with(root) && target_dir_file.starts_with(root) && target_file.starts_with(root),
            "fixed junction link and target must stay inside the self-created temp root"
        );
        assert!(std::fs::symlink_metadata(&link).is_err(), "fresh temp root has no junction link yet");
        let cleanup = FixJunctionCleanup { link: link.clone() };
        assert!(
            fix_make_dir_link(&link, &target),
            "this test needs a real Windows directory junction; fix_make_dir_link failure must fail, not skip"
        );
        let junction_meta = std::fs::symlink_metadata(&link).expect("the created junction entry must exist");
        assert!(
            junction_meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0,
            "fix_make_dir_link must create a real reparse-point directory junction"
        );
        assert!(link.exists(), "the created junction must resolve to its target directory");
        let target_before = fix_snapshot_tree(&target);

        let scan = scan_import(&src).unwrap();
        assert_eq!(scan.candidates.len(), 1, "the real second-shard file is one existing candidate; the junction target is not scanned: {scan:?}");
        let candidate = &scan.candidates[0];
        assert_eq!(candidate.id, "local/WithJunction");
        assert_eq!(candidate.rel, "");
        assert_eq!(candidate.format, ModelFormat::Gguf);
        assert_eq!(candidate.files, ["Model-00002-of-00002.gguf"]);
        assert_eq!(candidate.file_count, 1);
        assert_eq!(candidate.bytes, b"regular second shard bytes".len() as u64, "only the regular file's bytes are counted");
        assert_eq!(scan.files_scanned, 1, "the junction target is not walked or counted");
        assert_eq!(
            candidate.not_listed_shard_parts,
            None,
            "the skipped junction makes the direct listing incomplete, suppressing the not-listed hint"
        );
        assert!(
            !candidate.files.iter().any(|f| f.contains("linked") || f.contains("Linked")),
            "no junction target name enters the candidate files: {scan:?}"
        );
        assert_eq!(std::fs::read(&regular).unwrap(), b"regular second shard bytes");
        assert_eq!(fix_snapshot_tree(&target), target_before, "scan_import must leave the junction target untouched");
        let after_scan = std::fs::symlink_metadata(&link).expect("scan must not remove or alter the junction entry");
        assert!(
            after_scan.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0,
            "the junction remains a reparse point after scan"
        );

        drop(cleanup);
        assert!(
            std::fs::symlink_metadata(&link).is_err(),
            "cleanup must remove only the self-created junction link"
        );
        assert_eq!(std::fs::read(&regular).unwrap(), b"regular second shard bytes", "cleanup must leave the source file untouched");
        assert_eq!(fix_snapshot_tree(&target), target_before, "cleanup must leave the junction target intact");
    }

    #[cfg(any(windows, unix))]
    #[test]
    fn unreadable_optional_parent_projector_keeps_models_and_refuses_stale_selection() {
        let d = tempfile::tempdir().unwrap();
        let sink = crate::progress::NullSink;
        let src = d.path().join("Collection");
        write(&src.join("Model/Q4.gguf"), b"readable model bytes");
        let projector = src.join("mmproj-F16.gguf");
        write(&projector, b"projector bytes");
        let (readable_scan, models) = scan_import_with_projectors(&src).unwrap();
        assert_eq!(models, 1);
        assert_eq!(readable_scan.candidates.len(), 2);
        let model_id = readable_scan.candidates[0].id.clone();
        let old_projector = readable_scan.candidates[1].id.clone();

        // Seed a library and an existing explicit binding to the old projector id.
        let lib = Library::open(d.path().join("library")).unwrap();
        let imported = lib.import_with_projectors(&src, &[model_id.clone(), old_projector.clone()], false, &sink).unwrap();
        assert_eq!(imported.len(), 2);
        let settings = imported[0].model_dir.join("plinth.model.json");
        let binding = format!(
            "{{\"schema\":1,\"models\":{{\"Q4.gguf\":{{\"mmproj\":{{\"mode\":\"file\",\"file\":\"{}/imported/mmproj-F16.gguf\"}}}}}}}}",
            old_projector
        );
        write(&settings, binding.as_bytes());
        let library_before = fix_snapshot_tree(lib.root());

        let held = fix_hold_unreadable(&projector);
        let (scan, models) = scan_import_with_projectors(&src).unwrap();
        assert_eq!(models, 1, "readable model must survive an unreadable optional projector");
        assert_eq!(scan.ids(), [model_id.clone()]);
        let unavailable = scan.unavailable_projectors.iter().find(|p| p.files == ["mmproj-F16.gguf"]).expect("unavailable projector reason");
        assert!(!unavailable.reason.is_empty());
        let stale = lib
            .import_with_projectors(&src, &[model_id.clone(), old_projector.clone()], true, &sink)
            .unwrap_err();
        assert!(matches!(stale, Error::InvalidRequest(_)), "{stale}");
        let stale_message = stale.to_string();
        assert!(stale_message.contains("optional parent projector") && stale_message.contains("unavailable"), "{stale_message}");
        assert_eq!(fs::read(&settings).unwrap(), binding.as_bytes(), "stale selection must not change the existing binding");

        // With the same unreadable optional projector, importing only the readable model still works.
        let lib2 = Library::open(d.path().join("library-readable")).unwrap();
        let reports = lib2.import_with_projectors(&src, &[model_id.clone()], false, &sink).unwrap();
        assert_eq!(reports.len(), 1);
        assert!(reports[0].model_dir.join("Q4.gguf").is_file());

        drop(held);
        assert_eq!(fix_snapshot_tree(lib.root()), library_before, "stale selection must not import or rebind");
        assert_eq!(fs::read(&projector).unwrap(), b"projector bytes");
    }

    #[cfg(unix)]
    #[test]
    fn unix_trailing_dot_and_space_folder_names_import_refresh_and_remove_verbatim() {
        use std::os::unix::ffi::OsStrExt;
        for name in ["Model v1.", "Model v2 "] {
            let d = tempfile::tempdir().unwrap();
            let sink = crate::progress::NullSink;
            let src = d.path().join("sources").join(name);
            let weight = src.join("Q4.gguf");
            write(&weight, b"weights with a verbatim unix folder name");
            let lib = Library::open(d.path().join("library")).unwrap();
            let first = lib.import_folder(&src, &sink).unwrap();
            assert_eq!(first.manifest_id, format!("local/{name}"));
            assert_eq!(first.model_dir.parent().unwrap().file_name().unwrap().as_bytes(), name.as_bytes());
            assert_eq!(first.source.file_name().unwrap().as_bytes(), name.as_bytes());
            let disk_names: Vec<Vec<u8>> = fs::read_dir(first.model_dir.parent().unwrap().parent().unwrap())
                .unwrap()
                .map(|entry| entry.unwrap().file_name().as_bytes().to_vec())
                .collect();
            assert!(disk_names.iter().any(|disk| disk == name.as_bytes()), "{name}: {disk_names:?}");
            assert_eq!(fs::read(first.model_dir.join("Q4.gguf")).unwrap(), b"weights with a verbatim unix folder name");
            assert_eq!(fs::read(&weight).unwrap(), b"weights with a verbatim unix folder name");

            // Remove the materialized link so refresh must repair it through the same verbatim name.
            fs::remove_file(first.model_dir.join("Q4.gguf")).unwrap();
            let reimported = lib.import_folder(&src, &sink).unwrap();
            assert!(reimported.refreshed, "{name}: unchanged folder must refresh on Unix");
            assert_eq!(reimported.model_dir, first.model_dir);
            assert_eq!(reimported.model_dir.parent().unwrap().file_name().unwrap().as_bytes(), name.as_bytes());
            let side: ImportSidecar = serde_json::from_slice(&fs::read(reimported.model_dir.join(IMPORT_SIDECAR)).unwrap()).unwrap();
            assert_eq!(side.source_folder.file_name().unwrap().as_bytes(), name.as_bytes());
            assert_eq!(fs::read(reimported.model_dir.join("Q4.gguf")).unwrap(), b"weights with a verbatim unix folder name");

            let id = format!("local/{name}@imported");
            let plan = lib.model_removal(&id, false).unwrap();
            assert_eq!(plan.model_dir, reimported.model_dir);
            assert!(!plan.library_files.is_empty(), "{name}");
            let outcome = lib.remove_model(&id, false).unwrap();
            assert_eq!(outcome.plan.model_dir, reimported.model_dir);
            assert!(!reimported.model_dir.exists());
            assert_eq!(fs::read(&weight).unwrap(), b"weights with a verbatim unix folder name");
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_trailing_dot_and_space_folder_names_remain_refused() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::open(d.path().join("library")).unwrap();
        let models = lib.models_dir();
        let local = models.join("local");
        fs::create_dir_all(&local).unwrap();
        assert!(models.is_dir(), "test fixture models root must exist");
        let local_meta = fs::symlink_metadata(&local).unwrap();
        assert!(local_meta.is_dir() && !local_meta.file_type().is_symlink(), "test fixture normal models/local ancestor must exist");
        for name in ["Model v1.", "Model v2 "] {
            let model_dir = lib.model_dir("local", name, "imported").unwrap();
            assert!(!model_dir.exists(), "{name}: fixture must not create an alias target");
            let error = lib.validate_model_folder_path(&model_dir).unwrap_err();
            assert!(matches!(error, Error::InvalidRequest(_)), "{name}: {error}");
            assert_eq!(error.to_string(), format!("invalid request: unsafe model folder name: {name:?}"), "{name}");
            assert!(!model_dir.exists(), "{name}: refusal must not create an alias target");
        }
    }

    #[test]
    fn folder_validation_refuses_empty_parent_and_outside_paths() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::open(d.path().join("library")).unwrap();
        let models = lib.models_dir();
        let error = lib.validate_model_folder_path(&models).unwrap_err();
        assert!(matches!(error, Error::InvalidRequest(_)), "{error}");
        let parent_escape = models.join("..").join("outside").join("imported");
        let error = lib.validate_model_folder_path(&parent_escape).unwrap_err();
        assert!(matches!(error, Error::InvalidRequest(_)), "{error}");
        assert!(error.to_string().contains("unsafe model folder path"), "{error}");
        let outside = d.path().join("outside").join("imported");
        let error = lib.validate_model_folder_path(&outside).unwrap_err();
        assert!(matches!(error, Error::InvalidRequest(_)), "{error}");
        assert!(error.to_string().contains("outside the library"), "{error}");
    }

}

// Importing a chosen model from a folder on another volume, with a linker that never links: its files are hashed
/// and referenced in place, the folder keeps them, and the manifest is the one the scan named.
#[cfg(test)]
mod cross_volume_tests {
    use super::*;
    use crate::progress::CollectSink;

    struct NoLinks;
    impl plinth_core::cas::Linker for NoLinks {
        fn hard_link(&self, _: &Path, _: &Path) -> std::io::Result<()> {
            Err(std::io::Error::from(std::io::ErrorKind::CrossesDevices))
        }
    }

    fn write(p: &Path, bytes: &[u8]) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, bytes).unwrap();
    }

    const FIRST_SHARD: &str = "m-00001-of-00002.gguf";
    const SECOND_SHARD: &str = "m-00002-of-00002.gguf";

    /// A linker that reports the second shard linked but leaves no file behind, or reports the refusal instead
    /// (`silent: false`). Both must abort the sidecar update (issue #277).
    struct FailLast { silent: bool }
    impl plinth_core::cas::Linker for FailLast {
        fn hard_link(&self, from: &Path, to: &Path) -> std::io::Result<()> {
            if to.ends_with(SECOND_SHARD) {
                if self.silent { return Ok(()); }
                return Err(std::io::ErrorKind::CrossesDevices.into());
            }
            fs::hard_link(from, to)
        }
    }

    /// True when the model folder still resolves `name` to the file in `src`, and holds no link of its own for it:
    /// the two things a failed refresh must leave behind. File identity is not enough — a link in the library and its
    /// source are the same inode, so the resolved paths are compared after `fs::canonicalize`, which also tolerates
    /// Windows' 8.3 and junction aliases.
    fn resolves_to_source_in_place(model_dir: &Path, src: &Path, name: &str) -> bool {
        let resolved = folder_files(model_dir);
        let Some(file) = resolved.iter().find(|f| f.path == name) else { return false };
        !model_dir.join(name).exists() && fs::canonicalize(&file.absolute).unwrap() == fs::canonicalize(src.join(name)).unwrap()
    }

    #[test]
    fn a_chosen_model_on_another_volume_is_referenced_in_place_and_the_other_is_untouched() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("elsewhere").join("models");
        write(&src.join("Keep/keep-Q4_K_M.gguf"), b"weights of the kept model");
        write(&src.join("Skip/skip-Q4_K_M.gguf"), b"weights of the other model");
        let lib = Library::open(d.path().join("lib")).unwrap();
        let cas = Cas::open_with_linker(lib.store_dir(), Box::new(NoLinks)).unwrap();
        let sink = CollectSink::default();
        let reports = lib.import_selected_with(cas, &src, &["local/Keep".to_string()], &sink).unwrap();
        assert_eq!(reports.len(), 1, "{reports:?}");
        let rep = &reports[0];
        assert_eq!(rep.manifest_id, "local/Keep");
        assert_eq!(rep.source, strip_verbatim(fs::canonicalize(&src).unwrap()).join("Keep"));
        assert!(rep.files.iter().all(|f| f.placement == ImportPlacement::ReferencedInPlace), "{:?}", rep.files);
        // the sidecar names the file where the user keeps it, and only this model was imported
        let side: ImportSidecar = serde_json::from_slice(&fs::read(rep.model_dir.join(IMPORT_SIDECAR)).unwrap()).unwrap();
        assert_eq!(side.source_folder, strip_verbatim(fs::canonicalize(&src.join("Keep")).unwrap()));
        assert_eq!(side.referenced.len(), 1);
        assert!(side.referenced[0].absolute.ends_with("keep-Q4_K_M.gguf"));
        assert!(!d.path().join("lib").join("models/local/Skip").exists());
        assert_eq!(fs::read(src.join("Keep/keep-Q4_K_M.gguf")).unwrap(), b"weights of the kept model");
    }

    /// Issue #145: a model that is referenced in place (its files are on another volume, so the store holds no blob of
    /// them) is the same model when that folder is picked again. The record is refreshed, nothing is copied into the
    /// store, and the files stay where the person keeps them.
    #[test]
    fn the_same_model_on_another_volume_is_accepted_again_and_stays_referenced() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::open(d.path().join("lib")).unwrap();
        let src = d.path().join("elsewhere").join("Keep");
        write(&src.join("keep-Q4_K_M.gguf"), b"weights on another volume");
        let cas = Cas::open_with_linker(lib.store_dir(), Box::new(NoLinks)).unwrap();
        let first = lib.import_folder_with(cas, &src, &crate::progress::NullSink).unwrap();
        assert_eq!(first.files[0].placement, ImportPlacement::ReferencedInPlace);
        let cas = Cas::open_with_linker(lib.store_dir(), Box::new(NoLinks)).unwrap();
        let again = lib.import_folder_with(cas, &src, &crate::progress::NullSink).unwrap();
        assert!(again.refreshed, "the same files are accepted, never refused");
        assert_eq!(again.files[0].placement, ImportPlacement::ReferencedInPlace, "the files stay where they are");
        assert!(!again.model_dir.join("keep-Q4_K_M.gguf").exists(), "no link is made for a file of another volume");
        let side: ImportSidecar = serde_json::from_slice(&fs::read(again.model_dir.join(IMPORT_SIDECAR)).unwrap()).unwrap();
        assert_eq!(side.referenced.len(), 1);
        assert_eq!(side.source_folder, strip_verbatim(fs::canonicalize(&src).unwrap()));
    }

    #[test]
    fn refresh_materializes_missing_blobs_before_dropping_references() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::open(d.path().join("lib")).unwrap();
        let src = d.path().join("old/Keep");
        let moved = d.path().join("new/Keep");
        let name = "keep-Q4_K_M.gguf";
        write(&src.join(name), b"weights");
        let sink = crate::progress::NullSink;
        let cas = Cas::open_with_linker(lib.store_dir(), Box::new(NoLinks)).unwrap();
        let first = lib.import_folder_with(cas, &src, &sink).unwrap();
        assert_eq!(first.bytes_referenced, 7);
        write(&moved.join(name), b"weights");
        for _ in 0..2 {
            let rep = lib.import_folder(&moved, &sink).unwrap();
            let dest = rep.model_dir.join(name);
            assert!(rep.refreshed);
            assert_eq!(rep.bytes_linked, 7);
            assert!(import_sidecar(&rep.model_dir).unwrap().referenced.is_empty());
            assert_eq!(fs::read(&dest).unwrap(), b"weights");
            assert!(same_file::is_same_file(&dest, moved.join(name)).unwrap());
            assert!(folder_files(&rep.model_dir).iter().any(|f| f.path == name && f.absolute == dest));
        }
    }

    #[test]
    fn refresh_checks_every_shard_before_committing_and_retries_partial_links() {
        const FIRST: &str = "m-00001-of-00002.gguf";
        const LAST: &str = "m-00002-of-00002.gguf";
        let d = tempfile::tempdir().unwrap();
        let lib = Library::open(d.path().join("lib")).unwrap();
        let src = d.path().join("old/Keep");
        let moved = d.path().join("new/Keep");
        for dir in [&src, &moved] {
            write(&dir.join(FIRST), b"first");
            write(&dir.join(LAST), b"last");
        }
        let sink = crate::progress::NullSink;
        let cas = Cas::open_with_linker(lib.store_dir(), Box::new(NoLinks)).unwrap();
        let first = lib.import_folder_with(cas, &src, &sink).unwrap();
        let side = first.model_dir.join(IMPORT_SIDECAR);
        let before = fs::read(&side).unwrap();
        let cas = Cas::open_with_linker(lib.store_dir(), Box::new(FailLast { silent: true })).unwrap();
        assert!(lib.import_folder_with(cas, &moved, &sink).is_err());
        assert_eq!(fs::read(&side).unwrap(), before);
        assert!(!first.model_dir.join(FIRST).exists());
        for name in [FIRST, LAST] {
            assert!(
                resolves_to_source_in_place(&first.model_dir, &src, name),
                "{name} must still resolve to the source file, with no link left in the library"
            );
        }
        let cas = Cas::open_with_linker(lib.store_dir(), Box::new(FailLast { silent: false })).unwrap();
        let mixed = lib.import_folder_with(cas, &moved, &sink).unwrap();
        assert_eq!((mixed.bytes_linked, mixed.bytes_referenced), (5, 4));
        assert!(mixed.files.iter().any(|f| f.path == LAST && f.note.is_some()));
        let refs = import_sidecar(&mixed.model_dir).unwrap().referenced;
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].path, LAST);
        assert_eq!(fs::read(&refs[0].absolute).unwrap(), b"last");
        let retry = lib.import_folder(&moved, &sink).unwrap();
        assert_eq!(retry.bytes_linked, 9);
        assert!(import_sidecar(&retry.model_dir).unwrap().referenced.is_empty());
        for name in [FIRST, LAST] {
            assert_eq!(fs::read(retry.model_dir.join(name)).unwrap(), fs::read(src.join(name)).unwrap());
        }
    }

    /// Issue #277 (F5): refreshing the *same* folder fails after the first shard was already linked. The old sidecar
    /// must keep naming the source file, the failed attempt must leave no link in the library for either shard, and it
    /// must not take the source files or the model record that were there before.
    #[test]
    fn failed_refresh_of_the_same_folder_leaves_the_sidecar_on_the_source_and_no_link() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::open(d.path().join("lib")).unwrap();
        let src = d.path().join("old/Keep");
        write(&src.join(FIRST_SHARD), b"first");
        write(&src.join(SECOND_SHARD), b"last");
        let sink = crate::progress::NullSink;
        let cas = Cas::open_with_linker(lib.store_dir(), Box::new(NoLinks)).unwrap();
        let first = lib.import_folder_with(cas, &src, &sink).unwrap();
        assert!(first.files.iter().all(|f| f.placement == ImportPlacement::ReferencedInPlace), "{:?}", first.files);
        let side = first.model_dir.join(IMPORT_SIDECAR);
        let manifest = first.model_dir.join(MANIFEST_FILE);
        let side_before = fs::read(&side).unwrap();
        let manifest_before = fs::read(&manifest).unwrap();
        // The same folder again: its files match the manifest, so this is a refresh; the linker fails the last shard
        // after the first was linked, before the sidecar is replaced.
        let cas = Cas::open_with_linker(lib.store_dir(), Box::new(FailLast { silent: true })).unwrap();
        assert!(lib.import_folder_with(cas, &src, &sink).is_err(), "a refresh that linked the first shard aborts");
        assert_eq!(fs::read(&side).unwrap(), side_before, "the old sidecar is kept");
        assert_eq!(fs::read(&manifest).unwrap(), manifest_before, "the model record is kept");
        for name in [FIRST_SHARD, SECOND_SHARD] {
            assert!(
                resolves_to_source_in_place(&first.model_dir, &src, name),
                "{name} must still resolve to the source file, with no link left in the library"
            );
            assert!(src.join(name).is_file(), "the source file is untouched: {name}");
        }
    }

    /// A failed refresh rolls back only the links it made: a link an earlier import made stays, and so do the source
    /// files.
    #[test]
    fn a_failed_refresh_keeps_the_link_an_earlier_import_made() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::open(d.path().join("lib")).unwrap();
        let src = d.path().join("old/Keep");
        write(&src.join(FIRST_SHARD), b"first");
        write(&src.join(SECOND_SHARD), b"last");
        let sink = crate::progress::NullSink;
        let first = lib.import_folder(&src, &sink).unwrap();
        assert!(first.files.iter().all(|f| f.placement == ImportPlacement::Hardlinked), "{:?}", first.files);
        let side = first.model_dir.join(IMPORT_SIDECAR);
        let side_before = fs::read(&side).unwrap();
        // The second shard's link is gone; the refresh links it again and fails before the sidecar is replaced.
        fs::remove_file(first.model_dir.join(SECOND_SHARD)).unwrap();
        let cas = Cas::open_with_linker(lib.store_dir(), Box::new(FailLast { silent: true })).unwrap();
        assert!(lib.import_folder_with(cas, &src, &sink).is_err());
        assert_eq!(fs::read(&side).unwrap(), side_before, "the old sidecar is kept");
        let kept = first.model_dir.join(FIRST_SHARD);
        assert!(kept.exists(), "the link made by the earlier import is kept");
        assert!(same_file::is_same_file(&kept, src.join(FIRST_SHARD)).unwrap(), "the kept link still holds the source bytes");
        assert!(!first.model_dir.join(SECOND_SHARD).exists(), "the failed attempt left no link");
        assert!(src.join(FIRST_SHARD).is_file() && src.join(SECOND_SHARD).is_file(), "both source files are untouched");
    }

    /// The check above is a normalized path comparison on purpose: a link in the library and the source file are the
    /// same inode, so file identity cannot see the difference (the masked case F5 reported). Planted the way a broken
    /// rollback would leave one, the check catches it.
    #[test]
    fn a_link_left_in_the_library_is_not_the_source_path() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("old/Keep");
        write(&src.join(FIRST_SHARD), b"first");
        let model_dir = d.path().join("lib/models/local/Keep/imported");
        fs::create_dir_all(&model_dir).unwrap();
        let link = model_dir.join(FIRST_SHARD);
        fs::hard_link(src.join(FIRST_SHARD), &link).unwrap();
        assert!(same_file::is_same_file(&link, src.join(FIRST_SHARD)).unwrap(), "file identity is blind to this");
        assert_ne!(
            fs::canonicalize(&link).unwrap(),
            fs::canonicalize(src.join(FIRST_SHARD)).unwrap(),
            "the normalized path names the library link, not the source file"
        );
        assert!(!resolves_to_source_in_place(&model_dir, &src, FIRST_SHARD), "a link left in the library is not the source path");
    }
}

/// Issue #277 (review): the sidecar is written only after every destination the import recorded was read back. That
/// check looked the files up in the listing `walk_folder_files` returns, which is a display listing: a folder is cut
/// at [`crate::library::FOLDER_MAX_FILES`] and nothing deeper than six levels is looked into. A model the import
/// scanner accepts (up to [`SCAN_MAX_FILES`] files, [`SCAN_MAX_DEPTH`] levels) was therefore refused after its links
/// and manifest had already been written, and every retry failed the same way.
#[cfg(test)]
mod sidecar_verification_tests {
    use super::*;
    use crate::library::{folder_files_reported, FOLDER_MAX_FILES};
    use plinth_core::cas::Linker;

    fn write(p: &Path, bytes: &[u8]) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, bytes).unwrap();
    }

    /// The names of one folder of shards, each with bytes of its own (the store keys files by content).
    fn shard_names(count: usize) -> Vec<String> {
        (1..=count).map(|i| format!("m-{i:05}-of-{count:05}.gguf")).collect()
    }

    /// Every link fails: the model is referenced in place, as on another volume.
    struct NoLinks;
    impl Linker for NoLinks {
        fn hard_link(&self, _: &Path, _: &Path) -> std::io::Result<()> {
            Err(std::io::Error::from(std::io::ErrorKind::CrossesDevices))
        }
    }

    /// Reports one file linked but leaves no file behind, the way a link that silently did not happen looks.
    struct SkipOne {
        name: String,
    }
    impl Linker for SkipOne {
        fn hard_link(&self, from: &Path, to: &Path) -> std::io::Result<()> {
            if to.file_name().map(|n| n.to_string_lossy() == self.name).unwrap_or(false) {
                return Ok(());
            }
            fs::hard_link(from, to)
        }
    }

    /// The check reads each destination itself and keeps the boundaries it had when it looked them up in a listing: a
    /// recorded path may not leave the folder it belongs to, only a file of the library counts as a link, and a file
    /// that stays where the person keeps it must not also be a file of the library.
    #[test]
    fn the_check_reads_each_destination_itself_and_keeps_its_boundaries() {
        let d = tempfile::tempdir().unwrap();
        let model_dir = d.path().join("lib/models/local/Keep/imported");
        let src = d.path().join("Keep");
        write(&model_dir.join("kept.gguf"), b"weights");
        write(&model_dir.join("sub/kept.txt"), b"sub");
        write(&src.join("far.gguf"), b"elsewhere");
        fs::create_dir_all(model_dir.join("folder.gguf")).unwrap();
        write(&d.path().join("outside.gguf"), b"outside");
        let target = ImportTarget { dir: src.clone(), repo: "Keep".into(), id: "local/Keep".into(), files: Vec::new(), folder: "Keep".into(), projector_only: false };
        let entry = |path: &str, placement: ImportPlacement| ImportedFile {
            path: path.to_string(),
            size: 0,
            sha256: "0".repeat(64),
            role: guess_role(path),
            placement,
            source_link_count: None,
            store_blob: None,
            materialized: None,
            note: None,
        };
        let refuse = |files: Vec<ImportedFile>, why: &str| {
            let err = write_sidecar(&model_dir, &target, &files).unwrap_err();
            assert!(!model_dir.join(IMPORT_SIDECAR).exists(), "{why}: no record is written for a set that does not check out");
            err
        };
        // a link that is not there, and a name that is a folder in the library
        refuse(vec![entry("gone.gguf", ImportPlacement::Hardlinked)], "a link that is not there");
        refuse(vec![entry("folder.gguf", ImportPlacement::Hardlinked)], "a folder is not a file of the model");
        // a path that leaves the library folder, and one that leaves the source folder
        refuse(vec![entry("../outside.gguf", ImportPlacement::Hardlinked)], "a link may not be read outside the library");
        refuse(vec![entry("../outside.gguf", ImportPlacement::ReferencedInPlace)], "a reference may not be read outside the source folder");
        // a file that stays where the person keeps it must not also be a file of the library
        let err = refuse(vec![entry("kept.gguf", ImportPlacement::ReferencedInPlace)], "a referenced file is not also a library file");
        assert!(matches!(err, Error::Core(CoreError::DestinationExists { .. })), "{err}");
        // a file whose bytes are not the ones the manifest recorded
        let mut wrong = entry("kept.gguf", ImportPlacement::Hardlinked);
        wrong.size = 99;
        refuse(vec![wrong], "the size the manifest records must match");

        // the set that checks out: one link in the library, one file that stays where the person keeps it
        let mut linked = entry("kept.gguf", ImportPlacement::Hardlinked);
        linked.size = 7;
        let mut sub = entry("sub/kept.txt", ImportPlacement::Hardlinked);
        sub.size = 3;
        let mut referenced = entry("far.gguf", ImportPlacement::ReferencedInPlace);
        referenced.size = 9;
        write_sidecar(&model_dir, &target, &[linked, sub, referenced]).unwrap();
        let side = import_sidecar(&model_dir).unwrap();
        assert_eq!(side.referenced.len(), 1);
        assert_eq!(side.referenced[0].path, "far.gguf");
        assert_eq!(fs::read(&side.referenced[0].absolute).unwrap(), b"elsewhere");
    }

    /// A folder of more files than the display listing keeps is imported whole: every recorded destination is read
    /// back where the import put it, not looked up in a listing that was cut.
    #[test]
    fn a_folder_larger_than_the_listing_cap_is_imported_whole() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::open(d.path().join("lib")).unwrap();
        let src = d.path().join("Many");
        let names = shard_names(FOLDER_MAX_FILES + 1);
        for (i, name) in names.iter().enumerate() {
            write(&src.join(name), format!("shard {i} of the model").as_bytes());
        }
        let rep = lib.import_folder(&src, &crate::progress::NullSink).unwrap();
        assert_eq!(rep.files.len(), names.len());
        assert!(rep.files.iter().all(|f| f.placement == ImportPlacement::Hardlinked), "one folder on the library's own volume is linked");
        assert!(import_sidecar(&rep.model_dir).unwrap().referenced.is_empty());
        for name in &names {
            assert_eq!(
                fs::read(rep.model_dir.join(name)).unwrap(),
                fs::read(src.join(name)).unwrap(),
                "{name} is readable in the library"
            );
        }
        // The listing the check used to trust really is cut here: it keeps the cap and names the folder it cut.
        let (listed, caps) = folder_files_reported(&rep.model_dir);
        assert_eq!(listed.len(), FOLDER_MAX_FILES, "the display listing keeps {} entries", FOLDER_MAX_FILES);
        assert_eq!(caps.len(), 1, "the folder over the cap is reported: {caps:?}");
        assert_eq!(caps[0].listed, FOLDER_MAX_FILES);
    }

    /// A file deeper than the display listing walks is importable (the scan goes to [`SCAN_MAX_DEPTH`]), so it is
    /// imported and verified like any other.
    #[test]
    fn a_file_deeper_than_the_listing_walks_is_imported_whole() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::open(d.path().join("lib")).unwrap();
        let src = d.path().join("Deep");
        write(&src.join("deep-Q4_K_M.gguf"), b"weights of the deep model");
        // seven folders below the model folder: one level deeper than the display listing looks
        let deep = (0..7).fold(src.clone(), |p, i| p.join(format!("level{i}")));
        write(&deep.join("notes.txt"), b"notes kept with the model");
        let rel = "level0/level1/level2/level3/level4/level5/level6/notes.txt";
        assert!(scan_import(&src).unwrap().candidates[0].files.iter().any(|f| f == rel), "the scan takes the file");
        let rep = lib.import_folder(&src, &crate::progress::NullSink).unwrap();
        assert_eq!(rep.files.len(), 2);
        assert_eq!(fs::read(rep.model_dir.join(rel)).unwrap(), b"notes kept with the model");
        assert!(import_sidecar(&rep.model_dir).unwrap().referenced.is_empty());
        assert!(
            !folder_files(&rep.model_dir).iter().any(|f| f.path == rel),
            "the display listing does not reach it, which is why the check cannot rely on it"
        );
    }

    /// A destination that really is missing still fails the import, and it fails the way it must: the old references
    /// stay, the links this attempt made are gone, and the source files are untouched. The retry then succeeds.
    #[test]
    fn a_destination_that_is_really_missing_still_fails_and_keeps_the_sources() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::open(d.path().join("lib")).unwrap();
        let src = d.path().join("Many");
        let names = shard_names(FOLDER_MAX_FILES + 1);
        for (i, name) in names.iter().enumerate() {
            write(&src.join(name), format!("shard {i} of the model").as_bytes());
        }
        let sink = crate::progress::NullSink;
        // On another volume first: every file stays where the person keeps it and the sidecar names it.
        let cas = Cas::open_with_linker(lib.store_dir(), Box::new(NoLinks)).unwrap();
        let first = lib.import_folder_with(cas, &src, &sink).unwrap();
        assert!(first.files.iter().all(|f| f.placement == ImportPlacement::ReferencedInPlace));
        let side = first.model_dir.join(IMPORT_SIDECAR);
        let manifest = first.model_dir.join(MANIFEST_FILE);
        let side_before = fs::read(&side).unwrap();
        let manifest_before = fs::read(&manifest).unwrap();
        // The same folder again is a refresh; the linker reports the last shard linked and leaves nothing there.
        let missing = names.last().unwrap().clone();
        let cas = Cas::open_with_linker(lib.store_dir(), Box::new(SkipOne { name: missing.clone() })).unwrap();
        let err = lib.import_folder_with(cas, &src, &sink).unwrap_err();
        assert!(err.to_string().contains(&missing), "the failure names the file that is not there: {err}");
        assert_eq!(fs::read(&side).unwrap(), side_before, "the old references are kept");
        assert_eq!(fs::read(&manifest).unwrap(), manifest_before, "the model record is kept");
        for name in &names {
            assert!(!first.model_dir.join(name).exists(), "{name} left no link in the library");
            assert!(src.join(name).is_file(), "the source file is untouched: {name}");
        }
        // The retry, with links that really land, imports the whole folder.
        let retry = lib.import_folder(&src, &sink).unwrap();
        assert!(retry.refreshed);
        assert_eq!(retry.files.len(), names.len());
        assert!(import_sidecar(&retry.model_dir).unwrap().referenced.is_empty());
        for name in &names {
            assert_eq!(fs::read(retry.model_dir.join(name)).unwrap(), fs::read(src.join(name)).unwrap(), "{name}");
        }
    }
}

#[cfg(test)]
mod single_group_not_listed_tests {
    use super::*;

    fn listing(rel: &str, names: &[&str], complete: bool) -> (String, Vec<String>, bool) {
        (rel.to_string(), names.iter().map(|s| (*s).to_string()).collect(), complete)
    }

    #[test]
    fn single_incomplete_group_reports_only_not_listed_part_numbers() {
        let root = not_listed_shard_parts_by_rel(&[listing("", &["Model-00001-of-00002.gguf"], true)]);
        assert_eq!(root.get("").map(|x| (x.total, x.not_listed_parts.clone())), Some((2, vec![2])));

        let middle = not_listed_shard_parts_by_rel(&[listing(
            "",
            &["Model-00001-of-00003.gguf", "Model-00003-of-00003.gguf", "config.json"],
            true,
        )]);
        assert_eq!(middle.get("").map(|x| (x.total, x.not_listed_parts.clone())), Some((3, vec![2])));

        let complete = not_listed_shard_parts_by_rel(&[listing("", &["Model-00001-of-00002.gguf", "Model-00002-of-00002.gguf"], true)]);
        assert!(complete.is_empty(), "complete group needs no not-listed hint");
    }

    #[test]
    fn only_second_or_only_first_shard_is_reported_without_fabricating_other_parts() {
        let second_only = not_listed_shard_parts_by_rel(&[listing("Model", &["Model-00002-of-00002.gguf"], true)]);
        assert_eq!(second_only.get("Model").map(|x| (x.total, x.not_listed_parts.clone())), Some((2, vec![1])));

        let first_only = not_listed_shard_parts_by_rel(&[listing("Model", &["Model-00001-of-00002.gguf"], true)]);
        assert_eq!(first_only.get("Model").map(|x| (x.total, x.not_listed_parts.clone())), Some((2, vec![2])));

        let none = not_listed_shard_parts_by_rel(&[listing("Model", &[], true)]);
        assert!(none.is_empty(), "no directory files yields no fake evidence");
    }

    #[test]
    fn unknown_truncated_and_cross_directory_listings_suppress_all_hints() {
        let unknown = not_listed_shard_parts_by_rel(&[
            listing("root", &["Model-00001-of-00002.gguf"], false),
            listing("other", &["Other-00001-of-00002.gguf"], true),
        ]);
        assert!(unknown.is_empty());

        let mut over = vec!["Model-00001-of-00002.gguf".to_string()];
        over.extend((0..STANDARD_SPLIT_MAX_DIRECT_FILES).map(|i| format!("note-{i}.txt")));
        let truncated = not_listed_shard_parts_by_rel(&[("root".into(), over, true)]);
        assert!(truncated.is_empty());

        let cross = not_listed_shard_parts_by_rel(&[
            listing("a", &["Model-00001-of-00002.gguf"], true),
            listing("b", &["Model-00002-of-00002.gguf"], true),
        ]);
        assert!(cross.is_empty(), "same base across directories must not hint");

        let independent = not_listed_shard_parts_by_rel(&[
            listing("a", &["Alpha-00001-of-00002.gguf"], true),
            listing("b", &["Beta-00001-of-00003.gguf"], true),
        ]);
        assert_eq!(independent.len(), 2);
        assert_eq!(independent.get("a").map(|x| x.not_listed_parts.clone()), Some(vec![2]));
        assert_eq!(independent.get("b").map(|x| x.not_listed_parts.clone()), Some(vec![2, 3]));
    }

    #[test]
    fn ambiguous_malformed_and_oversized_counts_suppress_hints() {
        for names in [
            vec!["Alpha-00001-of-00002.gguf", "Beta-00001-of-00002.gguf"],
            vec!["Model-00001-of-00002.gguf", "Model-00001-of-00002-2.gguf"],
            vec!["Model-00001-of-00002.gguf", "model-00002-of-00002.gguf"],
            vec!["Model-00001-of-00002.gguf", "Model-00001-of-00003.gguf"],
            vec!["Model-00001-of-00002.gguf", "Model-+0002-of-00002.gguf"],
            vec!["Model-00001-of-00002.gguf", "mmproj-F16.gguf"],
            vec!["Model-00001-of-00002.gguf", "other.safetensors"],
            vec!["Model-00001-of-00002.gguf", "dir/Model-00002-of-00002.gguf"],
            vec!["Model-00001-of-00001.gguf"],
            vec!["Model-00001-of-00006.gguf"],
            vec!["Model-00001-of-00065.gguf"],
        ] {
            let got = not_listed_shard_parts_by_rel(&[("root".into(), names.iter().map(|s| s.to_string()).collect(), true)]);
            assert!(got.is_empty(), "unsafe/ambiguous names must suppress: {names:?}");
        }
        let long_base = format!("{}-00001-of-00002.gguf", "A".repeat(STANDARD_SPLIT_MAX_BASE + 1));
        let got = not_listed_shard_parts_by_rel(&[("root".into(), vec![long_base], true)]);
        assert!(got.is_empty(), "base over bound suppresses");
    }

    #[test]
    fn import_candidate_field_is_optional_and_old_json_deserializes_with_none() {
        let old = serde_json::json!({
            "rel": "", "folder": "M", "id": "local/M", "format": "gguf", "family": "",
            "files": [], "file_count": 0, "bytes": 0, "warnings": []
        });
        let parsed: ImportCandidate = serde_json::from_value(old).expect("old candidate JSON remains readable");
        assert_eq!(parsed.not_listed_shard_parts, None);

        let with = ImportCandidate {
            rel: String::new(), folder: "M".into(), id: "local/M".into(), format: ModelFormat::Gguf,
            family: String::new(), files: vec!["Model-00001-of-00002.gguf".into()], file_count: 1,
            bytes: 1, warnings: Vec::new(),
            not_listed_shard_parts: Some(StandardSplitNotListed { total: 2, not_listed_parts: vec![2] }),
        };
        let v = serde_json::to_value(&with).unwrap();
        assert_eq!(v["not_listed_shard_parts"], serde_json::json!({"total": 2, "not_listed_parts": [2]}));
        let mut without = with.clone();
        without.not_listed_shard_parts = None;
        let v2 = serde_json::to_value(&without).unwrap();
        assert!(v2.get("not_listed_shard_parts").is_none());
    }
}

/// Regression coverage for repeated local imports (issue #652), using synthetic bytes in throw-away folders.
#[cfg(test)]
mod issue_652_tests {
    use super::*;
    use crate::progress::NullSink;

    fn write_model(root: &Path, name: &str, payload: &[u8]) {
        let dir = root.join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("weights.gguf"), payload).unwrap();
    }

    #[test]
    fn issue_652_refresh_backfills_a_destination_digest_after_the_verifying_full_read() {
        crate::filelock::test_hooks::use_throwaway_lock_dir();
        let temp = tempfile::tempdir().unwrap();
        let payload = vec![0x5a; 256 * 1024 + 17];
        let seed = temp.path().join("seed-source").join("Seed").join("seed.gguf");
        let src = temp.path().join("source").join("Model");
        let source = src.join("synthetic-Q4_K_M.gguf");
        fs::create_dir_all(seed.parent().unwrap()).unwrap();
        fs::create_dir_all(&src).unwrap();
        fs::write(&seed, &payload).unwrap();
        fs::write(&source, &payload).unwrap();

        let lib = Library::open(temp.path().join("library")).unwrap();
        lib.import_folder(seed.parent().unwrap(), &NullSink).unwrap();
        let first = lib.import_folder(&src, &NullSink).unwrap();
        assert_eq!(first.files[0].placement, ImportPlacement::AlreadyInStore);
        let sha256 = first.files[0].sha256.clone();
        let destination = first.model_dir.join("synthetic-Q4_K_M.gguf");
        let recorded_source = first.source.join("synthetic-Q4_K_M.gguf");
        assert_eq!(digests::recorded(lib.root(), &recorded_source).as_deref(), Some(sha256.as_str()));
        assert_eq!(digests::recorded(lib.root(), &destination), None, "the fixture needs a destination cache miss");

        // The miss forces a complete destination read. Once its SHA-256 matches the manifest,
        // that verified digest must be recorded or every later refresh repeats the complete read.
        let second = lib.import_folder(&src, &NullSink).unwrap();
        assert!(second.refreshed);
        assert_eq!(second.files[0].sha256, sha256);
        assert_eq!(
            digests::recorded(lib.root(), &destination).as_deref(),
            Some(sha256.as_str()),
            "the matching full destination read was not backfilled",
        );

        let third = lib.import_folder(&src, &NullSink).unwrap();
        assert!(third.refreshed);
        assert_eq!(third.files[0].sha256, sha256);
        assert_eq!(fs::read(source).unwrap(), payload);
    }

    #[test]
    fn issue_652_adding_two_models_does_not_rehash_unchanged_files_on_the_next_import_of_the_same_13() {
        crate::filelock::test_hooks::use_throwaway_lock_dir();
        let temp = tempfile::tempdir().unwrap();
        let payloads: Vec<Vec<u8>> = (0..13u8)
            .map(|i| {
                let mut bytes = vec![i; 64 * 1024 + usize::from(i) * 13 + 1];
                bytes[..4].copy_from_slice(&u32::from(i).to_le_bytes());
                bytes
            })
            .collect();
        let model_name = |i: usize| format!("model-{i:02}");
        let model_id = |i: usize| format!("local/{}", model_name(i));

        // Seed the throw-away store with the first 11 payloads under another synthetic model, so the
        // first import of the 11 model files takes the natural "already in store" path: their
        // destinations are linked but get no digest record yet.
        let seed_dir = temp.path().join("seed").join("Seed");
        fs::create_dir_all(&seed_dir).unwrap();
        fs::write(seed_dir.join("seed-00.gguf"), &payloads[0]).unwrap();
        for (i, payload) in payloads.iter().enumerate().take(11).skip(1) {
            fs::write(seed_dir.join(format!("seed-{i:02}.bin")), payload).unwrap();
        }
        let lib = Library::open(temp.path().join("library")).unwrap();
        lib.import_folder(&seed_dir, &NullSink).unwrap();

        let root = temp.path().join("source").join("collection");
        for i in 0..11 {
            write_model(&root, &model_name(i), &payloads[i]);
        }
        let scan = lib.import_scan(&root).unwrap();
        assert_eq!(scan.candidates.len(), 11);
        let first = lib.import_selected(&root, &scan.ids(), &NullSink).unwrap();
        assert_eq!(first.len(), 11);
        assert!(first.iter().all(|r| r.files.len() == 1 && r.files[0].placement == ImportPlacement::AlreadyInStore));
        let old_sources: Vec<_> = first.iter().map(|r| r.source.join("weights.gguf")).collect();
        let old_destinations: Vec<_> = first.iter().map(|r| r.model_dir.join("weights.gguf")).collect();
        for dest in &old_destinations {
            assert_eq!(digests::recorded(lib.root(), dest), None, "fixture: the destination has no digest record yet");
            plinth_core::hash::test_hooks::reset_file_hashes(dest);
        }
        for source in &old_sources {
            plinth_core::hash::test_hooks::reset_file_hashes(source);
        }

        // Add two models and import all 13. The old destinations had no record, so this pass fully
        // hashes each once and must keep the digests it verified.
        for i in 11..13 {
            write_model(&root, &model_name(i), &payloads[i]);
        }
        let scan = lib.import_scan(&root).unwrap();
        assert_eq!(scan.candidates.len(), 13);
        let grown = lib.import_selected(&root, &scan.ids(), &NullSink).unwrap();
        assert_eq!(grown.len(), 13);
        assert_eq!(grown.iter().filter(|r| r.refreshed).count(), 11);
        for (i, report) in grown.iter().enumerate() {
            assert_eq!(report.manifest_id, model_id(i));
        }
        for i in 0..11 {
            assert_eq!(
                plinth_core::hash::test_hooks::file_hashes(&old_destinations[i]),
                1,
                "the first pass after the missing record must fully verify model-{i:02} once",
            );
            assert_eq!(plinth_core::hash::test_hooks::file_hashes(&old_sources[i]), 0, "the source digest was already recorded");
        }
        let sources: Vec<_> = grown.iter().map(|r| r.source.join("weights.gguf")).collect();
        let destinations: Vec<_> = grown.iter().map(|r| r.model_dir.join("weights.gguf")).collect();

        // Import the same 13 again: every destination now has a valid record, so no unchanged file is read in full.
        for path in sources.iter().chain(destinations.iter()) {
            plinth_core::hash::test_hooks::reset_file_hashes(path);
        }
        let scan = lib.import_scan(&root).unwrap();
        assert_eq!(scan.candidates.len(), 13);
        let again = lib.import_selected(&root, &scan.ids(), &NullSink).unwrap();
        assert_eq!(again.len(), 13);
        assert!(again.iter().all(|r| r.refreshed));
        for (i, path) in destinations.iter().enumerate() {
            assert_eq!(
                plinth_core::hash::test_hooks::file_hashes(path),
                0,
                "unchanged destination {i} was fully read again on the second import of the same 13",
            );
        }
        for path in &sources {
            assert_eq!(plinth_core::hash::test_hooks::file_hashes(path), 0, "unchanged source {} was fully read again", path.display());
        }
        for (i, report) in grown.iter().enumerate() {
            assert_eq!(
                digests::recorded(lib.root(), &destinations[i]).as_deref(),
                Some(report.files[0].sha256.as_str()),
                "the verified destination digest for model-{i:02} was not recorded",
            );
        }
        for (i, payload) in payloads.iter().enumerate() {
            assert_eq!(&fs::read(&sources[i]).unwrap(), payload);
            assert_eq!(&fs::read(&destinations[i]).unwrap(), payload);
        }
    }

    #[test]
    fn issue_652_refresh_does_not_backfill_a_mismatching_destination() {
        crate::filelock::test_hooks::use_throwaway_lock_dir();
        let temp = tempfile::tempdir().unwrap();
        let payload = vec![0x5a; 256 * 1024 + 17];
        let seed = temp.path().join("seed-source").join("Seed").join("seed.gguf");
        let src = temp.path().join("source").join("Model");
        fs::create_dir_all(seed.parent().unwrap()).unwrap();
        fs::create_dir_all(&src).unwrap();
        fs::write(&seed, &payload).unwrap();
        fs::write(src.join("synthetic-Q4_K_M.gguf"), &payload).unwrap();

        let lib = Library::open(temp.path().join("library")).unwrap();
        lib.import_folder(seed.parent().unwrap(), &NullSink).unwrap();
        let first = lib.import_folder(&src, &NullSink).unwrap();
        assert_eq!(first.files[0].placement, ImportPlacement::AlreadyInStore);
        let destination = first.model_dir.join("synthetic-Q4_K_M.gguf");
        assert_eq!(digests::recorded(lib.root(), &destination), None);

        // This synthetic destination is a hard link to the throw-away CAS blob. Changing it does not
        // touch any real data; its digest now differs from the target manifest and must not be cached.
        fs::write(&destination, vec![0x6b; payload.len()]).unwrap();
        let error = lib.import_folder(&src, &NullSink).unwrap_err();
        assert!(matches!(error, Error::Core(CoreError::DestinationExists { .. })));
        assert_eq!(digests::recorded(lib.root(), &destination), None);
    }

    #[test]
    fn issue_652_a_changed_or_replaced_destination_is_still_fully_verified() {
        crate::filelock::test_hooks::use_throwaway_lock_dir();
        let temp = tempfile::tempdir().unwrap();
        let payload = vec![0x5a; 128 * 1024 + 17];
        let src = temp.path().join("source").join("Model");
        fs::create_dir_all(&src).unwrap();
        let source = src.join("synthetic-Q4_K_M.gguf");
        fs::write(&source, &payload).unwrap();
        let lib = Library::open(temp.path().join("library")).unwrap();
        let first = lib.import_folder(&src, &NullSink).unwrap();
        let destination = first.model_dir.join("synthetic-Q4_K_M.gguf");
        let original_time = fs::metadata(&destination).unwrap().modified().unwrap();
        assert!(digests::recorded(lib.root(), &destination).is_some());

        // Break the hard link with a different file of the same size: the stale record no longer
        // covers this version, so refresh must read it in full and refuse it.
        fs::remove_file(&destination).unwrap();
        fs::write(&destination, vec![0x6b; payload.len()]).unwrap();
        fs::File::options()
            .write(true)
            .open(&destination)
            .unwrap()
            .set_modified(original_time + std::time::Duration::from_secs(5))
            .unwrap();
        assert_eq!(digests::recorded(lib.root(), &destination), None);
        plinth_core::hash::test_hooks::reset_file_hashes(&destination);
        let error = lib.import_folder(&src, &NullSink).unwrap_err();
        assert!(matches!(error, Error::Core(CoreError::DestinationExists { .. })));
        assert_eq!(plinth_core::hash::test_hooks::file_hashes(&destination), 1, "a changed destination must be fully hashed");
        assert_eq!(digests::recorded(lib.root(), &destination), None);

        // A replacement with the same size and the old modification time is still another file; the
        // recorded file identity no longer matches, so it is verified in full too.
        let other = temp.path().join("replacement.gguf");
        fs::write(&other, vec![0x6c; payload.len()]).unwrap();
        fs::File::options().write(true).open(&other).unwrap().set_modified(original_time).unwrap();
        fs::rename(&other, &destination).unwrap();
        assert_eq!(digests::recorded(lib.root(), &destination), None);
        plinth_core::hash::test_hooks::reset_file_hashes(&destination);
        let error = lib.import_folder(&src, &NullSink).unwrap_err();
        assert!(matches!(error, Error::Core(CoreError::DestinationExists { .. })));
        assert_eq!(plinth_core::hash::test_hooks::file_hashes(&destination), 1, "a replaced destination must be fully hashed");
        assert_eq!(digests::recorded(lib.root(), &destination), None);

        // A resized replacement is refused without trusting the old record.
        fs::write(&destination, vec![0x6d; payload.len() - 1]).unwrap();
        assert_eq!(digests::recorded(lib.root(), &destination), None);
        let error = lib.import_folder(&src, &NullSink).unwrap_err();
        assert!(matches!(error, Error::Core(CoreError::DestinationExists { .. })));
        assert_eq!(digests::recorded(lib.root(), &destination), None);
        assert_eq!(fs::read(&source).unwrap(), payload);
    }

    #[test]
    fn issue_652_a_version_changed_after_the_full_read_is_not_backfilled() {
        crate::filelock::test_hooks::use_throwaway_lock_dir();
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("library");
        let file = temp.path().join("destination.gguf");
        let payload = vec![0x5a; 256 * 1024 + 17];
        fs::write(&file, &payload).unwrap();
        let before = digests::stat(&file).unwrap();
        let modified = fs::metadata(&file).unwrap().modified().unwrap();
        let (hash, _) = plinth_core::hash::sha256_file(&file).unwrap();

        // Keep the size unchanged but make the post-read version unambiguously different.
        fs::write(&file, vec![0x6b; payload.len()]).unwrap();
        fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(modified + std::time::Duration::from_secs(2))
            .unwrap();
        assert_ne!(digests::stat(&file), Some(before));
        assert!(digests::record_at(&root, &file, &hash, digests::Origin::Import, before).is_err());
        assert_eq!(digests::recorded(&root, &file), None);
        assert!(!digests::cache_path(&root).exists());
    }
    fn write_fixture_file(p: &Path, bytes: &[u8]) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, bytes).unwrap();
    }

    /// Regression for issue #803: a replacement with nested new folders must remove the empty
    /// nested staging directories it leaves behind; no hidden `.plinth-import-*` entry may stay.
    #[test]
    fn replacement_cleans_empty_nested_stage_directories() {
        crate::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let lib = Library::open(d.path().join("library")).unwrap();
        let sink = crate::progress::NullSink;
        let old_src = d.path().join("old/Model");
        write_fixture_file(&old_src.join("old-Q4_K_M.gguf"), b"old bytes");
        let first = lib.import_folder(&old_src, &sink).unwrap();

        let new_src = d.path().join("new/Model");
        write_fixture_file(&new_src.join("new-Q8_0.gguf"), b"new bytes");
        write_fixture_file(&new_src.join("sub/deeper/tokenizer.json"), b"{}");
        let rep = lib.import_folder_replacing(&new_src, &sink).unwrap();
        assert!(rep.model_dir.join("new-Q8_0.gguf").is_file());
        assert!(rep.model_dir.join("sub/deeper/tokenizer.json").is_file());

        let repo = first.model_dir.parent().unwrap();
        let leftovers: Vec<String> = fs::read_dir(repo)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with(".plinth-import-"))
            .collect();
        assert!(leftovers.is_empty(), "empty nested staging directories are cleaned after success: {leftovers:?}");
    }

    /// Regression for issue #803: a process that dies halfway through a replacement leaves the old
    /// manifest and weights in the hidden backup and an empty nested staging folder. The next open
    /// must discover that state, restore the old model and its user files, and clean the staging
    /// folders without losing user content.
    #[test]
    fn a_simulated_crash_mid_replacement_is_recovered_on_next_open() {
        crate::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("library");
        let lib = Library::open(&root).unwrap();
        let sink = crate::progress::NullSink;
        let old_src = d.path().join("old/Model");
        write_fixture_file(&old_src.join("old-Q4_K_M.gguf"), b"old model bytes");
        let first = lib.import_folder(&old_src, &sink).unwrap();
        let manifest_before = fs::read(first.model_dir.join(MANIFEST_FILE)).unwrap();
        let sidecar_before = fs::read(first.model_dir.join(IMPORT_SIDECAR)).unwrap();
        write_fixture_file(&first.model_dir.join("notes.txt"), b"my notes");
        write_fixture_file(&first.model_dir.join("subdir").join("keep.bin"), b"my subdir file");

        // Simulate the old protocol's crash after the backup moved the old record and weight, before
        // any new file was published. The hidden backup and a nested empty staging folder remain.
        let repo = first.model_dir.parent().unwrap();
        let backup = repo.join(".plinth-import-backup-crashsim");
        fs::create_dir_all(&backup).unwrap();
        for rel in [MANIFEST_FILE, IMPORT_SIDECAR, "old-Q4_K_M.gguf"] {
            let from = first.model_dir.join(rel);
            let to = backup.join(rel);
            if let Some(parent) = to.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::rename(from, to).unwrap();
        }
        fs::create_dir_all(repo.join(".plinth-import-crashsim").join("nested/empty")).unwrap();
        drop(lib);

        let reopened = Library::open(&root).unwrap();
        assert_eq!(fs::read(first.model_dir.join(MANIFEST_FILE)).unwrap(), manifest_before, "old manifest restored");
        assert_eq!(fs::read(first.model_dir.join(IMPORT_SIDECAR)).unwrap(), sidecar_before, "old sidecar restored");
        assert_eq!(fs::read(first.model_dir.join("old-Q4_K_M.gguf")).unwrap(), b"old model bytes", "old weight restored");
        assert_eq!(fs::read(first.model_dir.join("notes.txt")).unwrap(), b"my notes", "user file preserved");
        assert_eq!(fs::read(first.model_dir.join("subdir").join("keep.bin")).unwrap(), b"my subdir file", "user nested file preserved");
        let leftovers: Vec<String> = fs::read_dir(repo)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with(".plinth-import-"))
            .collect();
        assert!(leftovers.is_empty(), "hidden backup and empty nested staging are cleaned: {leftovers:?}");
        let plan = reopened.model_removal("local/Model@imported", false).unwrap();
        assert!(plan.library_files.iter().any(|f| f.path.ends_with("old-Q4_K_M.gguf")));
    }

}


#[cfg(test)]
mod replacement_recovery_tests {
    use super::*;
    use crate::progress::NullSink;
    use std::collections::BTreeMap;
    use std::panic::AssertUnwindSafe;

    fn write_file(path: &Path, bytes: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    fn snapshot(root: &Path) -> BTreeMap<String, Vec<u8>> {
        fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
            let mut entries: Vec<_> = fs::read_dir(dir).unwrap().flatten().collect();
            entries.sort_by_key(|e| e.file_name());
            for entry in entries {
                let path = entry.path();
                let meta = fs::symlink_metadata(&path).unwrap();
                if meta.is_dir() {
                    walk(root, &path, out);
                } else {
                    let rel = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
                    out.insert(rel, fs::read(&path).unwrap());
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(root, root, &mut out);
        out
    }

    fn hidden_leftovers(repo: &Path) -> Vec<String> {
        fs::read_dir(repo)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with(".plinth-import-"))
            .collect()
    }

    fn crash<F: FnOnce() -> Result<ImportReport>>(f: F) {
        let result = std::panic::catch_unwind(AssertUnwindSafe(f));
        assert!(result.is_err(), "the crash test point must abort the import");
    }

    fn old_new_fixture(d: &Path, new_nested: bool) -> (Library, std::path::PathBuf, std::path::PathBuf, ImportReport) {
        let root = d.join("library");
        let lib = Library::open(&root).unwrap();
        let old_src = d.join("old/Model");
        write_file(&old_src.join("old-Q4_K_M.gguf"), b"old model bytes");
        write_file(&old_src.join("old-tokenizer.json"), br#"{"old":true}"#);
        write_file(&old_src.join("oldsub/config.json"), br#"{"oldcfg":true}"#);
        let first = lib.import_folder(&old_src, &NullSink).unwrap();
        write_file(&first.model_dir.join("notes.txt"), b"my notes");
        write_file(&first.model_dir.join("sub").join("keep.bin"), b"my subdir file");
        let new_src = d.join("new/Model");
        write_file(&new_src.join("new-Q8_0.gguf"), b"new model bytes");
        if new_nested {
            write_file(&new_src.join("nested/deeper/tokenizer.json"), br#"{"new":true}"#);
        } else {
            write_file(&new_src.join("new-tokenizer.json"), br#"{"new":true}"#);
        }
        (lib, root, new_src, first)
    }

    fn new_source_hashes() -> Vec<String> {
        vec![sha256_bytes(b"new model bytes"), sha256_bytes(br#"{"new":true}"#)]
    }

    #[test]
    fn crash_after_staging_rolls_back_old_model_and_cleans_temp_cas() {
        crate::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let (lib, root, new_src, first) = old_new_fixture(d.path(), true);
        let before = snapshot(&first.model_dir);
        let repo = first.model_dir.parent().unwrap().to_path_buf();
        let manifest_id = first.manifest_id.clone();
        simulate_replacement_crash_at(ReplacementCrashPoint::Staged);
        crash(|| lib.import_folder_replacing(&new_src, &NullSink));
        assert!(!hidden_leftovers(&repo).is_empty(), "the crashed transaction is on disk before recovery");
        drop(lib);

        let reopened = Library::open(&root).unwrap();
        assert_eq!(snapshot(&first.model_dir), before, "the old model and user files are restored exactly");
        assert!(hidden_leftovers(&repo).is_empty(), "transaction, stage and lock are cleaned: {:?}", hidden_leftovers(&repo));
        let cas = reopened.open_cas().unwrap();
        assert!(!cas
            .index()
            .blobs
            .values()
            .any(|entry| entry.manifests.iter().any(|m| m.starts_with("__plinth_importing__"))));
        for hash in new_source_hashes() {
            assert!(cas.entry(&hash).is_none(), "the unreferenced staged blob {hash} is cleaned");
        }
        let plan = reopened.model_removal(&format!("{manifest_id}@imported"), false).unwrap();
        assert!(plan.library_files.iter().any(|f| f.path.ends_with("old-Q4_K_M.gguf")));
    }

    #[test]
    fn crash_during_backup_or_publication_rolls_back_old_model_and_user_files() {
        for point in [
            ReplacementCrashPoint::BackingUp(1),
            ReplacementCrashPoint::BackedUp,
            ReplacementCrashPoint::Publishing(0),
            ReplacementCrashPoint::Publishing(1),
        ] {
            crate::filelock::test_hooks::use_throwaway_lock_dir();
            let d = tempfile::tempdir().unwrap();
            let (lib, root, new_src, first) = old_new_fixture(d.path(), true);
            let before = snapshot(&first.model_dir);
            let repo = first.model_dir.parent().unwrap().to_path_buf();
            let manifest_dir = first.model_dir.clone();
            simulate_replacement_crash_at(point);
            crash(|| lib.import_folder_replacing(&new_src, &NullSink));
            drop(lib);

            let reopened = Library::open(&root).unwrap();
            assert_eq!(snapshot(&manifest_dir), before, "{point:?}: old model and user files restored");
            assert!(hidden_leftovers(&repo).is_empty(), "{point:?}: leftovers {:?}", hidden_leftovers(&repo));
            let plan = reopened.model_removal("local/Model@imported", false).unwrap();
            assert!(plan.library_files.iter().any(|f| f.path.ends_with("old-Q4_K_M.gguf")), "{point:?}");
        }
    }

    #[test]
    fn crash_at_each_commit_step_completes_consistent_new_model_on_open() {
        for (label, step_from_start, extra) in [
            ("before any CAS step", 0usize, 0usize),
            ("after first old remove", 1usize, 0usize),
            ("after add refs", 0usize, 1usize),
            ("after temp remove", 0usize, 2usize),
        ] {
            crate::filelock::test_hooks::use_throwaway_lock_dir();
            let d = tempfile::tempdir().unwrap();
            let (lib, root, new_src, first) = old_new_fixture(d.path(), true);
            let repo = first.model_dir.parent().unwrap().to_path_buf();
            let old_hash = sha256_bytes(b"old model bytes");
            let old_ref_ids = lib.removal_ref_ids(&first.model_dir, Some("local/Model"));
            let step = if step_from_start > 0 {
                step_from_start
            } else if extra == 0 {
                0
            } else {
                old_ref_ids.len() + extra
            };
            simulate_replacement_crash_at(ReplacementCrashPoint::Committing(step));
            crash(|| lib.import_folder_replacing(&new_src, &NullSink));
            drop(lib);

            let reopened = Library::open(&root).unwrap();
            let model = first.model_dir.clone();
            assert_eq!(fs::read(model.join("new-Q8_0.gguf")).unwrap(), b"new model bytes", "{label}");
            assert_eq!(fs::read(model.join("nested").join("deeper").join("tokenizer.json")).unwrap(), br#"{"new":true}"#, "{label}");
            assert!(!model.join("old-Q4_K_M.gguf").exists(), "{label}");
            assert_eq!(fs::read(model.join("notes.txt")).unwrap(), b"my notes", "{label}: user file kept");
            assert_eq!(fs::read(model.join("sub").join("keep.bin")).unwrap(), b"my subdir file", "{label}");
            assert!(hidden_leftovers(&repo).is_empty(), "{label}: leftovers {:?}", hidden_leftovers(&repo));
            let cas = reopened.open_cas().unwrap();
            assert!(!cas
                .index()
                .blobs
                .values()
                .any(|entry| entry.manifests.iter().any(|m| m.starts_with("__plinth_importing__"))), "{label}");
            for hash in new_source_hashes() {
                let entry = cas.entry(&hash).expect("new blob stays indexed");
                assert!(entry.manifests.contains("local/Model"), "{label}: {hash} refs {:?}", entry.manifests);
            }
            assert!(cas.entry(&old_hash).is_none_or(|entry| entry.manifests.is_empty()), "{label}: old exclusive blob collected");
            assert!(!cas.entry(&old_hash).is_some_and(|entry| old_ref_ids.iter().any(|id| entry.manifests.contains(id))), "{label}: old refs removed");
        }
    }

    #[test]
    fn crash_during_commit_rolls_back_when_the_new_model_identity_is_incomplete() {
        for case in ["removed", "modified_same_size"] {
            crate::filelock::test_hooks::use_throwaway_lock_dir();
            let d = tempfile::tempdir().unwrap();
            let (lib, root, new_src, first) = old_new_fixture(d.path(), true);
            let before = snapshot(&first.model_dir);
            let repo = first.model_dir.parent().unwrap().to_path_buf();
            let model = first.model_dir.clone();
            simulate_replacement_crash_at(ReplacementCrashPoint::Committing(0));
            crash(|| lib.import_folder_replacing(&new_src, &NullSink));
            drop(lib);
            // A crash-damaged or missing new file makes the new model identity unverifiable; recovery
            // must not commit it. The same-size in-place change keeps the file identity but must still
            // fail the recorded SHA-256 check.
            let weight = model.join("new-Q8_0.gguf");
            match case {
                "removed" => fs::remove_file(&weight).unwrap(),
                "modified_same_size" => {
                    let mut changed = b"new model bytes".to_vec();
                    changed[8] = b'X';
                    fs::write(&weight, changed).unwrap();
                }
                _ => unreachable!(),
            }

            match case {
                "removed" => {
                    let reopened = Library::open(&root).unwrap();
                    assert_eq!(snapshot(&model), before, "{case}: old model and user files restored after failed new identity check");
                    assert!(hidden_leftovers(&repo).is_empty(), "{case}: leftovers {:?}", hidden_leftovers(&repo));
                    let cas = reopened.open_cas().unwrap();
                    let old_hash = sha256_bytes(b"old model bytes");
                    assert!(cas.entry(&old_hash).is_some_and(|entry| entry.manifests.contains("local/Model")), "{case}: old refs restored");
                    for hash in new_source_hashes() {
                        assert!(cas.entry(&hash).is_none(), "{case}: unreferenced new blob {hash} cleaned");
                    }
                }
                "modified_same_size" => {
                    let error = Library::open(&root).expect_err("a damaged new materialized file must not commit");
                    assert!(error.to_string().contains("keeping"), "{error}");
                    let tx = repo
                        .read_dir()
                        .unwrap()
                        .flatten()
                        .map(|entry| entry.path())
                        .find(|path| path.is_dir() && path.file_name().is_some_and(|name| name.to_string_lossy().starts_with(".plinth-import-tx-")))
                        .expect("transaction kept for inspection");
                    assert!(tx.join(REPLACE_BACKUP_NAME).join("old-Q4_K_M.gguf").is_file(), "old model backup preserved");
                    assert_eq!(fs::read(model.join("notes.txt")).unwrap(), b"my notes");
                }
                _ => unreachable!(),
            }
        }
    }

    #[test]
    fn crash_after_commit_cleans_backup_and_old_blobs_on_open() {
        crate::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let (lib, root, new_src, first) = old_new_fixture(d.path(), true);
        let repo = first.model_dir.parent().unwrap().to_path_buf();
        let model = first.model_dir.clone();
        simulate_replacement_crash_at(ReplacementCrashPoint::Committed);
        crash(|| lib.import_folder_replacing(&new_src, &NullSink));
        assert!(!hidden_leftovers(&repo).is_empty(), "committed transaction waits for cleanup before recovery");
        drop(lib);

        let reopened = Library::open(&root).unwrap();
        assert_eq!(fs::read(model.join("new-Q8_0.gguf")).unwrap(), b"new model bytes");
        assert_eq!(fs::read(model.join("notes.txt")).unwrap(), b"my notes");
        assert!(!model.join("old-Q4_K_M.gguf").exists());
        assert!(hidden_leftovers(&repo).is_empty(), "leftovers {:?}", hidden_leftovers(&repo));
        let cas = reopened.open_cas().unwrap();
        let old_hash = sha256_bytes(b"old model bytes");
        assert!(cas.entry(&old_hash).is_none(), "old exclusive blob is garbage-collected during committed cleanup");
        for hash in new_source_hashes() {
            assert!(cas.entry(&hash).is_some_and(|entry| entry.manifests.contains("local/Model")));
        }
    }

    #[test]
    fn startup_cleanup_preserves_non_empty_user_content_under_import_prefix() {
        crate::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("library");
        let lib = Library::open(&root).unwrap();
        let repo = root.join("models").join("local").join("Model");
        let keep = repo.join(".plinth-import-usercontent");
        fs::create_dir_all(keep.join("empty/deeper/leaf")).unwrap();
        write_file(&keep.join("keep/user.txt"), b"user content");
        drop(lib);

        let _reopened = Library::open(&root).unwrap();
        assert_eq!(fs::read(keep.join("keep").join("user.txt")).unwrap(), b"user content", "non-empty user content is preserved");
        assert!(!keep.join("empty").exists(), "empty nested directories under the prefix are cleaned");
    }
    #[test]
    fn legacy_crash_after_full_publication_before_commit_rolls_back_old_model() {
        crate::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("library");
        let lib = Library::open(&root).unwrap();
        let old_src = d.path().join("old/Model");
        write_file(&old_src.join("old-Q4_K_M.gguf"), b"old model bytes");
        write_file(&old_src.join("old-tokenizer.json"), br#"{"old":true}"#);
        let first = lib.import_folder(&old_src, &NullSink).unwrap();
        write_file(&first.model_dir.join("notes.txt"), b"my notes");
        write_file(&first.model_dir.join("subdir").join("keep.bin"), b"my subdir file");
        let before = snapshot(&first.model_dir);
        let repo = first.model_dir.parent().unwrap().to_path_buf();

        // Build the new model snapshot in a separate temporary library, then arrange it as the old
        // protocol would leave it after publication and before the CAS commit: old files in the
        // hidden backup, complete new files in the model folder, empty nested stage left over, and
        // the CAS index still pointing at the old manifest.
        let new_root = d.path().join("library-new");
        let new_lib = Library::open(&new_root).unwrap();
        let new_src = d.path().join("new/Model");
        write_file(&new_src.join("new-Q8_0.gguf"), b"new model bytes");
        write_file(&new_src.join("nested/deeper/tokenizer.json"), br#"{"new":true}"#);
        let new_rep = new_lib.import_folder(&new_src, &NullSink).unwrap();
        let new_tree = snapshot(&new_rep.model_dir);
        drop(new_lib);

        let backup = repo.join(".plinth-import-backup-legacyfull");
        let mut old_paths = vec![MANIFEST_FILE.to_string(), IMPORT_SIDECAR.to_string(), "old-Q4_K_M.gguf".to_string(), "old-tokenizer.json".to_string()];
        old_paths.sort();
        for rel in old_paths {
            let from = first.model_dir.join(&rel);
            let to = backup.join(&rel);
            fs::create_dir_all(to.parent().unwrap()).unwrap();
            if from.exists() {
                fs::rename(from, to).unwrap();
            }
        }
        for (rel, bytes) in &new_tree {
            write_file(&first.model_dir.join(rel), bytes);
        }
        fs::create_dir_all(repo.join(".plinth-import-legacyfull").join("nested/empty")).unwrap();
        drop(lib);

        let reopened = Library::open(&root).unwrap();
        assert_eq!(snapshot(&first.model_dir), before, "old model and user files restored from legacy backup");
        assert!(hidden_leftovers(&repo).is_empty(), "leftovers {:?}", hidden_leftovers(&repo));
        let cas = reopened.open_cas().unwrap();
        let old_hash = sha256_bytes(b"old model bytes");
        assert!(cas.entry(&old_hash).is_some_and(|entry| entry.manifests.contains("local/Model")), "old CAS refs restored");
        for hash in new_source_hashes() {
            assert!(cas.entry(&hash).is_none(), "new blob from the unpublished legacy stage is not referenced in this library");
        }
    }

    #[test]
    fn recovery_refuses_to_restore_a_backup_whose_old_file_identity_does_not_match() {
        crate::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let (lib, root, new_src, first) = old_new_fixture(d.path(), true);
        let repo = first.model_dir.parent().unwrap().to_path_buf();
        simulate_replacement_crash_at(ReplacementCrashPoint::Publishing(1));
        crash(|| lib.import_folder_replacing(&new_src, &NullSink));
        drop(lib);

        // Replace one old file in the hidden backup with another file of the same size: its file
        // identity no longer matches the identity recorded before the backup move.
        let tx_dir = fs::read_dir(&repo)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .find(|p| {
                p.is_dir() && p.file_name().is_some_and(|n| {
                    let name = n.to_string_lossy();
                    name.starts_with(".plinth-import-tx-") && !name.ends_with(".lock")
                })
            })
            .expect("transaction directory");
        let backup_file = tx_dir.join("backup").join("old-Q4_K_M.gguf");
        assert!(backup_file.is_file());
        // Create the replacement while the original still exists so it gets a different file
        // identity even on filesystems that reuse a freed inode immediately.
        let replacement = tx_dir.join("backup").join("replacement-for-identity-test.tmp");
        fs::write(&replacement, b"old model Xytes").unwrap();
        fs::remove_file(&backup_file).unwrap();
        fs::rename(&replacement, &backup_file).unwrap();

        let err = Library::open(&root).expect_err("recovery must refuse an old backup file with another identity");
        assert!(err.to_string().contains("old model identity"), "{err}");
        assert!(backup_file.is_file(), "the backup is kept for inspection instead of being deleted");
        assert!(repo.read_dir().unwrap().flatten().any(|e| {
            e.path().is_dir() && e.file_name().to_string_lossy().starts_with(".plinth-import-tx-")
        }));
    }

    #[test]
    fn recovery_defers_while_a_published_model_file_is_in_use_then_recovers() {
        crate::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let (lib, root, new_src, first) = old_new_fixture(d.path(), true);
        let before = snapshot(&first.model_dir);
        let repo = first.model_dir.parent().unwrap().to_path_buf();
        let model = first.model_dir.clone();
        simulate_replacement_crash_at(ReplacementCrashPoint::Publishing(1));
        crash(|| lib.import_folder_replacing(&new_src, &NullSink));
        drop(lib);

        let tx_dir = fs::read_dir(&repo)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .find(|p| {
                p.is_dir() && p.file_name().is_some_and(|n| {
                    let name = n.to_string_lossy();
                    name.starts_with(".plinth-import-tx-") && !name.ends_with(".lock")
                })
            })
            .expect("transaction directory");
        let journal: ReplacementJournal = serde_json::from_slice(&fs::read(tx_dir.join(REPLACE_JOURNAL_FILE)).unwrap()).unwrap();
        let published = journal
            .new_files
            .iter()
            .filter_map(|file| inside(&model, &file.path))
            .find(|path| crate::path_safe::is_plain_file(path))
            .expect("one published new file exists");
        let running = crate::filelock::start_lock(&published).expect("a surviving process holds a shared start lock");
        let deferred = Library::open(&root).unwrap();
        assert!(replacement_plain_dir(&tx_dir), "recovery must defer while the published model file is in use");
        assert!(replacement_plain_dir(&tx_dir.join(REPLACE_BACKUP_NAME)), "the old backup is kept while recovery is deferred");
        assert_eq!(fs::read(model.join("notes.txt")).unwrap(), b"my notes");
        drop(deferred);
        drop(running);

        let recovered = Library::open(&root).unwrap();
        assert_eq!(snapshot(&model), before, "after the user stops the model, recovery restores the old model");
        assert!(hidden_leftovers(&repo).is_empty(), "leftovers {:?}", hidden_leftovers(&repo));
        let plan = recovered.model_removal("local/Model@imported", false).unwrap();
        assert!(plan.library_files.iter().any(|f| f.path.ends_with("old-Q4_K_M.gguf")));
    }

    #[test]
    fn recovery_defers_while_the_model_settings_lock_is_held_then_recovers() {
        crate::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let (lib, root, new_src, first) = old_new_fixture(d.path(), true);
        let before = snapshot(&first.model_dir);
        let repo = first.model_dir.parent().unwrap().to_path_buf();
        let model = first.model_dir.clone();
        simulate_replacement_crash_at(ReplacementCrashPoint::BackedUp);
        crash(|| lib.import_folder_replacing(&new_src, &NullSink));
        drop(lib);
        let held = settings_lock::FolderSettingsLock::acquire_existing(&model).expect("hold the model settings lock");
        let deferred = Library::open(&root).unwrap();
        assert!(fs::read_dir(&repo).unwrap().flatten().any(|e| {
            e.path().is_dir() && e.file_name().to_string_lossy().starts_with(".plinth-import-tx-")
        }), "recovery defers instead of racing model settings saves");
        drop(deferred);
        drop(held);
        let recovered = Library::open(&root).unwrap();
        assert_eq!(snapshot(&model), before, "the old model is restored after the settings lock is released");
        assert!(hidden_leftovers(&repo).is_empty(), "leftovers {:?}", hidden_leftovers(&repo));
        let plan = recovered.model_removal("local/Model@imported", false).unwrap();
        assert!(plan.library_files.iter().any(|f| f.path.ends_with("old-Q4_K_M.gguf")));
    }

    #[test]
    fn committed_recovery_repairs_final_cas_references_before_cleanup() {
        crate::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let (lib, root, new_src, first) = old_new_fixture(d.path(), true);
        let repo = first.model_dir.parent().unwrap().to_path_buf();
        simulate_replacement_crash_at(ReplacementCrashPoint::Committed);
        crash(|| lib.import_folder_replacing(&new_src, &NullSink));
        drop(lib);

        // Simulate a lost last CAS index rename: the journal is Committed, but the index still has
        // the old reference under local/Model and none of the new blob references.
        let old_hash = sha256_bytes(b"old model bytes");
        {
            let mut cas = Cas::open(root.join("store")).unwrap();
            for hash in new_source_hashes() {
                cas.remove_refs("local/Model", [hash.as_str()]).unwrap();
            }
            cas.add_refs("local/Model", [old_hash.as_str()]).unwrap();
        }
        let reopened = Library::open(&root).unwrap();
        assert!(hidden_leftovers(&repo).is_empty(), "leftovers {:?}", hidden_leftovers(&repo));
        let cas = reopened.open_cas().unwrap();
        for hash in new_source_hashes() {
            assert!(cas.entry(&hash).is_some_and(|entry| entry.manifests.contains("local/Model")), "new ref restored for {hash}");
        }
        assert!(cas.entry(&old_hash).is_none(), "old exclusive blob is collected after the repaired commit");
        assert_eq!(fs::read(first.model_dir.join("new-Q8_0.gguf")).unwrap(), b"new model bytes");
    }

    #[test]
    fn committed_cleanup_keeps_unknown_files_placed_in_the_backup() {
        crate::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let (lib, root, new_src, first) = old_new_fixture(d.path(), true);
        let repo = first.model_dir.parent().unwrap().to_path_buf();
        let model = first.model_dir.clone();
        simulate_replacement_crash_at(ReplacementCrashPoint::Committed);
        crash(|| lib.import_folder_replacing(&new_src, &NullSink));
        drop(lib);
        let tx_dir = fs::read_dir(&repo)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .find(|p| p.is_dir() && p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(".plinth-import-tx-")))
            .expect("transaction directory");
        let backup_note = tx_dir.join(REPLACE_BACKUP_NAME).join("user-note.txt");
        write_file(&backup_note, b"my backup note");

        let reopened = Library::open(&root).unwrap();
        assert!(model.join("new-Q8_0.gguf").is_file());
        assert!(!repo.read_dir().unwrap().flatten().any(|entry| {
            let path = entry.path();
            path.is_dir() && entry.file_name().to_string_lossy().starts_with(".plinth-import-tx-")
        }), "the non-empty transaction folder is retired out of the recovery prefix");
        let kept = fs::read_dir(&repo)
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .find(|path| path.is_dir() && path.file_name().is_some_and(|name| name.to_string_lossy().starts_with(".plinth-import-kept-")))
            .expect("preserved leftovers under the kept prefix");
        let kept_note = kept.join(REPLACE_BACKUP_NAME).join("user-note.txt");
        assert_eq!(fs::read(&kept_note).unwrap(), b"my backup note", "unknown backup content is preserved");
        assert!(!kept.join(REPLACE_BACKUP_NAME).join("old-Q4_K_M.gguf").exists(), "recognized old backup files are removed");
        drop(reopened);
        let again = Library::open(&root).unwrap();
        assert_eq!(fs::read(&kept_note).unwrap(), b"my backup note", "later opens keep the preserved content without error");
        again.import_folder_replacing(&new_src, &NullSink).expect("retired leftovers do not block later mutations");
    }

    #[cfg(unix)]
    #[test]
    fn recovery_refuses_to_follow_a_nested_symlink_below_the_model_folder() {
        crate::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let (lib, root, new_src, first) = old_new_fixture(d.path(), true);
        let repo = first.model_dir.parent().unwrap().to_path_buf();
        simulate_replacement_crash_at(ReplacementCrashPoint::BackedUp);
        crash(|| lib.import_folder_replacing(&new_src, &NullSink));
        drop(lib);
        let outside = d.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        let outside_file = outside.join("config.json");
        fs::write(&outside_file, b"outside user data").unwrap();
        let link = first.model_dir.join("oldsub");
        std::os::unix::fs::symlink(&outside, &link).unwrap();

        let err = Library::open(&root).expect_err("recovery must refuse a nested symlink path");
        assert!(err.to_string().contains("link") || err.to_string().contains("unsafe"), "{err}");
        assert_eq!(fs::read(&outside_file).unwrap(), b"outside user data", "nothing outside the library is deleted or restored through the link");
        assert!(repo.read_dir().unwrap().flatten().any(|e| {
            e.path().is_dir() && e.file_name().to_string_lossy().starts_with(".plinth-import-tx-")
        }), "the transaction backup stays for inspection");
    }

    #[test]
    fn legacy_committed_cleanup_preserves_unknown_backup_content() {
        crate::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("library");
        let lib = Library::open(&root).unwrap();
        let old_src = d.path().join("old/Model");
        write_file(&old_src.join("old-Q4_K_M.gguf"), b"old model bytes");
        write_file(&old_src.join("old-tokenizer.json"), br#"{"old":true}"#);
        let first = lib.import_folder(&old_src, &NullSink).unwrap();
        let repo = first.model_dir.parent().unwrap().to_path_buf();

        let new_root = d.path().join("library-new");
        let new_lib = Library::open(&new_root).unwrap();
        let new_src = d.path().join("new/Model");
        write_file(&new_src.join("new-Q8_0.gguf"), b"new model bytes");
        write_file(&new_src.join("nested/deeper/tokenizer.json"), br#"{"new":true}"#);
        let new_rep = new_lib.import_folder(&new_src, &NullSink).unwrap();
        let new_tree = snapshot(&new_rep.model_dir);
        drop(new_lib);

        let backup = repo.join(".plinth-import-backup-legacycommit");
        for rel in ["plinth.manifest.json", "plinth.import.json", "old-Q4_K_M.gguf", "old-tokenizer.json"] {
            let from = first.model_dir.join(rel);
            let to = backup.join(rel);
            if from.exists() {
                fs::create_dir_all(to.parent().unwrap()).unwrap();
                fs::rename(from, to).unwrap();
            }
        }
        write_file(&backup.join("user-note.txt"), b"my legacy backup note");
        for (rel, bytes) in &new_tree {
            write_file(&first.model_dir.join(rel), bytes);
        }
        {
            let mut cas = lib.open_cas().unwrap();
            for id in lib.removal_ref_ids(&first.model_dir, Some("local/Model")) {
                cas.remove_manifest(&id).unwrap();
            }
            for rel in ["new-Q8_0.gguf", "nested/deeper/tokenizer.json"] {
                let opts = ImportOptions { copy: CopyPolicy::forbid(), expect_sha256: None, manifest: Some("local/Model".into()) };
                cas.import(&new_src.join(rel), &opts).unwrap();
            }
        }
        drop(lib);

        let reopened = Library::open(&root).unwrap();
        assert_eq!(fs::read(first.model_dir.join("new-Q8_0.gguf")).unwrap(), b"new model bytes");
        let kept = fs::read_dir(&repo)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .find(|p| p.is_dir() && p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(".plinth-import-kept-")))
            .expect("legacy backup moved out of the backup prefix");
        assert_eq!(fs::read(kept.join("user-note.txt")).unwrap(), b"my legacy backup note", "unknown content preserved");
        assert!(!kept.join("old-Q4_K_M.gguf").exists(), "recognized old backup files removed");
        assert!(!backup.exists(), "legacy backup folder is gone");
        drop(reopened);
        let _again = Library::open(&root).unwrap();
        assert_eq!(fs::read(kept.join("user-note.txt")).unwrap(), b"my legacy backup note", "later opens keep the note");
    }

    #[test]
    fn pending_recovery_runs_before_the_next_replacement_or_refuses_while_in_use() {
        crate::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let (lib, root, new_src, first) = old_new_fixture(d.path(), true);
        let repo = first.model_dir.parent().unwrap().to_path_buf();
        let model = first.model_dir.clone();
        simulate_replacement_crash_at(ReplacementCrashPoint::Publishing(1));
        crash(|| lib.import_folder_replacing(&new_src, &NullSink));
        drop(lib);
        let tx_dir = fs::read_dir(&repo)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .find(|p| p.is_dir() && p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(".plinth-import-tx-")))
            .expect("transaction directory");
        let journal: ReplacementJournal = serde_json::from_slice(&fs::read(tx_dir.join(REPLACE_JOURNAL_FILE)).unwrap()).unwrap();
        let published = journal
            .new_files
            .iter()
            .filter_map(|file| inside(&model, &file.path))
            .find(|path| crate::path_safe::is_plain_file(path))
            .expect("one published new file exists");
        let running = crate::filelock::start_lock(&published).unwrap();
        let pending = Library::open(&root).unwrap();
        let refused = pending.import_folder_replacing(&new_src, &NullSink).unwrap_err();
        assert!(matches!(refused, Error::ModelInUse(_)), "the next replacement is refused while recovery is blocked: {refused}");
        assert!(replacement_plain_dir(&tx_dir), "the pending transaction stays intact");
        drop(running);

        let rep = pending.import_folder_replacing(&new_src, &NullSink).unwrap();
        assert!(rep.model_dir.join("new-Q8_0.gguf").is_file());
        assert!(rep.model_dir.join("nested/deeper/tokenizer.json").is_file());
        assert_eq!(fs::read(rep.model_dir.join("notes.txt")).unwrap(), b"my notes");
        assert_eq!(fs::read(rep.model_dir.join("sub").join("keep.bin")).unwrap(), b"my subdir file");
        assert!(hidden_leftovers(&repo).is_empty(), "leftovers {:?}", hidden_leftovers(&repo));
    }

    #[test]
    fn pending_recovery_runs_before_removal_or_refuses_while_in_use() {
        crate::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let (lib, root, new_src, first) = old_new_fixture(d.path(), true);
        let repo = first.model_dir.parent().unwrap().to_path_buf();
        let model = first.model_dir.clone();
        simulate_replacement_crash_at(ReplacementCrashPoint::BackedUp);
        crash(|| lib.import_folder_replacing(&new_src, &NullSink));
        drop(lib);
        let tx_dir = fs::read_dir(&repo)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .find(|p| p.is_dir() && p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(".plinth-import-tx-")))
            .expect("transaction directory");
        let old_weight = tx_dir.join(REPLACE_BACKUP_NAME).join("old-Q4_K_M.gguf");
        let running = crate::filelock::start_lock(&old_weight).unwrap();
        let pending = Library::open(&root).unwrap();
        let refused = pending.remove_model("local/Model@imported", false).unwrap_err();
        assert!(matches!(refused, Error::ModelInUse(_)), "removal is refused while pending recovery is blocked: {refused}");
        assert!(replacement_plain_dir(&tx_dir));
        drop(running);

        pending.remove_model("local/Model@imported", false).unwrap();
        assert!(!model.join(MANIFEST_FILE).exists());
        assert_eq!(fs::read(model.join("notes.txt")).unwrap(), b"my notes");
        assert_eq!(fs::read(model.join("sub").join("keep.bin")).unwrap(), b"my subdir file");
        assert!(hidden_leftovers(&repo).is_empty(), "leftovers {:?}", hidden_leftovers(&repo));
    }

    struct FixtureNoLinks;
    impl plinth_core::cas::Linker for FixtureNoLinks {
        fn hard_link(&self, _: &Path, _: &Path) -> std::io::Result<()> {
            Err(std::io::Error::from(std::io::ErrorKind::CrossesDevices))
        }
    }

    struct CrossVolumeFixture {
        root: PathBuf,
        model_dir: PathBuf,
        tx_dir: PathBuf,
        old_snapshot: BTreeMap<String, Vec<u8>>,
        old_manifest: Vec<u8>,
        new_src: PathBuf,
        new_weight_path: PathBuf,
        new_manifest: Vec<u8>,
        new_sidecar: Vec<u8>,
    }

    fn build_cross_volume_committing_fixture(d: &Path, new_bytes: &[u8]) -> CrossVolumeFixture {
        let root = d.join("library");
        let lib = Library::open(&root).unwrap();
        let old_src = d.join("old/Model");
        write_file(&old_src.join("old-Q4_K_M.gguf"), b"old linked model bytes");
        let first = lib.import_folder(&old_src, &NullSink).unwrap();
        write_file(&first.model_dir.join("notes.txt"), b"my notes");
        write_file(&first.model_dir.join("sub").join("keep.bin"), b"my subdir file");
        let old_snapshot = snapshot(&first.model_dir);
        let old_manifest = fs::read(first.model_dir.join(MANIFEST_FILE)).unwrap();
        let old_sidecar = fs::read(first.model_dir.join(IMPORT_SIDECAR)).unwrap();
        let old_ref_ids = lib.removal_ref_ids(&first.model_dir, Some("local/Model"));
        let old_refs: Vec<(String, Vec<String>)> = {
            let cas = lib.open_cas().unwrap();
            old_ref_ids
                .iter()
                .map(|id| {
                    let mut hashes: Vec<String> = cas
                        .index()
                        .blobs
                        .iter()
                        .filter(|(_, entry)| entry.manifests.contains(id))
                        .map(|(hash, _)| hash.clone())
                        .collect();
                    hashes.sort();
                    (id.clone(), hashes)
                })
                .collect()
        };
        let old_hashes: Vec<String> = {
            let manifest = Variant::load(&first.model_dir.join(MANIFEST_FILE)).unwrap();
            let mut hashes: Vec<String> = manifest.files.iter().map(|f| f.sha256.clone()).collect();
            hashes.sort();
            hashes.dedup();
            hashes
        };

        let new_src = d.join("new/Model");
        let new_weight_path = new_src.join("new.gguf");
        write_file(&new_weight_path, new_bytes);
        let template_root = d.join("library-template-new");
        let template_lib = Library::open(&template_root).unwrap();
        let cas = Cas::open_with_linker(template_lib.store_dir(), Box::new(FixtureNoLinks)).unwrap();
        let template = template_lib.import_folder_with(cas, &new_src, &NullSink).unwrap();
        assert!(template.files.iter().all(|f| f.placement == ImportPlacement::ReferencedInPlace));
        let new_manifest = fs::read(template.model_dir.join(MANIFEST_FILE)).unwrap();
        let new_sidecar = fs::read(template.model_dir.join(IMPORT_SIDECAR)).unwrap();
        let new_sidecar_parsed: ImportSidecar = serde_json::from_slice(&new_sidecar).unwrap();
        drop(template_lib);

        let plan = lib.model_removal("local/Model@imported", false).unwrap();
        let repo = first.model_dir.parent().unwrap().to_path_buf();
        let token = "crossvol";
        let tx_dir = repo.join(format!(".plinth-import-tx-{}", token));
        let backup = tx_dir.join("backup");
        fs::create_dir_all(&backup).unwrap();
        let mut old_files_json = Vec::new();
        for file in &plan.library_files {
            if !crate::path_safe::is_plain_file(&file.path) {
                continue;
            }
            let rel = file.path.strip_prefix(&first.model_dir).unwrap();
            let rel_string = rel_to_string(rel);
            let meta = fs::metadata(&file.path).unwrap();
            let identity = filelock::identity_of(&file.path).ok().map(|id| id.token());
            let sha256 = sha256_file(&file.path).unwrap().0;
            let dest = backup.join(rel);
            fs::create_dir_all(dest.parent().unwrap()).unwrap();
            fs::rename(&file.path, dest).unwrap();
            old_files_json.push(serde_json::json!({
                "path": rel_string, "size": meta.len(), "identity": identity, "sha256": sha256
            }));
        }
        write_file(&first.model_dir.join(MANIFEST_FILE), &new_manifest);
        write_file(&first.model_dir.join(IMPORT_SIDECAR), &new_sidecar);
        let mut new_files_json = Vec::new();
        for rel in [MANIFEST_FILE, IMPORT_SIDECAR] {
            let path = first.model_dir.join(rel);
            let meta = fs::metadata(&path).unwrap();
            let identity = filelock::identity_of(&path).ok().map(|id| id.token());
            let sha256 = sha256_file(&path).unwrap().0;
            new_files_json.push(serde_json::json!({
                "path": rel, "size": meta.len(), "identity": identity, "sha256": sha256
            }));
        }
        let new_referenced_json: Vec<_> = new_sidecar_parsed
            .referenced
            .iter()
            .map(|r| {
                serde_json::json!({
                    "path": r.path,
                    "source_folder": new_sidecar_parsed.source_folder,
                    "absolute": r.absolute,
                    "size": r.size,
                    "sha256": r.sha256
                })
            })
            .collect();
        let journal = serde_json::json!({
            "schema": 1,
            "token": token,
            "model_rel": "models/local/Model/imported",
            "manifest_id": "local/Model",
            "temp_manifest": format!("__plinth_importing__{}", token),
            "state": "committing",
            "old_manifest_sha256": sha256_bytes(&old_manifest),
            "old_sidecar_sha256": sha256_bytes(&old_sidecar),
            "new_manifest_sha256": sha256_bytes(&new_manifest),
            "new_sidecar_sha256": sha256_bytes(&new_sidecar),
            "old_files": old_files_json,
            "new_files": new_files_json,
            "old_ref_ids": old_ref_ids,
            "old_refs": old_refs,
            "old_hashes": old_hashes,
            "new_hashes": [],
            "old_referenced": [],
            "new_referenced": new_referenced_json
        });
        write_file(&tx_dir.join(REPLACE_JOURNAL_FILE), &serde_json::to_vec_pretty(&journal).unwrap());
        drop(lib);
        CrossVolumeFixture {
            root,
            model_dir: first.model_dir,
            tx_dir,
            old_snapshot,
            old_manifest,
            new_src,
            new_weight_path,
            new_manifest,
            new_sidecar,
        }
    }

    #[test]
    fn cross_volume_referenced_replacement_recovery_locks_and_recovers_successfully() {
        crate::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let fixture = build_cross_volume_committing_fixture(d.path(), b"new referenced bytes");
        let running = crate::filelock::start_lock(&fixture.new_weight_path).unwrap();
        let deferred = Library::open(&fixture.root).unwrap();
        assert!(fixture.tx_dir.is_dir(), "referenced-in-place source is in the recovery lock set; recovery must defer");
        assert!(fixture.tx_dir.join(REPLACE_BACKUP_NAME).join("old-Q4_K_M.gguf").is_file());
        drop(deferred);
        drop(running);

        let recovered = Library::open(&fixture.root).unwrap();
        assert_eq!(fs::read(fixture.model_dir.join(MANIFEST_FILE)).unwrap(), fixture.new_manifest);
        assert_eq!(fs::read(fixture.model_dir.join(IMPORT_SIDECAR)).unwrap(), fixture.new_sidecar);
        assert!(!fixture.model_dir.join("old-Q4_K_M.gguf").exists());
        assert_eq!(fs::read(fixture.model_dir.join("notes.txt")).unwrap(), b"my notes");
        assert_eq!(fs::read(fixture.model_dir.join("sub").join("keep.bin")).unwrap(), b"my subdir file");
        assert_eq!(fs::read(&fixture.new_weight_path).unwrap(), b"new referenced bytes");
        assert!(!fixture.tx_dir.exists());
        assert!(hidden_leftovers(fixture.model_dir.parent().unwrap()).is_empty());
        let resolved = folder_files(&fixture.model_dir);
        assert!(resolved.iter().any(|file| {
            file.path == "new.gguf"
                && fs::canonicalize(&file.absolute).ok() == fs::canonicalize(&fixture.new_weight_path).ok()
        }), "the recovered model resolves the referenced source in place: {resolved:?}");
        let _ = recovered;
    }

    #[test]
    fn cross_volume_referenced_replacement_recovery_rolls_back_on_missing_or_changed_source() {
        let cases = ["missing", "changed", "directory"];
        for case in cases {
            crate::filelock::test_hooks::use_throwaway_lock_dir();
            let d = tempfile::tempdir().unwrap();
            let new_bytes = b"new referenced bytes";
            let fixture = build_cross_volume_committing_fixture(d.path(), new_bytes);
            match case {
                "missing" => fs::remove_file(&fixture.new_weight_path).unwrap(),
                "changed" => {
                    let mut changed = new_bytes.to_vec();
                    changed[0] = b'X';
                    write_file(&fixture.new_weight_path, &changed);
                }
                "directory" => {
                    fs::remove_file(&fixture.new_weight_path).unwrap();
                    fs::create_dir(&fixture.new_weight_path).unwrap();
                }
                _ => unreachable!(),
            }
            let reopened = Library::open(&fixture.root).unwrap_or_else(|error| panic!("{case}: recovery failed: {error}"));
            assert_eq!(snapshot(&fixture.model_dir), fixture.old_snapshot, "{case}: old model and user files restored");
            assert_eq!(fs::read(fixture.model_dir.join(MANIFEST_FILE)).unwrap(), fixture.old_manifest, "{case}");
            assert!(!fixture.tx_dir.exists(), "{case}: transaction cleaned after rollback");
            assert!(hidden_leftovers(fixture.model_dir.parent().unwrap()).is_empty(), "{case}");
            let cas = reopened.open_cas().unwrap();
            let old_weight_hash = sha256_bytes(b"old linked model bytes");
            assert!(
                cas.entry(&old_weight_hash).is_some_and(|entry| entry.manifests.contains("local/Model")),
                "{case}: old CAS reference restored"
            );
            assert!(fixture.new_src.is_dir(), "{case}: source folder itself is untouched");
        }
    }

    #[test]
    fn actual_cross_volume_referenced_replacement_crash_records_and_recovers_new_model() {
        crate::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("library");
        let lib = Library::open(&root).unwrap();
        let old_src = d.path().join("old/Model");
        write_file(&old_src.join("old-Q4_K_M.gguf"), b"old linked model bytes");
        let first = lib.import_folder(&old_src, &NullSink).unwrap();
        write_file(&first.model_dir.join("notes.txt"), b"my notes");
        write_file(&first.model_dir.join("sub").join("keep.bin"), b"my subdir file");
        let repo = first.model_dir.parent().unwrap().to_path_buf();
        let new_src = d.path().join("new/Model");
        let new_weight = new_src.join("new.gguf");
        write_file(&new_weight, b"new referenced bytes");

        let cas = Cas::open_with_linker(lib.store_dir(), Box::new(FixtureNoLinks)).unwrap();
        simulate_replacement_crash_at(ReplacementCrashPoint::Committing(0));
        crash(|| lib.import_folder_replacing_with(cas, &new_src, &NullSink));
        drop(lib);

        let tx_dir = fs::read_dir(&repo)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .find(|p| p.is_dir() && p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(".plinth-import-tx-")))
            .expect("transaction directory");
        let journal: ReplacementJournal = serde_json::from_slice(&fs::read(tx_dir.join(REPLACE_JOURNAL_FILE)).unwrap()).unwrap();
        assert_eq!(journal.new_referenced.len(), 1, "fill_replacement_journal records referenced-in-place files: {journal:?}");
        assert_eq!(journal.new_referenced[0].path, "new.gguf");
        assert_eq!(journal.new_referenced[0].size, 20);
        assert_eq!(journal.new_referenced[0].sha256, sha256_bytes(b"new referenced bytes"));
        assert!(journal.new_hashes.is_empty(), "referenced-only replacement has no CAS blob refs to add");
        assert!(
            journal.new_files.iter().all(|file| file.path == MANIFEST_FILE || file.path == IMPORT_SIDECAR),
            "referenced weight is not materialized in the stage/model folder: {:?}",
            journal.new_files
        );

        let recovered = Library::open(&root).unwrap();
        assert_eq!(fs::read(first.model_dir.join("new.gguf")).is_err(), true);
        let manifest = Variant::load(&first.model_dir.join(MANIFEST_FILE)).unwrap();
        assert_eq!(manifest.id, "local/Model");
        assert_eq!(manifest.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["new.gguf"]);
        let side = import_sidecar(&first.model_dir).unwrap();
        assert_eq!(side.referenced.len(), 1);
        assert_eq!(fs::read(&side.referenced[0].absolute).unwrap(), b"new referenced bytes");
        assert_eq!(fs::read(first.model_dir.join("notes.txt")).unwrap(), b"my notes");
        assert_eq!(fs::read(first.model_dir.join("sub").join("keep.bin")).unwrap(), b"my subdir file");
        assert!(!first.model_dir.join("old-Q4_K_M.gguf").exists());
        assert!(hidden_leftovers(&repo).is_empty(), "leftovers {:?}", hidden_leftovers(&repo));
        let resolved = folder_files(&first.model_dir);
        assert!(resolved.iter().any(|file| file.path == "new.gguf"
            && fs::canonicalize(&file.absolute).ok() == fs::canonicalize(&new_weight).ok()));
        let _ = recovered;
    }

    #[test]
    fn actual_cross_volume_referenced_replacement_crash_rolls_back_when_source_missing_or_changed() {
        let cases: &[&str] = if cfg!(unix) {
            &["missing", "changed", "directory", "symlink_outside"]
        } else {
            &["missing", "changed", "directory"]
        };
        for case in cases {
            crate::filelock::test_hooks::use_throwaway_lock_dir();
            let d = tempfile::tempdir().unwrap();
            let root = d.path().join("library");
            let lib = Library::open(&root).unwrap();
            let old_src = d.path().join("old/Model");
            write_file(&old_src.join("old-Q4_K_M.gguf"), b"old linked model bytes");
            let first = lib.import_folder(&old_src, &NullSink).unwrap();
            write_file(&first.model_dir.join("notes.txt"), b"my notes");
            write_file(&first.model_dir.join("sub").join("keep.bin"), b"my subdir file");
            let old_snapshot = snapshot(&first.model_dir);
            let repo = first.model_dir.parent().unwrap().to_path_buf();
            let new_src = d.path().join("new/Model");
            let new_weight = new_src.join("new.gguf");
            write_file(&new_weight, b"new referenced bytes");

            let cas = Cas::open_with_linker(lib.store_dir(), Box::new(FixtureNoLinks)).unwrap();
            simulate_replacement_crash_at(ReplacementCrashPoint::Committing(0));
            crash(|| lib.import_folder_replacing_with(cas, &new_src, &NullSink));
            drop(lib);
            match *case {
                "missing" => fs::remove_file(&new_weight).unwrap(),
                "changed" => {
                    let mut changed = b"new referenced bytes".to_vec();
                    changed[0] = b'X';
                    write_file(&new_weight, &changed);
                }
                "directory" => {
                    fs::remove_file(&new_weight).unwrap();
                    fs::create_dir(&new_weight).unwrap();
                }
                #[cfg(unix)]
                "symlink_outside" => {
                    let outside = d.path().join("outside.gguf");
                    write_file(&outside, b"new referenced bytes");
                    fs::remove_file(&new_weight).unwrap();
                    std::os::unix::fs::symlink(&outside, &new_weight).unwrap();
                }
                _ => unreachable!(),
            }

            let reopened = Library::open(&root).unwrap_or_else(|error| panic!("{case}: recovery failed: {error}"));
            assert_eq!(snapshot(&first.model_dir), old_snapshot, "{case}: old model and user files restored");
            assert!(!first.model_dir.join("new.gguf").exists());
            assert!(hidden_leftovers(&repo).is_empty(), "{case}: leftovers {:?}", hidden_leftovers(&repo));
            let cas = reopened.open_cas().unwrap();
            let old_hash = sha256_bytes(b"old linked model bytes");
            assert!(cas.entry(&old_hash).is_some_and(|entry| entry.manifests.contains("local/Model")), "{case}: old CAS ref restored");
        }
    }

    #[test]
    fn recovery_rolls_back_an_old_file_customized_after_import() {
        crate::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("library");
        let lib = Library::open(&root).unwrap();
        let old_src = d.path().join("old/Model");
        write_file(&old_src.join("old-Q4_K_M.gguf"), b"old weights");
        write_file(&old_src.join("config.json"), br#"{"value":1}"#);
        let first = lib.import_folder(&old_src, &NullSink).unwrap();
        // A person customizes a manifest-listed config file in place after import; the manifest
        // digest no longer describes the current old file bytes.
        write_file(&first.model_dir.join("config.json"), br#"{"value":2}"#);
        write_file(&first.model_dir.join("notes.txt"), b"my notes");
        let before = snapshot(&first.model_dir);
        let repo = first.model_dir.parent().unwrap().to_path_buf();
        let new_src = d.path().join("new/Model");
        write_file(&new_src.join("new-Q8_0.gguf"), b"new model bytes");

        simulate_replacement_crash_at(ReplacementCrashPoint::BackedUp);
        crash(|| lib.import_folder_replacing(&new_src, &NullSink));
        drop(lib);

        let recovered = Library::open(&root).unwrap_or_else(|error| panic!("recovery failed: {error}"));
        assert_eq!(snapshot(&first.model_dir), before, "customized old config and user files are restored");
        assert!(hidden_leftovers(&repo).is_empty(), "leftovers {:?}", hidden_leftovers(&repo));
        let plan = recovered.model_removal("local/Model@imported", false).unwrap();
        assert!(plan.library_files.iter().any(|file| file.path.ends_with("config.json")));
    }

    #[test]
    fn legacy_committed_referenced_replacement_rolls_back_when_source_missing_or_changed() {
        for case in ["missing", "changed"] {
            crate::filelock::test_hooks::use_throwaway_lock_dir();
            let d = tempfile::tempdir().unwrap();
            let root = d.path().join("library");
            let lib = Library::open(&root).unwrap();
            let old_src = d.path().join("old/Model");
            write_file(&old_src.join("old-Q4_K_M.gguf"), b"old linked model bytes");
            let first = lib.import_folder(&old_src, &NullSink).unwrap();
            write_file(&first.model_dir.join("notes.txt"), b"my notes");
            let old_snapshot = snapshot(&first.model_dir);
            let old_manifest = fs::read(first.model_dir.join(MANIFEST_FILE)).unwrap();
            let repo = first.model_dir.parent().unwrap().to_path_buf();
            let old_ref_ids = lib.removal_ref_ids(&first.model_dir, Some("local/Model"));

            let new_src = d.path().join("new/Model");
            let new_weight = new_src.join("new.gguf");
            write_file(&new_weight, b"new referenced bytes");
            let template_root = d.path().join("library-template-new");
            let template_lib = Library::open(&template_root).unwrap();
            let cas = Cas::open_with_linker(template_lib.store_dir(), Box::new(FixtureNoLinks)).unwrap();
            let template = template_lib.import_folder_with(cas, &new_src, &NullSink).unwrap();
            assert!(template.files.iter().all(|f| f.placement == ImportPlacement::ReferencedInPlace));
            let new_manifest = fs::read(template.model_dir.join(MANIFEST_FILE)).unwrap();
            let new_sidecar = fs::read(template.model_dir.join(IMPORT_SIDECAR)).unwrap();
            drop(template_lib);

            let plan = lib.model_removal("local/Model@imported", false).unwrap();
            let backup = repo.join(".plinth-import-backup-legacyref");
            for file in &plan.library_files {
                if !crate::path_safe::is_plain_file(&file.path) {
                    continue;
                }
                let rel = file.path.strip_prefix(&first.model_dir).unwrap();
                let dest = backup.join(rel);
                fs::create_dir_all(dest.parent().unwrap()).unwrap();
                fs::rename(&file.path, dest).unwrap();
            }
            write_file(&first.model_dir.join(MANIFEST_FILE), &new_manifest);
            write_file(&first.model_dir.join(IMPORT_SIDECAR), &new_sidecar);
            {
                let mut cas = lib.open_cas().unwrap();
                for id in &old_ref_ids {
                    cas.remove_manifest(id).unwrap();
                }
            }
            drop(lib);
            match case {
                "missing" => fs::remove_file(&new_weight).unwrap(),
                "changed" => {
                    let mut changed = b"new referenced bytes".to_vec();
                    changed[0] = b'X';
                    write_file(&new_weight, &changed);
                }
                _ => unreachable!(),
            }

            let reopened = Library::open(&root).unwrap_or_else(|error| panic!("{case}: recovery failed: {error}"));
            assert_eq!(snapshot(&first.model_dir), old_snapshot, "{case}: old model and user files restored");
            assert_eq!(fs::read(first.model_dir.join(MANIFEST_FILE)).unwrap(), old_manifest, "{case}");
            assert!(hidden_leftovers(&repo).is_empty(), "{case}: leftovers {:?}", hidden_leftovers(&repo));
            let cas = reopened.open_cas().unwrap();
            let old_hash = sha256_bytes(b"old linked model bytes");
            assert!(
                cas.entry(&old_hash).is_some_and(|entry| entry.manifests.contains("local/Model")),
                "{case}: old CAS reference restored"
            );
        }
    }

}
