//! Pi Agent web search: the extension only asks the host, the tool is offered only when this conversation's search
//! switch is on and a search service is saved, every call is confirmed in ask/read-only modes (never in full access),
//! remembered grants skip later confirms, and the switch/service/key are re-read after confirmation so a change refuses
//! the call before any request goes out. Stop and timeout cancel the HTTP request. The key never enters the Pi process,
//! its gate config, the conversation store, exports or logs.

use super::*;
use super::super::cmds::{DecideReq, ForgetReq, SaveSearchReq};
use super::super::own::{ChatMode, Own, PiPermission};
use super::super::pi;
use super::pi::{info, install_fake, rpc_log, workspace};
use crate::real::chats::Leaving;
use plinth_chatstore::ToolsChoice;
use plinth_runtime::secrets::SecretStore;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

const SEARCH_KEY: &str = "BSA-made-up-pi-search-key-0123456789";
const NEW_KEY: &str = "BSA-made-up-pi-search-new-key-0987654321";

fn node(script: &Path, args: &[&str]) -> Value {
    let out = Command::new("node").arg(script).args(args).output().expect("node runs");
    assert!(out.status.success(), "node harness failed: {}", String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice(&out.stdout).expect("the harness printed JSON")
}

async fn save_search(rig: &Rig, provider: Option<&str>, key: Option<&str>, clear: bool) -> Value {
    cmds::tools_save_search(&rig.app, SaveSearchReq { provider: provider.map(Into::into), key: key.map(Into::into), clear }).await.unwrap()
}

fn search_at(rig: &Rig, base: &str) {
    *rig.app.chats.search_base.lock().unwrap() = Some(base.to_string());
}

fn search_setup(rig: &Rig) {
    rig.app.chats.search_secrets.set("chat_search_key_brave", SEARCH_KEY).unwrap();
}

async fn create_pi_search(rig: &Rig, ws: &Path, permission: PiPermission, search: bool) -> (ConversationId, i64) {
    let settings = Own {
        system_prompt: None,
        params: None,
        assistant: None,
        mode: ChatMode::Pi,
        workspace: Some(ws.to_string_lossy().into_owned()),
        pi_tools: None,
        pi_permission: permission,
    };
    let c = cmds::create(
        &rig.app,
        CreateReq {
            title: "pi-search".into(),
            target: Some(Pick::Local {}),
            temporary: false,
            settings: Some(own_json(&settings)),
            tools: Some(ToolsChoice { search, mcp: vec![] }),
        },
    )
    .await
    .unwrap();
    (ConversationId(c["id"].as_i64().unwrap()), c["version"].as_i64().unwrap())
}

async fn pi_search_rig(permission: PiPermission) -> (Rig, ConversationId, i64, std::path::PathBuf, Server) {
    let rig = rig_with(|app| app.instance.lock().unwrap().ctx = 8192);
    install_fake(&rig);
    let model = Server::new().await;
    rig.run_local(&model, "llama_cpp");
    search_setup(&rig);
    let search = Server::new().await;
    search_at(&rig, &format!("http://{}", search.addr));
    let ws = workspace(&rig, "ws-pi-search");
    let (id, version) = create_pi_search(&rig, &ws, permission, true).await;
    (rig, id, version, ws, search)
}

fn script(calls: Value, final_text: &str) -> String {
    format!("SCRIPT {}", json!({ "calls": calls, "final": final_text }))
}

fn search_call(id: &str, query: &str) -> Value {
    json!({ "id": id, "name": "web_search", "arguments": { "query": query } })
}

async fn wait_tool(rig: &mut Rig, status: &str) -> Value {
    timeout(SOON, async {
        loop {
            let (name, v) = rig.event().await;
            if name == "chat://tool" && v["call"]["server"] == "search" && v["call"]["status"] == status {
                return v;
            }
        }
    })
    .await
    .expect("the expected search tool event arrived")
}

fn decide(rig: &Rig, id: ConversationId, request: &str, seq: i64, allow: bool, remember: bool) -> Result<(), Coded> {
    cmds::decide(&rig.app, DecideReq { id, request: request.to_string(), seq, allow, remember }).map(|_| ())
}

fn brave_ok() -> String {
    json!({ "web": { "results": [{ "title": "标题一", "url": "https://example.com/1", "description": "摘要一" }] } }).to_string()
}

fn files_under(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            files_under(&path, out);
        } else if path.is_file() {
            out.push(path);
        }
    }
}

