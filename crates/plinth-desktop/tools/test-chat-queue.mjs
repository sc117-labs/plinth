// Queueing messages while a reply is written, and stopping with Esc: the composer queue, the order of sends, restoring
// text and attachments after stop/error/refusal, per-conversation isolation, IME safety and overlay priority.
//
// The real chat page on mini-dom.mjs with the backend of fake-chats.mjs. Run: node --test tools/test-chat-queue.mjs
import assert from 'node:assert/strict';
import { beforeEach, test } from 'node:test';
import { chatPage, gate, MODEL } from './chat-harness.mjs';

const h = await chatPage();
const { S, chat, chats, i18n, fake, $, settle, act } = h;

/** Reads a stand-in text file from a promise, like test-chat-attachment-send.mjs. */
globalThis.FileReader = class {
  readAsDataURL(f) {
    this.file = f;
    f.bytes.then((text) => { this.result = `data:${f.type};base64,${btoa(text)}`; this.onload?.(); }, (e) => { this.error = e; this.onerror?.(); });
  }
  abort() { this.file.aborted = true; this.onabort?.(); }
};
const file = (name, text = `text of ${name}`) => ({ f: { name, type: 'text/plain', size: text.length, bytes: Promise.resolve(text) } });
const attach = async (...files) => {
  const input = $('#chat-file');
  input.files = files.map((x) => x.f);
  chat.onChange({ target: input });
  await settle();
};

beforeEach(async () => {
  fake.reset();
  for (const u of chats.undos.splice(0)) clearTimeout(u.timer);
  chats.list.items.length = chats.temporary.length = 0;
  Object.assign(chats.list, { next: null, loading: false, loaded: false, error: null });
  Object.assign(chats.search, { query: '', items: [], next: null, loading: false, error: null });
  Object.assign(chats.store, { status: null, asking: null, seen: new Set() });
  chats.live.clear();
  S.instance = { ...MODEL };
  S.settings = {};
  chats.start();
  Object.assign(S.chat, {
    draft: '', attachments: [], queue: [], error: null, temporary: false, editing: null, busy: false, sending: false,
    compacting: null, unsaved: null, doing: null, attachError: null, queueDraining: false, gone: false,
  });
  chat.render();
  await settle();
});

const queue = () => S.chat.queue || [];
const queueButtons = () => [...$('#chat-part-queue').querySelectorAll('[data-action="chat-queue-remove"]')];
const queueSummaries = () => [...$('#chat-part-queue').querySelectorAll('.chat-queue-summary')].map((n) => n.textContent);
const sendContents = () => h.calls('chats_send').map((r) => r.content);
const press = (key, extra = {}) => {
  let prevented = false;
  const target = extra.target || $('#chat-in');
  chat.onKey({ key, target, shiftKey: false, isComposing: false, keyCode: key === 'Enter' ? 13 : 27, preventDefault() { prevented = true; }, ...extra });
  return prevented;
};
const enter = async (extra = {}) => { const prevented = press('Enter', extra); await settle(); return prevented; };
const typeAndQueue = async (text) => { h.type(text); await enter(); };

test('Enter queues while generating, shows the summary and attachment count, and x withdraws', async () => {
  await h.open([['q', 'a']]);
  await h.say('first');
  assert.match($('#chat-part-queue').textContent, /Enter queues, Esc stops/, 'the busy hint is there before the first queued entry too');
  await typeAndQueue('queued one');
  assert.equal($('#chat-in').value, '');
  assert.equal(S.chat.draft, '');
  assert.deepEqual(queue().map((x) => x.text), ['queued one']);
  assert.deepEqual(queueSummaries(), ['queued one']);
  assert.match($('#chat-part-queue').textContent, /Enter queues, Esc stops/);
  assert.equal($('#chat-send').dataset.action, 'chat-stop');

  await attach(file('notes.txt'));
  await typeAndQueue('queued with a file');
  assert.equal($('#chat-in').value, '');
  assert.equal(S.chat.attachments.length, 0);
  assert.equal($('#chat-attach-area').textContent.trim(), '');
  assert.deepEqual(queue().map((x) => x.text), ['queued one', 'queued with a file']);
  assert.deepEqual(queue().map((x) => x.attachments.length), [0, 1]);
  assert.deepEqual(queueSummaries(), ['queued one', 'queued with a file']);
  assert.match($('#chat-part-queue').textContent, /1 attachment/);

  const second = queueButtons()[1];
  await act('chat-queue-remove', second);
  assert.deepEqual(queue().map((x) => x.text), ['queued one']);
  assert.deepEqual(queueSummaries(), ['queued one']);
  assert.equal($('#chat-part-queue').textContent.includes('1 attachment'), false);
  assert.equal(S.chat.draft, '', 'withdrawing a queued entry does not put it back in the composer');

  i18n.setLanguage('zh-CN');
  chat.render();
  await settle();
  assert.match($('#chat-part-queue').textContent, /回车排队，Esc 停止/);
  assert.equal($('#chat-part-queue').querySelector('[data-action="chat-queue-remove"]').getAttribute('aria-label'), '撤回第 1 条排队消息');
  i18n.setLanguage('en');
  chat.render();
  await settle();
  assert.match($('#chat-part-queue').textContent, /Enter queues, Esc stops/);
});

