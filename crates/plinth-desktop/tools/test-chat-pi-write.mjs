// Pi Agent write/edit in the chat page: two permission levels (read-only / ask every time), confirmation dialogs
// with the full input and before/after diff, new-file markers, no remember for outside writes, remembered writes
// inside the folder, tool cards with diffs and undo results, per-reply undo with conflict and evicted states, and the
// bilingual strings (never claiming a sandbox).
// Run: node --test tools/test-chat-pi-write.mjs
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
const OUTSIDE = 'C:\\Synthetic\\Shared\\notes.md';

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

const part = () => $('#chat-part-pi');
const savedSettings = () => h.calls('chats_set_settings').at(-1);
const readyPi = async (settings = {}) => {
  fake.piInstalled = true;
  const c = await h.open([['q', 'a']], {
    target: TARGET,
    settings: { mode: 'pi', params: {}, workspace: WS, ...settings },
  });
  await settle();
  await settle();
  return c;
};
const beginTurn = async (text = 'edit') => {
  await h.say(text);
  const id = S.chat.cid;
  fake.delta(id, '');
  return id;
};
const permRadio = (value) => part().querySelector(`[data-pi-permission="${value}"]`);
const togglePerm = async (value) => {
  const input = permRadio(value);
  assert.ok(input, `permission radio ${value}`);
  input.checked = true;
  chat.onChange({ target: input });
  await settle();
  await settle();
};
const replyOf = (id) => {
  const run = fake.running.get(id);
  return fake.conversations.get(id).messages.get(run.reply);
};
const doneTool = async (patch = {}) => {
  const id = await beginTurn();
  const call = fake.addTool(id, {
    server: 'file', tool: 'write', function_name: 'write',
    arguments: JSON.stringify({ path: 'notes.md', content: 'hello\nworld\n' }),
    diff: '+hello\n+world', new_file: true, inside: true, can_remember: true, ...patch,
  });
  return { id, call };
};

test('permission is ask-every-time by default and can be switched to read-only and back, saving through settings', async () => {
  const c = await readyPi();
  assert.equal(permRadio('ask').checked, true, 'default is ask every time');
  assert.equal(permRadio('read_only').checked, false);
  assert.match(part().textContent, /Write and edit ask every time/i);
  assert.match(part().textContent, /Ask every time/i);

  await togglePerm('read_only');
  assert.equal(savedSettings().settings.mode, 'pi');
  assert.equal(savedSettings().settings.workspace, WS);
  assert.equal(savedSettings().settings.pi_permission, 'read_only');
  assert.equal(fake.conversations.get(c.id).settings.pi_permission, 'read_only');
  assert.equal(permRadio('read_only').checked, true);
  assert.match(part().textContent, /Read only: only read and ls/i);
  assert.match(part().textContent, /cannot be written or edited/i);

  await togglePerm('ask');
  assert.equal(savedSettings().settings.pi_permission, 'ask');
  assert.equal(permRadio('ask').checked, true);
  assert.match(part().textContent, /Write and edit ask every time/i);

  // Turning the master tools switch off disables the permission choices.
  const box = $('#chat-pi-tools');
  box.checked = false;
  chat.onChange({ target: box });
  await settle();
  await settle();
  assert.equal(permRadio('ask').disabled, true);
  assert.equal(permRadio('read_only').disabled, true);
  assert.match(part().textContent, /Off: file tools and commands are off/i);
  assert.match(part().textContent, /web search follows its own Tools menu switch/i);
});

