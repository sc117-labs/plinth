//! Pi's read-only tools and confirmation gate: the embedded extension's path gate (including links out of the working
//! folder), the host's tool records/confirmation decisions/timeouts/stop cleanup, context files, truncation, tool-off
//! and template-without-tools launches, and rebuilding Pi sessions from stored tool calls.

use super::*;
use super::pi::{create_pi, info, install_fake, rpc_log, wait_file, wait_pids_gone, workspace};
use super::super::cmds::DecideReq;
use super::super::own::{ChatMode, Own};
use crate::real::chats::Leaving;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

fn node(script: &Path, args: &[&str]) -> Value {
    let out = Command::new("node").arg(script).args(args).output().expect("node runs");
    assert!(out.status.success(), "node harness failed: {}", String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice(&out.stdout).expect("the harness printed JSON")
}

fn make_link(link: &Path, target: &Path) {
    #[cfg(windows)]
    {
        let status = Command::new("cmd")
            .args(["/C", "mklink", "/J", &link.to_string_lossy(), &target.to_string_lossy()])
            .status()
            .expect("cmd mklink runs");
        assert!(status.success(), "junction from {link:?} to {target:?} was created");
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).expect("symlink is created");
    }
}

fn tool_event(v: &Value) -> &Value {
    &v["call"]
}

async fn wait_tool(rig: &mut Rig, status: Option<&str>) -> Value {
    timeout(SOON, async {
        loop {
            let (name, v) = rig.event().await;
            if name == "chat://tool" && status.is_none_or(|s| v["call"]["status"] == s) {
                return v;
            }
        }
    })
    .await
    .expect("the expected tool event arrived")
}

fn decide(rig: &Rig, id: ConversationId, request: &str, seq: i64, allow: bool, remember: bool) -> Result<(), Coded> {
    cmds::decide(&rig.app, DecideReq { id, request: request.to_string(), seq, allow, remember }).map(|_| ())
}

fn read_confirm_script(id: &str, path: &str, remote: bool) -> String {
    format!(
        "SCRIPT {}",
        json!({
            "calls": [{
                "id": id,
                "name": "read",
                "arguments": { "path": path },
                "confirm": true,
                "remote": remote,
                "result": "read-ok"
            }],
            "final": "script-done"
        })
    )
}

#[test]
fn the_embedded_extension_allows_inside_reads_and_asks_for_outside_paths_and_links() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    let outside = dir.path().join("outside");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(ws.join("inside.txt"), b"inside").unwrap();
    std::fs::write(outside.join("secret.txt"), b"secret").unwrap();
    let link = ws.join("link-out");
    make_link(&link, &outside);

    let ext = dir.path().join("ext.js");
    std::fs::write(&ext, super::super::pi::PI_EXTENSION_JS).unwrap();
    std::fs::write(dir.path().join("plinth-pi-gate.json"), serde_json::to_string(&json!({"enabled": ["read", "ls"], "workspace": ws})).unwrap()).unwrap();
    let harness = dir.path().join("harness.mjs");
    std::fs::write(
        &harness,
        r#"
import path from "node:path";
import { pathToFileURL } from "node:url";
const [,, extPath, ws, outside, link] = process.argv;
const mod = await import(pathToFileURL(extPath).href);
const handlers = {};
const pi = { on(name, fn) { (handlers[name] ||= []).push(fn); } };
mod.default(pi);
const results = {};
let answer = false;
let confirms = [];
let notifies = [];
const ui = {
  confirm: async (title, message) => { confirms.push({ title, message }); return answer; },
  notify: (message) => { notifies.push(message); },
};
const ctx = {
  ui,
  cwd: ws,
  getSystemPromptOptions: () => ({ contextFiles: [{ path: path.join(ws, "AGENTS.md"), content: "SECRET_CONTENT_SHOULD_NOT_LEAK" }] }),
};
async function call(toolName, input, confirmAnswer) {
  answer = confirmAnswer;
  confirms = [];
  notifies = [];
  const r = await handlers.tool_call[0]({ toolName, toolCallId: "call-x", input }, ctx);
  return { result: r ?? null, confirms: confirms.map((c) => JSON.parse(c.message)), notifies: notifies.map((n) => JSON.parse(n)) };
}
results.insideRead = await call("read", { path: "inside.txt" }, false);
results.insideLs = await call("ls", { path: "." }, false);
results.outsideDeny = await call("read", { path: path.join(outside, "secret.txt") }, false);
results.outsideAllow = await call("read", { path: path.join(outside, "secret.txt") }, true);
if (link) results.linkDeny = await call("read", { path: path.join(link, "secret.txt") }, false);
results.traversalDeny = await call("read", { path: "../outside/secret.txt" }, false);
results.fileUrlDeny = await call("read", { path: pathToFileURL(path.join(outside, "secret.txt")).href }, false);
results.unknownBash = await call("bash", { command: "echo hi" }, true);
results.grepDisabled = await call("grep", { pattern: "x" }, true);
notifies = [];
await handlers.before_agent_start[0]({}, ctx);
results.contextNotify = notifies.map((n) => JSON.parse(n));
const longResult = await handlers.tool_result[0]({ content: [{ type: "text", text: "a".repeat(25000) }] });
results.longResult = longResult ? { text: longResult.content.map((b) => b.text || "").join(""), notice: longResult.content.at(-1).text } : null;
const shortResult = await handlers.tool_result[0]({ content: [{ type: "text", text: "short" }] });
results.shortResult = shortResult ?? null;
console.log(JSON.stringify(results));
"#,
    )
    .unwrap();
    let got = node(&harness, &[ext.to_str().unwrap(), ws.to_str().unwrap(), outside.to_str().unwrap(), link.to_str().unwrap()]);
    assert!(got["insideRead"]["result"].is_null(), "inside read is allowed without asking: {}", got["insideRead"]);
    assert_eq!(got["insideRead"]["confirms"].as_array().unwrap().len(), 0);
    assert_eq!(got["insideRead"]["notifies"][0]["action"], "allow");
    assert!(got["insideLs"]["result"].is_null(), "inside ls is allowed: {}", got["insideLs"]);
    assert_eq!(got["insideLs"]["confirms"].as_array().unwrap().len(), 0);

    assert_eq!(got["outsideDeny"]["result"]["block"], true);
    assert_eq!(got["outsideDeny"]["result"]["terminate"], true);
    let outside_payload = &got["outsideDeny"]["confirms"][0];
    assert_eq!(outside_payload["kind"], "tool-confirm");
    assert_eq!(outside_payload["toolName"], "read");
    assert_eq!(outside_payload["remote"], false);
    assert_eq!(outside_payload["input"], json!({"path": outside.join("secret.txt")}));
    assert!(outside_payload["input"]["path"].as_str().unwrap().contains("secret.txt"));
    assert!(got["outsideAllow"]["result"].is_null(), "an allowed outside read runs: {}", got["outsideAllow"]);
    assert_eq!(got["outsideAllow"]["confirms"].as_array().unwrap().len(), 1);

    assert_eq!(got["linkDeny"]["result"]["block"], true, "a junction/symlink pointing outside asks: {}", got["linkDeny"]);
    assert_eq!(got["linkDeny"]["confirms"].as_array().unwrap().len(), 1);
    assert_eq!(got["traversalDeny"]["result"]["block"], true);
    assert_eq!(got["traversalDeny"]["confirms"].as_array().unwrap().len(), 1);
    assert_eq!(got["fileUrlDeny"]["result"]["block"], true, "a file URL outside asks: {}", got["fileUrlDeny"]);
    assert_eq!(got["fileUrlDeny"]["confirms"].as_array().unwrap().len(), 1);

    assert_eq!(got["unknownBash"]["result"]["block"], true);
    assert_eq!(got["unknownBash"]["result"]["terminate"], true);
    assert_eq!(got["unknownBash"]["confirms"].as_array().unwrap().len(), 0, "unknown tools are blocked, not offered to the user");
    assert!(got["unknownBash"]["notifies"][0]["reason"].as_str().unwrap().contains("not enabled"));
    assert_eq!(got["grepDisabled"]["result"]["block"], true, "grep stays disabled");

    let ctx_notify = &got["contextNotify"][0];
    assert_eq!(ctx_notify["kind"], "context-files");
    assert_eq!(ctx_notify["files"].as_array().unwrap().len(), 1);
    assert!(!got["contextNotify"].to_string().contains("SECRET_CONTENT_SHOULD_NOT_LEAK"), "only paths are reported");
    assert!(got["longResult"]["notice"].as_str().unwrap().contains("Output truncated"), "{}", got["longResult"]);
    assert!(got["longResult"]["text"].as_str().unwrap().len() < 25000);
    assert!(got["shortResult"].is_null(), "short results are untouched");
}

