// Fitting a picture into the size the chat may send (issue #781): what a picture *is* — its format, its edges, whether
// it is an animation and whether it has an alpha channel — and what to do with one that is over the limit.
//
// No imports and no DOM, so tools/test-image-fit.mjs loads this file as a data URL and pins the rules against real
// picture bytes without a window (the way tools/test-chat-attachments.mjs loads attachments.js). The pixels are drawn
// elsewhere, by the composer, on a canvas: this file only reads heads and decides, and it never rewrites a byte.
//
// Two facts decide everything here, and both are read from the file's own bytes rather than from its name or its MIME
// type, because a picture's name says nothing about it:
//
// * **An animation is never made smaller.** A canvas holds one frame, so any resize of an animated GIF, APNG or WebP
//   would quietly send a still picture of a moving one. [`fitPlan`] refuses those instead, and the composer says so.
// * **A picture that may be transparent stays transparent.** Re-encoding it as JPEG would put it on an opaque
//   background, so a picture with an alpha channel comes back as PNG, which keeps the channel.
//
// The edges are a hint, not a proof: the composer draws from the decoded picture and measures what came out, so a head
// it could not read costs it another try and never a wrong answer.

/** How much of the limit a smaller copy aims for, so a copy that lands just under it is not measured again. */
export const MARGIN = 0.8;
/** The shortest edge a copy is made to: below this the picture is not one anyone can read. */
export const MIN_EDGE = 320;
/** The longest edge a copy is allowed to have: an edge above this is already more than a model reads. */
export const MAX_EDGE = 4096;
/** The JPEG qualities a copy is tried at, best first. A PNG copy has no quality to step down. */
export const QUALITY = [0.86, 0.72, 0.6];

const str = (b, at, n) => String.fromCharCode(...b.subarray(at, at + n));
// GIF, WebP and BMP store their numbers little-endian; PNG and JPEG store theirs big-endian, so both readings live here.
const u16 = (b, at) => b[at] | (b[at + 1] << 8);
const u32 = (b, at) => (b[at] | (b[at + 1] << 8) | (b[at + 2] << 16) | (b[at + 3] << 24)) >>> 0;
const u16be = (b, at) => (b[at] << 8) | b[at + 1];
const u32be = (b, at) => ((b[at] << 24) | (b[at + 1] << 16) | (b[at + 2] << 8) | b[at + 3]) >>> 0;

/**
 * What a picture's own bytes say about it, or `null` when they are not the head of a picture this file can read.
 *
 * `width`/`height` are 0 when the head does not say; `alpha` is true when the picture *may* carry transparency, which
 * is the safe reading of a palette PNG without a `tRNS` chunk's opposite and of a 32-bit BMP; `frames` is the number
 * of frames when the format states it and 0 when the head could not say; `animated` is true when the format says there
 * is more than one frame.
 *
 * @returns {{ format: string, width: number, height: number, alpha: boolean, frames: number, animated: boolean } | null}
 */
export function inspect(bytes) {
  const b = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes || []);
  if (b.length >= 24 && b[0] === 0x89 && b[1] === 0x50 && b[2] === 0x4e && b[3] === 0x47) return png(b);
  if (b.length >= 13 && str(b, 0, 3) === 'GIF') return gif(b);
  if (b.length >= 12 && str(b, 0, 4) === 'RIFF' && str(b, 8, 4) === 'WEBP') return webp(b);
  if (b.length >= 4 && b[0] === 0xff && b[1] === 0xd8) return jpeg(b);
  if (b.length >= 30 && b[0] === 0x42 && b[1] === 0x4d) return bmp(b);
  return null;
}

/**
 * PNG: the IHDR gives the edges and the colour type. Colour type 4 (grey + alpha) and 6 (truecolour + alpha) always
 * carry a channel; a palette (3) or truecolour (2) one only when a `tRNS` chunk says so. An `acTL` chunk makes it an
 * APNG, an animation however few frames it holds, and it sits before the image data, so a head always shows it.
 */
