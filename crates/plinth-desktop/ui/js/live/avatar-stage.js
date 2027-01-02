// Live stage controller for the 117 pixel avatar. It owns the canvas inside the existing #live-orb
// button, tracks base/transient avatar states and the drag gesture, and paints in whole device
// pixels. The Live screen only feeds it a small snapshot each frame; no layout code lives here.
import { createAvatarRenderer, liveAvatarBaseMode, liveAvatarInput, snapCssOffset, TRANSIENT_MS } from '../avatar/index.js';
import { paintAvatarChoice, readAvatarChoice, writeAvatarChoice } from './avatar-choice.js';

const DRAG_THRESHOLD = 6;
const nowMs = () => (globalThis.performance?.now ? globalThis.performance.now() : Date.now());

export function createAvatarController({ seed = 117, onChange = null } = {}) {
  let root = null;
  let button = null;
  let wrap = null;
  let canvas = null;
  let renderer = null;
  let pointerOff = null;
  let resizeObserver = null;
  let choice = 'orb';
  let timer = 0;
  let transientTimer = 0;
  let painting = false;

  let baseMode = 'idle';
  let baseSince = nowMs();
  let idleSince = baseSince;
  let transient = null;
  let variant = 0;
  let dragging = false;
  let dragSince = 0;
  let dragCandidate = null;
  let suppressClick = false;
  let lastCallOpen = false;
  const toolStates = new Map();
  let lastRunKey = '';
  let lastPainted = null;
  let reducedMotion = false;

  function requestPaint() {
    if (onChange) onChange();
    else {
      clearTimeout(timer);
      timer = setTimeout(() => { timer = 0; paint(); }, 0);
    }
  }

  function scheduleTransientEnd() {
    clearTimeout(transientTimer);
    transientTimer = 0;
    if (!transient) return;
    const ms = TRANSIENT_MS[transient.mode];
    transientTimer = setTimeout(() => {
      transientTimer = 0;
      transient = null;
      requestPaint();
    }, ms + 20);
  }

  function trigger(name) {
    if (!Object.hasOwn(TRANSIENT_MS, name)) return;
    const now = nowMs();
    const order = name === 'success' ? variant : 0;
    if (name === 'success') variant += 1;
    transient = { mode: name, since: now, variant: order };
    if (baseMode === 'idle') idleSince = now;
    scheduleTransientEnd();
    if (!painting) requestPaint();
  }

  function detachPointer() {
    if (pointerOff) {
      pointerOff();
      pointerOff = null;
    }
    dragCandidate = null;
    dragging = false;
  }

  function bindPointer(btn) {
    detachPointer();
    const listeners = [];
    const add = (type, fn, opts) => { btn.addEventListener(type, fn, opts); listeners.push(() => btn.removeEventListener(type, fn, opts)); };

    const onDown = (e) => {
      if (choice !== 'chan' || e.button !== 0 || btn.disabled) return;
      suppressClick = false;
      dragCandidate = { id: e.pointerId, x: e.clientX, y: e.clientY, started: false };
      // Capture from the press so a release outside the button before the drag threshold still
      // reaches finish() and clears the candidate instead of leaving a stale drag armed.
      try { btn.setPointerCapture?.(e.pointerId); } catch { /* pointer may already be gone */ }
    };
    const onMove = (e) => {
      if (!dragCandidate || e.pointerId !== dragCandidate.id) return;
      const dx = e.clientX - dragCandidate.x;
      const dy = e.clientY - dragCandidate.y;
      if (!dragCandidate.started) {
        if (Math.hypot(dx, dy) < DRAG_THRESHOLD) return;
        dragCandidate.started = true;
        dragging = true;
        dragSince = nowMs();
        try { btn.setPointerCapture?.(e.pointerId); } catch { /* pointer may already be gone */ }
        btn.classList.add('is-dragging');
        btn.style.transition = 'none';
        suppressClick = true;
      }
      e.preventDefault();
      const scale = Number(canvas?.dataset.scale) || 1;
      const dpr = Number(canvas?.dataset.dpr) || globalThis.devicePixelRatio || 1;
      const sx = snapCssOffset(dx, scale, dpr);
      const sy = snapCssOffset(dy, scale, dpr);
      btn.style.transform = `translate(${sx}px, ${sy}px)`;
      if (reducedMotion) requestPaint();
    };
    const finish = (e) => {
      if (!dragCandidate || (e && e.pointerId !== undefined && e.pointerId !== dragCandidate.id)) return;
      const moved = dragCandidate.started;
      const id = dragCandidate.id;
      dragCandidate = null;
      try { btn.releasePointerCapture?.(id); } catch { /* already released */ }
      btn.classList.remove('is-dragging');
      btn.style.transition = '';
      btn.style.transform = '';
      const wasDragging = dragging;
      dragging = false;
      if (moved) trigger('land');
      if (e?.type === 'pointercancel') suppressClick = false;
      void wasDragging;
    };
    const onClickCapture = (e) => {
      if (!suppressClick) return;
      suppressClick = false;
      e.preventDefault();
      e.stopImmediatePropagation();
    };
    add('pointerdown', onDown);
    add('pointermove', onMove, { passive: false });
    add('pointerup', finish);
    add('pointercancel', finish);
    add('click', onClickCapture, true);
    pointerOff = () => { for (const off of listeners.splice(0)) off(); };
  }

  function ensure(nextRoot) {
    if (nextRoot && nextRoot !== root) { root = nextRoot; button = null; wrap = null; canvas = null; renderer = null; }
    if (!root) return false;
    const nextButton = root.querySelector?.('#live-orb');
    if (!nextButton) return false;
    if (nextButton !== button) {
      button = nextButton;
      canvas = button.querySelector?.('#live-avatar-canvas') || null;
      if (!canvas) {
        wrap = globalThis.document?.createElement?.('span');
        if (!wrap) return false;
        wrap.className = 'live-avatar-wrap';
        wrap.setAttribute('aria-hidden', 'true');
        canvas = globalThis.document.createElement('canvas');
        canvas.id = 'live-avatar-canvas';
        canvas.className = 'live-avatar-canvas';
        canvas.setAttribute('aria-hidden', 'true');
        wrap.append(canvas);
        button.append(wrap);
      } else {
        wrap = canvas.parentElement || button;
      }
      renderer = createAvatarRenderer({ canvas, seed });
      bindPointer(button);
      try { resizeObserver?.disconnect(); } catch { /* already disconnected */ }
      if (typeof ResizeObserver === 'function') {
        resizeObserver = new ResizeObserver(() => { if (root && !globalThis.document?.hidden) requestPaint(); });
        resizeObserver.observe(button);
      } else {
        resizeObserver = null;
      }
      choice = readAvatarChoice();
      paintAvatarChoice(root, choice);
    }
    return true;
  }

  function select(nextChoice) {
    choice = writeAvatarChoice(nextChoice);
    if (root) paintAvatarChoice(root, choice);
    button?.classList.remove('is-dragging');
    if (button) button.style.transform = '';
    dragging = false;
    dragCandidate = null;
    suppressClick = false;
    if (choice !== 'chan') transient = null;
    baseSince = nowMs();
    idleSince = baseSince;
    requestPaint();
    return choice;
  }

  /** Feed one snapshot of the Live page; returns the pose/layout that was drawn. */
  function paint(nextRoot, snapshot = {}) {
    if (!ensure(nextRoot)) return null;
    painting = true;
    const now = Number.isFinite(snapshot.now) ? snapshot.now : nowMs();
    reducedMotion = snapshot.reducedMotion === true;

    // Tool results: a transition to done celebrates once, a transition to error startles.
    if (Array.isArray(snapshot.tools)) {
      const seen = new Set();
      for (const tool of snapshot.tools) {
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

    // Agent run endings: done celebrates, failed startles.
    const run = snapshot.agentRun || null;
    const runKey = run ? `${run.run_id || ''}:${run.state || ''}` : '';
    if (runKey && runKey !== lastRunKey) {
      if (lastRunKey && run.state === 'done') trigger('success');
      else if (lastRunKey && run.state === 'failed') trigger('error');
    }
    if (runKey) lastRunKey = runKey;

    // Opening and closing a call: closing gets one bow.
    const callOpen = !!snapshot.callOpen;
    if (lastCallOpen && !callOpen && !snapshot.error && snapshot.orbMode !== 'error') trigger('callEnd');
    lastCallOpen = callOpen;

    // Drop transient overlays once their timeline ended.
    if (transient && Object.hasOwn(TRANSIENT_MS, transient.mode) && now - transient.since >= TRANSIENT_MS[transient.mode]) transient = null;

    // A coding-agent run or any running task card (including a web search) shows the work pose.
    const agentActive = (!!run && !['done', 'failed', 'stopped'].includes(run.state)) || snapshot.tasksActive === true;
    const computed = dragging ? 'drag' : liveAvatarBaseMode({
      orbMode: snapshot.orbMode || 'idle',
      setupMode: snapshot.setupMode || '',
      setupState: snapshot.setupState || '',
      paused: !!snapshot.paused,
      downloading: !!snapshot.downloading,
      toolName: snapshot.toolName || '',
      agentActive,
    });
    if (computed !== baseMode || dragging) {
      if (computed !== baseMode) {
        baseMode = computed;
        baseSince = dragging ? dragSince : now;
        if (baseMode === 'idle') idleSince = now;
      }
    }
    if (dragging) {
      baseMode = 'drag';
      baseSince = dragSince;
    }

    const input = liveAvatarInput({
      now,
      baseMode,
      baseSince,
      idleSince,
      level: snapshot.level || 0,
      transient: dragging ? null : transient,
      paused: !!snapshot.paused,
      variant: transient?.mode === 'success' && Number.isInteger(transient.variant) ? transient.variant : variant,
      reducedMotion,
      seed,
    });
    const boxEl = wrap || button;
    const box = { width: boxEl.clientWidth || button.clientWidth || 0, height: boxEl.clientHeight || button.clientHeight || 0 };
    let result;
    try {
      result = renderer.draw(input, box);
    } finally {
      painting = false;
    }
    if (button) button.dataset.avatarState = input.mode;
    lastPainted = { input, result, box };
    return lastPainted;
  }

  return {
    ensure,
    paint,
    select,
    trigger,
    choice: () => choice,
    info: () => lastPainted,
    setReducedMotion: (v) => { reducedMotion = !!v; },
    destroy() {
      detachPointer();
      try { resizeObserver?.disconnect(); } catch { /* already disconnected */ }
      resizeObserver = null;
      clearTimeout(timer);
      clearTimeout(transientTimer);
      timer = 0;
      transientTimer = 0;
    },
  };
}
