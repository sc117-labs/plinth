// The list of conversations: new, search, groups, the menu of a row, and undo. What it shows comes from chats.js.
import { $, esc, ico, toast, errorBlock, errParts } from '../../util.js';
import { t, ta, locale } from '../../i18n.js';
import { composing } from '../../compose.js';
import { S } from '../../store.js';
import * as chats from './chats.js';
import { lib } from './assistants.js';
import { syncRows } from './view.js';

/* ---------- small state of the page ---------- */

/** The row the arrow keys stand on: the only one Tab stops at, so a long list is one stop and not hundreds. */
let stop = null;
/** `{ cid, where: 'row' | 'top', value }` while a title is being typed. */
export let renaming = null;
let menuFor = null;
/** Only in a narrow window, where the list is a drawer. */
let drawer = false;

const WIDE = '(min-width: 900px)';
const wide = () => typeof matchMedia !== 'function' || matchMedia(WIDE).matches;
export const nameOf = (c) => c?.title || t('chats.untitled');
const day = (ms) => new Date(ms).setHours(0, 0, 0, 0);
const isToday = (ms) => day(ms) >= day(Date.now());
// making a formatter takes far longer than using one, and a list can have thousands of rows
const formats = new Map();
function format(ms, kind, options) {
  const key = locale() + kind;
  if (!formats.has(key)) formats.set(key, new Intl.DateTimeFormat(locale(), options));
  return formats.get(key).format(ms);
}
function when(ms) {
  if (isToday(ms)) return format(ms, 'time', { hour: '2-digit', minute: '2-digit', hourCycle: 'h23' });
  const date = { month: 'short', day: 'numeric' };
  return new Date(ms).getFullYear() === new Date().getFullYear() ? format(ms, 'day', date) : format(ms, 'year', { ...date, year: 'numeric' });
}

/* ---------- markup ---------- */

export const renameHtml = () => `<input class="input chat-rename" id="chat-rename" maxlength="200" value="${esc(renaming.value)}" aria-label="${ta('chats.rename_label')}">`;

export const headHtml = () => `<div class="chat-side-head">
    <button type="button" class="btn btn-primary sm" data-action="chats-new">${ico('plus', true)}<span>${t('chats.new')}</span></button>
    <button type="button" class="btn btn-outline sm" data-action="chats-new-temporary" title="${ta('chats.temporary_note')}">${ico('clock', true)}<span>${t('chats.temporary')}</span></button>
    <button type="button" class="icon-btn chat-drawer-close" data-action="chats-drawer" aria-label="${ta('chats.close_list')}" title="${ta('chats.close_list')}">${ico('close', true)}</button>
  </div>
  <div class="chat-search"><span class="si">${ico('search', true)}</span><input class="input" type="search" id="chat-search" autocomplete="off" spellcheck="false" placeholder="${ta('chats.search')}" aria-label="${ta('chats.search')}" value="${esc(chats.search.query)}"></div>`;

