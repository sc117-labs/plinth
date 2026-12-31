// Pi Agent commands in the chat page: every command asks with the full command, working folder, timeout and the honest
// "not a sandbox" boundary (outside files and network), no remember option, truthful cards with command/exit code/output
// and timeout/stopped states, the undo caveat, read-only wording, and both languages.
// Run: node --test tools/test-chat-pi-shell.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, beforeEach, test } from 'node:test';
import { chatPage, MODEL, TARGET } from './chat-harness.mjs';

const h = await chatPage();
const { S, chat, chats, i18n, fake, $, settle, act } = h;
const pi = await h.load('screens/chat/pi.js');
const piComp = await h.load('pi-component.js');

const PI_MODEL = { ...MODEL, ctx: 8192 };
const WS = 'C:\\Synthetic\\Project Folder';
const SHELL = process.platform === 'win32' ? 'powershell' : 'bash';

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
const readyPi = async (settings = {}) => {
  fake.piInstalled = true;
  const c = await h.open([['q', 'a']], { target: TARGET, settings: { mode: 'pi', params: {}, workspace: WS, ...settings } });
  await settle();
  await settle();
  return c;
};
const beginTurn = async (text = 'run') => {
  await h.say(text);
  const id = S.chat.cid;
  fake.delta(id, '');
  return id;
};
const replyOf = (id) => {
  const run = fake.running.get(id);
  return fake.conversations.get(id).messages.get(run.reply);
};
const addShell = async (patch = {}) => {
  const id = await beginTurn();
  const command = 'Write-Output "你好"\nWrite-Output "second line"';
  const shell = { shell: SHELL, command, cwd: WS, timeout_secs: 30, started: false, ...patch.shell };
  const call = fake.addTool(id, {
    server: 'shell', tool: SHELL, function_name: SHELL,
    arguments: JSON.stringify({ command, timeout: 30 }),
    shell, ...patch,
  });
  await settle();
  return { id, call, command, shell };
};

