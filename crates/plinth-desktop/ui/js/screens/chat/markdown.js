// A model's reply as HTML: Markdown (markdown-it), code colours (highlight.js) and formulas (Temml, MathML output).
//
// The text comes from a model, so it is untrusted. What keeps it harmless, in one place:
//   * raw HTML is never parsed as HTML: markdown-it runs with `html: false`, so a tag shows as the text it is;
//   * a link may only be http, https or mailto, and carries its address in `data-url`, never in `href`: nothing the
//     model wrote can navigate this window. screens/chat.js hands the address to the backend, like every other link;
//   * a picture is never loaded; it is drawn as a link to it;
//   * Temml runs without `trust` (no \href, \class, \style, \includegraphics), and its markup goes through an allowlist;
//   * no `style` attribute is written: the CSP would block it. Temml's few layout styles travel in `data-ms` and
//     view.js sets them through CSSOM.
// A failure in the colours or in one formula shows that piece as plain text. A failure of the parser shows the whole
// reply as plain text. A reply never disappears.
//
// Everything here returns strings and touches no DOM; view.js puts the blocks on the page.
import MarkdownIt from './third-party/markdown-it/markdown-it.esm.min.mjs';
import temml from './third-party/temml/temml.min.mjs';
import hljs from './third-party/highlight/highlight.min.mjs';
import powershell from './third-party/highlight/powershell.min.mjs';
import dockerfile from './third-party/highlight/dockerfile.min.mjs';
import dos from './third-party/highlight/dos.min.mjs';
import { esc, ico } from '../../util.js';
import { t, ta } from '../../i18n.js';

for (const [name, grammar] of Object.entries({ powershell, dockerfile, dos })) hljs.registerLanguage(name, grammar);

/** Past these sizes the piece stays plain text: colouring it would cost more than it helps. */
const CODE_COLOUR_MAX = 100_000;
const TEX_MAX = 10_000;

/* ---------- small cache: a formula is worked out once, however often its paragraph is drawn ---------- */
function memo(limit, work) {
  const seen = new Map();
  return (key, ...args) => {
    if (seen.has(key)) return seen.get(key);
    const value = work(...args);
    if (seen.size >= limit) seen.delete(seen.keys().next().value);
    seen.set(key, value);
    return value;
  };
}

/* ---------- code ---------- */
function colour(code, lang) {
  try { return hljs.highlight(code, { language: lang, ignoreIllegals: true }).value; } catch { return esc(code); }
}

const PREVIEW_LANGS = new Set(['mermaid', 'svg', 'html']);

function codeHtml(source, info, done = false) {
  const code = source.replace(/\n$/, '');
  const lang = String(info || '').trim().split(/\s+/)[0].slice(0, 40);
  const known = lang && code.length <= CODE_COLOUR_MAX && hljs.getLanguage(lang);
  const body = known ? colour(code, lang) : esc(code);
  const label = lang || t('chat.code_plain');
  const kind = lang.toLowerCase();
  // a preview is offered only for a finished reply: a streaming block has no button to redraw
  const preview = done && PREVIEW_LANGS.has(kind)
    ? `<button type="button" class="btn btn-ghost sm" data-action="chat-preview" data-kind="${kind}" aria-expanded="false" title="${ta('chat.preview')}">${ico('eye', true)}<span>${t('chat.preview')}</span></button>`
    : '';
  const copy = `<button type="button" class="btn btn-ghost sm" data-action="chat-copy-code" title="${ta('chat.copy_code')}">${ico('copy', true)}<span>${t('common.copy')}</span></button>`;
  return `<div class="md-code"><div class="md-code-head"><span class="md-lang">${esc(label)}</span>`
    + `<span class="md-code-acts">${preview}${copy}</span></div>`
    + `<pre tabindex="0" role="group" aria-label="${esc(label)}"><code>${body}</code></pre></div>`;
}

