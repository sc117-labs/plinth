// Documents in the composer: the text of an Office file or a long text file, all of it when it fits, and otherwise what was chosen from it.
// The first half is js/documents.js by itself, the second the real page on mini-dom.mjs. Run: node --test tools/test-chat-documents.mjs
import assert from 'node:assert/strict';
import { beforeEach, test } from 'node:test';
import { chatPage, TARGET } from './chat-harness.mjs';

const h = await chatPage();
const { S, chat, chats, fake, $, settle, act } = h;
const targets = await h.load('screens/chat/targets.js'), CLOUD = { kind: 'service', service_id: 'ref-a', model: 'gpt-5-mini', instance_alias: null, host: 'api.example.com' };
const D = await h.load('documents.js'), { size } = await h.load('chat-context.js');

const text = (words, unit = 'text') => D.documentOf({ name: 'x', unit, parts: [].concat(words).map((x) => (x.text == null ? { text: x } : x)) });

test('a text is cut at the ends of lines, nothing is lost, and a table keeps its first row', () => {
  const rows = Array.from({ length: 400 }, (_, i) => `| ${i} | \u540d\u79f0${i} |`), table = ['| a | b |', '| --- | --- |', ...rows];
  const cuts = D.cut(['# One', 'words', '', ...table, '', 'after'].join('\n'), 1200);
  assert.ok(cuts.every((c) => size(c.text) <= 1200) && cuts.length > 3);
  assert.deepEqual(cuts.flatMap((c) => c.text.split('\n')).filter((l) => /^\| \d/.test(l)), rows);
  assert.deepEqual([cuts[0].head, cuts[1].head, cuts.at(-1).text.endsWith('after')], ['', '| a | b |\n| --- | --- |', true]);
  // a line without an end takes as long as the same text in lines: it used to be counted again for every piece
  const line = 'words of a line that has no end '.repeat(130_000), since = performance.now();
  assert.equal(D.cut(line, 1200).map((c) => c.text).join('').replaceAll(' ', ''), line.replaceAll(' ', ''));
  assert.ok(performance.now() - since < 2000, `${performance.now() - since} ms`);
  // one line without an end, with characters of two halves
  const long = D.cut('\u{1f642}\u5b57'.repeat(3000), 1200);
  assert.equal(long.map((c) => c.text).join(''), '\u{1f642}\u5b57'.repeat(3000));
  assert.ok(long.every((c) => size(c.text) <= 1200 && c.text.isWellFormed()));
});

test('a text file in the encoding of a Chinese Windows can be read', () => {
  assert.equal(D.decode(Uint8Array.from([0xd6, 0xd0, 0xce, 0xc4])), '\u4e2d\u6587');
  assert.equal(D.decode(Uint8Array.from([0xff, 0xfe, 0x2d, 0x4e])), '\u4e2d');
  assert.equal(D.decode(new TextEncoder().encode('\u4e2d\u6587')), '\u4e2d\u6587');
});

test('pages are chosen by numbers', () => {
  assert.deepEqual(D.numbersOf('41-44, 58\u300160\u201359; 900 x', 100), [41, 42, 43, 44, 58, 59, 60]);
  assert.deepEqual(D.rangesOf([41, 42, 43, 58]), [[41, 43], [58, 58]]);
});

test('a document that is kept is found again with its sheets', async () => {
  const d = D.documentOf({ name: 'a.xlsx', unit: 'sheet', parts: [{ name: 'S\n1', text: 'printed on top\n\n## S 1\n\n| 1 |\n| --- |' }, { name: 'T', text: '## T' }] });
  const back = await D.documentOfKept({ name: 'a.xlsx.txt', mime: D.keptMime(d) }, D.keptText(d));
  assert.deepEqual(d.pieces.map((p) => p.name), ['S 1', 'T']);
  assert.deepEqual([back.name, back.unit, back.pieces.map((p) => p.name), back.text], ['a.xlsx', 'sheet', ['S 1', 'T'], d.text]);
  assert.ok(D.isKept({ mime: D.keptMime(d) }) && !D.isKept({ mime: 'text/plain' }));
});

