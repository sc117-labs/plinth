// Replies of the chat page: Markdown, code, formulas, copying, links, and what a streamed reply leaves alone.
//
// The real screens/chat.js, store.js and i18n catalogs run on the small DOM of tools/mini-dom.mjs, so "the finished
// paragraph is still the same node" is checked and not assumed. Looks, focus, real scrolling, the CSP and speed are
// checked in a browser by tools/proof-chat-markdown.mjs.
// Run: node --test tools/test-chat-markdown.mjs
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync, readdirSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { chatPage, MODEL, ui } from './chat-harness.mjs';

const h = await chatPage();
const { S, chat, chats, fake, i18n, load, root, view, flush } = h;

const opened = [], copied = [];
let openFails = false, clipboard = true, selected = null;
h.commands.open_url = (req) => {
  opened.push(req.url);
  if (openFails) throw JSON.stringify({ code: 'fb_not_web_url', params: {} });
  return null;
};
Object.defineProperty(globalThis, 'navigator', {
  configurable: true,
  value: { clipboard: { writeText: async (s) => { if (!clipboard) throw new Error('denied'); copied.push(s); } } },
});
globalThis.getSelection = () => ({ removeAllRanges() {}, addRange(r) { selected = r.node; } });
document.createRange = () => ({ selectNodeContents(n) { this.node = n; } });
chat.render();
await h.settle();

const conversation = (messages) => { S.chat = { ...chats.blank(), messages }; chat.render(); };
/** The bubble of one finished reply. */
function draw(content, more) {
  conversation([{ id: 1, role: 'assistant', model: 'm', content, done: true, ...more }]);
  return view.querySelector('.msg');
}
/** A turn that is streaming: `say` sends a chunk and lets the page draw it. */
async function stream() {
  S.instance = { ...MODEL };
  const c = await h.open();
  await h.say('q');
  const say = (delta, more = {}) => { fake.delta(c.id, delta, more); flush(); };
  return { say, end() { fake.end(c.id); flush(); }, md: () => view.querySelectorAll('.md').at(-1), list: () => view.querySelector('#chat-list') };
}
const count = (el, sel) => el.querySelectorAll(sel).length;
const tick = () => new Promise((r) => setImmediate(r));

test('Markdown is drawn: headings, lists, task lists, tables, quotes, links, code, strike-through', () => {
  const m = draw('# Title\n\nA **bold** `x < 1` ~~gone~~ [site](https://example.com/a?b=1&c=2)\n\n> quote\n\n- [x] done\n- [ ] open\n\n| a | b |\n|:-|-:|\n| 1 | 2 |');
  for (const [sel, n] of [['h3', 1], ['strong', 1], ['s', 1], ['blockquote', 1], ['.md-task', 2], ['table', 1], ['.md-right', 2], ['.md-link', 1]]) assert.equal(count(m, sel), n, sel);
  assert.equal(m.querySelector('code').textContent, 'x < 1');
  assert.equal(m.querySelector('.md-link').dataset.url, 'https://example.com/a?b=1&c=2');
  assert.deepEqual(m.querySelectorAll('.md-box').map((b) => b.getAttribute('aria-label')), ['Done', 'Not done']);
});

test('lists nest', () => {
  const m = draw('- one\n  - two\n    1. three\n    2. four\n- five');
  const inner = m.querySelector('ol');
  assert.equal(inner?.children[0].textContent.trim(), 'three');
  assert.equal(inner.parentElement.parentElement.nodeName, 'UL');
  assert.equal(inner.parentElement.parentElement.parentElement.parentElement.nodeName, 'UL');
  assert.equal(count(m, 'li'), 5);
});

test('what the person typed stays plain text', () => {
  conversation([{ role: 'user', content: '**not bold** <b>x</b>', done: true }, { role: 'assistant', content: '**bold**', done: true }]);
  const [mine, theirs] = view.querySelectorAll('.msg');
  assert.equal(count(mine, 'strong,b'), 0);
  assert.equal(mine.querySelector('p').textContent, '**not bold** <b>x</b>');
  assert.equal(count(theirs, 'strong'), 1);
});

