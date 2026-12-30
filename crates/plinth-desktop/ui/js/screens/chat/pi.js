// Pi Agent mode of a chat: the per-conversation Chat | Pi Agent switch, the beta / no-tools note, the optional
// component (size, explicit download, progress, cancel) and the always-visible working folder. Only local models are
// supported by this version; cloud targets and contexts below 8192 are explained before anything is sent.
import { esc, ico, toast, errParts } from '../../util.js';
import { S } from '../../store.js';
import { t, th, ta } from '../../i18n.js';
import { api } from '../../api.js';
import * as chats from './chats.js';
import * as targets from './targets.js';
import { templateNoTools } from './tools.js';
import { piComponent, ensure as ensurePi, install as installPi, cancel as cancelPi } from '../../pi-component.js';

export const modeOf = (v) => (chats.settingsOf(v)?.mode === 'pi' ? 'pi' : 'chat');
export const isPi = (v) => modeOf(v) === 'pi';
export const workspaceOf = (v) => {
  const w = chats.settingsOf(v)?.workspace;
  return typeof w === 'string' && w.trim() ? w.trim() : null;
};
/** Whether this conversation's Pi tools are on; absent means on. */
export const toolsOn = (v) => chats.settingsOf(v)?.pi_tools !== false;
/** Read-only or ask before writes; absent means ask every time. */
export const permissionOf = (v) => (chats.settingsOf(v)?.pi_permission === 'read_only' ? 'read_only' : 'ask');
export const paramsTarget = () => {
  const id = S.instance?.library_id || '';
  return id ? `models/params/${encodeURIComponent(id)}` : 'prepare/config';
};

const errText = (e) => {
  if (!e) return '';
  const p = errParts(e);
  return [p.what, p.why].filter(Boolean).join(t('sep.sentence'));
};
const locked = (c) => (!c.temporary && chats.readOnly()) || chats.unread(c);
const editing = (c) => locked(c) || chats.occupied(c) || !!c.configuring;
const joinPath = (base, ...parts) => {
  const sep = String(base).includes('\\') ? '\\' : '/';
  return [String(base).replace(/[\\/]+$/, ''), ...parts].join(sep);
};

/** Loads the component state when a Pi conversation is on screen (per active library; `ensure` dedupes). */
export function ensureLoaded() {
  void ensurePi();
}