#[test]
fn read_ls_remote_paths_ask_without_probing_and_mark_remote() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    let outside = dir.path().join("outside");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let link = ws.join("link-out");
    make_link(&link, &outside);
    let ext = dir.path().join("ext.js");
    std::fs::write(&ext, super::super::pi::PI_EXTENSION_JS).unwrap();
    std::fs::write(dir.path().join("plinth-pi-gate.json"), serde_json::to_string(&json!({"enabled": ["read", "ls"], "workspace": ws})).unwrap()).unwrap();
    let harness = dir.path().join("harness-unc.mjs");
    std::fs::write(
        &harness,
        r#"
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";
const [,, extPath, ws, outside, link] = process.argv;
const mod = await import(pathToFileURL(extPath).href);
const handlers = {};
mod.default({ on(name, fn) { (handlers[name] ||= []).push(fn); }, registerTool() {} });
let answer = false;
let confirms = [];
const ctx = { cwd: ws, ui: { confirm: async (_title, message) => { confirms.push(JSON.parse(message)); return answer; }, notify: () => {} }, getSystemPromptOptions: () => ({}) };
const uncDir = path.resolve(path.join(ws, "unc-dir"));
const uncFile = path.resolve(path.join(ws, "unc-file"));
const outsideUnc = path.resolve(path.join(outside, "outside-unc"));
const fakeLinks = new Map([
  [uncDir, "\\\\synthetic-server\\share"],
  [uncFile, "\\\\synthetic-server\\share\\secret.txt"],
  [outsideUnc, "\\\\synthetic-server\\share"],
]);
const calls = [];
const lstat = fs.lstatSync;
const readlink = fs.readlinkSync;
const under = (p, root) => p === root || p.startsWith(root + path.sep);
fs.lstatSync = (...args) => {
  const abs = path.resolve(String(args[0]));
  calls.push(["lstat", abs]);
  for (const root of fakeLinks.keys()) {
    if (abs === root) return { isSymbolicLink: () => true, isDirectory: () => false };
    if (under(abs, root)) { const e = new Error("synthetic missing"); e.code = "ENOENT"; throw e; }
  }
  return lstat.apply(fs, args);
};
fs.readlinkSync = (...args) => {
  const abs = path.resolve(String(args[0]));
  calls.push(["readlink", abs]);
  if (fakeLinks.has(abs)) return fakeLinks.get(abs);
  return readlink.apply(fs, args);
};
const probes = () => calls.filter(([, p]) => /^[\\/]{2}/.test(p) || [...fakeLinks.keys()].some((root) => p !== root && under(p, root)));
const results = {};
async function run(name, tool, input, confirmAnswer = false) {
  calls.length = 0;
  confirms = [];
  answer = confirmAnswer;
  const r = await handlers.tool_call[0]({ toolName: tool, toolCallId: "call-unc", input }, ctx);
  const payload = confirms[0] ?? null;
  results[name] = { blocked: !!(r && r.block), confirms: confirms.length, remote: payload?.remote ?? null, probes: probes() };
}
await run("uncRead", "read", { path: "\\\\synthetic-server\\share\\secret.txt" });
await run("uncLs", "ls", { path: "//synthetic-server/share" });
await run("deviceRead", "read", { path: "\\\\.\\pipe\\plinth" });
await run("fileUrlRead", "read", { path: "file://synthetic-server/share/secret.txt" });
await run("linkDirRead", "read", { path: path.join(uncDir, "secret.txt") });
await run("linkDirLs", "ls", { path: uncDir });
await run("linkFileRead", "read", { path: uncFile });
await run("linkViaOutside", "read", { path: path.join(link, "outside-unc", "secret.txt") });
await run("linkAllow", "read", { path: path.join(uncDir, "secret.txt") }, true);
console.log(JSON.stringify(results));
"#,
    )
    .unwrap();
    let got = node(&harness, &[ext.to_str().unwrap(), ws.to_str().unwrap(), outside.to_str().unwrap(), link.to_str().unwrap()]);
    for key in ["uncRead", "uncLs", "deviceRead", "fileUrlRead", "linkDirRead", "linkDirLs", "linkFileRead", "linkViaOutside"] {
        assert_eq!(got[key]["blocked"], true, "{key} waits for confirmation: {}", got[key]);
        assert_eq!(got[key]["confirms"], 1, "{key} opens the confirmation dialog: {}", got[key]);
        assert_eq!(got[key]["remote"], true, "{key} is marked remote: {}", got[key]);
        assert_eq!(got[key]["probes"], json!([]), "{key} never touches the UNC target before the dialog: {}", got[key]);
    }
    assert_eq!(got["linkAllow"]["blocked"], false, "a person may still allow it in the dialog: {}", got["linkAllow"]);
    assert_eq!(got["linkAllow"]["remote"], true, "{}", got["linkAllow"]);
    assert_eq!(got["linkAllow"]["probes"], json!([]), "{}", got["linkAllow"]);
}

