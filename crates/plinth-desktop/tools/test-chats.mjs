// The saved conversations on the chat page: the list, switching, streaming into the right one, undo, and every state in which
// nothing can be sent or saved.
//
// The real chat page runs on the small DOM of mini-dom.mjs; fake-chats.mjs stands in for the backend and follows the rules of
// README.md ("Saved conversations"). Looks, focus, the drawer, real scrolling and speed: tools/proof-chats.mjs.
// Run: node --test tools/test-chats.mjs
import assert from 'node:assert/strict';
import { beforeEach, test } from 'node:test';
import { chatPage, gate, MODEL, TARGET } from './chat-harness.mjs';

const h = await chatPage();
const { S, chat, chats, i18n, fake, $, settle, act } = h;
const DAY = 86_400_000;

beforeEach(async () => {
  // a fresh backend and a fresh page for every test
  fake.reset();
  for (const u of chats.undos.splice(0)) clearTimeout(u.timer);
  chats.list.items.length = chats.temporary.length = 0;
  Object.assign(chats.list, { next: null, loading: false, loaded: false, error: null });
  Object.assign(chats.search, { query: '', items: [], next: null, loading: false, error: null });
  Object.assign(chats.store, { status: null, asking: null, seen: new Set() });
  chats.live.clear();
  S.instance = { ...MODEL };
  chats.start();
  Object.assign(S.chat, { draft: '', attachments: [], error: null, temporary: false });
  chat.render();
  await settle();
});

/* ---------- a conversation is made, saved and found again ---------- */

test('the first message makes the conversation, named after its first words, and sends with its version', async () => {
  await h.say('  # Plan a trip\nto the sea  ');
  const [made] = h.calls('chats_create'), [sent] = h.calls('chats_send');
  assert.deepEqual(made, { title: 'Plan a trip', target: { kind: 'local' }, temporary: false, settings: { params: {}, assistant: { id: 'plain', name: '' } }, tools: { search: false, mcp: [] } });
  assert.deepEqual(Object.keys(sent).sort(), ['content', 'files', 'id', 'parent', 'version'], 'no history, no target, no address');
  assert.deepEqual([sent.parent, sent.version, sent.content], [null, 1, '  # Plan a trip\nto the sea  ']);
  fake.delta(sent.id, 'Sure.');
  fake.end(sent.id);
  h.flush();
  assert.deepEqual(h.texts(), ['  # Plan a trip\nto the sea  ', 'Sure.']);
  assert.equal($('#h-chat').textContent, 'Plan a trip');
  assert.deepEqual(h.rows(), ['Today', 'Plan a trip']);
  await h.say('And then?');
  const again = h.calls('chats_send')[1];
  assert.deepEqual([again.id, again.parent, again.version], [sent.id, 2, 3], 'the reply before it, and the version the last event brought');
});

test('a long first line is cut for the title, and a message of files only is named after the first', async () => {
  assert.equal([...chats.titleOf('字'.repeat(60))].length, 41);
  assert.equal(chats.titleOf('', [{ name: 'notes.txt' }]), 'notes.txt');
});

test('a command that fails leaves nothing behind: the words are back in the composer and no empty conversation is kept', async () => {
  fake.fail.chats_send = 'chat_store_disk_full';
  await h.say('keep these words');
  assert.deepEqual(h.texts(), []);
  assert.equal($('#chat-in').value, 'keep these words');
  assert.match($('#chat-part-notes').textContent, /The disk is full/);
  assert.deepEqual(chats.list.items, []);
  assert.equal(h.calls('chats_delete').length, 1);
  await h.say('keep these words');
  assert.equal(h.calls('chats_send').length, 2);
  assert.deepEqual(h.texts(), ['keep these words', '']);
});

test('a first message that fails while the person looks elsewhere waits in the new chat, with the reason', async () => {
  const c = fake.seed({ title: 'T', target: TARGET, turns: [['q', 'a']] });
  const g = gate();
  fake.hold.chats_send = g.wait;
  fake.fail.chats_send = 'chat_store_disk_full';
  await h.say('do not lose me');
  await chats.open(c.id);
  g.open();
  await settle();
  assert.deepEqual(h.texts(), ['q', 'a']);
  assert.equal($('#chat-in').value, '');
  await act('chats-new');
  assert.equal($('#chat-in').value, 'do not lose me');
  assert.match($('#chat-part-notes').textContent, /The disk is full/);
});

test('a first message that fails after another new one was begun leaves both, each with its own words, files and reason', async () => {
  const file = (name) => ({ kind: 'text', name, size: 1, mime: 'text/plain', url: 'data:text/plain;base64,YQ==' });
  const files = () => S.chat.attachments.map((a) => a.name);
  const unsent = () => $('#chat-rows').querySelectorAll('[data-action="chats-unsent"]');
  const b = fake.seed({ title: 'B', target: TARGET, turns: [['q', 'a']] });
  for (const cmd of ['chats_create', 'chats_send']) {
    for (const goOn of [async () => {}, async () => { await chats.open(b.id); await settle(); }]) {
      await act('chats-new');
      const g = gate(), sent = h.calls('chats_send').length;
      fake.hold[cmd] = g.wait;
      fake.fail[cmd] = 'chat_store_disk_full';
      S.chat.attachments = [file('first.txt')];
      await h.say('the first one');
      await act('chats-new');
      h.type('the second one');
      S.chat.attachments = [file('second.txt')];
      await goOn();
      const at = S.chat;
      g.open();
      await settle();
      assert.equal(S.chat, at, 'nobody is taken anywhere');
      assert.equal(unsent().length, 1);
      assert.match(unsent()[0].textContent, /the first one[\s\S]*disk is full/);
      await act('chats-new');
      assert.deepEqual([$('#chat-in').value, files()], ['the second one', ['second.txt']]);
      assert.equal($('#chat-part-notes').textContent.includes('The disk is full'), false, 'it was not this one that failed');
      await act('chats-unsent', unsent()[0]);
      assert.deepEqual([$('#chat-in').value, files()], ['the first one', ['first.txt']]);
      assert.match($('#chat-part-notes').textContent, /The disk is full/);
      assert.equal(unsent()[0].getAttribute('aria-current'), 'true');
      assert.equal(h.calls('chats_send').length - sent, cmd === 'chats_send' ? 1 : 0, 'nothing is sent by itself');
      // sent after all, it is a conversation like the others; the second one still waits
      await act('chat-send');
      assert.equal(unsent().length, 0);
      assert.deepEqual([h.texts(), files()], [['the first one', ''], []]);
      fake.end(S.chat.cid);
      await settle();
      await act('chats-new');
      assert.deepEqual([$('#chat-in').value, files()], ['the second one', ['second.txt']]);
      h.type('');
      S.chat.attachments = [];
    }
  }
});

