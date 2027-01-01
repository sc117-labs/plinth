// The 117 pixel character sheet: cell geometry, named frames from 117-sprite.json, and the two
// mouth-open frames derived from the idle cell with a few same-palette pixels. Pure data and
// lookups only, no DOM, so tests can import this under node.

export const CELL_W = 72;
export const CELL_H = 88;
export const BASELINE = 86;
export const COLS = 8;
export const ROWS = 5;

/** Frame name -> [column, row] on 117-sprite.png. Keep in sync with 117-sprite.json (tested). */
export const FRAMES = Object.freeze({
  idle: [0, 0],
  half: [1, 0],
  blink: [2, 0],
  lookL: [3, 0],
  lookR: [4, 0],
  lookUp: [5, 0],
  bow: [6, 0],
  think: [7, 0],
  walk1: [0, 1],
  walk2: [1, 1],
  walk3: [2, 1],
  walk4: [3, 1],
  wave1: [4, 1],
  wave2: [5, 1],
  wave3: [6, 1],
  wave4: [7, 1],
  jump1: [0, 2],
  jump2: [1, 2],
  jump3: [2, 2],
  jump4: [3, 2],
  chip1: [4, 2],
  chip2: [5, 2],
  chip3: [6, 2],
  chip4: [7, 2],
  heart: [0, 3],
  wink: [1, 3],
  pointL: [2, 3],
  thumb: [3, 3],
  write: [4, 3],
  startle: [5, 3],
  pout: [6, 3],
  poutAway: [7, 3],
  sleep1: [0, 4],
  sleep2: [1, 4],
  sleep3: [2, 4],
  sleep4: [3, 4],
  drag1: [4, 4],
  drag2: [5, 4],
  drag3: [6, 4],
  drag4: [7, 4],
});

/** Colours already present in 117-sprite.png, used by the derived mouth frames. */
export const MOUTH_PALETTE = Object.freeze({
  skin: Object.freeze([251, 228, 213, 255]),
  mouth: Object.freeze([87, 46, 48, 255]),
  inner: Object.freeze([240, 190, 176, 255]),
});

const px = (x, y, rgba) => Object.freeze({ x, y, rgba });

// idle's closed smile is M at (32,48),(36,48),(33..35,49). Replace those pixels and a few around
// them: talk1 is a small open mouth (6 changed pixels), talk2 a wider open mouth (11 changed).
const TALK1 = Object.freeze([
  px(32, 48, MOUTH_PALETTE.skin),
  px(36, 48, MOUTH_PALETTE.skin),
  px(33, 48, MOUTH_PALETTE.mouth),
  px(34, 48, MOUTH_PALETTE.mouth),
  px(35, 48, MOUTH_PALETTE.mouth),
  px(34, 49, MOUTH_PALETTE.inner),
]);

const TALK2 = Object.freeze([
  px(33, 48, MOUTH_PALETTE.mouth),
  px(34, 48, MOUTH_PALETTE.mouth),
  px(35, 48, MOUTH_PALETTE.mouth),
  px(32, 49, MOUTH_PALETTE.mouth),
  px(33, 49, MOUTH_PALETTE.inner),
  px(34, 49, MOUTH_PALETTE.inner),
  px(35, 49, MOUTH_PALETTE.inner),
  px(36, 49, MOUTH_PALETTE.mouth),
  px(33, 50, MOUTH_PALETTE.mouth),
  px(34, 50, MOUTH_PALETTE.mouth),
  px(35, 50, MOUTH_PALETTE.mouth),
]);

/** Frames painted as one base cell plus an overlay of full palette pixels. */
export const DERIVED_FRAMES = Object.freeze({
  talk1: Object.freeze({ base: 'idle', overlay: TALK1 }),
  talk2: Object.freeze({ base: 'idle', overlay: TALK2 }),
});

export const ALL_FRAMES = Object.freeze([...Object.keys(FRAMES), ...Object.keys(DERIVED_FRAMES)]);

export function hasFrame(name) {
  return Object.hasOwn(FRAMES, name) || Object.hasOwn(DERIVED_FRAMES, name);
}

/** Name -> { name, cell: [col, row], base: [col, row], overlay: array | null }. */
export function resolveFrame(name) {
  if (Object.hasOwn(FRAMES, name)) {
    const cell = FRAMES[name];
    return { name, cell, base: cell, overlay: null };
  }
  const derived = DERIVED_FRAMES[name];
  if (!derived) throw new RangeError(`unknown avatar frame: ${name}`);
  const base = FRAMES[derived.base];
  return { name, cell: base, base, overlay: derived.overlay };
}

export function cssColor([r, g, b, a = 255]) {
  return a === 255 ? `rgb(${r} ${g} ${b})` : `rgba(${r} ${g} ${b} ${a / 255})`;
}

// Resolved against the module URL so the demo page, the Live page and a packaged app all find the
// committed 1x sheet without hard-coded absolute paths.
export const SHEET_URL = new URL('../../assets/pixel-avatar/117-sprite.png', import.meta.url).href;
export const SPRITE_JSON_URL = new URL('../../assets/pixel-avatar/117-sprite.json', import.meta.url).href;