test('a code block has its language, its colours and a button that copies the exact code', async () => {
  const code = 'const a = "<b>&amp;</b>"; // 中文\n\n\tif (a) b();';
  const m = draw(`\`\`\`js\n${code}\n\`\`\``);
  assert.equal(m.querySelector('.md-lang')?.textContent, 'js');
  assert.ok(count(m, '.hljs-keyword') >= 2);
  assert.equal(m.querySelector('code').textContent, code);
  copied.length = 0;
  await chat.actions['chat-copy-code'](m.querySelector('[data-action="chat-copy-code"]'));
  assert.deepEqual(copied, [code]);
  // an unknown language is plain text, not an error
  assert.equal(draw('```nosuch\na < b\n```').querySelector('code').textContent, 'a < b');
});

test('only svg, mermaid and html blocks get a preview button, and only once the reply is finished', async () => {
  const m = draw(['```js', 'const a = 1;', '```', '', '```svg', '<svg viewBox="0 0 10 10"></svg>', '```', '', '```mermaid', 'flowchart TD', '  A --> B', '```', '', '```html', '<p>hi</p>', '```'].join('\n'));
  assert.equal(count(m, '[data-action="chat-preview"]'), 3);
  assert.equal(count(m, '[data-action="chat-copy-code"]'), 4);
  assert.equal(m.querySelector('[data-action="chat-preview"]').getAttribute('aria-expanded'), 'false');
  const s = await stream();
  s.say('```mermaid\nflowchart TD\n  A[开始] --> B[结束]\n```');
  assert.equal(count(s.md(), '[data-action="chat-preview"]'), 0, 'no preview button while streaming');
  s.end();
  assert.equal(count(s.md(), '[data-action="chat-preview"]'), 1, 'the button appears when the reply ends');
});

test('a preview opens and closes below the block; a huge diagram keeps its source and says why', async () => {
  const svg = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 10"><text x="1" y="8">中文</text></svg>';
  const m = draw('```svg\n' + svg + '\n```');
  const block = m.querySelector('.md-code'), btn = block.querySelector('[data-action="chat-preview"]');
  await chat.actions['chat-preview'](btn);
  const panel = block.querySelector('.md-preview');
  assert.ok(panel, 'the panel is under the code block');
  assert.equal(panel.dataset.kind, 'svg');
  const img = panel.querySelector('img');
  assert.equal(img.getAttribute('alt'), 'SVG preview');
  assert.equal(Buffer.from(img.getAttribute('src').split(',')[1], 'base64').toString('utf8'), svg);
  assert.equal(btn.getAttribute('aria-expanded'), 'true');
  assert.equal(btn.querySelector('span').textContent, 'Hide preview');
  assert.match(panel.textContent, /scripts do not run/);
  await chat.actions['chat-preview'](btn);
  assert.equal(block.querySelector('.md-preview'), null);
  assert.equal(btn.getAttribute('aria-expanded'), 'false');
  assert.equal(btn.querySelector('span').textContent, 'Preview');
  assert.equal(block.querySelector('code').textContent, svg);
  assert.ok(block.querySelector('[data-action="chat-copy-code"]'));

  const big = 'flowchart TD\n' + '  A[x] --> B[y]\n'.repeat(4000);
  assert.ok(big.length > 50_000);
  const huge = draw('```mermaid\n' + big + '\n```');
  const hugeBtn = huge.querySelector('[data-action="chat-preview"]');
  await chat.actions['chat-preview'](hugeBtn);
  const fail = huge.querySelector('.md-preview');
  assert.ok(fail.querySelector('.md-preview-error'));
  assert.match(fail.textContent, /Too large to preview/);
  assert.equal(huge.querySelector('code').textContent, big);
  assert.ok(huge.querySelector('[data-action="chat-copy-code"]'));
});

