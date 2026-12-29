// What can be done with a single message on the chat page: other versions, editing, going on, a new conversation from here,
// deleting; and the files a conversation is exported to and imported from.
//
// The real chat page on mini-dom.mjs with the backend of fake-chats.mjs. That the message stays where it is on the screen, and
// that every button is reached with the keyboard and without a pointer that hovers, is checked by tools/proof-chats.mjs.
// Run: node --test tools/test-chat-messages.mjs
import assert from 'node:assert/strict';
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
    S.chat.editing = { id: S.chat.messages[0].id, draft: 'ONE', attachments: [], attachError: null, was: { draft: 'one', files: [] } };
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
  // and undoing a delete: what is read at the end of the reply was looked up before it
  const u = await h.open([['one', 'a'], ['two', 'b']]);
  await act('chats-delete-message', item(3, 'chats-delete-message'));
  await h.say('three');
  fake.delta(u.id, 'c');
  h.flush();
  const before = late('chats_get'), undo = fake.chats_undo_delete_message.bind(fake), pressed = gate();
  fake.chats_undo_delete_message = async (req) => { await pressed.wait; delete fake.chats_undo_delete_message; return undo(req); };
  void act('chats-undo', $('#chat-undos').querySelectorAll('button').at(-1));
  await settle();
  fake.end(u.id);
  await settle();
  pressed.open();
  await settle();
  before.open();
  await settle();
  right(u, h.texts());
  await h.say('goes on');
  assert.equal(notes().trim(), '', 'the page knows the version it is at');
  fake.end(u.id);
  await settle();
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

test('what is pressed at a message is done to that message, also when the list is another one by then', async () => {
  /** Deletes the message at 2 in a conversation of three turns, and presses something while the page still reads what is left. */
  const pressed = async (press) => {
    const c = await h.open([['one', 'a'], ['two', 'b'], ['three', 'c']]);
    const g = gate(), real = fake.chats_get.bind(fake);
    fake.chats_get = (req) => { const answer = real(req); delete fake.chats_get; return g.wait.then(() => answer); };
    void act('chats-delete-message', item(2, 'chats-delete-message'));
    await settle();
    void press();
    await settle();
    g.open();
    await settle();
    assert.deepEqual(h.texts(), ['one', 'a']);
    assert.equal(notes().trim(), '');
    return c;
  };
  // the one below went with it, so there is nothing left to do
  await pressed(() => act('chats-delete-message', item(4, 'chats-delete-message')));
  assert.equal(h.calls('chats_delete_message').length, 1);
  await pressed(() => act('chats-edit', button(4, 'chats-edit')));
  assert.equal($('#chat-edit'), null);
  await pressed(() => act('chats-regenerate', button(5, 'chats-regenerate')));
  assert.equal(h.calls('chats_regenerate').length, 0);
  await pressed(() => chats.goOn(S.chat, 'Continue'));
  assert.equal(h.calls('chats_continue').length, 0);
});

test('a second press on a row that has another version by then does not go to that version', async () => {
  for (const [name, cmd] of [['chats-delete-message', 'chats_delete_message'], ['chats-edit', 'chats_edit'], ['chats-regenerate', 'chats_regenerate']]) {
    const user = name === 'chats-edit', at = user ? 2 : 3;
    const c = await h.open([['one', 'a'], ['two', 'b']]);
    const [, , question, reply] = [...c.messages.keys()];
    // the version that takes the place of the one that is deleted
    if (user) { fake.add(c, 2 + (question - 3), 'user', 'TWO'); fake.add(c, c.current_leaf, 'assistant', 'B'); fake.setLeaf(c, reply); }
    else { fake.add(c, question, 'assistant', 'B'); fake.setLeaf(c, reply); }
    await chats.load(S.chat);
    await settle();
    const g = gate(), real = fake.chats_get.bind(fake);
    fake.chats_get = (req) => { const answer = real(req); delete fake.chats_get; return g.wait.then(() => answer); };
    const second = name === 'chats-delete-message' ? () => item(at, name) : () => button(at, name), pressed = second();
    void act('chats-delete-message', item(at, 'chats-delete-message'));
    await settle();
    void act(name, name === 'chats-delete-message' ? second() : pressed);
    await settle();
    g.open();
    await settle();
    assert.equal(versions(at), null);
    assert.deepEqual(h.texts(), user ? ['one', 'a', 'TWO', 'B'] : ['one', 'a', 'two', 'B'], `${name}: the other version is there`);
    assert.equal(h.calls('chats_delete_message').length, 1);
    if (cmd !== 'chats_delete_message') assert.equal(h.calls(cmd).length, 0);
    assert.equal($('#chat-edit'), null);
    for (const u of chats.undos.splice(0)) clearTimeout(u.timer);
    fake.calls.length = 0;
  }
});

