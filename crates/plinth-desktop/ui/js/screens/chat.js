// Chat: the conversations of this PC, saved by Plinth and answered by the running model.
//
// chat/chats.js knows the conversations and talks to the backend, chat/side.js draws the list, and this file draws the open
// conversation and the composer. The page sends new words and files with the version it shows; the history is the backend's.
//
// Attachments (issue #239): a picture or a text file can be attached from the button, by dropping it on the card, or by
// pasting a picture. The file is read here, on this PC — nothing is uploaded — and the bytes go only to the local
// engine, through the gateway the chat has always used, and to the folder of the saved conversations. js/attachments.js holds
// the rules (what a file is, how big it may be, what the chip says); this screen reads the file, keeps one copy in the message
// and asks the backend whether the running model can see (the same facts the library card shows).
import { $, esc, ico, bad, toast, errorBlock, errParts, redrawKeepFocus, copyText, markCopied, infoDialog } from '../util.js';
import { S, running } from '../store.js';
import { api, byokChanges } from '../api.js';
import { chatTarget } from './chat-target.mjs';
import { t, th, ta, lz, raw, getLang } from '../i18n.js';
import { ATTACH, IMAGE_EXT, TEXT_EXT, kindOf, problemOf, removeAt, sizeLabel, chipHtml, messageHtml } from '../attachments.js';
import { context } from '../chat-context.js';
import { composing } from '../compose.js';
import { ReplyFeed } from './chat/markdown.js';
import { canPatch, parseHtml, morph, patchText, patchBlocks, adoptBlocks, follower, syncRows } from './chat/view.js';
import * as chats from './chat/chats.js';
import * as side from './chat/side.js';

const el = () => $('[data-view=chat]');
const target = chatTarget(api);
const local = () => target.state.kind === 'local';
byokChanges.addEventListener('change', () => {
  dropParked();
  if (local()) return;
  forgetTurn();
  target.invalidate();
  if (el() && !el().hidden) render();
});

const SUGGEST = [lz('common.introduce_yourself_in_three_sentences'), lz('chat.help_me_translate_the_weather'), lz('chat.write_a_python_function_that')];
/** The chat settings as saved: no number means no limit from Plinth, and thinking is on unless switched off. */
const chatSet = () => S.settings?.chat || {};
/** What the chip and the message render with (attachments.js imports nothing). */
const h = { t, ico, esc, size: sizeLabel };
/** What the file picker offers: the same extensions js/attachments.js accepts. */
const ACCEPT = [...IMAGE_EXT, ...TEXT_EXT].map((e) => `.${e}`).join(',');
/** Per-session pending/failed attachment entries, bounded reads and selection-order commits. Memory only. */
const ATTACH_READ_LIMIT = 2;
const attachSessions = new WeakMap();
function attachSession(c) {
  let st = attachSessions.get(c);
  if (!st) {
    st = { nextId: 1, nextOrder: 1, active: 0, inFlight: 0, entries: [], queue: [], orders: new WeakMap() };
    attachSessions.set(c, st);
  }
  return st;
}
/** True while any accepted-in-progress entry is still counted or any failed entry needs explicit removal. */
function attachBlocked(c) {
  const st = attachSessions.get(c);
  return !!st && (st.active > 0 || st.entries.length > 0);
}
// A set of files belongs to a *holder*: a conversation, for its composer, or its `editing`, for the message that is edited.
const inView = (c) => S.chat === c || S.chat.editing === c;
const areaOf = (c) => $(S.chat.editing === c ? '#chat-edit-files' : '#chat-attach-area');
const fieldOf = (c) => $(S.chat.editing === c ? '#chat-edit' : '#chat-in');
/** Toast only for the same local session while its Chat view is actually visible; UI failure cannot break state flow. */
function notifyAttach(c, problem) {
  try {
    if (inView(c) && local() && el() && !el().hidden) toast(t(problem.key, problem.params), 'error');
  } catch {}
}
/** Give pre-staged attachments earlier selection ordinals than new reads in this session. */
function ensureAttachmentOrders(c, st) {
  for (const att of c.attachments || []) {
    if (!st.orders.has(att)) st.orders.set(att, st.nextOrder++);
  }
}
/** Last remaining failed entry's real refusal reason, or null when none remain. */
function attachFailureProblem(st) {
  if (!st) return null;
  for (let i = st.entries.length - 1; i >= 0; i -= 1) {
    const entry = st.entries[i];
    if (entry.status === 'failed') {
      return entry.problem || { key: 'chat.attach_read_failed', params: { name: entry.name } };
    }
  }
  return null;
}
/** Release a bounded read slot once; a removed running entry releases its own slot immediately. */
function releaseAttachSlot(job, pump = true) {
  if (!job.slot) return;
  job.slot = false;
  job.st.inFlight = Math.max(0, job.st.inFlight - 1);
  if (pump && !job.c.gone) pumpAttachQueue(job.c, job.st);
}
/** Start queued reads up to the per-session limit, skipping entries removed before they start. */
function pumpAttachQueue(c, st) {
  if (c.gone) return;
  while (st.inFlight < ATTACH_READ_LIMIT && st.queue.length) {
    const job = st.queue.shift();
    if (job.entry.cancelled || !st.entries.includes(job.entry)) continue;
    job.slot = true;
    st.inFlight += 1;
    void runAttachmentJob(job).catch(() => {});
  }
}
/** Cancel a registered abortable read (FileReader) once; late callbacks stay inert. */
function abortAttachRead(job) {
  if (!job || !job.cancelRead) return;
  const cancel = job.cancelRead;
  job.cancelRead = null;
  try { cancel(); } catch {}
}
/** The model the capability answer belongs to: asking again on every redraw would be a loop, asking again for another
 *  model is the point. */
let capsFor = null;

let caps = null;
/** Whether the running model can see, from the backend's own answer for this exact model. */
const vision = () => !!(caps?.vision && caps.model && caps.model === S.instance?.name);

/** Asks the backend for the running model's vision facts once per model (a start, a switch or a stop changes the key). */
function ensureCaps() {
  // the answer belongs to **this** start: a restart of the same model is another start, so its own answer is asked for
  // again (issue #282) — an answer of an instance that has stopped is never reused for the one that replaced it
  const key = `${S.instance?.state}|${S.instance?.name || ''}|${S.instance?.file || ''}|${S.instance?.started_ms || 0}`;
  if (capsFor === key) return;
  capsFor = key;
  caps = null;
  api.chatCapabilities()
    .then((c) => {
      if (capsFor !== key) return;
      const changed = caps?.model !== c.model || caps?.vision !== c.vision;
      caps = c;
      if (changed && el() && !el().hidden) render();
    })
    .catch(() => { if (capsFor === key) caps = null; });
}

/** The backend's next-step buttons this screen owns. Other actions (View logs, Start it in Studio, Report)
 *  already have a global handler; without this mapping Retry is rendered with an action nobody handles. */
const ERROR_ACTIONS = { retry: 'chat-retry' };

/** The words in the composer of the open conversation. A test reads them here. */
export function draftText() { return S.chat.draft ?? ''; }

/** One attachment of a message: the picture once (the same `data:` URL the request carries), or a file's text. */
function attachmentsHtml(m) {
  return m.attachments?.length ? `<div class="msg-attach">${m.attachments.map((a) => messageHtml(a, h)).join('')}</div>` : '';
}

/** A reply's Markdown as blocks, kept with the message: a redraw for another reason does not parse it again. */
const feeds = new WeakMap();
function blocksOf(m) {
  let feed = feeds.get(m);
  if (!feed) { feed = new ReplyFeed(); feeds.set(m, feed); }
  return feed.update(m.content, m.done !== false);
}

/** The thinking is open until the answer starts, then one line. Once the person has opened or closed it, their choice stays. */
const thinkOpen = (m) => m.thinkOpen ?? !String(m.content || '').trim();
/** The model's thinking streams before its answer (the event carries it as `thinking`, see store.js); it is shown as plain
 *  text, quiet, and never mixed into what the conversation sends back. */
function thinkHtml(m, i, shell) {
  if (!m.thinking) return '';
  return `<details class="think"${thinkOpen(m) ? ' open' : ''}><summary data-action="chat-think" data-i="${i}">${t('chat.think_process')}</summary><p class="think-text" data-keep>${shell ? '' : esc(m.thinking)}</p></details>`;
}

