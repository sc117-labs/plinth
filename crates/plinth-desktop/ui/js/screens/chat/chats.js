// The saved conversations as the page knows them: the list, the one that is open, and what is being written in any of them.
// The backend owns all of it (README.md, "Saved conversations"); this keeps a view and asks. No DOM in here.
//
// A *view* is one conversation with everything the page adds to it: its messages, the draft and the files in the composer, an
// error. `S.chat` is the view that is open. The views of other conversations stay, so a draft survives a switch and a reply goes
// on into the right one: every event names its conversation, and one that fits no view and no request is dropped.
//
// Three things can come in any order: the answer of a command, the events of the reply it started, and `chats_get`. While an
// answer is out, events wait in `early`. Each event says where in the reply its words belong (`at`), so words that a load
// already brought are skipped, none are doubled, and a gap is noticed and loaded again. Words that are missing at the very end leave
// no gap, so a reply that has ended is read once more: what is saved is right.
import { api } from '../../api.js';
import { S, notify, chatEvents } from '../../store.js';

const PAGE = 50;
/** Views that are kept only so that going back is instant. One with a draft or a running reply is always kept. */
const KEEP = 12;

/** A conversation that does not exist yet: it is made with its first message. */
export const blank = (temporary = false) => ({
  cid: null, meta: null, temporary, version: 0, messages: [], summary: null, draft: '', attachments: [], attachError: null,
  busy: false, id: null, sending: false, compacting: null, compact: null, unsaved: null, error: null, stats: null, early: [],
  loading: null, loaded: true, from: null,
});

export const list = { items: [], next: null, loading: false, error: null, loaded: false };
/** The temporary ones. The backend does not list them, so they are listed here for as long as the window lives. */
export const temporary = [];
export const search = { query: '', items: [], next: null, loading: false, error: null };
/** `null` until the first answer; then what `chats_status` said. */
export const store = { status: null, asking: null, seen: new Set() };
/** Deleted a moment ago: `{ key, title, undo(), until }`, newest last. */
export const undos = [];
/** Conversations a reply or a summary is being written in, for the mark in the list. */
export const live = new Set();

const views = new Map();
S.chat = blank();
/** Counts how often another conversation was shown. What takes a while compares it, and leaves somebody alone who has gone on. */
let moves = 0;
/** Being deleted: their views are kept until that is answered, because Undo gives them back. */
const deleting = new Set();

/** Whether anything but the words of a reply has changed since the page was drawn. */
export const news = { any: true };
function changed() { news.any = true; notify('chat'); }
const coded = (e) => (e?.code ? { code: e.code, params: e.params || {}, next: e.next || [] } : { what: e?.message || String(e), why: '' });
export const occupied = (v) => !!(v.busy || v.sending || v.compacting || v.unsaved);
export const isOpen = (cid) => S.chat.cid != null && S.chat.cid === cid;

/* ---------- messages ---------- */

/** What the engine measured, from the figures saved with a reply or told with its last event. */
const FIGURES = ['ttft_ms', 'total_tokens', 'completion_tokens', 'prompt_tokens', 'prefill_tps', 'decode_tps', 'tokens', 'tok_s', 'elapsed_ms', 'vram_mb'];
function figures(into, from) {
  for (const key of FIGURES) if (Number.isFinite(from?.[key]) && from[key] >= 0) into[key] = from[key];
  return into;
}
function setStatus(m, status) {
  m.status = status;
  m.done = status !== 'generating';
  m.cancelled = status === 'stopped';
  m.failed = status === 'failed';
  m.interrupted = status === 'interrupted';
  m.refused = status === 'refused';
}
const isImage = (f) => /^image\//.test(f.mime || '') || /\.(png|jpe?g|webp|gif|bmp)$/i.test(f.name || '');

