// Chat: the conversations of this PC, saved by Plinth and answered by the model that runs here or by the saved cloud service.
//
// chat/chats.js knows the conversations and talks to the backend, chat/side.js draws the list, and this file draws the open
// conversation and the composer. The page sends new words and files with the version it shows; the history is the backend's.
//
// Attachments (issue #239): a picture or a text file can be attached from the button, by dropping it on the card, or by
// pasting a picture. The file is read here and saved with the conversation. It goes where the conversation goes when a message is
// sent, and the line above the composer says so for a cloud service. js/attachments.js holds
// the rules (what a file is, how big it may be, what the chip says); this screen reads the file, keeps one copy in the message
// and asks the backend whether the running model can see (the same facts the library card shows).
import { $, esc, ico, bad, toast, toastPlace, errorBlock, errParts, redrawKeepFocus, copyText, markCopied, infoDialog, msgHtml as backendMsgHtml } from '../util.js';
import { S, running } from '../store.js';
import { api, listen } from '../api.js';
import { t, th, ta, lz, raw, getLang, parseCoded } from '../i18n.js';
import { ATTACH, IMAGE_EXT, TEXT_EXT, kindOf, problemOf, removeAt, sizeLabel, chipHtml, messageHtml } from '../attachments.js';
import { encodedBytes, fitPlan, inspect, nextPlan, unfitProblem, withinPixels } from '../imagefit.js';
import { context, room } from '../chat-context.js';
import { isKept, readInParts } from '../documents.js';
import { composing } from '../compose.js';
import { launchIssue } from '../launchcheck.js';
import { actions as byokActions } from './byok.js';
import { ReplyFeed } from './chat/markdown.js';
import { canPatch, parseHtml, morph, patchText, patchBlocks, adoptBlocks, follower, syncRows } from './chat/view.js';
import * as chats from './chat/chats.js';
import * as side from './chat/side.js';
import * as targets from './chat/targets.js';
import * as picker from './chat/picker.js';
import * as options from './chat/options.js';
import * as assistants from './chat/assistants.js';
import * as library from './chat/library.js';
import * as snippets from './chat/snippets.js';
import * as docs from './chat/docs.js';
import * as preview from './chat/preview.js';
import * as tools from './chat/tools.js';
import * as pi from './chat/pi.js';
import { DictationController, MicCapture, spliceDictation } from './chat/dictation.js';
import { fillCovers } from './chat/covers.js';

const el = () => $('[data-view=chat]');
const SUGGEST = [lz('common.introduce_yourself_in_three_sentences'), lz('chat.help_me_translate_the_weather'), lz('chat.write_a_python_function_that')];
/** The chat settings as saved: no number means no limit from Plinth, and thinking is left to the model unless switched on or off. */
/** What the chip and the message render with (attachments.js imports nothing). */
const h = { t, ico, esc, size: sizeLabel };
/** What the file picker offers: the same extensions js/attachments.js accepts. */
const ACCEPT = [...IMAGE_EXT, ...TEXT_EXT, ...docs.READ].map((e) => `.${e}`).join(',');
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
/** True while any accepted-in-progress entry is still counted, any failed entry needs explicit removal, or nothing of a document is chosen. */
function attachBlocked(c) {
  const st = attachSessions.get(c);
  return (!!st && (st.active > 0 || st.entries.length > 0)) || docs.undecided(c);
}
// A set of files belongs to a *holder*: a conversation, for its composer, or its `editing`, for the message that is edited.
const inView = (c) => S.chat === c || S.chat.editing === c;
const areaOf = (c) => $(S.chat.editing === c ? '#chat-edit-files' : '#chat-attach-area');
const fieldOf = (c) => $(S.chat.editing === c ? '#chat-edit' : '#chat-in');
/** Toast only for the same local session while its Chat view is actually visible; UI failure cannot break state flow. */
function notifyAttach(c, problem) {
  try {
    if (inView(c) && el() && !el().hidden) toast(t(problem.key, problem.params), 'error');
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
      const changed = caps?.model !== c.model || caps?.vision !== c.vision || JSON.stringify(caps?.tools) !== JSON.stringify(c.tools);
      caps = c;
      tools.setCaps(c);
      if (changed && el() && !el().hidden) render();
    })
    .catch(() => { if (capsFor === key) { caps = null; tools.setCaps(null); } });
}

/** Whether the model that answers takes pictures. While none runs nobody knows, and the backend looks once more. */
const seesPictures = () => vision() || !running() || targets.targetOf(S.chat)?.kind === 'service';

/** The backend's next-step buttons this screen owns. Other actions (View logs, Start it in Studio, Report)
 *  already have a global handler; without this mapping Retry is rendered with an action nobody handles. */
const ERROR_ACTIONS = { retry: 'chat-retry' };

/** The words in the composer of the open conversation. A test reads them here. */
export function draftText() { return S.chat.draft ?? ''; }

/* ---------- voice input: shared local recognizer, text lands in the composer and is never sent by itself ---------- */
let dictationBase = null;
function updateVoiceUi() {
  if (!el() || el().hidden) return;
  const active = document.activeElement;
  const micFocused = active?.id === 'chat-mic';
  const voiceFocused = !!active && !!active.closest?.('#chat-part-voice');
  side.put('chat-part-mic', micHtml());
  side.put('chat-part-voice', voiceStatusHtml());
  // Replacing the button or the status strip must not drop keyboard focus on the floor.
  if (micFocused) $('#chat-mic')?.focus({ preventScroll: true });
  else if (voiceFocused) ($('#chat-part-voice button') || $('#chat-mic') || $('#chat-in'))?.focus({ preventScroll: true });
}
const dictation = new DictationController({
  api,
  capture: new MicCapture(),
  onPhase: updateVoiceUi,
  onPrep: updateVoiceUi,
  onPartial: (text) => applyDictation(text),
  onFinal: (text) => {
    applyDictation(text);
    dictationBase = null;
    updateVoiceUi();
    const box = $('#chat-in');
    if (box) {
      box.focus?.({ preventScroll: true });
      try { box.setSelectionRange?.(box.value.length, box.value.length); } catch {}
    }
  },
  onError: (e) => {
    dictationBase = null;
    updateVoiceUi();
    if (el() && !el().hidden) {
      const name = e?.name || '';
      const key = ['NotAllowedError', 'SecurityError'].includes(name) ? 'chat.voice_denied'
        : ['NotFoundError', 'DevicesNotFoundError'].includes(name) ? 'chat.voice_no_device' : null;
      const parts = key ? { what: t(key), why: '' } : errParts(e);
      toast(parts.what && parts.why ? `${parts.what}${t('sep.sentence')}${parts.why}` : (parts.what || String(e?.message || e)), 'error');
    }
  },
});

try {
  void listen('asr://partial', (p) => dictation.onPartialEvent(p)).catch(() => {});
  void listen('asr://prep', (p) => dictation.onPrepEvent(p)).catch(() => {});
} catch { /* no event bridge in a plain page test */ }

const mb = (bytes) => (Number(bytes) / 1e6).toFixed(1);

/** The composer's mic button: framed like the other controls, spinner while preparing, stop glyph while recording. */
function micHtml() {
  const phase = dictation.phase;
  const busy = phase === 'preparing';
  const active = phase === 'recording' || phase === 'stopping';
  const key = busy ? 'chat.voice_wait' : active ? 'chat.voice_stop' : 'chat.voice_input';
  const label = ta(key);
  const icon = busy ? ico('loader').replace('class="icon"', 'class="icon spin"') : ico(active ? 'stop' : 'mic');
  return `<button type="button" class="icon-btn chat-mic${active ? ' on' : ''}${busy ? ' is-busy' : ''}" id="chat-mic" data-action="chat-mic" aria-pressed="${active || busy}" aria-label="${label}" title="${label}"${busy ? ' aria-busy="true"' : ''}>${icon}</button>`;
}

/** Inline status strip above the composer: download progress with a framed cancel button, or a readable error with retry. */
function voiceStatusHtml() {
  const phase = dictation.phase;
  if (phase === 'preparing') {
    const prep = dictation.prep || {};
    const total = Number(prep.total_bytes) || 0;
    const done = Number(prep.done_bytes) || 0;
    const pct = total > 0 ? Math.min(100, Math.round((done * 100) / total)) : 0;
    let text;
    if (prep.state === 'ready') text = t('chat.voice_mic_starting');
    else if (prep.state === 'unpacking') text = t('chat.voice_unpacking');
    else text = t('chat.voice_downloading', { done: mb(done), total: mb(total), pct });
    const loader = ico('loader').replace('class="icon"', 'class="icon spin"');
    return `<div class="chat-voice-row" id="chat-voice-status" role="status">${loader}<span class="grow">${esc(text)}</span><button type="button" class="btn btn-outline sm chat-voice-cancel" data-action="chat-voice-cancel">${esc(t('chat.voice_cancel'))}</button></div>`;
  }
  if (phase === 'error') {
    const coded = parseCoded(dictation.error) || (dictation.error && typeof dictation.error === 'object' && dictation.error.code ? dictation.error : null);
    let text;
    if (coded) text = backendMsgHtml(coded);
    else {
      const parts = errParts(typeof dictation.error === 'string' ? { message: dictation.error } : dictation.error);
      const plain = parts.what && parts.why ? `${parts.what}${t('sep.sentence')}${parts.why}` : (parts.what || String(dictation.error?.message || dictation.error || ''));
      text = esc(plain);
    }
    return `<div class="chat-voice-row is-error" id="chat-voice-status" role="alert">${ico('warning')}<span class="grow">${text}</span><button type="button" class="btn btn-outline sm" data-action="chat-voice-retry">${esc(t('chat.voice_retry'))}</button><button type="button" class="btn btn-ghost sm" data-action="chat-voice-cancel">${esc(t('chat.voice_dismiss'))}</button></div>`;
  }
  return '';
}

