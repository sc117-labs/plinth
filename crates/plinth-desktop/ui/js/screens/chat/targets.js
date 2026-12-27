// Where a conversation goes: the model that runs on this PC, one that has to be started first, or the saved cloud service. No
// markup in here; picker.js draws the choice and ../chat.js says why something cannot be sent.
//
// What a person picked last always counts. A start takes a while and cannot be interrupted, so another model that is picked
// meanwhile waits for its turn, and a conversation that was given something else in the meantime is left alone.
import { api, byokChanges } from '../../api.js';
import { S, running, subscribe } from '../../store.js';
import { libraryIdentity, quantOf } from '../../modelidentity.js';
import { mainEntries, startFile } from '../assets.js';
import { choose, changed, chosen, isSaving } from './chats.js';

/* ---------- the cloud service ---------- */

/** The saved service, without its key: the page never has that. `state` is `unknown`, `none`, `ready`, `failed`, or `unsupported`
 *  on a system that has no safe place for a key. `models` is what the service listed when it was asked. */
export const service = { state: 'unknown', ref: null, host: '', model: '', open: false, models: null, listing: false, listError: null };
/** `host[:port]`, spelled as the backend does it. */
function hostOf(url) { try { return new URL(url).host; } catch { return ''; } }

let asked = 0, answered = 0;
/** Reads what is saved. Another reference is another service, also when it has the same address. */
export async function readService() {
  const mine = ++asked;
  let next;
  try {
    const p = await api.byok();
    next = p ? { state: 'ready', ref: p.keyRef, host: hostOf(p.baseUrl), model: p.model, open: /^http:/i.test(p.baseUrl) } : { state: 'none' };
  } catch (e) { next = { state: e.raw === 'byok_unavailable' ? 'unsupported' : 'failed' }; }
  if (mine !== asked) return;
  answered = mine;
  const other = (next.ref ?? null) !== service.ref;
  if (other) { listing++; service.listing = false; }
  Object.assign(service, { ref: null, host: '', model: '', open: false }, next, other ? { models: null, listError: null } : {});
  const v = form?.v;
  // the form saved a service, or removed it: that is done. Anything else leaves the form as it is, or is the last of one that is closed
  if (form && ((other && next.state !== 'failed') || form.closed)) form = null;
  if (v && other && next.state === 'ready') pickService(v);
  changed();
}
export function ensureService() { if (!asked) void readService(); }

/** The form that a conversation has opened: `{ v, closed }`. What it saves is given to that conversation, when it has no service yet or is
 *  with this one; a conversation that is with a model of this PC stays with it. The form closes before what it saved has been read, so a
 *  reading that is on its way then decides, and with none on its way there is nothing to come. */
let form = null;
byokChanges.addEventListener('change', () => void readService());
export function addFor(v, dialog) {
  const mine = form = service.state === 'none' || targetOf(v)?.kind === 'service' ? { v, closed: false } : null;
  dialog?.addEventListener('close', () => {
    if (form !== mine || !mine) return;
    if (answered === asked) form = null; else mine.closed = true;
  }, { once: true });
}

let listing = 0;
/** Asks the service for its models. Only on a click: it is a request to the service. What comes back counts only for the service that was
 *  asked, and while the conversation it was asked from is still open. */
export async function listModels(v) {
  if (service.listing || service.state !== 'ready') return;
  const { ref } = service, mine = ++listing;
  Object.assign(service, { listing: true, listError: null });
  changed();
  let models = null, error = null;
  try { models = (await api.chatsModels(ref)).data.map((m) => m.id); } catch (e) { error = e; }
  if (mine !== listing) return; // the service is another one by now
  service.listing = false;
  if (S.chat === v) Object.assign(service, error ? { listError: error } : { models });
  if (error?.code === 'chat_service_changed') void readService();
  changed();
}

/* ---------- where a conversation goes ---------- */

const runningId = () => (running() ? S.instance.library_id || `${S.instance.repo}/${S.instance.file}` : null);
/** The model that runs, by name: a choice stays the choice of this model also when another one runs later. */
const localPick = () => ({ kind: 'local', model: runningId(), instance_alias: S.instance?.alias });
const servicePick = (model) => ({ kind: 'service', key_ref: service.ref, model: model || service.model });

/** What a new conversation begins with: the kind that was picked last, by hand, in any conversation. */
function usual() {
  const last = S.settings?.chat_target;
  if (last?.kind !== 'service' || !['ready', 'unknown'].includes(service.state)) return localPick();
  return servicePick(last.key_ref === service.ref ? last.model : null);
}
/** What the command that makes a conversation is told. */
export const pickOf = (v) => v.pick || usual();

