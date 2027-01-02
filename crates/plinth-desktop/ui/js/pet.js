// The desktop pet window page. It owns no audio and no call: it receives the Live snapshot the main
// window publishes, paints the chosen avatar (orb or 117-chan) with the same state mapping as the Live
// stage, sends commands on click/right-click, and schedules only the next frame change so idle CPU
// stays near zero.
import { loadCatalogs, setLanguage, t } from './i18n.js';
import { api, listen } from './api.js';
import { createAvatarRenderer, avatarPose, liveAvatarBaseMode, liveAvatarInput, TRANSIENT_MS, LONG_IDLE_MS, CELL_W, CELL_H, ART_W, ART_H } from './avatar/index.js';

const root = document.getElementById('pet-root');
const canvas = document.getElementById('pet-canvas');
const orb = document.getElementById('pet-orb');
const attentionEl = document.getElementById('pet-attention');

const ACTIVE_RUN = (run) => !!run && !['done', 'failed', 'stopped'].includes(run.state);

let prefs = { avatar: 'orb', size: 'medium', visible: true };
let snap = null;
let choice = 'orb';
let baseMode = 'idle';
let baseSince = performance.now();
let idleSince = baseSince;
let transient = null;
let transientTimer = 0;
let nextTimer = 0;
let variant = 0;
let lastInput = null;
let renderer = null;
let uiLang = '';
const toolStates = new Map();
let lastRunKey = '';
let lastCallOpen = false;

function clearTransientTimer() {
  if (transientTimer) { clearTimeout(transientTimer); transientTimer = 0; }
}

function trigger(name) {
  if (!Object.hasOwn(TRANSIENT_MS, name)) return;
  const now = performance.now();
  const order = name === 'success' ? variant : 0;
  if (name === 'success') variant += 1;
  transient = { mode: name, since: now, variant: order };
  if (baseMode === 'idle') idleSince = now;
  clearTransientTimer();
  transientTimer = setTimeout(() => {
    transientTimer = 0;
    transient = null;
    renderNow();
  }, TRANSIENT_MS[name] + 20);
  renderNow();
}

function detectTransitions(next) {
  const now = performance.now();
  if (Array.isArray(next.tools)) {
    const seen = new Set();
    for (const tool of next.tools) {
      if (!tool?.id) continue;
      seen.add(tool.id);
      const prev = toolStates.get(tool.id);
      if (prev && prev !== tool.status) {
        if ((tool.status === 'done' || tool.status === 'result_done') && ['running', 'pending_result', 'awaiting_confirm'].includes(prev)) trigger('success');
        else if (tool.status === 'error') trigger('error');
      }
      toolStates.set(tool.id, tool.status);
    }
    for (const id of [...toolStates.keys()]) if (!seen.has(id)) toolStates.delete(id);
  }
  const run = next.agentRun || null;
  const runKey = run ? `${run.run_id || ''}:${run.state || ''}` : '';
  if (runKey && runKey !== lastRunKey) {
    if (lastRunKey && run.state === 'done') trigger('success');
    else if (lastRunKey && run.state === 'failed') trigger('error');
  }
  if (runKey) lastRunKey = runKey;
  const callOpen = !!next.callOpen;
  if (lastCallOpen && !callOpen && !next.error && next.orbMode !== 'error') trigger('callEnd');
  lastCallOpen = callOpen;
}

function orbVisualMode() {
  switch (baseMode) {
    case 'callStart': return 'connecting';
    case 'sleep': return 'muted';
    case 'speaking': return 'speaking';
    case 'error': return 'error';
    case 'downloading': return 'connecting';
    case 'search':
    case 'thinking':
    case 'work': return 'thinking';
    default: return snap?.orbMode === 'hearing' ? 'hearing' : 'idle';
  }
}

function poseKey(pose) {
  return `${pose.frame}|${pose.dx}|${pose.dy}|${pose.sway}|${(pose.ripple || []).join(',')}|${Number(pose.rippleStrength || 0).toFixed(3)}`;
}

function nextDelay(input, pose) {
  if (input.reducedMotion) return 0;
  // Idle is just the platform and a still sprite: no timer, so idle CPU stays near zero.
  if (input.mode === 'idle') return 0;
  let delay = 0;
  const key = poseKey(pose);
  for (let d = 20; d <= 5000; d += 20) {
    const p = avatarPose({ ...input, t: input.t + d });
    if (poseKey(p) !== key) { delay = d; break; }
  }
  return delay;
}

function scheduleNext(input, pose) {
  if (nextTimer) { clearTimeout(nextTimer); nextTimer = 0; }
  if (choice !== 'chan' || !input) return;
  const delay = nextDelay(input, pose);
  if (!delay) return;
  nextTimer = setTimeout(() => {
    nextTimer = 0;
    renderNow();
  }, delay);
}

