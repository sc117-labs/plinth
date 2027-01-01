// Pi Agent mode of a chat: the per-conversation Chat | Pi Agent switch, the beta / no-tools note, the optional
// component (size, explicit download, progress, cancel) and the always-visible working folder. Only local models are
// supported by this version; cloud targets and contexts below 8192 are explained before anything is sent.
import { esc, ico, infoButton, infoLine, toast, errParts, openDlg, closeDlg } from '../../util.js';
import { S } from '../../store.js';
import { t, th, ta } from '../../i18n.js';
import { api } from '../../api.js';
import * as chats from './chats.js';
import * as targets from './targets.js';
import { templateNoTools } from './tools.js';
import { piComponent, ensure as ensurePi, install as installPi, cancel as cancelPi } from '../../pi-component.js';
import * as prompts from '../../prompts.js';
import { promptPickerHtml } from '../../prompts.js';

export const modeOf = (v) => (chats.settingsOf(v)?.mode === 'pi' ? 'pi' : 'chat');
export const isPi = (v) => modeOf(v) === 'pi';
export const workspaceOf = (v) => {
  const w = chats.settingsOf(v)?.workspace;
  return typeof w === 'string' && w.trim() ? w.trim() : null;
};
/** Whether this conversation's Pi tools are on; absent means on. */
export const toolsOn = (v) => chats.settingsOf(v)?.pi_tools !== false;
/** Read-only, ask every time (default), or full access. A brand-new conversation uses this PC's default setting when
 *  the conversation has no explicit permission yet. */
export const permissionOf = (v) => {
  const p = chats.settingsOf(v)?.pi_permission;
  if (p === 'read_only' || p === 'full' || p === 'ask') return p;
  return v?.cid == null && S.settings?.pi_full_default === true ? 'full' : 'ask';
};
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
  // A path breaks after its separators, not in the middle of a folder name.
  const shownHtml = esc(shown).replace(/([\\/])/g, '$1<wbr>');
  return `<div class="chat-pi-workspace" role="group" aria-label="${ta('chats.pi_workspace')}">
    <span class="chat-pi-ico" aria-hidden="true">${ico('folder')}</span>
    <div class="chat-pi-text">
      <b>${t('chats.pi_workspace')}</b>
      <span class="chat-pi-ws-name">${esc(name)}</span>
      <code class="mono chat-pi-ws-path" title="${esc(shown)}" dir="auto">${shownHtml}</code>
      <div class="chips">
        <button type="button" class="btn btn-outline sm" data-action="pi-workspace-pick"${dis}>${t('chats.pi_workspace_choose')}</button>
        <button type="button" class="btn btn-ghost sm" data-action="pi-workspace-default"${dis || !ws ? ' disabled' : ''}>${t('chats.pi_workspace_use_default')}</button>
      </div>
    </div>
  </div>`;
}

const PERM_ICON = { ask: 'chat', read_only: 'eye', full: 'bolt' };

/** The mode switch and, in Pi mode, the button of the Pi drawer. Only what has to be seen while chatting stays here: a missing
 *  component with its download, and the notice that old changes can no longer be undone. */
