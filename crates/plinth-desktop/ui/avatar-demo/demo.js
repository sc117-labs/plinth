// Standalone demo for the 117 pixel avatar module. No Tauri, no backend: buttons pick a state, the
// slider feeds the audio level, and the canvas is drawn by the same renderer the Live page uses.
// The animation loop stops when the page is hidden (visibilitychange) and when reduced motion is on.
import { createAvatarRenderer, AVATAR_MODES, LONG_IDLE_MS } from '../js/avatar/index.js';

const STATES = [
  ['idle', 'idle'],
  ['callStart', 'call start'],
  ['downloading', 'downloading'],
  ['listening', 'listening'],
  ['speaking', 'speaking'],
  ['search', 'web search'],
  ['thinking', 'thinking'],
  ['work', 'Pi work'],
  ['success', 'success'],
  ['error', 'error'],
  ['sleep', 'muted / sleep'],
  ['callEnd', 'call end'],
  ['jump', 'click / jump'],
  ['drag', 'dragging'],
  ['land', 'landing'],
];

const $ = (sel) => document.querySelector(sel);
const canvas = $('#avatar-canvas');
const renderer = createAvatarRenderer({ canvas, seed: 117 });
const params = new URLSearchParams(location.search);
const initialMode = AVATAR_MODES.includes(params.get('mode')) ? params.get('mode') : 'idle';
let mode = initialMode;
let level = Math.min(1, Math.max(0, Number(params.get('level')) || 0));
let variant = 0;
let modeStart = performance.now();
let raf = 0;
let loopRunning = false;
let lastT = 0;
const reduced = globalThis.matchMedia?.('(prefers-reduced-motion: reduce)') || null;

const stateBox = $('#states');
const buttons = [];
for (const [id, label] of STATES) {
  const b = document.createElement('button');
  b.type = 'button';
  b.className = 'state-btn';
  b.dataset.mode = id;
  b.textContent = label;
  b.setAttribute('aria-pressed', id === mode ? 'true' : 'false');
  b.addEventListener('click', () => {
    mode = id;
    modeStart = performance.now();
    if (id === 'success') variant += 1;
    for (const btn of buttons) btn.setAttribute('aria-pressed', btn.dataset.mode === mode ? 'true' : 'false');
    if (!wantsLoop()) paint(performance.now());
  });
  buttons.push(b);
  stateBox.append(b);
}
const longIdle = document.createElement('button');
longIdle.type = 'button';
longIdle.className = 'state-btn';
longIdle.textContent = 'long idle';
longIdle.title = `idle for ${Math.round(LONG_IDLE_MS / 1000)} s`;
longIdle.addEventListener('click', () => {
  mode = 'idle';
  modeStart = performance.now() - LONG_IDLE_MS;
  for (const btn of buttons) btn.setAttribute('aria-pressed', 'false');
  if (!wantsLoop()) paint(performance.now());
});
stateBox.append(longIdle);

const levelInput = $('#level');
const levelOut = $('#level-out');
levelInput.value = String(level);
levelOut.textContent = level.toFixed(2);
levelInput.addEventListener('input', () => {
  level = Math.min(1, Math.max(0, Number(levelInput.value) || 0));
  levelOut.textContent = level.toFixed(2);
  if (!wantsLoop()) paint(performance.now());
});

function wantsLoop() {
  return !document.hidden && !reduced?.matches;
}

function paint(ts) {
  lastT = ts;
  const t = Math.max(0, ts - modeStart);
  const result = renderer.draw({ mode, t, level, variant, reducedMotion: !!reduced?.matches }, { width: 368, height: 388 });
  $('#dbg-frame').textContent = result.pose.frame;
  $('#dbg-pos').textContent = `${result.pose.dx}, ${result.pose.dy}`;
  $('#dbg-still').textContent = result.pose.still ? 'yes' : 'no';
  if (result.layout) {
    $('#dbg-scale').textContent = `${result.layout.scale}×`;
    $('#dbg-dpr').textContent = String(result.layout.dpr);
    $('#dbg-backing').textContent = `${result.layout.width}×${result.layout.height}`;
    $('#dbg-css').textContent = `${result.layout.cssWidth.toFixed(1)}×${result.layout.cssHeight.toFixed(1)}`;
  }
  $('#dbg-reduced').textContent = reduced?.matches ? 'yes (still)' : 'no';
}

function tick(ts) {
  raf = 0;
  paint(ts);
  if (wantsLoop()) {
    raf = requestAnimationFrame(tick);
  } else {
    loopRunning = false;
    $('#loop-state').textContent = document.hidden ? 'animation loop: stopped (page hidden)' : 'animation loop: stopped (reduced motion)';
  }
}

function syncLoop() {
  $('#dbg-reduced').textContent = reduced?.matches ? 'yes (still)' : 'no';
  if (wantsLoop()) {
    if (!raf) {
      raf = requestAnimationFrame(tick);
      loopRunning = true;
      $('#loop-state').textContent = 'animation loop: running';
    }
  } else {
    if (raf) { cancelAnimationFrame(raf); raf = 0; }
    loopRunning = false;
    paint(performance.now());
    $('#loop-state').textContent = document.hidden ? 'animation loop: stopped (page hidden)' : 'animation loop: stopped (reduced motion)';
  }
}

document.addEventListener('visibilitychange', syncLoop);
reduced?.addEventListener?.('change', syncLoop);

// Enlarged mouth-frame previews, drawn by the same renderer from the idle cell and its pixel patches.
const previews = [
  ['idle', 'idle', 'closed smile (sheet frame)'],
  ['talk1', 'talk1', 'small open mouth · 7 changed pixels'],
  ['talk2', 'talk2', 'wide open mouth · 11 changed pixels'],
];
for (const [frame, title, note] of previews) {
  const card = document.createElement('article');
  card.className = 'mouth-card';
  const heading = document.createElement('h3');
  heading.textContent = title;
  const c = document.createElement('canvas');
  c.className = 'mouth-canvas';
  c.width = 92 * 5;
  c.height = 97 * 5;
  c.setAttribute('aria-label', `${title} frame at 5x`);
  const r = createAvatarRenderer({ canvas: c, seed: 117 });
  const box = { width: 460, height: 485 };
  r.load().then(() => r.drawFrame(frame, box)).catch(() => {});
  const cap = document.createElement('p');
  cap.textContent = note;
  card.append(heading, c, cap);
  $('#mouth-grid').append(card);
}

renderer.load().catch(() => {});
syncLoop();
void loopRunning;
void lastT;