test('an html preview opens in a sandboxed srcdoc frame and closes again; a too-large page keeps its source', async () => {
  const html = '<!doctype html><style>.a{color:red}</style><p class="a">你好</p><script>window.pwn=1</script>';
  const m = draw('```html\n' + html + '\n```');
  const block = m.querySelector('.md-code'), btn = block.querySelector('[data-action="chat-preview"]');
  assert.equal(btn.dataset.kind, 'html');
  await chat.actions['chat-preview'](btn);
  const panel = block.querySelector('.md-preview');
  assert.ok(panel, 'the panel is under the code block');
  assert.equal(panel.dataset.kind, 'html');
  const iframe = panel.querySelector('iframe');
  assert.ok(iframe, 'the preview is a sandboxed iframe');
  assert.equal(iframe.getAttribute('sandbox'), 'allow-scripts', 'scripts only, never allow-same-origin');
  assert.notEqual(iframe.getAttribute('sandbox').includes('allow-same-origin'), true);
  assert.equal(iframe.getAttribute('referrerpolicy'), 'no-referrer');
  assert.equal(iframe.getAttribute('title'), 'HTML preview');
  const srcdoc = iframe.getAttribute('srcdoc') || iframe.srcdoc;
  assert.match(srcdoc, /^<!doctype html>/);
  assert.match(srcdoc, /src="\/js\/screens\/chat\/preview-runtime\.js\?channel=[a-f0-9]{32}"/);
  assert.doesNotMatch(srcdoc, /window\.pwn|<style>|<p/, 'the model html is not put into srcdoc');
  assert.match(panel.textContent, /Static preview: scripts do not run and remote images and resources do not load/);
  assert.equal(btn.getAttribute('aria-expanded'), 'true');
  assert.equal(btn.querySelector('span').textContent, 'Hide preview');
  await chat.actions['chat-preview'](btn);
  assert.equal(block.querySelector('.md-preview'), null);
  assert.equal(btn.getAttribute('aria-expanded'), 'false');
  assert.equal(block.querySelector('code').textContent, html, 'the source is unchanged');

  const big = '<p>' + 'x'.repeat(200_010) + '</p>';
  const huge = draw('```html\n' + big + '\n```');
  const hugeBtn = huge.querySelector('[data-action="chat-preview"]');
  await chat.actions['chat-preview'](hugeBtn);
  const fail = huge.querySelector('.md-preview');
  assert.ok(fail.querySelector('.md-preview-error'));
  assert.match(fail.textContent, /Too large to preview/);
  assert.equal(fail.querySelector('iframe'), null, 'no frame is made for an oversized page');
  assert.equal(huge.querySelector('code').textContent, big);
  assert.ok(huge.querySelector('[data-action="chat-copy-code"]'));
});

test('a very long line stays one line in its own scrolling box', () => {
  const line = '长x'.repeat(10_000);
  assert.equal(draw(`\`\`\`\n${line}\n\`\`\``).querySelector('pre')?.textContent, line);
  const css = readFileSync(path.join(ui, 'css/chat-markdown.css'), 'utf8');
  assert.match(css, /\.md-code pre \{[^}]*overflow-x: auto/);
});

test('formulas in all four notations become MathML', () => {
  const cases = [['$x^2$', false], ['$$x^2$$', true], ['\\(x^2\\)', false], ['\\[x^2\\]', true], ['text\n$$\nx^2\n$$\nmore', true], ['- item\n  \\[\n  x^2\n  \\]', true]];
  for (const [src, display] of cases) {
    const m = draw(src), math = m.querySelector('math');
    assert.ok(math?.querySelector('msup'), src);
    assert.equal(math.getAttribute('display') === 'block', display, src);
    assert.doesNotMatch(m.querySelector('.md').textContent, /\$|\\/, src);
  }
  // no style attribute anywhere: the CSP would block it. Temml's layout styles are set through CSSOM.
  const boxed = draw('$$\\boxed{x}$$');
  assert.equal(count(boxed, '[style]'), 0);
  assert.match(boxed.querySelector('mrow[data-ms]').style.cssText, /border:1px solid/);
});

