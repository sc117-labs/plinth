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
import { toast, errParts } from '../../util.js';
import { ensure as ensurePi } from '../../pi-component.js';
import { size } from '../../chat-context.js';
import { S, notify, chatEvents } from '../../store.js';
import * as assistants from './assistants.js';
import { t } from '../../i18n.js';

const PAGE = 50;
/** Views that are kept only so that going back is instant. One with a draft or a running reply is always kept. */
const KEEP = 12;
/** How often a conversation is read before the page says that it cannot be brought up to date. */
const READS = 5;

/** A conversation that does not exist yet: it is made with its first message. */
export const blank = (temporary = false) => ({
  cid: null, meta: null, temporary, version: 0, messages: [], summary: null, draft: '', attachments: [], attachError: null, queue: [], pendingQueueTexts: null, settledTurn: null,
  busy: false, id: null, sending: false, compacting: null, endedCompaction: null, settledCompact: null, compact: null, unsaved: null, error: null, stats: null, early: [],
  loading: null, loaded: true, from: null, doing: null, editing: null, edits: new Map(),
  pick: null, pinned: null, began: null, choices: 0, choosing: null, want: null, launchError: null,
  settings: null, settingsError: null, configuring: null,
  tools: { search: false, mcp: [] }, toolsSaved: { search: false, mcp: [] }, grants: [], toolsSaving: 0,
  piContextFiles: [], piEvicted: [],
});

/** A tool choice as the page keeps it and compares it by value. */
const cloneTools = (tools) => ({ search: !!tools?.search, mcp: Array.isArray(tools?.mcp) ? [...tools.mcp] : [] });
const sameTools = (a, b) => !!a && !!b && !!a.search === !!b.search && JSON.stringify(a.mcp || []) === JSON.stringify(b.mcp || []);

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
export function changed() { news.any = true; notify('chat'); }
assistants.onChange(changed);
/** Tell chat.js how a turn or summary settled, so this view's queue is drained or restored. */
let settledHandler = () => {};
export const onSettled = (fn) => { settledHandler = fn; };
/** Called when a turn is asked to stop, before the backend cancel goes out: the page puts queued text back right away. */
let stopHandler = () => {};
export const onStop = (fn) => { stopHandler = fn; };
const coded = (e) => (e?.code ? { code: e.code, params: e.params || {}, next: e.next || [] } : { what: e?.message || String(e), why: '' });
/** Whether the backend would refuse another turn: it writes a reply or a summary, or has one that is not saved. */
const taken = (v) => !!(v.busy || v.sending || v.compacting || v.unsaved);
export const occupied = (v) => taken(v) || !!v.doing;
export const isOpen = (cid) => S.chat.cid != null && S.chat.cid === cid;

/* ---------- messages ---------- */

