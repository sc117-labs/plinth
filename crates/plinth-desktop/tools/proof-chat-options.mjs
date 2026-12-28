// The options of a conversation in a real browser: screenshots, the keyboard, a narrow window, and that leaving the panel saves.
//   node tools/proof-chat-options.mjs <output directory> [browser channel, default msedge]
// The rules are in tools/test-chat-options.mjs; how the page is served: ui-in-edge.mjs.
import assert from 'node:assert/strict';
import { mkdirSync } from 'node:fs';
import { resolve } from 'node:path';
import { openUi } from './ui-in-edge.mjs';

const out = resolve(process.argv[2] || 'tmp/chat-options'), channel = process.argv[3] || 'msedge';
mkdirSync(out, { recursive: true });
const WORDS = {
  en: { title: 'Rename photos by date', ask: 'How do I rename my photos by date?', answer: 'Read the date from each file first, then build the new name from it.', prompt: 'You help with small scripts.\nAnswer in short steps, and show {placeholders} as they are.' },
  'zh-CN': { title: '按日期给照片改名', ask: '怎么按日期给照片改名？', answer: '先读出每个文件的日期，再用它组成新名字。', prompt: '你帮我写小脚本。\n分成短步骤回答，{占位符} 照原样写。' },
};
const target = { kind: 'local', model: 'Qwen/Qwen3.5-9B-GGUF/qwen3.5-9b-q4.gguf', instance_alias: 'qwen3.5-9b' }, cloud = { kind: 'service', service_id: 'ref-a', model: 'gpt-5-mini', instance_alias: null, host: 'api.example.com' };
async function begin(o = {}) {
  const u = await openUi({ channel, ...o });
  await u.page.evaluate(async () => {
    window.chats = await import('/js/screens/chat/chats.js');
    window.fake.service = { baseUrl: 'https://api.example.com/v1', model: 'gpt-5-mini', keyRef: 'ref-a' };
    await (await import('/js/screens/chat/targets.js')).readService();
  });
  u.seed = (w, more = {}) => u.page.evaluate(async ([w, more]) => { const c = window.fake.seed({ title: w.title, turns: [[w.ask, w.answer]], ...more }); await chats.open(c.id); return c.id; }, [w, { target, ...more }]);
  u.settings = (id) => u.page.evaluate((id) => window.fake.conversations.get(id).settings, id);
  return u;
}
const isOpen = (page) => page.evaluate(() => document.querySelector('#chat-options').matches(':popover-open'));

for (const l of ['zh-CN', 'en']) for (const v of ['light', 'dark']) {
  const u = await begin(), { page } = u, w = WORDS[l];
  await u.lang(l);
  await page.evaluate(async (v) => { (await import('/js/store.js')).S.settings.theme = v; }, v);
  await u.theme(v);
  const shot = async (name) => { await page.waitForTimeout(350); await page.screenshot({ path: `${out}/options-${name}-${l}-${v}.png` }); };
  await u.seed(w, { settings: { params: {} } });
  await page.click('#chat-settings');
  await shot('1-empty');
  await page.keyboard.press('Escape');
  await u.seed(w, { settings: { system_prompt: w.prompt, params: { temperature: 0.3, top_k: 40, max_tokens: 2000, thinking: false } } });
  await shot('2-mark');
  await page.click('.chat-prompted');
  await shot('3-filled');
  await page.fill('#chat-option-top_p', 'x');
  await page.keyboard.press('Tab');
  await shot('3b-no-number');
  await page.fill('#chat-option-top_p', '0.9');
  await page.keyboard.press('Tab');
  await page.waitForFunction(() => document.querySelector('#chat-options-said').textContent);
  await shot('4-saved');
  await page.evaluate(() => { window.fake.fail.chats_set_settings = 'chat_store_disk_full'; });
  await page.fill('#chat-option-temperature', '1');
  await page.keyboard.press('Tab');
  await page.waitForSelector('#chat-options [role="alert"]');
  await shot('5-not-saved');
  await page.keyboard.press('Escape');
  await shot('6-not-saved-closed');
  await page.click('#chat-why [data-action="chat-options-retry"]');
  await u.seed(w, { target: cloud, settings: { system_prompt: w.prompt, params: {} } });
  await page.click('#chat-settings');
  await shot('7-cloud');
  await page.keyboard.press('Escape');
  await page.fill('#chat-in', w.ask);
  await page.click('#chat-send');
  await page.waitForFunction(() => window.fake.running.size);
  await page.evaluate(() => { const [id] = window.fake.running.keys(); window.fake.end(id, 'failed', { error: { code: 'chat_service_refused', params: { host: 'api.example.com', status: 400, said: "Unsupported parameter: 'min_p' is not supported with this model." } } }); });
  await page.waitForSelector('#chat-part-notes [data-action="chat-options"]');
  await shot('8-refused');
  await page.setViewportSize({ width: 400, height: 760 });
  await u.seed(w, { settings: { system_prompt: w.prompt, params: { temperature: 0.3 } } });
  await page.click('#chat-settings');
  await shot('9-narrow');
  const fits = await page.evaluate(() => { const r = document.querySelector('#chat-options').getBoundingClientRect(); return r.left >= 0 && r.right <= innerWidth && r.top >= 0 && r.bottom <= innerHeight && document.documentElement.scrollWidth <= innerWidth; });
  assert(fits, 'the panel is inside a narrow window');
  u.done();
  await u.browser.close();
}

