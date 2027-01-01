// The picture-fitting rules of ui/js/imagefit.js, without a window (issue #781).
//
// A picture over the chat's picture limit gets a smaller copy before it is sent, and imagefit.js is the part that
// decides: what the picture's own bytes say about it (a head, not a name), whether a copy is possible at all, and what
// the copy should be. imagefit.js has no imports and no DOM, so it is loaded here as a data URL (the way
// tools/test-chat-attachments.mjs loads attachments.js) and pinned against picture bytes this file builds — a real
// 2-frame GIF and a real 1x1 transparent PNG from the backend's own tests, and crafted heads with valid chunk CRCs for
// the shapes a browser would accept but a test should not have to download.
//
// Two rules the task of issue #781 names, pinned here and nowhere else can break them silently:
//   * an animation is never made smaller — a canvas holds one frame, so a copy would be a still of a moving picture;
//   * a picture that may be transparent comes back as PNG, never JPEG, which would put it on an opaque background.
//
// Run: node --test tools/test-image-fit.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const load = async (rel) => import('data:text/javascript;base64,' + Buffer.from(readFileSync(path.join(ui, rel), 'utf8')).toString('base64'));

const F = await load('js/imagefit.js');
const I = await load('js/i18n.js');
const zh = JSON.parse(readFileSync(path.join(ui, 'i18n/zh-CN.json'), 'utf8'));
const en = JSON.parse(readFileSync(path.join(ui, 'i18n/en.json'), 'utf8'));
I.setCatalogs({ 'zh-CN': zh, en });

const LIMIT = 10_000_000; // the picture limit both the page and the backend apply

// The picture bytes come from tools/image-fixtures.mjs, shared with the composer test.
import { REAL_GIF, REAL_PNG, bmp, gif, jpeg, png, webp } from './image-fixtures.mjs';

// ---------- inspect ----------

test('a picture\'s own bytes say what it is, whatever its name says', () => {
  const p = F.inspect(png({ width: 800, height: 600, colour: 6 }));
  assert.equal(p.format, 'png');
  assert.deepEqual({ w: p.width, h: p.height }, { w: 800, h: 600 }, 'PNG stores its edges big-endian');
  assert.equal(p.alpha, true, 'colour type 6 always carries a channel');
  assert.equal(p.animated, false);
  assert.equal(p.frames, 1);
  assert.equal(F.inspect(REAL_PNG).alpha, true, 'the real 1x1 transparent PNG');
  assert.equal(F.inspect(REAL_PNG).animated, false);
  assert.equal(F.inspect(jpeg(4000, 3000)).format, 'jpeg');
  assert.deepEqual({ w: F.inspect(jpeg(4000, 3000)).width, h: F.inspect(jpeg(4000, 3000)).height }, { w: 4000, h: 3000 });
  assert.equal(F.inspect(jpeg(10, 10)).alpha, false, 'a JPEG has no alpha channel');
});

test('alpha is read from the shape that carries it, and only from that', () => {
  assert.equal(F.inspect(png({ colour: 4 })).alpha, true, 'grey + alpha');
  assert.equal(F.inspect(png({ colour: 6 })).alpha, true, 'truecolour + alpha');
  assert.equal(F.inspect(png({ colour: 2 })).alpha, false, 'truecolour without tRNS is opaque');
  assert.equal(F.inspect(png({ colour: 2, trns: true })).alpha, true, 'a tRNS chunk says otherwise');
  assert.equal(F.inspect(png({ colour: 0, trns: true })).alpha, true, 'a grey PNG with tRNS');
  assert.equal(F.inspect(png({ colour: 3, trns: true })).alpha, true, 'a palette PNG with tRNS');
  assert.equal(F.inspect(png({ colour: 3 })).alpha, false);
  assert.equal(F.inspect(bmp(32)).alpha, true, 'a 32-bit BMP may carry alpha');
  assert.equal(F.inspect(bmp(24)).alpha, false);
});

