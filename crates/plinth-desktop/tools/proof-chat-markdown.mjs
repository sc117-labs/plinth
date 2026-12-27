// The chat page's Markdown replies in a real browser: screenshots, behaviour and speed.
//   node tools/proof-chat-markdown.mjs <output directory> [browser channel, default msedge]
// playwright-core comes from design/mockups or PLINTH_PLAYWRIGHT_FROM, as in drive.mjs.
//
// The real ui/ runs in Edge (the engine of WebView2) with a stand-in for the backend: no app process, no build, no model,
// no user data. Every file is served with the CSP of tauri.conf.json, and anything it blocks fails the run. So does any
// request that is not for a file of this checkout, which is how "a picture in a reply is never loaded" is checked.
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { mkdirSync, readFileSync } from 'node:fs';
import { extname, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = fileURLToPath(new URL('.', import.meta.url));
const require = createRequire(process.env.PLINTH_PLAYWRIGHT_FROM || resolve(here, '../../../design/mockups/package.json'));
const { chromium } = require('playwright-core');
const out = resolve(process.argv[2] || 'tmp/chat-markdown');
mkdirSync(out, { recursive: true });
const ui = resolve(here, '../ui');
const design = resolve(ui, '../../../design');
const csp = JSON.parse(readFileSync(resolve(here, '../tauri.conf.json'), 'utf8')).app.security.csp;
const vendor = {
  'vendor/mockup.css': 'mockups/app.css', 'vendor/tokens.css': 'tokens/tokens.css',
  'vendor/sprite.svg': 'icons/sprite.svg', 'vendor/brand/favicon.svg': 'brand/icons/favicon.svg',
};
const TYPES = { '.html': 'text/html', '.js': 'text/javascript', '.mjs': 'text/javascript', '.css': 'text/css', '.json': 'application/json', '.svg': 'image/svg+xml', '.woff2': 'font/woff2' };

// A longer one with every kind of block, for the speed runs.
const REPLY = {
  'zh-CN': `## 判断一个数是不是质数

要判断 $n$ 是不是质数，只需试除到 $\\sqrt{n}$。在本机运行不花钱；租一块云显卡每小时大约 $2 到 $4。

\`\`\`python
def is_prime(n: int) -> bool:
    """n 除了 1 和自身没有其他约数时返回 True。"""
    if n < 2:
        return False
    for d in range(2, int(n ** 0.5) + 1):  # 试到平方根就够了
        if n % d == 0:
            return False
    return True
\`\`\`

| 方法 | 时间复杂度 | 适合 |
|:--|:-:|--:|
| 试除法 | $O(\\sqrt{n})$ | 较小的数 |
| Miller-Rabin | $O(k \\log^3 n)$ | 很大的数 |

不超过 $x$ 的质数个数大约是

$$
\\pi(x) \\approx \\int_2^x \\frac{dt}{\\ln t} = \\frac{x}{\\ln x} \\left( 1 + \\frac{1}{\\ln x} + \\cdots \\right)
$$

- [x] 处理 **0、1 和负数**
- [ ] 延伸阅读：[维基百科](https://zh.wikipedia.org/wiki/素性测试)
  1. 快速测试用 \`pow(a, d, n)\`
  2. ~~逐个检查偶数~~

> 对一百万以内的数，第一种写法就够用了。`,
};
// Short enough that a heading, a formula, code and a table share one window.
const SHOT = {
  en: `## Prime numbers

$n$ is prime when nothing from 2 to $\\sqrt{n}$ divides it. A cloud GPU at $2 to $4 an hour is **not** needed.

\`\`\`python
def is_prime(n: int) -> bool:  # the square root is enough
    return n > 1 and all(n % d for d in range(2, int(n ** 0.5) + 1))
print("prime" if is_prime(97) else "not prime")
\`\`\`

| Method | Time | Good for |
|:--|:-:|--:|
| Trial division | $O(\\sqrt{n})$ | small numbers |
| [Miller-Rabin](https://en.wikipedia.org/wiki/Miller-Rabin) | $O(k \\log^3 n)$ | large numbers |

$$\\pi(x) \\approx \\int_2^x \\frac{dt}{\\ln t}$$`,
  'zh-CN': `## 质数

从 2 到 $\\sqrt{n}$ 都不能整除 $n$ 时，$n$ 就是质数。**不需要**每小时 $2 到 $4 的云显卡。

\`\`\`python
def is_prime(n: int) -> bool:  # 试到平方根就够了
    return n > 1 and all(n % d for d in range(2, int(n ** 0.5) + 1))
print("是质数" if is_prime(97) else "不是质数")
\`\`\`

| 方法 | 时间复杂度 | 适合 |
|:--|:-:|--:|
| 试除法 | $O(\\sqrt{n})$ | 较小的数 |
| [米勒-拉宾](https://zh.wikipedia.org/wiki/Miller-Rabin) | $O(k \\log^3 n)$ | 很大的数 |

$$\\pi(x) \\approx \\int_2^x \\frac{dt}{\\ln t}$$`,
};
const ASK = { en: 'How do I check whether a number is prime?', 'zh-CN': '怎么判断一个数是不是质数？' };
const THOUGHT = { en: 'The person wants a short function. Trial division up to the square root is the simplest correct answer.', 'zh-CN': '用户要一个简短的函数。试除到平方根是最简单又正确的做法。' };

const browser = await chromium.launch({ channel: process.argv[3] || 'msedge' });
const outside = [], blocked = [], errors = [];
try {
  const page = await browser.newPage({ viewport: { width: 1280, height: 900 } });
  page.setDefaultTimeout(8000);
  page.on('pageerror', (e) => errors.push(e.message));
  page.on('console', (m) => { if (/Content.Security.Policy/i.test(m.text())) blocked.push(m.text()); });
  await page.route('**/*', (route) => {
    const url = new URL(route.request().url());
    const path = url.pathname.slice(1) || 'index.html';
    const file = Object.hasOwn(vendor, path) ? resolve(design, vendor[path]) : resolve(ui, path);
    if (url.origin !== 'https://plinth.test' || !(file.startsWith(ui + sep) || file.startsWith(design + sep))) { outside.push(url.href); return route.abort(); }
    return route.fulfill({ body: readFileSync(file), headers: { 'content-type': TYPES[extname(file)] || 'application/octet-stream', 'content-security-policy': csp } });
  });
  await page.addInitScript(() => {
    const settings = { theme: 'light', ui_language: 'en', onboarding: { done: true }, presets: {} };
    const answers = {
      hardware_profile: { gpus: [] }, settings_get: settings, settings_set: settings,
      instance_status: { instance: { state: 'running', name: 'Qwen3.5-9B', file: 'model.gguf', ctx: 32768, started_ms: 1 } },
      gateway_status: { listening: false }, engine_list: [], engine_scan_list: { folders: [], env: [] }, library_list: [], logs_tail: [],
      metrics_snapshot: { available: false }, update_status: { state: 'idle' }, chat_capabilities: { model: 'Qwen3.5-9B', vision: false },
      chat_send: 'c1',
    };
    window.events = {}; window.opened = []; window.copied = []; window.clipboardWorks = true;
    Object.defineProperty(navigator, 'clipboard', { value: { writeText: async (text) => { if (!window.clipboardWorks) throw new Error('denied'); window.copied.push(text); } } });
    window.__TAURI__ = {
      core: { async invoke(cmd, args) {
        if (cmd === 'settings_set') return Object.assign(settings, args.req.patch);
        // what the backend's own check does: https, or http to this PC
        if (cmd === 'open_url') { window.opened.push(args.req.url); if (!/^https:/.test(args.req.url)) throw JSON.stringify({ code: 'fb_not_web_url', params: {} }); return null; }
        if (cmd in answers) return answers[cmd];
        throw Error('no fixture for ' + cmd);
      } },
      event: { async listen(name, cb) { window.events[name] = (payload) => cb({ payload }); } },
    };
  });
  await page.goto('https://plinth.test/?noonb#/chat');
  await page.waitForSelector('#chat-in');
  await page.evaluate(() => document.fonts.ready);

  const lang = (l) => page.evaluate(async (l) => { await (await import('/js/main.js')).changeLanguage(l); }, l);
  const theme = (v) => page.evaluate((v) => { document.documentElement.dataset.theme = v; }, v);
  const messages = (list) => page.evaluate((list) => { const { S } = window.__plinth; Object.assign(S.chat, { busy: false, id: null, error: null, messages: list }); return import('/js/store.js').then((m) => m.notify('chat')); }, list);
  const emit = (p) => page.evaluate((p) => { window.events['chat://delta']({ id: 'c1', ...p }); }, p);
  const frame = () => page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));
  const begin = async (text = 'go') => { await page.evaluate((t) => { document.querySelector('#chat-in').value = t; document.querySelector('#chat-send').click(); }, text); await page.waitForFunction(() => window.__plinth.S.chat.id === 'c1'); };
  const clear = () => page.evaluate(() => document.querySelector('[data-action="chat-clear"]').click());

  /* ---------- screenshots ---------- */
  for (const l of ['zh-CN', 'en']) for (const v of ['light', 'dark']) {
    await lang(l); await theme(v);
    await messages([
      { role: 'user', content: ASK[l], done: true },
      { role: 'assistant', model: 'Qwen3.5-9B', thinking: THOUGHT[l], content: SHOT[l], done: true, stats: { ttft_ms: 84.2, total_tokens: 512, prefill_tps: 940, decode_tps: 61.3, completion_tokens: 431 } },
    ]);
    await page.waitForTimeout(400);
    await page.evaluate(() => { document.querySelector('.reply-block').scrollIntoView({ block: 'start' }); });
    await page.screenshot({ path: resolve(out, `chat-markdown-${l}-${v}.png`) });
  }
  await lang('en'); await theme('light');

  /* ---------- nothing the model wrote runs or loads ---------- */
  await messages([{ role: 'assistant', done: true, content: '<script>window.hit=1</script>\n\n<img src=x onerror="window.hit=2">\n\n<a href="https://evil.test">x</a>\n\n[a](javascript:window.hit=3) ![pic](https://evil.test/p.png)\n\n$\\href{https://evil.test}{x} \\includegraphics{https://evil.test/i.png}$' }]);
  await page.waitForTimeout(200);
  assert.deepEqual(await page.evaluate(() => [window.hit, document.querySelectorAll('.md :is(script, img, iframe, [href]:not(use), [style*=url])').length]), [undefined, 0]);
  assert.match(await page.locator('.md').innerText(), /<script>window\.hit=1<\/script>/);
  // Temml's layout styles do arrive, through CSSOM
  await messages([{ role: 'assistant', done: true, content: '$$\\boxed{x}$$' }]);
  assert.equal(await page.evaluate(() => getComputedStyle(document.querySelector('.md mrow[data-ms]')).borderTopWidth), '1px');

  /* ---------- keyboard, copy, links ---------- */
  const source = 'See [site](https://example.com/a) or [old](http://example.com/b)\n\n```js\nconst a = 1;\n\tb();\n```\n';
  await messages([{ role: 'assistant', done: true, content: source }]);
  await page.evaluate(() => document.querySelector('.md-link').focus());
  const focused = () => page.evaluate(() => ({ a: document.activeElement.dataset.action || document.activeElement.tagName, ring: getComputedStyle(document.activeElement).outlineStyle }));
  const seen = [await focused()];
  for (let k = 0; k < 4; k++) { await page.keyboard.press('Tab'); seen.push(await focused()); }
  assert.deepEqual(seen.map((s) => s.a), ['chat-link', 'chat-link', 'chat-copy-code', 'PRE', 'chat-copy']);
  assert(seen.slice(1).every((s) => s.ring === 'solid'), 'every stop shows its focus');
  await page.keyboard.press('Enter');
  await page.waitForFunction(() => window.copied.length === 1);
  assert.equal(await page.evaluate(() => window.copied[0]), source);
  await page.waitForFunction(() => document.querySelector('#chat-said').textContent === 'Copied');
  assert.match(await page.locator('.reply-copy').innerText(), /Copied/);
  await page.evaluate(() => document.querySelector('.md-code button').focus());
  await page.keyboard.press('Space');
  await page.waitForFunction(() => window.copied.length === 2);
  assert.equal(await page.evaluate(() => window.copied[1]), 'const a = 1;\n\tb();');
  await page.waitForTimeout(1600);
  assert.equal((await page.locator('.reply-copy').innerText()).trim(), 'Copy');
  await page.locator('.md-link').nth(0).focus();
  await page.keyboard.press('Enter');
  await page.locator('.md-link').nth(1).click();
  await page.waitForSelector('.toast');
  assert.match(await page.locator('.toast').last().innerText(), /Address copied/);
  assert.deepEqual(await page.evaluate(() => [window.opened, window.copied.at(-1), location.href]), [['https://example.com/a', 'http://example.com/b'], 'http://example.com/b', 'https://plinth.test/?noonb#/chat']);
  await page.evaluate(() => { window.clipboardWorks = false; document.execCommand = () => false; });
  await page.locator('.md-link').nth(1).click();
  await page.waitForSelector('#chat-link-url');
  assert.equal(await page.evaluate(() => { const b = document.activeElement; return b.id === 'chat-link-url' && b.value.slice(b.selectionStart, b.selectionEnd); }), 'http://example.com/b');
  await page.keyboard.press('Escape');
  await page.waitForTimeout(400);
  await page.locator('.md-code button').click();
  assert.equal(await page.evaluate(() => String(getSelection())), 'const a = 1;\n\tb();');
  await page.evaluate(() => { window.clipboardWorks = true; });

  /* ---------- a long line scrolls in its own box ---------- */
  await messages([{ role: 'assistant', done: true, content: `\`\`\`\n${'x'.repeat(4000)}\n\`\`\`\n\n${'w'.repeat(3000)}\n\n|${'long cell '.repeat(3)}|${'b|'.repeat(30)}\n|${'-|'.repeat(31)}\n` }]);
  for (const width of [720, 1000, 1280]) {
    await page.setViewportSize({ width, height: 620 });
    await frame();
    assert.deepEqual(await page.evaluate(() => {
      const l = document.querySelector('#chat-list'), pre = document.querySelector('.md pre');
      return [l.scrollWidth <= l.clientWidth, pre.scrollWidth > pre.clientWidth, document.querySelector('.msg').getBoundingClientRect().right <= l.getBoundingClientRect().right];
    }), [true, true, true], `at ${width} px`);
  }

  /* ---------- while it streams ---------- */
  await clear();
  await page.setViewportSize({ width: 1280, height: 800 });
  await begin();
  await emit({ thinking: 'Let me think. ' });
  await frame();
  assert.equal(await page.evaluate(() => document.querySelector('.think').open), true);
  await emit({ delta: 'First paragraph, already finished.\n\nSecond one.\n\n```js\nconst open = 1;' });
  await frame();
  assert.equal(await page.evaluate(() => document.querySelector('.think').open), false, 'one line once the answer starts');
  assert.equal(await page.evaluate(() => document.querySelector('.md pre code').textContent), 'const open = 1;');
  const caret = () => page.evaluate(() => getComputedStyle(document.querySelector('.md pre code'), '::after').animationName);
  assert.equal(await caret(), 'breathe');
  await page.emulateMedia({ reducedMotion: 'reduce' });
  assert.equal(await caret(), 'fade-in');
  await page.emulateMedia({ reducedMotion: 'no-preference' });
  await page.locator('.think > summary').click();
  await page.waitForTimeout(400);
  // select in a finished paragraph, then in the open code block, and let the reply go on and end
  await page.evaluate(() => {
    window.first = document.querySelector('.md > p'); window.pre = document.querySelector('.md pre');
    const r = document.createRange(); r.setStart(first.firstChild, 6); r.setEnd(first.firstChild, 15);
    getSelection().removeAllRanges(); getSelection().addRange(r);
  });
  await emit({ delta: `\nconst more = 2;\n${'// a comment to scroll past\n'.repeat(60)}` });
  await frame();
  const place = () => page.evaluate(() => { const l = document.querySelector('#chat-list'); return { top: l.scrollTop, gap: l.scrollHeight - l.scrollTop - l.clientHeight }; });
  assert((await place()).gap < 2, `follows the end: ${JSON.stringify(await place())}`);
  await page.evaluate(() => { document.querySelector('#chat-list').scrollTop -= 20; });
  const up = await place();
  await emit({ delta: 'more();\n'.repeat(20) });
  await frame();
  assert.equal((await place()).top, up.top, 'a small move up is enough to stay');
  await emit({ delta: '```\n\nThe end [1].\n\n[1]: https://example.com/' });
  await emit({ done: true, tok_s: 50, tokens: 20 });
  await frame();
  assert.deepEqual(await page.evaluate(() => [String(getSelection()), first.isConnected, pre.isConnected, document.querySelector('.think').open]), ['paragraph', true, true, true]);
  assert.equal((await place()).top, up.top, 'the end of the reply does not move the reader');

  /* ---------- a table row by row: it never falls back to text ---------- */
  await clear();
  await begin();
  const table = '| Name | Size |\n|------|-----:|\n| one | 1 |\n| two | 2 |\n';
  const kinds = [];
  for (const ch of table) { await emit({ delta: ch }); await frame(); kinds.push(await page.evaluate(() => { const n = document.querySelector('.md')?.firstElementChild; return n ? n.className || n.tagName : ''; })); }
  await emit({ done: true });
  assert(kinds.lastIndexOf('P') < kinds.indexOf('md-table'), `once a table, always a table: ${kinds.join(' ')}`);

  /* ---------- speed ---------- */
  const speed = async (name, head, unit, field = 'delta', size = 50_000) => {
    await clear();
    await begin();
    const r = await page.evaluate(async ({ head, unit, size, field }) => {
      const send = window.events['chat://delta'];
      let text = head === unit ? '' : head;
      for (let n = 1; text.length < size; n++) text += unit.replaceAll('#N', n);
      const gaps = [], long = [];
      const po = new PerformanceObserver((l) => { for (const e of l.getEntries()) long.push(e.duration); });
      po.observe({ type: 'longtask' });
      // 120 characters a frame: some 2000 tokens a second, far more than a local model writes
      let at = 0, last = performance.now();
      const chunk = 120;
      while (at < text.length) {
        send({ id: 'c1', [field]: text.slice(at, at += chunk), tok_s: 60, tokens: at });
        await new Promise(requestAnimationFrame);
        const now = performance.now(); gaps.push(now - last); last = now;
      }
      const t0 = performance.now();
      send({ id: 'c1', done: true });
      document.querySelector('#chat-list').getBoundingClientRect();
      const end = performance.now() - t0;
      await new Promise((r) => setTimeout(r, 100));
      po.disconnect();
      const tail = gaps.slice(-Math.ceil(gaps.length / 10)).sort((a, b) => a - b), all = [...gaps].sort((a, b) => a - b);
      const pick = (a, q) => +a[Math.min(a.length - 1, Math.floor(a.length * q))].toFixed(1);
      return { chars: text.length, frames: gaps.length, p50: pick(all, .5), p95: pick(all, .95), max: pick(all, 1), lastTenthP50: pick(tail, .5), lastTenthP95: pick(tail, .95), longTasks: long.length, longest: Math.round(Math.max(0, ...long)), finish: +end.toFixed(1) };
    }, { head, unit, size, field });
    console.log(`speed ${name}: ${JSON.stringify(r)}`);
    return r;
  };
  const mixed = `### Part #N\n\n${REPLY['zh-CN'].replace(/^##.*\n/, '')}\n\n`;
  const code = '    let value_#N = compute(#N, "text #N"); // step #N\n';
  await speed('mixed 50k', '', mixed);
  const cdp = await page.context().newCDPSession(page);
  await cdp.send('Emulation.setCPUThrottlingRate', { rate: 4 });
  await speed('mixed 50k, CPU 4x slower', '', mixed);
  await cdp.send('Emulation.setCPUThrottlingRate', { rate: 1 });
  await speed('one code block 50k', `\`\`\`rust\nfn main() {\n${code.repeat(4)}`, code);
  await speed('one list 50k', '', '- point **#N** with `code #N` and 中文内容 #N\n');
  await speed('one paragraph 50k', '', '第 #N 句话，没有换行。');
  await speed('plain thinking 50k', '', '想一想第 #N 步。', 'thinking');

  assert.deepEqual(errors, []);
  assert.deepEqual(blocked, []);
  assert.deepEqual(outside, []);
  console.log(`ok: ${browser.version()}, screenshots in ${out}`);
} finally { await browser.close(); }
