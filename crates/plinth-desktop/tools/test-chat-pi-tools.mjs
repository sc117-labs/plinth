// Pi Agent read-only tools in the chat page: per-conversation tools off (pure chat), template-without-tools reason,
// the existing confirmation dialog for outside reads (full input, truthful boundary note, Esc/close deny), the tool
// cards, remembered usages, project instruction files (paths only, untrusted), pi_unavailable component recheck, and
// the embedded extension's own gate (inside allow, outside/links/traversal ask, unknown tools blocked, truncation).
// Run: node --test tools/test-chat-pi-tools.mjs
import assert from 'node:assert/strict';
import fs from 'node:fs';
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { after, beforeEach, test } from 'node:test';
import { chatPage, MODEL, TARGET } from './chat-harness.mjs';

const h = await chatPage();
const { S, chat, chats, i18n, fake, $, settle, act } = h;
const pi = await h.load('screens/chat/pi.js');
const piComp = await h.load('pi-component.js');
const tools = await h.load('screens/chat/tools.js');

const PI_MODEL = { ...MODEL, ctx: 8192 };
const WS = 'C:\\Synthetic\\Project Folder';
const tmpRoot = mkdtempSync(path.join(os.tmpdir(), 'plinth-pi-tools-'));
after(() => rmSync(tmpRoot, { recursive: true, force: true }));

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
  tools.setCaps(null);
  chats.start();
  Object.assign(S.chat, {
    draft: '', attachments: [], queue: [], error: null, temporary: false, editing: null, busy: false, sending: false,
    compacting: null, unsaved: null, doing: null, attachError: null, queueDraining: false, gone: false,
  });
  chat.render();
  await settle();
});

const part = () => $('#chat-part-pi');
const savedSettings = () => h.calls('chats_set_settings').at(-1);
const installed = () => { fake.piInstalled = true; };
const readyPi = async (more = {}) => {
  installed();
  const c = await h.open([['q', 'a']], {
    target: TARGET,
    settings: { mode: 'pi', params: {}, workspace: WS },
    ...more,
  });
  await settle();
  await settle();
  return c;
};
const togglePiTools = async (on) => {
  const box = $('#chat-pi-tools');
  assert.ok(box, 'Pi tools checkbox is shown in the panel');
  box.checked = on;
  chat.onChange({ target: box });
  await settle();
  await settle();
};
const beginTurn = async (text = 'read') => {
  await h.say(text);
  const id = S.chat.cid;
  fake.delta(id, '');
  return id;
};

test('Pi tools can be turned off for one conversation (pure chat) and on again, and wait while a reply is written', async () => {
  const c = await readyPi();
  let box = $('#chat-pi-tools');
  assert.equal(box.checked, true, 'tools are on by default');
  assert.match(part().textContent, /Read and ls inside the working folder/i);
  assert.match(part().textContent, /Write and edit ask every time/i);

  await togglePiTools(false);
  assert.equal(savedSettings().settings.mode, 'pi');
  assert.equal(savedSettings().settings.workspace, WS);
  assert.equal(savedSettings().settings.pi_tools, false);
  assert.equal(fake.conversations.get(c.id).settings.pi_tools, false);
  assert.equal($('#chat-pi-tools').checked, false);
  assert.match(part().textContent, /Off: file tools and commands are off/i);
  assert.match(part().textContent, /web search follows its own Tools menu switch/i);
  assert.match(part().textContent, /Saved tool records stay/i);

  await togglePiTools(true);
  assert.equal(savedSettings().settings.pi_tools, true);
  assert.equal($('#chat-pi-tools').checked, true);
  assert.match(part().textContent, /Read and ls inside the working folder/i);

  await beginTurn();
  assert.equal($('#chat-pi-tools').disabled, true, 'the switch is disabled while the conversation is busy');
  fake.end(c.id, 'done');
  await settle();
  assert.equal($('#chat-pi-tools').disabled, false);
});

test('a template without tool call support explains why Pi runs without tools and still lets the conversation send', async () => {
  await readyPi();
  tools.setCaps({ model: 'm', tools: { supported: false, why: 'chat_template' } });
  chats.changed();
  await settle();
  const box = $('#chat-pi-tools');
  assert.equal(box.disabled, true);
  assert.equal(box.checked, false);
  assert.match(part().textContent, /chat template does not support tool calls/i);
  assert.match(part().textContent, /runs without tools/i);
  assert.equal($('#chat-send').getAttribute('aria-disabled'), null, 'sending still works as plain chat');
  tools.setCaps({ model: 'm', tools: { supported: true, why: 'chat_template' } });
  chats.changed();
  await settle();
  assert.equal($('#chat-pi-tools').disabled, false);
  assert.equal($('#chat-pi-tools').checked, true);
});

