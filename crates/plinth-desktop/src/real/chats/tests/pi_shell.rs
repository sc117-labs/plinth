//! Pi's command tool: every command asks the host with its full input and working folder, the host executes it with the
//! actual system shell, timeout/stop kill the whole process tree, output is bounded to the tail 2000 lines/50 KB, Chinese
//! output survives PowerShell and native programs, replaced/UNC working folders refuse, read-only has no command tool,
//! and no remembered grant can skip the confirmation.

use super::*;
use super::pi::{create_pi, install_fake, wait_file, wait_pids_gone, workspace};
use super::super::cmds::DecideReq;
use super::super::own::{ChatMode, Own, PiPermission};
use super::super::pi::shell;
use crate::real::chats::Leaving;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

fn node(script: &Path, args: &[&str]) -> Value {
    let out = Command::new("node").arg(script).args(args).output().expect("node runs");
    assert!(out.status.success(), "node harness failed: {}", String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice(&out.stdout).expect("the harness printed JSON")
}

fn shell_tool() -> &'static str {
    shell::tool_name()
}

async fn shell_setup() -> (Rig, ConversationId, i64, PathBuf) {
    let rig = rig_with(|app| app.instance.lock().unwrap().ctx = 8192);
    install_fake(&rig);
    let server = Server::new().await;
    rig.run_local(&server, "llama_cpp");
    let ws = workspace(&rig, "ws-shell");
    let (id, version) = create_pi(&rig, &ws, None, None).await;
    (rig, id, version, ws)
}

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

fn script(calls: Value) -> String {
    format!("SCRIPT {}", json!({ "calls": calls }))
}

