mod common;

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use common::*;
use plinth_core::cas::{Cas, CopyPolicy, GcKind, ImportOptions, Linker, Placement, Storage};
use plinth_core::Error;

fn opts() -> ImportOptions {
    ImportOptions::default()
}

#[test]
fn import_hardlinks_and_uses_the_documented_layout() {
    let s = Scratch::new();
    // Larger than the 4 MiB read buffer so the streaming loop runs more than once.
    let data = bytes(9 * 1024 * 1024 + 13, 1);
    let src = s.write_src("model.gguf", &data);
    let mut cas = Cas::open(s.store()).unwrap();

    let out = cas.import(&src, &opts()).unwrap();

    let hash = hash_of(&data);
    assert_eq!(out.hash, hash);
    assert_eq!(out.size, data.len() as u64);
    assert_eq!(out.placement, Placement::Hardlinked);
    assert!(out.warnings.is_empty());
    assert_eq!(out.blob, s.store().join("sha256").join(&hash[..2]).join(&hash));
    // A hardlink: both names are the same file, so no extra bytes were written.
    assert!(same_file(&src, &out.blob));
    assert_eq!(fs::read(&src).unwrap(), data, "original must be untouched");

    let entry = cas.entry(&hash).unwrap();
    assert_eq!(entry.size, data.len() as u64);
    assert_eq!(entry.storage, Storage::Hardlink);
    assert!(entry.manifests.is_empty());
    // Staging area is clean after a successful import.
    assert_eq!(fs::read_dir(s.store().join("tmp")).unwrap().count(), 0);
}

#[test]
fn index_survives_reopen_and_is_written_atomically() {
    let s = Scratch::new();
    let src = s.write_src("a.bin", b"hello");
    let hash = {
        let mut cas = Cas::open(s.store()).unwrap();
        cas.import(&src, &opts()).unwrap().hash
    };
    let cas = Cas::open(s.store()).unwrap();
    assert!(cas.has_blob(&hash, 5));
    assert!(!s.store().join("index.json.tmp").exists());
    let text = fs::read_to_string(s.store().join("index.json")).unwrap();
    assert!(text.contains(&hash));
}

#[test]
fn importing_the_same_bytes_twice_stores_one_blob() {
    let s = Scratch::new();
    let a = s.write_src("a.bin", b"same bytes");
    let b = s.write_src("sub/b.bin", b"same bytes");
    let mut cas = Cas::open(s.store()).unwrap();
    let first = cas.import(&a, &opts()).unwrap();
    let second = cas.import(&b, &opts()).unwrap();
    assert_eq!(first.hash, second.hash);
    assert_eq!(first.placement, Placement::Hardlinked);
    assert_eq!(second.placement, Placement::AlreadyPresent);
    assert_eq!(cas.index().blobs.len(), 1);
    assert!(same_file(&a, &first.blob));
    assert!(!same_file(&b, &first.blob), "the second file was not stored again");
}

