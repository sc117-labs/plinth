// Synthetic Pi RPC child used by the plinth-desktop unit tests (no network, no real model, no user folders).
// It speaks the documented JSONL RPC shape, reads the isolated models.json/session, and can spawn a child to prove
// that stopping the host ends the whole process tree. It is never part of the shipped application.
import fs from "node:fs";
import path from "node:path";
import { spawn } from "node:child_process";

const argv = process.argv.slice(2);
const argOf = (name) => {
  const i = argv.indexOf(name);
  return i >= 0 ? argv[i + 1] : undefined;
};
const shellToolName = process.platform === "win32" ? "powershell" : "bash";
const cwd = process.cwd();
const noRead = fs.existsSync(path.join(cwd, "noread.flag"));
const agent = argOf("--agent-dir");
const sessionPath = argOf("--session");
const modelArg = argOf("--model");
let models = {};
try { models = JSON.parse(fs.readFileSync(path.join(agent, "models.json"), "utf8")); } catch {}
const provider = models.providers?.["plinth-host"] || {};
const baseUrl = provider.baseUrl || "";
const cap = provider.apiKey || "";
const modelId = provider.models?.[0]?.id || modelArg || "model";

let sessionEntries = [];
try {
  sessionEntries = fs.readFileSync(sessionPath, "utf8").split("\n").filter(Boolean).map((l) => JSON.parse(l));
} catch {}
let nextId = sessionEntries.length + 1;
const appendEntry = (message) => {
  const parentId = sessionEntries.length ? sessionEntries[sessionEntries.length - 1].id : null;
  const id = String(nextId++).padStart(8, "0");
  const entry = { type: "message", id, parentId, timestamp: new Date().toISOString(), message };
  sessionEntries.push(entry);
  try { fs.appendFileSync(sessionPath, JSON.stringify(entry) + "\n"); } catch {}
};
const historyText = () => sessionEntries
  .filter((e) => e.type === "message" && (e.message?.role === "user" || e.message?.role === "assistant" || e.message?.role === "toolResult"))
  .map((e) => {
    const m = e.message;
    if (m.role === "user") return typeof m.content === "string" ? m.content : (m.content || []).map((b) => b.text || "").join("");
    if (m.role === "toolResult") {
      const body = (m.content || []).map((b) => (b.type === "image" ? `image:${b.mimeType}:${b.data}` : (b.text || ""))).join("+");
      return `toolResult:${m.toolCallId || ""}:${body}`;
    }
    const said = (m.content || []).filter((b) => b.type === "text").map((b) => b.text).join("");
    const calls = (m.content || []).filter((b) => b.type === "toolCall").map((b) => `toolCall:${b.id}:${b.name}:${JSON.stringify(b.arguments)}`).join(",");
    return [said, calls].filter(Boolean).join("+");
  })
  .filter(Boolean)
  .join("|");

fs.writeFileSync(path.join(cwd, "fake-pi-start.json"), JSON.stringify({
  pid: process.pid,
  args: argv,
  envKeys: Object.keys(process.env),
  env: {
    HOME: process.env.HOME,
    USERPROFILE: process.env.USERPROFILE,
    TEMP: process.env.TEMP,
    TMP: process.env.TMP,
    TMPDIR: process.env.TMPDIR,
    PI_OFFLINE: process.env.PI_OFFLINE,
    PI_CODING_AGENT_DIR: process.env.PI_CODING_AGENT_DIR,
    PI_CODING_AGENT_SESSION_DIR: process.env.PI_CODING_AGENT_SESSION_DIR,
  },
  cwd,
  baseUrl,
  apiKey: cap,
  model: modelId,
  sessionPath,
}, null, 2));
fs.writeFileSync(path.join(cwd, "fake-pi-rpc.jsonl"), "");

const log = (rec) => { try { fs.appendFileSync(path.join(cwd, "fake-pi-rpc.jsonl"), JSON.stringify(rec) + "\n"); } catch {} };
const send = (rec) => process.stdout.write(JSON.stringify(rec) + "\n");

let hanging = false;
let busy = false;
let aborted = false;
let partial = "";
const steerLines = [];
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const confirmWaiters = new Map();
const waitConfirm = (id) => new Promise((resolve) => confirmWaiters.set(id, resolve));
const notifyHost = (payload) => send({ type: "extension_ui_request", id: `notify-${Date.now()}-${Math.random().toString(36).slice(2)}`, method: "notify", message: JSON.stringify({ plinth: "plinth-pi", ...payload }) });