export function barHtml(c) {
  const mode = modeOf(c);
  const temp = c.temporary;
  const canEdit = !editing(c);
  const opt = (value, inner) => {
    const on = mode === value, off = !canEdit || (value === 'pi' && temp);
    return `<label class="chat-mode-opt"><input type="radio" name="chat-mode" data-pi-mode="${value}"${on ? ' checked' : ''}${off ? ' disabled' : ''}><span>${inner}</span></label>`;
  };
  let state = '';
  if (mode === 'pi') {
    const off = !toolsOn(c) || templateNoTools(c);
    const perm = permissionOf(c);
    const label = off ? t('chats.pi_tools_off_short') : t(`chats.pi_perm_${perm}`);
    state = `<button type="button" class="btn btn-pebble sm" id="chat-pi-open" popovertarget="chat-pi-drawer" aria-haspopup="dialog" title="${ta('chats.pi_settings')}">${ico(off ? 'tuning' : PERM_ICON[perm], true)}<span>${esc(label)}</span>${ico('chevron-right', true)}</button>`;
    if (!off && perm === 'full') state += `<span class="t-meta chat-pi-risk">${ico('warning', true)}${t('chats.pi_full_risk')}</span>`;
  }
  if (mode === 'pi') void prompts.ensure();
  const prompt = mode === 'pi' ? promptPickerHtml('pi', { inline: true, withLabel: true }) : '';
  const sw = `<div class="chat-pi-bar">
    <div class="chat-pi-mode">
      <span class="lbl">${t('chats.pi_mode_label')}</span>
      <div class="seg chat-mode-seg" role="radiogroup" aria-label="${ta('chats.pi_mode_label')}">
        ${opt('chat', esc(t('chats.pi_mode_chat')))}
        ${opt('pi', `${esc(t('chats.pi_mode_pi'))}<span class="badge plain sand chat-beta">${esc(t('chats.pi_beta'))}</span>`)}
      </div>
      ${infoButton(t('chats.pi_about'), infoLine('eye', t('chats.pi_about_read')) + infoLine('chat', t('chats.pi_about_ask')) + infoLine('flask', t('chats.pi_about_beta')))}
      ${state}
      ${prompt}
    </div>
    ${temp ? `<p class="t-meta chat-pi-temp-note" role="note">${t('chats.pi_temporary_reason')}</p>` : ''}
  </div>`;
  if (mode !== 'pi') return sw;
  ensureLoaded();
  const install = piComponent.status?.installed ? '' : componentHtml(c);
  return `${sw}${install}${evictedHtml(c)}`;
}

/** What the drawer holds; empty outside Pi mode. */
export function panelHtml(c) {
  if (modeOf(c) !== 'pi') return '';
  return `<div class="chat-pi-panel">
    <header class="chat-pi-head"><h2 class="t-card">${t('chats.pi_settings')}</h2>
      <button type="button" class="icon-btn" popovertarget="chat-pi-drawer" popovertargetaction="hide" aria-label="${ta('common.close')}" title="${ta('common.close')}">${ico('close', true)}</button></header>
    ${workspaceHtml(c)}${toolsHtml(c)}${contextFilesHtml(c)}${piComponent.status?.installed ? componentHtml(c) : ''}
  </div>`;
}

function toolsHtml(c) {
  const unsupported = templateNoTools(c);
  const on = toolsOn(c) && !unsupported;
  const dis = editing(c) || unsupported ? ' disabled' : '';
  const perm = permissionOf(c);
  const desc = t(unsupported ? 'chats.pi_template_no_tools' : on ? 'chats.pi_tools_on_desc' : 'chats.pi_tools_off_desc');
  const pdis = editing(c) || unsupported || !on ? ' disabled' : '';
  const text = (name, line) => `<span class="chat-pi-text"><b>${name}</b><span class="t-meta">${line}</span></span>`;
  const tile = (icon) => `<span class="chat-pi-ico" aria-hidden="true">${ico(icon)}</span>`;
  const opt = (value) => `<label class="chat-pi-perm-opt${perm === value ? ' on' : ''}"><input type="radio" name="chat-pi-permission" data-pi-permission="${value}"${perm === value ? ' checked' : ''}${pdis}>${tile(PERM_ICON[value])}${text(t(`chats.pi_perm_${value}`), `${t(`chats.pi_perm_${value}_desc`)}${value === 'full' ? `<span class="chat-pi-risk">${ico('warning', true)}${t('chats.pi_full_risk')}</span>` : ''}`)}<span class="chat-pi-mark" aria-hidden="true">${ico('check', true)}</span></label>`;
  const fullDefault = S.settings?.pi_full_default === true;
  return `<label class="switch chat-pi-row chat-pi-tools-row"><input type="checkbox" id="chat-pi-tools" aria-label="${ta('chats.pi_tools')}"${on ? ' checked' : ''}${dis}>${tile('terminal')}${text(t('chats.pi_tools'), esc(desc))}<span class="track"></span></label>
  <div class="chat-pi-perm" role="radiogroup" aria-label="${ta('chats.pi_permission')}">
    <span class="title-info"><span class="t-meta">${t('chats.pi_permission')}</span>${rulesHtml()}</span>
    ${opt('ask')}${opt('read_only')}${opt('full')}
  </div>
  <label class="switch chat-pi-row chat-pi-full-default"><input type="checkbox" id="chat-pi-full-default" data-pi-full-default${fullDefault ? ' checked' : ''}${pdis}><span class="chat-pi-text"><b>${t('chats.pi_full_default')}</b></span><span class="track"></span></label>`;
}

