// Settings -> Pi Agent component: shows the pinned/installed version and the download size, and uninstalls with the
// backend command, updating the card; unsupported platforms say so. Synthetic DOM and in-memory backend only.
// Run: node --test tools/test-settings-pi.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

const en = JSON.parse(readFileSync(new URL('../ui/i18n/en.json', import.meta.url), 'utf8'));
const zh = JSON.parse(readFileSync(new URL('../ui/i18n/zh-CN.json', import.meta.url), 'utf8'));
const js = (name) => new URL('../ui/js/' + name, import.meta.url).href;

globalThis.window = globalThis;
globalThis.matchMedia = () => ({ matches: true });
globalThis.addEventListener = () => {};
globalThis.requestAnimationFrame = (fn) => { fn(0); return 1; };
globalThis.cancelAnimationFrame = () => {};
globalThis.setTimeout = () => 1;
globalThis.clearTimeout = () => {};
globalThis.setInterval = () => 1;
globalThis.clearInterval = () => {};
globalThis.MutationObserver = class { observe() {} disconnect() {} };
globalThis.getComputedStyle = () => ({ getPropertyValue: () => '' });
globalThis.HTMLDialogElement = class {};
globalThis.CSS = { escape: (s) => String(s) };
globalThis.location = { hash: '#/settings' };

function fakeEl(extra = {}) {
  return {
    classList: { add() {}, remove() {}, contains: () => false, toggle() {} },
    style: { setProperty() {} }, dataset: {}, children: [], offsetWidth: 0, open: false, isConnected: true,
    append() {}, remove() {}, animate: () => ({ finished: Promise.resolve(), cancel() {} }),
    addEventListener() {}, setAttribute() {}, getAttribute: () => null, removeAttribute() {},
    querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => false,
    focus() {}, select() {}, matches: () => false, showPopover() {}, hidePopover() {}, showModal() {}, close() {},
    replaceChildren() {}, replaceWith() {}, textContent: '', innerHTML: '',
    ...extra,
  };
}

const toasts = [];
const toastHost = fakeEl({ append: (el) => { toasts.push(el); } });
const project = fakeEl({ id: 'settings-project', open: false });
const projectBody = fakeEl({ id: 'project-body' });
const main = { scrollTop: 0 };
const settingsView = fakeEl({ id: 'settings-view' });
globalThis.document = {
  documentElement: { lang: 'en', dataset: {}, style: { setProperty() {} } },
  hidden: false, activeElement: null,
  addEventListener() {},
  querySelector: (s) => {
    if (s === '[data-view=settings]') return settingsView;
    if (s === '#toasts') return toastHost;
    if (s === '#main') return main;
    if (s === '#project-body') return projectBody;
    if (s === '#settings-project') return project;
    return null;
  },
  querySelectorAll: () => [],
  createElement: () => fakeEl(),
  body: fakeEl(),
  getElementById: () => null,
};

const clone = (v) => structuredClone(v);
let status = {
  installed: false, supported: true, state: 'not_installed', pinned_version: '1.12.0', version: null, exe: null,
  dir: 'C:\\Plinth\\components\\pi\\1.12.0\\windows-x64', component_dir: 'C:\\Plinth\\components\\pi',
  platform: 'windows-x64', license: null, download_bytes: 62_104_500,
  asset: { name: 'pi-windows-x64.zip', url: 'https://github.com/earendil-works/pi/releases/download/v1.12.0/pi-windows-x64.zip', size: 62_104_500, sha256: 'e5a6085dabaeb534bf3893efab2976c56513dc14b61434e8e70c62af624950ee' },
};
let failUninstall = null;
const calls = [];
globalThis.window.__TAURI__ = {
  core: {
    invoke: async (cmd, args) => {
      const req = args?.req || {};
      calls.push([cmd, clone(req)]);
      if (cmd === 'settings_get') return {};
      if (cmd === 'settings_set') return {};
      if (cmd === 'pi_component_status') return clone(status);
      if (cmd === 'pi_component_uninstall') {
        if (failUninstall) throw failUninstall;
        const removed = status.installed;
        status = { ...status, installed: false, state: 'not_installed', version: null, exe: null };
        return { removed, status: clone(status) };
      }
      if (cmd === 'download_cancel') return null;
      return {};
    },
  },
  event: { listen: async () => () => {} },
};

const I = await import(js('i18n.js'));
I.setCatalogs({ en, 'zh-CN': zh });
I.setLanguage('en');
const store = await import(js('store.js'));
const piComp = await import(js('pi-component.js'));
const settings = await import(js('screens/settings.js'));
const { S } = store;
const settle = async () => { for (let i = 0; i < 8; i++) await new Promise((r) => setImmediate(r)); };
const html = () => settingsView.innerHTML;