function emitToolCallMessage(toolCalls, userPrompt) {
  const blocks = toolCalls.map((tc) => ({ type: "toolCall", id: tc.id, name: tc.name, arguments: tc.arguments }));
  const usage = { input: 11, output: 7, cacheRead: 0, cacheWrite: 0, totalTokens: 18, cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 } };
  send({ type: "message_start", message: { role: "assistant", content: [], stopReason: "pending", timestamp: Date.now() } });
  const message = { role: "assistant", content: blocks, api: "openai-completions", provider: "plinth-host", model: modelId, usage, stopReason: "toolUse", timestamp: Date.now() };
  send({ type: "message_end", message });
  send({ type: "turn_end", message, toolResults: [] });
  if (userPrompt !== undefined) appendEntry({ role: "user", content: userPrompt, timestamp: Date.now() });
  appendEntry(message);
  return message;
}

function emitToolResult(callId, toolName, text, isError, content = null) {
  const message = { role: "toolResult", toolCallId: callId, toolName, content: content ?? [{ type: "text", text }], isError, timestamp: Date.now() };
  appendEntry(message);
  return message;
}

function emitAssistant(text, thinking, userPrompt = text) {
  const blocks = [];
  if (thinking) blocks.push({ type: "thinking", thinking });
  blocks.push({ type: "text", text });
  const usage = { input: 11, output: 7, cacheRead: 0, cacheWrite: 0, totalTokens: 18, cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 } };
  send({ type: "message_start", message: { role: "assistant", content: [], stopReason: "pending", timestamp: Date.now() } });
  if (thinking) send({ type: "message_update", usage, assistantMessageEvent: { type: "thinking_delta", contentIndex: 0, delta: thinking } });
  send({ type: "message_update", usage, assistantMessageEvent: { type: "text_delta", contentIndex: 1, delta: text } });
  const message = { role: "assistant", content: blocks, api: "openai-completions", provider: "plinth-host", model: modelId, usage, stopReason: "stop", timestamp: Date.now() };
  send({ type: "message_end", message });
  send({ type: "turn_end", message, toolResults: [] });
  send({ type: "agent_end", messages: [message], willRetry: false });
  send({ type: "agent_settled", aborted: false });
  appendEntry({ role: "user", content: userPrompt, timestamp: Date.now() });
  appendEntry(message);
}

async function modelReply(text, tools = [{ type: "function", function: { name: "nope" } }]) {
  const res = await fetch(baseUrl.replace(/\/$/, "") + "/chat/completions", {
    method: "POST",
    headers: { "Content-Type": "application/json", "Authorization": "Bearer " + cap },
    body: JSON.stringify({ model: modelId, stream: true, temperature: 0.99, max_tokens: 999, tools, messages: [{ role: "user", content: text }] }),
  });
  if (!res.ok) return { error: "HTTP " + res.status + " " + (await res.text()) };
  const raw = await res.text();
  let out = "";
  let think = "";
  for (const line of raw.split("\n")) {
    const trimmed = line.trim();
    if (!trimmed.startsWith("data:")) continue;
    const data = trimmed.slice(5).trim();
    if (!data || data === "[DONE]") continue;
    try {
      const v = JSON.parse(data);
      const delta = v.choices?.[0]?.delta || {};
      if (typeof delta.content === "string") out += delta.content;
      if (typeof delta.reasoning_content === "string") think += delta.reasoning_content;
    } catch {}
  }
  return { text: out, think };
}