/** The words that were looked for, marked in the piece of text the backend cut out around them. */
/** Without the marks of Markdown: a row shows words, not how they are set. The end of the piece can cut a link in two. */
const unmarked = (text) => text.replace(/!?\[([^\]]*)\]\([^)\s]*(?:\)|$)/g, '$1').replace(/`+|\*\*|__|~~/g, '')
  .replace(/(^|\s)(?:#{1,6}|>|\|)(?=\s|$)/g, '$1').replace(/(^|[\s(])\*(\S(?:[^*]*\S)?)\*/g, '$1$2').replace(/\s+/g, ' ').trim();
function marked(excerpt, query) {
  const words = query.trim(), find = (s) => s.toLowerCase().indexOf(words.toLowerCase());
  let text = unmarked(excerpt), at = find(text);
  if (at < 0) { text = excerpt; at = find(text); } // the marks are what was looked for
  if (!words || at < 0) return esc(text);
  // a row is one short line: with all of the text in front of them the words would be past its end
  const from = at > 16 ? at - 12 : 0;
  return `${from ? '…' : ''}${esc(text.slice(from, at))}<mark>${esc(text.slice(at, at + words.length))}</mark>${esc(text.slice(at + words.length))}`;
}

function rowHtml(c, { key, sub, message = null }) {
  const on = chats.isOpen(c.id), tab = key === stop ? 0 : -1, name = nameOf(c);
  if (renaming?.where === 'row' && renaming.cid === c.id) return `<li class="chat-row renaming" data-key="${key}">${renameHtml()}</li>`;
  const busy = chats.live.has(c.id) ? `<span class="chat-live"><i aria-hidden="true"></i>${t('chats.writing')}</span>` : '';
  return `<li class="chat-row${on ? ' on' : ''}" data-key="${key}">`
    + `<button type="button" class="chat-row-main" data-action="chats-open" data-id="${c.id}"${message == null ? '' : ` data-message="${message}"`} tabindex="${tab}"${on ? ' aria-current="true"' : ''}>`
    + `<span class="chat-row-title" title="${esc(name)}">${esc(name)}</span><span class="chat-row-sub">${busy}${busy && sub ? ' · ' : ''}${sub}</span></button>`
    + `<button type="button" class="icon-btn" data-action="chats-menu" data-id="${c.id}" tabindex="${tab}" aria-haspopup="menu" aria-label="${ta('chats.more_for', { name })}" title="${ta('chats.more_for', { name })}">${ico('more', true)}</button></li>`;
}
/** A new conversation whose first message was not sent, with the reason. */
function unsentHtml(v, key) {
  const on = S.chat === v, name = chats.titleOf(v.draft || v.messages[0]?.content || '', v.attachments) || t('chats.untitled');
  return `<li class="chat-row${on ? ' on' : ''}" data-key="${key}"><button type="button" class="chat-row-main" data-action="chats-unsent" data-key="${key}" tabindex="${key === stop ? 0 : -1}"${on ? ' aria-current="true"' : ''}>`
    + `<span class="chat-row-title" title="${esc(name)}">${esc(name)}</span><span class="chat-row-sub">${v.error ? esc(errParts(v.error).what) : ''}</span></button></li>`;
}
const unsentKeys = new WeakMap();
let nextUnsent = 1;
const unsentKey = (v) => { if (!unsentKeys.has(v)) unsentKeys.set(v, `u${nextUnsent++}`); return unsentKeys.get(v); };
const group = (key, title) => ({ key, html: `<li class="chat-group"><h2>${title}</h2></li>` });
const line = (key, html) => ({ key, html: `<li class="chat-group">${html}</li>` });

/** What could not be read, and the only way to ask for it again: scrolling does not, or a dead disk would be asked all the time. */
const failed = (e, action) => line('error', `${errorBlock({ ...e, noReport: true })}<button type="button" class="btn btn-outline sm" data-action="${action}">${t('chats.try_again')}</button>`);

function rows() {
  const { search, list, temporary, unsent, store } = chats;
  const out = [];
  if (search.query.trim()) {
    for (const h of search.items) out.push({ key: `h${h.conversation.id}`, c: h.conversation, sub: h.message == null ? when(h.conversation.updated_at) : marked(h.excerpt, search.query), message: h.message });
    if (search.error) out.push(failed(search.error, 'chats-search-again'));
    else if (search.loading) out.push(line('state', `<p role="status">${t('chats.searching')}</p>`));
    else if (!search.items.length) out.push(line('state', `<p role="status">${t('chats.no_match')}</p>`));
    return out;
  }
  const add = (title, key, items) => {
    if (!items.length) return;
    out.push(group(key, title));
    for (const c of items) out.push({ key: `c${c.id}`, c, sub: when(c.updated_at) });
  };
  const saved = chats.rows();
  if (unsent.length) out.push(group('unsent', t('chats.group_unsent')), ...unsent.map((v) => ({ key: unsentKey(v), v })));
  add(t('chats.group_temporary'), 'temporary', temporary);
  add(t('chats.group_pinned'), 'pinned', saved.filter((c) => c.pinned));
  add(t('chats.group_today'), 'today', saved.filter((c) => !c.pinned && isToday(c.updated_at)));
  add(t('chats.group_earlier'), 'earlier', saved.filter((c) => !c.pinned && !isToday(c.updated_at)));
  if (list.error) out.push(failed(list.error, 'chats-more'));
  else if (store.asking || list.loading) out.push(line('state', `<p role="status">${t('chats.loading')}</p>`));
  else if (list.loaded && !saved.length && !temporary.length && !unsent.length) out.push(line('state', `<p>${t('chats.none')}</p>`));
  return out;
}
const drawn = (r) => (r.c ? { key: r.key, html: rowHtml(r.c, r) } : r.v ? { key: r.key, html: unsentHtml(r.v, r.key) } : r);

/** What the store said when it was opened, each until it is dismissed or no longer true. */
function notesHtml() {
  const s = chats.store.status;
  if (!s) return '';
  return importHtml() + statusHtml(s);
}
/** Why a file did not become a conversation. The words of a `chat_import_*` code say everything: what is wrong with the file, what to do,
 *  and that nothing was imported. Any other code only says what went wrong. */
function importHtml() {
  const e = chats.importing.error;
  if (!e) return '';
  const { what, why } = errParts(e);
  const text = e.code?.startsWith('chat_import_') ? `<b>${esc(what)}</b>${t('sep.sentence')}${esc(why)}`
    : `<b>${t('chats.import_failed')}</b> ${esc(what)}${t('sep.sentence')}${esc(why)} ${t('chats.import_nothing')}`;
  return `<div class="notice" role="alert">${ico('warning', true)}<span>${text}</span><button type="button" class="icon-btn" data-action="chats-dismiss" data-note="import" aria-label="${ta('chats.dismiss')}" title="${ta('chats.dismiss')}">${ico('close', true)}</button></div>`;
}
function statusHtml(s) {
  const note = (id, text, icon = 'info') => (chats.store.seen.has(id) ? '' : `<div class="notice" role="status">${ico(icon, true)}<span>${text}</span><button type="button" class="icon-btn" data-action="chats-dismiss" data-note="${id}" aria-label="${ta('chats.dismiss')}" title="${ta('chats.dismiss')}">${ico('close', true)}</button></div>`);
  if (s.state !== 'ready') {
    return `${errorBlock({ ...s.error, noReport: true })}<p class="t-meta">${t('chats.failed_note')}</p><button type="button" class="btn btn-outline sm" data-action="chats-retry">${t('chats.try_again')}</button>`;
  }
  const { what, why } = errParts({ code: 'chat_store_newer', params: {} });
  return [
    s.read_only ? `<div class="notice" role="status">${ico('lock', true)}<span><b>${esc(what)}</b> ${esc(why)}</span></div>` : '',
    s.preserved ? note('preserved', esc(t('chats.preserved', { path: s.preserved })), 'warning') : '',
    s.interrupted ? note('interrupted', esc(t('chats.interrupted', { count: s.interrupted }))) : '',
    lib.damaged ? note('assistants', esc(t('chats.assistants_damaged', { path: lib.damaged })), 'warning') : '',
  ].join('');
}
const undoHtml = (u) => `<div class="chat-undo"><span>${esc(u.text?.() || t('chats.deleted', { name: u.title || t('chats.untitled') }))}</span><button type="button" class="btn btn-outline sm" id="undo-${u.key}" data-action="chats-undo" data-key="${u.key}">${t('chats.undo')}</button></div>`;

function footHtml() {
  const { importing } = chats, off = importing.busy || !chats.canSave();
  return `<button type="button" class="btn btn-ghost sm" data-action="chats-import"${off ? ' disabled' : ''}>${ico('folder', true)}<span>${importing.busy ? t('chats.importing') : t('chats.import')}</span></button>`;
}
/** The list as one string. With `draws` its rows are left out: drawSide puts them in. */
export function sideHtml(draws) {
  const all = draws ? [] : rows();
  return `<div id="chat-side-head">${headHtml()}</div><div class="chat-side-notes" id="chat-side-notes">${notesHtml()}</div>
    <ul class="chat-rows" id="chat-rows" aria-label="${ta('chats.list')}">${all.map((r) => drawn(r).html).join('')}</ul><div class="chat-side-foot" id="chat-side-foot">${footHtml()}</div>`;
}
export const undosHtml = () => chats.undos.map(undoHtml).join('');

function stopAt(all) {
  const keys = all.filter((r) => r.c || r.v).map((r) => r.key);
  if (keys.includes(stop)) return stop;
  return keys.find((k) => k === unsentKeys.get(S.chat) || k === `c${S.chat.cid}` || k === `h${S.chat.cid}`) ?? keys[0] ?? null;
}

/* ---------- drawing in place ---------- */

const last = new Map();
/** Replaces the inside of an element when it is not what was put there last. */
export function put(id, html) {
  const node = $(`#${id}`);
  if (!node || last.get(node) === html) return false;
  last.set(node, html);
  for (const n of last.keys()) if (!n.isConnected) last.delete(n);
  node.innerHTML = html;
  return true;
}
export function drawSide() {
  const box = $('#chat-rows');
  if (!box) return;
  put('chat-side-notes', notesHtml());
  put('chat-side-foot', footHtml());
  const all = rows();
  stop = stopAt(all);
  syncRows(box, all.map(drawn));
  drawUndos();
  if (!$('#chat-search').value.trim() !== !chats.search.query.trim() && !composing(null, $('#chat-search'))) $('#chat-search').value = chats.search.query;
}
function drawUndos() {
  const box = $('#chat-undos');
  if (box) syncRows(box, chats.undos.map((u) => ({ key: u.key, html: undoHtml(u) })));
}

