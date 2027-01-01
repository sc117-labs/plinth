// The Live orb stays one replaceable module: `#live-orb-module` wraps the whole visual, carries
// `data-state` (`idle`, `downloading`, `failed`, `ready`, `in_call`), `data-paused` and
// `data-progress` (0..100), and exposes the same fraction as `--live-orb-progress` for the ring.
// A replacement visual (for example a pixel character) swaps the module's contents/styles without
// touching the stage layout.
import { ta } from '../i18n.js';

export const ORB_STATES = ['idle', 'downloading', 'failed', 'ready', 'in_call'];

/** The module markup: soft ripples, the progress ring and the app's own orb button. */
export function orbModuleHtml() {
  return `<div class="live-orb-module" id="live-orb-module" data-state="idle" data-progress="0" data-paused="false">
    <span class="live-orb-ripple r1" aria-hidden="true"></span>
    <span class="live-orb-ripple r2" aria-hidden="true"></span>
    <span class="live-orb-ripple r3" aria-hidden="true"></span>
    <svg class="live-orb-progress" viewBox="0 0 120 120" aria-hidden="true" focusable="false">
      <circle class="live-orb-progress-track" cx="60" cy="60" r="54" pathLength="100"></circle>
      <circle class="live-orb-progress-fill" cx="60" cy="60" r="54" pathLength="100"></circle>
    </svg>
    <button type="button" class="live-orb" id="live-orb" data-action="live-orb" aria-label="${ta('live.start')}">
      <span class="live-orb-ring" aria-hidden="true"></span><span class="live-orb-ring outer" aria-hidden="true"></span><span class="live-orb-core" aria-hidden="true"></span>
    </button>
  </div>`;
}

/** Computes the module state from the page state (ready, setup phase, active call). */
export function orbStateFor({ ready, active, starting, deploying, setupMode, setupPct }) {
  if (active || starting || deploying) return { state: 'in_call', pct: 0, paused: false };
  if (setupMode === 'running') return { state: 'downloading', pct: Number(setupPct) || 0, paused: false };
  if (setupMode === 'cancelled') return { state: 'downloading', pct: Number(setupPct) || 0, paused: true };
  if (setupMode === 'failed' || setupMode === 'unsupported') return { state: 'failed', pct: 0, paused: false };
  if (ready) return { state: 'ready', pct: 0, paused: false };
  return { state: 'idle', pct: 0, paused: false };
}

/** Paints the module state attributes; the layout never changes when the visual is swapped. */
export function applyOrbModule(el, state) {
  if (!el) return;
  const pct = Math.max(0, Math.min(1, Number(state.pct) || 0));
  el.dataset.state = ORB_STATES.includes(state.state) ? state.state : 'idle';
  el.dataset.paused = state.paused ? 'true' : 'false';
  el.dataset.progress = String(Math.round(pct * 100));
  el.style.setProperty('--live-orb-progress', pct.toFixed(3));
}