/** What the engine measured, from the figures saved with a reply or told with its last event. */
const FIGURES = ['ttft_ms', 'total_tokens', 'completion_tokens', 'prompt_tokens', 'last_total_tokens', 'last_prompt_tokens', 'prefill_tps', 'decode_tps', 'tokens', 'tok_s', 'elapsed_ms', 'vram_mb', 'reading_requests', 'reading_ms'];
function figures(into, from) {
  for (const key of FIGURES) {
    if (Number.isFinite(from?.[key]) && from[key] >= 0) into[key] = from[key];
    // A multi-round reply keeps the last-round keys even when that round had no figures, so a null is a mark, not missing.
    else if (key.startsWith('last_') && from && Object.hasOwn(from, key)) into[key] = null;
  }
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
  if (r.usage) m.stats = figures({}, r.usage);
  const before = m.attachments || [];
  if (r.files?.length) {
    // a file that was just sent is here already; what is saved only adds the name it is saved under
    m.attachments = r.files.map((f, i) => {
      const had = before.find((a) => a.hash === f.hash) || (before[i] && !before[i].hash && before[i].name === f.name ? before[i] : null);
      return Object.assign(had || { kind: isImage(f) ? 'image' : 'text' }, { name: f.name, size: f.size, mime: f.mime, hash: f.hash });
    });
  } else delete m.attachments;
  m.tools = Array.isArray(r.tools) ? r.tools.map((c) => ({ ...c })) : (m.tools || []);
  if (r.undo) m.undo = r.undo; else delete m.undo;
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
  // what the backend says is saved; while a choice is still being saved the optimistic choice stays on the page
  v.toolsSaved = cloneTools(answer.tools);
  if (!v.toolsSaving) v.tools = cloneTools(v.toolsSaved);
  v.grants = Array.isArray(answer.grants) ? answer.grants.map((g) => ({ server: g.server, tool: g.tool })) : [];
  v.piContextFiles = Array.isArray(answer.pi?.context_files) ? answer.pi.context_files.map(String) : [];
  v.piEvicted = Array.isArray(answer.pi?.evicted) ? answer.pi.evicted.map(String) : [];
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
  const cid = v.cid, wasBusy = v.busy, request = v.id, wasCompacting = v.compacting, beforeSummary = v.summary;
  v.loading = (async () => {
    try {
      let answer, tries = READS;
      // something was changed while it was read, a title for example; what is older than the page is never shown
      do answer = await api.chatsGet(cid); while (answer.conversation.version < v.version && --tries);
      if (!tries) throw Object.assign(new Error('stale'), { stale: true });
      show(v, answer);
      // A completed reply read while a turn was active settles the queue even if its terminal event never arrives.
      if (wasBusy && !v.busy) settleTurn(v, request, loadedOutcome(v));
      if (wasCompacting && !v.compacting) v.endedCompaction = wasCompacting;
      v.loaded = true;
      v.loadError = null;
    } catch (e) {
      v.loadError = e.stale ? { stale: true } : coded(e);
      if (e.code === 'chat_not_found' && !deleting.has(cid)) forget(cid);
    } finally {
      v.loading = null;
      catchUp(v);
      if (wasCompacting && v.endedCompaction === wasCompacting) {
        v.endedCompaction = null;
        settleCompact(v, wasCompacting, v.summary && JSON.stringify(v.summary) !== JSON.stringify(beforeSummary) ? 'compact-done' : 'compact-error');
      }
      if (S.chat === v) changed();
    }
  })();
  return v.loading;
}
/** Waits until nothing is being read. What changes the messages begins after it, or an older answer would take that away again. */
async function ready(v) { while (v.loading) await v.loading; }
/**
 * Everything that changes the messages of a conversation goes through here, one at a time, from the press to the end. Another one is
 * not taken meanwhile, and not kept for later: it was pressed on a page that is about to be a different one. With `wait` it is, for
 * what does not depend on the messages that are shown. Nothing begins on a page that could not be brought up to date.
 */
async function alone(v, run, wait = false) {
  if (wait) while (v.doing) await v.doing;
  if (v.doing) return false;
  let end;
  v.doing = new Promise((r) => { end = r; });
  // most of it is over before the buttons could be seen to change
  const slow = setTimeout(changed, 150);
  try {
    if (v.loading) await ready(v);
    if (v.choosing && !await v.choosing) return false; // it would go where it was not meant to go
    await v.configuring;
    // a tool choice that is still being saved must be saved before the next turn begins: the backend reads the saved
    // choice when the turn starts, and what the page shows is what must go out. A choice whose save failed is not sent:
    // the turn waits for the whole chain and starts only when the last save worked.
    let toolsOk = true;
    while (v.toolSave) {
      const pending = v.toolSave;
      toolsOk = await pending;
      if (v.toolSave === pending) break;
    }
    if (v.loadError && !wait && !v.gone) { await load(v); if (v.loadError) return false; }
    return await run(toolsOk);
  } finally {
    clearTimeout(slow);
    v.doing = null;
    end();
    changed();
  }
}
/** Where the page says that a conversation goes, and by which choice; null while it waits for a model or has no target. A choice is the same
 *  before and after it is saved. */
function goesTo(v) {
  const to = v.want ? null : v.pick || (v.cid == null ? v.pinned : v.meta?.target);
  return to ? JSON.stringify([v.choices, to.kind, to.key_ref ?? to.service_id ?? null, to.model]) : null;
}
/** Everything that sends something goes through here. A press goes where the page said at that moment, or nowhere: it can have to wait, and
 *  when the target is another one by then, whatever changed it, nothing is asked and the person presses once more. */
function asking(v, run) {
  const to = goesTo(v);
  // options that are not saved, or are being changed now, are on the page and not in what the backend would send
  return alone(v, (toolsOk) => (toolsOk && !v.toolSave && to != null && goesTo(v) === to && !taken(v) && !v.settingsError && !v.configuring ? run() : false));
}
const at = (v, id) => (id == null ? -1 : v.messages.findIndex((m) => m.id === id));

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
/** Whether something is written or attached that is not sent yet. */
export const begun = (v) => !!(v.draft || v.attachments?.length || v.queue?.length || v.reading?.());
/** Whether a new conversation keeps what it shows: something is in it, or an assistant, options or a model were chosen by hand. */
export const settled = (v) => !!(begun(v) || v.sending || v.pick || v.settings);
function sent(v) { const i = unsent.indexOf(v); if (i >= 0) unsent.splice(i, 1); }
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
  if (!begun(kept) && !kept.settings) kept.pick = null; // nothing is begun with that model
  S.chat = kept;
  moves++;
  changed();
}

