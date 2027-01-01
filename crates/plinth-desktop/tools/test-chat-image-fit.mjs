// The composer's side of issue #781: a picture over the picture limit is made smaller here, before anything is sent —
// the real chat page on mini-dom.mjs (the way tools/test-chat-attachment-send.mjs drives it), with the decoder, the
// canvas and the reader stood in for, because a test node has no window. What is pinned:
//   * an over-limit picture is read, planned by js/imagefit.js and drawn to a smaller copy — a transparent one as PNG,
//     never JPEG — and the chip says it was shrunk, with a button that sends the original instead;
//   * an animation is refused in words that say why, and leaves no chip behind — never flattened;
//   * a copy that is still over the limit is tried again with a shorter edge and the next quality;
//   * a picture at or under the limit crosses untouched.
// The rules the plan comes from are pinned in tools/test-image-fit.mjs; the backend's own refusals in
// crates/plinth-engines/src/attachments.rs. Run: node --test tools/test-chat-image-fit.mjs
import assert from 'node:assert/strict';
import { beforeEach, test } from 'node:test';
import { chatPage } from './chat-harness.mjs';
import { REAL_GIF, gif, jpeg, png } from './image-fixtures.mjs';

const h = await chatPage();
const { S, chat, $, settle, act } = h;

/** Reads a stand-in picture: its `bytes` are a promise the test settles with the file's own (latin1) string. */
function imageFile(name, type, size, header) {
  let done;
  const bytes = new Promise((a) => { done = a; });
  bytes.catch(() => {});
  return { f: { name, type, size, bytes }, done: async (text = header) => { done(text); await settle(); } };
}
const latin1 = (buf) => buf.toString('latin1');

// The reader the page uses for a file's bytes, and the two things a node has none of: a decoder and a canvas.
let reads = 0;
globalThis.FileReader = class {
  readAsDataURL(f) {
    reads += 1;
    this.file = f;
    f.bytes.then((text) => { this.result = `data:${f.type};base64,${btoa(text)}`; this.onload?.(); }, (e) => { this.error = e; this.onerror?.(); });
  }
  abort() { this.file.aborted = true; this.onabort?.(); }
};

/** What the decoder says about the picture it was given: the edges the canvas is drawn from. */
let decoded = { w: 0, h: 0 };
globalThis.Image = class {
  set src(v) {
    this._src = v;
    queueMicrotask(() => {
      this.naturalWidth = decoded.w;
      this.naturalHeight = decoded.h;
      if (decoded.w && decoded.h) this.onload?.();
      else this.onerror?.();
    });
  }
};

/** The canvas: what shrinkPicture draws, and the data URL every copy comes out as (one per try, last stays). */
let canvases = [];
let outUrls = [];
const DEFAULT_OUT = 'data:image/jpeg;base64,' + 'B'.repeat(100);
const doc = globalThis.document;
const realCreate = doc.createElement.bind(doc);
doc.createElement = (tag) => {
  const el = realCreate(tag);
  if (tag === 'canvas') {
    el.tries = [];
    el.getContext = () => ({ drawImage() {} });
    el.toDataURL = (mime, quality) => { el.tries.push([mime, quality, el.width, el.height]); return outUrls.length > 1 ? outUrls.shift() : (outUrls[0] ?? DEFAULT_OUT); };
    canvases.push(el);
  }
  return el;
};

const attach = async (one) => {
  const input = $('#chat-file');
  input.files = [one.f];
  chat.onChange({ target: input });
  await settle();
};
const staged = () => S.chat.attachments;
const area = () => $('#chat-attach-area');
const sendButtons = () => area().querySelectorAll('[data-action="chat-attach-original"]');
const sentFiles = () => h.calls('chats_send').map((r) => r.files.map((f) => [f.name, f.mime, atob(f.data)]));

beforeEach(async () => {
  h.fake.reset();
  await h.open([['q', 'a']]);
  decoded = { w: 0, h: 0 };
  canvases = [];
  outUrls = [];
  reads = 0;
});

