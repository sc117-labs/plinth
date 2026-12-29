// The chat page that the gateway serves to other devices stops a summary that grows past both 64 KiB and the bytes of the
// text it is about, as the desktop app does (compact.rs, LONGEST). The original conversation stays, and a long input may
// still have a long summary. No fixed output token limit is set.
// Run: node --test tools/test-lan-chat-summary-long.mjs
import assert from 'node:assert/strict';
import { readFileSync, mkdtempSync, writeFileSync, rmSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { test } from 'node:test';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..', '..');
const chatJs = path.join(root, 'crates', 'plinth-engines', 'src', 'gateway', 'chat', 'chat.js');
const contextJs = path.join(root, 'crates', 'plinth-desktop', 'ui', 'js', 'chat-context.js');
const LONGEST = 64 * 1024;
const encoder = new TextEncoder();

class TextNode {
  constructor(data) { this.nodeType = 3; this.data = data; this.parentElement = null; }
  get textContent() { return this.data; }
}
class Element {
  constructor(tag) {
    this.tagName = String(tag).toUpperCase(); this.nodeType = 1; this.children = []; this.attributes = new Map(); this.dataset = {};
    this.className = ''; this.value = ''; this.placeholder = ''; this.hidden = false; this.disabled = false; this._text = '';
    this.scrollTop = 0; this.scrollHeight = 100; this.clientHeight = 100;
    this.classList = { add: (c) => { const list = this.className.split(/\s+/).filter(Boolean); if (!list.includes(c)) list.push(c); this.className = list.join(' '); } };
    this.parentElement = null;
  }
  get textContent() {
    return this.children.length ? this.children.map((c) => c.textContent).join('') : this._text;
  }
  set textContent(v) { this.children = []; this._text = String(v); }
  get firstChild() { return this.children[0] ?? null; }
  append(...nodes) {
    for (const n of nodes) {
      if (typeof n === 'string') { this.children.push(new TextNode(n)); continue; }
      n.parentElement = this; this.children.push(n);
    }
  }
  replaceChildren(...nodes) { this.children = []; this.append(...nodes); }
  setAttribute(k, v) { this.attributes.set(k, String(v)); }
  getAttribute(k) { return this.attributes.get(k) ?? null; }
  focus() {}
}

function stream(text) {
  return new ReadableStream({ start(c) { c.enqueue(encoder.encode(text)); c.close(); } });
}
function sseChunks(chunks) {
  return chunks.map((content) => `data: ${JSON.stringify({ choices: [{ delta: content ? { content } : {}, finish_reason: content ? null : 'stop' }] })}\n\n`).join('') + 'data: [DONE]\n\n';
}

/** The real gateway chat page in a tiny DOM; `answerWith(chunks)` answers the next summary request. */
async function loadPage() {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-lan-chat-'));
  writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
  writeFileSync(path.join(dir, 'chat.js'), readFileSync(chatJs, 'utf8'));
  writeFileSync(path.join(dir, 'context.js'), readFileSync(contextJs, 'utf8'));
  const ids = ['model', 'reset', 'retry', 'compact', 'unlock', 'key', 'draft', 'login', 'log', 'notice', 'usage', 'send'];
  const elements = Object.fromEntries(ids.map((id) => [id, new Element(id === 'log' ? 'section' : 'div')]));
  globalThis.document = {
    documentElement: { lang: '', style: { setProperty() {} } },
    getElementById: (id) => elements[id],
    createElement: (tag) => new Element(tag),
    createTextNode: (text) => new TextNode(text),
  };
  Object.defineProperty(globalThis, 'navigator', { value: { language: 'en' }, configurable: true });
  globalThis.window = globalThis;
  globalThis.innerHeight = 800;
  globalThis.visualViewport = { height: 800, addEventListener() {} };
  globalThis.addEventListener = () => {};
  globalThis.matchMedia = () => ({ matches: false, addEventListener() {} });
  globalThis.requestAnimationFrame = (fn) => { fn(0); return 1; };
  const calls = [];
  let answer = () => sseChunks(['ok']);
  const model = { id: 'm', name: 'M', generation: 'g', context: 262144 };
  globalThis.fetch = async (url, opts = {}) => {
    const body = opts.body ? JSON.parse(opts.body) : {};
    calls.push({ url, body });
    if (url === '/chat/session') return { ok: true, json: async () => ({ session: 's', model }) };
    if (url === '/v1/chat/completions') {
      const text = body.summary ? answer(body) : sseChunks([`answer ${calls.length}`]);
      return { ok: true, body: stream(text) };
    }
    throw new Error(`unexpected ${url}`);
  };
  await import(pathToFileURL(path.join(dir, 'chat.js')).href);
  const settle = async () => { for (let i = 0; i < 12; i++) await new Promise((r) => setImmediate(r)); };
  await settle();
  const page = {
    els: elements, calls, settle,
    /** Answers the next summary request with these content deltas. */
    answerWith(chunks) { answer = () => sseChunks(chunks); },
    async turn(text) { elements.draft.value = text; await elements.send.onclick(); await settle(); },
    async compact() { await elements.compact.onclick(); await settle(); },
    /** What the log shows, bubble by bubble. */
    bubbles: () => elements.log.children.map((c) => c.textContent),
    summaries: () => calls.filter((c) => c.url === '/v1/chat/completions' && c.body.summary === true),
  };
  page.cleanup = () => rmSync(dir, { recursive: true, force: true });
  return page;
}

async function withPage(run) {
  const page = await loadPage();
  try { await run(page); } finally { page.cleanup(); }
}

test('a summary of 65536 bytes is kept, and the original conversation is read in one request', async () => {
  await withPage(async (page) => {
    await page.turn('one'); await page.turn('two');
    assert.equal(page.bubbles().length, 4);
    page.answerWith(['x'.repeat(LONGEST)]);
    await page.compact();
    const summary = page.summaries();
    assert.equal(summary.length, 1);
    assert.equal(summary[0].body.messages.at(-1).content, 'user: one\nassistant: answer 3\n');
    assert.equal(page.els.notice.textContent, '');
    assert.equal(page.bubbles().length, 3);
    assert.equal(page.bubbles()[0], `Summary${'x'.repeat(LONGEST)}`);
  });
});

for (const total of [LONGEST + 1, 70000]) {
  test(`a summary of ${total} bytes stops, keeps every original message, and sends no fixed output limit`, async () => {
    await withPage(async (page) => {
      await page.turn('one'); await page.turn('two');
      const before = page.bubbles();
      page.answerWith(['x'.repeat(LONGEST), 'x'.repeat(total - LONGEST)]);
      await page.compact();
      const summary = page.summaries();
      assert.equal(summary.length, 1);
      assert.equal(summary[0].body.max_tokens, undefined, 'no fixed output limit is restored');
      assert.match(page.els.notice.textContent, /wrote far too much/);
      assert.match(page.els.notice.textContent, /Original chat retained/);
      assert.deepEqual(page.bubbles(), before, 'the original messages stay');
      assert.equal(page.els.log.children.length, 4);
    });
  });
}

test('a long text may have a long summary over 64 KiB, up to the text it is about', async () => {
  await withPage(async (page) => {
    const long = 'a'.repeat(70000);
    await page.turn(long); await page.turn('two');
    const before = page.bubbles();
    page.answerWith(['y'.repeat(66000)]);
    await page.compact();
    assert.equal(page.els.notice.textContent, '');
    assert.equal(page.bubbles().length, 3);
    assert.equal(page.bubbles()[0], `Summary${'y'.repeat(66000)}`);
    assert.notDeepEqual(page.bubbles(), before);
  });
});

test('a long text still stops a summary longer than the text itself', async () => {
  await withPage(async (page) => {
    const long = 'a'.repeat(70000);
    await page.turn(long); await page.turn('two');
    const before = page.bubbles();
    page.answerWith(['y'.repeat(71000)]);
    await page.compact();
    assert.match(page.els.notice.textContent, /wrote far too much/);
    assert.deepEqual(page.bubbles(), before);
  });
});
