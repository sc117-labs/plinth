//! The commands of the saved conversations. The page names ids, versions, new words and files; it never sends the history, an
//! address or a key, and a field that is not listed here is refused.

use super::{
    super::{
        errors::{coded, coded_string},
        state::App,
    },
    ask, assistants, cloud, compact,
    own::Own,
    store_error,
    turn::{self, Ask, Op},
    Page, TEMPORARY_FROM,
};
use crate::{file_window::file_window, office};
use base64::prelude::{Engine, BASE64_STANDARD};
use plinth_chatstore::{Conversation, ConversationId, Cursor, DeletionId, Error, MarkdownLabels, MessageId, NewConversation, Status, Target, ToolsChoice, TurnFile, MAX_TRANSFER_BYTES};
use plinth_core::msg::{io_coded, Code, Coded};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{path::Path, sync::Arc};
use tauri::{AppHandle, State, Webview};
use tokio::sync::oneshot;

type A<'a> = State<'a, Arc<App>>;
type R<T> = Result<T, String>;

/// Only the page of the main window may use the conversations.
fn from_page(view: &Webview) -> R<()> {
    is_page(view.label())
}

pub(super) fn is_page(label: &str) -> R<()> {
    if label == "main" { Ok(()) } else { Err("caller_unverified".into()) }
}

fn plain(e: Coded) -> String {
    coded_string(&e)
}

fn conversation(c: &Conversation) -> Value {
    let mut v = json!(c);
    v["temporary"] = json!(c.id.0 >= TEMPORARY_FROM);
    v
}

/// A row of a list has no `settings`: a page of fifty would carry fifty system prompts.
pub(super) fn row(c: &Conversation) -> Value {
    let mut v = conversation(c);
    v.as_object_mut().expect("an object").remove("settings");
    v
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatusReq {
    #[serde(default)]
    retry: bool,
}

/// How the store is: ready (and whether it is read-only, or replaced a damaged one that was kept at `preserved`) or failed.
/// The first call opens it, which can take a while.
#[tauri::command]
pub async fn chats_status(view: Webview, app: A<'_>, req: StatusReq) -> R<Value> {
    from_page(&view)?;
    Ok(app.chats.status(req.retry).await)
}

/// What the page picks. The host fills in the rest from the model that runs or the service that is saved.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Pick {
    Local {},
    Service {
        key_ref: String,
        #[serde(default)]
        model: Option<String>,
    },
}

