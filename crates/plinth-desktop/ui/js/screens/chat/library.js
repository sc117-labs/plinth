// The assistants: the row a new conversation begins with, the list behind the name in the title, and the window where they and the
// phrases are kept (`#dlg-assistants`). assistants.js has what is saved; what is being written is here.
//
// A draft stays until it is saved or given up: through a save that fails, a look at another assistant, and closing the window.
import { $, esc, ico, bad, errParts, openDlg, closeDlg, toast } from '../../util.js';
import { S } from '../../store.js';
import { t, th, ta } from '../../i18n.js';
import { composing } from '../../compose.js';
import { parseHtml, morph } from './view.js';
import { fieldsHtml, shown, withField, wrongText, PARAMS } from './fields.js';
import { COVERS, coverHtml, coverOf, fillCovers } from './covers.js';
import * as assistants from './assistants.js';
import * as chats from './chats.js';
import * as targets from './targets.js';
import { openBeside } from './side.js';

const { lib, PLAIN, nameOf, find } = assistants;
/** With more assistants than this there is a field to look for one. */
const MANY = 8;
/** The window: what it shows, what was typed to look for one, what it says, and what was deleted last. `into` is the conversation that a
 *  chosen assistant is for, when the window was opened from one with messages. */
const L = { view: 'list', id: null, find: '', failed: null, said: '', gone: null, into: null, busy: false };
/** What is written and not saved, by id: every field as its text, and the words under those that cannot be used. */
const drafts = new Map(), phrases = new Map();
const NEW = 'new';
const dlg = () => $('#dlg-assistants');
const matches = (a, words) => !words || `${nameOf(a)}\n${a.system_prompt || ''}`.toLowerCase().includes(words);

/* ---------- choosing ---------- */

const chosenId = (v) => chats.settingsOf(v).assistant?.id ?? null;
async function use(v, a) {
  if (chats.unread(v)) return;
  targets.hold(v);
  const done = chats.assist(v, a);
  const kept = a.model && targets.useModel(v, a.model) === false;
  await done;
  if (!kept || S.chat !== v) return;
  const { kind, model, host } = a.model, name = nameOf(a);
  toast(kind === 'local' ? t('chats.model_not_running', { name, model: targets.onDisk(a.model)?.name || model.split('/').at(-1).replace(/\.gguf$/i, '') }) : t('chats.model_not_set_up', { name, model, host }), 'info');
}
/** The first page of a new conversation: the plain one, those used last, and the way to all of them. */
export function rowHtml(v) {
  if (v.cid != null || lib.state !== 'ready') return '';
  const now = chosenId(v), first = [find(PLAIN), ...assistants.recent()], own = find(now);
  if (own && !first.includes(own)) first.splice(1, 0, own);
  const item = (a) => `<button type="button" class="assistant-pick" data-action="assistant-use" data-id="${esc(a.id)}" aria-pressed="${a.id === now}">${coverHtml(a.cover, 'small')}<span>${esc(nameOf(a))}</span></button>`;
  return `<div class="assistant-row" role="group" aria-label="${ta('chats.assistants')}">${first.filter(Boolean).slice(0, 5).map(item).join('')}<button type="button" class="assistant-pick" data-action="assistants-open"><span class="cover small all" aria-hidden="true">${ico('assets')}</span><span>${t('chats.all_assistants')}</span></button></div>`;
}
/** What the first page says about the one that is chosen: its name, and how the prompt begins. Nothing for the plain one. */
export function introHtml(v) {
  const { assistant: own, system_prompt } = chats.settingsOf(v), a = own && find(own.id);
  if (!own || own.id === PLAIN) return '';
  const line = system_prompt?.trim().split('\n')[0];
  return `<p class="t-item">${esc(a ? nameOf(a) : own.name?.trim() || t('chats.unnamed_assistant'))}</p>${line ? `<p class="t-meta assistant-line">${esc(line)}</p>` : ''}`;
}
/** Who a conversation is with, in its title; the plain one too, for it can be changed there. */
export function titleHtml(v) {
  if (lib.state !== 'ready' || chats.unread(v) || (v.cid == null && !v.messages.length)) return '';
  const own = chats.settingsOf(v).assistant, a = own && find(own.id), name = a ? nameOf(a) : own?.name?.trim() || t('chats.assistant');
  return `<button type="button" class="btn btn-pebble sm chat-assistant" id="chat-assistant" data-action="assistants-menu" aria-haspopup="dialog" title="${ta('chats.assistant')} · ${esc(name)}">${coverHtml(a?.cover || COVERS[0], 'mini')}<span>${esc(name)}</span></button>`;
}
/** Settings with their parts in the order a template has them, so the two can be compared. */
const ordered = ({ system_prompt, params, assistant }) => JSON.stringify([system_prompt || '', Object.entries(params || {}).sort(), assistant?.id]);
/** The same choice in the panel of the options, and a way to take what the assistant has by now. */
export function fieldHtml(v, off) {
  if (lib.state !== 'ready') return '';
  const own = chats.settingsOf(v).assistant, a = own && find(own.id), no = off ? ' disabled' : '';
  const old = a && ordered(assistants.templateOf(a)) !== ordered(chats.settingsOf(v));
  const none = a ? '' : `<option value="" selected>${own ? esc(own.name?.trim() || t('chats.unnamed_assistant')) : t('chats.no_assistant')}</option>`;
  return `<div class="chat-field"><label for="chat-option-assistant">${t('chats.assistant')}</label><div class="chat-assistant-field"><select class="input" id="chat-option-assistant"${no}>${none}${lib.assistants.map((x) => `<option value="${esc(x.id)}"${x === a ? ' selected' : ''}>${esc(nameOf(x))}</option>`).join('')}</select>${old ? `<button type="button" class="btn btn-ghost sm" data-action="assistant-again"${no} title="${ta('chats.assistant_again_note')}">${ico('refresh', true)}<span>${t('chats.assistant_again')}</span></button>` : ''}</div></div>`;
}

