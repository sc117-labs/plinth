// What can be done with a single message on the chat page: other versions, editing, going on, a new conversation from here,
// deleting; and the files a conversation is exported to and imported from.
//
// The real chat page on mini-dom.mjs with the backend of fake-chats.mjs. That the message stays where it is on the screen, and
// that every button is reached with the keyboard and without a pointer that hovers, is checked by tools/proof-chats.mjs.
// Run: node --test tools/test-chat-messages.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { beforeEach, test } from 'node:test';
import { chatPage, gate, MODEL, TARGET } from './chat-harness.mjs';

const h = await chatPage();
const { S, chat, chats, fake, $, settle, act } = h;

beforeEach(async () => {
  fake.reset();
  fake.prefill = true;
  for (const u of chats.undos.splice(0)) clearTimeout(u.timer);
  chats.importing.error = null;
  S.instance = { ...MODEL };
});

/** The entry of the message at `i`, a button in its foot, and an item of its menu. */
const entry = (i) => $('#chat-list').children[i];
const button = (i, action) => entry(i).querySelector(`.msg-foot [data-action="${action}"]`);
const item = (i, action) => { chat.actions['chats-message-menu'](button(i, 'chats-message-menu')); return $(`#chat-menu [data-action="${action}"]`); };
const versions = (i) => entry(i).querySelector('.versions')?.textContent ?? null;
const steps = (i) => entry(i).querySelectorAll('[data-action="chats-version"]');
const notes = () => $('#chat-part-notes').textContent;

/* ---------- another reply ---------- */

test('a reply is written again as another version, and the old one is a press away', async () => {
  const c = await h.open([['q', 'first']]);
  assert.equal(versions(1), null, 'one version is no choice');
  await act('chats-regenerate', button(1, 'chats-regenerate'));
  assert.deepEqual(h.calls('chats_regenerate'), [{ id: c.id, parent: 1, version: 1 }]);
  assert.deepEqual(h.texts(), ['q', '']);
  fake.delta(c.id, 'second');
  fake.end(c.id);
  h.flush();
  assert.equal(versions(1), '2/2');
  assert.deepEqual(steps(1).map((b) => b.disabled), [false, true]);
  await act('chats-version', steps(1)[0]);
  assert.deepEqual(h.calls('chats_select'), [{ id: c.id, message: 2 }]);
  assert.deepEqual([h.texts(), versions(1)], [['q', 'first'], '1/2']);
  // the version the switch made is the one the next message names
  await h.say('go on from the first');
  assert.equal(h.calls('chats_send')[0].version, c.version - 1);
  assert.equal(h.calls('chats_send')[0].parent, 2);
});

test('an earlier reply written again takes what followed it along to its own version', async () => {
  const c = await h.open([['one', 'a'], ['two', 'b'], ['three', 'c']]);
  await act('chats-regenerate', button(1, 'chats-regenerate'));
  fake.delta(c.id, 'A');
  fake.end(c.id);
  h.flush();
  assert.deepEqual(h.texts(), ['one', 'A']);
  await act('chats-version', steps(1)[0]);
  assert.deepEqual(h.texts(), ['one', 'a', 'two', 'b', 'three', 'c']);
});

test('a command that fails puts every message back where it was', async () => {
  await h.open([['one', 'a'], ['two', 'b']]);
  fake.fail.chats_regenerate = 'chat_store_disk_full';
  await act('chats-regenerate', button(1, 'chats-regenerate'));
  assert.deepEqual(h.texts(), ['one', 'a', 'two', 'b']);
  assert.match(notes(), /The disk is full/);
});

test('the menu of a message has what is not beside it already, and all of it where nothing can hover', async () => {
  await h.open([['one', 'a'], ['two', 'b']]);
  assert.deepEqual([1, 3].map((i) => entry(i).classList.contains('last')), [false, true]);
  const menu = (i) => { item(i, ''); return $('#chat-menu').querySelectorAll('button').map((b) => b.textContent); };
  for (const i of [1, 3]) {
    assert.ok(button(i, 'chat-copy') && button(i, 'chats-regenerate'));
    assert.deepEqual(menu(i), ['New chat from here', 'Delete']);
  }
  assert.ok(button(0, 'chats-edit'));
  assert.deepEqual(menu(0), ['Copy', 'Delete']);
  const real = globalThis.matchMedia;
  globalThis.matchMedia = (query) => ({ matches: query !== '(hover: hover)' });
  try {
    for (const i of [1, 3]) assert.deepEqual(menu(i), ['Copy', 'Regenerate', 'New chat from here', 'Delete']);
    assert.deepEqual(menu(0), ['Copy', 'Edit', 'Delete']);
  } finally { globalThis.matchMedia = real; }
});

