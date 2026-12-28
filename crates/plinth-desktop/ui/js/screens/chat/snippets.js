// The phrases in the composer: a slash at the beginning or after a space opens them, and so does the button beside the field. One that is
// chosen goes to where the cursor is, and is not sent. The field keeps the focus all the time.
import { $, esc, ico } from '../../util.js';
import { t, ta } from '../../i18n.js';
import { composing } from '../../compose.js';
import { lib, matching, slashAt, snippetName } from './assistants.js';

/** `from` is where the slash is, or null when the button opened it. `left` is a slash whose list was closed: it stays closed. */
const P = { open: false, from: null, at: 0, list: [], left: null };
const box = () => $('#chat-snippets'), field = () => $('#chat-in');
document.addEventListener('toggle', (e) => {
  if (e.target?.id !== 'chat-snippets' || e.newState !== 'closed') return;
  if (P.open) P.left = P.from; // a press elsewhere closed it
  P.open = false;
  mark();
}, true);

function html() {
  const rows = P.list.map((s, i) => `<div class="chat-menu-item snippet${i === P.at ? ' on' : ''}" role="option" id="chat-snippet-${i}" data-action="snippet-insert" data-id="${esc(s.id)}" aria-selected="${i === P.at}"><b>${esc(snippetName(s))}</b>${s.title?.trim() ? `<span>${esc(s.text)}</span>` : ''}</div>`).join('');
  return `<div role="listbox" id="chat-snippets-list" aria-label="${ta('chats.snippets')}">${rows}</div>${lib.snippets.length ? '' : `<p class="t-meta">${t('chats.no_snippets')}</p>`}<button type="button" class="chat-menu-item" data-action="snippets-open">${ico('edit', true)}<span>${t('chats.manage_snippets')}</span></button>`;
}
/** Tells a screen reader which one is marked, while the focus stays in the field. */
function mark() {
  const f = field();
  if (!f) return;
  const on = P.open && P.list.length;
  for (const [name, value] of [['aria-controls', 'chat-snippets-list'], ['aria-activedescendant', `chat-snippet-${P.at}`]]) if (on) f.setAttribute(name, value); else f.removeAttribute(name);
}
function draw() {
  const b = box();
  b.innerHTML = html();
  if (!P.open) { P.open = true; b.showPopover?.(); }
  const at = field().closest('.composer').getBoundingClientRect(), size = b.getBoundingClientRect();
  b.style.left = `${Math.max(8, Math.min(at.left, innerWidth - size.width - 8))}px`;
  b.style.top = `${Math.max(8, at.top - size.height - 6)}px`;
  $(`#chat-snippet-${P.at}`)?.scrollIntoView?.({ block: 'nearest' });
  mark();
}
function close() {
  if (!P.open) return;
  P.open = false;
  try { box()?.hidePopover?.(); } catch { /* it was closed */ }
  mark();
}
function insert(s) {
  const f = field(), end = f.selectionEnd, from = P.from ?? f.selectionStart;
  close();
  f.focus();
  f.setSelectionRange(from, end);
  // the browser's own way of typing, so that Ctrl+Z takes it back
  if (document.execCommand?.('insertText', false, s.text)) return;
  f.setRangeText(s.text, from, end, 'end');
  f.dispatchEvent(new Event('input', { bubbles: true }));
}

/** Follows what is typed in the composer. */
export function onInput(e) {
  if (e.target?.id !== 'chat-in' || composing(e)) return;
  const f = e.target, slash = slashAt(f.value, f.selectionStart ?? f.value.length);
  if (!slash) { P.left = null; close(); return; }
  if (slash.from === P.left) return;
  const list = matching(slash.word);
  if (!list.length) { close(); return; }
  Object.assign(P, { from: slash.from, at: 0, list });
  draw();
}
/** Whether a key was for the list. */
export function onKey(e) {
  if (!P.open || e.target?.id !== 'chat-in' || composing(e)) return false;
  const step = { ArrowDown: 1, ArrowUp: -1 }[e.key], some = P.list.length > 0;
  if (step && some) { P.at = (P.at + step + P.list.length) % P.list.length; draw(); }
  else if ((e.key === 'Enter' || e.key === 'Tab') && !e.shiftKey && some) insert(P.list[P.at]);
  else if (e.key === 'Escape') { P.left = P.from; close(); }
  else return false;
  e.preventDefault();
  return true;
}
export const buttonHtml = () => (lib.state === 'ready' ? `<button type="button" class="icon-btn" id="chat-snippets-button" data-action="snippets-menu" aria-haspopup="listbox" aria-label="${ta('chats.snippets')}" title="${ta('chats.snippets_hint')}"><span class="slash" aria-hidden="true">/</span></button>` : '');
export const actions = {
  'snippets-menu'() { Object.assign(P, { from: null, at: 0, list: lib.snippets }); field()?.focus(); draw(); },
  'snippet-insert'(b) { const s = P.list.find((x) => x.id === b.dataset.id); if (s) insert(s); },
};
// a press on the list or its button must not take the focus from the field
document.addEventListener('pointerdown', (e) => { if (e.target?.closest?.('#chat-snippets [data-action="snippet-insert"], #chat-snippets-button')) e.preventDefault(); });