/** Replace only the dictated span in the open composer, leaving text before/after the cursor and never sending. */
function applyDictation(text) {
  const base = dictationBase;
  if (!base || S.chat !== base.c) return;
  const box = $('#chat-in');
  if (!box) return;
  const c = base.c;
  const next = spliceDictation(base.prefix, base.suffix, text);
  if (box.value !== next) box.value = next;
  c.draft = next;
  base.last = next;
  docs.typed(c);
  refreshAttachments(c);
  side.put('chat-space', spaceHtml(c));
  if (document.activeElement === box) {
    const pos = base.prefix.length + text.length;
    try { box.setSelectionRange?.(pos, pos); } catch {}
  }
}

/** One attachment of a message: the picture once (the same `data:` URL the request carries), or a file's text. */
function attachmentsHtml(m) {
  if (!m.attachments?.length) return '';
  // the whole text of a document is kept in front of the part that was sent; it is there to choose from again
  const one = (a, i) => {
    const all = readInParts(a), kept = all ? a : m.attachments[i - 1], before = kept && isKept(kept) && (all || !readInParts(kept));
    if (isKept(a) && !all) return '';
    return messageHtml({ ...a, name: all ? `${docs.shownName(a.name)} · ${t('chats.doc_sum')}` : docs.shownName(a.name) }, h) + (before && kept.hash ? `<button type="button" class="btn btn-ghost sm" data-action="chat-doc-again" data-id="${m.id}" data-hash="${esc(kept.hash)}">${t('chats.doc_again')}</button>` : '');
  };
  return `<div class="msg-attach">${m.attachments.map(one).join('')}</div>`;
}

/** A reply's Markdown as blocks, kept with the message: a redraw for another reason does not parse it again. */
const feeds = new WeakMap();
function blocksOf(m) {
  let feed = feeds.get(m);
  if (!feed) { feed = new ReplyFeed(); feeds.set(m, feed); }
  return feed.update(m.content, m.done !== false);
}
/** The blocks shown inside a reply: its Markdown, with the tool cards placed where the model made the call (`at`, in
 *  the same UTF-16 units as the reply text). */
function shownBlocks(m) {
  const { blocks, at, stable } = blocksOf(m);
  const calls = (m.tools || []).slice().sort((a, b) => a.seq - b.seq);
  if (!calls.length) return { blocks, stable };
  const out = [];
  let k = 0;
  blocks.forEach((html, i) => {
    while (k < calls.length && (calls[k].at ?? 0) <= (at?.[i] ?? 0)) { out.push(tools.cardHtml(m, calls[k])); k += 1; }
    out.push(html);
  });
  while (k < calls.length) { out.push(tools.cardHtml(m, calls[k])); k += 1; }
  return { blocks: out, stable: 0 };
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
  const refused = (m.refused ? `<p class="t-meta">${t('chats.refused')}</p>` : '')
    + (chats.hasEdit(S.chat, m.id) ? `<p class="t-meta">${t('chats.unsent_edit')}</p>` : '');
  const live = m.done === false;
  const open = `<div class="msg ${m.role}${live ? ' live' : ''}${m._new ? ' enter' : ''}${m.refused ? ' refused' : ''}"${live ? ' aria-busy="true"' : ''}>`;
  // what the person typed stays exactly what they typed
  if (m.role === 'user' && S.chat.editing && S.chat.editing.id === m.id) return editHtml(S.chat);
  if (m.role === 'user') return `${open}<span class="who">${t('chat.you')}</span><p>${esc(m.content)}</p>${attachmentsHtml(m)}${refused}</div>`;
  const ended = m.cancelled ? t('chat.stopped') : m.interrupted ? `<span class="t-meta">${t('chats.cut_off')}</span>` : m.failed ? `<span class="t-meta">${t('chats.reply_failed')}</span>` : m.finish_reason === 'length' ? `<span class="t-meta">${t('chats.at_limit')}</span>`
    : m.status === 'done' && !live && !String(m.content || '').trim() ? `<span class="t-meta">${t('chats.no_words')}</span>` : '';
  const reading = live && m.reading && !m.content && !m.thinking ? docs.summingHtml(m, S.chat.messages[chats.questionOf(S.chat, i)]) : '';
  const tail = reading ? '' : live && !m.content ? '<span class="caret"></span>' : ended;
  return `${open}<span class="who">${esc(m.model || S.instance.name || t('common.models'))}</span>${thinkHtml(m, i, shell)}`
    + `<div class="md" data-keep>${shell ? '' : shownBlocks(m).blocks.join('')}</div>${reading}${tail ? `<p class="msg-tail">${tail}</p>` : ''}${attachmentsHtml(m)}${refused}</div>`;
}

/** A figure as it is shown: a measured one, an estimate with ≈, or a dash when nobody has it. */
const figure = (measured, digits, unit, estimate = null) => (Number.isFinite(measured) ? `${measured.toFixed(digits)} ${unit}`
  : Number.isFinite(estimate) && estimate > 0 ? `≈ ${estimate.toFixed(digits)} ${unit}` : '—');
/** The figures of a reply, for checking how it went. All of them are always there, under every reply, with their names: none is put behind
 *  a press or shown only under the pointer. That is a rule of the owner (README.md, "Screens"), and tests hold it. While the reply is written
 *  the line is there from the start, so nothing moves when it fills. */
function statsHtml(m) {
  const s = m.stats || {};
  const speed = figure(s.decode_tps, 2, 'token/s', s.tok_s), generated = figure(s.completion_tokens, 0, 'token', s.tokens);
  const all = [[t('chat.ttft'), figure(s.ttft_ms, 3, 'ms')], [t('chat.total'), figure(s.total_tokens, 0, 'token')], [t('chat.prefill'), figure(s.prefill_tps, 2, 'token/s')], [t('chat.decode'), speed], [t('chat.generated'), generated]];
  const writing = m.done === false;
  // a document was read in parts first: that is no part of the figures of the reply
  const read = s.reading_requests ? `<span>${t('chats.doc_read_took', { count: s.reading_requests, time: docs.duration(s.reading_ms) })}</span>` : '';
  if (!writing && all.every(([, v]) => v === '—')) return `${t('chat.unavailable')}${read}`;
  const estimated = `${speed}${generated}`.includes('≈');
  return `<span class="badge ${estimated ? 'mist' : 'sage'} plain">${writing ? t('common.generating') : estimated ? t('chat.approx') : t('studio.measured')}</span>${all.map(([k, v]) => `<span>${k} <strong>${v}</strong></span>`).join('')}${read}`;
}