test('a normal completion that arrives before the send command answers still drains after it settles', async () => {
  const c = await h.open([['q', 'a']]);
  const g = gate();
  const send = fake.chats_send.bind(fake);
  fake.chats_send = (req) => { const answer = send(req); return g.wait.then(() => answer); };
  await h.say('first');
  assert.equal(S.chat.sending, true);
  await typeAndQueue('second');
  fake.end(c.id, 'done');
  await settle();
  assert.deepEqual(sendContents(), ['first']);
  g.open();
  await settle();
  assert.deepEqual(sendContents(), ['first', 'second']);
  assert.deepEqual(queue(), []);
  assert.equal(S.chat.draft, '');
  assert.equal(S.chat.busy, true);
});

test('restored queue text survives an open IME composition until its committed input arrives', async () => {
  await h.open([['q', 'a']]);
  await h.say('first');
  await typeAndQueue('queued while composing');
  const input = $('#chat-in');
  h.type('draft');
  const compose = await h.load('compose.js');
  compose.imeStart(input);
  input.value = 'draft ni';
  fake.end(S.chat.cid, 'failed', { error: { code: 'chat_engine_refused', params: { status: 500, said: 'boom' } } });
  await settle();
  assert.equal(S.chat.draft, 'queued while composing\n\ndraft');
  assert.equal(input.value, 'draft ni', 'the open composition stays in the field');
  compose.imeEnd(input);
  input.value = 'draft 你';
  chat.onInput({ target: input, type: 'compositionend' });
  await settle();
  assert.equal(S.chat.draft, 'queued while composing\n\ndraft 你');
  assert.equal(input.value, 'queued while composing\n\ndraft 你');
});

test('a completion loaded while chats_get is pending settles the queue once, with or without a buffered event', async () => {
  // buffered terminal event, with the loaded reply already marked done
  let c = await h.open([['q', 'a']]);
  await h.say('first');
  let id = S.chat.cid;
  await typeAndQueue('second');
  let g = gate();
  fake.hold.chats_get = g.wait;
  void chats.load(S.chat);
  await settle();
  fake.end(id, 'done');
  await settle();
  g.open();
  await settle();
  assert.equal(h.calls('chats_send').at(-1).content, 'second');
  assert.deepEqual(queue(), []);
  assert.equal(S.chat.draft, '');
  assert.equal(S.chat.busy, true);
  fake.end(id, 'done');
  await settle();

  // no terminal event at all: the loaded completed turn still settles and sends
  c = await h.open([['q', 'a']]);
  await h.say('first');
  id = S.chat.cid;
  await typeAndQueue('after silent end');
  g = gate();
  fake.hold.chats_get = g.wait;
  void chats.load(S.chat);
  await settle();
  fake.end(id, 'done', { tell: false });
  await settle();
  g.open();
  await settle();
  assert.equal(h.calls('chats_send').at(-1).content, 'after silent end');
  assert.deepEqual(queue(), []);
  assert.equal(S.chat.busy, true);
  fake.end(id, 'done');
  await settle();

  // a failure loaded while pending restores instead of sending
  await h.open([['q', 'a']]);
  await h.say('first');
  id = S.chat.cid;
  await typeAndQueue('after loaded failure');
  const attempts = h.calls('chats_send').length;
  g = gate();
  fake.hold.chats_get = g.wait;
  void chats.load(S.chat);
  await settle();
  fake.end(id, 'failed', { error: { code: 'chat_engine_refused', params: { status: 500, said: 'boom' } }, tell: false });
  await settle();
  g.open();
  await settle();
  assert.equal(h.calls('chats_send').length, attempts);
  assert.equal(S.chat.draft, 'after loaded failure');
  assert.deepEqual(queue(), []);
});