test('a new conversation that was not sent goes when it is emptied, and stays when it fails again', async () => {
  const g = gate();
  fake.hold.chats_send = g.wait;
  fake.fail.chats_send = 'chat_store_disk_full';
  await h.say('one');
  await act('chats-new');
  // an empty page is in front of the person: it stays empty, and what failed is not lost with it
  g.open();
  await settle();
  const row = () => $('#chat-rows [data-action="chats-unsent"]');
  assert.equal($('#chat-in').value, '');
  h.type('two');
  await act('chats-unsent', row());
  assert.equal($('#chat-in').value, 'one');
  fake.fail.chats_create = 'chat_store_busy';
  await act('chat-send');
  assert.equal($('#chat-in').value, 'one');
  assert.match(row().textContent, /one/);
  h.type('');
  await act('chats-new');
  assert.equal(row(), null);
  assert.equal($('#chat-in').value, 'two');
  h.type('');
});

test('a reply goes on while another page is open, and is there on the way back', async () => {
  const c = await h.open([['q', 'a']]);
  await h.say('go');
  fake.delta(c.id, 'one ');
  h.flush();
  h.view.hidden = true;
  fake.delta(c.id, 'two');
  h.flush();
  assert.equal(h.texts().at(-1), 'one', 'a hidden page is not drawn');
  fake.end(c.id);
  h.view.hidden = false;
  chat.render();
  assert.equal(h.texts().at(-1), 'one two');
  assert.equal(S.chat.busy, false);
});

/* ---------- events in any order ---------- */

test('events that come before the answer of their command are kept and applied once', async () => {
  const g = gate();
  const real = fake.chats_send.bind(fake);
  // the backend answers late: by then the reply has begun, and ended
  fake.chats_send = (req) => { const turn = real(req); fake.delta(req.id, 'Early '); fake.delta(req.id, 'words.'); fake.end(req.id); return g.wait.then(() => turn); };
  try {
    await h.say('hi');
    assert.deepEqual(h.texts(), ['hi', '']);
    g.open();
    await settle();
  } finally { delete fake.chats_send; }
  assert.deepEqual(h.texts(), ['hi', 'Early words.']);
  assert.equal(S.chat.busy, false);
  assert.equal(S.chat.version, fake.conversations.get(S.chat.cid).version);
});

test('a reply goes on in its own conversation while another one is open, and is there on the way back', async () => {
  const a = await h.open([['old', 'answer']], { title: 'A' });
  await h.say('question for A');
  fake.delta(a.id, 'one ');
  const b = await h.open([['other', 'thing']], { title: 'B' });
  fake.delta(a.id, 'two ');
  h.flush();
  assert.deepEqual(h.texts(), ['other', 'thing'], 'nothing of A is on the page of B');
  assert.ok($(`.chat-row-main[data-id="${a.id}"]`).textContent.includes('Writing'));
  assert.equal($('#chat-send').dataset.action, 'chat-send', 'B is free');
  await h.say('question for B');
  fake.delta(b.id, 'for B');
  fake.delta(a.id, 'three');
  fake.end(a.id);
  h.flush();
  assert.deepEqual(h.texts(), ['other', 'thing', 'question for B', 'for B']);
  await act('chats-open', $(`.chat-row-main[data-id="${a.id}"]`));
  assert.deepEqual(h.texts(), ['old', 'answer', 'question for A', 'one two three']);
  assert.equal($(`.chat-row-main[data-id="${a.id}"]`).textContent.includes('Writing'), false);
});

test('events with another request, another reply or no known conversation change nothing', async () => {
  const c = await h.open([['q', 'a']]);
  await h.say('next');
  fake.delta(c.id, 'right');
  const run = fake.running.get(c.id);
  const send = (more) => fake.emit('chat://delta', { id: run.request, conversation: c.id, reply: run.reply, done: false, delta: 'WRONG', thinking: '', at: { delta: 5, thinking: 0 }, ...more });
  send({ id: 'turn-999' });
  send({ reply: 2 });
  send({ conversation: 4711 });
  fake.emit('chats://saved', { conversation: 4711, reply: 1, version: 9 });
  h.flush();
  assert.deepEqual(h.texts(), ['q', 'a', 'next', 'right']);
});

test('a page that loads while a reply is written takes up exactly where the loaded text ends', async () => {
  const c = fake.seed({ title: 'T', target: TARGET, turns: [['q', 'a']] });
  await fake.handle('chats_send', { id: c.id, parent: 2, version: 1, content: 'more', files: [] });
  fake.delta(c.id, '一二', { tell: false });
  const g = gate();
  fake.hold.chats_get = g.wait;
  const opening = chats.open(c.id);
  await settle();
  // the backend writes first and tells then: these words are in what is loaded, and in an event as well
  fake.delta(c.id, '三四');
  fake.delta(c.id, '五');
  g.open();
  await opening;
  fake.delta(c.id, '六');
  h.flush();
  assert.equal(h.texts().at(-1), '一二三四五六');
  assert.equal($('#chat-send').dataset.action, 'chat-stop');
  // an event that was told twice, or late, adds nothing
  fake.emit('chat://delta', { id: fake.running.get(c.id).request, conversation: c.id, reply: 4, done: false, delta: '五', thinking: '', at: { delta: 4, thinking: 0 } });
  fake.end(c.id);
  h.flush();
  assert.equal(h.texts().at(-1), '一二三四五六');
});

test('an event that was lost is noticed, and the conversation is read again', async () => {
  const c = await h.open([['q', 'a']]);
  await h.say('go');
  fake.delta(c.id, 'one ');
  fake.delta(c.id, 'two ', { tell: false });
  fake.delta(c.id, 'three');
  await settle();
  assert.equal(h.texts().at(-1), 'one two three');
  assert.equal(h.calls('chats_get').length, 2);
});

test('drafts and staged files belong to their conversation', async () => {
  const a = await h.open([['q', 'a']], { title: 'A' });
  h.type('draft of A');
  const file = { kind: 'text', name: 'a.txt', size: 1, mime: 'text/plain', url: 'data:text/plain;base64,YQ==' };
  S.chat.attachments = [file];
  await h.open([['q', 'b']], { title: 'B' });
  assert.equal($('#chat-in').value, '');
  assert.equal($('#chat-attach-area').children.length, 0);
  h.type('draft of B');
  await act('chats-open', $(`.chat-row-main[data-id="${a.id}"]`));
  assert.equal($('#chat-in').value, 'draft of A');
  assert.ok($('#chat-attach-area').textContent.includes('a.txt'));
  await act('chat-send');
  assert.deepEqual(h.calls('chats_send').at(-1).files, [{ name: 'a.txt', mime: 'text/plain', data: 'YQ==' }]);
  await act('chats-new');
  assert.equal($('#chat-in').value, '');
});

test('chat_changed reads the conversation again, keeps the words and does not send them by itself', async () => {
  const c = await h.open([['q', 'a']]);
  // changed elsewhere, which this page has not heard of
  fake.change(c.id, { title: 'Renamed elsewhere' });
  await h.say('my words');
  assert.equal(h.calls('chats_send').length, 1);
  assert.deepEqual(h.texts(), ['q', 'a']);
  assert.equal($('#chat-in').value, 'my words');
  assert.equal($('#h-chat').textContent, 'Renamed elsewhere');
  assert.match($('#chat-part-notes').textContent, /The conversation has changed/);
  await act('chat-send');
  assert.equal(h.calls('chats_send').length, 2);
  assert.deepEqual(h.texts(), ['q', 'a', 'my words', '']);
  assert.equal($('#chat-part-notes').textContent.trim(), '');
});

