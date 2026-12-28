// Puts rendered replies on the page without rebuilding what is already there.
//
// A streamed reply changes at its end only. Replacing its markup on every chunk (what the chat did before) threw away
// the reader's selection, the sideways scroll of a code block and the focus, and drew the whole text again. Here a
// finished block is never touched, and the block being written is patched in place: a text node that only grew gets the
// new characters appended, which keeps a selection inside it.

/** The page can be patched. Off in the node tests that draw into plain strings. */
export const canPatch = () => typeof document !== 'undefined' && typeof HTMLTemplateElement === 'function';

/** Temml's layout styles, set through CSSOM: the CSP blocks a `style` attribute, not this. */
export function applyStyles(root) {
  for (const el of root.querySelectorAll('[data-ms]')) el.style.cssText = el.dataset.ms;
}

/** Markup as nodes. A template is inert, so nothing in it loads or runs. */
export function parseHtml(html) {
  const box = document.createElement('template');
  box.innerHTML = html;
  applyStyles(box.content);
  return box.content;
}

/** Sets a node's text; when it only grew, by appending. */
function setText(node, text) {
  if (node.data === text) return;
  if (text.startsWith(node.data)) node.appendData(text.slice(node.data.length));
  else node.data = text;
}

/** The text of an element that holds one text node (the thinking), kept as that one node. */
export function patchText(el, text) {
  if (el.firstChild?.nodeType === 3 && !el.firstChild.nextSibling) setText(el.firstChild, text);
  else el.textContent = text;
}

function patchAttrs(a, b) {
  for (const { name } of [...a.attributes]) {
    if (name === 'style' || b.hasAttribute(name)) continue;
    a.removeAttribute(name);
    if (name === 'data-ms') a.style.cssText = ''; // the styles it set go with it
  }
  for (const { name, value } of [...b.attributes]) {
    if (name === 'style' || a.getAttribute(name) === value) continue;
    a.setAttribute(name, value);
    if (name === 'data-ms') a.style.cssText = value;
  }
}

/** Left as it is: content someone else patches (`data-keep`), and a button that is saying "Copied" right now. */
const kept = (n) => n.nodeType === 1 && (n.hasAttribute('data-keep') || n.classList.contains('copied'));

/** Makes the live node `a` look like `b`, reusing every node that still fits. `b` is used up. */
export function morph(a, b) {
  patchAttrs(a, b);
  let x = a.firstChild, y = b.firstChild;
  while (y) {
    const nextY = y.nextSibling;
    if (!x) { a.append(y); y = nextY; continue; }
    const nextX = x.nextSibling;
    // what someone else patches is never made into a part that is drawn from here, nor the other way round
    if (x.nodeType !== y.nodeType || x.nodeName !== y.nodeName || (x.nodeType === 1 && x.hasAttribute('data-keep') !== y.hasAttribute('data-keep'))) x.replaceWith(y);
    else if (x.nodeType !== 1) setText(x, y.data);
    else if (kept(x)) { if (x.hasAttribute('data-keep')) patchAttrs(x, y); }
    else morph(x, y);
    x = nextX; y = nextY;
  }
  while (x) { const next = x.nextSibling; x.remove(); x = next; }
}

const drawn = new WeakMap();
/** Says what is already in `host` (it was drawn as one string), so the first patch compares instead of redrawing. */
export const adoptBlocks = (host, blocks) => { drawn.set(host, blocks); };

/** Shows `blocks` (one element each) in `host`; the first `stable` are known not to have changed since the last call. */
export function patchBlocks(host, blocks, stable = 0) {
  const old = drawn.get(host) || [];
  drawn.set(host, blocks);
  // Only blocks that were frozen *and already drawn* may be skipped: one can be written and frozen within a single tick.
  let i = 0;
  while (i < stable && i < old.length && old[i] === blocks[i]) i++;
  let node = host.children[i] || null;
  for (; i < blocks.length; i++) {
    const next = node?.nextElementSibling || null;
    if (!node) host.append(parseHtml(blocks[i]));
    else if (old[i] !== blocks[i]) {
      const fresh = parseHtml(blocks[i]).firstElementChild;
      if (node.nodeName === fresh.nodeName && node.className === fresh.className) morph(node, fresh);
      else node.replaceWith(fresh);
    }
    node = next;
  }
  while (node) { const next = node.nextElementSibling; node.remove(); node = next; }
}