function renderNow() {
  if (!snap) return;
  const now = performance.now();
  const reduced = !!snap.reducedMotion;
  const agentActive = ACTIVE_RUN(snap.agentRun);
  const base = liveAvatarBaseMode({
    orbMode: snap.orbMode || 'idle',
    setupMode: snap.setupMode || '',
    setupState: snap.setupState || '',
    paused: !!snap.paused,
    downloading: !!snap.downloading,
    toolName: snap.toolName || '',
    agentActive,
  });
  if (base !== baseMode) {
    baseMode = base;
    baseSince = now;
    if (baseMode === 'idle') idleSince = now;
  }
  if (transient && !Object.hasOwn(TRANSIENT_MS, transient.mode)) transient = null;
  const input = liveAvatarInput({
    now,
    baseMode,
    baseSince,
    idleSince,
    level: snap.level || 0,
    transient,
    paused: !!snap.paused,
    variant: transient?.mode === 'success' && Number.isInteger(transient.variant) ? transient.variant : variant,
    reducedMotion: reduced,
    seed: 117,
  });
  lastInput = input;
  root.dataset.avatar = choice;
  root.dataset.mode = input.mode;
  const theme = snap.theme || 'system';
  if (theme === 'light' || theme === 'dark') document.documentElement.dataset.theme = theme;
  else document.documentElement.removeAttribute('data-theme');
  if (snap.lang && snap.lang !== uiLang) {
    uiLang = snap.lang;
    setLanguage(uiLang);
    document.title = t('pet.title');
    root.setAttribute('aria-label', t('pet.title'));
  }
  if (attentionEl) {
    const needsAttention = snap.needsAttention === true;
    attentionEl.hidden = !needsAttention;
    attentionEl.dataset.kind = needsAttention ? (snap.attentionKind || '') : '';
    const label = t('pet.attention');
    attentionEl.setAttribute('aria-label', label);
    attentionEl.title = label;
  }
  // Both avatars use the ring layer: orb shows its core, 117-chan shows the rings behind the sprite.
  orb.dataset.orb = orbVisualMode();
  orb.style.setProperty('--lvl', Math.max(0, Math.min(1, Number(snap.level) || 0)).toFixed(3));
  if (choice === 'chan') {
    if (!renderer) renderer = createAvatarRenderer({ canvas, seed: 117 });
    // Fit the whole floor art box (platform + largest ripple) inside the square pet window.
    const box = { width: window.innerWidth * CELL_W / ART_W, height: window.innerHeight * CELL_H / ART_H };
    const result = renderer.draw(input, box, { lightBackground: theme === 'light' });
    scheduleNext(input, result.pose);
  } else if (nextTimer) {
    clearTimeout(nextTimer);
    nextTimer = 0;
  }
}

function applySnapshot(next) {
  if (!next) return;
  snap = next;
  detectTransitions(next);
  if (next.avatar === 'orb' || next.avatar === 'chan') {
    if (next.avatar !== choice) { choice = next.avatar; prefs.avatar = choice; renderNow(); return; }
  }
  renderNow();
}

function openAttention() {
  if (!snap?.needsAttention) return;
  void api.petShowMain(snap.attentionKey || null).catch(() => {});
}

function clickAction() {
  if (!snap) return;
  if (snap.needsAttention) { openAttention(); return; }
  trigger('jump');
  if (snap.speaking) { void api.petCommand('interrupt').catch(() => {}); return; }
  if (!snap.active) void api.petCommand('start').catch(() => {});
}

function setupPointer() {
  attentionEl?.addEventListener('pointerdown', (e) => e.stopPropagation());
  attentionEl?.addEventListener('click', (e) => { e.preventDefault(); e.stopPropagation(); openAttention(); });
  let down = null;
  root.addEventListener('pointerdown', (e) => {
    if (e.button !== 0) return;
    down = { id: e.pointerId, x: e.clientX, y: e.clientY, moved: false };
    try { root.setPointerCapture?.(e.pointerId); } catch { /* pointer may already be gone */ }
  });
  root.addEventListener('pointermove', (e) => {
    if (!down || e.pointerId !== down.id) return;
    if (!down.moved && Math.hypot(e.clientX - down.x, e.clientY - down.y) > 4) {
      down.moved = true;
      root.classList.add('is-dragging');
      void api.petDrag().catch(() => {}).finally(() => { root.classList.remove('is-dragging'); });
    }
  });
  const end = (e) => {
    if (!down || (e && e.pointerId !== undefined && e.pointerId !== down.id)) return;
    const moved = down.moved;
    down = null;
    root.classList.remove('is-dragging');
    if (!moved && e?.type !== 'pointercancel') clickAction();
  };
  root.addEventListener('pointerup', end);
  root.addEventListener('pointercancel', end);
  root.addEventListener('contextmenu', (e) => {
    e.preventDefault();
    void api.petMenu().catch(() => {});
  });
  root.addEventListener('keydown', (e) => {
    if (e.target === attentionEl) return;
    if (e.repeat) return;
    if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); clickAction(); }
    else if (e.key === 'ContextMenu' || (e.shiftKey && e.key === 'F10')) { e.preventDefault(); void api.petMenu().catch(() => {}); }
  });
  window.addEventListener('resize', () => renderNow());
}

async function boot() {
  await loadCatalogs().catch(() => {});
  setupPointer();
  void listen('pet://state', (payload) => applySnapshot(payload)).catch(() => {});
  void listen('pet://changed', (payload) => {
    if (!payload) return;
    const prevAvatar = choice;
    prefs = { ...prefs, ...payload };
    if (payload.avatar === 'orb' || payload.avatar === 'chan') choice = payload.avatar;
    if (payload.size) setTimeout(renderNow, 0);
    if (choice !== prevAvatar) renderNow();
  }).catch(() => {});
  try {
    const st = await api.petStatus();
    if (st && typeof st === 'object') {
      prefs = { ...prefs, ...st };
      if (st.lang) setLanguage(st.lang);
      if (st.avatar === 'orb' || st.avatar === 'chan') choice = st.avatar;
      if (st.snapshot) applySnapshot(st.snapshot);
    }
  } catch { /* first show before the backend answered: keep defaults */ }
  document.title = t('pet.title');
  root.setAttribute('aria-label', t('pet.title'));
  await api.petReady().catch(() => {});
  renderNow();
}

void boot();
