// Tools of a chat: the composer's Tools button and menu, the web search settings, the confirmation dialog, the tool
// cards inside a reply, and the lines that say where search words and tool results go. No key ever comes back to the
// page: the backend keeps it and only says which service is saved.
import { $, esc, ico, toast, errParts, openDlg, closeDlg } from '../../util.js';
import { S } from '../../store.js';
import { t, ta, msgText } from '../../i18n.js';
import { api } from '../../api.js';
import * as chats from './chats.js';
import * as side from './side.js';
import * as targets from './targets.js';
import * as pi from './pi.js';
import { composing } from '../../compose.js';
import { parseHtml, morph } from './view.js';

const HOSTS = {
  auto: 'www.bing.com', brave: 'api.search.brave.com', bocha: 'api.bocha.cn', tinyfish: 'api.search.tinyfish.ai',
  anysearch: 'api.anysearch.com', tavily: 'api.tavily.com', exa: 'api.exa.ai', serper: 'google.serper.dev', zhipu: 'open.bigmodel.cn',
};
/** Compact tile order: auto (the browser default) first, then the API providers. */
const PROVIDER_IDS = ['auto', 'anysearch', 'tinyfish', 'brave', 'bocha', 'tavily', 'exa', 'serper', 'zhipu'];
/** At most one short tag per tile; providers without a tag show none. */
const TAGS = { auto: 'chats.search_tag_free', anysearch: 'chats.search_tag_free', tinyfish: 'chats.search_tag_free', tavily: 'chats.search_tag_free', bocha: 'chats.search_tag_cn_direct', zhipu: 'chats.search_tag_cn_direct' };
const BADGE = { awaiting: 'sand', running: 'ink', done: 'sage', failed: 'rose', denied: 'rose', stopped: 'mist', interrupted: 'sand' };

const AUTO_CONSENT_HOST = 'www.bing.com, lite.duckduckgo.com, api.anysearch.com';
const emptySearch = () => ({ configured: false, provider: 'auto', host: HOSTS.auto, consent_host: AUTO_CONSENT_HOST, has_key: false, keys: {}, providers: [] });
function takeSearch(r) {
  const s = r && typeof r === 'object' ? r : {};
  const provider = typeof s.provider === 'string' && s.provider ? s.provider : 'auto';
  const keys = s.keys && typeof s.keys === 'object' && !Array.isArray(s.keys) ? { ...s.keys } : {};
  if (s.has_key && provider !== 'auto') keys[provider] = true;
  const host = typeof s.host === 'string' && s.host ? s.host : (HOSTS[provider] || HOSTS.auto);
  return {
    configured: !!s.configured,
    provider,
    host,
    consent_host: typeof s.consent_host === 'string' && s.consent_host ? s.consent_host : (provider === 'auto' ? AUTO_CONSENT_HOST : host),
    has_key: !!s.has_key,
    keys,
    providers: Array.isArray(s.providers) ? s.providers.filter((p) => p && typeof p.id === 'string').map((p) => ({ ...p })) : [],
  };
}

/** What `chats_tools_get` said: never a key, only where search words would go and which providers have a saved key. */
export const lib = { loaded: false, loading: null, error: null, search: emptySearch(), mcp: [] };

/** The capabilities of the running model (`chat_capabilities.tools`), for the template note in the menu. */
let capsInfo = null;
export function setCaps(caps) {
  capsInfo = caps || null;
}

/** Kept for callers that ask which platform this is; search settings work on every platform now (the browser entry is
 *  always available, and keys use the system credential store or the user-only secret file store). */
export const onWindows = () => {
  const os = S.hw?.os;
  if (typeof os === 'string' && os.trim()) return /windows/i.test(os);
  const what = typeof navigator !== 'undefined' ? `${navigator.platform || ''} ${navigator.userAgent || ''}` : '';
  return /windows|win32|win64|wow64/i.test(what);
};

/** The tools menu / confirmation dialog need the saved search settings; reads them once. */
export function ensure() {
  if (lib.loaded) return Promise.resolve(lib);
  if (lib.loading) return lib.loading;
  lib.loading = api.chatsToolsGet().then((r) => {
    if (r?.search && typeof r.search === 'object') lib.search = takeSearch(r.search);
    lib.mcp = Array.isArray(r?.mcp) ? r.mcp : [];
    lib.loaded = true;
    lib.error = null;
  }).catch((e) => { lib.error = e; }).finally(() => {
    lib.loading = null;
    chats.changed();
  });
  return lib.loading;
}

const providerShort = (p) => (PROVIDER_IDS.includes(p) ? t(`chats.search_provider_${p}_short`) : '');
const providerMeta = (p) => lib.search.providers.find((x) => x.id === p) || { id: p, host: HOSTS[p] || HOSTS.auto, needs_key: p !== 'auto' && p !== 'anysearch', has_key: !!lib.search.keys?.[p], key_url: '' };
const hostOf = () => lib.search.consent_host || lib.search.host || HOSTS[lib.search.provider] || HOSTS.auto;