/** What a person would look for in a manual of a camera, a lease and an English handbook, and the passage that has it. */
const PAGES = {
  '\u5f31\u5149\u4e0b\u5bf9\u7126\u56f0\u96be\u65f6\uff0c\u53ef\u4ee5\u6253\u5f00\u5bf9\u7126\u8f85\u52a9\u706f\uff0c\u6216\u6539\u7528\u4e2d\u592e\u7684\u5355\u70b9\u5bf9\u7126\u3002': '\u5f31\u5149\u4e0b\u5bf9\u4e0d\u4e0a\u7126\u600e\u4e48\u529e\uff1f',
  '\u7535\u6c60\u5145\u6ee1\u7ea6\u9700 2 \u5c0f\u65f6\uff0c\u5145\u7535\u65f6\u6307\u793a\u706f\u662f\u6a59\u8272\u3002': '\u5145\u7535\u8981\u591a\u4e45',
  '\u62bc\u91d1\u4e3a\u4e24\u4e2a\u6708\u7684\u79df\u91d1\uff0c\u5171 12,600 \u5143\uff0c\u9000\u79df\u540e\u4e03\u65e5\u5185\u9000\u8fd8\u3002': '\u62bc\u91d1 12600 \u4ec0\u4e48\u65f6\u5019\u9000',
  '\u79df\u91d1\u6bcf\u6708 5 \u65e5\u524d\u652f\u4ed8\uff0c\u903e\u671f\u6bcf\u5929\u52a0\u6536\u4e07\u5206\u4e4b\u4e94\u3002': '\u79df\u91d1\u903e\u671f\u4f1a\u600e\u4e48\u6837\uff1f',
  'Employees may carry over up to five vacation days into the next year.': 'How many vacation days can I carry over?',
  'Expense reports are due on the last Friday of the month. Attach every receipt.': 'when is an expense report due',
  'The model ILCE-7CM2 supports cards up to 2 TB.': 'ilce-7cm2 card',
};
test('the passage that a question is about comes first', () => {
  const other = Array.from({ length: 30 }, (_, i) => `\u7b2c ${i} \u6761 \u8fd9\u662f\u4e00\u6bb5\u5176\u4ed6\u7684\u5185\u5bb9\uff0c\u8bf4\u660e\u4f7f\u7528\u65f6\u8981\u6ce8\u610f\u7684\u4e8b\u9879\u3002 Some other rule of the house, number ${i}, that every reader may skip.`);
  const d = text([...other.slice(0, 15), ...Object.keys(PAGES), ...other.slice(15)], 'page');
  for (const [page, question] of Object.entries(PAGES)) assert.equal(D.find(d, question)[0]?.passage.text, page, question);
  assert.deepEqual([D.find(d, 'zebra'), D.find(d, '\u600e\u4e48\u529e\uff1f'), D.find(d, '')], [[], [], []]);
  assert.deepEqual(D.snippet('Where the cat is.', 'cat').filter(([, word]) => word), [['cat', true]]);
});

/* ---------- the page ---------- */

const b64 = (s) => Buffer.from(s, 'utf8').toString('base64'), read = (f) => Buffer.from(f.data, 'base64').toString('utf8');
globalThis.FileReader = class { readAsDataURL(f) { this.result = `data:${f.type || ''};base64,${b64(f.text)}`; queueMicrotask(() => this.onload?.()); } abort() { this.onabort?.(); } };
const attach = async (name, words = 'PK') => { const input = $('#chat-file'); input.files = [{ name, type: '', size: words.length, text: words }]; chat.onChange({ target: input }); await settle(); };
const type = async (words) => { h.type(words); await new Promise((r) => setTimeout(r, 220)); await settle(); };
const sent = () => h.calls('chats_send').at(-1).files.map((f) => [f.name, f.mime, read(f)]);
const docs = () => $('#chat-docs').textContent.replace(/\s+/g, ' ');
const button = (action, more = '') => $(`#chat-docs [data-action="${action}"]${more}`);
const FILL = 'filler words that say nothing at all. '.repeat(60);
/** Eight slides of about 750 tokens: more than a context of 4096 has room for. */
const SLIDES = Array.from({ length: 8 }, (_, i) => ({ name: `T${i + 1}`, hidden: i === 6, text: `## T${i + 1}\n\n${i === 3 ? 'The deposit is 900 euros.\n' : ''}${FILL}` }));

