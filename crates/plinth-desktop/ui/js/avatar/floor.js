// Floor effects for the 117 pixel avatar: a pixelated platform under her feet and the stepped
// outward/inward ripple rings. All coordinates are sprite art pixels in the 72x88 cell, with the
// canvas art box widened below/around the cell so the largest ripple is never clipped.
import { CELL_W, CELL_H, BASELINE } from './sheet.js';

/** Art canvas bounds around the 72x88 sprite cell; the 46x11 max ripple reaches x-10..81, y75..96. */
export const ART_LEFT = -10;
export const ART_TOP = 0;
export const ART_W = 92;
export const ART_H = 97;

export const PLATFORM = Object.freeze({
  cx: 36,
  cy: BASELINE,
  rx: 22,
  ry: 4.5,
  fill: Object.freeze([14, 100, 243, 0.35]),
  rim: Object.freeze([14, 100, 243, 0.86]),
});

export const RIPPLE = Object.freeze({
  cx: 36,
  cy: BASELINE,
  frames: 6,
  rx0: 16,
  drx: 6,
  ry0: 3,
  dry: 1.6,
  alphaStep: 40,
  color: Object.freeze([19, 206, 248]),
  // On a light desktop the bright cyan loses contrast over white; a darker cyan keeps it visible.
  lightColor: Object.freeze([8, 126, 158]),
});

/** Radius and base alpha of one discrete ripple step (0..5). */
export function rippleShape(index) {
  const i = Math.max(0, Math.min(RIPPLE.frames - 1, Math.trunc(Number(index) || 0)));
  return {
    rx: RIPPLE.rx0 + RIPPLE.drx * i,
    ry: RIPPLE.ry0 + RIPPLE.dry * i,
    alpha: (255 - RIPPLE.alphaStep * i) / 255,
  };
}

/** Stepped ripple frame index for elapsed time, outward or inward (reverse). */
export function rippleFrameIndex(t, cycleMs, reverse = false) {
  const cycle = Math.max(1, Number(cycleMs) || 1);
  const phase = ((Math.max(0, Number(t) || 0) % cycle) / cycle);
  const step = Math.min(RIPPLE.frames - 1, Math.floor(phase * RIPPLE.frames));
  return reverse ? RIPPLE.frames - 1 - step : step;
}

function inEllipse(x, y, cx, cy, rx, ry) {
  if (!(rx > 0) || !(ry > 0)) return false;
  const nx = (x + 0.5 - cx) / rx;
  const ny = (y + 0.5 - cy) / ry;
  return nx * nx + ny * ny <= 1 + 1e-9;
}

function ellipsePixels(cx, cy, rx, ry) {
  const out = [];
  const x0 = Math.floor(cx - rx - 1);
  const x1 = Math.ceil(cx + rx + 1);
  const y0 = Math.floor(cy - ry - 1);
  const y1 = Math.ceil(cy + ry + 1);
  for (let y = y0; y <= y1; y += 1) {
    for (let x = x0; x <= x1; x += 1) {
      if (inEllipse(x, y, cx, cy, rx, ry)) out.push({ x, y });
    }
  }
  return out;
}

/** Fill and 1 art-pixel rim pixels of the platform ellipse. */
export function platformPixels() {
  const fill = ellipsePixels(PLATFORM.cx, PLATFORM.cy, PLATFORM.rx, PLATFORM.ry);
  const inner = new Set(ellipsePixels(PLATFORM.cx, PLATFORM.cy, PLATFORM.rx - 1, PLATFORM.ry - 1).map((p) => `${p.x},${p.y}`));
  const rim = fill.filter((p) => !inner.has(`${p.x},${p.y}`));
  return { fill, rim };
}

/** 1 art-pixel ellipse outline pixels of ripple frame `index`. */
export function ripplePixels(index) {
  const { rx, ry } = rippleShape(index);
  const outer = ellipsePixels(RIPPLE.cx, RIPPLE.cy, rx, ry);
  const inner = new Set(ellipsePixels(RIPPLE.cx, RIPPLE.cy, Math.max(0.5, rx - 1), Math.max(0.5, ry - 1)).map((p) => `${p.x},${p.y}`));
  return outer.filter((p) => !inner.has(`${p.x},${p.y}`));
}

const PLATFORM_CACHE = platformPixels();
const RIPPLE_CACHE = Array.from({ length: RIPPLE.frames }, (_, i) => ripplePixels(i));
export const PLATFORM_PIXELS = Object.freeze(PLATFORM_CACHE);
export const RIPPLE_FRAME_PIXELS = Object.freeze(RIPPLE_CACHE);

/**
 * Moves the top curl (rows 0..17, columns 0..39 of the 72x88 cell) one art pixel left or right
 * while keeping the rest of the frame intact. The seam at the head keeps its original boundary
 * pixel when a left shift would otherwise open a gap.
 */
export function swayCurlPixels(source, width = CELL_W, height = CELL_H, sway = 0) {
  const out = new Uint8ClampedArray(source);
  const dx = Math.trunc(Number(sway) || 0);
  if (!dx || width !== CELL_W || height !== CELL_H) return out;
  const rows = 18;
  const cols = 40;
  const at = (x, y) => (y * width + x) * 4;
  const opaque = (data, x, y) => x >= 0 && x < width && y >= 0 && y < height && data[at(x, y) + 3] > 0;
  // Clear the sway region first, then draw the shifted opaque pixels.
  for (let y = 0; y < rows; y += 1) {
    for (let x = 0; x < cols; x += 1) {
      const i = at(x, y);
      out[i] = 0; out[i + 1] = 0; out[i + 2] = 0; out[i + 3] = 0;
    }
  }
  for (let y = 0; y < rows; y += 1) {
    for (let sx = 0; sx < cols; sx += 1) {
      const tx = sx + dx;
      if (tx < 0 || tx >= width) continue;
      const si = at(sx, y);
      if (source[si + 3] === 0) continue;
      const ti = at(tx, y);
      out[ti] = source[si];
      out[ti + 1] = source[si + 1];
      out[ti + 2] = source[si + 2];
      out[ti + 3] = source[si + 3];
    }
  }
  if (dx < 0) {
    // The curl connects to the head around x=39/40; keep that boundary pixel so no hole opens.
    for (let y = 0; y < rows; y += 1) {
      if (opaque(source, 39, y) && opaque(source, 40, y)) {
        const si = at(39, y);
        const ti = at(39, y);
        out[ti] = source[si];
        out[ti + 1] = source[si + 1];
        out[ti + 2] = source[si + 2];
        out[ti + 3] = source[si + 3];
      }
    }
  }
  return out;
}

/** CSS rgba string for a floor colour and alpha (0..1). */
export function rgba([r, g, b], alpha) {
  return `rgba(${r}, ${g}, ${b}, ${Math.max(0, Math.min(1, Number(alpha) || 0)).toFixed(4)})`;
}