function componentHtml(c) {
  const st = piComponent.status;
  const err = piComponent.error;
  const failed = err && !st ? `<p class="t-meta" role="alert">${esc(errText(err) || t('chats.pi_status_failed'))}</p><div class="chips"><button type="button" class="btn btn-outline sm" data-action="pi-status-retry">${t('chats.pi_status_retry')}</button></div>` : '';
  if (!st) {
    if (failed) return failed;
    return `<p class="t-meta chat-pi-checking" role="status">${ico('loader', true)}<span>${t('chats.pi_checking')}</span></p>`;
  }
  if (!st.supported) {
    return `<div class="notice chat-pi-notice">${ico('info')}<span>${t('chats.pi_unsupported')}</span></div>`;
  }
  if (st.installed) {
    const version = st.version || st.pinned_version || '';
    return `<p class="t-meta chat-pi-installed" role="status">${ico('check', true)}<span>${esc(t('chats.pi_installed', { version }))}</span></p>`;
  }
  const size = Number(st.download_bytes || st.asset?.size) || 0;
  const task = piComponent.task;
  const busy = piComponent.starting || (task && task.state === 'running');
  if (busy) {
    const pct = task && Number.isFinite(Number(task.pct)) ? Math.max(0, Math.min(1, Number(task.pct))) : 0;
    const total = Number(task?.bytes_total) || size;
    const done = Number(task?.bytes_done);
    const bytes = done >= 0 && total > 0 && Number.isFinite(done) ? ` · ${esc(Number(done).toLocaleString())} / ${esc(total.toLocaleString())} B` : '';
    const cancelling = piComponent.cancelling;
    return `<div class="chat-pi-install" role="status">
      <p class="t-meta">${esc(t('chats.pi_installing'))} <span id="pi-install-pct">${esc(t('chats.pi_install_percent', { pct: Math.round(pct * 100) }))}</span>${bytes}</p>
      <div class="bar" id="pi-install-bar" data-p="${pct.toFixed(3)}" role="progressbar" aria-valuenow="${Math.round(pct * 100)}" aria-valuemin="0" aria-valuemax="100" aria-label="${ta('chats.pi_installing')}"><i></i></div>
      <div class="chips"><button type="button" class="btn btn-ghost sm" data-action="pi-install-cancel"${cancelling ? ' aria-disabled="true"' : ''}>${esc(t(cancelling ? 'chats.pi_cancelling' : 'chats.pi_cancel_download'))}</button></div>
      ${err ? `<p class="t-meta" role="alert">${esc(errText(err))}</p>` : ''}
    </div>`;
  }
  const intro = th('chats.pi_download_intro', { version: st.pinned_version || '', size });
  const cancelled = piComponent.cancelled ? `<p class="t-meta" role="status">${esc(t('chats.pi_cancelled'))}</p>` : '';
  const error = err ? `<p class="t-meta chat-pi-error" role="alert">${esc(errText(err))}</p>` : '';
  return `<div class="chat-pi-install">
    <div class="notice chat-pi-notice">${ico('download')}<div class="grow"><p class="t-item">${intro}</p>${cancelled}${error}</div></div>
    <div class="chips"><button type="button" class="btn btn-primary sm" data-action="pi-install">${ico('download', true)}<span>${esc(t(piComponent.cancelled || err ? 'chats.pi_download_again' : 'chats.pi_download_button', { size }))}</span></button></div>
  </div>`;
}

function workspaceHtml(c) {
  const ws = workspaceOf(c);
  const dis = editing(c) ? ' disabled' : '';
  const base = S.settings?.data_dir || '';
  const defaultPath = !ws && base && c.cid != null ? joinPath(base, 'agent-workspaces', String(c.cid)) : '';
  const name = ws ? (ws.split(/[\\/]/).filter(Boolean).at(-1) || ws) : t('chats.pi_workspace_default_name');
  const shown = ws || defaultPath || t('chats.pi_workspace_default_hint');
  const title = shown;
  return `<div class="chat-pi-workspace" role="group" aria-label="${ta('chats.pi_workspace')}">
    <span class="chat-pi-ws-icon" aria-hidden="true">${ico('folder')}</span>
    <div class="grow">
      <span class="t-meta">${t('chats.pi_workspace')}</span>
      <span class="chat-pi-ws-name" title="${esc(title)}">${esc(name)}</span>
      <code class="mono chat-pi-ws-path" title="${esc(title)}" dir="auto">${esc(shown)}</code>
    </div>
    <div class="chips">
      <button type="button" class="btn btn-outline sm" data-action="pi-workspace-pick"${dis}>${ico('folder', true)}<span>${t('chats.pi_workspace_choose')}</span></button>
      <button type="button" class="btn btn-ghost sm" data-action="pi-workspace-default"${dis || !ws ? ' disabled' : ''}>${t('chats.pi_workspace_use_default')}</button>
    </div>
  </div>`;
}