test('the existing confirmation dialog asks for an outside read with the full input, truthful wording and Esc denial', async () => {
  const c = await readyPi();
  const id = await beginTurn();
  const fullPath = 'C:/Outside/secret file.txt';
  const args = JSON.stringify({ path: fullPath, offset: 1 });
  const awaiting = fake.addTool(id, { server: 'file', tool: 'read', function_name: 'read', arguments: args });
  await settle();
  const dlg = document.querySelector('#dlg-chat-tool');
  assert.ok(dlg && dlg.innerHTML.includes('chat-tool-allow'), 'the existing confirm dialog opened');
  assert.match(dlg.textContent, /Read file · read/);
  assert.ok(dlg.querySelector('.chat-tool-pre').textContent.includes(fullPath), 'the full input is shown');
  assert.ok(dlg.querySelector('.chat-tool-pre').textContent.includes('"offset": 1'), 'every field is shown');
  assert.match(dlg.textContent, /outside the working folder/i);
  assert.match(dlg.textContent, /only decides whether this one call runs/i);
  assert.match(dlg.querySelector('.chat-tool-remember')?.textContent || '', /working folder or model changes/i);
  for (const lang of ['en', 'zh-CN']) {
    i18n.setLanguage(lang);
    for (const key of ['chats.pi_confirm_boundary', 'chats.pi_tools_on_desc', 'chats.pi_template_no_tools', 'chats.pi_project_files_untrusted', 'chats.pi_tool_remember_note']) {
      const text = i18n.t(key);
      assert.ok(text && text.length > 10, `${lang} ${key}`);
      assert.doesNotMatch(text, /沙箱|安全隔离|sandbox/i, `${lang} ${key} must not claim a sandbox: ${text}`);
    }
  }
  i18n.setLanguage('en');
  tools.sync();
  await settle();
  assert.ok(document.querySelector('#dlg-chat-tool').innerHTML.includes('chat-tool-allow'));

  // Allow once: the card moves to running, then the model's result is shown in the same card.
  await act('chat-tool-allow');
  assert.deepEqual(h.calls('chats_tool_decide').at(-1), { id: c.id, request: S.chat.id, seq: awaiting.seq, allow: true, remember: false });
  fake.stepTool(id, awaiting.seq, { status: 'done', is_error: false, ms: 12, result: 'the file contents' });
  await settle();
  let card = $('.chat-tool');
  assert.equal(card.dataset.state, 'done');
  assert.match(card.textContent, /Read file · read/);
  await act('chat-tool-toggle', card.querySelector('[data-action="chat-tool-toggle"]'));
  card = $('.chat-tool');
  assert.ok(card.querySelector('.chat-tool-pre').textContent.includes(fullPath));
  assert.match(card.querySelector('.chat-tool-result')?.textContent || '', /the file contents/);

  // Esc in the open dialog refuses the call.
  const second = fake.addTool(id, { seq: 1, server: 'file', tool: 'ls', arguments: '{"path":"C:\\\\Outside"}' });
  await settle();
  assert.ok(document.querySelector('#dlg-chat-tool').innerHTML.includes('List folder · ls'));
  const dlg2 = document.querySelector('#dlg-chat-tool');
  h.chat.onKey({ key: 'Escape', target: dlg2, isComposing: false, preventDefault() {} });
  await settle();
  assert.deepEqual(h.calls('chats_tool_decide').at(-1), { id: c.id, request: S.chat.id, seq: second.seq, allow: false, remember: false });
  assert.equal(fake.conversations.get(id).messages.get(Number(S.chat.messages.at(-1).id)).tools[1].status, 'denied');
  assert.equal(document.querySelector('#dlg-chat-tool').getAttribute('open'), null, 'the dialog closes after the refusal');
  card = [...document.querySelectorAll('.chat-tool')].at(-1);
  assert.equal(card.dataset.state, 'denied');
  assert.match(card.textContent, /List folder · ls/);
  assert.match(card.textContent, /Denied/);

  // Closing the dialog (its close event) is a refusal too.
  const third = fake.addTool(id, { seq: 2, server: 'file', tool: 'read', arguments: JSON.stringify({ path: 'C:/Outside/c.txt' }) });
  await settle();
  assert.ok(document.querySelector('#dlg-chat-tool').innerHTML.includes('chat-tool-allow'));
  h.fire('close', document.querySelector('#dlg-chat-tool'));
  await settle();
  assert.deepEqual(h.calls('chats_tool_decide').at(-1), { id: c.id, request: S.chat.id, seq: third.seq, allow: false, remember: false });
  assert.equal(document.querySelector('#dlg-chat-tool').getAttribute('open'), null);
});

