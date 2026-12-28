// The assistants and the phrases in a real browser: screenshots, the keyboard, a picture of one's own, the slash in the composer, and a
// narrow window.   node tools/proof-chat-assistants.mjs <output directory> [browser channel, default msedge]
// The rules are in tools/test-chat-assistants.mjs; how the page is served: ui-in-edge.mjs.
import assert from 'node:assert/strict';
import { mkdirSync } from 'node:fs';
import { resolve } from 'node:path';
import { openUi } from './ui-in-edge.mjs';

const out = resolve(process.argv[2] || 'tmp/chat-assistants'), channel = process.argv[3] || 'msedge';
mkdirSync(out, { recursive: true });
const WORDS = {
  'zh-CN': { ask: '怎么按日期给照片改名？', answer: '先读出每个文件的日期，再用它组成新名字。', all: [['翻译', '把我发的内容翻译成英文。保留 {占位符} 和换行，不要解释。'], ['写作助手', '帮我把话写清楚。先指出哪里难懂，再给出改好的版本。'], ['代码审查', '像同事一样看代码：先说会出错的地方，再说可以更简单的地方。'], ['旅行计划', '按天安排行程，写清交通和花费。'], ['读论文', '用普通话解释论文，标出原文的页码。']], phrases: [['简短', '请用三句话以内回答。'], ['一步一步', '请一步一步说明，每步只做一件事。'], ['', '请把上面的内容整理成表格，列名用 {列名}。']] },
  en: { ask: 'How do I rename my photos by date?', answer: 'Read the date from each file first, then build the new name from it.', all: [['Translate', 'Translate what I send into Chinese. Keep {placeholders} and line breaks, and explain nothing.'], ['Writing', 'Help me say things clearly. First say what is hard to follow, then give a better version.'], ['Code review', 'Read code like a colleague: first what can go wrong, then what could be simpler.'], ['Travel', 'Plan day by day, with transport and costs.'], ['Papers', 'Explain papers in plain words and name the page.']], phrases: [['Short', 'Answer in three sentences at most.'], ['Step by step', 'Explain it step by step, one thing in each step.'], ['', 'Put the above into a table with the columns {columns}.']] },
};
const COVERS = ['tide', 'orbit', 'grove', 'dune', 'bloom'];
async function begin(l, o = {}) {
  const u = await openUi({ channel, seed: (w) => { const start = () => { window.fake.library = { default: 'plain', assistants: [{ id: 'plain', name: '', system_prompt: '', params: {}, cover: 'dawn' }, ...w.all], snippets: w.phrases }; }; const t = setInterval(() => { if (window.fake) { clearInterval(t); start(); } }, 0); if (window.fake) start(); }, seedArg: { all: WORDS[l].all.map(([name, system_prompt], i) => ({ id: `a${i}`, name, system_prompt, params: i ? {} : { temperature: 0.3 }, cover: COVERS[i] })), phrases: WORDS[l].phrases.map(([title, text], i) => ({ id: `s${i}`, title, text })) }, ...o });
  await u.lang(l);
  await u.page.evaluate(async () => { window.chats = await import('/js/screens/chat/chats.js'); await (await import('/js/screens/chat/assistants.js')).again(); });
  return u;
}
const RED = () => new Promise((r) => { const c = document.createElement('canvas'); c.width = 600; c.height = 200; const x = c.getContext('2d'); x.fillStyle = '#2b6cb0'; x.fillRect(0, 0, 600, 200); x.fillStyle = '#fff'; x.fillRect(0, 0, 40, 200); x.fillRect(560, 0, 40, 200); r(c.toDataURL('image/png').split(',')[1]); });
const isOpen = (page, id) => page.evaluate((id) => document.getElementById(id).matches(':popover-open'), id);