/** The mode switch and, in Pi mode, the component panel, working folder, tools switch and loaded project notes. */
export function barHtml(c) {
  const mode = modeOf(c);
  const temp = c.temporary;
  const canEdit = !editing(c);
  const opt = (value, inner) => {
    const on = mode === value, off = !canEdit || (value === 'pi' && temp);
    return `<label class="chat-mode-opt"><input type="radio" name="chat-mode" data-pi-mode="${value}"${on ? ' checked' : ''}${off ? ' disabled' : ''}><span>${inner}</span></label>`;
  };
  const sw = `<div class="chat-pi-bar">
    <div class="chat-pi-mode">
      <span class="lbl">${t('chats.pi_mode_label')}</span>
      <div class="seg chat-mode-seg" role="radiogroup" aria-label="${ta('chats.pi_mode_label')}">
        ${opt('chat', esc(t('chats.pi_mode_chat')))}
        ${opt('pi', `${esc(t('chats.pi_mode_pi'))}<span class="badge plain sand chat-beta">${esc(t('chats.pi_beta'))}</span>`)}
      </div>
    </div>
    <p class="t-meta chat-pi-beta-note">${t('chats.pi_beta_note')}</p>
    ${temp ? `<p class="t-meta chat-pi-temp-note" role="note">${t('chats.pi_temporary_reason')}</p>` : ''}
  </div>`;
  if (mode !== 'pi') return sw;
  ensureLoaded();
  return `${sw}<div class="chat-pi-panel">${componentHtml(c)}${workspaceHtml(c)}${toolsHtml(c)}${evictedHtml(c)}${contextFilesHtml(c)}</div>`;
}

function toolsHtml(c) {
  const unsupported = templateNoTools(c);
  const on = toolsOn(c) && !unsupported;
  const dis = editing(c) || unsupported ? ' disabled' : '';
  const perm = permissionOf(c);
  const desc = unsupported ? t('chats.pi_template_no_tools') : t(!on ? 'chats.pi_tools_off_desc' : perm === 'read_only' ? 'chats.pi_tools_read_only_desc' : 'chats.pi_tools_on_desc');
  const pdis = editing(c) || unsupported || !on ? ' disabled' : '';
  const opt = (value, label, note) => `<label class="chat-pi-perm-opt${perm === value ? ' on' : ''}"><input type="radio" name="chat-pi-permission" data-pi-permission="${value}"${perm === value ? ' checked' : ''}${pdis}><span class="grow"><b>${label}</b><span class="t-meta">${note}</span></span></label>`;
  return `<div class="chat-pi-tools-row" role="group" aria-label="${ta('chats.pi_tools')}">
    <input type="checkbox" id="chat-pi-tools"${on ? ' checked' : ''}${dis}>
    <label for="chat-pi-tools" class="grow"><b>${t('chats.pi_tools')}</b><span class="t-meta">${esc(desc)}</span></label>
  </div>
  <div class="chat-pi-perm" role="radiogroup" aria-label="${ta('chats.pi_permission')}">
    <span class="t-meta">${t('chats.pi_permission')}</span>
    ${opt('ask', t('chats.pi_perm_ask'), t('chats.pi_perm_ask_desc'))}
    ${opt('read_only', t('chats.pi_perm_read_only'), t('chats.pi_perm_read_only_desc'))}
  </div>`;
}

function evictedHtml(c) {
  const files = Array.isArray(c.piEvicted) ? c.piEvicted.filter((p) => typeof p === 'string' && p) : [];
  if (!files.length) return '';
  return `<div class="notice chat-pi-evicted" role="note">
    <p class="t-meta">${t('chats.pi_evicted_note')}</p>
    <ul>${files.map((p) => `<li><code class="mono" dir="auto">${esc(p)}</code></li>`).join('')}</ul>
  </div>`;
}

function contextFilesHtml(c) {
  const files = Array.isArray(c.piContextFiles) ? c.piContextFiles.filter((p) => typeof p === 'string' && p.trim()) : [];
  if (!files.length) return '';
  return `<div class="chat-pi-context" role="note">
    <p class="t-meta">${t('chats.pi_project_files')} <span>${t('chats.pi_project_files_untrusted')}</span></p>
    <ul>${files.map((p) => `<li><code class="mono" dir="auto">${esc(p)}</code></li>`).join('')}</ul>
  </div>`;
}

/** Why a Pi conversation cannot send right now (null when all entry checks pass). */
export function hindrance(c) {
  if (c.temporary) return 'pi-temporary';
  const target = targets.targetOf(c);
  if (target?.kind === 'service') return 'pi-cloud';
  if (target?.kind === 'local' && targets.fits(target)) {
    const ctx = Number(S.instance?.ctx) || 0;
    if (ctx > 0 && ctx < 8192) return 'pi-context';
  }
  const st = piComponent.status;
  if (!piComponent.loaded && !piComponent.error) ensureLoaded();
  if (!st) return piComponent.error || piComponent.loaded ? 'pi-status-error' : 'pi-checking';
  if (!st.supported) return 'pi-unsupported';
  if (!st.installed) return piComponent.task || piComponent.starting ? 'pi-installing' : 'pi-not-installed';
  return null;
}

