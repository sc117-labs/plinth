// The chat composer's attachment rules, without a window (issue #239).
//
// ui/js/attachments.js decides what a file is, how big it may be, and what the chip and the finished message show. It
// has no imports and no DOM, so it is loaded here as a data URL (the way tools/test-vision-state.mjs loads visionstate.js).
// The backend's own limits and lists are read from plinth-engines/src/attachments.rs and compared with the page's copy:
// the two must not drift, because the page refuses before it reads a byte and the backend refuses again for anything
// that gets through.
//
// Run: node --test tools/test-chat-attachments.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const load = async (rel) => import('data:text/javascript;base64,' + Buffer.from(readFileSync(path.join(ui, rel), 'utf8')).toString('base64'));

const A = await load('js/attachments.js');
const I = await load('js/i18n.js');
const zh = JSON.parse(readFileSync(path.join(ui, 'i18n/zh-CN.json'), 'utf8'));
const en = JSON.parse(readFileSync(path.join(ui, 'i18n/en.json'), 'utf8'));
I.setCatalogs({ 'zh-CN': zh, en });
const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]);
const ico = (n) => `<svg class="icon sm" data-icon="${n}"></svg>`;
const h = { t: I.t, ico, esc, size: A.sizeLabel };

const file = (name, type, size) => ({ name, type, size });

// The backend's rules, read from its source so the two copies of a limit are checked against each other.
const rust = readFileSync(path.join(here, '..', '..', '..', 'crates', 'plinth-engines', 'src', 'attachments.rs'), 'utf8');
const rustNum = (name) => {
  const m = rust.match(new RegExp(`pub const ${name}: \\w+ = ([^;]+);`));
  assert.ok(m, `${name} is in attachments.rs`);
  return m[1].split('*').map((x) => Number(x.trim().replace(/_/g, ''))).reduce((a, b) => a * b, 1);
};
const rustList = (name) => {
  const m = rust.match(new RegExp(`pub const ${name}: &\\[&str\\] = &\\[([\\s\\S]*?)\\];`));
  assert.ok(m, `${name} is in attachments.rs`);
  return [...m[1].matchAll(/"([^"]+)"/g)].map((x) => x[1]).sort();
};

test('the page and the backend refuse at the same limits', () => {
  assert.equal(A.ATTACH.image_bytes, rustNum('MAX_IMAGE_BYTES'));
  assert.equal(A.ATTACH.text_bytes, rustNum('MAX_TEXT_FILE_BYTES'));
  // and the same lists decide what a file is
  assert.deepEqual([...A.IMAGE_EXT].sort(), rustList('IMAGE_EXTENSIONS'));
  assert.deepEqual([...A.TEXT_EXT].sort(), rustList('TEXT_EXTENSIONS'));
  assert.deepEqual([...A.TEXT_NAMES].sort(), rustList('TEXT_NAMES'));
  assert.deepEqual([...A.BINARY_EXT].sort(), rustList('BINARY_EXTENSIONS'));
});

test('a file is a picture, text, or not sent in this stage', () => {
  assert.equal(A.kindOf('shot.png', ''), 'image');
  assert.equal(A.kindOf('SHOT.JPEG', 'image/jpeg'), 'image');
  assert.equal(A.kindOf('pasted-image', 'image/png'), 'image', 'a pasted picture has no extension');
  assert.equal(A.kindOf('main.rs', ''), 'text');
  assert.equal(A.kindOf('README.md', ''), 'text');
  assert.equal(A.kindOf('Makefile', ''), 'text');
  assert.equal(A.kindOf('notes', 'text/plain'), 'text');
  assert.deepEqual(['text/plain; plinth=kept', 'Text/Plain;charset=utf-8', 'image/png; x=1'].map((m) => A.kindOf('notes', m)), ['text', 'text', 'image'], 'parameters do not change the type');
  // this stage does not send documents, archives, media or model files
  for (const n of ['scan.pdf', 'report.docx', 'sheet.xlsx', 'song.mp3', 'clip.mp4', 'data.zip', 'model.gguf', 'w.woff2', 'shot.ico']) {
    assert.equal(A.kindOf(n, 'text/plain'), null, `${n} must not ride in as text`);
  }
});

