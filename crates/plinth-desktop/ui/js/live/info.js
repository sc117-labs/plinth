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
  const rows = shown.map((p) => `<span class="live-info-row">${ico(p.icon || 'info', true)}<span>${esc(p.text)}</span></span>`).join('');
  return `<span class="live-info">
    <button type="button" class="live-info-btn" data-action="live-info" aria-expanded="false" aria-controls="${id}" aria-label="${ta(label)}" title="${ta(label)}">${ico('info', true)}</button>
    <span class="live-info-card" id="${id}" role="group" hidden>${rows}</span>
  </span>`;
}

/** Keeps an open info card inside the visible scroll area: flip above the button when there is
 *  more room there, and cap its height so a long list scrolls instead of being cut off. */
function placeInfoCard(card, btn) {
  if (!card || !btn || card.hidden) return;
  card.style.maxHeight = '';
  card.style.maxWidth = '';
  card.style.insetInlineEnd = '';
  delete card.dataset.placement;
  const btnRect = btn.getBoundingClientRect();
  let top = 4;
  let bottom = innerHeight - 4;
  let left = 4;
  let right = innerWidth - 4;
  for (let p = card.parentElement; p && p !== document.body; p = p.parentElement) {
    const s = getComputedStyle(p);
    if (/(auto|scroll|hidden|clip)/.test(`${s.overflowY} ${s.overflowX}`)) {
      const r = p.getBoundingClientRect();
      top = Math.max(top, r.top + 4);
      bottom = Math.min(bottom, r.bottom - 4);
      left = Math.max(left, r.left + 4);
      right = Math.min(right, r.right - 4);
      if (p.matches?.('dialog.live-sheet')) {
        const head = p.querySelector('.live-sheet-head')?.getBoundingClientRect();
        if (head) top = Math.max(top, head.bottom + 4);
      }
      break;
    }
  }
  const gap = 4;
  const below = Math.max(0, bottom - (btnRect.bottom + gap));
  const above = Math.max(0, btnRect.top - gap - top);
  const rem = parseFloat(getComputedStyle(document.documentElement).fontSize) || 16;
  const cap = Math.floor(20 * rem);
  const want = Math.min(card.scrollHeight || cap, cap);
  const up = below < want && above > below;
  const avail = Math.max(0, Math.min(cap, up ? above : below));
  card.dataset.placement = up ? 'up' : 'down';
  card.style.maxHeight = `${Math.floor(avail)}px`;
  // A narrow scroll column (the split card stage with the 117 avatar) may be slimmer than the
  // card's CSS max-width: cap it to the column and nudge it horizontally so it stays inside.
  if (right - left > 0 && card.getBoundingClientRect().width > right - left) card.style.maxWidth = `${Math.max(0, Math.floor(right - left))}px`;
  const box = card.getBoundingClientRect();
  const shift = box.left < left ? left - box.left : box.right > right ? right - box.right : 0;
  if (shift) card.style.insetInlineEnd = `${-shift}px`;
}

/** Opens or closes the card of this button; every other card closes. */
export function toggleInfo(btn) {
  const card = btn.closest('.live-info')?.querySelector('.live-info-card');
  if (!card) return;
  const open = card.hidden;
  closeInfos(btn.closest('[data-view=live]') || document, open ? card : null);
  card.hidden = !open;
  btn.setAttribute('aria-expanded', open ? 'true' : 'false');
  if (open) placeInfoCard(card, btn);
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
  const replace = (e) => {
    if (e?.target?.closest?.('.live-info-card')) return;
    const open = [...root.querySelectorAll('.live-info-card')].find((c) => !c.hidden);
    if (open) placeInfoCard(open, open.closest('.live-info')?.querySelector('.live-info-btn'));
  };
  document.addEventListener('click', onClick);
  document.addEventListener('keydown', onKey, true);
  globalThis.addEventListener?.('resize', replace);
  document.addEventListener('scroll', replace, true);
  return () => {
    document.removeEventListener('click', onClick);
    document.removeEventListener('keydown', onKey, true);
    globalThis.removeEventListener?.('resize', replace);
    document.removeEventListener('scroll', replace, true);
  };
}