/** The editor in place of a message of the person. Its field and its files are left alone by a redraw. */
const editLocked = (c) => !sendable(c) || attachBlocked(c.editing);
function editHtml(c) {
  const e = c.editing;
  return `<div class="msg user editing"><textarea class="input" id="chat-edit" data-keep rows="2" aria-label="${ta('chats.edit_label')}">${esc(e.draft)}</textarea>
    <div id="chat-edit-files" data-keep></div>
    <div id="chat-edit-docs" data-keep></div>
    <div id="chat-edit-cloud" data-keep></div>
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
    ['chats-fork', 'fork', t('chats.fork'), lockedAway(c) || !!c.want], // the copy would go where this one went before
    ['chats-delete-message', 'trash', t('chats.delete'), lockedAway(c) || c.sending || !!c.doing],
  ];
}
/** The line under a message. The last reply shows its buttons; those of the others come with the pointer or the focus, and where
 *  nothing can hover the "…" is always there and has them all. The versions are always seen, so they are at the edge the message
 *  is at: first under the figures of a reply, and last under a question. */
function footHtml(m, i) {
  const c = S.chat;
  if (m.id == null || m.done === false || (c.editing && c.editing.id === m.id)) return '';
  const button = (action, icon, label, off, title = label) => `<button type="button" class="btn btn-ghost sm quick" data-action="${action}" data-id="${m.id}" title="${esc(title)}"${off ? ' disabled' : ''}>${ico(icon, true)}<span>${label}</span></button>`;
  const quick = m.role === 'user'
    ? button('chats-edit', 'edit', t('chats.edit'), !sendable(c))
    : (canGoOn(c, m) ? button('chats-continue', 'resume', t('chats.go_on'), !sendable(c)) : '')
      + (m.content ? button('chat-copy', 'copy', t('common.copy'), false, t('chat.copy_reply')) : '')
      + button('chats-regenerate', 'refresh', t('chats.regenerate'), !canRepeat(c, i));
  const versions = versionsHtml(c, m), actions = `<span class="msg-actions">${quick}<button type="button" class="icon-btn" data-action="chats-message-menu" data-id="${m.id}" aria-haspopup="menu" aria-label="${ta('chats.more_actions')}" title="${ta('chats.more_actions')}">${ico('more', true)}</button></span>`;
  return m.role === 'user' ? actions + versions : versions + actions;
}

/** Undo row under a reply that changed files through Pi's write/edit tools. The note stays beside the button because
 *  commands and other programs are not tracked. */
function undoHtml(m) {
  const u = m.undo;
  if (!u || !Array.isArray(u.files) || !u.files.length) return '';
  const count = u.files.length;
  const list = (items) => `<ul class="chat-undo-files">${(items || []).map((p) => `<li><code class="mono" dir="auto">${esc(p)}</code></li>`).join('')}</ul>`;
  const state = u.state || 'available';
  const busy = chats.occupied(S.chat) || m.done === false;
  let main = '';
  if (state === 'undone') main = `<p class="t-meta chat-undo-status">${t('chats.undo_done')}</p>`;
  else if (state === 'conflict') main = `<p class="chat-undo-conflict" role="alert">${esc(t('chats.undo_conflict'))}</p>${list(u.conflicts)}`;
  else if (state === 'evicted' || (u.evicted && u.evicted.length)) main = `<p class="chat-undo-conflict" role="alert">${esc(t('chats.undo_evicted'))}</p>${list(u.evicted)}`;
  else if (u.available !== false) main = `<button type="button" class="btn btn-outline sm" data-action="chats-undo-pi" data-id="${esc(m.id)}"${busy ? ' disabled' : ''}>${ico('reset', true)}<span>${esc(t('chats.undo_button', { count }))}</span></button>`;
  else main = `<p class="t-meta chat-undo-status">${t('chats.undo_unavailable')}</p>${list(u.files.map((f) => f.path))}`;
  return `<div class="chat-undo" data-undo-state="${esc(state)}">
    <div class="chat-undo-main">${main}</div>
    <span class="t-meta chat-undo-note">${t('chats.undo_note')}</span>
  </div>`;
}

export function replyHtml(m, i, shell = false) {
  const bubble = msgHtml(m, i, shell), last = isLast(S.chat, m) ? ' last' : '';
  if (m.role !== 'assistant') return `<div class="ask-block">${bubble}<div class="msg-foot">${footHtml(m, i)}</div></div>`;
  return `<div class="reply-block${last}">${bubble}<div class="reply-stats" role="group" aria-live="off" aria-label="${ta('chat.reply_stats')}" title="${ta('chat.stats_note')}">${statsHtml(m)}</div>${undoHtml(m)}<div class="msg-foot">${footHtml(m, i)}</div></div>`;
}

/** One pending or failed attachment row; a failed row renders its own stored refusal reason. */
function attachEntryHtml(e) {
  const failed = e.status === 'failed';
  if (e.pages && !failed) return docs.readingHtml(e);
  const problem = failed ? (e.problem || { key: 'chat.attach_read_failed', params: { name: e.name } }) : null;
  const label = failed
    ? t(problem.key, problem.params)
    : t('chat.attach_reading_named', { name: e.name });
  return `<li class="attach-chip ${failed ? 'attach-failed' : 'attach-reading'}"><span class="attach-glyph">${ico('file', true)}</span><span class="attach-text"><span class="attach-name" title="${esc(e.name)}">${esc(e.name)}</span><span class="t-meta">${esc(label)}</span></span><button type="button" class="icon-btn attach-remove" data-action="chat-attach-entry-remove" data-id="${e.id}" aria-label="${esc(t('chat.attach_remove_named', { name: e.name }))}" title="${esc(t('chat.attach_remove_named', { name: e.name }))}">${ico('close', true)}</button></li>`;
}
/** Chips, synchronous read placeholders/failed rows, the reading status and the persistent refusal. */
function attachmentAreaHtml(c) {
  const atts = c.attachments || [];
  const st = attachSessions.get(c);
  const entries = st ? st.entries.slice() : [];
  const here = docs.drawnHere(c);
  const rows = `${atts.map((a, i) => (here.has(i) || (isKept(a) && !readInParts(a)) ? '' : chipHtml({ ...a, name: docs.shownName(a.name) }, i, h))).join('')}${entries.map(attachEntryHtml).join('')}`;
  const list = rows ? `<ul class="attach-list" aria-label="${ta('chat.attachments')}">${rows}</ul>` : '';
  const reading = st && st.active > 0 // a PDF has its own bar, so then it is only for who does not see that
    ? `<p class="t-meta attach-reading${entries.every((e) => e.pages) ? ' sr' : ''}" role="status">${ico('clock', true)}<span>${esc(t('chat.attach_reading'))}</span></p>`
    : '';
  // The refusal stays on screen while any failed entry remains; removal recomputes the remaining failure.
  const err = c.attachError ? `<p class="attach-error" role="alert">${ico('warning', true)}<span>${esc(t(c.attachError.key, c.attachError.params))}</span></p>` : '';
  return `${list}${reading}${err}`;
}
/** What the area shows, without the bytes: a picture is megabytes of text, and that is not built again for every redraw. */
const filesKey = (c) => JSON.stringify([getLang(), (c.attachments || []).map((a) => [a.name, a.size, a.mime, !!a.url, !!a.useOriginal, a.shrunkFrom || 0]), [...docs.drawnHere(c)], (attachSessions.get(c)?.entries || []).map((e) => [e.id, e.status]), c.attachError]);
const filesDrawn = new WeakMap(); // area -> key
function drawFiles(c) {
  docs.draw(c);
  const area = areaOf(c), key = filesKey(c);
  if (!area || filesDrawn.get(area) === key) return;
  filesDrawn.set(area, key);
  area.innerHTML = attachmentAreaHtml(c);
}
/** What goes to the cloud service changes with every file. */
function drawCloud() {
  const c = S.chat;
  side.put('chat-part-cloud', cloudHtml(c));
  side.put('chat-part-dest', tools.destHtml(c));
  if (c.editing) side.put('chat-edit-cloud', cloudHtml(c, c.editing));
}
/** Patch only the attachment area/space/controls, never textarea/draft/focus; a DOM refresh error cannot strand state. */
function refreshAttachments(c) {
  if (!inView(c)) return;
  try {
    if (!el() || el().hidden) return;
    drawFiles(c);
    drawCloud();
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

const { fits } = targets;
/** The target that the page shows, to see whether it has become another one. */
const shownTarget = () => JSON.stringify(targets.targetOf(S.chat));
/** Why the open conversation cannot send now, or null. Each of these is refused by the backend too; here it is said before
 *  anything was typed for nothing, with what to do instead. */
function hindrance(c) {
  if (!c.temporary && !chats.canSave()) return 'store';
  if (c.cid == null && assistants.lib.state === 'unknown') return 'assistants-unknown'; // what it begins with is on its way
  if (c.want) return 'starting';
  if (c.settingsError) return 'options';
  if (pi.isPi(c)) {
    const why = pi.hindrance(c);
    if (why) return why;
  }
  const target = targets.targetOf(c);
  if (target && fits(target)) return null;
  if (c.launchError) return 'not-started';
  if (c.cid != null && !c.meta) return null; // still loading
  if (!target) return 'no-target';
  if (target.kind === 'service') return targets.service.state === 'ready' ? 'service-changed' : `service-${targets.service.state}`;
  const i = S.instance;
  if (i?.state === 'starting' && (target.model == null || target.model === (i.library_id || `${i.repo}/${i.file}`))) return 'starting';
  return target.model == null ? 'no-model' : 'other-model';
}
const sendable = (c) => !hindrance(c) && !chats.occupied(c);
const short = (model) => String(model || '').split('/').at(-1);

function hindranceHtml(c) {
  // a start that failed is told also when the conversation can go on with what it had
  const why = hindrance(c) || (c.launchError ? 'not-started' : null), target = targets.targetOf(c), { service } = targets;
  if (!why || why === 'service-unknown' || why === 'assistants-unknown' || (why === 'options' && options.showing(c))) return '';
  const button = (action, label, data = '') => `<button type="button" class="btn btn-outline sm" data-action="${action}" ${data}>${label}</button>`;
  const box = (text, ...buttons) => `<div class="notice" id="chat-why">${ico('info')}<div class="grow"><span>${text}</span>${buttons.some(Boolean) ? `<div class="chips">${buttons.join('')}</div>` : ''}</div></div>`;
  const use = running() ? button('chat-pick-running', th('chats.use_running', { model: S.instance.name })) : '';
  const other = button('chat-models', t('chats.choose_model'), 'aria-haspopup="dialog"');
  const start = (m) => button('chat-start', picker.startLabel(m.name), `data-key="${esc(m.key)}"`);
  const add = service.state === 'none' ? button('chat-service-edit', t('chats.add_service')) : '';
  switch (why) {
    case 'store': return box(t('chats.cannot_save'), button('chats-new-temporary', t('chats.new_temporary')));
    case 'options': return box(`${t('chats.options_unsaved')} ${esc(errParts(c.settingsError).what)}`, button('chat-options-retry', t('chats.try_again')), button('chat-options-drop', t('chats.options_drop')), button('chat-options', t('chats.open_options')));
    case 'starting': {
      const progress = picker.startProgress(), { now, next } = targets.launch;
      if (now && c.want && next?.key === c.want.key) return box(th('chats.waits_for_start', { model: c.want.name, first: now.name }), other);
      return box(`${th('chats.starting', { model: c.want?.name || S.instance.name || S.instance.repo })} ${progress ? `${esc(progress)}${t('sep.sentence')}` : ''}${t('chats.write_meanwhile')}`, other);
    }
    case 'not-started': {
      const { model, error } = c.launchError;
      if (error.downloading) return box(t('downloads.busy'), button('goto', t('common.downloads'), 'data-to="downloads"'), other);
      const issue = error.code ? launchIssue(error.coded || error) : null;
      // what the engine or the file check said, in its own words: it can be long, and it has paths in it
      const raw = issue?.raw.includes('\n') ? `</span><details${c.launchError.open ? ' open' : ''}><summary data-action="chat-why-details">${t('launchCheck.details')}</summary><pre dir="auto">${esc(issue.raw)}</pre></details><span>` : '';
      return box(`${th('chats.not_started', { model: model.name })} ${esc(issue ? issue.reason : error.message)}${raw}`, button('chat-start', t('chats.try_again'), `data-key="${esc(model.key)}"`), issue ? button(issue.action, esc(issue.label)) : '', other);
    }
    case 'no-model': return targets.downloaded().length ? box(t('chats.nothing_runs'), other, add) : box(t('chats.no_model_at_all'), button('goto', t('chats.get_model'), 'data-to="models/find"'), add);
    case 'no-target': {
      const from = c.meta.imported_target;
      return box(from ? th(from.host ? 'chats.imported_from_host' : 'chats.imported_from', { model: short(from.model), host: from.host || '' }) : t('chats.no_target'), use, other);
    }
    case 'other-model': {
      const model = targets.onDisk(target), name = model?.name || short(target.model);
      return box(th(!model && !S.libraryIndexing ? 'chats.model_gone' : running() ? 'chats.other_model' : 'chats.model_off', { model: name }), use, model ? start(model) : '', other);
    }
    case 'service-changed': return box(th('chats.service_changed', { host: target.host || '' }), button('chat-service-again', th('chats.go_on_with', { host: service.host })), use || other);
    case 'service-none': return box(th('chats.service_gone', { host: target.host || '' }), add, use || other);
    case 'service-unsupported': return box(t('chats.cloud_windows_only'), use || other);
    case 'pi-temporary': return box(t('chats.pi_temporary_reason'), button('pi-mode-chat', t('chats.pi_switch_chat')));
    case 'pi-cloud': return box(t('chats.pi_only_local'), use, other, button('pi-mode-chat', t('chats.pi_switch_chat')));
    case 'pi-context': return box(th('chats.pi_context_too_small', { needed: 8192, context: Number(S.instance.ctx) || 0 }), button('goto', t('chats.pi_context_settings'), `data-to="${esc(pi.paramsTarget())}"`), other, button('pi-mode-chat', t('chats.pi_switch_chat')));
    case 'pi-checking': case 'pi-unsupported': case 'pi-not-installed': case 'pi-installing': case 'pi-status-error': return '';
    default: return box(t('chats.service_unreadable'), button('chat-service-edit', t('chats.edit_service')), use || other);
  }
}

/** The files a request would carry: those of the messages that are still sent, and those in the composer. For `edit` it is the messages
 *  before the edited one, and the files of the edit. */
function filesSent(c, edit) {
  const messages = edit ? c.messages.slice(0, Math.max(0, c.messages.findIndex((m) => m.id === edit.id))) : c.messages;
  return [...carried({ ...c, messages }).filter((m) => !m.refused).flatMap((m) => m.attachments || []), ...((edit || c).attachments || [])].filter((a) => !isKept(a) || readInParts(a));
}
/** Always there while messages of the conversation go to the cloud service: who gets it, and what. When nothing can be sent there, the
 *  reason above names the host. */
function cloudHtml(c, edit = null) {
  const target = targets.targetOf(c);
  if (target?.kind !== 'service' || !fits(target) || c.want) return '';
  const files = filesSent(c, edit), { open } = targets.service;
  const what = files.length ? t('chats.cloud_sends_files', { count: files.length }) : t('chats.cloud_sends');
  const sends = searchOn(c) ? t('chats.cloud_sends_tools', { base: raw(what) }) : what;
  const line = `${ico('globe', true)}<span>${t('chats.cloud')} · <bdi>${esc(target.host)}</bdi>${open ? ` · <b>${t('chats.not_encrypted')}</b>` : ''} · ${sends}</span>`;
  if (!files.length) return `<p class="chat-cloud">${line}</p>`;
  return `<details class="chat-cloud"><summary>${line}${ico('chevron-down', true)}</summary><ul>${files.map((f) => `<li>${esc(docs.shownName(f.name))}</li>`).join('')}</ul></details>`;
}
/** Where the search words and tool results of this conversation go: the cloud line first, then the search line and the
 *  tools allowed for this conversation. */
const searchOn = (c) => tools.searchOn(c);
const destHtml = (c) => `${cloudHtml(c)}${tools.destHtml(c)}`;

/** An engine or a service that refuses a request may not like one of the options. */
const refusal = (e) => {
  if (['chat_engine_refused', 'chat_service_refused'].includes(e.code)) return { ...e, next: [...(e.next || []), { key: 'chats.open_options', action: 'chat-options' }] };
  const extra = e.code === 'chat_tools_refused' ? [{ key: 'chats.tools_off_retry', action: 'chat-tools-off-retry' }]
    : e.code === 'chat_tools_space' ? [{ key: 'chats.choose_model', action: 'chat-models' }] : [];
  return extra.length ? { ...e, next: [...(e.next || []), ...extra] } : e;
};
/** What stands between the conversation and the composer: why nothing can be sent, what went wrong, what is not saved yet. */
function notesHtml(c) {
  const why = hindranceHtml(c);
  // the reason above says the same as these answers of the backend, and has the button
  const same = why && ['chat_model_changed', 'chat_no_target', 'chat_no_model', 'chat_store_newer', 'chat_service_changed', 'chat_service_missing', 'chat_service_unsupported', 'chat_service_unreadable'].includes(c.error?.code);
  const unsaved = c.unsaved
    ? `<div class="notice caution" role="alert">${ico('warning')}<div class="grow"><p class="t-item">${t('chats.unsaved')}</p><p class="t-meta">${esc(errParts(c.unsaved.error).what)} ${t('chats.unsaved_note')}</p></div></div>`
    : '';
  const failed = c.loadError?.stale ? { what: t('chats.stale'), why: t('chats.stale_note') } : c.loadError;
  const loading = failed ? `${errorBlock({ ...failed, noReport: true })}<div class="chips"><button type="button" class="btn btn-outline sm" data-action="chats-reload">${t('chats.try_again')}</button></div>` : '';
  return `${loading}${unsaved}${c.compactError ? errorBlock({ ...c.compactError, next: [] }) : ''}${c.error && !same ? errorBlock(refusal(c.error), ERROR_ACTIONS) : ''}${why}`;
}

/* ---------- queued messages while a reply is written ---------- */

let queueSeq = 0;
const queueSummary = (item) => {
  const line = String(item.text || '').split(/\r?\n/).map((s) => s.trim()).find(Boolean);
  const text = line || item.attachments?.[0]?.name || t('chats.queue_only_attachments');
  const chars = [...text];
  return chars.length > 80 ? `${chars.slice(0, 80).join('')}…` : chars.join('');
};
/** The queued entries above the composer, and the busy hint while a reply is written. */
function queueHtml(c) {
  const q = c.queue || [], busy = generating(c) || !!c.queueDraining;
  if (!q.length && !busy) return '';
  const rows = q.map((item, i) => {
    const n = item.attachments?.length || 0, label = ta('chats.queue_withdraw', { n: i + 1 }), summary = queueSummary(item);
    return `<li class="attach-chip chat-queue-item" data-queue-id="${esc(item.id)}"><span class="attach-glyph chat-queue-num" aria-hidden="true">${i + 1}</span><span class="attach-text"><span class="attach-name chat-queue-summary" title="${esc(summary)}">${esc(summary)}</span>${n ? `<span class="t-meta">${esc(t('chats.queue_attachments', { count: n }))}</span>` : ''}</span><button type="button" class="icon-btn attach-remove" data-action="chat-queue-remove" data-id="${esc(item.id)}" aria-label="${label}" title="${label}">${ico('close', true)}</button></li>`;
  }).join('');
  const list = rows ? `<ol class="chat-queue-list" aria-label="${ta('chats.queue_label')}">${rows}</ol>` : '';
  const hint = busy ? `<p class="chat-queue-hint t-meta" role="note">${t('chats.queue_hint')}</p>` : '';
  return `<div class="chat-queue">${list}${hint}</div>`;
}
function drawQueue(c) {
  if (S.chat !== c || !el() || el().hidden) return;
  side.put('chat-part-queue', queueHtml(c));
}
const mergeDraft = (prefix, rest) => [...prefix, ...(rest ? [rest] : [])].filter((text) => text !== '').join('\n\n');
/** Updates what the composer shows after the queue, draft or attachments changed. */
function refreshQueueView(c) {
  if (S.chat !== c || !el() || el().hidden) return;
  const box = $('#chat-in');
  if (box) {
    if (c.pendingQueueTexts) {
      if (!composing(null, box)) {
        if (box.value !== (c.draft ?? '')) c.draft = mergeDraft(c.pendingQueueTexts, box.value);
        c.pendingQueueTexts = null;
        box.value = c.draft ?? '';
      }
    } else if (box.value !== (c.draft ?? '') && !composing(null, box)) box.value = c.draft ?? '';
  }
  refreshAttachments(c);
  drawQueue(c);
  side.put('chat-space', spaceHtml(c));
}
/** Moves the current words and attachments into this conversation's queue and clears the composer. */
function queueComposer(c) {
  const box = $('#chat-in');
  if (!box || attachBlocked(c)) return;
  const typed = box.value ?? c.draft ?? '';
  const text = !typed.trim() && docs.summing(c) ? t('chats.doc_sum_words') : typed;
  if (!text.trim() && !c.attachments?.length) { bad(box); return; }
  (c.queue ||= []).push({ id: ++queueSeq, text, attachments: (c.attachments || []).slice() });
  c.draft = '';
  c.attachments = [];
  c.attachError = null;
  box.value = '';
  docs.typed(c);
  if (S.chat === c) {
    refreshAttachments(c);
    drawQueue(c);
    side.put('chat-space', spaceHtml(c));
  }
}
/** Puts queued items back, in their order, in front of whatever draft and files were begun meanwhile. */
function restoreQueue(v, items = v.queue) {
  if (!items?.length) return;
  const texts = items.map((item) => item.text ?? '').filter((text) => text !== '');
  const box = S.chat === v ? $('#chat-in') : null;
  const composingNow = !!(box && texts.length && composing(null, box));
  v.attachments = [...items.flatMap((item) => item.attachments || []), ...(v.attachments || [])];
  v.queue = [];
  if (composingNow) {
    // Keep the merged text for compositionend: the textarea still holds the IME's unfinished words.
    v.pendingQueueTexts = [...texts, ...(v.pendingQueueTexts || [])];
    v.draft = mergeDraft(texts, v.draft);
  } else {
    v.pendingQueueTexts = null;
    v.draft = mergeDraft(texts, v.draft);
  }
  refreshQueueView(v);
}
/** Stops a turn and immediately puts queued messages back into the composer (Stop, Esc and tool-card Stop). */
function stopChat(c) {
  restoreQueue(c);
  chats.stop(c);
}
chats.onStop((v) => { if (v.queue?.length) restoreQueue(v); });
/** After a normal end, sends one queued item; the next waits for that turn's normal end. */
async function drainQueue(v) {
  if (v.queueDraining || !v.queue?.length) return;
  if (v.gone) { restoreQueue(v); return; }
  v.queueDraining = true;
  try {
    while (v.queue?.length) {
      if (v.doing) { try { await v.doing; } catch {} continue; }
      if (!sendable(v)) { restoreQueue(v); return; }
      const item = v.queue[0];
      let shifted = false, ok = false;
      try {
        const holder = { ...v, draft: item.text, attachments: (item.attachments || []).slice(), editing: null };
        if (attachBlocked(holder)) { restoreQueue(v); return; }
        const files = docs.outgoing(holder);
        const target = targets.pickOf(v), settings = chats.settingsOf(v);
        v.queue.shift();
        shifted = true;
        drawQueue(v);
        v.launchError = null;
        ok = await chats.send(v, item.text, files, false, target, settings);
      } catch { ok = false; }
      if (!ok) {
        restoreQueue(v, shifted ? [item, ...(v.queue || [])] : v.queue);
        chats.changed();
        return;
      }
      if (S.chat === v) toEnd();
      return;
    }
  } finally {
    v.queueDraining = false;
    if (v.queue?.length && !v.gone && !generating(v)) {
      if (sendable(v)) void drainQueue(v);
      else restoreQueue(v);
      chats.changed();
    }
  }
}
chats.onSettled((v, outcome) => {
  if (!v.queue?.length) return;
  if (outcome === 'done' || outcome === 'compact-done') { void drainQueue(v); return; }
  restoreQueue(v);
});

/** Whether a reply or summary is being written: the Stop button is shown and Enter queues. */
const generating = (c) => !!(c.busy || c.sending || c.compacting);
/** The composer's buttons: one to send, or one to stop what is being written. */
function sendHtml(c) {
  if (generating(c)) return `<button class="btn btn-outline" id="chat-send" data-action="chat-stop">${ico('stop', true)}${t('common.stop')}</button>`;
  const locked = attachBlocked(c);
  return `<button class="btn btn-primary" id="chat-send" data-action="chat-send" ${sendable(c) && !locked ? '' : 'aria-disabled="true"'} ${locked ? 'disabled' : ''}>${ico('send', true)}${t('common.send')}</button>`;
}
/** What the empty field says; in a narrow window there is no room for the keys. */
const narrow = typeof matchMedia === 'function' ? matchMedia('(max-width: 520px)') : null;
const hint = () => t(narrow?.matches ? 'chats.type_here' : 'chat.type_here_enter_sends_shift');
narrow?.addEventListener?.('change', () => { const field = $('#chat-in'); if (field) field.placeholder = hint(); });
/** The composer's own row: the attach button, the preview chips, the refusal in words, and the field. It stays on the page while
 *  replies come and go, so what is typed, and how far an input method has got with it, is never in the way of a redraw. */
function composerHtml(c) {
  return `<div id="chat-attach-area">${attachmentAreaHtml(c)}</div>
    <div id="chat-docs">${docs.html(c)}</div>
    <div class="chat-part" id="chat-part-queue">${queueHtml(c)}</div>
    <div class="chat-part" id="chat-part-voice">${voiceStatusHtml()}</div>
    <div class="composer">
      <input type="file" id="chat-file" hidden multiple accept="${esc(ACCEPT)}">
      <button type="button" class="icon-btn" data-action="chat-attach" aria-label="${ta('chat.attach_a_file')}" title="${ta('chat.attach_a_file')}">${ico('attach')}</button>
      <span class="chat-part" id="chat-part-snippets">${snippets.buttonHtml()}</span>
      <span class="chat-part" id="chat-part-tools">${tools.buttonHtml(c)}</span>
      <span class="chat-part" id="chat-part-mic">${micHtml()}</span>
      <textarea class="input" id="chat-in" rows="2" placeholder="${esc(hint())}" aria-label="${ta('common.type_a_message')}">${esc(c.draft ?? '')}</textarea>
      <span class="chat-part" id="chat-part-send">${sendHtml(c)}</span>
    </div>
    <div class="chat-space" id="chat-space">${spaceHtml(c)}</div>`;
}

/** What a request of this conversation would carry: the notes in place of what they stand for, then the rest. */
function carried(c) {
  return replaced(c).map((m, i, all) => (m.stats && all[i - 1]?.attachments?.some(readInParts) ? { ...m, beforeCompaction: true } : m)); // what was counted had a document in it
}
function replaced(c) {
  if (!c.summary) return c.messages;
  const from = c.messages.findIndex((m) => m.id === c.summary.covers_to) + 1;
  // the figures of a reply from before the notes count what the notes have replaced
  const rest = c.messages.slice(from).map((m) => (m.created_at < c.summary.created_at ? { ...m, beforeCompaction: true } : m));
  return [{ role: 'system', content: c.summary.content }, ...rest];
}
/** Whether there is something to summarize: a complete answer to the last question, and more than one message before it. */
function canCompact(c) {
  const list = carried(c), question = list.findLastIndex((m) => m.role === 'user');
  return c.cid != null && question >= 2 && list.at(-1).status === 'done' && !!list.at(-1).content.trim();
}
/** The line between the system prompt and the notes, as the backend sends it (own.rs, `NOTES`). */
const NOTES = 'Summary of the earlier part of this conversation:';
/** The same with the system prompt, which goes in front of the notes in one message. The engine counts all of it, so all of it is here. */
function withPrompt(c, list) {
  if (!options.promptOf(c)) return list;
  const { system_prompt: prompt } = chats.settingsOf(c), [first, ...rest] = list;
  return first?.role === 'system' ? [{ ...first, content: `${prompt}\n\n${NOTES}\n${first.content}` }, ...rest] : [{ role: 'system', content: prompt }, ...list];
}
docs.use({
  room(holder) {
    const c = S.chat?.editing === holder ? S.chat : holder, target = targets.targetOf(c), edit = c?.editing === holder ? holder : null;
    if (target?.kind !== 'local' || !fits(target)) return null;
    const messages = edit ? c.messages.slice(0, Math.max(0, c.messages.findIndex((m) => m.id === edit.id))) : c.messages || [];
    const known = room(withPrompt(c, carried({ ...c, messages })), S.instance.ctx, holder.draft ?? '');
    // the other files of the message: a picture takes nobody knows what, and is left out
    return known && { ...known, limit: S.instance.ctx, free: Math.max(0, known.free - (holder.attachments || []).reduce((n, a) => n + (a.doc || a.kind === 'image' || isKept(a) ? 0 : Math.ceil((a.size * known.scale) / 3)), 0)) };
  },
  host: () => { const target = targets.targetOf(S.chat); return target?.kind === 'service' ? target.host : null; },
  draft: (holder) => holder.draft ?? '',
  sees: seesPictures,
  changed: refreshAttachments,
  send: (holder) => (S.chat.editing === holder ? sendEdit() : actions['chat-send']($('#chat-send'))),
});
function spaceHtml(c) {
  if (!c.messages?.length) return '';
  const parts = [];
  let full = false;
  if (fits(targets.targetOf(c)) && targets.targetOf(c).kind === 'local') {
    const info = context(withPrompt(c, carried(c)), S.instance.ctx, c.draft ?? '');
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

/* ---------- the page ---------- */

function headHtml(c) {
  const name = c.cid == null ? (c.temporary ? t('chats.new_temporary') : t('chats.new')) : side.nameOf(c.meta);
  const title = side.renaming?.where === 'top' && side.renaming.cid === c.cid ? side.renameHtml() : `<h1 class="t-card" id="h-chat" tabindex="-1" title="${esc(name)}">${esc(name)}</h1>`;
  const menu = c.cid == null ? '' : `<button type="button" class="icon-btn" id="chat-title-menu" data-action="chats-menu" data-where="top" data-id="${c.cid}" aria-haspopup="menu" aria-label="${ta('chats.more_for', { name })}" title="${ta('chats.more_for', { name })}">${ico('more', true)}</button>`;
  return `<button type="button" class="icon-btn" id="chat-drawer" data-action="chats-drawer" aria-expanded="${side.drawerOpen()}" aria-controls="chat-side" aria-label="${ta('chats.open_list')}" title="${ta('chats.open_list')}">${ico('sidebar', true)}</button>
    <div class="chat-title">${title}${menu}</div>
    ${c.temporary ? `<span class="badge plain mist">${t('chats.temporary')}</span>` : ''}${library.titleHtml(c)}${options.promptOf(c) ? `<button type="button" class="badge plain chat-prompted" data-action="chat-options" title="${ta('chats.has_prompt')}">${ico('edit', true)}<span>${t('chats.has_prompt')}</span></button>` : ''}${modelHtml(c)}`;
}
/** The name of what answers this conversation, and the way to another one. */
function modelHtml(c) {
  const target = targets.targetOf(c), cloud = target?.kind === 'service';
  const name = c.want ? t('chats.starting', { model: c.want.name }) : !target ? null : cloud ? target.model : fits(target) ? S.instance.name : targets.onDisk(target)?.name || short(target.model);
  const label = name ? `${cloud ? ico('globe', true) : ''}<span>${esc(name)}</span>` : `<span>${t('chats.choose_model')}</span>`;
  return `<button type="button" class="btn btn-pebble sm chat-name" id="chat-model" data-action="chat-models" aria-haspopup="dialog" title="${esc([name, cloud ? target.host : ''].filter(Boolean).join(' · '))}">${label}${ico('chevron-down', true)}</button>`;
}
const temporaryHtml = (c) => (c.temporary ? `<p class="chat-temporary">${ico('clock', true)}<span>${t('chats.temporary_note')}</span></p>` : '');

const emptyHtml = (c) => (c.loaded === false
  ? `<div class="chat-empty"><p class="t-meta" role="status">${c.loadError ? '' : t('chats.loading_one')}</p></div>`
  : `<div class="chat-empty">${library.rowHtml(c)}${library.introHtml(c) || `<p class="t-item">${t('chat.say_something')}</p>
      <div class="chips">${SUGGEST.map((s, j) => `<button class="btn btn-pebble sm" id="chat-example-${j}" data-action="chat-suggest" data-text="${esc(s)}" ${sendable(c) && !attachBlocked(c) ? '' : 'disabled'}>${t('chat.example_' + j)}</button>`).join('')}</div>`}</div>`);

/** The parts that are drawn again as a whole, when they are not what they were. The conversation, the composer's field and the
 *  search field are not among them: those are patched, or left alone. */
const parts = (c) => ({
  'chat-part-head': headHtml(c),
  'chat-part-temporary': temporaryHtml(c),
  'chat-part-pi': pi.barHtml(c),
  'chat-part-pi-panel': pi.panelHtml(c),
  'chat-part-notes': notesHtml(c),
  'chat-part-cloud': cloudHtml(c),
  'chat-part-dest': tools.destHtml(c),
  'chat-part-queue': queueHtml(c),
  'chat-part-voice': voiceStatusHtml(),
  'chat-part-send': sendHtml(c),
  'chat-part-snippets': snippets.buttonHtml(),
  'chat-part-tools': tools.buttonHtml(c),
  'chat-part-mic': micHtml(),
  'chat-space': spaceHtml(c),
});

let drawnLanguage = null;
export function render() {
  const c = S.chat;
  if ((dictation.active() || dictation.phase === 'error') && dictationBase && dictationBase.c !== c) { dictation.cancel(); dictationBase = null; }
  if (running()) ensureCaps(); else { capsFor = null; caps = null; tools.setCaps(null); }
  tools.ensure();
  void chats.begin();
  targets.ensureService();
  void assistants.ensure();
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
          <button type="button" class="btn btn-ghost sm chat-more" id="chat-settings" data-action="chat-options" aria-haspopup="dialog" title="${ta('chats.options')}">${ico('tuning', true)}<span>${t('chats.options')}</span></button>
        </header>
        ${part('temporary')}
        ${part('pi')}
        <div class="chat-list" id="chat-list" role="log" aria-live="polite" aria-label="${ta('chat.conversation')}">${canPatch() ? '' : threadHtml(c)}</div>
        ${part('notes')}
        ${part('cloud')}
        ${part('dest')}
        ${composerHtml(c)}
      </section>
      <div class="chat-undos" id="chat-undos" role="status">${side.undosHtml()}</div>
    </div>
    <div class="chat-menu" id="chat-menu" popover role="menu"></div>
    <div class="chat-menu chat-models" id="chat-models" popover role="dialog" tabindex="-1" aria-label="${ta('chats.choose_model')}"></div>
    <div class="chat-menu chat-options" id="chat-options" popover role="dialog" tabindex="-1" aria-label="${ta('chats.options')}"></div>
    <div class="chat-menu chat-assistants" id="chat-assistants" popover role="dialog" tabindex="-1" aria-label="${ta('chats.assistants')}"></div>
    <div class="chat-menu chat-snippets" id="chat-snippets" popover></div>
    <div class="chat-menu chat-tools" id="chat-tools" popover role="dialog" aria-label="${ta('chats.tools_title')}"></div>
    <div class="chat-menu chat-pi-drawer" id="chat-pi-drawer" popover role="dialog" tabindex="-1" aria-label="${ta('chats.pi_settings')}">${part('pi-panel')}</div>
    <p class="sr" role="status" id="chat-said"></p>`;
  });
  const l = $('#chat-list');
  shownView = null;
  if (l && canPatch()) draw();
  tools.sync();
  for (const m of c.messages) delete m._new;
}
side.menuMore((cid) => (chats.isOpen(cid) && sendable(S.chat) && canCompact(S.chat) ? [['chat-compact', 'dedup', t('chat.compact')]] : []));
toastPlace.above = () => $('#chat-list');
side.onRedraw(() => { if (el() && !el().hidden) render(); });

