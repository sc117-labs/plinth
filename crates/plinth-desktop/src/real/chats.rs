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
mod pi;
pub(crate) mod prompts;
pub(crate) mod search;
mod tools;
mod turn;
#[cfg(test)]
pub(super) mod tests;

use super::{errors::coded, state::App};
use plinth_chatstore::{ChatStore, ConversationId, Error, ImportFault, MessageId, OpenReport};
use plinth_core::msg::{Code, Coded};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tauri::{AppHandle, Emitter};
use tokio::sync::{mpsc, oneshot, watch};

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
    /// The Pi RPC host: one lazy child process per active Pi conversation.
    pi: pi::PiHost,
    /// File originals before Pi's write/edit, post hashes, diffs and per-reply undo, under the data folder.
    changes: Arc<pi::changes::Changes>,
    saved: tokio::sync::Mutex<Saved>,
    temporary: Mutex<Option<Arc<ChatStore>>>,
    turns: Mutex<Turns>,
    /// "本次对话内允许": (conversation, server, tool) -> destination, in memory only.
    grants: Mutex<HashMap<(ConversationId, String, String), String>>,
    /// Tool calls waiting for `chats_tool_decide`, by (request, seq).
    decisions: Mutex<HashMap<(String, i64), DecisionSlot>>,
    /// How long a search request may wait for its service.
    search_timeout: Duration,
    /// Held while the file of the assistants is read or written. Whether the first successful read since Plinth started has swept old pictures.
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
    /// The test store for the search keys (never the real Credential Manager).
    #[cfg(test)]
    pub(super) search_secrets: plinth_runtime::secrets::MemorySecrets,
    /// Where tests point the search client.
    #[cfg(test)]
    pub(super) search_base: Mutex<Option<String>>,
    /// Tests only: pause one search_config read so a test can end the call while the service is being read.
    #[cfg(test)]
    pub(super) search_config_gate: tokio::sync::Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
}

/// One tool call that waits for the page's decision. In memory only.
pub(super) struct DecisionSlot {
    pub conversation: ConversationId,
    /// Whether this call may be remembered for the conversation (inside writes/edits and reads may; outside writes never).
    pub remember_allowed: bool,
    pub tx: oneshot::Sender<Decision>,
}

/// The page's answer to one waiting call.
#[derive(Clone, Copy)]
pub(super) struct Decision {
    pub allow: bool,
    pub remember: bool,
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
    /// Pi turns only: lines the user adds to the running task are sent to the Pi child as `steer` commands.
    steer: Option<mpsc::UnboundedSender<String>>,
}

impl Chats {
    pub fn new(dir: PathBuf) -> Chats {
        Chats {
            pi: pi::PiHost::new(dir.clone()),
            changes: Arc::new(pi::changes::Changes::new(&dir)),
            dir,
            saved: tokio::sync::Mutex::new(Saved::Unopened),
            temporary: Mutex::default(),
            turns: Mutex::default(),
            grants: Mutex::default(),
            decisions: Mutex::default(),
            search_timeout: search::SILENCE,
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
            #[cfg(test)]
            search_secrets: Default::default(),
            #[cfg(test)]
            search_base: Mutex::default(),
            #[cfg(test)]
            search_config_gate: tokio::sync::Mutex::new(None),
        }
    }

    /// The executable path is handed in by the caller (the Pi component backend). Plinth never downloads or guesses one.
    pub fn set_pi_executable(&self, path: PathBuf) {
        self.pi.set_executable(Some(path));
    }

    pub fn clear_pi_executable(&self) {
        self.pi.set_executable(None);
    }

    /// What the Pi component status says the host should use: a healthy installed component first, else a compatible
    /// Pi already installed on this PC, else nothing. Keeps the host in step after install, uninstall and startup
    /// without touching the component itself.
    pub fn sync_pi_status(&self, status: &plinth_engines::pi_component::PiStatus) {
        if status.installed {
            if let Some(exe) = status.exe.clone() {
                self.set_pi_executable(exe);
                return;
            }
        }
        let local = plinth_engines::pi_component::local_pi().filter(|l| l.compatible);
        self.pi.set_local_executable(local);
    }