/** The complete rules, behind one entry. */
function rulesHtml() {
  const icons = { read: 'eye', ask: 'chat', search: 'search', full: 'bolt', off: 'tuning', sandbox: 'warning' };
  return infoButton(`${t('chats.pi_permission')} · ${t('hub.details')}`, `<div class="chat-pi-rules">${Object.entries(icons).map(([k, icon]) => infoLine(icon, t(`chats.pi_rule_${k}`))).join('')}</div>`);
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
  if (prompts.onChange(e)) return true;
  const tgt = e.target;
  if (tgt?.id === 'chat-pi-tools') {
    void saveTools(S.chat, !!tgt.checked);
    return true;
  }
  if (tgt?.dataset?.piPermission) {
    if (tgt.checked === false) return true;
    void choosePermission(S.chat, tgt.dataset.piPermission);
    return true;
  }
  if (tgt?.dataset?.piFullDefault !== undefined) {
    void saveFullDefault(S.chat, !!tgt.checked);
    return true;
  }
  if (!tgt?.dataset?.piMode) return false;
  if (tgt.checked === false) return true;
  void setMode(S.chat, tgt.dataset.piMode);
  return true;
}

function syncPermissionInputs() {
  const perm = permissionOf(S.chat);
  for (const input of document.querySelectorAll?.('[data-pi-permission]') || []) {
    input.checked = input.dataset?.piPermission === perm;
  }
  const box = document.querySelector?.('#chat-pi-full-default');
  if (box) box.checked = S.settings?.pi_full_default === true;
}

async function choosePermission(v, permission) {
  if (!v || v.gone) return false;
  if (editing(v)) {
    toast(t('chats.pi_switch_idle'), 'info');
    syncPermissionInputs();
    chats.changed();
    return false;
  }
  if (permission === permissionOf(v)) return true;
  if (permission === 'full' && S.settings?.pi_full_ack !== true) {
    openFullDialog(v, 'permission');
    return false;
  }
  return savePermission(v, permission);
}

async function savePermission(v, permission) {
  if (!v || v.gone) return false;
  if (editing(v)) {
    toast(t('chats.pi_switch_idle'), 'info');
    syncPermissionInputs();
    chats.changed();
    return false;
  }
  const next = permission === 'read_only' || permission === 'full' ? permission : 'ask';
  const settings = { ...chats.settingsOf(v), pi_permission: next };
  const ok = await chats.configure(v, settings);
  if (!ok) toast(errText(v.settingsError) || t('chats.pi_permission_failed'), 'error');
  syncPermissionInputs();
  return ok;
}

/* ---------- full access warning dialog and new-conversation default ---------- */

let fullDialog = null;
let drawerWasOpen = false;
let drawerReturn = null;
const drawer = () => document.querySelector?.('#chat-pi-drawer');
const drawerOpen = () => { try { return drawer()?.matches?.(':popover-open') === true; } catch { return false; } };
const DRAWER_FOCUS = 'button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), a[href], [tabindex]:not([tabindex="-1"])';
const drawerFocusables = (box) => [...(box?.querySelectorAll?.(DRAWER_FOCUS) || [])].filter((el) =>
  !el.disabled && !el.hidden && !(typeof el.getClientRects === 'function' && el.getClientRects().length === 0));
