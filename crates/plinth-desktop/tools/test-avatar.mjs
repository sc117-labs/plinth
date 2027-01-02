// 117 pixel avatar checks: sheet geometry from the committed json/png, same-palette mouth frames,
// pure state->pixels timelines, integer device-pixel scaling at 100/125/150/200%, and the
// reduced-motion / hidden-page rules. Run: node --test tools/test-avatar.mjs
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { inflateSync } from 'node:zlib';
import {
  CELL_W, CELL_H, BASELINE, COLS, ROWS, FRAMES, DERIVED_FRAMES, MOUTH_PALETTE, hasFrame, resolveFrame,
  AVATAR_MODES, LONG_IDLE_MS, TIMING, SPEAK_LEVEL, STATIC_FRAMES, avatarPose, idleFrame, blinkFrame, fitScale, layoutCanvas,
  snapCssOffset, avatarLoopActive, TRANSIENT_MS, toolAvatarMode, liveAvatarBaseMode, liveAvatarInput,
  ART_LEFT, ART_TOP, ART_W, ART_H, PLATFORM, RIPPLE, rippleShape, rippleFrameIndex, platformPixels, ripplePixels,
  PLATFORM_PIXELS, RIPPLE_FRAME_PIXELS, swayCurlPixels, rgba,
} from '../ui/js/avatar/index.js';

const here = path.dirname(fileURLToPath(import.meta.url));
const desktop = path.join(here, '..');
const ui = path.join(desktop, 'ui');
const assets = path.join(ui, 'assets/pixel-avatar');
const png = readFileSync(path.join(assets, '117-sprite.png'));
const meta = JSON.parse(readFileSync(path.join(assets, '117-sprite.json'), 'utf8'));

/** Minimal 8-bit RGBA non-interlaced PNG decoder, enough to assert pixels without dependencies. */
function decodePng(buf) {
  assert.deepEqual([...buf.subarray(0, 8)], [137, 80, 78, 71, 13, 10, 26, 10], 'PNG signature');
  let pos = 8, width = 0, height = 0, bitDepth = 0, colorType = 0, interlace = 0;
  const idat = [];
  while (pos < buf.length) {
    const len = buf.readUInt32BE(pos);
    const type = buf.toString('ascii', pos + 4, pos + 8);
    const body = buf.subarray(pos + 8, pos + 8 + len);
    if (type === 'IHDR') {
      width = body.readUInt32BE(0); height = body.readUInt32BE(4); bitDepth = body[8]; colorType = body[9]; interlace = body[12];
    } else if (type === 'IDAT') idat.push(body);
    else if (type === 'IEND') break;
    pos += 12 + len;
  }
  assert.equal(bitDepth, 8, '8-bit PNG');
  assert.equal(colorType, 6, 'RGBA PNG');
  assert.equal(interlace, 0, 'non-interlaced PNG');
  const raw = inflateSync(Buffer.concat(idat));
  const bpp = 4, stride = width * bpp;
  const out = Buffer.alloc(height * stride);
  let rp = 0;
  for (let y = 0; y < height; y += 1) {
    const filter = raw[rp++];
    const row = raw.subarray(rp, rp + stride); rp += stride;
    const prev = y ? out.subarray((y - 1) * stride, y * stride) : null;
    const cur = out.subarray(y * stride, (y + 1) * stride);
    for (let x = 0; x < stride; x += 1) {
      const a = x >= bpp ? cur[x - bpp] : 0;
      const b = prev ? prev[x] : 0;
      const c = prev && x >= bpp ? prev[x - bpp] : 0;
      let v = row[x];
      if (filter === 1) v += a;
      else if (filter === 2) v += b;
      else if (filter === 3) v += (a + b) >> 1;
      else if (filter === 4) {
        const p = a + b - c, pa = Math.abs(p - a), pb = Math.abs(p - b), pc = Math.abs(p - c);
        v += pa <= pb && pa <= pc ? a : pb <= pc ? b : c;
      } else assert.equal(filter, 0, `unsupported filter ${filter}`);
      cur[x] = v & 0xff;
    }
  }
  const pixel = (x, y) => {
    const i = y * stride + x * bpp;
    return [out[i], out[i + 1], out[i + 2], out[i + 3]];
  };
  return { width, height, pixel };
}

const sheet = decodePng(png);
const cellPixel = (name, x, y) => {
  const [col, row] = FRAMES[name];
  return sheet.pixel(col * CELL_W + x, row * CELL_H + y);
};
const rgbaEqual = (a, b) => a.length === b.length && a.every((v, i) => v === b[i]);

