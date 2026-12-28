// Files in the composer while they are read: what is staged, what is sent, and when Send waits.
//
// A file is read here, and a read can end long after it was picked: after a send, after its row was removed, or after the person
// went to another conversation. It must end up in the message it was picked for, or nowhere.
// The real chat page on mini-dom.mjs with the backend of fake-chats.mjs. Run: node --test tools/test-chat-attachment-send.mjs
import assert from 'node:assert/strict';
import { beforeEach, test } from 'node:test';
import { chatPage, gate } from './chat-harness.mjs';

const h = await chatPage();
const { S, chat, chats, fake, $, settle, act } = h;

/** Reads a stand-in file: its `bytes` are a promise the test settles. */
globalThis.FileReader = class {
  readAsDataURL(f) {
    this.file = f;
    f.bytes.then((text) => { this.result = `data:${f.type};base64,${btoa(text)}`; this.onload?.(); }, (e) => { this.error = e; this.onerror?.(); });
  }
  abort() { this.file.aborted = true; this.onabort?.(); }
};
function file(name) {
  let done, fail;
  const bytes = new Promise((a, b) => { done = a; fail = b; });
  bytes.catch(() => {});
  return { f: { name, type: 'text/plain', size: 32, bytes }, done: async (text = `text of ${name}`) => { done(text); await settle(); }, fail: async () => { fail(new Error('cannot read')); await settle(); } };
}
const attach = async (...files) => {
  const input = $('#chat-file');
  input.files = files.map((x) => x.f);
  chat.onChange({ target: input });
  await settle();
};
const staged = () => S.chat.attachments.map((a) => a.name);
const sent = () => h.calls('chats_send').map((r) => [r.content, r.files.map((f) => [f.name, atob(f.data)])]);
const removeButtons = () => $('#chat-attach-area').querySelectorAll('[data-action="chat-attach-entry-remove"]');

beforeEach(async () => { fake.reset(); await h.open([['q', 'a']]); });

test('Send waits while a file is read, and the read does not send by itself', async () => {
  h.type('with a file');
  const one = file('first.txt');
  await attach(one);
  assert.match($('#chat-attach-area').textContent, /first\.txt/);
  assert.ok($('#chat-attach-area [role="status"]'));
  assert.equal($('#chat-send').disabled, true);
  assert.equal(await chat.send('directly'), false);
  await act('chat-send');
  assert.deepEqual(sent(), []);
  assert.equal($('#chat-in').value, 'with a file');
  await one.done('first text');
  assert.deepEqual(sent(), []);
  assert.deepEqual(staged(), ['first.txt']);
  assert.equal($('#chat-send').disabled, false);
  await act('chat-send');
  assert.deepEqual(sent(), [['with a file', [['first.txt', 'first text']]]], 'the whole file, as it is');
  assert.deepEqual(staged(), []);
});

test('files are staged in the order they were picked, whichever is read first', async () => {
  const a = file('a.txt'), b = file('b.txt'), c = file('c.txt');
  await attach(a, b, c);
  await b.done();
  await a.done();
  await c.done();
  assert.deepEqual(staged(), ['a.txt', 'b.txt', 'c.txt']);
});

test('a file that is picked while a message is on its way stays for the next one', async () => {
  const first = file('sent.txt');
  await attach(first);
  await first.done();
  const g = gate();
  fake.hold.chats_send = g.wait;
  await h.say('first');
  assert.deepEqual(staged(), []);
  const late = file('late.txt');
  await attach(late);
  await late.done();
  assert.deepEqual(staged(), ['late.txt']);
  g.open();
  await settle();
  fake.end(S.chat.cid);
  await h.say('second');
  assert.deepEqual(sent().map(([text, files]) => [text, files.map(([n]) => n)]), [['first', ['sent.txt']], ['second', ['late.txt']]]);
});