test('an unsupported type is refused in words, before the file is read', () => {
  const p = A.problemOf(file('scan.pdf', 'application/pdf', 1000), { vision: true });
  assert.equal(p.key, 'chat.attach_unsupported');
  assert.equal(p.params.name, 'scan.pdf');
  for (const lang of ['zh-CN', 'en']) {
    I.setLanguage(lang);
    assert.match(I.t(p.key, p.params), /scan\.pdf/, lang);
  }
});

test('a text file over its limit is refused with its size and the limit', () => {
  const doc = A.problemOf(file('huge.txt', 'text/plain', A.ATTACH.text_bytes + 1), { vision: false });
  assert.equal(doc.key, 'chat.attach_too_large');
  assert.equal(doc.params.limit, '32 MB');
  // at the limit itself it is fine
  assert.equal(A.problemOf(file('huge.txt', 'text/plain', A.ATTACH.text_bytes), { vision: false }), null);
  I.setLanguage('zh-CN');
  assert.match(I.t(doc.key, doc.params), /32 MB/);
});

test('a picture over the picture limit is not turned away here: the read job makes a smaller copy (issue #781)', () => {
  // the composer reads the picture and js/imagefit.js decides from its bytes what the copy is, or why there is none
  assert.equal(A.problemOf(file('big.png', 'image/png', A.ATTACH.image_bytes + 1), { vision: true }), null);
  // at the limit itself it was always fine
  assert.equal(A.problemOf(file('big.png', 'image/png', A.ATTACH.image_bytes), { vision: true }), null);
  // and a text-only model still refuses the picture before anything is read
  assert.equal(A.problemOf(file('big.png', 'image/png', A.ATTACH.image_bytes + 1), { vision: false }).key, 'chat.pictures_need_a_vision_model');
});

test('a picture over the processing ceiling is refused before it is read, with one short message', () => {
  // The numbers are pinned here so a report, a test and the composer cannot drift apart.
  assert.equal(A.ATTACH.image_input_bytes, 100_000_000);
  assert.equal(A.ATTACH.image_pixels, 100_000_000);
  const at = A.problemOf(file('huge.png', 'image/png', A.ATTACH.image_input_bytes), { vision: true });
  assert.equal(at, null);
  const over = A.problemOf(file('huge.png', 'image/png', A.ATTACH.image_input_bytes + 1), { vision: true });
  assert.equal(over.key, 'chat.attach_image_huge');
  assert.deepEqual(over.params, { name: 'huge.png', limit: '100 MB' });
  I.setLanguage('en');
  assert.equal(I.t(over.key, over.params), 'huge.png is too large to process here; the limit is 100 MB.');
  I.setLanguage('zh-CN');
  assert.match(I.t(over.key, over.params), /huge\.png/);
  assert.match(I.t(over.key, over.params), /100 MB/);
  // a text-only model still says it needs a vision model before anything about size
  assert.equal(A.problemOf(file('huge.png', 'image/png', A.ATTACH.image_input_bytes + 1), { vision: false }).key, 'chat.pictures_need_a_vision_model');
});

test('a picture on a text-only model is refused with the sentence to switch models', () => {
  const p = A.problemOf(file('shot.png', 'image/png', 1000), { vision: false });
  assert.equal(p.key, 'chat.pictures_need_a_vision_model');
  I.setLanguage('en');
  assert.match(I.t(p.key), /Switch to a vision model/);
  I.setLanguage('zh-CN');
  assert.match(I.t(p.key), /换成看图模型/);
  // a text file needs no eyes
  assert.equal(A.problemOf(file('a.txt', 'text/plain', 10), { vision: false }), null);
  // and on a vision model the picture goes through
  assert.equal(A.problemOf(file('shot.png', 'image/png', 1000), { vision: true }), null);
});

test('a file is taken off the list by its position', () => {
  const list = ['a', 'b', 'c'];
  assert.deepEqual([A.removeAt(list, 1), A.removeAt(list, 99), A.removeAt(undefined, 0)], [['a', 'c'], list, []]);
});

test('a picture is drawn from its one data URL', () => {
  const img = { kind: 'image', name: 'shot.png', size: 12, mime: 'image/png', url: 'data:image/png;base64,AAAA' };
  assert.equal(A.chipHtml(img, 0, h).match(/data:image\/png;base64,AAAA/g).length, 1, 'one copy in the chip');
  assert.equal(A.messageHtml(img, h).match(/data:image\/png;base64,AAAA/g).length, 1, 'one copy in the message');
});

