// The desktop pet caption window page. It only paints the current turn's user/model captions next to
// the pet; the main window owns capture, timing and the six-second hold, and the backend owns the
// click-through window. Reuses the Live caption view so reveal, pruning and reduced motion match.
import { api, listen } from './api.js';
import { createCaptionView } from './live/captions.js';

const root = document.getElementById('pet-captions');
const bubbles = document.getElementById('pet-captions-bubbles');
const userWrap = document.getElementById('pet-bubble-user-wrap');
const modelWrap = document.getElementById('pet-bubble-model-wrap');
const userText = document.getElementById('pet-bubble-user-text');
const modelText = document.getElementById('pet-bubble-model-text');
const tail = modelWrap.querySelector('.pet-bubble-tail');
const userView = createCaptionView();
const modelView = createCaptionView();
let lastKey = '';
let tailFraction = 0.5;
let currentReduced = false;
let lastHoles = '';

function placeTail() {
  if (!tail || modelWrap.hidden) return;
  const area = bubbles.getBoundingClientRect();
  const wrap = modelWrap.getBoundingClientRect();
  const center = area.left + area.width * tailFraction;
  const min = wrap.left + Math.min(18, wrap.width / 2);
  const max = wrap.right - Math.min(18, wrap.width / 2);
  const target = Math.max(min, Math.min(max, center));
  modelWrap.style.setProperty('--pet-tail-left', `${Math.round((target - wrap.left - 7) * 100) / 100}px`);
}

function reportHoles() {
  const rects = [];
  if (!bubbles.hidden) {
    for (const el of [userWrap, modelWrap]) {
      if (el.hidden) continue;
      const r = el.getBoundingClientRect();
      if (r.width > 0 && r.height > 0) rects.push([r.x, r.y, r.width, r.height].map((v) => Math.round(v * 100) / 100));
    }
    if (tail && getComputedStyle(tail).display !== 'none') {
      const r = tail.getBoundingClientRect();
      if (r.width > 0 && r.height > 0) rects.push([r.x, r.y, r.width, r.height].map((v) => Math.round(v * 100) / 100));
    }
  }
  const key = JSON.stringify(rects);
  if (key === lastHoles) return;
  lastHoles = key;
  void api.petSetCaptionHoles(rects).catch(() => {});
}

function applyTheme(theme) {
  if (theme === 'light' || theme === 'dark') document.documentElement.dataset.theme = theme;
  else document.documentElement.removeAttribute('data-theme');
}

function apply(state) {
  const s = state && typeof state === 'object' ? state : {};
  const reduced = !!s.reducedMotion;
  const enabled = s.enabled !== false;
  const user = enabled ? String(s.user ?? '').trim() : '';
  const model = enabled ? String(s.model ?? '').trim() : '';
  const leaving = !!s.leaving && !!(user || model);
  const placement = s.placement === 'below' ? 'below' : 'above';
  const theme = s.theme || 'system';
  const tailX = typeof s.tailX === 'number' && Number.isFinite(s.tailX) ? Math.min(0.98, Math.max(0.02, s.tailX)) : 0.5;
  const replyMax = typeof s.replyMax === 'number' && Number.isFinite(s.replyMax) && s.replyMax > 0 ? Math.floor(s.replyMax) : 0;
  const key = JSON.stringify([user, model, leaving, placement, tailX, replyMax, theme, s.lang || '', reduced, enabled]);
  if (key === lastKey) return;
  lastKey = key;
  applyTheme(theme);
  if (typeof s.lang === 'string' && s.lang) document.documentElement.lang = s.lang;
  currentReduced = reduced;
  root.dataset.reduced = reduced ? 'true' : 'false';
  root.dataset.placement = placement;
  tailFraction = tailX;
  root.classList.toggle('is-leaving', leaving);
  modelWrap.style.maxWidth = replyMax ? `${replyMax}px` : '';
  const hasUser = !!user;
  const hasModel = !!model;
  bubbles.hidden = !hasUser && !hasModel;
  userWrap.hidden = !hasUser;
  modelWrap.hidden = !hasModel;
  if (hasUser) userView.update(userText, { text: user, className: 'pet-bubble-content' }, { reducedMotion: reduced });
  else userView.update(userText, { text: '' }, { reducedMotion: reduced });
  if (hasModel) modelView.update(modelText, { text: model, className: 'pet-bubble-content' }, { reducedMotion: reduced });
  else modelView.update(modelText, { text: '' }, { reducedMotion: reduced });
  placeTail();
  reportHoles();
}

function relayoutBubbles() {
  userView.relayout({ reducedMotion: currentReduced, instant: true });
  modelView.relayout({ reducedMotion: currentReduced, instant: true });
  placeTail();
  reportHoles();
}

window.addEventListener('resize', relayoutBubbles);


void listen('pet://captions', apply).catch(() => {});
void api.petCaptionsState().then(apply).catch(() => {});
