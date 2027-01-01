// The prompt picker and its small editor dialog, shared by Live and Pi Agent. Custom prompts reuse the Chat assistants
// library; the Plinth default of each mode is view-only and can be copied into a custom prompt. No standing explanation text:
// the picker shows the selection and the pencil opens the editor, where a too-long prompt says so only when it is over.
import { esc, ico, openDlg, closeDlg, errParts, toast } from './util.js';
import { t, ta } from './i18n.js';
import { api } from './api.js';
import { composing } from './compose.js';
import * as assistants from './screens/chat/assistants.js';

export const P = { state: 'unknown', max: 4000, defaults: {}, custom: [], selected: { live: '', pi: '' }, error: null };
let loading = null;
let dialog = null;
let dialogEl = null;
const seenEvents = new WeakSet();
const listeners = new Set();
assistants.onSaved(() => { void ensure(true); });

/** Tells callers that the selected prompt or the custom list changed. */
export function subscribe(fn) { listeners.add(fn); return () => listeners.delete(fn); }

function take(raw) {
  const r = raw && typeof raw === 'object' ? raw : {};
  const defaults = {};
  for (const mode of ['live', 'pi']) {
    const d = r.defaults?.[mode];
    if (d && typeof d.id === 'string' && typeof d.prompt === 'string') defaults[mode] = { id: d.id, prompt: d.prompt };
  }
  const custom = Array.isArray(r.custom)
    ? r.custom.filter((p) => p && typeof p.id === 'string' && typeof p.name === 'string' && typeof p.prompt === 'string').map((p) => ({ id: p.id, name: p.name, prompt: p.prompt }))
    : [];
  const selected = {
    live: typeof r.selected?.live === 'string' ? r.selected.live : (defaults.live?.id || ''),
    pi: typeof r.selected?.pi === 'string' ? r.selected.pi : (defaults.pi?.id || ''),
  };
  return { max: Number.isFinite(Number(r.max)) && Number(r.max) > 0 ? Number(r.max) : P.max, defaults, custom, selected };
}

function applyState(raw) {
  const next = take(raw);
  Object.assign(P, next, { state: 'ready', error: null });
  repaint();
  for (const fn of listeners) { try { fn(); } catch { /* a listener is only a repaint */ } }
}

/** Loads the prompts once (or again after a failure). Resolves with the module state; never rejects. */
export function ensure(force = false) {
  if (P.state === 'ready' && !force) return Promise.resolve(P);
  if (loading) return loading;
  loading = api.promptsGet().then((r) => {
    applyState(r);
  }).catch((error) => {
    if (P.state !== 'ready') P.state = 'failed';
    P.error = error;
    repaint();
  }).finally(() => { loading = null; });
  return loading;
}

export const defaultId = (mode) => P.defaults?.[mode]?.id || '';
export const findCustom = (id) => P.custom.find((p) => p.id === id) || null;
export function selectedId(mode) {
  const id = P.selected?.[mode] || '';
  if (id && (id === defaultId(mode) || findCustom(id))) return id;
  return defaultId(mode);
}
export function nameOf(mode, id) {
  if (id === defaultId(mode)) return t('chats.prompt_default');
  const c = findCustom(id);
  return c ? (c.name.trim() || t('chats.unnamed_assistant')) : t('chats.prompt_default');
}
export function promptOf(mode, id) {
  if (id === defaultId(mode)) return P.defaults?.[mode]?.prompt || '';
  return findCustom(id)?.prompt || '';
}

function pickerInner(mode, withLabel) {
  const disabled = P.state === 'ready' ? '' : ' disabled';
  const current = selectedId(mode);
  let options;
  if (P.state === 'ready') {
    const rows = [`<option value="${esc(defaultId(mode))}"${current === defaultId(mode) ? ' selected' : ''}>${esc(t('chats.prompt_default'))}</option>`];
    for (const c of P.custom) rows.push(`<option value="${esc(c.id)}"${c.id === current ? ' selected' : ''}>${esc(c.name.trim() || t('chats.unnamed_assistant'))}</option>`);
    rows.push(`<option value="__new__">${esc(t('chats.prompt_new_option'))}</option>`);
    options = rows.join('');
  } else {
    options = `<option value="">${esc(t(P.state === 'failed' ? 'chats.prompt_load_failed' : 'chats.prompt_loading'))}</option>`;
  }
  const label = withLabel ? `<span class="lbl prompt-label">${esc(t('chats.prompt'))}</span>` : '';
  return `${label}<div class="prompt-frame">
    <select class="prompt-select" id="prompt-select-${mode}" data-prompt-select="${mode}" aria-label="${ta('chats.prompt')}"${disabled}>${options}</select>
    <button type="button" class="prompt-edit" data-action="prompt-edit" data-mode="${mode}" aria-label="${ta('chats.prompt_edit')}" title="${ta('chats.prompt_edit')}"${disabled}>${ico('edit', true)}</button>
  </div>`;
}

