// A small DOM for the node tests that check *which nodes survive* a redraw, not only the markup that comes out.
// It reads the markup this UI writes (quoted attributes, void and self-closing tags, the entities `esc` uses) and has
// the few node operations js/screens/chat/view.js and screens/chat.js use. It is not a browser: no layout, no CSS.
const VOID = new Set(['br', 'hr', 'img', 'input', 'meta', 'link', 'wbr']);
const ENTITY = { amp: '&', lt: '<', gt: '>', quot: '"', '#39': "'", '#x27': "'" };
const decode = (s) => s.replace(/&(amp|lt|gt|quot|#39|#x27);/g, (_, e) => ENTITY[e]);
const encode = (s) => s.replace(/[&<>]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;' })[c]);
let root;

class Node {
  parentNode = null;
  childNodes = [];
  get firstChild() { return this.childNodes[0] || null; }
  get nextSibling() { const all = this.parentNode?.childNodes; return all?.[all.indexOf(this) + 1] || null; }
  get parentElement() { return this.parentNode?.nodeType === 1 ? this.parentNode : null; }
  get isConnected() { let n = this; while (n.parentNode) n = n.parentNode; return n === root; }
  get textContent() { return this.childNodes.map((n) => n.textContent).join(''); }
  set textContent(v) { this.clear(); if (v !== '') this.append(new Text(String(v))); }
  clear() { for (const n of this.childNodes) n.parentNode = null; this.childNodes = []; }
  append(...nodes) {
    for (const n of nodes) {
      for (const c of n.nodeType === 11 ? [...n.childNodes] : [n]) { c.remove(); c.parentNode = this; this.childNodes.push(c); }
    }
  }
  remove() { const all = this.parentNode?.childNodes; if (all) all.splice(all.indexOf(this), 1); this.parentNode = null; }
  replaceWith(n) {
    n.remove();
    const p = this.parentNode;
    p.childNodes[p.childNodes.indexOf(this)] = n;
    n.parentNode = p;
    this.parentNode = null;
  }
  insertBefore(n, before) {
    if (!before) { this.append(n); return; }
    n.remove();
    this.childNodes.splice(this.childNodes.indexOf(before), 0, n);
    n.parentNode = this;
  }
  contains(n) { for (; n; n = n.parentNode) if (n === this) return true; return false; }
  get children() { return this.childNodes.filter((n) => n.nodeType === 1); }
  get firstElementChild() { return this.children[0] || null; }
  get lastElementChild() { return this.children.at(-1) || null; }
  querySelectorAll(sel) {
    const out = [];
    const walk = (n) => { for (const c of n.children) { if (c.matches(sel)) out.push(c); walk(c); } };
    walk(this);
    return out;
  }
  querySelector(sel) { return this.querySelectorAll(sel)[0] || null; }
}

/** `appended` counts the times the text grew in place, which is what keeps a selection inside it. */
class Text extends Node {
  nodeType = 3;
  nodeName = '#text';
  appended = 0;
  constructor(data) { super(); this.data = data; }
  appendData(v) { this.data += v; this.appended++; }
  get textContent() { return this.data; }
}

class Fragment extends Node {
  nodeType = 11;
  nodeName = '#document-fragment';
}

/** Selectors of tags, #id, .class and [attr] or [attr=value] in any mix, inside one another, with commas. No other combinator. */
function matches(el, sel) {
  return sel.split(',').map((s) => s.trim().split(/\s+/)).some((chain) => {
    if (!matchesOne(el, chain.pop())) return false;
    for (let up = el.parentNode; chain.length && up; up = up.parentNode) if (up.nodeType === 1 && matchesOne(up, chain.at(-1))) chain.pop();
    return !chain.length;
  });
}
function matchesOne(el, one) {
  const parts = one.match(/[#.]?[\w-]+|\[[^\]]+\]/g) || [];
  if (parts.join('') !== one) throw new Error(`mini-dom cannot read the selector ${one}`);
  return parts.every((p) => {
    if (p[0] === '#') return el.id === p.slice(1);
    if (p[0] === '.') return el.classList.contains(p.slice(1));
    if (p[0] === '[') {
      const [, name, value] = /^\[([\w-]+)(?:="?([^"\]]*)"?)?\]$/.exec(p);
      return el.hasAttribute(name) && (value === undefined || el.getAttribute(name) === value);
    }
    return el.nodeName.toLowerCase() === p;
  });
}

class Element extends Node {
  nodeType = 1;
  attrs = new Map();
  style = { cssText: '', setProperty() {} };
  scrollTop = 0;
  scrollHeight = 0;
  clientHeight = 0;
  offsetWidth = 0;
  constructor(tag) {
    super();
    this._listeners = new Map();
    this.nodeName = tag.toUpperCase();
    if (tag === 'template') this.content = new Fragment();
    const { attrs } = this;
    const list = () => (attrs.get('class') || '').split(/\s+/).filter(Boolean);
    this.classList = {
      contains: (c) => list().includes(c),
      add: (...c) => { attrs.set('class', [...new Set([...list(), ...c])].join(' ')); },
      remove: (...c) => { attrs.set('class', list().filter((x) => !c.includes(x)).join(' ')); },
    };
    const name = (k) => `data-${String(k).replace(/[A-Z]/g, (c) => `-${c.toLowerCase()}`)}`;
    this.dataset = new Proxy({}, { get: (_, k) => attrs.get(name(k)), set: (_, k, v) => { attrs.set(name(k), String(v)); return true; } });
  }
  get id() { return this.attrs.get('id') || ''; }
  get className() { return this.attrs.get('class') || ''; }
  set className(v) { this.attrs.set('class', v); }
  get attributes() { return [...this.attrs].map(([name, value]) => ({ name, value })); }
  hasAttribute(k) { return this.attrs.has(k); }
  getAttribute(k) { return this.attrs.get(k) ?? null; }
  setAttribute(k, v) { this.attrs.set(k, String(v)); }
  removeAttribute(k) { this.attrs.delete(k); }
  get nextElementSibling() { let n = this.nextSibling; while (n && n.nodeType !== 1) n = n.nextSibling; return n; }
  matches(sel) { return matches(this, sel); }
  closest(sel) { for (let n = this; n?.nodeType === 1; n = n.parentNode) if (n.matches(sel)) return n; return null; }
  addEventListener(type, fn) {
    if (!this._listeners.has(type)) this._listeners.set(type, new Set());
    this._listeners.get(type).add(fn);
  }
  removeEventListener(type, fn) { this._listeners.get(type)?.delete(fn); }
  dispatchEvent(ev) {
    const event = { preventDefault() {}, stopPropagation() {}, ...ev, type: ev.type, target: ev.target ?? this };
    for (const fn of [...(this._listeners.get(event.type) || [])]) fn(event);
    return true;
  }
  showModal() { this.open = true; }
  close(value) { this.open = false; this.dispatchEvent({ type: 'close', returnValue: value }); }
  focus() { document.activeElement = this; }
  getBoundingClientRect() { return { left: 0, top: 0, right: 0, bottom: 0, width: 0, height: 0 }; }
  select() {}
  get value() {
    if (this.nodeName === 'SELECT') {
      if (this.typed !== undefined) return this.typed;
      const opts = this.querySelectorAll('option');
      return (opts.find((o) => o.hasAttribute('selected')) || opts[0])?.getAttribute('value') || '';
    }
    return this.typed ?? (this.nodeName === 'TEXTAREA' ? this.textContent : this.getAttribute('value') || '');
  }
  set value(v) { this.typed = v; }
  get innerHTML() {
    const out = (n) => {
      if (n.nodeType === 3) return encode(n.data);
      const tag = n.nodeName.toLowerCase();
      const attrs = n.attributes.map(({ name, value }) => ` ${name}="${encode(value).replace(/"/g, '&quot;')}"`).join('');
      return `<${tag}${attrs}>${VOID.has(tag) ? '' : `${n.childNodes.map(out).join('')}</${tag}>`}`;
    };
    return this.childNodes.map(out).join('');
  }
  set innerHTML(html) {
    const host = this.content || this;
    host.clear();
    const tag = /<\/?([\w-]+)((?:\s+[\w:-]+(?:="[^"]*")?)*)\s*(\/?)>/g;
    let at = host, from = 0;
    for (let m; (m = tag.exec(html));) {
      if (m.index > from) at.append(new Text(decode(html.slice(from, m.index))));
      from = tag.lastIndex;
      const name = m[1].toLowerCase();
      if (m[0][1] === '/') {
        if (at.nodeName.toLowerCase() !== name) throw new Error(`</${name}> closes <${at.nodeName}>`);
        at = at.parentNode;
        continue;
      }
      const el = new Element(name);
      for (const a of m[2].matchAll(/([\w:-]+)(?:="([^"]*)")?/g)) el.attrs.set(a[1], decode(a[2] ?? ''));
      at.append(el);
      if (!m[3] && !VOID.has(name)) at = el;
    }
    if (from < html.length) at.append(new Text(decode(html.slice(from))));
    if (at !== host) throw new Error(`<${at.nodeName}> is not closed`);
  }
}
// attributes the code also reads as properties
for (const k of ['open', 'hidden', 'disabled', 'checked']) {
  Object.defineProperty(Element.prototype, k, {
    get() { return this.attrs.has(k); },
    set(v) { if (v) this.attrs.set(k, ''); else this.attrs.delete(k); },
  });
}

/** Installs the globals the UI modules read, with `html` as the page. Animation frames wait until `flush()`. */
export function installDom(html) {
  root = new Element('body');
  root.innerHTML = html;
  const frames = [], listeners = [];
  Object.assign(globalThis, {
    document: {
      documentElement: { lang: 'en', style: { setProperty() {} }, dataset: {} },
      compatMode: 'CSS1Compat', hidden: false, body: root, activeElement: null, addEventListener: (type, fn) => { listeners.push([type, fn]); }, execCommand: () => false,
      createElement: (tag) => new Element(tag),
      querySelector: (s) => root.querySelector(s),
      querySelectorAll: (s) => root.querySelectorAll(s),
    },
    window: globalThis,
    innerWidth: 1280,
    innerHeight: 900,
    HTMLTemplateElement: Element,
    HTMLDialogElement: class {},
    MutationObserver: class { observe() {} disconnect() {} },
    matchMedia: () => ({ matches: true }),
    addEventListener() {},
    getComputedStyle: () => ({ getPropertyValue: () => '' }),
    requestAnimationFrame: (fn) => frames.push(fn),
    cancelAnimationFrame() {},
    performance: { now: () => 0 }, // drawing takes no time, so a frame is never put off
  });
  return {
    root,
    flush() { while (frames.length) frames.shift()(0); },
    /** Tells the listeners of the document about an event at `target`. */
    fire(type, target, more = {}) { for (const [t, fn] of listeners) if (t === type) fn({ type, target, preventDefault() {}, ...more }); },
  };
}