/** Whether the running model's chat template says it takes no tools. Unknown and cloud targets are allowed to try. */
export function templateNoTools(c) {
  const target = targets.targetOf(c);
  if (target?.kind === 'service') return false;
  return !!(capsInfo?.model && capsInfo.model === S.instance?.name && S.instance?.state === 'running' && capsInfo.tools?.supported === false);
}

/** Whether a search the model asks for would really go out for this conversation: the tool is on and the model's
 *  template takes tools. No key is required any more: with no API configured Plinth searches through the system browser. */
export function searchOn(c) {
  return !templateNoTools(c) && !!c?.tools?.search;
}

const enabledCount = (c) => (searchOn(c) ? 1 : 0) + (c?.tools?.mcp?.length || 0);
const toolTitle = (server, tool, fn) => {
  if (server === 'search') return t('chats.tool_search_name');
  if (server === 'file' && tool === 'read') return t('chats.tool_read_name');
  if (server === 'file' && tool === 'ls') return t('chats.tool_ls_name');
  if (server === 'file' && tool === 'write') return t('chats.tool_write_name');
  if (server === 'file' && tool === 'edit') return t('chats.tool_edit_name');
  if (server === 'shell') return t('chats.tool_shell_name', { shell: tool || fn || '' });
  return t('chats.tool_unknown_name', { name: tool || fn || '' });
};
const grantLabel = (g) => toolTitle(g.server, g.tool, '');

/* ---------- the composer button and its menu ---------- */

export function buttonHtml(c) {
  const count = enabledCount(c);
  return `<button type="button" class="btn btn-ghost sm chat-tools-btn${count ? ' on' : ''}" id="chat-tools-button" data-action="chat-tools-open" aria-haspopup="dialog" aria-expanded="false" aria-label="${ta('chats.tools_hint')}" title="${ta('chats.tools_hint')}">${ico('search', true)}<span>${t('chats.tools')}</span>${count ? `<span class="chat-tools-count">${count}</span>` : ''}</button>`;
}

export function menuHtml(c) {
  const noTemplate = templateNoTools(c);
  const search = lib.search;
  const on = !!c?.tools?.search;
  const off = noTemplate;
  // while the first message (create) or a turn start is in flight the choice must not change underneath the command
  const blocked = off || !!c?.sending;
  let desc;
  if (noTemplate) desc = t('chats.tools_template_unsupported');
  else if (on) desc = t('chats.tools_search_desc', { provider: providerShort(search.provider), host: hostOf() });
  else desc = t('chats.tools_search_off_named', { provider: providerShort(search.provider), host: hostOf() });
  const grants = (c?.grants || []).slice();
  const grantRows = grants.length
    ? `<ul class="chat-tools-grants">${grants.map((g) => `<li><span class="grow">${esc(grantLabel(g))}</span><button type="button" class="btn btn-ghost sm" data-action="chat-tool-forget" data-server="${esc(g.server)}" data-tool="${esc(g.tool)}">${t('chats.tools_revoke')}</button></li>`).join('')}</ul><div><button type="button" class="btn btn-ghost sm" data-action="chat-tool-forget" data-all="1">${t('chats.tools_revoke_all')}</button></div>`
    : `<p class="t-meta chat-tools-empty">${t('chats.tools_no_grants')}</p>`;
  return `<div class="chat-tools-menu">
    <p class="chat-tools-title">${t('chats.tools_title')}</p>
    <div class="chat-tools-row${off ? ' off' : ''}${on && !off ? ' on' : ''}">
      <input type="checkbox" id="chat-tools-search"${on ? ' checked' : ''}${blocked ? ' disabled' : ''}>
      <label for="chat-tools-search" class="grow"><b>${t('chats.tools_search')}</b><span class="t-meta">${esc(desc)}</span></label>
      <button type="button" class="btn btn-ghost sm" data-action="chat-search-settings">${t('chats.tools_search_settings')}</button>
    </div>
    <p class="chat-tools-title">${t('chats.tools_allowed_title')}</p>
    ${grantRows}
    <p class="t-meta chat-tools-note">${t('chats.tools_menu_note')}</p>
  </div>`;
}

/** Keeps an open tools menu up to date (a checkbox, an API answer). */
export function drawMenu() {
  const box = $('#chat-tools');
  if (!box || !box.firstElementChild) return;
  let open = false;
  try { open = box.matches(':popover-open'); } catch { return; }
  if (!open) return;
  const next = parseHtml(menuHtml(S.chat)).firstElementChild;
  if (next) morph(box.firstElementChild, next);
  // a checkbox the user clicked is dirty: the attribute alone does not put its tick back when a save fails or is reverted
  const check = box.querySelector('#chat-tools-search');
  if (check) check.checked = !!S.chat?.tools?.search;
}