test('money, shell variables and code are not formulas', () => {
  const plain = ['It costs $5 and $10.', 'US$5, HK$10', '$5-$10', '价格是$5，涨到$10', '每月$5/人，每年$50/人', '$20 million and $30 million', '**$5** or **$6**', '$HOME/$USER', '$5 (was $8)', '\\$x$', '`$x$`', '$ x $'];
  for (const src of plain) assert.equal(count(draw(src), 'math'), 0, src);
  const mixed = draw('价格是$5，或者 $x+1$ 元');
  assert.equal(count(mixed, 'math'), 1);
  assert.match(mixed.textContent, /价格是\$5，或者/);
});

test('a formula that cannot be read shows its source, and the rest of the reply stays', () => {
  const m = draw('before\n\n$\\frac{1}{$ and $\\nosuch{x}$\n\nafter');
  assert.deepEqual(m.querySelectorAll('.md-tex').map((n) => n.textContent), ['$\\frac{1}{$', '$\\nosuch{x}$']);
  assert.match(m.textContent, /before[\s\S]*after/);
});

test('when the code colours or the parser itself fail, the words are still there', async () => {
  const hljs = (await load('screens/chat/third-party/highlight/highlight.min.mjs')).default;
  const MarkdownIt = (await load('screens/chat/third-party/markdown-it/markdown-it.esm.min.mjs')).default;
  const { highlight } = hljs, { parse } = MarkdownIt.prototype;
  const broken = () => { throw new Error('broken'); };
  try {
    hljs.highlight = broken;
    assert.equal(draw('```js\nlet a = "<b>";\n```\n\nafter').querySelector('pre').textContent, 'let a = "<b>";');
    MarkdownIt.prototype.parse = broken;
    const source = '# Title\n\n<b>all</b> of it';
    assert.equal(draw(source).querySelector('.md').textContent, source);
    const s = await stream();
    s.say(source);
    assert.equal(s.md().textContent, source);
  } finally { hljs.highlight = highlight; MarkdownIt.prototype.parse = parse; }
});

test('of a formula\'s styles only the ones Temml lays out with get through', async () => {
  const { cleanMath } = await load('screens/chat/markdown.js');
  const kept = (style) => /data-ms="([^"]*)"/.exec(cleanMath(`<mrow style="${style}"><mi>x</mi></mrow>`))?.[1] ?? '';
  for (const style of ['position:fixed', 'position: absolute', 'right:0', 'bottom:0', 'top:0', 'inset:0', 'z-index:9', 'background:red', 'background-image:url(https://evil.test/x)', 'background-color:#fff', 'content:x', 'opacity:0', 'cursor:none', 'animation:x 1s', '--x:1', 'POSITION:fixed', 'width:calc(1px)', 'color:var(--x)', 'border:url(x)', 'transform:scale(99)', 'color:\\72 ed']) assert.equal(kept(style), '', style);
  assert.equal(kept('position:fixed;padding:3pt;background:red;border:1px solid;'), 'padding:3pt;border:1px solid');
  for (const style of ['padding-left:0em', 'border-top:0.06em dashed', 'color:#ff0000', 'display:block math', 'math-depth:0', 'text-align:left', 'transform:scaleX(-1)', "font-family:Cambria, 'Times New Roman', serif"]) assert.equal(kept(style), style);
  // the same from real formulas
  assert.doesNotMatch(draw('$$a\\llap{b}\\colorbox{red}{c}$$').querySelector('.md').innerHTML, /position|background-|right:|bottom:/);
  assert.match(draw('$$\\color{red}x$$').querySelector('.md').innerHTML, /data-ms="color:#ff0000"/);
});

test('a node that loses its styles in a patch loses them on the page too', async () => {
  const { morph, parseHtml } = await load('screens/chat/view.js');
  const one = (html) => parseHtml(html).firstElementChild;
  const live = one('<math><mrow data-ms="color:#ff0000;padding:3pt"><mi>x</mi></mrow></math>');
  const row = live.firstElementChild;
  assert.equal(row.style.cssText, 'color:#ff0000;padding:3pt');
  morph(live, one('<math><mrow><mi>x</mi></mrow></math>'));
  assert.equal(live.firstElementChild, row, 'the node is reused');
  assert.equal(row.hasAttribute('data-ms'), false);
  assert.equal(row.style.cssText, '');
  morph(live, one('<math><mrow data-ms="color:#00ff00"><mi>x</mi></mrow></math>'));
  assert.equal(row.style.cssText, 'color:#00ff00');
});