    /// Finds the pinned, healthy Pi executable under a library root at application start (or after the active library
    /// changes), else a compatible Pi already on this PC, wiring it into the host or clearing the old path.
    pub fn refresh_pi_executable(&self, root: &Path) -> bool {
        let exe = plinth_engines::pi_component::installed_exe(&plinth_engines::Library::new(root.to_path_buf()));
        if exe.is_some() {
            self.pi.set_executable(exe);
            return true;
        }
        let local = plinth_engines::pi_component::local_pi().filter(|l| l.compatible);
        let found = local.is_some();
        self.pi.set_local_executable(local);
        found
    }

    #[cfg(test)]
    pub(super) fn pi_executable_for_test(&self) -> Option<PathBuf> {
        self.pi.executable()
    }

    /// The saved conversations, opened by the first call. Opening checks the whole database, so it runs on a blocking thread;
    /// calls that come meanwhile wait for it.
    async fn saved(&self) -> Result<Arc<ChatStore>, Coded> {
        let mut saved = self.saved.lock().await;
        if matches!(*saved, Saved::Unopened) {
            let dir = self.dir.clone();
            let opened = tokio::task::spawn_blocking(move || ChatStore::open(&dir)).await.unwrap_or(Err(Error::Database(0)));
            *saved = match opened {
                Ok((store, report)) => {
                    let store = Arc::new(store);
                    // Conversations that were purged at startup must not leave their original snapshots behind.
                    if let Ok(ids) = store.conversation_ids() {
                        self.changes.retain_conversations(&ids);
                    }
                    Saved::Open(store, report)
                }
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

    /// Adds a line to a running Pi turn (only that turn's conversation; ordinary chat turns have no steer channel).
    pub(super) fn steer_pi(&self, id: ConversationId, request: &str, line: String) -> bool {
        let turns = self.turns.lock().unwrap_or_else(|p| p.into_inner());
        let Some(t) = turns.running.get(request) else { return false; };
        if t.conversation != id || t.compacting {
            return false;
        }
        t.steer.as_ref().is_some_and(|tx| tx.send(line).is_ok())
    }

    /// Asks one turn to stop. `false`: there is no such turn (any more).
    pub fn stop(&self, request: &str) -> bool {
        let stopped = self.turns.lock().unwrap_or_else(|p| p.into_inner()).running.get(request).is_some_and(|t| t.stop.send(true).is_ok());
        if stopped {
            self.drop_decisions_for(request);
        }
        stopped
    }

    fn stop_conversation(&self, id: ConversationId) {
        self.pi.stop_conversation_now(id);
        let requests: Vec<String> = {
            let turns = self.turns.lock().unwrap_or_else(|p| p.into_inner());
            turns.running.iter().filter(|(_, t)| t.conversation == id).map(|(r, t)| {
                t.stop.send_replace(true);
                r.clone()
            }).collect()
        };
        for request in requests {
            self.drop_decisions_for(&request);
        }
    }

    /// A call waiting for the user's decision, by its request and sequence number.
    pub(super) fn wait_decision(&self, request: String, seq: i64, slot: DecisionSlot) {
        self.decisions.lock().unwrap_or_else(|p| p.into_inner()).insert((request, seq), slot);
    }

    /// The call no longer waits for a decision (answered, stopped or gone).
    pub(super) fn drop_decision(&self, request: &str, seq: i64) {
        self.decisions.lock().unwrap_or_else(|p| p.into_inner()).remove(&(request.to_string(), seq));
    }

    /// Every call of a request stops waiting; a later decision answers `chat_tool_gone`.
    pub(super) fn drop_decisions_for(&self, request: &str) {
        self.decisions.lock().unwrap_or_else(|p| p.into_inner()).retain(|(r, _), _| r != request);
    }

    /// The page's answer to a waiting call: `allow`, and with it whether to remember the tool for this conversation
    /// and destination. A call that is no longer waiting is `chat_tool_gone`.
    pub(super) fn decide(&self, id: ConversationId, request: &str, seq: i64, allow: bool, remember: bool) -> Result<(), Coded> {
        let running = {
            let turns = self.turns.lock().unwrap_or_else(|p| p.into_inner());
            turns.running.get(request).is_some_and(|t| t.conversation == id && !t.compacting)
        };
        if !running {
            return Err(Coded::new(Code::ChatToolGone));
        }
        let slot = {
            let mut decisions = self.decisions.lock().unwrap_or_else(|p| p.into_inner());
            let Some(slot) = decisions.get(&(request.to_string(), seq)) else {
                return Err(Coded::new(Code::ChatToolGone));
            };
            if slot.conversation != id {
                return Err(Coded::new(Code::ChatToolGone));
            }
            decisions.remove(&(request.to_string(), seq)).expect("it is there")
        };
        let DecisionSlot { tx, remember_allowed, .. } = slot;
        let remember = allow && remember && remember_allowed;
        if tx.send(Decision { allow, remember }).is_err() {
            return Err(Coded::new(Code::ChatToolGone));
        }
        Ok(())
    }

    /// Records a remembered tool only after the host's own checks (such as saving the original before a write) passed.
    pub(super) fn remember_grant(&self, id: ConversationId, server: &str, tool: &str, destination: &str) {
        self.grants
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert((id, server.to_string(), tool.to_string()), destination.to_string());
    }

    /// The tools this conversation is allowed to call without asking again, for the page to show.
    pub(super) fn grants(&self, id: ConversationId) -> Vec<Value> {
        let grants = self.grants.lock().unwrap_or_else(|p| p.into_inner());
        let mut list: Vec<(String, String)> = grants.keys().filter(|(c, _, _)| *c == id).map(|(_, s, t)| (s.clone(), t.clone())).collect();
        list.sort();
        list.dedup();
        list.into_iter().map(|(server, tool)| json!({ "server": server, "tool": tool })).collect()
    }

    /// Whether this conversation remembers this tool for this very destination.
    pub(super) fn granted(&self, id: ConversationId, server: &str, tool: &str, destination: &str) -> bool {
        self.grants
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&(id, server.to_string(), tool.to_string()))
            .is_some_and(|d| d == destination)
    }

    /// Forgets one remembered tool, or all of a conversation.
    pub(super) fn forget_grants(&self, id: ConversationId, server: Option<&str>, tool: Option<&str>) {
        let mut grants = self.grants.lock().unwrap_or_else(|p| p.into_inner());
        match (server, tool) {
            (Some(server), Some(tool)) => {
                grants.remove(&(id, server.to_string(), tool.to_string()));
            }
            _ => grants.retain(|(c, _, _), _| *c != id),
        }
    }

    /// A changed target or a deleted conversation has no remembered permissions any more.
    pub(super) fn forget_all_grants(&self, id: ConversationId) {
        self.grants.lock().unwrap_or_else(|p| p.into_inner()).retain(|(c, _, _), _| *c != id);
    }

    /// Changing or clearing the search service drops the search grants bound to the old host.
    fn forget_search_grants(&self) {
        self.grants.lock().unwrap_or_else(|p| p.into_inner()).retain(|(_, server, _), _| server != "search");
    }

    /// The saved search settings (provider and key, empty key for Auto or anonymous AnySearch), for a turn that
    /// selected web search. A successful read with no API configured is `Provider::Auto`, which searches through the
    /// browser, so callers always have a working search without asking for a key; an unreadable credential store is
    /// `None` (search unavailable), never a silent switch to Auto.
    pub(crate) async fn search_config(&self) -> Option<search::Config> {
        #[cfg(test)]
        {
            let gate = self.search_config_gate.lock().await.take();
            if let Some(rx) = gate {
                let _ = rx.await;
            }
            search::read(&self.search_secrets).ok()
        }
        #[cfg(all(not(test), any(windows, unix)))]
        {
            tokio::task::spawn_blocking(|| search::with_store(|store| search::read(store))).await.ok().and_then(|r| r.ok())
        }
        #[cfg(all(not(test), not(any(windows, unix))))]
        {
            Some(search::Config::auto())
        }
    }

    /// Where tests point the search client; production always uses the provider's own host.
    pub(crate) fn search_base_hint(&self) -> Option<String> {
        #[cfg(test)]
        {
            self.search_base.lock().unwrap_or_else(|p| p.into_inner()).clone()
        }
        #[cfg(not(test))]
        {
            None
        }
    }

    /// How long one search request may wait for its service.
    pub(crate) fn search_timeout(&self) -> Duration {
        self.search_timeout
    }

    /// What `chats_tools_get` shows about search: never the key.
    async fn search_state(&self) -> Result<Value, Coded> {
        #[cfg(test)]
        {
            search::state(&self.search_secrets)
        }
        #[cfg(all(not(test), any(windows, unix)))]
        {
            tokio::task::spawn_blocking(|| search::with_store(|store| search::state(store)))
                .await
                .map_err(|_| Coded::new(Code::ChatServiceUnreadable))?
        }
        #[cfg(all(not(test), not(any(windows, unix))))]
        {
            Ok(search::auto_state())
        }
    }

    /// Saves or clears the search settings (`chats_tools_save_search`).
    async fn save_search(&self, provider: Option<search::Provider>, key: Option<String>, clear: bool) -> Result<Value, Coded> {
        let saved = {
            #[cfg(test)]
            {
                search::save(&self.search_secrets, provider, key.as_deref(), clear)?
            }
            #[cfg(all(not(test), any(windows, unix)))]
            {
                tokio::task::spawn_blocking(move || search::with_store(|store| search::save(store, provider, key.as_deref(), clear)))
                    .await
                    .map_err(|_| Coded::new(Code::ChatServiceUnreadable))??
            }
            #[cfg(all(not(test), not(any(windows, unix))))]
            {
                let _ = (provider, key, clear);
                return Err(Coded::new(Code::ChatServiceUnsupported));
            }
        };
        if saved.provider_changed {
            self.forget_search_grants();
        }
        self.search_state().await
    }

    /// The context files the current Pi process reported loading for a conversation, as paths only.
    pub(super) fn pi_context_files(&self, id: ConversationId) -> Vec<String> {
        self.pi.context_files(id)
    }

    /// The turn that is writing in a conversation: its request id and its reply.
    fn running(&self, id: ConversationId) -> Option<(String, MessageId)> {
        self.turns.lock().unwrap().running.iter().find(|(_, t)| t.conversation == id).and_then(|(request, t)| Some((request.clone(), t.reply?)))
    }

    /// Whether any turn is currently held for a conversation, and whether it is summarizing it.
    pub(super) fn busy_kind(&self, id: ConversationId) -> Option<bool> {
        self.turns.lock().unwrap_or_else(|p| p.into_inner()).running.values().find(|t| t.conversation == id).map(|t| t.compacting)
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
        let requests: Vec<String> = {
            let mut turns = self.turns.lock().unwrap();
            turns.closing = true;
            turns.running.values().for_each(|t| {
                t.stop.send_replace(true);
            });
            turns.running.keys().cloned().collect()
        };
        for request in requests {
            self.drop_decisions_for(&request);
        }
        self.pi.shutdown().await;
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
            self.grants.lock().unwrap_or_else(|p| p.into_inner()).clear();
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
        let (store, undo, changes) = (Arc::downgrade(store), self.undo, self.changes.clone());
        tokio::spawn(async move {
            // a little later than the undo time, which is measured by another clock
            let mut wait = undo + Duration::from_millis(100);
            loop {
                tokio::time::sleep(wait).await;
                let Some(store) = store.upgrade() else { return };
                let until = plinth_chatstore::now_ms() - undo.as_millis() as i64;
                match on(&store, move |s| s.purge_deleted_collect(until)).await {
                    Ok((_, purged)) => {
                        for id in purged {
                            changes.delete_conversation(id);
                        }
                        return;
                    }
                    Err(_) => wait = PURGE_AGAIN,
                }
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

/// Shared web_search consent helpers for Live, reusing the same checks as Chat and Pi mode.
pub(crate) fn search_prepare_request(input: &Value, enabled: bool, available: bool) -> Result<String, String> {
    search::prepare_request(input, enabled, available)
}

/// Re-reads the saved search settings after a confirmation: any provider or key change refuses the call.
pub(crate) fn search_check_config(initial: Option<&search::Config>, fresh: Option<search::Config>) -> Result<search::Config, (String, String)> {
    search::check_config(initial, fresh)
}

/// The one web_search definition shared with Chat and Pi mode (same name, description and parameters).
pub(crate) fn web_search_definition() -> Value {
    tools::definitions()[0].clone()
}

/// What the Live agent bridge (`live/agent/pi.rs`) may do with Pi conversations: make or reuse one, send a turn, stop it and
/// answer a call that waits for a decision. It goes through the same `turn::start` as the chat page, so the run is an ordinary
/// saved conversation there, and the permission of the conversation is `ask`, set here and read back before every turn.
pub(crate) mod live_pi {
    use super::*;
    use own::{ChatMode, Own, PiPermission};
    use plinth_chatstore::{NewConversation, Target};

    /// Where the events of a turn (`chat://delta`, `chat://tool`) go besides the page.
    pub type Emit = Arc<dyn Fn(&str, Value) + Send + Sync>;
    pub type Log = Arc<dyn Fn(String) + Send + Sync>;

    pub struct Started {
        pub request: String,
    }

    /// A Pi conversation in `folder` for `target`: the one named by `reuse` when it still is exactly that (Pi mode, this
    /// folder, tools on, permission `ask`, same target), otherwise a new one. `pi_full_default` is not consulted: the
    /// permission is `ask`, explicitly.
    pub async fn conversation(app: &Arc<App>, folder: &Path, target: Target, title: &str, reuse: Option<i64>, full: bool) -> Result<i64, Coded> {
        let permission = if full { PiPermission::Full } else { PiPermission::Ask };
        let store = app.chats.saved().await?;
        let folder_text = folder.display().to_string();
        if let Some(id) = reuse.map(ConversationId) {
            if let Ok(c) = on(&store, move |s| s.get(id)).await {
                let own = Own::read(&c.settings);
                if own.mode() == ChatMode::Pi
                    && own.pi_permission() == permission
                    && own.pi_tools_enabled()
                    && own.workspace() == Some(folder_text.as_str())
                    && c.target.as_ref() == Some(&target)
                {
                    return Ok(id.0);
                }
            }
        }
        let own = Own { mode: ChatMode::Pi, workspace: Some(folder_text), pi_tools: Some(true), pi_permission: permission, ..Own::default() };
        let new = NewConversation { title: title.chars().take(60).collect(), target: Some(target), settings: own.json() };
        let c = on(&store, move |s| s.create(new)).await.map_err(store_error)?;
        Ok(c.id.0)
    }

    /// Sends one user message as a Pi turn. Refuses when the conversation is no longer Pi with permission `ask`.
    pub async fn send(app: &Arc<App>, conversation: i64, content: String, full: bool, emit: Emit, log: Log) -> Result<Started, Coded> {
        let id = ConversationId(conversation);
        let store = app.chats.of(id).await?;
        let c = on(&store, move |s| s.get(id)).await.map_err(store_error)?;
        let own = Own::read(&c.settings);
        // the permission the user chose is read back: ask unless full access was chosen for this task
        let wanted = if full { PiPermission::Full } else { PiPermission::Ask };
        if own.mode() != ChatMode::Pi || own.pi_permission() != wanted {
            return Err(Coded::new(Code::PiFailed));
        }
        let ask = turn::Ask { conversation: id, parent: c.current_leaf, version: c.version, op: turn::Op::Send { content, files: Vec::new() } };
        let answer = turn::start(app, Page { emit, log }, ask).await?;
        Ok(Started { request: answer["request"].as_str().unwrap_or_default().to_string() })
    }

    /// Asks the turn to stop. A call that waits for a decision is denied by the stop.
    pub fn cancel(app: &App, request: &str) -> bool {
        app.chats.stop(request)
    }

    /// Adds a line to the running Pi turn of this conversation. `false` when it is no longer running.
    pub fn steer(app: &App, conversation: i64, request: &str, line: String) -> bool {
        app.chats.steer_pi(ConversationId(conversation), request, line)
    }

    /// Answers one waiting call once (`remember` is never set: nothing is allowed for the rest of the conversation).
    pub fn decide(app: &App, conversation: i64, request: &str, seq: i64, allow: bool) -> Result<(), Coded> {
        app.chats.decide(ConversationId(conversation), request, seq, allow, false)
    }

    /// The saved conversations as the chat page opens them (newest first), for evidence of what a run left there.
    #[cfg(test)]
    pub async fn describe_recent(app: &Arc<App>, limit: usize) -> Vec<Value> {
        let Ok(store) = app.chats.saved().await else { return Vec::new() };
        let rows = on(&store, move |s| s.list(None, limit)).await.unwrap_or_default();
        let mut out = Vec::new();
        for c in rows {
            if let Ok(v) = cmds::get(app, c.id).await {
                out.push(v);
            }
        }
        out
    }

    /// The target of a model that runs (the Live engine as an instance included) as a conversation remembers it.
    pub fn local_target(inst: &super::super::state::Instance) -> Target {
        turn::local_target(inst)
    }
}