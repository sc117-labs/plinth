// A PDF in the composer: how it is read, pages without text, and why one cannot be read. The real chat page on mini-dom.mjs with the backend
// of fake-chats.mjs; the PDF itself is a stand-in here. What is chosen of a long one: test-chat-documents.mjs. Real PDFs: proof-pdf.mjs
// (Edge) and proof-pdf-gtk.py (WebKitGTK), and with the page around them proof-chat-pdf.mjs.
import assert from 'node:assert/strict';
import { beforeEach, test } from 'node:test';
import { chatPage, gate } from './chat-harness.mjs';

const h = await chatPage();
const { S, chat, chats, fake, $, settle, act, commands } = h;
const docs = await h.load('screens/chat/docs.js');

/** A PDF with these pages: a text, 'picture' or ''. `at` holds a page back; `fail` is how it cannot be opened. */
let opened = [];
function pdf(name, pages, { at = {}, fail = null, bad = null } = {}) {
  const f = { name, type: 'application/pdf', size: 1000, pages, at, fail, bad };
  return f;
}
docs.reader.open = async (f, { signal }) => {
  const one = { file: f, closed: false, pictures: [] };
  opened.push(one);
  if (f.fail) throw Object.assign(new Error(f.fail), { code: f.fail });
  const wait = async (what) => { await Promise.race([what, new Promise((_, no) => signal.addEventListener('abort', () => no(signal.reason)))]); signal.throwIfAborted(); };
  return {
    pages: f.pages.length, close() { one.closed = true; },
    async page(n) { await wait(f.at[n]?.wait); const p = f.pages[n - 1]; return { text: p === 'picture' ? '' : p, picture: p === 'picture' }; },
    async picture(n) { await wait(f.at[`picture ${n}`]?.wait); if (f.bad === n) throw new Error('no'); one.pictures.push(n); return `data:image/jpeg;base64,${btoa(`page ${n}`)}`; },
  };
};
const attach = async (...files) => { const input = $('#chat-file'); input.files = files; chat.onChange({ target: input }); await settle(); };
const area = () => `${$('#chat-attach-area').textContent} ${$('#chat-docs').textContent}`.replace(/\s+/g, ' ');
const locked = () => $('#chat-send').disabled;
const press = (action) => act(action, view(`[data-action="${action}"]`));
const view = (sel) => $('#chat-docs').querySelector(sel) ?? $('#chat-attach-area').querySelector(sel);
const sent = () => h.calls('chats_send').at(-1)?.files.map((f) => [f.name, f.mime, Buffer.from(f.data, 'base64').toString()]);
const sees = async (vision) => { commands.chat_capabilities = () => ({ model: 'm', vision }); S.instance = { ...S.instance, started_ms: S.instance.started_ms + 1 }; await settle(); chats.changed(); await settle(); };
beforeEach(async () => { opened = []; fake.reset(); S.instance = { ...S.instance, ctx: 4096 }; await h.open([['q', 'a']]); await sees(true); });

test('a PDF is read page by page, says so, and all of its text goes as a text file', async () => {
  const hold = gate();
  h.type('What is in it?');
  await attach(pdf('Lease.pdf', ['Rent is 900.', 'Second page.', ''], { at: { 2: hold } }));
  await new Promise((r) => setTimeout(r, 80));
  assert.match(area(), /Lease\.pdf ?Reading page 2 of 3 ?Cancel/);
  assert.equal(locked(), true);
  hold.open();
  await settle();
  assert.match(area(), /Lease\.pdf ?3 pages · all of it · about \d+ tokens/i);
  assert.equal(locked(), false);
  assert.ok(opened[0].closed, 'its worker is ended');
  await act('chat-send');
  assert.deepEqual(sent(), [['Lease.pdf.txt', 'text/plain', 'Rent is 900.\n\nSecond page.\n\n']]);
});

test('reading can be given up at any page, and nothing of it stays', async () => {
  await attach(pdf('Big.pdf', ['a', 'b', 'c'], { at: { 2: gate() } }));
  await press('chat-attach-entry-remove');
  assert.deepEqual([area().trim(), S.chat.attachments, opened[0].closed, locked()], ['', [], true, false]);
});

test('pages without text are named, and go as pictures only when somebody says so', async () => {
  h.type('Sum it up');
  await attach(pdf('Bills.pdf', ['One', 'Two', 'picture', 'picture', 'picture', '', 'picture']));
  assert.match(area(), /Pages 3–5, 7 are pictures without text/);
  assert.equal(locked(), false, 'the text of the others can go');
  await press('chat-doc-pictures');
  assert.match(area(), /Pages 3–5, 7 are sent as pictures/);
  await act('chat-send');
  assert.deepEqual(sent().map(([name, mime]) => [name, mime]), [['Bills.pdf.txt', 'text/plain'], ...[3, 4, 5, 7].map((n) => [`Bills.pdf page ${n}.jpg`, 'image/jpeg'])]);
  assert.equal(sent()[1][2], 'page 3');
});