test('nothing a model writes becomes markup of its own, and links are http, https or mailto only', () => {
  const m = draw('<script>alert(1)</script>\n\n<img src=x onerror=alert(1)>\n\n<iframe src=x></iframe>\n\n[a](javascript:alert(1)) [b](data:text/html,x) [c](file:///C:/x) [d](JaVaScRiPt:alert(1))\n\n<javascript:alert(1)>\n\n$\\href{javascript:alert(1)}{x}$ $\\class{x}{y}$\n\n```"><img src=x>\ncode\n```');
  assert.equal(count(m, 'script,img,iframe,.md-link,[onerror]'), 0);
  for (const s of ['<script>alert(1)</script>', '<img src=x onerror=alert(1)>', '[a](javascript:alert(1))']) assert.ok(m.textContent.includes(s), s);
  const ok = draw('[a](http://a.test/) [b](https://b.test/) [c](mailto:x@y.z) 见 https://bare.test/x，后面');
  assert.deepEqual(ok.querySelectorAll('.md-link').map((n) => n.dataset.url), ['http://a.test/', 'https://b.test/', 'mailto:x@y.z', 'https://bare.test/x']);
  // no address the model wrote is ever in an href, so a middle click or a drag cannot navigate the window
  assert.equal(count(ok, 'a[href]'), 0);
});

test('a picture is a link, never a request', () => {
  const m = draw('![a cat](https://evil.test/cat.png) and [![badge](https://evil.test/b.svg)](https://ok.test/)');
  assert.equal(count(m, 'img'), 0);
  assert.deepEqual(m.querySelectorAll('.md-link').map((n) => [n.textContent, n.dataset.url]), [['a cat', 'https://evil.test/cat.png'], ['badge', 'https://ok.test/']]);
});

test('the copy button gives the reply exactly as the model wrote it, and says so', async () => {
  const source = '# 标题\r\n\r\n- **粗体** $x$  \n\n```js\n\ta\n```\n\n\n尾巴 ';
  draw(source, { thinking: 'not part of it' });
  const b = view.querySelector('[data-action="chat-copy"]');
  assert.ok(b, 'there is a copy button');
  copied.length = 0;
  await chat.actions['chat-copy'](b);
  flush();
  assert.deepEqual(copied, [source]);
  assert.equal(b.textContent.trim(), 'Copied');
  const said = view.querySelector('#chat-said');
  assert.equal(said.getAttribute('role'), 'status');
  assert.equal(said.textContent, 'Copied');
});

test('when the clipboard refuses, the text is selected and nothing claims it was copied', async () => {
  draw('some **words**');
  const b = view.querySelector('[data-action="chat-copy"]');
  assert.ok(b, 'there is a copy button');
  clipboard = false;
  try { await chat.actions['chat-copy'](b); } finally { clipboard = true; }
  assert.equal(selected, view.querySelector('.md'));
  assert.equal(b.classList.contains('copied'), false);
});

test('a link opens through the backend; refused, its address is copied; with no clipboard it is shown to copy by hand', async () => {
  const link = draw('[old](http://example.com/x)').querySelector('.md-link');
  assert.ok(link, 'there is a link');
  opened.length = copied.length = 0;
  await chat.actions['chat-link'](link);
  assert.deepEqual([opened, copied], [['http://example.com/x'], []]);
  openFails = true;
  try {
    chat.onKey({ key: 'Enter', target: link, preventDefault() {} });
    await tick();
    assert.deepEqual(copied, ['http://example.com/x']);
    assert.ok(root.querySelector('#toasts').innerHTML.includes('Address copied. Paste it into your browser or mail app'));
    clipboard = false;
    await chat.actions['chat-link'](link);
    assert.equal(root.querySelector('#chat-link-url').value, 'http://example.com/x');
  } finally { openFails = false; clipboard = true; }
});

