// Documents in the composer: how much of one goes along with a message. What fits goes whole and nothing is asked. What does not fit is
// chosen by its pages, or found by the words of the question that is being typed. js/documents.js has the texts; this file has what was
// chosen, and draws it.
//
// `holder` is what has the files: a conversation, or its `editing` (chat.js). What is shown is what is sent: `sorted` decides both.
import { $, esc, ico, infoDialog } from '../../util.js';
import { S } from '../../store.js';
import { api } from '../../api.js';
import { t, th, ta, getLang } from '../../i18n.js';
import { ATTACH } from '../../attachments.js';
import { readings } from '../../chat-context.js';
import * as documents from '../../documents.js';
import { canPatch, parseHtml, morph } from './view.js';
import { openPdf } from './pdf.js';

/** How many rows of a list are drawn. Everything can be chosen by its number. */
const LISTED = 500;
/** Passages with less than this against the best one are shown and not chosen; with less than that they are left out. */
const GOOD = 0.4, WORTH = 0.2;

/** What chat.js knows: `room(holder)` is `{ free, scale }` for the files of a message in tokens, or null when nobody knows; `host()` is where a
 *  message goes when that is a service; `draft(holder)` the words; `sees()` whether the model takes pictures; `changed(holder)` draws what depends on it. */
let page = {};
export const use = (knows) => { page = knows; };

/* ---------- what goes along ---------- */

const about = (tokens) => new Intl.NumberFormat(getLang(), { notation: 'compact', maximumSignificantDigits: 2 }).format(Math.max(0, Math.round(tokens)));
const inTokens = (size, scale) => Math.ceil((size * scale) / 3);
/** The name of a piece above its text, with everything around it, takes about as much. */
const LABEL = 40;
const found = new WeakMap(); // document -> { question, list }
function search(d, question) {
  if (found.get(d)?.question !== question) found.set(d, { question, list: documents.find(d, question) });
  return found.get(d).list;
}

/**
 * What of each document goes along: `[{ a, i, d, how, list, rows, cost, free, whole }]`. `how` is 'whole', 'pick', 'find', or 'sum' for one that is read in parts. `free` is what is
 * left for it, or null. The ones before it have taken theirs.
 */
export function sorted(holder) {
  const all = (holder?.attachments || []).map((a, i) => ({ a, i, d: a.doc })).filter((x) => x.d);
  if (!all.length) return all;
  const room = page.room(holder), scale = room?.scale ?? 1, question = page.draft(holder);
  let free = room ? room.free : null;
  return all.map((x) => {
    const { d } = x, whole = inTokens(d.size, scale), by = d.by || (free == null || whole <= free ? 'whole' : 'find');
    let list = [], rows = [], cost = whole;
    if (by === 'pick') list = d.pieces.filter((p) => d.picked?.has(p.n));
    if (by === 'find') {
      if (d.asked !== question) Object.assign(d, { asked: question, turned: new Map() });
      let left = free ?? Infinity;
      const chosen = new Set();
      rows = search(d, question).filter((r) => r.score >= WORTH);
      for (const { passage: p, score } of rows) {
        const takes = inTokens(p.size + LABEL, scale);
        if (!(d.turned.get(p.id) ?? (score >= GOOD && takes <= left))) continue;
        chosen.add(p);
        left -= takes;
      }
      rows = rows.map((r) => r.passage).slice(0, 20).concat([...chosen].filter((p) => !rows.slice(0, 20).some((r) => r.passage === p))).sort((p, q) => p.id - q.id);
      list = [...chosen].sort((p, q) => p.id - q.id);
    }
    // all of the pages are the whole document, and that is what is sent then
    const how = by === 'pick' && list.length === d.pieces.length ? 'whole' : by;
    if (how === 'sum') cost = 0; // only notes on it go into the last request, as long as there is room for
    else if (how !== 'whole') cost = inTokens(list.reduce((n, p) => n + p.size + LABEL, 0), scale);
    const at = { ...x, by, how, list, rows, cost, free, whole };
    if (free != null) free = Math.max(0, free - cost);
    return at;
  });
}
/** Whether nothing of a document would go along, although it is there: nothing is chosen, or it is a scan without any text. */
export const undecided = (holder) => sorted(holder).some((x) => x.d.blank || !!x.d.drawing || ((x.how === 'pick' || x.how === 'find') && !x.list.length));
/** Whether a document is to be summarized: that needs no words. */
export const summing = (holder) => sorted(holder).some((x) => x.how === 'sum');

