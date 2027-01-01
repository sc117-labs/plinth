// The one card behind every info button (util.js: infoButton, hint). It is a popover, so Esc and a click outside close it.
// The card lives outside the pages, so a page that redraws does not take it away.
import { esc, ico } from './util.js';
import { t } from './i18n.js';
import { TERMS } from './glossary.js';

let card = null;
let owner = null;

function place() {
  if (!owner?.isConnected) return;
  const r = owner.getBoundingClientRect();
  const w = card.offsetWidth, h = card.offsetHeight, edge = 8;
  const left = Math.max(edge, Math.min(r.left + r.width / 2 - w / 2, innerWidth - w - edge));
  const below = r.bottom + edge;
  const top = below + h <= innerHeight - edge ? below : Math.max(edge, r.top - edge - h);
  card.style.left = `${left}px`;
  card.style.top = `${top}px`;
}

function body(button) {
  const term = TERMS.find((x) => x.id === button.dataset.term);
  if (!term) return `<h3 class="t-item">${esc(button.getAttribute('aria-label'))}</h3>${button.nextElementSibling?.innerHTML ?? ''}`;
  return `<h3 class="t-item">${esc(term.name)}</h3><p class="info-line">${ico('info', true)}<span>${esc(term.short)}</span></p><button type="button" class="btn btn-ghost sm" data-action="goto-help">${esc(t('shell.see_all_in_help'))}</button>`;
}

export const closeInfo = () => { if (card?.matches?.(':popover-open')) card.hidePopover(); };

document.addEventListener('click', (e) => {
  const button = e.target.closest?.('.info-btn');
  if (!button) return;
  if (!card) {
    card = document.createElement('div');
    card.id = 'info-card';
    card.className = 'info-card';
    card.setAttribute('popover', '');
    card.setAttribute('role', 'dialog');
  }
  // Inside a modal dialog everything outside it is inert, so the card moves in with its button.
  const host = button.closest('dialog[open]') || document.body;
  if (card.parentElement !== host) host.append(card);
  // A second info button while the card is open shows the new one instead of closing.
  if (card.matches?.(':popover-open') && owner !== button) e.preventDefault();
  owner = button;
  card.setAttribute('aria-label', button.getAttribute('aria-label'));
  card.innerHTML = body(button);
  requestAnimationFrame(place);
}, true);