/** One framed selector (select + pencil). `inline` puts the label beside it, matching the Pi mode row. */
export function promptPickerHtml(mode, { inline = false, withLabel = false } = {}) {
  return `<div class="prompt-picker-slot${inline ? ' prompt-picker-inline' : ''}" data-prompt-slot="${mode}"${withLabel ? ' data-prompt-label="1"' : ''}>${pickerInner(mode, withLabel)}</div>`;
}

function repaint() {
  if (typeof document === 'undefined') return;
  for (const slot of document.querySelectorAll?.('[data-prompt-slot]') || []) {
    const mode = slot.dataset?.promptSlot;
    if (mode !== 'live' && mode !== 'pi') continue;
    const active = document.activeElement;
    const focused = !!active && slot.contains?.(active);
    slot.innerHTML = pickerInner(mode, slot.dataset?.promptLabel === '1');
    if (focused) slot.querySelector?.('select')?.focus?.({ preventScroll: true });
  }
}

async function choose(mode, id, select) {
  if (!id || id === selectedId(mode)) { repaint(); return; }
  const previous = selectedId(mode);
  try {
    applyState(await api.promptsSelect(mode, id));
  } catch (e) {
    const p = errParts(e);
    toast(p.what || t('chats.prompt_save_failed'), 'error');
    if (select?.isConnected) select.value = previous;
    repaint();
  }
}

export function onChange(e) {
  if (seenEvents.has(e)) return false;
  const select = e.target?.closest?.('[data-prompt-select]') || (e.target?.matches?.('[data-prompt-select]') ? e.target : null);
  if (!select) return false;
  seenEvents.add(e);
  const mode = select.dataset.promptSelect;
  if (select.value === '__new__') {
    select.value = selectedId(mode);
    void openEditor(mode, { kind: 'new' });
    return true;
  }
  void choose(mode, select.value, select);
  return true;
}

/* ---------- the small editor dialog ---------- */

function el() {
  if (dialogEl) return dialogEl;
  dialogEl = document.createElement('dialog');
  dialogEl.setAttribute('id', 'dlg-prompt');
  dialogEl.setAttribute('class', 'chat-tool-dialog prompt-dialog');
  dialogEl.setAttribute('aria-labelledby', 'prompt-dialog-title');
  dialogEl.addEventListener('input', onDialogInput);
  dialogEl.addEventListener('compositionend', onDialogCompositionEnd);
  dialogEl.addEventListener('keydown', onDialogKey);
  dialogEl.addEventListener('close', () => { if (dialog) { dialog = null; repaint(); } });
  document.body.append(dialogEl);
  return dialogEl;
}

function lengthOf(text) { return [...String(text || '')].length; }

function isOver() { return !!dialog && lengthOf(dialog.prompt) > P.max; }