const LIMIT = ATTACH.text_bytes;
const dataUrl = (text) => {
  const bytes = new TextEncoder().encode(text);
  let s = '';
  for (let i = 0; i < bytes.length; i += 0x8000) s += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return { size: bytes.length, url: `data:text/plain;base64,${btoa(s)}` };
};
/** The name a text has as a file. An older Plinth goes by the name too, and takes no `.docx`. */
const nameOf = (d) => (/\.txt$/i.test(shownName(`${d.name}.txt`)) ? d.name : `${d.name}.txt`);
const file = (name, mime, text) => ({ kind: 'text', name, mime, ...dataUrl(text) });
/** The words that go out of one document, as `[text, name]`. */
function words(x) {
  const { d } = x;
  if (x.how === 'whole') return [d.text, nameOf(d)];
  return [documents.together(x.list, (p) => labelOf(d, p)), `${d.name} ${rangeOf(d, x.list)}.txt`];
}
/** All of a document, as it is kept with a message. */
function keptFile({ a, d }, more = '') {
  const name = `${d.name}.txt`, mime = documents.keptMime(d) + more;
  // a text file is there in this form already, and 32 MB take a second to write anew
  return a.url && !d.text.includes('\f') ? { kind: 'text', name, mime, size: a.size, url: a.url } : file(name, mime, documents.keptText(d));
}
/** The files of a message as they are sent and saved. A document of which only a part goes out is kept beside it, all of it, for the next
 *  question; one that is kept already is not kept again. */
export function outgoing(holder) {
  const at = new Map(sorted(holder).map((x) => [x.a, x]));
  const files = (holder.attachments || []).flatMap((a) => {
    const x = at.get(a);
    if (!x || (x.how === 'whole' && a.url)) return [a]; // a text file goes as it is
    if (x.how === 'sum') return [keptFile(x, '; read=all')];
    const part = file(words(x)[1], 'text/plain', words(x)[0]);
    if (x.how === 'whole' || x.d.saved) return [part];
    const kept = keptFile(x);
    // the backend finds a file of an edit by what is in it, so there are never two with the same words
    return kept.size > LIMIT || kept.url.split(',')[1] === part.url.split(',')[1] ? [part] : [kept, part];
  });
  return Object.assign(files, { from: holder.attachments });
}

/* ---------- names ---------- */

const UNITS = { page: 'chats.doc_page', slide: 'chats.doc_slide', sheet: 'chats.doc_sheet', text: 'chats.doc_piece' };
const COUNTS = { page: 'chats.doc_pages', slide: 'chats.doc_slides', text: 'chats.doc_pieces', sheet: 'chats.doc_sheets' };
const sheetOf = (p) => (p.of > 1 ? `${p.name} ${p.k}/${p.of}` : p.name);
/** The name of one piece. */
const labelOf = (d, p) => (d.unit === 'sheet' ? sheetOf(p) : `${t(UNITS[d.unit], { n: p.n })}${d.unit === 'slide' && p.name ? ` ${p.name}` : ''}`);
/** What was chosen, in a few words: "Pages 3–8, 12". */
function rangeOf(d, list) {
  const pieces = [...new Set(list.map((x) => x.piece || x))];
  if (d.unit === 'sheet') return pieces.length > 3 ? t('chats.doc_places', { count: pieces.length }) : pieces.map(sheetOf).join(t('sep.list'));
  const ranges = documents.rangesOf(pieces.map((p) => p.n));
  return ranges.length > 6 ? t('chats.doc_places', { count: pieces.length }) : t(UNITS[d.unit], { n: ranges.map(([a, b]) => (a === b ? a : `${a}\u2013${b}`)).join(t('sep.list')) });
}
/** A text that was taken out of a document is shown under the name of the document. */
export const shownName = (name) => String(name).replace(/(\.(?:pdf|docx?|docm|dotx?|xlsx?|xlsm|pptx?|pptm|ppsx?)\b.*)\.txt$/i, '$1');
/** What a person is not told anywhere else: that something is missing. */
const flaws = (d) => [d.incomplete ? t('chats.doc_incomplete') : '', d.no_result ? t('chats.doc_no_result', { count: d.no_result }) : ''].filter(Boolean);

