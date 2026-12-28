//! The saved conversations of the chat page: messages as a tree of versions, their attachments, and the one place a request takes
//! its messages from. A small crate of its own, so its tests do not build the desktop app and nothing but `plinth-desktop`
//! links SQLite.
//!
//! In the data folder the caller names: `chat/chat.db`, `chat/files/<sha256>` and `chat/chat.lock`. One [`ChatStore`] at a time
//! has them open. A call may wait for the disk, so an async caller runs it on a blocking thread.
//!
//! **A turn.** [`begin_turn`](ChatStore::begin_turn) saves the user message and an empty reply and returns what to send, all from
//! one transaction. [`append`](ChatStore::append) takes the text as it streams and writes it about once a second.
//! [`finish`](ChatStore::finish) writes how it ended. A process that dies in between leaves the reply with the text of the last
//! write, and the next start marks it interrupted.
//!
//! **Deleting** hides first: [`delete_message`](ChatStore::delete_message) and
//! [`delete_conversation`](ChatStore::delete_conversation) can be undone until they are purged. The caller keeps the time (ten
//! seconds in the page) and then purges. What is still hidden at the next start is purged then, because the button to undo it is
//! gone. Purged text is overwritten in the file.
//!
//! **A temporary conversation** is the same store in memory ([`ChatStore::temporary`]). Nothing of it reaches a disk through this
//! crate. The store keeps no drafts and no thumbnails for either kind, so the page must keep those of a temporary conversation in
//! its own memory too.
//!
//! **The log** gets ids, counts and error codes, never a title, a text or a file name; [`Error`] carries none either.

mod error;
mod files;
mod model;
mod open;
mod store;
mod transfer;
mod tree;
mod turns;

#[cfg(test)]
mod perf;
#[cfg(test)]
mod tests;

pub use error::{Error, ImportFault, Result};
pub use model::*;
pub use store::{ChatStore, OpenReport};

/// Milliseconds since 1970, the unit of every time in the store and of [`ChatStore::purge_deleted`].
pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}