async fn assert_no_search_key_anywhere(rig: &Rig, id: ConversationId, ws: &Path, thread: &Value) {
    let info_text = info(ws).to_string();
    assert!(!info_text.contains(SEARCH_KEY), "the Pi process launch record must not hold the search key");
    assert!(!info_text.contains(NEW_KEY), "the Pi process launch record must not hold a changed search key");
    let rpc = std::fs::read_to_string(ws.join("fake-pi-rpc.jsonl")).unwrap_or_default();
    assert!(!rpc.contains(SEARCH_KEY) && !rpc.contains(NEW_KEY), "the RPC traffic must not hold the search key");
    assert!(!rig.log.lock().unwrap().join("\n").contains(SEARCH_KEY), "logs must not hold the search key");
    let get_text = json!(cmds::get(&rig.app, id).await.unwrap()).to_string();
    assert!(!get_text.contains(SEARCH_KEY) && !get_text.contains(NEW_KEY), "the page view must not hold the search key");
    assert!(!thread.to_string().contains(SEARCH_KEY) && !thread.to_string().contains(NEW_KEY), "the stored tool call must not hold the search key");
    assert!(!rig.on_disk(SEARCH_KEY) && !rig.on_disk(NEW_KEY), "the database must not hold the search key");
    let mut files = Vec::new();
    files_under(&rig.dir.path().join("pi"), &mut files);
    for path in files {
        if let Ok(text) = std::fs::read_to_string(&path) {
            assert!(!text.contains(SEARCH_KEY) && !text.contains(NEW_KEY), "the isolated Pi directory must not hold the search key: {}", path.display());
        }
    }
}

#[test]
fn extension_registers_web_search_with_the_same_schema_confirms_the_full_query_and_runs_through_host() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let ext = dir.path().join("ext.js");
    std::fs::write(&ext, super::super::pi::PI_EXTENSION_JS).unwrap();
    std::fs::write(
        dir.path().join("plinth-pi-gate.json"),
        serde_json::to_string(&json!({ "enabled": ["web_search", "read", "ls"], "workspace": ws })).unwrap(),
    )
    .unwrap();
    let query = "完整 查询 \"with quotes\" and\nnewline";
    let harness = dir.path().join("harness-search.mjs");
    std::fs::write(
        &harness,
        r#"
import { pathToFileURL } from "node:url";
const [,, extPath, query] = process.argv;
const mod = await import(pathToFileURL(extPath).href);
const handlers = {};
const registered = [];
const tools = [];
mod.default({ on(name, fn) { (handlers[name] ||= []).push(fn); }, registerTool(t) { registered.push({ name: t.name, label: t.label, description: t.description, parameters: t.parameters }); tools.push(t); } });
let answer = true;
const confirms = [];
const inputs = [];
const notifies = [];
const ctx = {
  ui: {
    confirm: async (title, message) => { confirms.push({ title, message: JSON.parse(message) }); return answer; },
    input: async (title, placeholder) => { inputs.push({ title, placeholder }); return JSON.stringify({ text: "1. 标题一\n   https://example.com/1\n   摘要一", is_error: false, details: {} }); },
    notify: (message) => notifies.push(JSON.parse(message)),
  },
  getSystemPromptOptions: () => ({}),
};
const tool = tools.find((t) => t.name === "web_search");
const call = await handlers.tool_call[0]({ toolName: "web_search", toolCallId: "call-search", input: { query } }, ctx);
const result = await tool.execute("call-search", { query }, undefined, undefined, ctx);
answer = false;
const denied = await handlers.tool_call[0]({ toolName: "web_search", toolCallId: "call-denied", input: { query } }, ctx);
const bad = await handlers.tool_call[0]({ toolName: "web_search", toolCallId: "call-bad", input: { query: "   " } }, ctx);
const longText = "HEAD-" + "x".repeat(60 * 1024) + "-TAIL";
const long = await handlers.tool_result[0]({ toolName: "web_search", toolCallId: "call-search", content: [{ type: "text", text: longText }] });
console.log(JSON.stringify({ registered, call: call ?? null, confirms, inputs, result, denied: denied ?? null, bad: bad ?? null, long: long ?? null, notifies }));
"#,
    )
    .unwrap();
    let got = node(&harness, &[ext.to_str().unwrap(), query]);
    let reg = got["registered"].as_array().unwrap().iter().find(|r| r["name"].as_str() == Some("web_search")).expect("web_search registered");
    let defs = super::super::tools::definitions();
    assert_eq!(reg["description"], defs[0]["function"]["description"]);
    assert_eq!(reg["parameters"], defs[0]["function"]["parameters"], "parameters match ordinary chat exactly");
    assert_eq!(reg["parameters"]["additionalProperties"], false);
    assert_eq!(got["call"], Value::Null, "an allowed search proceeds to execute: {got}");
    assert_eq!(got["confirms"].as_array().unwrap().len(), 2, "allowed then denied");
    let payload = &got["confirms"][0]["message"];
    assert_eq!(payload["kind"], "tool-confirm");
    assert_eq!(payload["toolName"], "web_search");
    assert_eq!(payload["input"], json!({ "query": query }), "the complete query reaches the confirmation payload");
    assert_eq!(got["denied"]["block"], true, "{got}");
    assert_eq!(got["bad"]["block"], true, "an empty query is blocked before asking");
    assert_eq!(got["confirms"].as_array().unwrap().len(), 2, "the invalid query did not confirm");
    assert_eq!(got["inputs"].as_array().unwrap().len(), 1);
    assert_eq!(got["inputs"][0]["title"], pi::search::RUN_TITLE);
    let run = serde_json::from_str::<Value>(got["inputs"][0]["placeholder"].as_str().unwrap()).unwrap();
    assert_eq!(run["toolCallId"], "call-search");
    assert_eq!(run["query"], query, "the host receives the whole query");
    assert_eq!(got["result"]["content"][0]["text"], "1. 标题一\n   https://example.com/1\n   摘要一");
    assert_eq!(got["result"]["isError"], false);
    let truncated = got["long"]["content"].as_array().expect("long search results get the same head truncation as other Pi tools");
    let kept = truncated[0]["text"].as_str().unwrap();
    assert!(kept.starts_with("HEAD-") && !kept.contains("-TAIL"), "the head is kept and the tail is dropped");
    assert!(kept.len() <= 20 * 1024, "kept bytes stay within 20 KB: {}", kept.len());
    let notice = truncated.last().unwrap()["text"].as_str().unwrap();
    assert!(notice.contains("Output truncated: showing 20480 of 61450 bytes. Longer output was not shown."), "{notice}");
}