/* ---------- drawing ---------- */

const glyph = (d) => `<span class="doc-kind" aria-hidden="true">${esc((/\.([^.]{1,4})$/.exec(d.name)?.[1] || 'txt').toUpperCase())}</span>`;
const button = (action, i, label, cls = 'btn-ghost') => `<button type="button" class="btn ${cls} sm" data-action="${action}" data-i="${i}">${label}</button>`;
const away = (x) => `<button type="button" class="icon-btn" data-action="chat-unattach" data-i="${x.i}" aria-label="${ta('chat.attach_remove_named', { name: x.d.name })}" title="${ta('chat.attach_remove_named', { name: x.d.name })}">${ico('close', true)}</button>`;
/** From about 30,000 tokens on, what a service charges for all of it is worth a choice. */
const LONG = 90_000;
/** A text file that fits is only a name, as it has always been. */
const plain = (x) => x.a.url && x.how === 'whole' && !x.d.by && !(x.free == null && page.host() && x.d.size > LONG);
/** A long one can be chosen from also when nobody knows whether it fits. */
const choosable = (x) => x.d.pieces.length > 1 && (x.how !== 'whole' || x.d.by || x.free == null);

/** Pages of a PDF that are only pictures: that is said, and what can be done about it. */
function picturesHtml(x) {
  const { d, i } = x, { pictures, drawing } = d;
  if (!pictures?.length) return '';
  const named = (numbers) => documents.rangesOf(numbers).map(([a, b]) => (a === b ? a : `${a}\u2013${b}`)).join(t('sep.list')), pages = named(pictures);
  const sent = x.holder.attachments.filter((a) => a.of === d).map((a) => a.page); // each can be taken away again
  if (drawing) return `<div class="doc-pictures"><span class="grow t-meta">${t('chats.doc_drawing', { n: drawing.n, count: pictures.length })}<progress class="doc-bar" max="${pictures.length}" value="${drawing.n}" aria-label="${ta('chats.doc_progress')}"></progress></span>${button('chat-doc-stop', i, t('common.cancel'))}</div>`;
  if (sent.length) return `<div class="doc-pictures"><span class="grow t-meta">${t('chats.doc_as_pictures', { count: sent.length, pages: named(sent) })}</span></div>`;
  const sees = page.sees(), words = `${d.blank ? t('chats.doc_all_pictures', { count: d.parts.length }) : t('chats.doc_some_pictures', { count: pictures.length, pages })}${sees ? '' : `${t('sep.sentence')}${t('chats.doc_cannot_see')}`}`;
  return `<div class="doc-pictures"><span class="grow t-meta">${words}${d.failed ? ` <b role="alert">${t('chats.doc_draw_failed')}</b>` : ''}</span>${sees ? button('chat-doc-pictures', i, t('chats.doc_send_pictures'), 'btn-outline') : `<button type="button" class="btn btn-outline sm" data-action="chat-models" aria-haspopup="dialog">${t('chats.choose_model')}</button>`}</div>`;
}
/** A PDF while it is read. `e` is its entry in chat.js, `at` the page it is at and how many there are. */
const reads = (e) => (e.at ? t('chats.doc_reading', { n: e.at[0], count: e.at[1] }) : t('chats.doc_opening'));
export const readingHtml = (e) => `<li class="doc-card">${glyph(e)}<div class="grow"><b title="${esc(e.name)}">${esc(e.name)}</b><span class="t-meta" data-doc-at="${e.id}">${reads(e)}</span><progress class="doc-bar" data-doc-bar="${e.id}" max="${e.at?.[1] || 1}" value="${e.at?.[0] || 0}" aria-label="${ta('chats.doc_progress')}"></progress></div><button type="button" class="btn btn-ghost sm" data-action="chat-attach-entry-remove" data-id="${e.id}" aria-label="${ta('chats.doc_stop', { name: e.name })}">${t('common.cancel')}</button></li>`;
/** Moves its bar in place: the button beside it keeps the focus, and hundreds of pages do not draw the list again. */
export function moveBar(area, e) {
  const words = area?.querySelector(`[data-doc-at="${e.id}"]`), bar = area?.querySelector(`[data-doc-bar="${e.id}"]`);
  if (!words || !bar) return;
  words.textContent = reads(e);
  [bar.max, bar.value] = [e.at[1], e.at[0]];
}