test('a remembered outside read can be revoked from the composer, and a running card can stop the turn', async () => {
  const c = await readyPi();
  const id = await beginTurn();
  const first = fake.addTool(id, { server: 'file', tool: 'read', arguments: '{"path":"C:\\\\Outside\\\\a.txt"}' });
  await settle();
  const remember = document.querySelector('#chat-tool-remember');
  remember.checked = true;
  chat.onChange({ target: remember });
  await act('chat-tool-allow');
  assert.deepEqual(h.calls('chats_tool_decide').at(-1), { id: c.id, request: S.chat.id, seq: first.seq, allow: true, remember: true });
  assert.deepEqual(fake.conversations.get(id).grants, [{ server: 'file', tool: 'read' }]);
  fake.stepTool(id, first.seq, { status: 'done', result: 'a' });
  await settle();
  assert.match($('#chat-part-dest').textContent, /Read file · read/);
  assert.match($('#chat-part-dest').textContent, /Allowed in this conversation/);
  await act('chat-tool-forget', $('#chat-part-dest [data-action="chat-tool-forget"]'));
  assert.deepEqual(h.calls('chats_tool_forget').at(-1), { id: c.id, server: 'file', tool: 'read' });
  assert.deepEqual(fake.conversations.get(id).grants, []);
  assert.equal($('#chat-part-dest').textContent.includes('Allowed in this conversation'), false);

  // A running read card has the stop action; it cancels the turn and marks the call stopped.
  const running = fake.addTool(id, { seq: 1, server: 'file', tool: 'read', arguments: '{"path":"C:\\\\Outside\\\\b.txt"}' });
  await settle();
  await act('chat-tool-allow');
  const stop = [...document.querySelectorAll('.chat-tool')].at(-1).querySelector('[data-action="chat-tool-stop"]');
  assert.ok(stop, 'a running Pi tool card offers Stop');
  await act('chat-tool-stop', stop);
  assert.deepEqual(h.calls('chat_cancel').at(-1), { id: S.chat.id });
  const call = fake.conversations.get(id).messages.get(Number(S.chat.messages.at(-1).id)).tools.find((x) => x.seq === running.seq);
  assert.equal(call.status, 'stopped');
});

test('loaded project instruction files show paths only and are marked as untrusted, and an event updates them', async () => {
  const c = await readyPi();
  assert.equal($('#chat-part-pi .chat-pi-context'), null, 'nothing is listed before any files are loaded');
  fake.conversations.get(c.id).piContextFiles = [`${WS}\\AGENTS.md`, `${WS}\\CLAUDE.md`];
  await chats.load(S.chat);
  await settle();
  const box = $('#chat-part-pi .chat-pi-context');
  assert.ok(box, 'context files are listed in the Pi panel');
  assert.match(box.textContent, /paths only/i);
  assert.match(box.textContent, /contents may contain instructions/i);
  assert.match(box.textContent, /untrusted/i);
  assert.ok(box.textContent.includes(`${WS}\\AGENTS.md`));
  assert.ok(box.textContent.includes(`${WS}\\CLAUDE.md`));
  fake.emit('chat://pi-context', { conversation: c.id, files: [`${WS}\\AGENTS.override.md`] });
  await settle();
  const next = $('#chat-part-pi .chat-pi-context');
  assert.ok(next.textContent.includes(`${WS}\\AGENTS.override.md`));
  assert.equal(next.textContent.includes(`${WS}\\CLAUDE.md`), false, 'the reported list replaces the old one');
});