/* ---------- where search words and tool results go (above the composer) ---------- */

export function destHtml(c) {
  const parts = [];
  if (pi.isPi(c) && pi.permissionOf(c) === 'full') {
    parts.push(`<button type="button" class="chat-full-badge" data-action="pi-full-exit" aria-label="${ta('chats.pi_full_badge_aria')}" title="${ta('chats.pi_full_badge_title')}">${ico('warning', true)}<span>${esc(t('chats.pi_perm_full'))}</span><span class="chat-full-badge-hint">${esc(t('chats.pi_full_badge_switch'))}</span></button>`);
  }
  if (searchOn(c)) {
    const target = targets.targetOf(c);
    const cloud = target?.kind === 'service';
    const text = cloud ? t('chats.search_dest_cloud', { host: hostOf() }) : t('chats.search_dest_local', { host: hostOf() });
    parts.push(`<p class="chat-cloud chat-dest-search">${ico('search', true)}<span>${esc(text)}</span></p>`);
  }
  const grants = c?.grants || [];
  if (grants.length) {
    const chips = grants.map((g) => `<span class="chat-grant"><span>${esc(grantLabel(g))}</span><button type="button" class="icon-btn" data-action="chat-tool-forget" data-server="${esc(g.server)}" data-tool="${esc(g.tool)}" aria-label="${ta('chats.tools_revoke')}" title="${ta('chats.tools_revoke')}">${ico('close', true)}</button></span>`).join('');
    parts.push(`<div class="chat-grants"><span>${t('chats.tools_allowed_title')}</span>${chips}<button type="button" class="btn btn-ghost sm" data-action="chat-tool-forget" data-all="1">${t('chats.tools_revoke_all')}</button></div>`);
  }
  return parts.join('');
}

/* ---------- the cards inside a reply ---------- */

const openCards = new Set();
const cardKey = (m, seq) => `${m.id ?? m.requestId ?? 'live'}:${seq}`;

export function prettyInput(raw) {
  const text = String(raw ?? '');
  try {
    const v = JSON.parse(text);
    if (v !== null && typeof v === 'object') return JSON.stringify(v, null, 2);
  } catch { /* not JSON: show it as it came */ }
  return text;
}

function summaryOf(call) {
  const raw = String(call.arguments ?? '');
  try {
    const v = JSON.parse(raw);
    if (v && typeof v === 'object' && !Array.isArray(v)) {
      if (typeof v.query === 'string') return `query: ${v.query.replace(/\s+/g, ' ').trim()}`;
      const one = JSON.stringify(v).replace(/\s+/g, ' ');
      return one.length > 120 ? `${one.slice(0, 120)}…` : one;
    }
  } catch { /* not JSON */ }
  const one = raw.replace(/\s+/g, ' ').trim();
  return one.length > 120 ? `${one.slice(0, 120)}…` : one;
}

/** The result as plain text; a line that is only an http(s) address becomes a link handed to the system browser. */
function resultHtml(text) {
  return String(text ?? '').split(/\r?\n/).map((line) => {
    const url = line.trim();
    if (/^https?:\/\/\S+$/i.test(url)) return `<a class="md-link" role="link" tabindex="0" data-action="chat-link" data-url="${esc(url)}" title="${esc(url)}">${esc(line)}</a>`;
    return esc(line);
  }).join('\n');
}

const callName = (call) => toolTitle(call.server, call.tool, call.function_name);

/** The command, working folder and timeout of a shell call: from the host's merged shell extra when present, otherwise
 *  from the model's JSON arguments. */
function shellInfo(call) {
  if (!call || call.server !== 'shell') return null;
  const meta = call.shell && typeof call.shell === 'object' && !Array.isArray(call.shell) ? call.shell : {};
  let args = null;
  try {
    const parsed = JSON.parse(String(call.arguments ?? ''));
    if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) args = parsed;
  } catch { /* not JSON */ }
  const command = typeof meta.command === 'string' ? meta.command : (typeof args?.command === 'string' ? args.command : '');
  const cwd = typeof meta.cwd === 'string' ? meta.cwd : '';
  const rawTimeout = Number.isFinite(Number(meta.timeout_secs)) ? Number(meta.timeout_secs) : Number.isFinite(Number(args?.timeout)) ? Number(args.timeout) : 120;
  return { meta, command, cwd, timeout: rawTimeout };
}

const shellExitText = (shell) => {
  const code = shell.meta.exit_code;
  if (code !== null && code !== undefined && code !== '' && Number.isFinite(Number(code))) return t('chats.tool_shell_exit', { code: Number(code) });
  return '';
};

/** Diff lines from the host (`-` removed, `+` added, space context) with no HTML from file contents. */
function diffHtml(text) {
  return String(text ?? '').split('\n').map((line) => {
    const cls = line.startsWith('+') ? 'diff-add' : line.startsWith('-') ? 'diff-del' : 'diff-ctx';
    return `<span class="${cls}">${esc(line)}</span>`;
  }).join('\n');
}

