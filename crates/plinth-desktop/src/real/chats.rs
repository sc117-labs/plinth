//! The saved conversations of the chat page and the turns sent from them. The page names a conversation, a message and the version
//! it shows; what is sent, where and with which key is decided here, from `plinth-chatstore` and the saved service.
//!
//! `turn.rs` runs one reply, `compact.rs` has notes made that stand for earlier messages, `cloud.rs` is the client of a cloud service, `own.rs` is what a conversation
//! sets for itself, `assistants.rs` has the templates for that, `cmds.rs` has the commands. A local reply goes through
//! `chat::open_local`, the same way as the chat test page.

mod assistants;
mod cloud;
pub mod cmds;
mod compact;
pub(super) mod own;
mod turn;
#[cfg(test)]
pub(super) mod tests;

use super::{errors::coded, state::App};
use plinth_chatstore::{ChatStore, ConversationId, Error, ImportFault, MessageId, OpenReport};
use plinth_core::msg::{Code, Coded};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tauri::{AppHandle, Emitter};
use tokio::sync::{oneshot, watch};

/// How long the usage and `[DONE]` may take after a finish reason. Some services send neither and leave the connection open.
const TAIL: Duration = Duration::from_secs(5);
/// How long a deletion can be undone.
const UNDO: Duration = Duration::from_secs(10);
/// How long a purge that failed waits before it tries again.
const PURGE_AGAIN: Duration = Duration::from_secs(60);
/// How long closing Plinth waits for the replies in progress to be saved. What is not saved by then is marked interrupted at the
/// next start.
const CLOSE_LIMIT: Duration = Duration::from_secs(5);
/// The ids of temporary conversations start here (`ChatStore::temporary`), so an id says by itself which store it belongs to.
const TEMPORARY_FROM: i64 = 1 << 40;

pub struct Chats {
    dir: PathBuf,
    saved: tokio::sync::Mutex<Saved>,
    temporary: Mutex<Option<Arc<ChatStore>>>,
    turns: Mutex<Turns>,
    /// Held while the file of the assistants is read or written. Whether that has happened since Plinth started.
    assistants: tokio::sync::Mutex<bool>,
    /// The Office files that are being read, by the name the page gave the reading.
    reading: Mutex<HashMap<String, oneshot::Sender<()>>>,
    /// How many turns there are, for `close` to wait on.
    count: watch::Sender<usize>,
    undo: Duration,
    tail: Duration,
    /// What the tests use instead of the Credential Manager. Without one there is no service.
    #[cfg(test)]
    service: Mutex<Option<cloud::Service>>,
    /// How many of the next writes of words, and of the ends of replies, report a failure.
    #[cfg(test)]
    failing_writes: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    failing_ends: std::sync::atomic::AtomicUsize,
}

/// Why Plinth closes its conversations.
#[derive(Clone, Copy, PartialEq)]
pub enum Leaving {
    /// It quits.
    Quit,
    /// The installer of an update is started. That can fail, and then Plinth goes on.
    Install,
}

enum Saved {
    /// Not asked for yet: nothing is made in the data folder before the page needs it.
    Unopened,
    Open(Arc<ChatStore>, OpenReport),
    Failed(Error),
    Closed,
}

#[derive(Default)]
struct Turns {
    /// Plinth is about to quit or to install an update: no turn may begin.
    closing: bool,
    running: HashMap<String, Running>,
}

struct Running {
    conversation: ConversationId,
    /// Known once the turn is saved.
    reply: Option<MessageId>,
    /// It writes no reply but summarizes the conversation.
    compacting: bool,
    stop: watch::Sender<bool>,
}

impl Chats {
    pub fn new(dir: PathBuf) -> Chats {
        Chats {
            dir,
            saved: tokio::sync::Mutex::new(Saved::Unopened),
            temporary: Mutex::default(),
            turns: Mutex::default(),
            assistants: Default::default(),
            reading: Mutex::default(),
            count: watch::Sender::new(0),
            undo: UNDO,
            tail: TAIL,
            #[cfg(test)]
            service: Mutex::default(),
            #[cfg(test)]
            failing_writes: Default::default(),
            #[cfg(test)]
            failing_ends: Default::default(),
        }
    }

    /// The saved conversations, opened by the first call. Opening checks the whole database, so it runs on a blocking thread;
    /// calls that come meanwhile wait for it.
    async fn saved(&self) -> Result<Arc<ChatStore>, Coded> {
        let mut saved = self.saved.lock().await;
        if matches!(*saved, Saved::Unopened) {
            let dir = self.dir.clone();
            let opened = tokio::task::spawn_blocking(move || ChatStore::open(&dir)).await.unwrap_or(Err(Error::Database(0)));
            *saved = match opened {
                Ok((store, report)) => Saved::Open(Arc::new(store), report),
                Err(e) => Saved::Failed(e),
            };
        }
        match &*saved {
            Saved::Open(store, _) => Ok(store.clone()),
            Saved::Failed(e) => Err(store_error(e.clone())),
            Saved::Unopened | Saved::Closed => Err(Coded::new(Code::ChatClosing)),
        }
    }