test('a summary finishing while chats_get is pending settles the queue after success, silence or cancellation', async () => {
  // buffered completion event with the loaded summary
  let c = await h.open([['one', 'a'], ['two', 'b'], ['three', 'c']]);
  await chats.compact(S.chat);
  await settle();
  await typeAndQueue('after summary reload');
  let g = gate();
  fake.hold.chats_get = g.wait;
  void chats.load(S.chat);
  await settle();
  fake.compactEnd(c.id, { content: 'Notes.' });
  await settle();
  g.open();
  await settle();
  assert.equal(h.calls('chats_send').at(-1).content, 'after summary reload');
  assert.deepEqual(queue(), []);
  assert.ok(S.chat.summary);
  fake.end(c.id, 'done');
  await settle();

  // no compact event at all: the loaded summary still sends the queue
  c = await h.open([['one', 'a'], ['two', 'b'], ['three', 'c']]);
  await chats.compact(S.chat);
  await settle();
  await typeAndQueue('after silent summary');
  g = gate();
  fake.hold.chats_get = g.wait;
  void chats.load(S.chat);
  await settle();
  const emit = fake.emit;
  fake.emit = () => {};
  fake.compactEnd(c.id, { content: 'Notes.' });
  fake.emit = emit;
  await settle();
  g.open();
  await settle();
  assert.equal(h.calls('chats_send').at(-1).content, 'after silent summary');
  assert.deepEqual(queue(), []);
  assert.ok(S.chat.summary);
  fake.end(c.id, 'done');
  await settle();

  // a cancelled summary loaded while pending restores the queue
  await h.open([['one', 'a'], ['two', 'b'], ['three', 'c']]);
  await chats.compact(S.chat);
  await settle();
  await typeAndQueue('after cancelled summary');
  const attempts = h.calls('chats_send').length;
  g = gate();
  fake.hold.chats_get = g.wait;
  void chats.load(S.chat);
  await settle();
  fake.compactEnd(S.chat.cid, { cancelled: true });
  await settle();
  g.open();
  await settle();
  assert.equal(h.calls('chats_send').length, attempts);
  assert.equal(S.chat.draft, 'after cancelled summary');
  assert.deepEqual(queue(), []);
});

test('repeated restorations during an IME composition keep every queued text', async () => {
  await h.open([['q', 'a']]);
  await h.say('first');
  const id = S.chat.cid;
  await typeAndQueue('first queued');
  await typeAndQueue('second queued');
  const input = $('#chat-in');
  h.type('draft');
  const compose = await h.load('compose.js');
  compose.imeStart(input);
  input.value = 'draft ni';
  fake.fail.chats_send = 'chat_store_busy';
  fake.end(id, 'done');
  await settle();
  assert.equal(S.chat.draft, 'first queued\n\nsecond queued\n\ndraft');
  assert.equal(input.value, 'draft ni');
  compose.imeEnd(input);
  input.value = 'draft 你';
  chat.onInput({ target: input, type: 'compositionend' });
  await settle();
  assert.equal(S.chat.draft, 'first queued\n\nsecond queued\n\ndraft 你');
  assert.equal(input.value, 'first queued\n\nsecond queued\n\ndraft 你');
});

test('after normal ends queued messages send one at a time, in order', async () => {
  await h.open([['q', 'a']]);
  await h.say('first');
  const id = S.chat.cid;
  await typeAndQueue('second');
  await typeAndQueue('third');
  assert.deepEqual(queue().map((x) => x.text), ['second', 'third']);
  assert.deepEqual(sendContents(), ['first']);

  fake.end(id, 'done');
  await settle();
  assert.deepEqual(sendContents(), ['first', 'second']);
  assert.deepEqual(queue().map((x) => x.text), ['third']);
  assert.equal(S.chat.busy, true, 'the second reply is now being written');

  fake.end(id, 'done');
  await settle();
  assert.deepEqual(sendContents(), ['first', 'second', 'third']);
  assert.deepEqual(queue(), []);
  assert.equal(S.chat.busy, true);

  fake.delta(id, 'last answer');
  fake.end(id, 'done');
  await settle();
  assert.deepEqual(sendContents(), ['first', 'second', 'third']);
  assert.deepEqual(queue(), []);
  assert.equal(S.chat.busy, false);
  assert.equal($('#chat-part-queue').textContent, '');
  assert.deepEqual(h.texts().slice(-2), ['third', 'last answer']);
});