test('Stop ends the reply that is being written, also when it is pressed before the command has answered', async () => {
  const c = await h.open([['q', 'a']]);
  const g = gate();
  fake.hold.chats_send = g.wait;
  await h.say('long one');
  await act('chat-stop');
  assert.equal(h.calls('chat_cancel').length, 0);
  g.open();
  await settle();
  assert.deepEqual(h.calls('chat_cancel'), [{ id: 'turn-1' }]);
  assert.equal(S.chat.busy, false);
  assert.equal(fake.running.has(c.id), false);
  assert.ok($('.msg-tail').textContent.includes('stopped'));
});

test('a reply that failed can be asked for again, with its error in words', async () => {
  const c = await h.open([['q', 'a']]);
  await h.say('go');
  fake.end(c.id, 'failed', { error: { code: 'chat_engine_refused', params: { status: 400, said: 'min_p: my words' }, next: [{ key: 'act.retry', action: 'retry' }] } });
  h.flush();
  assert.ok($('#chat-part-notes').textContent.includes('min_p: my words'));
  assert.equal(JSON.stringify($('#chat-part-notes [data-action="report-issue"]').dataset).includes('my words'), false, 'an issue is public');
  assert.ok($('#chat-part-notes [data-action="chat-retry"]'));
  await act('chat-retry');
  assert.deepEqual(h.calls('chats_regenerate'), [{ id: c.id, parent: 3, version: 3 }]);
  fake.delta(c.id, 'worked');
  fake.end(c.id);
  h.flush();
  assert.deepEqual(h.texts(), ['q', 'a', 'go', 'worked']);
});

test('a refused message says so, gives its words back, and is not part of the next', async () => {
  const c = await h.open([['q', 'a']]);
  await h.say('look at this');
  fake.end(c.id, 'refused', { sent: false, error: { code: 'chat_vision_required', params: { model: 'm' } } });
  h.flush();
  assert.ok($('.msg.refused').textContent.includes('Not sent'));
  assert.equal($('#chat-in').value, 'look at this');
});

test('the files of a refused message come back with its words, unless something else was begun', async () => {
  const picture = { kind: 'image', name: 'a.png', size: 3, mime: 'image/png', url: `data:image/png;base64,${btoa('PNG')}` };
  const refuse = (c) => { fake.end(c.id, 'refused', { sent: false, error: { code: 'chat_vision_required', params: { model: 'm' } } }); h.flush(); };
  const c = await h.open([['q', 'a']]);
  S.chat.attachments = [picture];
  await h.say('look at this');
  refuse(c);
  assert.deepEqual(S.chat.attachments.map((a) => a.name), ['a.png']);
  assert.ok($('#chat-attach-area').textContent.includes('a.png'));
  await act('chat-send');
  assert.deepEqual(h.calls('chats_send').at(-1).files, [{ name: 'a.png', mime: 'image/png', data: btoa('PNG') }]);
  h.type('something new');
  refuse(c);
  assert.equal($('#chat-in').value, 'something new');
  assert.deepEqual(S.chat.attachments, []);
  // a page that read the conversation meanwhile has no bytes; it names the saved file instead
  const d = await h.open([['q', 'a']]);
  S.chat.attachments = [{ ...picture, kind: 'text', name: 'b.txt', mime: 'text/plain' }];
  await h.say('and this');
  for (const m of S.chat.messages) delete m.attachments;
  await chats.load(S.chat);
  refuse(d);
  await act('chat-send');
  const [file] = h.calls('chats_send').at(-1).files;
  assert.deepEqual(file, { message: [...d.messages.values()].at(-4).id, hash: file.hash });
  assert.ok(file.hash);
});

/* ---------- saving ---------- */

test('a reply that cannot be saved says so until it is, and the conversation waits for it', async () => {
  const c = await h.open([['q', 'a']]);
  await h.say('go');
  fake.delta(c.id, 'all of it');
  fake.endUnsaved(c.id);
  h.flush();
  const notes = () => $('#chat-part-notes').textContent;
  assert.match(notes(), /The last reply is not saved yet/);
  assert.match(notes(), /The disk is full/);
  assert.equal(h.texts().at(-1), 'all of it');
  h.type('next question');
  await act('chat-send');
  assert.equal(h.calls('chats_send').length, 1, 'the backend would refuse it');
  assert.equal($('#chat-in').value, 'next question', 'and the words stay');
  // looking at it again meanwhile does not make it look unfinished
  await chats.load(S.chat);
  h.flush();
  assert.match(notes(), /not saved yet/);
  assert.equal($('.msg.live'), null);
  fake.saved(c.id);
  h.flush();
  assert.equal(notes().trim(), '');
  await act('chat-send');
  assert.equal(h.calls('chats_send').at(-1).version, 3);
});

test('a refused message whose end cannot be saved gives its words and files back at once, and only once', async () => {
  const c = await h.open([['q', 'a']]);
  S.chat.attachments = [{ kind: 'text', name: 'b.txt', size: 1, mime: 'text/plain', url: 'data:text/plain;base64,YQ==' }];
  await h.say('look at this');
  fake.endUnsaved(c.id, { code: 'chat_store_busy', status: 'refused', sent: false, error: { code: 'chat_vision_required', params: { model: 'm' } } });
  await settle();
  const shown = () => {
    assert.ok($('.msg.refused')?.textContent.includes('Not sent'));
    assert.equal($('#chat-in').value, 'look at this');
    assert.deepEqual(S.chat.attachments.map((a) => a.name), ['b.txt']);
  };
  shown();
  assert.match($('#chat-part-notes').textContent, /not saved yet/);
  await act('chat-send');
  assert.equal(h.calls('chats_send').length, 1, 'the conversation is still taken');
  // for the backend the question is a sent one until that is saved
  await chats.load(S.chat);
  await settle();
  shown();
  fake.saved(c.id);
  await settle();
  shown();
  assert.equal($('#chat-part-notes').textContent.includes('not saved yet'), false);
  assert.equal(h.calls('chats_send').length, 1, 'nothing is sent by itself');
  await act('chat-send');
  assert.equal(h.calls('chats_send').length, 2);
  assert.equal(h.calls('chats_send')[1].files.length, 1);
});

test('a refused message whose end is saved late does not touch what was begun meanwhile', async () => {
  const refusal = { code: 'chat_store_busy', status: 'refused', sent: false, error: { code: 'chat_vision_required', params: { model: 'm' } } };
  const c = await h.open([['q', 'a']]);
  await h.say('look at this');
  h.type('something new');
  fake.endUnsaved(c.id, refusal);
  await settle();
  h.type('');
  fake.saved(c.id);
  await settle();
  assert.equal($('#chat-in').value, '', 'it was offered once, and is not offered again');
  const d = await h.open([['q', 'a']]);
  await h.say('and this');
  S.chat.reading = () => true;
  fake.endUnsaved(d.id, refusal);
  fake.saved(d.id);
  await settle();
  assert.equal($('#chat-in').value, '', 'a file is being read there');
  assert.ok($('.msg.refused'));
});

/* ---------- the end of a reply ---------- */

