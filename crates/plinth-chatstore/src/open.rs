//! Opening the database file: the version check, the damage check, the upgrade with its safety copy, and setting a damaged
//! database aside. Everything here runs under the store's own lock file, so no other Plinth has the files open.

use crate::error::{Error, Result};
use crate::files::{any_in, private_dir, sync_dir};
use rusqlite::config::DbConfig;
use rusqlite::{Connection, OpenFlags, TransactionBehavior};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The first SQLite with the fix for the WAL-reset bug, which could damage a database under load.
pub(crate) const MIN_SQLITE: i32 = 3_051_003;

/// The schema, one step per version: `MIGRATIONS[0]` makes version 1. A step that has shipped is never edited.
pub(crate) const MIGRATIONS: &[&str] = &[include_str!("schema.sql")];

/// Tables added without raising `user_version`: older versions only read and write the tables they know and leave these
/// alone. Every writable open makes sure they exist, so an old database gains them on its first open here, and opening the
/// same file again changes nothing.
pub(crate) const TOOLS_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS tool_calls (
  message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
  seq        INTEGER NOT NULL,
  round      INTEGER NOT NULL,
  at         INTEGER NOT NULL,
  call_id    TEXT NOT NULL,
  server     TEXT NOT NULL,
  tool       TEXT NOT NULL,
  function_name TEXT NOT NULL,
  arguments  TEXT NOT NULL,
  status     TEXT NOT NULL,
  result     TEXT,
  is_error   INTEGER NOT NULL DEFAULT 0,
  ms         INTEGER,
  extra      TEXT,
  PRIMARY KEY (message_id, seq)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS tool_calls_message ON tool_calls(message_id);

CREATE TABLE IF NOT EXISTS conversation_tools (
  conversation_id INTEGER PRIMARY KEY REFERENCES conversations(id) ON DELETE CASCADE,
  search INTEGER NOT NULL DEFAULT 0,
  mcp    TEXT NOT NULL DEFAULT '[]'
);

CREATE TABLE IF NOT EXISTS message_rounds (
  message_id       INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
  round            INTEGER NOT NULL,
  at               INTEGER NOT NULL,
  reasoning        TEXT NOT NULL DEFAULT '',
  reasoning_field  TEXT NOT NULL DEFAULT 'reasoning_content',
  extras           TEXT,
  PRIMARY KEY (message_id, round)
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS imported_messages (
  message_id INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE
) WITHOUT ROWID;
";

/// How long a write waits for a lock another program holds (a backup tool, a database viewer) before it is [`Error::Busy`].
pub(crate) const BUSY_WAIT: Duration = Duration::from_secs(2);

const DB: &str = "chat.db";
const FILES: &str = "files";
/// `chat.db.before-v2`: the database as it was before the upgrade to version 2.
const SNAPSHOT: &str = "chat.db.before-v";
/// In a `damaged-*` folder: the files are still being moved into it.
const MOVING: &str = ".moving";

pub(crate) struct Opened {
    pub conn: Connection,
    /// Set when a newer version wrote the file: its version.
    pub newer: Option<i64>,
    pub preserved: Option<PathBuf>,
    pub upgraded: bool,
}

pub(crate) fn check_sqlite() -> Result<()> {
    if rusqlite::version_number() < MIN_SQLITE {
        return Err(Error::Invalid("this SQLite is older than 3.51.3 and can damage a WAL database"));
    }
    Ok(())
}

/// Takes the store's lock for as long as the file lives. The operating system lets it go when the process ends, however it ends.
pub(crate) fn lock(chat: &Path) -> Result<File> {
    let f = File::options().create(true).truncate(false).read(true).write(true).open(chat.join("chat.lock"))?;
    match f.try_lock() {
        Ok(()) => Ok(f),
        Err(std::fs::TryLockError::WouldBlock) => Err(Error::InUse),
        Err(std::fs::TryLockError::Error(e)) => Err(e.into()),
    }
}

pub(crate) fn open(chat: &Path, migrations: &[&str]) -> Result<Opened> {
    let mut preserved = resume_preserve(chat)?;
    let db = chat.join(DB);
    let size = size_of(&db)?;
    let supported = migrations.len() as i64;

    let mut fresh = size == 0;
    if fresh {
        // The database is gone but what belongs to it is not. SQLite would delete the old WAL when it makes the new file, and the
        // first sweep would remove every attachment, so they are set aside like a damaged database.
        // An old rollback journal would even be played back into the new file.
        if size_of(&chat.join("chat.db-wal"))? > 0 || size_of(&chat.join("chat.db-journal"))? > 0 || any_in(&chat.join(FILES)) || !snapshots(chat)?.is_empty() {
            preserved = Some(preserve(chat)?);
        }
    } else {
        // Ask before SQLite does: on Linux its shared-memory file takes over the mode of a read-only database, stays behind, and
        // then keeps the store closed after the database itself can be written again.
        drop(File::options().write(true).open(&db)?);
        match look(&db, supported) {
            Ok(Look::Newer(conn, found)) => return Ok(Opened { conn, newer: Some(found), preserved, upgraded: false }),
            Ok(Look::Good) => {}
            Err(Error::Corrupt(code)) => {
                log::error!("chat store: the database is damaged (code {code}); setting it aside");
                preserved = Some(preserve(chat)?);
                fresh = true;
            }
            Err(e) => return Err(e),
        }
    }

    let (mut conn, version) = writer(&db, fresh, supported)?;
    let steps = migrations.get(version..).ok_or(BAD_VERSION)?;
    let upgraded = version > 0 && !steps.is_empty();
    if upgraded {
        snapshot(&conn, chat, supported)?;
    }
    if !steps.is_empty() {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if upgraded {
            tx.execute("INSERT OR IGNORE INTO snapshot_files SELECT DISTINCT hash FROM message_files", [])?;
        }
        for step in steps {
            tx.execute_batch(step)?;
        }
        tx.pragma_update(None, "user_version", supported)?;
        tx.commit()?;
        log::info!("chat store: schema {version} -> {supported}");
    }
    Ok(Opened { conn, newer: None, preserved, upgraded })
}

const BAD_VERSION: Error = Error::Invalid("the version number of chat.db is not one Plinth writes");

/// The version in the file as the number of steps it has had; `None` when a newer Plinth wrote it. No Plinth writes a negative
/// one. That is neither an empty database nor proof of damage, so it is refused and the files stay as they are.
pub(crate) fn steps_done(found: i64, supported: i64) -> Result<Option<usize>> {
    if found > supported {
        return Ok(None);
    }
    usize::try_from(found).map(Some).map_err(|_| BAD_VERSION)
}

/// The connection that writes, and the version of the database. The version is read again and checked before anything is set:
/// another program could have changed it since [`look`].
pub(crate) fn writer(db: &Path, fresh: bool, supported: i64) -> Result<(Connection, usize)> {
    let mut flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    if fresh {
        flags |= OpenFlags::SQLITE_OPEN_CREATE;
    }
    let conn = Connection::open_with_flags(db, flags)?;
    // SQLite falls back to reading without an error; the first write would then fail much later
    if conn.is_readonly("main")? {
        return Err(Error::Access(rusqlite::ffi::SQLITE_READONLY));
    }
    // until the version is known to be ours, closing must not write the WAL into the database
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
    conn.busy_timeout(BUSY_WAIT)?;
    let found = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    let version = steps_done(found, supported)?.ok_or(Error::Newer { found, supported })?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, false)?;
    configure(&conn, true)?;
    Ok((conn, version))
}

/// The settings every connection has. `disk` is false for a temporary conversation, which has no journal to choose.
pub(crate) fn configure(conn: &Connection, disk: bool) -> Result<()> {
    conn.busy_timeout(BUSY_WAIT)?;
    conn.pragma_update(None, "foreign_keys", true)?;
    // deleted text is overwritten with zeros, not only unlinked
    conn.pragma_update_and_check(None, "secure_delete", true, |_| Ok(()))?;
    // sorting never spills into a temporary file: a temporary conversation must not reach the disk that way either
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    if disk {
        let mode: String = conn.pragma_update_and_check(None, "journal_mode", "WAL", |r| r.get(0))?;
        if mode != "wal" {
            return Err(Error::Invalid("this folder cannot hold a WAL database (a network drive?)"));
        }
        conn.pragma_update(None, "synchronous", "FULL")?;
    }
    Ok(())
}

enum Look {
    Good,
    Newer(Connection, i64),
}

/// Reads the version and checks the whole file through a connection that cannot write, so a newer database is not touched and a
/// damaged one is not changed before it is set aside. `Error::Corrupt` means SQLite itself says the file is damaged; a lock, a
/// permission or an I/O error is returned as what it is.
fn look(db: &Path, supported: i64) -> Result<Look> {
    match look_with(db, OpenFlags::SQLITE_OPEN_READ_ONLY, supported) {
        // An unfinished rollback journal (Plinth died while it made the file) can only be rolled back by a writer.
        Err(Error::Access(_)) => look_with(db, OpenFlags::SQLITE_OPEN_READ_WRITE, supported),
        other => other,
    }
}

fn look_with(db: &Path, access: OpenFlags, supported: i64) -> Result<Look> {
    let conn = Connection::open_with_flags(db, access | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    // the last connection to close writes the WAL into the database and deletes it; a damaged pair must stay as it is
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
    conn.busy_timeout(BUSY_WAIT)?;
    let found: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if steps_done(found, supported)?.is_none() {
        if access.contains(OpenFlags::SQLITE_OPEN_READ_WRITE) {
            return Err(Error::Newer { found, supported });
        }
        return Ok(Look::Newer(conn, found));
    }
    let verdict: String = conn.query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?;
    if verdict != "ok" {
        return Err(Error::Corrupt(rusqlite::ffi::SQLITE_CORRUPT));
    }
    // ours gets its version in the transaction that makes its tables
    if found == 0 && conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get::<_, i64>(0))? > 0 {
        return Err(Error::Invalid("chat.db is a database of another program"));
    }
    Ok(Look::Good)
}

/// Copies the database with SQLite's backup API, checks the copy, and gives it its name last.
fn snapshot(conn: &Connection, chat: &Path, to: i64) -> Result<()> {
    let path = chat.join(format!("{SNAPSHOT}{to}"));
    let tmp = chat.join(format!("{SNAPSHOT}{to}.tmp"));
    let made = (|| {
        remove_if_there(&tmp)?;
        let mut copy = Connection::open(&tmp)?;
        rusqlite::backup::Backup::new(conn, &mut copy)?.run_to_completion(1024, Duration::ZERO, None)?;
        // one file on its own, without a WAL beside it
        copy.pragma_update_and_check(None, "journal_mode", "DELETE", |_| Ok(()))?;
        let verdict: String = copy.query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?;
        if verdict != "ok" {
            return Err(Error::Corrupt(rusqlite::ffi::SQLITE_CORRUPT));
        }
        copy.close().map_err(|(_, e)| e)?;
        File::options().write(true).open(&tmp)?.sync_all()?;
        std::fs::rename(&tmp, &path)?;
        sync_dir(chat)?;
        Ok(())
    })();
    if made.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    made
}

/// The copies made before upgrades (and what an interrupted copy left).
fn snapshots(chat: &Path) -> Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for e in std::fs::read_dir(chat)? {
        let e = e?;
        if e.file_name().to_str().is_some_and(|n| n.starts_with(SNAPSHOT)) {
            found.push(e.path());
        }
    }
    Ok(found)
}

