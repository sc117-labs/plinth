// Documents in the composer in a real browser: screenshots of every state, a narrow window, and the keyboard.
//   node tools/proof-chat-documents.mjs <output directory> [browser channel, default msedge]
// The rules are in tools/test-chat-documents.mjs; how the page is served: ui-in-edge.mjs.
import assert from 'node:assert/strict';
import { mkdirSync, rmSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { openUi } from './ui-in-edge.mjs';

const out = resolve(process.argv[2] || 'tmp/chat-documents'), channel = process.argv[3] || 'msedge';
mkdirSync(out, { recursive: true });
const W = {
  en: { title: 'Camera', ask: 'What is this manual about?', answer: 'It explains how to use the camera.', question: 'What can I do when it does not focus in low light?', slides: ['Choosing a focus mode', 'The shape and size of the focus area', 'Focusing in low light: switch the focus lamp on, or use a single point in the middle.', 'Shooting films', 'With the viewfinder the limit of focus in low light is -4 EV.', 'Exporting pictures', 'Care of the battery', 'Finding faults: the focus lamp stays dark'], filler: 'Read the notes on safety before you use the camera, and keep them where others can find them. ', name: 'Camera manual.pptx', sheet: 'Offers.xlsx' },
  'zh-CN': { title: '相机', ask: '这份手册讲什么？', answer: '讲怎么使用这台相机。', question: '弱光下对不上焦怎么办？', slides: ['选择自动对焦模式', '自动对焦区域的形状和大小', '在弱光下对焦困难时，可以打开对焦辅助灯，或改用中央的单点对焦。', '拍摄视频', '使用取景器时，弱光对焦的下限是 -4 EV。', '导出照片', '电池的保养', '故障排查：对焦灯不亮'], filler: '使用相机之前请先阅读安全说明，并把说明放在别人也能找到的地方。', name: '相机使用手册.pptx', sheet: '报价单.xlsx' },
};
const local = { kind: 'local', model: 'Qwen/Qwen3.5-9B-GGUF/qwen3.5-9b-q4.gguf', instance_alias: 'qwen3.5-9b' }, cloud = { kind: 'service', service_id: 'ref-a', model: 'gpt-5-mini', instance_alias: null, host: 'api.example.com' };
async function begin(l, v = 'light') {
  const u = await openUi({ channel }), { page } = u, w = W[l];
  await page.evaluate(async () => {
    window.chats = await import('/js/screens/chat/chats.js');
    window.fake.service = { baseUrl: 'https://api.example.com/v1', model: 'gpt-5-mini', keyRef: 'ref-a' };
    await (await import('/js/screens/chat/targets.js')).readService();
    (await import('/js/store.js')).S.instance.ctx = 8192;
  });
  await u.lang(l);
  await page.evaluate(async (v) => { (await import('/js/store.js')).S.settings.theme = v; }, v);
  await u.theme(v);
  u.seed = (more = {}) => page.evaluate(async ([w, more]) => { const c = window.fake.seed({ title: w.title, turns: [[w.ask, w.answer]], ...more }); await chats.open(c.id); return c.id; }, [w, { target: local, ...more }]);
  u.long = { parts: w.slides.map((s, i) => ({ name: s.slice(0, 12), hidden: i === 5, text: i === 6 ? '' : `## ${s}\n\n${s}\n\n${w.filler.repeat(l === 'en' ? 34 : 34)}` })), incomplete: false, no_result: 0 };
  u.add = async (name, office) => { await page.evaluate((o) => { window.fake.office = o; }, office); await page.setInputFiles('#chat-file', { name, mimeType: '', buffer: Buffer.from('PK') }); await page.waitForSelector('.doc-card, .doc-panel'); };
  return u;
}

for (const l of ['zh-CN', 'en']) for (const v of ['light', 'dark']) {
  const u = await begin(l, v), { page } = u, w = W[l];
  const shot = async (name) => { await page.waitForTimeout(350); await page.screenshot({ path: `${out}/documents-${name}-${l}-${v}.png` }); };
  await u.seed();
  await u.add(w.sheet, { parts: [{ name: 'A', hidden: false, text: '## A\n\n| 1 | 2 |\n| --- | --- |\n| 3 | |' }], incomplete: true, no_result: 3 });
  await shot('1-fits');
  await u.seed();
  await u.add(w.name, u.long);
  await shot('2-ask');
  await page.fill('#chat-in', w.question);
  await page.waitForSelector('.doc-words mark');
  await shot('3-found');
  await page.click('[data-doc-by][value="pick"]');
  await page.fill('[data-doc-range]', '2-3');
  await page.waitForSelector('.doc-row[aria-checked="true"]');
  await shot('4-pages');
  await page.fill('[data-doc-range]', '1-6');
  await shot('5-over');
  await page.fill('[data-doc-range]', '2-3');
  await page.click('[data-action="chat-doc-done"]');
  await shot('6-chosen');
  await page.click('[data-action="chat-doc-view"]');
  await shot('7-view');
  await page.keyboard.press('Escape');
  await page.click('#chat-send');
  await page.waitForFunction(() => window.fake.running.size);
  await page.evaluate(() => { const [id] = window.fake.running.keys(); window.fake.end(id, 'done'); });
  await page.waitForSelector('[data-action="chat-doc-again"]');
  await shot('8-sent');
  await page.evaluate(() => window.fake.files.size); // the kept text was saved with the message
  await page.click('[data-action="chat-doc-again"]');
  await page.waitForSelector('#chat-docs .doc-panel');
  await shot('8a-again');
  await page.click('#chat-docs [data-action="chat-unattach"]');
  await page.locator('.ask-block [data-action="chats-edit"]').last().click({ force: true });
  await page.waitForSelector('#chat-edit');
  await page.locator('.editing [data-action="chat-attach"]').click();
  await page.setInputFiles('#chat-file', { name: w.name, mimeType: '', buffer: Buffer.from('PK') });
  await page.waitForSelector('#chat-edit-docs .doc-panel');
  await page.waitForTimeout(300);
  await shot('8b-edit');
  await u.seed();
  await u.add(w.name, u.long);
  await page.click('[data-doc-by][value="sum"]');
  await shot('12-sum');
  await page.click('[data-action="chat-doc-sum"]');
  await page.waitForFunction(() => window.fake.running.size);
  await page.evaluate(() => { const [id, run] = [...window.fake.running][0]; window.fake.emit('chat://delta', { id: run.request, conversation: id, reply: run.reply, done: false, elapsed_ms: 9, reading: { pass: 1, part: 2, parts: 3, from: 4, to: 6 } }); });
  await page.waitForSelector('.doc-reading');
  await shot('13-reading');
  await page.evaluate((words) => { const [id, run] = [...window.fake.running][0]; window.fake.conversations.get(id).messages.get(run.reply).content = words; window.fake.end(id, 'done', { reading_requests: 3, reading_ms: 130_000 }); }, w.slides.slice(0, 5).join('\n\n'));
  await page.waitForSelector('.msg-attach [data-action="chat-doc-again"]');
  await shot('14-summary');
  await u.seed({ target: cloud });
  await u.add(w.name, u.long);
  await shot('9-cloud');
  await page.click('[data-action="chat-doc-choose"]');
  await page.fill('[data-doc-range]', '3-5');
  await page.click('[data-action="chat-doc-done"]');
  await shot('10-cloud-part');
  await page.setViewportSize({ width: 400, height: 760 });
  await u.seed();
  await u.add(w.name, u.long);
  await page.fill('#chat-in', w.question);
  await page.waitForSelector('.doc-words mark');
  await shot('11-narrow');
  assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth && document.querySelector('#chat-in').getBoundingClientRect().bottom <= innerHeight), 'the panel leaves room for the field in a narrow window');
  u.done();
  await u.browser.close();
}

