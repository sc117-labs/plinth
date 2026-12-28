//! The errors of the chat store. None of them ever carries a title, a message, a file name or an SQL parameter: only a fixed
//! sentence and a number, so any of them may be written to the log.

/// What went wrong. The numbers are SQLite's extended result code, or the operating system's own code for a file error.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("the chat store of this data folder is already open")]
    InUse,
    #[error("the chat database is locked by another program (code {0})")]
    Busy(i32),
    #[error("the disk is full (code {0})")]
    DiskFull(i32),
    #[error("the chat store cannot be opened or written: no permission (code {0})")]
    Access(i32),
    #[error("reading or writing the chat store failed (code {0})")]
    Io(i32),
    /// Seen while the store was in use. Nothing is rebuilt here: the next [`ChatStore::open`](crate::ChatStore::open) checks the
    /// whole file and sets it aside if the damage is real.
    #[error("the chat database is damaged (code {0})")]
    Corrupt(i32),
    /// The damaged files could not all be moved, so everything stays where it was and no new database was made.
    #[error("the damaged chat database could not be set aside; nothing was replaced (code {0})")]
    PreserveFailed(i32),
    #[error("the chat database was written by a newer Plinth (version {found}, this one knows {supported}); it is read-only here")]
    Newer { found: i64, supported: i64 },
    #[error("the conversation, message, file or deletion does not exist")]
    NotFound,
    /// The page works from an old view of the conversation. Nothing was written.
    #[error("the conversation changed (it is at version {current} now)")]
    Conflict { current: i64 },
    #[error("the reply is not being generated")]
    NotGenerating,
    #[error("the conversation has no target to send to")]
    NoTarget,
    #[error("a field that may hold a secret is not stored in the chat database")]
    SecretField,
    /// A JSON export that is, or would be, larger than what can be read back. Nothing is cut short to make it fit. For an export
    /// that is given up before it is written, `size` is what its text and attachments alone would take.
    #[error("the conversation takes {size} bytes as a file; the limit is {limit}")]
    TooLarge { size: u64, limit: u64 },
    #[error("not accepted: {0}")]
    Invalid(&'static str),
    /// A file that is not imported, and what is wrong with it.
    #[error("not accepted: {1}")]
    Import(ImportFault, &'static str),
    #[error("the chat database refused the operation (code {0})")]
    Database(i32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportFault {
    /// Something else than a conversation of Plinth.
    NotPlinth,
    /// Another format, or the version of a newer Plinth.
    Version,
    /// It was a conversation of Plinth, but it was cut off or changed since.
    Damaged,
}

pub type Result<T> = std::result::Result<T, Error>;

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Error {
        use rusqlite::ErrorCode as C;
        match e {
            rusqlite::Error::QueryReturnedNoRows => Error::NotFound,
            rusqlite::Error::SqliteFailure(e, _) => {
                let n = e.extended_code.get();
                match e.code {
                    C::DatabaseBusy | C::DatabaseLocked => Error::Busy(n),
                    C::DiskFull => Error::DiskFull(n),
                    C::PermissionDenied | C::ReadOnly | C::CannotOpen | C::AuthorizationForStatementDenied => Error::Access(n),
                    C::SystemIoFailure => Error::Io(n),
                    C::DatabaseCorrupt | C::NotADatabase => Error::Corrupt(n),
                    _ => Error::Database(n),
                }
            }
            // a column that does not have the type this version expects; the message would quote the value, so it is dropped
            _ => Error::Database(0),
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Error {
        use std::io::ErrorKind as K;
        let n = e.raw_os_error().unwrap_or(0);
        match e.kind() {
            K::NotFound => Error::NotFound,
            K::StorageFull | K::QuotaExceeded => Error::DiskFull(n),
            K::PermissionDenied | K::ReadOnlyFilesystem => Error::Access(n),
            _ => Error::Io(n),
        }
    }
}