/** `shell` leaves out the two parts that stream (the thinking and the answer): patchMessage puts those in place itself. */
export function msgHtml(m, i, shell = false) {
  // _new is set once, when the message is pushed: the bubble rises as it arrives, and a streamed patch never re-enters.
  const refused = (m.refused && m.role === 'user' ? `<p class="t-meta">${t('chats.refused')}</p>` : '')
    + (chats.hasEdit(S.chat, m.id) ? `<p class="t-meta">${t('chats.unsent_edit')}</p>` : '');
  const live = m.done === false;
  const open = `<div class="msg ${m.role}${live ? ' live' : ''}${m._new ? ' enter' : ''}${m.refused ? ' refused' : ''}"${live ? ' aria-busy="true"' : ''}>`;
  // what the person typed stays exactly what they typed
  if (m.role === 'user' && S.chat.editing && S.chat.editing.id === m.id) return editHtml(S.chat);
  if (m.role === 'user') return `${open}<span class="who">${t('chat.you')}</span><p>${esc(m.content)}</p>${attachmentsHtml(m)}${refused}</div>`;
  const ended = m.cancelled ? t('chat.stopped') : m.interrupted ? `<span class="t-meta">${t('chats.cut_off')}</span>` : m.failed ? `<span class="t-meta">${t('chats.reply_failed')}</span>` : m.finish_reason === 'length' ? `<span class="t-meta">${t('chats.at_limit')}</span>` : '';
  const tail = live && !m.content ? '<span class="caret"></span>' : ended;
  return `${open}<span class="who">${esc(m.model || S.instance.name || t('common.models'))}</span>${thinkHtml(m, i, shell)}`
    + `<div class="md" data-keep>${shell ? '' : blocksOf(m).blocks.join('')}</div>${tail ? `<p class="msg-tail">${tail}</p>` : ''}${attachmentsHtml(m)}${refused}</div>`;
}

/** A figure as it is shown: a measured one, or an estimate with ≈, or null when nobody has it. */
const figure = (measured, estimate, digits, unit) => (Number.isFinite(measured) ? `${measured.toFixed(digits)} ${unit}`
  : Number.isFinite(estimate) && estimate > 0 ? `≈ ${estimate.toFixed(digits)} ${unit}` : null);
const speedOf = (s) => figure(s.decode_tps, s.tok_s, 1, 'token/s');
const countOf = (s) => figure(s.completion_tokens, s.tokens, 0, 'token');
/** All figures of a reply, for the small window behind the (i) of its foot. */
function figuresHtml(m) {
  const s = m.stats || {}, speed = speedOf(s), count = countOf(s);
  const rows = [
    [t('chat.decode'), speed], [t('chat.generated'), count], [t('chat.ttft'), figure(s.ttft_ms, null, 0, 'ms')],
    [t('chat.prefill'), figure(s.prefill_tps, null, 1, 'token/s')], [t('chat.total'), figure(s.total_tokens, null, 0, 'token')],
  ];
  const estimated = `${speed}${count}`.includes('≈');
  return `<span class="badge ${estimated ? 'mist' : 'sage'} plain">${estimated ? t('chat.approx') : t('studio.measured')}</span>
    <dl>${rows.map(([k, v]) => `<div><dt>${k}</dt><dd>${v ?? '—'}</dd></div>`).join('')}</dl><p class="t-meta">${t('chat.stats_note')}</p>`;
}
/** One quiet line: how fast and how much. The rest is one press away. */
function statsHtml(m, i) {
  const line = [m.done === false ? t('common.generating') : null, speedOf(m.stats || {}), countOf(m.stats || {})].filter(Boolean).join(' · ');
  if (!line) return '';
  const all = m.done === false ? '' : `<button type="button" class="icon-btn" data-action="chat-figures" data-i="${i}" aria-haspopup="dialog" aria-label="${ta('chats.all_figures')}" title="${ta('chats.all_figures')}">${ico('info', true)}</button>`;
  return `<span>${line}</span>${all}`;
}

/** The editor in place of a message of the person. Its field and its files are left alone by a redraw. */
const editLocked = (c) => !sendable(c) || attachBlocked(c.editing);
function editHtml(c) {
  const e = c.editing;
  return `<div class="msg user editing"><textarea class="input" id="chat-edit" data-keep rows="2" aria-label="${ta('chats.edit_label')}">${esc(e.draft)}</textarea>
    <div id="chat-edit-files" data-keep></div>
    <div class="edit-foot"><button type="button" class="icon-btn" data-action="chat-attach" aria-label="${ta('chat.attach_a_file')}" title="${ta('chat.attach_a_file')}">${ico('attach', true)}</button>
      <button type="button" class="btn btn-ghost sm" data-action="chats-edit-cancel">${t('common.cancel')}</button>
      <button type="button" class="btn btn-primary sm" id="chat-edit-send" data-action="chats-edit-send"${editLocked(c) ? ' disabled' : ''}>${ico('send', true)}<span>${t('common.send')}</span></button></div></div>`;
}

/** ‹2/3›: which version of this message is shown, and the way to the others. */
function versionsHtml(c, m) {
  const all = m.siblings || [], at = all.indexOf(m.id);
  if (all.length < 2 || at < 0) return '';
  const off = chats.occupied(c) || lockedAway(c);
  const step = (to, icon, label) => `<button type="button" class="icon-btn" data-action="chats-version" data-from="${m.id}" data-id="${all[to] ?? ''}" aria-label="${label}" title="${label}"${off || all[to] == null ? ' disabled' : ''}>${ico(icon, true)}</button>`;
  return `<span class="versions" role="group" aria-label="${ta('chats.version_of', { at: at + 1, all: all.length })}">${step(at - 1, 'chevron-left', ta('chats.version_before'))}<span aria-hidden="true">${at + 1}/${all.length}</span>${step(at + 1, 'chevron-right', ta('chats.version_after'))}</span>`;
}
/** Whether nothing in this conversation can be changed: the saved ones are those of a newer Plinth. */
const lockedAway = (c) => !c.temporary && chats.readOnly();
const isLast = (c, m) => m === c.messages?.at(-1);
/** A question that was refused is not sent again, so there is nothing to answer once more. */
function canRepeat(c, i) { const q = c.messages[chats.questionOf(c, i)]; return sendable(c) && !!q && !q.refused; }
/** The backend goes on only with a reply that ended too early and has words. */
const canGoOn = (c, m) => isLast(c, m) && (m.cancelled || m.interrupted || m.finish_reason === 'length') && !!m.content.trim();

/** What can be done with a message, all of it: `[action, icon, label, off]`. */
function choices(c, m, i) {
  if (m.role === 'user') {
    return [
      ['chat-copy', 'copy', t('chats.copy_text'), !m.content],
      ['chats-edit', 'edit', t('chats.edit'), !sendable(c)],
      ['chats-delete-message', 'trash', t('chats.delete'), lockedAway(c) || c.sending || !!c.doing],
    ];
  }
  return [
    ['chat-copy', 'copy', t('common.copy'), !m.content],
    ['chats-regenerate', 'refresh', t('chats.regenerate'), !canRepeat(c, i)],
    ['chats-fork', 'fork', t('chats.fork'), lockedAway(c)],
    ['chats-delete-message', 'trash', t('chats.delete'), lockedAway(c) || c.sending || !!c.doing],
  ];
}
/** The line under a message. The last reply shows its buttons; those of the others come with the pointer or the focus, and where
 *  nothing can hover the "…" is always there and has them all. The versions are always seen, so they are at the edge the message
 *  is at: after the figures of a reply, and last under a question. */
function footHtml(m, i) {
  const c = S.chat;
  if (m.id == null || m.done === false || (c.editing && c.editing.id === m.id)) return '';
  const button = (action, icon, label, off, title = label) => `<button type="button" class="btn btn-ghost sm quick" data-action="${action}" data-id="${m.id}" title="${esc(title)}"${off ? ' disabled' : ''}>${ico(icon, true)}<span>${label}</span></button>`;
  const quick = m.role === 'user'
    ? button('chats-edit', 'edit', t('chats.edit'), !sendable(c))
    : (canGoOn(c, m) ? button('chats-continue', 'resume', t('chats.go_on'), !sendable(c)) : '')
      + (m.content ? button('chat-copy', 'copy', t('common.copy'), false, t('chat.copy_reply')) : '')
      + button('chats-regenerate', 'refresh', t('chats.regenerate'), !canRepeat(c, i));
  const versions = versionsHtml(c, m), actions = `<span class="msg-actions">${quick}<button type="button" class="icon-btn" data-action="chats-message-menu" data-id="${m.id}" aria-haspopup="menu" aria-label="${ta('chats.more_actions')}">${ico('more', true)}</button></span>`;
  return m.role === 'user' ? actions + versions : versions + actions;
}

