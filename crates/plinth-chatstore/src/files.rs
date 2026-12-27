//! Attachments: one file per content, named by its SHA-256. The name a file came with is only a label in the database, so
//! nothing a user or an import says ever becomes part of a path.

use crate::error::{Error, Result};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};

pub(crate) enum Files {
    Dir(PathBuf),
    /// A temporary conversation: its attachments never reach a disk.
    Memory(HashMap<String, Vec<u8>>),
}

pub(crate) fn sha256(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

pub(crate) fn is_hash(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// A folder only its owner can read. On Windows the user's profile already says so.
pub(crate) fn private_dir(dir: &Path) -> std::io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(dir)
}

/// Makes a rename in `dir` survive a power cut. Windows has no such call for a folder; NTFS journals the rename itself.
pub(crate) fn sync_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    std::fs::File::open(dir)?.sync_all()?;
    let _ = dir;
    Ok(())
}

impl Files {
    /// Stores the bytes and returns their hash: a temporary file, flushed and read back, then renamed. The caller commits the
    /// reference afterwards; a file whose reference never came is removed by the next [`sweep`](Files::sweep).
    pub fn put(&mut self, bytes: &[u8]) -> Result<String> {
        let hash = sha256(bytes);
        match self {
            Files::Memory(map) => {
                map.entry(hash.clone()).or_insert_with(|| bytes.to_vec());
            }
            Files::Dir(dir) => {
                let path = dir.join(&hash);
                if std::fs::read(&path).is_ok_and(|b| b == bytes) {
                    return Ok(hash);
                }
                private_dir(dir)?;
                let tmp = dir.join(format!("{hash}.tmp"));
                let written = (|| {
                    let mut f = std::fs::File::create(&tmp)?;
                    f.write_all(bytes)?;
                    f.sync_all()?;
                    drop(f);
                    if sha256(&std::fs::read(&tmp)?) != hash {
                        return Err(Error::Io(0));
                    }
                    std::fs::rename(&tmp, &path)?;
                    sync_dir(dir)?;
                    Ok(())
                })();
                if let Err(e) = written {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(e);
                }
            }
        }
        Ok(hash)
    }

    /// The bytes of `hash`, checked against it: a file that changed on the disk is an error, not another picture.
    pub fn read(&self, hash: &str) -> Result<Vec<u8>> {
        if !is_hash(hash) {
            return Err(Error::NotFound);
        }
        let bytes = match self {
            Files::Memory(map) => map.get(hash).cloned().ok_or(Error::NotFound)?,
            Files::Dir(dir) => std::fs::read(dir.join(hash))?,
        };
        if sha256(&bytes) != hash {
            return Err(Error::Io(0));
        }
        Ok(bytes)
    }

    /// Removes every attachment that is not in `keep` and every unfinished temporary file. Anything else in the folder is not
    /// ours and stays. Returns how many went and how many should have gone but could not.
    pub fn sweep(&mut self, keep: &HashSet<String>) -> Result<(usize, usize)> {
        match self {
            Files::Memory(map) => {
                let before = map.len();
                map.retain(|hash, _| keep.contains(hash));
                Ok((before - map.len(), 0))
            }
            Files::Dir(dir) => {
                let entries = match std::fs::read_dir(dir) {
                    Ok(e) => e,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((0, 0)),
                    Err(e) => return Err(e.into()),
                };
                let (mut gone, mut left) = (0, 0);
                for entry in entries {
                    let entry = entry?;
                    let Ok(name) = entry.file_name().into_string() else { continue };
                    let unused = is_hash(&name) && !keep.contains(&name);
                    let unfinished = name.strip_suffix(".tmp").is_some_and(is_hash);
                    if unused || unfinished {
                        match std::fs::remove_file(entry.path()) {
                            Ok(()) => gone += 1,
                            Err(_) => left += 1,
                        }
                    }
                }
                Ok((gone, left))
            }
        }
    }
}

/// Whether the folder holds any attachment at all.
pub(crate) fn any_in(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|mut d| d.any(|e| e.is_ok_and(|e| e.file_name().to_str().is_some_and(is_hash))))
}