/* ---------- the drawer of a narrow window ---------- */

function setDrawer(open) {
  if (drawer === open) return;
  drawer = open;
  $('.chat-app')?.classList[open ? 'add' : 'remove']('drawer');
  // what is behind the drawer cannot be reached while it is open; the closed drawer is `display: none`, so neither can it
  if (open) $('#chat-card')?.setAttribute('inert', ''); else $('#chat-card')?.removeAttribute('inert');
  $('#chat-drawer')?.setAttribute('aria-expanded', String(open));
  if (open) $('#chat-search')?.focus(); else if (!wide()) $('#chat-drawer')?.focus();
}
export const closeDrawer = () => setDrawer(false);
export const drawerOpen = () => drawer;
if (typeof matchMedia === 'function') matchMedia(WIDE).addEventListener?.('change', () => setDrawer(false));

/* ---------- the menu of a conversation ---------- */

/** What chat.js adds for the conversation that is open: `[action, icon, label]`. */
let more = () => [];
export const menuMore = (fn) => { more = fn; };
const itemHtml = ([action, icon, label, off, data]) => `<button type="button" role="menuitem" class="chat-menu-item" data-action="${action}" ${data}${off ? ' disabled' : ''}>${ico(icon, true)}<span>${label}</span></button>`;
function itemsOf(c) {
  const off = !c.temporary && chats.readOnly(), data = `data-id="${c.id}"`;
  return [
    ['chats-rename', 'edit', t('chats.rename'), off, data],
    ...(c.temporary ? [] : [['chats-pin', 'pin', c.pinned ? t('chats.unpin') : t('chats.pin'), off, data]]),
    ...more(c.id).map((x) => [...x, false, data]),
    ['chats-export', 'save', t('chats.export_markdown'), false, `${data} data-format="markdown"`],
    ['chats-export', 'save', t('chats.export_json'), false, `${data} data-format="json"`],
    ['chats-delete', 'trash', t('chats.delete'), off, data],
  ];
}
const find = (cid) => (S.chat.cid === cid ? S.chat.meta : null) || [...chats.list.items, ...chats.temporary, ...chats.search.items.map((h) => h.conversation)].find((c) => c.id === cid);
const menuItems = () => [...$('#chat-menu').querySelectorAll('button')].filter((b) => !b.disabled);
/** Fills a small window and opens it beside its button. The browser closes it with Escape or a click elsewhere, and gives the
 *  focus back. */