/* ---------- the tabs and the keyboard ---------- */
const u = await begin('en'), { page } = u;
await u.seed();
await u.add(W.en.name, u.long);
/** The one that is chosen, by its button and by what is below it. The pill of motion.js is among the buttons, which only a real page has. */
const chosen = () => page.evaluate(() => [[...document.querySelectorAll('[data-doc-by]')].filter((n) => n.checked).map((n) => n.value).join(), document.querySelector('[data-doc-range]') ? 'pick' : document.querySelector('[data-action="chat-doc-sum"]') ? 'sum' : 'find']);
for (const by of ['pick', 'find', 'sum', 'pick', 'sum', 'find']) {
  await page.click(`[data-doc-by][value="${by}"]`);
  await page.waitForTimeout(300);
  assert.deepEqual(await chosen(), [by, by]);
}
// with more room "all of it" comes beside them, and the choice stays
await page.click('[data-doc-by][value="pick"]');
await page.evaluate(async () => { (await import('/js/store.js')).S.instance.ctx = 65536; chats.changed(); });
await page.waitForSelector('[data-doc-by][value="whole"]');
await page.waitForTimeout(300);
assert.deepEqual(await chosen(), ['pick', 'pick']);
await page.evaluate(async () => { (await import('/js/store.js')).S.instance.ctx = 8192; chats.changed(); });
await page.waitForFunction(() => !document.querySelector('[data-doc-by][value="whole"]'));
await page.click('[data-doc-by][value="find"]');
await page.focus('[data-doc-by]:checked');
await page.keyboard.press('ArrowLeft');
await page.waitForSelector('[data-doc-range]');
await page.focus('[data-doc-range]');
await page.keyboard.type('1, 3');
assert.equal(await page.inputValue('[data-doc-range]'), '1, 3', 'what is typed is left alone');
await page.focus('.doc-row[data-n="2"]');
await page.keyboard.press('Space');
assert.deepEqual(await page.evaluate(() => [document.activeElement.dataset.n, document.querySelector('[data-doc-range]').value]), ['2', '1-3'], 'the row keeps the focus, and the numbers follow');
u.done();
await u.browser.close();