test('the thinking is open while it streams, folds when the answer starts, and a choice of the person stays', async () => {
  const s = await stream();
  s.say('', { thinking: 'hm' });
  const fold = () => view.querySelector('details.think');
  assert.equal(fold()?.open, true);
  s.say('', { thinking: ', yes' });
  assert.equal(fold().querySelector('.think-text').textContent, 'hm, yes');
  s.say('Answer');
  assert.equal(fold().open, false);
  assert.equal(fold().querySelector('summary').textContent, 'Thought process');
  // the click handler runs before the browser flips the fold
  chat.actions['chat-think'](fold().querySelector('summary'));
  fold().open = true;
  s.say(' goes on');
  assert.equal(fold().open, true);
  s.end();
  assert.equal(fold().open, true);
});

test('an open code block, table and formula are drawn as they grow', async () => {
  const s = await stream();
  s.say('Text\n\n```python\ndef f():\n');
  const pre = view.querySelector('pre');
  assert.equal(pre?.textContent, 'def f():');
  s.say('    return 1');
  assert.equal(view.querySelector('pre'), pre, 'the block keeps its node, and with it its sideways scroll');
  s.say('\n``');
  assert.equal(pre.textContent, 'def f():\n    return 1', 'half a closing fence is not shown as code');
  s.say('`\n\n| Name | Size |');
  const table = view.querySelector('table');
  assert.ok(table, 'a header row is a table before its rule arrives');
  for (const ch of '\n|---|---:|\n| one | 1 |') { s.say(ch); assert.equal(view.querySelector('table'), table); }
  assert.equal(count(table, 'td'), 2);
  s.say('\n\n$$\na_1 + b_');
  assert.equal(view.querySelector('.md-math').textContent, '$$\na_1 + b_');
  s.say('1\n$$\n');
  assert.equal(count(view, 'math'), 1);
  s.end();
  assert.equal(view.querySelector('table'), table);
});

test('a marker that is not finished yet does not flash as something else', async () => {
  const s = await stream();
  const kinds = () => s.md()?.children.map((n) => n.nodeName);
  s.say('A paragraph\n-');
  assert.deepEqual(kinds(), ['P']);
  s.say(' item\n\n1. one\n\n2');
  assert.deepEqual(kinds(), ['P', 'UL', 'OL']);
  s.say('. two');
  assert.deepEqual(kinds(), ['P', 'UL', 'OL']);
  assert.equal(s.md().children[2].children.length, 2, 'the second item joins the list');
});

test('a finished paragraph is never rebuilt, not by later text and not by the end of the reply', async () => {
  const s = await stream();
  s.say('First.\n\nSecond.\n\nThi');
  assert.equal(s.md()?.children.length, 3);
  const [first, second, third] = s.md().children, words = third.firstChild;
  s.say('rd');
  assert.equal(words.data, 'Third');
  assert.equal(words.appended, 1, 'the text grew in place, which keeps a selection in it');
  s.say(` one.\n\n${'More.\n\n'.repeat(30)}`);
  s.end();
  assert.deepEqual(s.md().children.slice(0, 3).map((n, i) => n === [first, second, third][i]), [true, true, true]);
  assert.ok(first.isConnected);
  // a redraw for another reason (the model stopped, another language) keeps the conversation too
  S.instance = { ...S.instance, state: 'stopped' };
  chat.render();
  assert.equal(s.md().children[0], first);
  i18n.setLanguage('zh-CN');
  try {
    chat.render();
    assert.equal(view.querySelector('.msg-foot [data-action="chat-copy"]').textContent.trim(), '复制');
  } finally { i18n.setLanguage('en'); }
});