const wanted = (v) => v === S.chat || occupied(v) || v.loading || v.draft || v.attachments?.length || v.queue?.length || v.editing || v.edits?.size || v.want || v.settings || v.reading?.();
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
    // a row has no options, so those that were read stay
    for (const c of items) { const v = views.get(c.id); if (!v?.meta || v.meta.version <= c.version) { if (v) v.meta = { settings: v.meta?.settings, ...c }; put(c); } else put(v.meta); }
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
  if (at(v, message) < 0) {
    await alone(v, async () => {
      if (at(v, message) >= 0) return;
      try { await switched(v, await api.chatsSelect(cid, message)); } catch (e) { v.error = coded(e); }
    }, true);
  }
  if (S.chat === v && at(v, message) >= 0) v.jump = message;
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

/** A choice as the backend takes it: for a model on this PC it is told only that, and looks itself which one runs. */
const told = ({ kind, key_ref, model }) => (kind === 'local' ? { kind } : { kind, key_ref, model });
/** The model that runs can change before the backend looks. Then the conversation has another one than was chosen, and nothing may be sent. */
function meant(pick, target) {
  if (pick.kind === 'local' && pick.model && target?.model !== pick.model) throw Object.assign(new Error('another model'), { code: 'chat_model_changed', params: { model: pick.model } });
}
const saving = new Set();
/** Keeps the promise of a command that tells the backend to use the model that runs: it looks which one that is when it gets there. */
function track(p) { saving.add(p); const done = () => saving.delete(p); p.then(done, done); return p; }
/** Waits until every conversation has what was chosen for it, or was refused it. */
export async function chosen() { while (saving.size) await Promise.allSettled(saving); }
export const isSaving = () => saving.size > 0;

/** Where this conversation goes from now on. Nothing is sent by it. The last choice counts, whichever is answered first. One that is not
 *  made yet is told with its first message. Resolves to whether the last choice was taken. */
export function choose(v, pick) {
  v.pick = pick;
  v.error = null;
  if (v.cid == null) { changed(); return true; }
  v.choosing ||= track((async () => {
    let taken = true;
    while (v.pick) {
      while (v.sending) await v.doing; // a turn that begins names the version, and this makes a new one
      const mine = v.pick;
      try { const now = await api.chatsSetTarget(v.cid, told(mine)); patch(v.cid, now); meant(mine, now.target); taken = true; } catch (e) { taken = false; if (v.pick === mine) v.error = coded(e); }
      if (v.pick === mine) v.pick = null;
    }
    v.choosing = null;
    changed();
    return taken;
  })());
  changed();
  return v.choosing;
}

/* ---------- options ---------- */

/** What goes along with the messages of a conversation: `{ system_prompt?, params, assistant? }`. What is not saved yet counts, for the page
 *  shows it. One without `params` is from before there were any, and the backend goes on with those of the settings. A new one begins with
 *  the assistant that is the default, and keeps that one from the first word on: another default is for others. */
export function settingsOf(v) {
  const own = v.settings || v.meta?.settings;
  if (own?.params) return own;
  if (v.cid == null && !own) {
    if (!settled(v)) v.began = null;
    const usual = assistants.usual(), began = v.began || (usual && assistants.templateOf(usual));
    if (settled(v)) v.began = began;
    if (began) return began;
  }
  const { max_tokens, thinking } = S.settings?.chat || {};
  return { ...own, params: { ...(max_tokens == null ? {} : { max_tokens }), ...(thinking == null ? {} : { thinking }) } };
}
/** A row of the list has no options, so until the conversation is read nobody knows which it has. */
export const unread = (v) => v.loaded === false;
/** These options are saved. The way back to others from before would take them back as well. */
function kept(v, settings) {
  for (const entry of undos.filter((u) => u.options === v)) expire(entry);
  v.kept = settings;
}
/** Gives a conversation other options, all of them at once. The last ones count. One that is not made yet is made with them. Resolves to
 *  whether they are saved; if not they stay in `v.settings`, and nothing is sent before they are saved or given up. */
export function configure(v, settings) {
  if (unread(v)) return Promise.resolve(false); // all of them are saved at once, and what is there is not known yet
  Object.assign(v, { settings, settingsError: null });
  if (v.cid == null) { kept(v, settings); changed(); return Promise.resolve(true); }
  v.configuring ||= (async () => {
    while (v.settings && !v.settingsError) {
      while (v.sending) await v.doing; // a turn that begins names the version, and this makes a new one
      const mine = v.settings;
      try {
        const { version } = await api.chatsSetSettings(v.cid, mine);
        if (v.settings === mine) v.settings = null;
        patch(v.cid, { version, settings: mine });
        kept(v, mine);
      } catch (e) { if (v.settings === mine) v.settingsError = coded(e); }
    }
    v.configuring = null;
    changed();
    return !v.settingsError;
  })();
  changed();
  return v.configuring;
}
/** Gives a conversation what an assistant has, all of it. A prompt that is in no assistant is not lost: it can be brought back, until the
 *  options are saved again. */