/* ---------- the list behind the name ---------- */

const M = { open: false, find: '' };
const menu = () => $('#chat-assistants');
document.addEventListener('toggle', (e) => { if (e.target?.id === 'chat-assistants') M.open = e.newState === 'open'; }, true);
function menuHtml() {
  const now = chosenId(S.chat), words = M.find.trim().toLowerCase(), all = lib.assistants.filter((a) => matches(a, words));
  const item = (a) => `<button type="button" class="chat-menu-item${a.id === now ? ' on' : ''}" data-action="assistant-use" data-id="${esc(a.id)}" aria-pressed="${a.id === now}">${coverHtml(a.cover, 'mini')}<span class="grow">${esc(nameOf(a))}</span>${a.id === now ? ico('check', true) : ''}</button>`;
  return `<div>${lib.assistants.length > MANY ? `<div class="chat-search"><span class="si">${ico('search', true)}</span><input class="input" type="search" id="chat-assistants-find" data-keep autocomplete="off" spellcheck="false" placeholder="${ta('chats.find_assistant')}" aria-label="${ta('chats.find_assistant')}"></div>` : ''}
    <div class="assistant-list">${all.map(item).join('') || `<p class="t-meta">${t('chats.no_match')}</p>`}</div>
    <button type="button" class="chat-menu-item" data-action="assistants-open">${ico('assets', true)}<span>${t('chats.all_assistants')}</span></button></div>`;
}
const closeMenu = () => { try { menu()?.hidePopover?.(); } catch { /* it was closed */ } };

/* ---------- the window: all of them ---------- */

