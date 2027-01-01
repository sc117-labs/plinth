// Pi Agent mode in the chat page: per-conversation switch (saved through the existing settings command), beta note,
// optional component download with size, progress and cancel, always-visible working folder, local-only and
// context >= 8192 entry checks, shared web search switch and destination line, temporary conversation restriction,
// and bilingual fixed errors.
// Run: node --test tools/test-chat-pi.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { beforeEach, test } from 'node:test';
import { chatPage, gate, MODEL, TARGET } from './chat-harness.mjs';

const h = await chatPage();
const { S, chat, chats, i18n, fake, $, settle, act } = h;
const pi = await h.load('screens/chat/pi.js');
const piComp = await h.load('pi-component.js');
const targets = await h.load('screens/chat/targets.js');
const tools = await h.load('screens/chat/tools.js');

const PI_MODEL = { ...MODEL, ctx: 8192 };
const CLOUD = { kind: 'service', service_id: 'ref-a', model: 'gpt-5-mini', instance_alias: null, host: 'api.example.com' };
const SERVICE = { baseUrl: 'https://api.example.com/v1', model: 'gpt-5-mini', keyRef: 'ref-a' };

beforeEach(async () => {
  fake.reset();
  delete fake.pi_component_status;
  delete fake.pi_component_install;
  delete fake.pi_component_uninstall;
  piComp.reset();
  for (const u of chats.undos.splice(0)) clearTimeout(u.timer);
  chats.list.items.length = chats.temporary.length = 0;
  Object.assign(chats.list, { next: null, loading: false, loaded: false, error: null });
  Object.assign(chats.search, { query: '', items: [], next: null, loading: false, error: null });
  Object.assign(chats.store, { status: null, asking: null, seen: new Set() });
  chats.live.clear();
  i18n.setLanguage('en');
  S.instance = { ...PI_MODEL };
  S.settings = { data_dir: 'C:\\PlinthData' };
  chats.start();
  Object.assign(S.chat, {
    draft: '', attachments: [], queue: [], error: null, temporary: false, editing: null, busy: false, sending: false,
    compacting: null, unsaved: null, doing: null, attachError: null, queueDraining: false, gone: false,
  });
  chat.render();
  await settle();
});

const panel = () => $('#chat-part-pi-panel');
const part = () => $('#chat-part-pi');
const radio = (mode) => part().querySelector(`[data-pi-mode="${mode}"]`);
const switchTo = async (mode) => {
  const input = radio(mode);
  assert.ok(input, `mode radio ${mode}`);
  input.checked = true;
  chat.onChange({ target: input });
  await settle();
  await settle();
};
const savedSettings = () => h.calls('chats_set_settings').at(-1);
const why = () => $('#chat-why')?.textContent ?? '';
const installed = () => { fake.piInstalled = true; };
const readyConv = async (more = {}) => {
  installed();
  await targets.readService();
  return h.open([['q', 'a']], { target: TARGET, ...more });
};

test('default is ordinary Chat; switching saves mode=pi per conversation through chats_set_settings and marks beta with read-only tools', async () => {
  const c = await h.open([['q', 'a']], { target: TARGET });
  assert.equal(radio('chat').checked, true);
  assert.equal(radio('pi').checked, false);
  assert.equal(panel().querySelector('.chat-pi-panel'), null);
  assert.match(part().textContent, /Beta/i);

  await switchTo('pi');
  assert.equal(fake.conversations.get(c.id).settings.mode, 'pi');
  assert.deepEqual(savedSettings(), { id: c.id, settings: { mode: 'pi', params: {} } });
  assert.equal(radio('pi').checked, true);
  assert.ok(panel().querySelector('.chat-pi-panel'), 'Pi panel is shown');
  assert.match(part().textContent, /beta/i);
  assert.match(panel().textContent, /Reads inside the folder/i);
  assert.equal(h.calls('pi_component_install').length, 0, 'switching never downloads the component automatically');

  // Another conversation stays in ordinary chat; switching back is saved the same way.
  const other = fake.seed({ title: 'Other', target: TARGET, turns: [] });
  await chats.open(other.id);
  await settle();
  assert.equal(radio('chat').checked, true);
  assert.equal(other.settings.mode ?? 'chat', 'chat');
  await chats.open(c.id);
  await settle();
  assert.equal(radio('pi').checked, true, 'the mode is persistent for that conversation');
  await switchTo('chat');
  assert.equal(pi.modeOf(S.chat), 'chat');
  assert.equal(savedSettings().settings.mode, 'chat');
  assert.equal(panel().querySelector('.chat-pi-panel'), null);
});