export function replyHtml(m, i, shell = false) {
  const bubble = msgHtml(m, i, shell), last = isLast(S.chat, m) ? ' last' : '';
  if (m.role !== 'assistant') return `<div class="ask-block">${bubble}<div class="msg-foot">${footHtml(m, i)}</div></div>`;
  return `<div class="reply-block${last}">${bubble}<div class="msg-foot"><div class="reply-stats" role="group" aria-label="${ta('chat.reply_stats')}">${statsHtml(m, i)}</div>${footHtml(m, i)}</div></div>`;
}

/** One pending or failed attachment row; a failed row renders its own stored refusal reason. */
function attachEntryHtml(e) {
  const failed = e.status === 'failed';
  const problem = failed ? (e.problem || { key: 'chat.attach_read_failed', params: { name: e.name } }) : null;
  const label = failed
    ? t(problem.key, problem.params)
    : t('chat.attach_reading_named', { name: e.name });
  return `<li class="attach-chip ${failed ? 'attach-failed' : 'attach-reading'}"><span class="attach-glyph">${ico('file', true)}</span><span class="attach-text"><span class="attach-name" title="${esc(e.name)}">${esc(e.name)}</span><span class="t-meta">${esc(label)}</span></span><button type="button" class="icon-btn attach-remove" data-action="chat-attach-entry-remove" data-id="${e.id}" aria-label="${esc(t('chat.attach_remove_named', { name: e.name }))}">${ico('close', true)}</button></li>`;
}
/** Chips, synchronous read placeholders/failed rows, the reading status and the persistent refusal. */
function attachmentAreaHtml(c) {
  const atts = c.attachments || [];
  const st = attachSessions.get(c);
  const entries = st ? st.entries.slice() : [];
  const rows = `${atts.map((a, i) => chipHtml(a, i, h)).join('')}${entries.map(attachEntryHtml).join('')}`;
  const list = rows ? `<ul class="attach-list" aria-label="${ta('chat.attachments')}">${rows}</ul>` : '';
  const reading = st && st.active > 0
    ? `<p class="t-meta attach-reading" role="status">${ico('clock', true)}<span>${esc(t('chat.attach_reading'))}</span></p>`
    : '';
  // The refusal stays on screen while any failed entry remains; removal recomputes the remaining failure.
  const err = c.attachError ? `<p class="attach-error" role="alert">${ico('warning', true)}<span>${esc(t(c.attachError.key, c.attachError.params))}</span></p>` : '';
  return `${list}${reading}${err}`;
}
/** What the area shows, without the bytes: a picture is megabytes of text, and that is not built again for every redraw. */
const filesKey = (c) => JSON.stringify([getLang(), (c.attachments || []).map((a) => [a.name, a.size, !!a.url]), (attachSessions.get(c)?.entries || []).map((e) => [e.id, e.status]), c.attachError]);
const filesDrawn = new WeakMap(); // area -> key
function drawFiles(c) {
  const area = areaOf(c), key = filesKey(c);
  if (!area || filesDrawn.get(area) === key) return;
  filesDrawn.set(area, key);
  area.innerHTML = attachmentAreaHtml(c);
}
/** Patch only the attachment area/space/controls, never textarea/draft/focus; a DOM refresh error cannot strand state. */
function refreshAttachments(c) {
  if (!inView(c) || !local()) return;
  try {
    if (!el() || el().hidden) return;
    drawFiles(c);
    if (S.chat !== c) { const b = $('#chat-edit-send'); if (b) b.disabled = editLocked(S.chat); return; }
    const locked = attachBlocked(c);
    const send = $('#chat-send');
    if (send && send.dataset?.action === 'chat-send') {
      if (locked) {
        send.disabled = true;
        send.setAttribute?.('aria-disabled', 'true');
      } else {
        send.disabled = false;
        if (sendable(c)) send.removeAttribute?.('aria-disabled');
        else send.setAttribute?.('aria-disabled', 'true');
      }
    }
    const suggests = el().querySelectorAll?.('[data-action="chat-suggest"]');
    if (suggests) suggests.forEach((button) => { button.disabled = locked || !sendable(c); });
  } catch {}
}

/* ---------- where a message goes ---------- */

/** Whether the model a conversation is for is the one that runs. Only for the page: the backend checks the same before a send. */
function fits(target) {
  const i = S.instance;
  return running() && target?.kind === 'local' && target.instance_alias === i.alias && target.model === (i.library_id || `${i.repo}/${i.file}`);
}
/** Why the open conversation cannot send now, or null. Each of these is refused by the backend too; here it is said before
 *  anything was typed for nothing, with what to do instead. */
function hindrance(c) {
  if (!c.temporary && !chats.canSave()) return 'store';
  if (c.cid == null) return running() ? null : 'no-model';
  const target = c.meta?.target;
  if (target && fits(target)) return null;
  if (!c.meta) return null; // still loading
  return !target ? 'no-target' : target.kind === 'service' ? 'service' : 'other-model';
}
const sendable = (c) => !hindrance(c) && !chats.occupied(c);
const short = (model) => String(model || '').split('/').at(-1);

function hindranceHtml(c) {
  const why = hindrance(c), target = c.meta?.target;
  if (!why) return '';
  const studio = `<button class="link" data-action="goto" data-to="workspace">${t('chat.go_to_studio_to_start')}</button>`;
  const use = running() ? `<div class="chips"><button type="button" class="btn btn-outline sm" data-action="chats-use-running">${th('chats.use_running', { model: S.instance.name })}</button></div>` : ` ${studio}`;
  const box = (text, more) => `<div class="notice" id="chat-why">${ico('info')}<div class="grow"><span>${text}</span>${more}</div></div>`;
  if (why === 'store') return box(t('chats.cannot_save'), `<div class="chips"><button type="button" class="btn btn-outline sm" data-action="chats-new-temporary">${t('chats.new_temporary')}</button></div>`);
  if (why === 'no-model') return box(t('chat.start_a_model_first_to'), ` ${studio}`);
  if (why === 'no-target') {
    const from = c.meta.imported_target;
    return box(from ? th(from.host ? 'chats.imported_from_host' : 'chats.imported_from', { model: short(from.model), host: from.host || '' }) : t('chats.no_target'), use);
  }
  if (why === 'service') return box(th('chats.service_target', { model: short(target.model), host: target.host || '' }), use);
  return box(th(running() ? 'chats.other_model' : 'chats.model_off', { model: short(target.model) }), use);
}

/** What stands between the conversation and the composer: why nothing can be sent, what went wrong, what is not saved yet. */
function notesHtml(c) {
  const why = hindranceHtml(c);
  // the reason above says the same as these answers of the backend, and has the button
  const same = why && ['chat_model_changed', 'chat_no_target', 'chat_no_model', 'chat_store_newer'].includes(c.error?.code);
  const unsaved = c.unsaved
    ? `<div class="notice caution" role="alert">${ico('warning')}<div class="grow"><p class="t-item">${t('chats.unsaved')}</p><p class="t-meta">${esc(errParts(c.unsaved.error).what)} ${t('chats.unsaved_note')}</p></div></div>`
    : '';
  const failed = c.loadError?.stale ? { what: t('chats.stale'), why: t('chats.stale_note') } : c.loadError;
  const loading = failed ? `${errorBlock({ ...failed, noReport: true })}<div class="chips"><button type="button" class="btn btn-outline sm" data-action="chats-reload">${t('chats.try_again')}</button></div>` : '';
  return `${loading}${unsaved}${c.compactError ? errorBlock({ ...c.compactError, next: [] }) : ''}${c.error && !same ? errorBlock(c.error, ERROR_ACTIONS) : ''}${why}`;
}

/** The composer's buttons: one to send, or one to stop what is being written. */
function sendHtml(c) {
  if (c.busy || c.sending || c.compacting) return `<button class="btn btn-outline" id="chat-send" data-action="chat-stop">${ico('stop', true)}${t('common.stop')}</button>`;
  const locked = attachBlocked(c);
  return `<button class="btn btn-primary" id="chat-send" data-action="chat-send" ${sendable(c) && !locked ? '' : 'aria-disabled="true"'} ${locked ? 'disabled' : ''}>${ico('send', true)}${t('common.send')}</button>`;
}
/** The composer's own row: the attach button, the preview chips, the refusal in words, and the field. It stays on the page while
 *  replies come and go, so what is typed, and how far an input method has got with it, is never in the way of a redraw. */
