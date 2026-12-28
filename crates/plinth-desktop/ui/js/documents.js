// The text of a document: read, cut into pieces that can be chosen, searched by the words of a question, and put together for the model.
// No DOM and no words for people. Sizes are thirds of a token, as in chat-context.js.
import { size } from './chat-context.js';

/** The files whose text the backend takes out (src/office.rs). */
export const OFFICE = ['doc', 'docx', 'docm', 'dot', 'dotx', 'xls', 'xlsx', 'xlsm', 'ppt', 'pptx', 'pptm', 'pps', 'ppsx'];
const ext = (name) => /\.([^.\\/]+)$/.exec(String(name || ''))?.[1].toLowerCase() || '';
export const isOffice = (name) => OFFICE.includes(ext(name));

/** A document that is not cut by its own pages or slides is offered in pieces of about 1,000 tokens, and passages have about 400: some
 *  of either fit into the smallest context, and a passage still says what it is about. */
const PIECE = 3000, PASSAGE = 1200;

/** The words of a text file. One that is not UTF-8 is most often from a Chinese Windows. */
export function decode(bytes) {
  const as = (label, fatal) => new TextDecoder(label, { fatal }).decode(bytes);
  if (bytes[0] === 0xff && bytes[1] === 0xfe) return as('utf-16le');
  if (bytes[0] === 0xfe && bytes[1] === 0xff) return as('utf-16be');
  try { return as('utf-8', true); } catch { /* it is not */ }
  try { return as('gb18030', true); } catch { return as('utf-8'); }
}

/** What takes long is written as a generator that stops often. `now` runs it to its end; `slowly` lets the page go on every 40 ms, so that a
 *  text of 32 MB does not keep it from answering. */
function now(work) { for (;;) { const r = work.next(); if (r.done) return r.value; } }
async function slowly(work) {
  for (let since = performance.now(); ;) {
    const r = work.next();
    if (r.done) return r.value;
    if (performance.now() - since > 40) { await new Promise((go) => setTimeout(go)); since = performance.now(); }
  }
}

/** . ! ? ; and the same in Chinese: where a sentence ends. */
const ENDS = new Set([0x2e, 0x21, 0x3f, 0x3b, 0x3002, 0xff01, 0xff1f, 0xff1b]);
const TABLE = /^\s*\|.*\|\s*$/, RULE = /^\s*\|(\s*:?-+:?\s*\|)+\s*$/;
/** Cuts a text at the ends of lines into `[{ head, text }]`, each of at most `most`. A piece that begins inside a table has the first row
 *  of that table as its `head`: without it nobody knows what the columns are. A line that is longer is cut after a sentence, or anywhere. */
