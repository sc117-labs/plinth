// The options of one conversation: its system prompt and what goes along with every request. An empty field is not sent, so the engine or
// the service decides; the page says "default" there and no number, for it does not know which one that is.
//
// A field is saved when it is left. What could not be saved stays in the field, and nothing is sent until it is saved or given up
// (chats.js, `configure`): what goes out is always what the panel shows.
import { $, esc, ico, errParts } from '../../util.js';
import { S, running } from '../../store.js';
import { t, th, ta } from '../../i18n.js';
import { parseHtml, morph } from './view.js';
import * as chats from './chats.js';
import * as targets from './targets.js';
import { openBeside } from './side.js';

/** The numbers, as [name in the settings, label]. Whether a value can be used is for the engine to say: they differ. */
const NUMBERS = [['temperature', 'chats.temperature'], ['top_p', 'chats.top_p'], ['top_k', 'chats.top_k'], ['min_p', 'chats.min_p']];
const WHOLE = new Set(['top_k', 'max_tokens']);
const THINKING = [['', 'chats.default'], ['on', 'chats.on'], ['off', 'chats.off']];

/** The conversation the panel was opened for, while it is open, what it said last, and the fields that hold no number: `{ name: words }`. */
const P = { v: null, said: '', wrong: {} };
/** Whether the panel of this conversation is open: what is wrong is said in there then, and not above the composer as well. */
export const showing = (v) => P.v === v;
const box = () => $('#chat-options');
const locked = (v) => (!v.temporary && chats.readOnly()) || v.loaded === false;

export const promptOf = (v) => String(chats.settingsOf(v).system_prompt || '').trim();

/** What a field shows for these settings. */
function shown(settings, name) {
  if (name === 'system_prompt') return settings.system_prompt || '';
  const value = settings.params[name];
  if (name === 'thinking') return value == null ? '' : value ? 'on' : 'off';
  return value == null ? '' : String(value);
}
/** The settings with this field in them, or null when what is in it is no number. */
function withField(settings, name, text) {
  const next = structuredClone(settings), { params } = next;
  if (name === 'system_prompt') { if (text.trim()) next.system_prompt = text; else delete next.system_prompt; return next; }
  const clean = text.trim();
  if (!clean) delete params[name];
  else if (name === 'thinking') params.thinking = clean === 'on';
  else {
    const n = Number(clean.replace(',', '.'));
    if (!Number.isFinite(n) || (WHOLE.has(name) && !Number.isInteger(n)) || (name === 'max_tokens' && n < 1)) return null;
    params[name] = n;
  }
  return next;
}

/* ---------- the panel ---------- */