test('the last words of a reply are there also when their event was lost or came after the end', async () => {
  const c = await h.open([['q', 'a']]);
  await h.say('one');
  fake.delta(c.id, 'All but ');
  fake.delta(c.id, 'the end.', { thinking: 'hm', tell: false });
  fake.end(c.id);
  await settle();
  assert.equal(h.texts().at(-1), 'All but the end.');
  assert.equal(S.chat.messages.at(-1).thinking, 'hm');
  await h.say('two');
  fake.delta(c.id, 'Once ');
  const late = fake.delta(c.id, 'more.', { tell: false });
  fake.end(c.id);
  fake.emit('chat://delta', late);
  await settle();
  fake.emit('chat://delta', late);
  await settle();
  assert.equal(h.texts().at(-1), 'Once more.');
  await h.say('three');
  fake.delta(c.id, 'Saved ');
  fake.delta(c.id, 'late.', { tell: false });
  fake.endUnsaved(c.id);
  await settle();
  fake.saved(c.id);
  await settle();
  assert.equal(h.texts().at(-1), 'Saved late.');
  assert.equal(S.chat.busy, false);
});

test('a reply that came whole is read once more, and nothing on the page changes by it', async () => {
  const c = await h.open([['q', 'a']]);
  await h.say('go');
  fake.delta(c.id, '', { thinking: 'let me see' });
  fake.delta(c.id, 'The **answer**.');
  const g = gate(), reads = h.calls('chats_get').length;
  fake.hold.chats_get = g.wait;
  fake.end(c.id);
  h.type('a draft');
  await settle();
  const list = $('#chat-list'), nodes = [...list.children], strong = list.querySelector('strong'), was = list.textContent, stats = structuredClone(S.chat.messages.at(-1).stats);
  g.open();
  await settle();
  assert.equal(h.calls('chats_get').length, reads + 1);
  assert.deepEqual([S.chat.messages.at(-1).thinking, S.chat.messages.at(-1).content], ['let me see', 'The **answer**.']);
  assert.ok([...list.children].every((n, i) => n === nodes[i]) && list.querySelector('strong') === strong, 'the same nodes');
  assert.equal(list.textContent, was);
  assert.deepEqual(S.chat.messages.at(-1).stats, stats);
  assert.equal($('#chat-in').value, 'a draft');
});

/** The next `chats_get` looks now and answers late, so its answer is old by then. */
function lateRead() {
  const g = gate(), real = fake.chats_get.bind(fake);
  fake.chats_get = (req) => { const answer = real(req); delete fake.chats_get; return g.wait.then(() => answer); };
  return g;
}

test('a message sent right after the end of a reply is not taken away by what was read before it', async () => {
  const c = await h.open([['q', 'a']]);
  await h.say('one');
  fake.delta(c.id, 'first');
  const g = lateRead();
  fake.end(c.id);
  h.flush();
  await h.say('two');
  h.type('three');
  void act('chat-send');
  await settle();
  g.open();
  await settle();
  assert.deepEqual(h.texts(), ['q', 'a', 'one', 'first', 'two', '']);
  assert.deepEqual(h.calls('chats_send').map((r) => r.content), ['one', 'two']);
  assert.equal($('#chat-in').value, 'three', 'the one that was too early is back in the composer');
  fake.delta(c.id, 'second');
  fake.end(c.id);
  await settle();
  assert.deepEqual(h.texts(), ['q', 'a', 'one', 'first', 'two', 'second']);
  assert.equal(S.chat.version, c.version);
});

test('a reply written again, a summary or a new title right after the end of a reply is not undone by the reading either', async () => {
  const c = await h.open([['q', 'a'], ['r', 'b']]);
  /** Ends the reply that is written, does something before that was read again, and lets the reading finish. */
  const meanwhile = async (run) => {
    const g = lateRead();
    fake.end(c.id);
    h.flush();
    void run();
    await settle();
    g.open();
    await settle();
  };
  await h.say('go');
  fake.delta(c.id, 'first');
  await meanwhile(() => chats.again(S.chat));
  assert.deepEqual(h.texts(), ['q', 'a', 'r', 'b', 'go', '']);
  assert.equal($('#chat-send').dataset.action, 'chat-stop');
  fake.delta(c.id, 'second');
  await meanwhile(() => chats.rename(c.id, 'New name'));
  assert.equal($('#h-chat').textContent, 'New name');
  assert.equal(S.chat.version, c.version);
  await h.say('more');
  fake.delta(c.id, 'third');
  await meanwhile(() => chats.compact(S.chat));
  assert.equal(h.calls('chats_compact').length, 1);
  assert.equal(S.chat.compacting, fake.running.get(c.id).request);
});

/* ---------- the list ---------- */

test('the list has pinned, today and earlier, page after page, with nothing twice', async () => {
  const now = Date.now();
  for (let i = 0; i < 120; i++) fake.seed({ title: `C${i}`, target: TARGET, updated_at: now - 2 * DAY - i * 1000 });
  fake.seed({ title: 'Old but pinned', pinned: true, target: TARGET, updated_at: now - 90 * DAY });
  fake.seed({ title: 'Just now', target: TARGET, updated_at: now });
  chats.list.loaded = false;
  await chats.more();
  h.flush();
  assert.deepEqual(h.rows().slice(0, 6), ['Pinned', 'Old but pinned', 'Today', 'Just now', 'Earlier', 'C0']);
  assert.equal(chats.list.items.length, 50);
  // one from a page that is not read yet is used: it moves up, and does not come again with its page
  const late = [...fake.conversations.values()].find((c) => c.title === 'C100');
  await chats.open(late.id);
  await h.say('hello');
  fake.end(late.id);
  h.flush();
  assert.equal(h.rows()[3], 'C100');
  await chats.more();
  await chats.more();
  await chats.more();
  h.flush();
  const titles = h.rows().filter((t) => /^C\d+$/.test(t));
  assert.equal(titles.length, 120);
  assert.equal(new Set(titles).size, 120);
  assert.equal(h.calls('chats_list').at(-1).after.id > 0, true);
});

test('a title and a pin are changed from the menu, and neither makes the next message fail', async () => {
  const c = await h.open([['q', 'a']]);
  chat.actions['chats-menu']($(`.chat-row [data-action="chats-menu"][data-id="${c.id}"]`) || $('#chat-title-menu'));
  await act('chats-pin', $('#chat-menu').querySelector('[data-action="chats-pin"]'));
  assert.deepEqual(h.rows(), ['Pinned', 'T']);
  chat.actions['chats-menu']($('#chat-title-menu'));
  await act('chats-rename', $('#chat-menu').querySelector('[data-action="chats-rename"]'));
  const field = $('#chat-rename');
  field.value = '  <b>New</b>   name ';
  chat.onInput({ target: field });
  chat.onKey({ key: 'Enter', target: field, preventDefault() {} });
  await settle();
  assert.equal(c.title, '<b>New</b> name');
  assert.equal($('#h-chat').textContent, '<b>New</b> name');
  assert.equal($('#h-chat').children.length, 0, 'a title is text, whatever is in it');
  await h.say('still works');
  assert.equal(h.calls('chats_send')[0].version, 3);
});

