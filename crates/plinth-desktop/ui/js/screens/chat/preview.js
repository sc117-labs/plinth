// Previews of `svg`, `mermaid` and `html` code blocks in a finished reply, shown below the block.
//
// The model's text never runs: an SVG is loaded in an <img> (static mode: no scripts, no external resources), and
// Mermaid runs from the app's own pinned file with securityLevel 'strict'; its SVG output is shown the same way.
// An `html` block is rendered by the app's fixed runtime inside a sandboxed srcdoc iframe (sandbox="allow-scripts",
// never allow-same-origin): the runtime builds a whitelisted DOM and applies CSS through CSSOM, so model scripts and
// event attributes do not run and remote resources are not loaded. The Mermaid file is imported only when a mermaid
// preview is opened. No network is used; data: URLs are allowed by the existing img-src of the app's CSP.
import { t } from '../../i18n.js';

/** Sources past these sizes are refused with a short reason instead of freezing the page. */
const SVG_MAX = 500_000;
const MERMAID_MAX = 50_000;
const HTML_MAX = 200_000;
const RUNTIME_PATH = '/js/screens/chat/preview-runtime.js';
const cleanups = new WeakMap();
const SVG_NS = 'http://www.w3.org/2000/svg';
const MERMAID_FILE = './third-party/mermaid/mermaid.min.js';
// System fonts that both the page's canvas measurement and the SVG-as-image document resolve the same way.
// A font loaded by the app itself would not be available inside a data: image document.
const MERMAID_FONT = 'Arial, "Microsoft YaHei UI", "Microsoft YaHei", "Noto Sans CJK SC", sans-serif';

let mermaids = null;
let mermaidSeq = 0;
let queue = Promise.resolve();

/** One Mermaid render at a time: Mermaid keeps the site config in the module. */
function oneAtATime(work) {
  const next = queue.then(work, work);
  queue = next.then(() => {}, () => {});
  return next;
}

function loadMermaid() {
  if (!mermaids) {
    mermaids = import(MERMAID_FILE).then((mod) => {
      const api = globalThis.mermaid || mod.default;
      if (!api || typeof api.render !== 'function') throw new Error('mermaid is unavailable');
      return api;
    }).catch((e) => { mermaids = null; throw e; });
  }
  return mermaids;
}

function toBase64(text) {
  const bytes = new TextEncoder().encode(text);
  let binary = '';
  for (let i = 0; i < bytes.length; i += 0x8000) binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(binary);
}

/** An SVG string as a picture address; UTF-8 text (such as Chinese labels) is kept intact. */
export function svgDataUrl(svg) {
  return `data:image/svg+xml;base64,${toBase64(svg)}`;
}

const collapse = (text, max = 220) => String(text ?? '').replace(/\s+/g, ' ').trim().slice(0, max);

function svgErrorDetail(text) {
  return collapse(String(text ?? '').replace(/^This page contains the following errors:\s*/i, '').split('Below is a rendering')[0]);
}

function viewBoxSize(viewBox) {
  const n = String(viewBox || '').trim().split(/[\s,]+/).map(Number);
  return n.length === 4 && n.every(Number.isFinite) && n[2] > 0 && n[3] > 0 ? [n[2], n[3]] : null;
}

/**
 * Parses and normalizes an SVG: adds the default namespace when the model left it out (an <img> needs it), gives a
 * viewBox-sized intrinsic width and height (Mermaid writes `width="100%"`), and removes active or external links.
 * The result is only ever loaded as an <img>.
 */
export function normalizeSvg(text) {
  if (typeof DOMParser !== 'function') {
    if (!/<svg[\s>]/i.test(text)) throw Object.assign(new Error('not an svg'), { previewKey: 'chat.preview_svg_error' });
    return text;
  }
  const doc = new DOMParser().parseFromString(text, 'image/svg+xml');
  const bad = doc.getElementsByTagName('parsererror')[0];
  if (bad) throw Object.assign(new Error('svg syntax error'), { previewKey: 'chat.preview_svg_error', detail: svgErrorDetail(bad.textContent) });
  const root = doc.documentElement;
  if (!root || root.localName !== 'svg') throw Object.assign(new Error('not an svg'), { previewKey: 'chat.preview_svg_error' });
  if (root.namespaceURI !== SVG_NS) root.setAttribute('xmlns', SVG_NS);
  const size = viewBoxSize(root.getAttribute('viewBox'));
  if (size) {
    for (const [name, value] of [['width', size[0]], ['height', size[1]]]) {
      const current = (root.getAttribute(name) || '').trim();
      if (!current || current.endsWith('%')) root.setAttribute(name, String(value));
    }
  }
  for (const el of [...doc.getElementsByTagName('*')]) {
    if ((el.localName || '').toLowerCase() === 'script') { el.remove(); continue; }
    for (const attr of [...el.attributes]) {
      const key = attr.name.toLowerCase();
      const value = String(attr.value || '').trim();
      const ref = key === 'href' || key.endsWith(':href') || key === 'src';
      const external = ref && value && !value.startsWith('#') && !/^data:/i.test(value);
      if (key.startsWith('on') || (ref && /^javascript:/i.test(value)) || external) {
        if (typeof el.removeAttributeNode === 'function') el.removeAttributeNode(attr);
        else el.removeAttribute(attr.name);
      }
    }
  }
  return new XMLSerializer().serializeToString(doc);
}