test('write confirmation shows full input, diff and new-file marker, remembers only inside, and the card shows diff and undo', async () => {
  const c = await readyPi();
  const { id } = await doneTool({ diff: '-old line\n+hello\n+world', new_file: true });
  const dlg = document.querySelector('#dlg-chat-tool');
  assert.ok(dlg && dlg.innerHTML.includes('chat-tool-allow'), 'the confirmation dialog opened for an inside write');
  assert.match(dlg.textContent, /Write file · write/);
  assert.match(dlg.textContent, /path inside the working folder/i);
  assert.ok(dlg.querySelector('.chat-tool-pre').textContent.includes('"content": "hello\\nworld\\n"'), 'full input incl. content is shown');
  assert.ok(dlg.querySelector('.chat-tool-diff').textContent.includes('-old line'));
  assert.ok(dlg.querySelector('.chat-tool-diff').textContent.includes('+hello'));
  assert.ok(dlg.querySelector('.chat-tool-diff .diff-add'), 'added lines are marked');
  assert.ok(dlg.querySelector('.chat-tool-diff .diff-del'), 'removed lines are marked');
  assert.match(dlg.querySelector('.chat-tool-new')?.textContent || '', /New file/i);
  assert.ok(dlg.querySelector('#chat-tool-remember'), 'inside writes offer the remember checkbox');
  const remember = dlg.querySelector('#chat-tool-remember');
  remember.checked = true;
  chat.onChange({ target: remember });
  await act('chat-tool-allow');
  assert.deepEqual(h.calls('chats_tool_decide').at(-1), { id: c.id, request: S.chat.id, seq: 0, allow: true, remember: true });

  // After the write ends, the card shows its diff and the reply offers undo with the truthful note.
  const m = replyOf(id);
  m.undo = {
    state: 'available', available: true,
    files: [{ path: `${WS}\\notes.md`, new_file: true, status: 'new' }],
    conflicts: [], evicted: [],
  };
  fake.stepTool(id, 0, { status: 'done', is_error: false, ms: 9, result: 'Successfully wrote to notes.md', change_state: 'done', applied: true, undo_state: 'available' });
  fake.end(id, 'done');
  await settle();
  await settle();

  let card = $('.chat-tool');
  assert.equal(card.dataset.state, 'done');
  assert.match(card.textContent, /New file/i);
  await act('chat-tool-toggle', card.querySelector('[data-action="chat-tool-toggle"]'));
  card = $('.chat-tool');
  assert.ok(card.querySelector('.chat-tool-diff').textContent.includes('+hello'));
  const undo = $('.chat-undo');
  assert.ok(undo, 'the reply shows its undo row');
  assert.match(undo.textContent, /Undo this reply's file changes \(1 files\)/);
  assert.match(undo.textContent, /Only undoes Pi's write and edit tools/i);
  assert.match(undo.textContent, /changes made by commands cannot be undone/i);

  await act('chats-undo-pi', undo.querySelector('[data-action="chats-undo-pi"]'));
  assert.deepEqual(h.calls('chats_undo_pi_changes').at(-1), { id: c.id, reply: m.id });
  await settle();
  await settle();
  const afterUndo = $('.chat-undo');
  assert.equal(afterUndo.dataset.undoState, 'undone');
  assert.match(afterUndo.textContent, /The file changes of this reply were undone/i);
  assert.equal($('.chat-undo [data-action="chats-undo-pi"]'), null, 'no second undo button after success');
  card = $('.chat-tool');
  assert.ok(card.querySelector('.chat-tool-diff'), 'the card keeps its diff after undo');
  assert.match(card.querySelector('.chat-tool-undo-note')?.textContent || '', /Undone with this reply/i);
});

test('the undo button is disabled while the conversation is still running', async () => {
  const c = await readyPi();
  const { id } = await doneTool();
  const m = replyOf(id);
  m.undo = {
    state: 'available', available: true,
    files: [{ path: `${WS}\\notes.md`, new_file: true, status: 'new' }],
    conflicts: [], evicted: [],
  };
  await chats.load(S.chat);
  await settle();
  const btn = $('.chat-undo [data-action="chats-undo-pi"]');
  assert.ok(btn, 'a running reply with a recorded write shows the undo row');
  assert.equal(btn.disabled, true, 'undo is disabled while the reply is still running');
  chat.actions['chats-undo-pi'](btn);
  await settle();
  assert.equal(h.calls('chats_undo_pi_changes').length, 0, 'a disabled undo does not call the backend');
  assert.equal($('.chat-undo').dataset.undoState, 'available');
});

test('outside writes do not offer remember, and edit diffs plus conflict/evicted undo results are shown truthfully', async () => {
  const c = await readyPi();
  const id = await beginTurn();
  const outside = fake.addTool(id, {
    server: 'file', tool: 'write', function_name: 'write',
    arguments: JSON.stringify({ path: OUTSIDE, content: 'x' }),
    diff: '-old\n+x', new_file: false, inside: false, can_remember: false,
  });
  await settle();
  const dlg = document.querySelector('#dlg-chat-tool');
  assert.ok(dlg && dlg.innerHTML.includes('chat-tool-allow'));
  assert.match(dlg.textContent, /outside the working folder/i);
  assert.equal(dlg.querySelector('#chat-tool-remember'), null, 'outside writes never offer remember');
  assert.ok(dlg.querySelector('.chat-tool-diff').textContent.includes('-old'));
  h.chat.onKey({ key: 'Escape', target: dlg, isComposing: false, preventDefault() {} });
  await settle();
  assert.deepEqual(h.calls('chats_tool_decide').at(-1), { id: c.id, request: S.chat.id, seq: outside.seq, allow: false, remember: false });

  // Edit with a conflict on undo: refusal lists the file and the card records it.
  const edit = fake.addTool(id, {
    seq: 1, server: 'file', tool: 'edit', function_name: 'edit',
    arguments: JSON.stringify({ path: `${WS}\\notes.md`, edits: [{ oldText: 'a', newText: 'b' }] }),
    diff: '-a\n+b', new_file: false, inside: true, can_remember: true,
  });
  await settle();
  assert.ok(document.querySelector('#dlg-chat-tool #chat-tool-remember'), 'inside edits offer remember');
  assert.match(document.querySelector('#dlg-chat-tool').textContent, /Edit file · edit/);
  await act('chat-tool-allow');
  const m = replyOf(id);
  m.undo = {
    state: 'available', available: true,
    files: [{ path: `${WS}\\notes.md`, new_file: false, status: 'changed' }],
    conflicts: [], evicted: [],
  };
  fake.stepTool(id, 1, { status: 'done', result: 'Successfully replaced 1 block(s)', change_state: 'done', applied: true, undo_state: 'available' });
  fake.end(id, 'done');
  await settle();
  await settle();

  fake.undoResult = { ok: false, reason: 'conflict', files: [`${WS}\\notes.md`], conflicts: [`${WS}\\notes.md`], unavailable: [], failed: [], restored: [], deleted: [] };
  await act('chats-undo-pi', $('.chat-undo [data-action="chats-undo-pi"]'));
  await settle();
  await settle();
  const conflict = $('.chat-undo');
  assert.equal(conflict.dataset.undoState, 'conflict');
  assert.match(conflict.textContent, /Undo refused: these files were changed by another program/i);
  assert.ok(conflict.textContent.includes(`${WS}\\notes.md`));
  assert.ok(conflict.querySelector('.chat-undo-files'), 'conflicting files are listed');
  assert.equal($('.chat-undo [data-action="chats-undo-pi"]'), null, 'a conflict shows the refusal instead of a silent retry button');
  const card = $('.chat-tool[data-seq="1"]');
  await act('chat-tool-toggle', card.querySelector('[data-action="chat-tool-toggle"]'));
  assert.match($('.chat-tool[data-seq="1"] .chat-tool-undo-note')?.textContent || '', /Undo refused/i);
  assert.ok($('.chat-tool[data-seq="1"] .chat-tool-diff').textContent.includes('+b'));
});

test('evicted snapshots are explained in the Pi panel and on the old reply', async () => {
  const c = await readyPi();
  c.piEvicted = [`${WS}\\a.txt`];
  const doneCall = {
    seq: 0, round: 0, at: 0, call_id: 'call_old', server: 'file', tool: 'write', function_name: 'write',
    arguments: JSON.stringify({ path: 'a.txt', content: 'x' }), status: 'done', result: 'ok', is_error: false, ms: 2,
    diff: '', new_file: false, change_state: 'evicted', applied: true, undo_state: 'evicted',
  };
  const m = fake.add(c, c.current_leaf, 'assistant', 'old reply', {
    tools: [doneCall],
    undo: { state: 'evicted', available: false, files: [{ path: `${WS}\\a.txt`, new_file: false, status: 'evicted' }], conflicts: [], evicted: [`${WS}\\a.txt`] },
  });
  m.undo = { state: 'evicted', available: false, files: [{ path: `${WS}\\a.txt`, new_file: false, status: 'evicted' }], conflicts: [], evicted: [`${WS}\\a.txt`] };
  await chats.load(S.chat);
  await settle();
  const panelNote = $('#chat-part-pi .chat-pi-evicted');
  assert.ok(panelNote, 'the Pi panel explains evicted old changes');
  assert.match(panelNote.textContent, /snapshot limit/i);
  assert.ok(panelNote.textContent.includes(`${WS}\\a.txt`));
  const undo = $('.chat-undo');
  assert.equal(undo.dataset.undoState, 'evicted');
  assert.match(undo.textContent, /snapshot limit/i);
  assert.ok(undo.textContent.includes(`${WS}\\a.txt`));
  const card = $('.chat-tool');
  assert.match(card.textContent, /cannot undo/i);
});

test('every new bilingual string exists, matches keys, and never claims a sandbox', () => {
  const keys = [
    'chats.pi_permission', 'chats.pi_perm_ask', 'chats.pi_perm_ask_desc', 'chats.pi_perm_read_only', 'chats.pi_perm_read_only_desc',
    'chats.pi_tools_on_desc', 'chats.pi_tools_read_only_desc', 'chats.pi_permission_failed', 'chats.pi_evicted_note',
    'chats.tool_write_name', 'chats.tool_edit_name', 'chats.tool_target_file_inside', 'chats.tool_confirm_diff',
    'chats.tool_diff_label', 'chats.tool_new_file', 'chats.tool_undo_done', 'chats.tool_undo_conflict', 'chats.tool_undo_evicted',
    'chats.tool_applied_stopped', 'chats.undo_button', 'chats.undo_note', 'chats.undo_done', 'chats.undo_conflict',
    'chats.undo_evicted', 'chats.undo_unavailable', 'chats.undo_ok', 'chats.undo_conflict_toast', 'chats.undo_unavailable_toast',
    'chats.undo_nothing', 'chats.undo_busy', 'chats.undo_failed',
  ];
  for (const lang of ['en', 'zh-CN']) {
    i18n.setLanguage(lang);
    for (const key of keys) {
      const text = i18n.t(key, { count: 2, tool: 'write', files: 'a.txt' });
      assert.ok(text && text.length > 1, `${lang} ${key}`);
      assert.doesNotMatch(text, /沙箱|安全隔离|sandbox/i, `${lang} ${key} must not claim a sandbox: ${text}`);
    }
  }
  i18n.setLanguage('en');
  const en = JSON.parse(readFileSync(new URL('../ui/i18n/en.json', import.meta.url), 'utf8'));
  const zh = JSON.parse(readFileSync(new URL('../ui/i18n/zh-CN.json', import.meta.url), 'utf8'));
  assert.deepEqual(Object.keys(en).sort(), Object.keys(zh).sort());
  const zhText = (key) => { i18n.setLanguage('zh-CN'); const out = i18n.t(key, { count: 2, tool: 'write', files: 'a.txt' }); i18n.setLanguage('en'); return out; };
  assert.match(zhText('chats.undo_button'), /撤销本轮文件改动/);
  assert.match(zhText('chats.undo_note'), /仅撤销 Pi 的写和改工具/);
  assert.match(zhText('chats.pi_perm_read_only'), /只看不改/);
  assert.match(zhText('chats.pi_perm_ask'), /每次问/);
  assert.match(zhText('chats.tool_new_file'), /新建文件/);
});