function png(b) {
  if (str(b, 12, 4) !== 'IHDR') return null;
  const width = u32be(b, 16), height = u32be(b, 20), colour = b[25];
  let alpha = colour === 4 || colour === 6;
  let animated = false;
  let frames = 1;
  let whole = false;
  // the chunk walk: length, type, data, CRC — 12 bytes plus the length of the data
  let at = 8;
  for (let steps = 0; at + 8 <= b.length && steps < 8192; steps += 1) {
    const len = u32be(b, at);
    const type = str(b, at + 4, 4);
    if (type === 'acTL') { animated = true; frames = 2; }
    // tRNS is the transparency chunk of palette (3), grey (0) and truecolour (2) pictures; colour types 4 and 6
    // carry an alpha channel without it.
    else if (type === 'tRNS' && (colour === 0 || colour === 2 || colour === 3)) alpha = true;
    const next = at + 12 + len;
    if (next <= at) return null; // every chunk must move the walk forward
    at = next;
    if (type === 'IEND') { whole = true; break; }
  }
  // A file that stops before its IEND was not walked to the end, and an animation may be what follows. An `acTL`
  // already said there is an animation, so an unfinished walk changes nothing about it.
  if (!whole && !animated) frames = 0;
  return { format: 'png', width, height, alpha, frames, animated };
}

/**
 * GIF: the block walk of the format itself, which is the only way to count frames. Every frame is an image descriptor
 * (`0x2C`); a graphic control extension (`0x21 0xF9`) belongs to the frame after it, and its transparent-colour flag —
 * not the palette — is what makes a GIF transparent. Two descriptors are an animation. The descriptor's own packed byte
 * is where a local colour table is announced, so the walk reads it there and not at the byte after the descriptor.
 */
function gif(b) {
  const width = u16(b, 6), height = u16(b, 8);
  let alpha = false;
  let frames = 0;
  let whole = false;
  let at = 13;
  if (b[10] & 0x80) at += 3 * (2 ** ((b[10] & 7) + 1)); // the global colour table
  for (let steps = 0; at < b.length && steps < 65536; steps += 1) {
    const before = at;
    const c = b[at];
    if (c === 0x2c) {
      frames += 1;
      at += 9; // the separator, the position and the edges
      if (at >= b.length) break;
      const packed = b[at]; // the descriptor's packed byte: a local colour table, if any, follows it
      at += 1;
      if (packed & 0x80) at += 3 * (2 ** ((packed & 7) + 1)); // a local colour table
      at += 1; // the LZW minimum code size
      while (at < b.length && b[at] !== 0) at += 1 + b[at]; // the image data, sub-block by sub-block
      at += 1;
    } else if (c === 0x21) {
      if (b[at + 1] === 0xf9 && b[at + 2] !== 0) alpha = alpha || !!(b[at + 3] & 1);
      at += 2;
      while (at < b.length && b[at] !== 0) at += 1 + b[at];
      at += 1;
    } else if (c === 0x3b) {
      whole = true; // the trailer: the whole file has been walked
      break;
    } else {
      return null; // not a GIF this can follow
    }
    if (at <= before) return null; // a malformed block never stalls the walk
  }
  // Without the trailer the walk stopped mid-file, and a GIF is the format most often animated: an unfinished count is
  // no count, and a still is never assumed.
  if (!whole) frames = 0;
  return { format: 'gif', width, height, alpha, frames, animated: frames >= 2 };
}

/**
 * WebP: the container's flags say everything. `VP8X` carries the canvas size, the alpha flag (0x10) and the animation
 * flag (0x02); `VP8L` is lossless and carries its own alpha flag — the 32 bits after its signature hold width-1 (bits
 * 0-13), height-1 (bits 14-27), alpha (bit 28) and the version (bits 29-31); plain `VP8 ` is lossy and states no edges
 * this reads without decoding it, so its edges are left to the composer's decoded picture.
 */