test('a row that was removed does not come back when its read ends, and Send is free at once', async () => {
  const a = file('a.txt'), b = file('b.txt');
  await attach(a, b);
  assert.equal(removeButtons().length, 2);
  await act('chat-attach-entry-remove', removeButtons()[0]);
  assert.equal(a.f.aborted, true);
  assert.equal($('#chat-send').disabled, true, 'the other one is still read');
  await act('chat-attach-entry-remove', removeButtons()[0]);
  assert.equal($('#chat-send').disabled, false);
  await a.done();
  await b.done();
  assert.deepEqual(staged(), []);
});

test('a file that cannot be read says so and holds Send until its row is removed', async () => {
  const good = file('good.txt'), bad = file('bad.txt');
  await attach(good, bad);
  await good.done();
  await bad.fail();
  assert.deepEqual(staged(), ['good.txt']);
  assert.match($('#chat-attach-area [role="alert"]').textContent, /Could not read bad\.txt/);
  h.type('hello');
  await act('chat-send');
  assert.deepEqual(sent(), []);
  await act('chat-attach-entry-remove', removeButtons()[0]);
  assert.equal($('#chat-attach-area [role="alert"]'), null);
  await act('chat-send');
  assert.equal(sent().length, 1);
});

test('a read goes on while another conversation is open, and ends in the one it was picked for', async () => {
  const mine = S.chat.cid, one = file('mine.txt');
  await attach(one);
  await h.open([['x', 'y']], { title: 'Other' });
  await one.done();
  assert.deepEqual(staged(), []);
  assert.equal($('#chat-attach-area').textContent.trim(), '');
  await chats.open(mine);
  await settle();
  assert.deepEqual(staged(), ['mine.txt']);
});

test('an example sends its own words only, and never over a draft', async () => {
  await act('chats-new');
  h.type('my draft');
  const f = file('mine.txt');
  await attach(f);
  await act('chat-suggest', $('#chat-example-0'));
  assert.deepEqual(sent(), [], 'not while a file is read');
  await f.done();
  fake.fail.chats_send = 'chat_store_disk_full';
  await act('chat-suggest', $('#chat-example-0'));
  assert.equal($('#chat-in').value, 'my draft', 'the words of an example do not come back in front of it');
  assert.deepEqual(staged(), ['mine.txt']);
});

test('asking for a failed reply again leaves the draft and the staged files alone', async () => {
  await h.say('question');
  fake.end(S.chat.cid, 'failed');
  h.flush();
  h.type('next draft');
  const f = file('next.txt');
  await attach(f);
  await act('chat-retry');
  assert.equal(h.calls('chats_regenerate').length, 1);
  await f.done();
  assert.equal($('#chat-in').value, 'next draft');
  assert.deepEqual(staged(), ['next.txt']);
});

test('files of a message whose command failed are staged again, before those that were added since', async () => {
  const f = file('one.txt');
  await attach(f);
  await f.done();
  const g = gate();
  fake.hold.chats_send = g.wait;
  fake.fail.chats_send = 'chat_store_busy';
  await h.say('words');
  const late = file('two.txt');
  await attach(late);
  await late.done();
  g.open();
  await settle();
  assert.deepEqual(staged(), ['one.txt', 'two.txt']);
  assert.equal($('#chat-in').value, 'words');
  assert.match($('#chat-attach-area').textContent, /one\.txt[\s\S]*two\.txt/);
});

test('a saved picture is read from the conversation and shown, and a text file stays a name', async () => {
  const c = await h.open([['q', 'a']]);
  fake.files.set('p'.repeat(64), btoa('PNG'));
  [...c.messages.values()][0].files.push({ hash: 'p'.repeat(64), name: 'shot.png', mime: 'image/png', size: 3 }, { hash: 't'.repeat(64), name: '<b>.txt', mime: 'text/plain', size: 3 });
  await chats.load(S.chat);
  await settle();
  assert.equal($('.msg-attach-img').getAttribute('src'), `data:image/png;base64,${btoa('PNG')}`);
  assert.equal($('.attach-file .attach-name').textContent, '<b>.txt');
  assert.equal(h.calls('chats_file').length, 1);
});