/** Persists one mode through the existing conversation settings command. */
export async function setMode(v, mode) {
  if (!v || v.gone) return false;
  if (mode === modeOf(v)) return true;
  if (chats.unread(v)) return false;
  if (v.temporary && mode === 'pi') {
    toast(t('chats.pi_temporary_reason'), 'info');
    return false;
  }
  if (editing(v)) {
    toast(t('chats.pi_switch_idle'), 'info');
    return false;
  }
  const settings = { ...chats.settingsOf(v), mode };
  const ok = await chats.configure(v, settings);
  if (!ok) toast(errText(v.settingsError) || t('chats.pi_switch_failed'), 'error');
  if (mode === 'pi') void ensurePi();
  return ok;
}

async function saveWorkspace(v, workspace) {
  if (!v || v.gone) return false;
  if (editing(v)) {
    toast(t('chats.pi_switch_idle'), 'info');
    return false;
  }
  const settings = { ...chats.settingsOf(v), mode: 'pi', workspace };
  const ok = await chats.configure(v, settings);
  if (!ok) toast(errText(v.settingsError) || t('chats.pi_workspace_failed'), 'error');
  return ok;
}

async function pickWorkspace(v) {
  if (editing(v)) {
    toast(t('chats.pi_switch_idle'), 'info');
    return false;
  }
  let path;
  try {
    path = await api.pickFolder();
  } catch (e) {
    toast(errText(e) || t('chats.pi_workspace_failed'), 'error');
    return false;
  }
  if (typeof path !== 'string' || !path.trim()) return false;
  return saveWorkspace(v, path.trim());
}

export function onChange(e) {
  const tgt = e.target;
  if (tgt?.id === 'chat-pi-tools') {
    void saveTools(S.chat, !!tgt.checked);
    return true;
  }
  if (tgt?.dataset?.piPermission) {
    if (tgt.checked === false) return true;
    void savePermission(S.chat, tgt.dataset.piPermission);
    return true;
  }
  if (!tgt?.dataset?.piMode) return false;
  if (tgt.checked === false) return true;
  void setMode(S.chat, tgt.dataset.piMode);
  return true;
}

async function savePermission(v, permission) {
  if (!v || v.gone) return false;
  if (editing(v)) {
    toast(t('chats.pi_switch_idle'), 'info');
    return false;
  }
  const settings = { ...chats.settingsOf(v), pi_permission: permission === 'read_only' ? 'read_only' : 'ask' };
  const ok = await chats.configure(v, settings);
  if (!ok) toast(errText(v.settingsError) || t('chats.pi_permission_failed'), 'error');
  return ok;
}

async function saveTools(v, on) {
  if (!v || v.gone) return false;
  if (editing(v)) {
    toast(t('chats.pi_switch_idle'), 'info');
    return false;
  }
  const settings = { ...chats.settingsOf(v), pi_tools: !!on };
  const ok = await chats.configure(v, settings);
  if (!ok) toast(errText(v.settingsError) || t('chats.pi_tools_failed'), 'error');
  return ok;
}

export const actions = {
  'pi-mode-chat'() { return setMode(S.chat, 'chat'); },
  'pi-install'() { return piComponentInstall(); },
  'pi-install-cancel'() { return cancelPi(); },
  'pi-status-retry'() { piComponent.error = null; return ensurePi(true); },
  'pi-workspace-pick'() { return pickWorkspace(S.chat); },
  'pi-workspace-default'() { return saveWorkspace(S.chat, null); },
};

async function piComponentInstall() {
  const res = await installPi();
  if (!res.ok && res.error) toast(errText(res.error), 'error');
  return res;
}