test('a queued message entered while the first conversation is being created sends in that conversation', async () => {
  const g = gate();
  fake.hold.chats_create = g.wait;
  h.type('first');
  void chat.actions['chat-send']($('#chat-send'));
  await settle();
  assert.equal(S.chat.sending, true);
  assert.equal(S.chat.cid, null);
  await typeAndQueue('queued before create answers');
  assert.deepEqual(queue().map((x) => x.text), ['queued before create answers']);
  assert.equal($('#chat-in').value, '');
  g.open();
  await settle();
  const id = S.chat.cid;
  assert.ok(id);
  fake.end(id, 'done');
  await settle();
  assert.equal(h.calls('chats_send').at(-1).content, 'queued before create answers');
  assert.equal(h.calls('chats_send').at(-1).id, id);
  assert.deepEqual(queue(), []);
});

test('Esc stops like Stop and restores queued text in order ahead of the current draft', async () => {
  await h.open([['q', 'a']]);
  await h.say('first');
  const request = S.chat.id;
  await typeAndQueue('queued one');
  await typeAndQueue('queued two');
  h.type('current draft');
  assert.equal(press('Escape'), true);
  await settle();
  assert.deepEqual(h.calls('chat_cancel'), [{ id: request }]);
  assert.equal(S.chat.busy, false);
  assert.deepEqual(queue(), []);
  assert.equal(S.chat.draft, 'queued one\n\nqueued two\n\ncurrent draft');
  assert.equal($('#chat-in').value, S.chat.draft);
  assert.equal($('#chat-part-queue').textContent, '');
  assert.deepEqual(sendContents(), ['first']);
  assert.match($('.msg-tail').textContent, /stopped/i);
});

test('stopped, failed, refused, unsaved or blocked-by-target ends restore the queue and never auto-send', async () => {
  // failed reply
  await h.open([['q', 'a']]);
  await h.say('first');
  let id = S.chat.cid;
  await typeAndQueue('after fail');
  fake.end(id, 'failed', { error: { code: 'chat_engine_refused', params: { status: 500, said: 'boom' } } });
  await settle();
  assert.deepEqual(sendContents(), ['first']);
  assert.equal(S.chat.draft, 'after fail');
  assert.equal(S.chat.error?.code, 'chat_engine_refused');
  assert.deepEqual(queue(), []);

  // refused reply
  await h.open([['q', 'a']]);
  await h.say('ask');
  id = S.chat.cid;
  await typeAndQueue('after refused');
  fake.end(id, 'refused', { error: { code: 'chat_vision_required', params: { model: 'm' } } });
  await settle();
  assert.deepEqual(sendContents(), ['first', 'ask']);
  assert.equal(S.chat.draft, 'after refused');
  assert.deepEqual(queue(), []);

  // end that could not be saved waits for the person; a late save does not send the queue
  await h.open([['q', 'a']]);
  await h.say('ask unsaved');
  id = S.chat.cid;
  await typeAndQueue('after unsaved');
  fake.endUnsaved(id, { code: 'chat_store_disk_full' });
  await settle();
  assert.equal(S.chat.draft, 'after unsaved');
  assert.deepEqual(queue(), []);
  assert.ok(S.chat.unsaved);
  const attempts = h.calls('chats_send').length;
  fake.saved(id);
  await settle();
  assert.equal(h.calls('chats_send').length, attempts);

  // a failed automatic send returns its own item plus those still queued, in order
  await h.open([['q', 'a']]);
  await h.say('start');
  id = S.chat.cid;
  await typeAndQueue('auto one');
  await typeAndQueue('auto two');
  fake.fail.chats_send = 'chat_store_busy';
  fake.end(id, 'done');
  await settle();
  assert.equal(S.chat.busy, false);
  assert.deepEqual(queue(), []);
  assert.equal(S.chat.draft, 'auto one\n\nauto two');
  assert.equal(S.chat.error?.code, 'chat_store_busy');

  // a target that needs the person restores the queue instead of sending somewhere else
  await h.open([['q', 'a']]);
  await h.say('start with target');
  id = S.chat.cid;
  await typeAndQueue('needs the old model');
  S.instance = { ...MODEL, state: 'stopped' };
  fake.end(id, 'done');
  await settle();
  assert.equal(S.chat.draft, 'needs the old model');
  assert.deepEqual(queue(), []);
});