function cardHtml(x) {
  if (x.d.blank) return `<div class="doc-card">${glyph(x.d)}<div class="grow"><b title="${esc(x.d.name)}">${esc(x.d.name)}</b>${picturesHtml(x)}</div>${away(x)}</div>`;
  const { d } = x, host = page.host(), tokens = t('chats.doc_tokens', { count: about(x.cost) });
  const what = x.how === 'whole' ? t('chats.doc_whole') : rangeOf(d, x.list);
  const line = [host ? t('chats.doc_goes_to', { host, what }) : `${t(COUNTS[d.unit], { count: d.unit === 'sheet' ? d.parts.length : d.pieces.length })} · ${what}`, tokens, ...flaws(d)];
  return `<div class="doc-card">${glyph(d)}<div class="grow"><b title="${esc(d.name)}">${esc(d.name)}</b><span class="t-meta">${line.map(esc).join(' · ')}</span>${picturesHtml(x)}</div>${button('chat-doc-view', x.i, t('chats.doc_view'))}${choosable(x) ? button('chat-doc-choose', x.i, t(x.how === 'whole' ? 'chats.doc_some' : 'chats.doc_change')) : ''}${away(x)}</div>`;
}
const row = (x, n, on, name, words, off = '') => `<li><button type="button" class="doc-row" role="checkbox" aria-checked="${on}" data-action="chat-doc-row" data-i="${x.i}" data-n="${n}"${off}><span class="doc-check">${on ? ico('check', true) : ''}</span><span class="doc-at">${esc(name)}</span><span class="doc-words">${words}</span></button></li>`;
const first = (text) => text.split('\n').map((l) => l.replace(/^[\s#>*|-]+|[\s|]+$/g, '').replace(/\s*\|[\s|]*/g, ' · ')).find(Boolean)?.slice(0, 120) || '';
const hidden = (p) => (p.hidden ? ` <span class="t-meta">${t('chats.doc_hidden')}</span>` : '');

function panelHtml(x) {
  const { d, i } = x, over = x.free != null && x.cost > x.free, whole = x.free == null || x.whole <= x.free;
  const tab = (by, label) => `<label><input type="radio" name="chat-doc-${i}" value="${by}" data-doc-by="${i}"${x.by === by ? ' checked' : ''}><span>${label}</span></label>`;
  const head = x.free == null ? t('chats.doc_size', { count: about(x.whole) }) : t('chats.doc_too_long', { count: about(x.whole), free: about(x.free) });
  let list = '', note = '';
  if (x.by === 'sum') {
    const room = page.room(x.holder);
    note = t(room ? 'chats.doc_sum_note' : 'chats.doc_sum_note_cloud', { count: readings(d.size, room?.limit, room?.scale) });
  } else if (x.by === 'pick') {
    const rows = d.pieces.slice(0, LISTED).map((p) => { const none = !p.text.trim(); return row(x, p.n, !!d.picked?.has(p.n), labelOf(d, d.unit === 'slide' ? { ...p, name: '' } : p), `${esc(none ? t(d.pictures?.includes(p.n) ? 'chats.doc_picture_page' : 'chats.doc_no_words') : first(p.text))}${hidden(p)}`, none ? ' disabled' : ''); });
    list = `<label class="doc-range"><input class="input" data-keep data-doc-range="${i}" id="chat-doc-range-${i}" inputmode="numeric" autocomplete="off" aria-label="${ta('chats.doc_range')}" placeholder="${ta('chats.doc_range_hint')}"><span class="t-meta">${t('chats.doc_or_press')}</span></label><ul class="doc-list" data-list="${i}">${rows.join('')}</ul>`;
    if (!d.picked?.size) note = t('chats.doc_pick_first');
    else if (d.pieces.length > LISTED) note = t('chats.doc_more', { count: d.pieces.length - LISTED });
  } else {
    const question = page.draft(x.holder);
    const chosen = new Set(x.list);
    list = x.rows.length ? `<ul class="doc-list" data-list="${i}">${x.rows.map((p) => row(x, p.id, chosen.has(p), labelOf(d, { ...p.piece, ...(d.unit === 'slide' ? { name: '' } : {}) }), documents.snippet(p.text, question).map(([s, word]) => (word ? `<mark>${esc(s)}</mark>` : esc(s))).join('') + hidden(p.piece))).join('')}</ul>` : '';
    note = !documents.terms(question).length ? t('chats.doc_ask') : x.rows.length ? t('chats.doc_by_words') : t('chats.doc_nothing');
  }
  const what = x.by === 'find' || (d.unit === 'sheet' && d.pieces.length > d.parts.length) ? t('chats.doc_places', { count: x.list.length }) : t(COUNTS[d.unit], { count: x.by === 'pick' ? d.pieces.filter((p) => d.picked?.has(p.n)).length : 0 });
  const chosen = t(x.free == null ? 'chats.doc_chosen' : 'chats.doc_chosen_of', { what, tokens: about(x.how === 'whole' ? x.whole : x.cost), free: about(x.free ?? 0) });
  return `<div class="doc-panel" role="group" aria-label="${esc(d.name)}"><div class="doc-head">${glyph(d)}<div class="grow"><b title="${esc(d.name)}">${esc(d.name)}</b><span class="t-meta">${[head, ...flaws(d)].map(esc).join(' · ')}</span>${picturesHtml(x)}</div>${away(x)}</div>
    <div class="seg" data-keep data-by="${x.by}" data-tabs="${getLang()} ${whole}" role="radiogroup" aria-label="${ta('chats.doc_how')}">${whole ? tab('whole', t('chats.doc_whole')) : ''}${tab('pick', t({ page: 'chats.doc_pick_pages', slide: 'chats.doc_pick_slides', sheet: 'chats.doc_pick_sheets', text: 'chats.doc_pick_pieces' }[d.unit]))}${tab('find', t('chats.doc_find'))}${tab('sum', t('chats.doc_sum'))}</div>
    ${list}${note ? `<p class="t-meta">${note}</p>` : ''}
    ${x.by === 'sum' ? `<div class="doc-foot"><span class="grow"></span>${button('chat-doc-sum', i, t('chats.doc_sum_start'), 'btn-primary')}</div></div>` : `<div class="doc-foot"><div class="grow"><span class="t-meta${over ? ' doc-over' : ''}" role="status">${chosen}${over ? ` · ${t('chats.doc_over')}` : ''}</span>${x.free == null ? '' : `<span class="bar"><i data-ms="--p: ${Math.min(1, x.cost / Math.max(1, x.free)).toFixed(2)}"></i></span>`}</div>${x.list.length || x.how === 'whole' ? button('chat-doc-view', i, t('chats.doc_view')) + (x.by === 'pick' ? button('chat-doc-done', i, t('chats.doc_use', { what }), 'btn-primary') : '') : ''}</div></div>`}`;
}
const openPanel = (x) => x.by !== 'whole' && !x.d.closed;
export function html(holder) {
  const all = sorted(holder).filter((x) => !plain(x)).map((x) => ({ ...x, holder }));
  return all.length ? `<div class="chat-docs">${all.map((x) => (openPanel(x) ? panelHtml(x) : cardHtml(x))).join('')}</div>` : '';
}
/** Which files `chat.js` still draws as a name: all but the ones that are drawn here. */
export function drawnHere(holder) { return new Set(sorted(holder).filter((x) => !plain(x)).map((x) => x.i)); }

const areaOf = (holder) => $(S.chat.editing === holder ? '#chat-edit-docs' : '#chat-docs');
const drawn = new WeakMap(); // area -> markup
export function draw(holder) {
  const area = holder && areaOf(holder);
  if (!area) return;
  const now = html(holder);
  if (drawn.get(area) === now) return;
  drawn.set(area, now);
  if (!canPatch() || !now || !area.firstElementChild) area.innerHTML = now;
  else {
    const was = new Map([...area.querySelectorAll('.seg')].map((n) => [n, n.dataset.tabs])), next = parseHtml(now), tabs = [...next.querySelectorAll('.seg')].map((n) => n.innerHTML);
    morph(area.firstElementChild, next.firstElementChild);
    // motion.js puts the pill of a segmented control among the labels, so they are not patched but set
    [...area.querySelectorAll('.seg')].forEach((n, i) => {
      if (was.has(n) && was.get(n) !== n.dataset.tabs) n.innerHTML = tabs[i];
      n.querySelector(`[value="${n.dataset.by}"]`).checked = true;
    });
  }
  if (canPatch()) for (const n of area.querySelectorAll('[data-ms]')) n.style.cssText = n.dataset.ms;
  for (const f of area.querySelectorAll('[data-doc-range]')) {
    if (f === document.activeElement) continue;
    const d = holder.attachments[Number(f.dataset.docRange)]?.doc;
    f.value = documents.rangesOf([...(d?.picked || [])].sort((a, b) => a - b)).map(([a, b]) => (a === b ? a : `${a}-${b}`)).join(', ');
  }
}

/** How long something took, in seconds or minutes and seconds. */
export const duration = (ms) => { const s = Math.max(1, Math.round((ms || 0) / 1000)); return s < 60 ? t('common.s', { s }) : t('common.min_s', { ms: Math.floor(s / 60), ms2: s % 60 }); };
/** What is said while a document is read for the reply `m`: which part, and which pages of the document in `question` that is. */
export function summingHtml(m, question) {
  const { pass, part, parts, from, to, file, unit: readUnit } = m.reading, a = question?.attachments?.find(documents.readInParts), unit = readUnit || /;\s*unit=(\w+)/.exec(a?.mime)?.[1];
  const name = file ? shownName(file) : a ? shownName(a.name) : '';
  const where = pass === 1 && UNITS[unit] && unit !== 'text' ? ` · ${t(UNITS[unit], { n: from === to ? from : `${from}\u2013${to}` })}` : '';
  return `<div class="doc-reading" role="status"><b>${esc(t('chats.doc_summing', { name }))}</b><span class="t-meta">${esc(t(pass === 1 ? 'chats.doc_sum_part' : 'chats.doc_sum_joining', { part, parts }) + where)}</span><span class="bar"><i data-ms="--p: ${((part - 1) / parts).toFixed(2)}"></i></span><span class="t-meta">${t('chats.doc_sum_after')}</span></div>`;
}

/* ---------- choosing ---------- */

const holderOf = (node) => (S.chat.editing && node.closest('#chat-edit-docs') ? S.chat.editing : S.chat);
const docAt = (node, i = node.dataset.i) => { const holder = holderOf(node), a = holder.attachments[Number(i)]; return { holder, a, d: a?.doc, x: sorted(holder).find((x) => x.a === a) }; };

let waiting = null;
/** The question is another one with every letter; it is looked for when the hand rests. What is sent is always looked for anew. */
export function typed(holder) {
  if (!holder.attachments?.some((a) => a.doc)) return;
  clearTimeout(waiting);
  waiting = setTimeout(() => page.changed(holder), 200);
}
export function onInput(e) {
  const f = e.target;
  if (f?.dataset?.docRange == null) return;
  const { holder, d } = docAt(f, f.dataset.docRange);
  if (!d) return;
  d.picked = new Set(documents.numbersOf(f.value, d.pieces.length).filter((n) => d.pieces[n - 1].text.trim()));
  page.changed(holder);
}
export function onChange(e) {
  const f = e.target;
  if (f?.dataset?.docBy == null) return false;
  const { holder, d } = docAt(f, f.dataset.docBy);
  // 'whole' is no choice that is kept: it is what happens as long as all of it fits
  if (d) { Object.assign(d, { by: f.value === 'whole' ? null : f.value, closed: false }); page.changed(holder); }
  return true;
}
export const actions = {
  'chat-doc-row'(b) {
    const { holder, d, x } = docAt(b), n = Number(b.dataset.n);
    if (!x) return;
    if (x.by === 'pick') { d.picked ??= new Set(); if (!d.picked.delete(n)) d.picked.add(n); } else d.turned.set(n, !x.list.some((p) => p.id === n));
    page.changed(holder);
  },
  'chat-doc-choose'(b) {
    const { holder, d, x } = docAt(b);
    if (!x) return;
    Object.assign(d, { by: x.by === 'whole' ? 'pick' : x.by, closed: false });
    page.changed(holder);
  },
  'chat-doc-done'(b) {
    const { holder, d, x } = docAt(b);
    if (!x) return;
    Object.assign(d, { by: x.by, closed: true });
    page.changed(holder);
  },
  /** The pages without text go as pictures, each a file of its own: all of them, or none when it is stopped or fails. Of a scan without any text
   *  only they are left. */
  async 'chat-doc-pictures'(b) {
    const { holder, a, d } = docAt(b);
    if (!d?.file || d.drawing) return;
    const stop = new AbortController(), made = [];
    Object.assign(d, { drawing: { n: 0, stop: () => stop.abort() }, failed: false });
    let pdf = null;
    try {
      page.changed(holder);
      pdf = await reader.open(d.file, { signal: stop.signal });
      for (const n of d.pictures) {
        d.drawing.n++;
        page.changed(holder);
        const url = await pdf.picture(n);
        made.push({ kind: 'image', name: `${d.name} ${t('chats.doc_page', { n })}.jpg`, size: Math.round((url.length - url.indexOf(',') - 1) * 0.75), mime: 'image/jpeg', url, of: d, page: n });
      }
    } catch { made.length = 0; d.failed = !stop.signal.aborted; }
    pdf?.close();
    d.drawing = null;
    const at = holder.attachments.indexOf(a);
    if (made.length && at >= 0 && !holder.gone) holder.attachments = [...holder.attachments.slice(0, d.blank ? at : at + 1), ...made, ...holder.attachments.slice(at + 1)];
    page.changed(holder);
  },
  'chat-doc-stop'(b) { docAt(b).d?.drawing?.stop(); },
  'chat-doc-sum'(b) { return page.send(holderOf(b)); },
  'chat-doc-view'(b) {
    const { x } = docAt(b);
    if (!x) return;
    const [text, name] = words(x);
    infoDialog({ title: shownName(name), body: `<p class="t-meta">${t('chats.doc_view_note')}</p><textarea class="input" id="chat-doc-text" rows="18" readonly aria-label="${esc(name)}"></textarea>` });
    const box = $('#chat-doc-text');
    if (box) box.value = text;
  },
};

/* ---------- reading ---------- */

/** What the file picker offers beside pictures and texts. */
export const READ = [...documents.OFFICE, 'pdf'], isPdf = (name) => /\.pdf$/i.test(name), accepts = (name) => documents.isOffice(name) || isPdf(name);
/** What opens a PDF. A test puts its own here. */
export const reader = { open: openPdf };
/** Takes the text out of a PDF, page by page. `progress(n, count)` is told before each. An error has a `problem`, as with an Office file. */
export async function readPdf(file, { signal, progress }) {
  const { name } = file, parts = [];
  let pdf = null;
  try {
    pdf = await reader.open(file, { signal });
    for (let n = 1; n <= pdf.pages; n++) { progress(n, pdf.pages); parts.push(await pdf.page(n)); }
  } catch (e) {
    const key = { password: 'chats.pdf_password', damaged: 'chats.pdf_damaged' }[e?.code];
    if (key) e.problem = { key, params: { name } };
    throw e;
  } finally { pdf?.close(); }
  const doc = await documents.readDocument({ name, unit: 'page', parts, file, pictures: parts.flatMap((p, i) => (p.picture ? [i + 1] : [])) });
  if (doc.blank && !doc.pictures.length) throw Object.assign(new Error('no text'), { problem: { key: 'chats.doc_blank', params: { name } } });
  return doc;
}
let read = 0;
/** Takes the text out of an Office file whose bytes are in `url`. `onReader` gets what stops it, and null when it is over. An error has a
 *  `problem` when there is something to say. */
export async function readOffice(name, url, onReader) {
  const reading = `r${++read}`;
  onReader?.(() => { void api.chatsStopReading(reading).catch(() => {}); });
  try {
    const r = await api.chatsReadOffice(reading, name, url.slice(url.indexOf(',') + 1));
    if (!r) throw new Error('stopped');
    const unit = /\.xls/i.test(name) ? 'sheet' : /\.p[po]/i.test(name) ? 'slide' : 'text';
    const doc = await documents.readDocument({ name, unit, parts: r.parts, incomplete: r.incomplete, no_result: r.no_result });
    if (doc.blank) throw Object.assign(new Error('no text'), { problem: { key: 'chats.doc_blank', params: { name } } });
    return doc;
  } catch (e) {
    if (/^chat_document_/.test(e.code)) e.problem = { key: `msg.${e.code}.why`, params: { name } };
    throw e;
  } finally { onReader?.(null); }
}
/** A text file with its text. One in another encoding goes out in UTF-8: the model would get nonsense otherwise. */
export async function readText(a) {
  const raw = atob(a.url.slice(a.url.indexOf(',') + 1)), bytes = new Uint8Array(raw.length);
  for (let i = 0; i < raw.length; i++) bytes[i] = raw.charCodeAt(i);
  const text = documents.decode(bytes);
  let again = null;
  try { new TextDecoder('utf-8', { fatal: true }).decode(bytes); } catch { again = dataUrl(text); }
  return { ...a, ...again, doc: await documents.readDocument({ name: a.name, unit: 'text', parts: [{ text }] }) };
}
/** The document of which a message has a part, to choose from it once more. Only a part went out before, so nothing is chosen for the user:
 *  not all of it either, although it may fit now. */
export async function again(v, a) {
  const buffer = await api.chatsFile(v.cid, a.hash);
  return { kind: 'text', name: a.name, size: a.size, mime: '', doc: Object.assign(await documents.documentOfKept(a, new TextDecoder().decode(buffer)), { by: 'pick' }) };
}