test('an item of a menu that was open when the messages changed is about the message it was opened at', async () => {
  const c = await h.open([['one', 'a'], ['two', 'b'], ['three', 'c']]);
  const pressed = item(3, 'chats-delete-message'), id = [...c.messages.keys()][3];
  // the first two messages are not on this branch any more
  fake.add(c, null, 'user', 'ONE');
  await chats.load(S.chat);
  await settle();
  assert.deepEqual(h.texts(), ['ONE']);
  await act('chats-delete-message', pressed);
  assert.deepEqual(h.calls('chats_delete_message').filter((r) => r.message !== id), []);
  assert.deepEqual(h.texts(), ['ONE']);
});

test('while another version is on its way nothing is sent or edited, and nothing is lost', async () => {
  const c = await h.open([['one', 'a'], ['two', 'b']]);
  const [first, , , last] = [...c.messages.keys()];
  fake.add(c, first, 'assistant', 'A');
  fake.setLeaf(c, last);
  await chats.load(S.chat);
  h.flush();
  const g = gate();
  fake.hold.chats_select = g.wait;
  fake.fail.chats_send = 'chat_store_disk_full';
  const before = steps(1)[1];
  void act('chats-version', before);
  await settle();
  h.type('not yet');
  void act('chat-send');
  void chats.send(S.chat, 'behind its back');
  void act('chats-edit', button(2, 'chats-edit'));
  await settle();
  g.open();
  await settle();
  assert.deepEqual(h.texts(), ['one', 'A'], 'the version that was asked for, whole');
  assert.equal(h.calls('chats_send').length, 0);
  assert.match($('#chat-in').value, /not yet/);
  assert.equal($('#chat-edit'), null);
  // and the send that fails on it takes only its own two messages away
  await act('chat-send');
  assert.deepEqual(h.texts(), ['one', 'A']);
  assert.match(notes(), /disk is full/);
});

test('a turn that fails after the page has read another branch leaves that branch alone', async () => {
  const c = await h.open([['one', 'a'], ['two', 'b']]);
  for (const works of [false, true]) {
    const g = gate();
    fake.hold.chats_regenerate = g.wait;
    if (!works) fake.fail.chats_regenerate = 'chat_store_disk_full';
    void act('chats-regenerate', button(3, 'chats-regenerate'));
    await settle();
    await chats.load(S.chat); // "Try again" of an earlier failure, for example
    g.open();
    await settle();
    assert.deepEqual(h.texts(), works ? ['one', 'a', 'two', ''] : ['one', 'a', 'two', 'b']);
  }
  fake.delta(c.id, 'B');
  fake.end(c.id);
  await settle();
  assert.deepEqual(h.texts(), ['one', 'a', 'two', 'B']);
});