test('a command confirmation shows the complete command, working folder and timeout, never a remember option, and states it is not a sandbox', async () => {
  const long = `${SHELL === 'powershell' ? 'Write-Output' : 'echo'} "${'x'.repeat(360)}"\nWrite-Output "tail-marker"`;
  await readyPi();
  const enTurn = await addShell({ shell: { command: long }, arguments: JSON.stringify({ command: long, timeout: 90 }) });
  const dlg = document.querySelector('#dlg-chat-tool');
  assert.ok(dlg && dlg.innerHTML.includes('chat-tool-allow'), 'the confirmation dialog opened for the command');
  assert.match(dlg.textContent, new RegExp(`Run command · ${SHELL}`, 'i'));
  const cmd = dlg.querySelector('.chat-tool-command');
  assert.ok(cmd, 'the command has its own scrollable block');
  assert.equal(cmd.textContent, long, 'the full command is shown without truncation');
  assert.ok(cmd.textContent.includes('tail-marker'));
  assert.ok(dlg.textContent.includes(WS), 'the working folder is shown');
  assert.match(dlg.textContent, /Run in working folder:/);
  assert.match(dlg.textContent, /90 seconds \(default 120, max 600\)/);
  assert.equal(dlg.querySelector('#chat-tool-remember'), null, 'there is no remember option for commands, even if can_remember was claimed');
  assert.equal(dlg.querySelector('#chat-tool-allow').textContent, 'Allow once');
  assert.match(dlg.textContent, /Not a sandbox/i);
  assert.match(dlg.textContent, /read and write files outside the working folder/i);
  assert.match(dlg.textContent, /access the network/i);
  await act('chat-tool-cancel');
  fake.end(enTurn.id, 'done');
  await settle();

  // Chinese dialog on a fresh conversation in Chinese.
  i18n.setLanguage('zh-CN');
  await readyPi();
  const zhTurn = await addShell();
  const zhDlg = document.querySelector('#dlg-chat-tool');
  assert.ok(zhDlg && zhDlg.innerHTML.includes('chat-tool-allow'), 'the Chinese confirmation dialog opened');
  assert.match(zhDlg.textContent, /执行命令 · /);
  assert.match(zhDlg.textContent, /这不是沙箱/);
  assert.match(zhDlg.textContent, /读写工作目录以外的文件/);
  assert.match(zhDlg.textContent, /联网/);
  assert.match(zhDlg.textContent, /运行目录/);
  assert.equal(zhDlg.querySelector('#chat-tool-remember'), null);
  await act('chat-tool-cancel');
  fake.end(zhTurn.id, 'done');
  await settle();

  // English finished card with command, working folder, exit code, output and the command undo caveat.
  i18n.setLanguage('en');
  await readyPi();
  const id = await beginTurn('card');
  const call = fake.addTool(id, {
    server: 'shell', tool: SHELL, function_name: SHELL,
    arguments: JSON.stringify({ command: long, timeout: 30 }),
    shell: { shell: SHELL, command: long, cwd: WS, timeout_secs: 30, started: false },
  });
  await settle();
  const dlg2 = document.querySelector('#dlg-chat-tool');
  assert.ok(dlg2 && dlg2.innerHTML.includes('chat-tool-allow'));
  await act('chat-tool-allow');
  assert.deepEqual(h.calls('chats_tool_decide').at(-1), { id, request: S.chat.id, seq: call.seq, allow: true, remember: false });
  const m = replyOf(id);
  m.undo = { state: 'available', available: true, files: [{ path: `${WS}\\notes.md`, new_file: false, status: 'changed' }], conflicts: [], evicted: [] };
  fake.stepTool(id, call.seq, { status: 'done', result: `done\n\n[exit code: 0]`, shell: { ...call.shell, started: true, exit_code: 0, timed_out: false, stopped: false } });
  fake.end(id, 'done');
  await settle();
  await settle();

  let card = $('.chat-tool');
  assert.equal(card.dataset.state, 'done');
  assert.match(card.textContent, new RegExp(`Run command · ${SHELL}`, 'i'));
  assert.equal(card.querySelector('.chat-tool-command').textContent, long, 'the card shows the complete command');
  assert.match(card.querySelector('.chat-tool-shell-info').textContent, new RegExp(WS.replace(/\\/g, '\\\\')));
  assert.match(card.querySelector('.chat-tool-exit').textContent, /Exit code: 0/);
  assert.match(card.querySelector('.chat-tool-shell-undo').textContent, /not tracked and cannot be undone/i);
  await act('chat-tool-toggle', card.querySelector('[data-action="chat-tool-toggle"]'));
  card = $('.chat-tool');
  assert.ok(card.querySelector('.chat-tool-result').textContent.includes('[exit code: 0]'), 'the output is on the card');
  const undo = $('.chat-undo');
  assert.match(undo.textContent, /Only undoes Pi's write and edit tools/i);
  assert.match(undo.textContent, /changes made by commands cannot be undone/i);
  assert.match(undo.textContent, /not tracked/i);
});


test('a timed-out command card shows Timed out and says the process tree was killed; stop states are truthful', async () => {
  await readyPi();
  const { id, call } = await addShell({ shell: { timeout_secs: 1 } });
  await act('chat-tool-allow');
  fake.stepTool(id, call.seq, {
    status: 'failed', is_error: true, result: 'partial\n\n[Command timed out after 1 seconds; the process tree was killed.]',
    shell: { ...call.shell, started: true, timed_out: true, exit_code: null, stopped: false },
  });
  await settle();
  let card = $('.chat-tool');
  assert.equal(card.dataset.state, 'failed');
  assert.equal(card.dataset.timedOut, '1');
  assert.match(card.querySelector('.chat-tool-state').textContent, /Timed out/);
  assert.match(card.querySelector('.chat-tool-note').textContent, /Timed out after 1 seconds; the process tree was killed/);
  await act('chat-tool-toggle', card.querySelector('[data-action="chat-tool-toggle"]'));
  card = $('.chat-tool');
  assert.ok(card.querySelector('.chat-tool-result').textContent.includes('process tree was killed'));

  // A second command stopped after it started: the process tree is killed.
  const second = fake.addTool(id, {
    seq: 1, server: 'shell', tool: SHELL, function_name: SHELL,
    arguments: JSON.stringify({ command: 'Start-Sleep -Seconds 60' }),
    shell: { shell: SHELL, command: 'Start-Sleep -Seconds 60', cwd: WS, timeout_secs: 120, started: true, stopped: true, timed_out: false },
    status: 'stopped',
  });
  await settle();
  card = $('.chat-tool[data-seq="1"]');
  assert.equal(card.dataset.state, 'stopped');
  assert.match(card.textContent, /Stopped/);
  assert.match(card.textContent, /Stopped; the process tree was killed/);
  // A command stopped while waiting for confirmation never ran.
  fake.addTool(id, {
    seq: 2, server: 'shell', tool: SHELL, function_name: SHELL,
    arguments: JSON.stringify({ command: 'echo never' }),
    shell: { shell: SHELL, command: 'echo never', cwd: WS, timeout_secs: 120, started: false, stopped: true, timed_out: false },
    status: 'stopped',
  });
  await settle();
  card = $('.chat-tool[data-seq="2"]');
  assert.match(card.textContent, /Stopped before the command ran/);
  assert.ok(second.seq === 1);
});

test('read-only wording says commands cannot run, and every new bilingual string exists without claiming to be a sandbox', async () => {
  const c = await readyPi();
  const input = panel().querySelector('[data-pi-permission="read_only"]');
  input.checked = true;
  chat.onChange({ target: input });
  await settle();
  await settle();
  assert.equal(fake.conversations.get(c.id).settings.pi_permission, 'read_only');
  assert.match(panel().textContent, /no commands/i);
  assert.match(panel().textContent, /no commands/i);
  i18n.setLanguage('zh-CN');
  chats.changed();
  await settle();
  assert.match(panel().textContent, /不改不跑/);
  assert.match(panel().textContent, /不提供记住选项/);
  assert.match(panel().textContent, /命令改动撤不回/);

  const keys = [
    'chats.tool_shell_name', 'chats.tool_shell_command', 'chats.tool_shell_cwd', 'chats.tool_shell_timeout',
    'chats.tool_shell_timeout_value', 'chats.tool_shell_exit', 'chats.tool_shell_timed_out_note',
    'chats.tool_shell_stopped_note', 'chats.tool_shell_not_run_note', 'chats.tool_shell_undo_note',
    'chats.tool_status_timed_out', 'chats.tool_target_shell', 'chats.shell_confirm_boundary',
    'chats.pi_tools_on_desc', 'chats.pi_perm_ask_desc', 'chats.pi_perm_read_only_desc', 'chats.undo_note',
  ];
  for (const lang of ['en', 'zh-CN']) {
    i18n.setLanguage(lang);
    for (const key of keys) {
      const text = i18n.t(key, { shell: SHELL, cwd: WS, seconds: 90, code: 0 });
      assert.ok(text && text.length > 1, `${lang} ${key}`);
    }
  }
  i18n.setLanguage('en');
  const boundary = i18n.t('chats.shell_confirm_boundary');
  assert.match(boundary, /Not a sandbox/i);
  assert.match(boundary, /outside the working folder/i);
  assert.match(boundary, /network/i);
  i18n.setLanguage('zh-CN');
  const zhBoundary = i18n.t('chats.shell_confirm_boundary');
  assert.match(zhBoundary, /这不是沙箱/);
  assert.match(zhBoundary, /工作目录以外/);
  assert.match(zhBoundary, /联网/);
  assert.match(i18n.t('chats.undo_note'), /命令做的改动不跟踪，撤不回/);
  assert.match(i18n.t('chats.pi_perm_read_only_desc'), /不改不跑/);
  i18n.setLanguage('en');
  const en = JSON.parse(readFileSync(new URL('../ui/i18n/en.json', import.meta.url), 'utf8'));
  const zh = JSON.parse(readFileSync(new URL('../ui/i18n/zh-CN.json', import.meta.url), 'utf8'));
  assert.deepEqual(Object.keys(en).sort(), Object.keys(zh).sort());
  assert.match(i18n.t('chats.undo_note'), /cannot be undone/i);
  assert.match(i18n.t('chats.undo_note'), /not tracked/i);
});
