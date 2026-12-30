//! Full access (YOLO) permission level for Pi: write/edit inside and outside plus commands run without confirmation
//! dialogs while snapshots/undo, UNC/device refusal, non-UTF-8 refusal, folder identity checks and timeout/process-tree
//! cleanup remain; switching back takes effect on the next turn and busy switching is refused; the PC-local
//! new-conversation default is off unless opted in, and imports always return to ask-every-time.

use super::*;
use super::pi::{create_pi, install_fake, wait_file, wait_pids_gone, workspace};
use super::super::cmds::{DecideReq, UndoPiReq};
use super::super::own::{ChatMode, Own, PiPermission};
use super::super::pi::shell;
use crate::real::chats::Leaving;
use std::path::PathBuf;

fn decide(rig: &Rig, id: ConversationId, request: &str, seq: i64, allow: bool, remember: bool) -> Result<(), Coded> {
    cmds::decide(&rig.app, DecideReq { id, request: request.to_string(), seq, allow, remember }).map(|_| ())
}

async fn wait_tool(rig: &mut Rig, status: &str) -> Value {
    timeout(SOON, async {
        loop {
            let (name, v) = rig.event().await;
            if name == "chat://tool" && v["call"]["status"] == status {
                return v;
            }
        }
    })
    .await
    .expect("the expected tool event arrived")
}

async fn full_setup() -> (Rig, ConversationId, i64, PathBuf) {
    let rig = rig_with(|app| app.instance.lock().unwrap().ctx = 8192);
    install_fake(&rig);
    let server = Server::new().await;
    rig.run_local(&server, "llama_cpp");
    let ws = workspace(&rig, "ws-full");
    let (id, _) = create_pi(&rig, &ws, None, None).await;
    let settings = Own {
        mode: ChatMode::Pi,
        workspace: Some(ws.to_string_lossy().into_owned()),
        pi_permission: PiPermission::Full,
        ..Own::default()
    };
    let v = cmds::set_settings(&rig.app, id, settings.json()).await.unwrap();
    (rig, id, v["version"].as_i64().unwrap(), ws)
}

fn script(calls: Value) -> String {
    format!("SCRIPT {}", json!({ "calls": calls }))
}

fn set_ui_default(rig: &Rig, on: bool) {
    let mut ui = rig.app.ui.lock().unwrap();
    let obj = ui.as_object_mut().expect("ui settings are an object");
    obj.insert("pi_full_default".into(), json!(on));
}

/// Runs a turn to completion on the fake Pi and fails immediately if any tool call waits for confirmation.
async fn run_without_confirm(rig: &mut Rig, request: &Value) -> (Value, Vec<Value>) {
    let mut tools = Vec::new();
    let done = timeout(SOON, async {
        loop {
            let (name, v) = rig.event().await;
            if name == "chat://tool" {
                assert_ne!(v["call"]["status"], "awaiting", "full access must not wait for confirmation: {v}");
                tools.push(v.clone());
            }
            if name == "chat://delta" && v["id"] == request["request"] && v["done"] == true {
                return v;
            }
        }
    })
    .await
    .expect("full-access turn finishes");
    (done, tools)
}