test('a picture over the limit is drawn smaller, the chip says so, and Send carries the copy', async () => {
  const header = latin1(jpeg(4000, 3000));
  const one = imageFile('photo.jpg', 'image/jpeg', 15_000_000, header);
  decoded = { w: 4000, h: 3000 };
  await attach(one);
  await one.done();
  assert.equal(staged().length, 1);
  const a = staged()[0];
  assert.equal(a.shrunkFrom, 15_000_000, 'the chip knows what the picture was');
  assert.equal(a.originalUrl, `data:image/jpeg;base64,${btoa(header)}`, 'the original stays beside the copy');
  assert.equal(a.mime, 'image/jpeg');
  assert.equal(a.size, 75, 'the copy is what was measured, not what was claimed');
  assert.equal(a.useOriginal, false);
  // the plan: the longest edge scaled by the square root of the byte share, drawn once at the first quality
  assert.equal(canvases.length, 1);
  assert.deepEqual(canvases[0].tries, [['image/jpeg', 0.86, 2921, 2191]]);
  // the chip: one short line of note, and the one control that sends the original
  h.i18n.setLanguage('en');
  assert.match(area().textContent, /75 B · shrunk from 15 MB/);
  assert.equal(sendButtons().length, 1);
  assert.match(sendButtons()[0].textContent, /Send original/);
  // and Send carries the copy, not the original: the wire takes the copy's own base64 payload
  h.type('look');
  await act('chat-send');
  assert.deepEqual(sentFiles(), [[['photo.jpg', 'image/jpeg', atob('B'.repeat(100))]]]);
});

test('the chip sends the original when it is asked to, and the smaller copy again when asked back', async () => {
  const header = latin1(jpeg(4000, 3000));
  const one = imageFile('photo.jpg', 'image/jpeg', 15_000_000, header);
  decoded = { w: 4000, h: 3000 };
  await attach(one);
  await one.done();
  await act('chat-attach-original', sendButtons()[0]);
  const a = staged()[0];
  assert.equal(a.useOriginal, true);
  assert.equal(a.size, 15_000_000);
  assert.equal(a.url, a.originalUrl);
  assert.equal(a.mime, 'image/jpeg');
  h.i18n.setLanguage('en');
  assert.match(area().textContent, /15 MB · original/);
  assert.match(sendButtons()[0].textContent, /Use shrunk copy/);
  h.type('look');
  await act('chat-send');
  assert.deepEqual(sentFiles(), [[['photo.jpg', 'image/jpeg', header]]], 'the original goes as it is — the backend is the one that refuses it');
});

test('an animation over the limit is refused in words that say why and leaves no chip behind', async () => {
  const one = imageFile('spin.gif', 'image/gif', 12_000_000, latin1(REAL_GIF));
  await attach(one);
  await one.done();
  assert.deepEqual(staged(), [], 'nothing was staged: the animation is never made smaller');
  assert.equal(canvases.length, 0, 'and no canvas ever touched it');
  assert.equal(area().querySelector('.attach-chip'), null, 'a refused picture leaves no broken row behind');
  h.i18n.setLanguage('en');
  const alert = area().querySelector('[role="alert"]');
  assert.ok(alert, 'the refusal is shown where a refusal is shown');
  assert.equal(alert.textContent.trim(), "spin.gif is 12 MB, over the 10 MB limit; animations can't be shrunk.");
  assert.equal($('#chat-send').disabled, false, 'nothing is left reading, so Send is free');
  // adding another picture clears the refusal, as it does for an unsupported file
  const good = imageFile('ok.jpg', 'image/jpeg', 1_000, latin1(jpeg(800, 600)));
  decoded = { w: 800, h: 600 };
  await attach(good);
  await good.done();
  assert.equal(area().querySelector('[role="alert"]'), null);
  assert.equal(staged().length, 1);
});