    /// What opening the store found, for the page to tell. `retry` opens it again after a failure.
    async fn status(&self, retry: bool) -> Value {
        if retry {
            let mut saved = self.saved.lock().await;
            if matches!(*saved, Saved::Failed(_)) {
                *saved = Saved::Unopened;
            }
        }
        if let Err(e) = self.saved().await {
            return json!({ "state": "failed", "error": e.to_json() });
        }
        match &*self.saved.lock().await {
            Saved::Open(_, r) => json!({
                "state": "ready", "read_only": r.read_only, "preserved": r.preserved.as_ref().map(|p| p.to_string_lossy()),
                "interrupted": r.interrupted, "upgraded": r.upgraded,
            }),
            _ => json!({ "state": "failed", "error": Coded::new(Code::ChatClosing).to_json() }),
        }
    }

    /// The saved service, read for this one request.
    async fn service(&self) -> Result<cloud::Service, Coded> {
        #[cfg(test)]
        return self.service.lock().unwrap().clone().ok_or_else(|| super::byok::NoService::Missing.into());
        // the Credential Manager is slow, and another Plinth may be writing the entry
        #[cfg(not(test))]
        tokio::task::spawn_blocking(super::byok::service).await.unwrap_or(Err(super::byok::NoService::Unreadable)).map_err(Coded::from)
    }

    #[cfg(test)]
    fn fails_now(&self, left: &std::sync::atomic::AtomicUsize) -> bool {
        use std::sync::atomic::Ordering::SeqCst;
        let n = left.load(SeqCst);
        left.store(n.saturating_sub(1), SeqCst);
        n > 0
    }

    /// The store a conversation is in.
    async fn of(&self, id: ConversationId) -> Result<Arc<ChatStore>, Coded> {
        if id.0 < TEMPORARY_FROM {
            return self.saved().await;
        }
        self.temporary.lock().unwrap().clone().ok_or_else(|| Coded::new(Code::ChatNotFound))
    }

    /// The store of the temporary conversations: in memory, and gone with Plinth.
    fn temporary(&self) -> Result<Arc<ChatStore>, Coded> {
        if self.turns.lock().unwrap().closing {
            return Err(Coded::new(Code::ChatClosing));
        }
        let mut slot = self.temporary.lock().unwrap();
        if slot.is_none() {
            *slot = Some(Arc::new(ChatStore::temporary().map_err(store_error)?));
        }
        Ok(slot.clone().expect("made above"))
    }

    /// Asks one turn to stop. `false`: there is no such turn (any more).
    pub fn stop(&self, request: &str) -> bool {
        self.turns.lock().unwrap().running.get(request).is_some_and(|t| t.stop.send(true).is_ok())
    }

    fn stop_conversation(&self, id: ConversationId) {
        for t in self.turns.lock().unwrap().running.values().filter(|t| t.conversation == id) {
            t.stop.send_replace(true);
        }
    }

    /// The turn that is writing in a conversation: its request id and its reply.
    fn running(&self, id: ConversationId) -> Option<(String, MessageId)> {
        self.turns.lock().unwrap().running.iter().find(|(_, t)| t.conversation == id).and_then(|(request, t)| Some((request.clone(), t.reply?)))
    }

    /// The request that is summarizing a conversation.
    fn compacting(&self, id: ConversationId) -> Option<String> {
        self.turns.lock().unwrap().running.iter().find(|(_, t)| t.conversation == id && t.compacting).map(|(request, _)| request.clone())
    }

    /// Whether the saved conversations are those of a newer Plinth, which cannot be changed here.
    async fn read_only(&self) -> bool {
        matches!(&*self.saved.lock().await, Saved::Open(_, r) if r.read_only)
    }

    /// Before Plinth quits or installs an update: no new turn begins, those in progress are stopped and saved, then the database
    /// is closed. Bounded: a disk that hangs must not keep Plinth from quitting. The temporary conversations go when Plinth quits. For an
    /// installer they stay in memory, because nothing could bring them back if it does not start.
    pub async fn close(&self, leaving: Leaving) {
        {
            let mut turns = self.turns.lock().unwrap();
            turns.closing = true;
            turns.running.values().for_each(|t| {
                t.stop.send_replace(true);
            });
        }
        let mut count = self.count.subscribe();
        let _ = tokio::time::timeout(CLOSE_LIMIT, async {
            let _ = count.wait_for(|n| *n == 0).await;
            let saved = std::mem::replace(&mut *self.saved.lock().await, Saved::Closed);
            // the last connection to go writes the log into the database
            let _ = tokio::task::spawn_blocking(move || drop(saved)).await;
        })
        .await;
        if leaving == Leaving::Quit {
            *self.temporary.lock().unwrap() = None;
        }
    }