#[tokio::test]
async fn full_access_runs_inside_outside_writes_edits_and_commands_without_dialogs_and_keeps_snapshots_undo() {
    let (mut rig, id, version, ws) = full_setup().await;
    let inside_edit = ws.join("inside.txt");
    std::fs::write(&inside_edit, b"inside-before\n").unwrap();
    let outside = rig.dir.path().join("full-outside.txt");
    std::fs::write(&outside, b"outside-before\n").unwrap();
    let new_file = ws.join("full-new.txt");
    let outside_s = outside.to_string_lossy().into_owned();
    let inside_s = inside_edit.to_string_lossy().into_owned();
    #[cfg(windows)]
    let command = "Write-Output 'FULL_SHELL_OK'";
    #[cfg(not(windows))]
    let command = "echo FULL_SHELL_OK";
    let prompt = script(json!([
        { "id": "f-new", "name": "write", "arguments": { "path": "full-new.txt", "content": "created in full access\n" }, "inside": true },
        { "id": "f-inside", "name": "edit", "arguments": { "path": "inside.txt", "edits": [{ "oldText": "inside-before", "newText": "inside-after" }] }, "inside": true, "resolved": inside_s },
        { "id": "f-outside", "name": "write", "arguments": { "path": outside_s, "content": "outside-after\n" }, "inside": false, "resolved": outside_s },
        { "id": "f-shell", "name": shell::tool_name(), "arguments": { "command": command, "timeout": 30 } }
    ]));
    let t = rig.send(id, None, version, &prompt).await;
    let (done, tools) = run_without_confirm(&mut rig, &t).await;
    assert_eq!((&done["status"], &done["error"]), (&json!("done"), &Value::Null), "{done}");
    assert_eq!(std::fs::read_to_string(&new_file).unwrap(), "created in full access\n");
    assert_eq!(std::fs::read_to_string(&inside_edit).unwrap(), "inside-after\n");
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "outside-after\n");
    let thread = rig.thread(id).await;
    let reply = thread.last().unwrap();
    let calls = reply["tools"].as_array().unwrap();
    assert_eq!(calls.len(), 4, "{calls:?}");
    assert!(calls.iter().all(|c| c["status"] == "done"), "full-access calls complete: {calls:?}");
    assert!(!tools.iter().any(|v| v["call"]["status"] == "awaiting"), "no confirmation dialog was opened: {tools:?}");
    let shell_call = calls.iter().find(|c| c["server"] == "shell").expect("shell call");
    assert_eq!(shell_call["shell"]["exit_code"], 0, "{shell_call}");
    assert!(shell_call["result"].as_str().unwrap().contains("FULL_SHELL_OK"), "{shell_call}");
    assert_eq!(cmds::get(&rig.app, id).await.unwrap()["grants"], json!([]), "full access did not add remember grants");

    // Originals were snapshotted; undo still restores/deletes everything for the reply.
    assert_eq!(reply["undo"]["state"], "available", "{reply}");
    let reply_id = MessageId(reply["id"].as_i64().unwrap());
    let undo = cmds::undo_pi_changes(&rig.app, UndoPiReq { id, reply: reply_id }).await.unwrap();
    assert_eq!(undo["ok"], true, "{undo}");
    assert!(!new_file.exists(), "undo removes the new file created in full access");
    assert_eq!(std::fs::read_to_string(&inside_edit).unwrap(), "inside-before\n");
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "outside-before\n");
    rig.app.chats.close(Leaving::Quit).await;
}

