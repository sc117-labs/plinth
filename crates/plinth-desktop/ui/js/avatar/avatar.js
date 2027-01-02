// Self-contained pixel avatar logic: state in, pixels out.
//
// `avatarPose` is pure: give it a mode, the milliseconds since that mode began and an optional audio
// level (0..1), and it returns the sprite frame name plus whole-sprite-pixel offsets. No DOM, no
// timer, no randomness that cannot be seeded; node tests cover the timeline and the Live screen
// only has to feed it state. `layoutCanvas` and `snapCssOffset` keep every drawn pixel an integer
// number of device pixels for devicePixelRatio 1, 1.25, 1.5 and 2.

import { CELL_W, CELL_H, hasFrame } from './sheet.js';
import { ART_W, ART_H, RIPPLE, rippleFrameIndex } from './floor.js';

export const AVATAR_MODES = Object.freeze([
  'idle', 'callStart', 'downloading', 'listening', 'speaking', 'search', 'thinking', 'work',
  'success', 'error', 'sleep', 'callEnd', 'jump', 'drag', 'land',
]);

/** After this long without a call or a change, idle swaps to the sleeping frames. */
export const LONG_IDLE_MS = 45000;

export const TIMING = Object.freeze({
  blinkCycle: 3600,
  blinkJitter: 2500,
  blinkDuration: 140,
  glanceCycle: 8200,
  glanceJitter: 5000,
  glanceDuration: 900,
  waveMs: 150,
  chipMs: 220,
  searchMs: 450,
  sleepMs: 650,
  successMs: 750,
  errorStartleMs: 600,
  bowMs: 900,
  jumpMs: 110,
  dragMs: 170,
  landMs: 450,
  swayMs: 180,
  speakRippleMs: 1200,
  listenRippleMs: 1500,
});

export const SPEAK_LEVEL = Object.freeze({ mouth: 0.06, wide: 0.45, loud: 0.7, bob: 0.7 });
export const LISTEN_LEVEL = Object.freeze({ awake: 0.06, loud: 0.75, bob: 0.3, bobHigh: 0.65 });

/** One fixed, still frame per state for prefers-reduced-motion. */
export const STATIC_FRAMES = Object.freeze({
  idle: 'idle',
  callStart: 'wave1',
  downloading: 'chip1',
  listening: 'idle',
  speaking: 'talk1',
  search: 'lookL',
  thinking: 'think',
  work: 'write',
  success: 'thumb',
  error: 'drag4',
  sleep: 'sleep1',
  callEnd: 'bow',
  jump: 'jump1',
  drag: 'drag1',
  land: 'drag4',
});

const WAVE_FRAMES = Object.freeze(['wave1', 'wave2', 'wave3', 'wave4']);
const CHIP_FRAMES = Object.freeze(['chip1', 'chip2', 'chip3', 'chip4']);
const JUMP_FRAMES = Object.freeze(['jump1', 'jump2', 'jump3', 'jump4']);
const SLEEP_FRAMES = Object.freeze(['sleep1', 'sleep2', 'sleep3', 'sleep4']);
const DRAG_FRAMES = Object.freeze(['drag1', 'drag2', 'drag3']);
const GLANCES = Object.freeze(['lookL', 'lookR', 'lookUp']);

function finite(value, fallback = 0) {
  const n = Number(value);
  return Number.isFinite(n) ? n : fallback;
}

function clamp01(value) {
  return Math.min(1, Math.max(0, finite(value, 0)));
}

function hash01(n, seed) {
  let x = Math.imul((n ^ seed) >>> 0, 0x9e3779b1);
  x ^= x >>> 15;
  x = Math.imul(x, 0x85ebca6b);
  x ^= x >>> 13;
  return (x >>> 0) / 4294967296;
}

function cycleWindow(t, cycle, jitter, duration, seed, salt) {
  const k = Math.floor(t / cycle);
  const start = k * cycle + hash01(k, seed ^ salt) * jitter;
  return { k, active: t >= start && t < start + duration };
}