test('assets: only the 1x sheet, its json and the art notice are committed', () => {
  assert.deepEqual(readdirSync(assets).sort(), ['117-sprite.json', '117-sprite.png', 'NOTICE.md']);
  assert.equal(sheet.width, 576);
  assert.equal(sheet.height, 440);
  assert.deepEqual(meta.cell, [72, 88]);
  assert.equal(meta.baseline, 86);
  assert.equal(meta.cols, 8);
  assert.equal(meta.rows, 5);
  assert.equal(Object.keys(meta.frames).length, 40);
  assert.deepEqual(FRAMES, meta.frames, 'sheet.js frames match 117-sprite.json');
  assert.equal(CELL_W, meta.cell[0]); assert.equal(CELL_H, meta.cell[1]); assert.equal(BASELINE, meta.baseline);
  assert.equal(COLS, meta.cols); assert.equal(ROWS, meta.rows);
  for (const [name, [c, r]] of Object.entries(FRAMES)) {
    assert.ok(c >= 0 && c < COLS && r >= 0 && r < ROWS, `${name} inside the grid`);
  }
  const notice = readFileSync(path.join(assets, 'NOTICE.md'), 'utf8');
  assert.match(notice, /SC117/);
  assert.match(notice, /Plinth only/);
  assert.match(notice, /not\s+covered by the repository's Apache-2\.0 license/i);
  const rootNotice = readFileSync(path.join(desktop, '..', '..', 'NOTICE'), 'utf8');
  assert.match(rootNotice, /117-sprite\.png/);
  assert.match(rootNotice, /belongs to SC117 and is for use in Plinth only/);
  assert.match(rootNotice, /not covered by the Apache License/i);
});

test('every behaviour frame exists in the sheet and mouth frames are small same-palette derivations', () => {
  const required = [
    'idle', 'blink', 'lookL', 'lookR', 'lookUp', 'wave1', 'wave2', 'wave3', 'wave4',
    'chip1', 'chip2', 'chip3', 'chip4', 'think', 'write', 'thumb', 'heart', 'startle', 'drag4',
    'sleep1', 'sleep2', 'sleep3', 'sleep4', 'bow', 'jump1', 'jump2', 'jump3', 'jump4',
    'drag1', 'drag2', 'drag3',
  ];
  for (const name of required) assert.ok(hasFrame(name), name);
  const palette = new Set();
  for (let y = 0; y < sheet.height; y += 1) for (let x = 0; x < sheet.width; x += 1) palette.add(sheet.pixel(x, y).join(','));
  for (const name of ['talk1', 'talk2']) {
    const resolved = resolveFrame(name);
    assert.deepEqual(resolved.base, FRAMES.idle, `${name} is derived from the idle cell`);
    assert.ok(resolved.overlay.length <= 12, `${name} changes a handful of pixels (${resolved.overlay.length})`);
    const seen = new Set();
    for (const p of resolved.overlay) {
      assert.ok(!seen.has(`${p.x},${p.y}`), `${name} has one change per pixel`);
      seen.add(`${p.x},${p.y}`);
      assert.ok(p.x >= 30 && p.x <= 38 && p.y >= 46 && p.y <= 52, `${name} only touches the mouth (${p.x},${p.y})`);
      assert.ok(palette.has(p.rgba.join(',')) || rgbaEqual(p.rgba, MOUTH_PALETTE.pink), `${name} colour ${p.rgba} is in the sheet palette or the approved pink`);
      assert.ok(!rgbaEqual(cellPixel('idle', p.x, p.y), p.rgba), `${name} really changes ${p.x},${p.y}`);
    }
    // The approved mouths: small clears rows 48-49 x32..36 to skin and inks 4 pixels; big adds
    // ink edges, the pink inner mouth and the lower ink row.
    const before = cellPixel('idle', 34, 49);
    assert.deepEqual(before, MOUTH_PALETTE.mouth);
    if (name === 'talk1') {
      assert.equal(resolved.overlay.length, 7);
      assert.equal([...resolved.overlay].some((p) => p.x === 34 && p.y === 49), false, 'small keeps the centre ink pixel');
      assert.deepEqual(cellPixel('idle', 32, 48), MOUTH_PALETTE.mouth, 'the old ink corner is cleared to skin');
      assert.ok(resolved.overlay.some((p) => p.x === 32 && p.y === 48 && rgbaEqual(p.rgba, MOUTH_PALETTE.skin)));
      assert.equal(resolved.overlay.filter((p) => rgbaEqual(p.rgba, MOUTH_PALETTE.mouth)).length, 3);
    } else {
      assert.equal(resolved.overlay.length, 11);
      assert.deepEqual([...resolved.overlay].find((p) => p.x === 34 && p.y === 49)?.rgba, MOUTH_PALETTE.pink);
      assert.deepEqual([...resolved.overlay].find((p) => p.x === 33 && p.y === 50)?.rgba, MOUTH_PALETTE.mouth);
      assert.equal(resolved.overlay.filter((p) => rgbaEqual(p.rgba, MOUTH_PALETTE.pink)).length, 3);
    }
  }
  // Named palette colours: skin and ink are sampled from the sheet, pink is the approved big mouth.
  assert.deepEqual(MOUTH_PALETTE.skin, cellPixel('idle', 34, 47));
  assert.deepEqual(MOUTH_PALETTE.mouth, cellPixel('idle', 34, 49));
  assert.deepEqual(MOUTH_PALETTE.pink, [224, 112, 124, 255]);
  for (const derived of Object.values(DERIVED_FRAMES)) {
    for (const p of derived.overlay) {
      assert.ok(Object.values(MOUTH_PALETTE).some((c) => rgbaEqual(c, p.rgba)));
    }
  }
});

test('idle: blinks and glances left, right and up occasionally, no motion at t=0', () => {
  assert.equal(idleFrame(0, 1), 'idle');
  for (const seed of [1, 7, 117, 4242]) {
    const seen = new Set();
    const blinkRuns = [];
    let run = 0;
    for (let t = 0; t <= 90000; t += 10) {
      const frame = idleFrame(t, seed);
      seen.add(frame);
      if (frame === 'blink') run += 1;
      else if (run) { blinkRuns.push(run * 10); run = 0; }
    }
    for (const want of ['idle', 'blink', 'lookL', 'lookR', 'lookUp']) assert.ok(seen.has(want), `seed ${seed} shows ${want}`);
    assert.ok(blinkRuns.length > 5, `seed ${seed} blinks regularly`);
    for (const d of blinkRuns) assert.ok(d <= 200, `blink stays short (${d}ms)`);
  }
  // The same seed is deterministic; different seeds move the schedules.
  assert.equal(idleFrame(12345, 9), idleFrame(12345, 9));
  const schedule = (seed) => Array.from({ length: 1200 }, (_, i) => idleFrame(i * 100, seed)).join(',');
  assert.notEqual(schedule(9), schedule(10));
});

test('mode timelines: call start, downloading, search, thinking, work, sleep, success, error, bow, jump, drag, land', () => {
  const pose = (mode, t, extra = {}) => avatarPose({ mode, t, ...extra });
  assert.deepEqual([0, 150, 300, 450, 600].map((t) => pose('callStart', t).frame), ['wave1', 'wave2', 'wave3', 'wave4', 'wave1']);
  assert.deepEqual([0, 220, 440, 660, 880].map((t) => pose('downloading', t).frame), ['chip1', 'chip2', 'chip3', 'chip4', 'chip1']);
  assert.deepEqual([0, 450, 900, 1350].map((t) => pose('search', t).frame), ['lookL', 'lookR', 'lookL', 'lookR']);
  assert.equal(pose('thinking', 0).frame, 'think');
  assert.equal(pose('work', 99999).frame, 'write');
  assert.deepEqual([0, 650, 1300, 1950].map((t) => pose('sleep', t).frame), ['sleep1', 'sleep2', 'sleep3', 'sleep4']);
  assert.deepEqual([0, 750, 1500].map((t) => pose('success', t, { variant: 0 }).frame), ['thumb', 'heart', 'idle']);
  assert.deepEqual([0, 750, 1500].map((t) => pose('success', t, { variant: 1 }).frame), ['heart', 'thumb', 'idle']);
  assert.equal(pose('error', 0).frame, 'startle');
  assert.equal(pose('error', TIMING.errorStartleMs - 1).frame, 'startle');
  assert.equal(pose('error', TIMING.errorStartleMs).frame, 'drag4');
  assert.equal(pose('error', 99999).frame, 'drag4');
  assert.equal(pose('callEnd', 0).frame, 'bow');
  assert.equal(pose('callEnd', TIMING.bowMs - 1).frame, 'bow');
  assert.equal(pose('callEnd', TIMING.bowMs).frame, 'idle');
  assert.deepEqual([0, 110, 220, 330, 440].map((t) => pose('jump', t).frame), ['jump1', 'jump2', 'jump3', 'jump4', 'idle']);
  assert.deepEqual([0, 170, 340, 510].map((t) => pose('drag', t).frame), ['drag1', 'drag2', 'drag3', 'drag1']);
  assert.equal(pose('land', 0).frame, 'drag4');
  assert.equal(pose('land', TIMING.landMs - 1).frame, 'drag4');
  assert.equal(pose('land', TIMING.landMs).frame, 'idle');
});

test('idle is a still platform pose; muted keeps sleep frames; unknown modes fall back to idle', () => {
  for (const t of [0, 123, 1000, LONG_IDLE_MS + 5000, 999999]) {
    const p = avatarPose({ mode: 'idle', t });
    assert.equal(p.frame, 'idle', 'idle never runs a frame animation');
    assert.equal(p.dy, 0); assert.equal(p.sway, 0);
    assert.deepEqual(p.ripple, []); assert.equal(p.rippleStrength, 0);
  }
  assert.deepEqual([0, 650, 1300, 1950].map((t) => avatarPose({ mode: 'sleep', t }).frame), ['sleep1', 'sleep2', 'sleep3', 'sleep4']);
  assert.equal(avatarPose({ mode: 'not-a-mode', t: 999999 }).mode, 'idle');
  for (const mode of AVATAR_MODES) {
    for (const t of [0, 123, 700, 1500, 99999]) {
      const p = avatarPose({ mode, t, level: 0.4 });
      assert.ok(hasFrame(p.frame), `${mode}@${t} -> ${p.frame}`);
      assert.equal(Number.isInteger(p.dx) && Number.isInteger(p.dy) && Number.isInteger(p.sway), true, 'whole-pixel offsets only');
      assert.ok(Array.isArray(p.ripple));
      assert.ok(p.rippleStrength >= 0 && p.rippleStrength <= 1);
      assert.equal(p.still, false);
    }
  }
});

test('speaking mouth/bob/curl sway/outward ripple and listening blink/inward ripple follow the level', () => {
  const speak = (level, t = 0) => avatarPose({ mode: 'speaking', t, level });
  assert.equal(speak(0).frame, 'idle');
  assert.equal(speak(0.1).frame, 'talk1');
  assert.equal(speak(0.3).frame, 'talk1');
  assert.equal(speak(0.45).frame, 'talk2');
  assert.equal(speak(0.9).frame, 'talk2');
  assert.equal(speak(0.1).dy, 0);
  assert.equal(speak(0.45).dy, -1, 'the big mouth frame bobs up one art pixel');
  assert.equal(speak(0.9).dy, -1);
  assert.ok(speak(0.9).dy === Math.trunc(speak(0.9).dy));
  // Top curl sways 1 art pixel left/right in discrete steps while speaking.
  assert.deepEqual([0, TIMING.swayMs, TIMING.swayMs * 2, TIMING.swayMs * 3].map((t) => speak(0.2, t).sway), [-1, 0, 1, 0]);
  // Outward ripple steps through 6 frames over 1.2 s; the second, half a cycle behind, appears only loud.
  assert.deepEqual([0, 200, 400, 600, 800, 1000, 1200].map((t) => speak(0.2, t).ripple), [[0], [1], [2], [3], [4], [5], [0]]);
  assert.deepEqual([0, 200, 400, 600].map((t) => speak(0.8, t).ripple), [[0, 3], [1, 4], [2, 5], [3, 0]]);
  assert.equal(speak(0.2, 0).rippleStrength, 1);

  const listen = (level, t = 0) => avatarPose({ mode: 'listening', t, level });
  assert.ok(blinkFrame(0, 1) === 'idle');
  assert.equal(listen(0, 0).frame, 'idle');
  assert.equal(listen(0.5).frame, 'idle');
  assert.equal(listen(0.85).frame, 'idle');
  assert.equal(listen(0.5).dy, 0, 'listening stands still');
  assert.equal(listen(0.85).dy, 0);
  assert.equal(listen(0.85).sway, 0);
  assert.equal(listen(0).rippleStrength, 0);
  assert.deepEqual(listen(0).ripple, []);
  assert.equal(listen(0.6).rippleStrength, 0.6, 'ripple strength follows the mic level');
  // Inward/reverse ripple steps backwards through the 6 frames over 1.5 s.
  assert.deepEqual([0, 250, 500, 750, 1000, 1250, 1500].map((t) => listen(0.6, t).ripple[0]), [5, 4, 3, 2, 1, 0, 5]);
  // Listening blinks now and then but never looks around or bobs.
  const quietFrames = new Set();
  for (let t = 0; t <= 30000; t += 100) { const p = listen(0, t); quietFrames.add(p.frame); assert.equal(p.dy, 0); }
  assert.ok(quietFrames.has('blink'));
  assert.ok(quietFrames.has('idle'));
  assert.equal([...quietFrames].every((f) => f === 'idle' || f === 'blink'), true);
});

test('prefers-reduced-motion keeps the platform and mouth only, with no ripple, sway or bob', () => {
  for (const mode of AVATAR_MODES) {
    if (mode === 'speaking') continue;
    const a = avatarPose({ mode, t: 0, level: 0, reducedMotion: true });
    const b = avatarPose({ mode, t: 54321, level: 1, reducedMotion: true });
    assert.equal(a.still, true, `${mode} still`);
    assert.equal(b.still, true, `${mode} still`);
    assert.equal(a.frame, b.frame, `${mode} frame does not change`);
    assert.equal(a.frame, STATIC_FRAMES[mode], `${mode} uses the static frame`);
    assert.equal(a.dx, 0); assert.equal(a.dy, 0); assert.equal(a.sway, 0);
    assert.deepEqual(a.ripple, []); assert.equal(a.rippleStrength, 0);
    assert.ok(hasFrame(a.frame));
  }
  // Reduced motion keeps the mouth frames following the level, but no bob/sway/ripple.
  for (const [level, frame] of [[0, 'idle'], [0.2, 'talk1'], [0.9, 'talk2']]) {
    const p = avatarPose({ mode: 'speaking', t: 4321, level, reducedMotion: true });
    assert.equal(p.frame, frame);
    assert.equal(p.still, true);
    assert.equal(p.dy, 0); assert.equal(p.sway, 0);
    assert.deepEqual(p.ripple, []); assert.equal(p.rippleStrength, 0);
  }
  assert.equal(avatarPose({ mode: 'idle', t: LONG_IDLE_MS + 5000, reducedMotion: true }).frame, 'idle');
  assert.equal(avatarPose({ mode: 'error', t: 0, reducedMotion: true }).frame, 'drag4');
  assert.equal(STATIC_FRAMES.listening, 'idle');
});

test('integer device-pixel scale at 100%, 125%, 150% and 200% DPR; whole-pixel drag snapping', () => {
  for (const dpr of [1, 1.25, 1.5, 2]) {
    for (const [boxW, boxH] of [[180, 220], [144, 176], [150, 184], [208, 254], [96, 118]]) {
      const layout = layoutCanvas(boxW, boxH, dpr);
      assert.ok(Number.isInteger(layout.scale) && layout.scale >= 1, `scale integer at ${dpr}`);
      assert.equal(layout.width, ART_W * layout.scale);
      assert.equal(layout.height, ART_H * layout.scale);
      assert.equal(layout.cellWidth, CELL_W * layout.scale);
      assert.equal(layout.cellHeight, CELL_H * layout.scale);
      assert.ok(Number.isInteger(layout.width) && Number.isInteger(layout.height));
      // The 72x88 sprite cell fits the box; the wider art box reserves the floor ripple around it.
      assert.ok(layout.cellCssWidth <= boxW + 1e-9 && layout.cellCssHeight <= boxH + 1e-9, 'sprite fits the box');
      assert.ok(layout.cssWidth >= layout.cellCssWidth && layout.cssHeight >= layout.cellCssHeight, 'art box includes the sprite');
      assert.ok(Math.abs(layout.cssWidth * dpr - layout.width) < 1e-9, 'CSS size times DPR is exactly the backing width');
      assert.ok(Math.abs(layout.cssHeight * dpr - layout.height) < 1e-9, 'CSS size times DPR is exactly the backing height');
      assert.ok(layout.width * dpr >= 1 && layout.width % layout.scale === 0);
    }
  }
  assert.equal(ART_LEFT, -10); assert.equal(ART_TOP, 0);
  assert.equal(ART_W, 92); assert.equal(ART_H, 97);
  assert.equal(ART_W >= CELL_W + 2 * 10 && ART_H >= BASELINE + RIPPLE.ry0 + RIPPLE.dry * (RIPPLE.frames - 1), true, 'art box holds her and the largest ripple');
  // Floor pixel data: platform ellipse and the six ripple frames sit inside the art box and darken.
  const plat = platformPixels();
  assert.ok(plat.fill.length > 100 && plat.rim.length > 0);
  for (const p of [...plat.fill, ...plat.rim]) assert.ok(p.x >= ART_LEFT && p.x < ART_LEFT + ART_W && p.y >= ART_TOP && p.y < ART_TOP + ART_H, `platform pixel ${p.x},${p.y} inside art box`);
  assert.equal(JSON.stringify(PLATFORM_PIXELS), JSON.stringify(plat));
  for (let i = 0; i < RIPPLE.frames; i += 1) {
    const pixels = ripplePixels(i);
    assert.ok(pixels.length > 0);
    const shape = rippleShape(i);
    assert.equal(shape.rx, 16 + 6 * i);
    assert.equal(shape.ry, 3 + 1.6 * i);
    assert.equal(Math.round(shape.alpha * 255), 255 - 40 * i);
    assert.equal(JSON.stringify(RIPPLE_FRAME_PIXELS[i]), JSON.stringify(pixels));
    for (const p of pixels) assert.ok(p.x >= ART_LEFT && p.x < ART_LEFT + ART_W && p.y >= ART_TOP && p.y < ART_TOP + ART_H, `ripple ${i} pixel ${p.x},${p.y} inside art box`);
  }
  assert.equal(rippleFrameIndex(0, 1200, false), 0);
  assert.equal(rippleFrameIndex(1199, 1200, false), 5);
  assert.equal(rippleFrameIndex(0, 1500, true), 5);
  assert.equal(rippleFrameIndex(1250, 1500, true), 0);
  assert.equal(RIPPLE.color[0], 19); assert.equal(RIPPLE.lightColor[0] < RIPPLE.color[0], true, 'light theme darkens the cyan');
  assert.match(rgba([19, 206, 248], 0.5), /^rgba\(19, 206, 248, 0\.5/);
  // Swaying the top curl 1 art pixel never opens a gap in the head connection at row 17.
  const src = new Uint8ClampedArray(CELL_W * CELL_H * 4);
  for (let y = 0; y < CELL_H; y += 1) for (let x = 0; x < CELL_W; x += 1) {
    const i = (y * CELL_W + x) * 4;
    if (y <= 17 && (x >= 22 && x <= 44)) { src[i] = 200; src[i + 1] = 100; src[i + 2] = 50; src[i + 3] = 255; }
  }
  for (const sway of [-1, 1]) {
    const out = swayCurlPixels(src, CELL_W, CELL_H, sway);
    assert.equal(out.length, src.length);
    const alphaAt = (x, y) => out[(y * CELL_W + x) * 4 + 3];
    for (let y = 0; y <= 17; y += 1) {
      for (let x = 23; x <= 42; x += 1) assert.ok(alphaAt(x, y) > 0, `sway ${sway} keeps row ${y} x${x} filled`);
    }
    // Pixels outside the curl region are untouched.
    const below = (18 * CELL_W + 30) * 4;
    assert.deepEqual([...out.subarray(below, below + 4)], [...src.subarray(below, below + 4)]);
  }
  assert.equal(fitScale(180, 220, 1), 2);
  assert.equal(fitScale(180, 220, 1.25), 3);
  assert.equal(fitScale(180, 220, 1.5), 3);
  assert.equal(fitScale(180, 220, 2), 5);
  assert.equal(fitScale(144, 176, 1), 2);
  assert.equal(fitScale(144, 176, 1.25), 2);
  assert.equal(fitScale(144, 176, 1.5), 3);
  assert.equal(fitScale(144, 176, 2), 4);
  // Device pixels shown are 72*scale even when CSS pixels are fractional at 125/150%.
  const at125 = layoutCanvas(180, 220, 1.25);
  assert.equal(at125.width, 276); assert.equal(at125.cssWidth, 220.8); assert.equal(at125.cellWidth, 216);
  for (const [scale, dpr] of [[2, 1], [2, 1.25], [3, 1.5], [3, 1.25], [4, 2]]) {
    for (const raw of [0, 1.1, 2.9, -3.4, 13.7, 25]) {
      const snapped = snapCssOffset(raw, scale, dpr);
      const device = snapped * dpr;
      assert.ok(Math.abs(device - Math.round(device)) < 1e-9, `snapped is on device grid (${device})`);
      assert.equal(Math.abs(Math.round(device)) % scale, 0, `snapped is a whole art pixel: ${device} / ${scale}`);
    }
  }
  assert.equal(avatarLoopActive({ hidden: false, reducedMotion: false }), true);
  assert.equal(avatarLoopActive({ hidden: true, reducedMotion: false }), false);
  assert.equal(avatarLoopActive({ hidden: false, reducedMotion: true }), false);
  assert.equal(avatarLoopActive({ hidden: true, reducedMotion: true }), false);
});

test('Live state mapping: orb/tool/download/setup states and transient overlays', () => {
  assert.equal(toolAvatarMode('web_search'), 'search');
  assert.equal(toolAvatarMode('work_task'), 'work');
  assert.equal(toolAvatarMode('agent_task'), 'work');
  assert.equal(toolAvatarMode('download_model'), 'downloading');
  assert.equal(toolAvatarMode('download_voice'), 'downloading');
  assert.equal(toolAvatarMode('get_hardware'), 'thinking');
  assert.equal(toolAvatarMode(''), 'thinking');

  assert.equal(liveAvatarBaseMode({ orbMode: 'idle' }), 'idle');
  assert.equal(liveAvatarBaseMode({ orbMode: 'connecting' }), 'callStart');
  assert.equal(liveAvatarBaseMode({ orbMode: 'listening' }), 'listening');
  assert.equal(liveAvatarBaseMode({ orbMode: 'hearing' }), 'listening');
  assert.equal(liveAvatarBaseMode({ orbMode: 'speaking' }), 'speaking');
  assert.equal(liveAvatarBaseMode({ orbMode: 'muted' }), 'sleep');
  assert.equal(liveAvatarBaseMode({ orbMode: 'thinking' }), 'thinking');
  assert.equal(liveAvatarBaseMode({ orbMode: 'error' }), 'error');
  assert.equal(liveAvatarBaseMode({ orbMode: 'tool', toolName: 'web_search' }), 'search');
  assert.equal(liveAvatarBaseMode({ orbMode: 'tool', toolName: 'work_task' }), 'work');
  assert.equal(liveAvatarBaseMode({ orbMode: 'tool', toolName: 'download_model' }), 'downloading');
  assert.equal(liveAvatarBaseMode({ orbMode: 'tool', toolName: 'get_hardware' }), 'thinking');
  assert.equal(liveAvatarBaseMode({ setupMode: 'running' }), 'downloading');
  assert.equal(liveAvatarBaseMode({ setupMode: 'cancelled' }), 'downloading');
  assert.equal(liveAvatarBaseMode({ setupMode: 'failed' }), 'error');
  assert.equal(liveAvatarBaseMode({ setupMode: 'unsupported' }), 'error');
  assert.equal(liveAvatarBaseMode({ setupState: 'failed' }), 'error');
  assert.equal(liveAvatarBaseMode({ downloading: true }), 'downloading');
  // An active agent run shows Pi work while listening/idle, but higher-priority call states win.
  assert.equal(liveAvatarBaseMode({ orbMode: 'listening', agentActive: true }), 'work');
  assert.equal(liveAvatarBaseMode({ orbMode: 'idle', agentActive: true }), 'work');
  assert.equal(liveAvatarBaseMode({ orbMode: 'speaking', agentActive: true }), 'speaking');
  assert.equal(liveAvatarBaseMode({ orbMode: 'connecting', agentActive: true }), 'callStart');
  assert.equal(liveAvatarBaseMode({ orbMode: 'error', agentActive: true }), 'error');
  assert.equal(liveAvatarBaseMode({ orbMode: 'muted', agentActive: true }), 'sleep');
  assert.equal(liveAvatarBaseMode({ downloading: true, agentActive: true }), 'downloading');
  // Error and call-start beat a download chip if both are set.
  assert.equal(liveAvatarBaseMode({ orbMode: 'error', downloading: true }), 'error');
  assert.equal(liveAvatarBaseMode({ orbMode: 'connecting', downloading: true }), 'callStart');

  const base = { now: 10000, baseMode: 'idle', baseSince: 10000, idleSince: 10000, level: 0.4, reducedMotion: false, seed: 7 };
  let input = liveAvatarInput(base);
  assert.equal(input.mode, 'idle'); assert.equal(input.t, 0); assert.equal(input.level, 0.4); assert.equal(input.seed, 7);
  assert.equal(avatarPose(input).frame, 'idle');
  // idleSince is separate from a baseSince that changed under another mode.
  input = liveAvatarInput({ ...base, baseMode: 'idle', baseSince: 9000, idleSince: 5000, now: 5200 });
  assert.equal(input.t, 200);
  // A transient jump overrides the base for its duration and then falls back.
  input = liveAvatarInput({ ...base, now: 10300, baseMode: 'listening', baseSince: 10000, transient: { mode: 'jump', since: 10000 } });
  assert.equal(input.mode, 'jump'); assert.equal(input.t, 300);
  assert.equal(avatarPose(input).frame, 'jump3');
  input = liveAvatarInput({ ...base, now: 10500, baseMode: 'listening', baseSince: 10000, transient: { mode: 'jump', since: 10000 } });
  assert.equal(input.mode, 'listening');
  // Success (thumb then heart), error (startle then drag4) and call end (bow) keep their timelines.
  input = liveAvatarInput({ ...base, now: 10700, transient: { mode: 'success', since: 10000 } });
  assert.equal(input.mode, 'success'); assert.deepEqual([0, 750, 1500].map((d) => avatarPose({ ...input, t: d }).frame), ['thumb', 'heart', 'idle']);
  input = liveAvatarInput({ ...base, now: 11000, transient: { mode: 'error', since: 10000 } });
  assert.equal(input.mode, 'error'); assert.deepEqual([0, 600, 1200].map((d) => avatarPose({ ...input, t: d }).frame), ['startle', 'drag4', 'drag4']);
  input = liveAvatarInput({ ...base, now: 10500, transient: { mode: 'callEnd', since: 10000 } });
  assert.equal(avatarPose(input).frame, 'bow');
  assert.equal(TRANSIENT_MS.jump >= TIMING.jumpMs * 4, true);
  assert.ok(TRANSIENT_MS.success >= TIMING.successMs * 2);
  assert.ok(TRANSIENT_MS.callEnd >= TIMING.bowMs);
  assert.ok(TRANSIENT_MS.land >= TIMING.landMs);
  // Paused downloads keep a still chip frame even as time passes.
  input = liveAvatarInput({ ...base, baseMode: 'downloading', baseSince: 9000, now: 12000, paused: true });
  assert.equal(input.mode, 'downloading'); assert.equal(input.t, 0);
  assert.equal(avatarPose(input).frame, 'chip1');
  input = liveAvatarInput({ ...base, baseMode: 'downloading', baseSince: 9000, now: 12000, paused: false });
  assert.equal(input.t, 3000);
});

test('avatar choice: previews and exact labels in Personalize, remembered, neutral interrupt hints', async () => {
  const i18n = await import('../ui/js/i18n.js');
  const zh = JSON.parse(readFileSync(path.join(ui, 'i18n/zh-CN.json'), 'utf8'));
  const en = JSON.parse(readFileSync(path.join(ui, 'i18n/en.json'), 'utf8'));
  i18n.setCatalogs({ 'zh-CN': zh, en });
  const { avatarChoiceHtml, readAvatarChoice, writeAvatarChoice, paintAvatarChoice, normalizeAvatarChoice, AVATAR_PREF_KEY } = await import(pathToFileURL(path.join(ui, 'js/live/avatar-choice.js')).href);
  assert.equal(en['live.avatar_orb'], 'Orb');
  assert.equal(en['live.avatar_117'], '117-chan');
  assert.equal(zh['live.avatar_orb'], '光球');
  assert.equal(zh['live.avatar_117'], '117酱');
  assert.equal(en['live.personalize'], 'Personalize');
  assert.equal(zh['live.personalize'], '个性化');
  assert.equal(en['live.appearance_title'], 'Appearance');
  assert.equal(zh['live.appearance_title'], '形象');
  // Interrupt and silent hints must not name the orb: 117-chan can be the visible avatar.
  for (const [lang, copy] of [['en', en], ['zh-CN', zh]]) {
    assert.doesNotMatch(copy['live.hint_interrupt'], /orb|圆球/i, lang);
    assert.doesNotMatch(copy['live.hint_silent'], /orb|圆球/i, lang);
  }
  assert.equal(en['live.hint_interrupt'], 'Speak or tap to interrupt');
  assert.equal(zh['live.hint_interrupt'], '开口或点一下可以打断');
  assert.match(en['live.hint_silent'], /Audio/);
  assert.match(zh['live.hint_silent'], /音频/);
  assert.doesNotMatch(en['live.hint_silent'], /Settings/);
  assert.doesNotMatch(zh['live.hint_silent'], /设置/);
  const storage = {
    values: new Map(),
    getItem(k) { return this.values.has(k) ? this.values.get(k) : null; },
    setItem(k, v) { this.values.set(k, v); },
  };
  assert.equal(AVATAR_PREF_KEY, 'plinth.live.avatar');
  assert.equal(readAvatarChoice(storage), 'orb', 'orb is the default');
  assert.equal(readAvatarChoice({ getItem() { throw new Error('blocked'); } }), 'orb');
  assert.equal(writeAvatarChoice('chan', storage), 'chan');
  assert.equal(storage.getItem(AVATAR_PREF_KEY), 'chan');
  assert.equal(readAvatarChoice(storage), 'chan', 'remembered');
  assert.equal(writeAvatarChoice('bogus', storage), 'orb');
  assert.equal(normalizeAvatarChoice('bogus'), 'orb');
  for (const [lang, orb, chan, group] of [['en', 'Orb', '117-chan', 'Live avatar'], ['zh-CN', '光球', '117酱', 'Live 形象']]) {
    i18n.setLanguage(lang);
    const html = avatarChoiceHtml('orb');
    assert.match(html, /data-avatar="orb" aria-pressed="true"[\s\S]*?class="live-avatar-preview live-avatar-preview-orb"[\s\S]*?live-avatar-option-label">.+?<\/span>/);
    assert.match(html, /data-avatar="chan" aria-pressed="false"[\s\S]*?<canvas class="live-avatar-preview-canvas"[^>]*data-avatar-preview="chan"/);
    assert.match(html, /data-avatar="orb" aria-pressed="true"[\s\S]*?live-avatar-option-label">Orb<|data-avatar="orb" aria-pressed="true"[\s\S]*?live-avatar-option-label">光球</);
    assert.match(html, new RegExp(`role="group" aria-label="${group}"`));
    // The option cards carry a preview and the two labels only: no explanation paragraph, title or extra sentence.
    assert.doesNotMatch(html, /title="|<p[ >]|\/explain/i);
    const text = html.replace(/<[^>]+>/g, ' ').replace(/\s+/g, ' ').trim();
    assert.equal(text, `${orb} ${chan}`, 'option cards only carry the two choice labels');
    const picked = avatarChoiceHtml('chan');
    assert.match(picked, new RegExp(`data-avatar="chan" aria-pressed="true"[\\s\\S]*?live-avatar-option-label">${chan}<`));
    assert.match(picked, new RegExp(`data-avatar="orb" aria-pressed="false"[\\s\\S]*?live-avatar-option-label">${orb}<`));
  }
  i18n.setLanguage('en');
  const mk = (avatar) => ({ dataset: { avatar }, attrs: {}, setAttribute(k, v) { this.attrs[k] = v; } });
  const buttons = [mk('orb'), mk('chan')];
  const stage = { dataset: {} };
  const module = { dataset: {} };
  const root = { querySelectorAll: () => buttons, querySelector: (sel) => (sel === '#live-stage' ? stage : sel === '#live-orb-module' ? module : null) };
  paintAvatarChoice(root, 'chan');
  assert.equal(buttons[0].attrs['aria-pressed'], 'false');
  assert.equal(buttons[1].attrs['aria-pressed'], 'true');
  assert.equal(stage.dataset.avatar, 'chan');
  assert.equal(module.dataset.avatar, 'chan');
  paintAvatarChoice(root, 'orb');
  assert.equal(buttons[0].attrs['aria-pressed'], 'true');
  assert.equal(buttons[1].attrs['aria-pressed'], 'false');
  assert.equal(stage.dataset.avatar, 'orb');
});

test('Live wiring: Personalize entry and sheet, avatar prompt placement, hidden/reduced loop rules', () => {
  const read = (f) => readFileSync(path.join(ui, f), 'utf8');
  const screen = read('js/screens/live.js');
  const settings = read('js/live/settings.js');
  const personalize = read('js/live/personalize.js');
  const css = read('css/live.css');
  const stage = read('js/live/avatar-stage.js');
  assert.match(screen, /import \{ readAvatarChoice, paintAvatarPreviews \} from '\.\.\/live\/avatar-choice\.js'/);
  assert.match(screen, /import \{ personalizeBodyHtml \} from '\.\.\/live\/personalize\.js'/);
  assert.match(screen, /import \{ createAvatarController \} from '\.\.\/live\/avatar-stage\.js'/);
  assert.match(screen, /data-avatar="\$\{readAvatarChoice\(\)\}"/);
  // The stage toggle and the settings chip are gone: one top-right framed Personalize chip opens the sheet.
  assert.doesNotMatch(screen, /live-avatar-stage-pick|avatarChoiceHtml/);
  assert.match(screen, /class="live-top-btn" data-action="live-open-personalize" aria-haspopup="dialog">\$\{ico\('tuning', true\)\}<span>\$\{esc\(t\('live\.personalize'\)\)\}<\/span><\/button>/);
  assert.match(screen, /function personalizeSheet\(\) \{[\s\S]*?sheet\('dlg-live-personalize', 'live\.personalize_title', personalizeBodyHtml\(\)\)/);
  assert.match(screen, /\$\{personalizeSheet\(\)\}/);
  assert.match(screen, /'live-open-personalize': \(\) => \{[\s\S]*?void prompts\.ensure\(\);[\s\S]*?paintAvatarPreviews\(root\);[\s\S]*?openDlg\(\$\('#dlg-live-personalize', root\)\)/);
  assert.match(screen, /'live-avatar-pick': \(b\) => \{[\s\S]*?view\.avatar\?\.select\(b\.dataset\.avatar\)[\s\S]*?paintAvatarPreviews\(root\)/);
  assert.match(screen, /for \(const id of \['#dlg-live-log', '#dlg-live-settings', '#dlg-live-personalize'\]\)/);
  assert.match(screen, /'live-orb': \(\) => \{[\s\S]*?readAvatarChoice\(\) === 'chan'[\s\S]*?view\.avatar\?\.trigger\('jump'\)/);
  assert.match(screen, /const avatar = view\.avatar;[\s\S]*?avatar\.paint\(root, \{[\s\S]*?orbMode: mode[\s\S]*?setupMode: setup\.mode[\s\S]*?level: view\.lvl[\s\S]*?reducedMotion: prefersReducedMotion\(\)/);
  assert.match(screen, /function leaveView\(\)[\s\S]*?old\.avatar\?\.destroy\?\.\(\)[\s\S]*?old\.mediaOff\?\.\(\)/);
  assert.match(screen, /function loopNeeded\(\)[\s\S]*?globalThis\.document\?\.hidden[\s\S]*?return session\.isActive\(\) \|\| session\.isDeploying\(\);/);
  assert.match(screen, /addEventListener\('visibilitychange', onVisibility\)/);
  assert.match(screen, /media\?\.addEventListener\?\.\('change', onReduced\)/);
  assert.match(screen, /if \(globalThis\.document\?\.hidden\) \{[\s\S]*?cancelAnimationFrame\?\.\(view\.raf\)/);
  assert.match(screen, /createAvatarController\(\{ onChange:/);
  // Settings no longer carries the appearance chip or the Live prompt picker.
  assert.doesNotMatch(settings, /avatarChoice|readAvatarChoice|promptPicker|live-avatar-setting|live-prompt-section/);
  assert.match(settings, /export function settingsBody[\s\S]*?live-status[\s\S]*?agentSettingsHtml/);
  // Personalize carries the appearance previews and the Live prompt picker, with no standing explanation.
  assert.match(personalize, /promptPickerHtml\('live'\)/);
  assert.match(personalize, /avatarChoiceHtml/);
  assert.match(personalize, /id="live-prompt-section"/);
  assert.ok(personalize.indexOf('live-appearance-section') < personalize.indexOf('live-prompt-section'));
  assert.doesNotMatch(personalize, /live\.prompt_note|explanation|<p[ >]/);
  // Appearance option cards, previews, pixelated canvas and whole-pixel drag.
  assert.match(css, /\.live-avatar-choice \{[^}]*display: grid/);
  assert.match(css, /\.live-avatar-option \{[^}]*border: var\(--layout-hairline\) solid/);
  assert.match(css, /\.live-avatar-preview-orb \{[^}]*width: 64px/);
  assert.match(css, /\.live-avatar-preview-canvas \{[^}]*image-rendering: pixelated/);
  assert.match(css, /\.live-avatar-canvas \{[^}]*image-rendering: pixelated/);
  assert.match(css, /\.live-room\[data-avatar="chan"\] \.live-orb \{[^}]*width: 9rem[^}]*aspect-ratio: 72 \/ 88/);
  assert.doesNotMatch(css, /data-avatar="chan"[^{]*\{[^}]*width: 4\.5rem/);
  // 117-chan has no CSS ring layer: her pixel floor ripple is drawn in the canvas; the module
  // reserves the 92x97 art box around the 72x88 sprite cell.
  assert.match(css, /\.live-room\[data-avatar="chan"\] :is\(\.live-orb-core, \.live-orb-progress, \.live-orb-ripple\) \{ display: none; \}/);
  assert.match(css, /\.live-room\[data-avatar="chan"\] \.live-orb-ring \{ display: none; \}/);
  assert.match(css, /\.live-room\[data-avatar="chan"\] \.live-orb-module \{[^}]*width: calc\(var\(--live-chan-width\) \* 92 \/ 72\);\s*height: calc\(var\(--live-chan-width\) \* 97 \/ 72\);\s*padding: 0/);
  assert.match(css, /\.live-room:not\(\[data-avatar="chan"\]\)[^{]*\.live-orb-module \{[^}]*width: calc\(var\(--live-orb-size\) \* 1\.32\)/);
  assert.match(css, /\.live-room\[data-orb="hearing"\] \.live-orb-ring \{ border-color: var\(--color-badge-sand\); \}/);
  assert.match(css, /\.live-room\[data-orb="speaking"\] \.live-orb-ring \{ border-color: var\(--color-badge-mist\); \}/);
  assert.doesNotMatch(css, /data-avatar="chan"[^{]*\.live-orb-ring[^{]*\{[^}]*filter:\s*blur/);
  // Idle no longer spins the rAF loop for the 117 pixel sprite; only active calls loop.
  assert.match(screen, /function loopNeeded\(\) \{[\s\S]*?return session\.isActive\(\) \|\| session\.isDeploying\(\);\s*\}/);
  const loopBody = /function loopNeeded\(\) \{[\s\S]*?\n\}/.exec(screen)?.[0] || '';
  assert.ok(loopBody, 'loopNeeded is defined');
  assert.doesNotMatch(loopBody, /readAvatarChoice\(\) === 'chan'/);
  // A task card shares the stage: the 117 sprite keeps 2x and the status stays visible at every supported size.
  assert.match(css, /@media \(min-height: 701px\) \{[\s\S]*?\.live-room:has\(:is\(\.live-agent-run, \.live-confirm-card, \.live-deploy-card, \.live-agent-task\)\) \.live-overlay \{ flex: 1 1 0;/);
  assert.match(css, /@media \(max-height: 700px\) \{[\s\S]*?\.live-room\[data-avatar="chan"\]:has\(:is\(\.live-agent-run, \.live-confirm-card, \.live-deploy-card, \.live-agent-task\)\) \{ display: grid;/);
  assert.match(css, /@media \(max-height: 700px\) \{[\s\S]*?\.live-room\[data-avatar="chan"\]:has\(:is\(\.live-agent-run, \.live-confirm-card, \.live-deploy-card, \.live-agent-task\)\) \.live-center \{ grid-column: 1; grid-row: 2; display: flex;/);
  assert.match(css, /@media \(max-height: 500px\) \{[\s\S]*?\.live-room\[data-avatar="chan"\] \.live-stage-main \{ display: grid;/);
  assert.match(css, /\.live-top-actions \{ display: flex; flex-wrap: wrap; justify-content: flex-end; gap: var\(--space-8\); \}/);
  assert.doesNotMatch(css, /\.live-top-actions \.live-top-btn span \{ display: none/);
  // Drag movement goes through snapCssOffset (whole art pixels) and the landing transient is drag4.
  assert.match(stage, /ResizeObserver/);
  assert.match(screen, /addEventListener\?\.\('resize', onResize\)/);
  assert.match(stage, /snapCssOffset\(dx, scale, dpr\)/);
  assert.match(stage, /snapCssOffset\(dy, scale, dpr\)/);
  assert.match(stage, /if \(moved\) trigger\('land'\)/);
  assert.match(stage, /function trigger\(name\)[\s\S]*?scheduleTransientEnd\(\)/);
  // Capture the pointer from the press so a release outside before the threshold clears the candidate.
  assert.match(stage, /const onDown = [\s\S]*?setPointerCapture/);
  assert.match(stage, /dragCandidate = null;[\s\S]*?releasePointerCapture/);
});

test('renderer and demo enforce pixelated drawing and draw the pixel floor behind her', () => {
  const render = readFileSync(path.join(ui, 'js/avatar/render.js'), 'utf8');
  assert.match(render, /canvas\.style\.imageRendering = 'pixelated'/);
  assert.match(render, /ctx\.imageSmoothingEnabled = false/);
  assert.match(render, /layoutCanvas\(box\.width, box\.height, globalThis\.devicePixelRatio \|\| 1\)/);
  assert.match(render, /function paintFloor\(ctx, pose, scale, lightBackground\)/);
  assert.match(render, /PLATFORM_PIXELS\.fill/);
  assert.match(render, /PLATFORM_PIXELS\.rim/);
  assert.match(render, /RIPPLE_FRAME_PIXELS\[i\]/);
  assert.match(render, /lightBackground \? RIPPLE\.lightColor : RIPPLE\.color/);
  assert.match(render, /swayCurlPixels\(/);
  assert.match(render, /paintFloor\(ctx, pose, scale, [^)]+\);\s*const cell = frameCanvas\(pose\.frame, pose\.sway/);
  assert.doesNotMatch(render, /filter\s*=|blur\(/);
  const demoHtml = readFileSync(path.join(ui, 'avatar-demo/index.html'), 'utf8');
  const demoCss = readFileSync(path.join(ui, 'avatar-demo/demo.css'), 'utf8');
  assert.match(demoHtml, /type="module" src="\.\/demo\.js"/);
  assert.match(demoCss, /image-rendering:\s*pixelated/);
  const demoJs = readFileSync(path.join(ui, 'avatar-demo/demo.js'), 'utf8');
  assert.match(demoJs, /prefers-reduced-motion/);
  assert.match(demoJs, /visibilitychange/);
  assert.match(demoJs, /document\.hidden/);
});