test('queued attachments return with the text and keep their bytes when sent again', async () => {
  await h.open([['q', 'a']]);
  await h.say('first');
  await attach(file('a.txt', 'alpha'), file('b.txt', 'beta'));
  await typeAndQueue('with files');
  assert.deepEqual(queue()[0].attachments.map((a) => a.name), ['a.txt', 'b.txt']);
  assert.equal(S.chat.attachments.length, 0);
  assert.equal($('#chat-attach-area').textContent.trim(), '');
  assert.match($('#chat-part-queue').textContent, /2 attachments/);

  await attach(file('late.txt', 'late'));
  h.type('later draft');
  assert.equal(press('Escape'), true);
  await settle();
  assert.equal(S.chat.draft, 'with files\n\nlater draft');
  assert.deepEqual(S.chat.attachments.map((a) => a.name), ['a.txt', 'b.txt', 'late.txt']);
  assert.deepEqual([...$('#chat-attach-area').querySelectorAll('.attach-name')].map((n) => n.textContent), ['a.txt', 'b.txt', 'late.txt']);

  await act('chat-send');
  const sent = h.calls('chats_send').at(-1);
  assert.equal(sent.content, 'with files\n\nlater draft');
  assert.deepEqual(sent.files.map((f) => [f.name, atob(f.data)]), [['a.txt', 'alpha'], ['b.txt', 'beta'], ['late.txt', 'late']]);
});

test('the queue belongs to its conversation: switching or starting a new chat never sends it elsewhere', async () => {
  const a = await h.open([['qa', 'aa']], { title: 'A' });
  await h.say('first in A');
  const aView = S.chat;
  await typeAndQueue('queued for A');

  await act('chats-new');
  assert.equal(S.chat.cid, null);
  assert.notEqual(S.chat, aView);
  assert.deepEqual(queue(), []);
  assert.equal($('#chat-in').value, '');
  assert.equal($('#chat-part-queue').textContent, '');

  const b = await h.open([['qb', 'ab']], { title: 'B' });
  await h.say('first in B');
  assert.equal(h.calls('chats_send').at(-1).id, b.id);

  fake.end(a.id, 'done');
  await settle();
  const auto = h.calls('chats_send').at(-1);
  assert.equal(auto.content, 'queued for A');
  assert.equal(auto.id, a.id, 'it goes back into conversation A, not the open one');
  assert.equal(S.chat.cid, b.id);
  assert.deepEqual(queue(), []);
  const contents = (id) => [...fake.conversations.get(id).messages.values()].filter((m) => m.role === 'user').map((m) => m.content);
  assert.deepEqual(contents(a.id), ['qa', 'first in A', 'queued for A']);
  assert.deepEqual(contents(b.id), ['qb', 'first in B']);
});

test('switching back shows the queue of that conversation and stopping restores it there only', async () => {
  const a = await h.open([['qa', 'aa']], { title: 'A' });
  await h.say('running in A');
  const viewA = S.chat;
  await typeAndQueue('queued in A');
  const b = await h.open([['qb', 'ab']], { title: 'B' });
  assert.deepEqual(queue(), []);
  assert.equal($('#chat-part-queue').textContent, '');
  h.type('draft in B');
  await chats.open(a.id);
  await settle();
  assert.equal(S.chat, viewA);
  assert.deepEqual(queueSummaries(), ['queued in A']);
  assert.equal($('#chat-in').value, '');
  assert.equal(press('Escape'), true);
  await settle();
  assert.equal(viewA.draft, 'queued in A');
  assert.deepEqual(queue(), []);
  await chats.open(b.id);
  await settle();
  assert.equal(S.chat.draft, 'draft in B');
});

