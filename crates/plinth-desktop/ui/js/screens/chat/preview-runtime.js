// The trusted runtime inside a static HTML preview's sandboxed srcdoc frame.
//
// The iframe has sandbox="allow-scripts" and never allow-same-origin, so this script runs in an opaque origin: it
// cannot read the app's DOM or storage and cannot call Tauri commands. The frame's srcdoc is a fixed shell with only
// this external app script; the model's HTML arrives later as a string in a postMessage from the parent page, matched
// by a random channel.
//
// The model's HTML is never inserted as markup into this document. It is parsed with DOMParser into an inert document
// (no scripts, no event handlers, no resource loading), then a fresh whitelisted DOM is built node by node: only the
// allowed elements and a few plain attributes are created, script and active elements and every on* attribute are left
// out, img keeps only data:image sources, and CSS (style elements and style attributes) is applied through CSSOM after
// dropping @import and any url() that is not a data: image. No model script or event handler can run, and no remote
// resource is requested from here.

(function () {
  'use strict';
  const script = document.currentScript;
  if (!script) return;
  let channel = '';
  try { channel = new URL(script.src).searchParams.get('channel') || ''; } catch { return; }
  if (!/^[a-f0-9]{16,64}$/.test(channel)) return;

  const XHTML = 'http://www.w3.org/1999/xhtml';
  const ALLOWED = new Set(['p', 'div', 'span', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'ul', 'ol', 'li', 'table', 'thead', 'tbody', 'tr', 'th', 'td', 'code', 'pre', 'blockquote', 'strong', 'em', 'b', 'i', 'u', 's', 'br', 'hr', 'img']);
  // Containers whose content must not be kept (style is collected for CSSOM before this check).
  const DROP = new Set(['script', 'style', 'link', 'meta', 'iframe', 'object', 'embed', 'form', 'input', 'button', 'svg', 'foreignobject', 'template', 'noscript', 'base', 'title', 'frame', 'frameset', 'applet', 'portal', 'select', 'option', 'optgroup', 'textarea', 'datalist', 'output', 'progress', 'meter', 'canvas', 'audio', 'video', 'source', 'track']);
  // Same attribute whitelist for every kept element, including the destination <html> and <body> themselves.
  const GLOBAL_ATTRS = new Set(['class', 'id', 'title', 'lang', 'dir']);
  const TAG_ATTRS = {
    img: new Set(['src', 'alt', 'width', 'height']),
    th: new Set(['colspan', 'rowspan', 'scope']),
    td: new Set(['colspan', 'rowspan']),
    ol: new Set(['start', 'reversed', 'type']),
    li: new Set(['value']),
  };
  const MAX_ELEMENTS = 20000;
  const MAX_DEPTH = 120;
  const DATA_IMAGE = /^data:image\/[a-z0-9.+-]+(?:;[a-z0-9=._+-]+)*,/i;
  const VOID = new Set(['br', 'hr', 'img']);

  const post = (message) => {
    try { window.parent.postMessage(Object.assign({ channel }, message), '*'); } catch { /* the frame is gone */ }
  };

  const tooLarge = () => {
    const error = new Error('too_large');
    error.code = 'too_large';
    return error;
  };

  /** Resolves CSS escape sequences so a hidden url( or @import is seen as plain text before it is checked. */
  function decodeCss(text) {
    let out = '';
    for (let i = 0; i < text.length; i++) {
      const ch = text[i];
      if (ch !== '\\') { out += ch; continue; }
      const next = text[++i];
      if (next === undefined) break;
      if (next === '\n' || next === '\r' || next === '\f') {
        if (next === '\r' && text[i + 1] === '\n') i++;
        continue;
      }
      if (/[0-9a-fA-F]/.test(next)) {
        let hex = next;
        while (hex.length < 6 && i + 1 < text.length && /[0-9a-fA-F]/.test(text[i + 1])) hex += text[++i];
        if (i + 1 < text.length && /[ \t\r\n\f]/.test(text[i + 1])) i++;
        const cp = parseInt(hex, 16);
        out += cp > 0 && cp <= 0x10ffff && !(cp >= 0xd800 && cp <= 0xdfff) ? String.fromCodePoint(cp) : '\uFFFD';
      } else {
        out += next;
      }
    }
    return out;
  }

  /** Drops @import rules from CSS text; constructable stylesheets ignore them too, this keeps the console clean. */
  const stripImports = (css) => css.replace(/@import\b[^;{}]*(?:;|$)/gi, '');

  /** True only when a CSS value cannot fetch anything: every url() must be a data: image and no other loader is used. */
  function safeCssValue(raw) {
    const value = decodeCss(String(raw ?? ''));
    if (!value) return true;
    if (/@import\b/i.test(value) || /expression\s*\(/i.test(value) || /javascript\s*:/i.test(value) || /-moz-binding\b/i.test(value) || /\bbehavior\s*:/i.test(value)) return false;
    if (/(?:^|[^\w-])(?:image-set|-webkit-image-set|src|cross-fade)\s*\(/i.test(value)) return false;
    let ok = true;
    const url = /url\s*\(\s*(?:"([^"]*)"|'([^']*)'|([^)]*?))\s*\)/gi;
    const rest = value.replace(url, (_, a, b, c) => {
      const target = String(a ?? b ?? c ?? '').trim();
      if (!/^data:image\//i.test(target)) ok = false;
      return ' ';
    });
    if (!ok || /url\s*\(/i.test(rest)) return false;
    return true;
  }

  function cleanStyle(style) {
    for (let i = style.length - 1; i >= 0; i--) {
      const prop = style[i];
      if (!safeCssValue(style.getPropertyValue(prop))) style.removeProperty(prop);
    }
  }

  function cleanRules(owner, rules) {
    for (let i = rules.length - 1; i >= 0; i--) {
      const rule = rules[i];
      if (rule.type === 3 || (rule.constructor && rule.constructor.name === 'CSSImportRule')) {
        try { owner.deleteRule(i); } catch { /* already ignored */ }
        continue;
      }
      if (rule.style) cleanStyle(rule.style);
      if (rule.cssRules) cleanRules(rule, rule.cssRules);
    }
  }

  /**
   * Applies the model's <style> text through constructable stylesheets (CSSOM), with unsafe rules removed first.
   * The stylesheet is parsed from the original text so valid CSS escapes (selectors like `.w-1\/2`, string values
   * like "\A") keep their meaning. Decoding is only used inside safeCssValue for the security inspection of each
   * resolved declaration value.
   */
  function adoptStyles(texts) {
    if (!texts.length || typeof CSSStyleSheet !== 'function') return;
    const sheets = [];
    for (const raw of texts) {
      if (!raw) continue;
      const css = stripImports(String(raw));
      if (!css.trim()) continue;
      let sheet;
      try {
        sheet = new CSSStyleSheet();
        sheet.replaceSync(css);
      } catch {
        continue;
      }
      cleanRules(sheet, sheet.cssRules);
      if (sheet.cssRules.length) sheets.push(sheet);
    }
    if (!sheets.length) return;
    try { document.adoptedStyleSheets = [...document.adoptedStyleSheets, ...sheets]; } catch { /* older engine */ }
  }

  /**
   * Applies one style attribute declaration by declaration through CSSOM after removing unsafe properties. The
   * attribute is parsed as written (escapes intact) and each resolved value is checked for unsafe loaders.
   */
  function applyInlineStyle(el, raw) {
    if (!raw) return;
    const probe = document.createElement('span');
    try { probe.style.cssText = stripImports(String(raw)); } catch { return; }
    for (let i = 0; i < probe.style.length; i++) {
      const prop = probe.style[i];
      const value = probe.style.getPropertyValue(prop);
      if (!safeCssValue(value)) continue;
      const priority = probe.style.getPropertyPriority(prop);
      try { el.style.setProperty(prop, value, priority); } catch { /* unknown property */ }
    }
  }

  function safeAttr(name, value) {
    const v = String(value ?? '');
    if (/^\s*(?:javascript|vbscript|data:text\/html)/i.test(v)) return false;
    if (name === 'width' || name === 'height') {
      if (/^\d{1,3}%$/.test(v)) return Number(v.slice(0, -1)) <= 100;
      return /^\d{1,4}$/.test(v) && Number(v) <= 4096;
    }
    if (name === 'colspan' || name === 'rowspan') return /^\d{1,3}$/.test(v) && Number(v) >= 1 && Number(v) <= 100;
    if (name === 'scope') return /^(row|col|rowgroup|colgroup)$/i.test(v);
    if (name === 'type') return /^[1aAiI]$/.test(v);
    if (name === 'start' || name === 'value') return /^-?\d{1,6}$/.test(v);
    if (name === 'reversed') return true;
    return v.length <= 4000;
  }

  function copyAttrs(source, target, tag) {
    for (const attr of source.attributes) {
      const name = attr.name.toLowerCase();
      const value = attr.value;
      if (name === 'style') { applyInlineStyle(target, value); continue; }
      if (name === 'src') continue; // set only for img, after the data:image check
      if (name.startsWith('on')) continue;
      if (!GLOBAL_ATTRS.has(name) && !(TAG_ATTRS[tag] && TAG_ATTRS[tag].has(name))) continue;
      if (!safeAttr(name, value)) continue;
      try { target.setAttribute(name, value); } catch { /* invalid name */ }
    }
  }

  function copyTree(source, target, depth, state) {
    if (depth > MAX_DEPTH) throw tooLarge();
    for (const node of source.childNodes) {
      if (node.nodeType === 3) {
        if (node.data) target.appendChild(document.createTextNode(node.data));
        continue;
      }
      if (node.nodeType !== 1) continue;
      if (node.namespaceURI && node.namespaceURI !== XHTML) continue; // SVG/MathML subtrees stay out
      const tag = node.localName.toLowerCase();
      if (tag === 'style') { state.styles.push(node.textContent || ''); continue; }
      if (DROP.has(tag)) continue;
      if (!ALLOWED.has(tag)) { copyTree(node, target, depth + 1, state); continue; }
      if (++state.elements > MAX_ELEMENTS) throw tooLarge();
      if (tag === 'img') {
        const src = String(node.getAttribute('src') || '').trim();
        if (src && !/[\x00-\x1f]/.test(src) && DATA_IMAGE.test(src)) {
          const img = document.createElement('img');
          copyAttrs(node, img, 'img');
          img.setAttribute('src', src);
          target.appendChild(img);
        } else {
          // Images that are not embedded data: images are shown as their alt text instead of being loaded.
          const alt = node.getAttribute('alt') || '';
          if (alt) target.appendChild(document.createTextNode(alt));
        }
        continue;
      }
      const el = document.createElement(tag);
      copyAttrs(node, el, tag);
      if (!VOID.has(tag)) copyTree(node, el, depth + 1, state);
      target.appendChild(el);
    }
  }

  function render(html) {
    // DOMParser returns an inert document: scripts do not execute and none of its resources are fetched, and its
    // style attributes do not trip the app's style-src CSP while parsing (nothing from it is imported as-is).
    const parsed = new DOMParser().parseFromString(html, 'text/html');
    const fragment = document.createDocumentFragment();
    const state = { elements: 0, styles: [] };
    if (parsed.head) {
      for (const style of parsed.head.querySelectorAll('style')) {
        if (style.namespaceURI === XHTML && !style.closest('noscript, template')) state.styles.push(style.textContent || '');
      }
    }
    // Safe attributes and styles written on the page's <html> and <body> (class, lang, dir, title, id, style) move
    // onto this frame's documentElement and body with the same whitelist, so page-wide rules keep working.
    if (parsed.documentElement && document.documentElement) copyAttrs(parsed.documentElement, document.documentElement, 'html');
    if (parsed.body && document.body) {
      copyAttrs(parsed.body, document.body, 'body');
      copyTree(parsed.body, fragment, 0, state);
    }
    const root = document.body || document.documentElement;
    root.textContent = '';
    root.appendChild(fragment);
    adoptStyles(state.styles);
  }

  let rendered = false;
  window.addEventListener('message', (event) => {
    if (event.source !== window.parent) return;
    const data = event.data;
    if (!data || typeof data !== 'object' || data.channel !== channel) return;
    if (typeof data.html !== 'string' || rendered) return;
    rendered = true;
    try {
      render(data.html);
      post({ type: 'done' });
    } catch (error) {
      post({ type: 'error', code: error && error.code === 'too_large' ? 'too_large' : 'failed' });
    }
  });
  post({ type: 'ready' });
})();