test('while a reply is written, what the backend would refuse cannot be pressed; if it refuses after all, it says why', async () => {
  const c = await h.open([['one', 'a'], ['two', 'b']]);
  await act('chats-regenerate', button(3, 'chats-regenerate'));
  fake.end(c.id);
  h.flush();
  await h.say('three');
  assert.deepEqual(steps(3).map((b) => b.disabled), [true, true]);
  assert.equal(button(0, 'chats-edit').disabled, true);
  assert.equal(button(1, 'chats-regenerate').disabled, true);
  assert.equal(item(1, 'chats-fork').disabled, false, 'a copy of what is finished is no trouble');
  assert.equal(button(5, 'chats-message-menu'), null, 'nothing to do with a reply that is not there yet');
  fake.end(c.id);
  h.flush();
  fake.fail.chats_regenerate = 'chat_busy';
  await act('chats-regenerate', button(5, 'chats-regenerate'));
  assert.match(notes(), /still writing a reply/);
  fake.fail.chats_select = 'chat_store_busy';
  await act('chats-version', steps(3)[0]);
  assert.match(notes(), /Another program is using/);
  assert.equal(h.texts().length, 6);
});

test('what is done with a message right after the end of a reply is not undone by the reading of it', async () => {
  /** A reply ends, something is done at once, and only then comes what was read at the end. */
  const meanwhile = async (run) => {
    const c = await h.open([['one', 'a'], ['two', 'b']]);
    await act('chats-regenerate', button(3, 'chats-regenerate'));
    fake.delta(c.id, 'B');
    const g = gate(), real = fake.chats_get.bind(fake);
    fake.chats_get = (req) => { const answer = real(req); delete fake.chats_get; return g.wait.then(() => answer); };
    fake.end(c.id);
    h.flush();
    void run();
    await settle();
    g.open();
    await settle();
    assert.equal(S.chat.version, c.version);
    assert.equal(notes().trim(), '');
    return h.texts();
  };
  assert.deepEqual(await meanwhile(() => act('chats-version', steps(3)[0])), ['one', 'a', 'two', 'b']);
  assert.deepEqual(await meanwhile(() => act('chats-delete-message', item(2, 'chats-delete-message'))), ['one', 'a']);
  assert.deepEqual(await meanwhile(() => act('chats-regenerate', button(1, 'chats-regenerate'))), ['one', '']);
  await meanwhile(() => act('chats-edit', button(2, 'chats-edit')));
  assert.equal($('#chat-edit').value, 'two');
  assert.deepEqual(await meanwhile(async () => {
    S.chat.editing = { id: S.chat.messages[0].id, draft: 'ONE', attachments: [], attachError: null };
    return chats.sendEdit(S.chat);
  }), ['ONE', '']);
});

test('an answer that is older than what the page knows by then takes nothing back', async () => {
  /** The backend does `cmd` at once, but its answer comes after the reply has ended. */
  const late = (cmd) => {
    const g = gate(), real = fake[cmd].bind(fake);
    fake[cmd] = (req) => { const answer = structuredClone(real(req)); delete fake[cmd]; return g.wait.then(() => answer); };
    return g;
  };
  const writing = async () => {
    const c = await h.open([['one', 'a'], ['two', 'b']]);
    await h.say('three');
    fake.delta(c.id, 'c');
    h.flush();
    return c;
  };
  const right = (c, texts) => { assert.deepEqual(h.texts(), texts); assert.equal(S.chat.version, c.version); assert.equal(S.chat.busy, false); assert.equal(notes().trim(), ''); };
  // deleting: what is read at the end of the reply was looked up before the delete
  const c = await writing(), read = late('chats_get'), real = fake.chats_delete_message.bind(fake), asked = gate();
  fake.chats_delete_message = async (req) => { await asked.wait; delete fake.chats_delete_message; return real(req); };
  void act('chats-delete-message', item(0, 'chats-delete-message'));
  await settle();
  fake.end(c.id);
  await settle();
  asked.open();
  await settle();
  read.open();
  await settle();
  right(c, []);
  // a new name, and a message that was looked for
  const d = await writing(), named = late('chats_rename');
  void chats.rename(d.id, 'New');
  await settle();
  fake.end(d.id);
  await settle();
  named.open();
  await settle();
  right(d, ['one', 'a', 'two', 'b', 'three', 'c']);
  assert.equal($('#h-chat').textContent, 'New');
  const e = await h.open([['one', 'a']]), [first, other] = [...e.messages.keys()];
  fake.add(e, first, 'assistant', 'A');
  await chats.load(S.chat);
  await h.say('two');
  fake.delta(e.id, 'b');
  const found = late('chats_select');
  void chats.openHit(e.id, other);
  await settle();
  fake.end(e.id);
  await settle();
  found.open();
  await settle();
  right(e, ['one', 'a']);
});

