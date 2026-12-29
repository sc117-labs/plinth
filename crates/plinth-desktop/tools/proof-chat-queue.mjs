// Queueing while a reply is written, and Esc to stop, in a real browser: the screenshots and the keyboard on the real page.
//   node tools/proof-chat-queue.mjs <output directory> [--shots] [browser channel, default msedge]
// The rules are in tools/test-chat-queue.mjs; how the page is served: ui-in-edge.mjs.
import assert from 'node:assert/strict';
import { mkdirSync } from 'node:fs';
import { resolve } from 'node:path';
import { openUi } from './ui-in-edge.mjs';

const args = process.argv.slice(2).filter((a) => a !== '--shots');
const out = resolve(args[0] || 'tmp/chat-queue');
mkdirSync(out, { recursive: true });
const channel = args[1] || 'msedge';

const WORDS = {
  en: {
    title: 'Plan a weekend hike',
    ask: 'Suggest a short hike near the city.',
    answer: 'Try the ridge trail: **6 km**, two hours, and a view from the top.',
    prompt: 'Add a list of what to pack.',
    partial: 'Packing for a day hike: water, a light jacket, snacks, and a map.',
    queued1: 'Make it shorter, please.',
    queued2: 'Keep the list under ten items.',
    file: 'water 2 L\njacket\nsnacks\nmap\n',
    later: 'Also mention the weather.',
  },
  'zh-CN': {
    title: '周末徒步计划',
    ask: '推荐一条城市附近的短途徒步路线。',
    answer: '可以走山脊步道：**6 公里**，大约两小时，山顶视野很好。',
    prompt: '再加一份要带的东西。',
    partial: '一日徒步要带：水、薄外套、零食和地图。',
    queued1: '再简短一点。',
    queued2: '清单控制在十项以内。',
    file: '水 2 升\n外套\n零食\n地图\n',
    later: '顺便说下天气。',
  },
};

/** Seeds a conversation and opens it in the page. */
async function openSeed(page, w) {
  const id = await page.evaluate((word) => {
    const target = { kind: 'local', model: instanceFixture.library_id, instance_alias: instanceFixture.alias };
    const c = fake.seed({
      title: word.title, target, updated_at: Date.now(),
      turns: [[word.ask, word.answer, { usage: { decode_tps: 51.2, completion_tokens: 128, tok_s: 48.3 } }]],
    });
    return c.id;
  }, w);
  await page.evaluate(async (cid) => {
    const chats = await import('/js/screens/chat/chats.js');
    await chats.open(cid);
  }, id);
  return id;
}

async function startReplyWithQueue(page, w, withFile = true) {
  await page.fill('#chat-in', w.prompt);
  await page.press('#chat-in', 'Enter');
  await page.waitForFunction(() => fake.running.size === 1);
  await page.evaluate((text) => { const [cid] = fake.running.keys(); fake.delta(cid, text); }, w.partial);
  await page.fill('#chat-in', w.queued1);
  await page.press('#chat-in', 'Enter');
  await page.waitForSelector('.chat-queue-item');
  if (withFile) {
    await page.setInputFiles('#chat-file', { name: 'notes.txt', mimeType: 'text/plain', buffer: Buffer.from(w.file) });
    await page.waitForFunction(() => window.__plinth.S.chat.attachments.length === 1);
  }
  await page.fill('#chat-in', w.queued2);
  await page.press('#chat-in', 'Enter');
  await page.waitForFunction(() => document.querySelectorAll('.chat-queue-item').length === 2);
}

/* ---------- screenshots ---------- */
for (const l of ['zh-CN', 'en']) {
  const w = WORDS[l];
  const u = await openUi({ channel });
  const { page } = u;
  await u.lang(l);
  await u.theme('light');
  await openSeed(page, w);
  await u.frame();
  await startReplyWithQueue(page, w);
  await page.waitForTimeout(350);
  await page.screenshot({ path: resolve(out, `chat-queue-${l}.png`) });
  u.done();
  await u.browser.close();
}
if (process.argv.includes('--shots')) { console.log(`ok: screenshots in ${out}`); process.exit(0); }