test('pi_unavailable rechecks the component status so the download entry appears, both on send and on a failed turn', async () => {
  const c = await readyPi();
  const before = h.calls('pi_component_status').length;
  assert.ok(before >= 1);
  assert.match(part().textContent, /is installed/i);
  fake.piInstalled = false;
  fake.fail.chats_send = { code: 'pi_unavailable', params: {} };
  await h.say('hello');
  await settle();
  await settle();
  assert.ok(h.calls('pi_component_status').length > before, 'a pi_unavailable answer asks for the component status again');
  assert.match(part().textContent, /not installed/i);
  assert.ok(part().querySelector('[data-action="pi-install"]'), 'the download entry appears');
  assert.match($('#chat-part-notes').textContent, /Pi Agent is not available/i);

  // Also when a running turn ends with pi_unavailable.
  installed();
  await piComp.ensure(true);
  await settle();
  const c2 = await readyPi();
  const before2 = h.calls('pi_component_status').length;
  await h.say('first');
  fake.piInstalled = false;
  fake.end(c2.id, 'failed', { error: { code: 'pi_unavailable', params: {} } });
  await settle();
  await settle();
  assert.ok(h.calls('pi_component_status').length > before2);
  assert.ok(part().querySelector('[data-action="pi-install"]'));
  assert.ok(c.id !== c2.id);
});

test('the embedded extension allows inside read/ls, asks for outside/link/traversal paths, blocks unknown tools and truncates long results', async () => {
  const dir = mkdtempSync(path.join(tmpRoot, 'gate-'));
  const ws = path.join(dir, 'ws');
  const outside = path.join(dir, 'outside');
  mkdirSync(ws);
  mkdirSync(outside);
  writeFileSync(path.join(ws, 'inside.txt'), 'inside');
  writeFileSync(path.join(outside, 'secret.txt'), 'secret');
  const link = path.join(ws, 'link-out');
  try { symlinkSync(outside, link, process.platform === 'win32' ? 'junction' : 'dir'); } catch { /* the host creates junctions on Windows; a CI tmpfs allows symlinks */ }
  const ext = path.join(dir, 'extension.mjs');
  copyFileSync(new URL('../src/real/chats/pi/extension.js', import.meta.url), ext);
  writeFileSync(path.join(dir, 'plinth-pi-gate.json'), JSON.stringify({ enabled: ['read', 'ls'], workspace: ws }));
  const mod = await import(pathToFileURL(ext).href);
  const handlers = {};
  mod.default({ on(name, fn) { (handlers[name] ||= []).push(fn); } });
  let answer = false;
  let confirms = [];
  let notifies = [];
  const ctx = {
    cwd: ws,
    ui: {
      confirm: async (title, message) => { confirms.push(JSON.parse(message)); return answer; },
      notify: (message) => notifies.push(JSON.parse(message)),
    },
    getSystemPromptOptions: () => ({ contextFiles: [{ path: path.join(ws, 'AGENTS.md'), content: 'DO_NOT_LEAK_THIS_CONTENT' }] }),
  };
  const call = async (toolName, input, confirmAnswer) => {
    answer = confirmAnswer;
    confirms = [];
    notifies = [];
    const result = await handlers.tool_call[0]({ toolName, toolCallId: 'call-1', input }, ctx);
    return { result: result ?? null, confirms, notifies };
  };

  const inside = await call('read', { path: 'inside.txt' }, false);
  assert.equal(inside.result, null);
  assert.equal(inside.confirms.length, 0);
  assert.equal(inside.notifies[0].action, 'allow');
  const listed = await call('ls', {}, false);
  assert.equal(listed.result, null);
  assert.equal(listed.confirms.length, 0);

  const outsideDeny = await call('read', { path: path.join(outside, 'secret.txt') }, false);
  assert.equal(outsideDeny.result.block, true);
  assert.equal(outsideDeny.result.terminate, true);
  assert.equal(outsideDeny.confirms.length, 1);
  assert.equal(outsideDeny.confirms[0].kind, 'tool-confirm');
  assert.deepEqual(outsideDeny.confirms[0].input, { path: path.join(outside, 'secret.txt') });
  const outsideAllow = await call('read', { path: path.join(outside, 'secret.txt') }, true);
  assert.equal(outsideAllow.result, null);
  assert.equal(outsideAllow.confirms.length, 1);
  const viaLink = await call('read', { path: path.join(link, 'secret.txt') }, false);
  assert.equal(viaLink.result.block, true, 'a link to a folder outside asks');
  assert.equal(viaLink.confirms.length, 1);
  const traversal = await call('read', { path: '../outside/secret.txt' }, false);
  assert.equal(traversal.result.block, true);
  assert.equal(traversal.confirms.length, 1);
  const fileUrl = await call('read', { path: pathToFileURL(path.join(outside, 'secret.txt')).href }, false);
  assert.equal(fileUrl.result.block, true, 'a file URL outside asks');
  assert.equal(fileUrl.confirms.length, 1);

  for (const toolName of ['bash', 'write', 'edit', 'grep', 'find', 'mcp__x__y']) {
    const blocked = await call(toolName, { command: 'x' }, true);
    assert.equal(blocked.result.block, true, `${toolName} is blocked`);
    assert.equal(blocked.result.terminate, true);
    assert.equal(blocked.confirms.length, 0, `${toolName} never reaches the confirm dialog`);
    assert.match(blocked.notifies[0].reason, /not enabled/i);
  }

  notifies = [];
  await handlers.before_agent_start[0]({}, ctx);
  assert.equal(notifies[0].kind, 'context-files');
  assert.deepEqual(notifies[0].files, [path.join(ws, 'AGENTS.md')]);
  assert.equal(JSON.stringify(notifies).includes('DO_NOT_LEAK_THIS_CONTENT'), false, 'only paths are reported');

  const long = await handlers.tool_result[0]({ content: [{ type: 'text', text: 'a'.repeat(25000) }] });
  assert.ok(long, 'a result over the limit is cut');
  assert.match(long.content.at(-1).text, /Output truncated/);
  assert.ok(long.content.map((b) => b.text || '').join('').length < 25000);
  assert.equal(await handlers.tool_result[0]({ content: [{ type: 'text', text: 'short' }] }), undefined, 'a short result is untouched');
  rmSync(dir, { recursive: true, force: true });
});