/* ---------- formulas ---------- */
const MATH_TAGS = /^(?:math|semantics|none|m(?:i|n|o|s|row|sup|sub|subsup|under|over|underover|frac|sqrt|root|table|tr|td|text|space|style|padded|phantom|enclose|multiscripts|prescripts|error))$/;
const MATH_ATTRS = /^(?:class|accent|accentunder|columnalign|depth|display|displaystyle|fence|form|height|largeop|linebreak|linethickness|lspace|mathbackground|mathcolor|mathsize|mathvariant|maxsize|minsize|movablelimits|notation|rowspacing|rspace|scriptlevel|separator|stretchy|symmetric|voffset|width)$/;
// Every CSS property the pinned Temml (0.14.1) writes on a MathML node, read from its source, except position, right and
// bottom (\llap): a formula may not leave its place in the text. An update of Temml means reading that list again.
const MATH_STYLES = new Set(['border', 'border-top', 'border-right', 'border-bottom', 'border-left', 'color', 'display', 'font-family', 'font-style',
  'font-weight', 'height', 'justify-content', 'left', 'margin-left', 'math-depth', 'padding', 'padding-top', 'padding-right', 'padding-bottom',
  'padding-left', 'text-align', 'transform', 'width']);
const TAG = /<(\/?)([A-Za-z][\w-]*)((?:\s+[\w:-]+="[^"<>]*")*)\s*\/?>/g;

/** The declarations of a `style` attribute that are on the list, with plain values: no url(), no var(), no escapes. */
const mathStyle = (value) => value.split(';').map((s) => /^\s*([a-z-]+)\s*:\s*((?:[-\w#.%,'\s]|scaleX\(-1\))+)$/.exec(s))
  .filter((m) => m && MATH_STYLES.has(m[1])).map((m) => `${m[1]}:${m[2].trim()}`).join(';');

/** Temml's markup with only MathML left in it. Anything else in it is an error, and the caller shows the source. */
export function cleanMath(markup) {
  if (markup.replace(TAG, '').includes('<')) throw new Error('unexpected markup');
  return markup.replace(TAG, (_, close, tag, attrs) => {
    if (!MATH_TAGS.test(tag) && tag !== 'span') throw new Error('unexpected tag');
    if (close) return `</${tag}>`;
    let kept = '';
    for (const [, name, value] of attrs.matchAll(/([\w:-]+)="([^"]*)"/g)) {
      if (name === 'style') {
        const safe = mathStyle(value);
        if (safe) kept += ` data-ms="${safe}"`;
      } else if (MATH_ATTRS.test(name)) kept += ` ${name}="${value}"`;
    }
    return `<${tag}${kept}>`;
  });
}

const mathMarkup = memo(500, (tex, display) => {
  try {
    if (tex.length > TEX_MAX) return null;
    return cleanMath(temml.renderToString(tex, { displayMode: display, throwOnError: true, trust: false, maxSize: [20, 50], maxExpand: 300 }));
  } catch { return null; }
});

/** One formula, or its source as it was written when Temml cannot read it. */
function mathHtml(tex, display, source) {
  const markup = mathMarkup(`${display ? 1 : 0}${tex}`, tex, display);
  return markup ?? `<code class="md-tex">${esc(source)}</code>`;
}

const TEXY = /[\\^_=<>{}]/;
/** Whether `$body$` reads as a formula and not as two amounts, shell variables or plain words between two dollar signs. */
export function looksLikeMath(body, before = '', after = '') {
  if (!body || /^\s|\s$/.test(body) || body.includes('`')) return false;
  if (/[\w$]/.test(before) || /\d/.test(after)) return false; // US$5, $5-$10
  if (/[/,:;(|&]$/.test(body)) return false; // $HOME/$USER, "$5, $"
  if (TEXY.test(body)) return !/^\d[\d,.]*\s+[A-Za-z]{2,}\s/.test(body); // "$5 for x_1 and y$" is still money
  if (/[\u3400-\u9fff\uff00-\uffef]/.test(body)) return false;
  if (/^\d/.test(body) && /[A-Za-z]{2,}/.test(body)) return false; // 5 million
  return !/[A-Za-z]{2,}\s+[A-Za-z]{2,}/.test(body);
}

function mathInline(state, silent) {
  const { src, pos, posMax } = state;
  const dollar = src[pos] === '$';
  if (!dollar && !(src[pos] === '\\' && (src[pos + 1] === '(' || src[pos + 1] === '['))) return false;
  let end, open, display = false;
  if (dollar && src[pos + 1] !== '$') {
    open = '$';
    for (end = pos + 1; end < posMax && src[end] !== '$'; end++) if (src[end] === '\\') end++;
    if (end >= posMax || !looksLikeMath(src.slice(pos + 1, end), src[pos - 1], src[end + 1])) return false;
  } else {
    open = src.slice(pos, pos + 2);
    display = open !== '\\(';
    const close = open === '$$' ? '$$' : open === '\\(' ? '\\)' : '\\]';
    // A search that ran to the end once would run to the end again from every later opener.
    const missing = state.mathMissing ||= {};
    if (missing[open]) return false;
    end = src.indexOf(close, pos + 2);
    if (end < 0 || end + 2 > posMax) { missing[open] = true; return false; }
    if (!src.slice(pos + 2, end).trim()) return false;
  }
  if (!silent) {
    const token = state.push('math', '', 0);
    token.content = src.slice(pos + open.length, end);
    token.markup = src.slice(pos, end + open.length);
    token.meta = { display };
  }
  state.pos = end + open.length;
  return true;
}

/** `$$ … $$` or `\[ … \]` on lines of their own. While the reply still streams, an opened one is held as plain source. */
function mathBlock(state, start, endLine, silent) {
  if (state.sCount[start] - state.blkIndent >= 4) return false;
  const at = state.bMarks[start] + state.tShift[start];
  const open = state.src.slice(at, at + 2);
  if (open !== '$$' && open !== '\\[') return false;
  const close = open === '$$' ? '$$' : '\\]';
  const first = state.src.slice(at + 2, state.eMarks[start]);
  let line = start, content, cut = first.indexOf(close);
  let closed = cut >= 0;
  if (closed) {
    if (first.slice(cut + 2).trim() || !first.slice(0, cut).trim()) return false; // the inline rule reads it
    content = first.slice(0, cut);
  } else {
    // Each failed search is remembered, or a reply of nothing but openers would be searched once per line.
    const missing = state.env.mathMissing ||= {}, stop = state.env.mathStop ||= {};
    if (missing[open] === endLine || start < stop[open]) return false;
    content = first;
    for (line = start + 1; line < endLine; line++) {
      const from = state.bMarks[line] + state.tShift[line];
      if (from < state.eMarks[line] && state.sCount[line] < state.blkIndent) break;
      const text = state.src.slice(from, state.eMarks[line]);
      cut = text.indexOf(close);
      if (cut >= 0) {
        if (text.slice(cut + 2).trim()) { stop[open] = line; return false; }
        content += `\n${text.slice(0, cut)}`;
        closed = true;
        break;
      }
      content += `\n${text}`;
    }
    if (!closed && !(state.env.live && line >= endLine)) { missing[open] = endLine; return false; }
    if (closed && !content.trim()) return false;
  }
  if (silent) return true;
  const token = state.push('math', '', 0);
  token.block = true;
  token.content = content.trim();
  token.markup = closed ? `${open}${content}${close}` : `${open}${content}`;
  token.meta = { display: true, open: !closed };
  token.map = [start, Math.min(line + 1, endLine)];
  state.line = Math.min(line + 1, endLine);
  return true;
}

/** `- [ ]` and `- [x]`: the brackets become a box that says its state in words. */
function taskLists(state) {
  const list = state.tokens;
  for (let i = 2; i < list.length; i++) {
    if (list[i].type !== 'inline' || list[i - 1].type !== 'paragraph_open' || list[i - 2].type !== 'list_item_open') continue;
    const mark = /^\[([ xX])\](?:\s|$)/.exec(list[i].content);
    const text = list[i].children[0];
    if (!mark || text?.type !== 'text' || !text.content.startsWith(mark[0].slice(0, 3))) continue;
    text.content = text.content.slice(3).trimStart();
    const box = new state.Token('task', '', 0);
    box.meta = { done: mark[1] !== ' ' };
    list[i].children.unshift(box);
    list[i - 2].attrJoin('class', 'md-task');
  }
}

/* ---------- the parser ---------- */
const safeUrl = (url) => /^(?:https?:\/\/|mailto:)[^\s]/i.test(url.trim());
const linkOpen = (url) => `<a class="md-link" role="link" tabindex="0" data-action="chat-link" data-url="${esc(url)}" title="${esc(url)}">`;

const md = new MarkdownIt({ html: false, linkify: true, breaks: true, typographer: false });
md.validateLink = safeUrl;
md.linkify.set({ fuzzyLink: false, fuzzyEmail: false, fuzzyIP: false });
md.inline.ruler.before('escape', 'math', mathInline);
md.block.ruler.before('fence', 'math', mathBlock, { alt: ['paragraph', 'reference', 'blockquote', 'list'] });
md.core.ruler.push('tasks', taskLists);

const R = md.renderer.rules;
R.math = (tokens, i) => {
  const { content, markup, meta, block } = tokens[i];
  const body = meta.open ? `<code class="md-tex">${esc(markup)}</code>` : mathHtml(content, meta.display, markup);
  return block ? `<div class="md-math">${body}</div>` : body;
};
R.task = (tokens, i) => {
  const { done } = tokens[i].meta;
  return `<span class="md-box${done ? ' on' : ''}" role="img" aria-label="${ta(done ? 'chat.task_done' : 'chat.task_open')}">${done ? ico('check', true) : ''}</span>`;
};
R.fence = (tokens, i, options, env) => codeHtml(tokens[i].content, tokens[i].info, !env?.live);
R.code_block = (tokens, i) => codeHtml(tokens[i].content, '');
R.code_inline = (tokens, i) => `<code>${esc(tokens[i].content)}</code>`;
R.link_open = (tokens, i) => linkOpen(tokens[i].attrGet('href') || '');
R.image = (tokens, i) => {
  const url = tokens[i].attrGet('src') || '';
  const text = `${ico('external', true)}${esc(tokens[i].content || url)}`;
  // inside a link already: a second link in it would break the first
  let depth = 0;
  for (let k = 0; k < i; k++) depth += tokens[k].type === 'link_open' ? 1 : tokens[k].type === 'link_close' ? -1 : 0;
  return depth > 0 ? text : `${linkOpen(url)}${text}</a>`;
};
// The page already has an h1 and an h2, so a reply starts at h3; the size comes from the class.
R.heading_open = (tokens, i) => `<h${Math.min(6, +tokens[i].tag[1] + 2)} class="md-h${tokens[i].tag[1]}">`;
R.heading_close = (tokens, i) => `</h${Math.min(6, +tokens[i].tag[1] + 2)}>`;
R.table_open = () => `<div class="md-table" tabindex="0" role="group" aria-label="${ta('chat.table')}"><table>`;
R.table_close = () => '</table></div>';
// markdown-it aligns a cell with a style attribute, which the CSP blocks
const cell = (tokens, i) => {
  const align = /text-align:(left|center|right)/.exec(tokens[i].attrGet('style') || '')?.[1];
  return `<${tokens[i].tag}${align ? ` class="md-${align}"` : ''}>`;
};
R.th_open = cell;
R.td_open = cell;

/** The top-level blocks of `src`: `[{ line, type, html() }]`. */
function parse(src, live) {
  const env = { live };
  const tokens = md.parse(src, env);
  const blocks = [];
  for (let i = 0, from = 0, depth = 0; i < tokens.length; i++) {
    depth += tokens[i].nesting;
    if (depth) continue;
    const part = tokens.slice(from, i + 1);
    blocks.push({ line: part[0].map?.[0] ?? 0, type: part[0].type, html: () => md.renderer.render(part, md.options, env).trim() });
    from = i + 1;
  }
  return blocks;
}

const plain = (src) => (src ? [`<p class="md-plain">${esc(src)}</p>`] : []);
const newlines = (s) => (s.includes('\r') ? s.replace(/\r\n?/g, '\n') : s);

/** The UTF-16 offset where each line of `src` begins, counting both `\n` and `\r\n` as one break (as the markdown parser does). */
function lineStarts(src) {
  const out = [0];
  for (let i = 0; i < src.length; i++) {
    if (src[i] === '\n') out.push(i + 1);
    else if (src[i] === '\r') { if (src[i + 1] === '\n') i++; out.push(i + 1); }
  }
  return out;
}

/** A finished reply: one `{ html, at }` per top-level block, `at` being the block's UTF-16 offset in the reply text. */
export function markdownBlocksAt(content) {
  const src = String(content ?? '');
  try {
    const starts = lineStarts(src);
    return parse(newlines(src), false).map((b) => ({ html: b.html(), at: starts[b.line] ?? src.length }));
  } catch {
    return plain(src).map((html) => ({ html, at: 0 }));
  }
}

/** A finished reply: one HTML string per top-level block. */
export function markdownBlocks(content) {
  return markdownBlocksAt(content).map((b) => b.html);
}

/* ---------- while the reply streams ---------- */
// The last line, when it holds nothing but the start of a marker. "-" under a paragraph is a heading for one moment and
// a list the next, and two backticks are text until the third: such a line waits for its next character.
const HALF_LINE = /^[ \t>]*(?:[-*+=_~`#|$\\]+|\d{1,9}[.)]?|>)[ \t]*$/;
function dropHalfLine(src) {
  const at = src.lastIndexOf('\n') + 1;
  return src.length - at <= 40 && HALF_LINE.test(src.slice(at)) ? src.slice(0, at) : src;
}

/** The start of a table whose `|---|` row has not arrived in full yet, with that row added; null when it is not one. */
function healTable(src, block) {
  if (block?.type !== 'paragraph_open') return null;
  const lines = src.split('\n');
  if (lines.length > 1 && /^[ \t|:-]*$/.test(lines.at(-1))) lines.pop();
  let head = lines.pop().trim();
  if (!head.endsWith('|')) head += '|';
  const cells = head.slice(1, -1).split(/(?<!\\)\|/).length;
  if (head[0] !== '|' || cells < 2) return null;
  return [...lines, head, `|${'---|'.repeat(cells)}`].join('\n');
}

/**
 * The blocks of one reply as it grows. Text can only change the last two top-level blocks: the last one is still being
 * written, and its first characters may turn out to belong to the one before ("2" after a list, then "2."). Every block
 * before those is frozen: its string is kept, and `stable` tells view.js not to look at its nodes again. So a tick costs
 * the size of the last blocks, not of the reply. When the reply is done it is parsed once as a whole, which settles what
 * only the end can tell (a link definition on the last line).
 */
export class ReplyFeed {
  constructor() { this.reset(); }
  reset() { this.head = ''; this.frozen = []; this.frozenAt = []; this.result = null; this.key = null; }
  update(content, done) {
    const raw = String(content ?? '');
    // the blocks carry words of the interface (Copy), so another language is another result
    const key = `${done ? 1 : 0}${t('common.copy')}`;
    if (this.result && this.key === key && this.raw === raw) return this.result;
    if (this.key !== key) this.reset();
    this.key = key;
    this.raw = raw;
    if (done) {
      const list = markdownBlocksAt(raw);
      this.result = { blocks: list.map((b) => b.html), at: list.map((b) => b.at), stable: 0 };
    } else {
      this.result = this.grow(newlines(raw));
    }
    return this.result;
  }
  grow(src) {
    if (!src.startsWith(this.head)) { this.head = ''; this.frozen = []; this.frozenAt = []; }
    let tail = src.slice(this.head.length);
    try {
      tail = dropHalfLine(tail);
      let text = tail;
      let blocks = parse(text, true);
      const table = healTable(tail, blocks.at(-1));
      if (table) { text = table; blocks = parse(text, true); }
      // All of them are drawn before any is kept: one that fails must not leave half of this round frozen, or the next
      // round would show those blocks twice.
      const html = blocks.map((b) => b.html());
      const starts = lineStarts(text);
      const offs = blocks.map((b) => this.head.length + (starts[b.line] ?? text.length));
      const settled = blocks.length - 2;
      if (settled > 0) {
        let at = 0;
        for (let n = blocks[settled].line; n > 0; n--) at = tail.indexOf('\n', at) + 1;
        this.frozen.push(...html.splice(0, settled));
        this.frozenAt.push(...offs.splice(0, settled));
        this.head += tail.slice(0, at);
      }
      return { blocks: [...this.frozen, ...html], at: [...this.frozenAt, ...offs], stable: this.frozen.length };
    } catch {
      const fallback = plain(tail);
      return { blocks: [...this.frozen, ...fallback], at: [...this.frozenAt, ...fallback.map(() => this.head.length)], stable: this.frozen.length };
    }
  }
}
