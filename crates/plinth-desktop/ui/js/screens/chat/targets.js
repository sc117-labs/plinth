// Where a conversation goes: the model that runs on this PC, one that has to be started first, or the saved cloud service. No
// markup in here; picker.js draws the choice and ../chat.js says why something cannot be sent.
//
// What a person picked last always counts. A start takes a while and cannot be interrupted, so another model that is picked
// meanwhile waits for its turn, and a conversation that was given something else in the meantime is left alone.
import { api, byokChanges } from '../../api.js';
import { S, running, subscribe } from '../../store.js';
import { t } from '../../i18n.js';
import { libraryIdentity, quantOf } from '../../modelidentity.js';
import { mainEntries, startFile } from '../assets.js';
import { settled, settingsOf, choose, changed, chosen, isSaving } from './chats.js';
import * as assistants from './assistants.js';

/* ---------- the cloud service ---------- */

/** The saved service, without its key: the page never has that. `state` is `unknown`, `none`, `ready`, `failed`, or `unsupported`
 *  on a system that has no safe place for a key. `models` is what the service listed when it was asked. */
export const service = { state: 'unknown', ref: null, host: '', model: '', open: false, models: null, listing: false, listError: null };
/** `host[:port]`, spelled as the backend does it. */
function hostOf(url) { try { return new URL(url).host; } catch { return ''; } }

let asked = 0;
/** Takes what is saved: the public part of it, null when there is none, or why it cannot be had. Another reference is another service, also
 *  when it has the same address. */
function take(p, error = null) {
  const next = error ? { state: error.raw === 'byok_unavailable' ? 'unsupported' : 'failed' }
    : p ? { state: 'ready', ref: p.keyRef, host: hostOf(p.baseUrl), model: p.model, open: /^http:/i.test(p.baseUrl) } : { state: 'none' };
  const other = (next.ref ?? null) !== service.ref;
  if (other) { listing++; service.listing = false; }
  Object.assign(service, { ref: null, host: '', model: '', open: false }, next, other ? { models: null, listError: null } : {});
  changed();
}
export async function readService() {
  const mine = ++asked;
  let p = null, error = null;
  try { p = await api.byok(); } catch (e) { error = e; }
  if (mine === asked) take(p, error);
}
export function ensureService() { if (!asked) void readService(); }

/** The conversation whose form is open, and how often something had been chosen for it by then. */
let form = null;
/** Who began a save: its result is for that conversation, whatever is open when it comes. */
const from = new WeakMap();
byokChanges.addEventListener('change', (e) => {
  if (e.begins) { if (form) from.set(e.op, form); return; }
  if (!e.op || e.failed || (e.profile && !e.profile.keyRef)) { void readService(); return; }
  asked++; // a reading that is on its way is older than this
  take(e.profile);
  const by = from.get(e.op);
  if (e.profile && by && !by.v.gone && by.v.choices === by.choices) void pickService(by.v);
});
/** The form was opened from a conversation. What is saved in it is given to that one, when there was no service yet or it is with this one;
 *  a conversation that is with a model of this PC, or waits for one, stays with it. */