/** The idle pose at time t: blink on a jittered short cycle, a look left/right/up occasionally. */
export function idleFrame(t, seed = 117) {
  const time = Math.max(0, finite(t, 0));
  const s = finite(seed, 117) >>> 0;
  if (cycleWindow(time, TIMING.blinkCycle, TIMING.blinkJitter, TIMING.blinkDuration, s, 0x51f15e).active) return 'blink';
  const glance = cycleWindow(time, TIMING.glanceCycle, TIMING.glanceJitter, TIMING.glanceDuration, s, 0xa11ce);
  if (glance.active) return GLANCES[(glance.k + s) % GLANCES.length];
  return 'idle';
}

function sleepFrame(t) {
  return SLEEP_FRAMES[Math.floor(Math.max(0, finite(t, 0)) / TIMING.sleepMs) % SLEEP_FRAMES.length];
}

function fixedPose(mode, frame, dx = 0, dy = 0, still = false, extra = {}) {
  if (!hasFrame(frame)) throw new RangeError(`avatarPose produced unknown frame: ${frame}`);
  return {
    mode,
    frame,
    dx: Math.trunc(finite(dx, 0)),
    dy: Math.trunc(finite(dy, 0)),
    still,
    sway: Math.trunc(finite(extra.sway, 0)),
    ripple: Array.isArray(extra.ripple) ? extra.ripple : [],
    rippleStrength: Math.max(0, Math.min(1, finite(extra.rippleStrength, 0))),
  };
}

function mouthFrame(level) {
  if (level < SPEAK_LEVEL.mouth) return 'idle';
  if (level < SPEAK_LEVEL.wide) return 'talk1';
  return 'talk2';
}

/** Listening stands still and only blinks now and then (no looks or bob). */
export function blinkFrame(t, seed = 117) {
  const time = Math.max(0, finite(t, 0));
  const s = finite(seed, 117) >>> 0;
  return cycleWindow(time, TIMING.blinkCycle, TIMING.blinkJitter, TIMING.blinkDuration, s, 0x51f15e).active ? 'blink' : 'idle';
}

/**
 * State in, pixels out.
 * input: { mode, t, level, seed, reducedMotion, variant }
 *  - mode: one of AVATAR_MODES (unknown -> idle)
 *  - t: milliseconds since the current mode began (for idle, since the page/avatar became idle)
 *  - level: 0..1 audio level (microphone while listening, playback while speaking)
 *  - seed: deterministic idle schedule seed
 *  - variant: bumps the success order (even thumb then heart, odd heart then thumb)
 * returns { mode, frame, dx, dy, still }
 */