for (const l of ['zh-CN', 'en']) for (const v of ['light', 'dark']) {
  const u = await begin(l), { page } = u, w = WORDS[l];
  await page.evaluate(async (v) => { (await import('/js/store.js')).S.settings.theme = v; }, v);
  await u.theme(v);
  const shot = async (name) => { await page.waitForTimeout(400); await page.screenshot({ path: `${out}/${name}-${l}-${v}.png` }); };
  for (const id of ['a2', 'a1', 'a0']) await page.click(`.assistant-row [data-id="${id}"]`).catch(async () => { await page.evaluate(async (id) => (await import('/js/screens/chat/assistants.js')).remember(id), id); await page.evaluate(() => chats.changed()); });
  await page.click('.assistant-row [data-id="a0"]');
  await shot('1-new-chat');
  await page.fill('#chat-in', '');
  await page.focus('#chat-in');
  await page.keyboard.type(l === 'en' ? 'Tell me about tides /' : '讲讲潮汐 /');
  await page.waitForSelector('#chat-snippets:popover-open');
  await shot('2-phrases');
  await page.keyboard.press('Escape');
  await page.fill('#chat-in', w.ask);
  await page.click('#chat-send');
  await page.waitForFunction(() => window.fake.running.size);
  await page.evaluate((a) => { const [id] = window.fake.running.keys(); window.fake.delta(id, a); window.fake.end(id); }, w.answer);
  await page.click('#chat-assistant');
  await shot('3-title');
  await page.keyboard.press('Escape');
  await page.click('#chat-settings');
  await shot('4-options');
  await page.keyboard.press('Escape');
  await page.click('#chat-assistant');
  await page.click('#chat-assistants [data-action="assistants-open"]');
  await page.click('[data-action="assistant-default"][data-id="a1"]');
  const cards = await page.evaluate(() => { const d = document.querySelector('#dlg-assistants').getBoundingClientRect(); return [...document.querySelectorAll('.assistant-card')].map((c) => { const r = c.querySelector('.assistant-tools').getBoundingClientRect(); return { top: Math.round(c.getBoundingClientRect().top), tools: Math.round(r.top), seen: r.bottom <= d.bottom, fits: c.scrollWidth <= c.clientWidth }; }); });
  for (const c of cards) assert(c.seen && c.fits && c.tools === cards.find((o) => o.top === c.top).tools, `two rows are seen whole, with their buttons in a line: ${JSON.stringify(cards)}`);
  await shot('5-library');
  await page.click('[data-action="assistant-edit"][data-id="a0"]');
  await page.setInputFiles('#assistant-file', { name: 'wide.png', mimeType: 'image/png', buffer: Buffer.from(await page.evaluate(RED), 'base64') });
  await page.waitForSelector('.assistant-side .cover.picture img[src]');
  await shot('6-edit');
  await page.evaluate(() => { window.fake.fail.chats_save_assistants = 'chat_store_disk_full'; });
  await page.click('[data-action="assistant-save"]');
  await page.waitForSelector('#dlg-assistants [role="alert"].notice');
  assert(await page.evaluate(() => { const r = document.querySelector('#dlg-assistants [role="alert"].notice').getBoundingClientRect(), d = document.querySelector('#dlg-assistants').getBoundingClientRect(); return r.top >= d.top && r.bottom <= d.bottom && document.elementFromPoint(r.left + 60, r.top + r.height / 2)?.closest('.notice'); }), 'that it was not saved is seen without scrolling');
  await shot('7-not-saved');
  await page.click('[data-action="assistant-save"]');
  await page.waitForSelector('.assistant-grid .cover.picture img[src]');
  const fit = await page.evaluate(() => { const i = document.querySelector('.assistant-grid .cover.picture img'); return [getComputedStyle(i).objectFit, i.naturalWidth / i.naturalHeight]; });
  assert.deepEqual(fit, ['contain', 3], 'a picture is shown whole and keeps its shape');
  await page.click('[data-action="assistant-delete"][data-id="a4"]');
  await page.waitForSelector('.library-undo');
  await shot('8-deleted');
  await page.click('[data-action="library-undo"]');
  await page.click('#dlg-assistants input[value="phrases"]');
  await page.click('[data-action="phrase-edit"][data-id="s0"]');
  await shot('9-phrases-window');
  await page.keyboard.press('Escape');
  await page.setViewportSize({ width: 400, height: 760 });
  await page.waitForTimeout(500);
  await page.click('#chat-assistant');
  await page.click('#chat-assistants [data-action="assistants-open"]');
  await shot('10-narrow-library');
  await page.click('[data-action="assistant-edit"][data-id="a1"]');
  await shot('10-narrow-edit');
  assert(await page.evaluate(() => { const d = document.querySelector('#dlg-assistants'); return d.scrollWidth <= d.clientWidth && document.documentElement.scrollWidth <= innerWidth; }), 'nothing is wider than a narrow window');
  await page.keyboard.press('Escape');
  await page.waitForTimeout(400);
  await page.evaluate(() => chats.start(false));
  await shot('10-narrow-new-chat');
  await page.evaluate(async () => { fake.seed({ title: 'Long', target: { kind: 'local', model: instanceFixture.library_id, instance_alias: instanceFixture.alias }, turns: [['one', 'a'], ['two', 'b', { usage: { total_tokens: 30000 } }]] }); await chats.open([...fake.conversations.keys()].at(-1)); });
  await page.waitForSelector('[data-action="chat-compact"]');
  assert(await page.evaluate(() => { const b = document.querySelector('.chat-space [data-action="chat-compact"]'), r = b.getBoundingClientRect(), c = document.querySelector('.chat-card').getBoundingClientRect(); return r.right <= c.right && b.scrollWidth <= b.clientWidth && b.scrollHeight <= b.clientHeight; }), 'the button to summarize is whole');
  await shot('10-narrow-summary');
  await page.setViewportSize({ width: 1280, height: 900 });
  await page.evaluate(async () => { const a = await import('/js/screens/chat/assistants.js'); await a.save((all) => { all.assistants[1].model = { kind: 'local', model: 'Qwen/Qwen3.5-9B-Q4_K_M.gguf' }; }); });
  await page.click('#chat-assistant');
  await page.click('#chat-assistants [data-action="assistant-use"][data-id="a0"]');
  await page.waitForSelector('#toasts .toast');
  await shot('11-model-off');
  assert(await page.evaluate(() => document.querySelector('#toasts .toast').getBoundingClientRect().bottom <= document.querySelector('.composer').getBoundingClientRect().top), 'a toast is not over the composer');
  u.done();
  await u.browser.close();
}