const iconButton = (action, icon, label, more = '') => `<button type="button" class="icon-btn" data-action="${action}" ${more} aria-label="${label}" title="${label}">${ico(icon, true)}</button>`;
const head = (title, back) => `<header class="library-head">${back ? iconButton('library-back', 'chevron-left', ta('common.back')) : ''}<h2 class="t-section" id="assistants-title" tabindex="-1">${esc(title)}</h2>${iconButton('dlg-close', 'close', ta('common.close'), 'data-dlg="dlg-assistants"')}</header>`;
const failedHtml = () => (L.failed ? `<div class="notice" role="alert">${ico('warning')}<div class="grow"><span><b>${t('chats.library_unsaved')}</b> ${esc(errParts(L.failed).what)}</span></div></div>` : '');
const goneHtml = () => (L.gone ? `<div class="chat-undo library-undo" role="status"><span>${th('chats.deleted', { name: L.gone.name })}</span><button type="button" class="btn btn-outline sm" data-action="library-undo">${t('chats.undo')}</button></div>` : '');
const tabs = () => `<div class="seg" role="radiogroup" aria-label="${ta('chats.library')}">${[['list', 'chats.assistants'], ['phrases', 'chats.snippets']].map(([v, k]) => `<label><input type="radio" name="library-view" value="${v}"${L.view === v ? ' checked' : ''}><span>${t(k)}</span></label>`).join('')}</div>`;

function cardHtml(a) {
  const name = nameOf(a), usual = a.id === lib.default, data = `data-id="${esc(a.id)}"`;
  const text = a.system_prompt?.trim() || t(a.id === PLAIN ? 'chats.just_chat_note' : 'chats.no_prompt');
  const marks = `${usual ? `<span>${ico('check', true)}${t('chats.is_default')}</span>` : ''}${drafts.has(a.id) ? `<span>${ico('edit', true)}${t('chats.has_draft')}</span>` : ''}`;
  return `<li class="assistant-card"><button type="button" class="assistant-open" data-action="assistant-edit" ${data} aria-label="${ta('chats.edit_assistant', { name })}">${coverHtml(a.cover)}<span class="assistant-name">${esc(name)}</span><span class="assistant-text">${esc(text)}</span></button>
    <p class="assistant-marks">${marks}</p>
    <div class="assistant-tools"><button type="button" class="btn btn-outline sm" data-action="assistant-begin" ${data}>${t(L.into ? 'chats.use_here' : 'chats.use_assistant')}</button><span class="grow"></span>${iconButton('assistant-edit', 'edit', ta('chats.edit_assistant', { name }), data)}${usual ? '' : iconButton('assistant-default', 'pin', ta('chats.make_default'), data)}${iconButton('assistant-copy', 'copy', ta('chats.copy_assistant'), data)}${a.id === PLAIN ? '' : iconButton('assistant-delete', 'trash', ta('chats.delete'), data)}</div></li>`;
}
function listHtml() {
  const words = L.find.trim().toLowerCase(), all = lib.assistants.filter((a) => matches(a, words));
  return `<div class="in library-in">${head(t('chats.library'))}
    <div class="library-tools">${tabs()}<div class="chat-search"><span class="si">${ico('search', true)}</span><input class="input" type="search" id="library-find" data-keep autocomplete="off" spellcheck="false" placeholder="${ta('chats.find_assistant')}" aria-label="${ta('chats.find_assistant')}"></div><button type="button" class="btn btn-primary sm" data-action="assistant-new">${ico('plus', true)}<span>${t(drafts.has(NEW) ? 'chats.go_on_new' : 'chats.new_assistant')}</span></button></div>
    ${lib.damaged ? `<div class="notice">${ico('info')}<span>${th('chats.assistants_damaged', { path: lib.damaged })}</span></div>` : ''}${failedHtml()}
    ${all.length ? `<ul class="assistant-grid">${all.map(cardHtml).join('')}</ul>` : `<p class="t-meta" role="status">${t('chats.no_match')}</p>`}${goneHtml()}</div>`;
}

/* ---------- the window: one of them ---------- */