test('an animation is an animation however few frames it holds', () => {
  const apng = F.inspect(png({ actl: true }));
  assert.equal(apng.animated, true, 'an acTL chunk makes it an APNG');
  const g = F.inspect(REAL_GIF);
  assert.equal(g.format, 'gif');
  assert.equal(g.animated, true);
  assert.ok(g.frames >= 2, `the real 2-frame GIF counts its frames (${g.frames})`);
  assert.equal(F.inspect(gif({ frames: 2 })).animated, true, 'two descriptors are an animation');
  assert.equal(F.inspect(gif({ frames: 1 })).animated, false);
  assert.equal(F.inspect(gif({ frames: 1 })).frames, 1);
  const w = F.inspect(webp({ vp8x: { flags: 0x02, width: 100, height: 50 } }));
  assert.equal(w.animated, true, 'the VP8X animation flag');
  assert.deepEqual({ w: w.width, h: w.height }, { w: 100, h: 50 });
  // a GIF whose frames carry a local colour table: the walk reads the table's announcement in the descriptor's own
  // packed byte, so the frames are still counted — an animation with a palette is still an animation
  const pal = F.inspect(gif({ frames: 2, lct: true }));
  assert.equal(pal.animated, true, 'a local colour table does not hide the frames');
  assert.equal(pal.frames, 2);
  assert.equal(F.inspect(gif({ frames: 2, lct: true, transparent: true })).alpha, true);
});

test('a GIF walk that does not reach the trailer counts no frames, and a GIF it cannot follow is nothing', () => {
  const cut = F.inspect(gif({ frames: 2, trailer: false }));
  assert.equal(cut.animated, false);
  assert.equal(cut.frames, 0, 'an unfinished count is no count: a still is never assumed');
  assert.equal(F.inspect(Buffer.from('GIF89a\x00\x00\x00')), null);
  const broken = gif({ frames: 1 });
  broken[13] = 0x00; // not a descriptor, an extension, the trailer, or anything the walk knows
  assert.equal(F.inspect(broken), null, 'a GIF this cannot follow is nothing, not a still');
  assert.equal(F.inspect(Buffer.from('GIF')), null, 'too short to be one');
});

test('WebP states alpha and animation in its own flags, and lossless in its own bits', () => {
  const both = F.inspect(webp({ vp8x: { flags: 0x10 | 0x02, width: 640, height: 480 } }));
  assert.equal(both.alpha, true, 'the VP8X alpha flag is 0x10');
  assert.equal(both.animated, true, 'the VP8X animation flag is 0x02');
  const l = F.inspect(webp({ vp8l: { width: 12, height: 34, alpha: true } }));
  assert.equal(l.alpha, true, 'the lossless alpha bit is bit 28 of the 32 bits after the signature');
  assert.deepEqual({ w: l.width, h: l.height }, { w: 12, h: 34 });
  assert.equal(F.inspect(webp({ vp8l: { width: 12, height: 34, alpha: false } })).alpha, false);
  const lossy = F.inspect(webp({ lossy: true }));
  assert.equal(lossy.format, 'webp');
  assert.equal(lossy.width, 0, 'a plain lossy WebP states no edges this reads without decoding it');
  assert.equal(F.inspect(Buffer.concat([Buffer.from('RIFFxxxxWEBP'), Buffer.from('NOPE')])), null, 'a container without a frame this knows is nothing');
  // a crafted chunk length near 2^32 used to wrap signed to -8 and loop forever; it must end as unreadable
  const hang = Buffer.alloc(20);
  hang.write('RIFF', 0, 'ascii');
  hang.writeUInt32LE(12, 4);
  hang.write('WEBP', 8, 'ascii');
  hang.write('VP8X', 12, 'ascii');
  hang.writeUInt32LE(0xfffffff8, 16);
  assert.equal(F.inspect(hang), null, 'a chunk length past the input is refused, never walked');
  // a chunk that claims to run past the file is refused too
  assert.equal(F.inspect(webp({ vp8x: { flags: 0, width: 10, height: 10 } }).subarray(0, 24)), null);
});

test('bytes that are not the head of a picture are nothing', () => {
  assert.equal(F.inspect(Buffer.from([0x00, 0x01, 0x02, 0x03])), null);
  assert.equal(F.inspect(Buffer.from('not an image at all, whatever the name says')), null);
  assert.equal(F.inspect(new Uint8Array(0)), null);
  assert.equal(F.inspect(undefined), null);
  const truncated = png({ width: 300, height: 200 }).subarray(0, 24); // stops inside the IHDR walk
  assert.equal(F.inspect(truncated).width, 300, 'the edges it did read are still the edges');
  assert.equal(F.inspect(truncated).frames, 0, 'but a walk that stopped says nothing about frames');
});