function undoNoteOf(call, state) {
  if (call.change_state === 'undone' || call.undo_state === 'undone') return t('chats.tool_undo_done');
  if (call.undo_state === 'conflict') return t('chats.tool_undo_conflict');
  if (call.change_state === 'evicted' || call.undo_state === 'evicted') return t('chats.tool_undo_evicted');
  if (call.applied && (state === 'stopped' || state === 'interrupted' || state === 'failed')) return t('chats.tool_applied_stopped');
  return '';
}

export function cardHtml(m, call) {
  const state = call.status || 'failed';
  const key = cardKey(m, call.seq);
  const open = openCards.has(key);
  const summary = summaryOf(call);
  const shell = shellInfo(call);
  const timedOut = shell?.meta.timed_out === true;
  const spin = state === 'running' ? '<span class="chat-tool-spin" aria-hidden="true"></span>' : '';
  const statusLabel = timedOut && state === 'failed' ? t('chats.tool_status_timed_out') : t(`chats.tool_status_${state}`);
  const pill = `<span class="badge plain ${BADGE[state] || 'mist'}">${spin}${esc(statusLabel)}</span>`;
  const newBadge = call.new_file ? `<span class="badge plain sage chat-tool-new">${t('chats.tool_new_file')}</span>` : '';
  const stop = state === 'running' ? `<button type="button" class="btn btn-ghost sm" data-action="chat-tool-stop">${t('common.stop')}</button>` : '';
  const toggle = `<button type="button" class="btn btn-ghost sm" data-action="chat-tool-toggle" data-seq="${call.seq}" aria-expanded="${open}">${ico(open ? 'chevron-down' : 'chevron-right', true)}<span>${t(open ? 'chats.tool_collapse' : 'chats.tool_expand')}</span></button>`;
  let note = '';
  if (state === 'denied') note = t('chats.tool_denied_note');
  else if (shell && timedOut) note = t('chats.tool_shell_timed_out_note', { seconds: shell.timeout });
  else if (shell && (state === 'stopped' || state === 'interrupted')) note = t(shell.meta.started === false ? 'chats.tool_shell_not_run_note' : 'chats.tool_shell_stopped_note');
  else if (state === 'stopped') note = t('chats.tool_stopped_note');
  else if (state === 'interrupted') note = t('chats.tool_interrupted_note');
  else if (state === 'failed' && call.result) note = String(call.result);
  const undoNote = undoNoteOf(call, state);
  const shellCommand = shell ? `<pre class="chat-tool-pre chat-tool-command" tabindex="0">${esc(shell.command)}</pre>
      <p class="t-meta chat-tool-shell-info">${shell.cwd ? `<span class="chat-tool-cwd">${esc(t('chats.tool_shell_cwd'))}: <code class="mono" dir="auto">${esc(shell.cwd)}</code></span> · ` : ''}${esc(t('chats.tool_shell_timeout_value', { seconds: shell.timeout }))}</p>
      ${shellExitText(shell) ? `<p class="t-meta chat-tool-exit">${esc(shellExitText(shell))}</p>` : ''}
      <p class="t-meta chat-tool-undo-note chat-tool-shell-undo">${esc(t('chats.tool_shell_undo_note'))}</p>` : '';
  const result = call.result != null ? `<p class="t-meta">${t('chats.tool_result_label')}</p><pre class="chat-tool-pre chat-tool-result" tabindex="0">${resultHtml(call.result)}</pre>` : '';
  const diff = call.diff ? `<p class="t-meta">${t('chats.tool_diff_label')}</p><pre class="chat-tool-pre chat-tool-diff" tabindex="0">${diffHtml(call.diff)}</pre>` : '';
  const input = shell ? '' : `<p class="t-meta">${t('chats.tool_input_label')}</p>
      <pre class="chat-tool-pre" tabindex="0">${esc(prettyInput(call.arguments))}</pre>`;
  const body = open ? `<div class="chat-tool-body">
      ${input}
      ${diff}
      ${result}
      ${undoNote ? `<p class="t-meta chat-tool-undo-note">${esc(undoNote)}</p>` : ''}
      ${state === 'done' || state === 'failed' ? `<p class="t-meta chat-tool-untrusted">${t('chats.tool_from_tool')}</p>` : ''}
    </div>` : '';
  return `<div class="chat-tool" data-state="${esc(state)}" data-seq="${call.seq}" data-msg-id="${esc(m.id ?? '')}"${timedOut ? ' data-timed-out="1"' : ''}>
    <div class="chat-tool-head">
      <span class="chat-tool-ic">${ico(call.server === 'search' ? 'search' : call.server === 'file' ? (call.tool === 'ls' ? 'folder' : 'file') : call.server === 'shell' ? 'terminal' : 'info', true)}</span>
      <span class="chat-tool-title"><b>${esc(callName(call))}</b>${summary && !shell ? `<span class="chat-tool-sub">${esc(summary)}</span>` : ''}</span>
      ${newBadge}<span class="chat-tool-state">${pill}</span>${stop}${toggle}
    </div>${shellCommand}${note ? `<p class="chat-tool-note">${esc(note)}</p>` : ''}${undoNote && !shell ? `<p class="t-meta chat-tool-undo-note">${esc(undoNote)}</p>` : ''}${body}</div>`;
}