/** An assistant as the texts of its fields. */
const fieldsOf = (a) => ({ name: a.name || '', system_prompt: a.system_prompt || '', model: a.model ? JSON.stringify(a.model) : '', cover: a.cover, ...Object.fromEntries(PARAMS.map((p) => [p, shown({ params: a.params || {} }, p)])) });
const baseOf = (id) => fieldsOf(id === NEW ? { cover: COVERS[lib.assistants.length % COVERS.length] } : find(id) || {});
/** What is in the fields: the draft, or what is saved. */
const now = () => drafts.get(L.id)?.fields || baseOf(L.id);
const wrong = () => drafts.get(L.id)?.wrong || {};
function change(name, value) {
  const base = baseOf(L.id), d = drafts.get(L.id) || { fields: { ...base }, wrong: {} };
  d.fields[name] = value;
  delete d.wrong[name];
  if (JSON.stringify(base) === JSON.stringify(d.fields)) drafts.delete(L.id); else drafts.set(L.id, d);
}
/** The models an assistant can be meant for: those on this PC, that of the saved service, and the one it has when it is none of them. */
function modelOptions(value) {
  const { service } = targets, all = targets.downloaded().map((m) => [JSON.stringify({ kind: 'local', model: m.key }), [m.name, m.quant].filter(Boolean).join(' · ')]);
  if (service.state === 'ready') all.push([JSON.stringify({ kind: 'service', host: service.host, model: service.model }), `${service.model} · ${service.host}`]);
  if (value && !all.some(([v]) => v === value)) {
    const m = JSON.parse(value);
    all.push([value, m.kind === 'service' ? `${m.model} · ${m.host}` : t('chats.model_not_here', { model: m.model.split('/').at(-1) })]);
  }
  return `<option value="">${t('chats.any_model')}</option>${all.map(([v, name]) => `<option value="${esc(v)}"${v === value ? ' selected' : ''}>${esc(name)}</option>`).join('')}`;
}
function editHtml() {
  const f = now(), a = L.id === NEW ? null : find(L.id), changed = drafts.has(L.id), plain = L.id === PLAIN, picture = typeof f.cover === 'object';
  const swatch = (c) => `<button type="button" class="cover-choice" data-action="assistant-cover" data-cover="${c}" aria-pressed="${f.cover === c}" aria-label="${ta(`chats.cover_${c}`)}" title="${ta(`chats.cover_${c}`)}">${coverHtml(c)}</button>`;
  const state = L.busy ? t('chats.saving') : changed ? t('chats.not_saved_yet') : '';
  return `<div class="in library-in">${head(a ? nameOf(a) : t('chats.new_assistant'), true)}
    <div class="assistant-editor"><div class="assistant-side">${coverHtml(f.cover)}<div class="cover-choices" role="group" aria-label="${ta('chats.cover')}">${COVERS.map(swatch).join('')}</div><button type="button" class="btn btn-outline sm" data-action="assistant-picture" aria-pressed="${picture}">${ico('attach', true)}<span>${t('chats.own_picture')}</span></button><p class="t-meta">${t('chats.own_picture_note')}</p><input type="file" id="assistant-file" hidden accept="image/png,image/jpeg,image/webp"></div>
      <div class="assistant-fields"><label class="chat-field"><span>${t('chats.assistant_name')}</span><input class="input" id="assistant-name" data-keep maxlength="100" autocomplete="off" placeholder="${plain ? ta('chats.just_chat') : ''}" aria-describedby="assistant-wrong-name"${wrong().name ? ' aria-invalid="true"' : ''}><span class="chat-wrong" id="assistant-wrong-name" role="alert">${esc(wrong().name || '')}</span></label>
        <label class="chat-field"><span>${t('chats.default_model')}</span><select class="input" id="assistant-model">${modelOptions(f.model)}</select></label>
        <label class="chat-field"><span>${t('chats.system_prompt')}</span><textarea class="input" id="assistant-system_prompt" data-keep rows="8" placeholder="${ta('chats.system_prompt_empty')}"></textarea></label>
        ${fieldsHtml('assistant', { wrong: wrong(), cloud: null })}</div></div>
    <div class="library-end">${failedHtml()}<div class="library-foot"><span class="t-meta grow" role="status">${state}</span>${changed ? `<button type="button" class="btn btn-ghost" data-action="assistant-drop">${t('chats.options_drop')}</button>` : ''}<button type="button" class="btn btn-primary" data-action="assistant-save"${L.busy ? ' disabled' : ''}>${t('common.save')}</button></div></div></div>`;
}
/** Puts the draft into the fields. The one that is being typed in is left alone. */
function fillEditor(all) {
  const f = now(), put = (n, value) => { if (n && n.value !== value && (all || n !== document.activeElement)) n.value = value; };
  put($('#assistant-name'), f.name);
  put($('#assistant-system_prompt'), f.system_prompt);
  for (const n of dlg().querySelectorAll('[data-option]')) if (n.type === 'radio') n.checked = n.value === f[n.dataset.option]; else put(n, f[n.dataset.option]);
}
/** The assistant that the fields make, or null when one of them cannot be used; then it is said under that one. */
function made() {
  const f = now(), bads = {};
  let settings = { params: {} };
  for (const p of PARAMS) { const next = withField(settings, p, f[p]); if (next) settings = next; else bads[p] = wrongText(p, f[p]); }
  if (!f.name.trim() && L.id !== PLAIN) bads.name = t('chats.needs_name');
  if (Object.keys(bads).length) { drafts.set(L.id, { fields: { ...f }, wrong: bads }); return null; }
  return { id: L.id === NEW ? crypto.randomUUID() : L.id, name: f.name.trim(), system_prompt: f.system_prompt, params: settings.params, cover: f.cover, ...(f.model ? { model: JSON.parse(f.model) } : {}) };
}