test('the embedded extension does not probe UNC or device paths before the user answers', async () => {
  const dir = mkdtempSync(path.join(tmpRoot, 'unc-'));
  const ws = path.join(dir, 'ws');
  mkdirSync(ws);
  const ext = path.join(dir, 'extension.mjs');
  copyFileSync(new URL('../src/real/chats/pi/extension.js', import.meta.url), ext);
  writeFileSync(path.join(dir, 'plinth-pi-gate.json'), JSON.stringify({ enabled: ['read', 'ls'], workspace: ws }));
  const mod = await import(pathToFileURL(ext).href);
  const handlers = {};
  mod.default({ on(name, fn) { (handlers[name] ||= []).push(fn); } });

  const calls = [];
  const originals = new Map();
  for (const name of ['lstatSync', 'statSync', 'realpathSync', 'readlinkSync', 'existsSync', 'accessSync']) {
    if (typeof fs[name] !== 'function') continue;
    originals.set(name, fs[name]);
    fs[name] = (...args) => { calls.push([name, ...args.map(String)]); return originals.get(name).apply(fs, args); };
  }
  const nativeRealpath = fs.realpathSync.native;
  fs.realpathSync.native = (...args) => { calls.push(['realpathSync.native', ...args.map(String)]); return nativeRealpath.apply(fs.realpathSync, args); };
  try {
    const inputs = [
      '\\\\server\\share\\file.txt',
      '//server/share/file.txt',
      'file://server/share/file.txt',
      '\\\\.\\pipe\\plinth',
      '\\\\?\\C:\\Windows\\win.ini',
    ];
    for (const input of inputs) {
      calls.length = 0;
      let confirmAt = null;
      let confirms = 0;
      const ctx = {
        cwd: ws,
        ui: {
          confirm: async (title, message) => {
            confirmAt = calls.length;
            confirms += 1;
            assert.equal(JSON.parse(message).input.path, input, 'the confirm dialog carries the complete original input');
            return false;
          },
          notify: () => {},
        },
        getSystemPromptOptions: () => ({}),
      };
      const result = await handlers.tool_call[0]({ toolName: 'read', toolCallId: 'unc-call', input: { path: input } }, ctx);
      assert.equal(confirms, 1, `${input} asks for confirmation`);
      assert.equal(confirmAt, 0, `${input} touched the filesystem before the user answered: ${JSON.stringify(calls)}`);
      assert.equal(calls.length, 0, `${input} still touched the filesystem after refusal: ${JSON.stringify(calls)}`);
      assert.equal(result.block, true);
      assert.equal(result.terminate, true);
    }
  } finally {
    for (const [name, fn] of originals) fs[name] = fn;
    fs.realpathSync.native = nativeRealpath;
  }
  rmSync(dir, { recursive: true, force: true });
});