function renderDialog() {
  const d = dialog;
  const dlg = el();
  const builtin = d.builtin;
  const title = builtin ? t('chats.prompt_default_title') : d.id ? t('chats.prompt_edit') : t('chats.prompt_new_title');
  const ro = builtin ? ' readonly' : '';
  const over = isOver();
  const deleteBtn = !builtin && d.id
    ? `<button type="button" class="btn btn-ghost prompt-delete" data-action="prompt-delete">${ico('trash', true)}<span>${esc(t('chats.delete'))}</span></button>`
    : '';
  const foot = builtin
    ? `<button type="button" class="btn btn-outline" data-action="prompt-copy">${ico('copy', true)}<span>${esc(t('chats.prompt_copy_default'))}</span></button><span class="grow"></span>
       <button type="button" class="btn btn-primary" data-action="prompt-close">${esc(t('common.close'))}</button>`
    : `${deleteBtn}<span class="grow"></span><button type="button" class="btn btn-ghost" data-action="prompt-close">${esc(t('common.cancel'))}</button>
       <button type="button" class="btn btn-primary" id="prompt-save" data-action="prompt-save"${over || d.busy ? ' disabled' : ''}>${esc(t('common.save'))}</button>`;
  dlg.innerHTML = `<div class="in prompt-dialog-in">
    <header class="chat-dialog-head"><h2 class="t-card" id="prompt-dialog-title">${esc(title)}</h2>
      <button type="button" class="icon-btn" data-action="prompt-close" aria-label="${ta('common.close')}" title="${ta('common.close')}">${ico('close', true)}</button></header>
    <label class="chat-field"><span>${esc(t('chats.prompt_name'))}</span>
      <input class="input" id="prompt-name" maxlength="100" autocomplete="off" spellcheck="false" value="${esc(d.name)}"${ro} placeholder="${ta(builtin ? 'chats.prompt_default' : 'chats.prompt_name_placeholder')}"${builtin ? ' aria-readonly="true"' : ''}></label>
    <label class="chat-field"><span>${esc(t('chats.prompt_text'))}</span>
      <textarea class="input prompt-text" id="prompt-prompt" rows="10" spellcheck="false"${ro} placeholder="${ta(builtin ? 'chats.prompt_default' : 'chats.prompt_text_placeholder')}"${builtin ? ' aria-readonly="true"' : ''}>${esc(d.prompt)}</textarea></label>
    <p class="chat-wrong prompt-too-long" id="prompt-too-long" role="alert"${over ? '' : ' hidden'}>${over ? esc(t('chats.prompt_too_long', { max: P.max })) : ''}</p>
    <p class="chat-wrong prompt-error" id="prompt-error" role="alert">${esc(d.error || '')}</p>
    <div class="foot chat-tool-foot prompt-foot">${foot}</div>
  </div>`;
}

function syncDialogFields() {
  if (!dialog || !dialogEl) return;
  const msg = dialogEl.querySelector('#prompt-too-long');
  const over = isOver();
  if (msg) { msg.hidden = !over; msg.textContent = over ? t('chats.prompt_too_long', { max: P.max }) : ''; }
  const save = dialogEl.querySelector('#prompt-save');
  if (save) save.disabled = !!dialog.busy || over;
  const err = dialogEl.querySelector('#prompt-error');
  if (err) err.textContent = dialog.error || '';
  for (const b of dialogEl.querySelectorAll?.('[data-action="prompt-save"], [data-action="prompt-delete"]') || []) b.setAttribute('aria-busy', dialog.busy ? 'true' : 'false');
}

function readDialogFields() {
  if (!dialog || !dialogEl) return;
  const name = dialogEl.querySelector('#prompt-name');
  const prompt = dialogEl.querySelector('#prompt-prompt');
  if (name && typeof name.value === 'string') dialog.name = name.value;
  if (prompt && typeof prompt.value === 'string') dialog.prompt = prompt.value;
}

function onDialogInput(e) {
  if (!dialog || composing(e)) return;
  const id = e.target?.id;
  if (id === 'prompt-name') dialog.name = e.target.value;
  else if (id === 'prompt-prompt') dialog.prompt = e.target.value;
  else return;
  dialog.error = '';
  syncDialogFields();
}

// Safari can deliver the final input before compositionend; read the visible values once the composition closes.
function onDialogCompositionEnd() {
  if (!dialog) return;
  readDialogFields();
  dialog.error = '';
  syncDialogFields();
}

function onDialogKey(e) {
  if (!dialog || e.key !== 'Enter' || !(e.ctrlKey || e.metaKey) || dialog.builtin) return;
  e.preventDefault();
  void saveDialog();
}

function errorLine(e) {
  if (e?.code === 'chat_prompt_too_long') return t('chats.prompt_too_long', { max: e.params?.max || P.max });
  const p = errParts(e);
  return p.what || t('chats.prompt_save_failed');
}