/* ---------- the window: phrases ---------- */

function phraseHtml(s) {
  const p = phrases.get(s.id), id = esc(s.id), data = `data-id="${id}"`;
  if (!p) return `<li class="phrase"><div class="grow"><p class="t-item">${esc(assistants.snippetName(s))}</p><p class="assistant-text">${esc(s.text)}</p></div>${iconButton('phrase-edit', 'edit', ta('chats.edit'), data)}${iconButton('phrase-delete', 'trash', ta('chats.delete'), data)}</li>`;
  return `<li class="phrase editing"><label class="chat-field"><span>${t('chats.snippet_title')}</span><input class="input" data-keep data-phrase="title" ${data} id="phrase-title-${id}" maxlength="100" autocomplete="off"></label>
    <label class="chat-field"><span>${t('chats.snippet_text')}</span><textarea class="input" data-keep data-phrase="text" ${data} id="phrase-text-${id}" rows="4"${p.wrong ? ' aria-invalid="true"' : ''}></textarea><span class="chat-wrong" role="alert">${p.wrong ? t('chats.needs_text') : ''}</span></label>
    <div class="library-foot"><button type="button" class="btn btn-ghost sm" data-action="phrase-drop" ${data}>${t('common.cancel')}</button><button type="button" class="btn btn-primary sm" data-action="phrase-save" ${data}${L.busy ? ' disabled' : ''}>${t('common.save')}</button></div></li>`;
}
function phrasesHtml() {
  const all = [...(phrases.has(NEW) ? [{ id: NEW, title: '', text: '' }] : []), ...lib.snippets];
  return `<div class="in library-in">${head(t('chats.library'))}
    <div class="library-tools">${tabs()}<p class="t-meta grow">${t('chats.snippets_note')}</p><button type="button" class="btn btn-primary sm" data-action="phrase-new">${ico('plus', true)}<span>${t('chats.new_snippet')}</span></button></div>
    ${failedHtml()}
    ${all.length ? `<ul class="phrases">${all.map(phraseHtml).join('')}</ul>` : `<p class="t-meta">${t('chats.no_snippets')}</p>`}${goneHtml()}</div>`;
}

/* ---------- drawing ---------- */