function composerHtml(c) {
  return `<div id="chat-attach-area">${attachmentAreaHtml(c)}</div>
    <div class="composer">
      <input type="file" id="chat-file" hidden multiple accept="${esc(ACCEPT)}">
      <button type="button" class="icon-btn" data-action="chat-attach" aria-label="${ta('chat.attach_a_file')}" title="${ta('chat.attach_a_file')}">${ico('attach')}</button>
      <textarea class="input" id="chat-in" rows="2" placeholder="${ta('chat.type_here_enter_sends_shift')}" aria-label="${ta('common.type_a_message')}">${esc(c.draft ?? '')}</textarea>
      <span class="chat-part" id="chat-part-send">${sendHtml(c)}</span>
    </div>
    <div class="chat-space" id="chat-space">${spaceHtml(c)}</div>`;
}

/** What a request of this conversation would carry: the notes in place of what they stand for, then the rest. */
function carried(c) {
  if (!c.summary) return c.messages;
  const from = c.messages.findIndex((m) => m.id === c.summary.covers_to) + 1;
  const rest = c.messages.slice(from), last = rest.at(-1);
  // the figures of a reply from before the notes count what the notes have replaced
  if (last && last.created_at < c.summary.created_at) rest[rest.length - 1] = { ...last, beforeCompaction: true };
  return [{ role: 'system', content: c.summary.content }, ...rest];
}
/** Whether there is something to summarize: a complete answer to the last question, and more than one message before it. */
function canCompact(c) {
  const list = carried(c), question = list.findLastIndex((m) => m.role === 'user');
  return c.cid != null && question >= 2 && list.at(-1).status === 'done' && !!list.at(-1).content.trim();
}
function spaceHtml(c) {
  if (!local() || !c.messages?.length) return '';
  const parts = [];
  let full = false;
  if (fits(c.meta?.target)) {
    const info = context(carried(c), S.instance.ctx, c.draft ?? '');
    const n = (v) => raw(v ?? '—');
    parts.push(`<span>${th('chat.space_line', { used: n((info.estimated ? '≈' : '') + (info.used ?? '—')), max: n(info.max), left: n(info.left) })}</span>`);
    full = info.warn || info.used * 2 >= info.max;
    if (info.warn) parts.push(`<b>${t('chat.space_warn')}</b>`);
  }
  if (c.compacting || (c.sending && c.compact)) {
    const { pass, part, parts: total } = c.compact || {};
    parts.push(`<span role="status">${pass ? t('chat.compacting', { pass, part, total }) : t('chats.compact_starting')}</span>`);
  } else {
    if (c.compact?.stopped) parts.push(`<span role="status">${t('chats.compact_stopped')}</span>`);
    // before half of it is used there is no reason to, and the menu of the conversation has it for who wants to
    if (full && sendable(c) && canCompact(c)) parts.push(`<button type="button" class="btn btn-pebble sm" data-action="chat-compact">${t('chat.compact')}</button>`);
  }
  return parts.join('');
}

// External drafts and answers never enter local chat history or settings.
let external = { text: '' };
// Unsent text from an idle verified preview, parked only across a Chat panel navigation
// in this window. It holds no ticket or reply and must re-verify the same profile.
// Text whose outcome may already have left the app (or is unknown) keeps its existing
// warning instead of returning as an unsent draft. Cancel-before-handoff, stale and
// unverified results are definitely unsent and return without a possible-delivery warning.
const MAYBE_SENT = new Set(['chat.turn_stopped', 'chat.turn_discarded', 'chat.turn_failed']);
let parked = null;
let parkedEpoch = 0;
function dropParked() {
  parked = null;
  parkedEpoch++;
}
function cautionStatus(status) {
  return MAYBE_SENT.has(status) ? status : null;
}
function sameParked(state, draft) {
  return !!draft && state.kind === 'verified' &&
    state.keyRef === draft.keyRef && state.baseUrl === draft.baseUrl && state.model === draft.model;
}
function forgetTurn() {
  const old = external;
  external = { text: '' };
  if (old.id) void api.cancelTurn(old.id).catch(() => {});
}

export function destroy() {
  // Retire the ticket/reply as before; verified text stays in memory, and a possibly-sent
  // or unknown outcome also keeps its warning across navigation.
  if (target.state.kind === 'verified') {
    parked = !external.busy && external.text ? {
      keyRef: target.state.keyRef, baseUrl: target.state.baseUrl, model: target.state.model, text: external.text,
      status: cautionStatus(external.status),
    } : null;
    parkedEpoch++;
  }
  forgetTurn();
  if (!local()) el()?.replaceChildren?.();
  target.local();
}

async function cancelTurn() {
  const old = external;
  if (!old.busy) return;
  const stopped = external = { text: old.text, status: 'chat.turn_cancelled' };
  if (old.id) {
    stopped.status = 'chat.turn_stopped';
    if (!await api.cancelTurn(old.id).catch(() => true)) stopped.status = 'chat.turn_cancelled';
  }
  if (external === stopped) render();
}

async function reviewTurn() {
  const profile = target.state;
  // Keep the selected/edited text, not the DOM textarea value: browsers normalize CR/CRLF
  // line endings in a textarea for display, which must not silently rewrite an untouched summary.
  const text = external.text;
  if (profile.kind !== 'verified' || external.busy || !text?.trim() || !profile.displayUrl.startsWith('https://')) return;
  const job = external = { text, busy: true, status: 'chat.turn_wait' };
  const same = () => job === external && target.state === profile;
  render();
  try {
    const id = await api.prepareTurn(profile.keyRef, text);
    if (!same()) {
      await api.cancelTurn(id);
      return;
    }
    job.id = id;
    // Only the host's native question can authorize the immutable snapshot.
    const answer = await api.reviewTurn(id);
    if (same()) external = { text: '', answer, status: 'chat.turn_reply' };
  } catch (e) {
    if (!same()) return;
    external = { text, status: e?.raw === 'byok_cancelled' ? 'chat.turn_cancelled'
      : e?.raw === 'byok_after_handoff' ? 'chat.turn_discarded'
      : e?.raw === 'byok_caller_unverified' ? 'chat.turn_unverified'
      : e?.raw === 'byok_stale' ? 'chat.turn_stale'
      : job.id == null ? 'chat.turn_not_sent' : 'chat.turn_failed' };
  }
  if (target.state === profile) render();
}

function turnHtml(url) {
  if (!url.startsWith('https://')) return `<p>${t('chat.turn_https')}</p>`;
  const { busy, status, answer } = external;
  return `<label>${t('chat.turn_text')}
      <textarea class="input" id="byok-text" rows="6" autocomplete="off" spellcheck="false" ${busy ? 'readonly' : ''}></textarea>
    </label>
    <button type="button" class="btn btn-primary" id="byok-review">${t(busy ? 'chat.turn_stop' : 'chat.turn_review')}</button>
    <p role="status">${status ? t(status) : ''}</p>
    ${answer == null ? '' : `<div class="msg assistant"><p>${esc(answer)}</p></div>`}`;
}

function renderPreview() {
  const { kind, displayUrl, model } = target.state;
  const label = { checking: 'chat.target_checking', missing: 'chat.target_missing',
    repair: 'chat.target_repair', failed: 'chat.target_failed', unavailable: 'chat.target_failed',
    verified: 'chat.target_verified' }[kind];
  redrawKeepFocus(el(), () => {
    el().innerHTML = `
      <div class="page-head"><h1 class="t-display" id="h-chat" tabindex="-1">${t('common.chat')}</h1></div>
      <section class="card">
        <h2 class="t-card">${t('chat.target_preview')}</h2>
        ${kind === 'verified' ? `<div class="msg"><p><bdi>${esc(model)}</bdi></p><p dir="ltr">${esc(displayUrl)}/chat/completions</p></div>` : ''}
        <p role="status">${kind === 'verified' && !displayUrl.startsWith('https://') ? '' : t(label)}</p>
        ${kind === 'verified' ? turnHtml(displayUrl) : ''}
        <div class="chips">
          <button class="btn btn-primary" data-action="chat-local">${t('chat.target_return')}</button>
          ${kind === 'checking' ? '' : `<button class="btn btn-outline" data-action="chat-byok">${t('chat.target_retry')}</button>`}
        </div>
      </section>`;
    const box = $('#byok-text');
    if (box) {
      box.value = external.text;
      box.addEventListener('input', () => {
        if (external.busy) { void cancelTurn(); return; }
        external.text = box.value;
      });
      $('#byok-review').addEventListener('click', external.busy ? cancelTurn : reviewTurn);
    }
  });
}

/* ---------- the page ---------- */