export async function assist(v, a) {
  const before = settingsOf(v), prompt = before.system_prompt?.trim();
  assistants.remember(a.id);
  const own = assistants.templateOf(a);
  // Choosing an assistant changes only the assistant's fields; the executor mode and workspace already chosen for this
  // conversation stay (and are not added to ordinary conversations that never had them).
  if (Object.hasOwn(before, 'mode')) own.mode = before.mode;
  if (Object.hasOwn(before, 'workspace')) own.workspace = before.workspace;
  const done = await configure(v, own);
  if (v.kept !== own || !prompt || assistants.lib.assistants.some((x) => x.system_prompt?.trim() === prompt)) return done;
  const entry = { key: `s${++swaps}`, options: v, text: () => t('chats.assistant_chosen', { name: assistants.nameOf(a) }), undo: () => once(entry, async () => { if (!v.gone && !await configure(v, before)) throw Object.assign(new Error(), v.settingsError); }) };
  offer(entry, 10_000);
  changed();
  return done;
}
let swaps = 0;
/** Goes back to the options that are saved. */
export function dropSettings(v) { Object.assign(v, { settings: null, settingsError: null }); changed(); }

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
    if (v) { v.gone = false; v.loaded = false; v.meta = back; known(v, back.version); views.set(cid, v); }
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
export async function send(v, text, files = [], typed = true, target = { kind: 'local' }, settings = settingsOf(v)) {
  const undone = () => {
    if (!typed) return;
    v.draft = v.draft ? `${text}\n\n${v.draft}` : text;
    v.attachments = [...(files.from || files), ...(v.attachments || [])]; // a document as it was chosen from
  };
  let went = false;
  const { pick } = v;
  if (v.cid == null) Object.assign(v, { pinned: target, began: settings }); // also when it comes back into the composer
  const done = await asking(v, () => {
    if (v.gone) return false;
    went = true;
    const parent = v.messages.at(-1)?.id ?? null;
    const user = { role: 'user', content: text, done: true, _new: true, ...(files.length ? { attachments: files } : {}) };
    v.messages.push(user, answer());
    return ask(v, async () => {
      if (v.cid == null) {
        // the choice that goes with the create request; a choice changed while it was out is saved before the first turn
        const createdWith = cloneTools(v.tools);
        const c = await track(api.chatsCreate({ title: titleOf(text, files.from || files), target: told(target), temporary: v.temporary, settings, tools: createdWith }));
        if (v.pick === pick) v.pick = null;
        if (v.settings === settings) v.settings = null;
        if (unmade === v) unmade = blank();
        sent(v);
        Object.assign(v, { cid: c.id, meta: { ...c, settings: c.settings && typeof c.settings === 'object' ? c.settings : settings }, version: c.version, made: true });
        v.toolsSaved = cloneTools(createdWith);
        views.set(c.id, v);
        put(c);
        meant(target, c.target);
        if (!sameTools(v.tools, createdWith)) {
          const wanted = cloneTools(v.tools);
          try {
            const res = await api.chatsSetTools({ id: c.id, tools: wanted });
            known(v, res.version);
            v.toolsSaved = res.tools ? cloneTools(res.tools) : wanted;
            if (sameTools(v.tools, wanted)) v.tools = cloneTools(v.toolsSaved);
          } catch (e) {
            // not saved: the first turn must not start with the choice the user turned off
            v.tools = cloneTools(v.toolsSaved);
            v.error = coded(e);
            throw e;
          }
        }
      }
      return api.chatsSend({ id: v.cid, parent, version: v.version, content: text, files: files.map(wire) });
    }, { user, undone });
  });
  if (!went) { undone(); changed(); }
  if (v.cid == null) v.pick ??= pick; else if (v.pick && !v.choosing) void choose(v, v.pick); // chosen while it was being made
  if (v.cid != null && v.settings && !v.configuring) void configure(v, v.settings); // and so were these
  return done;
}

/** Where the question is that the reply at `i` answers. A reply that was continued has another one between. */
export const questionOf = (v, i) => { let q = i - 1; while (q >= 0 && v.messages[q].role !== 'user') q--; return q; };

/** Has a question answered once more. The reply with the id `reply`, the last one when it is not named, stays as another version, with
 *  everything that followed it; the page goes on from the new one. */