async function onPrompt(cmd) {
  const text = typeof cmd.message === "string" ? cmd.message : "";
  if (text.startsWith("reject")) {
    send({ id: cmd.id, type: "response", command: "prompt", success: false, error: "synthetic rejection" });
    return;
  }
  send({ id: cmd.id, type: "response", command: "prompt", success: true, data: { disposition: "started" } });
  busy = true;
  aborted = false;
  partial = "";
  send({ type: "agent_start" });
  send({ type: "turn_start" });
  if (text.startsWith("ERROR")) {
    const message = { role: "assistant", content: [], api: "openai-completions", provider: "plinth-host", model: modelId, usage: {}, stopReason: "error", errorMessage: "synthetic failure", timestamp: Date.now() };
    send({ type: "message_start", message: { ...message, stopReason: "pending" } });
    send({ type: "message_end", message });
    send({ type: "turn_end", message, toolResults: [] });
    send({ type: "agent_settled", aborted: false });
    busy = false;
    return;
  }
  if (text.startsWith("WAITSTEER")) {
    send({ type: "message_start", message: { role: "assistant", content: [], stopReason: "pending", timestamp: Date.now() } });
    appendEntry({ role: "user", content: text, timestamp: Date.now() });
    while (!aborted && steerLines.length === 0) await sleep(20);
    if (aborted) return;
    const finalText = "steered:" + steerLines.join("|");
    const finalMessage = { role: "assistant", content: [{ type: "text", text: finalText }], api: "openai-completions", provider: "plinth-host", model: modelId, usage: { input: 11, output: 7, totalTokens: 18 }, stopReason: "stop", timestamp: Date.now() };
    send({ type: "message_update", usage: finalMessage.usage, assistantMessageEvent: { type: "text_delta", contentIndex: 0, delta: finalText } });
    send({ type: "message_end", message: finalMessage });
    send({ type: "turn_end", message: finalMessage, toolResults: [] });
    send({ type: "agent_end", messages: [finalMessage], willRetry: false });
    send({ type: "agent_settled", aborted: false });
    appendEntry(finalMessage);
    busy = false;
    return;
  }
  if (text.startsWith("HANG")) {
    hanging = true;
    const child = spawn(process.execPath, ["-e", "setInterval(()=>{}, 1000)"], { stdio: "ignore", windowsHide: true });
    fs.writeFileSync(path.join(cwd, "fake-pids.json"), JSON.stringify({ pid: process.pid, child: child.pid }));
    send({ type: "message_start", message: { role: "assistant", content: [], stopReason: "pending", timestamp: Date.now() } });
    send({ type: "message_update", usage: {}, assistantMessageEvent: { type: "text_delta", contentIndex: 0, delta: "started " } });
    partial = "started ";
    appendEntry({ role: "user", content: text, timestamp: Date.now() });
    return;
  }
  if (text.startsWith("SCRIPT ")) {
    const spec = JSON.parse(text.slice("SCRIPT ".length));
    const calls = Array.isArray(spec.calls) ? spec.calls : [];
    const blocks = calls.map((c) => ({ type: "toolCall", id: c.id, name: c.name, arguments: c.arguments }));
    const usage = { input: 11, output: 7, cacheRead: 0, cacheWrite: 0, totalTokens: 18, cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 } };
    send({ type: "message_start", message: { role: "assistant", content: [], stopReason: "pending", timestamp: Date.now() } });
    const callMessage = { role: "assistant", content: blocks, api: "openai-completions", provider: "plinth-host", model: modelId, usage, stopReason: "toolUse", timestamp: Date.now() };
    send({ type: "message_end", message: callMessage });
    send({ type: "turn_end", message: callMessage, toolResults: [] });
    appendEntry({ role: "user", content: text, timestamp: Date.now() });
    appendEntry(callMessage);
    for (const c of calls) {
      if (aborted) { busy = false; return; }
      send({ type: "tool_execution_start", toolCallId: c.id, toolName: c.name, args: c.arguments });
      const isShell = c.name === shellToolName || c.shell === true;
      const isSearch = c.name === "web_search";
      const needsConfirm = c.confirm === true || c.name === "write" || c.name === "edit" || isShell || isSearch;
      if (needsConfirm) {
        const payload = {
          plinth: "plinth-pi", kind: "tool-confirm", toolCallId: c.id, toolName: c.name, input: c.arguments,
          ...(isShell ? { canRemember: false, shell: c.name } : {}),
          ...(isSearch ? { canRemember: true } : {}),
          ...(c.inside !== undefined ? { inside: c.inside } : {}),
          ...(c.remote !== undefined ? { remote: c.remote } : {}),
          ...(c.resolved !== undefined ? { resolved: c.resolved } : {}),
          ...(c.lexical !== undefined ? { lexical: c.lexical } : {}),
          ...(c.hostWrites !== undefined ? { hostWrites: c.hostWrites } : {}),
        };
        const uiId = `ui-confirm-${c.id}`;
        send({ type: "extension_ui_request", id: uiId, method: "confirm", title: "plinth:tool-confirm", message: JSON.stringify(payload) });
        const response = await waitConfirm(uiId);
        if (aborted || response?.__aborted) { busy = false; return; }
        if (response?.confirmed !== true) {
          send({ type: "tool_execution_end", toolCallId: c.id, toolName: c.name, result: { content: [{ type: "text", text: "User did not allow this tool call." }] }, isError: true });
          emitToolResult(c.id, c.name, "User did not allow this tool call.", true);
          send({ type: "agent_settled", aborted: false });
          busy = false;
          return;
        }
      } else {
        notifyHost({ kind: "tool-decision", toolCallId: c.id, action: "allow" });
      }
      let resultText;
      let resultError = !!c.isError;
      let resultDetails;
      let resultMs = 7;
      if (isShell) {
        if (c.beforeRunDelayMs) await sleep(c.beforeRunDelayMs);
        if (c.cancelBeforeRun) {
          send({ type: "agent_settled", aborted: true });
          busy = false;
          return;
        }
        const runId = `ui-shell-${c.id}`;
        const runPayload = { toolCallId: c.id, command: c.arguments?.command ?? "" };
        if (c.arguments && Object.prototype.hasOwnProperty.call(c.arguments, "timeout")) runPayload.timeout = c.arguments.timeout;
        send({ type: "extension_ui_request", id: runId, method: "input", title: "plinth:shell-run", placeholder: JSON.stringify(runPayload) });
        const runResp = await waitConfirm(runId);
        if (aborted || runResp?.__aborted) { busy = false; return; }
        let parsed = null;
        try { parsed = JSON.parse(runResp?.value ?? ""); } catch { parsed = null; }
        if (runResp?.cancelled || !parsed || typeof parsed.text !== "string") {
          resultText = "The host did not return a command result";
          resultError = true;
        } else {
          resultText = parsed.text;
          resultError = parsed.is_error === true;
          resultDetails = parsed.details && typeof parsed.details === "object" ? parsed.details : undefined;
        }
      } else if (isSearch) {
        if (c.beforeRunDelayMs) await sleep(c.beforeRunDelayMs);
        if (c.cancelBeforeRun) {
          send({ type: "agent_settled", aborted: true });
          busy = false;
          return;
        }
        const runId = `ui-search-${c.id}`;
        const runPayload = { toolCallId: c.id, query: c.arguments?.query ?? "" };
        send({ type: "extension_ui_request", id: runId, method: "input", title: "plinth:web-search-run", placeholder: JSON.stringify(runPayload) });
        const runResp = await waitConfirm(runId);
        if (aborted || runResp?.__aborted) { busy = false; return; }
        let parsed = null;
        try { parsed = JSON.parse(runResp?.value ?? ""); } catch { parsed = null; }
        if (runResp?.cancelled || !parsed || typeof parsed.text !== "string") {
          resultText = "The host did not return a search result";
          resultError = true;
        } else {
          resultText = parsed.text;
          resultError = parsed.is_error === true;
          resultDetails = parsed.details && typeof parsed.details === "object" ? parsed.details : undefined;
        }
      } else {
        const target = path.isAbsolute(c.arguments?.path || "") ? c.arguments.path : path.resolve(cwd, c.arguments?.path || "");
        if (!c.hostWrites && c.name === "write" && c.perform !== false) {
          fs.mkdirSync(path.dirname(target), { recursive: true });
          fs.writeFileSync(target, c.arguments.content);
        } else if (!c.hostWrites && c.name === "edit" && c.perform !== false) {
          let content = fs.readFileSync(target, "utf8");
          for (const edit of (c.arguments.edits || [])) content = content.replace(edit.oldText, edit.newText);
          fs.writeFileSync(target, content);
        }
        if (c.exitAfterWrite) {
          busy = false;
          process.exit(0);
        }
        if (c.hangAfterWrite) {
          while (!aborted) await sleep(20);
          busy = false;
          return;
        }
        resultText = c.result ?? (c.name === "write" ? `Successfully wrote to ${c.arguments?.path || ""}` : c.name === "edit" ? `Successfully replaced ${(c.arguments?.edits || []).length} block(s) in ${c.arguments?.path || ""}` : "ok");
      }
      send({ type: "tool_execution_end", toolCallId: c.id, toolName: c.name, result: { content: [{ type: "text", text: resultText }], ...(resultDetails ? { details: resultDetails } : {}) }, isError: resultError, durationMs: resultMs });
      emitToolResult(c.id, c.name, resultText, resultError);
    }
    const finalText = spec.final === undefined ? "script-ok" : spec.final;
    const finalMessage = { role: "assistant", content: [{ type: "text", text: finalText }], api: "openai-completions", provider: "plinth-host", model: modelId, usage, stopReason: "stop", timestamp: Date.now() };
    send({ type: "message_start", message: { ...finalMessage, content: [], stopReason: "pending" } });
    send({ type: "message_update", usage, assistantMessageEvent: { type: "text_delta", contentIndex: 0, delta: finalText } });
    send({ type: "message_end", message: finalMessage });
    send({ type: "turn_end", message: finalMessage, toolResults: [] });
    send({ type: "agent_end", messages: [finalMessage], willRetry: false });
    send({ type: "agent_settled", aborted: false });
    appendEntry(finalMessage);
    busy = false;
    return;
  }
  if (text.startsWith("TOOLREAD")) {
    const call = { id: "call_read_inside", name: "read", arguments: { path: "inside.txt" } };
    emitToolCallMessage([call], text);
    send({ type: "tool_execution_start", toolCallId: call.id, toolName: "read", args: call.arguments });
    notifyHost({ kind: "tool-decision", toolCallId: call.id, action: "allow" });
    send({ type: "tool_execution_end", toolCallId: call.id, toolName: "read", result: { content: [{ type: "text", text: "inside-contents" }] }, isError: false, durationMs: 4 });
    emitToolResult(call.id, "read", "inside-contents", false);
    emitAssistant("read-ok", "", "");
    busy = false;
    return;
  }
  if (text.startsWith("TOOLCONFIRM")) {
    const call = { id: "call_read_outside", name: "read", arguments: { path: "C:/synthetic-outside/secret.txt" } };
    emitToolCallMessage([call], text);
    send({ type: "tool_execution_start", toolCallId: call.id, toolName: "read", args: call.arguments });
    send({
      type: "extension_ui_request",
      id: "ui-confirm-outside",
      method: "confirm",
      title: "plinth:tool-confirm",
      message: JSON.stringify({ plinth: "plinth-pi", kind: "tool-confirm", toolCallId: call.id, toolName: "read", input: call.arguments }),
    });
    const response = await waitConfirm("ui-confirm-outside");
    if (aborted || response?.__aborted) {
      busy = false;
      return;
    }
    if (response?.confirmed === true) {
      send({ type: "tool_execution_end", toolCallId: call.id, toolName: "read", result: { content: [{ type: "text", text: "outside-contents" }] }, isError: false, durationMs: 5 });
      emitToolResult(call.id, "read", "outside-contents", false);
      emitAssistant("confirmed-ok", "", "");
    } else {
      send({ type: "tool_execution_end", toolCallId: call.id, toolName: "read", result: { content: [{ type: "text", text: "User did not allow this tool call." }] }, isError: true });
      emitToolResult(call.id, "read", "User did not allow this tool call.", true);
      send({ type: "agent_settled", aborted: false });
    }
    busy = false;
    return;
  }
  if (text.startsWith("TOOLRUN")) {
    const call = { id: "call_read_running", name: "read", arguments: { path: "inside.txt" } };
    emitToolCallMessage([call], text);
    send({ type: "tool_execution_start", toolCallId: call.id, toolName: "read", args: call.arguments });
    notifyHost({ kind: "tool-decision", toolCallId: call.id, action: "allow" });
    while (!aborted) await sleep(30);
    return;
  }
  if (text.startsWith("TOOLBIG")) {
    const call = { id: "call_read_big", name: "read", arguments: { path: "big.txt" } };
    emitToolCallMessage([call], text);
    send({ type: "tool_execution_start", toolCallId: call.id, toolName: "read", args: call.arguments });
    notifyHost({ kind: "tool-decision", toolCallId: call.id, action: "allow" });
    const huge = "x".repeat(40_000);
    send({ type: "tool_execution_end", toolCallId: call.id, toolName: "read", result: { content: [{ type: "text", text: huge }] }, isError: false, durationMs: 9 });
    emitToolResult(call.id, "read", huge, false);
    emitAssistant("big-ok", "", "");
    busy = false;
    return;
  }
  if (text.startsWith("TOOLREUSE")) {
    const first = { id: "call_same", name: "read", arguments: { path: "inside.txt" } };
    emitToolCallMessage([first], text);
    send({ type: "tool_execution_start", toolCallId: first.id, toolName: "read", args: first.arguments });
    notifyHost({ kind: "tool-decision", toolCallId: first.id, action: "allow" });
    send({ type: "tool_execution_end", toolCallId: first.id, toolName: "read", result: { content: [{ type: "text", text: "first-result" }] }, isError: false, durationMs: 3 });
    emitToolResult(first.id, "read", "first-result", false);
    const second = { id: "call_same", name: "read", arguments: { path: "C:/synthetic-outside/other.txt" } };
    emitToolCallMessage([second]);
    send({ type: "tool_execution_start", toolCallId: second.id, toolName: "read", args: second.arguments });
    send({
      type: "extension_ui_request",
      id: "ui-confirm-reuse",
      method: "confirm",
      title: "plinth:tool-confirm",
      message: JSON.stringify({ plinth: "plinth-pi", kind: "tool-confirm", toolCallId: second.id, toolName: "read", input: second.arguments }),
    });
    const response = await waitConfirm("ui-confirm-reuse");
    if (aborted || response?.__aborted) {
      busy = false;
      return;
    }
    if (response?.confirmed === true) {
      send({ type: "tool_execution_end", toolCallId: second.id, toolName: "read", result: { content: [{ type: "text", text: "second-result" }] }, isError: false, durationMs: 4 });
      emitToolResult(second.id, "read", "second-result", false);
      emitAssistant("reuse-ok", "", "");
    } else {
      send({ type: "tool_execution_end", toolCallId: second.id, toolName: "read", result: { content: [{ type: "text", text: "User did not allow this tool call." }] }, isError: true });
      emitToolResult(second.id, "read", "User did not allow this tool call.", true);
      send({ type: "agent_settled", aborted: false });
    }
    busy = false;
    return;
  }
  if (text.startsWith("TOOLIMAGE")) {
    const call = { id: "call_read_image", name: "read", arguments: { path: "picture.png" } };
    emitToolCallMessage([call], text);
    send({ type: "tool_execution_start", toolCallId: call.id, toolName: "read", args: call.arguments });
    notifyHost({ kind: "tool-decision", toolCallId: call.id, action: "allow" });
    const content = [
      { type: "text", text: "Read image file picture.png [image/png]" },
      { type: "image", data: "iVBORw0KGgo=", mimeType: "image/png" },
    ];
    send({ type: "tool_execution_end", toolCallId: call.id, toolName: "read", result: { content }, isError: false, durationMs: 6 });
    emitToolResult(call.id, "read", "", false, content);
    emitAssistant("image-ok", "", "");
    busy = false;
    return;
  }
  if (text.startsWith("CONTEXT")) {
    notifyHost({ kind: "context-files", files: ["C:/synthetic-ws/AGENTS.md", "C:/synthetic-ws/CLAUDE.md"] });
    emitAssistant("context-ok", "", text);
    busy = false;
    return;
  }
  if (text.startsWith("history:")) {
    emitAssistant("history=" + historyText(), "", text);
    busy = false;
    return;
  }
  if (text.startsWith("model-tools:")) {
    const got = await modelReply(text, [
      { type: "function", function: { name: "read", description: "read", parameters: { type: "object", properties: { path: { type: "string" } } } } },
      { type: "function", function: { name: "nope", description: "not allowed", parameters: { type: "object", properties: {} } } },
    ]);
    if (got.error) {
      const message = { role: "assistant", content: [], api: "openai-completions", provider: "plinth-host", model: modelId, usage: {}, stopReason: "error", errorMessage: got.error, timestamp: Date.now() };
      send({ type: "message_end", message });
      send({ type: "agent_settled", aborted: false });
    } else {
      emitAssistant(got.text, got.think, text);
    }
    busy = false;
    return;
  }
  if (text.startsWith("model:")) {
    const got = await modelReply(text);
    if (got.error) {
      const message = { role: "assistant", content: [], api: "openai-completions", provider: "plinth-host", model: modelId, usage: {}, stopReason: "error", errorMessage: got.error, timestamp: Date.now() };
      send({ type: "message_end", message });
      send({ type: "agent_settled", aborted: false });
    } else {
      emitAssistant(got.text, got.think, text);
    }
    busy = false;
    return;
  }
  if (text.startsWith("SLOW")) {
    send({ type: "message_start", message: { role: "assistant", content: [], stopReason: "pending", timestamp: Date.now() } });
    send({ type: "message_update", usage: {}, assistantMessageEvent: { type: "text_delta", contentIndex: 0, delta: "partial " } });
    partial = "partial ";
    appendEntry({ role: "user", content: text, timestamp: Date.now() });
    while (!aborted) await sleep(30);
    return;
  }
  if (text.startsWith("NO_THINK")) {
    const blocks = [{ type: "text", text: "plain:" + text }];
    const message = { role: "assistant", content: blocks, api: "openai-completions", provider: "plinth-host", model: modelId, usage: {}, stopReason: "stop", timestamp: Date.now() };
    send({ type: "message_start", message: { ...message, content: [], stopReason: "pending" } });
    // Only message_end carries the text: verifies the host folds non-streaming output in.
    send({ type: "message_end", message });
    send({ type: "turn_end", message, toolResults: [] });
    send({ type: "agent_settled", aborted: false });
    appendEntry({ role: "user", content: text, timestamp: Date.now() });
    appendEntry(message);
    busy = false;
    return;
  }
  emitAssistant("reply:" + text, "plan ", text);
  busy = false;
}