/** The settings of every local chat, behind a button of the conversation's head. */
function optionsHtml() {
  const i = S.instance;
  return `<label class="switch"><input type="checkbox" id="chat-thinking" data-chat="thinking" ${chatSet().thinking !== false ? 'checked' : ''}><span class="track"></span><span>${t('chat.thinking')}</span></label>
    <p class="t-meta">${t('chat.thinking_hint')}</p>
    <label class="chat-limit"><span>${t('chat.longest_answer')}</span><input class="input mono" id="chat-max" type="number" min="1" max="1048576" data-chat="max_tokens" value="${chatSet().max_tokens ?? ''}" placeholder="${ta('chat.no_limit')}"></label>
    <p class="t-meta">${t('chat.no_limit_means_the_engine')}</p>
    ${running() && i.ctx > 0 ? `<p class="t-item">${th('hub.context', { context: i.ctx })}</p>` : ''}
    <div class="chips"><button class="btn btn-ghost sm" data-action="goto" data-to="monitor">${t('common.monitor')}</button>
      <button class="btn btn-ghost sm" data-action="goto" data-to="models/downloaded">${t('chat.switch_model')}</button>
      <button class="btn btn-outline sm" data-action="chat-byok">${t('chat.target_preview')}</button></div>`;
}
function headHtml(c) {
  const name = c.cid == null ? (c.temporary ? t('chats.new_temporary') : t('chats.new')) : side.nameOf(c.meta);
  const title = side.renaming?.where === 'top' && side.renaming.cid === c.cid ? side.renameHtml() : `<h1 class="t-card" id="h-chat" tabindex="-1" title="${esc(name)}">${esc(name)}</h1>`;
  const menu = c.cid == null ? '' : `<button type="button" class="icon-btn" id="chat-title-menu" data-action="chats-menu" data-where="top" data-id="${c.cid}" aria-haspopup="menu" aria-label="${ta('chats.more_for', { name })}">${ico('more', true)}</button>`;
  const model = running() ? `<span class="chip chat-name" title="${esc(S.instance.file || '')}">${esc(S.instance.name)}</span>` : '';
  return `<button type="button" class="icon-btn" id="chat-drawer" data-action="chats-drawer" aria-expanded="${side.drawerOpen()}" aria-controls="chat-side" aria-label="${ta('chats.open_list')}">${ico('sidebar', true)}</button>
    <div class="chat-title">${title}${menu}</div>
    ${c.temporary ? `<span class="badge plain mist">${t('chats.temporary')}</span>` : ''}${model}`;
}
const temporaryHtml = (c) => (c.temporary ? `<p class="chat-temporary">${ico('clock', true)}<span>${t('chats.temporary_note')}</span></p>` : '');

const emptyHtml = (c) => (c.loaded === false
  ? `<div class="chat-empty"><p class="t-meta" role="status">${c.loadError ? '' : t('chats.loading_one')}</p></div>`
  : `<div class="chat-empty"><p class="t-item">${t('chat.say_something')}</p><p class="t-meta">${t('chat.type_here_enter_sends_shift')}</p>
      <div class="chips">${SUGGEST.map((s, j) => `<button class="btn btn-pebble sm" id="chat-example-${j}" data-action="chat-suggest" data-text="${esc(s)}" ${sendable(c) && !attachBlocked(c) ? '' : 'disabled'}>${t('chat.example_' + j)}</button>`).join('')}</div></div>`);

/** The parts that are drawn again as a whole, when they are not what they were. The conversation, the composer's field and the
 *  search field are not among them: those are patched, or left alone. */
const parts = (c) => ({
  'chat-part-head': headHtml(c),
  'chat-part-temporary': temporaryHtml(c),
  'chat-part-notes': notesHtml(c),
  'chat-part-send': sendHtml(c),
  'chat-space': spaceHtml(c),
  'chat-options': optionsHtml(),
});

let drawnLanguage = null;
export function render() {
  if (!local()) return renderPreview();
  const c = S.chat;
  if (running()) ensureCaps(); else { capsFor = null; caps = null; }
  void chats.begin();
  if (canPatch() && $('#chat-list', el()) && drawnLanguage === t('common.copy')) return draw();
  drawnLanguage = t('common.copy');
  const at = parts(c), part = (name) => `<div class="chat-part" id="chat-part-${name}">${at[`chat-part-${name}`]}</div>`;
  redrawKeepFocus(el(), () => {
    el().innerHTML = `
    <div class="chat-app${side.drawerOpen() ? ' drawer' : ''}">
      <aside class="card chat-side" id="chat-side" aria-label="${ta('chats.list')}">${side.sideHtml(canPatch())}</aside>
      <div class="chat-scrim" data-action="chats-drawer" aria-hidden="true"></div>
      <section class="card chat-card" id="chat-card" aria-label="${ta('common.chat')}">
        <p class="attach-drop" aria-hidden="true">${ico('attach', true)}<span>${t('chat.drop_to_attach')}</span></p>
        <header class="chat-head">${part('head')}
          <details class="chat-more" id="chat-settings"><summary class="btn btn-ghost sm">${ico('tuning', true)}<span>${t('chats.options')}</span></summary><div class="chat-options" id="chat-options">${at['chat-options']}</div></details>
        </header>
        ${part('temporary')}
        <div class="chat-list" id="chat-list" role="log" aria-live="polite" aria-label="${ta('chat.conversation')}">${canPatch() ? '' : threadHtml(c)}</div>
        ${part('notes')}
        ${composerHtml(c)}
      </section>
      <div class="chat-undos" id="chat-undos" role="status">${side.undosHtml()}</div>
    </div>
    <div class="chat-menu" id="chat-menu" popover role="menu"></div>
    <div class="chat-menu chat-figures" id="chat-figures" popover role="dialog" tabindex="-1" aria-label="${ta('chat.reply_stats')}"></div>
    <p class="sr" role="status" id="chat-said"></p>`;
  });
  const l = $('#chat-list');
  shownView = null;
  if (l && canPatch()) draw();
  for (const m of c.messages) delete m._new;
}
side.menuMore((cid) => (chats.isOpen(cid) && sendable(S.chat) && canCompact(S.chat) ? [['chat-compact', 'dedup', t('chat.compact')]] : []));
side.onRedraw(() => { if (local() && el() && !el().hidden) render(); });

/** Brings the page up to date without building it again. */
function draw() {
  const c = S.chat;
  chats.news.any = false;
  side.drawSide();
  redrawKeepFocus(el(), () => { for (const [id, html] of Object.entries(parts(c))) side.put(id, html); });
  const box = $('#chat-in');
  if (box && box.value !== (c.draft ?? '') && !composing(null, box)) box.value = c.draft ?? '';
  const l = $('#chat-list');
  drawFiles(c);
  drawList(l);
  // every message was on screen at that point: only a message pushed later rises in
  for (const m of c.messages) delete m._new;
}

export function update(what) {
  if (!local() && document.activeElement?.id === 'byok-text') return;
  if (!local() || what !== 'chat' || !canPatch()) return render();
  const c = S.chat, l = $('#chat-list');
  // Words of a reply that is on the page: patch it, and leave the rest alone. Everything else is a redraw.
  if (l && c.busy && !chats.news.any && shownView === c && nodes.get(c.messages.at(-1))?.parentNode === l) return soon();
  render();
}

/* ---------- the conversation on the page ---------- */

/** How many messages are drawn at first, and how many more each time the reader gets to the top. A long conversation would
 *  otherwise take seconds to draw, and most of it is never looked at. */
const WINDOW = 30;
/** The node of each message that is drawn, and the markup around its streamed parts as last drawn. */
const nodes = new WeakMap();
const drawnAs = new WeakMap();
const followers = new WeakMap();
/** The conversation the list shows. */
let shownView = null;
function followerOf(l) {
  if (!followers.has(l)) {
    const follow = follower(l);
    followers.set(l, follow);
    // a smaller window, or a note above the composer, must not leave a reader who was at the end short of it
    if (typeof ResizeObserver === 'function') new ResizeObserver(() => { follow.before(); follow.after(); }).observe(l);
  }
  return followers.get(l);
}

/** The bubble of a list entry: a reply has its figures around it, another message is the bubble itself. */
const bubbleOf = (node) => (node.matches('.msg') ? node : $('.msg', node));

function makeMessage(m, i) {
  const node = parseHtml(replyHtml(m, i)).firstElementChild;
  nodes.set(m, node);
  drawnAs.set(node, null);
  const md = $('.md', node);
  if (md) adoptBlocks(md, blocksOf(m).blocks);
  // The entrance class goes when its animation ends, or every later visit to the page would play it again.
  const bubble = bubbleOf(node);
  bubble.addEventListener('animationend', (e) => { if (e.target === bubble) bubble.classList.remove('enter'); });
  return node;
}
/** Brings one message up to date in place. */
function patchMessage(node, m, i) {
  const html = replyHtml(m, i, true);
  if (drawnAs.get(node) !== html) {
    const fresh = parseHtml(html).firstElementChild;
    if (bubbleOf(node).matches('.enter')) bubbleOf(fresh).classList.add('enter'); // let a running entrance finish
    morph(node, fresh);
    drawnAs.set(node, html);
  }
  const think = $('.think-text', node), md = $('.md', node);
  if (think) patchText(think, m.thinking);
  if (md) { const { blocks, stable } = blocksOf(m); patchBlocks(md, blocks, stable); }
}