/* ---------- going on ---------- */

test('going on is offered only for a last reply that ended too early and has words', async () => {
  const offered = async (...replies) => { await h.open(replies.map(([text, more]) => ['q', text, more])); return replies.map((_, i) => !!button(i * 2 + 1, 'chats-continue')); };
  assert.deepEqual(await offered(['whole', { status: 'done', finish_reason: 'stop' }]), [false]);
  assert.deepEqual(await offered(['half', { status: 'stopped' }]), [true]);
  assert.deepEqual(await offered(['half', { status: 'interrupted' }]), [true]);
  assert.deepEqual(await offered(['half', { status: 'done', finish_reason: 'length' }]), [true]);
  assert.deepEqual(await offered(['half', { status: 'failed' }]), [false]);
  assert.deepEqual(await offered([' \n', { status: 'stopped', thinking: 'only this' }]), [false]);
  assert.deepEqual(await offered(['half', { status: 'stopped' }], ['whole']), [false, false]);
});

test('an engine that takes up its last word goes on without a message; another is asked with one that is shown', async () => {
  const c = await h.open([['q', 'half a sen', { status: 'stopped' }]]);
  await act('chats-continue', button(1, 'chats-continue'));
  assert.deepEqual(h.calls('chats_continue'), [{ id: c.id, parent: 2, version: 1, content: 'Continue' }]);
  fake.delta(c.id, 'tence.');
  fake.end(c.id, 'stopped');
  h.flush();
  assert.deepEqual(h.texts(), ['q', 'half a sen', 'tence.']);
  fake.prefill = false;
  await act('chats-continue', button(2, 'chats-continue'));
  fake.delta(c.id, 'More.');
  fake.end(c.id);
  h.flush();
  assert.deepEqual(h.texts(), ['q', 'half a sen', 'tence.', 'Continue', 'More.']);
  // written again, it is the question that is answered, not the message before it on the page
  await act('chats-regenerate', button(2, 'chats-regenerate'));
  assert.equal(h.calls('chats_regenerate')[0].parent, 1);
  assert.deepEqual(h.texts(), ['q', '']);
});

/* ---------- a new conversation from here ---------- */

test('a new conversation begins with everything up to a message, and the old one is as it was', async () => {
  const c = await h.open([['one', 'a'], ['two', 'b']], { title: 'Trip' });
  await act('chats-fork', item(1, 'chats-fork'));
  assert.deepEqual(h.calls('chats_fork'), [{ id: c.id, message: 2, title: 'Trip (branch)' }]);
  assert.notEqual(S.chat.cid, c.id);
  assert.deepEqual(h.texts(), ['one', 'a']);
  assert.equal($('#h-chat').textContent, 'Trip (branch)');
  await chats.open(c.id);
  await settle();
  assert.deepEqual(h.texts(), ['one', 'a', 'two', 'b']);
});

/* ---------- deleting ---------- */

test('deleting a message takes what follows along, says how many, and can be undone', async () => {
  const c = await h.open([['one', 'a'], ['two', 'b'], ['three', 'c']]);
  await act('chats-delete-message', item(2, 'chats-delete-message'));
  assert.deepEqual(h.calls('chats_delete_message'), [{ id: c.id, message: 3 }]);
  assert.deepEqual(h.texts(), ['one', 'a']);
  assert.match($('#chat-undos').textContent, /Deleted 4 messages/);
  await act('chats-undo', $('#chat-undos button'));
  assert.deepEqual(h.texts(), ['one', 'a', 'two', 'b', 'three', 'c']);
  assert.equal($('#chat-undos').children.length, 0);
  await h.say('still at the right version');
  assert.equal(h.calls('chats_send').length, 1);
  assert.equal(notes().trim(), '');
});