async function reset(next, error = null) {
  status = clone(next);
  failUninstall = error;
  piComp.reset();
  calls.length = 0;
  toasts.length = 0;
  S.settings = {};
  settings.render();
  await settle();
  settings.render();
  await settle();
}

const base = () => ({
  installed: false, supported: true, state: 'not_installed', pinned_version: '1.12.0', version: null, exe: null,
  dir: 'C:\\Plinth\\components\\pi\\1.12.0\\windows-x64', component_dir: 'C:\\Plinth\\components\\pi',
  platform: 'windows-x64', license: null, download_bytes: 62_104_500,
  asset: { name: 'pi-windows-x64.zip', url: 'https://example.invalid', size: 62_104_500, sha256: 'e5a6085dabaeb534bf3893efab2976c56513dc14b61434e8e70c62af624950ee' },
});

test('the Settings card shows the pinned version and size before install, and the installed version with Uninstall after', async () => {
  await reset(base());
  assert.match(html(), /Pi Agent component/);
  assert.match(html(), /1\.12\.0/);
  assert.match(html(), /62 MB/);
  assert.match(html(), /Not installed/);
  assert.equal(calls.filter(([c]) => c === 'pi_component_status').length >= 1, true, 'reads the component status');
  assert.ok(!html().includes('data-action="pi-settings-uninstall"'), 'no Uninstall before anything is installed');

  await reset({ ...base(), installed: true, state: 'installed', version: '1.12.0', exe: 'C:\\Plinth\\components\\pi\\1.12.0\\windows-x64\\pi.exe', license: 'C:\\Plinth\\components\\pi\\1.12.0\\windows-x64\\LICENSE' });
  assert.match(html(), /Installed/);
  assert.match(html(), /1\.12\.0/);
  assert.match(html(), /data-action="pi-settings-uninstall"/);
  assert.match(html(), /Uninstall/);

  await settings.actions['pi-settings-uninstall']();
  await settle();
  assert.equal(calls.filter(([c]) => c === 'pi_component_uninstall').length, 1);
  assert.equal(status.installed, false);
  assert.ok(toasts.some((t) => /Pi component removed/.test(t.innerHTML)), 'uninstall reports success');
  settings.render();
  assert.match(html(), /Not installed/);
  assert.ok(!html().includes('data-action="pi-settings-uninstall"'));
});

test('a refused uninstall keeps the installed state and says the error', async () => {
  await reset({ ...base(), installed: true, state: 'installed', version: '1.12.0', exe: 'C:\\Plinth\\components\\pi\\1.12.0\\windows-x64\\pi.exe' }, JSON.stringify({ code: 'lib_move_in_progress', params: {} }));
  await settings.actions['pi-settings-uninstall']();
  await settle();
  assert.equal(status.installed, true);
  assert.ok(toasts.some((t) => /could not be removed/.test(t.innerHTML)));
  settings.render();
  assert.match(html(), /Installed/);
  assert.match(html(), /data-action="pi-settings-uninstall"/);
});

test('an unsupported platform says so and offers neither download nor uninstall', async () => {
  await reset({ ...base(), supported: false, state: 'unsupported', platform: null, asset: null, download_bytes: 0 });
  assert.match(html(), /Not supported/);
  assert.match(html(), /no pinned Pi component/);
  assert.ok(!html().includes('data-action="pi-settings-uninstall"'));
});

test('the component card has both languages', () => {
  for (const key of ['settings.pi_title', 'settings.pi_intro', 'settings.pi_installed', 'settings.pi_not_installed', 'settings.pi_version', 'settings.pi_size', 'settings.pi_uninstall', 'settings.pi_download_hint']) {
    assert.equal(typeof en[key], 'string', `en ${key}`);
    assert.equal(typeof zh[key], 'string', `zh ${key}`);
    assert.ok(en[key].trim() && zh[key].trim());
  }
  for (const code of ['pi_unavailable', 'pi_failed', 'pi_target_unsupported', 'pi_session_failed', 'pi_temporary_unsupported', 'pi_context_too_small', 'pi_workspace_unsupported']) {
    for (const part of ['what', 'why']) {
      assert.ok(en[`msg.${code}.${part}`], `en msg.${code}.${part}`);
      assert.ok(zh[`msg.${code}.${part}`], `zh msg.${code}.${part}`);
    }
  }
});