const HTML = { list: listHtml, edit: editHtml, phrases: phrasesHtml };
let drawn = null;
function draw(all = false) {
  const d = dlg();
  if (!d) return;
  const html = HTML[L.view](), at = `${L.view} ${L.id}`;
  if (drawn === at && d.firstElementChild) morph(d.firstElementChild, parseHtml(html).firstElementChild); else d.innerHTML = html;
  drawn = at;
  if (L.view === 'edit') fillEditor(all);
  for (const n of d.querySelectorAll('[data-phrase]')) {
    const text = phrases.get(n.dataset.id)?.[n.dataset.phrase] ?? '';
    if (n !== document.activeElement && n.value !== text) n.value = text;
  }
  fillCovers(d);
}
/** What shows the assistants follows them: the list and the window while they are open. */
export function drawAssistants() {
  if (M.open && menu()?.firstElementChild) { morph(menu().firstElementChild, parseHtml(menuHtml()).firstElementChild); fillCovers(menu()); }
  if (dlg()?.open) draw();
}
function show(view, id = null) {
  Object.assign(L, { view, id, failed: null });
  draw(true);
  (view === 'edit' ? $('#assistant-name') : $('#assistants-title'))?.focus?.({ preventScroll: true });
}
export function openLibrary(view = 'list') {
  closeMenu();
  Object.assign(L, { find: '', gone: null, into: S.chat.messages.length ? S.chat : null, view, id: null, failed: null });
  drawn = null;
  draw(true);
  openDlg(dlg());
}
/** Saves, and says so when it did not work. Resolves to whether it did. */
async function store(change, then = () => {}) {
  if (L.busy) return false;
  Object.assign(L, { busy: true, failed: null });
  draw();
  let ok = true;
  try { await assistants.save(change); then(); } catch (e) { L.failed = e; ok = false; }
  L.busy = false;
  draw();
  return ok;
}
const put = (list, x) => { const at = list.findIndex((y) => y.id === x.id); if (at < 0) list.push(x); else list[at] = x; };
/** Takes one out of a list of the library, with a way back to where it was. It is the default again only when nobody chose another one
 *  meanwhile. What is there is looked up when it is saved: another save may have come first. */
function remove(key, id, name) {
  if (!lib[key].some((x) => x.id === id)) return undefined;
  let at = -1, x = null, usual = false, then = null;
  return store((all) => {
    at = all[key].findIndex((y) => y.id === id);
    usual = key === 'assistants' && all.default === id;
    if (at >= 0) [x] = all[key].splice(at, 1);
  }, () => {
    then = lib.default;
    if (x) L.gone = { name, back: (all) => { if (!all[key].some((y) => y.id === id)) all[key].splice(at, 0, x); if (usual && all.default === then) all.default = id; } };
  });
}