beforeEach(async () => { fake.reset(); fake.office = { parts: SLIDES, incomplete: false, no_result: 0 }; await h.open([['q', 'a']]); });

test('a document that fits goes whole, and nothing is asked', async () => {
  fake.office = { parts: [{ name: 'A', hidden: false, text: '## A\n\n| 1 |  |\n| --- | --- |' }], incomplete: true, no_result: 2 };
  await attach('plan.xlsx');
  assert.match(docs(), /plan\.xlsx.*all of it/);
  assert.match(docs(), /could not be read.*2 formulas have no result/, 'what is missing is said');
  assert.equal($('.doc-panel'), null);
  await h.say('sum up');
  assert.deepEqual(sent(), [['plan.xlsx.txt', 'text/plain', '## A\n\n| 1 |  |\n| --- | --- |']]);
  assert.match($('.msg-attach').textContent, /plan\.xlsx/);
  assert.doesNotMatch($('.msg-attach').textContent, /\.txt/);
});

test('of one that does not fit the passages about the question go out, and all of it is kept', async () => {
  await attach('talk.pptx');
  assert.match(docs(), /Write your question/);
  assert.equal($('#chat-send').disabled, true, 'nothing of it would go along yet');
  await type('How much is the deposit?');
  assert.match(docs(), /slide 4.*deposit is 900 euros/);
  assert.equal($('#chat-send').disabled, false);
  await act('chat-send', $('#chat-send'));
  const [kept, part] = sent();
  assert.deepEqual([kept[0], D.isKept({ mime: kept[1] }), kept[2]], ['talk.pptx.txt', true, SLIDES.map((s) => s.text).join('\f')]);
  assert.match(part[0], /^talk\.pptx slide 4\.txt$/);
  assert.ok(part[2].startsWith('[slide 4 T4]\n## T4') && part[2].includes('900 euros') && size(part[2]) < size(SLIDES[3].text) * 1.1);
});

test('what is sent goes by the words that are there when Send is pressed', async () => {
  await attach('talk.pptx');
  await h.say('the deposit'); // sooner than the list is drawn anew
  assert.match(sent()[1][2], /900 euros/);
});

test('slides are chosen by a press and by their numbers, and the amount is said', async () => {
  await attach('talk.pptx');
  const pick = $('#chat-docs [data-doc-by][value="pick"]');
  chat.onChange({ target: pick });
  await settle();
  assert.match(docs(), /hidden in the file/);
  await act('chat-doc-row', button('chat-doc-row', '[data-n="2"]'));
  assert.match(docs(), /1 slide chosen/);
  const range = $('#chat-docs [data-doc-range]');
  range.value = '1-8';
  chat.onInput({ target: range });
  await settle();
  assert.match(docs(), /8 slides chosen.*more than fits/, 'it is said and not forbidden: the size is an estimate');
  range.value = '2-3';
  chat.onInput({ target: range });
  await settle();
  await act('chat-doc-done', button('chat-doc-done'));
  assert.match(docs(), /slide 2\u20133/);
  assert.equal($('.doc-panel'), null);
  await h.say('go');
  assert.deepEqual([sent().length, sent()[1][0], sent()[1][2]], [2, 'talk.pptx slide 2\u20133.txt', `[slide 2 T2]\n${SLIDES[1].text}\n\n[slide 3 T3]\n${SLIDES[2].text}`]);
});

test('all of the slides are the whole document, once', async () => {
  await attach('talk.pptx');
  chat.onChange({ target: $('#chat-docs [data-doc-by][value="pick"]') });
  await settle();
  const range = $('#chat-docs [data-doc-range]');
  range.value = '1-8';
  chat.onInput({ target: range });
  await h.say('go');
  assert.deepEqual(sent().map((f) => f.slice(0, 2)), [['talk.pptx.txt', 'text/plain']]);
});