/** Brings the page up to date without building it again. */
function draw() {
  const c = S.chat;
  chats.news.any = false;
  side.drawSide();
  redrawKeepFocus(el(), () => { for (const [id, html] of Object.entries(parts(c))) side.put(id, html); });
  const box = $('#chat-in');
  if (box && c.pendingQueueTexts && !composing(null, box)) {
    if (box.value !== (c.draft ?? '')) c.draft = mergeDraft(c.pendingQueueTexts, box.value);
    c.pendingQueueTexts = null;
  }
  if (box && box.value !== (c.draft ?? '') && !composing(null, box)) box.value = c.draft ?? '';
  const l = $('#chat-list');
  drawFiles(c);
  picker.drawPicker();
  options.drawOptions();
  library.drawAssistants();
  drawList(l);
  fillCovers(el());
  tools.drawMenu();
  tools.sync();
  // every message was on screen at that point: only a message pushed later rises in
  for (const m of c.messages) delete m._new;
}

export function update(what) {
  if (what !== 'chat' || !canPatch()) return render();
  tools.sync();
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
  if (md) adoptBlocks(md, shownBlocks(m).blocks);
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
  if (md) { const { blocks, stable } = shownBlocks(m); patchBlocks(md, blocks, stable); }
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
    if (hiddenRefusal(m)) continue;
    out.push({ key: keyOf(m), make: () => makeMessage(m, i), patch: (node) => patchMessage(node, m, i) });
    if (c.summary && m.id === c.summary.covers_to) out.push({ key: 'cut', html: cutHtml(c.summary) });
  }
  return out;
}
/** A refused reply has no words: the question carries the refusal, and the empty reply is not drawn as a bubble. A refused reply
 *  with earlier versions keeps its entry (with the version navigation, and its refusal in words) so the earlier answer stays reachable. */
