// Picture bytes the image-fitting tests are pinned against (issue #781): a real 2-frame GIF and a real 1x1
// transparent PNG from the backend's own tests (crates/plinth-engines/src/attachments.rs), and crafted heads with
// valid chunk CRCs for the shapes a browser would accept but a test should not have to download. Shared by
// tools/test-image-fit.mjs (the rules) and tools/test-chat-image-fit.mjs (the composer); not a test itself, so the
// CI's `node --test tools/test-*.mjs` glob never runs it directly.
import { deflateSync } from 'node:zlib';

// CRC-32 of the PNG chunks, so a crafted PNG is a PNG a reader accepts, not only one imagefit.js's walk accepts.
const CRC = (() => {
  const t = new Uint32Array(256);
  for (let n = 0; n < 256; n += 1) { let c = n; for (let k = 0; k < 8; k += 1) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1; t[n] = c; }
  return t;
})();
const crc32 = (buf) => { let c = 0xffffffff; for (const b of buf) c = CRC[(c ^ b) & 0xff] ^ (c >>> 8); return (c ^ 0xffffffff) >>> 0; };
const chunk = (type, data) => {
  const len = Buffer.alloc(4);
  len.writeUInt32BE(data.length);
  const body = Buffer.concat([Buffer.from(type, 'ascii'), data]);
  const crc = Buffer.alloc(4);
  crc.writeUInt32BE(crc32(body));
  return Buffer.concat([len, body, crc]);
};

/** A PNG of `width`×`height`: colour 6 is truecolour+alpha, 4 grey+alpha, 2 truecolour, 3 palette. */
export const png = ({ width = 640, height = 480, colour = 6, actl = false, trns = false } = {}) => {
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(width, 0);
  ihdr.writeUInt32BE(height, 4);
  ihdr[8] = 8; // bit depth
  ihdr[9] = colour;
  const perRow = 1 + width * (colour === 6 ? 4 : colour === 4 ? 2 : colour === 2 ? 3 : 1);
  const raw = Buffer.alloc(perRow * height); // every scanline filtered with 0 and zeroed: a valid, tiny IDAT
  const parts = [Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]), chunk('IHDR', ihdr)];
  if (actl) {
    const ac = Buffer.alloc(8); // frames and plays: the head reader only needs the chunk to be there
    ac.writeUInt32BE(2, 0);
    ac.writeUInt32BE(0, 4);
    parts.push(chunk('acTL', ac));
  }
  if (trns) parts.push(chunk('tRNS', colour === 3 ? Buffer.from([0, 0, 0]) : colour === 0 ? Buffer.alloc(2, 0xff) : Buffer.alloc(6, 0xff)));
  parts.push(chunk('IDAT', deflateSync(raw, { level: 1 })), chunk('IEND', Buffer.alloc(0)));
  return Buffer.concat(parts);
};

/**
 * A GIF with `frames` image descriptors, optionally a global colour table, a per-frame local colour table and a
 * transparency-flagged graphic control extension: the block walk of the format itself, which is what imagefit.js
 * follows to count frames.
 */
export const gif = ({ width = 320, height = 240, frames = 1, gct = false, lct = false, transparent = false, trailer = true } = {}) => {
  const u16 = (n) => { const b = Buffer.alloc(2); b.writeUIntLE(n, 0, 2); return b; };
  const parts = [Buffer.from('GIF89a', 'ascii'), u16(width), u16(height)];
  const packed = gct ? 0x80 : 0x00; // colour table present, 2 entries (the walk only checks the flag and the size)
  parts.push(Buffer.from([packed, 0, 0]));
  if (gct) parts.push(Buffer.from([0, 0, 0, 0xff, 0xff, 0xff]));
  if (transparent) parts.push(Buffer.from([0x21, 0xf9, 0x04, 0x01, 0x00, 0x00, 0x00, 0x00]));
  for (let i = 0; i < frames; i += 1) {
    parts.push(Buffer.from([0x2c, 0, 0, 0, 0]), u16(width), u16(height), Buffer.from([lct ? 0x80 : 0x00]));
    if (lct) parts.push(Buffer.alloc(6, 0x41)); // the descriptor's own packed byte announces a 2-entry local table
    parts.push(Buffer.from([0x02, 0x02, 0x41, 0x42, 0x00])); // LZW minimum code size, one sub-block, the terminator
  }
  if (trailer) parts.push(Buffer.from([0x3b]));
  return Buffer.concat(parts);
};