test('of two deletions the later one is undone first; until then the other says why and stays', async () => {
  await h.open([['one', 'a'], ['two', 'b']]);
  await act('chats-delete-message', item(2, 'chats-delete-message'));
  await act('chats-delete-message', item(0, 'chats-delete-message'));
  assert.deepEqual(h.texts(), []);
  const [first, second] = $('#chat-undos').querySelectorAll('button');
  await act('chats-undo', first);
  assert.equal($('#chat-undos').children.length, 2, 'it can still be undone, only not yet');
  await act('chats-undo', second);
  assert.deepEqual(h.texts(), ['one', 'a']);
  await act('chats-undo', $('#chat-undos button'));
  assert.deepEqual(h.texts(), ['one', 'a', 'two', 'b']);
});

test('deleting the question of a reply that is written stops it and leaves the conversation free', async () => {
  const c = await h.open([['one', 'a']]);
  await h.say('two');
  fake.delta(c.id, 'half');
  h.flush();
  await act('chats-delete-message', item(2, 'chats-delete-message'));
  assert.deepEqual(h.texts(), ['one', 'a']);
  assert.equal($('#chat-send').dataset.action, 'chat-send');
  assert.equal(chats.live.has(c.id), false);
  await h.say('again');
  assert.deepEqual(h.texts(), ['one', 'a', 'again', '']);
});

test('deleting one version shows the one beside it', async () => {
  const c = await h.open([['q', 'first']]);
  await act('chats-regenerate', button(1, 'chats-regenerate'));
  fake.delta(c.id, 'second');
  fake.end(c.id);
  h.flush();
  await act('chats-delete-message', item(1, 'chats-delete-message'));
  assert.deepEqual([h.texts(), versions(1)], [['q', 'first'], null]);
});

/* ---------- editing ---------- */

const FILE = { kind: 'text', name: 'a.txt', size: 1, mime: 'text/plain', url: 'data:text/plain;base64,YQ==' };
/** A conversation whose first question has two files. */
async function withFiles() {
  const c = await h.open();
  S.chat.attachments = [{ ...FILE }, { ...FILE, name: 'b.txt' }];
  await h.say('look');
  fake.delta(c.id, 'seen');
  fake.end(c.id);
  h.flush();
  return c;
}
const write = (text) => { $('#chat-edit').value = text; chat.onInput({ target: $('#chat-edit') }); };

test('an edited message is another version with its files, and what followed stays with the old one', async () => {
  const c = await withFiles();
  h.type('a draft of the next message');
  await act('chats-edit', button(0, 'chats-edit'));
  assert.equal($('#chat-edit').value, 'look');
  assert.deepEqual($('#chat-edit-files').querySelectorAll('.attach-name').map((n) => n.textContent), ['a.txt', 'b.txt']);
  // one goes, the other stays, a new one comes
  await act('chat-unattach', $('#chat-edit-files').querySelectorAll('[data-action="chat-unattach"]')[0]);
  S.chat.editing.attachments = [...S.chat.editing.attachments, { ...FILE, name: 'c.txt' }];
  write('look closer');
  await act('chats-edit-send');
  const [edit] = h.calls('chats_edit'), kept = [...c.messages.values()][0].files[1];
  assert.deepEqual(edit, { id: c.id, parent: null, version: 3, content: 'look closer', files: [{ message: 1, hash: kept.hash }, { name: 'c.txt', mime: 'text/plain', data: 'YQ==' }] });
  assert.deepEqual(h.texts(), ['look closer', '']);
  fake.delta(c.id, 'closer');
  fake.end(c.id);
  h.flush();
  assert.equal(versions(0), '2/2');
  assert.equal($('#chat-in').value, 'a draft of the next message', 'the composer has nothing to do with it');
  await act('chats-version', steps(0)[0]);
  assert.deepEqual(h.texts(), ['look', 'seen']);
  assert.ok(entry(0).textContent.includes('a.txt'));
});