const hiddenRefusal = (m) => m.role === 'assistant' && m.refused && !(m.siblings?.length > 1);
/** The same as one string, for the tests that draw without a DOM. */
const threadHtml = (c) => (c.messages.length ? c.messages.map((m, i) => hiddenRefusal(m) ? '' : replyHtml(m, i)).join('') : emptyHtml(c));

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
  if (c.editing) { drawFiles(c.editing); drawCloud(); }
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
  if (!c.busy || !l || el().hidden || shownView !== c || node?.parentNode !== l) return;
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
  if (el() && !el().hidden) render();
  $('#chat-in')?.focus();
}
/** The same from outside the page. */
export function clearChat() { startNew(false); }

/** Sends to the open conversation. False when it cannot be sent now; the draft is then still there. */
export async function send(text, files = [], typed = true) {
  const c = S.chat, target = targets.pickOf(c);
  if ((!text.trim() && !files.length) || attachBlocked(c) || !sendable(c)) return false;
  c.launchError = null;
  return chats.send(c, text, files, typed, target);
}

function cancelEdit() {
  const c = S.chat, i = c.messages.findIndex((m) => m.id === c.editing?.id);
  chats.endEdit(c);
  nodes.get(c.messages[i])?.querySelector('[data-action="chats-edit"]')?.focus({ preventScroll: true });
}
function sendEdit() {
  const c = S.chat, e = c.editing;
  if (!e || editLocked(c)) return;
  if (!e.draft.trim() && docs.summing(e)) e.draft = t('chats.doc_sum_words');
  if (!e.draft.trim() && !e.attachments.length) return bad($('#chat-edit'));
  const request = chats.sendEdit(c, docs.outgoing(e));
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
    try { r.onload = r.onerror = r.onabort = null; } catch {}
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
async function readAttachment(f, onReader, entry) {
  if (docs.isPdf(f.name)) {
    const stop = new AbortController();
    onReader(() => stop.abort());
    let next = null; // hundreds of pages in a second: the bar moves a few times in it
    const { c } = entry.job, show = () => { next = null; if (inView(c)) docs.moveBar(areaOf(c), entry); };
    try {
      const doc = await docs.readPdf(f, { signal: stop.signal, progress(...at) { entry.at = at; next ??= setTimeout(show, at[0] === 1 ? 0 : 60); } });
      return { kind: 'text', name: f.name, size: f.size, mime: '', doc };
    } finally { clearTimeout(next); }
  }
  const a = { kind: kindOf(f.name, f.type), name: f.name, size: f.size, mime: f.type || '', url: await dataUrl(f, onReader) };
  if (docs.accepts(f.name)) return { kind: 'text', name: f.name, size: f.size, mime: '', doc: await docs.readOffice(f.name, a.url, onReader) };
  if (a.kind === 'text') return docs.readText(a);
  // Issue #781: a picture over the picture limit gets a smaller copy here, before anything is sent. js/imagefit.js
  // decides from the picture's own bytes what to do with it and the canvas draws that plan; an animation and a picture
  // that cannot be made smaller are refused there, in words that say why — never flattened into a still. A picture over
  // the read ceiling is refused before its data URL is decoded or drawn, so one huge file cannot fill memory.
  const bytes = Math.max(Number(f?.size) || 0, encodedBytes(a.url) ?? 0);
  if (a.kind === 'image') {
    if (bytes > ATTACH.image_input_bytes) throw { problem: tooHuge(a, sizeLabel(ATTACH.image_input_bytes)), refused: true };
    if (bytes > ATTACH.image_bytes) return shrinkPicture(a, bytes);
    // Even a picture under the send limit is refused above the pixel ceiling: its head says how many pixels the
    // engine and any later viewer would have to handle, and the same short message names the limit.
    if (!withinPixels(inspect(dataUrlBytes(a.url)), 0, 0, ATTACH.image_pixels)) throw { problem: tooHuge(a, PIXEL_LIMIT), refused: true };
  }
  return a;
}

/** A `data:` URL's payload as bytes, for the picture's own head to read (issue #781). */
function dataUrlBytes(url) {
  const bin = atob(url.slice(url.indexOf(',') + 1));
  const bytes = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i += 1) bytes[i] = bin.charCodeAt(i);
  return bytes;
}