    /// The update was not installed after all and Plinth goes on: the conversations work again, the temporary ones too.
    pub async fn reopen(&self) {
        self.turns.lock().unwrap().closing = false;
        let mut saved = self.saved.lock().await;
        if matches!(*saved, Saved::Closed) {
            *saved = Saved::Unopened;
        }
    }

    /// Purges what can no longer be undone, ten seconds from now. If that fails it is tried again until it works; whatever is left
    /// when Plinth quits is purged when the store opens.
    fn purge_later(&self, store: &Arc<ChatStore>) {
        let (store, undo) = (Arc::downgrade(store), self.undo);
        tokio::spawn(async move {
            // a little later than the undo time, which is measured by another clock
            let mut wait = undo + Duration::from_millis(100);
            loop {
                tokio::time::sleep(wait).await;
                let Some(store) = store.upgrade() else { return };
                let until = plinth_chatstore::now_ms() - undo.as_millis() as i64;
                if on(&store, move |s| s.purge_deleted(until)).await.is_ok() {
                    return;
                }
                wait = PURGE_AGAIN;
            }
        });
    }
}

/// Runs a call of the store on a blocking thread: any of them may wait for the disk, or for another call.
async fn on<T: Send + 'static>(store: &Arc<ChatStore>, f: impl FnOnce(&ChatStore) -> plinth_chatstore::Result<T> + Send + 'static) -> plinth_chatstore::Result<T> {
    let store = store.clone();
    tokio::task::spawn_blocking(move || f(&store)).await.unwrap_or(Err(Error::Database(0)))
}

/// The same, with the error as the page words it.
async fn ask<T: Send + 'static>(store: &Arc<ChatStore>, f: impl FnOnce(&ChatStore) -> plinth_chatstore::Result<T> + Send + 'static) -> Result<T, Coded> {
    on(store, f).await.map_err(store_error)
}

fn store_error(e: Error) -> Coded {
    match e {
        Error::InUse => Coded::new(Code::ChatStoreInUse),
        Error::Busy(n) => coded(Code::ChatStoreBusy, &[("code", json!(n))]),
        Error::DiskFull(_) => Coded::new(Code::ChatStoreDiskFull),
        Error::Access(n) => coded(Code::ChatStoreAccess, &[("code", json!(n))]),
        Error::Corrupt(n) => coded(Code::ChatStoreDamaged, &[("code", json!(n))]),
        Error::PreserveFailed(n) => coded(Code::ChatStoreNotSetAside, &[("code", json!(n))]),
        Error::Newer { .. } => Coded::new(Code::ChatStoreNewer),
        Error::NotFound => Coded::new(Code::ChatNotFound),
        Error::Conflict { current } => coded(Code::ChatChanged, &[("current", json!(current))]),
        Error::NoTarget => Coded::new(Code::ChatNoTarget),
        Error::TooLarge { size, limit } => coded(Code::ChatTooLarge, &[("size", json!(size)), ("limit", json!(limit))]),
        e @ (Error::Io(_) | Error::Database(_)) => coded(Code::ChatStoreFailed, &[("detail", json!(e.to_string()))]),
        Error::Import(fault, what) => {
            let code = match fault {
                ImportFault::NotPlinth => Code::ChatImportNotPlinth,
                ImportFault::Version => Code::ChatImportVersion,
                ImportFault::Damaged => Code::ChatImportDamaged,
            };
            coded(code, &[("detail", json!(what))])
        }
        e @ (Error::NotGenerating | Error::SecretField | Error::Invalid(_)) => coded(Code::ChatNotAccepted, &[("detail", json!(e.to_string()))]),
    }
}

/// Where a turn reports to: the page and the log. The tests collect both.
#[derive(Clone)]
struct Page {
    emit: Arc<dyn Fn(&str, Value) + Send + Sync>,
    log: Arc<dyn Fn(String) + Send + Sync>,
}

impl Page {
    fn of(app: &Arc<App>, h: &AppHandle) -> Page {
        let (app, h, to) = (app.clone(), h.clone(), h.clone());
        Page {
            emit: Arc::new(move |event, v| {
                let _ = to.emit(event, v);
            }),
            log: Arc::new(move |text| app.log(&h, "error", "chat", text)),
        }
    }
}
