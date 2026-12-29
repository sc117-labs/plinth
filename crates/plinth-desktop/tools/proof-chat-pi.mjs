// Pi Agent mode in the chat page, in a real browser (Edge/WebView2): screenshots in Chinese and English, the explicit
// component download with progress and cancel, install completion, working folder selection, and the context entry check.
//   node tools/proof-chat-pi.mjs <output directory> [browser channel, default msedge]
// The rules are in tools/test-chat-pi.mjs; how the page is served: ui-in-edge.mjs.
import assert from 'node:assert/strict';
import { mkdirSync } from 'node:fs';
import { resolve } from 'node:path';
import { openUi } from './ui-in-edge.mjs';

const out = resolve(process.argv[2] || 'tmp/chat-pi');
mkdirSync(out, { recursive: true });
const channel = process.argv[3] || 'msedge';

const WORDS = {
  en: {
    title: 'Plan a small garden',
    ask: 'What should I start with in a small balcony garden?',
    answer: 'Start with herbs: basil, mint and chives in pots with drainage.',
  },
  'zh-CN': {
    title: '小阳台花园',
    ask: '小阳台种点什么好？',
    answer: '可以先从香草开始：罗勒、薄荷和细香葱，记得花盆要透气排水。',
  },
};

/** Opens a seeded chat conversation and switches it to Pi Agent through the page's switch. */
async function openPi(page, w) {
  await page.evaluate(async (word) => {
    const chats = await import('/js/screens/chat/chats.js');
    const target = { kind: 'local', model: instanceFixture.library_id, instance_alias: instanceFixture.alias };
    const c = window.fake.seed({ title: word.title, target, turns: [[word.ask, word.answer]] });
    await chats.open(c.id);
  }, w);
  await page.waitForSelector('#chat-part-pi');
  await page.evaluate(() => {
    const radio = document.querySelector('input[data-pi-mode="pi"]');
    radio.checked = true;
    radio.dispatchEvent(new Event('change', { bubbles: true }));
  });
  await page.waitForSelector('#chat-part-pi .chat-pi-panel');
  await page.waitForFunction(() => document.querySelector('#chat-part-pi .chat-pi-install'));
}

const shots = [];
for (const l of ['zh-CN', 'en']) {
  const w = WORDS[l];
  const u = await openUi({ channel });
  const { page } = u;
  await u.lang(l);
  await u.theme('light');
  await openPi(page, w);
  await u.frame();

  // 1. Component not installed: size, download button, beta/no-tools note, working folder default.
  const text = await page.textContent('#chat-part-pi');
  assert.match(text, l === 'en' ? /62 MB/ : /62 MB/);
  assert.match(text, l === 'en' ? /Beta/i : /测试版/);
  await page.waitForTimeout(300);
  let path = resolve(out, `chat-pi-1-download-${l}.png`);
  await page.screenshot({ path });
  shots.push(path);

  // 2. Explicit download with progress and cancellation, then complete install and choose a working folder.
  await page.click('[data-action="pi-install"]');
  await page.waitForSelector('#pi-install-bar');
  const task = await page.evaluate(() => window.fake.piTask);
  await page.evaluate((taskId) => window.fake.emit('task://progress', {
    task_id: taskId, kind: 'pi', step: 'download', state: 'running', pct: 0.42,
    bytes_done: 26_083_890, bytes_total: 62_104_500, ts_ms: Date.now(),
  }), task);
  await page.waitForFunction(() => document.querySelector('#pi-install-bar')?.dataset.p === '0.420');
  assert.match(await page.textContent('#chat-part-pi'), /42%/);
  await page.click('[data-action="pi-install-cancel"]');
  await page.waitForFunction(() => window.fake.calls.some(([c, r]) => c === 'download_cancel' && r.task_id === window.fake.piTask));
  await page.evaluate((taskId) => window.fake.emit('task://progress', { task_id: taskId, kind: 'pi', step: 'download', state: 'cancelled', pct: 0.42 }), task);
  await page.waitForFunction(() => document.querySelector('#chat-part-pi [data-action="pi-install"]'));

  await page.click('[data-action="pi-install"]');
  await page.waitForFunction(() => window.fake.piTask);
  const second = await page.evaluate(() => { window.fake.piInstalled = true; return window.fake.piTask; });
  await page.evaluate((taskId) => window.fake.emit('task://progress', {
    task_id: taskId, kind: 'pi', step: 'download', state: 'done', pct: 1, status: window.fake.piStatus(), ts_ms: Date.now(),
  }), second);
  await page.waitForFunction(() => /1\.12\.0/.test(document.querySelector('#chat-part-pi .chat-pi-installed')?.textContent || ''));
  await page.evaluate(() => { window.fake.pickedFolder = 'C:\\Synthetic\\Project Folder'; });
  await page.click('[data-action="pi-workspace-pick"]');
  await page.waitForFunction(() => document.querySelector('#chat-part-pi .chat-pi-ws-path')?.textContent === 'C:\\Synthetic\\Project Folder');
  await u.frame();
  await page.waitForTimeout(300);
  path = resolve(out, `chat-pi-2-ready-${l}.png`);
  await page.screenshot({ path });
  shots.push(path);

  // 3. A model context below 8192: the reason and the button to the model's parameters.
  await page.evaluate(() => window.setModel({ ...instanceFixture, ctx: 4096 }));
  await page.waitForSelector('#chat-why');
  assert.match(await page.textContent('#chat-why'), l === 'en' ? /at least 8192 tokens/ : /至少需要 8192 个 token/);
  assert.ok(await page.$('#chat-why [data-action="goto"][data-to^="models/params/"]'));
  await page.waitForTimeout(300);
  path = resolve(out, `chat-pi-3-context-${l}.png`);
  await page.screenshot({ path });
  shots.push(path);

  u.done();
  await u.browser.close();
}
console.log(`ok: ${shots.length} screenshots in ${out}`);
