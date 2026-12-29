// Where a conversation goes: the panel behind the name of the model, starting a model from it, the cloud service, what a new
// conversation begins with, and what stands above the composer when nothing can be sent.
//
// The real chat page on mini-dom.mjs with the backend of fake-chats.mjs. Looks, the keyboard and a narrow window:
// tools/proof-chat-targets.mjs. Run: node --test tools/test-chat-targets.mjs
import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import { beforeEach, test } from 'node:test';
import { chatPage, gate, MODEL, ui } from './chat-harness.mjs';

const h = await chatPage();
const { S, chat, chats, fake, commands, $, settle, act } = h;
const targets = await h.load('screens/chat/targets.js');
const { api: bridge } = await h.load('api.js');

const row = (repo, file, arch = 'qwen3') => ({ id: `${repo}@main`, repo, name: repo.split('/')[1], source: 'download', path: 'D:/m', size_gb: 5, files: [{ name: file, size_gb: 5, id: `${repo}/main/${file}`, kind: 'model', gguf_arch: arch }] });
const LIBRARY = [row('org/Alpha-9B', 'alpha-Q4_K_M.gguf'), row('org/Beta-27B', 'beta-Q5_K_M.gguf'), row('org/Gamma-4B', 'gamma-Q8_0.gguf'), row('org/embed', 'embed.gguf', 'nomic-bert')];
const RUNS = (i) => ({ ...MODEL, name: LIBRARY[i].name, repo: LIBRARY[i].repo, file: LIBRARY[i].files[0].name, library_id: LIBRARY[i].files[0].id, alias: LIBRARY[i].name, engine: 'llama_cpp' });
const TARGET = (i) => ({ kind: 'local', model: LIBRARY[i].files[0].id, instance_alias: LIBRARY[i].name });
const SERVICE = { baseUrl: 'https://api.example.com/v1', model: 'gpt-5-mini', keyRef: 'ref-a' };
const CLOUD = { kind: 'service', service_id: 'ref-a', model: 'gpt-5-mini', instance_alias: null, host: 'api.example.com' };

/** What `instance_switch` was told, and what ends the start that is going on. */
let starts = [];
const runs = (i) => { S.instance = RUNS(i); fake.emit('instance://state', RUNS(i)); };
commands.settings_set = ({ patch }) => { saved = { ...saved, ...patch }; return structuredClone(saved); };
commands.instance_status = () => ({ instance: S.instance });
commands.instance_switch = (req) => {
  const g = gate(), i = LIBRARY.findIndex((l) => l.repo === req.repo);
  fake.emit('instance://state', { ...RUNS(i), state: 'starting' });
  starts.push({ i, req, answer: () => g.open(), runs: () => { runs(i); g.open(); }, fails: (code) => { fake.emit('instance://state', { ...RUNS(i), state: 'error' }); g.open(JSON.stringify({ code, params: {} })); } });
  return g.wait.then((error) => { if (error) throw error; return null; });
};
let saved = {};

beforeEach(async () => {
  fake.reset();
  starts = [];
  saved = {};
  Object.assign(S, { library: structuredClone(LIBRARY), libraryIndexing: false, settings: {}, instance: RUNS(0), run: null, current: null });
  await targets.readService();
  chats.start();
  await settle();
});
const service = async (s = SERVICE, error = null) => { fake.service = s && { ...s }; fake.serviceError = error; await targets.readService(); h.flush(); };
const open = async (target) => h.open([['q', 'a']], { target });
const panel = async () => { chat.actions['chat-models']($('#chat-model')); await settle(); return $('#chat-models'); };
const pick = async (action, find = () => true) => act(action, (await panel()).querySelectorAll(`[data-action="${action}"]`).find(find));
/** The same without waiting for what it starts. */
const tap = async (action) => { void pick(action); await settle(); };
const starting = (i) => pick('chat-start', (b) => b.dataset.key === LIBRARY[i].files[0].id);
const why = () => $('#chat-why')?.textContent ?? null;
const buttons = () => $('#chat-why').querySelectorAll('button').map((b) => b.textContent);
const press = (text) => { const b = $('#chat-why').querySelectorAll('button').find((x) => x.textContent === text); assert.ok(b, `${text} in ${buttons()}`); return act(b.dataset.action, b); };
const cloudLine = () => $('#chat-part-cloud').textContent.trim();
const name = () => $('#chat-model').textContent;
const targetsSet = () => h.calls('chats_set_target').map((r) => r.target);

/* ---------- the panel ---------- */

test('the panel lists what runs, what is on this PC and can chat, and the service, as text', async () => {
  S.library[1].name = '<img src=x>';
  S.instance.name = '<b>Alpha</b>';
  await service({ ...SERVICE, model: '<i>gpt</i>' });
  await open(TARGET(0));
  const p = await panel(), names = p.querySelectorAll('.chat-model-name').map((n) => n.textContent);
  assert.deepEqual(names, ['<b>Alpha</b>', '<img src=x>', 'Gamma-4B', '<i>gpt</i>']);
  assert.equal(p.querySelector('img, b, i'), null);
  assert.equal(names.includes('embed'), false, 'a model that cannot answer is not offered');
  assert.deepEqual(p.querySelectorAll('[aria-pressed="true"]').map((b) => b.dataset.action), ['chat-pick-running']);
  assert.equal(p.querySelector('[data-action="chat-start"] .chat-model-do').textContent, 'Start, and stop <b>Alpha</b>', 'who is stopped is said before the press');
  assert.ok(p.textContent.includes('api.example.com'));
  assert.equal(p.querySelector('#chat-model-find'), null, 'few models need no search');
  assert.equal(h.calls('chats_models').length, 0, 'the service is asked for its models only on a click');
});