/** Brings a message object up to what the backend says. The object stays the same, so the page keeps its node. */
function take(m, r) {
  // words that came as events after the backend looked are not taken back
  const ahead = r.status === 'generating' && m.done === false && (m.content?.length > r.content.length || m.thinking?.length > r.thinking.length);
  if (!ahead) Object.assign(m, { content: r.content, thinking: r.thinking });
  const target = r.target?.model?.split('/').at(-1);
  Object.assign(m, { id: r.id, parent: r.parent, role: r.role, siblings: r.siblings || [r.id], finish_reason: r.finish_reason, created_at: r.created_at, model: r.model || target || m.model || '' });
  setStatus(m, r.status);
  if (r.usage) m.stats = figures(m.stats || {}, r.usage);
  const before = m.attachments || [];
  if (r.files?.length) {
    // a file that was just sent is here already; what is saved only adds the name it is saved under
    m.attachments = r.files.map((f, i) => {
      const had = before.find((a) => a.hash === f.hash) || (before[i] && !before[i].hash && before[i].name === f.name ? before[i] : null);
      return Object.assign(had || { kind: isImage(f) ? 'image' : 'text' }, { name: f.name, size: f.size, mime: f.mime, hash: f.hash });
    });
  } else delete m.attachments;
  return m;
}

/** Marks the question of a reply that was refused, by the rule of the backend: not when it has another answer. */
function refuse(v, reply) {
  const question = v.messages[v.messages.indexOf(reply) - 1];
  if (question?.role !== 'user' || reply.siblings?.length > 1) return null;
  setStatus(question, 'refused');
  return question;
}

/** Puts the answer of `chats_get` into a view. */
function show(v, answer) {
  const known = new Map(v.messages.filter((m) => m.id != null).map((m) => [m.id, m]));
  // a reply that has ended but could not be saved yet is still "being written" for the backend; the page has all of it
  const waits = v.unsaved && answer.running?.reply === v.unsaved.reply ? known.get(v.unsaved.reply) : null;
  v.messages = answer.messages.map((r) => (waits && r.id === waits.id ? waits : take(known.get(r.id) || {}, r)));
  if (waits?.refused) refuse(v, waits);
  v.meta = answer.conversation;
  v.cid = v.meta.id;
  v.temporary = !!v.meta.temporary;
  v.version = v.meta.version;
  v.summary = answer.summary;
  v.id = answer.running?.request ?? v.id;
  v.busy = !!answer.running && !waits;
  if (v.compacting !== answer.compacting) v.compact = null;
  v.compacting = answer.compacting;
  if (!waits) v.unsaved = null;
  if (waits || v.busy || v.compacting) live.add(v.cid); else live.delete(v.cid);
  put(v.meta);
}

/** Takes note of a version. The answers of commands and the events overtake each other, and a version never goes back. */
function known(v, version) { return v.version = Math.max(v.version, version ?? 0); }
/** Shows another branch, or what became of it when the answer is out of date. */
const switched = (v, answer) => (answer.conversation.version < v.version ? load(v) : show(v, answer));

/* ---------- loading and switching ---------- */

/** Reads a conversation again. Events that come meanwhile are kept and applied after it. */
export function load(v) {
  if (v.cid == null) return Promise.resolve();
  if (v.loading) return v.loading;
  const cid = v.cid;
  v.loading = (async () => {
    try {
      let answer = await api.chatsGet(cid);
      // something was changed while it was read, a title for example
      if (answer.conversation.version < v.version) answer = await api.chatsGet(cid);
      show(v, answer);
      v.loaded = true;
      v.loadError = null;
    } catch (e) {
      v.loadError = coded(e);
      if (e.code === 'chat_not_found' && !deleting.has(cid)) forget(cid);
    } finally {
      v.loading = null;
      catchUp(v);
      if (S.chat === v) changed();
    }
  })();
  return v.loading;
}
/** Waits until nothing is being read. What changes the messages begins after it, or an older answer would take that away again. */
async function ready(v) { while (v.loading) await v.loading; }

/** Shows a conversation. What is being written elsewhere goes on. */
export function open(cid) {
  let v = views.get(cid);
  if (!v) {
    v = { ...blank(), cid, loaded: false, early: [], messages: [], attachments: [] };
    v.meta = [...list.items, ...temporary, ...search.items.map((h) => h.conversation)].find((c) => c.id === cid) || null;
    v.temporary = !!v.meta?.temporary;
  }
  views.delete(cid);
  views.set(cid, v); // last used last
  leave();
  S.chat = v;
  moves++;
  prune();
  changed();
  return v.loaded ? Promise.resolve() : load(v);
}