test('a conversation is deleted at once and can be brought back with its draft, for as long as the backend can', async () => {
  const c = await h.open([['q', 'a']]);
  h.type('unsent');
  chat.actions['chats-menu']($('#chat-title-menu'));
  await act('chats-delete', $('#chat-menu').querySelector('[data-action="chats-delete"]'));
  assert.deepEqual(h.rows(), ['No conversations yet. The first message starts one.']);
  assert.equal($('#h-chat').textContent, 'New chat');
  assert.ok($('#chat-undos').textContent.includes('Deleted "T"'));
  await act('chats-undo', $('#chat-undos').querySelector('button'));
  assert.deepEqual(h.rows(), ['Today', 'T']);
  assert.deepEqual(h.texts(), ['q', 'a']);
  assert.equal($('#chat-in').value, 'unsent');
  assert.equal($('#chat-undos').children.length, 0);
  // the offer goes when the time is up
  fake.undoMs = 320;
  try {
    await chats.remove(c.id);
    h.flush();
    assert.equal($('#chat-undos').children.length, 1);
    await new Promise((r) => setTimeout(r, 60));
    h.flush();
    assert.equal($('#chat-undos').children.length, 0);
  } finally { fake.undoMs = 10_000; }
});

test('deleting a conversation that is being answered stops it, and its last words go nowhere', async () => {
  const c = await h.open([['q', 'a']]);
  await h.say('go');
  fake.delta(c.id, 'half');
  await chats.remove(c.id);
  h.flush();
  assert.deepEqual(h.texts(), []);
  assert.equal(chats.live.size, 0);
  await act('chats-undo', $('#chat-undos').querySelector('button'));
  assert.deepEqual(h.texts(), ['q', 'a', 'go', 'half']);
  assert.equal(S.chat.busy, false);
});

/** Begins to delete a conversation from its row, and holds the answer of the backend back. */
async function deleteLate(cid) {
  const g = gate();
  fake.hold.chats_delete = g.wait;
  chat.actions['chats-menu']($(`#chat-rows .icon-btn[data-id="${cid}"]`));
  void act('chats-delete', $('#chat-menu').querySelector('[data-action="chats-delete"]'));
  await settle();
  return g;
}
const typeHere = (text) => { $('#chat-in').focus(); h.type(text); };
const undoButton = () => $('#chat-undos').querySelector('button');
const TEXT = { kind: 'text', name: 'b.txt', size: 1, mime: 'text/plain', url: 'data:text/plain;base64,YQ==' };

test('somebody who went on to another conversation while one is deleted stays there, with the draft and the focus', async () => {
  for (const temporary of [false, true]) {
    const b = await h.open([['other', 'thing']], { title: 'B' }), a = await h.open([['q', 'a']], { title: 'A', temporary });
    h.type('for A');
    const g = await deleteLate(a.id);
    await chats.open(b.id);
    await settle();
    typeHere('for B');
    S.chat.attachments = [{ ...TEXT }];
    g.open();
    await settle();
    assert.equal(S.chat.cid, b.id);
    assert.equal($('#chat-in').value, 'for B');
    assert.equal(document.activeElement, $('#chat-in'));
    await act('chats-undo', undoButton());
    assert.equal(S.chat.cid, b.id, 'nor does Undo take anybody away');
    assert.deepEqual([S.chat.draft, S.chat.attachments.length], ['for B', 1]);
    await chats.open(a.id);
    await settle();
    assert.deepEqual([h.texts(), $('#chat-in').value], [['q', 'a'], 'for A']);
  }
});

test('a conversation that is opened only while it is deleted keeps what was written there for Undo', async () => {
  for (const temporary of [false, true]) {
    const a = fake.seed({ title: 'A', target: TARGET, turns: [['q', 'a']], temporary });
    chats.put(fake.meta(a));
    const b = await h.open([['other', 'thing']], { title: 'B' });
    const g = await deleteLate(a.id);
    await chats.open(a.id);
    await settle();
    typeHere('written meanwhile');
    S.chat.attachments = [{ ...TEXT }];
    g.open();
    await settle();
    assert.equal(S.chat.cid, null, 'it is gone, so an empty page is there');
    assert.equal($('#chat-in').value, '');
    assert.equal(document.activeElement, $('#chat-in'), 'who types is left alone');
    await act('chats-undo', undoButton());
    assert.equal(S.chat.cid, a.id);
    assert.deepEqual([$('#chat-in').value, S.chat.attachments.map((x) => x.name)], ['written meanwhile', ['b.txt']]);
    await chats.open(b.id);
  }
});

test('a view that finds its conversation gone before the delete has answered is not lost either', async () => {
  const a = fake.seed({ title: 'A', target: TARGET, turns: [['q', 'a']] });
  chats.put(fake.meta(a));
  const b = await h.open([['other', 'thing']]);
  const g = gate(), real = fake.chats_delete.bind(fake);
  fake.chats_delete = (req) => { const answer = real(req); delete fake.chats_delete; return g.wait.then(() => answer); };
  void chats.remove(a.id);
  await settle();
  await chats.open(a.id);
  typeHere('written meanwhile');
  await chats.open(b.id);
  g.open();
  await settle();
  assert.equal(S.chat.cid, b.id);
  await act('chats-undo', undoButton());
  await chats.open(a.id);
  await settle();
  assert.deepEqual([h.texts(), $('#chat-in').value], [['q', 'a'], 'written meanwhile']);
});

test('Undo opens the conversation again only on the empty page its delete has left', async () => {
  const after = async (run) => {
    const b = await h.open([['other', 'thing']], { title: 'B' }), a = await h.open([['q', 'a']], { title: 'A' });
    await chats.remove(a.id);
    h.flush();
    const g = gate();
    fake.hold.chats_undo_delete = g.wait;
    void act('chats-undo', undoButton());
    await settle();
    await run(b);
    g.open();
    await settle();
    assert.ok(chats.list.items.some((c) => c.id === a.id), 'it is back in the list');
    const at = S.chat.cid === a.id ? 'A' : S.chat.cid === b.id ? 'B' : S.chat.cid;
    Object.assign(S.chat, { draft: '', attachments: [], reading: null });
    return at;
  };
  assert.equal(await after(() => {}), 'A');
  assert.equal(await after((b) => chats.open(b.id)), 'B');
  assert.equal(await after(() => typeHere('something new')), null);
  assert.equal(await after(() => { S.chat.attachments = [{ ...TEXT }]; }), null);
  assert.equal(await after(() => { S.chat.reading = () => true; }), null);
  assert.equal(await after(() => act('chats-new-temporary')), null, 'a new one was asked for');
});

test('after a delete the focus goes to Undo, unless it is somewhere else by then', async () => {
  const one = await h.open([['q', 'a']]);
  const g = await deleteLate(one.id);
  $(`#chat-rows .icon-btn[data-id="${one.id}"]`).focus(); // the menu closes and gives it back
  g.open();
  await settle();
  assert.equal(document.activeElement, undoButton());
  const two = await h.open([['q', 'a']]);
  const late = await deleteLate(two.id);
  $('#chat-search').focus();
  late.open();
  await settle();
  assert.equal(document.activeElement, $('#chat-search'));
});

