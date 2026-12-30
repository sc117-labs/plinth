// Plinth's Pi extension: a tool_call confirmation gate, result truncation and project-context reporting.
// It is embedded in Plinth and written into the isolated agent directory before Pi starts; the enabled tools are the
// built-in read/ls and, in each-ask mode, write/edit. Paths are checked by their resolved real location, so symlinks and
// junctions that leave the working folder are asked about for writes and edits (and for outside reads). Every write/edit
// always asks the host, even inside the working folder, so the host can save the original before it runs. UNC/device
// paths are refused for write/edit without probing anything; for read/ls they are always confirmed with `remote: true`
// and never remembered by the host. Path resolution never probes a UNC/device target before the dialog. This is a
// confirmation gate, not an OS boundary.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const CONFIG_FILE = "plinth-pi-gate.json";
const NOTIFY_KIND = "plinth-pi";
const MAX_RESULT_BYTES = 20 * 1024;
const MAX_RESULT_LINES = 2000;
const MAX_TOOL_NAME_CHARS = 120;

function readConfig() {
  try {
    const here = path.dirname(fileURLToPath(import.meta.url));
    const parsed = JSON.parse(fs.readFileSync(path.join(here, CONFIG_FILE), "utf8"));
    const shellRaw = parsed.shell && typeof parsed.shell === "object" && !Array.isArray(parsed.shell) ? parsed.shell : null;
    const shellName = shellRaw && typeof shellRaw.name === "string" && /^(powershell|bash)$/.test(shellRaw.name) ? shellRaw.name : null;
    const enabled = Array.isArray(parsed.enabled)
      ? parsed.enabled.filter((n) => n === "read" || n === "ls" || n === "write" || n === "edit" || n === "web_search" || (shellName !== null && n === shellName))
      : [];
    let shell = null;
    if (shellName !== null && shellRaw) {
      const display = typeof shellRaw.display === "string" ? shellRaw.display.slice(0, 160) : shellName;
      const description = typeof shellRaw.description === "string" ? shellRaw.description.slice(0, 4000) : `Run a command with ${shellName} in the conversation's working folder.`;
      shell = { name: shellName, kind: typeof shellRaw.kind === "string" ? shellRaw.kind.slice(0, 40) : shellName, display, description };
    }
    return { enabled, workspace: typeof parsed.workspace === "string" ? parsed.workspace : process.cwd(), shell };
  } catch {
    return { enabled: [], workspace: process.cwd(), shell: null };
  }
}

function notifyHost(ctx, payload) {
  try {
    ctx.ui.notify(JSON.stringify({ plinth: NOTIFY_KIND, ...payload }), "info");
  } catch {
    // A notification is only a report to the host; the gate decision does not depend on it.
  }
}

const UNICODE_SPACES = /[\u00A0\u2000-\u200A\u202F\u205F\u3000]/g;