test('Enter and Esc during IME composition do nothing; after it ends Enter queues', async () => {
  await h.open([['q', 'a']]);
  await h.say('first');
  const input = $('#chat-in');
  h.type('ni hao');
  const attempts = h.calls('chats_send').length;
  assert.equal(press('Enter', { target: input, isComposing: true, keyCode: 229 }), false);
  await settle();
  assert.deepEqual(queue(), []);
  assert.equal(input.value, 'ni hao');
  assert.equal(S.chat.draft, 'ni hao');
  assert.equal(h.calls('chats_send').length, attempts);

  const compose = await h.load('compose.js');
  compose.imeStart(input);
  assert.equal(press('Enter', { target: input, isComposing: false, keyCode: 13 }), false);
  assert.equal(press('Escape', { target: input, isComposing: false, keyCode: 27 }), false);
  await settle();
  assert.deepEqual(queue(), []);
  assert.equal(h.calls('chat_cancel').length, 0);
  assert.equal(S.chat.busy, true);
  compose.imeEnd(input);

  await enter();
  assert.deepEqual(queue().map((x) => x.text), ['ni hao']);
  assert.equal($('#chat-in').value, '');
});

test('Esc handles dialogs and menus first, and rejects a tool confirmation without stopping', async () => {
  await h.open([['q', 'a']]);
  await h.say('first');
  await typeAndQueue('queued behind dialog');

  const info = globalThis.document.querySelector('#dlg-info');
  info.setAttribute('open', '');
  assert.equal(press('Escape', { target: $('.composer') }), false);
  await settle();
  assert.equal(h.calls('chat_cancel').length, 0);
  assert.deepEqual(queue().map((x) => x.text), ['queued behind dialog']);
  info.removeAttribute('open');

  const menu = $('#chat-models');
  const original = menu.matches.bind(menu);
  menu.matches = (sel) => (sel === ':popover-open' ? true : original(sel));
  assert.equal(press('Escape'), false);
  await settle();
  assert.equal(h.calls('chat_cancel').length, 0);
  assert.deepEqual(queue().map((x) => x.text), ['queued behind dialog']);
  menu.matches = original;

  // A second Esc with nothing over the page stops and restores the queue.
  assert.equal(press('Escape'), true);
  await settle();
  assert.equal(h.calls('chat_cancel').length, 1);
  assert.equal(S.chat.draft, 'queued behind dialog');

  fake.search = { provider: 'brave', key: 'BSA-made-up-key-0123456789' };
  await h.open([['q', 'a']], { tools: { search: true, mcp: [] } });
  await h.settle();
  await h.say('look this up');
  const id = S.chat.cid;
  await typeAndQueue('after the tool');
  fake.delta(id, '');
  const tool = fake.addTool(id, { arguments: '{"query":"test"}' });
  await h.settle();
  const dlg = globalThis.document.querySelector('#dlg-chat-tool');
  assert.ok(dlg?.open, 'the confirmation dialog is open');
  const cancel = dlg.querySelector('#chat-tool-cancel');
  assert.equal(press('Escape', { target: cancel }), true);
  await h.settle();
  assert.deepEqual(h.calls('chats_tool_decide').at(-1), { id, request: S.chat.id, seq: tool.seq, allow: false, remember: false });
  assert.equal(h.calls('chat_cancel').length, 1, 'rejecting the tool call did not stop the reply');
  assert.equal(S.chat.busy, true);
  assert.deepEqual(queue().map((x) => x.text), ['after the tool']);
  assert.equal(S.chat.draft, '');
  assert.equal(globalThis.document.querySelector('#dlg-chat-tool')?.getAttribute('open'), null);

  assert.equal(press('Escape'), true);
  await settle();
  assert.equal(h.calls('chat_cancel').length, 2);
  assert.equal(S.chat.draft, 'after the tool');
});