test('a new name is kept when the focus goes elsewhere, and the focus stays there', async () => {
  const c = await h.open([['q', 'a']]);
  const rename = async () => { chat.actions['chats-menu']($('#chat-title-menu')); await act('chats-rename', $('#chat-menu').querySelector('[data-action="chats-rename"]')); return $('#chat-rename'); };
  const box = await rename();
  box.value = 'Renamed';
  chat.onInput({ target: box });
  $('#chat-in').focus();
  h.fire('focusout', box);
  await settle();
  assert.equal(fake.conversations.get(c.id).title, 'Renamed');
  assert.equal(document.activeElement, $('#chat-in'));
  chat.onKey({ key: 'Escape', target: await rename(), preventDefault() {} });
  await settle();
  assert.equal(document.activeElement, $('#chat-title-menu'), 'with a key it goes back');
});

/* ---------- search ---------- */

test('a message that was looked for comes into view only for somebody who still waits for it', async () => {
  const c = fake.seed({ title: 'Trip', target: TARGET, turns: [['where', 'first answer'], ['x', 'y']] });
  fake.add(c, [...c.messages.keys()][0], 'assistant', 'the second one');
  const [, first] = [...c.messages.keys()], b = await h.open([['other', 'thing']]);
  const late = async (run) => {
    const g = gate();
    fake.hold.chats_select = g.wait;
    fake.setLeaf(c, [...c.messages.keys()].at(-1));
    await chats.open(c.id);
    await chats.load(S.chat);
    const opening = chats.openHit(c.id, first);
    await settle();
    await run();
    g.open();
    await opening;
    await settle();
  };
  await late(() => $('#chat-rows .chat-row-main').focus());
  assert.ok(document.activeElement.closest('#chat-list'), 'the message has the focus');
  await late(() => typeHere('typing'));
  assert.equal(document.activeElement, $('#chat-in'));
  await late(() => chats.open(b.id));
  assert.equal(S.chat.cid, b.id);
  $('#chat-search').focus();
  await chats.open(c.id);
  await settle();
  assert.equal(document.activeElement, $('#chat-search'), 'coming back later is not that search any more');
});

test('search shows the words where they are, and opens the message, also when it is in another version', async () => {
  const c = fake.seed({ title: 'Trip', target: TARGET, turns: [['where', 'the <i>first</i> Answer'], ['x', 'y']] });
  const other = fake.add(c, 1, 'assistant', 'the second one');
  fake.seed({ title: 'first things', target: TARGET, turns: [['nothing', 'here']] });
  assert.equal(c.current_leaf, other.id);
  await chats.find('FIRST');
  h.flush();
  assert.deepEqual(h.rows(), ['first things', 'Trip']);
  const [title, message] = $('#chat-rows').children;
  assert.equal(title.querySelector('mark'), null, 'a title that matches is the row itself');
  assert.equal(message.querySelector('mark').textContent, 'first');
  assert.ok(message.querySelector('.chat-row-sub').textContent.includes('the <i>first</i> Answer'), 'found text is text');
  await act('chats-open', message.querySelector('.chat-row-main'));
  assert.deepEqual(h.calls('chats_select'), [{ id: c.id, message: 2 }]);
  assert.deepEqual(h.texts(), ['where', 'the <i>first</i> Answer', 'x', 'y']);
  assert.ok($('.msg.found').textContent.includes('first'));
  // a found piece is shown without the marks of Markdown, unless they are what was looked for
  fake.seed({ title: 'M', target: TARGET, turns: [['x', 'see **EXIF** in `a.jpg`, [the *guide*](https://x.y/z)']] });
  const sub = async (words) => { await chats.find(words); h.flush(); const row = $('#chat-rows .chat-row-sub'); return [row.textContent, row.querySelector('mark')?.textContent]; };
  assert.deepEqual(await sub('EXIF'), ['see EXIF in a.jpg, the guide', 'EXIF']);
  assert.deepEqual(await sub('**exif'), ['see **EXIF** in `a.jpg`, [the *guide*](https://x.y', '**EXIF']);
  await chats.find('nowhere to be found');
  h.flush();
  assert.deepEqual(h.rows(), ['Nothing found']);
  await chats.find('');
  h.flush();
  assert.equal(h.rows().includes('Trip'), true);
});

test('an answer to words that were typed before does not replace the newer one', async () => {
  fake.seed({ title: 'alpha', target: TARGET });
  fake.seed({ title: 'alphabet', target: TARGET });
  const g = gate();
  fake.hold.chats_search = g.wait;
  const first = chats.find('alpha');
  await chats.find('alphabet');
  g.open();
  await first;
  h.flush();
  assert.deepEqual(h.rows(), ['alphabet']);
});

test('a page of the search that fails is not asked for again by scrolling, only by the button', async () => {
  for (let i = 0; i < 70; i++) fake.seed({ title: `word ${i}`, target: TARGET });
  await chats.find('word');
  fake.fail.chats_search = 'chat_store_busy';
  h.fire('scroll', $('#chat-rows'));
  await settle();
  assert.equal(h.calls('chats_search').length, 2);
  assert.equal(chats.search.items.length, 50, 'what was found stays');
  for (let i = 0; i < 5; i++) { h.fire('scroll', $('#chat-rows')); await settle(); }
  assert.equal(h.calls('chats_search').length, 2);
  assert.match($('#chat-rows').textContent, /Another program is using/);
  await act('chats-search-again');
  assert.equal(chats.search.items.length, 70);
  assert.equal(h.calls('chats_search').at(-1).after.id > 0, true, 'from where it stopped');
  // the first page can fail as well
  fake.fail.chats_search = 'chat_store_busy';
  await chats.find('word 1');
  h.flush();
  assert.equal(chats.search.items.length, 0);
  await act('chats-search-again');
  assert.equal(chats.search.items.length, 11);
});

/* ---------- when it cannot go on ---------- */

test('a temporary conversation says what it is, is not in the saved list, and is never asked to be saved', async () => {
  await act('chats-new-temporary');
  assert.ok($('.chat-temporary').textContent.includes('Not saved, and gone when Plinth quits.'));
  await h.say('secret');
  assert.equal(h.calls('chats_create')[0].temporary, true);
  fake.end(S.chat.cid);
  h.flush();
  assert.deepEqual(h.rows(), ['Temporary, not saved', 'secret']);
  assert.ok($('.chat-temporary'));
  await act('chats-new');
  assert.equal($('.chat-temporary'), null);
  assert.deepEqual(h.rows(), ['Temporary, not saved', 'secret'], 'it stays in reach for as long as Plinth runs');
});

async function reopen(status) {
  fake.status = status;
  Object.assign(chats.store, { status: null });
  Object.assign(chats.list, { loaded: false, next: null });
  chats.list.items.length = 0;
  chat.render();
  await settle();
}