#[test]
fn empty_file_and_directory_inputs() {
    let s = Scratch::new();
    let empty = s.write_src("empty", b"");
    let mut cas = Cas::open(s.store()).unwrap();
    let out = cas.import(&empty, &opts()).unwrap();
    assert_eq!(out.hash, "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    assert_eq!(out.size, 0);

    let dir = s.src("a_dir");
    fs::create_dir_all(&dir).unwrap();
    assert!(matches!(cas.import(&dir, &opts()), Err(Error::NotAFile { .. })));
    assert!(matches!(cas.import(&s.src("nope"), &opts()), Err(Error::Io { .. })));
}

#[test]
fn expected_hash_mismatch_stores_nothing() {
    let s = Scratch::new();
    let src = s.write_src("a.bin", b"payload");
    let mut cas = Cas::open(s.store()).unwrap();
    let wrong = "0".repeat(64);
    let err = cas
        .import(&src, &ImportOptions { expect_sha256: Some(wrong.clone()), ..opts() })
        .unwrap_err();
    assert!(matches!(err, Error::HashMismatch { ref expected, .. } if *expected == wrong));
    assert!(cas.index().blobs.is_empty());
    assert_eq!(fs::read_dir(s.store().join("tmp")).unwrap().count(), 0, "staging link removed");
    assert_eq!(fs::read(&src).unwrap(), b"payload");

    let right = hash_of(b"payload");
    let out = cas
        .import(&src, &ImportOptions { expect_sha256: Some(right.clone()), ..opts() })
        .unwrap();
    assert_eq!(out.hash, right);
}

#[test]
fn hardlink_failure_without_copy_permission_fails_and_stores_nothing() {
    let s = Scratch::new();
    let src = s.write_src("a.bin", b"payload");
    let mut cas = Cas::open_with_linker(s.store(), Box::new(CrossVolumeLinker)).unwrap();
    let err = cas.import(&src, &opts()).unwrap_err();
    match err {
        Error::LinkFailed { cross_volume, ref reason, .. } => {
            assert!(cross_volume);
            assert!(reason.contains("different volume"), "{reason}");
        }
        other => panic!("expected LinkFailed, got {other:?}"),
    }
    assert!(cas.index().blobs.is_empty());
    assert_eq!(fs::read_dir(s.store().join("tmp")).unwrap().count(), 0);
}

#[test]
fn hardlink_failure_falls_back_to_copy_with_a_warning() {
    let s = Scratch::new();
    let data = bytes(5 * 1024 * 1024, 2);
    let src = s.write_src("a.bin", &data);
    let mut cas = Cas::open_with_linker(s.store(), Box::new(CrossVolumeLinker)).unwrap();
    let out = cas
        .import(&src, &ImportOptions { copy: CopyPolicy::allow(), ..opts() })
        .unwrap();
    assert_eq!(out.placement, Placement::Copied);
    assert_eq!(out.hash, hash_of(&data));
    assert_eq!(out.warnings.len(), 1);
    assert!(out.warnings[0].contains("extra disk space"), "{:?}", out.warnings);
    assert!(!same_file(&src, &out.blob), "a copy is an independent file");
    assert_eq!(fs::read(&out.blob).unwrap(), data);
    assert_eq!(cas.entry(&out.hash).unwrap().storage, Storage::Copy);
    assert_eq!(fs::read_dir(s.store().join("tmp")).unwrap().count(), 0);
}

#[test]
fn copy_fallback_also_covers_non_volume_link_failures() {
    let s = Scratch::new();
    let src = s.write_src("a.bin", b"x");
    let mut cas = Cas::open_with_linker(s.store(), Box::new(UnsupportedLinker)).unwrap();
    let err = cas.import(&src, &opts()).unwrap_err();
    assert!(matches!(err, Error::LinkFailed { cross_volume: false, .. }));
    let out = cas
        .import(&src, &ImportOptions { copy: CopyPolicy::allow(), ..opts() })
        .unwrap();
    assert_eq!(out.placement, Placement::Copied);
}

#[test]
fn copy_fallback_refuses_when_space_is_short() {
    let s = Scratch::new();
    let src = s.write_src("a.bin", b"payload");
    let mut cas = Cas::open_with_linker(s.store(), Box::new(CrossVolumeLinker)).unwrap();
    let copy = CopyPolicy { allow: true, reserve_bytes: u64::MAX / 2 };
    let err = cas.import(&src, &ImportOptions { copy, ..opts() }).unwrap_err();
    assert!(matches!(err, Error::InsufficientSpace { .. }), "{err:?}");
    assert!(cas.index().blobs.is_empty());
}

#[test]
fn materialize_hardlinks_into_an_engine_directory() {
    let s = Scratch::new();
    let data = bytes(100_000, 3);
    let src = s.write_src("shard.gguf", &data);
    let mut cas = Cas::open(s.store()).unwrap();
    let hash = cas.import(&src, &opts()).unwrap().hash;

    let dest = s.engine("models/UD-Q4/shard.gguf");
    let out = cas.materialize(&hash, &dest, CopyPolicy::forbid()).unwrap();
    assert_eq!(out.placement, Placement::Hardlinked);
    assert!(same_file(&dest, &cas.blob_path(&hash).unwrap()));
    assert_eq!(fs::read(&dest).unwrap(), data);

    // Idempotent: asking again for the same link is fine.
    let again = cas.materialize(&hash, &dest, CopyPolicy::forbid()).unwrap();
    assert_eq!(again.placement, Placement::AlreadyPresent);
}

#[test]
fn materialize_never_overwrites_another_file() {
    let s = Scratch::new();
    let src = s.write_src("a.bin", b"blob");
    let mut cas = Cas::open(s.store()).unwrap();
    let hash = cas.import(&src, &opts()).unwrap().hash;

    let dest = s.engine("a.bin");
    fs::create_dir_all(dest.parent().unwrap()).unwrap();
    fs::write(&dest, b"user data").unwrap();
    let err = cas.materialize(&hash, &dest, CopyPolicy::allow()).unwrap_err();
    assert!(matches!(err, Error::DestinationExists { .. }));
    assert_eq!(fs::read(&dest).unwrap(), b"user data");
}

#[test]
fn materialize_copy_fallback_warns_and_unknown_blobs_fail() {
    let s = Scratch::new();
    let data = bytes(70_000, 4);
    let src = s.write_src("a.bin", &data);
    let hash = {
        let mut cas = Cas::open(s.store()).unwrap();
        cas.import(&src, &opts()).unwrap().hash
    };
    let cas = Cas::open_with_linker(s.store(), Box::new(CrossVolumeLinker)).unwrap();

    let dest = s.engine("copy/a.bin");
    let err = cas.materialize(&hash, &dest, CopyPolicy::forbid()).unwrap_err();
    assert!(matches!(err, Error::LinkFailed { cross_volume: true, .. }));
    assert!(!dest.exists());

    let out = cas.materialize(&hash, &dest, CopyPolicy::allow()).unwrap();
    assert_eq!(out.placement, Placement::Copied);
    assert!(out.warnings[0].contains("extra disk space"));
    assert_eq!(fs::read(&dest).unwrap(), data);
    assert!(!same_file(&dest, &cas.blob_path(&hash).unwrap()));
    assert!(!dest.with_file_name("a.bin.plinth-partial").exists());

    let unknown = "ab".repeat(32);
    assert!(matches!(
        cas.materialize(&unknown, &s.engine("x"), CopyPolicy::allow()),
        Err(Error::BlobMissing { .. })
    ));
    assert!(matches!(
        cas.materialize("../../etc/passwd", &s.engine("x"), CopyPolicy::allow()),
        Err(Error::InvalidHash(_))
    ));
}

#[test]
fn materialize_copy_does_not_propagate_a_corrupt_blob() {
    let s = Scratch::new();
    let src = s.write_src("a.bin", b"0123456789");
    // Import by copy so the blob is independent of the source.
    let mut cas = Cas::open_with_linker(s.store(), Box::new(CrossVolumeLinker)).unwrap();
    let hash = cas
        .import(&src, &ImportOptions { copy: CopyPolicy::allow(), ..opts() })
        .unwrap()
        .hash;
    // Same length, different content: only hashing can notice.
    fs::write(cas.blob_path(&hash).unwrap(), b"0123456780").unwrap();

    let dest = s.engine("a.bin");
    let err = cas.materialize(&hash, &dest, CopyPolicy::allow()).unwrap_err();
    assert!(matches!(err, Error::CorruptBlob { .. }), "{err:?}");
    assert!(!dest.exists());
    assert!(!dest.with_file_name("a.bin.plinth-partial").exists());
}

#[test]
fn importing_a_same_size_corrupt_blob_repairs_it_instead_of_reusing_it() {
    let s = Scratch::new();
    let data = b"0123456789";
    let src = s.write_src("a.bin", data);
    // Import by copy so the stored blob is independent of `src` and can be corrupted in place.
    let hash = {
        let mut cas = Cas::open_with_linker(s.store(), Box::new(CrossVolumeLinker)).unwrap();
        cas.import(&src, &ImportOptions { copy: CopyPolicy::allow(), ..opts() }).unwrap().hash
    };
    let blob = s.store().join("sha256").join(&hash[..2]).join(&hash);
    fs::write(&blob, b"0123456780").unwrap(); // same length, different content

    // Importing the real bytes again must not hand back `AlreadyPresent` while the stored copy is corrupt.
    let good = s.write_src("good.bin", data);
    let mut cas = Cas::open(s.store()).unwrap();
    let out = cas.import(&good, &opts()).unwrap();
    assert_eq!(out.hash, hash);
    assert_eq!(out.placement, Placement::Hardlinked);
    assert!(out.warnings.iter().any(|w| w.contains("corrupt")), "{:?}", out.warnings);
    assert_eq!(fs::read(&out.blob).unwrap(), data);
    assert!(cas.verify_blob(&hash).is_ok());
}

#[test]
fn materialize_refuses_to_hardlink_a_same_size_corrupt_blob() {
    let s = Scratch::new();
    let data = b"0123456789";
    let src = s.write_src("a.bin", data);
    let hash = {
        let mut cas = Cas::open_with_linker(s.store(), Box::new(CrossVolumeLinker)).unwrap();
        cas.import(&src, &ImportOptions { copy: CopyPolicy::allow(), ..opts() }).unwrap().hash
    };
    fs::write(s.store().join("sha256").join(&hash[..2]).join(&hash), b"0123456780").unwrap();

    let cas = Cas::open(s.store()).unwrap();
    let dest = s.engine("a.bin");
    let err = cas.materialize(&hash, &dest, CopyPolicy::forbid()).unwrap_err();
    assert!(matches!(err, Error::CorruptBlob { .. }), "{err:?}");
    assert!(!dest.exists(), "a corrupt blob was hardlinked into place");
}

#[test]
fn corrupt_blobs_are_detected() {
    let s = Scratch::new();
    let mut cas = Cas::open_with_linker(s.store(), Box::new(CrossVolumeLinker)).unwrap();
    let copy = ImportOptions { copy: CopyPolicy::allow(), ..opts() };
    let flipped = cas.import(&s.write_src("flip", b"aaaaaaaa"), &copy).unwrap().hash;
    let truncated = cas.import(&s.write_src("trunc", b"bbbbbbbb"), &copy).unwrap().hash;
    let missing = cas.import(&s.write_src("gone", b"cccccccc"), &copy).unwrap().hash;
    let good = cas.import(&s.write_src("good", b"dddddddd"), &copy).unwrap().hash;

    fs::write(cas.blob_path(&flipped).unwrap(), b"aaaaaaab").unwrap();
    fs::write(cas.blob_path(&truncated).unwrap(), b"bbbb").unwrap();
    fs::remove_file(cas.blob_path(&missing).unwrap()).unwrap();

    assert!(cas.verify_blob(&good).is_ok());
    assert!(matches!(cas.verify_blob(&flipped), Err(Error::CorruptBlob { .. })));
    assert!(matches!(cas.verify_blob(&truncated), Err(Error::CorruptBlob { .. })));
    assert!(matches!(cas.verify_blob(&missing), Err(Error::BlobMissing { .. })));

    let report = cas.verify_all();
    assert_eq!(report.checked, 4);
    let mut bad: Vec<_> = report.problems.iter().map(|p| p.hash.clone()).collect();
    bad.sort();
    let mut expect = vec![flipped.clone(), truncated.clone(), missing.clone()];
    expect.sort();
    assert_eq!(bad, expect);
    // has_blob is a cheap size check: it catches truncation and deletion, not a same-size flip.
    assert!(cas.has_blob(&good, 8));
    assert!(cas.has_blob(&flipped, 8));
    assert!(!cas.has_blob(&truncated, 8));
    assert!(!cas.has_blob(&missing, 8));
}
#[test]
fn editing_the_original_in_place_is_detected_for_hardlinked_blobs() {
    // A hardlink shares its bytes with the original. If something rewrites the original in
    // place, the blob changes with it. verify must notice.
    let s = Scratch::new();
    let src = s.write_src("a.bin", b"original bytes");
    let mut cas = Cas::open(s.store()).unwrap();
    let hash = cas.import(&src, &opts()).unwrap().hash;
    assert!(cas.verify_blob(&hash).is_ok());
    fs::write(&src, b"tampered bytes").unwrap();
    assert!(matches!(cas.verify_blob(&hash), Err(Error::CorruptBlob { .. })));
}

#[test]
fn damaged_index_is_an_error_and_is_not_overwritten() {
    let s = Scratch::new();
    drop(Cas::open(s.store()).unwrap());
    fs::write(s.store().join("index.json"), b"{ not json").unwrap();
    assert!(matches!(Cas::open(s.store()), Err(Error::BadIndex { .. })));
    assert_eq!(fs::read(s.store().join("index.json")).unwrap(), b"{ not json");

    fs::write(s.store().join("index.json"), br#"{"version":99,"blobs":{}}"#).unwrap();
    assert!(matches!(Cas::open(s.store()), Err(Error::BadIndex { .. })));
}

#[test]
fn gc_lists_first_and_deletes_only_with_the_flag() {
    let s = Scratch::new();
    let keep_src = s.write_src("keep.bin", b"keep me");
    let drop_src = s.write_src("drop.bin", b"drop me");
    let mut cas = Cas::open(s.store()).unwrap();
    let keep = cas
        .import(&keep_src, &ImportOptions { manifest: Some("m1".into()), ..opts() })
        .unwrap();
    let dropped = cas.import(&drop_src, &opts()).unwrap();

    let dry = cas.gc(false).unwrap();
    assert!(!dry.deleted);
    assert_eq!(dry.items.len(), 1);
    assert_eq!(dry.items[0].kind, GcKind::Unreferenced);
    assert_eq!(dry.items[0].hash.as_deref(), Some(dropped.hash.as_str()));
    assert_eq!(dry.bytes, 7);
    assert!(dropped.blob.exists(), "dry run must not delete");

    let real = cas.gc(true).unwrap();
    assert!(real.deleted);
    assert!(!dropped.blob.exists());
    assert!(!dropped.blob.parent().unwrap().exists(), "empty shard directory removed");
    assert!(keep.blob.exists());
    assert!(cas.entry(&dropped.hash).is_none());
    // Deleting the blob's name does not touch the original file it was linked from.
    assert_eq!(fs::read(&drop_src).unwrap(), b"drop me");
    assert_eq!(fs::read(&keep_src).unwrap(), b"keep me");

    // And after a reopen the index agrees.
    let cas = Cas::open(s.store()).unwrap();
    assert_eq!(cas.index().blobs.len(), 1);
}

#[test]
fn gc_reports_untracked_blobs_and_staging_leftovers() {
    let s = Scratch::new();
    let src = s.write_src("a.bin", b"tracked");
    let mut cas = Cas::open(s.store()).unwrap();
    let tracked = cas
        .import(&src, &ImportOptions { manifest: Some("m".into()), ..opts() })
        .unwrap();

    // A blob file the index does not know, and an interrupted import.
    let h = "ab".repeat(32);
    let untracked = s.store().join("sha256").join("ab").join(&h);
    fs::create_dir_all(untracked.parent().unwrap()).unwrap();
    fs::write(&untracked, b"stray").unwrap();
    let leftover = s.store().join("tmp").join("import-1-1");
    fs::write(&leftover, b"half").unwrap();
    // A file that does not look like a blob is left alone.
    let foreign = s.store().join("sha256").join("ab").join("notes.txt");
    fs::write(&foreign, b"keep").unwrap();

    let report = cas.gc(false).unwrap();
    let kinds: Vec<_> = report.items.iter().map(|i| i.kind).collect();
    assert_eq!(report.items.len(), 2, "{kinds:?}");
    assert!(kinds.contains(&GcKind::Untracked));
    assert!(kinds.contains(&GcKind::TmpLeftover));
    assert!(untracked.exists() && leftover.exists());

    cas.gc(true).unwrap();
    assert!(!untracked.exists() && !leftover.exists());
    assert!(foreign.exists());
    assert!(tracked.blob.exists());
}

#[test]
fn manifest_references_protect_blobs_until_removed() {
    let s = Scratch::new();
    let src = s.write_src("a.bin", b"shared companion");
    let mut cas = Cas::open(s.store()).unwrap();
    let hash = cas.import(&src, &opts()).unwrap().hash;

    cas.add_refs("variant-a", [hash.as_str()]).unwrap();
    cas.add_refs("variant-b", [hash.as_str()]).unwrap();
    assert!(cas.gc(false).unwrap().items.is_empty());

    assert_eq!(cas.remove_manifest("variant-a").unwrap(), 1);
    assert!(cas.gc(false).unwrap().items.is_empty(), "variant-b still needs it");
    cas.remove_manifest("variant-b").unwrap();
    assert_eq!(cas.gc(false).unwrap().items.len(), 1);

    assert!(matches!(
        cas.add_refs("x", ["cd".repeat(32).as_str()]),
        Err(Error::BlobMissing { .. })
    ));
}

#[test]
fn blob_path_cannot_escape_the_store() {
    let s = Scratch::new();
    let cas = Cas::open(s.store()).unwrap();
    for bad in ["", "..", "../x", &"A".repeat(64), &"a".repeat(63), "a/b"] {
        assert!(matches!(cas.blob_path(bad), Err(Error::InvalidHash(_))), "{bad}");
    }
}


#[test]
fn importing_a_symlink_stores_a_regular_blob_that_survives_source_removal() {
    let s = Scratch::new();
    let target = s.write_src("target.bin", b"linked bytes");
    let link = s.src("link.bin");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&target, &link).unwrap();
    #[cfg(windows)]
    {
        if std::os::windows::fs::symlink_file(&target, &link).is_err() {
            eprintln!("skipped: this machine did not let the test make a file symlink");
            return;
        }
    }
    let mut cas = Cas::open(s.store()).unwrap();
    let out = cas.import(&link, &opts()).unwrap();
    assert_eq!(out.hash, hash_of(b"linked bytes"));
    assert_eq!(out.placement, Placement::Hardlinked);
    let meta = fs::symlink_metadata(&out.blob).unwrap();
    assert!(meta.file_type().is_file() && !meta.file_type().is_symlink(), "the blob is a regular file, not a link");
    assert_eq!(fs::read(&out.blob).unwrap(), b"linked bytes");
    fs::remove_file(&link).unwrap();
    fs::remove_file(&target).unwrap();
    assert_eq!(fs::read(&out.blob).unwrap(), b"linked bytes", "deleting the source link and target must not break the blob");
    assert!(cas.verify_blob(&out.hash).is_ok());
}

#[cfg(any(windows, unix))]
fn make_dir_link(link: &Path, target: &Path) -> bool {
    #[cfg(windows)]
    {
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link.to_string_lossy().replace('/', "\\"))
            .arg(target.to_string_lossy().replace('/', "\\"))
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
}

#[cfg(any(windows, unix))]
#[test]
fn gc_does_not_follow_a_linked_sha256_or_tmp_directory_outside_the_store() {
    let s = Scratch::new();
    let mut cas = Cas::open(s.store()).unwrap();
    let src = s.write_src("tracked.bin", b"tracked");
    let tracked = cas.import(&src, &ImportOptions { manifest: Some("m".into()), ..opts() }).unwrap();

    let outside = s.src("outside-store");
    fs::create_dir_all(&outside).unwrap();

    // Redirect store/sha256 to an outside shard tree and store/tmp to an outside folder. A naive
    // GC would list and delete these outside files as untracked blobs/tmp leftovers.
    fs::rename(s.store().join("sha256"), outside.join("sha256")).unwrap();
    let h = "ab".repeat(32);
    let outside_blob = outside.join("sha256").join("ab").join(&h);
    fs::create_dir_all(outside_blob.parent().unwrap()).unwrap();
    fs::write(&outside_blob, b"outside blob").unwrap();
    fs::remove_dir_all(s.store().join("tmp")).unwrap();
    fs::create_dir_all(outside.join("tmp")).unwrap();
    let outside_tmp = outside.join("tmp").join("victim");
    fs::write(&outside_tmp, b"outside tmp").unwrap();
    let ok1 = make_dir_link(&s.store().join("sha256"), &outside.join("sha256"));
    let ok2 = make_dir_link(&s.store().join("tmp"), &outside.join("tmp"));
    #[cfg(windows)]
    if !ok1 || !ok2 { return; }
    #[cfg(unix)]
    assert!(ok1 && ok2);
    let initial_blob = tracked.blob.clone();

    let dry = cas.gc(false).unwrap();
    assert!(dry.items.is_empty(), "linked directories must not be scanned: {:?}", dry.items);
    cas.gc(true).unwrap();
    assert_eq!(fs::read(&outside_blob).unwrap(), b"outside blob", "outside blob must survive GC");
    assert_eq!(fs::read(&outside_tmp).unwrap(), b"outside tmp", "outside tmp file must survive GC");
    assert!(initial_blob.exists(), "the tracked store blob is untouched");
}

#[cfg(any(windows, unix))]
fn remove_dir_link(link: &Path) {
    #[cfg(windows)]
    let _ = fs::remove_dir(link);
    #[cfg(unix)]
    let _ = fs::remove_file(link);
}

#[cfg(unix)]
fn make_file_link(link: &Path, target: &Path) -> bool {
    std::os::unix::fs::symlink(target, link).is_ok()
}

#[cfg(windows)]
fn make_file_link(link: &Path, target: &Path) -> bool {
    std::os::windows::fs::symlink_file(target, link).is_ok()
}

#[cfg(any(windows, unix))]
#[test]
fn cas_open_and_import_refuse_linked_store_sha256_tmp_and_shard() {
    // The store root itself redirected to an outside folder.
    {
        let s = Scratch::new();
        let outside = s.src("outside-store");
        fs::create_dir_all(&outside).unwrap();
        let link = s.store();
        assert!(make_dir_link(&link, &outside), "could not make a directory link");
        let err = match Cas::open(&link) { Ok(_) => panic!("a linked store root must be refused"), Err(e) => e };
        assert!(matches!(err, Error::OutsideRoot { .. }), "{err:?}");
        assert!(!outside.join("sha256").exists() && !outside.join("tmp").exists(), "nothing was created outside");
        remove_dir_link(&link);
    }
    // A linked sha256 or tmp directory before the store is opened.
    for name in ["sha256", "tmp"] {
        let s = Scratch::new();
        fs::create_dir_all(s.store()).unwrap();
        let outside = s.src(&format!("outside-open-{name}"));
        fs::create_dir_all(&outside).unwrap();
        let link = s.store().join(name);
        assert!(make_dir_link(&link, &outside), "could not make a directory link");
        let err = match Cas::open(s.store()) { Ok(_) => panic!("a linked store child must be refused"), Err(e) => e };
        assert!(matches!(err, Error::OutsideRoot { .. }), "{name}: {err:?}");
        assert!(fs::read_dir(&outside).unwrap().next().is_none(), "{name}: nothing was written outside");
        remove_dir_link(&link);
    }
    // A linked sha256/tmp swapped in after open must refuse the import before any outside write.
    for name in ["sha256", "tmp"] {
        let s = Scratch::new();
        let mut cas = Cas::open(s.store()).unwrap();
        let outside = s.src(&format!("outside-import-{name}"));
        fs::create_dir_all(&outside).unwrap();
        let link = s.store().join(name);
        fs::remove_dir(&link).unwrap();
        assert!(make_dir_link(&link, &outside), "could not make a directory link");
        let src = s.write_src("model.gguf", b"model payload that must stay inside");
        let err = cas.import(&src, &opts()).unwrap_err();
        assert!(matches!(err, Error::OutsideRoot { .. }), "{name}: {err:?}");
        assert!(fs::read_dir(&outside).unwrap().next().is_none(), "{name}: no model bytes outside");
        assert!(cas.index().blobs.is_empty());
        assert_eq!(fs::read(&src).unwrap(), b"model payload that must stay inside", "source untouched");
        remove_dir_link(&link);
    }
    // A linked shard directory: the staging hash stays in tmp, and nothing is renamed outside.
    {
        let s = Scratch::new();
        let mut cas = Cas::open(s.store()).unwrap();
        let data = b"shard model payload";
        let hash = hash_of(data);
        let src = s.write_src("shard.gguf", data);
        let outside = s.src("outside-shard");
        fs::create_dir_all(&outside).unwrap();
        let shard = s.store().join("sha256").join(&hash[..2]);
        assert!(make_dir_link(&shard, &outside), "could not make a directory link");
        let err = cas.import(&src, &opts()).unwrap_err();
        assert!(matches!(err, Error::OutsideRoot { .. }), "{err:?}");
        assert!(fs::read_dir(&outside).unwrap().next().is_none(), "nothing renamed into the linked shard");
        assert!(cas.index().blobs.is_empty());
        assert_eq!(fs::read_dir(s.store().join("tmp")).unwrap().count(), 0, "staging file cleaned");
        remove_dir_link(&shard);
    }
}

#[cfg(any(windows, unix))]
fn assert_materialize_rejects_linked_store_dir(level: &str) {
    let s = Scratch::new();
    let data = bytes(4096, 7);
    let src = s.write_src("model.gguf", &data);
    let mut cas = Cas::open(s.store()).unwrap();
    let out = cas.import(&src, &opts()).unwrap();
    let hash = out.hash.clone();
    let prefix = hash[..2].to_string();
    let outside = s.src(&format!("outside-materialize-{level}"));
    let outside_blob;
    if level == "sha256" {
        fs::create_dir_all(&outside).unwrap();
        fs::rename(s.store().join("sha256"), outside.join("sha256")).unwrap();
        outside_blob = outside.join("sha256").join(&prefix).join(&hash);
        assert!(make_dir_link(&s.store().join("sha256"), &outside.join("sha256")), "could not make a directory link");
    } else {
        fs::create_dir_all(outside.join("sha256")).unwrap();
        fs::rename(s.store().join("sha256").join(&prefix), outside.join("sha256").join(&prefix)).unwrap();
        outside_blob = outside.join("sha256").join(&prefix).join(&hash);
        assert!(make_dir_link(&s.store().join("sha256").join(&prefix), &outside.join("sha256").join(&prefix)), "could not make a directory link");
    }
    assert_eq!(fs::read(&outside_blob).unwrap(), data, "the outside folder holds the valid blob bytes");

    assert_eq!(cas.stored_size(&hash), None, "{level}: size must not be read through a link");
    let err = cas.verify_blob(&hash).unwrap_err();
    assert!(matches!(err, Error::OutsideRoot { .. }), "{level}: verify: {err:?}");
    let dest = s.engine("materialized.gguf");
    let err = cas.materialize(&hash, &dest, CopyPolicy::forbid()).unwrap_err();
    assert!(matches!(err, Error::OutsideRoot { .. }), "{level}: materialize: {err:?}");
    assert!(!dest.exists(), "{level}: no materialized file from outside content");
    assert_eq!(fs::read(&outside_blob).unwrap(), data, "{level}: outside content untouched");

    if level == "sha256" {
        remove_dir_link(&s.store().join("sha256"));
    } else {
        remove_dir_link(&s.store().join("sha256").join(&prefix));
    }
}

#[cfg(any(windows, unix))]
#[test]
fn materialize_and_reads_refuse_linked_sha256_or_shard_and_never_use_outside_content() {
    assert_materialize_rejects_linked_store_dir("shard");
    assert_materialize_rejects_linked_store_dir("sha256");
}

#[cfg(any(windows, unix))]
#[test]
fn materialize_refuses_a_linked_blob_file_and_never_uses_outside_content() {
    let s = Scratch::new();
    let data = bytes(2048, 8);
    let src = s.write_src("model.gguf", &data);
    let mut cas = Cas::open(s.store()).unwrap();
    let out = cas.import(&src, &opts()).unwrap();
    let hash = out.hash.clone();
    let outside_file = s.src("outside-blob.gguf");
    fs::write(&outside_file, &data).unwrap();
    // Move the blob out and leave a file link at its name.
    fs::rename(&out.blob, &outside_file).unwrap();
    if !make_file_link(&out.blob, &outside_file) {
        eprintln!("skipping: this system could not make a file link");
        return;
    }
    assert_eq!(fs::read(&outside_file).unwrap(), data, "outside content is valid but must not be used");
    assert_eq!(cas.stored_size(&hash), None);
    let err = cas.verify_blob(&hash).unwrap_err();
    assert!(matches!(err, Error::OutsideRoot { .. }), "{err:?}");
    let dest = s.engine("materialized.gguf");
    let err = cas.materialize(&hash, &dest, CopyPolicy::forbid()).unwrap_err();
    assert!(matches!(err, Error::OutsideRoot { .. }), "{err:?}");
    assert!(!dest.exists());
    assert_eq!(fs::read(&outside_file).unwrap(), data);
    fs::remove_file(&out.blob).unwrap();
}

#[cfg(any(windows, unix))]
#[test]
fn gc_does_not_follow_a_linked_shard_outside_the_store() {
    let s = Scratch::new();
    let mut cas = Cas::open(s.store()).unwrap();
    let src = s.write_src("tracked.bin", b"tracked");
    let tracked = cas.import(&src, &ImportOptions { manifest: Some("m".into()), ..opts() }).unwrap();
    let outside = s.src("outside-gc-shard");
    let h = "ab".repeat(32);
    let outside_shard = outside.join("sha256").join("ab");
    let outside_blob = outside_shard.join(&h);
    fs::create_dir_all(&outside_shard).unwrap();
    fs::write(&outside_blob, b"outside shard blob").unwrap();
    let shard = s.store().join("sha256").join("ab");
    assert!(make_dir_link(&shard, &outside_shard), "could not make a directory link");
    let dry = cas.gc(false).unwrap();
    assert!(dry.items.is_empty(), "a linked shard must not be scanned: {:?}", dry.items);
    cas.gc(true).unwrap();
    assert_eq!(fs::read(&outside_blob).unwrap(), b"outside shard blob");
    assert!(tracked.blob.exists());
    remove_dir_link(&shard);
}

#[test]
fn materialize_copy_fallback_does_not_touch_a_preexisting_partial_file() {
    let s = Scratch::new();
    let data = bytes(70_000, 9);
    let src = s.write_src("a.bin", &data);
    let hash = {
        let mut cas = Cas::open_with_linker(s.store(), Box::new(CrossVolumeLinker)).unwrap();
        cas.import(&src, &ImportOptions { copy: CopyPolicy::allow(), ..opts() }).unwrap().hash
    };
    let cas = Cas::open_with_linker(s.store(), Box::new(CrossVolumeLinker)).unwrap();
    let dest = s.engine("copy/a.bin");
    fs::create_dir_all(dest.parent().unwrap()).unwrap();
    let user_partial = dest.with_file_name("a.bin.plinth-partial");
    fs::write(&user_partial, b"user notes left here").unwrap();

    let out = cas.materialize(&hash, &dest, CopyPolicy::allow()).unwrap();
    assert_eq!(out.placement, Placement::Copied);
    assert_eq!(fs::read(&dest).unwrap(), data);
    assert_eq!(fs::read(&user_partial).unwrap(), b"user notes left here", "pre-existing partial file untouched");
    assert_eq!(fs::read_dir(dest.parent().unwrap()).unwrap().count(), 2, "only dest and the user's file remain");
}

#[test]
fn materialize_copy_fallback_does_not_touch_a_preexisting_partial_directory() {
    let s = Scratch::new();
    let data = bytes(70_000, 10);
    let src = s.write_src("a.bin", &data);
    let hash = {
        let mut cas = Cas::open_with_linker(s.store(), Box::new(CrossVolumeLinker)).unwrap();
        cas.import(&src, &ImportOptions { copy: CopyPolicy::allow(), ..opts() }).unwrap().hash
    };
    let cas = Cas::open_with_linker(s.store(), Box::new(CrossVolumeLinker)).unwrap();
    let dest = s.engine("copy/a.bin");
    fs::create_dir_all(dest.parent().unwrap()).unwrap();
    let user_partial = dest.with_file_name("a.bin.plinth-partial");
    fs::create_dir(&user_partial).unwrap();
    fs::write(user_partial.join("note.txt"), b"user notes in a folder").unwrap();

    let out = cas.materialize(&hash, &dest, CopyPolicy::allow()).unwrap();
    assert_eq!(out.placement, Placement::Copied);
    assert_eq!(fs::read(&dest).unwrap(), data);
    assert_eq!(fs::read(user_partial.join("note.txt")).unwrap(), b"user notes in a folder", "pre-existing partial directory untouched");
    assert_eq!(fs::read_dir(dest.parent().unwrap()).unwrap().count(), 2, "only dest and the user's directory remain");
}

/// A linker that reports a cross-volume failure but also creates a directory at the destination
/// between materialize's existence check and its final rename, forcing the copy-fallback failure
/// path after the temporary file was created.
struct CreateDestOnLinkFailure {
    dest: PathBuf,
}

impl Linker for CreateDestOnLinkFailure {
    fn hard_link(&self, _: &Path, _: &Path) -> io::Result<()> {
        fs::create_dir_all(&self.dest).unwrap();
        fs::write(self.dest.join("marker.txt"), b"racing user folder").unwrap();
        #[cfg(windows)]
        let code = 17; // ERROR_NOT_SAME_DEVICE
        #[cfg(not(windows))]
        let code = 18; // EXDEV
        Err(io::Error::from_raw_os_error(code))
    }
}

#[test]
fn materialize_copy_failure_keeps_preexisting_partial_file_and_directory_and_cleans_own_temp() {
    for as_dir in [false, true] {
        let s = Scratch::new();
        let data = bytes(20_000, 11);
        let src = s.write_src("a.bin", &data);
        let hash = {
            let mut cas = Cas::open_with_linker(s.store(), Box::new(CrossVolumeLinker)).unwrap();
            cas.import(&src, &ImportOptions { copy: CopyPolicy::allow(), ..opts() }).unwrap().hash
        };
        let dest = s.engine("copy/a.bin");
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        let user_partial = dest.with_file_name("a.bin.plinth-partial");
        if as_dir {
            fs::create_dir(&user_partial).unwrap();
            fs::write(user_partial.join("note.txt"), b"user folder note").unwrap();
        } else {
            fs::write(&user_partial, b"user file note").unwrap();
        }
        let cas = Cas::open_with_linker(s.store(), Box::new(CreateDestOnLinkFailure { dest: dest.clone() })).unwrap();
        let err = cas.materialize(&hash, &dest, CopyPolicy::allow()).unwrap_err();
        assert!(matches!(err, Error::DestinationExists { .. }), "the racing destination is never replaced: {err:?}");
        assert_eq!(fs::read(dest.join("marker.txt")).unwrap(), b"racing user folder", "the racing destination is untouched");
        if as_dir {
            assert_eq!(fs::read(user_partial.join("note.txt")).unwrap(), b"user folder note", "the pre-existing partial directory is untouched");
        } else {
            assert_eq!(fs::read(&user_partial).unwrap(), b"user file note", "the pre-existing partial file is untouched");
        }
        let names: Vec<String> = fs::read_dir(dest.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(!names.iter().any(|n| n.starts_with(".plinth-partial-")), "this invocation's partial is cleaned up: {names:?}");
        assert_eq!(names.len(), 2, "only the racing destination and the user's partial entry remain: {names:?}");
    }
}

/// A linker that creates a regular destination file during the hardlink attempt and returns the
/// cross-volume failure, modelling a concurrent writer creating `dest` between materialize's
/// initial existence check and its final copy publication.
struct CreateDestFileOnLinkFailure {
    dest: PathBuf,
    bytes: Vec<u8>,
}

impl Linker for CreateDestFileOnLinkFailure {
    fn hard_link(&self, _: &Path, _: &Path) -> io::Result<()> {
        fs::write(&self.dest, &self.bytes).unwrap();
        #[cfg(windows)]
        let code = 17; // ERROR_NOT_SAME_DEVICE
        #[cfg(not(windows))]
        let code = 18; // EXDEV
        Err(io::Error::from_raw_os_error(code))
    }
}

#[test]
fn materialize_copy_publish_refuses_a_destination_created_during_copy() {
    let s = Scratch::new();
    let data = bytes(70_000, 12);
    let src = s.write_src("a.bin", &data);
    let hash = {
        let mut cas = Cas::open_with_linker(s.store(), Box::new(CrossVolumeLinker)).unwrap();
        cas.import(&src, &ImportOptions { copy: CopyPolicy::allow(), ..opts() }).unwrap().hash
    };
    let dest = s.engine("copy/a.bin");
    fs::create_dir_all(dest.parent().unwrap()).unwrap();
    let concurrent = b"concurrent user destination".to_vec();
    let cas = Cas::open_with_linker(
        s.store(),
        Box::new(CreateDestFileOnLinkFailure { dest: dest.clone(), bytes: concurrent.clone() }),
    )
    .unwrap();

    let err = cas.materialize(&hash, &dest, CopyPolicy::allow()).unwrap_err();
    assert!(matches!(err, Error::DestinationExists { .. }), "the final publish must not replace the concurrent file: {err:?}");
    assert_eq!(fs::read(&dest).unwrap(), concurrent, "the concurrent user file is preserved byte for byte");
    let names: Vec<String> = fs::read_dir(dest.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, vec!["a.bin".to_string()], "only the concurrent destination remains; no partial is left: {names:?}");
}

#[cfg(unix)]
struct CreateDanglingSymlinkOnLinkFailure {
    dest: PathBuf,
    target: PathBuf,
}

#[cfg(unix)]
impl Linker for CreateDanglingSymlinkOnLinkFailure {
    fn hard_link(&self, _: &Path, _: &Path) -> io::Result<()> {
        std::os::unix::fs::symlink(&self.target, &self.dest).unwrap();
        Err(io::Error::from_raw_os_error(18)) // EXDEV
    }
}

#[cfg(unix)]
#[test]
fn materialize_copy_publish_refuses_a_dangling_symlink_created_during_copy() {
    let s = Scratch::new();
    let data = bytes(40_000, 16);
    let src = s.write_src("a.bin", &data);
    let hash = {
        let mut cas = Cas::open_with_linker(s.store(), Box::new(CrossVolumeLinker)).unwrap();
        cas.import(&src, &ImportOptions { copy: CopyPolicy::allow(), ..opts() }).unwrap().hash
    };
    let dest = s.engine("copy/a.bin");
    fs::create_dir_all(dest.parent().unwrap()).unwrap();
    let missing_target = s.src("missing-racing-symlink-target");
    let cas = Cas::open_with_linker(
        s.store(),
        Box::new(CreateDanglingSymlinkOnLinkFailure { dest: dest.clone(), target: missing_target.clone() }),
    )
    .unwrap();

    let err = cas.materialize(&hash, &dest, CopyPolicy::allow()).unwrap_err();
    assert!(matches!(err, Error::DestinationExists { .. }), "the dangling symlink created during copy is never replaced: {err:?}");
    assert!(fs::symlink_metadata(&dest).unwrap().file_type().is_symlink(), "the racing symlink is preserved");
    assert_eq!(fs::read_link(&dest).unwrap(), missing_target);
    assert!(!missing_target.exists());
    let names: Vec<String> = fs::read_dir(dest.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, vec!["a.bin".to_string()], "no partial is left: {names:?}");
    fs::remove_file(&dest).unwrap();
}

#[cfg(windows)]
struct CreateDanglingJunctionOnLinkFailure {
    dest: PathBuf,
    target: PathBuf,
}

#[cfg(windows)]
impl Linker for CreateDanglingJunctionOnLinkFailure {
    fn hard_link(&self, _: &Path, _: &Path) -> io::Result<()> {
        let output = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&self.dest)
            .arg(&self.target)
            .output()
            .expect("run cmd mklink /J");
        assert!(
            output.status.success(),
            "mklink /J failed: status={:?} stdout={} stderr={}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        Err(io::Error::from_raw_os_error(17)) // ERROR_NOT_SAME_DEVICE
    }
}

#[cfg(windows)]
#[test]
fn materialize_copy_publish_refuses_a_dangling_junction_created_during_copy() {
    let s = Scratch::new();
    let data = bytes(40_000, 17);
    let src = s.write_src("a.bin", &data);
    let hash = {
        let mut cas = Cas::open_with_linker(s.store(), Box::new(CrossVolumeLinker)).unwrap();
        cas.import(&src, &ImportOptions { copy: CopyPolicy::allow(), ..opts() }).unwrap().hash
    };
    let dest = s.engine("copy").join("a.bin");
    fs::create_dir_all(dest.parent().unwrap()).unwrap();
    let missing_target = s.src("missing-racing-junction-target");
    let cas = Cas::open_with_linker(
        s.store(),
        Box::new(CreateDanglingJunctionOnLinkFailure { dest: dest.clone(), target: missing_target.clone() }),
    )
    .unwrap();

    let err = cas.materialize(&hash, &dest, CopyPolicy::allow()).unwrap_err();
    assert!(matches!(err, Error::DestinationExists { .. }), "the dangling junction created during copy is never replaced: {err:?}");
    assert!(fs::symlink_metadata(&dest).unwrap().file_type().is_symlink(), "the racing junction is preserved");
    assert!(!missing_target.exists(), "the junction target is not created");
    assert!(!dest.exists(), "the junction is still dangling");
    let names: Vec<String> = fs::read_dir(dest.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, vec!["a.bin".to_string()], "no partial is left: {names:?}");
    fs::remove_dir(&dest).unwrap();
}

#[test]
fn materialize_refuses_an_existing_destination_directory_and_keeps_copy_for_a_missing_destination() {
    let s = Scratch::new();
    let data = bytes(40_000, 13);
    let src = s.write_src("a.bin", &data);
    let hash = {
        let mut cas = Cas::open_with_linker(s.store(), Box::new(CrossVolumeLinker)).unwrap();
        cas.import(&src, &ImportOptions { copy: CopyPolicy::allow(), ..opts() }).unwrap().hash
    };
    let cas = Cas::open_with_linker(s.store(), Box::new(CrossVolumeLinker)).unwrap();

    let existing_dir = s.engine("copy/existing.bin");
    fs::create_dir_all(&existing_dir).unwrap();
    fs::write(existing_dir.join("user.txt"), b"user directory data").unwrap();
    let err = cas.materialize(&hash, &existing_dir, CopyPolicy::allow()).unwrap_err();
    assert!(matches!(err, Error::DestinationExists { .. }), "an existing destination directory is refused: {err:?}");
    assert_eq!(fs::read(existing_dir.join("user.txt")).unwrap(), b"user directory data");

    let missing = s.engine("copy/missing.bin");
    let out = cas.materialize(&hash, &missing, CopyPolicy::allow()).unwrap();
    assert_eq!(out.placement, Placement::Copied);
    assert_eq!(fs::read(&missing).unwrap(), data);
    let names: Vec<String> = fs::read_dir(missing.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(names.iter().any(|n| n == "existing.bin"), "{names:?}");
    assert!(names.iter().any(|n| n == "missing.bin"), "{names:?}");
    assert!(!names.iter().any(|n| n.starts_with(".plinth-partial-") || n.ends_with(".plinth-partial")), "no partial is left after copy success: {names:?}");
    assert_eq!(names.len(), 2, "{names:?}");
}

#[cfg(windows)]
#[test]
fn materialize_copy_publish_supports_a_long_windows_destination_path() {
    let s = Scratch::new();
    let data = bytes(20_000, 18);
    let src = s.write_src("a.bin", &data);
    let hash = {
        let mut cas = Cas::open_with_linker(s.store(), Box::new(CrossVolumeLinker)).unwrap();
        cas.import(&src, &ImportOptions { copy: CopyPolicy::allow(), ..opts() }).unwrap().hash
    };
    let cas = Cas::open_with_linker(s.store(), Box::new(CrossVolumeLinker)).unwrap();
    let dest = s.engine("copy").join(format!("{}.bin", "a".repeat(240)));
    assert!(dest.as_os_str().len() > 260, "the destination path exceeds MAX_PATH: {}", dest.display());
    let out = cas.materialize(&hash, &dest, CopyPolicy::allow()).unwrap();
    assert_eq!(out.placement, Placement::Copied);
    assert_eq!(fs::read(&dest).unwrap(), data);
    let names: Vec<String> = fs::read_dir(dest.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names.len(), 1, "no partial is left: {names:?}");
}

#[cfg(unix)]
#[test]
fn materialize_refuses_a_dangling_symlink_destination_and_preserves_it() {
    let s = Scratch::new();
    let data = bytes(30_000, 14);
    let src = s.write_src("a.bin", &data);
    let hash = {
        let mut cas = Cas::open_with_linker(s.store(), Box::new(CrossVolumeLinker)).unwrap();
        cas.import(&src, &ImportOptions { copy: CopyPolicy::allow(), ..opts() }).unwrap().hash
    };
    let cas = Cas::open_with_linker(s.store(), Box::new(CrossVolumeLinker)).unwrap();
    let dest = s.engine("copy/a.bin");
    fs::create_dir_all(dest.parent().unwrap()).unwrap();
    let missing_target = s.src("missing-symlink-target");
    assert!(!missing_target.exists());
    std::os::unix::fs::symlink(&missing_target, &dest).unwrap();
    assert!(fs::symlink_metadata(&dest).unwrap().file_type().is_symlink());
    assert!(!dest.exists(), "a dangling symlink does not exist by Path::exists");

    let err = cas.materialize(&hash, &dest, CopyPolicy::allow()).unwrap_err();
    assert!(matches!(err, Error::DestinationExists { .. }), "a dangling symlink destination is refused: {err:?}");
    assert!(fs::symlink_metadata(&dest).unwrap().file_type().is_symlink(), "the user's symlink is preserved");
    assert_eq!(fs::read_link(&dest).unwrap(), missing_target, "the symlink target is unchanged");
    assert!(!missing_target.exists(), "the dangling target is not created");
    let names: Vec<String> = fs::read_dir(dest.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, vec!["a.bin".to_string()], "no partial is left: {names:?}");
    fs::remove_file(&dest).unwrap();
}

#[cfg(windows)]
#[test]
fn materialize_refuses_a_dangling_junction_destination_and_preserves_it() {
    let s = Scratch::new();
    let data = bytes(30_000, 15);
    let src = s.write_src("a.bin", &data);
    let hash = {
        let mut cas = Cas::open_with_linker(s.store(), Box::new(CrossVolumeLinker)).unwrap();
        cas.import(&src, &ImportOptions { copy: CopyPolicy::allow(), ..opts() }).unwrap().hash
    };
    let cas = Cas::open_with_linker(s.store(), Box::new(CrossVolumeLinker)).unwrap();
    // A Windows path with a forward-slash component would be parsed as a cmd switch by mklink.
    let dest = s.engine("copy").join("a.bin");
    fs::create_dir_all(dest.parent().unwrap()).unwrap();
    let missing_target = s.src("missing-junction-target");
    assert!(!missing_target.exists());
    let output = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&dest)
        .arg(&missing_target)
        .output()
        .expect("run cmd mklink /J");
    assert!(
        output.status.success(),
        "this test needs a real Windows junction (mklink /J): status={:?} stdout={} stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(fs::symlink_metadata(&dest).unwrap().file_type().is_symlink(), "the junction is a reparse point");
    assert!(!dest.exists(), "a dangling junction does not exist by Path::exists");

    let err = cas.materialize(&hash, &dest, CopyPolicy::allow()).unwrap_err();
    assert!(matches!(err, Error::DestinationExists { .. }), "a dangling junction destination is refused: {err:?}");
    assert!(fs::symlink_metadata(&dest).unwrap().file_type().is_symlink(), "the user's junction is preserved");
    assert!(!missing_target.exists(), "the dangling junction target is not created");
    assert!(!dest.exists(), "the junction is still dangling");
    let names: Vec<String> = fs::read_dir(dest.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, vec!["a.bin".to_string()], "no partial is left: {names:?}");
    fs::remove_dir(&dest).unwrap();
    assert!(fs::symlink_metadata(&dest).is_err(), "the test junction was removed itself, not its target");
}

#[cfg(unix)]
#[test]
fn cas_open_refuses_a_linked_store_root_spelled_with_a_trailing_slash_or_dot() {
    for suffix in ["/", "/."] {
        let s = Scratch::new();
        let outside = s.src("outside-spelling");
        fs::create_dir_all(&outside).unwrap();
        let link = s.store();
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        let spelling = PathBuf::from(format!("{}{suffix}", link.display()));
        let err = match Cas::open(&spelling) {
            Ok(_) => panic!("a linked store root with suffix {suffix:?} must be refused"),
            Err(e) => e,
        };
        assert!(matches!(err, Error::OutsideRoot { .. }), "{suffix}: {err:?}");
        assert!(!outside.join("sha256").exists() && !outside.join("tmp").exists(), "{suffix}: nothing created outside");
        fs::remove_file(&link).unwrap();
    }
}

#[test]
fn saving_the_index_does_not_touch_a_preexisting_sibling_temp_entry() {
    for as_dir in [false, true] {
        let s = Scratch::new();
        let mut cas = Cas::open(s.store()).unwrap();
        let user_tmp = s.store().join("index.json.tmp");
        if as_dir {
            fs::create_dir(&user_tmp).unwrap();
            fs::write(user_tmp.join("note.txt"), b"user notes").unwrap();
        } else {
            fs::write(&user_tmp, b"user temp file").unwrap();
        }
        let src = s.write_src("a.bin", b"index save");
        cas.import(&src, &opts()).unwrap();
        if as_dir {
            assert_eq!(fs::read(user_tmp.join("note.txt")).unwrap(), b"user notes", "sibling temp directory untouched");
        } else {
            assert_eq!(fs::read(&user_tmp).unwrap(), b"user temp file", "sibling temp file untouched");
        }
        assert!(s.store().join("index.json").is_file());
    }
}

#[test]
fn gc_removes_an_abandoned_hidden_index_temp_left_in_tmp() {
    let s = Scratch::new();
    let mut cas = Cas::open(s.store()).unwrap();
    let stale = s.store().join("tmp").join(".index.json.tmp-1-abc-0");
    fs::write(&stale, b"interrupted index").unwrap();
    let report = cas.gc(false).unwrap();
    assert!(report.items.iter().any(|i| i.kind == GcKind::TmpLeftover && i.path == stale), "{:?}", report.items);
    cas.gc(true).unwrap();
    assert!(!stale.exists(), "GC cleans an interrupted index temp staged under tmp");
}