test('a queue waits through a summary: sent after it succeeds, restored when it is stopped', async () => {
  const c = await h.open([['one', 'a'], ['two', 'b'], ['three', 'c']]);
  await chats.compact(S.chat);
  await settle();
  assert.equal(S.chat.compacting, fake.running.get(c.id).request);
  await typeAndQueue('after the summary');
  assert.deepEqual(queue().map((x) => x.text), ['after the summary']);
  fake.compactEnd(c.id, { content: 'Notes.' });
  await settle();
  assert.equal(h.calls('chats_send').at(-1).content, 'after the summary');
  assert.deepEqual(queue(), []);
  fake.end(c.id, 'done');
  await settle();

  await h.open([['one', 'a'], ['two', 'b'], ['three', 'c']]);
  await chats.compact(S.chat);
  await settle();
  await typeAndQueue('when summary stops');
  assert.equal(press('Escape'), true);
  await settle();
  assert.equal(S.chat.compacting, null);
  assert.equal(S.chat.draft, 'when summary stops');
  assert.deepEqual(queue(), []);
  assert.equal(h.calls('chats_send').at(-1).content, 'after the summary');
});

test('a queued item uses the target and settings saved at send time', async () => {
  fake.service = { baseUrl: 'https://api.example.com/v1', model: 'gpt-x', keyRef: 'ref-1' };
  const targets = await h.load('screens/chat/targets.js');
  await targets.readService();
  await settle();
  await h.open([['q', 'a']]);
  await h.say('first');
  const id = S.chat.cid;
  await typeAndQueue('queued for the new target');
  await targets.pickService(S.chat, 'gpt-x');
  await settle();
  assert.equal(fake.conversations.get(id).target.kind, 'service');
  fake.end(id, 'done');
  await settle();
  assert.equal(h.calls('chats_send').at(-1).content, 'queued for the new target');
  assert.equal(h.calls('chats_send').at(-1).id, id);
  assert.equal(fake.running.has(id), true);
  fake.end(id, 'done');
  await settle();

  await h.open([['q', 'a']]);
  await h.say('first');
  const id2 = S.chat.cid;
  await typeAndQueue('queued with new settings');
  const settings = { system_prompt: 'Use French.', params: { temperature: 0.1 } };
  await chats.configure(S.chat, settings);
  await settle();
  fake.end(id2, 'done');
  await settle();
  assert.equal(h.calls('chats_send').at(-1).content, 'queued with new settings');
  assert.deepEqual(fake.conversations.get(id2).settings, settings);
});

test('#756: Esc in the left search box (or another input) does not stop generation or restore the queue', async () => {
  await h.open([['q', 'a']]);
  await h.say('first');
  await typeAndQueue('stays queued');
  const search = $('#chat-search');
  assert.ok(search, 'the left search field is on the page');
  assert.equal(press('Escape', { target: search }), false, 'the search field keeps the key');
  await settle();
  assert.equal(h.calls('chat_cancel').length, 0);
  assert.equal(S.chat.busy, true);
  assert.deepEqual(queue().map((x) => x.text), ['stays queued']);
  assert.equal(S.chat.draft, '');
  // A textarea/select/contenteditable outside the composer is also left alone.
  for (const target of [{ nodeName: 'TEXTAREA', tagName: 'TEXTAREA', value: 'x' }, { nodeName: 'SELECT', tagName: 'SELECT' }, { nodeName: 'DIV', tagName: 'DIV', isContentEditable: true }]) {
    assert.equal(press('Escape', { target }), false);
    await settle();
  }
  assert.equal(h.calls('chat_cancel').length, 0);
  assert.deepEqual(queue().map((x) => x.text), ['stays queued']);
  // The composer itself still stops.
  assert.equal(press('Escape', { target: $('#chat-in') }), true);
  await settle();
  assert.equal(h.calls('chat_cancel').length, 1);
  assert.equal(S.chat.draft, 'stays queued');
});

test('#756: Stop restores the queue immediately, before the cancel answer or a normal completion can send it', async () => {
  await h.open([['q', 'a']]);
  await h.say('first');
  const id = S.chat.cid, request = S.chat.id;
  await typeAndQueue('queued one');
  const g = gate();
  fake.hold.chat_cancel = g.wait;
  // Pressing Stop restores the queued text right away, while chat_cancel is still waiting.
  await chat.actions['chat-stop']($('#chat-send'));
  assert.deepEqual(queue(), []);
  assert.equal(S.chat.draft, 'queued one');
  assert.equal($('#chat-in').value, 'queued one');
  assert.deepEqual(h.calls('chat_cancel'), [{ id: request }]);
  // Even if the backend reports the reply as done before the cancel answer returns, the queue must not auto-send.
  fake.end(id, 'done');
  await settle();
  assert.equal(h.calls('chats_send').length, 1, 'nothing was sent again');
  g.open();
  await settle();
  assert.equal(h.calls('chats_send').length, 1);
  assert.equal(S.chat.busy, false);
  assert.equal(S.chat.draft, 'queued one');
  assert.deepEqual(queue(), []);
});