/* ---------- a text file as large as one may be ---------- */
const MB = 32_000_000, sentence = 'The quick brown fox signs the contract with Harbour Mills. ', times = [];
for (const [name, unit] of [['one line', sentence], ['lines', `${sentence}\n`]]) {
  const u = await begin('en'), { page } = u, big = resolve(out, 'long.txt');
  writeFileSync(big, unit.repeat(Math.floor(MB / unit.length)));
  await u.seed();
  await page.evaluate(() => {
    window.held = [];
    new PerformanceObserver((l) => window.held.push(...l.getEntries().map((e) => [e.startTime, e.startTime + e.duration]))).observe({ type: 'longtask' });
    document.querySelector('#chat-file').addEventListener('change', () => { window.since = performance.now(); }, true);
  });
  /** How long until `ready`, and the longest the page did not answer meanwhile. */
  const measure = async (what, act, ready) => {
    await page.evaluate(() => { window.held.length = 0; window.since = performance.now(); });
    await act();
    await page.waitForFunction(ready, null, { timeout: 120_000, polling: 20 });
    const took = await page.evaluate(() => performance.now() - window.since);
    await page.waitForTimeout(300);
    times.push(`${name}, ${what}: ${Math.round(took)} ms, held up ${Math.round(await page.evaluate(() => Math.max(0, ...window.held.map(([from, to]) => to - Math.max(from, window.since)))))} ms at most`);
  };
  await measure('from choosing the file to the panel', () => page.setInputFiles('#chat-file', big), () => document.querySelector('.doc-panel'));
  await measure('finding by a question', () => page.fill('#chat-in', 'What does the contract with Harbour Mills say?'), () => document.querySelector('.doc-words mark'));
  await measure('choosing by hand', () => page.click('[data-doc-by][value="pick"]'), () => document.querySelectorAll('.doc-row').length > 100);
  await page.fill('[data-doc-range]', '2-3');
  await measure('sending a part, with all of it kept', () => page.click('#chat-send'), () => window.fake.calls.some(([c]) => c === 'chats_send'));
  u.done();
  await u.browser.close();
  rmSync(big);
}
console.log(times.join('\n'));
console.log(`ok: ${out}`);