test('a long text file can be chosen from as well, and a short one stays a name', async () => {
  await attach('short.txt', 'a few words');
  assert.equal(docs(), '');
  assert.match($('#chat-attach-area').textContent, /short\.txt/);
  await attach('long.log', `${FILL.repeat(12)}\nthe secret is PINEAPPLE\n${FILL.repeat(12)}`);
  await type('what is the secret pineapple');
  assert.match(docs(), /long\.log.*PINEAPPLE/);
  await act('chat-send', $('#chat-send'));
  assert.deepEqual(sent().map((f) => f[0]).slice(0, 2), ['short.txt', 'long.log.txt']);
  assert.match(sent()[2][2], /PINEAPPLE/);
});

test('when sending fails the document is there again as it was chosen from', async () => {
  await attach('talk.pptx');
  await type('deposit');
  fake.fail.chats_send = 'chat_store_busy';
  await act('chat-send', $('#chat-send'));
  assert.deepEqual([S.chat.attachments.length, S.chat.attachments[0].name], [1, 'talk.pptx']);
  assert.match(docs(), /deposit is 900/);
});

/** What goes out for the next question about a document of which slide 1 was sent: nothing is chosen for the user, although all of it may fit now. */
for (const [where, target, ctx] of [['a model of this PC that has room for all of it', TARGET, 262_144], ['a service, of which nobody knows how much it reads', CLOUD, 4096]]) {
  test(`choosing again from a document that was sent: ${where}`, async () => {
    S.instance.ctx = ctx;
    fake.service = { baseUrl: 'https://api.example.com/v1', model: 'gpt-5-mini', keyRef: 'ref-a' };
    await targets.readService();
    const slides = Array.from({ length: 3 }, (_, i) => `## T${i + 1}\n\nmark-${i + 1}`), hash = 'k'.repeat(64), marks = (f) => f[2].match(/mark-\d/g);
    for (const [choose, want] of [
      [async () => {}, null],
      [async () => { await act('chat-doc-row', button('chat-doc-row', '[data-n="2"]')); }, [['talk.pptx slide 2.txt', ['mark-2']]]],
      [async () => { chat.onChange({ target: $('#chat-docs [data-doc-by][value="whole"]') }); await settle(); }, [['talk.pptx.txt', ['mark-1', 'mark-2', 'mark-3']]]],
      [async () => { chat.onChange({ target: $('#chat-docs [data-doc-by][value="find"]') }); await type('and what is mark-3?'); }, [['talk.pptx slide 3.txt', ['mark-3']]]],
    ]) {
      fake.calls.length = 0;
      const c = await h.open([['q', 'a']], { target });
      fake.files.set(hash, b64(slides.join('\f')));
      [...c.messages.values()][0].files.push({ hash, name: 'talk.pptx.txt', mime: 'text/plain; unit=slide; plinth=kept', size: 9000 }, { hash: 'p'.repeat(64), name: 'talk.pptx slide 1.txt', mime: 'text/plain', size: 30 });
      await chats.load(S.chat);
      await settle();
      assert.equal($('.msg-attach').querySelectorAll('.attach-file').length, 1, 'what is only kept is not shown as sent');
      await type('and what is next?');
      await act('chat-doc-again');
      assert.match(docs(), /You can send once something is chosen/);
      assert.deepEqual([$('#chat-send').disabled, $('#chat-docs').querySelectorAll('[aria-checked="true"]').length, $('#chat-in').value], [true, 0, 'and what is next?']);
      await choose();
      await act('chat-send', $('#chat-send'));
      if (!want) { assert.deepEqual([h.calls('chats_send').length, $('#chat-in').value], [0, 'and what is next?']); continue; }
      // the files of this message only: what was sent before is in the conversation, and the page does not send it again
      assert.deepEqual(sent().map((f) => [f[0], marks(f)]), want);
      const [before] = [...c.messages.values()];
      assert.deepEqual(before.files.map((f) => f.name), ['talk.pptx.txt', 'talk.pptx slide 1.txt']);
      fake.end(S.chat.cid, 'done');
      await settle();
    }
    S.instance.ctx = 4096;
  });
}