test('a file above the read ceiling is refused before its bytes are read', async () => {
  const one = imageFile('enormous.png', 'image/png', 100_000_001, '');
  await attach(one);
  assert.equal(reads, 0, 'the composer never reads a picture over the ceiling into a data URL');
  assert.deepEqual(staged(), []);
  assert.equal(area().querySelector('.attach-chip'), null);
  h.i18n.setLanguage('en');
  const alert = area().querySelector('[role="alert"]');
  assert.equal(alert.textContent.trim(), 'enormous.png is over the 100 MB processing limit.');
});

test('a picture over the pixel ceiling is refused before any canvas is drawn', async () => {
  // A tiny valid PNG whose IHDR claims 12000 x 9000 = 108 MP (over the 100 MP ceiling).
  const huge = Buffer.from(png({ width: 1, height: 1, colour: 2 }));
  huge.writeUInt32BE(12000, 16);
  huge.writeUInt32BE(9000, 20);
  const one = imageFile('huge.png', 'image/png', 12_000_000, latin1(huge));
  await attach(one);
  await one.done();
  assert.deepEqual(staged(), []);
  assert.equal(canvases.length, 0, 'nothing was drawn for a picture over the pixel ceiling');
  h.i18n.setLanguage('en');
  const alert = area().querySelector('[role="alert"]');
  assert.equal(alert.textContent.trim(), 'huge.png is over the 100 MP processing limit.');
});

test('removing a fitted attachment releases its data URLs', async () => {
  const header = latin1(jpeg(4000, 3000));
  const one = imageFile('photo.jpg', 'image/jpeg', 15_000_000, header);
  decoded = { w: 4000, h: 3000 };
  await attach(one);
  await one.done();
  const a = staged()[0];
  assert.ok(a.url && a.originalUrl, 'the fitted attachment holds both copies while staged');
  await act('chat-unattach', area().querySelector('[data-action="chat-unattach"]'));
  assert.deepEqual(staged(), []);
  assert.equal(a.url, undefined);
  assert.equal(a.originalUrl, undefined);
  assert.equal(a.shrunkUrl, undefined);
});

test('editing a sent shrunk picture sends the copy the user switched to, not the saved hash', async () => {
  const header = latin1(jpeg(4000, 3000));
  const one = imageFile('photo.jpg', 'image/jpeg', 15_000_000, header);
  decoded = { w: 4000, h: 3000 };
  await attach(one);
  await one.done();
  h.type('look');
  await act('chat-send');
  const cid = S.chat.cid;
  h.fake.delta(cid, 'seen');
  h.fake.end(cid);
  h.flush();
  await settle();
  const rows = $('#chat-list').children;
  const edit = rows[rows.length - 2].querySelector('.msg-foot [data-action="chats-edit"]');
  assert.ok(edit, 'the sent user message can be edited');
  await act('chats-edit', edit);
  const toggle = $('#chat-edit-files').querySelector('[data-action="chat-attach-original"]');
  assert.ok(toggle, 'the saved message keeps the copy control while it is still in memory');
  await act('chat-attach-original', toggle);
  const edited = S.chat.editing.attachments[0];
  assert.equal(edited.useOriginal, true);
  assert.equal(edited.hash, undefined, 'the saved-file reference is cleared when switching copies');
  assert.equal(edited.message, undefined, 'the edit sends the chosen bytes, not a reuse of the old hash');
  // Switching to another message and back keeps the pending copy selection (the baseline array is not mutated).
  const again = () => $('#chat-list').children;
  await act('chats-edit', again()[0].querySelector('.msg-foot [data-action="chats-edit"]'));
  await act('chats-edit', again()[again().length - 2].querySelector('.msg-foot [data-action="chats-edit"]'));
  assert.equal(S.chat.editing.attachments[0].useOriginal, true, 'the selection is kept with the unsent edit');
  assert.equal(S.chat.editing.attachments[0].hash, undefined);
  await act('chats-edit-send');
  const [call] = h.calls('chats_edit');
  assert.deepEqual(call.files, [{ name: 'photo.jpg', mime: 'image/jpeg', data: btoa(header) }], 'the original bytes go as a new file');
});