test('every container walker stops on crafted tiny headers and always moves forward', () => {
  // PNG: a chunk whose length is 0xffffffff ends the walk without looping; the head is still read.
  const p = Buffer.from(png({ width: 1, height: 1, colour: 2 }));
  p.writeUInt32BE(0xffffffff, 33); // the IDAT chunk's length
  const pi = F.inspect(p);
  assert.equal(pi.width, 1);
  assert.equal(pi.frames, 0, 'an unfinished PNG walk assumes no frame count');
  // JPEG: zero-length segments and stray bytes still advance to the end.
  assert.equal(F.inspect(Buffer.from([0xff, 0xd8, 0xff, 0xe0, 0x00, 0x00, 0xff, 0xe0, 0x00, 0x00])), null);
  // GIF: a sub-block claiming 255 bytes in a tiny file stops the walk and assumes no frames.
  const tinyGif = Buffer.from([0x47, 0x49, 0x46, 0x38, 0x39, 0x61, 1, 0, 1, 0, 0, 0, 0, 0x21, 0xf9, 0xff, 0xff]);
  const gi = F.inspect(tinyGif);
  assert.equal(gi.frames, 0, 'a GIF whose sub-block overruns is not counted as a still');
  // WebP: the huge length test above (0xfffffff8): the payload end is checked before the step.
  const hang = Buffer.alloc(20);
  hang.write('RIFF', 0, 'ascii'); hang.writeUInt32LE(12, 4); hang.write('WEBP', 8, 'ascii');
  hang.write('VP8X', 12, 'ascii'); hang.writeUInt32LE(0xfffffff8, 16);
  assert.equal(F.inspect(hang), null);
  // A zero-sized chunk advances by its 8-byte header rather than standing still.
  const empty = Buffer.alloc(20);
  empty.write('RIFF', 0, 'ascii'); empty.writeUInt32LE(12, 4); empty.write('WEBP', 8, 'ascii');
  empty.write('NOPE', 12, 'ascii'); empty.writeUInt32LE(0, 16);
  assert.equal(F.inspect(empty), null);
});

// ---------- fitPlan ----------

test('a picture over the pixel ceiling is refused from its head or its decoded edges', () => {
  const head = Buffer.from(png({ width: 1, height: 1, colour: 2 }));
  head.writeUInt32BE(12000, 16);
  head.writeUInt32BE(9000, 20);
  const big = F.inspect(head);
  assert.equal(big.width * big.height, 108_000_000);
  assert.equal(F.withinPixels(big, 0, 0, 100_000_000), false, '108 MP is over the 100 MP ceiling');
  assert.equal(F.withinPixels(F.inspect(jpeg(8000, 6000)), 0, 0, 100_000_000), true, '48 MP is inside it');
  // a lossy WebP head states no edges, so the decoded edges are what the composer checks
  assert.equal(F.withinPixels(F.inspect(webp({ lossy: true })), 12000, 9000, 100_000_000), false);
  assert.equal(F.withinPixels(null, 10000, 10000, 100_000_000), true);
  assert.equal(F.withinPixels(null, 0, 0, 100_000_000), true, 'unknown edges are left to the next check');
});

test('a picture over the limit is planned smaller, by the share of bytes it is over', () => {
  const plan = F.fitPlan(F.inspect(jpeg(4000, 3000)), 15_000_000, LIMIT);
  assert.ok(plan.ok, JSON.stringify(plan));
  assert.equal(plan.mime, 'image/jpeg');
  assert.ok(plan.edge < 4000 && plan.edge > 320, `the edge lands between the floor and the original (${plan.edge})`);
  assert.equal(plan.edge, Math.floor(4000 * Math.sqrt((LIMIT * F.MARGIN) / 15_000_000)), 'the longest edge scales by the square root of the byte share');
  assert.equal(plan.quality, F.QUALITY[0], 'the first copy is tried at the best quality');
  // a picture at or under the limit needs no copy
  assert.deepEqual(F.fitPlan(F.inspect(jpeg(800, 600)), LIMIT, LIMIT), { ok: false, why: 'fits' });
  assert.deepEqual(F.fitPlan(F.inspect(jpeg(800, 600)), 1, LIMIT), { ok: false, why: 'fits' });
});

test('a picture that may be transparent comes back as PNG, never as JPEG', () => {
  const plan = F.fitPlan(F.inspect(png({ width: 640, height: 480, colour: 6 })), 12_000_000, LIMIT);
  assert.ok(plan.ok, JSON.stringify(plan));
  assert.equal(plan.mime, 'image/png', 'JPEG would put a transparent picture on an opaque background');
  assert.ok(plan.edge < 640);
  // and the same picture without alpha is a JPEG
  const opaque = F.fitPlan(F.inspect(jpeg(640, 480)), 12_000_000, LIMIT);
  assert.ok(opaque.ok);
  assert.equal(opaque.mime, 'image/jpeg');
});