/** The one conversation that is not made yet waits with its draft while the person looks at others. */
let unmade = S.chat;
/** New conversations whose first message was not sent, while another new one was begun in the meantime. Only the page has them;
 *  each has a row in the list until it is sent or emptied. */
export const unsent = [];
const begun = (v) => !!(v.draft || v.attachments.length || v.reading?.());
function sent(v) { const at = unsent.indexOf(v); if (at >= 0) unsent.splice(at, 1); }
function leave() {
  if (S.chat.cid != null || S.chat.sending) return;
  if (!unsent.includes(S.chat)) unmade = S.chat; else if (!begun(S.chat)) sent(S.chat);
}
/** Keeps a new conversation that was not sent: as the page for a new one when that is free, or else in a row of its own. */
function keep(v) {
  const here = S.chat === v;
  if (v === unmade || unsent.includes(v) || !(here || begun(v))) return;
  if (!begun(unmade) && (here || S.chat.cid != null)) unmade = v;
  else unsent.push(v);
}
export function openUnsent(v) {
  if (S.chat === v) return;
  leave();
  S.chat = v;
  moves++;
  prune();
  changed();
}

/** An empty page for a new conversation. A draft that was begun there is still there. */
export function start(temporary = false) {
  leave();
  const kept = unmade.cid == null && !unmade.sending && !unmade.messages.length ? unmade : blank();
  unmade = kept;
  kept.temporary = temporary;
  if (!kept.draft) kept.error = null; // with a draft it says why that was not sent
  S.chat = kept;
  moves++;
  changed();
}

const wanted = (v) => v === S.chat || occupied(v) || v.loading || v.draft || v.attachments?.length || v.editing || v.reading?.();
function prune() {
  const spare = [...views.values()].filter((v) => !wanted(v));
  for (const v of spare.slice(0, Math.max(0, spare.length - KEEP))) views.delete(v.cid);
}

/* ---------- the list ---------- */

const order = (a, b) => b.pinned - a.pinned || b.updated_at - a.updated_at || b.id - a.id;
/** Whether a row belongs behind the last page that was read. It is listed when that page comes. */
const beyond = (c) => list.next && order(c, list.next) > 0;

/** Adds a conversation to the list or replaces its row, in the order the backend lists them. */
export function put(c) {
  const rows = c.temporary ? temporary : list.items;
  if (undos.some((u) => u.cid === c.id)) return;
  const at = rows.findIndex((x) => x.id === c.id);
  if (at >= 0) rows.splice(at, 1);
  const to = rows.findIndex((x) => order(c, x) < 0);
  rows.splice(to < 0 ? rows.length : to, 0, c);
  const hit = search.items.find((h) => h.conversation.id === c.id);
  if (hit) hit.conversation = c;
}
export const rows = () => list.items.filter((c) => !beyond(c) || isOpen(c.id));
function drop(cid) {
  for (const l of [list.items, temporary]) { const at = l.findIndex((c) => c.id === cid); if (at >= 0) l.splice(at, 1); }
  search.items = search.items.filter((h) => h.conversation.id !== cid);
}
/** Something happened in it just now. */
function touch(v) {
  if (!v.meta) return;
  v.meta = { ...v.meta, updated_at: Math.max(Date.now(), v.meta.updated_at), version: v.version };
  put(v.meta);
}
/** It is gone: deleted elsewhere, or never saved. */
function forget(cid) {
  drop(cid);
  live.delete(cid);
  const v = views.get(cid);
  views.delete(cid);
  if (v) v.gone = true;
}