test('an old answer is never shown, however often it comes; then there is a button to try again', async () => {
  const c = await h.open([['one', 'a'], ['two', 'b']]);
  const old = structuredClone(fake.get(c.id)), real = fake.chats_get.bind(fake);
  let stale = 2;
  fake.chats_get = (req) => (stale-- > 0 ? structuredClone(old) : real(req));
  try {
    await act('chats-delete-message', item(2, 'chats-delete-message'));
    assert.deepEqual(h.texts(), ['one', 'a'], 'twice an old one');
    await act('chats-undo', $('#chat-undos button'));
    stale = Infinity;
    old.conversation.version = S.chat.version;
    await act('chats-delete-message', item(2, 'chats-delete-message'));
    assert.match(notes(), /could not be brought up to date/);
    h.type('keep me');
    await act('chat-send');
    assert.equal(h.calls('chats_send').length, 0, 'nothing is built on what is out of date');
    assert.equal($('#chat-in').value, 'keep me');
    stale = 0;
    await act('chats-reload');
    assert.deepEqual(h.texts(), ['one', 'a']);
    assert.equal(notes().trim(), '');
  } finally { delete fake.chats_get; }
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

test('each message keeps its own unsent changes until they are sent or given up', async () => {
  const c = await withFiles();
  await h.say('second');
  fake.delta(c.id, 'fine');
  fake.end(c.id);
  await settle();
  const marked = () => [0, 2].map((i) => entry(i).textContent.includes('Unsent changes'));
  const names = () => $('#chat-edit-files').querySelectorAll('.attach-name').map((n) => n.textContent);
  // nothing was changed, so there is nothing to keep
  await act('chats-edit', button(0, 'chats-edit'));
  await act('chats-edit', button(2, 'chats-edit'));
  assert.deepEqual(marked(), [false, false]);
  write('SECOND');
  await act('chats-edit', button(0, 'chats-edit'));
  assert.deepEqual(marked(), [false, true]);
  write('LOOK');
  await act('chat-unattach', $('#chat-edit-files').querySelectorAll('[data-action="chat-unattach"]')[0]);
  // a file that is still read when the other message is edited
  let done;
  const reader = globalThis.FileReader;
  globalThis.FileReader = class { readAsDataURL() { done = () => { this.result = 'data:text/plain;base64,Yw=='; this.onload(); }; } abort() {} };
  try {
    $('#chat-file').click = () => {};
    await act('chat-attach', $('.editing [data-action="chat-attach"]'));
    Object.assign($('#chat-file'), { files: [{ name: 'c.txt', type: 'text/plain', size: 1 }] });
    chat.onChange({ target: $('#chat-file') });
    await settle();
    await act('chats-edit', button(2, 'chats-edit'));
    assert.equal($('#chat-edit').value, 'SECOND');
    assert.deepEqual(marked(), [true, false]);
    done();
    await settle();
  } finally { globalThis.FileReader = reader; }
  assert.deepEqual(names(), [], 'the file went to the message it was added to');
  await act('chats-edit', button(0, 'chats-edit'));
  assert.deepEqual([$('#chat-edit').value, names()], ['LOOK', ['b.txt', 'c.txt']]);
  await act('chats-edit-cancel');
  assert.deepEqual(marked(), [false, true], 'given up is gone, and the other one waits');
  assert.equal(entry(0).querySelector('.msg-attach').querySelectorAll('[data-action="chat-unattach"]').length, 0, 'the message has its own files again, not those of the editor');
  assert.deepEqual(['a.txt', 'b.txt', 'c.txt'].map((n) => entry(0).textContent.includes(n)), [true, true, false]);
  await act('chats-edit', button(0, 'chats-edit'));
  assert.deepEqual([$('#chat-edit').value, names()], ['look', ['a.txt', 'b.txt']]);
  await act('chats-edit', button(2, 'chats-edit'));
  await act('chats-edit-send');
  assert.deepEqual(h.texts(), ['look', 'seen', 'SECOND', '']);
  assert.deepEqual(marked(), [false, false]);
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
  await settle();
  // the refused question is shown with its reason; there is no empty reply bubble under it
  assert.deepEqual(h.texts(), ['one', 'a', 'with a picture']);
  assert.equal($('#chat-list').children.length, 3);
  assert.equal($('.msg.assistant.refused'), null);
  assert.ok($('.msg.refused').textContent.includes('Not sent'));
  assert.equal(notes().includes('The model returned no content.'), false);
  assert.equal(button(2, 'chats-edit').disabled, false);
  assert.equal($('.msg.refused').parentElement.querySelector('[data-action="chats-regenerate"]'), null, 'the refused question cannot be answered again');
});

test('a refused regenerated reply keeps the way back to the earlier answer and is not a blank bubble', async () => {
  const c = await h.open([['q', 'good']]);
  await act('chats-regenerate', button(1, 'chats-regenerate'));
  fake.end(c.id, 'refused', { sent: false, error: { code: 'chat_vision_required', params: { model: 'm' } } });
  h.flush();
  await settle();
  const row = $('#chat-list').children[1];
  assert.ok(row.classList.contains('reply-block'));
  assert.ok(row.querySelector('.msg.assistant.refused').textContent.includes('Not sent'));
  assert.equal(row.querySelector('.msg.assistant.refused').textContent.includes('good'), false);
  const steps = row.querySelectorAll('[data-action="chats-version"]');
  assert.equal(steps.length, 2, 'the earlier answer is a version away');
  assert.equal(steps[0].disabled, false);
  await act('chats-version', steps[0]);
  assert.deepEqual(h.texts(), ['q', 'good']);
});

test('a picture refused by a model that reads text only leaves no blank reply and keeps the draft and file', async () => {
  const picture = { kind: 'image', name: 'a.png', size: 3, mime: 'image/png', url: `data:image/png;base64,${btoa('PNG')}` };
  const c = await h.open([['q', 'a']]);
  S.chat.attachments = [picture];
  await h.say('look at this');
  fake.end(c.id, 'refused', { sent: false, error: { code: 'chat_vision_required', params: { model: 'm' } } });
  h.flush();
  await settle();
  assert.match(notes(), /This model reads text only/);
  assert.ok($('.msg.refused').textContent.includes('look at this') && $('.msg.refused').textContent.includes('Not sent'));
  assert.equal($('.msg.assistant.refused'), null);
  assert.equal(notes().includes('The model returned no content.'), false);
  assert.equal($('#chat-list').children.length, 3);
  assert.equal($('#chat-in').value, 'look at this');
  assert.deepEqual(S.chat.attachments.map((a) => a.name), ['a.png']);
  // reading the saved refusal again draws the same page: one refused question, no empty reply
  await chats.load(S.chat);
  await settle();
  assert.deepEqual(h.texts(), ['q', 'a', 'look at this']);
  assert.equal($('#chat-list').children.length, 3);
  assert.equal($('.msg.assistant.refused'), null);
  assert.equal($('#chat-in').value, 'look at this');
  assert.deepEqual(S.chat.attachments.map((a) => a.name), ['a.png']);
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
    chats.beginEdit(S.chat, S.chat.messages[0].id);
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
  const reasons = { chat_import_not_plinth: 'not a conversation exported from Plinth', chat_import_version: 'Update Plinth', chat_import_damaged: 'damaged or was changed' };
  for (const [code, words] of Object.entries(reasons)) {
    const said = await refused(code, { detail: 'English words of the store' });
    assert.ok(said.includes(words), said);
    assert.equal(said.match(/Nothing was/g).length, 1, 'it is said once');
    assert.equal(said.includes('of the store'), false);
  }
  assert.match(await refused('chat_too_large', { size: 6e8, limit: 5.4e8 }), /too large[\s\S]*Nothing was added/);
  assert.match(await refused('io_error', { path: 'D:/x.json', detail: 'gone' }), /D:\/x\.json/);
  assert.equal(chats.list.items.length, before);
  await act('chats-dismiss');
  assert.equal($('#chat-side-notes').textContent.trim(), '');
});

/* ---------- a reply without words ---------- */

test('a reply that ended well without a word says so, with its thinking, and also after it is read again', async () => {
  const tail = () => entry(1).querySelector('.msg-tail')?.textContent ?? null, NONE = 'The model returned no content.';
  for (const [thinking, words] of [['', ''], ['Let me see.', ''], ['', ' \n']]) {
    const c = await h.open([['q', 'old']]);
    await act('chats-regenerate', button(1, 'chats-regenerate'));
    fake.delta(c.id, words, { thinking });
    h.flush();
    assert.notEqual(tail(), NONE, 'not while it can still come');
    fake.end(c.id);
    await settle();
    assert.equal(tail(), NONE);
    assert.equal(entry(1).querySelector('.think-text')?.textContent ?? '', thinking);
    await chats.load(S.chat);
    await settle();
    assert.equal(tail(), NONE);
    assert.equal([...c.messages.values()].at(-1).content, words, 'what is saved is what came');
  }
  for (const [status, more, said] of [['done', { finish_reason: 'length' }, /limit/], ['stopped', {}, /[Ss]topped/], ['failed', {}, /failed/]]) {
    const c = await h.open([['q', 'old']]);
    await act('chats-regenerate', button(1, 'chats-regenerate'));
    fake.end(c.id, status, more);
    await settle();
    assert.match(tail(), said);
    assert.notEqual(tail(), NONE);
  }
});