function isDark() {
  const mode = globalThis.document?.documentElement?.dataset?.theme;
  if (mode === 'dark') return true;
  if (mode === 'light') return false;
  return typeof matchMedia === 'function' && matchMedia('(prefers-color-scheme: dark)').matches;
}

function renderMermaid(api, source) {
  return oneAtATime(async () => {
    api.initialize({
      startOnLoad: false,
      securityLevel: 'strict',
      theme: isDark() ? 'dark' : 'default',
      suppressErrorRendering: true,
      maxTextSize: MERMAID_MAX,
      // Mermaid's documented default is 500 edges. The pinned 13.0.0 bundle falls back to 5000 unless this is set,
      // so keep the 500 limit here to avoid very large diagrams freezing the page; over it, Mermaid reports its
      // "Edge limit exceeded" error, which the preview shows as the usual diagram syntax error.
      maxEdges: 500,
      fontFamily: MERMAID_FONT,
    });
    const id = `plinth-diagram-${++mermaidSeq}`;
    const { svg } = await api.render(id, source);
    if (typeof svg !== 'string' || !svg.trim()) throw new Error('empty diagram');
    return normalizeSvg(svg);
  });
}

function errorBox(key, detail = '') {
  const box = document.createElement('div');
  box.className = 'md-preview-error';
  box.setAttribute('role', 'status');
  const title = document.createElement('p');
  title.className = 'md-preview-error-title';
  title.textContent = t(key);
  box.append(title);
  if (detail) {
    const more = document.createElement('p');
    more.className = 'md-preview-error-detail';
    more.textContent = detail;
    box.append(more);
  }
  return box;
}

function note(key = 'chat.preview_static') {
  const p = document.createElement('p');
  p.className = 'md-preview-note';
  p.textContent = t(key);
  return p;
}

function picture(url, alt, onError) {
  const img = document.createElement('img');
  img.className = 'md-preview-img';
  img.setAttribute('alt', alt);
  if (onError) img.addEventListener('error', onError, { once: true });
  img.setAttribute('src', url);
  return img;
}

function showFailure(panel, key, detail = '') {
  if (!panel.isConnected) return;
  panel.textContent = '';
  panel.append(errorBox(key, detail));
}

function setButton(button, open) {
  const label = t(open ? 'chat.preview_hide' : 'chat.preview');
  button.setAttribute('aria-expanded', String(open));
  button.setAttribute('title', label);
  const text = button.querySelector('span');
  if (text) text.textContent = label;
}

function prepareSvg(source) {
  if (!source.trim()) return { key: 'chat.preview_empty' };
  if (source.length > SVG_MAX) return { key: 'chat.preview_too_large' };
  try {
    const svg = normalizeSvg(source);
    return { url: svgDataUrl(svg) };
  } catch (e) {
    return { key: e.previewKey || 'chat.preview_svg_error', detail: e.detail || '' };
  }
}

function firstLine(error) {
  const text = String(error?.message || error || '');
  return collapse(text.split(/\r?\n/).map((s) => s.trim()).find(Boolean) || '', 220);
}

function randomChannel() {
  const bytes = new Uint8Array(16);
  if (globalThis.crypto?.getRandomValues) globalThis.crypto.getRandomValues(bytes);
  else for (let i = 0; i < bytes.length; i++) bytes[i] = Math.floor(Math.random() * 256);
  return Array.from(bytes, (b) => b.toString(16).padStart(2, '0')).join('');
}

function dispose(panel) {
  const cleanup = cleanups.get(panel);
  if (cleanup) { cleanups.delete(panel); cleanup(); }
  panel?.remove();
}

function prepareHtml(source) {
  if (!source.trim()) return { key: 'chat.preview_empty' };
  if (source.length > HTML_MAX) return { key: 'chat.preview_html_too_large' };
  return {};
}

/**
 * Shows a static HTML preview in a sandboxed srcdoc frame. The frame's srcdoc is a fixed shell that loads only the
 * app's own runtime script; the model's HTML is sent afterwards as a string with a random channel. The runtime
 * builds the DOM from a whitelist, so model scripts never run and remote resources are never requested.
 */