test('temporary conversations cannot switch to Pi and say why', async () => {
  const c = await h.open([['q', 'a']], { target: TARGET, temporary: true });
  const input = radio('pi');
  assert.ok(input.disabled, 'the Pi choice is disabled for a temporary conversation');
  assert.match(part().textContent, /Temporary chats can't use Pi Agent/i);
  const ok = await pi.setMode(S.chat, 'pi');
  assert.equal(ok, false);
  assert.equal(h.calls('chats_set_settings').length, 0);
  // The backend code is readable in both languages too.
  for (const lang of ['en', 'zh-CN']) {
    i18n.setLanguage(lang);
    const text = i18n.msgText({ code: 'pi_temporary_unsupported', params: {} });
    assert.doesNotMatch(text, /^pi_temporary_unsupported$/);
    assert.ok(text.length > 10);
  }
  i18n.setLanguage('en');
  assert.ok(c.id > 0);
});

test('the component says its size, downloads only on click, shows progress, cancels via download_cancel, and finishes installed', async () => {
  await h.open([['q', 'a']], { target: TARGET });
  await switchTo('pi');
  const sizeText = part().textContent;
  assert.match(sizeText, /62 MB/, 'the download size is stated at the switch');
  assert.match(sizeText, /not installed/i);
  assert.ok(part().querySelector('[data-action="pi-install"]'), 'a download button is offered');
  assert.equal(h.calls('pi_component_install').length, 0, 'nothing downloaded automatically');
  assert.equal($('#chat-send').getAttribute('aria-disabled'), 'true', 'sending waits for the component');

  await act('pi-install');
  assert.equal(h.calls('pi_component_install').length, 1);
  const taskId = fake.piTask;
  assert.ok(taskId, 'the command returned a task id');
  assert.ok(part().querySelector('#pi-install-bar'), 'progress bar appears');
  assert.ok(part().querySelector('[data-action="pi-install-cancel"]'));
  fake.emit('task://progress', {
    task_id: taskId, kind: 'pi', step: 'download', state: 'running', pct: 0.5,
    bytes_done: 31_052_250, bytes_total: 62_104_500, ts_ms: 1,
  });
  await settle();
  assert.equal(part().querySelector('#pi-install-bar').dataset.p, '0.500');
  assert.match(part().textContent, /50%/);

  await act('pi-install-cancel');
  assert.deepEqual(h.calls('download_cancel'), [{ task_id: taskId }]);
  fake.emit('task://progress', { task_id: taskId, kind: 'pi', step: 'download', state: 'cancelled', pct: 0.5, ts_ms: 2 });
  await settle();
  assert.match(part().textContent, /cancelled/i);
  assert.ok(part().querySelector('[data-action="pi-install"]'), 'can download again after cancelling');

  await act('pi-install');
  const second = fake.piTask;
  assert.notEqual(second, taskId);
  fake.piInstalled = true;
  fake.emit('task://progress', { task_id: second, kind: 'pi', step: 'download', state: 'done', pct: 1, status: fake.piStatus(), ts_ms: 3 });
  await settle();
  assert.match(panel().textContent, /Pi 1\.12\.0 is installed|is installed/i);
  assert.equal(part().querySelector('[data-action="pi-install"]'), null);
  assert.equal($('#chat-send').getAttribute('aria-disabled'), null, 'sending is enabled once installed');
  assert.ok($('#chat-part-tools #chat-tools-button'), 'the tools button is available in Pi mode');
});

test('working folder is always visible in Pi mode, picker chooses it, and Use default clears it back to the managed folder', async () => {
  await readyConv();
  await switchTo('pi');
  const ws = () => panel().querySelector('.chat-pi-workspace');
  assert.ok(ws(), 'working folder is shown in the panel');
  assert.match(ws().textContent, /Working folder/);
  assert.match(ws().textContent, /Default \(managed empty folder\)/);
  assert.match(ws().textContent, /C:\\PlinthData\\agent-workspaces\\/, 'default path is shown for an existing conversation');
  assert.ok(ws().querySelector('[data-action="pi-workspace-default"]').disabled, 'Use default is disabled when already default');

  fake.pickedFolder = 'C:\\Synthetic\\Project Folder';
  await act('pi-workspace-pick');
  assert.equal(savedSettings().settings.mode, 'pi');
  assert.equal(savedSettings().settings.workspace, 'C:\\Synthetic\\Project Folder');
  assert.equal(fake.conversations.get(S.chat.cid).settings.workspace, 'C:\\Synthetic\\Project Folder');
  assert.match(ws().textContent, /Project Folder/);
  assert.match(ws().textContent, /C:\\Synthetic\\Project Folder/);
  assert.equal(ws().querySelector('[data-action="pi-workspace-default"]').disabled, false);

  await act('pi-workspace-default');
  assert.equal(savedSettings().settings.workspace, null, 'default is saved explicitly as null so the backend drops the old path');
  assert.equal(fake.conversations.get(S.chat.cid).settings.workspace, null);
  assert.equal(ws().querySelector('[data-action="pi-workspace-default"]').disabled, true);

  // Choosing nothing (dialog cancelled) does not save anything.
  const before = h.calls('chats_set_settings').length;
  fake.pickedFolder = null;
  await act('pi-workspace-pick');
  assert.equal(h.calls('chats_set_settings').length, before);
});

test('Pi mode refuses cloud targets with the reason and ways to switch, and keeps the conversation in Pi mode', async () => {
  installed();
  fake.service = { ...SERVICE };
  await targets.readService();
  await h.open([['q', 'a']], { target: CLOUD, settings: { mode: 'pi', params: {} } });
  await settle();
  await settle();
  assert.match(why(), /supports local models only/i);
  assert.match(why(), /cloud services are not connected/i);
  assert.ok($('#chat-why').querySelector('[data-action="chat-models"]'), 'choose another model');
  assert.ok($('#chat-why').querySelector('[data-action="chat-pick-running"]'), 'or use the running local model');
  assert.ok($('#chat-why').querySelector('[data-action="pi-mode-chat"]'), 'or switch back to Chat');
  assert.equal($('#chat-send').getAttribute('aria-disabled'), 'true');

  await act('chat-pick-running');
  await settle();
  assert.equal(fake.conversations.get(S.chat.cid).target.kind, 'local');
  assert.equal(why().includes('supports local models only'), false, 'choosing the local model clears the cloud hindrance');
});

test('Pi mode refuses a context below 8192, says where to change it, and accepts 8192', async () => {
  installed();
  S.instance = { ...MODEL, ctx: 4096 };
  await targets.readService();
  await h.open([['q', 'a']], { target: TARGET, settings: { mode: 'pi', params: {} } });
  await settle();
  await settle();
  assert.match(why(), /at least 8192 tokens/i);
  assert.match(why(), /4096/);
  const goto = $('#chat-why').querySelector('[data-action="goto"]');
  assert.ok(goto, 'a button opens where the context length is changed');
  assert.match(goto.dataset.to, /^models\/params\//);
  assert.equal($('#chat-send').getAttribute('aria-disabled'), 'true');

  S.instance = { ...PI_MODEL };
  chats.changed();
  await settle();
  assert.equal(why().includes('at least 8192 tokens'), false);
  assert.equal($('#chat-send').getAttribute('aria-disabled'), null);
});

test('Pi mode shows the web search switch and destination line from the shared tools menu; Chat mode keeps them', async () => {
  installed();
  fake.search = { provider: 'brave', key: 'BSA-made-up-key-0123456789' };
  Object.assign(tools.lib, { loaded: false, loading: null, error: null, search: { configured: false, provider: 'auto', host: 'www.bing.com', has_key: false, keys: {}, providers: [] }, mcp: [] });
  await targets.readService();
  await h.open([['q', 'a']], { target: TARGET, settings: { mode: 'pi', params: {}, workspace: 'C:\\Synthetic\\Project Folder' }, tools: { search: true, mcp: [] } });
  await settle();
  await tools.ensure();
  await settle();
  assert.equal(tools.searchOn(S.chat), true);
  assert.ok($('#chat-part-tools #chat-tools-button'), 'the tools button is shown in Pi mode');
  assert.match($('#chat-part-dest').textContent, /api\.search\.brave\.com/, 'Pi mode shows where search words go');
  await act('chat-tools-open');
  const box = $('#chat-tools');
  assert.ok(box.querySelector('#chat-tools-search'), 'the web search checkbox is in the Pi tools menu');
  assert.match(box.textContent, /api\.search\.brave\.com/);
  assert.match(box.textContent, /Brave Search/);

  await switchTo('chat');
  await settle();
  assert.ok($('#chat-tools-button'), 'the tools switch stays in ordinary Chat');
  await tools.ensure();
  await settle();
  assert.equal(tools.searchOn(S.chat), true);
  assert.match($('#chat-part-dest').textContent, /api\.search\.brave\.com/);
});

test('switching modes is blocked while a reply is written; changing settings is not', async () => {
  await readyConv();
  await h.say('first');
  const input = radio('pi');
  assert.ok(input.disabled, 'the mode switch is disabled while generating');
  const ok = await pi.setMode(S.chat, 'pi');
  assert.equal(ok, false);
  assert.equal(S.chat.meta?.settings?.mode ?? 'chat', 'chat');
  fake.end(S.chat.cid, 'done');
  await settle();
  assert.equal(radio('pi').disabled, false);
});

test('every fixed Pi error code has readable English and Chinese what/why text', () => {
  const source = readFileSync(new URL('../../plinth-core/src/msg.rs', import.meta.url), 'utf8');
  const codes = [...source.matchAll(/^\s*(Pi\w+)\s*=\s*"([a-z0-9_]+)"/gm)].map(([, , code]) => code);
  assert.ok(codes.includes('pi_unavailable') && codes.includes('pi_context_too_small') && codes.includes('pi_temporary_unsupported'));
  const en = JSON.parse(readFileSync(new URL('../ui/i18n/en.json', import.meta.url), 'utf8'));
  const zh = JSON.parse(readFileSync(new URL('../ui/i18n/zh-CN.json', import.meta.url), 'utf8'));
  for (const code of codes) {
    for (const cat of [en, zh]) {
      for (const part of ['what', 'why']) {
        const key = `msg.${code}.${part}`;
        assert.equal(typeof cat[key], 'string', `${key} exists`);
        assert.ok(cat[key].trim().length > 3, `${key} is readable`);
      }
    }
    for (const lang of ['en', 'zh-CN']) {
      i18n.setLanguage(lang);
      const text = i18n.msgText({ code, params: { context: 4096, needed: 8192, path: 'C:/tmp/ws' } });
      assert.ok(text.length > 10, `${lang} ${code}`);
      assert.doesNotMatch(text, /\{[a-z]+\}/, `${lang} ${code} has no raw placeholder: ${text}`);
      assert.notEqual(text, code, `${lang} ${code} is not just the code`);
    }
  }
  i18n.setLanguage('en');
  const zhText = (i18n.setLanguage('zh-CN'), i18n.msgText({ code: 'pi_context_too_small', params: { context: 4096, needed: 8192 } }));
  assert.match(zhText, /8192/);
  assert.match(zhText, /上下文/);
  i18n.setLanguage('en');
});

test('a failed install shows the backend error and can be retried', async () => {
  await h.open([['q', 'a']], { target: TARGET });
  await switchTo('pi');
  fake.fail.pi_component_install = { code: 'pi_failed', params: {} };
  await act('pi-install');
  assert.match(part().textContent, /Pi is not answering|not answering/i);
  assert.ok(part().querySelector('[data-action="pi-install"]'), 'download button stays for retry');
  assert.equal(piComp.piComponent.task, null);
});

test('a terminal progress event before the install answer is not resurrected as running', async () => {
  await h.open([['q', 'a']], { target: TARGET });
  await switchTo('pi');
  const g = gate(), orig = fake.pi_component_install.bind(fake);
  let answer = null;
  fake.pi_component_install = () => { answer = orig(); return g.wait.then(() => answer); };
  const pending = chat.actions['pi-install']();
  await settle();
  assert.ok(answer?.task_id, 'the task id was named before the held answer');
  fake.emit('task://progress', { task_id: answer.task_id, kind: 'pi', step: 'download', state: 'error', error: { code: 'pi_failed', params: {} }, ts_ms: 1 });
  await settle();
  assert.equal(piComp.piComponent.task, null);
  assert.match(part().textContent, /Pi is not answering|not answering/i);
  g.open();
  await pending;
  await settle();
  assert.equal(piComp.piComponent.task, null, 'the late install answer does not recreate the finished task');
  assert.match(part().textContent, /Pi is not answering|not answering/i);
  assert.ok(part().querySelector('[data-action="pi-install"]'), 'retry stays available');
  fake.pi_component_install = orig;
  await act('pi-install');
  assert.ok(piComp.piComponent.task, 'a fresh install can start after the early error');
});

test('the component status is refetched when the active library root changes', async () => {
  await readyConv();
  await switchTo('pi');
  const before = h.calls('pi_component_status').length;
  assert.ok(before >= 1);
  assert.match(panel().textContent, /is installed/i);
  fake.piInstalled = false;
  S.settings = { ...S.settings, library_root: 'C:\\AnotherLibrary' };
  chats.changed();
  await settle();
  await settle();
  assert.ok(h.calls('pi_component_status').length > before, 'a different active library asks the status again');
  assert.match(part().textContent, /not installed/i);
  assert.ok(part().querySelector('[data-action="pi-install"]'));
});

test('done before the install answer is not resurrected as running', async () => {
  await h.open([['q', 'a']], { target: TARGET });
  await switchTo('pi');
  const g = gate(), orig = fake.pi_component_install.bind(fake);
  let answer = null;
  fake.pi_component_install = () => { answer = orig(); return g.wait.then(() => answer); };
  const pending = chat.actions['pi-install']();
  await settle();
  fake.piInstalled = true;
  fake.emit('task://progress', { task_id: answer.task_id, kind: 'pi', step: 'download', state: 'done', pct: 1, status: fake.piStatus(), ts_ms: 1 });
  await settle();
  assert.equal(piComp.piComponent.task, null);
  assert.match(panel().textContent, /is installed/i);
  g.open();
  await pending;
  await settle();
  assert.equal(piComp.piComponent.task, null, 'the late answer does not recreate a completed task');
  assert.match(panel().textContent, /is installed/i);
  assert.equal(part().querySelector('[data-action="pi-install"]'), null);
});

test('cancelled before the install answer is not resurrected as running', async () => {
  await h.open([['q', 'a']], { target: TARGET });
  await switchTo('pi');
  const g = gate(), orig = fake.pi_component_install.bind(fake);
  let answer = null;
  fake.pi_component_install = () => { answer = orig(); return g.wait.then(() => answer); };
  const pending = chat.actions['pi-install']();
  await settle();
  fake.emit('task://progress', { task_id: answer.task_id, kind: 'pi', step: 'download', state: 'cancelled', pct: 0.1, ts_ms: 1 });
  await settle();
  assert.equal(piComp.piComponent.task, null);
  assert.match(part().textContent, /cancelled/i);
  g.open();
  await pending;
  await settle();
  assert.equal(piComp.piComponent.task, null, 'the late answer does not recreate a cancelled task');
  assert.ok(part().querySelector('[data-action="pi-install"]'), 'download can be started again');
  delete fake.pi_component_install;
  await act('pi-install');
  assert.ok(piComp.piComponent.task);
});

test('an install finishing after the active library switched is discarded and the new library stays on its own state', async () => {
  S.settings = { ...S.settings, library_root: 'C:\\OldLib' };
  await h.open([['q', 'a']], { target: TARGET });
  await switchTo('pi');
  const baseStatus = fake.piStatus.bind(fake);
  fake.pi_component_status = () => ({ ...baseStatus(), installed: S.settings.library_root === 'C:\\OldLib' });
  chats.changed();
  await settle();
  assert.match(part().textContent, /not installed/i);
  await act('pi-install');
  const task = fake.piTask;
  // The active library changes while the install task is running. The old library finishes installing, but its done
  // event must not touch the new library's state (which was already asked for through ensure()).
  S.settings = { ...S.settings, library_root: 'C:\\NewLib' };
  chats.changed();
  await settle();
  await settle();
  assert.equal(piComp.piComponent.task, null, 'the old task is dropped when the root changes');
  const before = h.calls('pi_component_status').length;
  fake.emit('task://progress', { task_id: task, kind: 'pi', step: 'download', state: 'done', pct: 1, ts_ms: 1 });
  await settle();
  await settle();
  assert.equal(h.calls('pi_component_status').length, before, 'the old done event is discarded');
  assert.equal(piComp.piComponent.task, null);
  assert.match(part().textContent, /not installed/i, 'the new library keeps showing its own state');
  assert.ok(part().querySelector('[data-action="pi-install"]'));
  delete fake.pi_component_status;
});

test('a hanging status query from the old library is discarded after switching to the new one', async () => {
  S.settings = { ...S.settings, library_root: 'C:\\LibA' };
  await h.open([['q', 'a']], { target: TARGET });
  const gA = gate();
  const baseStatus = fake.piStatus.bind(fake);
  fake.pi_component_status = () => {
    if (S.settings.library_root === 'C:\\LibA') return gA.wait.then(() => ({ ...baseStatus(), installed: true }));
    return Promise.resolve({ ...baseStatus(), installed: false });
  };
  await switchTo('pi');
  assert.equal(h.calls('pi_component_status').length, 1, 'A is queried first and hangs');
  assert.match(part().textContent, /checking/i);
  S.settings = { ...S.settings, library_root: 'C:\\LibB' };
  chats.changed();
  await settle();
  await settle();
  assert.equal(h.calls('pi_component_status').length, 2, 'B starts its own query instead of reusing A\'s pending promise');
  assert.match(part().textContent, /not installed/i);
  gA.open();
  await settle();
  await settle();
  assert.equal(piComp.piComponent.status.installed, false, 'the late A result is ignored');
  assert.match(part().textContent, /not installed/i);
  delete fake.pi_component_status;
});

test('the Pi settings drawer keeps Tab inside it and wraps at both ends', async () => {
  await readyConv();
  await switchTo('pi');
  const box = $('#chat-pi-drawer');
  assert.ok(box, 'drawer element');
  const matches = box.matches.bind(box);
  box.matches = (sel) => (sel === ':popover-open' ? true : matches(sel));
  const make = () => ({ disabled: false, hidden: false, focus() { document.activeElement = this; } });
  const items = [make(), make(), make()];
  box.querySelectorAll = () => items;
  const key = (k, shiftKey = false) => {
    let prevented = false;
    chat.onKey({ key: k, shiftKey, target: document.activeElement, preventDefault() { prevented = true; } });
    return prevented;
  };
  document.activeElement = items[0];
  assert.equal(key('Tab'), false, 'ordinary Tab inside is left to the browser');
  document.activeElement = items[2];
  assert.equal(key('Tab'), true, 'Tab at the last control is handled');
  assert.equal(document.activeElement, items[0], 'Tab wraps to the first control');
  document.activeElement = items[0];
  assert.equal(key('Tab', true), true, 'Shift+Tab at the first control is handled');
  assert.equal(document.activeElement, items[2], 'Shift+Tab wraps to the last control');
  document.activeElement = make();
  assert.equal(key('Tab'), true, 'Tab outside the drawer is redirected');
  assert.equal(document.activeElement, items[0], 'focus enters the drawer, not the page behind its scrim');
  document.activeElement = null;
});

test('an uninstall receipt from the old library is discarded after switching libraries', async () => {
  S.settings = { ...S.settings, library_root: 'C:\\LibA' };
  await h.open([['q', 'a']], { target: TARGET });
  const baseStatus = fake.piStatus.bind(fake);
  fake.pi_component_status = () => Promise.resolve({ ...baseStatus(), installed: true });
  await switchTo('pi');
  await settle();
  await settle();
  assert.match(panel().textContent, /is installed/i);
  const g = gate();
  fake.pi_component_uninstall = () => g.wait.then(() => ({
    removed: true,
    status: { ...baseStatus(), installed: false, state: 'not_installed', version: null, exe: null },
  }));
  const pending = piComp.uninstall();
  await settle();
  S.settings = { ...S.settings, library_root: 'C:\\LibB' };
  chats.changed();
  await settle();
  await settle();
  assert.equal(piComp.piComponent.status.installed, true);
  g.open();
  await pending;
  await settle();
  await settle();
  assert.equal(piComp.piComponent.status.installed, true, 'the old uninstall receipt did not overwrite LibB status');
  delete fake.pi_component_uninstall;
  delete fake.pi_component_status;
});