#[tokio::test]
async fn full_access_still_refuses_unc_non_utf8_and_failed_snapshots_and_kills_timed_out_commands() {
    let (mut rig, id, version, ws) = full_setup().await;
    // Snapshot impossible -> write refused and nothing written.
    std::fs::write(rig.dir.path().join("pi-snapshots"), b"not a directory").unwrap();
    let file = ws.join("blocked.txt");
    std::fs::write(&file, b"before\n").unwrap();
    let prompt = script(json!([
        { "id": "f-snap", "name": "write", "arguments": { "path": "blocked.txt", "content": "after\n" }, "inside": true }
    ]));
    let t = rig.send(id, None, version, &prompt).await;
    let (done, _) = run_without_confirm(&mut rig, &t).await;
    assert_eq!(done["status"], "done", "{done}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "before\n", "snapshot failure refuses the write under full access");
    let thread = rig.thread(id).await;
    let call = &thread.last().unwrap()["tools"][0];
    assert_eq!(call["status"], "failed", "{call}");
    assert!(call["result"].as_str().unwrap().contains("Could not save the original file snapshot"), "{call}");
    let version = done["version"].as_i64().unwrap();

    // UNC/device path is refused without asking and without touching the file.
    let prompt = script(json!([
        { "id": "f-unc", "name": "write", "arguments": { "path": "\\\\server\\share\\x.txt", "content": "x" }, "inside": false }
    ]));
    let t = rig.send(id, Some(t["reply"].as_i64().unwrap()), version, &prompt).await;
    let (done, _) = run_without_confirm(&mut rig, &t).await;
    assert_eq!(done["status"], "done", "{done}");
    let thread = rig.thread(id).await;
    let call = &thread.last().unwrap()["tools"][0];
    assert_eq!(call["status"], "failed", "{call}");
    assert!(call["result"].as_str().unwrap().to_lowercase().contains("unsafe") || call["result"].as_str().unwrap().contains("写入"), "{call}");
    let version = done["version"].as_i64().unwrap();

    // Non-UTF-8 edit is refused even in full access.
    let gbk = ws.join("gbk.txt");
    std::fs::write(&gbk, b"old \xd6\xd0\xce\xc4\r\n").unwrap();
    let prompt = script(json!([
        { "id": "f-gbk", "name": "edit", "arguments": { "path": "gbk.txt", "edits": [{ "oldText": "old", "newText": "new" }] }, "inside": true }
    ]));
    let t = rig.send(id, Some(t["reply"].as_i64().unwrap()), version, &prompt).await;
    let (done, _) = run_without_confirm(&mut rig, &t).await;
    assert_eq!(done["status"], "done", "{done}");
    assert_eq!(std::fs::read(&gbk).unwrap(), b"old \xd6\xd0\xce\xc4\r\n", "non-UTF-8 bytes are untouched");
    let thread = rig.thread(id).await;
    let call = &thread.last().unwrap()["tools"][0];
    assert_eq!(call["status"], "failed", "{call}");
    assert!(call["result"].as_str().unwrap().contains("UTF-8"), "{call}");
    let version = done["version"].as_i64().unwrap();

    // Remove the snapshot blocker so the command can time out cleanly; the process tree still dies.
    std::fs::remove_file(rig.dir.path().join("pi-snapshots")).unwrap();
    let cmd = if cfg!(windows) {
        "$psi = New-Object System.Diagnostics.ProcessStartInfo; $psi.FileName = 'powershell.exe'; $psi.Arguments = '-NoProfile -Command \"Start-Sleep -Seconds 60\"'; $psi.UseShellExecute = $false; $psi.CreateNoWindow = $true; $p = [System.Diagnostics.Process]::Start($psi); Set-Content -Path \"full-child.pid\" -Value $p.Id; Set-Content -Path \"full-shell.pid\" -Value $PID; Start-Sleep -Seconds 60".to_string()
    } else {
        "bash -c 'sleep 60 & echo $! > full-child.pid; echo $$ > full-shell.pid; wait'".to_string()
    };
    let prompt = script(json!([
        { "id": "f-timeout", "name": shell::tool_name(), "arguments": { "command": cmd, "timeout": 10 } }
    ]));
    let t = rig.send(id, Some(t["reply"].as_i64().unwrap()), version, &prompt).await;
    let (done, _) = run_without_confirm(&mut rig, &t).await;
    assert_eq!((&done["status"], &done["error"]), (&json!("done"), &Value::Null), "{done}");
    wait_file(&ws.join("full-child.pid")).await;
    wait_file(&ws.join("full-shell.pid")).await;
    let child: u32 = std::fs::read_to_string(ws.join("full-child.pid")).unwrap().trim().parse().expect("child pid");
    let parent: u32 = std::fs::read_to_string(ws.join("full-shell.pid")).unwrap().trim().parse().expect("shell pid");
    wait_pids_gone(&[child, parent]).await;
    let thread = rig.thread(id).await;
    let call = &thread.last().unwrap()["tools"][0];
    assert_eq!(call["status"], "failed", "{call}");
    assert_eq!(call["shell"]["timed_out"], true, "{call}");
    rig.app.chats.close(Leaving::Quit).await;
}

#[tokio::test]
async fn switching_away_from_full_access_takes_effect_next_turn_and_busy_switching_is_refused() {
    let (mut rig, id, version, ws) = full_setup().await;
    let file = ws.join("a.txt");
    std::fs::write(&file, b"v0\n").unwrap();
    let prompt = script(json!([
        { "id": "f-1", "name": "write", "arguments": { "path": "a.txt", "content": "v1\n" }, "inside": true }
    ]));
    let t = rig.send(id, None, version, &prompt).await;
    let (done, _) = run_without_confirm(&mut rig, &t).await;
    assert_eq!(done["status"], "done", "{done}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "v1\n");
    let version = done["version"].as_i64().unwrap();

    // Switch back to ask: the very next write must wait for confirmation again.
    let ask = json!({ "mode": "pi", "workspace": ws.to_string_lossy(), "pi_permission": "ask" });
    let version = cmds::set_settings(&rig.app, id, ask).await.unwrap()["version"].as_i64().unwrap();
    let prompt = script(json!([
        { "id": "a-1", "name": "write", "arguments": { "path": "a.txt", "content": "v2\n" }, "inside": true }
    ]));
    let t = rig.send(id, Some(t["reply"].as_i64().unwrap()), version, &prompt).await;
    let request = t["request"].as_str().unwrap().to_string();
    let awaiting = wait_tool(&mut rig, "awaiting").await;
    decide(&rig, id, &request, awaiting["call"]["seq"].as_i64().unwrap(), false, false).unwrap();
    let done = rig.done(&t["request"]).await;
    assert_eq!(done["status"], "done", "{done}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "v1\n", "switching back to ask stopped the write without confirmation");
    let version = done["version"].as_i64().unwrap();

    // Busy: switching permission while a reply is running is refused.
    let t = rig.send(id, Some(t["reply"].as_i64().unwrap()), version, "SLOW").await;
    let mut saw_partial = false;
    while !saw_partial {
        let (name, v) = rig.event().await;
        if name == "chat://delta" && v["delta"] == "partial " {
            saw_partial = true;
        }
    }
    let full = Own { mode: ChatMode::Pi, workspace: Some(ws.to_string_lossy().into_owned()), pi_permission: PiPermission::Full, ..Own::default() };
    let err = cmds::set_settings(&rig.app, id, full.json()).await.err().expect("busy permission switch refused");
    assert_eq!(err.code, Code::ChatBusy);
    assert!(rig.app.chats.stop(t["request"].as_str().unwrap()));
    let done = rig.done(&t["request"]).await;
    assert_eq!(done["status"], "stopped", "{done}");
    rig.app.chats.close(Leaving::Quit).await;
}

#[tokio::test]
async fn full_access_refuses_remote_read_and_ls_without_a_dialog_or_contact() {
    let (mut rig, id, mut version, _ws) = full_setup().await;
    let mut parent = None;
    for (tool, path) in [("read", "\\\\server\\share\\secret.txt"), ("ls", "//server/share/secret")] {
        let prompt = script(json!([
            { "id": format!("remote-{tool}"), "name": tool, "confirm": true, "remote": true, "arguments": { "path": path } }
        ]));
        let t = rig.send(id, parent, version, &prompt).await;
        let (done, _) = run_without_confirm(&mut rig, &t).await;
        assert_eq!(done["status"], "done", "{done}");
        let thread = rig.thread(id).await;
        let call = &thread.last().unwrap()["tools"][0];
        assert_eq!(call["status"], "failed", "full access refuses remote {tool}: {call}");
        assert!(call["result"].as_str().unwrap().contains("UNC and device paths"), "{call}");
        assert!(!call["result"].as_str().unwrap().contains("secret.txt\n"), "nothing was read: {call}");
        parent = Some(done["reply"].as_i64().unwrap());
        version = done["version"].as_i64().unwrap();
    }
    rig.app.chats.close(Leaving::Quit).await;
}

async fn cover_own_for_ask(rig: &Rig, id: ConversationId) -> i64 {
    let c = cmds::get(&rig.app, id).await.unwrap();
    let mut settings = c["conversation"]["settings"].clone();
    if let Some(obj) = settings.as_object_mut() {
        obj.insert("pi_permission".into(), json!("ask"));
    }
    cmds::set_settings(&rig.app, id, settings).await.unwrap()["version"].as_i64().unwrap()
}

#[tokio::test]
async fn full_access_remote_read_checks_are_covered_and_remember_does_not_cover_remote_paths() {
    let (mut rig, id, _version, _ws) = full_setup().await;
    let version = cover_own_for_ask(&rig, id).await;
    let prompt = script(json!([
        { "id": "ask-remote-read", "name": "read", "confirm": true, "remote": true, "arguments": { "path": "\\\\server\\share\\secret.txt" } }
    ]));
    let t = rig.send(id, None, version, &prompt).await;
    let request = t["request"].as_str().unwrap().to_string();
    let awaiting = wait_tool(&mut rig, "awaiting").await;
    assert_eq!(awaiting["call"]["tool"], "read");
    decide(&rig, id, &request, awaiting["call"]["seq"].as_i64().unwrap(), true, true).unwrap();
    let done = rig.done(&t["request"]).await;
    assert_eq!(done["status"], "done", "{done}");
    assert_eq!(cmds::get(&rig.app, id).await.unwrap()["grants"], json!([]), "remote read cannot be remembered");
    let version = done["version"].as_i64().unwrap();
    let t2 = rig.send(id, Some(t["reply"].as_i64().unwrap()), version, &prompt).await;
    let request2 = t2["request"].as_str().unwrap().to_string();
    let awaiting2 = wait_tool(&mut rig, "awaiting").await;
    assert_eq!(awaiting2["call"]["tool"], "read", "remote read asks again instead of reusing a grant");
    decide(&rig, id, &request2, awaiting2["call"]["seq"].as_i64().unwrap(), false, false).unwrap();
    let done2 = rig.done(&t2["request"]).await;
    assert_eq!(done2["status"], "done", "{done2}");
    rig.app.chats.close(Leaving::Quit).await;
}

#[tokio::test]
async fn new_conversation_full_default_is_opt_in_and_imports_always_return_to_ask() {
    let rig = rig_with(|app| app.instance.lock().unwrap().ctx = 8192);
    install_fake(&rig);
    let server = Server::new().await;
    rig.run_local(&server, "llama_cpp");
    let ws = workspace(&rig, "ws-full-default");

    // Default remains ask-every-time.
    let base = Own { mode: ChatMode::Pi, workspace: Some(ws.to_string_lossy().into_owned()), ..Own::default() };
    let c = cmds::create(&rig.app, CreateReq { title: "default-ask".into(), target: Some(Pick::Local {}), temporary: false, settings: Some(own_json(&base)), tools: None }).await.unwrap();
    let id = ConversationId(c["id"].as_i64().unwrap());
    let saved = cmds::get(&rig.app, id).await.unwrap()["conversation"]["settings"].clone();
    assert_eq!(Own::read(&saved).pi_permission(), PiPermission::Ask, "{saved}");

    // Opt in: a new Pi conversation without an explicit permission gets full access.
    set_ui_default(&rig, true);
    let c2 = cmds::create(&rig.app, CreateReq { title: "default-full".into(), target: Some(Pick::Local {}), temporary: false, settings: Some(own_json(&base)), tools: None }).await.unwrap();
    let id2 = ConversationId(c2["id"].as_i64().unwrap());
    let saved2 = cmds::get(&rig.app, id2).await.unwrap()["conversation"]["settings"].clone();
    assert_eq!(Own::read(&saved2).pi_permission(), PiPermission::Full, "{saved2}");
    assert_eq!(saved2["pi_permission"], "full");

    // An explicit choice on the new conversation wins over the PC default.
    let explicit_ask = json!({ "mode": "pi", "workspace": ws.to_string_lossy(), "pi_permission": "ask" });
    let c3 = cmds::create(&rig.app, CreateReq { title: "explicit-ask".into(), target: Some(Pick::Local {}), temporary: false, settings: Some(explicit_ask), tools: None }).await.unwrap();
    let id3 = ConversationId(c3["id"].as_i64().unwrap());
    let saved3 = cmds::get(&rig.app, id3).await.unwrap()["conversation"]["settings"].clone();
    assert_eq!(Own::read(&saved3).pi_permission(), PiPermission::Ask, "{saved3}");

    // Importing an exported conversation that carries pi_permission=full always returns to ask, even with the PC default on.
    let (_, export) = cmds::exported(&rig.app, id2, Format::Json).await.unwrap();
    assert!(export.contains("\"pi_permission\":\"full\""), "the export carried the source permission: {export}");
    let file = rig.dir.path().join("import-full.json");
    std::fs::write(&file, export).unwrap();
    let imported = cmds::imported(&rig.app, &file).await.unwrap();
    let imported_id = ConversationId(imported["conversation"]["id"].as_i64().unwrap());
    let imported_settings = cmds::get(&rig.app, imported_id).await.unwrap()["conversation"]["settings"].clone();
    assert_eq!(Own::read(&imported_settings).pi_permission(), PiPermission::Ask, "imported conversation must not keep full access: {imported_settings}");
    assert!(imported_settings.get("pi_permission").is_none(), "{imported_settings}");

    // Turning the opt-in off again returns new conversations to ask.
    set_ui_default(&rig, false);
    let c4 = cmds::create(&rig.app, CreateReq { title: "after-off".into(), target: Some(Pick::Local {}), temporary: false, settings: Some(own_json(&base)), tools: None }).await.unwrap();
    let id4 = ConversationId(c4["id"].as_i64().unwrap());
    let saved4 = cmds::get(&rig.app, id4).await.unwrap()["conversation"]["settings"].clone();
    assert_eq!(Own::read(&saved4).pi_permission(), PiPermission::Ask, "{saved4}");
    rig.app.chats.close(Leaving::Quit).await;
}