test('a store of a newer Plinth can be read and searched, and nothing in it can be changed', async () => {
  const c = fake.seed({ title: 'T', target: TARGET, turns: [['q', 'a']] });
  await reopen({ state: 'ready', read_only: true, preserved: null, interrupted: 0, upgraded: false });
  assert.match($('#chat-side-notes').textContent, /read-only here/);
  await act('chats-open', $(`.chat-row-main[data-id="${c.id}"]`));
  assert.deepEqual(h.texts(), ['q', 'a']);
  chat.actions['chats-menu']($('#chat-title-menu'));
  assert.deepEqual($('#chat-menu').querySelectorAll('button').filter((b) => !b.disabled).map((b) => b.textContent), ['Export as Markdown', 'Export as JSON']);
  assert.equal($('[data-action="chats-import"]').disabled, true);
  h.type('words');
  await act('chat-send');
  assert.equal(h.calls('chats_send').length, 0);
  assert.equal($('#chat-in').value, 'words');
  // a temporary one works, and the offer is right there
  await act('chats-new-temporary', $('#chat-why').querySelector('button'));
  await h.say('go');
  assert.equal(h.calls('chats_send').length, 1);
});

test('a store that does not open says why, can be tried again, and leaves the temporary conversations working', async () => {
  await reopen({ state: 'failed', error: { code: 'chat_store_in_use', params: {} } });
  assert.match($('#chat-side-notes').textContent, /Another Plinth is using/);
  assert.equal(h.calls('chats_list').length, 1, 'only the one from before');
  await act('chats-new-temporary');
  await h.say('meanwhile');
  assert.deepEqual(h.texts(), ['meanwhile', '']);
  fake.afterRetry = { state: 'ready', read_only: false, preserved: null, interrupted: 0, upgraded: false };
  fake.seed({ title: 'Back', target: TARGET });
  try { await act('chats-retry'); } finally { delete fake.afterRetry; }
  assert.equal($('#chat-side-notes').textContent.trim(), '');
  assert.equal(h.rows().includes('Back'), true);
});

test('damaged files that were set aside and replies that were cut off are told once, and can be dismissed', async () => {
  await reopen({ state: 'ready', read_only: false, preserved: 'D:\\Plinth\\chats\\damaged-1', interrupted: 2, upgraded: false });
  const notes = $('#chat-side-notes');
  assert.ok(notes.textContent.includes('D:\\Plinth\\chats\\damaged-1'));
  assert.ok(notes.textContent.includes('while 2 replies were being written'));
  for (const b of notes.querySelectorAll('button')) await act('chats-dismiss', b);
  assert.equal(notes.textContent.trim(), '');
});

test('without a running model the history can be read, searched and managed; only sending waits', async () => {
  const c = fake.seed({ title: 'T', target: TARGET, turns: [['q', 'needle']] });
  S.instance = { state: 'stopped' };
  await reopen(fake.status);
  assert.match($('#chat-why').textContent, /There is no model on this PC yet/);
  await act('chats-open', $(`.chat-row-main[data-id="${c.id}"]`));
  assert.deepEqual(h.texts(), ['q', 'needle']);
  assert.match($('#chat-why').textContent, /This conversation uses m\.gguf, and no model is running/);
  assert.equal($('#chat-why').querySelector('[data-action="chat-pick-running"]'), null, 'there is none to use');
  await chats.find('needle');
  assert.equal(chats.search.items.length, 1);
  await chats.rename(c.id, 'Other');
  h.type('a draft for later');
  await act('chat-send');
  assert.equal(h.calls('chats_send').length, 0);
  assert.equal($('#chat-in').value, 'a draft for later');
  // the model starts: the same page sends
  S.instance = { ...MODEL };
  chat.update('instance');
  assert.equal($('#chat-why'), null);
  await act('chat-send');
  assert.equal(h.calls('chats_send').length, 1);
});

test('a conversation for another model says which, and goes on with the running one only when it is told to', async () => {
  const c = await h.open([['q', 'a']], { target: { kind: 'local', model: 'r/other.gguf', instance_alias: 'other' } });
  assert.match($('#chat-why').textContent, /uses other\.gguf/);
  S.instance = { ...MODEL, name: '<img src=x>' };
  chat.update('instance');
  assert.equal($('#chat-why [data-action="chat-pick-running"]').textContent, 'Use <img src=x> instead');
  assert.equal(h.calls('chats_set_target').length, 0);
  await act('chat-pick-running', $('#chat-why [data-action="chat-pick-running"]'));
  assert.deepEqual(h.calls('chats_set_target'), [{ id: c.id, target: { kind: 'local' } }]);
  assert.equal($('#chat-why'), null);
  await h.say('go on');
  assert.equal(h.calls('chats_send')[0].version, 2);
});

test('an imported conversation shows where it was from and waits for a choice', async () => {
  await h.open([['q', 'a']], { target: null, imported_target: { kind: 'service', model: 'gpt-x', host: 'api.example.com' } });
  assert.match($('#chat-why').textContent, /imported\. It was with gpt-x at api\.example\.com/);
  assert.equal(h.calls('chats_set_target').length, 0);
  assert.ok($('#chat-why [data-action="chat-pick-running"]') && $('#chat-why [data-action="chat-models"]'));
});

/* ---------- the figures under a reply ---------- */

/** The figures of every reply on the page as `[mark, { name: value }]`, or its words when there are none. Nothing is pressed for it. */
const bars = () => $('#chat-list').querySelectorAll('.reply-block').map((n) => {
  const [bar, ...more] = n.querySelectorAll('.reply-stats');
  assert.ok(bar && !more.length, 'each reply has one');
  // a rule of the owner: all of them, always, on the page itself (README.md, "Screens")
  for (let up = bar; up && up !== $('#chat-list'); up = up.parentNode) assert.ok(!up.matches('details, [popover], [hidden], [aria-hidden="true"]'), 'the figures are not put away');
  assert.equal(bar.querySelector('button, details'), null, 'and nothing has to be pressed to see them');
  const values = bar.querySelectorAll('strong');
  if (!values.length) return bar.textContent;
  return [bar.querySelector('.badge').textContent, Object.fromEntries(values.map((v) => [v.parentNode.textContent.replace(v.textContent, '').trim(), v.textContent]))];
});
const ALL = { ttft_ms: 84.2041, total_tokens: 512, prefill_tps: 940.0449, decode_tps: 61.3, completion_tokens: 431, tokens: 400, tok_s: 55 };

test('every reply shows all five figures with their names, the last one and the others, from the history as well', async () => {
  await h.open([['q', 'a', { usage: ALL }], ['q', 'b', { usage: { tokens: 20, tok_s: 49.956, elapsed_ms: 900 } }], ['q', 'c'], ['q', 'd', { usage: ALL }]]);
  const measured = ['measured', { 'First token': '84.204 ms', Total: '512 token', Prefill: '940.04 token/s', Decode: '61.30 token/s', Generated: '431 token' }];
  assert.deepEqual(bars(), [measured, ['Estimated', { 'First token': '—', Total: '—', Prefill: '—', Decode: '≈ 49.96 token/s', Generated: '≈ 20 token' }], 'No timing data', measured]);
  assert.match($('.reply-stats').getAttribute('title'), /A dash means no data/);
  // read again after a restart
  await chats.load(S.chat);
  await settle();
  assert.deepEqual(bars()[0], measured);
  i18n.setLanguage('zh-CN');
  try {
    chat.render();
    assert.deepEqual(bars()[0], ['实测', { 首字延迟: '84.204 ms', 累计: '512 token', 输入速度: '940.04 token/s', 输出速度: '61.30 token/s', 生成: '431 token' }]);
    assert.equal(bars()[2], '暂无统计');
  } finally { i18n.setLanguage('en'); chat.render(); }
});