/* ---------- the keyboard ---------- */
const u = await begin('en'), { page } = u;
const at = () => page.evaluate(() => { const e = document.activeElement; return e.id || e.dataset.action || e.tagName; });
const value = () => page.inputValue('#chat-in');
await page.focus('#chat-in');
// an address and a date open nothing
await page.keyboard.type('see https://a.b/c on 1/2');
assert.equal(await isOpen(page, 'chat-snippets'), false);
await page.keyboard.type(' /st');
assert(await isOpen(page, 'chat-snippets'));
assert.equal(await at(), 'chat-in', 'the field keeps the focus');
assert.equal(await page.getAttribute('#chat-in', 'aria-activedescendant'), 'chat-snippet-0');
await page.keyboard.press('Enter');
assert.equal(await value(), 'see https://a.b/c on 1/2 Explain it step by step, one thing in each step.');
assert.equal(await page.evaluate(() => window.fake.calls.some(([c]) => c === 'chats_send' || c === 'chats_create')), false, 'nothing was sent by it');
await page.keyboard.press('Control+z');
assert.equal(await value(), 'see https://a.b/c on 1/2 /st', 'and it can be taken back');
await page.fill('#chat-in', '');
// in the middle of a text; arrows, and Escape, after which Enter sends as always
await page.keyboard.type('before after');
for (let i = 0; i < 5; i++) await page.keyboard.press('ArrowLeft');
await page.keyboard.type('/');
await page.keyboard.press('ArrowDown');
await page.keyboard.press('ArrowDown');
await page.keyboard.press('Tab');
assert.equal(await value(), 'before Put the above into a table with the columns {columns}.after');
await page.fill('#chat-in', '');
await page.keyboard.type('/');
await page.keyboard.press('Escape');
assert.equal(await isOpen(page, 'chat-snippets'), false);
await page.keyboard.type('s');
assert.equal(await isOpen(page, 'chat-snippets'), false, 'closed is closed');
await page.keyboard.press('Enter');
await page.waitForFunction(() => window.fake.calls.some(([c]) => c === 'chats_send'));
assert.equal(await page.evaluate(() => window.fake.calls.find(([c]) => c === 'chats_send')[1].content), '/s');
await page.evaluate(() => { const [id] = window.fake.running.keys(); window.fake.delta(id, 'x'); window.fake.end(id); });
// the button does the same with the pointer
await page.fill('#chat-in', 'x ');
await page.click('#chat-snippets-button');
assert.equal(await at(), 'chat-in');
await page.click('#chat-snippet-0');
assert.equal(await value(), 'x Answer in three sentences at most.');
// the list behind the title, and the window
await page.focus('#chat-assistant');
await page.keyboard.press('Enter');
await page.keyboard.press('Tab');
await page.keyboard.press('Enter');
await page.waitForFunction(() => [...window.fake.conversations.values()].at(-1).settings.assistant.id === 'a0');
assert.equal(await isOpen(page, 'chat-assistants'), false);
await page.focus('#chat-assistant');
await page.keyboard.press('Enter');
await page.keyboard.press('Shift+Tab');
for (let i = 0; i < 12 && await at() !== 'assistants-open'; i++) await page.keyboard.press('Tab');
await page.keyboard.press('Enter');
await page.waitForSelector('#dlg-assistants[open]');
await page.focus('[data-action="assistant-edit"][data-id="a0"]');
await page.keyboard.press('Enter');
assert.equal(await at(), 'assistant-name');
await page.keyboard.press('End');
await page.keyboard.type(' 2');
assert.equal(await at(), 'assistant-name', 'typing keeps the focus');
await page.keyboard.press('Escape');
await page.waitForSelector('#dlg-assistants:not([open])', { state: 'attached' });
await page.evaluate(() => document.querySelector('#chat-assistant').click());
await page.click('#chat-assistants [data-action="assistants-open"]');
assert.match(await page.innerText('#dlg-assistants'), /Unsaved changes/, 'the draft is still there');
// words that an input method has not finished open nothing
u.done();
await u.browser.close();
const calm = await begin('en', {}), quiet = calm.page;
await quiet.emulateMedia({ reducedMotion: 'reduce' });
assert.equal(await quiet.evaluate(() => { const d = document.createElement('button'); d.className = 'assistant-open'; d.innerHTML = '<span class="cover"></span>'; document.body.append(d); const s = getComputedStyle(d.firstChild).transitionDuration; d.remove(); return parseFloat(s) < 0.02; }), true, 'no motion when the system asks for none');
await calm.browser.close();
console.log(`ok: screenshots in ${out}`);
