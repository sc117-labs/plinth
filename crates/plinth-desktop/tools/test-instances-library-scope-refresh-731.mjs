// Focused synthetic regressions for #731: after switching libraries A -> B (which share an instance alias), an old
// A Stop button/action must never reach B's instance, and B's own actions must keep working. Covers both review
// sequences from #592 (concurrent refresh where the instances answer lands first, and partial refresh failure where
// settings are adopted but a sibling job rejects), manual refresh around migration activation, and late old settings.
// Uses only the real UI store/screens over a deferred synthetic Tauri bridge; no real process, instance, library,
// setting, file or credential is touched.
// Run: node --test tools/test-instances-library-scope-refresh-731.mjs
import assert from 'node:assert/strict';
import { cpSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-instances-scope-731-'));
cpSync(path.join(ui, 'js'), dir, { recursive: true });
writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
const file = (name) => pathToFileURL(path.join(dir, name));

const listeners = {};
const fakeEl = () => ({
  classList: { add() {}, remove() {}, contains: () => false, toggle() {} },
  style: { setProperty() {} }, dataset: {}, children: [], offsetWidth: 0, open: false,
  append() {}, remove() {}, animate: () => ({ finished: Promise.resolve(), cancel() {} }),
  addEventListener() {}, setAttribute() {}, getAttribute: () => null, removeAttribute() {},
  querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => false,
  focus() {}, select() {}, matches: () => false, showPopover() {}, hidePopover() {},
});
const viewEl = { innerHTML: '', textContent: '', querySelector: () => null, querySelectorAll: () => [], contains: () => false, closest: () => null, focus() {} };
const toastHost = fakeEl();
toastHost.append = () => {};
globalThis.window = globalThis;
globalThis.matchMedia = () => ({ matches: true });
globalThis.addEventListener = () => {};
globalThis.requestAnimationFrame = (fn) => { fn(0); return 1; };
globalThis.cancelAnimationFrame = () => {};
globalThis.setInterval = () => 1;
globalThis.clearInterval = () => {};
globalThis.setTimeout = () => 1;
globalThis.clearTimeout = () => {};
globalThis.MutationObserver = class { observe() {} disconnect() {} };
globalThis.getComputedStyle = () => ({ getPropertyValue: () => '' });
globalThis.HTMLDialogElement = class {};
globalThis.CSS = { escape: (s) => String(s) };
globalThis.document = {
  documentElement: { lang: 'en', dataset: {}, style: { setProperty() {} } }, hidden: false, activeElement: null,
  addEventListener() {},
  querySelector: (s) => (s === '#toasts' ? toastHost : s.startsWith('[data-view=') ? viewEl : fakeEl()),
  querySelectorAll: () => [], createElement: () => fakeEl(), body: fakeEl(), getElementById: () => null,
};
globalThis.location = { hash: '#/instances' };

const pendingInstances = [];
const pendingSettings = [];
const pendingEngines = [];
const instanceOps = [];
let settingsRoot = 'C:/old-lib';
let currentSettingsPayload = { library_root: 'C:/old-lib', library_roots_info: [] };
let currentInstancesPayload = { schema: 1, instances: [], library: 'C:/old-lib', routing: false, refused: null, migration: null };
let deferInstances = false;
let deferSettings = false;
let deferEngines = false;
let enginesFail = false;
globalThis.window.__TAURI__ = {
  core: {
    invoke: (cmd, args) => {
      if (cmd === 'instances_list') {
        if (deferInstances) return new Promise((resolve, reject) => pendingInstances.push({ resolve, reject }));
        return Promise.resolve(currentInstancesPayload);
      }
      if (cmd === 'instances_start' || cmd === 'instances_stop' || cmd === 'instances_restart') {
        instanceOps.push({ cmd, req: args?.req || {} });
        return Promise.resolve({});
      }
      if (cmd === 'settings_get') {
        if (deferSettings) return new Promise((resolve, reject) => pendingSettings.push({ resolve, reject }));
        return Promise.resolve(currentSettingsPayload);
      }
      if (cmd === 'engine_list') {
        if (deferEngines) return new Promise((resolve, reject) => pendingEngines.push({ resolve, reject }));
        if (enginesFail) return Promise.reject(new Error('synthetic engines failure'));
        return Promise.resolve([]);
      }
      if (cmd === 'library_list') return Promise.resolve([]);
      if (cmd === 'task_active') return Promise.resolve({ tasks: [] });
      return Promise.resolve({});
    },
  },
  event: {
    listen: (event, fn) => { listeners[event] = fn; return Promise.resolve(() => {}); },
  },
};

const i18n = await import(file('i18n.js'));
i18n.setCatalogs({
  'zh-CN': JSON.parse(readFileSync(path.join(ui, 'i18n/zh-CN.json'), 'utf8')),
  en: JSON.parse(readFileSync(path.join(ui, 'i18n/en.json'), 'utf8')),
});
await import(file(path.join('screens', 'settings.js')));
const store = await import(file('store.js'));
const screen = await import(file(path.join('screens', 'instances.js')));
await store.wire();
const { S } = store;
after(() => rmSync(dir, { recursive: true, force: true }));

const settingsFor = (root, generation = 0) => ({
  library_root: root,
  library_roots_info: [],
  ...(generation ? { library_generation: generation } : {}),
});
const definition = (alias, modelAlias) => ({
  schema: 1,
  alias,
  model_alias: modelAlias,
  created_at: '2026-12-11T00:00:00Z',
  updated_at: '2026-12-11T00:00:00Z',
  engine: { id: 'llama_cpp', version: 'b12110', backend: 'cpu', commit: null, build_dir: 'engines/llama_cpp/b12110-cpu' },
  model: { sha256: null, library_id: `local/imported/${modelAlias}.gguf`, name: `${modelAlias}.gguf`, size_bytes: 4, shards: 1 },
});
const row = (alias, modelAlias, state = 'running', pid = 6101, port = 17881) => ({
  alias,
  model_alias: modelAlias,
  state,
  published: state === 'running',
  port: state === 'running' ? port : null,
  pid: state === 'running' ? pid : null,
  run_dir: `runs/${alias}`,
  last_exit: null,
  error: null,
  definition: definition(alias, modelAlias),
});
const payload = (instances, library, generation = 0) => ({
  schema: 1,
  instances,
  library,
  ...(generation ? { library_generation: generation } : {}),
  routing: false,
  refused: null,
  migration: null,
});

const reset = ({ rows = [], root = 'C:/old-lib', generation = 0 } = {}) => {
  settingsRoot = root;
  currentSettingsPayload = settingsFor(root, generation);
  currentInstancesPayload = payload(rows, root, generation);
  deferInstances = false;
  deferSettings = false;
  deferEngines = false;
  enginesFail = false;
  pendingInstances.length = 0;
  pendingSettings.length = 0;
  pendingEngines.length = 0;
  instanceOps.length = 0;
  viewEl.innerHTML = '';
  S.gateway = { listening: true, address: '127.0.0.1:17870', base_url: 'http://127.0.0.1:17870/v1' };
  S.library = [];
  S.downloads = new Map();
  S.run = null;
  S.current = null;
  S.settings = settingsFor(root, generation);
  S.instances = {
    rows, library: rows.length ? root : '', libraryGeneration: generation, routing: false, routingSource: 'desktop',
    refused: null, migration: null, loaded: true, reading: false, busy: null, error: null, opError: null, logs: null,
  };
};

const flush = async (rounds = 80) => { for (let i = 0; i < rounds; i += 1) await Promise.resolve(); };
const flushUntil = async (fn, rounds = 600) => {
  for (let i = 0; i < rounds; i += 1) {
    await Promise.resolve();
    if (fn()) return true;
  }
  return fn();
};
const decodeDataset = (tag) => Object.fromEntries([...tag.matchAll(/data-([a-z-]+)="([^"]*)"/g)]
  .map((m) => [m[1].replace(/-(.)/g, (_, c) => c.toUpperCase()), m[2]]));
const extractButton = (html, action, alias) => {
  const re = new RegExp(`<button[^>]*data-action="${action}"[^>]*data-alias="${alias}"[^>]*>`);
  const tag = html.match(re)?.[0];
  assert.ok(tag, `button ${action} for ${alias} is rendered`);
  const dataset = decodeDataset(tag);
  assert.equal(dataset.alias, alias);
  return { tag, button: { dataset }, dataset, scope: dataset.scope };
};
const settleScreen = async (nextPayload) => {
  currentInstancesPayload = nextPayload;
  screen.render();
  await flush(10);
  screen.render();
};
const expectRejectedAction = async (button, label) => {
  const before = instanceOps.length;
  await screen.actions['ins-stop'](button.button);
  await flush(20);
  assert.equal(instanceOps.length, before, `${label}: stale action must not dispatch into the new library`);
};
const expectDispatch = async (button, label) => {
  const before = instanceOps.length;
  await screen.actions['ins-stop'](button.button);
  await flush(20);
  assert.equal(instanceOps.length, before + 1, `${label}: current action dispatches normally`);
  const op = instanceOps.at(-1);
  assert.equal(op.cmd, 'instances_stop');
  assert.equal(op.req.alias, 'shared');
  assert.equal(S.instances.busy, null);
};

for (const order of ['instances-first', 'settings-first']) {
  test(`concurrent refresh (${order}): switching A -> B advances the scope before B rows are usable`, async () => {
    const oldShared = row('shared', 'old-model', 'running', 6201, 17891);
    const newShared = row('shared', 'new-model', 'running', 7301, 17892);
    const stoppedNew = row('shared', 'new-model', 'stopped');
    reset({ rows: [oldShared], root: 'C:/old-lib' });
    screen.render();
    const oldButton = extractButton(viewEl.innerHTML, 'ins-stop', 'shared');
    const oldScope = String(store.instancesScopeToken());

    deferInstances = true;
    deferSettings = true;
    settingsRoot = 'C:/new-lib';
    const refreshing = store.refresh(['instances', 'settings']);
    await flush(5);
    assert.equal(pendingInstances.length, 1, 'instances_list is in flight');
    assert.equal(pendingSettings.length, 1, 'settings_get is in flight');
    if (order === 'instances-first') {
      // The instances answer describes B while the settings answer is still missing.
      pendingInstances.shift().resolve(payload([newShared], 'C:/new-lib'));
      await flush(20);
      assert.equal(S.instances.library, 'C:/new-lib', 'the B rows arrived first');
      assert.notEqual(String(store.instancesScopeToken()), oldScope, 'B rows advance the scope before settings answers');
      pendingSettings.shift().resolve(settingsFor('C:/new-lib'));
    } else {
      pendingSettings.shift().resolve(settingsFor('C:/new-lib'));
      await flush(20);
      assert.equal(S.settings.library_root, 'C:/new-lib');
      assert.notEqual(String(store.instancesScopeToken()), oldScope, 'settings adoption advances the scope');
      pendingInstances.shift().resolve(payload([newShared], 'C:/new-lib'));
    }
    await refreshing;
    await flush(20);
    assert.equal(S.settings.library_root, 'C:/new-lib');
    assert.equal(S.instances.library, 'C:/new-lib');
    assert.deepEqual(S.instances.rows.map((r) => r.alias), ['shared'], 'the new library rows are current');
    assert.ok(S.instances.rows.every((r) => r.model_alias === 'new-model'), 'only the new library row is kept');

    deferInstances = false;
    deferSettings = false;
    currentInstancesPayload = payload([newShared], 'C:/new-lib');
    await settleScreen(payload([newShared], 'C:/new-lib'));
    await expectRejectedAction(oldButton, 'old A stop button');

    currentInstancesPayload = payload([stoppedNew], 'C:/new-lib');
    await settleScreen(payload([stoppedNew], 'C:/new-lib'));
    const freshButton = extractButton(viewEl.innerHTML, 'ins-stop', 'shared');
    assert.notEqual(freshButton.scope, oldButton.scope, 'the fresh B button has the new scope');
    await expectDispatch(freshButton, 'fresh B stop button');
  });
}

test('partial refresh failure: settings adopt B, a failing engine job leaves no usable old action, and late old settings are discarded', async () => {
  const oldShared = row('shared', 'old-model', 'running', 6201, 17891);
  const newShared = row('shared', 'new-model', 'running', 7301, 17892);
  const stoppedNew = row('shared', 'new-model', 'stopped');
  reset({ rows: [oldShared], root: 'C:/old-lib' });
  screen.render();
  const oldButton = extractButton(viewEl.innerHTML, 'ins-stop', 'shared');
  const oldSnapshot = S.settings; // an earlier settings snapshot from library A

  // An old settings read started before the switch; its answer arrives last.
  deferSettings = true;
  const oldRead = store.refresh(['settings']);
  await flush(5);
  const oldSettingsReq = pendingSettings.shift();
  assert.ok(oldSettingsReq, 'old settings_get is in flight');

  // The new refresh adopts B, then its sibling engines job rejects.
  deferEngines = true;
  settingsRoot = 'C:/new-lib';
  currentSettingsPayload = settingsFor('C:/new-lib');
  const failing = store.refresh(['settings', 'engines']);
  await flush(5);
  assert.equal(pendingSettings.length, 1, 'new settings_get is in flight');
  assert.equal(pendingEngines.length, 1, 'engine_list is in flight');
  pendingSettings.shift().resolve(settingsFor('C:/new-lib'));
  await flush(20);
  assert.equal(S.settings.library_root, 'C:/new-lib', 'settings adopted B before the sibling failed');
  assert.equal(S.instances.rows.length, 0, 'adopting B dropped old-library rows immediately');
  pendingEngines.shift().reject(new Error('synthetic engines failure'));
  await assert.rejects(failing, /synthetic engines failure/);
  await flush();

  // Late settings response from A must not roll the UI back to A.
  deferSettings = false;
  settingsRoot = 'C:/new-lib';
  oldSettingsReq.resolve(settingsFor('C:/old-lib'));
  await oldRead;
  await flush(20);
  assert.equal(S.settings.library_root, 'C:/new-lib', 'late old settings answer was discarded');
  // Nor may a previously adopted snapshot object be re-adopted.
  S.settings = oldSnapshot;
  assert.equal(S.settings.library_root, 'C:/new-lib', 'stale settings snapshot was rejected');

  currentInstancesPayload = payload([newShared], 'C:/new-lib');
  await settleScreen(payload([newShared], 'C:/new-lib'));
  await expectRejectedAction(oldButton, 'old A stop button after partial failure');

  currentInstancesPayload = payload([stoppedNew], 'C:/new-lib');
  await settleScreen(payload([stoppedNew], 'C:/new-lib'));
  const freshButton = extractButton(viewEl.innerHTML, 'ins-stop', 'shared');
  await expectDispatch(freshButton, 'fresh B stop button after partial failure');
});

test('partial refresh failure when the sibling rejects before the settings answer still invalidates old scope', async () => {
  const oldShared = row('shared', 'old-model', 'running', 6201, 17891);
  reset({ rows: [oldShared], root: 'C:/old-lib' });
  screen.render();
  const oldButton = extractButton(viewEl.innerHTML, 'ins-stop', 'shared');

  settingsRoot = 'C:/new-lib';
  currentSettingsPayload = settingsFor('C:/new-lib');
  deferSettings = true;
  enginesFail = true;
  const failing = store.refresh(['settings', 'engines']);
  await assert.rejects(failing, /synthetic engines failure/);
  await flush(5);
  // Settings arrives only after Promise.all already rejected.
  pendingSettings.shift().resolve(settingsFor('C:/new-lib'));
  await flush(20);
  assert.equal(S.settings.library_root, 'C:/new-lib');
  assert.equal(S.instances.rows.length, 0, 'the late settings adoption still drops old rows');
  await settleScreen(payload([row('shared', 'new-model', 'running', 7301, 17892)], 'C:/new-lib'));
  await expectRejectedAction(oldButton, 'old A stop button after early sibling rejection');
});

test('manual refresh before migration activation: late old refresh answers cannot recreate an old action after done', async () => {
  assert.equal(typeof listeners['library://move'], 'function', 'settings.js registered the move listener');
  const oldShared = row('shared', 'old-model', 'running', 6201, 17891);
  const newShared = row('shared', 'new-model', 'running', 7301, 17892);
  reset({ rows: [oldShared], root: 'C:/old-lib' });
  screen.render();
  const oldButton = extractButton(viewEl.innerHTML, 'ins-stop', 'shared');

  // The person clicks manual refresh while the migration is still on the old library.
  deferInstances = true;
  deferSettings = true;
  const manual = store.refresh(['instances', 'settings']);
  await flush(5);
  const manualInstancesReq = pendingInstances.shift();
  const manualSettingsReq = pendingSettings.shift();
  assert.ok(manualInstancesReq && manualSettingsReq, 'manual refresh requests are in flight');

  // Migration activation completes: backend now reports B; done callback invalidates and refreshes settings.
  settingsRoot = 'C:/new-lib';
  currentSettingsPayload = settingsFor('C:/new-lib');
  currentInstancesPayload = payload([newShared], 'C:/new-lib');
  deferSettings = false;
  deferInstances = false;
  listeners['library://move']({ payload: { state: 'done', left_behind: [] } });
  const switched = await flushUntil(() => S.settings?.library_root === 'C:/new-lib');
  assert.equal(switched, true, 'migration activation refreshed settings to B');
  await flush(20);

  // Now the old manual refresh answers arrive late from A.
  manualSettingsReq.resolve(settingsFor('C:/old-lib'));
  manualInstancesReq.resolve(payload([oldShared], 'C:/old-lib'));
  await manual;
  await flush(20);
  assert.equal(S.settings.library_root, 'C:/new-lib', 'late old settings after migration did not roll back');
  assert.ok(!S.instances.rows.some((r) => r.model_alias === 'old-model'), 'late old rows did not land under B');

  await settleScreen(payload([newShared], 'C:/new-lib'));
  assert.ok(!viewEl.innerHTML.includes('old-model'), 'old library model is not drawn');
  await expectRejectedAction(oldButton, 'old A stop button held across migration activation');

  currentInstancesPayload = payload([row('shared', 'new-model', 'stopped')], 'C:/new-lib');
  await settleScreen(payload([row('shared', 'new-model', 'stopped')], 'C:/new-lib'));
  const freshButton = extractButton(viewEl.innerHTML, 'ins-stop', 'shared');
  await expectDispatch(freshButton, 'fresh B stop button after migration activation');
});

test('manual refresh before migration activation: a scope-changed list error clears old actions and recovers for B', async () => {
  const oldShared = row('shared', 'old-model', 'running', 6201, 17891);
  const newShared = row('shared', 'new-model', 'running', 7301, 17892);
  reset({ rows: [oldShared], root: 'C:/old-lib' });
  screen.render();
  const oldButton = extractButton(viewEl.innerHTML, 'ins-stop', 'shared');

  deferInstances = true;
  const moving = store.loadInstances();
  await flush(5);
  pendingInstances.shift().reject(JSON.stringify({ code: 'instance_scope_changed', params: {} }));
  await moving;
  await flush(20);
  assert.equal(S.instances.rows.length, 0, 'a list read during migration clears old rows');
  assert.equal(S.instances.loaded, true);
  await expectRejectedAction(oldButton, 'old A stop button during migration activation');

  // After activation to B, fresh rows and their actions work.
  deferInstances = false;
  settingsRoot = 'C:/new-lib';
  currentSettingsPayload = settingsFor('C:/new-lib');
  S.settings = settingsFor('C:/new-lib');
  currentInstancesPayload = payload([newShared], 'C:/new-lib');
  await store.loadInstances();
  currentInstancesPayload = payload([row('shared', 'new-model', 'stopped')], 'C:/new-lib');
  await settleScreen(payload([row('shared', 'new-model', 'stopped')], 'C:/new-lib'));
  const freshButton = extractButton(viewEl.innerHTML, 'ins-stop', 'shared');
  await expectDispatch(freshButton, 'fresh B stop button after migration recovery');
});

test('github://state late settings reply after A -> B switch cannot overwrite B settings or clear B instances', async () => {
  assert.equal(typeof listeners['github://state'], 'function', 'store wire registered the github listener');
  const oldShared = row('shared', 'old-model', 'running', 6201, 17891);
  const newShared = row('shared', 'new-model', 'running', 7301, 17892);
  const stoppedNew = row('shared', 'new-model', 'stopped');
  reset({ rows: [oldShared], root: 'C:/old-lib' });
  screen.render();
  const oldButton = extractButton(viewEl.innerHTML, 'ins-stop', 'shared');

  // The github listener starts its own settings read while the backend is still on A.
  deferSettings = true;
  listeners['github://state']({ payload: { state: 'signed_in' } });
  await flush(10);
  assert.equal(pendingSettings.length, 1, 'the github listener issued settings_get');
  const lateSettingsReq = pendingSettings.shift();

  // The active library switches A -> B while that read is still in flight (host has no library_generation).
  const newSaved = { repo: 'org/new', file: 'new-model.gguf', engine: 'llama_cpp' };
  const oldSaved = { repo: 'org/old', file: 'old-model.gguf', engine: 'llama_cpp' };
  settingsRoot = 'C:/new-lib';
  currentSettingsPayload = { ...settingsFor('C:/new-lib'), current_model: JSON.parse(JSON.stringify(newSaved)) };
  deferSettings = false;
  await store.refresh(['settings']);
  assert.deepEqual(S.current, newSaved, 'adopting B reconciled its saved model');
  currentInstancesPayload = payload([newShared], 'C:/new-lib');
  await store.loadInstances();
  assert.equal(S.settings.library_root, 'C:/new-lib');
  assert.equal(S.instances.library, 'C:/new-lib');
  const scopeBeforeLate = String(store.instancesScopeToken());

  // The old A reply now answers the github listener; it must be discarded, not adopted as a new switch.
  lateSettingsReq.resolve({ ...settingsFor('C:/old-lib'), current_model: JSON.parse(JSON.stringify(oldSaved)) });
  await flush(30);
  assert.equal(S.settings.library_root, 'C:/new-lib', 'late old settings reply did not overwrite B settings');
  assert.deepEqual(S.settings.current_model, newSaved, 'late old settings did not replace B saved model');
  assert.deepEqual(S.current, newSaved, 'late old settings did not replace B selection');
  assert.ok(!S.settings.library_generation, 'the shipped host shape carries no generation');
  assert.equal(S.instances.library, 'C:/new-lib', 'B instance library stayed current');
  assert.equal(S.instances.loaded, true, 'B instances were not cleared or left unloaded');
  assert.deepEqual(S.instances.rows.map((r) => r.model_alias), ['new-model'], 'B rows stayed');
  assert.equal(String(store.instancesScopeToken()), scopeBeforeLate, 'the stale reply did not advance/clear B scope');
  await expectRejectedAction(oldButton, 'old A stop button after late github settings reply');

  currentInstancesPayload = payload([stoppedNew], 'C:/new-lib');
  await settleScreen(payload([stoppedNew], 'C:/new-lib'));
  const freshButton = extractButton(viewEl.innerHTML, 'ins-stop', 'shared');
  await expectDispatch(freshButton, 'fresh B stop button after late github settings reply');
});

test('github://state settings reply for the current library still applies normally', async () => {
  const currentShared = row('shared', 'new-model', 'running', 7301, 17892);
  reset({ rows: [currentShared], root: 'C:/new-lib' });
  const savedModel = { repo: 'org/current', file: 'current-model.gguf', engine: 'llama_cpp' };
  currentSettingsPayload = { ...settingsFor('C:/new-lib'), network_source: 'default', github_token: { saved: false } };
  S.settings = { ...currentSettingsPayload };
  S.current = null;
  screen.render();
  const scopeBefore = String(store.instancesScopeToken());

  deferSettings = true;
  listeners['github://state']({ payload: { state: 'signed_in' } });
  await flush(10);
  assert.equal(pendingSettings.length, 1, 'the github listener issued settings_get');
  const currentReq = pendingSettings.shift();
  const currentReply = { ...settingsFor('C:/new-lib'), network_source: 'manual', github_token: { saved: true, source: 'store' }, current_model: JSON.parse(JSON.stringify(savedModel)) };
  currentSettingsPayload = currentReply;
  currentReq.resolve(currentReply);
  await flush(30);
  assert.equal(S.settings.library_root, 'C:/new-lib');
  assert.equal(S.settings.network_source, 'manual', 'the current settings reply updated the store');
  assert.equal(S.settings.github_token.saved, true, 'the github fields from the reply are visible');
  assert.deepEqual(S.current, savedModel, 'a current settings reply still reconciles the saved model');
  assert.equal(S.instances.library, 'C:/new-lib');
  assert.deepEqual(S.instances.rows.map((r) => r.model_alias), ['new-model'], 'current settings reply leaves instance rows intact');
  assert.equal(String(store.instancesScopeToken()), scopeBefore, 'current settings reply does not invalidate the scope');
});

for (const order of ['refresh-first', 'github-first']) {
  test(`overlapping refresh + github settings reads reconcile the saved model (${order})`, async () => {
    const savedModel = { repo: 'org/saved', file: 'saved-model.gguf', engine: 'llama_cpp', library_id: 'local/saved/saved-model.gguf' };
    reset({ rows: [row('shared', 'new-model')], root: 'C:/new-lib' });
    S.current = null;
    S.settings = settingsFor('C:/new-lib'); // page copy starts without current_model
    currentSettingsPayload = { ...settingsFor('C:/new-lib'), current_model: JSON.parse(JSON.stringify(savedModel)) };

    deferSettings = true;
    const refreshing = store.refresh(['settings']);
    await flush(10);
    assert.equal(pendingSettings.length, 1, 'refresh settings read is in flight');
    listeners['github://state']({ payload: { state: 'signed_in' } });
    await flush(10);
    assert.equal(pendingSettings.length, 2, 'github://state started a second settings read');
    const refreshReq = pendingSettings.shift();
    const githubReq = pendingSettings.shift();
    const reply = () => ({ ...settingsFor('C:/new-lib'), current_model: JSON.parse(JSON.stringify(savedModel)) });
    if (order === 'refresh-first') {
      refreshReq.resolve(reply());
      await flush(20);
      githubReq.resolve(reply());
    } else {
      githubReq.resolve(reply());
      await flush(20);
      refreshReq.resolve(reply());
    }
    await flush(30);
    await refreshing;
    await flush(20);
    assert.equal(S.settings.library_root, 'C:/new-lib');
    assert.deepEqual(S.settings.current_model, savedModel, 'the adopted settings snapshot keeps the saved model');
    assert.deepEqual(S.current, savedModel, 'the winning settings read reconciled S.current');
    assert.equal(S.instances.library, 'C:/new-lib');
    assert.equal(S.instances.rows.length, 1, 'B instance rows stayed current');
  });
}

test('host-provided library_generation: stale settings/actions reject while the new generation works', async () => {
  const oldShared = row('shared', 'old-model', 'running', 6201, 17891);
  const newShared = row('shared', 'new-model', 'running', 7301, 17892);
  reset({ rows: [oldShared], root: 'C:/old-lib', generation: 1 });
  currentSettingsPayload = settingsFor('C:/old-lib', 1);
  currentInstancesPayload = payload([oldShared], 'C:/old-lib', 1);
  await store.loadInstances();
  screen.render();
  const oldButton = extractButton(viewEl.innerHTML, 'ins-stop', 'shared');
  assert.equal(oldButton.dataset.library, 'C:/old-lib');
  assert.equal(oldButton.dataset.libraryGeneration, '1');
  const oldGenerationSettings = S.settings;

  // Switch to B generation 2 through a refresh settings answer.
  settingsRoot = 'C:/new-lib';
  currentSettingsPayload = settingsFor('C:/new-lib', 2);
  await store.refresh(['settings']);
  assert.equal(S.settings.library_root, 'C:/new-lib');
  assert.equal(S.settings.library_generation, 2);
  // A previously adopted generation-1 settings object cannot roll it back.
  S.settings = oldGenerationSettings;
  assert.equal(S.settings.library_root, 'C:/new-lib');
  assert.equal(S.settings.library_generation, 2);

  currentInstancesPayload = payload([newShared], 'C:/new-lib', 2);
  await store.loadInstances();
  assert.equal(S.instances.libraryGeneration, 2);
  await expectRejectedAction(oldButton, 'old generation-1 stop button');

  currentInstancesPayload = payload([row('shared', 'new-model', 'stopped')], 'C:/new-lib', 2);
  await settleScreen(payload([row('shared', 'new-model', 'stopped')], 'C:/new-lib', 2));
  const freshButton = extractButton(viewEl.innerHTML, 'ins-stop', 'shared');
  assert.equal(freshButton.dataset.library, 'C:/new-lib');
  assert.equal(freshButton.dataset.libraryGeneration, '2');
  await expectDispatch(freshButton, 'fresh generation-2 stop button');
  assert.equal(instanceOps.at(-1).req.library, 'C:/new-lib', 'the action carries the listed library');
  assert.equal(instanceOps.at(-1).req.library_generation, 2, 'the action carries the listed generation');
});