function normalizePath(input) {
  let normalized = input;
  if (process.platform === "win32" && normalized.startsWith("/") && !normalized.startsWith("//") && !normalized.includes("\\")) {
    const m = normalized.match(/^\/(?:mnt\/|cygdrive\/)?([a-z])(?:\/(.*))?$/i);
    if (m) normalized = `${m[1].toUpperCase()}:\\${(m[2] ?? "").replaceAll("/", "\\")}`;
  }
  const home = os.homedir();
  if (normalized === "~") return home;
  if (normalized.startsWith("~/") || (process.platform === "win32" && normalized.startsWith("~\\"))) {
    return path.join(home, normalized.slice(2));
  }
  if (/^file:\/\//.test(normalized)) return fileURLToPath(normalized);
  return normalized;
}

function resolveToCwd(input, cwd) {
  const normalized = normalizePath(input);
  return path.isAbsolute(normalized) ? path.resolve(normalized) : path.resolve(cwd, normalized);
}

// Mirrors Pi's readCandidates() spellings, so the path checked here is the one the tool will open.
function variants(filePath) {
  const decomposed = filePath.normalize("NFD");
  return [
    filePath,
    filePath.replace(/ (AM|PM)\./gi, "\u202F$1."),
    decomposed,
    filePath.replace(/'/g, "\u2019"),
    decomposed.replace(/'/g, "\u2019"),
  ];
}

function forms(filePath) {
  return [...variants(filePath), ...variants(filePath.replace(UNICODE_SPACES, " "))];
}

function urlForms(href) {
  let url;
  let names;
  try {
    url = new URL(href);
    names = url.pathname.split("/").map((name) => forms(decodeURIComponent(name)));
  } catch {
    return [];
  }
  const changed = new Set();
  for (let form = 1; form < names[0].length; form += 1) {
    if (names.every((name) => name[form] === name[0])) continue;
    try {
      const varied = new URL(url);
      varied.pathname = names.map((name) => encodeURIComponent(name[form]).replace(/%3A/gi, ":")).join("/");
      changed.add(varied.href);
    } catch {
      // Ignore one spelling that cannot be represented as a URL.
    }
  }
  return [...changed];
}

function readCandidates(filePath, cwd) {
  const spellings = filePath.startsWith("file://") ? [filePath, ...urlForms(filePath)] : forms(filePath);
  const seen = new Map();
  for (const spelling of spellings) {
    let absolutePath;
    try {
      absolutePath = resolveToCwd(spelling, cwd);
    } catch {
      continue;
    }
    if (!seen.has(absolutePath)) seen.set(absolutePath, { spelling, absolutePath });
  }
  return [...seen.values()];
}

// Checks existence one component at a time with lstat only, never following the final component. Local intermediate
// links are followed by readlink so spelling fallback still finds an existing file; a UNC/device target is treated as
// present without touching it, so the link resolver can classify it as remote first.
function probeNoFollow(absolutePath, depth = 0) {
  if (depth >= 40 || isNetworkOrDevicePath(absolutePath) || isRemoteFileUrl(absolutePath)) return { ok: true };
  const base = path.parse(absolutePath).root;
  const rest = absolutePath.slice(base.length).split(path.sep).filter(Boolean);
  let current = base;
  for (let i = 0; i < rest.length; i += 1) {
    const next = path.join(current, rest[i]);
    if (isNetworkOrDevicePath(next) || isRemoteFileUrl(next)) return { ok: true };
    let st;
    try {
      st = fs.lstatSync(next);
    } catch (e) {
      return { ok: false, code: e && e.code };
    }
    if (st.isSymbolicLink()) {
      if (i === rest.length - 1) return { ok: true };
      let link;
      try {
        link = fs.readlinkSync(next);
      } catch {
        return { ok: true };
      }
      if (isNetworkOrDevicePath(link) || isRemoteFileUrl(link)) return { ok: true };
      const target = path.isAbsolute(link) ? path.resolve(link) : path.resolve(current, link);
      const remaining = rest.slice(i + 1);
      const joined = remaining.length ? path.resolve(target, ...remaining) : target;
      if (isNetworkOrDevicePath(joined) || isRemoteFileUrl(joined)) return { ok: true };
      return probeNoFollow(joined, depth + 1);
    }
    current = next;
  }
  return { ok: true };
}

function chosenCandidate(candidates) {
  for (const candidate of candidates) {
    const probe = probeNoFollow(candidate.absolutePath);
    if (probe.ok) return candidate;
    if (probe.code !== "ENOENT" && probe.code !== "ENOTDIR") return candidate;
  }
  return candidates[0] ?? null;
}

function isNetworkOrDevicePath(p) {
  return p.startsWith("\\\\") || p.startsWith("//");
}

function isRemoteFileUrl(p) {
  if (!/^file:\/\//i.test(p)) return false;
  try {
    const url = new URL(p);
    return !!url.host && url.host.toLowerCase() !== "localhost";
  } catch {
    return true;
  }
}

function realPathOf(candidatePath, depth = 0) {
  const absolute = path.resolve(candidatePath);
  try {
    return fs.realpathSync.native ? fs.realpathSync.native(absolute) : fs.realpathSync(absolute);
  } catch {
    // Missing paths still need their links resolved: walk up to the deepest existing parent, and resolve dangling links.
  }
  if (depth >= 40) return absolute;
  try {
    const st = fs.lstatSync(absolute);
    if (st.isSymbolicLink()) {
      const link = fs.readlinkSync(absolute);
      return realPathOf(path.resolve(path.dirname(absolute), link), depth + 1);
    }
  } catch {
    // The entry does not exist; its parent decides where it would be.
  }
  const parent = path.dirname(absolute);
  if (parent === absolute) return absolute;
  return path.join(realPathOf(parent, depth + 1), path.basename(absolute));
}

function insideAny(roots, p) {
  return roots.some((root) => isInside(root, p));
}

function networkInsideAny(roots, p) {
  if (process.platform === "win32") return insideAny(roots, p);
  return roots.some((root) => p === root || p.startsWith(root.endsWith(path.sep) ? root : root + path.sep));
}

/**
 * Resolves symlinks/junctions one path component at a time using lstat/readlink only, never realpath/open on a link
 * target. A UNC/device target is returned as remote without probing it; local links are followed component by
 * component (also outside the roots) so a later link to a UNC target is still found before anything opens it.
 */
function resolveLinksWithin(start, roots) {
  let abs = path.resolve(start);
  for (let depth = 0; depth < 80; depth += 1) {
    if (isRemoteFileUrl(abs) || (isNetworkOrDevicePath(abs) && !networkInsideAny(roots, abs))) {
      return { path: abs, remote: true };
    }
    const base = path.parse(abs).root;
    const rest = abs.slice(base.length).split(path.sep).filter(Boolean);
    let current = base;
    let redirect = null;
    for (let i = 0; i < rest.length; i += 1) {
      const next = path.join(current, rest[i]);
      if (isRemoteFileUrl(next) || (isNetworkOrDevicePath(next) && !networkInsideAny(roots, next))) {
        return { path: next, remote: true };
      }
      let st;
      try {
        st = fs.lstatSync(next);
      } catch {
        return { path: path.resolve(current, ...rest.slice(i)), remote: false };
      }
      if (st.isSymbolicLink()) {
        let link;
        try {
          link = fs.readlinkSync(next);
        } catch {
          return { path: next, remote: false };
        }
        if (isRemoteFileUrl(link) || (isNetworkOrDevicePath(link) && !networkInsideAny(roots, link))) {
          return { path: link, remote: true };
        }
        const target = path.isAbsolute(link) ? path.resolve(link) : path.resolve(current, link);
        const remaining = rest.slice(i + 1);
        const joined = remaining.length ? path.resolve(target, ...remaining) : target;
        if (isRemoteFileUrl(joined) || (isNetworkOrDevicePath(joined) && !networkInsideAny(roots, joined))) {
          return { path: joined, remote: true };
        }
        redirect = joined;
        break;
      }
      current = next;
    }
    if (redirect === null) return { path: path.resolve(current), remote: false };
    abs = redirect;
  }
  return { path: abs, remote: isRemoteFileUrl(abs) || (isNetworkOrDevicePath(abs) && !networkInsideAny(roots, abs)) };
}

function pathKey(p) {
  const resolved = path.resolve(p);
  return process.platform === "win32" ? resolved.toLowerCase() : resolved;
}

function isInside(root, target) {
  const r = pathKey(root);
  const t = pathKey(target);
  if (t === r) return true;
  const sep = path.sep;
  return t.startsWith(r.endsWith(sep) ? r : r + sep);
}

function truncateUtf8(text, maxBytes) {
  const bytes = Buffer.from(text, "utf8");
  if (bytes.length <= maxBytes) return text;
  let end = Math.max(0, maxBytes);
  while (end > 0 && (bytes[end] & 0xc0) === 0x80) end -= 1;
  return bytes.subarray(0, end).toString("utf8");
}

export default function plinthPiTools(pi) {
  const config = readConfig();
  const enabled = new Set(config.enabled);
  const workspacePath = path.resolve(config.workspace || process.cwd());
  const root = realPathOf(workspacePath);
  // Keep both canonical and configured spellings, so an 8.3 short ancestor or symlinked workspace still matches.
  const roots = [root, workspacePath];

  const block = (reason, terminate = true) => ({ block: true, reason, terminate });
  let writesOverridden = false;
  let shellRegistered = false;
  let searchRegistered = false;
  const shellTool = config.shell && enabled.has(config.shell.name) ? config.shell : null;
  const searchTool = enabled.has("web_search");

  pi.on("session_start", async (event, ctx) => reportContext(event, ctx));
  pi.on("before_agent_start", async (event, ctx) => reportContext(event, ctx));

  // The host snapshots and then performs the actual write/edit itself when the gate allows the call (hostWrites in the
  // confirm payload), after re-resolving the path and checking the opened file identity. These overrides keep Pi's
  // built-in tools from touching the file by pathname; their execute() only reports the result text.
  if (typeof pi.registerTool === "function") {
    let overrodeWrite = false;
    let overrodeEdit = false;
    const writeSchema = {
      type: "object",
      properties: {
        path: { type: "string", description: "Path to the file to write (relative or absolute)" },
        content: { type: "string", description: "Content to write to the file" },
      },
      required: ["path", "content"],
      additionalProperties: false,
    };
    const editSchema = {
      type: "object",
      properties: {
        path: { type: "string", description: "Path to the file to edit (relative or absolute)" },
        edits: {
          type: "array",
          items: {
            type: "object",
            properties: {
              oldText: { type: "string", description: "Exact text for one targeted replacement" },
              newText: { type: "string", description: "Replacement text for this targeted edit" },
            },
            required: ["oldText", "newText"],
            additionalProperties: false,
          },
        },
      },
      required: ["path", "edits"],
      additionalProperties: false,
    };
    try {
      pi.registerTool({
        name: "write",
        label: "write",
        description: "Write content to a file. Creates the file if it doesn't exist, overwrites if it does. Automatically creates parent directories.",
        parameters: writeSchema,
        async execute(_toolCallId, params) {
          return { content: [{ type: "text", text: `Successfully wrote to ${params?.path ?? ""}` }] };
        },
      });
      overrodeWrite = true;
    } catch {
      overrodeWrite = false;
    }
    try {
      pi.registerTool({
        name: "edit",
        label: "edit",
        description: "Edit a single file using exact text replacement. Every edits[].oldText must match a unique, non-overlapping region of the original file.",
        parameters: editSchema,
        async execute(_toolCallId, params) {
          let count = 0;
          if (Array.isArray(params?.edits)) count = params.edits.length;
          else if (typeof params?.edits === "string") {
            try {
              const parsed = JSON.parse(params.edits);
              count = Array.isArray(parsed) ? parsed.length : parsed ? 1 : 0;
            } catch {
              count = 0;
            }
          }
          return { content: [{ type: "text", text: `Successfully replaced ${count} block(s) in ${params?.path ?? ""}` }] };
        },
      });
      overrodeEdit = true;
    } catch {
      overrodeEdit = false;
    }
    // Only let the host perform the write when both built-in tools were really replaced; otherwise Pi's built-in tool
    // would also touch the file and the tool_call gate below blocks both write and edit.
    writesOverridden = overrodeWrite && overrodeEdit;
  }

  // The host runs commands, never this Pi process. This tool asks the host for confirmation and then asks the host
  // through the RPC input channel to execute the approved command and return its bounded result; execute() has no local
  // fallback. If registration fails, tool_call blocks the shell tool below.
  if (shellTool && typeof pi.registerTool === "function") {
    const shellSchema = {
      type: "object",
      properties: {
        command: { type: "string", description: "Complete shell command to run in the conversation working folder" },
        timeout: { type: "number", description: "Timeout in seconds (optional; default 120, maximum 600)" },
      },
      required: ["command"],
      additionalProperties: false,
    };
    try {
      pi.registerTool({
        name: shellTool.name,
        label: shellTool.display || shellTool.name,
        description: shellTool.description,
        parameters: shellSchema,
        async execute(toolCallId, params, _signal, _onUpdate, ctx) {
          const payload = {
            toolCallId: typeof toolCallId === "string" ? toolCallId : "",
            command: typeof params?.command === "string" ? params.command : "",
            ...(params?.timeout !== undefined ? { timeout: params.timeout } : {}),
          };
          let raw;
          try {
            raw = await ctx.ui.input("plinth:shell-run", JSON.stringify(payload));
          } catch {
            raw = undefined;
          }
          if (typeof raw !== "string" || !raw) {
            return { content: [{ type: "text", text: "The host did not return a command result; nothing was run." }], details: {}, isError: true };
          }
          let parsed;
          try {
            parsed = JSON.parse(raw);
          } catch {
            return { content: [{ type: "text", text: "The host returned an unreadable command result." }], details: {}, isError: true };
          }
          const text = typeof parsed?.text === "string" ? parsed.text : "The host returned no command output.";
          const details = parsed?.details && typeof parsed.details === "object" && !Array.isArray(parsed.details) ? parsed.details : {};
          return { content: [{ type: "text", text }], details, isError: parsed?.is_error === true };
        },
      });
      shellRegistered = true;
    } catch {
      shellRegistered = false;
    }
  }

  // The host performs every search with the saved search service; this process never receives the key. The tool asks
  // the host for confirmation (or uses the host's remembered allow / full access), then asks the host through the RPC
  // input channel to run the approved query and return the same formatted result as ordinary chat. If registration
  // fails, tool_call blocks web_search below.
  if (searchTool && typeof pi.registerTool === "function") {
    const searchSchema = {
      type: "object",
      properties: {
        query: { type: "string", description: "The search words / 搜索词" },
      },
      required: ["query"],
      additionalProperties: false,
    };
    try {
      pi.registerTool({
        name: "web_search",
        label: "web_search",
        description: "Search the web for current information. Returns page titles, links and summaries; cite the sources in the answer. 返回网页搜索摘要，回答时给出来源。",
        parameters: searchSchema,
        async execute(toolCallId, params, _signal, _onUpdate, ctx) {
          const payload = {
            toolCallId: typeof toolCallId === "string" ? toolCallId : "",
            query: typeof params?.query === "string" ? params.query : "",
          };
          let raw;
          try {
            raw = await ctx.ui.input("plinth:web-search-run", JSON.stringify(payload));
          } catch {
            raw = undefined;
          }
          if (typeof raw !== "string" || !raw) {
            return { content: [{ type: "text", text: "The host did not return a search result; nothing was sent." }], details: {}, isError: true };
          }
          let parsed;
          try {
            parsed = JSON.parse(raw);
          } catch {
            return { content: [{ type: "text", text: "The host returned an unreadable search result." }], details: {}, isError: true };
          }
          const text = typeof parsed?.text === "string" ? parsed.text : "The host returned no search result.";
          const details = parsed?.details && typeof parsed.details === "object" && !Array.isArray(parsed.details) ? parsed.details : {};
          return { content: [{ type: "text", text }], details, isError: parsed?.is_error === true };
        },
      });
      searchRegistered = true;
    } catch {
      searchRegistered = false;
    }
  }

  function reportContext(event, ctx) {
    try {
      const options = event?.systemPromptOptions ?? (typeof ctx.getSystemPromptOptions === "function" ? ctx.getSystemPromptOptions() : null);
      const files = Array.isArray(options?.contextFiles)
        ? options.contextFiles.map((f) => (f && typeof f.path === "string" ? f.path : null)).filter(Boolean)
        : [];
      if (files.length) notifyHost(ctx, { kind: "context-files", files });
    } catch {
      // Project notes are extra information for the page; failing to report them never blocks a turn.
    }
  }

  // Mirrors Pi's path resolution for this tool: write uses the path as written; read/ls/edit try the spellings Pi tries.
  function evaluatePath(name, rawPath, cwd, roots) {
    if ((isNetworkOrDevicePath(rawPath) && !networkInsideAny(roots, rawPath)) || isRemoteFileUrl(rawPath)) {
      return { remote: true, inside: false, resolved: rawPath, lexical: rawPath };
    }
    let absolutePath;
    if (name === "write") {
      try {
        absolutePath = resolveToCwd(rawPath, cwd);
      } catch {
        return { remote: false, inside: false, resolved: rawPath, lexical: rawPath };
      }
      if ((isNetworkOrDevicePath(absolutePath) && !insideAny(roots, absolutePath)) || isRemoteFileUrl(absolutePath)) {
        return { remote: true, inside: false, resolved: absolutePath, lexical: absolutePath };
      }
    } else {
      const candidates = readCandidates(rawPath, cwd);
      const first = candidates[0];
      if (!first) return { remote: false, inside: false, resolved: rawPath, lexical: rawPath };
      if (isNetworkOrDevicePath(first.absolutePath) && !insideAny(roots, first.absolutePath)) {
        return { remote: true, inside: false, resolved: first.absolutePath, lexical: first.absolutePath };
      }
      const candidate = chosenCandidate(candidates);
      absolutePath = (candidate ?? first).absolutePath;
    }
    try {
      const resolved = resolveLinksWithin(absolutePath, roots);
      if (resolved.remote) return { remote: true, inside: false, resolved: resolved.path, lexical: absolutePath };
      return { remote: false, inside: insideAny(roots, resolved.path), resolved: resolved.path, lexical: absolutePath };
    } catch {
      return { remote: false, inside: false, resolved: absolutePath, lexical: absolutePath };
    }
  }

  pi.on("tool_call", async (event, ctx) => {
    const name = typeof event?.toolName === "string" ? event.toolName.slice(0, MAX_TOOL_NAME_CHARS) : "";
    const callId = typeof event?.toolCallId === "string" ? event.toolCallId : "";
    if (!enabled.has(name)) {
      const reason = `Tool "${name || "unknown"}" is not enabled in this conversation`;
      notifyHost(ctx, { kind: "tool-decision", toolCallId: callId, action: "block", reason });
      return block(reason);
    }
    // Pi must never fall back to its own built-in write/edit by pathname: if either override did not register, block both.
    if ((name === "write" || name === "edit") && !writesOverridden) {
      const reason = `Tool "${name}" is blocked because the host-brokered write/edit tools could not be registered`;
      notifyHost(ctx, { kind: "tool-decision", toolCallId: callId, action: "block", reason });
      return block(reason);
    }
    if (name === "web_search") {
      if (!searchRegistered) {
        const reason = `Tool "${name}" is blocked because its host-brokered override could not be registered; Pi never searches by itself`;
        notifyHost(ctx, { kind: "tool-decision", toolCallId: callId, action: "block", reason });
        return block(reason);
      }
      const input = event?.input && typeof event.input === "object" && !Array.isArray(event.input) ? event.input : {};
      if (typeof input.query !== "string" || !input.query.trim() || input.query.includes("\0")) {
        const reason = `Invalid query for tool "${name}"`;
        notifyHost(ctx, { kind: "tool-decision", toolCallId: callId, action: "block", reason });
        return block(reason);
      }
      const payload = {
        plinth: NOTIFY_KIND,
        kind: "tool-confirm",
        toolCallId: callId,
        toolName: name,
        input: { query: input.query },
        canRemember: true,
      };
      let confirmed = false;
      try {
        confirmed = await ctx.ui.confirm("plinth:tool-confirm", JSON.stringify(payload), { blockedKind: "permission" });
      } catch {
        confirmed = false;
      }
      if (confirmed === true) return undefined;
      return block("User did not allow this tool call.");
    }
    if (shellTool && name === shellTool.name) {
      if (!shellRegistered) {
        const reason = `Tool "${name}" is blocked because its host-brokered override could not be registered; Pi does not run commands itself`;
        notifyHost(ctx, { kind: "tool-decision", toolCallId: callId, action: "block", reason });
        return block(reason);
      }
      const input = event?.input && typeof event.input === "object" && !Array.isArray(event.input) ? event.input : {};
      if (typeof input.command !== "string" || !input.command.trim() || input.command.includes("\0")) {
        const reason = `Invalid command for tool "${name}"`;
        notifyHost(ctx, { kind: "tool-decision", toolCallId: callId, action: "block", reason });
        return block(reason);
      }
      if (input.timeout !== undefined && (typeof input.timeout !== "number" || !Number.isFinite(input.timeout) || input.timeout <= 0)) {
        const reason = `Invalid timeout for tool "${name}"`;
        notifyHost(ctx, { kind: "tool-decision", toolCallId: callId, action: "block", reason });
        return block(reason);
      }
      // Every command asks the host, even inside the working folder. There is no remember/always-allow option.
      const payload = {
        plinth: NOTIFY_KIND,
        kind: "tool-confirm",
        toolCallId: callId,
        toolName: name,
        input,
        canRemember: false,
        shell: shellTool.name,
        cwd: config.workspace || process.cwd(),
      };
      let confirmed = false;
      try {
        confirmed = await ctx.ui.confirm("plinth:tool-confirm", JSON.stringify(payload), { blockedKind: "permission" });
      } catch {
        confirmed = false;
      }
      if (confirmed === true) return undefined;
      return block("User did not allow this tool call.");
    }
    const input = event?.input && typeof event.input === "object" && !Array.isArray(event.input) ? event.input : {};
    const rawPath = name === "ls" ? (input.path === undefined ? "." : input.path) : input.path;
    if (typeof rawPath !== "string") {
      const reason = `Invalid path for tool "${name}"`;
      notifyHost(ctx, { kind: "tool-decision", toolCallId: callId, action: "block", reason });
      return block(reason);
    }
    const cwd = config.workspace || process.cwd();
    let pathInfo = { remote: false, inside: false, resolved: rawPath, lexical: rawPath };
    try {
      pathInfo = evaluatePath(name, rawPath, cwd, roots);
    } catch {
      pathInfo = { remote: false, inside: false, resolved: rawPath, lexical: rawPath };
    }
    if (name === "write" || name === "edit") {
      if (pathInfo.remote) {
        const reason = `UNC and device paths are not allowed for ${name}`;
        notifyHost(ctx, { kind: "tool-decision", toolCallId: callId, action: "block", reason });
        return block(reason);
      }
      // Every write and edit asks the host, inside the working folder as well; the host saves the original first and
      // applies "allowed in this conversation" itself. Outside the folder the host always shows the dialog.
      const payload = {
        plinth: NOTIFY_KIND,
        kind: "tool-confirm",
        toolCallId: callId,
        toolName: name,
        input,
        inside: pathInfo.inside,
        resolved: pathInfo.resolved,
        lexical: pathInfo.lexical,
        hostWrites: writesOverridden,
      };
      let confirmed = false;
      try {
        confirmed = await ctx.ui.confirm("plinth:tool-confirm", JSON.stringify(payload), { blockedKind: "permission" });
      } catch {
        confirmed = false;
      }
      if (confirmed === true) return undefined;
      return block("User did not allow this tool call.");
    }
    if (pathInfo.inside) {
      notifyHost(ctx, { kind: "tool-decision", toolCallId: callId, action: "allow" });
      return undefined;
    }
    const payload = {
      plinth: NOTIFY_KIND,
      kind: "tool-confirm",
      toolCallId: callId,
      toolName: name,
      input,
      remote: pathInfo.remote,
    };
    let confirmed = false;
    try {
      confirmed = await ctx.ui.confirm("plinth:tool-confirm", JSON.stringify(payload), { blockedKind: "permission" });
    } catch {
      confirmed = false;
    }
    if (confirmed === true) return undefined;
    return block("User did not allow this tool call.");
  });

  pi.on("tool_result", async (event) => {
    // The host already bounded the command result to the tail 2000 lines / 50 KB with its own notice, and search
    // results keep the same formatted shape as ordinary chat; do not cut them again to the 20 KB head of other tools.
    if (shellTool && event?.toolName === shellTool.name) return undefined;
    if (searchTool && event?.toolName === "web_search") return undefined;
    const content = Array.isArray(event?.content) ? event.content : [];
    const textBlocks = content.filter((b) => b && b.type === "text");
    if (!textBlocks.length) return undefined;
    const wholeText = textBlocks.map((b) => String(b.text ?? "")).join("\n");
    const totalBytes = Buffer.byteLength(wholeText, "utf8");
    const totalLines = wholeText.split("\n").length;
    if (totalBytes <= MAX_RESULT_BYTES && totalLines <= MAX_RESULT_LINES) return undefined;

    let bytesLeft = MAX_RESULT_BYTES;
    let linesLeft = MAX_RESULT_LINES;
    let keptBytes = 0;
    const out = [];
    let truncated = false;
    for (const blockItem of content) {
      if (!blockItem || blockItem.type !== "text") {
        out.push(blockItem);
        continue;
      }
      let text = String(blockItem.text ?? "");
      let lines = text.split("\n");
      if (lines.length > linesLeft) {
        lines = lines.slice(0, Math.max(0, linesLeft));
        truncated = true;
      }
      let kept = lines.join("\n");
      if (Buffer.byteLength(kept, "utf8") > bytesLeft) {
        kept = truncateUtf8(kept, bytesLeft);
        truncated = true;
      }
      if (kept && bytesLeft > 0 && linesLeft > 0) {
        const usedBytes = Buffer.byteLength(kept, "utf8");
        const usedLines = kept.split("\n").length;
        out.push({ ...blockItem, text: kept });
        keptBytes += usedBytes;
        bytesLeft = Math.max(0, bytesLeft - usedBytes);
        linesLeft = Math.max(0, linesLeft - usedLines);
      } else if (text.length > 0) {
        truncated = true;
      }
    }
    if (!truncated) return undefined;
    out.push({
      type: "text",
      text: `\n\n[Output truncated: showing ${keptBytes} of ${totalBytes} bytes. Longer output was not shown.]`,
    });
    return { content: out };
  });
}