const rowsOf = new WeakMap(); // node -> { key, html }
/**
 * Makes the children of `box` the given rows, in this order: `{ key, html }`, or `{ key, make, patch }` for a row that draws
 * itself. A row that is there already keeps its node, and a row whose markup is the same is not touched.
 */
export function syncRows(box, rows) {
  const wanted = new Set(rows.map((r) => r.key)), have = new Map();
  for (const node of [...box.children]) {
    const key = rowsOf.get(node)?.key;
    if (wanted.has(key)) have.set(key, node); else node.remove();
  }
  let at = box.firstElementChild;
  for (const row of rows) {
    let node = have.get(row.key);
    if (!node) {
      node = row.make ? row.make() : parseHtml(row.html).firstElementChild;
      rowsOf.set(node, { key: row.key, html: row.html });
    } else if (row.patch) row.patch(node);
    else if (rowsOf.get(node).html !== row.html) {
      morph(node, parseHtml(row.html).firstElementChild);
      rowsOf.get(node).html = row.html;
    }
    if (node === at) at = at.nextElementSibling; else box.insertBefore(node, at);
  }
}

/**
 * Keeps a scrolling box at its end while its content grows, until the reader moves up; coming back to the end follows
 * again. `before()` goes ahead of a change and `after()` behind it.
 *
 * `hold()` keeps the place instead: what the reader has just worked on stays where it is, also when there is less below it now
 * than the box needs to scroll that far. The missing room is made with `--tail` (css/chat.css), and goes as it is filled or as
 * the reader moves up.
 */
export function follower(box, near = 36) {
  let tail = 0;
  const setTail = (px) => {
    const next = Math.max(0, Math.ceil(px));
    if (next === tail) return;
    tail = next;
    box.style.setProperty('--tail', `${tail}px`);
  };
  const gap = () => box.scrollHeight - tail - box.scrollTop - box.clientHeight;
  /** The room that is missing below for the box to stand at `top`. */
  const missing = (top) => {
    const end = box.lastElementChild;
    return end ? top + box.clientHeight - (end.getBoundingClientRect().bottom - box.getBoundingClientRect().top + box.scrollTop) : 0;
  };
  let on = gap() < near, last = box.scrollTop, held = false;
  /** While the place is held, the browser must not move the box by its own idea of what the reader looks at. */
  const setHeld = (v) => { held = v; box.style.setProperty('overflow-anchor', v ? 'none' : 'auto'); };
  return {
    before() {
      const top = box.scrollTop;
      if (top < last - 1) on = gap() <= 1 && !tail; // moved up, even by a few pixels: stay there
      else if (top > last + 1 && gap() < near) { on = true; setHeld(false); }
    },
    after() {
      if (on) { setTail(0); box.scrollTop = box.scrollHeight; }
      else if (held) setTail(missing(box.scrollTop));
      else if (gap() <= 1) on = true; // nothing left below (the conversation was cleared): at the end again
      last = box.scrollTop;
    },
    /** The page itself moved the box; that says nothing about the reader. */
    moved() { setTail(0); on = gap() < near; setHeld(false); last = box.scrollTop; },
    /** Stay at `top`, whatever is written below, until the reader goes to the end. */
    hold(top) {
      on = false;
      setHeld(true);
      setTail(missing(top));
      box.scrollTop = last = top;
    },
    /** The reader scrolls: room that was made and is out of view again is not needed any more. */
    scrolled() { if (tail && box.scrollTop < last) { setTail(Math.min(tail, missing(box.scrollTop))); last = box.scrollTop; } },
  };
}