export function addFor(v, dialog) {
  const mine = form = service.state === 'none' || (!v.want && targetOf(v)?.kind === 'service') ? { v, choices: v.choices } : null;
  dialog?.addEventListener('close', () => { if (form === mine) form = null; }, { once: true });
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
const servicePick = (model) => ({ kind: 'service', key_ref: service.ref, model: model || service.model, host: service.host });

/** The model an assistant is meant for, as a choice; null when it has none, or one of a service that is not the saved one. */
function pickFor(model) {
  if (model?.kind === 'local') return { kind: 'local', model: model.model, instance_alias: runningId() === model.model ? S.instance.alias : null };
  return model?.kind === 'service' && service.state === 'ready' && service.host === model.host ? servicePick(model.model) : null;
}
/** Lets a conversation use the model of an assistant that was chosen for it. Nothing is started by it: a new conversation then says that the
 *  model does not run, with the button. One that exists keeps what it has when the model does not run, for the backend takes only that. False when
 *  another model than this one stays. */
export function useModel(v, model) {
  const pick = pickFor(model), now = targetOf(v);
  if (!pick || (v.cid != null && pick.kind === 'local' && pick.model !== runningId())) return now?.kind === model.kind && now.model === model.model && now.host === model.host;
  forgetWant(v);
  v.choices++;
  return choose(v, pick);
}
/** What a new conversation begins with: the model of its assistant, which is the default one until something is chosen, or the kind that
 *  was picked last, by hand, in any conversation. */
function usual(v) {
  const own = pickFor(modelOf(v));
  if (own) return own;
  const last = S.settings?.chat_target;
  if (last?.kind !== 'service' || !['ready', 'unknown'].includes(service.state)) return localPick();
  // before the service is read, the draft of somebody quick is for the one that was chosen
  if (service.state === 'unknown') return last;
  return servicePick(last.key_ref === service.ref ? last.model : null);
}
const modelOf = (v) => assistants.find(settingsOf(v).assistant?.id)?.model;
/** Whether what it begins with can be known by now; before that nothing is fixed. */
const known = (v) => assistants.lib.state !== 'unknown' && !(service.state === 'unknown' && modelOf(v)?.kind === 'service');
/**
 * Where a conversation that is not made yet goes: what was chosen for it, or else the usual. With the first word or file the usual target is
 * fixed for it, so what is chosen in another conversation or saved in the settings later does not send this draft somewhere else. An
 * emptied one follows again. When no model ran, only "on this PC" is fixed.
 */
export function pickOf(v) {
  if (!settled(v)) v.pinned = null;
  const pick = v.pick || v.pinned || usual(v);
  if (settled(v) && known(v)) v.pinned = pick;
  return pick.kind === 'local' && pick.model == null ? localPick() : pick;
}

/** Fixes the model that is shown, before somebody chooses an assistant that may have none of its own. */
export function hold(v) { if (v.cid == null && known(v)) v.pinned = pickOf(v); }

/** `{ kind, model, host }` as the page shows it, or null when nothing is chosen. */
export function targetOf(v) {
  if (v.cid != null && !v.pick) return v.meta?.target ?? null;
  const pick = pickOf(v);
  if (pick.kind === 'local') return pick;
  return { kind: 'service', model: pick.model, host: pick.host || '', service_id: pick.key_ref };
}
/** Whether it can be sent there now. Only for the page: the backend checks the same before it sends. */
export function fits(target) {
  if (target?.kind === 'service') return service.state === 'ready' && target.service_id === service.ref && target.host === service.host;
  return running() && target?.kind === 'local' && (target.instance_alias ?? S.instance.alias) === S.instance.alias && target.model === runningId();
}

/** Remembers what was picked by hand, for the next new conversation. */
function remember(pick) {
  S.settings = { ...S.settings, chat_target: pick };
  api.setSettings({ chat_target: pick }).catch(() => {});
}
function pick(v, target) {
  forgetWant(v);
  v.choices++;
  remember(target.kind === 'local' ? { kind: 'local' } : target);
  return choose(v, target);
}
export const pickRunning = (v) => pick(v, localPick());
export const pickService = (v, model) => (service.state === 'ready' ? pick(v, servicePick(model)) : undefined);

/* ---------- models on this PC ---------- */

/** Kinds of models that cannot answer in a chat: embeddings, speech, draft heads, text diffusion, encoders. The same as in
 *  plinth-hub/src/compat.rs; tools/test-chat-targets.mjs compares them. */
export const NO_CHAT = new Set([
  'bert', 'modern-bert', 'nomic-bert', 'nomic-bert-moe', 'neo-bert', 'jina-bert-v2', 'jina-bert-v3', 'eurobert', 'gemma-embedding',
  'gemma-embedding2', 'llama-embed', 't5encoder', 'wavtokenizer-dec', 'qwen3tts', 'pockettts', 'moshi', 'zonos3', 'kokoro',
  'tiny-voca', 'eagle3', 'dflash', 'gemma4-assistant', 't5', 'clip', 'dream', 'llada', 'llada-moe', 'rnd1',
]);
/** The models that are here and can chat, one for each file that can be started: `{ key, name, quant, size, row, file }`. */
export function downloaded() {
  return S.library.flatMap((row) => {
    const { name } = libraryIdentity(row, S.cards.get(row.repo)?.name || '');
    return mainEntries(row).filter((e) => !NO_CHAT.has(String(e.file.gguf_arch || '').toLowerCase()))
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
  v.choices++;
  remember({ kind: 'local' });
  v.want = model;
  waiting.add(v);
  // the conversations that wait for one that will not be started any more are told: they still have what they had before
  if (launch.next && launch.next.key !== model.key) for (const w of [...waiting]) if (w !== v && w.want.key === launch.next.key) giveUp(w, new Error(t('assets.changed')));
  launch.next = launch.now?.key === model.key ? null : model;
  step();
}
function giveUp(v, error) {
  v.launchError = { model: v.want, error };
  v.want = null;
  waiting.delete(v);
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
    if (!isRunning(model)) { // the event may still be on its way
      const known = S.instance, { instance } = await api.status();
      if (instance && S.instance === known) S.instance = instance;
    }
  } catch (e) { error = e; }
  launch.now = null;
  arrive();
  for (const v of [...waiting]) {
    if (v.want.key !== model.key || launch.next?.key === model.key) continue;
    giveUp(v, error || { code: 'start_failed', params: {} });
  }
  step();
}
/** Gives the conversations that waited for the model that runs now what they waited for. A person started it for them, so it does not matter
 *  that what they had, the cloud service say, can still be used. */
function arrive() {
  for (const v of [...waiting]) {
    if (!isRunning(v.want)) continue;
    v.want = null;
    waiting.delete(v);
    void choose(v, localPick());
  }
}