test('a part can be given up for the whole again, as long as that fits', async () => {
  fake.service = { baseUrl: 'https://api.example.com/v1', model: 'gpt-5-mini', keyRef: 'ref-a' };
  await targets.readService();
  await h.open([['q', 'a']], { target: CLOUD });
  await attach('talk.pptx');
  assert.match(docs(), /to api\.example\.com: all of it/);
  await act('chat-doc-choose');
  await act('chat-doc-row', button('chat-doc-row', '[data-n="2"]'));
  chat.onChange({ target: $('#chat-docs [data-doc-by][value="whole"]') });
  await settle();
  assert.match(docs(), /to api\.example\.com: all of it/);
  await h.say('go');
  assert.deepEqual(sent().map((f) => f[0]), ['talk.pptx.txt']);
  // where it does not fit there is no such button
  await h.open([['q', 'a']]);
  await attach('talk.pptx');
  assert.equal($('#chat-docs [data-doc-by][value="whole"]'), null);
});

test('a file with a password is refused in words, and a reading can be stopped', async () => {
  fake.fail.chats_read_office = { code: 'chat_document_password', params: { name: 'a.docx' } };
  await attach('a.docx');
  assert.match($('#chat-attach-area').textContent, /opens only with its password/);
  await act('chat-attach-entry-remove', $('#chat-attach-area [data-action="chat-attach-entry-remove"]'));
  fake.hold.chats_read_office = new Promise(() => {});
  await attach('b.docx');
  await act('chat-attach-entry-remove', $('#chat-attach-area [data-action="chat-attach-entry-remove"]'));
  assert.equal(h.calls('chats_stop_reading')[0].reading, h.calls('chats_read_office').at(-1).reading);
  assert.deepEqual(S.chat.attachments, []);
});

test('a document is summarized in parts: how many is said before, where it is while it reads, and the next question goes on from there', async () => {
  await attach('talk.pptx');
  chat.onChange({ target: $('#chat-docs [data-doc-by][value="sum"]') });
  await settle();
  assert.match(docs(), /in about 2 parts/);
  assert.equal($('#chat-send').disabled, false);
  await act('chat-doc-sum');
  assert.equal(h.calls('chats_send').at(-1).content, 'Please summarize this document.', 'no words are needed');
  assert.deepEqual(sent(), [['talk.pptx.txt', 'text/plain; unit=slide; plinth=kept; read=all', SLIDES.map((s) => s.text).join('\f')]]);
  const run = fake.running.get(S.chat.cid);
  fake.emit('chat://delta', { id: run.request, conversation: S.chat.cid, reply: run.reply, done: false, elapsed_ms: 5, reading: { pass: 1, part: 2, parts: 3, from: 4, to: 6 } });
  await settle();
  assert.match($('.doc-reading').textContent, /Summarizing talk\.pptx\s*part 2 of 3 . slide 4\u20136/);
  assert.equal(S.chat.messages.at(-1).stats?.ttft_ms, undefined, 'the reply has not begun');
  // With several files, the progress names the file of this part and its own pages.
  fake.emit('chat://delta', { id: run.request, conversation: S.chat.cid, reply: run.reply, done: false, elapsed_ms: 5, reading: { pass: 1, part: 3, parts: 5, from: 2, to: 3, file: 'after.pdf.txt', unit: 'page' } });
  await settle();
  assert.match($('.doc-reading').textContent, /Summarizing after\.pdf\s*part 3 of 5 . page 2\u20133/);
  fake.end(S.chat.cid, 'done', { reading_requests: 4, reading_ms: 130_000 });
  await settle();
  assert.match($('.reply-block.last .reply-stats').textContent, /Reading the file: 4 requests, 2 min 10 s$/, 'beside the figures of the reply, not in them');
  assert.equal($('.doc-reading'), null);
  assert.match($('#chat-list').textContent, /talk\.pptx . Summarize in parts/);
  assert.ok($('[data-action="chat-doc-again"]'), 'and it can be chosen from');
});