function webp(b) {
  let width = 0, height = 0, alpha = false, animated = false;
  let at = 12;
  let sawVp8 = false;
  for (let steps = 0; at + 8 <= b.length && steps < 65536; steps += 1) {
    const four = str(b, at, 4);
    const size = u32(b, at + 4);
    // RIFF chunk sizes are unsigned. Compute the payload end as a plain number and reject a chunk that runs past the
    // input: a signed bitwise round would turn 0xfffffff8 into -8 and stall here. The even pad byte is not part of the
    // size; a final odd chunk may legitimately end at the file's last byte without it.
    const end = at + 8 + size;
    if (end > b.length) return null;
    if (four === 'VP8X') {
      if (size < 10) return null;
      const flags = b[at + 8];
      alpha = !!(flags & 0x10);
      animated = !!(flags & 0x02);
      width = 1 + (b[at + 12] | (b[at + 13] << 8) | (b[at + 14] << 16));
      height = 1 + (b[at + 15] | (b[at + 16] << 8) | (b[at + 17] << 16));
    } else if (four === 'VP8L') {
      if (size < 5) return null;
      const bits = u32(b, at + 9);
      width = width || ((bits & 0x3fff) + 1);
      height = height || (((bits >> 14) & 0x3fff) + 1);
      alpha = alpha || !!(bits & 0x10000000);
    } else if (four === 'VP8 ') {
      sawVp8 = true;
    }
    at = end + (size & 1);
  }
  if (!width || !height) {
    // A plain lossy WebP states no edges here. That is not a failure: the composer draws the decoded picture and knows
    // its real edges, and [`fitPlan`] works from the byte share alone when the edges are unknown.
    if (!sawVp8) return null;
  }
  return { format: 'webp', width, height, alpha, frames: animated ? 2 : 1, animated };
}

/** JPEG: the marker walk to the first start-of-frame, which carries the edges. A JPEG has no alpha channel. */
function jpeg(b) {
  let at = 2;
  for (let steps = 0; at + 9 < b.length && steps < 1 << 20; steps += 1) {
    const before = at;
    if (b[at] !== 0xff) { at += 1; continue; }
    const marker = b[at + 1];
    if (marker === 0xd8 || marker === 0x01 || (marker >= 0xd0 && marker <= 0xd7)) { at += 2; continue; }
    if (marker === 0xda || marker === 0xd9) break; // the scan and the end: no frame header before them
    // every start of frame but the coding-table ones (DHT 0xC4, JPG 0xC8, DAC 0xCC)
    if (marker >= 0xc0 && marker <= 0xcf && marker !== 0xc4 && marker !== 0xc8 && marker !== 0xcc) {
      return { format: 'jpeg', width: u16be(b, at + 7), height: u16be(b, at + 5), alpha: false, frames: 1, animated: false };
    }
    const next = at + 2 + u16be(b, at + 2); // the segment length is big-endian too
    if (next <= before) break; // a malformed length never stalls the walk
    at = next;
  }
  return null;
}

/** BMP: the header's own width, height and bit count. A 32-bit BMP may carry alpha, so it is read as one that might. */
function bmp(b) {
  return { format: 'bmp', width: u32(b, 18) | 0, height: Math.abs(u32(b, 22) | 0), alpha: u16(b, 28) >= 32, frames: 1, animated: false };
}

/**
 * Whether a picture stays within `maxPixels` decoded pixels. Its head's edges are used when known, and the caller
 * passes the decoded edges once the picture is decoded (for a format whose head states none, or to check a head that
 * told the truth); unknown edges are not refused here.
 */
export function withinPixels(info, width, height, maxPixels) {
  const w = Number(width) || Number(info?.width) || 0;
  const h = Number(height) || Number(info?.height) || 0;
  if (!w || !h) return true;
  return w * h <= Number(maxPixels);
}

/**
 * What to do with a picture of `bytes` bytes when the chat may send `limit`: the plan for a smaller copy, or why there
 * is none. A plan is a *first* guess — the composer draws it, measures what came out and asks for [`nextPlan`] —
 * because no head says how much a picture will compress.
 *
 * @returns {{ ok: true, mime: string, edge: number, quality: number } | { ok: false, why: string }}
 *   `why` is `animation` (a copy would not stay an animation), `unknown` (its head could not be read, so nothing can
 *   be promised about it), `small` (even the shortest edge that is still a picture cannot get it under the limit) or
 *   `fits` (it is already within `limit`).
 */