test('streaming in any chunks ends in the same reply as drawing it at once', async () => {
  const source = '# 标题\n\n段落 $a_1$ 和 **粗体**\n下一行\n\n- a\n\n- b\n  1. c\n\n     d\n\n```js\nlet a = `x`;\n\n# not a heading\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n\\[\nx\n- y\n\\]\n\n[ref] text\n\n---\n\n> q\n> - r\n\n    indented\n\nend\n\n[ref]: https://example.com/\n';
  const whole = draw(source).querySelector('.md')?.innerHTML;
  assert.ok(whole?.includes('data-url="https://example.com/"'));
  let seed = 7;
  const random = (n) => { seed = (seed * 48271) % 2147483647; return seed % n; };
  for (let round = 0; round < 25; round++) {
    const s = await stream();
    for (let at = 0; at < source.length;) { const n = 1 + random(round < 5 ? 3 : 40); s.say(source.slice(at, at + n)); at += n; }
    s.end();
    assert.equal(s.md().innerHTML, whole);
  }
});

test('the list follows the end until the reader moves up, even a little, and never pulls them back', async () => {
  const s = await stream(), l = s.list();
  let top = 0;
  const height = () => Math.max(100, l.textContent.length);
  Object.defineProperties(l, {
    clientHeight: { value: 100 }, scrollHeight: { get: height },
    scrollTop: { get: () => Math.min(top, height() - 100), set: (v) => { top = Math.max(0, Math.min(v, height() - 100)); } },
  });
  s.say('word '.repeat(200));
  assert.equal(l.scrollHeight - l.scrollTop, 100, 'at the end');
  l.scrollTop -= 10;
  const place = l.scrollTop;
  s.say('word '.repeat(50));
  assert.equal(l.scrollTop, place);
  s.end();
  assert.equal(view.querySelector('#chat-list'), l);
  assert.equal(l.scrollTop, place);
});

test('a round that fails to draw freezes nothing: the next one shows every block once', async () => {
  const MarkdownIt = (await load('screens/chat/third-party/markdown-it/markdown-it.esm.min.mjs')).default;
  const { ReplyFeed } = await load('screens/chat/markdown.js');
  const Renderer = Object.getPrototypeOf(new MarkdownIt().renderer), { render } = Renderer;
  const text = (r) => r.blocks.join('').replace(/<[^>]+>/g, ' ').split(/\s+/).filter(Boolean);
  const feed = new ReplyFeed();
  feed.update('one\n\ntwo\n\nthree', false);
  let left = 2;
  Renderer.render = function (...args) { if (left-- === 0) throw new Error('broken'); return render.apply(this, args); };
  try {
    // the third of these blocks fails, after two of them have been drawn
    assert.deepEqual(text(feed.update('one\n\ntwo\n\nthree\n\nfour\n\nfive', false)), ['one', 'two', 'three', 'four', 'five']);
    assert.equal(feed.frozen.length, 1, 'only what was frozen before');
  } finally { Renderer.render = render; }
  const next = feed.update('one\n\ntwo\n\nthree\n\nfour\n\nfive\n\nsix', false);
  assert.deepEqual(text(next), ['one', 'two', 'three', 'four', 'five', 'six']);
  assert.equal(next.stable, 4);
});

test('a long reply costs its last blocks, not its length', async () => {
  const { ReplyFeed } = await load('screens/chat/markdown.js');
  const feed = new ReplyFeed();
  let text = '';
  for (let i = 0; i < 400; i++) { text += `Paragraph ${i} with **bold** text and \`code\`.\n\n`; feed.update(text, false); }
  const next = feed.update(`${text}One more`, false);
  assert.ok(next.stable >= 398, `${next.stable} blocks are settled`);
  assert.ok(text.length - feed.head.length < 200, 'only the tail is parsed again');
});

test('text made to be slow to read is not slow', async () => {
  const { ReplyFeed, markdownBlocks } = await load('screens/chat/markdown.js');
  const n = 20_000;
  const nasty = {
    openers: `${'\\[\n'.repeat(n)}x \\] y`, dollars: '$a '.repeat(n), pairs: '$$'.repeat(n), quotes: '>'.repeat(n), brackets: '['.repeat(n), stars: '*a_ '.repeat(n),
    ticks: '`a '.repeat(n), pipes: `|${'a|'.repeat(n)}`, spaces: `a\n${' '.repeat(n)}`, inline: '\\(a '.repeat(n), braces: `$${'{'.repeat(n)}$`,
  };
  for (const [name, src] of Object.entries(nasty)) {
    const start = Date.now();
    assert.ok(markdownBlocks(src).length, name);
    new ReplyFeed().update(src, false);
    assert.ok(Date.now() - start < 3000, `${name} took ${Date.now() - start} ms`);
  }
});

