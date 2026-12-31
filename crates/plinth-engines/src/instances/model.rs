//! The model reference is a hash, not a path (`docs/instances-v1.md` section 1.3).
//!
//! An instance file records `model.sha256`, the content hash of the model it runs, and
//! `model.library_id`, which only **locates** a candidate file. A start resolves the hash to a
//! file in this order, and no other order:
//!
//! 1. the content store (`<library>/store/sha256/…`, [`plinth_core::cas::Cas`]) —
//!    `has_blob(sha256, size_bytes)` finds a blob of the recorded size, then its content must be
//!    verified as this hash: a digest record for the library hardlink (the path download/import/native
//!    publish recorded) or the blob path answers cheaply when the exact file version is unchanged;
//!    otherwise the blob is read once and its verified version recorded. A same-size corrupted blob is
//!    a structural `instance_model_mismatch`, never a content-store hit; a native Basalt pack uses its
//!    registered library hardlink instead of the unnamed blob, provided both paths refer to the same
//!    physical file;
//! 2. otherwise the file `model.library_id` names (`<library>/models/<id>`, or the file an import
//!    referenced in place), checked against the digest record `<library>/derived/.model-digests.json`
//!    ([`crate::model_digest`]): a record that fits the file as it is now (same size, same
//!    modification time) answers without a read;
//! 3. otherwise **one** hashing pass ([`crate::model_digest::ensure`]), which also records the
//!    digest, so the next start is answered by step 2.
//!
//! A file whose content is not the recorded `sha256` is the structural block
//! `instance_model_mismatch` (section 9, invariant 5): the instance is not started, nothing is
//! rewritten, and both digests are shown. The record is never "repaired" to the file that is
//! there — that would silently run a different model than the file says.
//!
//! The one exception is a record with `model.sha256: null` (`plinth instance migrate --no-hash`,
//! section 6.2): there is nothing to compare yet, so this resolution hashes the file it resolves
//! once and reports [`ModelIdentity::needs_record`]; the caller writes that hash into the record
//! (`InstanceRegistry::start` does, under the store's write lock) and the rule above applies from
//! then on. A later replacement of the file is then a mismatch, not a new model.
//!
//! Nothing here starts an engine, writes a definition or compares digests from anywhere else:
//! it answers "which file may this instance run, and what is its content" and nothing more.

use std::path::PathBuf;

use plinth_core::msg::Code;

use crate::adapter::Progress;
use crate::instances::{ModelRef, StoreResult};
use crate::library::Library;
use crate::manage::{plain, ManageError};

/// Where the model's bytes were found for this start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentitySource {
    /// The content store: its blob of this hash and size was verified as the recorded content (step 1).
    ContentStore,
    /// The library file `model.library_id` locates (steps 2 and 3), checked against the digest
    /// record or the one hashing pass.
    LibraryFile,
}

/// One start's model identity: the file the engine may be given and the hash that decided it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelIdentity {
    /// The content hash (64 lowercase hex), from the record or from the one hashing pass.
    pub sha256: String,
    /// The file holding those bytes: the store blob (or its verified named Basalt hardlink), else the library file.
    pub path: PathBuf,
    pub source: IdentitySource,
    /// The record carried no hash (`model.sha256: null`): the caller writes `sha256` into it, and
    /// the identity is enforced from then on (section 1.3's one exception).
    pub needs_record: bool,
    /// This resolution read the file once because no digest record answered for it. `false` when
    /// the store, the record or the record written by an earlier start answered.
    pub hashed_now: bool,
}

/// The structural block of a file that does not hold the recorded model: 422
/// `instance_model_mismatch`, with the expected and the found digest (section 9, invariant 5).
fn mismatch(path: &std::path::Path, expected: &str, found: &str) -> ManageError {
    let shown = path.to_string_lossy().replace('\\', "/");
    ManageError::new(
        422,
        Code::InstanceModelMismatch,
        format!("the model file {shown} is not the model this instance records: its content is {found}, and the instance records {expected}"),
    )
    .with("path", shown)
    .with("expected", expected.to_string())
    .with("found", found.to_string())
}