fn shell_call(id: &str, command: &str, timeout: Option<u64>, extra: Value) -> Value {
    let mut args = json!({ "command": command });
    if let Some(t) = timeout {
        args["timeout"] = json!(t);
    }
    let mut call = json!({ "id": id, "name": shell_tool(), "arguments": args });
    if let (Some(dst), Some(src)) = (call.as_object_mut(), extra.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    call
}

/// Starts a three-level tree: host shell (root) -> child shell -> grandchild sleep. `root_waits` keeps the root and
/// child waiting (for stop/timeout); otherwise the root exits normally while the child and grandchild stay behind.
fn shell_chain_command(ws: &Path, root_waits: bool) -> String {
    #[cfg(windows)]
    {
        std::fs::write(ws.join("tree-grandchild.ps1"), "Start-Sleep -Seconds 60\r\n").unwrap();
        std::fs::write(
            ws.join("tree-child.ps1"),
            r#"Set-Content -Path "child.pid" -Value $PID
$psi = New-Object System.Diagnostics.ProcessStartInfo
$psi.FileName = 'powershell.exe'
$psi.Arguments = '-NoProfile -ExecutionPolicy Bypass -File .\tree-grandchild.ps1'
$psi.UseShellExecute = $false
$psi.CreateNoWindow = $true
$g = [System.Diagnostics.Process]::Start($psi)
Set-Content -Path "grandchild.pid" -Value $g.Id
Start-Sleep -Seconds 60
"#,
        )
        .unwrap();
        let root = r#"Set-Content -Path "shell.pid" -Value $PID
$psi = New-Object System.Diagnostics.ProcessStartInfo
$psi.FileName = 'powershell.exe'
$psi.Arguments = '-NoProfile -ExecutionPolicy Bypass -File .\tree-child.ps1'
$psi.UseShellExecute = $false
$psi.CreateNoWindow = $true
$p = [System.Diagnostics.Process]::Start($psi)
"#;
        let root_script = if root_waits {
            format!("{root}Start-Sleep -Seconds 60\r\n")
        } else {
            format!("{root}$deadline = (Get-Date).AddSeconds(10)\r\nwhile (!(Test-Path 'child.pid') -or !(Test-Path 'grandchild.pid')) {{\r\n  if ((Get-Date) -gt $deadline) {{ break }}\r\n  Start-Sleep -Milliseconds 20\r\n}}\r\n")
        };
        std::fs::write(ws.join("tree-root.ps1"), root_script).unwrap();
        "& './tree-root.ps1'".to_string()
    }
    #[cfg(not(windows))]
    {
        let _ = ws;
        let wait = if root_waits { "; wait" } else { "" };
        format!("echo $$ > shell.pid; bash -c 'sleep 60 & echo $! > grandchild.pid; echo $$ > child.pid{wait}'")
    }
}

fn read_pid(ws: &Path, name: &str) -> u32 {
    std::fs::read_to_string(ws.join(name)).unwrap().trim().parse().unwrap_or_else(|_| panic!("valid pid in {name}"))
}

fn shell_write_command(name: &str, content: &str) -> String {
    #[cfg(windows)]
    {
        format!("Set-Content -Path \"{name}\" -Value \"{content}\" -NoNewline")
    }
    #[cfg(not(windows))]
    {
        format!("printf '%s' '{content}' > {name}")
    }
}

#[tokio::test]
async fn a_command_is_not_executed_before_allow_or_when_denied() {
    let (mut rig, id, version, ws) = shell_setup().await;
    let marker = ws.join("unconfirmed.txt");
    let cmd = shell_write_command("unconfirmed.txt", "ran");
    let prompt = script(json!([shell_call("sh-1", &cmd, None, json!({}))]));
    let t = rig.send(id, None, version, &prompt).await;
    let request = t["request"].as_str().unwrap().to_string();
    let awaiting = wait_tool(&mut rig, "awaiting").await;
    assert_eq!(awaiting["call"]["server"], "shell");
    assert_eq!(awaiting["call"]["can_remember"], false, "no remember option for commands: {awaiting}");
    assert_eq!(awaiting["call"]["shell"]["command"], json!(cmd));
    assert_eq!(awaiting["call"]["shell"]["cwd"], json!(ws.to_string_lossy()));
    assert_eq!(awaiting["call"]["tool"], json!(shell_tool()));
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert!(!marker.exists(), "nothing runs while the dialog waits for an answer");

    // Deny: the command never runs and the card records denied.
    decide(&rig, id, &request, awaiting["call"]["seq"].as_i64().unwrap(), false, false).unwrap();
    let done = rig.done(&t["request"]).await;
    assert_eq!(done["status"], "done", "{done}");
    assert!(!marker.exists(), "a denied command never runs");
    let thread = rig.thread(id).await;
    let call = &thread.last().unwrap()["tools"][0];
    assert_eq!(call["status"], "denied", "{call}");
    rig.app.chats.close(Leaving::Quit).await;
}

#[tokio::test]
async fn commands_never_offer_remember_and_always_ask_again_even_when_remember_is_requested() {
    let (mut rig, id, version, ws) = shell_setup().await;
    let cmd = shell_write_command("allowed.txt", "ok");
    let prompt = script(json!([shell_call("sh-allow", &cmd, None, json!({}))]));
    let t = rig.send(id, None, version, &prompt).await;
    let request = t["request"].as_str().unwrap().to_string();
    let awaiting = wait_tool(&mut rig, "awaiting").await;
    assert_eq!(awaiting["call"]["can_remember"], false);
    // Even if a caller asks to remember, the host ignores it for commands.
    decide(&rig, id, &request, awaiting["call"]["seq"].as_i64().unwrap(), true, true).unwrap();
    let done = rig.done(&t["request"]).await;
    assert_eq!(done["status"], "done", "{done}");
    assert_eq!(std::fs::read_to_string(ws.join("allowed.txt")).unwrap(), "ok");
    let c = cmds::get(&rig.app, id).await.unwrap();
    assert_eq!(c["grants"], json!([]), "commands are never remembered");
    let reply = t["reply"].as_i64().unwrap();
    let version = done["version"].as_i64().unwrap();

    // The next command asks again instead of running under a remembered grant.
    let prompt2 = script(json!([shell_call("sh-again", "Write-Output again", None, json!({}))]));
    let t2 = rig.send(id, Some(reply), version, &prompt2).await;
    let request2 = t2["request"].as_str().unwrap().to_string();
    let awaiting2 = wait_tool(&mut rig, "awaiting").await;
    assert_eq!(awaiting2["call"]["tool"], json!(shell_tool()));
    decide(&rig, id, &request2, awaiting2["call"]["seq"].as_i64().unwrap(), false, false).unwrap();
    let done2 = rig.done(&t2["request"]).await;
    assert_eq!(done2["status"], "done", "{done2}");
    rig.app.chats.close(Leaving::Quit).await;
}

#[tokio::test]
async fn read_only_has_no_command_tool_and_a_synthetic_call_is_refused() {
    let mut rig = rig_with(|app| app.instance.lock().unwrap().ctx = 8192);
    install_fake(&rig);
    let server = Server::new().await;
    rig.run_local(&server, "llama_cpp");
    let ws = workspace(&rig, "ws-shell-ro");
    let settings = Own {
        system_prompt: None,
        params: None,
        assistant: None,
        mode: ChatMode::Pi,
        workspace: Some(ws.to_string_lossy().into_owned()),
        pi_tools: None,
        pi_permission: PiPermission::ReadOnly,
    };
    let c = cmds::create(&rig.app, CreateReq { title: "ro-shell".into(), target: Some(Pick::Local {}), temporary: false, settings: Some(own_json(&settings)), tools: None }).await.unwrap();
    let id = ConversationId(c["id"].as_i64().unwrap());
    let version = c["version"].as_i64().unwrap();
    let t = rig.send(id, None, version, "hello").await;
    let done = rig.done(&t["request"]).await;
    assert_eq!(done["status"], "done", "{done}");
    let start = serde_json::from_slice::<Value>(&std::fs::read(ws.join("fake-pi-start.json")).unwrap()).unwrap();
    let args: Vec<String> = start["args"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
    let at = args.iter().position(|a| a == "--tools").unwrap();
    assert_eq!(args[at + 1], "read,ls", "read-only has no command tool");
    let ext_at = args.iter().position(|a| a == "-e").unwrap();
    let gate: Value = serde_json::from_slice(&std::fs::read(Path::new(&args[ext_at + 1]).parent().unwrap().join("plinth-pi-gate.json")).unwrap()).unwrap();
    assert_eq!(gate["enabled"], json!(["read", "ls"]));

    let marker = ws.join("nope.txt");
    let prompt = script(json!([shell_call("sh-ro", &shell_write_command("nope.txt", "x"), None, json!({}))]));
    let version = done["version"].as_i64().unwrap();
    let t2 = rig.send(id, Some(t["reply"].as_i64().unwrap()), version, &prompt).await;
    let done2 = rig.done(&t2["request"]).await;
    assert_eq!(done2["status"], "done", "{done2}");
    assert!(!marker.exists(), "read-only refuses commands without running them");
    let thread = rig.thread(id).await;
    let call = &thread.last().unwrap()["tools"][0];
    assert_eq!(call["status"], "failed", "{call}");
    assert!(call["result"].as_str().unwrap_or("").contains("not enabled") || call["result"].as_str().unwrap_or("").contains("not enabled"), "{call}");
    rig.app.chats.close(Leaving::Quit).await;
}

#[tokio::test]
async fn output_is_truncated_to_the_last_2000_lines_and_50_kb_with_a_notice() {
    let (mut rig, id, version, _ws) = shell_setup().await;
    #[cfg(windows)]
    let command = "for ($i = 1; $i -le 5000; $i++) { Write-Output (\"line-\" + $i.ToString(\"00000\") + \" \" + (\"x\" * 100)) }".to_string();
    #[cfg(not(windows))]
    let command = "for i in $(seq 1 5000); do printf 'line-%05d %s\\n' \"$i\" \"$(printf 'x%.0s' $(seq 1 100))\"; done".to_string();
    let prompt = script(json!([shell_call("sh-big", &command, None, json!({}))]));
    let t = rig.send(id, None, version, &prompt).await;
    let request = t["request"].as_str().unwrap().to_string();
    let awaiting = wait_tool(&mut rig, "awaiting").await;
    decide(&rig, id, &request, awaiting["call"]["seq"].as_i64().unwrap(), true, false).unwrap();
    let done = rig.done(&t["request"]).await;
    assert_eq!((&done["status"], &done["error"]), (&json!("done"), &Value::Null), "{done}");
    let thread = rig.thread(id).await;
    let call = &thread.last().unwrap()["tools"][0];
    assert_eq!(call["status"], "done", "{call}");
    let result = call["result"].as_str().unwrap();
    assert!(result.contains("Output truncated"), "truncation notice: {}", &result[..200.min(result.len())]);
    assert!(result.contains("line-05000"), "the tail keeps the last lines");
    assert!(!result.contains("line-00001"), "the head is dropped");
    assert!(result.contains("exit code: 0"), "{result:.200}");
    let meta = &call["shell"];
    assert_eq!(meta["truncated"], true);
    assert_eq!(meta["exit_code"], 0);
    assert!(meta["kept_bytes"].as_u64().unwrap() <= 50 * 1024, "kept bytes stay bounded: {meta}");
    assert!(meta["kept_lines"].as_u64().unwrap() <= 2000, "kept lines stay bounded: {meta}");
    assert!(meta["total_lines"].as_u64().unwrap() >= 5000, "{meta}");
    assert!(meta["total_bytes"].as_u64().unwrap() > 50 * 1024, "{meta}");
    rig.app.chats.close(Leaving::Quit).await;
}

#[tokio::test]
async fn chinese_output_is_utf8_for_powershell_and_native_programs() {
    let (mut rig, id, version, _ws) = shell_setup().await;
    #[cfg(windows)]
    let command = "Write-Output '中文输出A'; cmd.exe /c \"echo 原生中文B\"".to_string();
    #[cfg(not(windows))]
    let command = "echo '中文输出A'; /bin/echo '原生中文B'".to_string();
    let prompt = script(json!([shell_call("sh-cn", &command, None, json!({}))]));
    let t = rig.send(id, None, version, &prompt).await;
    let request = t["request"].as_str().unwrap().to_string();
    let awaiting = wait_tool(&mut rig, "awaiting").await;
    decide(&rig, id, &request, awaiting["call"]["seq"].as_i64().unwrap(), true, false).unwrap();
    let done = rig.done(&t["request"]).await;
    assert_eq!((&done["status"], &done["error"]), (&json!("done"), &Value::Null), "{done}");
    let thread = rig.thread(id).await;
    let call = &thread.last().unwrap()["tools"][0];
    let result = call["result"].as_str().unwrap();
    assert!(result.contains("中文输出A"), "PowerShell's own output is not garbled: {result:?}");
    assert!(result.contains("原生中文B"), "native program output is not garbled: {result:?}");
    assert!(!result.contains('\u{FFFD}'), "no replacement characters: {result:?}");
    assert_eq!(call["shell"]["exit_code"], 0);
    rig.app.chats.close(Leaving::Quit).await;
}

#[tokio::test]
async fn stop_kills_the_running_command_and_its_child_process_tree() {
    let (mut rig, id, version, ws) = shell_setup().await;
    let prompt = script(json!([shell_call("sh-stop", &shell_chain_command(&ws, true), None, json!({}))]));
    let t = rig.send(id, None, version, &prompt).await;
    let request = t["request"].as_str().unwrap().to_string();
    let awaiting = wait_tool(&mut rig, "awaiting").await;
    decide(&rig, id, &request, awaiting["call"]["seq"].as_i64().unwrap(), true, false).unwrap();
    let running = wait_tool(&mut rig, "running").await;
    assert_eq!(running["call"]["tool"], json!(shell_tool()));
    wait_file(&ws.join("child.pid")).await;
    wait_file(&ws.join("grandchild.pid")).await;
    wait_file(&ws.join("shell.pid")).await;
    let child_pid = read_pid(&ws, "child.pid");
    let grandchild_pid = read_pid(&ws, "grandchild.pid");
    let shell_pid = read_pid(&ws, "shell.pid");
    assert!(rig.app.chats.stop(&request));
    let done = timeout(Duration::from_secs(10), rig.done(&t["request"])).await.expect("stop returns");
    assert_eq!((&done["status"], &done["cancelled"]), (&json!("stopped"), &json!(true)), "{done}");
    wait_pids_gone(&[grandchild_pid, child_pid, shell_pid]).await;
    let thread = rig.thread(id).await;
    let call = &thread.last().unwrap()["tools"][0];
    assert_eq!(call["status"], "stopped", "{call}");
    assert_eq!(call["shell"]["stopped"], true, "{call}");
    assert_eq!(call["shell"]["started"], true, "{call}");
    rig.app.chats.close(Leaving::Quit).await;
}

#[tokio::test]
async fn background_child_is_killed_after_the_command_finishes_normally() {
    let (mut rig, id, version, ws) = shell_setup().await;
    let prompt = script(json!([shell_call("sh-bg", &shell_chain_command(&ws, false), None, json!({}))]));
    let t = rig.send(id, None, version, &prompt).await;
    let request = t["request"].as_str().unwrap().to_string();
    let awaiting = wait_tool(&mut rig, "awaiting").await;
    decide(&rig, id, &request, awaiting["call"]["seq"].as_i64().unwrap(), true, false).unwrap();
    let done = timeout(Duration::from_secs(10), rig.done(&t["request"])).await.expect("a finished command returns promptly");
    assert_eq!((&done["status"], &done["error"]), (&json!("done"), &Value::Null), "{done}");
    wait_file(&ws.join("child.pid")).await;
    wait_file(&ws.join("grandchild.pid")).await;
    wait_file(&ws.join("shell.pid")).await;
    let child_pid = read_pid(&ws, "child.pid");
    let grandchild_pid = read_pid(&ws, "grandchild.pid");
    let shell_pid = read_pid(&ws, "shell.pid");
    wait_pids_gone(&[grandchild_pid, child_pid, shell_pid]).await;
    let thread = rig.thread(id).await;
    let call = &thread.last().unwrap()["tools"][0];
    assert_eq!(call["status"], "done", "{call}");
    assert_eq!(call["shell"]["exit_code"], 0, "{call}");
    rig.app.chats.close(Leaving::Quit).await;
}

#[tokio::test]
async fn timeout_kills_the_command_and_its_child_process_tree_and_reports_timeout() {
    let (mut rig, id, version, ws) = shell_setup().await;
    let prompt = script(json!([shell_call("sh-timeout", &shell_chain_command(&ws, true), Some(10), json!({}))]));
    let t = rig.send(id, None, version, &prompt).await;
    let request = t["request"].as_str().unwrap().to_string();
    let awaiting = wait_tool(&mut rig, "awaiting").await;
    assert_eq!(awaiting["call"]["shell"]["timeout_secs"], 10);
    decide(&rig, id, &request, awaiting["call"]["seq"].as_i64().unwrap(), true, false).unwrap();
    wait_file(&ws.join("child.pid")).await;
    wait_file(&ws.join("grandchild.pid")).await;
    wait_file(&ws.join("shell.pid")).await;
    let child_pid = read_pid(&ws, "child.pid");
    let grandchild_pid = read_pid(&ws, "grandchild.pid");
    let shell_pid = read_pid(&ws, "shell.pid");
    let done = timeout(Duration::from_secs(10), rig.done(&t["request"])).await.expect("timeout turn returns");
    assert_eq!((&done["status"], &done["error"]), (&json!("done"), &Value::Null), "{done}");
    wait_pids_gone(&[grandchild_pid, child_pid, shell_pid]).await;
    let thread = rig.thread(id).await;
    let call = &thread.last().unwrap()["tools"][0];
    assert_eq!(call["status"], "failed", "{call}");
    let result = call["result"].as_str().unwrap();
    assert!(result.contains("timed out after 10 seconds"), "{result}");
    assert!(result.contains("process tree was killed"), "{result}");
    assert_eq!(call["shell"]["timed_out"], true, "{call}");
    assert!(call["shell"]["exit_code"].is_null(), "{call}");
    rig.app.chats.close(Leaving::Quit).await;
}

#[cfg(windows)]
fn make_junction(link: &Path, target: &Path) {
    let status = Command::new("cmd")
        .args(["/C", "mklink", "/J", &link.to_string_lossy(), &target.to_string_lossy()])
        .status()
        .expect("cmd mklink runs");
    assert!(status.success(), "junction from {link:?} to {target:?} was created");
}

#[cfg(unix)]
fn make_junction(link: &Path, target: &Path) {
    std::os::unix::fs::symlink(target, link).expect("symlink is created");
}

fn replace_junction(link: &Path, target: &Path) {
    #[cfg(windows)]
    {
        std::fs::remove_dir(link).expect("old junction removed");
    }
    #[cfg(unix)]
    {
        std::fs::remove_file(link).expect("old symlink removed");
    }
    make_junction(link, target);
}

#[tokio::test]
async fn a_working_folder_replaced_after_confirmation_refuses_to_run_the_command() {
    let rig = rig_with(|app| app.instance.lock().unwrap().ctx = 8192);
    install_fake(&rig);
    let server = Server::new().await;
    rig.run_local(&server, "llama_cpp");
    let target1 = rig.dir.path().join("shell-target-1");
    let target2 = rig.dir.path().join("shell-target-2");
    std::fs::create_dir_all(&target1).unwrap();
    std::fs::create_dir_all(&target2).unwrap();
    let ws = rig.dir.path().join("shell-ws-link");
    make_junction(&ws, &target1);
    let (id, version) = create_pi(&rig, &ws, None, None).await;
    let mut rig = rig;
    let cmd = shell_write_command("marker.txt", "ran");
    let prompt = script(json!([shell_call("sh-swap", &cmd, None, json!({ "beforeRunDelayMs": 450 }))]));
    let t = rig.send(id, None, version, &prompt).await;
    let request = t["request"].as_str().unwrap().to_string();
    let awaiting = wait_tool(&mut rig, "awaiting").await;
    decide(&rig, id, &request, awaiting["call"]["seq"].as_i64().unwrap(), true, false).unwrap();
    let _running = wait_tool(&mut rig, "running").await;
    replace_junction(&ws, &target2);
    let done = timeout(Duration::from_secs(10), rig.done(&t["request"])).await.expect("swapped turn settles");
    assert_eq!((&done["status"], &done["error"]), (&json!("done"), &Value::Null), "{done}");
    assert!(!target1.join("marker.txt").exists(), "the old folder was not written");
    assert!(!target2.join("marker.txt").exists(), "the replaced folder was not written");
    let thread = rig.thread(id).await;
    let call = &thread.last().unwrap()["tools"][0];
    assert_eq!(call["status"], "failed", "{call}");
    assert!(call["result"].as_str().unwrap_or("").contains("changed after confirmation"), "{call}");
    rig.app.chats.close(Leaving::Quit).await;
}

#[tokio::test]
async fn unc_working_folder_is_rejected_before_any_command_or_probe() {
    let rig = rig_with(|app| app.instance.lock().unwrap().ctx = 8192);
    install_fake(&rig);
    let server = Server::new().await;
    rig.run_local(&server, "llama_cpp");
    let unc = Own {
        system_prompt: None,
        params: None,
        assistant: None,
        mode: ChatMode::Pi,
        workspace: Some("\\\\server\\share\\synthetic".into()),
        pi_tools: None,
        pi_permission: Default::default(),
    };
    let c = cmds::create(&rig.app, CreateReq { title: "unc".into(), target: Some(Pick::Local {}), temporary: false, settings: Some(own_json(&unc)), tools: None }).await.unwrap();
    let id = ConversationId(c["id"].as_i64().unwrap());
    let version = c["version"].as_i64().unwrap();
    let err = rig.start(id, None, version, say("hi")).await.err().expect("UNC workspace refused");
    assert_eq!(err.code, Code::PiWorkspaceUnsupported);
    assert!(rig.thread(id).await.is_empty(), "no Pi process or command started");
    // Settings also refuse UNC without probing it (a network path would otherwise block).
    let err2 = cmds::set_settings(&rig.app, id, unc.json()).await.err().expect("UNC settings refused");
    assert_eq!(err2.code, Code::PiWorkspaceUnsupported);
    // The shell validator itself also refuses UNC.
    assert!(shell::validate_workspace(Path::new("\\\\server\\share\\synthetic"), "anything").is_err());
    rig.app.chats.close(Leaving::Quit).await;
}

#[tokio::test]
async fn shell_uses_the_normal_user_environment_without_plinth_internal_variables() {
    let (mut rig, id, version, _ws) = shell_setup().await;
    std::env::set_var("PLINTH_INTERNAL_SHELL_TEST", "must-not-leak");
    #[cfg(windows)]
    let command = "Write-Output ('PATH_SET=' + [bool]$env:PATH); Write-Output ('INTERNAL=' + [string]$env:PLINTH_INTERNAL_SHELL_TEST)".to_string();
    #[cfg(not(windows))]
    let command = "printf 'PATH_SET=%s\\n' \"$(test -n \"$PATH\" && echo yes || echo no)\"; printf 'INTERNAL=%s\\n' \"$PLINTH_INTERNAL_SHELL_TEST\"".to_string();
    let prompt = script(json!([shell_call("sh-env", &command, None, json!({}))]));
    let t = rig.send(id, None, version, &prompt).await;
    let request = t["request"].as_str().unwrap().to_string();
    let awaiting = wait_tool(&mut rig, "awaiting").await;
    decide(&rig, id, &request, awaiting["call"]["seq"].as_i64().unwrap(), true, false).unwrap();
    let done = rig.done(&t["request"]).await;
    assert_eq!((&done["status"], &done["error"]), (&json!("done"), &Value::Null), "{done}");
    std::env::remove_var("PLINTH_INTERNAL_SHELL_TEST");
    let thread = rig.thread(id).await;
    let result = thread.last().unwrap()["tools"][0]["result"].as_str().unwrap();
    assert!(result.contains("PATH_SET=True") || result.contains("PATH_SET=yes"), "normal PATH is available: {result}");
    assert!(result.contains("INTERNAL=\r\n") || result.contains("INTERNAL=\n") || result.contains("INTERNAL=") && !result.contains("must-not-leak"), "Plinth internal variables are removed: {result}");
    assert!(!result.contains("must-not-leak"), "{result}");
    rig.app.chats.close(Leaving::Quit).await;
}

#[test]
fn extension_shell_tool_asks_for_full_input_and_returns_host_output_without_local_execution() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let ext = dir.path().join("ext.js");
    std::fs::write(&ext, super::super::pi::PI_EXTENSION_JS).unwrap();
    let spec = shell::resolve_shell();
    std::fs::write(dir.path().join("plinth-pi-gate.json"), serde_json::to_string(&json!({
        "enabled": [shell::tool_name(), "read", "ls", "write", "edit"],
        "workspace": ws,
        "shell": spec.gate_json(),
    })).unwrap()).unwrap();
    let harness = dir.path().join("harness-shell.mjs");
    std::fs::write(
        &harness,
        r#"
import { pathToFileURL } from "node:url";
const [,, extPath, ws] = process.argv;
const mod = await import(pathToFileURL(extPath).href);
const handlers = {};
const registered = [];
const tools = [];
mod.default({ on(name, fn) { (handlers[name] ||= []).push(fn); }, registerTool(t) { registered.push({ name: t.name, description: t.description, parameters: t.parameters }); tools.push(t); } });
let answer = true;
let confirms = [];
let inputs = [];
let notifies = [];
const ctx = {
  cwd: ws,
  ui: {
    confirm: async (title, message) => { confirms.push({ title, message: JSON.parse(message) }); return answer; },
    input: async (title, placeholder) => { inputs.push({ title, placeholder }); return JSON.stringify({ text: "中文输出\n\n[exit code: 0]", is_error: false, details: { plinthShell: { exit_code: 0, timed_out: false, kept_lines: 1 } } }); },
    notify: (message) => notifies.push(JSON.parse(message)),
  },
  getSystemPromptOptions: () => ({}),
};
const call = await handlers.tool_call[0]({ toolName: registered.find((r) => r.name !== "write" && r.name !== "edit").name, toolCallId: "call-shell", input: { command: "Write-Output 中文", timeout: 30 } }, ctx);
const shellTool = tools.find((t) => t.name !== "write" && t.name !== "edit");
const result = await shellTool.execute("call-shell", { command: "Write-Output 中文", timeout: 30 }, undefined, undefined, ctx);
answer = false;
const remoteRead = await handlers.tool_call[0]({ toolName: "read", toolCallId: "call-read-remote", input: { path: "//server/share/secret.txt" } }, ctx);
const long = await handlers.tool_result[0]({ toolName: shellTool.name, toolCallId: "call-shell", content: [{ type: "text", text: "x".repeat(60 * 1024) }] });
const shortToolResult = await handlers.tool_result[0]({ toolName: "read", toolCallId: "call-read", content: [{ type: "text", text: "x".repeat(60 * 1024) }] });
console.log(JSON.stringify({ registered, call: call ?? null, confirms, inputs, result, remoteRead: remoteRead ?? null, long: long ?? null, shortToolResult: shortToolResult ?? null }));
"#,
    )
    .unwrap();
    let got = node(&harness, &[ext.to_str().unwrap(), ws.to_str().unwrap()]);
    let reg = got["registered"].as_array().unwrap().iter().find(|r| r["name"].as_str() == Some(shell::tool_name())).expect("shell tool registered");
    assert!(reg["name"].as_str().unwrap() == shell::tool_name());
    assert!(reg["description"].as_str().unwrap().contains("default 120") && reg["description"].as_str().unwrap().contains("background processes"));
    assert!(reg["parameters"]["required"].as_array().unwrap().iter().any(|v| v == "command"));
    assert!(got["call"].is_null(), "allowed shell call proceeds: {got}");
    assert_eq!(got["confirms"].as_array().unwrap().len(), 2);
    let payload = &got["confirms"][0]["message"];
    assert_eq!(payload["kind"], "tool-confirm");
    assert_eq!(payload["input"], json!({ "command": "Write-Output 中文", "timeout": 30 }));
    assert_eq!(payload["canRemember"], false);
    assert_eq!(payload["cwd"], json!(ws.to_string_lossy()));
    assert_eq!(got["remoteRead"]["block"], true, "remote read is blocked without probing: {got}");
    assert_eq!(got["confirms"][1]["message"]["remote"], true, "remote/device read is marked in the confirm payload: {}", got["confirms"][1]);
    assert_eq!(got["inputs"].as_array().unwrap().len(), 1);
    assert_eq!(got["inputs"][0]["title"], "plinth:shell-run");
    let run = serde_json::from_str::<Value>(got["inputs"][0]["placeholder"].as_str().unwrap()).unwrap();
    assert_eq!(run["toolCallId"], "call-shell");
    assert_eq!(run["command"], "Write-Output 中文");
    assert_eq!(run["timeout"], 30);
    assert_eq!(got["result"]["content"][0]["text"], "中文输出\n\n[exit code: 0]");
    assert_eq!(got["result"]["details"]["plinthShell"]["exit_code"], 0);
    assert_eq!(got["result"]["isError"], false);
    assert!(got["long"].is_null(), "shell result is not truncated again by the 20 KB head hook");
    assert!(got["shortToolResult"].is_object(), "other tools still get the head truncation");
}

#[test]
fn extension_blocks_shell_when_registration_failed_or_read_only() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let ext = dir.path().join("ext.js");
    std::fs::write(&ext, super::super::pi::PI_EXTENSION_JS).unwrap();
    let spec = shell::resolve_shell();
    let harness = dir.path().join("harness-shell-block.mjs");
    std::fs::write(
        &harness,
        r#"
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";
const [,, extPath, configPath] = process.argv;
const mod = await import(pathToFileURL(extPath).href);
const handlers = {};
mod.default({ on(name, fn) { (handlers[name] ||= []).push(fn); }, registerTool() { throw new Error("synthetic shell registration failure"); } });
let confirms = 0;
const ctx = { cwd: ".", ui: { confirm: async () => { confirms++; return true; }, notify: () => {} }, getSystemPromptOptions: () => ({}) };
const name = JSON.parse(fs.readFileSync(configPath, "utf8")).shell.name;
const r = await handlers.tool_call[0]({ toolName: name, toolCallId: "c", input: { command: "echo hi" } }, ctx);
console.log(JSON.stringify({ result: r, confirms }));
"#,
    )
    .unwrap();
    let cfg = dir.path().join("plinth-pi-gate.json");
    std::fs::write(&cfg, serde_json::to_string(&json!({
        "enabled": [shell::tool_name(), "read", "ls", "write", "edit"],
        "workspace": ws,
        "shell": spec.gate_json(),
    })).unwrap()).unwrap();
    let got = node(&harness, &[ext.to_str().unwrap(), cfg.to_str().unwrap()]);
    assert_eq!(got["result"]["block"], true, "{got}");
    assert_eq!(got["result"]["terminate"], true, "{got}");
    assert_eq!(got["confirms"], 0, "a shell whose override failed is never offered for confirmation: {got}");
    assert!(got["result"]["reason"].as_str().unwrap().contains("could not be registered"), "{got}");

    // Read-only: shell not enabled, blocked without a confirmation.
    std::fs::write(dir.path().join("plinth-pi-gate.json"), serde_json::to_string(&json!({
        "enabled": ["read", "ls"], "workspace": ws, "shell": spec.gate_json(),
    })).unwrap()).unwrap();
    let ro_harness = dir.path().join("harness-shell-ro.mjs");
    std::fs::write(
        &ro_harness,
        r#"
import { pathToFileURL } from "node:url";
const [,, extPath, name] = process.argv;
const mod = await import(pathToFileURL(extPath).href);
const handlers = {};
mod.default({ on(name, fn) { (handlers[name] ||= []).push(fn); }, registerTool() {} });
let confirms = 0;
const ctx = { cwd: ".", ui: { confirm: async () => { confirms++; return true; }, notify: () => {} }, getSystemPromptOptions: () => ({}) };
const r = await handlers.tool_call[0]({ toolName: name, toolCallId: "c", input: { command: "echo hi" } }, ctx);
console.log(JSON.stringify({ result: r ?? null, confirms }));
"#,
    )
    .unwrap();
    let ro = node(&ro_harness, &[ext.to_str().unwrap(), shell::tool_name()]);
    assert_eq!(ro["result"]["block"], true, "{ro}");
    assert_eq!(ro["confirms"], 0, "{ro}");
}

#[test]
fn shell_module_unit_helpers_cover_defaults_and_limits() {
    assert_eq!(shell::DEFAULT_TIMEOUT_SECS, 120);
    assert_eq!(shell::MAX_TIMEOUT_SECS, 600);
    assert_eq!(shell::RUN_TITLE, "plinth:shell-run");
}