if (typeof document !== 'undefined') {
  // The drawer sits over the page with a scrim, so its focus enters it when shown and stays inside on Tab.
  document.addEventListener('toggle', (e) => {
    if (e.target?.id !== 'chat-pi-drawer') return;
    const box = e.target;
    if (e.newState === 'open') {
      const at = document.activeElement;
      drawerReturn = at && at !== box && !box.contains?.(at) ? at : document.querySelector?.('#chat-pi-open') || null;
      const first = drawerFocusables(box)[0];
      (first || box).focus?.({ preventScroll: true });
    } else if (e.newState === 'closed') {
      const back = drawerReturn; drawerReturn = null;
      const at = document.activeElement;
      if (back?.isConnected && !document.querySelector?.('dialog[open]') && (!at || at === document.body || at === box || box.contains?.(at))) back.focus?.({ preventScroll: true });
    }
  }, true);
}
export function onKey(e) {
  if (e.key !== 'Tab' || !drawerOpen()) return false;
  const box = drawer(), items = drawerFocusables(box);
  if (!items.length) { e.preventDefault(); box.focus?.({ preventScroll: true }); return true; }
  const i = items.indexOf(document.activeElement);
  if (i !== -1 && (e.shiftKey ? i > 0 : i < items.length - 1)) return false;
  e.preventDefault();
  (e.shiftKey ? items[items.length - 1] : items[0]).focus({ preventScroll: true });
  return true;
}
function reopenDrawer() {
  if (!drawerWasOpen) return;
  drawerWasOpen = false;
  try { drawer()?.showPopover?.(); } catch { /* already open, or the page is gone */ }
}

function fullDialogEl() {
  let dlg = document.getElementById?.('dlg-pi-full') ?? document.querySelector?.('#dlg-pi-full');
  if (!dlg) {
    dlg = document.createElement('dialog');
    dlg.setAttribute('id', 'dlg-pi-full');
    dlg.setAttribute('class', 'chat-tool-dialog chat-pi-full-dialog');
    document.body.append(dlg);
  }
  return dlg;
}

function closeFullDialogEl() {
  const dlg = document.querySelector?.('#dlg-pi-full');
  if (!dlg) return;
  if (typeof dlg.close === 'function') { try { if (dlg.open) closeDlg(dlg); } catch { /* already closed */ } }
  dlg.removeAttribute?.('open');
}

function paintFullDialog(v, intent, defaultChecked) {
  const dlg = fullDialogEl();
  dlg.setAttribute('aria-labelledby', 'pi-full-title');
  dlg.innerHTML = `<div class="in chat-pi-full-confirm">
    <h2 class="t-section" id="pi-full-title">${t('chats.pi_full_dialog_title')}</h2>
    <p class="t-meta">${t('chats.pi_full_dialog_intro')}</p>
    <ul class="chat-pi-full-points">
      <li>${t('chats.pi_full_point_files')}</li>
      <li>${t('chats.pi_full_point_commands')}</li>
      <li><b>${t('chats.pi_full_point_not_sandbox')}</b></li>
      <li>${t('chats.pi_full_point_undo')}</li>
      <li>${t('chats.pi_full_point_injection')}</li>
    </ul>
    <label class="chat-pi-full-default-opt"><input type="checkbox" id="pi-full-default-check"${defaultChecked ? ' checked' : ''}><span class="grow">${t('chats.pi_full_default')}</span></label>
    <div class="foot chat-tool-foot"><span class="t-meta chat-tool-esc">${t('chats.tool_enter_cancels')}</span><button type="button" class="btn btn-ghost" id="pi-full-cancel" data-action="pi-full-cancel">${t('common.cancel')}</button><button type="button" class="btn btn-primary" id="pi-full-confirm" data-action="pi-full-confirm">${esc(t(intent === 'default' ? 'chats.pi_full_default_confirm' : 'chats.pi_full_confirm'))}</button></div>
  </div>`;
}