/** `{ kind, model, host }` as the page shows it, or null when nothing is chosen. */
export function targetOf(v) {
  if (v.cid != null && !v.pick) return v.meta?.target ?? null;
  const pick = pickOf(v);
  if (pick.kind === 'local') return pick;
  return { kind: 'service', model: pick.model, host: service.host, service_id: pick.key_ref };
}
/** Whether it can be sent there now. Only for the page: the backend checks the same before it sends. */
export function fits(target) {
  if (target?.kind === 'service') return service.state === 'ready' && target.service_id === service.ref && target.host === service.host;
  return running() && target?.kind === 'local' && target.instance_alias === S.instance.alias && target.model === runningId();
}

/** Remembers what was picked by hand, for the next new conversation. */
function remember(pick) {
  S.settings = { ...S.settings, chat_target: pick };
  api.setSettings({ chat_target: pick }).catch(() => {});
}
function pick(v, target) {
  forgetWant(v);
  form = null;
  remember(target.kind === 'local' ? { kind: 'local' } : target);
  return choose(v, target);
}
export const pickRunning = (v) => pick(v, localPick());
export const pickService = (v, model) => (service.state === 'ready' ? pick(v, servicePick(model)) : undefined);

/* ---------- models on this PC ---------- */

/** Files of these kinds turn text into numbers and cannot answer. */
const NO_CHAT = /bert|^t5encoder$|^clip$|^mtmd$/i;
/** The models that are here and can chat, one for each file that can be started: `{ key, name, quant, size, row, file }`. */
export function downloaded() {
  return S.library.flatMap((row) => {
    const { name } = libraryIdentity(row, S.cards.get(row.repo)?.name || '');
    return mainEntries(row).filter((e) => !NO_CHAT.test(e.file.gguf_arch || ''))
      .map((e) => ({ key: e.file.id || `${row.id}/${e.file.name}`, name, quant: quantOf(e.file.name) || '', size: e.size, row, file: e.file }));
  });
}
export const isRunning = (m) => running() && (S.instance.library_id ? S.instance.library_id === m.key : S.instance.repo === m.row.repo && S.instance.file === m.file.name);
/** The model a conversation was with, if it is still here. */
export const onDisk = (target) => (target?.kind === 'local' ? downloaded().find((m) => m.key === target.model || `${m.row.repo}/${m.file.name}` === target.model) : null) || null;

/* ---------- starting ---------- */

/** `now` is being started for a conversation, `next` waits for it. */
export const launch = { now: null, next: null };
const waiting = new Set(); // the views with `want`

function forgetWant(v) {
  v.want = v.launchError = null;
  waiting.delete(v);
  if (launch.next && ![...waiting].some((w) => w.want.key === launch.next.key)) launch.next = null;
}
/** Starts a model for a conversation, and lets the conversation use it when it runs. */
export function start(v, model) {
  forgetWant(v);
  form = null;
  remember({ kind: 'local' });
  v.want = model;
  waiting.add(v);
  // the conversations that wait for one that will not be started any more
  if (launch.next && launch.next.key !== model.key) for (const w of [...waiting]) if (w !== v && w.want.key === launch.next.key) { w.want = null; waiting.delete(w); }
  launch.next = launch.now?.key === model.key ? null : model;
  step();
}
let held = false;
/** Goes on when the instance has settled. The next model waits until the conversations have what they were given: for the backend that is
 *  "the model that runs", and this start would change which one it is. Everything is looked at again after the wait. */
function step() {
  arrive();
  if (launch.next && isSaving()) {
    if (!held) { held = true; void chosen().then(() => { held = false; step(); }); }
  } else if (!launch.now && launch.next && !['starting', 'stopping'].includes(S.instance?.state)) {
    const model = launch.next;
    launch.next = null;
    if (!isRunning(model)) void run(model);
  }
  changed();
}
let refused = null;
subscribe((what) => {
  if (what === 'instance' && (waiting.size || launch.next)) step();
  // the chat page is told of neither: what the library holds, and how far a start is
  if (what === 'library' || (what === 'mstate' && (launch.now || S.instance?.state === 'starting'))) changed();
  // the service is not what the page thinks it is: it was changed elsewhere
  const error = S.chat.error || S.chat.compactError;
  if (error && error !== refused && ['chat_service_changed', 'chat_service_missing', 'chat_service_unreadable'].includes(error.code)) { refused = error; void readService(); }
});
async function run(model) {
  launch.now = model;
  let error = null;
  try {
    await startFile(model.row, model.file, chosen);
    if (!isRunning(model)) S.instance = (await api.status()).instance ?? S.instance; // the event may still be on its way
  } catch (e) { error = e; }
  launch.now = null;
  arrive();
  for (const v of [...waiting]) {
    if (v.want.key !== model.key || launch.next?.key === model.key) continue;
    v.want = null;
    waiting.delete(v);
    v.launchError = { model, error: error || { code: 'start_failed', params: {} } };
  }
  step();
}
/** Gives the conversations that waited for the model that runs now what they waited for. */
function arrive() {
  for (const v of [...waiting]) {
    if (!isRunning(v.want)) continue;
    v.want = null;
    waiting.delete(v);
    if (v.cid == null || !fits(v.meta?.target)) void choose(v, localPick());
  }
}