test('the chip shows a thumbnail or the file name and size, and its remove button knows its position', () => {
  const img = { kind: 'image', name: 'shot.png', size: 2048, mime: 'image/png', url: 'data:image/png;base64,AAAA' };
  const chip = A.chipHtml(img, 3, h);
  assert.match(chip, /class="attach-thumb"/);
  assert.match(chip, /data-action="chat-unattach" data-i="3"/);
  assert.match(chip, /2\.0 KB/);
  I.setLanguage('zh-CN');
  assert.match(chip, /移除 shot\.png/);
  const txt = { kind: 'text', name: 'main.rs', size: 12, mime: '', text: 'fn main() {}' };
  const tchip = A.chipHtml(txt, 0, h);
  assert.match(tchip, /data-icon="file"/);
  assert.match(tchip, /main\.rs/);
  assert.doesNotMatch(tchip, /attach-thumb/);
  // the name is escaped, never injected
  const nasty = A.chipHtml({ kind: 'text', name: '<img src=x onerror=1>.txt', size: 1, text: '' }, 0, h);
  assert.doesNotMatch(nasty, /<img src=x/);
  assert.match(nasty, /&lt;img src=x/);
});

test('a picture the composer made smaller says so, and carries the original (issue #781)', () => {
  const shrunk = { kind: 'image', name: 'big.jpg', size: 1_100_000, mime: 'image/jpeg', url: 'data:image/jpeg;base64,AAAA', shrunkFrom: 12_400_000, originalUrl: 'data:image/jpeg;base64,BBBB', useOriginal: false };
  I.setLanguage('en');
  const chip = A.chipHtml(shrunk, 2, h);
  assert.match(chip, /1\.1 MB · shrunk from 12 MB/, 'the note is one short line beside the size');
  assert.match(chip, /data-action="chat-attach-original" data-i="2"/);
  assert.match(chip, />Send original</);
  const orig = A.chipHtml({ ...shrunk, useOriginal: true, size: 12_400_000 }, 2, h);
  assert.match(orig, /12 MB · original/);
  assert.match(orig, />Use shrunk copy</);
  I.setLanguage('zh-CN');
  assert.match(A.chipHtml(shrunk, 2, h), /已从 12 MB 缩小/);
  assert.match(A.chipHtml(shrunk, 2, h), /发送原图/);
  assert.match(A.chipHtml({ ...shrunk, useOriginal: true }, 2, h), /用缩小版/);
  // a picture that was not made smaller has neither the note nor the button
  const plain = A.chipHtml({ kind: 'image', name: 'shot.png', size: 2048, mime: 'image/png', url: 'data:image/png;base64,AAAA' }, 0, h);
  assert.doesNotMatch(plain, /chat-attach-original/);
  assert.doesNotMatch(plain, /shrunk/);
});

test('a size reads the way the rest of the app writes one', () => {
  assert.equal(A.sizeLabel(512), '512 B');
  assert.equal(A.sizeLabel(8192), '8.2 KB');
  assert.equal(A.sizeLabel(1_234_567), '1.2 MB');
  assert.equal(A.sizeLabel(12_000_000), '12 MB');
  assert.equal(A.sizeLabel(2_500_000_000), '2.5 GB');
  assert.equal(A.sizeLabel(undefined), '0 B');
});

test('every sentence the composer can show exists in both languages', () => {
  for (const k of ['chat.attach_a_file', 'chat.attach_remove_named', 'chat.attach_too_large', 'chat.attach_unsupported', 'chat.attach_read_failed', 'chat.attachments', 'chat.drop_to_attach', 'chat.pictures_need_a_vision_model', 'chat.attach_image_huge', 'chat.attach_image_too_large', 'chat.attach_shrunk_note', 'chat.attach_send_original', 'chat.attach_use_shrunk', 'chat.attach_original', 'msg.chat_attachment_size.what', 'msg.chat_attachment_size.why', 'msg.chat_attachment_type.what', 'msg.chat_attachment_type.why', 'msg.chat_vision_required.what', 'msg.chat_vision_required.why', 'msg.chat_image_too_large.what', 'msg.chat_image_too_large.why', 'msg.chat_image_history.what', 'msg.chat_image_history.why']) {
    assert.equal(typeof zh[k], 'string', `zh-CN ${k}`);
    assert.equal(typeof en[k], 'string', `en ${k}`);
  }
});