/** Opens the store once and reads the first page. */
export function begin(retry = false) {
  if (store.asking) return store.asking;
  if (store.status && !retry) return Promise.resolve();
  store.asking = (async () => {
    try { store.status = await api.chatsStatus(retry); }
    catch (e) { store.status = { state: 'failed', error: coded(e) }; }
    store.asking = null;
    changed();
    if (store.status.state === 'ready') await more();
  })();
  return store.asking;
}
export const readOnly = () => store.status?.state === 'ready' && store.status.read_only;
/** Whether a conversation can be saved at all. A temporary one can always be begun. */
export const canSave = () => !store.status || (store.status.state === 'ready' && !store.status.read_only);

/** The next page of the list. */
export async function more() {
  if (list.loading || (list.loaded && !list.next)) return;
  list.loading = true;
  list.error = null;
  changed();
  try {
    const { items, next } = await api.chatsList(list.next, PAGE);
    list.next = next;
    list.loaded = true;
    // what the page knows of a conversation it has open is newer than what was read a moment ago
    for (const c of items) { const v = views.get(c.id); if (!v?.meta || v.meta.version <= c.version) { if (v) v.meta = c; put(c); } else put(v.meta); }
  } catch (e) { list.error = coded(e); }
  list.loading = false;
  changed();
}

let asked = 0;
/** Looks for words in titles and messages. An answer to earlier words is dropped. */
export async function find(query, next = null) {
  const mine = ++asked;
  search.query = query;
  if (!query.trim()) { Object.assign(search, { items: [], next: null, loading: false, error: null }); changed(); return; }
  search.loading = true;
  search.error = null;
  changed();
  try {
    const page = await api.chatsSearch(query, next, PAGE);
    if (mine !== asked) return;
    search.items = next ? [...search.items, ...page.items] : page.items;
    search.next = page.next;
  } catch (e) {
    if (mine !== asked) return;
    search.error = coded(e);
    if (!next) search.items = [];
  }
  search.loading = false;
  changed();
}

/** Opens the conversation of a hit with the message in view. It may be in another version of the conversation than the one that
 *  is shown; then that version is shown, as if the person had switched to it. */
export async function openHit(cid, message) {
  await open(cid);
  const v = views.get(cid);
  if (!v || message == null || S.chat !== v) return;
  if (!v.messages.some((m) => m.id === message)) {
    try { await switched(v, await api.chatsSelect(cid, message)); } catch (e) { v.error = coded(e); changed(); return; }
  }
  if (S.chat === v) v.jump = message;
  changed();
}

/* ---------- changing a conversation ---------- */

const metaOf = (cid) => views.get(cid)?.meta || [...list.items, ...temporary, ...search.items.map((h) => h.conversation)].find((c) => c.id === cid);
function patch(cid, fields) {
  const c = metaOf(cid);
  if (!c) return;
  const v = views.get(cid), next = { ...c, ...fields, version: v ? known(v, fields.version) : fields.version };
  if (v) v.meta = next;
  put(next);
  changed();
}
export const rename = async (cid, title) => {
  const clean = title.split(/\s+/).join(' ').trim().slice(0, 200);
  patch(cid, { ...(await api.chatsRename(cid, clean)), title: clean });
};
export const pin = async (cid, pinned) => { patch(cid, { ...(await api.chatsPin(cid, pinned)), pinned }); };

/** From now on this conversation goes to the model that runs. Nothing is sent by it. */
export async function useRunning(v) {
  if (v.cid == null) return;
  try { patch(v.cid, await api.chatsSetTarget(v.cid, { kind: 'local' })); v.error = null; } catch (e) { v.error = coded(e); }
  changed();
}

/** Deletes a conversation. Meanwhile the person may open it, write in it or go on to another one, so what is open counts only when
 *  the backend has answered. */