#[test]
fn link_directory_keeps_spelling_fallback_while_unc_target_is_not_probed() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    let real = ws.join("real");
    std::fs::create_dir_all(&real).unwrap();
    let nfc_name = "caf\u{00e9}.txt";
    let nfd_name = "cafe\u{0301}.txt";
    let nfd_path = real.join(nfd_name);
    std::fs::write(&nfd_path, b"old").unwrap();
    let dir_link = ws.join("link-dir");
    make_link(&dir_link, &real);
    let ext = dir.path().join("ext.js");
    std::fs::write(&ext, super::super::pi::PI_EXTENSION_JS).unwrap();
    std::fs::write(dir.path().join("plinth-pi-gate.json"), serde_json::to_string(&json!({"enabled": ["read", "ls", "edit"], "workspace": ws})).unwrap()).unwrap();
    let harness = dir.path().join("harness-fallback.mjs");
    std::fs::write(
        &harness,
        r#"
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";
const [,, extPath, ws, linkDir, nfcName] = process.argv;
const mod = await import(pathToFileURL(extPath).href);
const handlers = {};
mod.default({ on(name, fn) { (handlers[name] ||= []).push(fn); }, registerTool() {} });
let answer = false;
let confirms = [];
const ctx = { cwd: ws, ui: { confirm: async (_title, message) => { confirms.push(JSON.parse(message)); return answer; }, notify: () => {} }, getSystemPromptOptions: () => ({}) };
const uncDir = path.resolve(path.join(ws, "unc-target"));
const calls = [];
const lstat = fs.lstatSync;
const readlink = fs.readlinkSync;
fs.lstatSync = (...args) => {
  const abs = path.resolve(String(args[0]));
  calls.push(["lstat", abs]);
  if (abs === uncDir) return { isSymbolicLink: () => true, isDirectory: () => false };
  if (abs.startsWith(uncDir + path.sep)) { const e = new Error("synthetic missing"); e.code = "ENOENT"; throw e; }
  return lstat.apply(fs, args);
};
fs.readlinkSync = (...args) => {
  const abs = path.resolve(String(args[0]));
  calls.push(["readlink", abs]);
  if (abs === uncDir) return "\\\\synthetic-server\\share";
  return readlink.apply(fs, args);
};
answer = false;
confirms = [];
const edit = await handlers.tool_call[0]({ toolName: "edit", toolCallId: "edit-nfd", input: { path: path.join(linkDir, nfcName), edits: [{ oldText: "old", newText: "new" }] } }, ctx);
const editConfirm = confirms[0] ?? null;
calls.length = 0;
confirms = [];
const unc = await handlers.tool_call[0]({ toolName: "read", toolCallId: "read-unc", input: { path: path.join(uncDir, "secret.txt") } }, ctx);
const uncConfirm = confirms[0] ?? null;
const probes = calls.filter(([, p]) => /^[\\/]{2}/.test(p) || (p !== uncDir && p.startsWith(uncDir + path.sep)));
console.log(JSON.stringify({ edit: { result: edit ?? null, confirm: editConfirm }, unc: { result: unc ?? null, confirm: uncConfirm, probes } }));
"#,
    )
    .unwrap();
    let got = node(&harness, &[ext.to_str().unwrap(), ws.to_str().unwrap(), dir_link.to_str().unwrap(), nfc_name]);
    assert_eq!(got["edit"]["result"]["block"], true, "{}: {}", nfc_name, got["edit"]);
    let resolved = got["edit"]["confirm"]["resolved"].as_str().expect("the edit confirm carries its resolved path");
    assert_eq!(
        std::fs::canonicalize(resolved).unwrap(),
        std::fs::canonicalize(&nfd_path).unwrap(),
        "NFC spelling through a local link resolves to the existing NFD file: {}",
        got["edit"]
    );
    assert_eq!(got["edit"]["confirm"]["inside"], true, "{}", got["edit"]);
    assert_eq!(got["unc"]["result"]["block"], true, "{}", got["unc"]);
    assert_eq!(got["unc"]["confirm"]["remote"], true, "{}", got["unc"]);
    assert_eq!(got["unc"]["probes"], json!([]), "the UNC target is not probed before the dialog: {}", got["unc"]);
}