test('the card names the pictures that are still there, and offers them again when none is', async () => {
  h.type('Sum it up');
  await attach(pdf('Bills.pdf', ['One', 'picture', 'picture', 'picture']));
  await press('chat-doc-pictures');
  const drop = (name) => act('chat-unattach', { dataset: { i: String(S.chat.attachments.findIndex((a) => a.name === name)) } });
  await drop('Bills.pdf page 3.jpg');
  assert.match(area(), /Pages 2, 4 are sent as pictures/);
  await drop('Bills.pdf page 2.jpg');
  assert.match(area(), /Page 4 is sent as a picture/);
  await drop('Bills.pdf page 4.jpg');
  assert.match(area(), /Pages 2–4 are pictures without text ?Send as pictures/);
  await press('chat-doc-pictures');
  assert.match(area(), /Pages 2–4 are sent as pictures/);
});

test('a PDF is cut and prepared while it is read, in steps, and not at the first question', async () => {
  await attach(pdf('Long.pdf', ['Rent is due on the first day. '.repeat(300), 'Pets are not allowed.']));
  const { doc } = S.chat.attachments[0];
  assert.ok(doc.passages?.length > 2);
  assert.equal(doc.passages.at(-1).piece.n, 2);
});

test('a scan without any text waits: as pictures, or with another model', async () => {
  h.type('Read it');
  await attach(pdf('Scan.pdf', ['picture', 'picture']));
  assert.match(area(), /2 pages, all of them pictures without text/);
  assert.equal(locked(), true);
  assert.equal(await chat.send('Read it'), false);
  await sees(false);
  assert.match(area(), /without text\. ?This model cannot see pictures\. ?Choose a model/);
  assert.equal(view('[data-action="chat-doc-pictures"]'), null);
  await sees(true);
  await press('chat-doc-pictures');
  assert.deepEqual([S.chat.attachments.map((a) => a.name), locked()], [['Scan.pdf page 1.jpg', 'Scan.pdf page 2.jpg'], false], 'the file without words is not sent beside them');
});

test('making pictures can be stopped, or fail, and then none is added', async () => {
  await attach(pdf('Scan.pdf', ['picture', 'picture'], { at: { 'picture 2': gate() } }));
  void press('chat-doc-pictures');
  await settle();
  assert.match(area(), /Turning pages into pictures: 2 of 2/);
  await press('chat-doc-stop');
  assert.deepEqual([S.chat.attachments.length, /all of them pictures/.test(area()), locked()], [1, true, true]);
  await press('chat-unattach');
  await attach(pdf('Half.pdf', ['words', 'picture'], { bad: 2 }));
  await press('chat-doc-pictures');
  assert.match(area(), /That did not work\. Try again/);
  assert.equal(S.chat.attachments.length, 1);
});

test('of a long one pages are chosen, and those that are pictures cannot be', async () => {
  h.type('What about rent?');
  await attach(pdf('Manual.pdf', ['rent '.repeat(700), 'picture', 'other '.repeat(3000)]));
  assert.match(area(), /Page 2 is a picture without text/, 'it is said there as well');
  chat.onChange({ target: Object.assign($('#chat-docs').querySelector('[data-doc-by]'), { value: 'pick' }) });
  await settle();
  const rows = $('#chat-docs').querySelectorAll('[data-action="chat-doc-row"]');
  assert.match(rows[1].textContent, /page 2 ?A picture, no text/);
  assert.equal(rows[1].disabled || rows[1].hasAttribute?.('disabled'), true);
  await act('chat-doc-row', rows[0]);
  await act('chat-send');
  assert.deepEqual(sent().map(([name, mime]) => [name, mime]), [['Manual.pdf.txt', 'text/plain; unit=page; plinth=kept'], ['Manual.pdf page 1.txt', 'text/plain']]);
});

test('why one cannot be read is said', async () => {
  for (const [what, words] of [[{ fail: 'password' }, /No\.pdf has a password and cannot be read/], [{ fail: 'damaged' }, /No\.pdf is damaged or not really a PDF/], [{ fail: 'failed' }, /No\.pdf/]]) {
    await attach(pdf('No.pdf', [], what));
    assert.match(area(), words);
    assert.equal(locked(), true);
    await press('chat-attach-entry-remove');
  }
  await attach(pdf('Empty.pdf', ['', '']));
  assert.match(area(), /Empty\.pdf/, 'only empty pages');
  await press('chat-attach-entry-remove');
  assert.equal(locked(), false);
});