/** The decoded picture of a `data:` URL, for the canvas to draw from (issue #781). */
const loadImage = (url) => new Promise((resolve, reject) => {
  const img = new Image();
  img.onload = () => resolve(img);
  img.onerror = () => reject(new Error('picture could not be decoded'));
  img.src = url;
});

const PIXEL_LIMIT = `${Math.round(ATTACH.image_pixels / 1e6)} MP`;
/** Why a picture is over the processing ceiling, as the short refusal that names it (issue #781). */
const tooHuge = (a, limit) => ({ key: 'chat.attach_image_huge', params: { name: a.name, limit } });
/** Drop the bytes a removed or cancelled attachment held, so the data URLs and decoded copies can be collected at once. */
function releaseAttachment(a) {
  if (!a || typeof a !== 'object') return;
  delete a.url;
  delete a.originalUrl;
  delete a.shrunkUrl;
}
/** Why a picture could not be made smaller, as the refusal that names it (issue #781). */
const unfit = (a, from, why) => unfitProblem(why, { name: a.name, size: sizeLabel(from), limit: sizeLabel(ATTACH.image_bytes) });

/**
 * A smaller copy of an over-limit picture (issue #781): the longest edge drawn to the plan's, recompressed at the
 * plan's quality. A picture that may be transparent comes back as PNG, which keeps the alpha channel; the rest come
 * back as JPEG. The first copy is a guess — while it is still over the limit [`nextPlan`] gives a shorter edge and the
 * next quality, and when nothing is left the picture is refused with its reason. The copy keeps the original beside
 * it, so the chip can send either one. Throws `{ problem, refused: true }` when there is no copy: unlike a read
 * failure, that is a refusal of the file itself and leaves no broken row behind.
 */