export async function remove(cid) {
  let undo_ms;
  deleting.add(cid);
  try { ({ undo_ms } = await api.chatsDelete(cid)); } finally { deleting.delete(cid); }
  const c = metaOf(cid), v = views.get(cid), wasOpen = isOpen(cid);
  drop(cid);
  views.delete(cid);
  live.delete(cid);
  const entry = { key: `c${cid}`, cid, title: c?.title || '' };
  entry.undo = () => once(entry, async () => {
    const back = await api.chatsUndoDelete(cid);
    expire(entry); // before the row can be put back
    put(back);
    // the draft was never saved, so it comes back from here; the messages are read again, because a reply was stopped
    if (v) { v.gone = false; v.loaded = false; v.meta = back; views.set(cid, v); }
    const { draft, attachments, messages, reading } = S.chat;
    if (moves === left && !draft && !attachments.length && !messages.length && !reading?.()) await open(cid);
  });
  offer(entry, undo_ms);
  if (wasOpen) start(false);
  const left = wasOpen ? moves : null; // the empty page in its place
  changed();
}
/** Runs an undo. The offer goes only when it worked, or can never work: of two deletions the later one may have to come first. */
async function once(entry, undo) {
  if (entry.busy) return;
  entry.busy = true;
  try { await undo(); expire(entry); }
  catch (e) { if (e.code === 'chat_not_found') expire(entry); throw e; }
  finally { entry.busy = false; changed(); }
}
function expire(entry) {
  clearTimeout(entry.timer);
  const at = undos.indexOf(entry);
  if (at >= 0) undos.splice(at, 1);
}
/** Shows an undo for as long as the backend can still do it, and not a moment longer. */
export function offer(entry, ms) {
  undos.push(entry);
  entry.timer = setTimeout(() => {
    expire(entry);
    changed();
  }, Math.max(0, ms - 300));
}

/* ---------- sending ---------- */