export function again(v, reply = v.messages.at(-1)?.id) {
  return asking(v, () => {
    const q = questionOf(v, at(v, reply)), question = v.messages[q], old = v.messages[q + 1];
    if (!old?.done || question?.id == null) return false;
    if (reply !== v.messages.at(-1).id) v.hold = q + 1;
    const rest = v.messages.splice(q + 1);
    v.messages.push(answer());
    return ask(v, () => api.chatsRegenerate({ id: v.cid, parent: question.id, version: v.version }), { beside: old.siblings || [old.id], rest });
  });
}

/** Goes on with the last reply. An engine that can takes up its last word; another one is sent `word`, which is then a message. */
export function goOn(v, word) {
  const reply = v.messages.at(-1)?.id;
  return asking(v, () => {
    const last = v.messages.at(-1);
    if (!last?.done || last.id == null || last.id !== reply) return false;
    v.messages.push(answer());
    return ask(v, () => api.chatsContinue({ id: v.cid, parent: last.id, version: v.version, content: word }), { word });
  });
}

/* ---------- editing ---------- */

// `editing` is the message that is edited, with its text and its files. Changes to another one that were neither sent nor given up
// wait in `edits`, by the id of their message. Only the page has them.
const edited = (e) => e.draft !== e.was.draft || e.attachments.length !== e.was.files.length || e.attachments.some((a, i) => a !== e.was.files[i]) || !!e.reading?.();
/** Leaves the editor. What was changed in it is kept for the next time. */
function putAside(v) {
  const e = v.editing;
  v.editing = null;
  if (!e) return;
  if (edited(e)) v.edits.set(e.id, e); else e.gone = true;
}
export const hasEdit = (v, id) => !!v.edits?.has(id);

/** Opens a message of the person for editing, as it is or as it was left. */
export function beginEdit(v, id) {
  return alone(v, async () => {
    if (v.editing?.id === id || at(v, id) < 0) return;
    // a file that was sent a moment ago has no name in the store yet
    if (!v.edits.has(id) && v.messages[at(v, id)].attachments?.some((a) => !a.hash) && !taken(v)) await load(v);
    const i = at(v, id), m = v.messages[i];
    if (!m) return;
    putAside(v);
    const files = (m.attachments || []).map((a) => ({ ...a, message: id }));
    v.editing = v.edits.get(id) || { id, draft: m.content, attachments: files, attachError: null, was: { draft: m.content, files } };
    v.edits.delete(id);
    v.hold = i;
  });
}
/** Gives an edit up. */
export function endEdit(v) {
  if (!v.editing) return;
  v.editing.gone = true; // a file that is still read for it ends nowhere
  v.hold = Math.max(0, at(v, v.editing.id));
  v.editing = null;
  changed();
}
/** Sends the edited text as another version of the message. What followed the old one stays with the old one. */
export function sendEdit(v, files = v.editing?.attachments) {
  const e = v.editing;
  return asking(v, () => {
    const i = at(v, e?.id), old = v.messages[i];
    if (!old || v.editing !== e) return false;
    const { draft: text } = e, parent = v.messages[i - 1]?.id ?? null;
    const user = { role: 'user', content: text, done: true, ...(files.length ? { attachments: files } : {}) };
    const rest = v.messages.splice(i);
    v.messages.push(user, answer());
    v.editing = null;
    v.hold = i;
    return ask(v, () => api.chatsEdit({ id: v.cid, parent, version: v.version, content: text, files: files.map(wire) }), {
      user, besideUser: old.siblings || [old.id], rest,
      undone() { putAside(v); v.editing = e; v.hold = i; },
    });
  });
}

/* ---------- tools (web search for now) ---------- */

/** Selects a conversation's tools. For a conversation that is not made yet the choice goes with `chats_create`; for an
 *  existing one it is saved at once. On failure the choice goes back and `v.error` says why. */
export async function setTools(v, tools) {
  const next = cloneTools(tools);
  if (sameTools(v.tools, next)) return true;
  v.error = null;
  // Turning search off while a reply is running stops that reply first, while the page still shows search on: the
  // active turn holds the tool definitions from its start, and a remembered call could otherwise pass the backend's
  // re-read before this choice is saved and run without asking. The stop leaves no call to dispatch, and the page
  // shows off only after the stop has gone out.
  if (v.cid != null && !next.search && v.busy) {
    const request = v.id;
    changed();
    if (request) { try { await api.chatCancel(request); } catch { /* it may have ended meanwhile */ } }
  }
  v.tools = next;
  changed();
  if (v.cid == null) { v.toolsSaved = cloneTools(next); return true; }
  v.toolsSaving = (v.toolsSaving || 0) + 1;
  // Saves are chained in order, and turn-starting actions (`alone`) wait for the chain: sending right after a toggle
  // must not start a turn with the choice the backend saved before it.
  const prev = v.toolSave || Promise.resolve();
  const mine = (async () => {
    await prev;
    try {
      const res = await api.chatsSetTools({ id: v.cid, tools: next });
      known(v, res.version);
      const saved = res.tools ? cloneTools(res.tools) : cloneTools(next);
      v.toolsSaved = saved;
      if (sameTools(v.tools, next)) v.tools = cloneTools(saved);
      return true;
    } catch (e) {
      // show what is really saved: the last choice the backend confirmed, also after several failed toggles in a row
      v.error = coded(e);
      if (sameTools(v.tools, next)) v.tools = cloneTools(v.toolsSaved);
      return false;
    } finally {
      v.toolsSaving = Math.max(0, (v.toolsSaving || 1) - 1);
      changed();
    }
  })();
  v.toolSave = mine;
  try {
    return await mine;
  } finally {
    if (v.toolSave === mine) v.toolSave = null;
  }
}