export function openBeside(box, b, html) {
  box.innerHTML = html;
  box.showPopover?.();
  const at = b.getBoundingClientRect(), size = box.getBoundingClientRect();
  box.style.left = `${Math.max(8, Math.min(at.right - size.width, innerWidth - size.width - 8))}px`;
  box.style.top = `${at.bottom + size.height + 8 > innerHeight ? Math.max(8, at.top - size.height - 4) : at.bottom + 4}px`;
  box.focus({ preventScroll: true });
}
function openMenu(b) {
  const c = find(Number(b.dataset.id));
  if (!c) return;
  menuFor = { cid: c.id, where: b.dataset.where || 'row' };
  openItems(b, itemsOf(c));
}
/** A menu at a button: `[action, icon, label, off, data]` for each item. */
export function openItems(b, items) {
  openBeside($('#chat-menu'), b, items.map(itemHtml).join(''));
  menuItems()[0]?.focus();
}
export const closeMenu = () => { try { $('#chat-menu')?.hidePopover?.(); } catch { /* it was closed */ } };

/* ---------- renaming ---------- */

let redraw = () => {};
/** chat.js draws the page; it is told here because the two would import each other otherwise. */
export const onRedraw = (fn) => { redraw = fn; };

function beginRename(cid, where) {
  renaming = { cid, where, value: find(cid)?.title || '' };
  redraw();
  $('#chat-rename')?.focus();
  $('#chat-rename')?.select();
}
async function endRename(keep, back = true) {
  if (!renaming) return;
  const { cid, where, value } = renaming, before = find(cid)?.title || '';
  renaming = null;
  redraw();
  if (back) (where === 'top' ? $('#chat-title-menu') : $(`#chat-rows [data-id="${cid}"]`))?.focus();
  if (!keep || !value.trim() || value.trim() === before) return;
  try { await chats.rename(cid, value); } catch (e) { toast(e.message, 'error'); }
}
// the focus is on its way to what was pressed, and stays there
document.addEventListener('focusout', (e) => { if (e.target?.id === 'chat-rename' && e.target.isConnected) void endRename(true, false); });