/// The upgraded version has started once more without trouble: the copies and their hold on the attachments go.
pub(crate) fn drop_snapshots(conn: &Connection, chat: &Path) -> Result<()> {
    for path in snapshots(chat)? {
        std::fs::remove_file(path)?;
    }
    conn.execute("DELETE FROM snapshot_files", [])?;
    Ok(())
}

/// Moves the database, its WAL and SHM, its copies and its attachments into a new `damaged-<time>` folder: one complete set that
/// opens as it is, and that nothing here cleans up. All of it moves or none of it does.
fn preserve(chat: &Path) -> Result<PathBuf> {
    let now = crate::now_ms();
    let dir = (0..100)
        .map(|n| chat.join(if n == 0 { format!("damaged-{now}") } else { format!("damaged-{now}-{n}") }))
        .find(|d| !d.exists())
        .ok_or(Error::PreserveFailed(0))?;
    let begin = private_dir(&dir).and_then(|()| File::create(dir.join(MOVING))?.sync_all());
    if let Err(e) = begin {
        let _ = std::fs::remove_dir(&dir);
        return Err(failed(e));
    }
    move_set(chat, &dir)?;
    Ok(dir)
}

/// Finishes a move the last run did not (it was killed in the middle), before anything looks at what is left behind.
fn resume_preserve(chat: &Path) -> Result<Option<PathBuf>> {
    for e in std::fs::read_dir(chat)? {
        let dir = e?.path();
        if dir.join(MOVING).exists() {
            move_set(chat, &dir)?;
            return Ok(Some(dir));
        }
    }
    Ok(None)
}