function openFullDialog(v, intent) {
  if (!v || v.gone) return;
  fullDialog = { v, intent, busy: false };
  try { drawerWasOpen = drawer()?.matches?.(':popover-open') === true; } catch { drawerWasOpen = false; }
  paintFullDialog(v, intent, intent === 'default' ? true : S.settings?.pi_full_default === true);
  const dlg = fullDialogEl();
  try { openDlg(dlg); } catch { /* test DOM */ }
  if (!dlg.open) dlg.setAttribute('open', '');
  dlg.querySelector('#pi-full-cancel')?.focus();
}

function cancelFullDialog() {
  if (!fullDialog) return;
  fullDialog = null;
  closeFullDialogEl();
  syncPermissionInputs();
  chats.changed();
  reopenDrawer();
}

async function setUiPrefs(patch) {
  try {
    const res = await api.setSettings(patch);
    S.settings = res && typeof res === 'object' && Object.hasOwn(res, 'pi_full_default') ? res : { ...(S.settings || {}), ...patch };
    return true;
  } catch (e) {
    toast(errText(e) || t('chats.pi_full_default_failed'), 'error');
    return false;
  }
}

async function confirmFullDialog() {
  if (!fullDialog || fullDialog.busy) return false;
  const { v, intent } = fullDialog;
  const checked = document.querySelector?.('#pi-full-default-check')?.checked === true;
  fullDialog.busy = true;
  try {
    if (intent === 'permission') {
      const ok = await savePermission(v, 'full');
      if (!ok) return false;
    }
    const saved = await setUiPrefs({ pi_full_default: checked, pi_full_ack: true });
    if (!saved) return false;
    fullDialog = null;
    closeFullDialogEl();
    syncPermissionInputs();
    chats.changed();
    reopenDrawer();
    return true;
  } finally {
    if (fullDialog) fullDialog.busy = false;
  }
}

async function saveFullDefault(v, on) {
  if (!v || v.gone) return false;
  if (editing(v)) {
    toast(t('chats.pi_switch_idle'), 'info');
    syncPermissionInputs();
    chats.changed();
    return false;
  }
  if (on && S.settings?.pi_full_ack !== true) {
    openFullDialog(v, 'default');
    return false;
  }
  const ok = await setUiPrefs({ pi_full_default: !!on });
  syncPermissionInputs();
  chats.changed();
  return ok;
}

if (typeof document !== 'undefined') {
  document.addEventListener('close', (e) => {
    if (e.target?.id === 'dlg-pi-full' && fullDialog) {
      fullDialog = null;
      syncPermissionInputs();
      chats.changed();
    }
  }, true);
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
  ...prompts.actions,
  'pi-mode-chat'() { return setMode(S.chat, 'chat'); },
  'pi-install'() { return piComponentInstall(); },
  'pi-install-cancel'() { return cancelPi(); },
  'pi-status-retry'() { piComponent.error = null; return ensurePi(true); },
  'pi-workspace-pick'() { return pickWorkspace(S.chat); },
  'pi-workspace-default'() { return saveWorkspace(S.chat, null); },
  'pi-full-confirm'() { return confirmFullDialog(); },
  'pi-full-cancel'() { cancelFullDialog(); return false; },
  async 'pi-full-exit'() {
    if (editing(S.chat)) { toast(t('chats.pi_switch_idle'), 'info'); return false; }
    return savePermission(S.chat, 'ask');
  },
};

async function piComponentInstall() {
  const res = await installPi();
  if (!res.ok && res.error) toast(errText(res.error), 'error');
  return res;
}