/* ---------- keyboard on the real page ---------- */
const u = await openUi({ channel });
const { page, frame } = u;
await u.lang('en');
const w = WORDS.en;
await openSeed(page, w);
await frame();
await startReplyWithQueue(page, w);
const visible = () => page.evaluate(() => ({
  hint: document.querySelector('.chat-queue-hint')?.textContent || '',
  items: [...document.querySelectorAll('.chat-queue-summary')].map((n) => n.textContent),
  counts: [...document.querySelectorAll('.chat-queue-item .t-meta')].map((n) => n.textContent),
  input: document.querySelector('#chat-in').value,
  send: document.querySelector('#chat-send')?.dataset.action,
  busy: window.__plinth.S.chat.busy,
}));
let state = await visible();
assert.deepEqual(state.items, [w.queued1, w.queued2]);
assert.deepEqual(state.counts, ['1 attachment']);
assert.equal(state.hint, 'Enter queues, Esc stops');
assert.equal(state.input, '');
assert.equal(state.send, 'chat-stop');

// Withdraw the first entry with its button.
await page.click('.chat-queue-item [data-action="chat-queue-remove"] >> nth=0');
state = await visible();
assert.deepEqual(state.items, [w.queued2]);
assert.deepEqual(state.counts, ['1 attachment']);

// The next reply ends normally: the remaining queued entry sends by itself.
await page.evaluate(() => { const [cid] = fake.running.keys(); fake.end(cid, 'done'); });
await page.waitForFunction(() => fake.calls.filter(([c]) => c === 'chats_send').length === 2);
state = await visible();
assert.deepEqual(state.items, []);
assert.equal(state.busy, true);

// A popover menu gets Esc first: the reply keeps running and the menu closes.
await page.click('#chat-model');
await page.waitForFunction(() => document.querySelector('#chat-models').matches(':popover-open'));
await page.keyboard.press('Escape');
await page.waitForFunction(() => !document.querySelector('#chat-models').matches(':popover-open'));
state = await visible();
assert.equal(state.busy, true);
assert.equal(await page.evaluate(() => fake.calls.filter(([c]) => c === 'chat_cancel').length), 0);

// Queue another one while this reply runs, type a draft, then Esc stops and restores both in order.
await page.fill('#chat-in', w.queued1);
await page.press('#chat-in', 'Enter');
await page.waitForSelector('.chat-queue-item');
await page.fill('#chat-in', w.later);
await page.press('#chat-in', 'Escape');
await page.waitForFunction(() => fake.calls.filter(([c]) => c === 'chat_cancel').length === 1);
await page.waitForFunction(() => document.querySelector('#chat-in').value === document.querySelector('#chat-in').value && !document.querySelector('.chat-queue-item'));
state = await visible();
assert.equal(state.busy, false);
assert.equal(state.input, `${w.queued1}\n\n${w.later}`);
assert.equal(state.send, 'chat-send');
assert.deepEqual(state.items, []);

// In the tool confirmation dialog Esc rejects the call, it does not stop the reply behind it.
await page.evaluate(async () => {
  fake.search = { provider: 'brave', key: 'BSA-made-up-key-0123456789' };
  const { S } = window.__plinth, chats = await import('/js/screens/chat/chats.js');
  const target = { kind: 'local', model: instanceFixture.library_id, instance_alias: instanceFixture.alias };
  const c = fake.seed({ title: 'Tool check', target, turns: [['q', 'a']], tools: { search: true, mcp: [] } });
  await chats.open(c.id);
  await chats.load(S.chat);
});
await frame();
await page.fill('#chat-in', 'search this');
await page.press('#chat-in', 'Enter');
await page.waitForFunction(() => fake.running.size === 1);
const cid = await page.evaluate(() => window.__plinth.S.chat.cid);
await page.evaluate((id) => {
  fake.delta(id, '');
  fake.addTool(id, { arguments: '{"query":"test"}' });
}, cid);
await page.waitForSelector('#dlg-chat-tool[open]');
await page.keyboard.press('Escape');
await page.waitForFunction(() => fake.calls.some(([c]) => c === 'chats_tool_decide'));
await page.waitForFunction(() => !document.querySelector('#dlg-chat-tool').open);
const decision = await page.evaluate(() => fake.calls.filter(([c]) => c === 'chats_tool_decide').at(-1)[1]);
assert.equal(decision.allow, false);
assert.equal(decision.remember, false);
assert.equal(await page.evaluate(() => window.__plinth.S.chat.busy), true);
assert.equal(await page.evaluate(() => fake.calls.filter(([c]) => c === 'chat_cancel').length), 1, 'Esc in the tool dialog did not cancel the turn');
assert.equal(await page.evaluate(() => document.querySelector('#dlg-chat-tool').open), false);

u.done();
await u.browser.close();
console.log(`ok: screenshots in ${out} and the keyboard proof`);