test('an edit in the middle names the message before it, and Escape gives it up', async () => {
  await h.open([['one', 'a'], ['two', 'b']]);
  await act('chats-edit', button(2, 'chats-edit'));
  write('TWO');
  chat.onKey({ key: 'Escape', target: $('#chat-edit'), preventDefault() {} });
  await settle();
  assert.equal($('#chat-edit'), null);
  assert.deepEqual(h.texts(), ['one', 'a', 'two', 'b']);
  await act('chats-edit', button(2, 'chats-edit'));
  assert.equal($('#chat-edit').value, 'two', 'what was given up is gone');
  write('2');
  chat.onKey({ key: 'Enter', target: $('#chat-edit'), preventDefault() {} });
  await settle();
  assert.equal(h.calls('chats_edit')[0].parent, 2);
  assert.deepEqual(h.texts(), ['one', 'a', '2', '']);
});

test('an edit that was not taken is still there to be tried again, also when the conversation had changed', async () => {
  const c = await h.open([['one', 'a'], ['two', 'b']]);
  await act('chats-edit', button(0, 'chats-edit'));
  write('ONE');
  fake.change(c.id, { title: 'Changed elsewhere' });
  await act('chats-edit-send');
  assert.match(notes(), /The conversation has changed/);
  assert.equal($('#chat-edit').value, 'ONE');
  assert.equal(h.texts().length, 3, 'the other messages are back');
  await act('chats-edit-send');
  assert.equal(h.calls('chats_edit').length, 2);
  assert.deepEqual(h.texts(), ['ONE', '']);
});

test('an edit stays with its conversation', async () => {
  const c = await h.open([['one', 'a']]);
  await act('chats-edit', button(0, 'chats-edit'));
  write('half done');
  await h.open([['x', 'y']]);
  assert.equal($('#chat-edit'), null);
  await chats.open(c.id);
  await settle();
  assert.equal($('#chat-edit').value, 'half done');
});

test('an edit is still there, with its files, after a look at many other conversations', async () => {
  const c = await withFiles();
  await act('chats-edit', button(0, 'chats-edit'));
  write('half done');
  for (let i = 0; i < 15; i++) await h.open([['x', `${i}`]]);
  await chats.open(c.id);
  await settle();
  assert.equal($('#chat-edit')?.value, 'half done');
  assert.deepEqual($('#chat-edit-files').querySelectorAll('.attach-name').map((n) => n.textContent), ['a.txt', 'b.txt']);
});

test('a question that was refused can be edited, but not answered again', async () => {
  const c = await h.open([['one', 'a']]);
  await h.say('with a picture');
  fake.end(c.id, 'refused', { sent: false, error: { code: 'chat_vision_required', params: { model: 'm' } } });
  h.flush();
  assert.equal(button(3, 'chats-regenerate').disabled, true);
  assert.equal(button(2, 'chats-edit').disabled, false);
});

/* ---------- going on elsewhere while something takes its time ---------- */

test('what was asked for in one conversation takes nobody out of another one, and no focus out of a field', async () => {
  /** Presses something in a conversation, does `then` while the backend is busy with `cmd`, and lets it finish. */
  const during = async (cmd, press, then) => {
    const b = await h.open([['other', 'thing']], { title: 'B' }), a = await h.open([['one', 'a'], ['two', 'b']], { title: 'A' });
    fake.add(a, [...a.messages.keys()][2], 'assistant', 'B');
    await chats.load(S.chat);
    h.flush();
    const g = gate();
    fake.hold[cmd] = g.wait;
    const pressed = press();
    pressed.focus();
    void act(pressed.dataset.action, pressed);
    await settle();
    await then(b);
    g.open();
    await settle();
    const focus = document.activeElement, where = S.chat.cid === a.id ? 'A' : S.chat.cid === b.id ? 'B' : 'new';
    return [where, !focus.isConnected ? 'none' : focus.id || focus.dataset.action || 'none', a];
  };
  const away = async (b) => { await chats.open(b.id); await settle(); $('#chat-in').focus(); };
  const typing = () => $('#chat-in').focus();
  const waits = {
    chats_fork: [() => item(1, 'chats-fork'), ['new', 'h-chat'], ['new', 'chat-in']],
    chats_import: [() => $('[data-action="chats-import"]'), ['new', 'h-chat'], ['new', 'chat-in']],
    chats_select: [() => steps(3)[0], ['A', 'chats-version'], ['A', 'chat-in']],
    chats_delete_message: [() => item(2, 'chats-delete-message'), ['A', 'undo'], ['A', 'chat-in']],
  };
  for (const [cmd, [press, stayed, typed]] of Object.entries(waits)) {
    const [where, focus] = await during(cmd, press, () => {});
    assert.deepEqual([where, focus.replace(/^undo-.*/, 'undo')], stayed, `${cmd}, waited for`);
    assert.deepEqual((await during(cmd, press, typing)).slice(0, 2), typed, `${cmd}, typing meanwhile`);
    const count = chats.list.items.length;
    assert.deepEqual((await during(cmd, press, away)).slice(0, 2), ['B', 'chat-in'], `${cmd}, elsewhere by then`);
    assert.equal(chats.list.items.length - count, 2 + (cmd === 'chats_fork' || cmd === 'chats_import'), 'what was made is in the list');
  }
});