async function shrinkPicture(a, from) {
  const refuse = (why) => { throw { problem: unfit(a, from, why), refused: true }; };
  const refuseHuge = () => { throw { problem: tooHuge(a, PIXEL_LIMIT), refused: true }; };
  const info = inspect(dataUrlBytes(a.url));
  let plan = fitPlan(info, from, ATTACH.image_bytes);
  if (!plan.ok) refuse(plan.why);
  if (!withinPixels(info, 0, 0, ATTACH.image_pixels)) refuseHuge();
  let img;
  try {
    try {
      img = await loadImage(a.url);
    } catch {
      refuse('unknown');
    }
    const w = img.naturalWidth || img.width || 0, ht = img.naturalHeight || img.height || 0;
    if (!w || !ht) refuse('unknown');
    if (!withinPixels(null, w, ht, ATTACH.image_pixels)) refuseHuge();
    for (;;) {
      const scale = Math.min(1, plan.edge / Math.max(w, ht));
      const canvas = document.createElement('canvas');
      let url;
      try {
        canvas.width = Math.max(1, Math.round(w * scale));
        canvas.height = Math.max(1, Math.round(ht * scale));
        canvas.getContext('2d').drawImage(img, 0, 0, canvas.width, canvas.height);
        url = canvas.toDataURL(plan.mime, plan.quality);
      } finally {
        canvas.width = 0;
        canvas.height = 0;
      }
      const size = encodedBytes(url) ?? 0;
      if (size > 0 && size <= ATTACH.image_bytes) {
        return { ...a, size, mime: plan.mime, url, shrunkFrom: from, originalUrl: a.url, originalMime: a.mime, useOriginal: false };
      }
      plan = nextPlan(plan, size, ATTACH.image_bytes);
      if (!plan) refuse('small');
    }
  } finally {
    if (img) {
      try { img.onload = img.onerror = null; img.src = ''; } catch {}
    }
  }
}