const earlierHtml = (n) => `<div class="chat-earlier"><button type="button" class="btn btn-ghost sm" data-action="chats-earlier">${t('chats.show_earlier', { count: n })}</button></div>`;
/** The line between what the notes stand for and what is still sent. The messages above it stay readable. */
const cutHtml = (s) => `<details class="chat-cut"><summary><span>${t('chats.cut')}</span></summary><p>${esc(s.content)}</p></details>`;
const keys = new WeakMap();
let nextKey = 1;
const keyOf = (m) => { if (!keys.has(m)) keys.set(m, `m${nextKey++}`); return keys.get(m); };

/** What the list shows, from top to bottom. */
function entries(c) {
  const n = c.messages.length;
  if (!n) { c.from = null; return [{ key: 'empty', html: emptyHtml(c) }]; }
  // a load can bring fewer messages than were shown; the end is always in view
  c.from = Math.min(c.from ?? Infinity, Math.max(0, n - WINDOW));
  const out = c.from ? [{ key: 'earlier', html: earlierHtml(c.from) }] : [];
  for (let i = c.from; i < n; i++) {
    const m = c.messages[i];
    out.push({ key: keyOf(m), make: () => makeMessage(m, i), patch: (node) => patchMessage(node, m, i) });
    if (c.summary && m.id === c.summary.covers_to) out.push({ key: 'cut', html: cutHtml(c.summary) });
  }
  return out;
}
/** The same as one string, for the tests that draw without a DOM. */
const threadHtml = (c) => (c.messages.length ? c.messages.map((m, i) => replyHtml(m, i)).join('') : emptyHtml(c));

function drawList(l) {
  const c = S.chat, follow = followerOf(l);
  if (shownView && shownView !== c) shownView.scroll = l.scrollHeight - l.scrollTop - l.clientHeight < 36 ? null : l.scrollTop;
  const other = shownView !== c;
  if (!other) follow.before();
  const stood = l.scrollTop;
  // Something was done to a message: it stays where it is on the screen, and what is above it does not change.
  const anchor = !other && c.hold > 0 ? nodes.get(c.messages[c.hold - 1]) : null, top = anchor?.isConnected ? anchor.getBoundingClientRect().top : null;
  if (c.jump != null) { const i = c.messages.findIndex((m) => m.id === c.jump); if (i >= 0) c.from = Math.min(c.from ?? Infinity, Math.max(0, i - 3)); }
  syncRows(l, entries(c));
  shownView = c;
  if (other) { l.scrollTop = c.scroll ?? l.scrollHeight; follow.moved(); }
  else if (c.hold != null) {
    follow.hold(stood);
    // more of what came before may have been drawn above it
    const moved = top == null ? 0 : anchor.getBoundingClientRect().top - top;
    if (Math.abs(moved) >= 1) follow.hold(stood + moved);
  } else follow.after();
  c.hold = null;
  if (c.editing) drawFiles(c.editing);
  if (c.jump != null && c.loaded) jumpTo(c, l, follow);
  for (const m of c.messages.slice(c.from)) for (const a of m.attachments || []) if (a.kind === 'image' && !a.url && a.hash) fetchPicture(c, a);
}
/** Brings the message that was looked for into view and marks it for a moment. */
function jumpTo(c, l, follow) {
  const node = nodes.get(c.messages.find((m) => m.id === c.jump));
  c.jump = null;
  if (!node?.isConnected) return;
  const top = node.getBoundingClientRect().top - l.getBoundingClientRect().top;
  l.scrollTop += top - 16;
  follow.moved();
  // for the keyboard and a screen reader; it is no control, so it gets no ring (css/chat.css)
  node.setAttribute('tabindex', '-1');
  if (side.focusFree('#chat-rows, #chat-drawer')) node.focus({ preventScroll: true });
  const bubble = bubbleOf(node);
  bubble.classList.add('mark', 'found');
  setTimeout(() => bubble.classList.remove('found'), 1600); // and it fades
}
function fetchPicture(c, a) {
  chats.picture(c, a).then((got) => { if (got && S.chat === c && el() && !el().hidden) render(); }).catch(() => {});
}

/** Draws more of what came before, with the message at the top of the view staying where it is. */
function showEarlier() {
  const c = S.chat, l = $('#chat-list');
  if (!l || !c.from || shownView !== c) return;
  const below = l.scrollHeight - l.scrollTop;
  const first = c.messages[c.from];
  const hadFocus = l.querySelector('.chat-earlier')?.contains(document.activeElement);
  c.from = Math.max(0, c.from - WINDOW);
  syncRows(l, entries(c));
  l.scrollTop = l.scrollHeight - below;
  followerOf(l).moved();
  // at the top the button is gone, and the focus must not go with it
  if (hadFocus && !c.from) { const node = nodes.get(first); node?.setAttribute('tabindex', '-1'); node?.focus({ preventScroll: true }); }
}
document.addEventListener('scroll', (e) => {
  const l = e.target;
  if (l?.id !== 'chat-list') return;
  followerOf(l).scrolled();
  if (l.scrollTop < 240 && S.chat.from && shownView === S.chat) showEarlier();
}, true);
// the options of the head close like a menu: on a click elsewhere, or with Escape
document.addEventListener('click', (e) => { const d = $('#chat-settings'); if (d?.open && !d.contains(e.target)) d.open = false; });

// Tokens can arrive faster than the screen refreshes. The reply is drawn at most once per frame, and when drawing itself
// takes long (one enormous code block) at most a quarter of the time goes into it, so typing and scrolling stay smooth.
let waiting = false, cost = 0, lastDraw = 0;
function soon() {
  if (waiting) return;
  waiting = true;
  const rest = lastDraw + cost * 3 - performance.now();
  if (rest > 16) setTimeout(() => requestAnimationFrame(drawLive), rest);
  else requestAnimationFrame(drawLive);
}
function drawLive() {
  waiting = false;
  const c = S.chat, l = $('#chat-list'), m = c.messages.at(-1), node = m && nodes.get(m);
  // the turn ended or the page changed meanwhile: that drew everything already
  if (!c.busy || !l || !local() || el().hidden || shownView !== c || node?.parentNode !== l) return;
  const start = performance.now(), follow = followerOf(l);
  follow.before();
  patchMessage(node, m, c.messages.length - 1);
  follow.after();
  lastDraw = performance.now();
  cost = lastDraw - start;
}

/* ---------- copying and links ---------- */

/** Read out by a screen reader. Cleared first, so the same words twice are said twice. */
function say(text) {
  const box = $('#chat-said');
  if (!box) return;
  box.textContent = '';
  requestAnimationFrame(() => { box.textContent = text; });
}
/** Copies and says so, on the button and aloud. When the clipboard refuses, the text is selected for Ctrl+C instead. */
async function copyFrom(b, text, node) {
  if (await copyText(text)) { if (b) markCopied(b); else toast(t('common.copied')); say(t('common.copied')); return; }
  const range = document.createRange();
  range.selectNodeContents(node);
  getSelection().removeAllRanges();
  getSelection().addRange(range);
  toast(t('chat.copy_failed'), 'error');
}
/** Opens a link of a reply in the system browser. The backend opens https (and http to this PC) only; for any other
 *  address, or when no browser starts, the address is copied, and when that fails too it is shown ready to be copied. */
async function openLink(url) {
  try { await api.openUrl(url); return; } catch { /* say what to do instead */ }
  if (await copyText(url)) { toast(t('chat.link_copied')); return; }
  infoDialog({ title: t('chat.link_title'), body: `<p>${t('chat.link_by_hand')}</p><textarea class="input mono" id="chat-link-url" rows="3" readonly aria-label="${ta('chat.link_title')}">${esc(url)}</textarea>` });
  const box = $('#chat-link-url');
  box?.focus();
  box?.select();
}

/** Goes to the end of the conversation and follows it from there. */
function toEnd() {
  const l = $('#chat-list');
  if (!l || !canPatch()) return;
  l.scrollTop = l.scrollHeight;
  followerOf(l).moved();
}
/** Begins a new conversation. What is being written in another one goes on. */
function startNew(temporary) {
  chats.start(temporary);
  if (local() && el() && !el().hidden) render();
  $('#chat-in')?.focus();
}
/** The same from outside the page, with everything of an external preview dropped. */
export function clearChat() {
  destroy();
  dropParked();
  startNew(false);
}