#[tokio::test]
async fn inside_reads_are_recorded_exported_and_rebuilt_after_reopen_and_branch_switch() {
    let mut rig = rig_with(|app| app.instance.lock().unwrap().ctx = 8192);
    install_fake(&rig);
    let server = Server::new().await;
    rig.run_local(&server, "llama_cpp");
    let ws = workspace(&rig, "ws-tools");
    let (id, version) = create_pi(&rig, &ws, None, None).await;

    // The launcher writes the embedded extension and its gate config into the isolated agent directory and loads it with -e.
    let t = rig.send(id, None, version, "TOOLREAD").await;
    let done = rig.done(&t["request"]).await;
    assert_eq!((&done["status"], &done["error"]), (&json!("done"), &Value::Null), "{done}");
    let start = info(&ws);
    let args: Vec<String> = start["args"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
    let tools_at = args.iter().position(|a| a == "--tools").unwrap();
    let shell_tool = super::super::pi::shell::tool_name();
    assert_eq!(args[tools_at + 1], format!("read,ls,write,edit,{shell_tool}"));
    let e_at = args.iter().position(|a| a == "-e").unwrap();
    let ext_path = PathBuf::from(&args[e_at + 1]);
    assert!(ext_path.starts_with(ws.parent().unwrap()), "extension was written in the isolated agent dir: {ext_path:?}");
    assert!(part_of_isolated_run(&ext_path), "extension lives under data_dir/pi/run-*: {ext_path:?}");
    assert!(ext_path.is_file());
    assert!(std::fs::read_to_string(&ext_path).unwrap().contains("plinthPiTools"));
    let gate: Value = serde_json::from_slice(&std::fs::read(ext_path.parent().unwrap().join("plinth-pi-gate.json")).unwrap()).unwrap();
    assert_eq!(gate["enabled"], json!(["read", "ls", "write", "edit", super::super::pi::shell::tool_name()]));
    assert_eq!(gate["shell"]["name"], json!(shell_tool), "actual shell named in the gate config");
    let description = gate["shell"]["description"].as_str().unwrap();
    assert!(description.contains("default 120") && description.contains("maximum 600"), "{description}");
    assert!(description.contains("background processes") && description.contains("not a sandbox"), "{description}");
    assert_eq!(gate["workspace"], json!(ws.to_string_lossy()));

    let reply_id = t["reply"].as_i64().unwrap();
    let thread = rig.thread(id).await;
    let reply = &thread[1];
    assert_eq!(reply["content"], "read-ok");
    let calls = reply["tools"].as_array().unwrap();
    assert_eq!(calls.len(), 1);
    let call = &calls[0];
    assert_eq!((&call["seq"], &call["round"], &call["at"]), (&json!(0), &json!(0), &json!(0)));
    assert_eq!((&call["server"], &call["tool"], &call["function_name"]), (&json!("file"), &json!("read"), &json!("read")));
    assert_eq!(call["arguments"], r#"{"path":"inside.txt"}"#);
    assert_eq!((&call["status"], &call["result"], &call["is_error"], &call["ms"]), (&json!("done"), &json!("inside-contents"), &json!(false), &json!(4)));
    let rounds = rig.store().await.rounds(id, MessageId(reply_id)).unwrap();
    assert_eq!(rounds.len(), 2, "the toolUse round and the final answer round are stored");
    let export = cmds::exported(&rig.app, id, Format::Json).await.unwrap().1;
    assert!(export.contains("\"version\":2") || export.contains("\"version\": 2"), "tool records choose v2 export: {export}");
    assert!(export.contains("call_read_inside") && export.contains("inside-contents"), "{export}");

    // Reopening rebuilds the Pi session from ChatStore, including the stored tool call and result.
    rig.app.chats.close(Leaving::Quit).await;
    rig.app.chats.reopen().await;
    let c = cmds::get(&rig.app, id).await.unwrap();
    let reply_id = c["messages"][1]["id"].as_i64().unwrap();
    let version = c["conversation"]["version"].as_i64().unwrap();
    let t2 = rig.send(id, Some(reply_id), version, "history:").await;
    let done2 = rig.done(&t2["request"]).await;
    assert_eq!(done2["status"], "done", "{done2}");
    let built = rig.thread(id).await.pop().unwrap()["content"].as_str().unwrap().to_string();
    assert!(built.contains("toolCall:call_read_inside:read:"), "rebuilt session has the tool call: {built}");
    assert!(built.contains("toolResult:call_read_inside:inside-contents"), "rebuilt session has the tool result: {built}");

    // Editing the first question switches branches; the tool records stay only on their own branch and return when it is shown.
    let version = done2["version"].as_i64().unwrap();
    let edited = rig.start(id, None, version, Op::Edit { content: "edited".into(), files: vec![] }).await.unwrap();
    let done3 = rig.done(&edited["request"]).await;
    assert_eq!(done3["status"], "done", "{done3}");
    let edited_reply = edited["reply"].as_i64().unwrap();
    let version = done3["version"].as_i64().unwrap();
    let t3 = rig.send(id, Some(edited_reply), version, "history:").await;
    let done4 = rig.done(&t3["request"]).await;
    assert_eq!(done4["status"], "done", "{done4}");
    let other_branch = rig.thread(id).await.pop().unwrap()["content"].as_str().unwrap().to_string();
    assert!(!other_branch.contains("call_read_inside"), "another branch has no tool record: {other_branch}");
    // Select the original tool branch back and ask again: the rebuilt session carries the records again.
    let store = rig.store().await;
    store.select_branch(id, MessageId(reply_id)).unwrap();
    let c = cmds::get(&rig.app, id).await.unwrap();
    let version = c["conversation"]["version"].as_i64().unwrap();
    let leaf = c["messages"].as_array().unwrap().last().unwrap()["id"].as_i64().unwrap();
    let t4 = rig.send(id, Some(leaf), version, "history:").await;
    let done5 = rig.done(&t4["request"]).await;
    assert_eq!(done5["status"], "done", "{done5}");
    let back = rig.thread(id).await.pop().unwrap()["content"].as_str().unwrap().to_string();
    assert!(back.contains("toolResult:call_read_inside:inside-contents"), "back on the tool branch: {back}");
    rig.app.chats.close(Leaving::Quit).await;
}

fn part_of_isolated_run(path: &Path) -> bool {
    path.components().any(|c| c.as_os_str().to_string_lossy().starts_with("run-"))
        && path.components().any(|c| c.as_os_str() == "pi")
}

#[tokio::test]
async fn outside_read_confirmation_allow_deny_timeout_remember_and_stop_finalize_records() {
    // Allow once: awaiting -> running -> done, with the full input stored and shown for the decision.
    let mut rig = rig_with(|app| app.instance.lock().unwrap().ctx = 8192);
    install_fake(&rig);
    let server = Server::new().await;
    rig.run_local(&server, "llama_cpp");
    let ws = workspace(&rig, "ws-confirm");
    let (id, version) = create_pi(&rig, &ws, None, None).await;
    let t = rig.send(id, None, version, "TOOLCONFIRM").await;
    let awaiting = wait_tool(&mut rig, Some("awaiting")).await;
    let call = tool_event(&awaiting);
    assert_eq!(call["arguments"], r#"{"path":"C:/synthetic-outside/secret.txt"}"#);
    assert_eq!(call["server"], "file");
    decide(&rig, id, t["request"].as_str().unwrap(), call["seq"].as_i64().unwrap(), true, false).unwrap();
    let running = wait_tool(&mut rig, Some("running")).await;
    assert_eq!(tool_event(&running)["seq"], call["seq"]);
    let done = rig.done(&t["request"]).await;
    assert_eq!(done["status"], "done", "{done}");
    let reply = rig.thread(id).await.pop().unwrap();
    assert_eq!(reply["content"], "confirmed-ok");
    assert_eq!((reply["tools"][0]["status"].as_str(), reply["tools"][0]["result"].as_str()), (Some("done"), Some("outside-contents")));
    let log = rpc_log(&ws);
    assert!(log.iter().any(|c| c["type"] == "extension_ui_response" && c["confirmed"] == true && c["id"] == "ui-confirm-outside"), "{log:?}");

    // Remember: the next outside call in the same conversation is allowed without another decision.
    let c = cmds::get(&rig.app, id).await.unwrap();
    let reply_id = t["reply"].as_i64().unwrap();
    let version = done["version"].as_i64().unwrap();
    let t2 = rig.send(id, Some(reply_id), version, "TOOLCONFIRM").await;
    let awaiting2 = wait_tool(&mut rig, Some("awaiting")).await;
    let seq2 = tool_event(&awaiting2)["seq"].as_i64().unwrap();
    decide(&rig, id, t2["request"].as_str().unwrap(), seq2, true, true).unwrap();
    let done2 = rig.done(&t2["request"]).await;
    assert_eq!(done2["status"], "done", "{done2}");
    let grants = cmds::get(&rig.app, id).await.unwrap()["grants"].clone();
    assert_eq!(grants, json!([{"server":"file","tool":"read"}]));
    let reply2 = t2["reply"].as_i64().unwrap();
    let version = done2["version"].as_i64().unwrap();
    let t3 = rig.send(id, Some(reply2), version, "TOOLCONFIRM").await;
    let done3 = rig.done(&t3["request"]).await;
    assert_eq!(done3["status"], "done", "{done3}");
    let log = rpc_log(&ws);
    let confirms_ok = log.iter().filter(|c| c["type"] == "extension_ui_response" && c["confirmed"] == true).count();
    assert!(confirms_ok >= 3, "the remembered call was auto-allowed without a decision: {log:?}");
    let _ = c;

    // Deny: the call is marked denied with the existing result text and the turn settles.
    let ws2 = workspace(&rig, "ws-deny");
    let (id2, version2) = create_pi(&rig, &ws2, None, None).await;
    let t = rig.send(id2, None, version2, "TOOLCONFIRM").await;
    let awaiting = wait_tool(&mut rig, Some("awaiting")).await;
    let seq = tool_event(&awaiting)["seq"].as_i64().unwrap();
    decide(&rig, id2, t["request"].as_str().unwrap(), seq, false, false).unwrap();
    let done = rig.done(&t["request"]).await;
    assert_eq!(done["status"], "done", "{done}");
    let reply = rig.thread(id2).await.pop().unwrap();
    let denied = &reply["tools"][0];
    assert_eq!((&denied["status"], &denied["is_error"]), (&json!("denied"), &json!(true)));
    assert_eq!(denied["result"], "用户不允许执行这次工具调用。");
    let log = rpc_log(&ws2);
    assert!(log.iter().any(|c| c["type"] == "extension_ui_response" && c["confirmed"] == false), "{log:?}");
    assert_eq!(code(decide(&rig, id2, t["request"].as_str().unwrap(), seq, true, false)), Code::ChatToolGone);

    // Timeout: waiting for the person counts as a refusal, and the host answers Pi with confirmed:false.
    rig.app.chats.pi.set_confirm_timeout(Duration::from_millis(120));
    let ws3 = workspace(&rig, "ws-timeout");
    let (id3, version3) = create_pi(&rig, &ws3, None, None).await;
    let t = rig.send(id3, None, version3, "TOOLCONFIRM").await;
    let done = rig.done(&t["request"]).await;
    assert_eq!(done["status"], "done", "{done}");
    let reply = rig.thread(id3).await.pop().unwrap();
    assert_eq!(reply["tools"][0]["status"], "denied");
    let log = rpc_log(&ws3);
    assert!(log.iter().any(|c| c["type"] == "extension_ui_response" && c["confirmed"] == false), "{log:?}");
    rig.app.chats.pi.set_confirm_timeout(Duration::from_secs(120));

    // Stop while awaiting confirmation: the waiting call becomes stopped, the decision slot is gone, and the process tree ends.
    let ws4 = workspace(&rig, "ws-stop-confirm");
    let (id4, version4) = create_pi(&rig, &ws4, None, None).await;
    let t = rig.send(id4, None, version4, "TOOLCONFIRM").await;
    wait_file(&ws4.join("fake-pi-start.json")).await;
    let pids = [info(&ws4)["pid"].as_u64().unwrap() as u32];
    let awaiting = wait_tool(&mut rig, Some("awaiting")).await;
    let seq = tool_event(&awaiting)["seq"].as_i64().unwrap();
    let request = t["request"].as_str().unwrap().to_string();
    wait_file(&ws4.join("fake-pi-rpc.jsonl")).await;
    assert!(rig.app.chats.stop(&request));
    let done = rig.done(&t["request"]).await;
    assert_eq!((&done["status"], &done["cancelled"]), (&json!("stopped"), &json!(true)), "{done}");
    let reply = rig.thread(id4).await.pop().unwrap();
    assert_eq!((reply["tools"][0]["status"].as_str(), reply["tools"][0]["result"].as_str()), (Some("stopped"), None));
    assert_eq!(code(decide(&rig, id4, &request, seq, true, false)), Code::ChatToolGone);
    wait_pids_gone(&pids).await;

    // Stop while a tool is running: it is finalized as stopped too.
    let ws5 = workspace(&rig, "ws-stop-running");
    let (id5, version5) = create_pi(&rig, &ws5, None, None).await;
    let t = rig.send(id5, None, version5, "TOOLRUN").await;
    let running = wait_tool(&mut rig, Some("running")).await;
    assert_eq!(tool_event(&running)["tool"], "read");
    assert!(rig.app.chats.stop(t["request"].as_str().unwrap()));
    let done = rig.done(&t["request"]).await;
    assert_eq!((&done["status"], &done["cancelled"]), (&json!("stopped"), &json!(true)), "{done}");
    let reply = rig.thread(id5).await.pop().unwrap();
    assert_eq!(reply["tools"][0]["status"], "stopped");
    rig.app.chats.close(Leaving::Quit).await;
}

#[tokio::test]
async fn remembered_read_grant_never_auto_allows_or_remembers_remote_unc_or_link_paths() {
    let mut rig = rig_with(|app| app.instance.lock().unwrap().ctx = 8192);
    install_fake(&rig);
    let server = Server::new().await;
    rig.run_local(&server, "llama_cpp");
    let ws = workspace(&rig, "ws-unc-read");
    let (id, initial_version) = create_pi(&rig, &ws, None, None).await;
    let unc = r"\\synthetic-server\share\secret.txt";
    let link = r"C:\synthetic-ws\link-to-unc\secret.txt";
    let mut parent: Option<i64> = None;
    let mut version = initial_version;

    // A remote call is never remembered, even when the person checks Remember in its dialog.
    for (call_id, path, label) in [("unc-first", unc, "UNC path"), ("link-first", link, "link to UNC")] {
        let t = rig.send(id, parent, version, &read_confirm_script(call_id, path, true)).await;
        let awaiting = wait_tool(&mut rig, Some("awaiting")).await;
        let call = tool_event(&awaiting);
        assert_eq!(call["tool"], "read", "{label}: {call}");
        assert_eq!(call["can_remember"], false, "{label} does not offer remember: {call}");
        decide(&rig, id, t["request"].as_str().unwrap(), call["seq"].as_i64().unwrap(), true, true).unwrap();
        let done = rig.done(&t["request"]).await;
        assert_eq!(done["status"], "done", "{label}: {done}");
        let grants = cmds::get(&rig.app, id).await.unwrap()["grants"].clone();
        assert_eq!(grants, json!([]), "{label} never stores a remembered read grant: {grants}");
        parent = Some(t["reply"].as_i64().unwrap());
        version = done["version"].as_i64().unwrap();
    }

    // An ordinary outside read keeps the existing remember behavior.
    let t = rig.send(id, parent, version, &read_confirm_script("outside-normal", "C:/synthetic-outside/secret.txt", false)).await;
    let awaiting = wait_tool(&mut rig, Some("awaiting")).await;
    let call = tool_event(&awaiting);
    assert_ne!(call["can_remember"], false, "an ordinary outside read still offers remember: {call}");
    decide(&rig, id, t["request"].as_str().unwrap(), call["seq"].as_i64().unwrap(), true, true).unwrap();
    let done = rig.done(&t["request"]).await;
    assert_eq!(done["status"], "done", "{done}");
    let grants = cmds::get(&rig.app, id).await.unwrap()["grants"].clone();
    assert_eq!(grants, json!([{"server": "file", "tool": "read"}]), "ordinary outside read is remembered: {grants}");
    parent = Some(t["reply"].as_i64().unwrap());
    version = done["version"].as_i64().unwrap();

    // After that grant, UNC and link-to-UNC reads still stop at the confirmation dialog and never auto-allow.
    for (call_id, path, label) in [("unc-after-grant", unc, "UNC path"), ("link-after-grant", link, "link to UNC")] {
        let t = rig.send(id, parent, version, &read_confirm_script(call_id, path, true)).await;
        let awaiting = wait_tool(&mut rig, Some("awaiting")).await;
        let call = tool_event(&awaiting);
        assert_eq!(call["tool"], "read", "{label} waits for a decision: {call}");
        assert_eq!(call["can_remember"], false, "{label} hides remember after a grant too: {call}");
        decide(&rig, id, t["request"].as_str().unwrap(), call["seq"].as_i64().unwrap(), true, true).unwrap();
        let done = rig.done(&t["request"]).await;
        assert_eq!(done["status"], "done", "{label}: {done}");
        let grants = cmds::get(&rig.app, id).await.unwrap()["grants"].clone();
        assert_eq!(grants, json!([{"server": "file", "tool": "read"}]), "{label} leaves the ordinary grant untouched: {grants}");
        parent = Some(t["reply"].as_i64().unwrap());
        version = done["version"].as_i64().unwrap();
    }
    rig.app.chats.close(Leaving::Quit).await;
}

#[tokio::test]
async fn context_files_long_results_tools_off_and_templates_without_tools_behave_truthfully() {
    let mut rig = rig_with(|app| app.instance.lock().unwrap().ctx = 8192);
    install_fake(&rig);
    let model = Server::new().await;
    rig.run_local(&model, "llama_cpp");
    let ws = workspace(&rig, "ws-context");
    let (id, version) = create_pi(&rig, &ws, None, None).await;

    let t = rig.send(id, None, version, "CONTEXT").await;
    let mut saw_context = false;
    let done = loop {
        let (name, v) = rig.event().await;
        if name == "chat://pi-context" {
            assert_eq!(v["conversation"], json!(id));
            assert_eq!(v["files"], json!(["C:/synthetic-ws/AGENTS.md", "C:/synthetic-ws/CLAUDE.md"]));
            saw_context = true;
        }
        if name == "chat://delta" && v["id"] == t["request"] && v["done"] == true {
            break v;
        }
    };
    assert!(saw_context, "the extension's context list reached the page");
    assert_eq!(done["status"], "done", "{done}");
    let c = cmds::get(&rig.app, id).await.unwrap();
    assert_eq!(c["pi"]["context_files"], json!(["C:/synthetic-ws/AGENTS.md", "C:/synthetic-ws/CLAUDE.md"]));
    let reply_id = t["reply"].as_i64().unwrap();
    let version = done["version"].as_i64().unwrap();

    let t = rig.send(id, Some(reply_id), version, "TOOLBIG").await;
    let done = rig.done(&t["request"]).await;
    assert_eq!(done["status"], "done", "{done}");
    let reply = rig.thread(id).await.pop().unwrap();
    let result = reply["tools"][0]["result"].as_str().unwrap();
    assert!(result.contains("Output truncated"), "long tool results say they were cut: {result:.120}");
    assert!(result.len() < 34 * 1024, "stored result is capped: {}", result.len());
    assert!(result.starts_with("xxxx"));
    let export = cmds::exported(&rig.app, id, Format::Json).await.unwrap().1;
    assert!(export.contains("Output truncated"));
    rig.app.chats.close(Leaving::Quit).await;

    // Tools off: the conversation runs pure chat with an empty allowlist and the bridge drops Pi's tool declarations.
    let mut rig = rig_with(|app| app.instance.lock().unwrap().ctx = 8192);
    install_fake(&rig);
    let model = Server::new().await;
    rig.run_local(&model, "llama_cpp");
    let ws = workspace(&rig, "ws-pure");
    let settings = Own {
        system_prompt: None,
        params: None,
        assistant: None,
        mode: ChatMode::Pi,
        workspace: Some(ws.to_string_lossy().into_owned()),
        pi_tools: Some(false),
        pi_permission: Default::default(),
    };
    let c = cmds::create(&rig.app, CreateReq { title: "pure".into(), target: Some(Pick::Local {}), temporary: false, settings: Some(own_json(&settings)), tools: None }).await.unwrap();
    let pure_id = ConversationId(c["id"].as_i64().unwrap());
    let pure_version = c["version"].as_i64().unwrap();
    let server_task = tokio::spawn(async move {
        let mut conn = model.next_local().await;
        assert!(conn.body.get("tools").is_none(), "tools off: the bridge must not forward tool declarations");
        conn.begin().await;
        conn.say(json!({ "content": "pure-ok" })).await;
        conn.end("stop").await;
    });
    let t = rig.send(pure_id, None, pure_version, "model-tools:hi").await;
    let (done, joined) = tokio::join!(rig.done(&t["request"]), server_task);
    joined.unwrap();
    assert_eq!(done["status"], "done", "{done}");
    let args: Vec<String> = info(&ws)["args"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
    let at = args.iter().position(|a| a == "--tools").unwrap();
    assert_eq!(args[at + 1], "", "tools off writes an empty allowlist");
    let ext_at = args.iter().position(|a| a == "-e").unwrap();
    let gate: Value = serde_json::from_slice(&std::fs::read(Path::new(&args[ext_at + 1]).parent().unwrap().join("plinth-pi-gate.json")).unwrap()).unwrap();
    assert_eq!(gate["enabled"], json!([]));
    rig.app.chats.close(Leaving::Quit).await;

    // A model whose chat template says it takes no tools runs Pi without tools, even when the conversation switch is on.
    let mut rig = rig_with(|app| app.instance.lock().unwrap().ctx = 8192);
    install_fake(&rig);
    let model = Server::new().await;
    let props = Server::new().await;
    let props_port: u16 = props.addr.rsplit(':').next().unwrap().parse().unwrap();
    rig.run_local(&model, "llama_cpp");
    rig.app.instance.lock().unwrap().port = props_port;
    let props_task = tokio::spawn(async move {
        let conn = props.next().await;
        assert!(conn.head.starts_with("GET /props "), "{}", conn.head);
        conn.answer("200 OK", &json!({"chat_template_caps": {"supports_tools": false}}).to_string()).await;
    });
    let ws = workspace(&rig, "ws-no-template");
    let (id, version) = create_pi(&rig, &ws, None, None).await;
    let server_task = tokio::spawn(async move {
        let mut conn = model.next_local().await;
        assert!(conn.body.get("tools").is_none(), "template without tools: no tool declarations forwarded");
        conn.begin().await;
        conn.say(json!({ "content": "no-tools-ok" })).await;
        conn.end("stop").await;
    });
    let t = rig.send(id, None, version, "model-tools:hi").await;
    let (done, joined, props_done) = tokio::join!(rig.done(&t["request"]), server_task, props_task);
    joined.unwrap();
    props_done.unwrap();
    assert_eq!(done["status"], "done", "{done}");
    let args: Vec<String> = info(&ws)["args"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
    let at = args.iter().position(|a| a == "--tools").unwrap();
    assert_eq!(args[at + 1], "", "template without tools runs with no tools");
    rig.app.chats.close(Leaving::Quit).await;

    // Tools on with a tool-capable bridge: only read and ls are forwarded from Pi's declarations.
    let mut rig = rig_with(|app| app.instance.lock().unwrap().ctx = 8192);
    install_fake(&rig);
    let model = Server::new().await;
    rig.run_local(&model, "llama_cpp");
    let ws = workspace(&rig, "ws-bridge-tools");
    let (id, version) = create_pi(&rig, &ws, None, None).await;
    let server_task = tokio::spawn(async move {
        let mut conn = model.next_local().await;
        let tools = conn.body["tools"].as_array().expect("tool declarations are forwarded when allowed");
        assert_eq!(tools.len(), 1, "only the enabled read/ls tools pass the bridge: {tools:?}");
        assert_eq!(tools[0]["function"]["name"], "read");
        conn.begin().await;
        conn.say(json!({ "content": "tools-forwarded" })).await;
        conn.end("stop").await;
    });
    let t = rig.send(id, None, version, "model-tools:hi").await;
    let (done, joined) = tokio::join!(rig.done(&t["request"]), server_task);
    joined.unwrap();
    assert_eq!(done["status"], "done", "{done}");
    let args: Vec<String> = info(&ws)["args"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
    let at = args.iter().position(|a| a == "--tools").unwrap();
    assert_eq!(args[at + 1], format!("read,ls,write,edit,{}", super::super::pi::shell::tool_name()));
    rig.app.chats.close(Leaving::Quit).await;
}

#[tokio::test]
async fn reused_call_ids_across_rounds_and_image_results_survive_rebuild() {
    let mut rig = rig_with(|app| app.instance.lock().unwrap().ctx = 8192);
    install_fake(&rig);
    let server = Server::new().await;
    rig.run_local(&server, "llama_cpp");
    let ws = workspace(&rig, "ws-reuse-rounds");

    // The same call id in a later assistant round is a new execution, not a duplicate of the completed earlier call.
    let (id, version) = create_pi(&rig, &ws, None, None).await;
    let t = rig.send(id, None, version, "TOOLREUSE").await;
    let awaiting = wait_tool(&mut rig, Some("awaiting")).await;
    assert_eq!(tool_event(&awaiting)["round"], json!(1));
    assert_eq!(tool_event(&awaiting)["seq"], json!(1));
    assert_eq!(tool_event(&awaiting)["call_id"], "call_same");
    decide(&rig, id, t["request"].as_str().unwrap(), 1, true, false).unwrap();
    let done = rig.done(&t["request"]).await;
    assert_eq!(done["status"], "done", "{done}");
    let reply = rig.thread(id).await.pop().unwrap();
    assert_eq!(reply["content"], "reuse-ok");
    let calls = reply["tools"].as_array().unwrap();
    assert_eq!(calls.len(), 2, "both executions are stored: {calls:?}");
    assert_eq!((&calls[0]["seq"], &calls[0]["round"], &calls[0]["result"]), (&json!(0), &json!(0), &json!("first-result")));
    assert_eq!((&calls[1]["seq"], &calls[1]["round"], &calls[1]["result"]), (&json!(1), &json!(1), &json!("second-result")));

    // Image blocks from read stay in the stored extra for session rebuild/export; the card result keeps the text placeholder.
    let (image_id, image_version) = create_pi(&rig, &ws, None, None).await;
    let t = rig.send(image_id, None, image_version, "TOOLIMAGE").await;
    let done = rig.done(&t["request"]).await;
    assert_eq!(done["status"], "done", "{done}");
    let reply = rig.thread(image_id).await.pop().unwrap();
    let stored = &reply["tools"][0];
    assert_eq!(stored["status"], "done");
    let shown = stored["result"].as_str().unwrap();
    assert!(shown.contains("[image output]"), "the card keeps a text placeholder: {shown:?}");
    let export = cmds::exported(&rig.app, image_id, Format::Json).await.unwrap().1;
    assert!(export.contains("plinth_tool_content") && export.contains("iVBORw0KGgo="), "images are in the stored tool extra/export: {export}");
    rig.app.chats.close(Leaving::Quit).await;
    rig.app.chats.reopen().await;
    let c = cmds::get(&rig.app, image_id).await.unwrap();
    let reply_id = c["messages"][1]["id"].as_i64().unwrap();
    let version = c["conversation"]["version"].as_i64().unwrap();
    let t = rig.send(image_id, Some(reply_id), version, "history:").await;
    let done = rig.done(&t["request"]).await;
    assert_eq!(done["status"], "done", "{done}");
    let built = rig.thread(image_id).await.pop().unwrap()["content"].as_str().unwrap().to_string();
    assert!(built.contains("image:image/png:iVBORw0KGgo="), "the rebuilt tool result still has its image block: {built}");
    rig.app.chats.close(Leaving::Quit).await;
}

#[tokio::test]
async fn steering_line_reaches_pi_while_a_tool_confirmation_is_waiting() {
    let mut rig = rig_with(|app| app.instance.lock().unwrap().ctx = 8192);
    install_fake(&rig);
    let server = Server::new().await;
    rig.run_local(&server, "llama_cpp");
    let ws = workspace(&rig, "ws-steer-confirm");
    let (id, version) = create_pi(&rig, &ws, None, None).await;
    let t = rig.send(id, None, version, "TOOLCONFIRM").await;
    let request = t["request"].as_str().unwrap().to_string();
    let awaiting = wait_tool(&mut rig, Some("awaiting")).await;
    let seq = tool_event(&awaiting)["seq"].as_i64().unwrap();
    assert!(rig.app.chats.steer_pi(id, &request, "确认前改主意".into()), "steering is accepted while an approval waits");
    timeout(Duration::from_millis(1500), async {
        loop {
            if rpc_log(&ws).iter().any(|c| c["type"] == "steer" && c["message"] == "确认前改主意") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("steer reaches Pi without waiting for the approval answer");
    decide(&rig, id, &request, seq, false, false).unwrap();
    let done = rig.done(&t["request"]).await;
    assert_eq!(done["status"], "done", "{done}");
    let thread = rig.thread(id).await;
    assert!(thread.iter().any(|m| m["role"] == "user" && m["content"] == "确认前改主意"), "the steering line is saved in the conversation: {thread:?}");
    rig.app.chats.close(Leaving::Quit).await;
}