fn move_set(chat: &Path, dir: &Path) -> Result<()> {
    let mut names: Vec<_> = ["chat.db-wal", "chat.db-shm", "chat.db-journal", DB, FILES].map(std::ffi::OsString::from).into();
    names.extend(snapshots(chat).map_err(|_| Error::PreserveFailed(0))?.iter().filter_map(|p| p.file_name().map(Into::into)));
    let mut moved = Vec::new();
    for name in names {
        let (from, to) = (chat.join(&name), dir.join(&name));
        if !from.exists() {
            continue;
        }
        if let Err(e) = rename_new(&from, &to) {
            // put everything back; the marker stays if that fails too, so the next start tries the move again
            let restored = moved.into_iter().rev().all(|(from, to): (PathBuf, PathBuf)| std::fs::rename(to, from).is_ok());
            if restored {
                let _ = std::fs::remove_file(dir.join(MOVING));
                let _ = std::fs::remove_dir(dir);
            }
            return Err(failed(e));
        }
        moved.push((from, to));
    }
    sync_dir(dir).and_then(|()| sync_dir(chat)).and_then(|()| std::fs::remove_file(dir.join(MOVING))).map_err(failed)
}

fn failed(e: std::io::Error) -> Error {
    Error::PreserveFailed(e.raw_os_error().unwrap_or(0))
}

/// A rename that never lands on something.
fn rename_new(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(test)]
    crate::tests::fail_rename_now()?;
    if to.exists() {
        return Err(std::io::ErrorKind::AlreadyExists.into());
    }
    std::fs::rename(from, to)
}

fn size_of(path: &Path) -> Result<u64> {
    match std::fs::metadata(path) {
        Ok(m) if m.is_file() => Ok(m.len()),
        Ok(_) => Err(Error::Invalid("chat.db is not a file")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(e) => Err(e.into()),
    }
}

fn remove_if_there(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}