/// The store's blob for this hash, when it has one of exactly `size_bytes` (step 1) and its content is
/// really this hash. A store whose index cannot be read is not a reason to refuse a start: step 2 still
/// resolves the library file, so a broken store only loses its shortcut. A blob of the right size
/// whose bytes are different is a structural mismatch, not a content-store hit.
fn store_blob(library: &Library, model: &ModelRef, sha256: &str, size_bytes: u64) -> StoreResult<Option<PathBuf>> {
    let Ok(cas) = plinth_core::cas::Cas::open(library.root().join("store")) else { return Ok(None) };
    if !cas.has_blob(sha256, size_bytes) {
        return Ok(None);
    }
    let Ok(path) = cas.blob_path(sha256) else { return Ok(None) };
    if !path.is_file() {
        return Ok(None);
    }
    verify_store_blob(library, model, &path, sha256, size_bytes)?;
    Ok(Some(path))
}

/// A CAS blob answers without another full read only when a digest record that fits this exact version
/// (size, modification time, file identity and byte witness) vouches for the content. The record lives
/// at the library path the download/import/native-pack wrote when that path is a hardlink to the blob
/// (the normal cache/record contract), or at the blob path for a blob with no such alias. Without a
/// record (an older blob or one made outside Plinth), or after the file changes, read it once to verify
/// the recorded hash and remember that verified version. A same-length corruption is a 422
/// `instance_model_mismatch` with the actual digest, never a hit.
fn verify_store_blob(library: &Library, model: &ModelRef, path: &std::path::Path, expected: &str, size_bytes: u64) -> StoreResult<()> {
    let named = crate::manage::resolve_model(library, &model.library_id).ok();
    let same_named = named.filter(|named| {
        plinth_runtime::filelock::identity_of(named).ok()
            .zip(plinth_runtime::filelock::identity_of(path).ok())
            .is_some_and(|(named, blob)| named == blob)
    });
    if let Some(found) = crate::model_digest::known(library, path) {
        if !found.eq_ignore_ascii_case(expected) {
            return Err(mismatch(path, expected, &found));
        }
        return Ok(());
    }
    if let Some(named) = &same_named {
        if let Some(found) = crate::model_digest::known(library, named) {
            if !found.eq_ignore_ascii_case(expected) {
                return Err(mismatch(named, expected, &found));
            }
            return Ok(());
        }
    }
    let before = plinth_runtime::digests::stat(path);
    let (actual, len) = plinth_core::hash::sha256_file(path).map_err(|e| {
        ManageError::new(
            500,
            Code::ModelUnreadable,
            format!("{} could not be read to compute its SHA-256: {}", path.display(), e),
        )
        .with("detail", e.to_string())
    })?;
    let after = plinth_runtime::digests::stat(path);
    if before != after || len != size_bytes {
        return Err(ManageError::new(
            500,
            Code::ModelUnreadable,
            format!("{} changed while it was being read, so its SHA-256 could not be verified", path.display()),
        ));
    }
    if !actual.eq_ignore_ascii_case(expected) {
        return Err(mismatch(path, expected, &actual));
    }
    if let Some(at) = before {
        let record_at = same_named.as_deref().unwrap_or(path);
        let _ = crate::model_digest::record_at(library, record_at, &actual, crate::model_digest::Origin::Local, at);
    }
    Ok(())
}

/// One hashing pass, remembered by path, size and modification time (`model_digest::ensure`).
fn hash_once(library: &Library, path: &std::path::Path, sink: &dyn Progress) -> StoreResult<String> {
    crate::model_digest::ensure(library, "model", path, sink).map_err(|e| {
        ManageError::new(
            500,
            Code::ModelUnreadable,
            format!("{} could not be read to compute its SHA-256: {}", path.display(), plain(&e)),
        )
        .with("detail", plain(&e))
    })
}