test('an animation is never made smaller, whatever its size', () => {
  // the real 2-frame GIF, and a crafted one, over and under the limit alike
  for (const size of [LIMIT + 1, 12_000_000, 66]) {
    assert.deepEqual(F.fitPlan(F.inspect(REAL_GIF), size, LIMIT), { ok: false, why: 'animation' }, `size ${size}`);
    assert.deepEqual(F.fitPlan(F.inspect(gif({ frames: 2 })), size, LIMIT), { ok: false, why: 'animation' });
  }
  assert.deepEqual(F.fitPlan(F.inspect(png({ actl: true })), 12_000_000, LIMIT), { ok: false, why: 'animation' }, 'an APNG is an animation too');
  assert.deepEqual(F.fitPlan(F.inspect(webp({ vp8x: { flags: 0x02, width: 10, height: 10 } })), 12_000_000, LIMIT), { ok: false, why: 'animation' });
});

test('a head that could not be read, or a picture too small to shrink, says why there is no copy', () => {
  assert.deepEqual(F.fitPlan(null, 12_000_000, LIMIT), { ok: false, why: 'unknown' });
  // a GIF whose walk stopped: no frames counted, so nothing can be promised about it
  assert.deepEqual(F.fitPlan(F.inspect(gif({ frames: 1, trailer: false })), 12_000_000, LIMIT), { ok: false, why: 'unknown' });
  // edges at or below the shortest readable copy: shrinking cannot help, its bytes are its detail
  assert.deepEqual(F.fitPlan(F.inspect(jpeg(320, 200)), 12_000_000, LIMIT), { ok: false, why: 'small' });
  assert.deepEqual(F.fitPlan(F.inspect(jpeg(F.MIN_EDGE, F.MIN_EDGE)), 12_000_000, LIMIT), { ok: false, why: 'small' });
  // a picture whose edges are known but over the floor is planned even when the share is huge
  const plan = F.fitPlan(F.inspect(jpeg(1000, 1000)), 500_000_000, LIMIT);
  assert.ok(plan.ok);
  assert.ok(plan.edge >= F.MIN_EDGE);
});

// ---------- nextPlan ----------

test('the next try is a shorter edge and the next quality, and gives up when there is nothing left', () => {
  const plan = { ok: true, mime: 'image/jpeg', edge: 2000, quality: F.QUALITY[0] };
  const next = F.nextPlan(plan, 12_000_000, LIMIT);
  assert.ok(next.ok);
  assert.ok(next.edge < 2000 && next.edge >= F.MIN_EDGE);
  assert.equal(next.quality, F.QUALITY[1], 'the next quality down');
  assert.equal(next.mime, 'image/jpeg', 'the format the first plan chose stays');
  // a copy already under the aim is done
  assert.equal(F.nextPlan(plan, LIMIT * F.MARGIN, LIMIT), null);
  assert.equal(F.nextPlan(plan, 0, LIMIT), null);
  // the shortest edge at the last quality is the end: below that there is nothing left to give
  assert.equal(F.nextPlan({ ...plan, edge: F.MIN_EDGE, quality: F.QUALITY.at(-1) }, 12_000_000, LIMIT), null);
  assert.equal(F.nextPlan({ ...plan, edge: 400, quality: F.QUALITY.at(-1) }, 12_000_000, LIMIT), null);
  assert.equal(F.nextPlan(null, 12_000_000, LIMIT), null);
  assert.equal(F.nextPlan({ ok: false, why: 'animation' }, 12_000_000, LIMIT), null);
  // the edge never grows
  let p = { ok: true, mime: 'image/png', edge: 700, quality: F.QUALITY[0] };
  for (let i = 0; i < 20 && p; i += 1) {
    const q = F.nextPlan(p, 12_000_000, LIMIT);
    if (!q) break;
    assert.ok(q.edge < p.edge, `the edge shrinks every try (${p.edge} -> ${q.edge})`);
    p = q;
  }
});

// ---------- encodedBytes ----------