const encoder = new TextEncoder();
/** The first words of the first message. The person can change it. */
export function titleOf(text, files = []) {
  const line = text.split('\n').map((l) => l.replace(/^[\s#>*-]+/, '').trim()).find(Boolean) || files[0]?.name || '';
  const chars = [...line.split(/\s+/).join(' ')];
  return chars.length > 40 ? `${chars.slice(0, 40).join('').trimEnd()}…` : chars.join('');
}
/** A staged file as the backend takes it: one that a message has already by its name there, a new one by its bytes in base64, cut
 *  from the `data:` URL the composer read. */
const wire = (a) => (a.message != null && a.hash
  ? { message: a.message, hash: a.hash } : { name: a.name, mime: a.mime || '', data: a.url.slice(a.url.indexOf(',') + 1) });

/**
 * Sends a message. It is on the page at once. If the command fails, nothing was saved and nothing was sent: the message goes away
 * again and its words and files are back in the composer. `typed` is false for an example: nobody wrote it, so it does not
 * come back in front of what is there.
 */
export async function send(v, text, files = [], typed = true) {
  const undone = () => {
    if (!typed) return;
    v.draft = v.draft ? `${text}\n\n${v.draft}` : text;
    v.attachments = [...files, ...(v.attachments || [])];
  };
  if (v.loading) await ready(v);
  if (occupied(v) || v.gone) { undone(); changed(); return false; }
  const user = { role: 'user', content: text, done: true, _new: true, ...(files.length ? { attachments: files } : {}) };
  const parent = v.messages.at(-1)?.id ?? null;
  v.messages.push(user, answer());
  return ask(v, async () => {
    if (v.cid == null) {
      const c = await api.chatsCreate({ title: titleOf(text, files), target: { kind: 'local' }, temporary: v.temporary });
      if (unmade === v) unmade = blank();
      sent(v);
      Object.assign(v, { cid: c.id, meta: c, version: c.version, made: true });
      views.set(c.id, v);
      put(c);
    }
    return api.chatsSend({ id: v.cid, parent, version: v.version, content: text, files: files.map(wire) });
  }, { user, undone });
}

/** Where the question is that the reply at `i` answers. A reply that was continued has another one between. */
export const questionOf = (v, i) => { let q = i - 1; while (q >= 0 && v.messages[q].role !== 'user') q--; return q; };

/**
 * Has a question answered once more. The reply stays as another version, with everything that followed it; the page goes on from
 * the new one. `i` is the reply, the last one when it is not named.
 */
export async function again(v, i = v.messages.length - 1) {
  if (v.loading) await ready(v);
  const q = questionOf(v, i), question = v.messages[q], old = v.messages[q + 1];
  if (occupied(v) || !old?.done || question?.id == null) return false;
  if (i < v.messages.length - 1) v.hold = q + 1;
  const rest = v.messages.splice(q + 1);
  v.messages.push(answer());
  return ask(v, () => api.chatsRegenerate({ id: v.cid, parent: question.id, version: v.version }), {
    beside: old.siblings || [old.id],
    undone() { v.messages.push(...rest); },
  });
}

/** Goes on with the last reply. An engine that can takes up its last word; another one is sent `word`, which is then a message. */
export async function goOn(v, word) {
  if (v.loading) await ready(v);
  const last = v.messages.at(-1);
  if (occupied(v) || !last?.done || last.id == null) return false;
  v.messages.push(answer());
  return ask(v, () => api.chatsContinue({ id: v.cid, parent: last.id, version: v.version, content: word }), { word, undone() {} });
}

/* ---------- editing ---------- */

/** Opens a message of the person for editing, with its text and its files. */
export async function beginEdit(v, i) {
  if (v.loading) await ready(v);
  const m = v.messages[i];
  // a file that was sent a moment ago has no name in the store yet
  if (m.attachments?.some((a) => !a.hash) && !occupied(v)) await load(v);
  const files = (m.attachments || []).map((a) => ({ ...a, message: m.id }));
  v.editing = { id: m.id, draft: m.content, attachments: files, attachError: null };
  v.hold = i;
  changed();
}
export function endEdit(v) {
  if (!v.editing) return;
  v.editing.gone = true; // a file that is still read for it ends nowhere
  v.hold = Math.max(0, v.messages.findIndex((m) => m.id === v.editing.id));
  v.editing = null;
  changed();
}
/** Sends the edited text as another version of the message. What followed the old one stays with the old one. */
export async function sendEdit(v) {
  if (v.loading) await ready(v);
  const e = v.editing, i = v.messages.findIndex((m) => m.id === e?.id), old = v.messages[i];
  if (!old || occupied(v)) return false;
  const { draft: text, attachments: files } = e, parent = v.messages[i - 1]?.id ?? null;
  const user = { role: 'user', content: text, done: true, ...(files.length ? { attachments: files } : {}) };
  const rest = v.messages.splice(i);
  v.messages.push(user, answer());
  v.editing = null;
  v.hold = i;
  return ask(v, () => api.chatsEdit({ id: v.cid, parent, version: v.version, content: text, files: files.map(wire) }), {
    user, besideUser: old.siblings || [old.id],
    undone() { v.messages.push(...rest); v.editing = e; v.hold = i; },
  });
}

/* ---------- versions, branches, deleting ---------- */

/** Shows another version of a message, with what followed that one. */
export async function select(v, i, id) {
  if (v.loading) await ready(v);
  if (occupied(v)) return;
  try { const answer = await api.chatsSelect(v.cid, id); v.hold = i; await switched(v, answer); v.error = null; }
  catch (e) { v.error = coded(e); if (e.code === 'chat_not_found') await reread(v); }
  changed();
}

/** Lists a conversation that was just made and shows it, unless another one was chosen since `at`. Its id when it is shown. */
async function arrive(c, at) {
  put(c);
  changed();
  if (moves !== at) return null;
  await open(c.id);
  return isOpen(c.id) ? c.id : null;
}
/** A new conversation with everything up to this message. Its id when it is shown. */
export async function fork(v, i, title) {
  const at = moves;
  try { return await arrive(await api.chatsFork(v.cid, v.messages[i].id, title), at); }
  catch (e) { v.error = coded(e); changed(); return null; }
}

/** Deletes a message with everything under it, in every version. `text` words how many went. */
export async function removeMessage(v, i, text) {
  if (v.loading) await ready(v);
  const { cid } = v, { id } = v.messages[i];
  try {
    const gone = await api.chatsDeleteMessage(cid, id);
    const entry = { key: `m${gone.deletion}`, text: () => text(gone.messages) };
    entry.undo = () => once(entry, async () => {
      put(await api.chatsUndoDeleteMessage(cid, gone.deletion));
      const back = views.get(cid);
      if (back) { if (back.loading) await ready(back); back.hold = i; await load(back); }
    });
    offer(entry, gone.undo_ms);
    known(v, gone.version); // a reading that began before the delete is out of date
    v.hold = i;
    v.error = null;
    await load(v);
  } catch (e) { v.error = coded(e); if (e.code === 'chat_not_found') await reread(v); }
  changed();
}

/* ---------- files of a conversation ---------- */

/** Saves a conversation where the person picks. The path, or null when they changed their mind. */
export async function save(cid, format) {
  const { cancelled, path } = await api.chatsExport(cid, format);
  return cancelled ? null : path;
}
/** What happened to an import: `{ busy }` or `{ error }`. */
export const importing = { busy: false, error: null };
export async function bringIn() {
  if (importing.busy) return null;
  const at = moves;
  let shown = null;
  Object.assign(importing, { busy: true, error: null });
  changed();
  try {
    const { cancelled, conversation } = await api.chatsImport();
    if (!cancelled) shown = await arrive(conversation, at);
  } catch (e) { importing.error = coded(e); }
  importing.busy = false;
  changed();
  return shown;
}

const answer = () => ({ role: 'assistant', model: S.instance?.name || '', content: '', thinking: '', done: false, status: 'generating', _new: true });

/** Runs the command of a turn, with the messages it will make already on the page. */
async function ask(v, command, { user = null, beside = [], besideUser = [], word = null, undone }) {
  const reply = v.messages.at(-1);
  Object.assign(v, { sending: true, stopPending: false, error: null, stats: null, compactError: null });
  changed();
  try {
    const turn = await command();
    if (word != null && turn.user != null) {
      user = { role: 'user', content: word, done: true };
      v.messages.splice(v.messages.length - 1, 0, user);
    }
    if (user) Object.assign(user, { id: turn.user, siblings: [...besideUser, turn.user], parent: v.messages.at(-3)?.id ?? null });
    Object.assign(reply, { id: turn.reply, parent: turn.user ?? user?.id ?? v.messages.at(-2)?.id, siblings: [...beside, turn.reply], requestId: turn.request });
    Object.assign(v, { id: turn.request, version: known(v, turn.version), busy: true, made: false });
    live.add(v.cid);
    touch(v);
    return true;
  } catch (e) {
    v.messages.splice(v.messages.indexOf(reply), 1);
    if (user) v.messages.splice(v.messages.indexOf(user), 1);
    undone();
    v.error = coded(e);
    if (v.made) {
      // it was only made for this message, and an empty conversation in the list helps nobody
      const cid = v.cid;
      forget(cid);
      Object.assign(v, { cid: null, meta: null, version: 0, made: false, gone: false });
      void api.chatsDelete(cid).catch(() => {});
    } else if (e.code === 'chat_changed') await reread(v);
    if (v.cid == null) keep(v);
    return false;
  } finally {
    v.sending = false;
    catchUp(v);
    if (v.stopPending && v.busy) void api.chatCancel(v.id).catch(() => {});
    v.stopPending = false;
    changed();
  }
}
/** The page was behind. It reads the conversation again and says so; the person decides whether to send once more. */
async function reread(v) {
  const { error } = v;
  await load(v);
  v.error = error;
}

export function stop(v) {
  const id = v.compacting || (v.busy ? v.id : null);
  if (id) return void api.chatCancel(id).catch(() => {});
  if (v.sending) v.stopPending = true;
}

/** Has notes made that stand for everything before the last question. The progress comes as events. */
export async function compact(v) {
  if (v.loading) await ready(v);
  if (occupied(v) || !v.messages.length) return;
  Object.assign(v, { sending: true, stopPending: false, compactError: null, error: null, compact: {} });
  changed();
  try {
    const { request } = await api.chatsCompact({ id: v.cid, leaf: v.messages.at(-1).id, version: v.version, draft_bytes: encoder.encode(v.draft).length });
    v.compacting = request;
    live.add(v.cid);
  } catch (e) {
    v.compactError = coded(e);
    if (e.code === 'chat_changed') await load(v);
  }
  v.sending = false;
  catchUp(v);
  if (v.stopPending && v.compacting) void api.chatCancel(v.compacting).catch(() => {});
  v.stopPending = false;
  changed();
}

/** The bytes of a saved picture, for the page to draw. The CSP allows `data:` pictures and nothing else. */
export async function picture(v, a) {
  if (a.url || a.asked) return false;
  a.asked = true;
  const bytes = new Uint8Array(await api.chatsFile(v.cid, a.hash));
  let text = '';
  for (let i = 0; i < bytes.length; i += 0x8000) text += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  const ext = a.name.split('.').at(-1).toLowerCase();
  a.url = `data:${/^image\/[\w.+-]+$/.test(a.mime) ? a.mime : `image/${ext === 'jpg' ? 'jpeg' : ext}`};base64,${btoa(text)}`;
  return true;
}

/* ---------- events ---------- */

/** Applies what waited while an answer was out. */
function catchUp(v) {
  if (v.loading || v.sending) return;
  // one of them may find a gap and load again; the rest then waits for that
  while (!v.loading && v.early.length) { const [apply, p] = v.early.shift(); apply(v, p); }
}
function route(apply) {
  return (p) => {
    const v = views.get(p.conversation);
    if (!v) {
      // a conversation nobody looks at: only its mark in the list
      if (p.done !== false) live.delete(p.conversation); else if (live.has(p.conversation)) return; else live.add(p.conversation);
      return changed();
    }
    if (v.loading || v.sending) v.early.push([apply, p]);
    else apply(v, p);
  };
}

function onDelta(v, p) {
  if (p.id !== v.id) return;
  const m = v.messages.findLast((x) => x.id === p.reply);
  if (!m && p.done && v.busy) {
    // the reply is not on the page any more (it was deleted while it was written), but the conversation is free again
    ended(v, p);
  }
  if (!m || m.done) return;
  if (!p.done) {
    m.requestId = p.id;
    const stats = m.stats ||= {};
    if (stats.ttft_ms == null && Number.isFinite(p.elapsed_ms)) stats.ttft_ms = p.elapsed_ms;
    figures(stats, p);
    for (const [field, words, at] of [['thinking', p.thinking, p.at?.thinking], ['content', p.delta, p.at?.delta]]) {
      if (!words) continue;
      const have = m[field].length;
      if (at > have) return void load(v); // something between was missed
      if (at + words.length > have) m[field] += words.slice(have - at);
    }
    if (S.chat === v) notify('chat');
    return;
  }
  setStatus(m, p.status);
  m.finish_reason = p.finish_reason;
  m.requestId = p.id;
  m.stats = figures(m.stats || {}, p);
  v.busy = false;
  v.error = p.error || null;
  const question = m.refused ? refuse(v, m) : null;
  if (question && !v.draft && !v.attachments.length && !v.reading?.()) {
    // nothing of it left this PC: its words and files are back in the composer, unless something else was begun there
    v.draft = question.content;
    v.attachments = (question.attachments || []).map((a) => ({ ...a, message: question.id }));
  }
  if (p.save_error) { v.unsaved = { reply: p.reply, error: p.save_error }; changed(); return; }
  ended(v, p);
}
/** The end of a reply is saved: the conversation is free, and what is saved is read. */
function ended(v, p) {
  live.delete(v.cid);
  Object.assign(v, { unsaved: null, busy: false });
  known(v, p.version);
  touch(v);
  void load(v);
  changed();
}
function onCompact(v, p) {
  if (p.id !== v.compacting) return;
  if (!p.done) { v.compact = { pass: p.pass, part: p.part, parts: p.parts }; if (S.chat === v) changed(); return; }
  Object.assign(v, { compacting: null, compact: p.cancelled ? { stopped: true } : null, compactError: p.error || null });
  live.delete(v.cid);
  if (p.version != null) { known(v, p.version); void load(v); }
  changed();
}
chatEvents.delta = route(onDelta);
chatEvents.saved = route(ended);
chatEvents.compact = route(onCompact);