test('an editor that opens late takes the focus only from the message it was asked for at', async () => {
  const late = async (then) => {
    const b = await h.open([['x', 'y']]);
    chats.beginEdit(S.chat, 0);
    await settle();
    const c = await withFiles();
    await settle();
    for (const m of S.chat.messages) for (const a of m.attachments || []) delete a.hash; // sent a moment ago
    const g = gate();
    fake.hold.chats_get = g.wait;
    const edit = button(0, 'chats-edit');
    edit.focus();
    void act('chats-edit', edit);
    await settle();
    await then(b);
    g.open();
    await settle();
    assert.equal(S.chat.cid === c.id || S.chat.cid === b.id, true);
    return document.activeElement.id;
  };
  assert.equal(await late(() => {}), 'chat-edit');
  assert.equal(await late(() => $('#chat-in').focus()), 'chat-in');
  assert.equal(await late(async (b) => { await chats.open(b.id); await settle(); assert.ok($('#chat-edit')); $('#chat-search').focus(); }), 'chat-search');
});

/* ---------- export and import ---------- */

test('a conversation is exported in both forms, and says where it went', async () => {
  const c = await h.open([['q', 'a']]);
  const menu = () => { chat.actions['chats-menu']($('#chat-title-menu')); return $('#chat-menu').querySelectorAll('[data-action="chats-export"]'); };
  await act('chats-export', menu()[0]);
  await act('chats-export', menu()[1]);
  assert.deepEqual(h.calls('chats_export'), [{ id: c.id, format: 'markdown' }, { id: c.id, format: 'json' }]);
  assert.ok(h.root.querySelector('#toasts').innerHTML.includes('Saved to C:/chat.json'));
});

test('an imported conversation is opened, and nothing happens when no file is picked', async () => {
  await h.open([['q', 'a']]);
  await act('chats-import');
  assert.equal($('#h-chat').textContent, 'Imported');
  assert.match($('#chat-why').textContent, /This conversation was imported/);
  const before = chats.list.items.length, real = fake.chats_import;
  fake.chats_import = () => ({ cancelled: true });
  try { await act('chats-import'); } finally { fake.chats_import = real; }
  assert.equal(chats.list.items.length, before);
  assert.equal($('#chat-side-notes').textContent.trim(), '');
});

test('a file that cannot be imported says why, adds nothing, and the note can be dismissed', async () => {
  await h.open([['q', 'a']]);
  const before = chats.list.items.length;
  const refused = async (code, params) => { fake.fail.chats_import = { code, params }; await act('chats-import'); return $('#chat-side-notes').textContent; };
  const said = (detail) => refused('chat_not_accepted', { detail: `not accepted: ${detail}` });
  assert.match(await said('the import is not a Plinth chat export'), /not a conversation that Plinth exported/);
  assert.match(await said('the import has another format or a newer version'), /Update Plinth/);
  assert.match(await said('an attachment does not match its size or hash'), /damaged or was changed/);
  assert.match(await refused('chat_too_large', { size: 6e8, limit: 5.4e8 }), /too large[\s\S]*Nothing was added/);
  assert.match(await refused('io_error', { path: 'D:/x.json', detail: 'gone' }), /D:\/x\.json/);
  assert.equal(chats.list.items.length, before);
  await act('chats-dismiss');
  assert.equal($('#chat-side-notes').textContent.trim(), '');
});

test('the words the page looks for in a refused import are the ones the store says', async () => {
  const { IMPORT_REASONS } = await h.load('screens/chat/side.js');
  const store = readFileSync(new URL('../../plinth-chatstore/src/transfer.rs', import.meta.url), 'utf8');
  for (const words of Object.keys(IMPORT_REASONS)) assert.ok(store.includes(words), words);
});