export const actions = {
  'assistant-use'(b) { const a = find(b.dataset.id); closeMenu(); return a ? use(S.chat, a) : undefined; },
  'assistant-again'() { const a = find(chosenId(S.chat)); return a ? chats.assist(S.chat, a) : undefined; },
  'assistants-menu'(b) {
    Object.assign(M, { open: true, find: '' });
    openBeside(menu(), b, menuHtml());
    fillCovers(menu());
    (menu().querySelector('[aria-pressed="true"]') || menu().querySelector('button'))?.focus();
  },
  'assistants-open'() { openLibrary(); },
  'snippets-open'() { openLibrary('phrases'); },
  'library-back'() { show('list'); },
  'library-undo'() { const { gone } = L; return gone ? store(gone.back, () => { L.gone = null; }) : undefined; },
  'assistant-new'() { show('edit', NEW); },
  'assistant-edit'(b) { show('edit', b.dataset.id); },
  /** For the conversation the window was opened from, or a new one. */
  'assistant-begin'(b) {
    const a = find(b.dataset.id);
    closeDlg(dlg());
    if (!L.into || S.chat !== L.into) chats.start(false);
    return use(S.chat, a);
  },
  'assistant-default'(b) { return store((all) => { all.default = b.dataset.id; }); },
  async 'assistant-copy'(b) {
    const a = find(b.dataset.id), id = crypto.randomUUID(), name = t('chats.copy_of', { name: nameOf(a) }).slice(0, 100);
    if (await store((all) => { all.assistants.splice(all.assistants.findIndex((x) => x.id === a.id) + 1, 0, { ...structuredClone(a), id, name }); })) show('edit', id);
  },
  'assistant-delete'(b) { const a = find(b.dataset.id); return a ? remove('assistants', a.id, nameOf(a)) : undefined; },
  'assistant-cover'(b) { change('cover', b.dataset.cover); draw(); },
  'assistant-picture'() { $('#assistant-file')?.click(); },
  'assistant-drop'() { drafts.delete(L.id); if (L.id === NEW) show('list'); else { L.failed = null; draw(true); } },
  async 'assistant-save'(b) {
    const a = made(), { id } = L;
    if (!a) { draw(); bad(b); dlg().querySelector('[aria-invalid="true"]')?.focus(); return; }
    if (await store((all) => put(all.assistants, a), () => { drafts.delete(id); }) && L.view === 'edit' && L.id === id) show('list');
  },
  'phrase-new'() { if (!phrases.has(NEW)) phrases.set(NEW, { title: '', text: '' }); draw(); $(`#phrase-title-${NEW}`)?.focus(); },
  'phrase-edit'(b) { const s = lib.snippets.find((x) => x.id === b.dataset.id); phrases.set(s.id, { title: s.title, text: s.text }); draw(); document.getElementById(`phrase-text-${s.id}`)?.focus(); },
  'phrase-drop'(b) { phrases.delete(b.dataset.id); L.failed = null; draw(); },
  'phrase-save'(b) {
    const { id } = b.dataset, p = phrases.get(id);
    if (!p.text.trim()) { p.wrong = true; draw(); document.getElementById(`phrase-text-${id}`)?.focus(); return undefined; }
    return store((all) => put(all.snippets, { id: id === NEW ? crypto.randomUUID() : id, title: p.title.trim(), text: p.text }), () => { phrases.delete(id); });
  },
  'phrase-delete'(b) { const s = lib.snippets.find((x) => x.id === b.dataset.id); return s ? remove('snippets', s.id, assistants.snippetName(s)) : undefined; },
};
export function onInput(e) {
  const n = e.target;
  if (n?.id === 'chat-assistants-find') { M.find = n.value; drawAssistants(); return; }
  if (!dlg()?.contains?.(n)) return;
  if (n.id === 'library-find') { L.find = n.value; draw(); return; }
  if (n.dataset.phrase) { Object.assign(phrases.get(n.dataset.id), { [n.dataset.phrase]: n.value, wrong: false }); return; }
  const name = n.dataset.option || { 'assistant-name': 'name', 'assistant-system_prompt': 'system_prompt' }[n.id];
  if (name && n.type !== 'radio') { change(name, n.value); if (!composing(e)) draw(); }
}
/** Whether a change was for something here. */
export function onChange(e) {
  const n = e.target;
  if (n?.id === 'chat-option-assistant') { const a = find(n.value); if (a) void use(S.chat, a); return true; }
  if (!dlg()?.contains?.(n)) return false;
  if (n.name === 'library-view') show(n.value);
  else if (n.id === 'assistant-file') void picture(n);
  else if (n.id === 'assistant-model') { change('model', n.value); draw(); }
  else if (n.type === 'radio') { change(n.dataset.option, n.value); draw(); }
  return true;
}
async function picture(input) {
  const [file] = input.files || [], { id } = L;
  input.value = '';
  if (!file) return;
  let cover = null;
  try { cover = await coverOf(file); } catch { /* said below */ }
  if (L.id !== id) return;
  L.failed = cover ? null : { what: t('chats.not_a_picture') };
  if (cover) change('cover', cover);
  draw();
}