/* ---------- the confirmation dialog ---------- */

let pending = null;

function awaitingCall(c) {
  if (c.cid == null || !c.busy || !c.id) return null;
  const m = [...c.messages].reverse().find((x) => x.role === 'assistant' && x.done === false);
  const call = (m?.tools || []).find((x) => x.status === 'awaiting');
  if (!m || !call) return null;
  return { c, cid: c.cid, request: c.id, reply: m.id, seq: call.seq, call: { ...call } };
}

function ensureDialog(id, cls) {
  let dlg = $(`#${id}`);
  if (!dlg) {
    dlg = document.createElement('dialog');
    dlg.setAttribute('id', id);
    if (cls) dlg.setAttribute('class', cls);
    document.body.append(dlg);
  }
  return dlg;
}

const confirmTarget = (c, call) => {
  if (call.server === 'search') {
    const host = hostOf();
    return host ? t('chats.tool_target_search', { host }) : t('chats.tool_target_search_unknown');
  }
  if (call.server === 'shell') {
    const shell = shellInfo(call);
    return t('chats.tool_target_shell', { cwd: shell?.cwd || pi.workspaceOf(c) || '' });
  }
  if (call.server === 'file') {
    const tool = call.tool || call.function_name || '';
    if ((tool === 'write' || tool === 'edit') && call.inside === true) return t('chats.tool_target_file_inside', { tool });
    return t('chats.tool_target_file', { tool });
  }
  return `${call.server || ''} · ${call.tool || call.function_name || ''}`;
};

const confirmDestination = (c, call) => {
  const target = targets.targetOf(c);
  const cloud = target?.kind === 'service';
  const model = cloud ? target.model : (S.instance?.name || target?.model || '');
  const host = target?.host || '';
  if (call.server === 'search') {
    const searchHost = hostOf() || t('chats.tool_target_search_unknown');
    return cloud ? t('chats.tool_dest_search_cloud', { host: searchHost, cloud: host, model }) : t('chats.tool_dest_search_local', { host: searchHost, model });
  }
  if (pi.isPi(c)) return t('chats.pi_tool_dest_local', { model });
  return cloud ? t('chats.tool_dest_cloud', { cloud: host, model }) : t('chats.tool_dest_local', { model });
};

function paintConfirm() {
  const dlg = $('#dlg-chat-tool');
  if (!dlg || !pending) return;
  const { c, call } = pending;
  const isPi = pi.isPi(c);
  const shell = shellInfo(call);
  const boundary = isPi ? `<p class="t-meta chat-tool-boundary">${t('chats.pi_confirm_boundary')}</p>` : '';
  const shellBoundary = shell ? `<p class="notice chat-tool-not-sandbox" role="note">${esc(t('chats.shell_confirm_boundary'))}</p>` : '';
  const rememberNote = t(isPi && call.server === 'search' ? 'chats.pi_search_remember_note' : isPi ? 'chats.pi_tool_remember_note' : 'chats.tool_remember_note');
  const canRemember = call.can_remember !== false && call.server !== 'shell';
  const diff = call.diff ? `<dt>${t('chats.tool_confirm_diff')}</dt><dd>${call.new_file ? `<p class="t-meta chat-tool-new">${t('chats.tool_new_file')}</p>` : ''}<pre class="chat-tool-pre chat-tool-diff" tabindex="0">${diffHtml(call.diff)}</pre></dd>` : '';
  const remember = canRemember ? `<label class="chat-tool-remember"><input type="checkbox" id="chat-tool-remember"${pending.remember ? ' checked' : ''}><span class="grow"><span>${esc(t('chats.tool_remember', { tool: call.tool || call.function_name || '' }))}</span><span class="t-meta">${rememberNote}</span></span></label>` : '';
  const input = shell
    ? `<dt>${t('chats.tool_confirm_input')}</dt><dd><pre class="chat-tool-pre chat-tool-command" tabindex="0">${esc(shell.command)}</pre></dd>
      <dt>${t('chats.tool_shell_cwd')}</dt><dd><code class="mono chat-tool-cwd" dir="auto">${esc(shell.cwd || pi.workspaceOf(c) || '')}</code></dd>
      <dt>${t('chats.tool_shell_timeout')}</dt><dd>${esc(t('chats.tool_shell_timeout_value', { seconds: shell.timeout }))}</dd>`
    : `<dt>${t('chats.tool_confirm_input')}</dt><dd><pre class="chat-tool-pre" tabindex="0">${esc(prettyInput(call.arguments))}</pre></dd>`;
  dlg.setAttribute('aria-labelledby', 'chat-tool-confirm-title');
  const allowLabel = t(pending.remember && canRemember ? 'chats.tool_allow' : 'chats.tool_allow_once');
  dlg.innerHTML = `<div class="in chat-tool-confirm">
    <h2 class="t-section" id="chat-tool-confirm-title">${t('chats.tool_confirm_title')}</h2>
    <dl class="kv">
      <dt>${t('chats.tool_confirm_tool')}</dt><dd><b>${esc(callName(call))}</b></dd>
      <dt>${t('chats.tool_confirm_target')}</dt><dd>${esc(confirmTarget(c, call))}</dd>
      ${input}
      ${diff}
      <dt>${t('chats.tool_confirm_dest')}</dt><dd>${esc(confirmDestination(c, call))}</dd>
    </dl>
    ${boundary}
    ${shellBoundary}
    <p class="t-meta chat-tool-untrusted">${t('chats.tool_untrusted_note')}</p>
    ${remember}
    <p class="chat-tool-error t-meta" id="chat-tool-error" role="alert"></p>
    <div class="foot chat-tool-foot"><span class="t-meta chat-tool-esc">${t('chats.tool_enter_cancels')}</span><button type="button" class="btn btn-ghost" id="chat-tool-cancel" data-action="chat-tool-cancel">${t('common.cancel')}</button><button type="button" class="btn btn-primary" id="chat-tool-allow" data-action="chat-tool-allow">${allowLabel}</button></div>
  </div>`;
}