test('a reply that was stopped or failed half way, and another version, have their figures too', async () => {
  const c = await h.open([['q', 'a', { usage: ALL }]]);
  for (const status of ['stopped', 'failed', 'interrupted']) {
    await h.say('go');
    fake.delta(c.id, 'half');
    fake.end(c.id, status, { total_tokens: null, ...(status === 'failed' ? { error: { code: 'chat_failed', params: { status: 500 } } } : {}) });
    await settle();
    assert.deepEqual(bars().at(-1), ['Estimated', { 'First token': '100.500 ms', Total: '—', Prefill: '—', Decode: '≈ 50.00 token/s', Generated: '≈ 20 token' }], status);
  }
  await act('chats-version', $('#chat-list').querySelector('[data-action="chats-version"]') || (await (async () => {
    await act('chats-regenerate', $('#chat-list').children[1].querySelector('[data-action="chats-regenerate"]'));
    fake.end(c.id, 'done', { decode_tps: 10, completion_tokens: 5 });
    await settle();
    assert.equal(bars()[0][1].Decode, '10.00 token/s');
    return $('#chat-list').children[1].querySelector('[data-action="chats-version"]');
  })()));
  assert.equal(bars()[0][1].Decode, '61.30 token/s', 'those of the version that is shown');
});

test('while a reply is written its figures grow in their places', async () => {
  const c = await h.open([['q', 'a', { usage: ALL }]]);
  await h.say('go');
  assert.deepEqual(bars().at(-1), ['Generating', { 'First token': '—', Total: '—', Prefill: '—', Decode: '—', Generated: '—' }], 'the line is there from the start, so nothing moves when it fills');
  const node = $('#chat-list').querySelectorAll('.reply-stats').at(-1), [first] = node.querySelectorAll('strong');
  fake.delta(c.id, 'one', { tokens: 3, tok_s: 30.5 });
  h.flush();
  assert.deepEqual(bars().at(-1), ['Generating', { 'First token': '100.000 ms', Total: '—', Prefill: '—', Decode: '≈ 30.50 token/s', Generated: '≈ 3 token' }]);
  assert.equal($('#chat-list').querySelectorAll('.reply-stats').at(-1), node);
  assert.equal(node.querySelectorAll('strong')[0], first, 'only the numbers are exchanged');
  fake.end(c.id, 'done', ALL);
  await settle();
  assert.equal(bars().at(-1)[0], 'measured');
});

/* ---------- summarizing ---------- */

const inMenu = (action) => { chat.actions['chats-menu']($('#chat-title-menu')); return $(`#chat-menu [data-action="${action}"]`); };

test('summarizing is offered beside the composer from half of the context on, and in the menu before', async () => {
  const turns = [['one', 'a'], ['two', 'b'], ['three', 'c']];
  const used = (total_tokens) => turns.map((x, i) => (i === 2 ? [...x, { usage: { total_tokens } }] : x));
  await h.open(used(2047));
  assert.equal($('#chat-space [data-action="chat-compact"]'), null);
  await act('chat-compact', inMenu('chat-compact'));
  assert.equal(h.calls('chats_compact').length, 1);
  await h.open(used(2048));
  assert.ok($('#chat-space [data-action="chat-compact"]'));
  await h.open([['only', 'one']]);
  assert.equal(inMenu('chat-compact'), null, 'nothing to summarize');
});



test('summarizing shows its progress, can be stopped, and says when it failed', async () => {
  const c = await h.open([['one', 'a'], ['two', 'b'], ['three', 'c']]);
  h.type('草稿');
  await act('chat-compact', inMenu('chat-compact'));
  assert.deepEqual(h.calls('chats_compact'), [{ id: c.id, leaf: 6, version: 1, draft_tokens: 2 }]);
  fake.compactStep(c.id, 1, 2, 3);
  h.flush();
  assert.ok($('#chat-space').textContent.includes('pass 1 · 2/3'));
  assert.equal($('#chat-send').dataset.action, 'chat-stop');
  await act('chat-stop');
  assert.ok($('#chat-space').textContent.includes('Stopped. Nothing was changed.'));
  await act('chat-compact', inMenu('chat-compact'));
  fake.compactEnd(c.id, { error: { code: 'chat_compact_thinking', params: {} } });
  h.flush();
  assert.match($('#chat-part-notes').textContent, /The model only thought and wrote no summary/);
  assert.equal($('.chat-cut'), null);
  assert.equal($('#chat-in').value, '草稿');
});

test('a stop pressed before the summary has its number is sent once it has', async () => {
  const c = await h.open([['one', 'a'], ['two', 'b'], ['three', 'c']]);
  const g = gate();
  fake.hold.chats_compact = g.wait;
  void act('chat-compact', inMenu('chat-compact'));
  await settle();
  assert.equal($('#chat-send').dataset.action, 'chat-stop');
  await act('chat-stop');
  assert.equal(h.calls('chat_cancel').length, 0, 'there is no number to stop yet');
  g.open();
  await settle();
  assert.equal(h.calls('chat_cancel').length, 1);
  assert.equal(fake.running.has(c.id), false);
  assert.ok($('#chat-space').textContent.includes('Stopped. Nothing was changed.'));
  // it was meant for that summary and not for the next one
  await act('chat-compact', inMenu('chat-compact'));
  assert.equal(h.calls('chat_cancel').length, 1);
  assert.equal(fake.running.has(c.id), true);
});

test('after a summary every message can still be read, and a line says from where on nothing is sent any more', async () => {
  const c = await h.open([['one', 'a'], ['two', 'b'], ['three', 'c']]);
  await act('chat-compact', inMenu('chat-compact'));
  fake.compactEnd(c.id, { content: 'They <b>counted</b>.' });
  await settle();
  assert.deepEqual(h.texts(), ['one', 'a', 'two', 'b', 'three', 'c']);
  const nodes = $('#chat-list').children, cut = $('.chat-cut');
  assert.equal(nodes.indexOf(cut), 4, 'after the last message the notes stand for');
  assert.equal(cut.querySelector('p').textContent, 'They <b>counted</b>.');
  assert.ok(cut.querySelector('summary').textContent.includes('no longer sent'));
  await h.say('four');
  assert.equal(h.calls('chats_send')[0].version, 2, 'the version the summary made');
});

/* ---------- long conversations ---------- */

test('a long conversation is drawn from its end, and more of it on the way up, with every node kept', async () => {
  const turns = Array.from({ length: 100 }, (_, i) => [`q${i}`, `a${i}`]);
  await h.open(turns);
  assert.equal(h.texts().length, 30);
  assert.equal(h.texts().at(-1), 'a99');
  const last = $('#chat-list').lastElementChild;
  await act('chats-earlier');
  assert.equal(h.texts().length, 60);
  assert.equal(h.texts()[0], 'q70');
  assert.equal($('#chat-list').lastElementChild, last);
  assert.ok($('.chat-earlier').textContent.includes('140'));
});