/* ---------- actions ---------- */

/** Whether the focus may be moved after a wait: it is nowhere, went with what was pressed, or is still in `places`. Who types or
 *  has gone on elsewhere is left alone. */
export function focusFree(places = '#chat-menu') {
  const at = document.activeElement;
  return !at || at === document.body || !at.isConnected || !!at.closest(places);
}
/** After a delete the row is gone and the focus with it: Undo is what the person may want next. */
export const focusUndo = () => { if (focusFree()) $('#chat-undos')?.lastElementChild?.querySelector('button')?.focus(); };

export const actions = {
  'chats-open'(b) {
    const cid = Number(b.dataset.id), message = b.dataset.message;
    stop = b.closest('.chat-row')?.dataset.key ?? stop;
    closeDrawer();
    return message == null ? chats.open(cid) : chats.openHit(cid, Number(message));
  },
  'chats-unsent'(b) {
    const v = chats.unsent.find((x) => unsentKey(x) === b.dataset.key);
    stop = b.dataset.key;
    closeDrawer();
    if (v) chats.openUnsent(v);
  },
  'chats-more'() { return chats.more(); },
  'chats-search-again'() { const { search } = chats; return chats.find(search.query, search.items.length ? search.next : null); },
  async 'chats-import'() {
    if (await chats.bringIn() == null || !focusFree('[data-action="chats-import"]')) return;
    closeDrawer();
    $('#h-chat')?.focus();
  },
  async 'chats-export'(b) {
    closeMenu();
    try {
      const path = await chats.save(Number(b.dataset.id), b.dataset.format);
      if (path) toast(t('chats.exported', { path }));
    } catch (e) { toast(e.message, 'error'); }
  },
  'chats-retry'() { return chats.begin(true); },
  'chats-dismiss'(b) { if (b.dataset.note === 'import') chats.importing.error = null; else chats.store.seen.add(b.dataset.note); redraw(); },
  'chats-drawer'() { setDrawer(!drawer); },
  'chats-menu'(b) { openMenu(b); },
  'chats-rename'(b) { closeMenu(); beginRename(Number(b.dataset.id), menuFor?.where || 'row'); },
  async 'chats-pin'(b) {
    closeMenu();
    const c = find(Number(b.dataset.id));
    try { await chats.pin(c.id, !c.pinned); } catch (e) { toast(e.message, 'error'); }
  },
  async 'chats-delete'(b) {
    closeMenu();
    try { await chats.remove(Number(b.dataset.id)); focusUndo(); } catch (e) { toast(e.message, 'error'); }
  },
  async 'chats-undo'(b) {
    const u = chats.undos.find((x) => x.key === b.dataset.key);
    if (!u) return;
    try { await u.undo(); } catch (e) { toast(e.message, 'error'); redraw(); }
  },
};