function openConfirm(want) {
  pending = { ...want, remember: false, busy: false };
  const dlg = ensureDialog('dlg-chat-tool', 'chat-tool-dialog');
  paintConfirm();
  openDlg(dlg);
  if (!dlg.open && typeof dlg.showModal !== 'function') dlg.setAttribute('open', '');
  dlg.querySelector('#chat-tool-cancel')?.focus();
}

function closeConfirm() {
  pending = null;
  hideDialog($('#dlg-chat-tool'));
}

/** Closes a dialog the way the page does; the small test DOM has no HTMLDialogElement, so an open attribute is enough there. */
function hideDialog(dlg) {
  if (!dlg) return;
  if (typeof dlg.close === 'function') { if (dlg.open) closeDlg(dlg); }
  else dlg.removeAttribute?.('open');
}

/** Keeps the confirmation dialog in step with the open conversation: opens it for a waiting call (also after a reload
 *  or a switch), and closes it when the call is no longer waiting (stopped, decided, another conversation). */
export function sync() {
  const c = S.chat;
  const want = awaitingCall(c);
  if (pending) {
    if (!want || want.cid !== pending.cid || want.request !== pending.request || want.seq !== pending.seq) closeConfirm();
    return;
  }
  if (!want) return;
  if (!lib.loaded && !lib.error) { ensure(); return; }
  openConfirm(want);
}

async function decide(allow, remember = false) {
  if (!pending || pending.busy) return;
  const p = pending;
  const canRemember = p.call.can_remember !== false && p.call.server !== 'shell';
  p.busy = true;
  try {
    await api.chatsToolDecide({ id: p.cid, request: p.request, seq: p.seq, allow, remember: allow && remember && canRemember });
    if (pending === p) closeConfirm();
    if (allow && remember && canRemember) chats.noteGrant(p.cid, p.call.server, p.call.tool);
  } catch (e) {
    if (pending !== p) return;
    p.busy = false;
    if (e?.code === 'chat_tool_gone') { closeConfirm(); toast(msgText(e), 'error'); return; }
    const line = $('#chat-tool-error');
    if (line) { const parts = errParts(e); line.textContent = [parts.what, parts.why].filter(Boolean).join(t('sep.sentence')); }
  }
}

/* ---------- the web search settings ---------- */

const searchForm = { provider: null, error: null, busy: false };