#[test]
fn extension_blocks_web_search_when_registration_failed_or_disabled() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let ext = dir.path().join("ext.js");
    std::fs::write(&ext, super::super::pi::PI_EXTENSION_JS).unwrap();
    let cfg = dir.path().join("plinth-pi-gate.json");
    std::fs::write(&cfg, serde_json::to_string(&json!({ "enabled": ["web_search", "read", "ls"], "workspace": ws })).unwrap()).unwrap();
    let harness = dir.path().join("harness-search-block.mjs");
    std::fs::write(
        &harness,
        r#"
import { pathToFileURL } from "node:url";
const [,, extPath] = process.argv;
const mod = await import(pathToFileURL(extPath).href);
const handlers = {};
mod.default({ on(name, fn) { (handlers[name] ||= []).push(fn); }, registerTool() { throw new Error("synthetic registration failure"); } });
let confirms = 0;
const ctx = { ui: { confirm: async () => { confirms++; return true; }, notify: () => {} }, getSystemPromptOptions: () => ({}) };
const r = await handlers.tool_call[0]({ toolName: "web_search", toolCallId: "c", input: { query: "hello" } }, ctx);
console.log(JSON.stringify({ result: r, confirms }));
"#,
    )
    .unwrap();
    let got = node(&harness, &[ext.to_str().unwrap()]);
    assert_eq!(got["result"]["block"], true, "{got}");
    assert_eq!(got["result"]["terminate"], true, "{got}");
    assert_eq!(got["confirms"], 0, "a search whose override failed is never offered for confirmation: {got}");
    assert!(got["result"]["reason"].as_str().unwrap().contains("could not be registered"), "{got}");

    std::fs::write(&cfg, serde_json::to_string(&json!({ "enabled": ["read", "ls"], "workspace": ws })).unwrap()).unwrap();
    let disabled = dir.path().join("harness-search-off.mjs");
    std::fs::write(
        &disabled,
        r#"
import { pathToFileURL } from "node:url";
const [,, extPath] = process.argv;
const mod = await import(pathToFileURL(extPath).href);
const handlers = {};
const registered = [];
mod.default({ on(name, fn) { (handlers[name] ||= []).push(fn); }, registerTool(t) { registered.push(t.name); } });
let confirms = 0;
const ctx = { ui: { confirm: async () => { confirms++; return true; }, notify: () => {} }, getSystemPromptOptions: () => ({}) };
const r = await handlers.tool_call[0]({ toolName: "web_search", toolCallId: "c", input: { query: "hello" } }, ctx);
console.log(JSON.stringify({ result: r, confirms, registered }));
"#,
    )
    .unwrap();
    let off = node(&disabled, &[ext.to_str().unwrap()]);
    assert_eq!(off["result"]["block"], true, "{off}");
    assert_eq!(off["confirms"], 0, "{off}");
    assert!(!off["registered"].as_array().unwrap().iter().any(|n| n.as_str() == Some("web_search")), "{off}");
}