/* ---------- keys, typing, scrolling ---------- */

let typing = 0;
export function onInput(e) {
  if (e.target?.id === 'chat-rename' && renaming) renaming.value = e.target.value;
  if (e.target?.id !== 'chat-search') return;
  const words = e.target.value;
  clearTimeout(typing);
  // each look goes through every conversation, so it waits for a pause in the typing; an empty field shows the list at once
  if (words.trim()) typing = setTimeout(() => chats.find(words), 180); else void chats.find('');
}

function step(from, by, all) {
  const to = by === 'first' ? 0 : by === 'last' ? all.length - 1 : all.indexOf(from) + by;
  const next = all[to];
  if (next) next.focus();
  return !!next;
}
export function onKey(e) {
  const at = e.target;
  if (at?.id === 'chat-rename') {
    if (composing(e)) return false;
    if (e.key === 'Enter' || e.key === 'Escape') { e.preventDefault(); void endRename(e.key === 'Enter'); return true; }
    return false;
  }
  const by = { ArrowDown: 1, ArrowUp: -1, Home: 'first', End: 'last' }[e.key];
  if (by !== undefined && at?.closest?.('#chat-menu')) { e.preventDefault(); step(at, by, menuItems()); return true; }
  if (by !== undefined && at?.closest?.('#chat-rows')) {
    e.preventDefault();
    const kind = at.classList.contains('chat-row-main') ? '.chat-row-main' : '.chat-row .icon-btn';
    step(at, by, [...$('#chat-rows').querySelectorAll(kind)]);
    return true;
  }
  if (e.key === 'ArrowDown' && at?.id === 'chat-search' && !composing(e)) { e.preventDefault(); $('#chat-rows .chat-row-main')?.focus(); return true; }
  if (e.key === 'Escape' && drawer) { e.preventDefault(); closeDrawer(); return true; }
  return false;
}
// The row that has the focus is the one Tab comes back to.
document.addEventListener('focusin', (e) => {
  const row = e.target?.closest?.('#chat-rows .chat-row');
  if (!row || row.dataset.key === stop) return;
  for (const n of $('#chat-rows').querySelectorAll('.chat-row button[tabindex="0"]')) n.setAttribute('tabindex', '-1');
  for (const n of row.querySelectorAll('button')) n.setAttribute('tabindex', '0');
  stop = row.dataset.key;
});
document.addEventListener('scroll', (e) => {
  const box = e.target;
  if (box?.id !== 'chat-rows' || box.scrollHeight - box.scrollTop - box.clientHeight > 600) return;
  const { search, list } = chats;
  if (search.query.trim()) { if (search.next && !search.loading && !search.error) void chats.find(search.query, search.next); } else if (list.next && !list.error) void chats.more();
}, true);