const number = ([name, label], off) => `<label class="chat-field"><span>${t(label)}</span><input class="input" id="chat-option-${name}" data-keep data-option="${name}" type="text" inputmode="${WHOLE.has(name) ? 'numeric' : 'decimal'}" autocomplete="off" spellcheck="false" placeholder="${ta('chats.default')}" aria-describedby="chat-wrong-${name}"${P.wrong[name] ? ' aria-invalid="true"' : ''}${off ? ' disabled' : ''}><span class="chat-wrong" id="chat-wrong-${name}" role="alert">${P.wrong[name] || ''}</span></label>`;
function html(v) {
  const off = locked(v), cloud = targets.targetOf(v)?.kind === 'service', i = S.instance;
  const failed = v.settingsError ? errParts(v.settingsError) : null;
  return `<div>
    <header class="chat-options-head"><h2 class="t-card">${t('chats.options_title')}</h2><button type="button" class="icon-btn" data-action="chat-options-close" aria-label="${ta('common.close')}" title="${ta('common.close')}">${ico('close', true)}</button></header>
    ${failed ? `<div class="notice" role="alert">${ico('warning', true)}<div class="grow"><span>${t('chats.options_unsaved')} ${esc(failed.what)}</span><div class="chips"><button type="button" class="btn btn-outline sm" data-action="chat-options-retry">${t('chats.try_again')}</button><button type="button" class="btn btn-ghost sm" data-action="chat-options-drop">${t('chats.options_drop')}</button></div></div></div>` : ''}
    <label class="chat-field"><span>${t('chats.system_prompt')}</span><textarea class="input" id="chat-option-system_prompt" data-keep data-option="system_prompt" rows="4" placeholder="${ta('chats.system_prompt_empty')}"${off ? ' disabled' : ''}></textarea></label>
    <div class="chat-numbers">${NUMBERS.map((x) => number(x, off)).join('')}</div>
    <div>${number(['max_tokens', 'chat.longest_answer'], off)}
      <p class="t-meta">${t(cloud ? 'chats.no_limit_service' : 'chat.no_limit_means_the_engine')}</p></div>
    ${cloud ? `<p class="t-meta">${t('chats.options_service')}</p>` : `<div><div class="chat-field"><span id="chat-thinking-name">${t('chat.thinking')}</span><div class="seg" id="chat-thinking" role="radiogroup" aria-labelledby="chat-thinking-name">${THINKING.map(([value, label]) => `<label><input type="radio" name="chat-thinking" data-keep data-option="thinking" value="${value}"${off ? ' disabled' : ''}><span>${t(label)}</span></label>`).join('')}</div></div>
      <p class="t-meta">${t('chats.thinking_default')}</p></div>`}
    <p class="t-meta chat-options-note">${t('chats.options_from_next')}</p>
    <div class="chat-options-foot">${!cloud && running() && i.ctx > 0 ? `<span class="t-meta">${th('hub.context', { context: i.ctx })}</span>` : ''}<span class="t-meta" id="chat-options-said" role="status">${P.said}</span>${cloud ? '' : `<button type="button" class="btn btn-ghost sm" data-action="goto" data-to="monitor">${t('common.monitor')}</button>`}</div></div>`;
}
/** Puts what is saved into the fields. The one that is being typed in, and one that holds no number, are left alone. */
function fill(all = false) {
  const settings = chats.settingsOf(P.v);
  for (const f of box().querySelectorAll('[data-option]')) {
    const value = shown(settings, f.dataset.option);
    if (f.type === 'radio') { f.checked = f.value === value; continue; }
    if (!all && (f === document.activeElement || P.wrong[f.dataset.option])) continue;
    if (f.value !== value) f.value = value;
  }
}
export function openOptions(b) {
  Object.assign(P, { v: S.chat, said: '', wrong: {} });
  openBeside(box(), b, html(S.chat));
  fill(true);
  if (S.chat.settingsError) chats.changed(); // it is said in here now
}
export function closeOptions() { try { box()?.hidePopover?.(); } catch { /* it was closed */ } }
/** The panel follows what happens while it is open: another model, a save that failed. */
export function drawOptions() {
  const b = box();
  if (!P.v || !b?.firstElementChild) return;
  if (P.v !== S.chat) { closeOptions(); return; }
  morph(b.firstElementChild, parseHtml(html(P.v)).firstElementChild);
  fill();
}
function right(name) {
  if (P.wrong[name]) { delete P.wrong[name]; drawOptions(); }
}
/** Saves a field when it holds something else than is saved. */
function commit(f) {
  const { v } = P, name = f.dataset.option;
  if (!v || f.disabled || (f.type === 'radio' && !f.checked)) return;
  const settings = chats.settingsOf(v);
  if (f.value === shown(settings, name)) { right(name); return; }
  const next = withField(settings, name, f.value);
  if (!next) {
    P.wrong[name] = t(WHOLE.has(name) ? 'chats.not_whole' : 'chats.not_a_number');
    drawOptions();
    return;
  }
  right(name);
  void save(v, next);
}
async function save(v, settings) {
  P.said = '';
  const ok = await chats.configure(v, settings);
  if (P.v !== v) return;
  P.said = ok && v.cid != null ? t('common.saved') : '';
  drawOptions();
}
// Escape and a press elsewhere close it, and the field that was typed in may not have heard of it
document.addEventListener('beforetoggle', (e) => { if (e.target?.id === 'chat-options' && e.newState === 'closed') for (const f of box().querySelectorAll('[data-option]')) commit(f); }, true);
document.addEventListener('toggle', (e) => { if (e.target?.id === 'chat-options' && e.newState === 'closed') { P.v = null; chats.changed(); } }, true);
document.addEventListener('click', (e) => { if (e.target?.closest?.('#chat-options [data-action="goto"]')) closeOptions(); });

export const actions = {
  'chat-options'(b) { openOptions(b.id === 'chat-settings' ? b : $('#chat-settings')); },
  'chat-options-close'() { closeOptions(); },
  'chat-options-retry'() { return save(S.chat, chats.settingsOf(S.chat)); },
  'chat-options-drop'() { chats.dropSettings(S.chat); if (P.v) { drawOptions(); fill(true); } },
};
export function onChange(e) {
  if (e.target?.dataset?.option == null) return false;
  commit(e.target);
  return true;
}