pub(super) async fn picked(app: &App, pick: Pick) -> Result<Target, Coded> {
    match pick {
        Pick::Local {} => {
            let inst = app.instance.lock().unwrap().clone();
            if inst.state != "running" {
                return Err(Coded::new(Code::ChatNoModel));
            }
            Ok(turn::local_target(&inst))
        }
        Pick::Service { key_ref, model } => {
            let service = app.chats.service().await?;
            if service.key_ref != key_ref {
                return Err(Coded::new(Code::ChatServiceChanged));
            }
            Ok(cloud::target(&service, model))
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateReq {
    #[serde(default)]
    pub(super) title: String,
    #[serde(default)]
    pub(super) target: Option<Pick>,
    /// Kept in memory only, and gone when Plinth quits.
    #[serde(default)]
    pub(super) temporary: bool,
    /// JSON settings as sent by the page; kept raw so creation can tell an explicit permission from the default.
    #[serde(default)]
    pub(super) settings: Option<Value>,
    /// 工具选择，不传就是工具全关。
    #[serde(default)]
    pub(super) tools: Option<ToolsChoice>,
}

#[tauri::command]
pub async fn chats_create(view: Webview, app: A<'_>, req: CreateReq) -> R<Value> {
    from_page(&view)?;
    create(app.inner(), req).await.map_err(plain)
}

/// 没有实现的服务器（MCP 这一步只留接口）都不算已保存的服务器。
fn checked_tools(tools: &ToolsChoice) -> Result<(), Coded> {
    if let Some(id) = tools.mcp.first() {
        return Err(coded(Code::ChatNotAccepted, &[("detail", json!(format!("unknown MCP server: {id}")))]));
    }
    Ok(())
}

pub(super) async fn create(app: &App, req: CreateReq) -> Result<Value, Coded> {
    if let Some(tools) = &req.tools {
        checked_tools(tools)?;
    }
    let permission_given = req.settings.as_ref().and_then(|v| v.get("pi_permission")).is_some();
    let mut own = match req.settings {
        Some(value) => Some(serde_json::from_value::<Own>(value).map_err(|_| coded(Code::ChatNotAccepted, &[("detail", json!("the chat settings could not be read"))]))?),
        None => None,
    };
    if let Some(own) = own.as_mut() {
        // Full access is never imported or inherited: a new Pi conversation uses full only when this PC's setting says
        // so and the caller did not explicitly choose another permission.
        if own.mode() == super::own::ChatMode::Pi && !permission_given {
            let full = app.ui.lock().unwrap_or_else(|p| p.into_inner()).get("pi_full_default").and_then(Value::as_bool).unwrap_or(false);
            if full {
                own.pi_permission = super::own::PiPermission::Full;
            }
        }
    }
    if req.temporary && own.as_ref().is_some_and(|own| own.mode() == super::own::ChatMode::Pi) {
        return Err(Coded::new(Code::PiTemporaryUnsupported));
    }
    let target = match req.target {
        Some(pick) => Some(picked(app, pick).await?),
        None => None,
    };
    let store = if req.temporary { app.chats.temporary()? } else { app.chats.saved().await? };
    let new = NewConversation { title: req.title, target, settings: own.map_or(Value::Null, Own::json) };
    let mut c = ask(&store, move |s| s.create(new)).await?;
    if let Some(tools) = req.tools {
        if tools != ToolsChoice::default() {
            let id = c.id;
            c.version = ask(&store, move |s| s.set_tools(id, &tools)).await?;
        }
    }
    Ok(conversation(&c))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListReq {
    /// Only for `chats_search`.
    #[serde(default)]
    query: String,
    /// `next` of the page before.
    #[serde(default)]
    after: Option<Cursor>,
    #[serde(default)]
    limit: Option<usize>,
}

impl ListReq {
    fn limit(&self) -> usize {
        self.limit.unwrap_or(50).clamp(1, 200)
    }
}

/// The saved conversations, pinned first, then the last used first. Temporary ones are not in it.
#[tauri::command]
pub async fn chats_list(view: Webview, app: A<'_>, req: ListReq) -> R<Value> {
    from_page(&view)?;
    let store = app.chats.saved().await.map_err(plain)?;
    let limit = req.limit();
    let rows = ask(&store, move |s| s.list(req.after, limit)).await.map_err(plain)?;
    let next = rows.last().filter(|_| rows.len() == limit).map(Cursor::from);
    Ok(json!({ "items": rows.iter().map(row).collect::<Vec<_>>(), "next": next }))
}

/// The conversations with the words in their title or any message, in the order of the list.
#[tauri::command]
pub async fn chats_search(view: Webview, app: A<'_>, req: ListReq) -> R<Value> {
    from_page(&view)?;
    let store = app.chats.saved().await.map_err(plain)?;
    let limit = req.limit();
    let hits = ask(&store, move |s| s.search(&req.query, req.after, limit)).await.map_err(plain)?;
    let next = hits.last().filter(|_| hits.len() == limit).map(|h| Cursor::from(&h.conversation));
    let items: Vec<Value> = hits.iter().map(|h| json!({ "conversation": row(&h.conversation), "message": h.message, "excerpt": h.excerpt })).collect();
    Ok(json!({ "items": items, "next": next }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IdReq {
    id: ConversationId,
}

/// One conversation with the messages of the branch it stands on, the notes that stand for the earlier ones, and what is running in
/// it, if anything.
#[tauri::command]
pub async fn chats_get(view: Webview, app: A<'_>, req: IdReq) -> R<Value> {
    from_page(&view)?;
    get(app.inner(), req.id).await.map_err(plain)
}

pub(super) async fn get(app: &App, id: ConversationId) -> Result<Value, Coded> {
    let store = app.chats.of(id).await?;
    // A turn that ends between the two looks would leave a reply that is being written by nobody; the second look finds it saved.
    for last in [false, true] {
        let (c, messages, summary, tools) = ask(&store, move |s| {
            let c = s.get(id)?;
            let tools = s.tools(id)?;
            let Some(leaf) = c.current_leaf else { return Ok((c, Vec::new(), None, tools)) };
            Ok((c, s.thread(id, leaf)?, s.path(id, leaf)?.summary, tools))
        })
        .await?;
        let running = app.chats.running(id);
        let writing = messages.iter().any(|m| m.message.status == Status::Generating);
        if writing && running.is_none() && !last {
            continue;
        }
        let running = running.filter(|_| writing).map(|(request, reply)| json!({ "request": request, "reply": reply }));
        let grants = app.chats.grants(id);
        let pi_context_files = app.chats.pi_context_files(id);
        let pi_evicted = app.chats.changes.conversation_evicted(id);
        let shell_fields: std::collections::HashMap<(i64, i64), Value> = messages
            .iter()
            .flat_map(|tm| {
                let mid = tm.message.id.0;
                tm.message.tools.iter().filter_map(move |t| {
                    t.extra
                        .as_ref()
                        .and_then(|extra| extra.get("plinth_shell"))
                        .filter(|v| v.is_object())
                        .map(|v| ((mid, t.seq), v.clone()))
                })
            })
            .collect();
        let mut messages = serde_json::to_value(&messages).unwrap_or_else(|_| json!([]));
        if let Some(list) = messages.as_array_mut() {
            for m in list {
                if m["role"].as_str() != Some("assistant") {
                    continue;
                }
                let Some(mid) = m["id"].as_i64() else { continue };
                let reply = MessageId(mid);
                let view = app.chats.changes.reply_view(id, reply);
                if let Some(tools) = m["tools"].as_array_mut() {
                    for tool in tools {
                        let Some(seq) = tool["seq"].as_i64() else { continue };
                        if let Some(extra) = app.chats.changes.call_fields(id, reply, seq).and_then(|v| v.as_object().cloned()) {
                            let obj = tool.as_object_mut().expect("a tool call is an object");
                            for (key, value) in extra {
                                obj.insert(key, value);
                            }
                        }
                        if let Some(obj) = tool.as_object_mut() {
                            if obj.get("server").and_then(Value::as_str) == Some("shell") {
                                obj.insert("can_remember".into(), json!(false));
                            }
                            if let Some(shell) = shell_fields.get(&(reply.0, seq)) {
                                obj.insert("shell".into(), shell.clone());
                            }
                        }
                    }
                }
                if !view.files.is_empty() || view.undo_state != "none" {
                    m["undo"] = json!({
                        "state": view.undo_state,
                        "available": view.undo_state == "available",
                        "files": view.files,
                        "conflicts": view.conflicts,
                        "evicted": view.evicted,
                    });
                }
            }
        }
        return Ok(json!({
            "conversation": conversation(&c),
            "messages": messages,
            "summary": summary,
            "running": running,
            "compacting": app.chats.compacting(id),
            "tools": tools,
            "grants": grants,
            "pi": { "context_files": pi_context_files, "evicted": pi_evicted },
        }));
    }
    unreachable!("the second look returns")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileReq {
    id: ConversationId,
    hash: String,
}

/// The bytes of a saved attachment (an `ArrayBuffer` in the page).
#[tauri::command]
pub async fn chats_file(view: Webview, app: A<'_>, req: FileReq) -> R<tauri::ipc::Response> {
    from_page(&view)?;
    let store = app.chats.of(req.id).await.map_err(plain)?;
    ask(&store, move |s| s.read_file(&req.hash)).await.map(tauri::ipc::Response::new).map_err(plain)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenameReq {
    id: ConversationId,
    title: String,
}

#[tauri::command]
pub async fn chats_rename(view: Webview, app: A<'_>, req: RenameReq) -> R<Value> {
    from_page(&view)?;
    let store = app.chats.of(req.id).await.map_err(plain)?;
    let version = ask(&store, move |s| s.rename(req.id, &req.title)).await.map_err(plain)?;
    Ok(json!({ "version": version }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinReq {
    id: ConversationId,
    pinned: bool,
}

#[tauri::command]
pub async fn chats_pin(view: Webview, app: A<'_>, req: PinReq) -> R<Value> {
    from_page(&view)?;
    let store = app.chats.of(req.id).await.map_err(plain)?;
    let version = ask(&store, move |s| s.set_pinned(req.id, req.pinned)).await.map_err(plain)?;
    Ok(json!({ "version": version }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetReq {
    id: ConversationId,
    target: Pick,
}

/// Where the next turns go. Nothing is sent by it.
#[tauri::command]
pub async fn chats_set_target(view: Webview, app: A<'_>, req: TargetReq) -> R<Value> {
    from_page(&view)?;
    set_target(app.inner(), req.id, req.target).await.map_err(plain)
}

pub(super) async fn set_target(app: &App, id: ConversationId, pick: Pick) -> Result<Value, Coded> {
    let target = picked(app, pick).await?;
    let store = app.chats.of(id).await?;
    let saved = target.clone();
    let version = ask(&store, move |s| s.set_target(id, Some(saved))).await?;
    // 换了模型或服务，本对话记住的允许就作废。
    app.chats.forget_all_grants(id);
    Ok(json!({ "version": version, "target": target }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingsReq {
    id: ConversationId,
    /// The option fields plus, when a caller sends them, the executor mode and workspace. Kept raw so fields an
    /// assistant template omits (mode, workspace) preserve what the conversation already had instead of switching it
    /// back to ordinary chat.
    settings: Value,
}

/// The system prompt and the parameters of the next requests, as a whole. A reply that is being written is not changed by it.
#[tauri::command]
pub async fn chats_set_settings(view: Webview, app: A<'_>, req: SettingsReq) -> R<Value> {
    from_page(&view)?;
    set_settings(app.inner(), req.id, req.settings).await.map_err(plain)
}

pub(super) async fn set_settings(app: &App, id: ConversationId, settings: Value) -> Result<Value, Coded> {
    let own: Own = serde_json::from_value(settings.clone()).map_err(|_| coded(Code::ChatNotAccepted, &[("detail", json!("the chat settings could not be read"))]))?;
    let present = settings.as_object().cloned().ok_or_else(|| coded(Code::ChatNotAccepted, &[("detail", json!("the chat settings are not an object"))]))?;
    let store = app.chats.of(id).await?;
    let current = ask(&store, move |s| s.get(id)).await?.settings;
    let current_own = Own::read(&current);
    let mode_changed = own.mode() != current_own.mode();
    let workspace_changed = own.workspace() != current_own.workspace();
    let tools_changed = own.pi_tools_enabled() != current_own.pi_tools_enabled();
    let permission_changed = own.pi_permission() != current_own.pi_permission();
    if mode_changed || workspace_changed || tools_changed || permission_changed {
        if let Some(compacting) = app.chats.busy_kind(id) {
            return Err(Coded::new(if compacting { Code::ChatCompacting } else { Code::ChatBusy }));
        }
    }
    if own.mode() == super::own::ChatMode::Pi {
        if id.0 >= TEMPORARY_FROM {
            return Err(Coded::new(Code::PiTemporaryUnsupported));
        }
        if let Some(ws) = own.workspace() {
            let path = Path::new(ws);
            if super::pi::shell::is_remote_workspace(ws) || !path.is_absolute() || !path.is_dir() {
                return Err(Coded::new(Code::PiWorkspaceUnsupported).with("path", ws));
            }
        }
    }
    let mut next = own.json();
    let out = next.as_object_mut().expect("Own::json is an object");
    if !present.contains_key("mode") {
        if let Some(mode) = current.get("mode") {
            out.insert("mode".into(), mode.clone());
        }
    }
    if !present.contains_key("workspace") {
        if let Some(workspace) = current.get("workspace") {
            out.insert("workspace".into(), workspace.clone());
        }
    }
    if !present.contains_key("pi_tools") {
        if let Some(pi_tools) = current.get("pi_tools") {
            out.insert("pi_tools".into(), pi_tools.clone());
        }
    }
    if !present.contains_key("pi_permission") {
        if let Some(pi_permission) = current.get("pi_permission") {
            out.insert("pi_permission".into(), pi_permission.clone());
        }
    }
    let version = ask(&store, move |s| s.set_settings(id, &next)).await?;
    if workspace_changed || permission_changed {
        app.chats.forget_all_grants(id);
    }
    Ok(json!({ "version": version }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NoReq {}

/// The assistants, the phrases and which assistant is the default. `damaged` is where a file that could not be read was put.
#[tauri::command]
pub async fn chats_assistants(view: Webview, app: A<'_>, req: NoReq) -> R<Value> {
    from_page(&view)?;
    let NoReq {} = req;
    assistants::read(app.inner()).await.map_err(plain)
}

/// Saves all of them. The answer is what is saved now, with a name for each new picture. On an error everything is as it was.
#[tauri::command]
pub async fn chats_save_assistants(view: Webview, app: A<'_>, req: assistants::Library) -> R<Value> {
    from_page(&view)?;
    assistants::save(app.inner(), req).await.map_err(plain)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CoverReq {
    image: String,
}

/// The bytes of a picture of an assistant (an `ArrayBuffer` in the page).
#[tauri::command]
pub async fn chats_cover(view: Webview, app: A<'_>, req: CoverReq) -> R<tauri::ipc::Response> {
    from_page(&view)?;
    assistants::cover(app.inner(), req.image).await.map(tauri::ipc::Response::new).map_err(plain)
}

/// Hides a conversation and stops what is being written in it. It can be undone for `undo_ms`.
#[tauri::command]
pub async fn chats_delete(view: Webview, app: A<'_>, req: IdReq) -> R<Value> {
    from_page(&view)?;
    delete(app.inner(), req.id).await.map_err(plain)
}

pub(super) async fn delete(app: &App, id: ConversationId) -> Result<Value, Coded> {
    let store = app.chats.of(id).await?;
    ask(&store, move |s| s.delete_conversation(id)).await?;
    app.chats.stop_conversation(id);
    app.chats.forget_all_grants(id);
    app.chats.purge_later(&store);
    Ok(json!({ "undo_ms": app.chats.undo.as_millis() as u64 }))
}

#[tauri::command]
pub async fn chats_undo_delete(view: Webview, app: A<'_>, req: IdReq) -> R<Value> {
    from_page(&view)?;
    let store = app.chats.of(req.id).await.map_err(plain)?;
    let c = ask(&store, move |s| s.undo_delete_conversation(req.id)).await.map_err(plain)?;
    Ok(conversation(&c))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MessageReq {
    id: ConversationId,
    message: MessageId,
}

/// Hides a message and everything under it, on every branch; `messages` says how many. It can be undone for `undo_ms`.
#[tauri::command]
pub async fn chats_delete_message(view: Webview, app: A<'_>, req: MessageReq) -> R<Value> {
    from_page(&view)?;
    delete_message(app.inner(), req.id, req.message).await.map_err(plain)
}

pub(super) async fn delete_message(app: &App, id: ConversationId, message: MessageId) -> Result<Value, Coded> {
    let store = app.chats.of(id).await?;
    let gone = ask(&store, move |s| s.delete_message(id, message)).await?;
    if let Some((request, reply)) = app.chats.running(id) {
        // a reply that went with it is written for nobody
        if matches!(ask(&store, move |s| s.path(id, reply)).await, Err(e) if e.code == Code::ChatNotFound) {
            app.chats.stop(&request);
        }
    }
    app.chats.purge_later(&store);
    let mut v = json!(gone);
    v["undo_ms"] = json!(app.chats.undo.as_millis() as u64);
    Ok(v)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UndoMessageReq {
    id: ConversationId,
    deletion: DeletionId,
}

#[tauri::command]
pub async fn chats_undo_delete_message(view: Webview, app: A<'_>, req: UndoMessageReq) -> R<Value> {
    from_page(&view)?;
    let store = app.chats.of(req.id).await.map_err(plain)?;
    let c = ask(&store, move |s| s.undo_delete_message(req.deletion)).await.map_err(plain)?;
    Ok(conversation(&c))
}

/// Shows another version of a message. The conversation goes on below it where the user last was.
#[tauri::command]
pub async fn chats_select(view: Webview, app: A<'_>, req: MessageReq) -> R<Value> {
    from_page(&view)?;
    let store = app.chats.of(req.id).await.map_err(plain)?;
    ask(&store, move |s| s.select_branch(req.id, req.message)).await.map_err(plain)?;
    get(app.inner(), req.id).await.map_err(plain)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForkReq {
    id: ConversationId,
    /// The last message to take along.
    message: MessageId,
    title: String,
}

/// A new conversation that begins with the messages up to one of this one.
#[tauri::command]
pub async fn chats_fork(view: Webview, app: A<'_>, req: ForkReq) -> R<Value> {
    from_page(&view)?;
    let store = app.chats.of(req.id).await.map_err(plain)?;
    let c = ask(&store, move |s| s.fork(req.id, req.message, &req.title)).await.map_err(plain)?;
    Ok(conversation(&c))
}

/// A file of a new message: its bytes in standard base64, or one that a message of the same conversation has.
#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum PageFile {
    New { name: String, mime: String, data: String },
    Reuse { message: MessageId, hash: String },
}

fn files(list: Vec<PageFile>) -> Result<Vec<TurnFile>, Coded> {
    list.into_iter()
        .map(|f| match f {
            PageFile::Reuse { message, hash } => Ok(TurnFile::Reuse { message, hash }),
            PageFile::New { name, mime, data } => match BASE64_STANDARD.decode(data) {
                Ok(bytes) => Ok(TurnFile::New { name, mime, bytes }),
                Err(_) => Err(coded(Code::ChatAttachmentType, &[("name", json!(name))])),
            },
        })
        .collect()
}

/// A new message, or (`chats_edit`) another version of one.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WriteReq {
    id: ConversationId,
    /// `chats_send`: the message it answers, the last one on the page; none in an empty conversation. `chats_edit`: the parent
    /// of the message that is edited.
    parent: Option<MessageId>,
    version: i64,
    content: String,
    #[serde(default)]
    files: Vec<PageFile>,
}

#[tauri::command]
pub async fn chats_send(view: Webview, handle: AppHandle, app: A<'_>, req: WriteReq) -> R<Value> {
    from_page(&view)?;
    let op = Op::Send { content: req.content, files: files(req.files).map_err(plain)? };
    turn::start(app.inner(), Page::of(app.inner(), &handle), Ask { conversation: req.id, parent: req.parent, version: req.version, op }).await.map_err(plain)
}

#[tauri::command]
pub async fn chats_edit(view: Webview, handle: AppHandle, app: A<'_>, req: WriteReq) -> R<Value> {
    from_page(&view)?;
    let op = Op::Edit { content: req.content, files: files(req.files).map_err(plain)? };
    turn::start(app.inner(), Page::of(app.inner(), &handle), Ask { conversation: req.id, parent: req.parent, version: req.version, op }).await.map_err(plain)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgainReq {
    id: ConversationId,
    /// The user message to answer again.
    parent: MessageId,
    version: i64,
}

#[tauri::command]
pub async fn chats_regenerate(view: Webview, handle: AppHandle, app: A<'_>, req: AgainReq) -> R<Value> {
    from_page(&view)?;
    turn::start(app.inner(), Page::of(app.inner(), &handle), Ask { conversation: req.id, parent: Some(req.parent), version: req.version, op: Op::Regenerate }).await.map_err(plain)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContinueReq {
    id: ConversationId,
    /// The reply that ended too early.
    parent: MessageId,
    version: i64,
    /// The word for "continue" in the language of the page: the message that is sent, and shown, when the model cannot take up
    /// its own last word. `user` in the answer is then that message.
    content: String,
}

#[tauri::command]
pub async fn chats_continue(view: Webview, handle: AppHandle, app: A<'_>, req: ContinueReq) -> R<Value> {
    from_page(&view)?;
    turn::start(app.inner(), Page::of(app.inner(), &handle), Ask { conversation: req.id, parent: Some(req.parent), version: req.version, op: Op::Continue { content: req.content } }).await.map_err(plain)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompactReq {
    id: ConversationId,
    /// The last message on the page.
    leaf: MessageId,
    version: i64,
    /// How long the draft in the composer is, estimated as `ui/js/chat-context.js` does: that much room is left for it.
    #[serde(default)]
    draft_tokens: u32,
}

/// Has the model of the conversation write notes that stand for everything before the last question. Only on a click.
#[tauri::command]
pub async fn chats_compact(view: Webview, handle: AppHandle, app: A<'_>, req: CompactReq) -> R<Value> {
    from_page(&view)?;
    compact::start(app.inner(), Page::of(app.inner(), &handle), req.id, req.leaf, req.version, req.draft_tokens).await.map_err(plain)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelsReq {
    key_ref: String,
}

/// Asks the saved service for its models, when the user clicks for it: `{ data: [{ id }] }`.
#[tauri::command]
pub async fn chats_models(view: Webview, app: A<'_>, req: ModelsReq) -> R<Value> {
    from_page(&view)?;
    models(app.inner(), &req.key_ref).await.map_err(plain)
}

pub(super) async fn models(app: &App, key_ref: &str) -> Result<Value, Coded> {
    let service = app.chats.service().await?;
    if service.key_ref != key_ref {
        return Err(Coded::new(Code::ChatServiceChanged));
    }
    let list = cloud::models(&app.settings().proxy, &service).await;
    // the answer took its time: a list of a service that was saved again or removed meanwhile is nobody's list
    match app.chats.service().await {
        Ok(now) if now.key_ref == key_ref => list,
        Ok(_) => Err(Coded::new(Code::ChatServiceChanged)),
        Err(e) if e.code == Code::ChatServiceMissing => Err(Coded::new(Code::ChatServiceChanged)),
        Err(e) => Err(e),
    }
}

// ---- 工具：联网搜索的设置与确认（MCP 这一步只留命令位置，不实现）-------------------------------------------------

/// `chats_tools_get {}`: 搜索服务是否已配置（永不返回密钥）和已保存的 MCP 服务器。
#[tauri::command]
pub async fn chats_tools_get(view: Webview, app: A<'_>, req: NoReq) -> R<Value> {
    from_page(&view)?;
    let NoReq {} = req;
    tools_get(app.inner()).await.map_err(plain)
}

pub(super) async fn tools_get(app: &App) -> Result<Value, Coded> {
    let search = app.chats.search_state().await?;
    Ok(json!({ "search": search, "mcp": [] }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveSearchReq {
    #[serde(default)]
    pub(super) provider: Option<String>,
    #[serde(default)]
    pub(super) key: Option<String>,
    #[serde(default)]
    pub(super) clear: bool,
}

/// `chats_tools_save_search`: 保存或清除搜索服务。不测试、不发网络请求，密钥不返回。
#[tauri::command]
pub async fn chats_tools_save_search(view: Webview, app: A<'_>, req: SaveSearchReq) -> R<Value> {
    from_page(&view)?;
    tools_save_search(app.inner(), req).await.map_err(plain)
}

pub(super) async fn tools_save_search(app: &App, req: SaveSearchReq) -> Result<Value, Coded> {
    if req.clear {
        if req.key.is_some() {
            return Err(coded(Code::ChatNotAccepted, &[("detail", json!("clear cannot be combined with key"))]));
        }
        let provider = match req.provider.as_deref() {
            None => None,
            Some(s) => Some(super::search::Provider::parse(s).ok_or_else(|| {
                coded(Code::ChatNotAccepted, &[("detail", json!("provider must be auto, brave, bocha, tinyfish, anysearch, tavily, exa, serper or zhipu"))])
            })?),
        };
        let search = app.chats.save_search(provider, None, true).await?;
        return Ok(json!({ "search": search }));
    }
    let Some(provider) = req.provider.as_deref().and_then(super::search::Provider::parse) else {
        return Err(coded(Code::ChatNotAccepted, &[("detail", json!("provider must be auto, brave, bocha, tinyfish, anysearch, tavily, exa, serper or zhipu"))]));
    };
    let search = app.chats.save_search(Some(provider), req.key, false).await?;
    Ok(json!({ "search": search }))
}

/// `chats_tools_save_mcp`: 接口位置，MCP 客户端在后续步骤实现。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveMcpReq {
    #[serde(default, rename = "servers")]
    _servers: Vec<Value>,
}

#[tauri::command]
pub async fn chats_tools_save_mcp(view: Webview, app: A<'_>, req: SaveMcpReq) -> R<Value> {
    from_page(&view)?;
    let _ = (app, req);
    Err(plain(coded(Code::Unsupported, &[("detail", json!("MCP servers are not available yet"))])))
}

/// `chats_mcp_tools`: 接口位置，MCP 客户端在后续步骤实现。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpToolsReq {
    #[serde(rename = "server")]
    _server: String,
}

#[tauri::command]
pub async fn chats_mcp_tools(view: Webview, app: A<'_>, req: McpToolsReq) -> R<Value> {
    from_page(&view)?;
    let _ = (app, req);
    Err(plain(coded(Code::Unsupported, &[("detail", json!("MCP servers are not available yet"))])))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetToolsReq {
    pub(super) id: ConversationId,
    pub(super) tools: ToolsChoice,
}

/// `chats_set_tools`: 只改本对话的工具选择，下次发送开始生效。
#[tauri::command]
pub async fn chats_set_tools(view: Webview, app: A<'_>, req: SetToolsReq) -> R<Value> {
    from_page(&view)?;
    set_tools(app.inner(), req.id, req.tools).await.map_err(plain)
}

pub(super) async fn set_tools(app: &App, id: ConversationId, tools: ToolsChoice) -> Result<Value, Coded> {
    checked_tools(&tools)?;
    let store = app.chats.of(id).await?;
    let saved = tools.clone();
    let version = ask(&store, move |s| s.set_tools(id, &saved)).await?;
    Ok(json!({ "version": version, "tools": tools }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DecideReq {
    pub(super) id: ConversationId,
    pub(super) request: String,
    pub(super) seq: i64,
    pub(super) allow: bool,
    #[serde(default)]
    pub(super) remember: bool,
}

/// `chats_tool_decide`: 允许或拒绝一次等确认的工具调用。
#[tauri::command]
pub async fn chats_tool_decide(view: Webview, app: A<'_>, req: DecideReq) -> R<Value> {
    from_page(&view)?;
    decide(app.inner(), req).map_err(plain)
}

pub(super) fn decide(app: &App, req: DecideReq) -> Result<Value, Coded> {
    if req.seq < 0 {
        return Err(Coded::new(Code::ChatToolGone));
    }
    app.chats.decide(req.id, &req.request, req.seq, req.allow, req.remember)?;
    Ok(json!({}))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForgetReq {
    pub(super) id: ConversationId,
    #[serde(default)]
    pub(super) server: Option<String>,
    #[serde(default)]
    pub(super) tool: Option<String>,
}

/// `chats_tool_forget`: 清掉本对话全部或一个“本次对话内允许”。
#[tauri::command]
pub async fn chats_tool_forget(view: Webview, app: A<'_>, req: ForgetReq) -> R<Value> {
    from_page(&view)?;
    forget(app.inner(), req).map_err(plain)
}

pub(super) fn forget(app: &App, req: ForgetReq) -> Result<Value, Coded> {
    match (&req.server, &req.tool) {
        (Some(server), Some(tool)) => app.chats.forget_grants(req.id, Some(server), Some(tool)),
        (None, None) => app.chats.forget_grants(req.id, None, None),
        _ => return Err(coded(Code::ChatNotAccepted, &[("detail", json!("server and tool go together"))])),
    }
    Ok(json!({}))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UndoPiReq {
    pub(super) id: ConversationId,
    pub(super) reply: MessageId,
}

/// `chats_undo_pi_changes`: undoes the file changes Pi's write/edit made in one reply when every file still matches
/// its recorded post-write state; conflicts are refused and listed.
#[tauri::command]
pub async fn chats_undo_pi_changes(view: Webview, app: A<'_>, req: UndoPiReq) -> R<Value> {
    from_page(&view)?;
    undo_pi_changes(app.inner(), req).await.map_err(plain)
}

pub(super) async fn undo_pi_changes(app: &App, req: UndoPiReq) -> Result<Value, Coded> {
    let store = app.chats.of(req.id).await?;
    let id = req.id;
    let reply = req.reply;
    // The conversation must exist; its reply id is the one the page showed.
    let _ = ask(&store, move |s| s.get(id)).await?;
    if app.chats.busy_kind(id).is_some() {
        return Ok(json!({
            "ok": false,
            "reason": "busy",
            "files": [],
            "conflicts": [],
            "unavailable": [],
            "failed": [],
            "restored": [],
            "deleted": [],
        }));
    }
    let result = app.chats.changes.undo(id, reply);
    Ok(json!(result))
}

#[derive(Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    Json,
    Markdown,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportReq {
    id: ConversationId,
    format: Format,
}

/// Saves a conversation where the user picks: all of it as JSON that can be imported, or the shown branch as Markdown.
#[tauri::command]
pub async fn chats_export(view: Webview, handle: AppHandle, app: A<'_>, req: ExportReq) -> R<Value> {
    from_page(&view)?;
    let (title, text) = exported(app.inner(), req.id, req.format).await.map_err(plain)?;
    let (ext, filter) = if req.format == Format::Json { ("json", "dialog.chat_filter") } else { ("md", "dialog.markdown_filter") };
    let name = format!("{}.{ext}", file_name(&title));
    let saved = tauri::async_runtime::spawn_blocking(move || {
        let tr = |key| crate::i18n::tr(key, &[]);
        let Some(to) = file_window(&handle, tr("dialog.export_chat")).set_file_name(name).add_filter(tr(filter), &[ext]).blocking_save_file().and_then(|p| p.into_path().ok()) else {
            return Ok(None);
        };
        std::fs::write(&to, text).map_err(|e| io_coded(&to, &e)).map(|()| Some(to))
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(plain)?;
    Ok(json!({ "cancelled": saved.is_none(), "path": saved.map(|p| p.to_string_lossy().into_owned()) }))
}

pub(super) async fn exported(app: &App, id: ConversationId, format: Format) -> Result<(String, String), Coded> {
    let store = app.chats.of(id).await?;
    ask(&store, move |s| {
        let title = s.get(id)?.title;
        let text = match format {
            Format::Json => s.export_json(id)?,
            Format::Markdown => {
                let tr = |key| crate::i18n::tr(key, &[]);
                s.export_markdown(id, &MarkdownLabels { user: tr("chats.export_user"), assistant: tr("chats.export_assistant"), attachments: tr("chats.export_attachments"), tools: tr("chats.export_tools") })?
            }
        };
        Ok((title, text))
    })
    .await
}

/// A title as a file name both systems take.
pub(super) fn file_name(title: &str) -> String {
    let name: String = title.chars().map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c }).take(60).collect();
    let name = name.trim_matches([' ', '.']);
    if name.is_empty() { "chat".into() } else { name.into() }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportReq {}

/// Reads a JSON export the user picks into a new conversation. It has no target until the user picks one.
#[tauri::command]
pub async fn chats_import(view: Webview, handle: AppHandle, app: A<'_>, req: ImportReq) -> R<Value> {
    from_page(&view)?;
    let ImportReq {} = req;
    let picked = tauri::async_runtime::spawn_blocking(move || {
        let tr = |key| crate::i18n::tr(key, &[]);
        file_window(&handle, tr("dialog.import_chat")).add_filter(tr("dialog.chat_filter"), &["json"]).blocking_pick_file().and_then(|p| p.into_path().ok())
    })
    .await
    .map_err(|e| e.to_string())?;
    let Some(from) = picked else { return Ok(json!({ "cancelled": true })) };
    imported(app.inner(), &from).await.map_err(plain)
}

pub(super) async fn imported(app: &App, from: &Path) -> Result<Value, Coded> {
    let store = app.chats.saved().await?;
    let from = from.to_path_buf();
    let c = tokio::task::spawn_blocking(move || {
        // before the file is read into memory
        let size = std::fs::metadata(&from).map_err(|e| io_coded(&from, &e))?.len();
        if size > MAX_TRANSFER_BYTES as u64 {
            return Err(store_error(Error::TooLarge { size, limit: MAX_TRANSFER_BYTES as u64 }));
        }
        let bytes = std::fs::read(&from).map_err(|e| io_coded(&from, &e))?;
        store.import_json(&bytes).map_err(store_error)
    })
    .await
    .unwrap_or_else(|_| Err(store_error(Error::Database(0))))?;
    Ok(json!({ "cancelled": false, "conversation": conversation(&c) }))
}

/// A Word, Excel or PowerPoint file to take the text of. `reading` is a name the page makes up, to stop it by.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OfficeReq {
    reading: String,
    name: String,
    /// Standard base64.
    data: String,
}

/// What the file says (`office::Text`), or `null` when the reading was stopped. Nothing of it is saved.
#[tauri::command]
pub async fn chats_read_office(view: Webview, app: A<'_>, req: OfficeReq) -> R<Value> {
    from_page(&view)?;
    let refused = |code| plain(coded(code, &[("name", json!(req.name))]));
    if !office::is_office(&req.name) {
        return Err(refused(Code::ChatAttachmentType));
    }
    let (Ok(bytes), Ok(plinth)) = (BASE64_STANDARD.decode(&req.data), std::env::current_exe()) else { return Err(refused(Code::ChatDocumentUnreadable)) };
    let (stop, stopped) = oneshot::channel();
    app.chats.reading.lock().unwrap().insert(req.reading.clone(), stop);
    let text = tokio::select! {
        text = office::read(&plinth, &req.name, &bytes) => Some(text),
        _ = stopped => None,
    };
    app.chats.reading.lock().unwrap().remove(&req.reading);
    match text {
        None => Ok(Value::Null),
        Some(Ok(text)) => Ok(json!(text)),
        Some(Err(office::Failed::Password)) => Err(refused(Code::ChatDocumentPassword)),
        Some(Err(office::Failed::Unreadable)) => Err(refused(Code::ChatDocumentUnreadable)),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadingReq {
    reading: String,
}

#[tauri::command]
pub async fn chats_stop_reading(view: Webview, app: A<'_>, req: ReadingReq) -> R<()> {
    from_page(&view)?;
    // dropping the sender stops it
    app.chats.reading.lock().unwrap().remove(&req.reading);
    Ok(())
}