test('a link inside the working folder that points to a UNC path asks before probing the target', async () => {
  const dir = mkdtempSync(path.join(tmpRoot, 'linkunc-'));
  const ws = path.join(dir, 'ws');
  mkdirSync(ws);
  const ext = path.join(dir, 'extension.mjs');
  copyFileSync(new URL('../src/real/chats/pi/extension.js', import.meta.url), ext);
  writeFileSync(path.join(dir, 'plinth-pi-gate.json'), JSON.stringify({ enabled: ['read', 'ls'], workspace: ws }));
  const mod = await import(pathToFileURL(ext).href);
  const handlers = {};
  mod.default({ on(name, fn) { (handlers[name] ||= []).push(fn); } });

  const link = path.join(ws, 'link.txt');
  const calls = [];
  const lstat = fs.lstatSync;
  const readlink = fs.readlinkSync;
  const realpath = fs.realpathSync;
  const nativeRealpath = fs.realpathSync.native;
  const remoteTarget = '\\\\server\\share\\secret.txt';
  fs.lstatSync = (...args) => {
    calls.push(['lstatSync', ...args.map(String)]);
    if (path.resolve(String(args[0])) === path.resolve(link)) return { isSymbolicLink: () => true, isDirectory: () => false };
    return lstat.apply(fs, args);
  };
  fs.readlinkSync = (...args) => {
    calls.push(['readlinkSync', ...args.map(String)]);
    if (path.resolve(String(args[0])) === path.resolve(link)) return remoteTarget;
    return readlink.apply(fs, args);
  };
  fs.realpathSync = (...args) => {
    calls.push(['realpathSync', ...args.map(String)]);
    return realpath.apply(fs, args);
  };
  fs.realpathSync.native = (...args) => {
    calls.push(['realpathSync.native', ...args.map(String)]);
    return nativeRealpath.apply(fs.realpathSync, args);
  };
  let confirms = 0;
  let fsAtConfirm = null;
  const ctx = {
    cwd: ws,
    ui: {
      confirm: async (title, message) => {
        confirms += 1;
        fsAtConfirm = calls.length;
        assert.equal(JSON.parse(message).input.path, 'link.txt');
        return false;
      },
      notify: () => {},
    },
    getSystemPromptOptions: () => ({}),
  };
  try {
    const result = await handlers.tool_call[0]({ toolName: 'read', toolCallId: 'link-unc', input: { path: 'link.txt' } }, ctx);
    assert.equal(confirms, 1, 'the link to UNC asks for confirmation');
    assert.equal(result.block, true);
    const remoteCalls = calls.filter(([, ...args]) => args.some((a) => /^[\\/]{2}/.test(a) || /server[\\/]share/i.test(a)));
    assert.deepEqual(remoteCalls, [], `no fs probe of the UNC target: ${JSON.stringify(calls)}`);
    assert.equal(fsAtConfirm > 0, true, 'local components inside the workspace were inspected with lstat/readlink only');
    assert.equal(calls.some(([name]) => name.startsWith('realpathSync')), false, 'realpath is not used to follow the link');
  } finally {
    fs.lstatSync = lstat;
    fs.readlinkSync = readlink;
    fs.realpathSync = realpath;
    fs.realpathSync.native = nativeRealpath;
  }
  rmSync(dir, { recursive: true, force: true });
});

test('every new bilingual string exists with readable text and no sandbox claim', () => {
  const keys = [
    'chats.pi_tools', 'chats.pi_tools_on_desc', 'chats.pi_tools_off_desc', 'chats.pi_template_no_tools',
    'chats.pi_tools_failed', 'chats.pi_project_files', 'chats.pi_project_files_untrusted',
    'chats.tool_read_name', 'chats.tool_ls_name', 'chats.tool_target_file', 'chats.pi_confirm_boundary',
    'chats.pi_tool_remember_note', 'chats.pi_tool_dest_local',
  ];
  for (const lang of ['en', 'zh-CN']) {
    i18n.setLanguage(lang);
    for (const key of keys) {
      const text = i18n.t(key, { tool: 'read', model: 'm' });
      assert.ok(text && text.length > 3, `${lang} ${key}`);
      assert.doesNotMatch(text, /沙箱|安全隔离|sandbox/i, `${lang} ${key}: ${text}`);
    }
  }
  i18n.setLanguage('en');
  const en = JSON.parse(readFileSync(new URL('../ui/i18n/en.json', import.meta.url), 'utf8'));
  const zh = JSON.parse(readFileSync(new URL('../ui/i18n/zh-CN.json', import.meta.url), 'utf8'));
  assert.deepEqual(Object.keys(en).sort(), Object.keys(zh).sort());
});
