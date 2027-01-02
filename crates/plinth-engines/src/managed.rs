//! Shared validation for a library's managed `<library>/engines/<engine>` lineage.
//!
//! Installers, importers, desktop publication and pruning all write or remove folders below the
//! same managed directory. Every folder in that lineage (`engines`, `<engine>`) must be a plain
//! directory (no symbolic link, junction or other reparse point), and its canonical path must
//! still resolve to exactly `<canonical library root>/engines/<engine>`. The library root itself
//! may be an alias chosen by the person; only the managed lineage below it is constrained.

use std::path::{Component, Path, PathBuf};

use plinth_runtime::filelock::FileIdentity;

use crate::error::{Error, IoContext, Result};
use crate::library::Library;
use crate::types::EngineId;

/// Whether `path` is an ordinary directory (not a file, symlink, junction or unconfirmed reparse
/// point), judged without following its last component.
pub(crate) fn plain_directory(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir() && !crate::reparse::metadata_is_link(path, &meta))
}

fn component_matches(actual: &std::ffi::OsStr, expected: &str) -> bool {
    #[cfg(windows)]
    {
        actual.to_string_lossy().eq_ignore_ascii_case(expected)
    }
    #[cfg(not(windows))]
    {
        actual == std::ffi::OsStr::new(expected)
    }
}

fn canonical_relative_matches(root_canonical: &Path, path_canonical: &Path, expected: &[&str]) -> bool {
    let Ok(rel) = path_canonical.strip_prefix(root_canonical) else { return false };
    let comps: Vec<_> = rel.components().collect();
    comps.len() == expected.len()
        && comps.iter().zip(expected).all(|(component, want)| {
            matches!(component, Component::Normal(name) if component_matches(name, want))
        })
}

/// The identity of the directory at `path`, without following a link in its last component.
/// `None` for a link, a file, an unreadable path or a platform that cannot tell the identity.
pub(crate) fn directory_identity(path: &Path) -> Option<FileIdentity> {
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

/// The validated managed folder `<library>/engines/<engine>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ManagedEngineDir {
    pub(crate) path: PathBuf,
    pub(crate) canonical: PathBuf,
}

pub(crate) fn managed_engine_dir(lib: &Library, engine: EngineId) -> Option<ManagedEngineDir> {
    let root = lib.root();
    let root_canonical = std::fs::canonicalize(root).ok()?;
    let engines = root.join("engines");
    let parent = engines.join(engine.as_str());
    if !plain_directory(&engines) || !plain_directory(&parent) {
        return None;
    }
    let engines_canonical = std::fs::canonicalize(&engines).ok()?;
    let parent_canonical = std::fs::canonicalize(&parent).ok()?;
    if !canonical_relative_matches(&root_canonical, &engines_canonical, &["engines"])
        || !canonical_relative_matches(&root_canonical, &parent_canonical, &["engines", engine.as_str()])
    {
        return None;
    }
    Some(ManagedEngineDir { path: parent, canonical: parent_canonical })
}

fn ensure_plain_child_dir(parent: &Path, name: &str) -> Result<PathBuf> {
    let path = parent.join(name);
    for _ in 0..8 {
        match std::fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_dir() && !crate::reparse::metadata_is_link(&path, &meta) => return Ok(path),
            Ok(_) => {
                return Err(Error::Unsupported(format!(
                    "{} is a link, junction or not an ordinary folder; Plinth did not write through it",
                    path.display()
                )))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => match std::fs::create_dir(&path) {
                Ok(()) => return Ok(path),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(source) => return Err(Error::Io { path, source }),
            },
            Err(source) => return Err(Error::Io { path, source }),
        }
    }
    Err(Error::Unsupported(format!("{} could not be confirmed as an ordinary folder", path.display())))
}

pub(crate) fn ensure_managed_engine_dir(lib: &Library, engine: EngineId) -> Result<ManagedEngineDir> {
    let root = lib.root();
    std::fs::create_dir_all(root).at(root)?;
    let engines = ensure_plain_child_dir(root, "engines")?;
    let parent = ensure_plain_child_dir(&engines, engine.as_str())?;
    let root_canonical = std::fs::canonicalize(root).at(root)?;
    let engines_canonical = std::fs::canonicalize(&engines).at(&engines)?;
    let parent_canonical = std::fs::canonicalize(&parent).at(&parent)?;
    if !canonical_relative_matches(&root_canonical, &engines_canonical, &["engines"])
        || !canonical_relative_matches(&root_canonical, &parent_canonical, &["engines", engine.as_str()])
    {
        return Err(Error::Unsupported(format!(
            "{} does not resolve to the library's managed {} folder; Plinth did not write through it",
            parent.display(),
            engine.as_str()
        )));
    }
    Ok(ManagedEngineDir { path: parent, canonical: parent_canonical })
}

/// Whether `dir` is a plain direct child of the validated managed folder, with its canonical path
/// still directly below the canonical folder. Links and junctions are never followed.
pub(crate) fn is_plain_managed_child(managed: &ManagedEngineDir, dir: &Path) -> bool {
    if dir.parent() != Some(managed.path.as_path()) || !plain_directory(dir) {
        return false;
    }
    let Ok(canonical) = std::fs::canonicalize(dir) else { return false };
    canonical.parent() == Some(managed.canonical.as_path())
}