function showHtml(panel, source) {
  const channel = randomChannel();
  const iframe = document.createElement('iframe');
  iframe.className = 'md-preview-frame';
  iframe.setAttribute('sandbox', 'allow-scripts');
  iframe.setAttribute('referrerpolicy', 'no-referrer');
  iframe.setAttribute('title', t('chat.preview_alt_html'));

  let timer = null;
  let sent = false;
  const cleanup = () => {
    if (timer) { clearTimeout(timer); timer = null; }
    if (typeof window !== 'undefined' && typeof window.removeEventListener === 'function') window.removeEventListener('message', onMessage);
  };
  const stop = () => { cleanup(); cleanups.delete(panel); };
  const fail = (key = 'chat.preview_failed') => {
    stop();
    if (!panel.isConnected) return;
    panel.textContent = '';
    panel.append(errorBox(key));
  };
  const onMessage = (event) => {
    if (!panel.isConnected) { stop(); return; }
    if (event.source !== iframe.contentWindow) return;
    const data = event.data;
    if (!data || typeof data !== 'object' || data.channel !== channel) return;
    if (data.type === 'ready') {
      if (sent) return;
      sent = true;
      if (timer) { clearTimeout(timer); timer = null; }
      try {
        if (iframe.contentWindow) iframe.contentWindow.postMessage({ channel, html: source }, '*');
      } catch {
        fail();
      }
    } else if (data.type === 'done') {
      stop();
    } else if (data.type === 'error') {
      fail(data.code === 'too_large' ? 'chat.preview_html_too_large' : 'chat.preview_failed');
    }
  };
  cleanups.set(panel, stop);
  if (typeof window !== 'undefined' && typeof window.addEventListener === 'function') window.addEventListener('message', onMessage);
  timer = setTimeout(() => {
    if (!panel.isConnected) { stop(); return; }
    fail();
  }, 8000);
  if (timer && typeof timer.unref === 'function') timer.unref();
  panel.append(iframe, note('chat.preview_html_note'));
  iframe.srcdoc = `<!doctype html><meta charset="utf-8"><body><script src="${RUNTIME_PATH}?channel=${channel}"></script></body>`;
}

/** Expands or collapses the preview panel below the code block of `button`. */
export async function togglePreview(button) {
  const block = button?.closest?.('.md-code');
  if (!block) return;
  const old = block.querySelector('.md-preview');
  if (button.getAttribute('aria-expanded') === 'true') {
    if (old) dispose(old);
    setButton(button, false);
    return;
  }
  if (old) dispose(old);
  setButton(button, true);

  const kind = button.dataset.kind === 'mermaid' ? 'mermaid' : button.dataset.kind === 'html' ? 'html' : 'svg';
  const source = block.querySelector('code')?.textContent ?? '';
  const panel = document.createElement('div');
  panel.className = 'md-preview';
  panel.setAttribute('data-kind', kind);
  const pre = block.querySelector('pre');
  if (pre && pre.parentNode === block) block.insertBefore(panel, pre.nextSibling);
  else block.append(panel);

  if (kind === 'svg') {
    const ready = prepareSvg(source);
    if (ready.key) { panel.append(errorBox(ready.key, ready.detail)); return; }
    const img = picture(ready.url, t('chat.preview_alt_svg'), () => showFailure(panel, 'chat.preview_failed'));
    panel.append(img, note());
    return;
  }

  if (kind === 'html') {
    const ready = prepareHtml(source);
    if (ready.key) { panel.append(errorBox(ready.key)); return; }
    showHtml(panel, source);
    return;
  }

  if (!source.trim()) { panel.append(errorBox('chat.preview_empty')); return; }
  if (source.length > MERMAID_MAX) { panel.append(errorBox('chat.preview_too_large')); return; }
  const loading = document.createElement('p');
  loading.className = 'md-preview-note';
  loading.setAttribute('role', 'status');
  loading.textContent = t('chat.preview_loading');
  panel.append(loading);
  let api;
  try {
    api = await loadMermaid();
  } catch {
    showFailure(panel, 'chat.preview_mermaid_load_error');
    return;
  }
  let svg;
  try {
    svg = await renderMermaid(api, source);
  } catch (e) {
    showFailure(panel, 'chat.preview_mermaid_error', firstLine(e));
    return;
  }
  if (!panel.isConnected) return;
  panel.textContent = '';
  const img = picture(svgDataUrl(svg), t('chat.preview_alt_mermaid'), () => showFailure(panel, 'chat.preview_failed'));
  panel.append(img, note());
}

export const actions = { 'chat-preview': (button) => togglePreview(button) };