/** Sends to the open conversation. False when it cannot be sent now; the draft is then still there. */
export async function send(text, files = [], typed = true) {
  const c = S.chat;
  if (!local() || (!text.trim() && !files.length) || attachBlocked(c) || !sendable(c)) return false;
  return chats.send(c, text, files, typed);
}

function cancelEdit() {
  const c = S.chat, i = c.messages.findIndex((m) => m.id === c.editing?.id);
  chats.endEdit(c);
  nodes.get(c.messages[i])?.querySelector('[data-action="chats-edit"]')?.focus({ preventScroll: true });
}
function sendEdit() {
  const c = S.chat, e = c.editing;
  if (!e || editLocked(c)) return;
  if (!e.draft.trim() && !e.attachments.length) return bad($('#chat-edit'));
  const request = chats.sendEdit(c);
  $('#chat-in')?.focus({ preventScroll: true });
  return request;
}

/* ---------- files ---------- */

/** A file's bytes as the `data:` URL the request carries (the CSP allows `data:` images, and so does the engine). */
const dataUrl = (file, onReader) => new Promise((resolve, reject) => {
  const r = new FileReader();
  let settled = false;
  const finish = (fn, value) => {
    if (settled) return;
    settled = true;
    try { onReader?.(null); } catch {}
    fn(value);
  };
  const abort = () => {
    if (settled) return;
    try { r.abort(); } catch {}
    finish(reject, new Error('read cancelled'));
  };
  try { onReader?.(abort); } catch {}
  r.onload = () => finish(resolve, String(r.result));
  r.onerror = () => finish(reject, r.error || new Error('read failed'));
  r.onabort = () => finish(reject, new Error('read cancelled'));
  try { r.readAsDataURL(file); } catch (e) { finish(reject, e); }
});

/** Reads one accepted file into the attachment the message keeps: all of it, because the saved conversation keeps all of it. */
async function readAttachment(f, onReader) {
  return { kind: kindOf(f.name, f.type), name: f.name, size: f.size, mime: f.type || '', url: await dataUrl(f, onReader) };
}

/** Reads one reserved file; successful merge commits in selection order and removes its placeholder only after merge. */
async function runAttachmentJob(job) {
  const { c, st, entry, file } = job;
  let att = null;
  let problem = null;
  let committed = false;
  try {
    try {
      att = await readAttachment(file, (cancel) => {
        if (!cancel) { job.cancelRead = null; return; }
        if (entry.cancelled || c.gone || !st.entries.includes(entry)) {
          try { cancel(); } catch {}
          return;
        }
        job.cancelRead = cancel;
      });
    } catch {
      problem = { key: 'chat.attach_read_failed', params: { name: entry.name } };
    }
    if (c.gone || entry.cancelled || !st.entries.includes(entry)) return;
    if (!problem) {
      const current = c.attachments || [];
      if (current.length >= ATTACH.count) {
        problem = { key: 'chat.attach_too_many', params: { count: ATTACH.count } };
      } else {
        ensureAttachmentOrders(c, st);
        const candidate = current.slice();
        let at = candidate.length;
        for (let i = 0; i < candidate.length; i += 1) {
          const ord = st.orders.get(candidate[i]);
          if (ord !== undefined && ord > entry.order) { at = i; break; }
        }
        candidate.splice(at, 0, att);
        st.orders.set(att, entry.order);
        c.attachments = candidate;
        committed = true;
        const entryIndex = st.entries.indexOf(entry);
        if (entryIndex >= 0) st.entries.splice(entryIndex, 1);
        return;
      }
    }
    entry.status = 'failed';
    entry.problem = problem;
    c.attachError = problem;
    notifyAttach(c, problem);
  } catch {
    if (committed) {
      const entryIndex = st.entries.indexOf(entry);
      if (entryIndex >= 0) st.entries.splice(entryIndex, 1);
    } else if (!entry.cancelled && st.entries.includes(entry)) {
      if (!problem) problem = { key: 'chat.attach_add_failed', params: { name: entry.name } };
      entry.status = 'failed';
      entry.problem = problem;
      c.attachError = problem;
      notifyAttach(c, problem);
    }
  } finally {
    job.cancelRead = null;
    if (entry.counted) {
      entry.counted = false;
      st.active = Math.max(0, st.active - 1);
    }
    releaseAttachSlot(job);
    if (inView(c) && !entry.cancelled) refreshAttachments(c);
  }
}

/** Adds files picked/dropped/pasted. Valid files synchronously reserve visible entries, then queued reads start. */
async function addFiles(files, c = S.chat) {
  if (!local() || !files?.length || c.gone) return;
  const st = attachSession(c);
  c.reading = () => attachBlocked(c); // chats.js keeps a conversation while its files are read
  ensureAttachmentOrders(c, st);
  let refused = null;
  let added = 0;
  let count = (c.attachments || []).length + st.entries.filter((e) => e.status === 'reading').length;
  for (const f of files) {
    const problem = problemOf(f, { vision: vision() || !running(), count });
    if (problem) {
      refused = problem;
      c.attachError = problem;
      notifyAttach(c, problem);
      continue;
    }
    const entry = {
      id: st.nextId++,
      name: String(f?.name || ''),
      status: 'reading',
      cancelled: false,
      counted: true,
      order: st.nextOrder++,
      problem: null,
      job: null,
    };
    st.entries.push(entry);
    st.active += 1;
    count += 1;
    added += 1;
    const job = { c, st, entry, file: f, slot: false, cancelRead: null };
    entry.job = job;
    st.queue.push(job);
  }
  if (refused === null && added > 0 && !st.entries.some((e) => e.status === 'failed')) c.attachError = null;
  refreshAttachments(c);
  fieldOf(c)?.focus();
  pumpAttachQueue(c, st);
}

/** Who gets a file that is picked, dropped or pasted at `node`. */
const holderAt = (node) => (S.chat.editing && node?.closest?.('.editing') ? S.chat.editing : S.chat);
let pickFor = null;

/* A drop anywhere on the chat card attaches; the window's own handler is off (tauri.conf.json dragDropEnabled:
   false), so the page sees the files instead of Tauri swallowing the drop. */
const dropTarget = () => el()?.querySelector('.chat-card');
const carriesFiles = (e) => [...(e.dataTransfer?.types || [])].includes('Files');
document.addEventListener('dragover', (e) => {
  if (!el() || el().hidden || !carriesFiles(e)) return;
  e.preventDefault();
  dropTarget()?.classList.add('dropping');
});
document.addEventListener('dragleave', (e) => { if (e.relatedTarget === null) dropTarget()?.classList.remove('dropping'); });
document.addEventListener('drop', (e) => {
  const card = dropTarget();
  if (!card || el().hidden || !carriesFiles(e)) return;
  e.preventDefault();
  card.classList.remove('dropping');
  addFiles([...(e.dataTransfer?.files || [])], holderAt(e.target));
});
// A pasted picture (a screenshot, a copied image) is an attachment; pasted text stays the field's own business.
document.addEventListener('paste', (e) => {
  if (!el() || el().hidden) return;
  const files = [...(e.clipboardData?.files || [])];
  if (!files.length) return;
  e.preventDefault();
  addFiles(files, holderAt(e.target));
});

/** The message a button or an item of a menu was drawn for. The list may be another one by the time it is pressed, so it names the message
 *  and not its place. */
const messageOf = (b) => S.chat.messages.find((m) => m.id === Number(b.dataset.id));