function searchDialogHtml() {
  const provider = searchForm.provider || lib.search.provider || 'auto';
  const selected = providerMeta(provider);
  const keep = provider !== 'auto' && (!!selected.has_key || !!lib.search.keys?.[provider]);
  const err = searchForm.error ? errParts(searchForm.error) : null;
  const errText = err ? [err.what, err.why].filter(Boolean).join(t('sep.sentence')) : '';
  const tile = (id) => {
    const tag = TAGS[id] ? t(TAGS[id]) : '';
    return `<label class="chat-search-provider${provider === id ? ' on' : ''}" for="chat-search-${id}"><input type="radio" id="chat-search-${id}" name="chat-search-provider" value="${id}"${provider === id ? ' checked' : ''}><span class="grow"><b>${esc(t(`chats.search_provider_${id}`))}</b>${tag ? `<span class="chat-search-tag">${esc(tag)}</span>` : ''}</span></label>`;
  };
  let keyBlock = '';
  if (provider !== 'auto') {
    const placeholder = provider === 'anysearch' && !keep ? t('chats.search_key_placeholder_optional') : keep ? t('chats.search_key_placeholder_keep') : t('chats.search_key_placeholder_new');
    const link = selected.key_url ? `<button type="button" class="btn btn-outline sm chat-search-key-link" data-action="chat-search-key-link" data-url="${esc(selected.key_url)}">${ico('external', true)}<span>${t('chats.search_get_key')}</span></button>` : '';
    keyBlock = `<div class="chat-search-key-row"><label class="chat-field grow"><span>${t('chats.search_key_label')}</span><input class="input mono" id="chat-search-key" type="password" autocomplete="new-password" spellcheck="false" autocapitalize="off" placeholder="${esc(placeholder)}"></label>${link}</div>`;
  }
  const keys = lib.search.keys || {};
  const canClear = provider !== 'auto' && (!!selected.has_key || !!keys[provider]);
  return `<div class="in chat-search-dialog">
    <header class="chat-dialog-head"><h2 class="t-section" id="chat-search-title">${t('chats.search_settings_title')}</h2><button type="button" class="icon-btn" data-action="chat-search-close" aria-label="${ta('common.close')}" title="${ta('common.close')}">${ico('close', true)}</button></header>
    <div class="chat-search-providers" role="radiogroup" aria-labelledby="chat-search-title">
      ${PROVIDER_IDS.map(tile).join('')}
    </div>
    ${keyBlock}
    <p class="t-meta chat-search-error" id="chat-search-error" role="alert">${esc(errText)}</p>
    <div class="foot">${canClear ? `<button type="button" class="btn btn-ghost" data-action="chat-search-clear">${t('chats.search_clear')}</button>` : ''}<button type="button" class="btn btn-ghost" data-action="chat-search-close">${t('common.cancel')}</button><button type="button" class="btn btn-primary" data-action="chat-search-save">${t('chats.search_save')}</button></div>
  </div>`;
}

function paintSearch() {
  const dlg = $('#dlg-chat-search');
  if (!dlg) return;
  dlg.setAttribute('aria-labelledby', 'chat-search-title');
  dlg.innerHTML = searchDialogHtml();
}

function closeSearch() {
  const field = $('#chat-search-key');
  if (field) field.value = '';
  searchForm.error = null;
  hideDialog($('#dlg-chat-search'));
}

function closeToolsMenu() {
  const box = $('#chat-tools');
  try { box?.hidePopover?.(); } catch { /* it was closed */ }
  $('#chat-tools-button')?.setAttribute('aria-expanded', 'false');
}

export async function openSearchSettings() {
  closeToolsMenu();
  await ensure();
  searchForm.provider = lib.search.provider || 'auto';
  searchForm.error = null;
  const dlg = ensureDialog('dlg-chat-search', 'chat-search-dialog');
  paintSearch();
  openDlg(dlg);
  if (!dlg.open && typeof dlg.showModal !== 'function') dlg.setAttribute('open', '');
  dlg.querySelector(`#chat-search-${searchForm.provider}`)?.focus();
}

async function saveSearch() {
  if (searchForm.busy) return;
  const provider = searchForm.provider || lib.search.provider || 'auto';
  const key = String($('#chat-search-key')?.value || '').trim();
  searchForm.busy = true;
  try {
    const req = provider === 'auto' ? { provider } : (key ? { provider, key } : { provider });
    const res = await api.chatsToolsSaveSearch(req);
    if (res?.search && typeof res.search === 'object') lib.search = takeSearch(res.search);
    lib.error = null;
    searchForm.busy = false;
    searchForm.error = null;
    const field = $('#chat-search-key');
    if (field) field.value = '';
    closeSearch();
    toast(t('chats.search_saved'));
    if (S.chat.cid != null) void chats.load(S.chat);
    chats.changed();
  } catch (e) {
    searchForm.busy = false;
    searchForm.error = e;
    const line = $('#chat-search-error');
    if (line) { const parts = errParts(e); line.textContent = [parts.what, parts.why].filter(Boolean).join(t('sep.sentence')); }
  }
}

async function clearSearch() {
  if (searchForm.busy) return;
  const provider = searchForm.provider || lib.search.provider || 'auto';
  if (provider === 'auto') return;
  searchForm.busy = true;
  try {
    const res = await api.chatsToolsSaveSearch({ clear: true, provider });
    lib.search = res?.search && typeof res.search === 'object' ? takeSearch(res.search) : emptySearch();
    lib.error = null;
    searchForm.busy = false;
    searchForm.error = null;
    searchForm.provider = lib.search.provider || 'auto';
    const line = $('#chat-search-key');
    if (line) line.value = '';
    paintSearch();
    $('#chat-search-auto')?.focus();
    toast(t('chats.search_cleared'));
    if (S.chat.cid != null) void chats.load(S.chat);
    chats.changed();
  } catch (e) {
    searchForm.busy = false;
    searchForm.error = e;
    const line = $('#chat-search-error');
    if (line) { const parts = errParts(e); line.textContent = [parts.what, parts.why].filter(Boolean).join(t('sep.sentence')); }
  }
}