export function fitPlan(info, bytes, limit) {
  const size = Number(bytes) || 0;
  const room = Number(limit) || 0;
  if (!info) return { ok: false, why: 'unknown' };
  // An animation is not made smaller: a canvas holds one frame, so a copy of it would be a still of a moving picture.
  if (info.animated) return { ok: false, why: 'animation' };
  if (info.frames !== 1) return { ok: false, why: 'unknown' };
  if (size <= room) return { ok: false, why: 'fits' };
  // Bytes go with the number of pixels, so the edge is scaled by the square root of the share that is needed. A copy
  // aims below the limit ([`MARGIN`]) so that one draw lands under it, and never below [`MIN_EDGE`]: a picture smaller
  // than that is not one anyone can read, and sending it would be worse than refusing.
  const target = Math.max(1, room * MARGIN);
  const edge = Math.max(info.width || 0, info.height || 0);
  const floor = Math.min(MIN_EDGE, edge || MIN_EDGE);
  const wanted = edge > 0 ? Math.min(MAX_EDGE, Math.max(floor, Math.floor(edge * Math.sqrt(target / size)))) : MAX_EDGE;
  // A picture whose edges are already at or below the shortest readable copy cannot be made smaller by shrinking: its
  // bytes are its detail, and only a draw can say whether a copy of it fits.
  if (edge > 0 && wanted >= edge) return { ok: false, why: 'small' };
  // A picture that may be transparent comes back as PNG, which keeps the alpha channel; JPEG would put it on white.
  return { ok: true, mime: info.alpha ? 'image/png' : 'image/jpeg', edge: wanted, quality: QUALITY[0] };
}

/**
 * The next try, when the copy that was drawn is still over the limit: a shorter edge and the next quality down, or
 * `null` when there is nothing left to try — the point at which the composer stops and says so rather than sending a
 * copy that is too small to be worth anything.
 */
export function nextPlan(plan, bytes, limit) {
  if (!plan?.ok) return null;
  const size = Number(bytes) || 0;
  const target = Math.max(1, (Number(limit) || 0) * MARGIN);
  if (!(size > 0) || size <= target) return null;
  const edge = Math.max(MIN_EDGE, Math.floor(Math.min(plan.edge, MAX_EDGE) * Math.sqrt(target / size) * 0.95));
  if (edge >= plan.edge) return null;
  const step = QUALITY.indexOf(plan.quality);
  const quality = QUALITY[Math.min(QUALITY.length - 1, (step < 0 ? 0 : step) + 1)];
  // The last quality at the shortest edge that is still a picture: below that there is nothing left to give.
  if (edge <= MIN_EDGE && quality === QUALITY[QUALITY.length - 1]) return null;
  return { ...plan, edge, quality };
}

/**
 * The bytes a `data:` URL's base64 payload stands for, or `null` when it is not a `data:...;base64,` URL. The padding is
 * not a byte: 70 bytes are 96 characters with `==`, not 72. This is the same reading `plinth_engines::attachments::
 * base64_bytes` makes of what the page sends, so a copy the composer measures here is measured there the same way, and
 * the shrinking loop can tell what a drawn copy came out to.
 */
export function encodedBytes(url) {
  const s = String(url ?? '');
  if (!s.startsWith('data:')) return null;
  const at = s.indexOf(',');
  if (at < 0) return null;
  const media = s.slice(5, at);
  if (!media.endsWith(';base64') || media.length <= ';base64'.length) return null;
  const payload = s.slice(at + 1);
  if (!payload) return null;
  let pad = 0;
  for (let i = payload.length - 1; i >= 0 && payload[i] === '=' && pad < 2; i -= 1) pad += 1;
  return Math.max(0, Math.floor(payload.length / 4) * 3 - pad);
}

/**
 * The words the composer shows for a picture that could not be made smaller, as a catalog key and its parameters.
 * `why` is one of [`fitPlan`]'s reasons; `name`, `size` and `limit` are the picture's own.
 */
export function unfitProblem(why, { name, size, limit }) {
  return { key: 'chat.attach_image_too_large', params: { name, size, limit, why } };
}