test('what the hub knows to be no chat model is not offered as one', async () => {
  const hub = (f) => readFileSync(new URL(`../../plinth-hub/${f}`, import.meta.url), 'utf8'), source = hub('src/compat.rs');
  const lists = [...source.matchAll(/const \w+_ARCHS: &\[&str\] = &\[([\s\S]*?)\];/g)].flatMap(([, list]) => [...list.matchAll(/"([^"]+)"/g)].map(([, n]) => n));
  const known = [...lists, ...JSON.parse(hub('data/llama-archs.json')).traits.diffusion].filter((n) => n !== '(unknown)');
  assert.ok(known.length > 10);
  assert.deepEqual([...targets.NO_CHAT].sort(), [...new Set(known)].sort());
  S.library = [...known.map((arch, i) => row(`org/No-${i}`, `no-${i}.gguf`, arch)), row('org/Yes', 'yes.gguf', 'llama'), row('org/Native', 'native.strata', null)];
  assert.deepEqual(targets.downloaded().map((m) => m.file.name), ['yes.gguf', 'native.strata']);
});

test('many models can be searched, and so can a long list of the service', async () => {
  S.library = Array.from({ length: 12 }, (_, i) => row(`org/Model-${i}`, `m${i}.gguf`));
  fake.serviceModels = Array.from({ length: 300 }, (_, i) => `family-${i}`);
  await service();
  await open(TARGET(0));
  const p = await panel(), shown = (action) => p.querySelectorAll(`[data-action="${action}"]`).length;
  assert.equal(shown('chat-start'), 12);
  $('#chat-model-find').value = 'model-11';
  chat.onInput({ target: $('#chat-model-find') });
  assert.equal(shown('chat-start'), 1);
  await act('chat-models-list', p.querySelector('[data-action="chat-models-list"]'));
  assert.deepEqual(h.calls('chats_models'), [{ key_ref: 'ref-a' }]);
  assert.equal(shown('chat-pick-service'), 101);
  assert.ok(p.textContent.includes('200 more'));
  $('#chat-model-name').value = 'family-29';
  chat.onInput({ target: $('#chat-model-name') });
  assert.equal(shown('chat-pick-service'), 12, 'family-29 and family-290 to 299, beside the chosen one');
  await act('chat-pick-service', p.querySelector('[data-model="family-299"]'));
  assert.deepEqual(targetsSet(), [{ kind: 'service', key_ref: 'ref-a', model: 'family-299' }]);
});

test('a list that cannot be had says why, and a name can still be typed', async () => {
  await service();
  await open(TARGET(0));
  const p = await panel();
  fake.fail.chats_models = { code: 'chat_service_key', params: { host: 'api.example.com', said: 'Incorrect <key>' } };
  await act('chat-models-list', p.querySelector('[data-action="chat-models-list"]'));
  assert.match(p.querySelector('[role="alert"]').textContent, /did not accept the key.*Incorrect <key>/);
  $('#chat-model-name').value = ' my/model:1 ';
  await act('chat-model-use');
  assert.deepEqual(targetsSet(), [{ kind: 'service', key_ref: 'ref-a', model: 'my/model:1' }]);
  assert.equal(name(), 'my/model:1');
});

test('a list that comes back for another service or another conversation is dropped', async () => {
  await service();
  const other = await open(TARGET(0));
  await open(TARGET(0));
  const ask = async () => {
    const p = await panel(), g = gate();
    fake.hold.chats_models = g.wait;
    void act('chat-models-list', p.querySelector('[data-action="chat-models-list"]'));
    await settle();
    return g;
  };
  fake.serviceModels = ['old-model'];
  // saved again meanwhile: the backend says so, and the page reads what is saved now
  let g = await ask();
  fake.service = { ...SERVICE, keyRef: 'ref-b', baseUrl: 'https://new.example.com/v1' };
  g.open();
  await settle();
  assert.equal(targets.service.host, 'new.example.com');
  assert.equal(targets.service.models, null);
  assert.equal(targets.service.listing, false);
  // the page knew it first
  g = await ask();
  fake.chats_models = () => { delete fake.chats_models; return { data: [{ id: 'of-the-old-one' }] }; };
  await service({ ...SERVICE, keyRef: 'ref-c' });
  g.open();
  await settle();
  assert.equal(targets.service.models, null);
  // somebody went on to another conversation
  g = await ask();
  await chats.open(other.id);
  g.open();
  await settle();
  assert.equal(targets.service.models, null);
  g = await ask();
  g.open();
  await settle();
  assert.deepEqual(targets.service.models, ['old-model']);
});

/* ---------- switching ---------- */

test('another target sends nothing and keeps the draft and the files, there and back', async () => {
  await service();
  const c = await open(TARGET(0));
  h.type('half a question');
  S.chat.attachments = [{ kind: 'text', name: 'notes.txt', size: 1, mime: 'text/plain', url: 'data:text/plain;base64,YQ==' }];
  chat.render();
  assert.match($('#chat-space').textContent, /4096/, 'the room of a model on this PC');
  await pick('chat-pick-service');
  assert.equal(name(), 'gpt-5-mini');
  assert.match(cloudLine(), /api\.example\.com/);
  assert.equal($('#chat-space').textContent.includes('4096'), false);
  assert.equal(why(), null);
  await pick('chat-pick-running');
  assert.equal(cloudLine(), '');
  assert.equal(name(), 'Alpha-9B');
  await pick('chat-pick-service');
  assert.deepEqual(targetsSet().map((x) => x.kind), ['service', 'local', 'service']);
  assert.deepEqual([$('#chat-in').value, S.chat.attachments.length], ['half a question', 1]);
  assert.equal(h.calls('chats_send').length, 0);
  await act('chat-send');
  assert.equal(h.calls('chats_send').length, 1);
  assert.equal(c.target.kind, 'service');
});

test('of two choices the last one counts, also when it is answered first, and a message waits for it', async () => {
  await service();
  const c = await open(TARGET(0));
  const g = gate();
  fake.hold.chats_set_target = g.wait;
  await tap('chat-pick-service');
  await tap('chat-pick-running');
  await tap('chat-pick-service');
  h.type('to the service');
  void act('chat-send');
  await settle();
  assert.equal(h.calls('chats_send').length, 0);
  g.open();
  await settle();
  assert.equal(c.target.kind, 'service');
  assert.equal(h.calls('chats_send').length, 1);
  assert.equal(S.chat.version, c.version);
});

test('a choice that is refused sends nothing to where the conversation went before', async () => {
  await service();
  await open(TARGET(0));
  const g = gate();
  fake.hold.chats_set_target = g.wait;
  fake.fail.chats_set_target = 'chat_store_disk_full';
  await tap('chat-pick-service');
  h.type('only for the service');
  void act('chat-send');
  await settle();
  g.open();
  await settle();
  assert.equal(h.calls('chats_send').length, 0);
  assert.equal($('#chat-in').value, 'only for the service');
  assert.match($('#chat-part-notes').textContent, /disk is full/);
  assert.equal(name(), 'Alpha-9B');
});

/* ---------- starting a model ---------- */

test('a downloaded model is started once, and the conversation goes to it when it runs', async () => {
  const c = await open(TARGET(0));
  h.type('meanwhile');
  await starting(1);
  assert.deepEqual(starts.map((s) => [s.req.repo, s.req.file, s.req.library_id]), [['org/Beta-27B', 'beta-Q5_K_M.gguf', 'org/Beta-27B/main/beta-Q5_K_M.gguf']]);
  assert.match(name(), /Starting Beta-27B/);
  assert.match(why(), /Starting Beta-27B… You can write your message meanwhile/);
  const { notify } = await h.load('store.js');
  S.mon.model = { state: 'loading', loading_progress: 0.4, loading_stage: 'loading_weights' };
  notify('mstate');
  assert.match(why(), /40/);
  const p = await panel();
  assert.match(p.textContent, /Starting Beta-27B.*40/);
  assert.deepEqual(p.querySelectorAll('[data-action="chat-start"] .chat-model-do').map((n) => n.textContent), ['Start, and stop Beta-27B', 'Starting…', 'Start, and stop Beta-27B'], 'it is said that the one that starts now is stopped again');
  // a model that the library finds while the panel is open
  S.library.push(row('org/Delta-1B', 'delta.gguf'));
  notify('library');
  assert.ok(p.textContent.includes('Delta-1B'));
  S.mon.model = null;
  await act('chat-send');
  assert.equal(h.calls('chats_send').length, 0);
  starts[0].runs();
  await settle();
  assert.equal(why(), null);
  assert.equal(c.target.model, TARGET(1).model);
  assert.equal($('#chat-in').value, 'meanwhile');
  assert.equal(starts.length, 1);
});

test('who goes on to another conversation while a model starts stays there, and the first one still gets it', async () => {
  const other = await open(TARGET(0)), c = await open(TARGET(0));
  await starting(1);
  await chats.open(other.id);
  await settle();
  starts[0].runs();
  await settle();
  assert.equal(S.chat.cid, other.id);
  assert.equal(c.target.model, TARGET(1).model);
  assert.equal(other.target.model, TARGET(0).model);
  assert.match(why(), /uses Alpha-9B, which is not the model running now/);
});

test('what is chosen while a model starts is not taken back when it runs', async () => {
  await service();
  const c = await open(TARGET(0));
  await starting(1);
  await pick('chat-pick-service');
  assert.equal(why(), null, 'the service needs no model on this PC');
  starts[0].runs();
  await settle();
  assert.equal(c.target.kind, 'service');
  assert.deepEqual(targetsSet().map((x) => x.kind), ['service']);
});

test('a conversation with the service goes to a model of this PC that is started for it, and nothing goes to the service from then on', async () => {
  await service();
  const c = await open(CLOUD), send = async () => { h.type('only for this PC'); await act('chat-send'); };
  await send();
  fake.end(c.id, 'failed', { error: { code: 'chat_service_limit', params: { host: 'api.example.com', said: '' } } });
  await settle();
  fake.calls = [];
  await starting(1);
  assert.equal(cloudLine(), '');
  // every way to ask while it starts, also with a button from before
  const [question, reply] = [...c.messages.values()].slice(-2), old = { dataset: { id: String(reply.id) }, classList: $('#chat-send').classList, addEventListener() {} };
  await send();
  for (const action of ['chat-retry', 'chats-regenerate', 'chats-continue', 'chat-compact']) await act(action, old);
  await act('chats-edit', { ...old, dataset: { id: String(question.id) }, closest: () => null });
  await act('chats-edit-send');
  await act('chats-edit-cancel');
  await chat.send('an example', [], false);
  const asked = () => fake.calls.filter(([cmd]) => /^chats_(send|edit|regenerate|continue|compact)$/.test(cmd)).map(([cmd]) => cmd);
  assert.deepEqual(asked(), [], 'nothing is asked while it starts');
  starts[0].runs();
  await settle();
  assert.deepEqual(c.target, TARGET(1));
  assert.deepEqual([why(), cloudLine()], [null, '']);
  assert.equal($('#chat-in').value, 'only for this PC');
  await act('chat-send');
  assert.deepEqual(asked(), ['chats_send']);
  assert.equal(c.target.kind, 'local');
});

test('the same for one that is not sent yet', async () => {
  await service();
  chats.start();
  await pick('chat-pick-service');
  h.type('only for this PC');
  await starting(1);
  await act('chat-send');
  assert.equal(h.calls('chats_create').length, 0);
  starts[0].runs();
  await settle();
  await act('chat-send');
  assert.deepEqual(h.calls('chats_create').map((r) => r.target), [{ kind: 'local' }]);
});

test('a conversation with the service stays with it when the model does not start, and says that it did not', async () => {
  await service();
  const c = await open(CLOUD);
  await starting(1);
  starts[0].fails('start_out_of_memory');
  await settle();
  assert.deepEqual(c.target, CLOUD);
  assert.match(why(), /Beta-27B did not start/);
  assert.ok(cloudLine().includes('api.example.com'), 'and where it goes is said again');
});

test('of the service and a model of this PC the one that was chosen last counts, also when it was the service again', async () => {
  await service();
  const c = await open(CLOUD);
  await starting(1);
  await pick('chat-pick-service');
  starts[0].runs();
  await settle();
  assert.deepEqual(c.target, CLOUD);
  // and the service that is chosen just before a start does not come after it
  const save = gate();
  await pick('chat-pick-running');
  fake.hold.chats_set_target = save.wait;
  await tap('chat-pick-service');
  await starting(2);
  save.open();
  await settle();
  starts[1].runs();
  await settle();
  assert.deepEqual(c.target, TARGET(2));
});

test('a service that is saved again while a model starts does not take the conversation back', async () => {
  await service();
  const c = await open(CLOUD);
  await starting(1);
  targets.addFor(S.chat, { addEventListener() {} });
  await bridge.saveByok({ baseUrl: SERVICE.baseUrl, model: 'gpt-5', apiKey: 'k', previousRef: SERVICE.keyRef });
  await settle();
  starts[0].runs();
  await settle();
  assert.deepEqual(c.target, TARGET(1));
});

test('a model that another conversation takes the place of is not dropped without a word', async () => {
  await service();
  const c = await open(CLOUD), other = await open(TARGET(0));
  await starting(1);
  await chats.open(c.id);
  await settle();
  await starting(0);
  await chats.open(other.id);
  await settle();
  await starting(2);
  await chats.open(c.id);
  await settle();
  assert.match(why(), /Alpha-9B did not start/);
  assert.ok(buttons().includes('Try again'));
  assert.deepEqual(c.target, CLOUD);
  for (const i of [0, 1]) { starts[i].runs(); await settle(); }
  assert.deepEqual([starts.map((x) => x.i), c.target, other.target], [[1, 2], CLOUD, TARGET(2)]);
});

test('no copy is made while a model starts, for it would go to where the conversation went before', async () => {
  await service();
  const c = await open(CLOUD), id = String([...c.messages.values()].at(-1).id), old = { dataset: { id }, classList: $('#chat-send').classList, addEventListener() {} };
  const item = async () => { await act('chats-message-menu', $(`[data-action="chats-message-menu"][data-id="${id}"]`)); const found = $('#chat-menu').querySelector('[data-action="chats-fork"]') || $(`.msg-actions [data-action="chats-fork"]`); return found; };
  assert.equal((await item()).disabled, false);
  await starting(1);
  assert.equal((await item()).disabled, true);
  await act('chats-fork', old);
  assert.equal(h.calls('chats_fork').length, 0, 'also not with a button from before');
  assert.equal(S.chat.cid, c.id);
  starts[0].runs();
  await settle();
  assert.equal((await item()).disabled, false);
  await act('chats-fork', old);
  assert.notEqual(S.chat.cid, c.id);
  assert.deepEqual(fake.conversations.get(S.chat.cid).target, TARGET(1));
});

test('who starts a model before a copy has come stays in the conversation it was started for', async () => {
  await service();
  const c = await open(CLOUD), g = gate();
  fake.hold.chats_fork = g.wait;
  void act('chats-fork', { dataset: { id: String([...c.messages.values()].at(-1).id) } });
  await settle();
  await starting(1);
  g.open();
  await settle();
  assert.equal(S.chat.cid, c.id);
  assert.match(why(), /Starting Beta-27B/);
  starts[0].runs();
  await settle();
  assert.deepEqual(c.target, TARGET(1));
});

/** The five that send something. Each is pressed in a conversation of two questions, and can be pressed again. */
const PICTURE = { kind: 'image', name: 'a.png', size: 3, mime: 'image/png', url: 'data:image/png;base64,YWFh' };
const PRESSES = {
  chats_send: () => act('chat-send'), chats_regenerate: () => chats.again(S.chat), chats_continue: () => chats.goOn(S.chat, 'Continue'),
  chats_edit: () => chats.sendEdit(S.chat), chats_compact: () => chats.compact(S.chat),
};
const asked = () => fake.calls.filter(([cmd]) => Object.hasOwn(PRESSES, cmd)).map(([cmd]) => cmd);
async function readyFor(cmd, target) {
  runs(0);
  starts = [];
  const c = await h.open([['q', 'a'], ['q2', 'a2']], { target });
  if (cmd === 'chats_send') { h.type('mine'); S.chat.attachments = [PICTURE]; }
  if (cmd === 'chats_edit') { await chats.beginEdit(S.chat, [...c.messages.values()][2].id); Object.assign(S.chat.editing, { draft: 'changed', attachments: [PICTURE] }); }
  fake.calls = [];
  return c;
}
function untouched(cmd) {
  assert.deepEqual([asked(), S.chat.messages.length], [[], 4], cmd);
  if (cmd === 'chats_send') assert.deepEqual([$('#chat-in').value, S.chat.attachments.map((a) => a.name)], ['mine', ['a.png']]);
  if (cmd === 'chats_edit') assert.deepEqual([S.chat.editing.draft, S.chat.editing.attachments.map((a) => a.name)], ['changed', ['a.png']]);
}
/** Presses while the conversation is read again, does `meanwhile`, and lets the reading end. */
async function waiting(cmd, meanwhile) {
  const g = gate();
  fake.hold.chats_get = g.wait;
  void chats.load(S.chat);
  void PRESSES[cmd]();
  await settle();
  await meanwhile();
  await settle();
  g.open();
  await settle();
}

test('a press goes where the page said at that moment or nowhere: another target while it waits stops it, and the next press goes there', async () => {
  await service();
  const ways = [[TARGET(0), CLOUD, () => pick('chat-pick-service')], [CLOUD, TARGET(0), () => pick('chat-pick-running')]];
  for (const cmd of Object.keys(PRESSES)) for (const [from, to, choose] of ways) {
    const c = await readyFor(cmd, from);
    await waiting(cmd, choose);
    untouched(cmd);
    assert.deepEqual(c.target, to, cmd);
    await PRESSES[cmd]();
    assert.deepEqual([asked(), c.target], [[cmd], to], cmd);
  }
});

test('a model that is started while a press waits stops it as well', async () => {
  await service();
  for (const cmd of Object.keys(PRESSES)) {
    const c = await readyFor(cmd, CLOUD);
    await waiting(cmd, () => starting(1));
    untouched(cmd);
    await PRESSES[cmd]();
    untouched(cmd);
    starts[0].runs();
    await settle();
    untouched(cmd);
    await PRESSES[cmd]();
    assert.deepEqual([asked(), c.target], [[cmd], TARGET(1)], cmd);
  }
});

test('so does a target that was changed elsewhere and comes with the reading', async () => {
  await service();
  for (const cmd of Object.keys(PRESSES)) {
    const c = await readyFor(cmd, TARGET(0));
    await waiting(cmd, () => { c.target = CLOUD; c.version++; });
    untouched(cmd);
    assert.ok(cloudLine().includes('api.example.com'), 'now the page says it');
    await PRESSES[cmd]();
    assert.deepEqual(asked(), [cmd]);
  }
});

test('a choice from before the press that is still being saved is no change: it is asked once, there', async () => {
  await service();
  for (const cmd of Object.keys(PRESSES)) for (const [from, to, action] of [[TARGET(0), CLOUD, 'chat-pick-service'], [CLOUD, TARGET(0), 'chat-pick-running']]) {
    const c = await readyFor(cmd, from), g = gate();
    fake.hold.chats_set_target = g.wait;
    await tap(action);
    void PRESSES[cmd]();
    await settle();
    assert.deepEqual(asked(), [], cmd);
    g.open();
    await settle();
    assert.deepEqual([asked(), c.target], [[cmd], to], cmd);
  }
});

test('another model that is chosen while one starts comes after it; of several the last', async () => {
  const c = await open(TARGET(0));
  await starting(1);
  await starting(0);
  await starting(2);
  assert.equal(starts.length, 1, 'a start cannot be interrupted');
  assert.match(why(), /Gamma-4B starts as soon as Beta-27B has finished starting/);
  starts[0].runs();
  await settle();
  assert.deepEqual(starts.map((s) => s.i), [1, 2]);
  assert.equal(c.target.model, TARGET(0).model, 'the one in between was not wanted any more');
  starts[1].runs();
  await settle();
  assert.equal(c.target.model, TARGET(2).model);
  assert.equal(why(), null);
});

test('the next model waits until what the conversations were given is saved', async () => {
  for (const fails of [false, true]) {
    const other = await open(TARGET(0)), c = await open(TARGET(0));
    starts = [];
    await starting(1);
    await chats.open(other.id);
    await settle();
    await starting(2);
    const g = gate(), before = c.version;
    fake.hold.chats_set_target = g.wait;
    if (fails) fake.fail.chats_set_target = 'chat_store_disk_full';
    starts[0].runs();
    await settle();
    // the events of the instance keep coming meanwhile
    fake.emit('instance://state', RUNS(1));
    await settle();
    assert.deepEqual(starts.map((s) => s.i), [1], '`local` is the model that runs when the backend looks');
    g.open();
    await settle();
    assert.deepEqual(starts.map((s) => s.i), [1, 2], 'once, and also when the choice could not be saved');
    assert.equal(c.target.model, fails ? TARGET(0).model : TARGET(1).model);
    assert.equal(c.version - before, fails ? 0 : 1);
    starts[1].runs();
    await settle();
    assert.equal(other.target.model, TARGET(2).model);
    runs(0);
    await settle();
  }
});

test('a model that is not wanted any more is not started after that wait', async () => {
  const other = await open(TARGET(0));
  await open(TARGET(0));
  await starting(1);
  await chats.open(other.id);
  await settle();
  await starting(2);
  const g = gate();
  fake.hold.chats_set_target = g.wait;
  starts[0].runs();
  await settle();
  void pick('chat-pick-running');
  await settle();
  g.open();
  await settle();
  assert.deepEqual(starts.map((s) => s.i), [1]);
  assert.equal(other.target.model, TARGET(1).model);
  assert.equal(why(), null);
});

test('the running model that is chosen while the engine of another is looked up is saved before that one stops it', async () => {
  const other = await open(TARGET(2)), c = await open(TARGET(0));
  const engine = gate(), save = gate();
  commands.hub_call = () => engine.wait.then(() => ({ status: 404, body: {} }));
  await starting(1);
  await chats.open(other.id);
  await settle();
  fake.hold.chats_set_target = save.wait;
  await tap('chat-pick-running');
  engine.open();
  await settle();
  assert.equal(starts.length, 0);
  save.open();
  await settle();
  delete commands.hub_call;
  assert.equal(starts.length, 1);
  assert.equal(other.target.model, TARGET(0).model);
  starts[0].runs();
  await settle();
  assert.equal(c.target.model, TARGET(1).model);
});

test('a start that is refused for its settings says which one is wrong; the words of the backend are behind a press', async () => {
  await open(TARGET(0));
  const { instance_switch } = commands;
  commands.instance_switch = () => { throw JSON.stringify({ code: 'params_file_invalid', params: { detail: 'D:\\\\deep\\\\<b>beta</b>.launch.json is not valid: context must be between 256 and 4194304 tokens' } }); };
  try { await starting(1); await settle(); } finally { commands.instance_switch = instance_switch; }
  const box = $('#chat-why'), details = box.querySelector('details');
  assert.match(box.querySelector('span').textContent, /Beta-27B did not start\. The launch settings are not valid: Context length must be between 256 and 4194304\s*$/);
  assert.match(details.querySelector('pre').textContent, /<b>beta<\/b>\.launch\.json is not valid/);
  assert.equal(box.querySelector('b'), null);
  assert.ok(buttons().includes('Try again'));
});

test('the open raw diagnosis of the same failed start stays open when the language changes', async () => {
  await open(TARGET(0));
  const { instance_switch } = commands;
  commands.instance_switch = () => { throw JSON.stringify({ code: 'params_file_invalid', params: { detail: 'D:\\deep\\<b>beta</b>.launch.json is not valid: context must be between 256 and 4194304 tokens' } }); };
  try { await starting(1); await settle(); } finally { commands.instance_switch = instance_switch; }
  const summary = () => $('#chat-why details summary');
  const details = () => $('#chat-why details');
  assert.equal(details().open, false);
  // a press on the summary flips the fold after the handler records the pending state
  chat.actions['chat-why-details'](summary());
  details().open = true;
  try {
    h.i18n.setLanguage('zh-CN');
    chat.render();
    await settle();
    assert.match($('#chat-why').textContent, /没能启动|启动参数不对/);
    assert.equal(details().open, true, 'the same error keeps its diagnosis open in another language');
    assert.ok(details().querySelector('pre').textContent.includes('<b>beta</b>.launch.json'));
    // closing it and switching again keeps it closed
    chat.actions['chat-why-details'](summary());
    details().open = false;
    h.i18n.setLanguage('en');
    chat.render();
    await settle();
    assert.equal(details().open, false);
  } finally { h.i18n.setLanguage('en'); chat.render(); await settle(); }
});

test('a start that fails says why in the conversation, and can be tried again', async () => {
  await open(TARGET(0));
  await starting(1);
  starts[0].fails('start_out_of_memory');
  await settle();
  assert.match(why(), /Beta-27B did not start/);
  assert.deepEqual(buttons().slice(0, 1), ['Try again']);
  assert.ok(buttons().includes('Choose a model'));
  await press('Try again');
  assert.equal(starts.length, 2);
  starts[1].runs();
  await settle();
  assert.equal(why(), null);
});

test('no model is started while a download goes on, because that would end it', async () => {
  await open(TARGET(0));
  S.run = { task_id: 't', plan: { repo: 'x' }, steps: { download: { state: 'running' } }, mode: 'prepare' };
  await starting(1);
  await settle();
  assert.equal(starts.length, 0);
  assert.match(why(), /Finish the current download first/);
  assert.equal(S.run.cancelled, undefined);
  // the model the conversation is with still runs
  await h.say('go on');
  assert.equal(h.calls('chats_send').length, 1);
  assert.equal(why(), null);
});

test('settings that are read again during a start do not look like another choice', async () => {
  S.current = { repo: 'org/Alpha-9B', file: 'alpha-Q4_K_M.gguf', engine: 'llama_cpp' };
  await open(TARGET(0));
  const g = gate();
  commands.hub_call = () => g.wait.then(() => ({ status: 404, body: {} }));
  await starting(1);
  S.current = { ...S.current };
  g.open();
  await settle();
  delete commands.hub_call;
  assert.equal(starts.length, 1);
  starts[0].runs();
  await settle();
  assert.equal(why(), null);
});

test('a model that is chosen in the Studio while the engine is looked up is not replaced', async () => {
  await open(TARGET(0));
  const g = gate();
  commands.hub_call = () => g.wait.then(() => ({ status: 404, body: {} }));
  await starting(1);
  assert.equal(starts.length, 0);
  S.current = { repo: 'org/Gamma-4B', file: 'gamma-Q8_0.gguf', engine: 'llama_cpp' };
  g.open();
  await settle();
  delete commands.hub_call;
  assert.equal(starts.length, 0);
  assert.equal(S.current.repo, 'org/Gamma-4B');
  assert.match(why(), /Beta-27B did not start/);
});

/* ---------- what a new conversation begins with ---------- */

test('a new conversation goes where the last choice by hand went, also after a restart', async () => {
  await service();
  await h.say('first');
  assert.equal(h.calls('chats_create')[0].target.kind, 'local', 'nothing was ever chosen');
  fake.end(S.chat.cid);
  await settle();
  await pick('chat-pick-service');
  await act('chats-new');
  assert.equal(name(), 'gpt-5-mini');
  assert.match(cloudLine(), /api\.example\.com/, 'it is seen before anything is written');
  // the page as it is after a restart: only what was saved is known
  S.settings = structuredClone(saved);
  chat.render();
  await h.say('second');
  assert.deepEqual(h.calls('chats_create')[1].target, { kind: 'service', key_ref: 'ref-a', model: 'gpt-5-mini' });
  fake.end(S.chat.cid);
  await settle();
  // looking at a local conversation is no choice
  await open(TARGET(0));
  await act('chats-new');
  assert.equal(name(), 'gpt-5-mini');
  await pick('chat-pick-running');
  await h.say('third');
  assert.equal(h.calls('chats_create')[2].target.kind, 'local');
});

test('a model that was chosen for a conversation that is not sent yet is not exchanged for the one that runs later', async () => {
  for (const choose of [async () => { await starting(1); starts.at(-1).runs(); await settle(); }, async () => { runs(1); await settle(); await pick('chat-pick-running'); }]) {
    runs(0);
    await act('chats-new');
    await choose();
    h.type('for Beta');
    assert.equal(why(), null);
    const other = await open(TARGET(0));
    await starting(2);
    starts.at(-1).runs();
    await settle();
    assert.equal(other.target.model, TARGET(2).model);
    await act('chats-new');
    assert.equal($('#chat-in').value, 'for Beta');
    assert.equal(name(), 'Beta-27B');
    assert.match(why(), /uses Beta-27B, which is not the model running now/);
    const made = h.calls('chats_create').length;
    await act('chat-send');
    assert.equal(h.calls('chats_create').length, made, 'nothing goes to a model that was not chosen');
    await press('Use Gamma-4B instead');
    await act('chat-send');
    assert.deepEqual(h.calls('chats_create').at(-1).target, { kind: 'local' }, 'the backend is told no more than it knows');
    assert.equal(fake.conversations.get(S.chat.cid).target.model, TARGET(2).model);
    fake.end(S.chat.cid);
    await settle();
  }
  // with nothing begun in it, a new conversation has the model that runs, as always
  await act('chats-new');
  await pick('chat-pick-running');
  runs(0);
  await settle();
  await act('chats-new');
  assert.equal(name(), 'Alpha-9B');
  assert.equal(why(), null);
});

test('when the Studio switches the model in the moment of a choice or a first message, nothing is sent to the other one', async () => {
  // a first message
  let g = gate();
  fake.hold.chats_create = g.wait;
  h.type('for Alpha');
  void act('chat-send');
  await settle();
  runs(1);
  g.open();
  await settle();
  assert.equal(h.calls('chats_send').length, 0);
  assert.equal($('#chat-in').value, 'for Alpha');
  assert.match(why(), /uses Alpha-9B, which is not the model running now/, 'with what to do about it');
  assert.equal(fake.ordered().length, 0, 'no empty conversation is left');
  h.type('');
  // a choice, with a message that waits for it
  const c = await open(TARGET(0));
  g = gate();
  fake.hold.chats_set_target = g.wait;
  await tap('chat-pick-running');
  h.type('for Beta');
  void act('chat-send');
  await settle();
  runs(2);
  g.open();
  await settle();
  assert.equal(h.calls('chats_send').length, 0);
  assert.equal($('#chat-in').value, 'for Beta');
  assert.equal(name(), 'Gamma-4B', 'the page shows what the conversation has now');
  assert.equal(S.chat.version, c.version);
});

test('without the service, new conversations begin on this PC again', async () => {
  S.settings = { chat_target: { kind: 'service', key_ref: 'ref-a', model: 'x' } };
  for (const [s, error] of [[null, null], [null, 'byok_unavailable']]) {
    await service(s, error);
    await act('chats-new');
    assert.equal(name(), 'Alpha-9B');
    assert.equal(cloudLine(), '');
  }
  // saved again under another reference, it is still the service that was chosen, with its own model
  await service({ ...SERVICE, keyRef: 'ref-b', model: 'newer' });
  await h.say('hi');
  assert.deepEqual(h.calls('chats_create')[0].target, { kind: 'service', key_ref: 'ref-b', model: 'newer' });
});

test('a new conversation keeps its choice through a failure, and one that is chosen while it is made counts next', async () => {
  await service();
  await pick('chat-pick-service');
  fake.fail.chats_send = 'chat_store_disk_full';
  await h.say('one');
  assert.equal(name(), 'gpt-5-mini');
  const g = gate();
  fake.hold.chats_send = g.wait;
  void act('chat-send');
  await settle();
  await tap('chat-pick-running');
  g.open();
  await settle();
  const c = fake.conversations.get(S.chat.cid);
  assert.equal(h.calls('chats_create').at(-1).target.kind, 'service');
  assert.equal(c.target.kind, 'local');
  assert.equal(S.chat.version, c.version);
});

/* ---------- what is said about the cloud ---------- */

test('the line above the composer says who gets what, in each of its forms', async () => {
  const text = { kind: 'text', name: '<u>a</u>.txt', size: 1, mime: 'text/plain', url: 'data:text/plain;base64,YQ==' };
  await service();
  await pick('chat-pick-service');
  assert.equal(cloudLine(), 'Cloud · api.example.com · gets the content of this conversation');
  S.chat.attachments = [text, { ...text, name: 'b.txt' }];
  chat.render();
  assert.match(cloudLine(), /gets the content of this conversation and 2 files/);
  assert.deepEqual($('#chat-part-cloud').querySelectorAll('li').map((n) => n.textContent), ['<u>a</u>.txt', 'b.txt']);
  assert.equal($('#chat-part-cloud details').hasAttribute('open'), false);
  await service({ ...SERVICE, baseUrl: 'http://192.168.1.5:8000/v1' });
  await pick('chat-pick-service');
  assert.match(cloudLine(), /^Cloud · 192\.168\.1\.5:8000 · not encrypted · .*2 files/);
  S.chat.attachments = [];
  chat.render();
  assert.equal(cloudLine(), 'Cloud · 192.168.1.5:8000 · not encrypted · gets the content of this conversation');
  // files of earlier messages go along as well
  S.chat.attachments = [text];
  await h.say('look');
  assert.match(cloudLine(), /1 file/);
});

test('files are in the line as soon as they are added, and an edit has a line of its own', async () => {
  const reader = globalThis.FileReader;
  globalThis.FileReader = class { readAsDataURL() { setImmediate(() => { this.result = 'data:text/plain;base64,YQ=='; this.onload(); }); } abort() {} };
  const add = async (file, at) => {
    $('#chat-file').click = () => {};
    await act('chat-attach', $(at));
    $('#chat-file').files = [{ name: file, type: 'text/plain', size: 1 }];
    chat.onChange({ target: $('#chat-file') });
    await settle();
  };
  const names = (box) => $(box).querySelectorAll('.chat-cloud li').map((n) => n.textContent);
  try {
    await service();
    const c = await h.open([['one', 'a'], ['two', 'b']], { target: CLOUD });
    await add('composer.txt', '.composer [data-action="chat-attach"]');
    assert.deepEqual(names('#chat-part-cloud'), ['composer.txt']);
    await act('chats-edit', $('#chat-list').children[2].querySelector('[data-action="chats-edit"]'));
    assert.equal($('#chat-edit-cloud').textContent.trim(), 'Cloud · api.example.com · gets the content of this conversation');
    await add('private.txt', '.editing [data-action="chat-attach"]');
    assert.deepEqual([names('#chat-edit-cloud'), names('#chat-part-cloud')], [['private.txt'], ['composer.txt']], 'each says what its own Send sends');
    await act('chat-unattach', $('#chat-edit-files [data-action="chat-unattach"]'));
    assert.deepEqual(names('#chat-edit-cloud'), []);
    await add('again.txt', '.editing [data-action="chat-attach"]');
    await act('chats-edit-send');
    assert.deepEqual(h.calls('chats_edit')[0].files.map((f) => f.name), ['again.txt']);
    fake.end(c.id);
    await settle();
    assert.deepEqual(names('#chat-part-cloud'), ['again.txt', 'composer.txt']);
    // the edit of an earlier message does not carry what comes after it
    await act('chats-edit', $('#chat-list').children[0].querySelector('[data-action="chats-edit"]'));
    assert.deepEqual(names('#chat-edit-cloud'), []);
    await pick('chat-pick-running');
    assert.equal($('#chat-edit-cloud').textContent.trim(), '');
  } finally { globalThis.FileReader = reader; }
});

test('what only a model on this PC has is not shown for the service', async () => {
  await service();
  await open(TARGET(0));
  const options = () => act('chat-options', $('#chat-settings')), has = (sel) => !!$('#chat-options').querySelector(sel), LIMIT = '#chat-option-max_tokens';
  await options();
  assert.deepEqual(['#chat-option-thinking', '[data-to="monitor"]', LIMIT].map(has), [true, true, true]);
  await pick('chat-pick-service');
  await options();
  assert.deepEqual(['#chat-option-thinking', '[data-to="monitor"]', LIMIT].map(has), [false, false, true], 'the longest answer counts for both');
  await h.say('hi');
  const bar = () => { const n = $('#chat-list').querySelectorAll('.reply-stats').at(-1); return [n.querySelector('.badge')?.textContent, n.querySelectorAll('strong').map((v) => v.textContent)]; };
  // a service that reports what was used, and one that reports nothing
  fake.delta(S.chat.cid, 'words');
  fake.end(S.chat.cid, 'done', { ttft_ms: 812.4, total_tokens: 90, completion_tokens: 40, tokens: 40, tok_s: 25 });
  await settle();
  assert.deepEqual(bar(), ['Estimated', ['812.400 ms', '90 token', '—', '≈ 25.00 token/s', '40 token']]);
  await h.say('and now');
  fake.delta(S.chat.cid, 'words', { tokens: 7, tok_s: 9 });
  fake.end(S.chat.cid, 'done', { ttft_ms: 700, total_tokens: null, completion_tokens: null, tokens: null, tok_s: null });
  await settle();
  const missing = ['measured', ['700.000 ms', '—', '—', '—', '—']];
  assert.deepEqual(bar(), missing, 'what the service did not say is not replaced by what was counted here');
  await chats.load(S.chat);
  await settle();
  assert.deepEqual(bar(), missing, 'nor when it is read again');
});

test('an error of the service is shown in its own words, with something to do', async () => {
  await service();
  await pick('chat-pick-service');
  for (const [code, next] of [['chat_service_key', /Check the key/], ['chat_service_payment', /Top up/], ['chat_service_not_found', /Check the model name/], ['chat_service_limit', /Wait a little/], ['chat_service_context', /Start a new conversation from an earlier message/]]) {
    await act('chats-new');
    await h.say('hi');
    fake.end(S.chat.cid, 'failed', { error: { code, params: { host: 'api.example.com', said: 'the <words> of the service' } } });
    await settle();
    const said = $('#chat-part-notes').textContent;
    assert.match(said, next);
    assert.ok(said.includes('the <words> of the service'), code);
  }
});

/* ---------- when nothing can be sent ---------- */

test('the model of the conversation is not running: start it, or choose another', async () => {
  const c = await open(TARGET(1));
  assert.match(why(), /uses Beta-27B, which is not the model running now/);
  assert.deepEqual(buttons(), ['Use Alpha-9B instead', 'Start Beta-27B and stop Alpha-9B', 'Choose a model']);
  S.instance = { state: 'stopped' };
  chat.update('instance');
  assert.match(why(), /uses Beta-27B, and no model is running/);
  assert.deepEqual(buttons(), ['Start Beta-27B', 'Choose a model']);
  await press('Start Beta-27B');
  starts[0].runs();
  await settle();
  assert.equal(why(), null);
  assert.equal(c.target.model, TARGET(1).model);
});

test('a model that is started in the Studio is said to be starting, also here', async () => {
  S.instance = { ...RUNS(1), state: 'starting' };
  await open(TARGET(1));
  assert.match(why(), /Starting Beta-27B/);
  assert.equal(buttons().some((b) => b.startsWith('Start ')), false);
  await act('chats-new');
  assert.match(why(), /Starting Beta-27B/);
  runs(1);
  await settle();
  assert.equal(why(), null);
});

test('a picture can go to the service while the model on this PC reads only text', async () => {
  commands.chat_capabilities = () => ({ model: 'Alpha-9B', vision: false });
  S.instance = { ...RUNS(0), started_ms: 77 };
  await service();
  await open(TARGET(0));
  chat.render();
  await settle();
  const add = async () => {
    const input = $('#chat-file');
    input.files = [{ name: 'a.png', type: 'image/png', size: 3 }];
    chat.onChange({ target: input });
    await settle();
    // there is no reader in this DOM, so a file that is taken fails later on
    const refused = S.chat.attachError?.key !== 'chat.attach_read_failed';
    Object.assign(S.chat, { attachments: [], attachError: null });
    return refused;
  };
  assert.equal(await add(), true);
  await pick('chat-pick-service');
  assert.equal(await add(), false);
});

test('the model of the conversation was removed: there is no button to start it', async () => {
  S.library.splice(1, 1);
  await open(TARGET(1));
  assert.match(why(), /beta-Q5_K_M\.gguf, which is not on this PC any more/);
  assert.deepEqual(buttons(), ['Use Alpha-9B instead', 'Choose a model']);
});

test('the service was saved again: one press goes on with it', async () => {
  await service();
  const c = await open({ ...CLOUD, model: 'gpt-5' });
  assert.equal(why(), null);
  // another window, or the settings: the page is told by nobody until the backend refuses
  fake.service = { ...SERVICE, keyRef: 'ref-b' };
  await h.say('hi');
  assert.match(why(), /saved again since this conversation used it \(api\.example\.com\)/);
  assert.equal($('#chat-in').value, 'hi');
  assert.deepEqual(buttons(), ['Go on with api.example.com', 'Use Alpha-9B instead']);
  await press('Go on with api.example.com');
  assert.deepEqual(targetsSet(), [{ kind: 'service', key_ref: 'ref-b', model: 'gpt-5' }], 'with the model it had');
  assert.equal(why(), null);
  await act('chat-send');
  assert.equal(c.messages.size, 4);
});

test('the service was removed: the conversation stays with it, and says what to do', async () => {
  await service(null);
  const c = await open(CLOUD);
  assert.match(why(), /The cloud service of this conversation \(api\.example\.com\) was removed/);
  assert.deepEqual(buttons(), ['Add a cloud service', 'Use Alpha-9B instead']);
  assert.equal(c.target.kind, 'service');
  assert.equal(targetsSet().length, 0);
  assert.equal(cloudLine(), '', 'nothing is sent there now');
});

test('on Linux the panel and an imported cloud conversation say that it works on Windows only, without a dead button', async () => {
  await service(null, 'byok_unavailable');
  await open(CLOUD);
  assert.match(why(), /Cloud chat works only in Plinth for Windows for now/);
  assert.deepEqual(buttons(), ['Use Alpha-9B instead']);
  const p = await panel();
  assert.ok(p.textContent.includes('works only in Plinth for Windows'));
  assert.equal(p.querySelector('[data-action="chat-service-edit"], [data-action="chat-pick-service"]'), null);
});

test('with no model and no service there is a way to each', async () => {
  S.library = [];
  S.instance = { state: 'stopped' };
  await service(null);
  assert.match((await panel()).textContent, /There is no cloud service yet/);
  await act('chats-new');
  assert.match(why(), /no model on this PC yet/);
  assert.deepEqual(buttons(), ['Find a model', 'Add a cloud service']);
  assert.equal($('#chat-why button').dataset.to, 'models/find');
  S.library = structuredClone(LIBRARY);
  chat.render();
  assert.deepEqual(buttons(), ['Choose a model', 'Add a cloud service']);
});

/* ---------- setting up the service ---------- */

/** The form of the service, as a conversation opens it; `close` is what the dialog tells when it is closed. */
function formFor(v) {
  const on = [];
  targets.addFor(v, { addEventListener(_, fn) { on.push(fn); } });
  return () => on.splice(0).forEach((fn) => fn());
}
const saveService = (more = {}) => bridge.saveByok({ baseUrl: SERVICE.baseUrl, model: SERVICE.model, apiKey: 'k', previousRef: null, ...more }).catch(() => {});

test('a service that is set up from a conversation is used by it, and by no other', async () => {
  await service(null);
  const other = await open(TARGET(0)), c = await open(TARGET(0));
  // looked at and closed: a service that is saved later in the settings changes nothing here
  formFor(S.chat)();
  await saveService();
  await settle();
  assert.equal(targetsSet().length, 0);
  assert.equal(targets.service.state, 'ready');
  await bridge.deleteByok('x');
  await settle();
  assert.equal(targets.service.state, 'none');
  let close = formFor(S.chat);
  await saveService();
  close();
  await settle();
  assert.deepEqual([c.target.kind, c.target.service_id], ['service', targets.service.ref]);
  // changed from here: this conversation goes on with it, and a second one that was with the old service is asked
  const old = c.target.service_id, third = await open({ ...CLOUD, service_id: old });
  await chats.open(c.id);
  close = formFor(S.chat);
  await saveService({ model: 'newer' });
  close();
  await settle();
  assert.deepEqual([c.target.service_id === old, c.target.model, why()], [false, 'newer', null]);
  assert.equal(third.target.service_id, old);
  await chats.open(third.id);
  await settle();
  assert.match(why(), /saved again/);
  // a conversation on this PC stays there when only the service is changed
  await chats.open(other.id);
  close = formFor(S.chat);
  await saveService();
  close();
  await settle();
  assert.equal(other.target.kind, 'local');
  // removed from here, and one added in the settings later
  await chats.open(c.id);
  const count = targetsSet().length;
  close = formFor(S.chat);
  await bridge.deleteByok('x');
  close();
  await saveService();
  await settle();
  assert.equal(targetsSet().length, count);
});

test('what a form saves belongs to the conversation it was opened from, whatever is open when it is answered', async () => {
  for (const fails of [false, true]) {
    await service();
    const a = await open(CLOUD), b = await open(CLOUD);
    await chats.open(a.id);
    const closeA = formFor(S.chat), g = gate();
    fake.hold.byok_save = g.wait;
    if (fails) fake.fail.byok_save = 'byok_store';
    const saving = saveService({ model: 'from A' });
    closeA();
    await chats.open(b.id);
    await settle();
    const closeB = formFor(S.chat);
    // a reading that began before is answered last
    const late = gate(), real = fake.byok_get.bind(fake);
    fake.byok_get = () => { delete fake.byok_get; const then = real(); return late.wait.then(() => then); };
    void targets.readService();
    g.open();
    await saving;
    await settle();
    late.open();
    await settle();
    assert.equal(b.target.service_id, 'ref-a', 'nobody did anything in the form of B');
    assert.deepEqual([a.target.model, a.target.service_id === 'ref-a'], fails ? ['gpt-5-mini', true] : ['from A', false]);
    assert.equal(targets.service.ref, fake.service.keyRef, 'an older reading does not win');
    // and B gets what is saved from its own form
    await saveService({ model: 'from B' });
    closeB();
    await settle();
    assert.equal(b.target.model, 'from B');
    assert.equal(a.target.model, fails ? 'gpt-5-mini' : 'from A');
  }
});

test('somebody who chose something else while the form was being saved keeps that', async () => {
  await service();
  const a = await open(CLOUD), close = formFor(S.chat), g = gate();
  fake.hold.byok_save = g.wait;
  const saving = saveService();
  close();
  await pick('chat-pick-running');
  g.open();
  await saving;
  await settle();
  assert.equal(a.target.kind, 'local');
});

/* ---------- a draft stays with the target it was begun for ---------- */

test('a draft that is not sent yet does not follow what is chosen elsewhere', async () => {
  const text = { kind: 'text', name: 'a.txt', size: 1, mime: 'text/plain', url: 'data:text/plain;base64,YQ==' };
  const reader = globalThis.FileReader;
  let read = null;
  globalThis.FileReader = class { readAsDataURL() { read = () => { this.result = text.url; this.onload(); }; } abort() {} };
  const addFile = async () => { $('#chat-file').files = [{ name: 'a.txt', type: 'text/plain', size: 1 }]; chat.onChange({ target: $('#chat-file') }); await settle(); };
  const begins = {
    words: async () => { h.type('a draft'); },
    file: async () => { await addFile(); read(); await settle(); },
    reading: addFile,
  };
  try {
    for (const [how, begin] of Object.entries(begins)) {
      for (const from of ['local', 'service']) {
        await service();
        S.settings = from === 'local' ? {} : { chat_target: { kind: 'service', key_ref: 'ref-a', model: 'gpt-5-mini' } };
        Object.assign(S.chat, { draft: '', attachments: [] });
        await act('chats-new');
        const what = `${how}, ${from}`, shown = [name(), cloudLine()];
        await begin();
        if (from === 'local') {
          await open(TARGET(0));
          await pick('chat-pick-service');
        } else await saveService({ baseUrl: 'https://other.example.com/v1', model: 'other' });
        const made = h.calls('chats_create').length;
        await act('chats-new');
        assert.equal(name(), shown[0], what);
        if (how === 'reading') { read(); await settle(); }
        if (from === 'local') assert.deepEqual([cloudLine(), why()], [shown[1].replace(/ and 1 file/, ''), null], what);
        else {
          assert.match(why(), /saved again since this conversation used it \(api\.example\.com\)/, what);
          await act('chat-send');
          assert.equal(h.calls('chats_create').length, made, `${what}: nothing is made at the other service`);
          assert.equal(S.chat.draft || S.chat.attachments.length ? 'kept' : 'lost', 'kept', what);
          await press('Go on with other.example.com');
          assert.match(cloudLine(), /other\.example\.com/);
        }
        await act('chat-send');
        const { target } = h.calls('chats_create').at(-1);
        assert.deepEqual([target.kind, target.key_ref], from === 'local' ? ['local', undefined] : ['service', targets.service.ref], what);
        fake.end(S.chat.cid);
        await settle();
      }
    }
  } finally { globalThis.FileReader = reader; }
});

test('a draft that is emptied follows again, and one that failed keeps its target', async () => {
  await service();
  h.type('for Alpha');
  await open(TARGET(0));
  await pick('chat-pick-service');
  await act('chats-new');
  assert.equal(name(), 'Alpha-9B');
  h.type('');
  await settle();
  assert.equal(name(), 'gpt-5-mini');
  assert.match(cloudLine(), /api\.example\.com/, 'and the line says so at once');
  // sent to the service, refused, and the usual target is another one by then
  h.type('for the service');
  const g = gate();
  fake.hold.chats_send = g.wait;
  fake.fail.chats_send = 'chat_store_disk_full';
  void act('chat-send');
  await settle();
  assert.equal(name(), 'gpt-5-mini');
  await open(TARGET(0));
  await pick('chat-pick-running');
  g.open();
  await settle();
  await act('chats-new');
  assert.deepEqual([$('#chat-in').value, name()], ['for the service', 'gpt-5-mini']);
  await act('chat-send');
  assert.equal(h.calls('chats_create').at(-1).target.kind, 'service');
});

test('a draft for the service is sent also when the usual target is a model that does not run', async () => {
  await service();
  await pick('chat-pick-service');
  await act('chats-new');
  h.type('for the service');
  await open(TARGET(0));
  await pick('chat-pick-running');
  S.instance = { state: 'stopped' };
  chat.update('instance');
  await act('chats-new');
  S.chat.attachments = [{ kind: 'text', name: 'a.txt', size: 1, mime: 'text/plain', url: 'data:text/plain;base64,YQ==' }];
  chat.render();
  assert.equal(why(), null);
  await act('chat-send');
  assert.equal(h.calls('chats_create').at(-1)?.target.kind, 'service');
  assert.deepEqual([h.calls('chats_send').at(-1).content, h.calls('chats_send').at(-1).files.length], ['for the service', 1]);
});

test('a draft that was begun with no model running can use the one that is started', async () => {
  S.instance = { state: 'stopped' };
  await act('chats-new');
  h.type('early');
  assert.match(why(), /No model is running/);
  runs(1);
  await settle();
  assert.deepEqual([name(), why()], ['Beta-27B', null]);
  await act('chat-send');
  assert.equal(fake.conversations.get(S.chat.cid).target.model, TARGET(1).model);
});

test('what is typed before the service is read is for the one that was chosen, not for one that is there instead', async () => {
  const last = { kind: 'service', key_ref: 'ref-a', model: 'gpt-5-mini', host: 'api.example.com' };
  for (const ref of ['ref-a', 'ref-b']) {
    Object.assign(targets.service, { state: 'unknown', ref: null, host: '', model: '' });
    S.settings = { chat_target: last };
    h.type('');
    await act('chats-new');
    h.type('quick');
    const made = h.calls('chats_create').length;
    await act('chat-send');
    assert.equal(h.calls('chats_create').length, made, 'it waits for the service');
    await service({ ...SERVICE, keyRef: ref });
    if (ref === 'ref-a') {
      assert.equal(why(), null);
      await act('chat-send');
      assert.equal(h.calls('chats_create').at(-1).target.key_ref, 'ref-a');
      fake.end(S.chat.cid);
      await settle();
    } else {
      assert.match(why(), /saved again since this conversation used it \(api\.example\.com\)/);
      assert.equal(name(), 'gpt-5-mini');
    }
  }
  h.type('');
});

test('the state that is asked for after a start does not replace a newer one', async () => {
  const c = await open(TARGET(0)), g = gate(), status = commands.instance_status;
  await starting(1);
  // the start is answered before its event, and the Studio starts another model at once
  commands.instance_status = () => g.wait.then(() => ({ instance: RUNS(1) }));
  S.instance = { ...RUNS(1), state: 'starting' };
  const { i } = starts[0];
  assert.equal(i, 1);
  const fire = runs;
  starts[0].answer();
  await settle();
  fire(2);
  g.open();
  await settle();
  commands.instance_status = status;
  assert.equal(S.instance.name, RUNS(2).name);
  assert.equal(c.target.model, TARGET(0).model);
});

test('an example goes to the target that is shown when it is pressed', async () => {
  await service();
  const g = gate();
  fake.hold.chats_create = g.wait;
  assert.equal(name(), 'Alpha-9B');
  void act('chat-suggest', $('#chat-list [data-action="chat-suggest"]'));
  await settle();
  const other = fake.seed({ title: 'T', target: TARGET(0), turns: [['q', 'a']] });
  await chats.open(other.id);
  await pick('chat-pick-service');
  g.open();
  await settle();
  assert.deepEqual(h.calls('chats_create')[0].target, { kind: 'local' });
});

/* ---------- starting as the Studio does ---------- */

test('the model that is selected in the Studio starts with the engine and the build that are chosen there', async () => {
  const chosen = { repo: 'org/Beta-27B', file: 'beta-Q5_K_M.gguf', engine: 'polystrata', library_id: 'org/Beta-27B/main/beta-Q5_K_M.gguf', build: { version: 'b9999', backend: 'vulkan' } };
  const patches = [], set = commands.settings_set;
  commands.settings_set = (req) => { patches.push(req.patch); return set(req); };
  try {
    S.current = structuredClone(chosen);
    await open(TARGET(0));
    await starting(1);
    assert.deepEqual([starts[0].req.engine, starts[0].req.build], ['polystrata', 'b9999-vulkan']);
    assert.deepEqual(patches.filter((p) => p.current_model).at(-1).current_model, chosen, 'and it stays the selection');
    starts[0].runs();
    await settle();
    await starting(2);
    assert.equal(starts[1].req.build, undefined, 'another model does not inherit it');
    assert.equal(patches.filter((p) => p.current_model).at(-1).current_model.build, undefined);
    assert.notEqual(starts[1].req.engine, 'polystrata');
    starts[1].runs();
    await settle();
  } finally { commands.settings_set = set; }
});

test('the page asks for no key and calls none of the commands of the old single message', () => {
  const files = ['js/api.js', ...['js/screens/chat', 'js/screens'].flatMap((d) => readdirSync(`${ui}/${d}`).filter((f) => /\.m?js$/.test(f)).map((f) => `${d}/${f}`))];
  for (const f of files) assert.doesNotMatch(readFileSync(`${ui}/${f}`, 'utf8'), /byok_(prepare|review|cancel|check)_t/, f);
  for (const f of ['chat.js', 'chat/chats.js', 'chat/targets.js', 'chat/picker.js']) assert.doesNotMatch(readFileSync(`${ui}/js/screens/${f}`, 'utf8'), /api_?key/i, f);
  assert.equal(fake.calls.some(([cmd]) => /^byok_/.test(cmd) && cmd !== 'byok_get'), false);
});
