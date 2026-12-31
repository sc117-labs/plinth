// A round info button next to the thing it explains. It opens a small card with one short line per point, each with its
// own icon. Never a fold, never a bare link. The card closes on a second press, on Esc and on a press anywhere else.
import { esc, ico } from '../util.js';
import { ta } from '../i18n.js';

/** Stable id from the button's content, so identical status renders produce identical HTML and
 *  an open explanation is not replaced/closed by every audio or progress update. */
function infoId(label, points) {
  const raw = `${label}|${points.map((p) => `${p?.icon || ''}:${p?.text || ''}`).join('|')}`;
  let hash = 2166136261;
  for (let i = 0; i < raw.length; i += 1) {
    hash ^= raw.charCodeAt(i);
    hash = Math.imul(hash, 16777619);
  }
  return `live-info-${(hash >>> 0).toString(36)}`;
}

/**
 * @param {Array<{icon?: string, text: string}>} points texts already translated; the caller keeps each to one short line
 * @param {string} [label] translation key of the button's tooltip and name
 * @param {string} [key] stable owner id when two controls can carry the same points (a card or run id)
 */
export function infoButton(points, label = 'live.info', key = '') {
  const shown = points.filter((p) => p && p.text);
  const id = infoId(key ? `${label}|${key}` : label, shown);
  const rows = shown.map((p) => `<li>${ico(p.icon || 'info', true)}<span>${esc(p.text)}</span></li>`).join('');
  return `<span class="live-info">
    <button type="button" class="live-info-btn" data-action="live-info" aria-expanded="false" aria-controls="${id}" aria-label="${ta(label)}" title="${ta(label)}">${ico('info', true)}</button>
    <ul class="live-info-card" id="${id}" role="group" hidden>${rows}</ul>
  </span>`;
}

/** Opens or closes the card of this button; every other card closes. */
export function toggleInfo(btn) {
  const card = btn.closest('.live-info')?.querySelector('.live-info-card');
  if (!card) return;
  const open = card.hidden;
  closeInfos(btn.closest('[data-view=live]') || document, open ? card : null);
  card.hidden = !open;
  btn.setAttribute('aria-expanded', open ? 'true' : 'false');
}

export function closeInfos(root = document, except = null) {
  for (const card of root.querySelectorAll('.live-info-card')) {
    if (card === except || card.hidden) continue;
    card.hidden = true;
    card.closest('.live-info')?.querySelector('.live-info-btn')?.setAttribute('aria-expanded', 'false');
  }
}

/** One document-level pair of listeners for the Live page; returns the function that removes them. */
export function watchInfos(root) {
  const onClick = (e) => { if (!e.target.closest?.('.live-info')) closeInfos(root); };
  const onKey = (e) => {
    if (e.key !== 'Escape') return;
    const open = [...root.querySelectorAll('.live-info-card')].find((c) => !c.hidden);
    if (!open) return;
    e.preventDefault();
    e.stopPropagation();
    closeInfos(root);
  };
  document.addEventListener('click', onClick);
  document.addEventListener('keydown', onKey, true);
  return () => {
    document.removeEventListener('click', onClick);
    document.removeEventListener('keydown', onKey, true);
  };
}