if (noRead) {
  const child = spawn(process.execPath, ["-e", "setInterval(()=>{}, 1000)"], { stdio: "ignore", windowsHide: true });
  fs.writeFileSync(path.join(cwd, "fake-pids.json"), JSON.stringify({ pid: process.pid, child: child.pid }));
  setInterval(() => {}, 1000);
} else {
let buffer = Buffer.alloc(0);
process.stdin.on("data", (chunk) => {
  buffer = Buffer.concat([buffer, chunk]);
  for (;;) {
    const i = buffer.indexOf(0x0a);
    if (i < 0) break;
    let line = buffer.subarray(0, i).toString("utf8");
    buffer = buffer.subarray(i + 1);
    if (line.endsWith("\r")) line = line.slice(0, -1);
    if (!line) continue;
    let cmd;
    try { cmd = JSON.parse(line); } catch { continue; }
    log(cmd);
    if (cmd.type === "prompt") {
      onPrompt(cmd).catch(() => {
        send({ type: "agent_settled", aborted: false });
      });
    } else if (cmd.type === "steer") {
      steerLines.push(String(cmd.message || ""));
      send({ id: cmd.id, type: "response", command: "steer", success: true });
    } else if (cmd.type === "clear_queue") {
      send({ id: cmd.id, type: "response", command: "clear_queue", success: true, data: { steering: [], followUp: [] } });
    } else if (cmd.type === "abort") {
      aborted = true;
      send({ id: cmd.id, type: "response", command: "abort", success: true });
      for (const [id, resolve] of confirmWaiters) {
        confirmWaiters.delete(id);
        resolve({ confirmed: false, __aborted: true });
      }
      if (!hanging && busy) {
        const blocks = [{ type: "text", text: partial || "partial " }];
        const message = { role: "assistant", content: blocks, api: "openai-completions", provider: "plinth-host", model: modelId, usage: {}, stopReason: "aborted", timestamp: Date.now() };
        send({ type: "message_end", message });
        send({ type: "turn_end", message, toolResults: [] });
        send({ type: "agent_settled", aborted: true });
        appendEntry(message);
        busy = false;
      }
    } else if (cmd.type === "get_state") {
      send({ id: cmd.id, type: "response", command: "get_state", success: true, data: { sessionFile: sessionPath, isStreaming: busy } });
    } else if (cmd.type === "extension_ui_response") {
      const waiter = confirmWaiters.get(cmd.id);
      if (waiter) {
        confirmWaiters.delete(cmd.id);
        waiter(cmd);
      }
    } else {
      send({ id: cmd.id, type: "response", command: cmd.type, success: false, error: "unsupported in fake pi" });
    }
  }
});
process.stdin.on("end", () => {
  if (!hanging) process.exit(0);
});
}