/** Opens the editor for the current custom/default prompt, or a blank new one. */
export async function openEditor(mode, { kind = 'edit', id = null, name = '', prompt = '' } = {}) {
  if (P.state !== 'ready') await ensure();
  if (P.state !== 'ready') return;
  if (kind === 'new') {
    dialog = { mode, id: null, builtin: false, name, prompt, busy: false, error: '' };
  } else {
    const target = id || selectedId(mode);
    const def = P.defaults?.[mode];
    if (target === def?.id) {
      dialog = { mode, id: target, builtin: true, name: t('chats.prompt_default'), prompt: def.prompt || '', busy: false, error: '' };
    } else {
      const c = findCustom(target);
      if (!c) dialog = { mode, id: def?.id || null, builtin: true, name: t('chats.prompt_default'), prompt: def?.prompt || '', busy: false, error: '' };
      else dialog = { mode, id: c.id, builtin: false, name: c.name || '', prompt: c.prompt || '', busy: false, error: '' };
    }
  }
  renderDialog();
  const dlg = el();
  try { openDlg(dlg); } catch { /* test DOM */ }
  if (!dlg.open) dlg.setAttribute('open', '');
  if (dialog.builtin) dlg.querySelector('[data-action="prompt-copy"]')?.focus?.();
  else {
    const field = dlg.querySelector('#prompt-name');
    field?.focus?.();
    if (kind === 'new') field?.select?.();
  }
}

function closeEditor() {
  const dlg = dialogEl;
  dialog = null;
  if (dlg?.open) closeDlg(dlg);
  repaint();
}

async function saveDialog() {
  if (!dialog || dialog.busy || dialog.builtin) return;
  readDialogFields();
  const d = dialog;
  const name = d.name.trim();
  if (!name) { d.error = t('chats.needs_name'); syncDialogFields(); dialogEl.querySelector('#prompt-name')?.focus?.(); return; }
  if (!d.prompt.trim()) { d.error = t('chats.needs_text'); syncDialogFields(); dialogEl.querySelector('#prompt-prompt')?.focus?.(); return; }
  if (lengthOf(d.prompt) > P.max) { syncDialogFields(); return; }
  d.busy = true;
  d.error = '';
  syncDialogFields();
  try {
    const saved = await api.promptsSave({ ...(d.id ? { id: d.id } : {}), name, prompt: d.prompt });
    applyState(saved);
    // The custom prompts live in the Chat assistants file; refresh that page's whole-library cache so its next save
    // cannot send a stale copy that drops this prompt or reverts an edit.
    await assistants.again().catch(() => {});
    // If the person dismissed this editor and opened another while the save was in flight, leave the replacement
    // editor and its draft alone; only apply the selection and close when this is still the open editor.
    if (dialog === d) {
      const savedId = typeof saved?.saved_id === 'string' ? saved.saved_id : '';
      if (savedId) applyState(await api.promptsSelect(d.mode, savedId));
      if (dialog === d) {
        dialog = null;
        const dlg = dialogEl;
        if (dlg?.open) closeDlg(dlg);
        repaint();
      }
    }
  } catch (e) {
    if (dialog === d) { d.busy = false; d.error = errorLine(e); syncDialogFields(); }
  }
}

async function deleteDialog() {
  if (!dialog || dialog.busy || dialog.builtin || !dialog.id) return;
  const d = dialog;
  d.busy = true;
  d.error = '';
  syncDialogFields();
  try {
    applyState(await api.promptsDelete(d.id));
    await assistants.again().catch(() => {});
    if (dialog === d) {
      dialog = null;
      const dlg = dialogEl;
      if (dlg?.open) closeDlg(dlg);
      repaint();
    }
  } catch (e) {
    if (dialog === d) { d.busy = false; d.error = errParts(e).what || t('chats.prompt_delete_failed'); syncDialogFields(); }
  }
}

function copyDialog() {
  if (!dialog || !dialog.builtin) return;
  const def = P.defaults?.[dialog.mode];
  dialog = {
    mode: dialog.mode, id: null, builtin: false,
    name: t('chats.prompt_copy_name', { name: t('chats.prompt_default') }).slice(0, 100),
    prompt: def?.prompt || dialog.prompt, busy: false, error: '',
  };
  renderDialog();
  const field = dialogEl?.querySelector('#prompt-name');
  field?.focus?.();
  field?.select?.();
  syncDialogFields();
}

export const actions = {
  'prompt-edit'(b) { return openEditor(b?.dataset?.mode === 'pi' ? 'pi' : 'live'); },
  'prompt-close'() { closeEditor(); },
  'prompt-save'() { return saveDialog(); },
  'prompt-delete'() { return deleteDialog(); },
  'prompt-copy'() { copyDialog(); },
};

/** Tests only: the open dialog state, or null. */
export const dialogState = () => (dialog ? { ...dialog } : null);
