//! Small path-safety checks shared by cleanup and deletion paths.
//!
//! A cleanup may only remove something reached through plain directories. A symlink or a Windows
//! junction as an intermediate component redirects the path outside the library/root, so walking or
//! removing through it could delete unrelated user data. Links are checked with `symlink_metadata`
//! (never followed), and any Windows reparse point is conservatively treated as a link.

use std::fs;
use std::path::{Component, Path};

/// Whether this metadata describes a symbolic link, a Windows junction or another reparse point.
pub fn metadata_is_link(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// A plain directory (not a symlink, junction or other reparse point).
pub fn is_plain_directory(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && !metadata_is_link(&m))
}

/// A plain regular file (not a symlink, junction or other reparse point).
pub fn is_plain_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && !metadata_is_link(&m))
}

/// Whether `path` is a plain directory reached from `root` through plain directories only.
/// `root` itself may be an alias chosen by the person; every component below it is checked.
pub fn is_plain_directory_below(root: &Path, path: &Path) -> bool {
    let rel = match path.strip_prefix(root) {
        Ok(rel) if !rel.as_os_str().is_empty() => rel,
        _ => return false,
    };
    let mut cur = root.to_path_buf();
    let mut last = None;
    for part in rel.components() {
        let Component::Normal(name) = part else { return false };
        cur.push(name);
        last = Some(cur.clone());
    }
    let Some(last) = last else { return false };
    let mut parent = last.parent();
    let mut expected = root.to_path_buf();
    // Check every ancestor between root and the leaf, then the leaf itself.
    let rel_parent = last.strip_prefix(root).ok().and_then(|r| r.parent()).unwrap_or(Path::new(""));
    for part in rel_parent.components() {
        let Component::Normal(name) = part else { return false };
        expected.push(name);
        if !is_plain_directory(&expected) {
            return false;
        }
    }
    let _ = parent.take();
    is_plain_directory(&last)
}

/// Whether `path` is a plain regular file reached from `root` through plain directories only.
pub fn is_plain_file_below(root: &Path, path: &Path) -> bool {
    let rel = match path.strip_prefix(root) {
        Ok(rel) if !rel.as_os_str().is_empty() => rel,
        _ => return false,
    };
    let mut cur = root.to_path_buf();
    let comps: Vec<Component> = rel.components().collect();
    let Some((last, dirs)) = comps.split_last() else { return false };
    let Component::Normal(name) = last else { return false };
    for part in dirs {
        let Component::Normal(n) = part else { return false };
        cur.push(n);
        if !is_plain_directory(&cur) {
            return false;
        }
    }
    cur.push(name);
    is_plain_file(&cur)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_checks_reject_links_and_non_plain_ancestors() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("root");
        let outside = d.path().join("outside");
        fs::create_dir_all(root.join("a/b")).unwrap();
        fs::create_dir_all(outside.join("b")).unwrap();
        fs::write(outside.join("b/x"), b"x").unwrap();
        assert!(is_plain_directory_below(&root, &root.join("a/b")));
        assert!(is_plain_file_below(&root, &root.join("a/b/x").with_file_name("none")) == false);
        #[cfg(windows)]
        let linked = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(root.join("a/link").to_string_lossy().replace('/', "\\"))
            .arg(outside.to_string_lossy().replace('/', "\\"))
            .status()
            .is_ok_and(|s| s.success());
        #[cfg(windows)]
        if !linked { return; }
        #[cfg(unix)]
        let _ = std::os::unix::fs::symlink(&outside, root.join("a/link"));
        assert!(!is_plain_directory_below(&root, &root.join("a/link")));
        assert!(!is_plain_directory_below(&root, &root.join("a/link/b")));
        assert!(!is_plain_file_below(&root, &root.join("a/link/b/x")));
        #[cfg(windows)]
        let _ = fs::remove_dir(root.join("a/link"));
        #[cfg(unix)]
        let _ = fs::remove_file(root.join("a/link"));
    }
}