async function toggleSearch(checked) {
  const c = S.chat;
  if (c.sending) { chats.changed(); return; }
  const ok = await chats.setTools(c, { search: checked, mcp: c.tools?.mcp || [] });
  if (!ok && c.error) toast(errParts(c.error).what, 'error');
}

/* ---------- events ---------- */

export function onChange(e) {
  const tgt = e.target;
  if (!tgt) return false;
  if (tgt.id === 'chat-tools-search') { void toggleSearch(!!tgt.checked); return true; }
  if (tgt.id === 'chat-tool-remember') {
    if (pending) {
      pending.remember = !!tgt.checked;
      const btn = $('#chat-tool-allow');
      if (btn) btn.textContent = t(pending.remember ? 'chats.tool_allow' : 'chats.tool_allow_once');
    }
    return true;
  }
  if (String(tgt.getAttribute?.('name') || tgt.name || '') === 'chat-search-provider' && tgt.checked) {
    searchForm.provider = String(tgt.getAttribute?.('value') || tgt.value || 'auto');
    searchForm.error = null;
    paintSearch();
    $(`#chat-search-${searchForm.provider}`)?.focus();
    return true;
  }
  return false;
}

/** Enter in the confirmation dialog is Cancel: the default button is Cancel and the focus starts on it. A button the
 *  person tabbed to keeps its own Enter. Escape is a refusal too, even while the dialog is closing. */
export function onKey(e) {
  if (!pending || composing(e)) return false;
  const dlg = $('#dlg-chat-tool');
  if (e.key === 'Escape' && (dlg?.open || e.target?.closest?.('#dlg-chat-tool'))) {
    if (dlg?.open) e.preventDefault();
    void decide(false);
    return true;
  }
  if (e.key !== 'Enter' || !dlg?.open || !e.target?.closest?.('#dlg-chat-tool')) return false;
  if (e.target.closest('button')) return false;
  e.preventDefault();
  void decide(false);
  return true;
}

// Escape, the backdrop and the close button all end in a close: a dialog closed without an answer is a refusal.
if (typeof document !== 'undefined') {
  document.addEventListener('close', (e) => {
    if (e.target?.id === 'dlg-chat-tool') { if (pending) void decide(false); return; }
    if (e.target?.id === 'dlg-chat-search') {
      // the key field is cleared also when the dialog was dismissed with Escape or the backdrop
      const field = $('#chat-search-key');
      if (field) field.value = '';
      searchForm.error = null;
    }
  }, true);
  document.addEventListener('toggle', (e) => {
    if (e.target?.id === 'chat-tools' && e.newState === 'closed') $('#chat-tools-button')?.setAttribute('aria-expanded', 'false');
  }, true);
}

const toolCardOf = (b) => b.closest?.('.chat-tool');

export const actions = {
  'chat-tools-open'(b) {
    const box = $('#chat-tools');
    if (!box) return;
    ensure();
    side.openBeside(box, b, menuHtml(S.chat));
    b.setAttribute('aria-expanded', 'true');
  },
  'chat-search-settings'() { return openSearchSettings(); },
  'chat-search-close'() { closeSearch(); },
  'chat-search-save'() { return saveSearch(); },
  'chat-search-clear'() { return clearSearch(); },
  async 'chat-search-key-link'(b) {
    const url = b?.dataset?.url || '';
    if (!url) return;
    try { await api.openUrl(url); } catch (e) { toast(errParts(e).what, 'error'); }
  },
  'chat-tool-cancel'() { return decide(false); },
  'chat-tool-allow'() { return decide(true, pending?.remember); },
  'chat-tool-stop'() { const c = S.chat; if (c.busy || c.sending) chats.stop(c); },
  'chat-tool-toggle'(b) {
    const root = toolCardOf(b);
    const msg = S.chat.messages.find((m) => String(m.id) === String(root?.dataset.msgId));
    const seq = Number(root?.dataset.seq ?? b.dataset.seq);
    if (!msg) return;
    const key = cardKey(msg, seq);
    if (openCards.has(key)) openCards.delete(key); else openCards.add(key);
    chats.changed();
  },
  async 'chat-tool-forget'(b) {
    const c = S.chat;
    if (c.cid == null) return;
    const all = b.dataset.all === '1' || !b.dataset.server;
    const req = all ? { id: c.cid } : { id: c.cid, server: b.dataset.server, tool: b.dataset.tool };
    try {
      await api.chatsToolForget(req);
      chats.dropGrants(c.cid, all ? null : req.server, all ? null : req.tool);
    } catch (e) { toast(errParts(e).what, 'error'); }
  },
};