/** Records an allowance the backend just saved (same shape as `chats_get.grants`). */
export function noteGrant(cid, server, tool) {
  const v = views.get(cid) || (S.chat.cid === cid ? S.chat : null);
  if (!v) return;
  v.grants ||= [];
  if (!v.grants.some((g) => g.server === server && g.tool === tool)) v.grants.push({ server, tool });
  changed();
}

/** Drops one allowance or all of a conversation's (the backend has already forgotten them). */
export function dropGrants(cid, server = null, tool = null) {
  const v = views.get(cid) || (S.chat.cid === cid ? S.chat : null);
  if (!v) return;
  v.grants = server == null ? [] : (v.grants || []).filter((g) => !(g.server === server && g.tool === tool));
  changed();
}

/* ---------- versions, branches, deleting ---------- */

/** Shows the version `id` in place of the message `from`, with what followed it. */
export function select(v, from, id) {
  return alone(v, async () => {
    const i = at(v, from);
    if (i < 0 || taken(v)) return;
    try { const answer = await api.chatsSelect(v.cid, id); v.hold = i; await switched(v, answer); v.error = null; }
    catch (e) { v.error = coded(e); if (e.code === 'chat_not_found') await reread(v); }
  });
}

/** Lists a conversation that was just made and shows it, unless another one was chosen since `from`. Its id when it is shown. */
async function arrive(c, from) {
  put(c);
  changed();
  if (moves !== from) return null;
  await open(c.id);
  return isOpen(c.id) ? c.id : null;
}
/** A new conversation with everything up to this message. Its id when it is shown. It goes where this one goes, so none is made while this
 *  one waits for a model, and who chooses something here before the copy has come stays here. */
export async function fork(v, id, title) {
  const from = moves;
  await v.choosing;
  await v.configuring;
  if (v.want) return null;
  const { choices } = v;
  try { const c = await api.chatsFork(v.cid, id, title); return await arrive(c, v.choices === choices ? from : null); }
  catch (e) { v.error = coded(e); changed(); return null; }
}

/** Deletes a message with everything under it, in every version. `text` words how many went. */
export function removeMessage(v, id, text) {
  return alone(v, async () => {
    const { cid } = v, i = at(v, id);
    if (i < 0) return;
    try {
      const gone = await api.chatsDeleteMessage(cid, id);
      const entry = { key: `m${gone.deletion}`, text: () => text(gone.messages) };
      const undo = async () => { const c = await api.chatsUndoDeleteMessage(cid, gone.deletion); put(c); return c.version; };
      entry.undo = () => once(entry, () => {
        const back = views.get(cid);
        return back ? alone(back, async () => { known(back, await undo()); back.hold = i; await load(back); }, true) : undo();
      });
      offer(entry, gone.undo_ms);
      known(v, gone.version); // a reading that began before the delete is out of date
      v.hold = i;
      v.error = null;
      await load(v);
    } catch (e) { v.error = coded(e); if (e.code === 'chat_not_found') await reread(v); }
  });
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
  const from = moves;
  let shown = null;
  Object.assign(importing, { busy: true, error: null });
  changed();
  try {
    const { cancelled, conversation } = await api.chatsImport();
    if (!cancelled) shown = await arrive(conversation, from);
  } catch (e) { importing.error = coded(e); }
  importing.busy = false;
  changed();
  return shown;
}

const answer = () => ({ role: 'assistant', model: S.instance?.name || '', content: '', thinking: '', done: false, status: 'generating', _new: true });