/* ---------- the keyboard, and leaving the panel ---------- */
const u = await begin(), { page } = u, id = await u.seed(WORDS.en, { settings: { params: {} } });
const at = () => page.evaluate(() => { const e = document.activeElement; return e.id || e.dataset.option || e.dataset.action || e.tagName; });
await page.focus('#chat-settings');
await page.keyboard.press('Enter');
assert(await isOpen(page));
const stops = [];
for (let i = 0; i < 10; i++) { await page.keyboard.press('Tab'); stops.push(await at()); }
assert.deepEqual(stops, ['chat-options-close', 'chat-option-assistant', 'chat-option-system_prompt', 'chat-option-temperature', 'chat-option-top_p', 'chat-option-top_k', 'chat-option-min_p', 'chat-option-max_tokens', 'thinking', 'goto'], 'every field is a stop, in the order it is read');
await page.keyboard.press('Shift+Tab');
await page.keyboard.press('ArrowRight');
await page.waitForFunction((id) => window.fake.conversations.get(id).settings.params.thinking === true, id);
assert.equal(await at(), 'thinking', 'the choice keeps the focus');
// what is typed when Escape closes the panel is saved, and the focus goes back
await page.focus('#chat-option-system_prompt');
await page.keyboard.type('Keep this.');
await page.keyboard.press('Escape');
await page.waitForFunction((id) => window.fake.conversations.get(id).settings.system_prompt === 'Keep this.', id);
assert.equal(await isOpen(page), false);
assert.equal(await at(), 'chat-settings');
// and so is what is typed when one presses elsewhere: there it is Send, which waits for it
await page.fill('#chat-in', 'next');
await page.click('#chat-settings');
await page.fill('#chat-option-temperature', '0.5');
await page.click('#chat-in');
await page.keyboard.press('Enter');
await page.waitForFunction(() => window.fake.calls.some(([c]) => c === 'chats_send'));
const calls = await page.evaluate(() => window.fake.calls.map(([c]) => c));
assert(calls.lastIndexOf('chats_set_settings') < calls.indexOf('chats_send'), 'saved first, sent after it');
assert.deepEqual((await u.settings(id)).params, { thinking: true, temperature: 0.5 });
// a prompt that is being typed is not taken away by a reply that comes meanwhile
await page.click('#chat-settings');
await page.focus('#chat-option-system_prompt');
await page.keyboard.press('Control+End');
await page.keyboard.type(' And this');
await page.evaluate((id) => { window.fake.delta(id, 'words'); window.fake.end(id); }, id);
await page.waitForTimeout(300);
assert.equal(await page.inputValue('#chat-option-system_prompt'), 'Keep this. And this');
assert.equal(await at(), 'chat-option-system_prompt');
u.done();
await u.browser.close();
console.log(`ok: screenshots in ${out}`);