test('code colours read well in both themes, and not by colour alone', () => {
  const tokens = path.join(ui, '../../../design/tokens');
  const { theme } = JSON.parse(readFileSync(path.join(tokens, 'tokens.json'), 'utf8'));
  const generated = readFileSync(path.join(tokens, 'tokens.css'), 'utf8');
  const css = readFileSync(path.join(ui, 'css/chat-markdown.css'), 'utf8');
  assert.match(css, /\.md-code \{[^}]*background: var\(--color-pebble\)/, 'the ground the colours are measured on');
  const light = (hex) => [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16) / 255)
    .map((v) => (v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4)).reduce((sum, v, i) => sum + v * [0.2126, 0.7152, 0.0722][i], 0);
  const contrast = (a, b) => { const [lo, hi] = [light(a), light(b)].sort((x, y) => x - y); return (hi + 0.05) / (lo + 0.05); };
  const names = ['keyword', 'string', 'number', 'comment', 'function'].map((n) => `code-${n}`);
  for (const [name, colours] of Object.entries(theme)) {
    for (const key of [...names, 'text', 'ink', 'secondary']) {
      const ratio = contrast(colours[key], colours.pebble);
      assert.ok(ratio >= 4.5, `${name} ${key}: ${ratio.toFixed(2)}:1`);
      // light is written once; dark twice, for the system setting and for the switch
      const times = generated.split(`--color-${key}: ${colours[key]};`).length - 1;
      assert.ok(times >= (name === 'dark' ? 2 : 1), `tokens.css is out of date: run design/mockups/tools/build-tokens.mjs (${name} ${key})`);
    }
    assert.equal(new Set(names.map((k) => colours[k])).size, names.length, `${name}: one colour each`);
  }
  for (const key of names) assert.ok(css.includes(`var(--color-${key})`), key);
  assert.match(css, /\.hljs-keyword[^}]*var\(--color-code-keyword\); font-weight: 700/);
  assert.match(css, /\.hljs-comment[^}]*var\(--color-code-comment\); font-style: italic/);
});

test('the vendored libraries are the published files, unchanged', () => {
  const base = path.join(ui, 'js/screens/chat/third-party');
  const listed = [...readFileSync(path.join(base, 'README.md'), 'utf8').matchAll(/^\| `([^`]+)` \|.*\| `([0-9a-f]{64})` \|\r?$/gm)].map((m) => [m[1], m[2]]);
  const files = readdirSync(base, { recursive: true }).map((f) => f.replaceAll('\\', '/')).filter((f) => /\.(m?js|css|wasm|ttf|otf|pfb|bcmap)$/.test(f));
  const sha = (bytes) => createHash('sha256').update(bytes).digest('hex'), inFolder = (row) => files.filter((f) => path.posix.dirname(f) === path.posix.dirname(row) && f.endsWith(path.posix.extname(row))).sort();
  assert.deepEqual(listed.flatMap(([f]) => (f.includes('*') ? inFolder(f) : [f])).sort(), files.sort());
  for (const [file, want] of listed) {
    if (file.includes('*')) { assert.equal(sha(inFolder(file).map((f) => `${path.posix.basename(f)} ${sha(readFileSync(path.join(base, f)))}\n`).join('')), want, file); continue; }
    let bytes = readFileSync(path.join(base, file));
    // Temml publishes a classic script; one export line was added so it loads as a module
    const added = '\nexport default temml;\n';
    if (file === 'temml/temml.min.mjs') { assert.ok(bytes.toString().endsWith(added)); bytes = bytes.subarray(0, bytes.length - added.length); }
    assert.equal(sha(bytes), want, file);
  }
});