/** Runs the command of a turn, with the messages it will make already on the page. */
async function ask(v, command, { user = null, beside = [], besideUser = [], word = null, rest = [], undone = () => {} }) {
  const reply = v.messages.at(-1), before = v.messages.at(user ? -3 : -2)?.id ?? null;
  // a reading that came between may have put other messages in the place of these
  const here = () => v.messages.includes(reply) && (!user || v.messages.includes(user));
  let lost = false;
  Object.assign(v, { sending: true, stopPending: false, error: null, stats: null, compactError: null });
  changed();
  try {
    const turn = await command();
    lost = !here();
    if (word != null && turn.user != null) {
      user = { role: 'user', content: word, done: true };
      if (!lost) v.messages.splice(v.messages.indexOf(reply), 0, user);
    }
    if (user) Object.assign(user, { id: turn.user, siblings: [...besideUser, turn.user], parent: before });
    Object.assign(reply, { id: turn.reply, parent: turn.user ?? before, siblings: [...beside, turn.reply], requestId: turn.request });
    Object.assign(v, { id: turn.request, version: known(v, turn.version), busy: true, made: false });
    live.add(v.cid);
    touch(v);
    return true;
  } catch (e) {
    if (e.code === 'pi_unavailable') void ensurePi(true);
    if (here()) v.messages = [...v.messages.filter((m) => m !== reply && m !== user), ...rest]; else lost = v.cid != null && !v.made;
    v.error = coded(e);
    settledHandler(v, 'failed');
    undone();
    if (v.made) {
      // it was only made for this message, and an empty conversation in the list helps nobody
      const cid = v.cid;
      forget(cid);
      Object.assign(v, { began: v.settings || v.meta?.settings, settings: null, cid: null, meta: null, version: 0, made: false, gone: false });
      void api.chatsDelete(cid).catch(() => {});
    } else if (e.code === 'chat_changed') { lost = false; await reread(v); }
    if (v.cid == null) keep(v);
    return false;
  } finally {
    v.sending = false;
    // the events of the turn wait for that reading
    if (lost) void reread(v); else catchUp(v);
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
  if (v.compacting || v.busy || v.sending) stopHandler(v);
  const id = v.compacting || (v.busy ? v.id : null);
  if (id) return void api.chatCancel(id).catch(() => {});
  if (v.sending) v.stopPending = true;
}

/** Has notes made that stand for everything before the last question. The progress comes as events. */
export function compact(v) {
  return asking(v, async () => {
    if (!v.messages.length) return;
    Object.assign(v, { sending: true, stopPending: false, compactError: null, error: null, compact: {} });
    changed();
    try {
      const { request } = await api.chatsCompact({ id: v.cid, leaf: v.messages.at(-1).id, version: v.version, draft_tokens: Math.ceil(size(v.draft) / 3) });
      v.compacting = request;
      live.add(v.cid);
    } catch (e) {
      v.compactError = coded(e);
      settledHandler(v, 'compact-error');
      if (e.code === 'chat_changed') await load(v);
    }
    v.sending = false;
    catchUp(v);
    if (v.stopPending && v.compacting) void api.chatCancel(v.compacting).catch(() => {});
    v.stopPending = false;
  });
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

function ending(p) {
  if (p.save_error) return 'unsaved';
  if (p.error) return 'failed';
  return ['done', 'stopped', 'failed', 'refused', 'interrupted'].includes(p.status) ? p.status : 'failed';
}
function loadedOutcome(v) {
  if (v.unsaved) return 'unsaved';
  const m = v.messages.at(-1);
  if (m?.role !== 'assistant' || m.done === false) return 'failed';
  if (m.failed) return 'failed';
  if (m.cancelled) return 'stopped';
  if (m.refused) return 'refused';
  if (m.interrupted) return 'interrupted';
  return m.status === 'done' ? 'done' : 'failed';
}
function settleTurn(v, request, outcome) {
  const key = request != null ? request : `load:${outcome}:${v.version ?? 0}`;
  if (v.settledTurn === key) return;
  v.settledTurn = key;
  settledHandler(v, outcome);
}
function settleCompact(v, request, outcome) {
  const key = request != null ? request : `compact:${outcome}:${v.version ?? 0}`;
  if (v.settledCompact === key) return;
  v.settledCompact = key;
  settledHandler(v, outcome);
}
function onDelta(v, p) {
  if (p.id !== v.id) return;
  const m = v.messages.findLast((x) => x.id === p.reply);
  if (!m && p.done && v.busy) {
    // the reply is not on the page any more (it was deleted while it was written), but the conversation is free again
    const outcome = ending(p);
    ended(v, p);
    settleTurn(v, p.id, outcome === 'done' ? 'interrupted' : outcome);
  }
  if (!m || m.done) {
    if (p.done) settleTurn(v, p.id, ending(p));
    return;
  }
  if (!p.done) {
    m.requestId = p.id;
    if (p.reading) { m.reading = p.reading; if (S.chat === v) changed(); return; } // a document is read; the reply has not begun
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
  delete m.reading;
  m.finish_reason = p.finish_reason;
  m.requestId = p.id;
  m.stats = figures({}, p); // what was counted on the way does not stand in for what is not known at the end
  v.busy = false;
  v.error = p.error || null;
  if (p.error?.code === 'pi_unavailable') void ensurePi(true);
  const outcome = ending(p);
  if (outcome !== 'done') settleTurn(v, p.id, outcome);
  const question = m.refused ? refuse(v, m) : null;
  if (question && !v.draft && !v.attachments.length && !v.reading?.()) {
    // nothing of it left this PC: its words and files are back in the composer, unless something else was begun there
    v.draft = question.content;
    v.attachments = (question.attachments || []).map((a) => ({ ...a, message: question.id }));
  }
  if (p.save_error) { v.unsaved = { reply: p.reply, error: p.save_error }; changed(); return; }
  ended(v, p);
  if (outcome === 'done') settleTurn(v, p.id, 'done');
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
function onTool(v, p) {
  if (p.id !== v.id) return;
  const m = v.messages.findLast((x) => x.id === p.reply);
  if (!m) return;
  const list = m.tools || (m.tools = []);
  const at = list.findIndex((c) => c.seq === p.call.seq);
  if (at >= 0) list[at] = p.call; else { list.push(p.call); list.sort((a, b) => a.seq - b.seq); }
  changed();
}
/** `chat://tool`: a call of the turn that is being written changed. A conversation nobody looks at gets its mark in the
 *  list; coming back to it reads the whole state with `chats_get`. */
function toolRoute(p) {
  const v = views.get(p.conversation);
  if (!v) { live.add(p.conversation); return changed(); }
  if (v.loading || v.sending) v.early.push([onTool, p]);
  else onTool(v, p);
}
function onCompact(v, p) {
  const replay = p.done && v.endedCompaction === p.id;
  if (p.id !== v.compacting && !replay) return;
  if (!p.done) { v.compact = { pass: p.pass, part: p.part, parts: p.parts }; if (S.chat === v) changed(); return; }
  if (replay) v.endedCompaction = null;
  Object.assign(v, { compacting: null, compact: p.cancelled ? { stopped: true } : null, compactError: p.error || null });
  live.delete(v.cid);
  if (p.version != null) { known(v, p.version); void load(v); }
  settleCompact(v, p.id, p.cancelled ? 'compact-stopped' : p.error ? 'compact-error' : 'compact-done');
  changed();
}
function onPiContext(v, p) {
  if (p.conversation !== v.cid) return;
  v.piContextFiles = Array.isArray(p.files) ? p.files.map(String) : [];
  if (S.chat === v) changed();
}
function piContextRoute(p) {
  const v = views.get(p.conversation);
  if (!v) return;
  if (v.loading || v.sending) v.early.push([onPiContext, p]);
  else onPiContext(v, p);
}
function onPiEvicted(v, p) {
  if (p.conversation !== v.cid) return;
  const add = Array.isArray(p.files) ? p.files.map(String) : [];
  v.piEvicted = [...new Set([...(v.piEvicted || []), ...add])];
  if (S.chat === v) changed();
}
function piEvictedRoute(p) {
  const v = views.get(p.conversation);
  if (!v) return;
  if (v.loading || v.sending) v.early.push([onPiEvicted, p]);
  else onPiEvicted(v, p);
}
chatEvents.delta = route(onDelta);
chatEvents.saved = route(ended);
chatEvents.compact = route(onCompact);
chatEvents.tool = toolRoute;
chatEvents.piContext = piContextRoute;
chatEvents.piEvicted = piEvictedRoute;

/** Undoes the file changes Pi made in one reply; the backend refuses conflicts and lists the files. */
export async function undoPiChanges(v, reply) {
  if (!v || v.cid == null) return null;
  let res;
  try {
    res = await api.chatsUndoPiChanges({ id: v.cid, reply });
  } catch (e) {
    toast(errParts(e).what, 'error');
    return null;
  }
  const count = (res?.restored?.length || 0) + (res?.deleted?.length || 0);
  if (res?.ok) toast(t('chats.undo_ok', { count }));
  else if (res?.reason === 'conflict') toast(t('chats.undo_conflict_toast', { files: (res.conflicts || []).join(', ') }), 'error');
  else if (res?.reason === 'busy') toast(t('chats.undo_busy'), 'info');
  else if (res?.reason === 'unavailable' || res?.reason === 'evicted') toast(t('chats.undo_unavailable_toast'), 'error');
  else if (res?.reason === 'already_undone' || res?.reason === 'nothing') toast(t('chats.undo_nothing'));
  else toast(t('chats.undo_failed'), 'error');
  await load(v);
  return res;
}