test('a data URL is measured the way the backend measures what the page sends', () => {
  assert.equal(F.encodedBytes('data:image/png;base64,AAAA'), 3);
  assert.equal(F.encodedBytes('data:image/webp;base64,QQ=='), 1, 'padding is not a byte');
  assert.equal(F.encodedBytes('data:image/png;base64,QUJD'), 3);
  assert.equal(F.encodedBytes('data:image/png;base64,QQB='), 2, 'one padding character is one byte less');
  assert.equal(F.encodedBytes('data:image/png;base64,'), null, 'an empty payload is not a picture');
  assert.equal(F.encodedBytes('data:,AAAA'), null, 'without base64 there is nothing to measure');
  assert.equal(F.encodedBytes('data:;base64,AAAA'), null, 'a picture has a media type');
  assert.equal(F.encodedBytes('https://example.com/a.png'), null);
  assert.equal(F.encodedBytes(null), null);
  // and it agrees with the byte count the head walk implies: a real picture measures its own file size
  assert.equal(F.encodedBytes(`data:image/gif;base64,${REAL_GIF.toString('base64')}`), REAL_GIF.length);
  assert.equal(F.encodedBytes(`data:image/png;base64,${REAL_PNG.toString('base64')}`), REAL_PNG.length);
});

// ---------- the words ----------

test('the refusal of a picture that could not be made smaller exists in both languages and says why', () => {
  const problem = F.unfitProblem('animation', { name: 'spin.gif', size: '12 MB', limit: '10 MB' });
  assert.equal(problem.key, 'chat.attach_image_too_large');
  assert.deepEqual(problem.params, { name: 'spin.gif', size: '12 MB', limit: '10 MB', why: 'animation' });
  I.setLanguage('en');
  assert.equal(I.t(problem.key, problem.params), "spin.gif is 12 MB, over the 10 MB limit; animations can't be shrunk.");
  assert.match(I.t(problem.key, problem.params), /spin\.gif/);
  const other = F.unfitProblem('small', { name: 'a.png', size: '12 MB', limit: '10 MB' });
  assert.equal(I.t(other.key, other.params), "a.png is 12 MB, over the 10 MB limit; this picture can't be shrunk.");
  I.setLanguage('zh-CN');
  assert.equal(I.t(problem.key, problem.params), 'spin.gif 12 MB，超过单张 10 MB 上限，动图不能缩小');
  assert.equal(I.t(other.key, other.params), 'a.png 12 MB，超过单张 10 MB 上限，这张图片不能缩小');
  // the composer's own words for a picture it did make smaller, in both languages
  for (const k of ['chat.attach_shrunk_note', 'chat.attach_send_original', 'chat.attach_use_shrunk', 'chat.attach_original']) {
    assert.equal(typeof zh[k], 'string', `zh-CN ${k}`);
    assert.equal(typeof en[k], 'string', `en ${k}`);
  }
  I.setLanguage('en');
  assert.equal(I.t('chat.attach_shrunk_note', { from: '12 MB' }), 'shrunk from 12 MB');
  assert.equal(I.t('chat.attach_send_original'), 'Send original');
  I.setLanguage('zh-CN');
  assert.equal(I.t('chat.attach_shrunk_note', { from: '12 MB' }), '已从 12 MB 缩小');
  assert.equal(I.t('chat.attach_send_original'), '发送原图');
});

test('the two backend picture refusals are distinct and actionable in both languages', () => {
  const one = { code: 'chat_image_too_large', params: { name: 'photo.png', size: 12_000_000, limit: 10_000_000 } };
  const history = { code: 'chat_image_history', params: { size: 70_000_000, limit: 64 << 20, pictures: 5, bytes: 65_000_000 } };
  for (const [lang, smaller, conversation] of [['en', /smaller/i, /new chat/i], ['zh-CN', /更小/, /新开对话/]]) {
    I.setLanguage(lang);
    const a = I.msgText(one), b = I.msgText(history);
    assert.notEqual(a, b, `${lang}: the two refusals are different sentences`);
    assert.match(a, /photo\.png/);
    assert.match(a, /10 MB/);
    assert.match(a, smaller);
    assert.doesNotMatch(a, /64 MB/);
    assert.match(b, /64 MB/, `${lang}: the gateway limit is shown as its own 64 MiB number`);
    assert.match(b, /65 MB/);
    assert.match(b, /5/, `${lang}: the number of pictures is named`);
    assert.match(b, conversation);
    assert.doesNotMatch(b, /photo\.png/);
  }
  I.setLanguage('en');
});