export function avatarPose(input = {}) {
  const rawMode = typeof input.mode === 'string' ? input.mode : 'idle';
  const mode = AVATAR_MODES.includes(rawMode) ? rawMode : 'idle';
  const t = Math.max(0, finite(input.t, 0));
  const seed = finite(input.seed, 117) >>> 0;
  const level = clamp01(input.level);

  if (input.reducedMotion) {
    if (mode === 'speaking') return fixedPose(mode, mouthFrame(level), 0, 0, true);
    if (mode === 'listening') return fixedPose(mode, 'idle', 0, 0, true);
    return fixedPose(mode, STATIC_FRAMES[mode], 0, 0, true);
  }

  switch (mode) {
    case 'callStart':
      return fixedPose(mode, WAVE_FRAMES[Math.floor(t / TIMING.waveMs) % WAVE_FRAMES.length]);
    case 'downloading':
      return fixedPose(mode, CHIP_FRAMES[Math.floor(t / TIMING.chipMs) % CHIP_FRAMES.length]);
    case 'search':
      return fixedPose(mode, Math.floor(t / TIMING.searchMs) % 2 === 0 ? 'lookL' : 'lookR');
    case 'thinking':
      return fixedPose(mode, 'think');
    case 'work':
      return fixedPose(mode, 'write');
    case 'success': {
      const first = finite(input.variant, 0) % 2 === 0 ? 'thumb' : 'heart';
      const second = first === 'thumb' ? 'heart' : 'thumb';
      if (t < TIMING.successMs) return fixedPose(mode, first);
      if (t < TIMING.successMs * 2) return fixedPose(mode, second);
      return fixedPose(mode, 'idle');
    }
    case 'error':
      return fixedPose(mode, t < TIMING.errorStartleMs ? 'startle' : 'drag4');
    case 'sleep':
      return fixedPose(mode, sleepFrame(t));
    case 'callEnd':
      return fixedPose(mode, t < TIMING.bowMs ? 'bow' : 'idle');
    case 'jump':
      if (t >= TIMING.jumpMs * JUMP_FRAMES.length) return fixedPose(mode, 'idle');
      return fixedPose(mode, JUMP_FRAMES[Math.floor(t / TIMING.jumpMs)]);
    case 'drag':
      return fixedPose(mode, DRAG_FRAMES[Math.floor(t / TIMING.dragMs) % DRAG_FRAMES.length]);
    case 'land':
      return fixedPose(mode, t < TIMING.landMs ? 'drag4' : 'idle');
    case 'speaking': {
      const frame = mouthFrame(level);
      const sway = [-1, 0, 1, 0][Math.floor(t / TIMING.swayMs) % 4];
      const i = rippleFrameIndex(t, TIMING.speakRippleMs, false);
      const ripple = [i];
      if (level >= SPEAK_LEVEL.loud) ripple.push((i + 3) % RIPPLE.frames);
      return fixedPose(mode, frame, 0, frame === 'talk2' ? -1 : 0, false, { sway, ripple, rippleStrength: 1 });
    }
    case 'listening': {
      const strength = clamp01(level);
      const ripple = strength > 0 ? [rippleFrameIndex(t, TIMING.listenRippleMs, true)] : [];
      return fixedPose(mode, blinkFrame(t, seed), 0, 0, false, { ripple, rippleStrength: strength });
    }
    case 'idle':
    default:
      // Idle stays still with only the platform: no running animation, so idle CPU stays near zero.
      return fixedPose('idle', 'idle');
  }
}

/** Integer art-pixel scale that fits `availWidth/Height` CSS px into whole device pixels. */
export function fitScale(availWidthCss, availHeightCss, dpr = 1, cellW = CELL_W, cellH = CELL_H) {
  const ratio = finite(dpr, 1) > 0 ? finite(dpr, 1) : 1;
  const w = Math.max(0, finite(availWidthCss, 0)) * ratio;
  const h = Math.max(0, finite(availHeightCss, 0)) * ratio;
  return Math.max(1, Math.floor(Math.min(w / cellW, h / cellH)));
}

/**
 * Canvas backing store and CSS size for a box. The backing store is always `CELL_W*scale` by
 * `CELL_H*scale` device pixels; the CSS size is that divided by dpr, so the browser does not
 * resample the canvas at 125% or 150% display scaling.
 */
export function layoutCanvas(availWidthCss, availHeightCss, dpr = 1) {
  const ratio = finite(dpr, 1) > 0 ? finite(dpr, 1) : 1;
  const scale = fitScale(availWidthCss, availHeightCss, ratio);
  // Scale still fits the 72x88 sprite cell in the box; the canvas art box adds room around it
  // for the floor platform and the largest ripple so nothing is clipped.
  const width = ART_W * scale;
  const height = ART_H * scale;
  return {
    scale, width, height, cssWidth: width / ratio, cssHeight: height / ratio, dpr: ratio,
    cellWidth: CELL_W * scale, cellHeight: CELL_H * scale,
    cellCssWidth: (CELL_W * scale) / ratio, cellCssHeight: (CELL_H * scale) / ratio,
  };
}

/**
 * Snap a CSS-pixel drag offset to a whole art pixel in device pixels. The result multiplied by dpr
 * is an exact multiple of `scale`, so moved pixels land on the device-pixel grid.
 */
export function snapCssOffset(cssPx, scale, dpr = 1) {
  const ratio = finite(dpr, 1) > 0 ? finite(dpr, 1) : 1;
  const s = Math.max(1, Math.trunc(finite(scale, 1)));
  const device = finite(cssPx, 0) * ratio;
  const artPixels = Math.round(device / s);
  return (artPixels * s) / ratio;
}

/** Whether the animation loop should run. Hidden pages and reduced motion never animate. */
export function avatarLoopActive({ hidden = false, reducedMotion = false } = {}) {
  return !hidden && !reducedMotion;
}
