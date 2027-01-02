// The Live appearance choice: two framed options (Orb default, 117-chan pixel character) with a
// small visual preview each, inside the Personalize sheet. Remembered in localStorage. No
// explanation text: only the two option labels, with a group aria-label for screen readers.
import { t, ta } from '../i18n.js';
import { esc } from '../util.js';
import { createAvatarRenderer } from '../avatar/index.js';

export const AVATAR_PREF_KEY = 'plinth.live.avatar';
export const AVATAR_CHOICES = Object.freeze(['orb', 'chan']);

export function normalizeAvatarChoice(value) {
  return value === 'chan' ? 'chan' : 'orb';
}

/** Remembered choice; default is the orb. */
export function readAvatarChoice(storage = globalThis.localStorage) {
  try { return normalizeAvatarChoice(storage?.getItem(AVATAR_PREF_KEY)); } catch { return 'orb'; }
}

export function writeAvatarChoice(choice, storage = globalThis.localStorage) {
  const value = normalizeAvatarChoice(choice);
  try { storage?.setItem(AVATAR_PREF_KEY, value); } catch { /* storage unavailable: keep the page choice */ }
  return value;
}

/** Two framed option cards with a small preview (orb or 117-chan) and the option label. */
export function avatarChoiceHtml(choice = 'orb') {
  const current = normalizeAvatarChoice(choice);
  const preview = (id) => id === 'chan'
    ? `<canvas class="live-avatar-preview-canvas" width="72" height="88" data-avatar-preview="chan" aria-hidden="true"></canvas>`
    : '<span class="live-avatar-preview-orb" aria-hidden="true"><span class="live-avatar-preview-orb-ring"></span><span class="live-avatar-preview-orb-core"></span></span>';
  const option = (id, key) => `<button type="button" class="live-avatar-option" data-action="live-avatar-pick" data-avatar="${id}" aria-pressed="${current === id ? 'true' : 'false'}">
      <span class="live-avatar-preview live-avatar-preview-${id}" aria-hidden="true">${preview(id)}</span>
      <span class="live-avatar-option-label">${esc(t(key))}</span>
    </button>`;
  return `<div class="live-avatar-choice" role="group" aria-label="${ta('live.avatar_group')}">${option('orb', 'live.avatar_orb')}${option('chan', 'live.avatar_117')}</div>`;
}

const previewRenderers = new WeakMap();

/** Draws the still idle 117-chan frame into each small preview canvas in the root (and nowhere else). */
export function paintAvatarPreviews(root) {
  if (!root) return;
  for (const canvas of root.querySelectorAll?.('canvas[data-avatar-preview="chan"]') || []) {
    if (typeof canvas.getContext !== 'function') continue;
    let renderer = previewRenderers.get(canvas);
    if (!renderer) {
      renderer = createAvatarRenderer({ canvas });
      previewRenderers.set(canvas, renderer);
    }
    renderer.draw({ mode: 'idle', t: 0, level: 0, reducedMotion: true, seed: 117 }, { width: 72, height: 88 });
  }
}

/**
 * Update every appearance option in the root and the stage/module state attributes that swap the
 * visual without changing the stage layout.
 */
export function paintAvatarChoice(root, choice) {
  const current = normalizeAvatarChoice(choice);
  if (!root) return current;
  for (const btn of root.querySelectorAll('[data-action="live-avatar-pick"]')) {
    btn.setAttribute('aria-pressed', btn.dataset.avatar === current ? 'true' : 'false');
  }
  const stage = root.querySelector?.('#live-stage');
  if (stage) stage.dataset.avatar = current;
  const module = root.querySelector?.('#live-orb-module');
  if (module) module.dataset.avatar = current;
  return current;
}