test('#756: typing after Stop keeps the new words when the stop event finally arrives', async () => {
  await h.open([['q', 'a']]);
  await h.say('first');
  const id = S.chat.cid;
  await typeAndQueue('queued before stop');
  const g = gate();
  fake.hold.chat_cancel = g.wait;
  await act('chat-stop');
  assert.equal(S.chat.draft, 'queued before stop');
  // The person goes on typing while the backend is still settling.
  h.type('queued before stop plus new');
  await settle();
  assert.equal($('#chat-in').value, 'queued before stop plus new');
  fake.end(id, 'stopped');
  await settle();
  assert.equal(S.chat.draft, 'queued before stop plus new');
  assert.equal($('#chat-in').value, 'queued before stop plus new');
  g.open();
  await settle();
  assert.equal(S.chat.draft, 'queued before stop plus new');
  assert.equal($('#chat-in').value, 'queued before stop plus new');
});

test('#756: stopping during an IME composition restores the queue without overwriting unfinished pinyin', async () => {
  await h.open([['q', 'a']]);
  await h.say('first');
  const id = S.chat.cid;
  await typeAndQueue('queued compose');
  const input = $('#chat-in');
  h.type('draft');
  const compose = await h.load('compose.js');
  compose.imeStart(input);
  input.value = 'draft ni';
  const g = gate();
  fake.hold.chat_cancel = g.wait;
  await act('chat-stop');
  assert.deepEqual(queue(), []);
  assert.equal(S.chat.draft, 'queued compose\n\ndraft');
  assert.equal(input.value, 'draft ni', 'the half-typed composition in the field is untouched');
  g.open();
  await settle();
  assert.equal(input.value, 'draft ni', 'the late stop event does not overwrite the composition either');
  compose.imeEnd(input);
  input.value = 'draft 你';
  chat.onInput({ target: input, type: 'compositionend' });
  await settle();
  assert.equal(S.chat.draft, 'queued compose\n\ndraft 你');
  assert.equal(input.value, 'queued compose\n\ndraft 你');
});

test('#756: stopping a summary restores its queue right away, and stopping before chats_send answers cancels the new turn', async () => {
  // Summary: Esc restores the queued text before the backend answers the cancellation.
  await h.open([['one', 'a'], ['two', 'b'], ['three', 'c']]);
  await chats.compact(S.chat);
  await settle();
  await typeAndQueue('after summary');
  const g = gate();
  fake.hold.chat_cancel = g.wait;
  assert.equal(press('Escape'), true);
  assert.deepEqual(queue(), []);
  assert.equal(S.chat.draft, 'after summary');
  assert.equal($('#chat-in').value, 'after summary');
  fake.compactEnd(S.chat.cid, { cancelled: true });
  await settle();
  g.open();
  await settle();
  assert.equal(S.chat.compacting, null);
  assert.equal(S.chat.draft, 'after summary');
  assert.equal(h.calls('chats_send').length, 0);

  // Stop pressed while chats_send has not returned: the queue still comes back at once and no second send happens.
  await h.open([['q', 'a']]);
  const slow = gate();
  fake.hold.chats_send = slow.wait;
  h.type('first');
  const pending = chat.actions['chat-send']($('#chat-send'));
  await settle();
  assert.equal(S.chat.sending, true);
  await typeAndQueue('queued during send');
  await act('chat-stop');
  assert.deepEqual(queue(), []);
  assert.equal(S.chat.draft, 'queued during send');
  assert.equal($('#chat-in').value, 'queued during send');
  slow.open();
  await pending;
  await settle();
  assert.equal(h.calls('chats_send').length, 1);
  assert.ok(h.calls('chat_cancel').length >= 1, 'the newly created turn is asked to stop');
  // Do not leave a running turn behind for the next test.
  const id = S.chat.cid;
  if (fake.running.has(id)) fake.end(id, 'stopped');
  await settle();
  assert.equal(S.chat.draft, 'queued during send');
  assert.equal($('#chat-in').value, 'queued during send');
});