/** A WebP: `vp8x` flags + canvas, or `vp8l` lossless with its own alpha bit, or a plain lossy `VP8 `. */
export const webp = ({ vp8x = null, vp8l = null, lossy = false } = {}) => {
  const chunks = [];
  if (vp8x) {
    const d = Buffer.alloc(10); // flags, reserved, canvas width-1, canvas height-1
    d[0] = vp8x.flags;
    d.writeUIntLE(vp8x.width - 1, 4, 3);
    d.writeUIntLE(vp8x.height - 1, 7, 3);
    chunks.push(Buffer.from('VP8X', 'ascii'), (() => { const s = Buffer.alloc(4); s.writeUInt32LE(d.length); return s; })(), d);
  }
  if (vp8l) {
    const bits = (vp8l.width - 1) | ((vp8l.height - 1) << 14) | (vp8l.alpha ? 1 << 28 : 0);
    const d = Buffer.alloc(5);
    d[0] = 0x2f;
    d.writeUInt32LE(bits >>> 0, 1);
    chunks.push(Buffer.from('VP8L', 'ascii'), (() => { const s = Buffer.alloc(4); s.writeUInt32LE(d.length); return s; })(), d);
  }
  if (lossy) chunks.push(Buffer.from('VP8 ', 'ascii'), Buffer.alloc(4), Buffer.from([0x00]));
  const body = Buffer.concat(chunks);
  const head = Buffer.concat([Buffer.from('RIFF', 'ascii'), (() => { const s = Buffer.alloc(4); s.writeUInt32LE(4 + body.length); return s; })(), Buffer.from('WEBP', 'ascii')]);
  return Buffer.concat([head, body]);
};

/** A JPEG: the marker walk to the first start-of-frame, which carries the edges. */
export const jpeg = (width, height) => {
  const sof = Buffer.alloc(2 + 2 + 1 + 2 + 2 + 9);
  sof[0] = 0xff; sof[1] = 0xc0;
  sof.writeUInt16BE(sof.length, 2); // the segment length counts itself
  sof[4] = 8; // precision
  sof.writeUInt16BE(height, 5);
  sof.writeUInt16BE(width, 7);
  for (let i = 0; i < 3; i += 1) { sof[10 + i * 3] = i + 1; sof[11 + i * 3] = 0x11; sof[12 + i * 3] = 0; }
  return Buffer.concat([Buffer.from([0xff, 0xd8]), Buffer.from([0xff, 0xe0, 0x00, 0x10, ...Buffer.from('JFIF\x00', 'ascii'), 1, 1, 0, 0, 1, 0, 1, 0, 0]), sof, Buffer.from([0xff, 0xd9])]);
};

/** A 24- or 32-bit BMP: the header's own bit count is what imagefit.js reads for alpha. */
export const bmp = (bpp) => {
  const h = Buffer.alloc(46);
  h[0] = 0x42; h[1] = 0x4d;
  h.writeUInt32LE(h.length, 2);
  h.writeUInt32LE(40, 14); // BITMAPINFOHEADER
  h.writeInt32LE(100, 18);
  h.writeInt32LE(80, 22);
  h.writeUInt16LE(1, 26);
  h.writeUInt16LE(bpp, 28);
  return h;
};

// The real bytes of the backend's own tests: a 2-frame GIF and a 1x1 transparent PNG. A picture the Rust side lets
// through unchanged must be read the same way here.
export const REAL_GIF = Buffer.from('R0lGODlhAQABAPAAAAD/AAAA/yH5BAAKAAAALAAAAAABAAEAAAICTAEAIfkEAAoAAAAsAAAAAAEAAQAAAgJMAQA7', 'base64');
export const REAL_PNG = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DAAAAEAQEARwbK3gAAAABJRU5ErkJggg==', 'base64');