/** Reads one reserved file; successful merge commits in selection order and removes its placeholder only after merge. */
async function runAttachmentJob(job) {
  const { c, st, entry, file } = job;
  let att = null;
  let problem = null;
  let refused = false;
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
      }, entry);
    } catch (e) {
      problem = e?.problem || { key: 'chat.attach_read_failed', params: { name: entry.name } };
      refused = !!e?.refused;
    }
    if (c.gone || entry.cancelled || !st.entries.includes(entry)) { releaseAttachment(att); return; }
    if (!problem) {
      const current = c.attachments || [];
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
    if (refused) {
      // A file the composer refuses (an animation too large to make smaller, a head it cannot trust) is not a broken
      // read waiting for removal: it leaves no row, holds nothing back, and the same alert unsupported files use
      // stays above the composer until the next file is added or the message is sent.
      const entryIndex = st.entries.indexOf(entry);
      if (entryIndex >= 0) st.entries.splice(entryIndex, 1);
      c.attachError = problem;
      notifyAttach(c, problem);
      return;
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
    if (!committed) releaseAttachment(att);
    job.cancelRead = null;
    job.file = null;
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
  if (!files?.length || c.gone) return;
  const st = attachSession(c);
  c.reading = () => attachBlocked(c); // chats.js keeps a conversation while its files are read
  ensureAttachmentOrders(c, st);
  let refused = null;
  let added = 0;
  for (const f of files) {
    const problem = docs.accepts(f.name) ? null : problemOf(f, { vision: seesPictures() });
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
      pages: docs.isPdf(f.name),
    };
    st.entries.push(entry);
    st.active += 1;
    added += 1;
    const job = { c, st, entry, file: f, slot: false, cancelRead: null };
    entry.job = job;
    st.queue.push(job);
  }
  targets.targetOf(c.messages ? c : S.chat); // the first file fixes the target as the first word does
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

/** What asks the model once more. A button can be older than what was chosen since: while a model starts, nothing goes to where the
 *  conversation went before. */
const asks = (run) => (b) => { side.closeMenu(); return sendable(S.chat) ? run(b) : bad(b); };

export const actions = {
  ...side.actions,
  'chats-new'() { if (dictation.active() || dictation.phase === 'error') dictation.cancel(); dictationBase = null; side.closeDrawer(); clearChat(); $('#chat-in')?.focus(); },
  'chats-new-temporary'() { side.closeDrawer(); startNew(true); },
  ...picker.actions,
  ...options.actions,
  ...pi.actions,
  ...library.actions,
  ...snippets.actions,
  ...docs.actions,
  ...preview.actions,
  ...tools.actions,
  async 'chat-doc-again'(b) {
    const c = S.chat, a = messageOf(b)?.attachments?.find((x) => x.hash === b.dataset.hash);
    if (!a) return;
    try {
      const now = await docs.again(c, a);
      c.attachments = [...(c.attachments || []), now];
      if (S.chat === c) { refreshAttachments(c); $('#chat-in')?.focus(); }
    } catch (e) { toast(errParts(e).what, 'error'); }
  },
  'chat-service-edit'(b) {
    picker.closePicker();
    targets.addFor(S.chat, document.getElementById('dlg-byok'));
    return byokActions['byok-open'](b);
  },
  'chat-service-again'() { const old = targets.targetOf(S.chat); return targets.pickService(S.chat, old?.host === targets.service.host ? old.model : null); },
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
  'chats-regenerate': asks((b) => chats.again(S.chat, Number(b.dataset.id))),
  'chats-continue': asks(() => chats.goOn(S.chat, t('chats.continue_word'))),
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
    if (S.chat.want) return bad(b);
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
  'chat-link'(a) { return openLink(a.dataset.url); },
  // The click comes before the browser opens or closes the fold, so the new state is the opposite of the current one.
  'chat-think'(b) {
    const m = S.chat.messages[Number(b.dataset.i)];
    if (m) m.thinkOpen = !b.parentElement.open;
  },
  // The same for the raw words of a start that failed: another language redraws the page, and the same error keeps its fold.
  'chat-why-details'(b) {
    if (S.chat.launchError) S.chat.launchError.open = !b.parentElement.open;
  },
  async 'chat-send'(b) {
    const c = S.chat;
    if (dictation.active() || dictation.phase === 'error') { dictation.cancel(); dictationBase = null; }
    if (attachBlocked(c)) return;
    if (generating(c)) { queueComposer(c); return; }
    if (chats.occupied(c)) return;
    const box = $('#chat-in'), typed = box ? box.value : draftText(), text = !typed.trim() && docs.summing(c) ? t('chats.doc_sum_words') : typed;
    c.draft = text; // what is found in a document goes by it
    if (!text.trim() && !c.attachments?.length) return bad(box);
    // the button says no with a shake; the reason stands above the composer
    if (!sendable(c)) { bad(b); return; }
    const files = docs.outgoing(c);
    const target = targets.pickOf(c), settings = chats.settingsOf(c); // what is shown; an empty composer would follow the usual again
    Object.assign(c, { draft: '', attachments: [], attachError: null });
    if (box) box.value = '';
    refreshAttachments(c);
    c.launchError = null;
    // everything was checked with the words still there; from here only chats.js decides, and it gives them back
    const request = chats.send(c, text, files, true, target, settings);
    toEnd();
    $('#chat-in')?.focus();
    await request;
  },
  'chat-retry': asks(() => chats.again(S.chat)),
  'chats-reload'() { return chats.load(S.chat); },
  'chat-compact': asks(() => chats.compact(S.chat)),
  'chats-undo-pi'(b) {
    if (chats.occupied(S.chat) || S.chat.messages.find((m) => String(m.id) === String(b.dataset.id))?.done === false) return;
    return chats.undoPiChanges(S.chat, Number(b.dataset.id));
  },
  'chat-tools-off-retry': asks(async () => {
    const c = S.chat;
    if (c.tools?.search) {
      const ok = await chats.setTools(c, { search: false, mcp: c.tools.mcp || [] });
      if (!ok) return false;
    }
    return chats.again(c);
  }),
  'chat-stop'() { stopChat(S.chat); },
  async 'chat-suggest'(b) {
    const request = send(b.dataset.text, [], false);
    $('#chat-in')?.focus();
    await request;
  },
  'chat-attach'(b) { pickFor = holderAt(b); $('#chat-file')?.click(); },
  'chat-mic'() {
    if (dictation.active()) { void dictation.stop(); return; }
    if (dictation.phase === 'error') { dictation.cancel(); dictationBase = null; }
    const box = $('#chat-in');
    if (!box) return;
    const value = box.value ?? '';
    const start = Number.isInteger(box.selectionStart) ? box.selectionStart : value.length;
    const end = Number.isInteger(box.selectionEnd) ? Math.max(start, box.selectionEnd) : start;
    const lang = getLang().startsWith('zh') ? 'zh' : 'en';
    const base = { c: S.chat, conversation: S.chat, prefix: value.slice(0, start), suffix: value.slice(end), last: value, lang };
    dictationBase = base;
    void dictation.start(base);
  },
  'chat-voice-cancel'() { dictation.cancel(); dictationBase = null; },
  'chat-voice-retry'() { if (dictation.phase === 'error') { if (dictationBase) { dictationBase.last = $('#chat-in')?.value ?? dictationBase.last; } void dictation.retry(); } },
  'chat-unattach'(b) {
    const c = holderAt(b);
    const before = shownTarget();
    const i = Number(b.dataset.i);
    const gone = c.attachments[i];
    gone?.doc?.drawing?.stop();
    releaseAttachment(gone);
    c.attachments = removeAt(c.attachments, i);
    if (isKept(c.attachments[i - 1]) && !readInParts(c.attachments[i - 1])) c.attachments = removeAt(c.attachments, i - 1); // it is there for that part only
    c.attachError = attachFailureProblem(attachSessions.get(c));
    refreshAttachments(c);
    if (shownTarget() !== before) render();
    fieldOf(c)?.focus();
  },
  // Issue #781: the chip of a picture the composer made smaller sends the original instead, and back again. The new
  // copy is a new attachment object without the saved-file reference: an edit then sends these bytes instead of
  // reusing the old saved hash, and the editor sees that its files changed.
  'chat-attach-original'(b) {
    const c = holderAt(b);
    const i = Number(b.dataset.i);
    const a = c.attachments[i];
    if (!a || a.shrunkFrom == null || !a.originalUrl) return;
    const { hash, message, ...rest } = a;
    const next = a.useOriginal
      ? { ...rest, url: a.shrunkUrl, size: a.shrunkSize, mime: a.shrunkMime, useOriginal: false }
      : { ...rest, shrunkUrl: a.url, shrunkSize: a.size, shrunkMime: a.mime, url: a.originalUrl, size: a.shrunkFrom, mime: a.originalMime || '', useOriginal: true };
    c.attachments = c.attachments.map((x, j) => (j === i ? next : x));
    refreshAttachments(c);
    areaOf(c)?.querySelector(`[data-action="chat-attach-original"][data-i="${i}"]`)?.focus();
  },
  'chat-attach-entry-remove'(b) {
    const c = holderAt(b);
    const st = attachSessions.get(c);
    const id = Number(b?.dataset?.id);
    if (!st) return;
    const at = st.entries.findIndex((e) => e.id === id);
    if (at < 0) return;
    const entry = st.entries[at], before = shownTarget();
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
    if (shownTarget() !== before) render();
    pumpAttachQueue(c, st);
    fieldOf(c)?.focus();
  },
  'chat-queue-remove'(b) {
    const c = S.chat, list = c.queue || [];
    const at = list.findIndex((item) => String(item.id) === String(b.dataset.id));
    if (at < 0) return;
    list.splice(at, 1);
    drawQueue(c);
    $('#chat-in')?.focus({ preventScroll: true });
  },
};

export function onChange(e) {
  const box = e.target;
  if (pi.onChange(e)) return;
  if (tools.onChange(e)) return;
  if (library.onChange(e) || docs.onChange(e) || !el()?.contains(box)) return;
  if (box.id === 'chat-file') {
    addFiles([...(box.files || [])], pickFor && inView(pickFor) ? pickFor : S.chat);
    pickFor = null;
    box.value = ''; // the same file can be chosen again after a removal
    return;
  }
  options.onChange(e);
}

/** Keeps what was typed with its conversation. */
export function onInput(e) {
  side.onInput(e);
  picker.onInput(e);
  library.onInput(e);
  snippets.onInput(e);
  docs.onInput(e);
  if (e.target?.id === 'chat-edit' && S.chat.editing) { S.chat.editing.draft = e.target.value; docs.typed(S.chat.editing); }
  if (e.target?.id === 'chat-in') {
    const c = S.chat, box = e.target, before = shownTarget();
    if ((dictation.active() || dictation.phase === 'error') && dictationBase && box.value !== dictationBase.last) { dictation.cancel(); dictationBase = null; }
    if (c.pendingQueueTexts) {
      if (composing(null, box)) return;
      const pending = c.pendingQueueTexts;
      c.pendingQueueTexts = null;
      c.draft = mergeDraft(pending, box.value);
      box.value = c.draft;
    } else {
      c.draft = box.value;
    }
    docs.typed(c);
    // the first word fixes the target, and the last one that goes lets it follow the usual one again
    if (shownTarget() !== before) render(); else side.put('chat-space', spaceHtml(c));
  }
}

/** Whether a dialog or one of the page's menus is open; Esc deals with those first. */
function overlayOpen() {
  if (document.querySelector('dialog[open]')) return true;
  for (const box of document.querySelectorAll('[popover]')) {
    if (box.getAttribute('popover') === 'manual') continue; // a toast is not a menu
    try { if (box.matches(':popover-open')) return true; } catch { /* an engine without popover support */ }
  }
  return false;
}
export function onKey(e) {
  if (pi.onKey(e)) return;
  if (tools.onKey(e)) return;
  if (snippets.onKey(e)) return;
  if (side.onKey(e)) return;
  picker.onKey(e);
  if (e.target?.id === 'chat-edit' && !composing(e)) {
    if (e.key === 'Escape') { e.preventDefault(); cancelEdit(); return; }
    if (e.key === 'Enter' && !e.shiftKey) { e.preventDefault(); void sendEdit(); return; }
  }
  // a link of a reply has no href (its address is untrusted), so Enter is ours to handle
  if (e.key === 'Enter' && e.target?.matches?.('[data-action="chat-link"]')) { e.preventDefault(); void openLink(e.target.dataset.url); return; }
  if (e.target?.id === 'chat-in' && e.key === 'Enter' && !e.shiftKey && !composing(e)) { e.preventDefault(); actions['chat-send']($('#chat-send')); return; }
  if (e.key === 'Escape' && (dictation.active() || dictation.phase === 'error') && !overlayOpen() && !e.defaultPrevented) { e.preventDefault(); dictation.cancel(); dictationBase = null; return; }
  if (e.key === 'Escape' && !composing(e)) {
    if (!el() || el().hidden || e.defaultPrevented || e.target?.closest?.('dialog') || overlayOpen()) return;
    const tgt = e.target;
    const tag = String(tgt?.tagName || tgt?.nodeName || '').toUpperCase();
    const otherField = tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT' || !!tgt?.isContentEditable;
    if (otherField && tgt?.id !== 'chat-in') return;
    const c = S.chat;
    if (generating(c)) { e.preventDefault(); stopChat(c); }
  }
}

/** Leaving the chat page stops dictation; the text already in the composer stays. */
export function destroy() {
  if (dictation.active() || dictation.phase === 'error') dictation.cancel();
  dictationBase = null;
}