#[tokio::test]
async fn search_tool_is_offered_only_when_enabled_and_a_service_is_available() {
    let mut rig = rig_with(|app| app.instance.lock().unwrap().ctx = 8192);
    install_fake(&rig);
    let server = Server::new().await;
    rig.run_local(&server, "llama_cpp");
    // 1. No saved key, conversation switch on: the auto browser entry still offers web_search (no dead end about a key).
    let ws = workspace(&rig, "ws-offer-none");
    let (id, version) = create_pi_search(&rig, &ws, PiPermission::Ask, true).await;
    let t = rig.send(id, None, version, "hello").await;
    assert_eq!(rig.done(&t["request"]).await["status"], "done");
    let start = info(&ws);
    let args: Vec<String> = start["args"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
    let at = args.iter().position(|a| a == "--tools").unwrap();
    assert!(args[at + 1].split(',').any(|n| n == "web_search"), "auto browser entry offers search: {}", args[at + 1]);
    let agent = args.iter().position(|a| a == "--agent-dir").unwrap();
    let agent = std::path::PathBuf::from(&args[agent + 1]);
    let gate: Value = serde_json::from_str(&std::fs::read_to_string(agent.join("plinth-pi-gate.json")).unwrap()).unwrap();
    assert!(gate["enabled"].as_array().unwrap().iter().any(|n| n == "web_search"), "{gate}");
    assert!(!std::fs::read_to_string(agent.join("plinth-pi-gate.json")).unwrap().contains(SEARCH_KEY));

    // 2. Service saved but conversation switch off: still no web_search.
    search_setup(&rig);
    let ws = workspace(&rig, "ws-offer-off");
    let (id, version) = create_pi_search(&rig, &ws, PiPermission::Ask, false).await;
    let t = rig.send(id, None, version, "hello").await;
    assert_eq!(rig.done(&t["request"]).await["status"], "done");
    let start = info(&ws);
    let args: Vec<String> = start["args"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
    let at = args.iter().position(|a| a == "--tools").unwrap();
    assert!(!args[at + 1].split(',').any(|n| n == "web_search"), "switch off: {}", args[at + 1]);
    let agent = args.iter().position(|a| a == "--agent-dir").unwrap();
    let gate: Value = serde_json::from_str(&std::fs::read_to_string(Path::new(&args[agent + 1]).join("plinth-pi-gate.json")).unwrap()).unwrap();
    assert!(!gate["enabled"].as_array().unwrap().iter().any(|n| n == "web_search"), "{gate}");

    // 3. Service saved, switch on, ask mode: web_search is in the fixed passthrough allowlist and gate config, without the key.
    let ws = workspace(&rig, "ws-offer-on");
    let (id, version) = create_pi_search(&rig, &ws, PiPermission::Ask, true).await;
    let t = rig.send(id, None, version, "hello").await;
    assert_eq!(rig.done(&t["request"]).await["status"], "done");
    let start_text = info(&ws).to_string();
    let args: Vec<String> = info(&ws)["args"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
    let at = args.iter().position(|a| a == "--tools").unwrap();
    assert!(args[at + 1].split(',').any(|n| n == "web_search"), "search on: {}", args[at + 1]);
    let agent = args.iter().position(|a| a == "--agent-dir").unwrap();
    let gate_text = std::fs::read_to_string(Path::new(&args[agent + 1]).join("plinth-pi-gate.json")).unwrap();
    let gate: Value = serde_json::from_str(&gate_text).unwrap();
    assert!(gate["enabled"].as_array().unwrap().iter().any(|n| n == "web_search"), "{gate}");
    assert!(!gate_text.contains(SEARCH_KEY) && !start_text.contains(SEARCH_KEY), "no key in config or launch record");

    // 4. Read-only still offers web_search (search is not a file write) and still withholds shell/write/edit.
    let ws = workspace(&rig, "ws-offer-ro");
    let (id, version) = create_pi_search(&rig, &ws, PiPermission::ReadOnly, true).await;
    let t = rig.send(id, None, version, "hello").await;
    assert_eq!(rig.done(&t["request"]).await["status"], "done");
    let args: Vec<String> = info(&ws)["args"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
    let at = args.iter().position(|a| a == "--tools").unwrap();
    let names: Vec<&str> = args[at + 1].split(',').collect();
    assert!(names.contains(&"web_search") && names.contains(&"read") && names.contains(&"ls"), "{names:?}");
    assert!(!names.contains(&"write") && !names.contains(&"edit") && !names.contains(&pi::shell::tool_name()), "{names:?}");

    // 5. Pi file-tools master switch off does not take away a search that its own switch enabled.
    let settings = Own {
        system_prompt: None,
        params: None,
        assistant: None,
        mode: ChatMode::Pi,
        workspace: Some(workspace(&rig, "ws-offer-pi-off").to_string_lossy().into_owned()),
        pi_tools: Some(false),
        pi_permission: PiPermission::Ask,
    };
    let ws5 = workspace(&rig, "ws-offer-pi-off");
    let c = cmds::create(
        &rig.app,
        CreateReq { title: "pi-search".into(), target: Some(Pick::Local {}), temporary: false, settings: Some(own_json(&settings)), tools: Some(ToolsChoice { search: true, mcp: vec![] }) },
    )
    .await
    .unwrap();
    let id = ConversationId(c["id"].as_i64().unwrap());
    let version = c["version"].as_i64().unwrap();
    let t = rig.send(id, None, version, "hello").await;
    assert_eq!(rig.done(&t["request"]).await["status"], "done");
    let args: Vec<String> = info(&ws5)["args"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
    let at = args.iter().position(|a| a == "--tools").unwrap();
    assert_eq!(args[at + 1], "web_search", "web search follows its own tools-menu switch");

    rig.app.chats.close(Leaving::Quit).await;
}

#[tokio::test]
async fn ask_mode_confirms_full_query_runs_search_saves_result_and_never_leaks_the_key() {
    let (mut rig, id, version, ws, search) = pi_search_rig(PiPermission::Ask).await;
    let query = "完整 查询 词 \"quoted\" 今天 新闻";
    let t = rig.send(id, None, version, &script(json!([search_call("call_search_ask", query)]), "search done")).await;
    let request = t["request"].as_str().unwrap().to_string();
    let awaiting = wait_tool(&mut rig, "awaiting").await;
    let call = &awaiting["call"];
    assert_eq!(call["server"], "search", "{call}");
    assert_eq!(call["tool"], "web_search", "{call}");
    assert_eq!(call["function_name"], "web_search", "{call}");
    assert_eq!(call["arguments"], serde_json::to_string(&json!({ "query": query })).unwrap(), "the full query is shown");
    assert_eq!(call["result"], Value::Null);
    assert!(call["can_remember"] != json!(false), "remember is offered for search: {call}");
    assert!(!awaiting.to_string().contains(SEARCH_KEY));
    assert!(!rig.log.lock().unwrap().join("\n").contains(query), "the query is not logged");
    search.nobody_comes().await;

    decide(&rig, id, &request, call["seq"].as_i64().unwrap(), true, false).unwrap();
    let sc = search.next().await;
    assert!(sc.head.starts_with("GET /res/v1/web/search?"), "{}", sc.head);
    let lower = sc.head.to_ascii_lowercase();
    assert!(lower.contains(&format!("x-subscription-token: {}", SEARCH_KEY.to_ascii_lowercase())), "{}", sc.head);
    let encoded_query = url_encoded(query);
    assert!(sc.head.contains(&format!("q={encoded_query}")), "query sent: {}", sc.head);
    assert!(sc.head.contains("count=10"));
    sc.answer("200 OK", &brave_ok()).await;
    let done_tool_ev = wait_tool(&mut rig, "done").await;
    let done = rig.done(&t["request"]).await;
    assert_eq!((&done["status"], &done["error"]), (&json!("done"), &Value::Null), "{done}");
    let expected = "1. 标题一\n   https://example.com/1\n   摘要一";
    assert_eq!(done_tool_ev["call"]["result"], expected);
    let thread = rig.thread(id).await;
    let reply = thread.last().unwrap();
    assert_eq!(reply["content"], "search done");
    let stored = &reply["tools"][0];
    assert_eq!((stored["server"].as_str(), stored["tool"].as_str(), stored["status"].as_str(), stored["result"].as_str()), (Some("search"), Some("web_search"), Some("done"), Some(expected)));
    assert_no_search_key_anywhere(&rig, id, &ws, &reply).await;

    // The result and card survive closing and reopening the conversation store.
    rig.app.chats.close(Leaving::Quit).await;
    rig.app.chats.reopen().await;
    let reopened = cmds::get(&rig.app, id).await.unwrap();
    let stored_after = &reopened["messages"].as_array().unwrap().last().unwrap()["tools"][0];
    assert_eq!((stored_after["status"].as_str(), stored_after["result"].as_str()), (Some("done"), Some(expected)));
    let export = cmds::exported(&rig.app, id, Format::Json).await.unwrap().1;
    assert!(export.contains("web_search") && export.contains("标题一"), "the search result is exported");
    assert!(!export.contains(SEARCH_KEY), "the export never carries the search key");
    rig.app.chats.close(Leaving::Quit).await;
}

fn url_encoded(query: &str) -> String {
    let mut out = String::new();
    for b in query.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

#[tokio::test]
async fn read_only_pi_search_asks_remembers_and_the_grant_skips_the_next_ask() {
    let (mut rig, id, version, _ws, search) = pi_search_rig(PiPermission::ReadOnly).await;
    let t = rig.send(id, None, version, &script(json!([search_call("call_ro_1", "read only query")]), "first")).await;
    let request = t["request"].as_str().unwrap().to_string();
    let awaiting = wait_tool(&mut rig, "awaiting").await;
    assert_eq!(awaiting["call"]["arguments"], "{\"query\":\"read only query\"}");
    decide(&rig, id, &request, awaiting["call"]["seq"].as_i64().unwrap(), true, true).unwrap();
    search.next().await.answer("200 OK", &brave_ok()).await;
    let done = rig.done(&t["request"]).await;
    assert_eq!(done["status"], "done", "{done}");
    assert_eq!(cmds::get(&rig.app, id).await.unwrap()["grants"], json!([{ "server": "search", "tool": "web_search" }]));

    // Next turn in the same conversation: the remembered grant skips the question and runs directly.
    let t2 = rig.send(id, Some(t["reply"].as_i64().unwrap()), done["version"].as_i64().unwrap(), &script(json!([search_call("call_ro_2", "remembered query")]), "second")).await;
    let sc = search.next().await;
    assert!(sc.head.starts_with("GET /res/v1/web/search?"), "{}", sc.head);
    sc.answer("200 OK", &brave_ok()).await;
    let mut saw_awaiting = false;
    let mut done2 = None;
    while done2.is_none() {
        let (name, v) = rig.event().await;
        if name == "chat://tool" && v["call"]["server"] == "search" && v["call"]["status"] == "awaiting" {
            saw_awaiting = true;
        }
        if name == "chat://delta" && v["id"] == t2["request"] && v["done"] == true {
            done2 = Some(v);
        }
    }
    assert!(!saw_awaiting, "a remembered grant must skip the next confirmation");
    let done2 = done2.unwrap();
    assert_eq!(done2["status"], "done", "{done2}");
    let thread = rig.thread(id).await;
    assert_eq!(thread.last().unwrap()["tools"][0]["status"], "done");
    // Revoking the grant makes the next call ask again.
    cmds::forget(&rig.app, ForgetReq { id, server: Some("search".into()), tool: Some("web_search".into()) }).unwrap();
    assert_eq!(cmds::get(&rig.app, id).await.unwrap()["grants"], json!([]));
    search.nobody_comes().await;
    rig.app.chats.close(Leaving::Quit).await;
}

#[tokio::test]
async fn full_access_runs_pi_search_without_asking() {
    let (mut rig, id, version, _ws, search) = pi_search_rig(PiPermission::Full).await;
    let t = rig.send(id, None, version, &script(json!([search_call("call_full", "full access query")]), "full done")).await;
    let sc = search.next().await;
    assert!(sc.head.starts_with("GET /res/v1/web/search?"), "{}", sc.head);
    sc.answer("200 OK", &brave_ok()).await;
    let mut saw_awaiting = false;
    let mut done = None;
    while done.is_none() {
        let (name, v) = rig.event().await;
        if name == "chat://tool" && v["call"]["server"] == "search" && v["call"]["status"] == "awaiting" {
            saw_awaiting = true;
        }
        if name == "chat://delta" && v["id"] == t["request"] && v["done"] == true {
            done = Some(v);
        }
    }
    assert!(!saw_awaiting, "full access must not show a confirmation for web_search");
    let done = done.unwrap();
    assert_eq!((&done["status"], &done["error"]), (&json!("done"), &Value::Null), "{done}");
    let thread = rig.thread(id).await;
    let stored = &thread.last().unwrap()["tools"][0];
    assert_eq!((stored["status"].as_str(), stored["is_error"].as_bool()), (Some("done"), Some(false)));
    assert!(stored["result"].as_str().unwrap().contains("标题一"));
    assert!(stored.get("can_remember").is_none(), "full access needs no remembered grant");
    rig.app.chats.close(Leaving::Quit).await;
}

#[tokio::test]
async fn changing_switch_service_or_key_while_a_pi_search_waits_refuses_after_confirmation_without_sending() {
    let query = "very secret query words for 5831";
    let cases = ["off", "clear", "key", "provider"];
    for case in cases {
        let (mut rig, id, version, ws, search) = pi_search_rig(PiPermission::Ask).await;
        let t = rig.send(id, None, version, &script(json!([search_call("call_change", query)]), "nope")).await;
        let request = t["request"].as_str().unwrap().to_string();
        let awaiting = wait_tool(&mut rig, "awaiting").await;
        let seq = awaiting["call"]["seq"].as_i64().unwrap();
        match case {
            "off" => {
                cmds::set_tools(&rig.app, id, ToolsChoice { search: false, mcp: vec![] }).await.unwrap();
            }
            "clear" => {
                save_search(&rig, None, None, true).await;
            }
            "key" => {
                save_search(&rig, Some("brave"), Some(NEW_KEY), false).await;
            }
            "provider" => {
                save_search(&rig, Some("bocha"), Some("bocha-new-key"), false).await;
            }
            _ => unreachable!(),
        }
        decide(&rig, id, &request, seq, true, true).unwrap();
        let failed = wait_tool(&mut rig, "failed").await;
        let said = failed["call"]["result"].as_str().unwrap();
        match case {
            "off" => assert!(said.contains("关闭"), "{case}: {said}"),
            "clear" => assert!(said.contains("www.bing.com") || said.contains("清除"), "{case}: {said}"),
            "key" => {
                assert!(said.contains("密钥已更换"), "{case}: {said}");
                assert!(!said.contains(SEARCH_KEY) && !said.contains(NEW_KEY), "{case}: {said}");
            }
            "provider" => {
                assert!(said.contains("api.search.brave.com") && said.contains("api.bocha.cn"), "{case}: {said}");
                assert!(!said.contains(SEARCH_KEY) && !said.contains("bocha-new-key"), "{case}: {said}");
            }
            _ => unreachable!(),
        }
        assert_eq!(failed["call"]["is_error"], true);
        search.nobody_comes().await;
        let done = rig.done(&t["request"]).await;
        assert_eq!((&done["status"], &done["error"]), (&json!("done"), &Value::Null), "{case}: {done}");
        let thread = rig.thread(id).await;
        let stored = &thread.last().unwrap()["tools"][0];
        assert_eq!((stored["status"].as_str(), stored["is_error"].as_bool()), (Some("failed"), Some(true)), "{case}");
        assert!(!rig.log.lock().unwrap().join("\n").contains(query), "{case}: the query is not logged");
        assert_no_search_key_anywhere(&rig, id, &ws, thread.last().unwrap()).await;
        rig.app.chats.close(Leaving::Quit).await;
    }
}

#[tokio::test]
async fn stop_during_pi_search_cancels_the_request_and_records_stopped() {
    let (mut rig, id, version, ws, search) = pi_search_rig(PiPermission::Ask).await;
    let t = rig.send(id, None, version, &script(json!([search_call("call_stop", "stop me")]), "never")).await;
    let request = t["request"].as_str().unwrap().to_string();
    let awaiting = wait_tool(&mut rig, "awaiting").await;
    decide(&rig, id, &request, awaiting["call"]["seq"].as_i64().unwrap(), true, false).unwrap();
    let held = search.next().await;
    assert!(held.head.starts_with("GET /res/v1/web/search?"), "{}", held.head);
    assert!(rig.app.chats.stop(&request));
    let done = timeout(Duration::from_secs(10), rig.done(&t["request"])).await.expect("stop returns");
    assert_eq!((&done["status"], &done["cancelled"], &done["error"]), (&json!("stopped"), &json!(true), &Value::Null), "{done}");
    timeout(Duration::from_secs(3), held.closed()).await.expect("the search request was cancelled when the turn stopped");
    let thread = rig.thread(id).await;
    let stored = &thread.last().unwrap()["tools"][0];
    assert_eq!((stored["status"].as_str(), stored["result"].as_str()), (Some("stopped"), None));
    assert!(!rig.log.lock().unwrap().join("\n").contains(SEARCH_KEY));
    let _ = ws;
    rig.app.chats.close(Leaving::Quit).await;
}

#[tokio::test]
async fn timeout_during_pi_search_cancels_the_request_and_fails_only_the_call() {
    let rig = rig_with(|app| {
        app.instance.lock().unwrap().ctx = 8192;
        app.chats.search_timeout = Duration::from_millis(150);
    });
    install_fake(&rig);
    let model = Server::new().await;
    rig.run_local(&model, "llama_cpp");
    search_setup(&rig);
    let search = Server::new().await;
    search_at(&rig, &format!("http://{}", search.addr));
    let ws = workspace(&rig, "ws-pi-search-timeout");
    let (id, version) = create_pi_search(&rig, &ws, PiPermission::Ask, true).await;
    let mut rig = rig;
    let t = rig.send(id, None, version, &script(json!([search_call("call_timeout", "timeout query")]), "after timeout")).await;
    let request = t["request"].as_str().unwrap().to_string();
    let awaiting = wait_tool(&mut rig, "awaiting").await;
    decide(&rig, id, &request, awaiting["call"]["seq"].as_i64().unwrap(), true, false).unwrap();
    let held = search.next().await;
    assert!(held.head.starts_with("GET /res/v1/web/search?"), "{}", held.head);
    let failed = wait_tool(&mut rig, "failed").await;
    assert_eq!(failed["call"]["result"], "搜索失败：api.search.brave.com 没有及时回应");
    assert_eq!(failed["call"]["is_error"], true);
    timeout(Duration::from_secs(3), held.closed()).await.expect("the search request was cancelled on timeout");
    let done = rig.done(&t["request"]).await;
    assert_eq!((&done["status"], &done["error"]), (&json!("done"), &Value::Null), "the turn continues after a search timeout: {done}");
    let thread = rig.thread(id).await;
    let reply = thread.last().unwrap();
    assert_eq!(reply["content"], "after timeout");
    let stored = &reply["tools"][0];
    assert_eq!((stored["status"].as_str(), stored["is_error"].as_bool()), (Some("failed"), Some(true)));
    assert!(stored["result"].as_str().unwrap().contains("没有及时回应"));
    assert_no_search_key_anywhere(&rig, id, &ws, reply).await;
    rig.app.chats.close(Leaving::Quit).await;
}

#[tokio::test]
async fn a_long_bocha_summary_is_head_truncated_with_a_notice_on_the_pi_card_and_store() {
    let (mut rig, id, version, ws, search) = pi_search_rig(PiPermission::Ask).await;
    save_search(&rig, Some("bocha"), Some(NEW_KEY), false).await;
    let tail = "TAIL-MARKER-LONG-SUMMARY";
    let summary = format!("{} {} {tail}", "博查超长摘要".repeat(1000), "x".repeat(70_000));
    let answer = json!({ "data": { "webPages": { "value": [{ "name": "超长摘要", "url": "https://example.cn/long", "summary": summary, "snippet": "短" }] } } }).to_string();
    let t = rig.send(id, None, version, &script(json!([search_call("call_long", "long summary query")]), "after long")).await;
    let request = t["request"].as_str().unwrap().to_string();
    let awaiting = wait_tool(&mut rig, "awaiting").await;
    assert_eq!(awaiting["call"]["arguments"], "{\"query\":\"long summary query\"}");
    decide(&rig, id, &request, awaiting["call"]["seq"].as_i64().unwrap(), true, false).unwrap();
    let sc = search.next().await;
    assert!(sc.head.starts_with("POST /v1/web-search "), "{}", sc.head);
    assert_eq!(sc.body, json!({ "query": "long summary query", "count": 10, "summary": true }));
    sc.answer("200 OK", &answer).await;
    let done = rig.done(&t["request"]).await;
    assert_eq!((&done["status"], &done["error"]), (&json!("done"), &Value::Null), "{done}");
    let thread = rig.thread(id).await;
    let reply = thread.last().unwrap();
    let stored = &reply["tools"][0];
    assert_eq!((stored["status"].as_str(), stored["is_error"].as_bool()), (Some("done"), Some(false)));
    let result = stored["result"].as_str().unwrap();
    assert!(result.starts_with("1. 超长摘要\n   https://example.cn/long\n   博查超长摘要"), "the formatted head is kept: {:?}", &result[..120.min(result.len())]);
    assert!(result.contains("\n\n[Output truncated: showing "), "the head-truncation notice is on the card: {}", &result[result.len().saturating_sub(160)..]);
    assert!(result.ends_with("bytes. Longer output was not shown.]"), "the notice reports the cut: {}", &result[result.len().saturating_sub(160)..]);
    assert!(!result.contains(tail), "the long tail is not stored on the card");
    let kept_end = result.find("\n\n[Output truncated:").unwrap();
    assert!(kept_end <= 32 * 1024 && kept_end > 30 * 1024, "other Pi tools cap the card at 32 KB head, got {kept_end}");
    assert_no_search_key_anywhere(&rig, id, &ws, reply).await;
    rig.app.chats.close(Leaving::Quit).await;
    rig.app.chats.reopen().await;
    let reopened = cmds::get(&rig.app, id).await.unwrap();
    let card = &reopened["messages"].as_array().unwrap().last().unwrap()["tools"][0];
    assert_eq!(card["result"].as_str().unwrap(), result);
    rig.app.chats.close(Leaving::Quit).await;
}

#[tokio::test]
async fn pi_search_without_a_key_runs_through_the_browser_fallback() {
    let rig = rig_with(|app| app.instance.lock().unwrap().ctx = 8192);
    install_fake(&rig);
    let model = Server::new().await;
    rig.run_local(&model, "llama_cpp");
    let search = Server::new().await;
    let ws = workspace(&rig, "ws-pi-search-no-key");
    search_at(&rig, &format!("http://{}", search.addr));
    let (id, version) = create_pi_search(&rig, &ws, PiPermission::Ask, true).await;
    let mut rig = rig;
    let t = rig.send(id, None, version, &script(json!([search_call("call_no_key", "no key query")]), "done")).await;
    let request = t["request"].as_str().unwrap().to_string();
    let awaiting = wait_tool(&mut rig, "awaiting").await;
    let seq = awaiting["call"]["seq"].as_i64().unwrap();
    decide(&rig, id, &request, seq, true, false).unwrap();
    let sc = search.next().await;
    assert!(sc.head.starts_with("GET /?q="), "{}", sc.head);
    assert!(sc.head.to_ascii_lowercase().contains("user-agent:"), "{}", sc.head);
    sc.answer("200 OK", r#"<ol id="b_results"><li class="b_algo"><h2><a href="https://example.com/p">Pi 结果</a></h2><p>Pi 摘要</p></li></ol>"#).await;
    let done_tool = wait_tool(&mut rig, "done").await;
    assert_eq!(done_tool["call"]["result"], "1. Pi 结果\n   https://example.com/p\n   Pi 摘要");
    let done = rig.done(&t["request"]).await;
    assert_eq!((&done["status"], &done["error"]), (&json!("done"), &Value::Null), "{done}");
    rig.app.chats.close(Leaving::Quit).await;
}

#[tokio::test]
async fn steering_line_reaches_pi_while_the_host_search_is_waiting() {
    let (mut rig, id, version, ws, search) = pi_search_rig(PiPermission::Ask).await;
    let t = rig.send(id, None, version, &script(json!([search_call("call_search_steer", "waiting query")]), "search done")).await;
    let request = t["request"].as_str().unwrap().to_string();
    let awaiting = wait_tool(&mut rig, "awaiting").await;
    decide(&rig, id, &request, awaiting["call"]["seq"].as_i64().unwrap(), true, false).unwrap();
    let sc = search.next().await;
    assert!(rig.app.chats.steer_pi(id, &request, "搜索中补充".into()), "steering is accepted while the host search waits");
    timeout(Duration::from_millis(1500), async {
        loop {
            if rpc_log(&ws).iter().any(|c| c["type"] == "steer" && c["message"] == "搜索中补充") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("steer reaches Pi without waiting for the search result");
    sc.answer("200 OK", &brave_ok()).await;
    let done = rig.done(&t["request"]).await;
    assert_eq!(done["status"], "done", "{done}");
    let thread = rig.thread(id).await;
    assert!(thread.iter().any(|m| m["role"] == "user" && m["content"] == "搜索中补充"), "the steering line is saved in the conversation: {thread:?}");
    rig.app.chats.close(Leaving::Quit).await;
}