export const actions = {
  ...side.actions,
  'chats-new'() { side.closeDrawer(); clearChat(); $('#chat-in')?.focus(); },
  'chats-new-temporary'() { side.closeDrawer(); startNew(true); },
  'chats-use-running'() { return chats.useRunning(S.chat); },
  'chats-earlier'() { showEarlier(); },
  'chat-copy'(b) {
    const m = messageOf(b), node = nodes.get(m);
    if (!m?.content) return;
    if (!b.closest('#chat-menu')) return copyFrom(b, m.content, $('.md', node));
    side.closeMenu(); // its button is gone before it could say "Copied"
    return copyFrom(null, m.content, $(m.role === 'user' ? 'p' : '.md', bubbleOf(node)));
  },
  'chats-message-menu'(b) {
    const c = S.chat, m = messageOf(b);
    if (!m) return;
    // the buttons beside it are reached with a pointer, the keyboard and a screen reader; only where nothing hovers are they not shown
    const beside = matchMedia('(hover: hover)').matches ? [...b.parentElement.querySelectorAll('.quick')].map((q) => q.dataset.action) : [];
    side.openItems(b, choices(c, m, c.messages.indexOf(m)).filter(([action]) => !beside.includes(action)).map((x) => [...x, `data-id="${m.id}"`]));
  },
  async 'chats-version'(b) {
    const c = S.chat, id = Number(b.dataset.id), after = b === b.parentElement.lastElementChild;
    await chats.select(c, Number(b.dataset.from), id);
    // the button went with the version it belonged to; the one in its place takes the focus, or its neighbour at the end
    const now = [...(nodes.get(c.messages.find((m) => m.id === id))?.querySelectorAll('[data-action="chats-version"]') || [])];
    if (S.chat === c && side.focusFree('.versions')) (now[after ? 1 : 0]?.disabled ? now[after ? 0 : 1] : now[after ? 1 : 0])?.focus({ preventScroll: true });
  },
  'chats-regenerate'(b) {
    side.closeMenu();
    return chats.again(S.chat, Number(b.dataset.id));
  },
  'chats-continue'() { return chats.goOn(S.chat, t('chats.continue_word')); },
  async 'chats-edit'(b) {
    side.closeMenu();
    const c = S.chat;
    await chats.beginEdit(c, Number(b.dataset.id));
    if (S.chat !== c || !side.focusFree('#chat-menu, .msg-foot')) return;
    const box = $('#chat-edit');
    box?.focus({ preventScroll: true });
    box?.setSelectionRange?.(box.value.length, box.value.length);
  },
  'chats-edit-cancel'() { cancelEdit(); },
  'chats-edit-send'() { return sendEdit(); },
  async 'chats-fork'(b) {
    side.closeMenu();
    const c = S.chat, shown = await chats.fork(c, Number(b.dataset.id), t('chats.fork_title', { title: side.nameOf(c.meta) }));
    if (shown != null && side.focusFree()) $('#h-chat')?.focus(); // another page now: say its name, and do not leave the focus nowhere
  },
  async 'chats-delete-message'(b) {
    side.closeMenu();
    await chats.removeMessage(S.chat, Number(b.dataset.id), (count) => t('chats.deleted_messages', { count }));
    side.focusUndo();
  },
  'chat-copy-code'(b) {
    const code = $('code', b.closest('.md-code'));
    return copyFrom(b, code.textContent, code);
  },
  'chat-figures'(b) {
    const m = S.chat.messages[Number(b.dataset.i)];
    if (m) side.openBeside($('#chat-figures'), b, figuresHtml(m), true);
  },
  'chat-link'(a) { return openLink(a.dataset.url); },
  // The click comes before the browser opens or closes the fold, so the new state is the opposite of the current one.
  'chat-think'(b) {
    const m = S.chat.messages[Number(b.dataset.i)];
    if (m) m.thinkOpen = !b.parentElement.open;
  },
  async 'chat-byok'() {
    if (target.state.kind === 'checking') return;
    // A verified recheck or a return from navigation requires the same keyRef, URL and model
    // in preview(). Retire the ticket immediately; only unsent text can survive that exact check.
    let draft = null;
    if (target.state.kind === 'verified' && !external.busy) {
      draft = external.text ? {
        keyRef: target.state.keyRef, baseUrl: target.state.baseUrl, model: target.state.model, text: external.text,
        status: cautionStatus(external.status),
      } : null;
      parked = draft;
      parkedEpoch++;
    } else if (local() || target.state.kind === 'unavailable') {
      draft = parked;
    } else {
      dropParked();
    }
    const revision = parkedEpoch;
    forgetTurn();
    const cleared = external;
    const pending = target.preview();
    render();
    await pending;
    if (external !== cleared) return;
    if (parkedEpoch === revision) {
      if (sameParked(target.state, draft)) {
        external.text = draft.text;
        if (draft.status) external.status = draft.status;
        dropParked();
      } else if (target.state.kind === 'verified') {
        dropParked();
      } else if (target.state.kind !== 'unavailable') {
        dropParked();
      }
    }
    if (!local() && el() && !el().hidden) render();
  },
  'chat-local'() {
    destroy();
    dropParked();
    render();
  },
  async 'chat-send'(b) {
    const c = S.chat;
    if (!local() || chats.occupied(c) || attachBlocked(c)) return;
    const box = $('#chat-in'), text = box ? box.value : draftText();
    const files = c.attachments || [];
    if (!text.trim() && !files.length) return bad(box);
    // the button says no with a shake; the reason stands above the composer
    if (!sendable(c)) { bad(b); return; }
    Object.assign(c, { draft: '', attachments: [], attachError: null });
    if (box) box.value = '';
    refreshAttachments(c);
    const request = send(text, files);
    toEnd();
    $('#chat-in')?.focus();
    await request;
  },
  'chat-retry'() { if (local()) return chats.again(S.chat); },
  'chats-reload'() { return chats.load(S.chat); },
  'chat-compact'() { side.closeMenu(); if (local()) return chats.compact(S.chat); },
  'chat-stop'() { chats.stop(S.chat); },
  async 'chat-suggest'(b) {
    const request = send(b.dataset.text, [], false);
    $('#chat-in')?.focus();
    await request;
  },
  'chat-attach'(b) { pickFor = holderAt(b); $('#chat-file')?.click(); },
  'chat-unattach'(b) {
    const c = holderAt(b);
    c.attachments = removeAt(c.attachments, Number(b.dataset.i));
    c.attachError = attachFailureProblem(attachSessions.get(c));
    refreshAttachments(c);
    fieldOf(c)?.focus();
  },
  'chat-attach-entry-remove'(b) {
    const c = holderAt(b);
    const st = attachSessions.get(c);
    const id = Number(b?.dataset?.id);
    if (!st) return;
    const at = st.entries.findIndex((e) => e.id === id);
    if (at < 0) return;
    const entry = st.entries[at];
    entry.cancelled = true;
    st.entries.splice(at, 1);
    if (entry.counted) {
      entry.counted = false;
      st.active = Math.max(0, st.active - 1);
    }
    c.attachError = attachFailureProblem(st);
    const job = entry.job;
    entry.job = null;
    if (job) {
      const queuedAt = st.queue.indexOf(job);
      if (queuedAt >= 0) {
        st.queue.splice(queuedAt, 1);
        job.entry = null;
      }
      job.file = null;
      abortAttachRead(job);
      releaseAttachSlot(job);
    }
    refreshAttachments(c);
    pumpAttachQueue(c, st);
    fieldOf(c)?.focus();
  },
};

export function onChange(e) {
  const box = e.target;
  if (!el()?.contains(box)) return;
  if (box.id === 'chat-file') {
    addFiles([...(box.files || [])], pickFor && inView(pickFor) ? pickFor : S.chat);
    pickFor = null;
    box.value = ''; // the same file can be chosen again after a removal
    return;
  }
  if (!box.dataset?.chat) return;
  const cur = chatSet();
  const key = box.dataset.chat;
  if (key === 'thinking') {
    save({ ...cur, thinking: box.checked });
    return;
  }
  const v = box.value.trim();
  const n = Number(v);
  if (v && !(Number.isInteger(n) && n >= 1 && n <= 1048576)) return bad(box, t('chat.the_longest_answer_must_be'));
  save({ ...cur, max_tokens: v ? n : null });
}

/** Keeps what was typed with its conversation. */
export function onInput(e) {
  side.onInput(e);
  if (e.target?.id === 'chat-edit' && S.chat.editing) S.chat.editing.draft = e.target.value;
  if (e.target?.id === 'chat-in') {
    S.chat.draft = e.target.value;
    side.put('chat-space', spaceHtml(S.chat));
  }
}

async function save(chat) {
  try {
    S.settings = await api.setSettings({ chat });
    toast(t('settings.settings_saved'));
  } catch (err) {
    toast(err.message, 'error');
    S.settings = await api.settings().catch(() => S.settings);
    render();
  }
}

export function onKey(e) {
  side.onKey(e);
  if (e.target.id === 'chat-edit' && !composing(e)) {
    if (e.key === 'Escape') { e.preventDefault(); cancelEdit(); return; }
    if (e.key === 'Enter' && !e.shiftKey) { e.preventDefault(); void sendEdit(); return; }
  }
  // a link of a reply has no href (its address is untrusted), so Enter is ours to handle
  if (e.key === 'Enter' && e.target.matches?.('[data-action="chat-link"]')) { e.preventDefault(); void openLink(e.target.dataset.url); return; }
  if (e.target.id === 'chat-in' && e.key === 'Enter' && !e.shiftKey && !e.isComposing && e.keyCode !== 229) { e.preventDefault(); actions['chat-send']($('#chat-send')); }
}