test('a copy that is still too large is tried again with a shorter edge and the next quality', async () => {
  const header = latin1(jpeg(4000, 3000));
  const one = imageFile('big.jpg', 'image/jpeg', 15_000_000, header);
  decoded = { w: 4000, h: 3000 };
  // 13,333,340 base64 characters stand for 10,000,005 bytes: just over the limit
  outUrls = ['data:image/jpeg;base64,' + 'B'.repeat(13_333_340), 'data:image/jpeg;base64,' + 'C'.repeat(132)];
  await attach(one);
  await one.done();
  const a = staged()[0];
  assert.equal(canvases.length, 2, 'the first copy was measured and the plan tried again');
  assert.deepEqual(canvases[0].tries, [['image/jpeg', 0.86, 2921, 2191]]);
  assert.equal(canvases[1].tries[0][1], 0.72, 'the next quality down');
  assert.ok(canvases[1].tries[0][2] < 2921, `the edge was shortened too (${canvases[1].tries[0][2]})`);
  assert.equal(a.size, 99, 'the second copy is under the limit and is what is staged');
  assert.equal(a.shrunkFrom, 15_000_000);
});

test('a transparent picture over the limit comes back as PNG, never as JPEG', async () => {
  const one = imageFile('clear.png', 'image/png', 12_000_000, latin1(png({ width: 640, height: 480, colour: 6 })));
  decoded = { w: 640, h: 480 };
  outUrls = ['data:image/png;base64,' + 'P'.repeat(80)];
  await attach(one);
  await one.done();
  const a = staged()[0];
  assert.equal(a.mime, 'image/png', 'JPEG would put it on an opaque background');
  assert.equal(a.size, 60);
  assert.deepEqual(canvases[0].tries, [['image/png', 0.86, 522, 392]]);
  assert.match(area().textContent, /shrunk from 12 MB/);
});

test('a picture at or under the limit crosses untouched', async () => {
  const header = latin1(jpeg(800, 600));
  const one = imageFile('shot.jpg', 'image/jpeg', 1_000_000, header);
  decoded = { w: 800, h: 600 };
  await attach(one);
  await one.done();
  const a = staged()[0];
  assert.equal(canvases.length, 0, 'no copy was drawn');
  assert.equal(a.shrunkFrom, undefined);
  assert.equal(a.size, 1_000_000);
  assert.equal(a.url, `data:image/jpeg;base64,${btoa(header)}`);
  assert.equal(sendButtons().length, 0);
  assert.doesNotMatch(area().textContent, /shrunk/);
});

test('a picture under the limit but over the pixel ceiling is refused with the same short message', async () => {
  const huge = Buffer.from(png({ width: 1, height: 1, colour: 2 }));
  huge.writeUInt32BE(12000, 16);
  huge.writeUInt32BE(9000, 20);
  const one = imageFile('wide.png', 'image/png', 8_000_000, latin1(huge));
  await attach(one);
  await one.done();
  assert.deepEqual(staged(), []);
  assert.equal(canvases.length, 0);
  h.i18n.setLanguage('en');
  assert.equal(area().querySelector('[role="alert"]').textContent.trim(), 'wide.png is over the 100 MP processing limit.');
});

test('a still GIF under the limit is a picture, and one over it that cannot be read says so', async () => {
  // a one-frame GIF crosses as itself...
  const one = imageFile('still.gif', 'image/gif', 5_000, latin1(gif({ frames: 1 })));
  await attach(one);
  await one.done();
  assert.equal(staged()[0].shrunkFrom, undefined);
  // ...and a picture whose head cannot be read is refused with the words that say so, not guessed at
  const junk = imageFile('odd.png', 'image/png', 12_000_000, latin1(Buffer.from([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16])));
  await attach(junk);
  await junk.done();
  h.i18n.setLanguage('en');
  const alert = area().querySelector('[role="alert"]');
  assert.equal(alert.textContent.trim(), "odd.png is 12 MB, over the 10 MB limit; this picture can't be shrunk.");
});