export const cut = (text, most) => now(cutting(text, most));
function* cutting(text, most) {
  const out = [], lines = text.split('\n');
  let part = [], used = 0, head = '', mine = '';
  const close = () => { if (part.some((l) => l.trim())) out.push({ head: mine, text: part.join('\n').replace(/^\n+|\s+$/g, '') }); part = []; used = 0; };
  for (let i = 0; i < lines.length; i++) {
    if (i % 500 === 499) yield;
    const line = lines[i], row = TABLE.test(line);
    if (!row) head = '';
    // a heading goes with what follows it
    if (used > most / 2 && /^#{1,6}\s/.test(line)) close();
    // each character of a line is counted once, however long the line is
    let at = 0, left = size(line) + 1;
    while (left > most) {
      if (used) close();
      if (!part.length) mine = head;
      let to = at, end = 0, n = 0, upToEnd = 0;
      while (to < line.length) {
        const c = line.codePointAt(to), takes = c < 128 ? 1 : 3;
        if (n + takes > most - 1) break;
        n += takes;
        to += c > 0xffff ? 2 : 1;
        if (ENDS.has(c)) { end = to; upToEnd = n; }
      }
      if (upToEnd > n / 2) { to = end; n = upToEnd; }
      part.push(line.slice(at, to));
      close();
      yield;
      at = to;
      left -= n;
    }
    if (used && used + left > most) close();
    if (!part.length) mine = head;
    part.push(at ? line.slice(at) : line);
    used += left;
    if (row && !head && RULE.test(lines[i + 1] || '')) head = `${line}\n${lines[i + 1]}`;
  }
  close();
  return out;
}

/**
 * A document. `unit` says what its parts are: 'page', 'slide', 'sheet', or 'text' for one that has none. `parts` are `{ name?, hidden?, text }`.
 * `pieces` are what can be chosen: `{ n, name, k, of, hidden, head, text, size }`. `n` counts them from 1, and `k` of `of` says which piece of a
 * long sheet it is.
 */
export const documentOf = (from) => now(making(from));
/** The same without holding the page up, and ready to be searched. */
export async function readDocument(from) {
  const d = await slowly(making(from));
  await slowly(preparing(d));
  return d;
}
function* making({ name, unit, parts, ...more }) {
  const pieces = [];
  for (const p of parts) {
    const whole = size(p.text), cuts = unit === 'text' || (unit === 'sheet' && whole > 2 * PIECE) ? yield* cutting(p.text, PIECE) : [{ head: '', text: p.text }];
    for (const [i, c] of cuts.entries()) {
      pieces.push({ n: pieces.length + 1, name: (p.name || '').replace(/\s+/g, ' ').trim(), k: i + 1, of: cuts.length, hidden: !!p.hidden, ...c, size: size(c.head) + size(c.text) });
      if (i % 50 === 49) yield;
    }
  }
  const text = parts.map((p) => p.text.replaceAll('\f', '\n')).join(unit === 'text' ? '\n' : '\n\n');
  return { ...more, name, unit, parts, pieces, text, size: size(text), blank: !text.trim() };
}

/* ---------- keeping it ---------- */

/** All of a document as one text that is only kept with a message. A form feed is between the parts, so they are found again. */
export const keptText = (d) => d.parts.map((p) => p.text.replaceAll('\f', '\n')).join('\f');
export const keptMime = (d) => `text/plain; unit=${d.unit}; plinth=kept`;
/** One that is read in parts for the answer to its message. */
export const readInParts = (a) => isKept(a) && /;\s*read=all\b/i.test(a.mime);
export const isKept = (a) => /;\s*plinth=kept\b/i.test(a?.mime || '');
/** The document of a kept file. The first heading of a sheet or slide is its name; a sheet can have a page header above it. */
export function documentOfKept(a, text) {
  const unit = /;\s*unit=(page|slide|sheet)\b/.exec(a.mime)?.[1] || 'text';
  const parts = (unit === 'text' ? [text] : text.split('\f')).map((x) => ({ name: /^##? (.*)/m.exec(x)?.[1] || '', text: x }));
  return readDocument({ name: a.name.replace(/\.txt$/, ''), unit, parts, saved: true });
}

/* ---------- finding ---------- */

const CJK = '\\p{Script=Han}\\p{Script=Hiragana}\\p{Script=Katakana}\\p{Script=Hangul}';
const WORDS = new RegExp(`[${CJK}]+|[\\p{L}\\p{N}]+(?:[._-][\\p{L}\\p{N}]+)*`, 'gu'), IS_CJK = new RegExp(`^[${CJK}]`, 'u');
const plain = (text) => text.normalize('NFKC').toLowerCase().replace(/(\d),(?=\d{3}(?!\d))/g, '$1');
/** What a question asks with, and not what it asks about. The Chinese ones, in order: how, what, how come, why, how many, which, where,
 *  whether, can, may I ask, this, that, and the particles. */
const ASKING = /\u4e3a\u4ec0\u4e48|\u600e\u4e48\u529e|\u600e\u4e48\u6837|\u600e\u4e48|\u600e\u6837|\u4ec0\u4e48|\u5982\u4f55|\u4e3a\u4ec0\u4e48|\u4e3a\u4f55|\u591a\u5c11|\u54ea\u4e9b|\u54ea\u91cc|\u54ea\u4e2a|\u54ea|\u662f\u5426|\u662f\u4e0d\u662f|\u6709\u6ca1\u6709|\u53ef\u4ee5|\u8bf7\u95ee|\u8fd9\u4e2a|\u90a3\u4e2a|[\u7684\u4e86\u5417\u5462\u554a\u5427]/g;
const SMALL = new Set('a an and are as at be by can do does did for from how i if in is it me my of on or our that the their there this to was we were what when where which who why will with you your'.split(' '));

/** The words a question is looked for with: pairs of characters where words are not apart, and whole words elsewhere. */
export function terms(question) {
  const out = new Set(), single = new Set();
  for (const [run] of plain(question).replace(ASKING, ' ').matchAll(WORDS)) {
    if (!IS_CJK.test(run)) { if (!SMALL.has(run)) out.add(run.length > 3 ? run.replace(/s$/, '') : run); continue; }
    const c = [...run];
    if (c.length === 1) single.add(run);
    for (let i = 0; i + 1 < c.length; i++) out.add(c[i] + c[i + 1]);
  }
  return [...(out.size ? out : single)];
}
/** How often a word is in a text. One in letters has to begin there: `cat` is in `cats` and not in `locate`. */
function times(text, term) {
  const whole = !IS_CJK.test(term);
  let n = 0;
  for (let i = text.indexOf(term); i >= 0; i = text.indexOf(term, i + term.length)) if (!whole || i === 0 || !/[\p{L}\p{N}]/u.test(text[i - 1])) n++;
  return n;
}

/** The passages of a document: `{ id, piece, head, text, size }`. They are cut and prepared once. */
export function passages(d) {
  return d.passages || now(preparing(d));
}
function* preparing(d) {
  const all = [];
  for (const piece of d.pieces) {
    for (const c of cut(piece.text, PASSAGE)) all.push({ piece, id: all.length, head: c.head || piece.head, text: c.text, size: size(c.head || piece.head) + size(c.text), look: plain(c.text) });
    yield;
  }
  return (d.passages = all);
}
/**
 * The passages with words of the question, best first: `[{ passage, score }]`, the score from 0 to 1 against the best one. BM25: a word counts
 * for more when few passages have it, and less with every time it is there again. A passage that has more of the words is worth more.
 */
export function find(d, question) {
  const words = terms(question), all = passages(d);
  if (!words.length) return [];
  const average = all.reduce((n, p) => n + p.size, 0) / all.length || 1, found = new Map();
  let every = 0;
  for (const w of words) {
    const hits = all.flatMap((p) => { const n = times(p.look, w); return n ? [[p, n]] : []; });
    const rare = Math.log(1 + (all.length - hits.length + 0.5) / (hits.length + 0.5));
    every += rare;
    for (const [p, n] of hits) {
      const f = found.get(p) || { sum: 0, has: 0 };
      f.sum += rare * (n * 2.2) / (n + 1.2 * (0.25 + 0.75 * p.size / average));
      f.has += rare;
      found.set(p, f);
    }
  }
  const list = [...found].map(([passage, f]) => ({ passage, score: f.sum * (0.5 + 0.5 * f.has / every) })).sort((a, b) => b.score - a.score);
  return list.map((x) => ({ ...x, score: x.score / list[0].score }));
}
/** A line of a passage around its words, as `[text, isWord]` pairs. */
export function snippet(text, question, length = 90) {
  const flat = text.replace(/^\s*(#{1,6}|>|[-*])\s+/gm, '').replace(/[|*\s]+/g, ' ').trim(), low = flat.toLowerCase(), marks = [];
  for (const w of terms(question)) for (let i = low.indexOf(w); i >= 0; i = low.indexOf(w, i + 1)) marks.push([i, i + w.length]);
  marks.sort((a, b) => a[0] - b[0]);
  // where most of them are close to each other
  let from = 0, best = 0;
  for (const [i] of marks) { const n = marks.filter((m) => m[0] >= i && m[1] <= i + length).length; if (n > best) { best = n; from = i; } }
  from = from + length > flat.length ? Math.max(0, flat.length - length) : Math.max(0, from - 12);
  const to = Math.min(flat.length, from + length), out = [[from ? '\u2026' : '', false]];
  let at = from;
  for (const [a, b] of marks) {
    if (b <= at || a >= to) continue;
    if (a > at) out.push([flat.slice(at, a), false]);
    const last = out.at(-1);
    if (last[1] && a <= at) last[0] += flat.slice(at, Math.min(b, to)); else out.push([flat.slice(Math.max(a, at), Math.min(b, to)), true]);
    at = Math.min(b, to);
  }
  out.push([flat.slice(at, to) + (to < flat.length ? '\u2026' : ''), false]);
  return out.filter(([s]) => s);
}

/* ---------- choosing ---------- */

/** "41-44, 58" as numbers from 1 to `most`; what is no number is passed over. */
export function numbersOf(text, most) {
  const out = new Set();
  for (const [, a, b] of plain(text).matchAll(/(\d+)(?:\s*[-~\u2013\u2014\u81f3\u5230]\s*(\d+))?/g)) {
    const [from, to] = [Number(a), Number(b ?? a)].sort((x, y) => x - y);
    for (let n = Math.max(1, from); n <= Math.min(most, to); n++) out.add(n);
  }
  return [...out].sort((a, b) => a - b);
}
/** The same the other way round: `[[41, 44], [58, 58]]`. */
export function rangesOf(numbers) {
  const out = [];
  for (const n of numbers) if (out.at(-1)?.[1] === n - 1) out.at(-1)[1] = n; else out.push([n, n]);
  return out;
}

/** What was chosen as one text: pieces or passages in the order of the document, each under the name `label` gives it. What follows directly
 *  goes on without a new one. */
export function together(list, label) {
  let out = '', before = null;
  for (const x of list) {
    const piece = x.piece || x, goesOn = before && before.piece === piece && before.id != null && x.id === before.id + 1;
    if (!goesOn) out += `${out ? '\n\n' : ''}[${label(piece)}]\n${x.head ? `${x.head}\n` : ''}`; else out += '\n';
    out += x.text;
    before = { piece, id: x.id };
  }
  return out;
}