/// Resolves one definition's `model` to the file a start may run, in section 1.3's order, and
/// enforces the recorded hash. A missing file is `404 model_not_found` (the id that could not be
/// resolved); a file whose content is not the recorded hash is `422 instance_model_mismatch`.
/// `sink` receives the progress of the one hashing pass (done once per file, never per start).
pub fn resolve(library: &Library, model: &ModelRef, sink: &dyn Progress) -> StoreResult<ModelIdentity> {
    if let Some(expected) = model.sha256.as_deref() {
        if let Some(mut path) = store_blob(library, model, expected, model.size_bytes)? {
            // Basalt needs the registered file name, not just the bytes: its native
            // dispatch and adapter both use the .basalt extension. Keep the CAS
            // identity, but use the named library hardlink when it is the very same
            // physical file. Do not guess a format or use a different file merely
            // because it has the expected name.
            if crate::EngineId::for_native_pack(std::path::Path::new(&model.library_id))
                .is_some_and(|id| id.is_basalt_family())
            {
                let named = crate::manage::resolve_model(library, &model.library_id)?;
                let library_models = library.root().join("models");
                let within_models = named.canonicalize().ok().zip(library_models.canonicalize().ok())
                    .is_some_and(|(p, root)| p.starts_with(root));
                let same_file = plinth_runtime::filelock::identity_of(&path).ok()
                    .zip(plinth_runtime::filelock::identity_of(&named).ok())
                    .is_some_and(|(blob, named)| blob == named);
                if !within_models || !same_file {
                    return Err(ManageError::new(
                        422,
                        Code::InstanceInvalid,
                        "the registered Basalt file no longer names the stored model; nothing was started",
                    ).with("id", model.library_id.clone()));
                }
                path = named;
            }
            return Ok(ModelIdentity {
                sha256: expected.to_ascii_lowercase(),
                path,
                source: IdentitySource::ContentStore,
                needs_record: false,
                hashed_now: false,
            });
        }
    }
    // Step 2 locates a candidate; `resolve_model` answers `model_not_found` when the library does
    // not hold it (the structural "the model file is missing", section 9).
    let path = crate::manage::resolve_model(library, &model.library_id)?;
    match model.sha256.as_deref() {
        Some(expected) => {
            let (found, hashed_now) = match crate::model_digest::known(library, &path) {
                Some(recorded) => (recorded, false),
                None => (hash_once(library, &path, sink)?, true),
            };
            if !found.eq_ignore_ascii_case(expected) {
                return Err(mismatch(&path, expected, &found));
            }
            Ok(ModelIdentity {
                sha256: found.to_ascii_lowercase(),
                path,
                source: IdentitySource::LibraryFile,
                needs_record: false,
                hashed_now,
            })
        }
        // Section 1.3's one exception: nothing to compare yet, so the file is hashed once and the
        // hash is handed back for the record. `ensure` answers from the record when an import, a
        // download or an earlier prepare already hashed this very file.
        None => {
            let recorded = crate::model_digest::known(library, &path);
            let hashed_now = recorded.is_none();
            let found = match recorded {
                Some(sha) => sha,
                None => hash_once(library, &path, sink)?,
            };
            Ok(ModelIdentity {
                sha256: found.to_ascii_lowercase(),
                path,
                source: IdentitySource::LibraryFile,
                needs_record: true,
                hashed_now,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::ProgressEvent;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    fn model_ref(sha256: Option<String>, size: u64) -> ModelRef {
        ModelRef {
            sha256,
            library_id: "owner/repo/rev/model.gguf".into(),
            name: "model.gguf".into(),
            size_bytes: size,
            shards: 1,
        }
    }

    /// A library with `models/owner/repo/rev/model.gguf` written from `bytes`.
    fn library_with(bytes: &[u8]) -> (tempfile::TempDir, Library) {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let f = lib.root().join("models/owner/repo/rev/model.gguf");
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(&f, bytes).unwrap();
        (t, lib)
    }

    fn definition(sha256: Option<String>) -> ModelRef {
        model_ref(sha256, 4)
    }

    fn sha_of(bytes: &[u8]) -> String {
        use sha2::Digest;
        hex::encode(sha2::Sha256::digest(bytes))
    }

    /// Counts hashing passes, and can refuse to take one: a resolution that reads the file when a
    /// record already answers fails the test.
    struct CountingSink {
        events: Arc<AtomicUsize>,
        allow: bool,
    }

    impl Progress for CountingSink {
        fn event(&self, _: ProgressEvent) {
            self.events.fetch_add(1, Ordering::SeqCst);
        }
        fn cancelled(&self) -> bool {
            !self.allow
        }
    }

    #[test]
    fn a_record_without_a_hash_is_hashed_once_and_then_enforced() {
        let (_t, lib) = library_with(b"GGUF");
        let sha = sha_of(b"GGUF");
        let model = definition(None);
        let sink = CountingSink { events: Arc::new(AtomicUsize::new(0)), allow: true };
        let first = resolve(&lib, &model, &sink).expect("the file resolves");
        assert_eq!(first.sha256, sha);
        assert!(first.needs_record, "a --no-hash record wants the hash written into it");
        assert!(first.hashed_now, "the first resolution reads the file");
        assert!(first.source == IdentitySource::LibraryFile);
        // a second resolution (after the caller wrote the hash back) never reads the file again:
        // the sink refuses to hash, and the resolution still answers.
        let model = definition(Some(sha.clone()));
        let sink = CountingSink { events: Arc::new(AtomicUsize::new(0)), allow: false };
        let second = resolve(&lib, &model, &sink).expect("the recorded hash answers");
        assert_eq!(second.sha256, sha);
        assert!(!second.hashed_now, "a recorded digest is not hashed again");
        assert!(!second.needs_record);
        assert_eq!(sink.events.load(Ordering::SeqCst), 0, "no hashing pass happened");
    }

    #[test]
    fn a_file_that_is_not_the_recorded_hash_is_a_structural_block() {
        let (_t, lib) = library_with(b"GGUF");
        let wrong = "0".repeat(64);
        let model = definition(Some(wrong.clone()));
        let e = resolve(&lib, &model, &crate::adapter::NoProgress).unwrap_err();
        assert_eq!(e.status, 422, "{e:?}");
        assert_eq!(e.code, "instance_model_mismatch");
        assert_eq!(e.params["expected"], serde_json::json!(wrong), "{e:?}");
        assert_eq!(e.params["found"], serde_json::json!(sha_of(b"GGUF")), "{e:?}");
        assert!(e.message.contains(&wrong), "the expected digest is shown: {}", e.message);
        assert!(e.message.contains("rev/model.gguf"), "the file is named: {}", e.message);
    }

    #[test]
    fn a_same_size_corrupt_store_blob_is_a_structural_block() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let sha = sha_of(b"GGUF");
        let cas = plinth_core::cas::Cas::open(lib.root().join("store")).unwrap();
        let blob = cas.blob_path(&sha).unwrap();
        std::fs::create_dir_all(blob.parent().unwrap()).unwrap();
        // Same length as the recorded model, different bytes: old code treated the length alone as identity.
        std::fs::write(&blob, b"BAAD").unwrap();
        let mut index = plinth_core::cas::Index::default();
        index.blobs.insert(
            sha.clone(),
            plinth_core::cas::BlobEntry { size: 4, storage: plinth_core::cas::Storage::Copy, added_unix: 0, manifests: Default::default() },
        );
        index.save_atomic(&lib.root().join("store/index.json")).unwrap();
        let model = definition(Some(sha.clone()));
        let sink = CountingSink { events: Arc::new(AtomicUsize::new(0)), allow: false };
        let e = resolve(&lib, &model, &sink).unwrap_err();
        assert_eq!(e.status, 422, "{e:?}");
        assert_eq!(e.code, "instance_model_mismatch");
        assert_eq!(e.params["expected"], serde_json::json!(sha), "{e:?}");
        assert_eq!(e.params["found"], serde_json::json!(sha_of(b"BAAD")), "{e:?}");
        assert!(e.message.contains(&sha), "the expected digest is shown: {}", e.message);
    }

    #[test]
    fn a_verified_store_blob_still_notices_same_size_corruption_later() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let sha = sha_of(b"GGUF");
        let cas = plinth_core::cas::Cas::open(lib.root().join("store")).unwrap();
        let blob = cas.blob_path(&sha).unwrap();
        std::fs::create_dir_all(blob.parent().unwrap()).unwrap();
        std::fs::write(&blob, b"GGUF").unwrap();
        let mut index = plinth_core::cas::Index::default();
        index.blobs.insert(
            sha.clone(),
            plinth_core::cas::BlobEntry { size: 4, storage: plinth_core::cas::Storage::Copy, added_unix: 0, manifests: Default::default() },
        );
        index.save_atomic(&lib.root().join("store/index.json")).unwrap();
        let model = definition(Some(sha.clone()));
        // The first resolution verifies the unrecorded blob once and records its exact version.
        let first = resolve(&lib, &model, &crate::adapter::NoProgress).expect("the good blob is the identity");
        assert_eq!(first.source, IdentitySource::ContentStore);
        assert_eq!(first.path, blob);
        // A later same-length in-place corruption no longer matches the recorded version; it must be hashed
        // again and refused, not answered from the old record or from the blob's length.
        std::fs::write(&blob, b"BAAD").unwrap();
        let e = resolve(&lib, &model, &crate::adapter::NoProgress).unwrap_err();
        assert_eq!(e.status, 422, "{e:?}");
        assert_eq!(e.code, "instance_model_mismatch");
        assert_eq!(e.params["expected"], serde_json::json!(sha), "{e:?}");
        assert_eq!(e.params["found"], serde_json::json!(sha_of(b"BAAD")), "{e:?}");
    }

    #[test]
    fn a_store_blob_with_a_verified_library_record_answers_without_hashing_and_catches_corruption() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let sha = sha_of(b"GGUF");
        let cas = plinth_core::cas::Cas::open(lib.root().join("store")).unwrap();
        let blob = cas.blob_path(&sha).unwrap();
        std::fs::create_dir_all(blob.parent().unwrap()).unwrap();
        std::fs::write(&blob, b"GGUF").unwrap();
        let mut index = plinth_core::cas::Index::default();
        index.blobs.insert(
            sha.clone(),
            plinth_core::cas::BlobEntry { size: 4, storage: plinth_core::cas::Storage::Copy, added_unix: 0, manifests: Default::default() },
        );
        index.save_atomic(&lib.root().join("store/index.json")).unwrap();
        // The normal download/import contract: the record is on the library path, and that path is a hardlink to the blob.
        let named = lib.root().join("models/owner/repo/rev/model.gguf");
        std::fs::create_dir_all(named.parent().unwrap()).unwrap();
        std::fs::hard_link(&blob, &named).unwrap();
        let at = plinth_runtime::digests::stat(&named).unwrap();
        plinth_runtime::digests::record_at(lib.root(), &named, &sha, plinth_runtime::digests::Origin::Download, at).unwrap();
        let model = definition(Some(sha.clone()));
        plinth_core::hash::test_hooks::reset_file_hashes(&blob);
        let sink = CountingSink { events: Arc::new(AtomicUsize::new(0)), allow: false };
        let got = resolve(&lib, &model, &sink).expect("the verified library record answers for the blob hardlink");
        assert_eq!(got.source, IdentitySource::ContentStore);
        assert_eq!(got.path, blob);
        assert!(!got.hashed_now);
        assert_eq!(sink.events.load(Ordering::SeqCst), 0);
        assert_eq!(plinth_core::hash::test_hooks::file_hashes(&blob), 0, "a recorded model version must not be read again");

        // Same-length corruption invalidates that record; the blob is read once and refused as a mismatch.
        std::fs::write(&named, b"BAAD").unwrap();
        plinth_core::hash::test_hooks::reset_file_hashes(&blob);
        let e = resolve(&lib, &model, &crate::adapter::NoProgress).unwrap_err();
        assert_eq!(e.code, "instance_model_mismatch");
        assert_eq!(e.params["expected"], serde_json::json!(sha), "{e:?}");
        assert_eq!(e.params["found"], serde_json::json!(sha_of(b"BAAD")), "{e:?}");
        assert_eq!(plinth_core::hash::test_hooks::file_hashes(&blob), 1, "the corrupted version is read and rejected");
    }

    #[test]
    fn a_store_blob_answers_without_a_hashing_pass() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let sha = sha_of(b"GGUF");
        // the store holds the file by hash; the library holds nothing at all
        let cas = plinth_core::cas::Cas::open(lib.root().join("store")).unwrap();
        let blob = cas.blob_path(&sha).unwrap();
        std::fs::create_dir_all(blob.parent().unwrap()).unwrap();
        std::fs::write(&blob, b"GGUF").unwrap();
        let mut index = plinth_core::cas::Index::default();
        index.blobs.insert(
            sha.clone(),
            plinth_core::cas::BlobEntry { size: 4, storage: plinth_core::cas::Storage::Copy, added_unix: 0, manifests: Default::default() },
        );
        index.save_atomic(&lib.root().join("store/index.json")).unwrap();
        let model = definition(Some(sha.clone()));
        let sink = CountingSink { events: Arc::new(AtomicUsize::new(0)), allow: false };
        let got = resolve(&lib, &model, &sink).expect("the blob is the identity");
        assert_eq!(got.source, IdentitySource::ContentStore);
        assert_eq!(got.path, blob);
        assert!(!got.hashed_now);
        assert!(got.path.is_file());
    }

    /// A native pack in CAS needs its registered name, even though its identity is the blob.
    fn basalt_fixture() -> (tempfile::TempDir, Library, ModelRef, PathBuf, PathBuf) {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let bytes = b"BASALTMF";
        let sha = sha_of(bytes);
        let cas = plinth_core::cas::Cas::open(lib.root().join("store")).unwrap();
        let blob = cas.blob_path(&sha).unwrap();
        std::fs::create_dir_all(blob.parent().unwrap()).unwrap();
        std::fs::write(&blob, bytes).unwrap();
        let mut index = plinth_core::cas::Index::default();
        index.blobs.insert(
            sha.clone(),
            plinth_core::cas::BlobEntry {
                size: bytes.len() as u64,
                storage: plinth_core::cas::Storage::Copy,
                added_unix: 0,
                manifests: Default::default(),
            },
        );
        index.save_atomic(&lib.root().join("store/index.json")).unwrap();
        let mut model = model_ref(Some(sha), bytes.len() as u64);
        model.library_id = "owner/repo/rev/model.basalt".into();
        model.name = "model.basalt".into();
        let named = lib.root().join("models").join(&model.library_id);
        std::fs::create_dir_all(named.parent().unwrap()).unwrap();
        std::fs::hard_link(&blob, &named).unwrap();
        (t, lib, model, blob, named)
    }

    #[test]
    fn a_native_basalt_cas_blob_uses_its_verified_named_hardlink() {
        let (_t, lib, model, blob, named) = basalt_fixture();
        let sink = CountingSink { events: Arc::new(AtomicUsize::new(0)), allow: false };
        let got = resolve(&lib, &model, &sink).unwrap();
        assert_eq!(got.path, named);
        assert_eq!(got.source, IdentitySource::ContentStore);
        assert_eq!(got.sha256, model.sha256.unwrap());
        assert!(!got.hashed_now);
        assert_eq!(sink.events.load(Ordering::SeqCst), 0);
        assert_eq!(plinth_runtime::filelock::identity_of(&blob).unwrap(),
                   plinth_runtime::filelock::identity_of(&named).unwrap());
        let opened = crate::types::ModelFiles::open(&got.path).unwrap();
        assert_eq!(opened.first(), &named);
    }

    #[test]
    fn a_replaced_basalt_library_name_cannot_substitute_for_a_cas_blob() {
        let (_t, lib, model, blob, named) = basalt_fixture();
        std::fs::remove_file(&named).unwrap();
        // Identical length but different physical file and bytes.
        std::fs::write(&named, b"REPLACED").unwrap();
        let e = resolve(&lib, &model, &crate::adapter::NoProgress).unwrap_err();
        assert_eq!(e.code, "instance_invalid");
        assert_eq!(std::fs::read(&blob).unwrap(), b"BASALTMF");
        assert_eq!(std::fs::read(&named).unwrap(), b"REPLACED");
    }

    #[test]
    fn a_missing_basalt_library_name_does_not_guess_a_native_pack() {
        let (_t, lib, model, blob, named) = basalt_fixture();
        std::fs::remove_file(named).unwrap();
        let e = resolve(&lib, &model, &crate::adapter::NoProgress).unwrap_err();
        assert_eq!(e.code, "model_not_found");
        assert_eq!(std::fs::read(blob).unwrap(), b"BASALTMF");
    }

    #[test]
    fn a_missing_library_file_is_model_not_found() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        std::fs::create_dir_all(lib.root().join("models")).unwrap();
        let model = definition(None);
        let e = resolve(&lib, &model, &crate::adapter::NoProgress).unwrap_err();
        assert_eq!(e.code, "model_not_found", "{e:?}");
    }
}
