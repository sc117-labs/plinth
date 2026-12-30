// Pi Agent full access (YOLO) in a real browser (Edge/WebView2): Chinese and English screenshots of the first-use
// warning dialog and of the persistent full-access badge near the composer with the three-level permission panel.
//   node tools/proof-chat-pi-full.mjs <output directory> [browser channel, default msedge]
// The rules are in tools/test-chat-pi-full.mjs; how the page is served: ui-in-edge.mjs.
import assert from 'node:assert/strict';
import { mkdirSync } from 'node:fs';
import { resolve } from 'node:path';
import { openUi } from './ui-in-edge.mjs';

const out = resolve(process.argv[2] || 'screenshots/chat-pi-full');
mkdirSync(out, { recursive: true });
const channel = process.argv[3] || 'msedge';

const WORDS = {
  en: {
    title: 'Full access check',
    ask: 'Run the project checks without asking each time.',
    answer: 'Full access is on for this conversation.',
    ws: 'C:\\Synthetic\\Project Folder',
  },
  'zh-CN': {
    title: '完全访问检查',
    ask: '不用每次都确认，直接运行项目检查。',
    answer: '这个对话已开启完全访问。',
    ws: 'C:\\Synthetic\\Project Folder',
  },
};

const shots = [];
for (const l of ['zh-CN', 'en']) {
  const w = WORDS[l];
  const u = await openUi({ channel, viewport: { width: 1280, height: 1100 } });
  const { page } = u;
  await u.lang(l);
  await u.theme('light');
  await page.evaluate(async (word) => {
    window.fake.piInstalled = true;
    const chats = await import('/js/screens/chat/chats.js');
    const target = { kind: 'local', model: instanceFixture.library_id, instance_alias: instanceFixture.alias };
    const c = window.fake.seed({
      title: word.title,
      target,
      settings: { mode: 'pi', params: {}, workspace: word.ws },
      turns: [[word.ask, word.answer]],
    });
    await chats.open(c.id);
  }, w);
  await page.waitForSelector('#chat-part-pi .chat-pi-installed');
  await page.locator('#chat-part-pi [data-pi-permission="full"]').check({ force: true });
  await page.waitForSelector('#dlg-pi-full #pi-full-confirm');
  const text = await page.textContent('#dlg-pi-full');
  assert.match(text, l === 'en' ? /Modify or delete any file/i : /修改或删除/);
  assert.match(text, l === 'en' ? /Run any command/i : /运行任何命令/);
  assert.match(text, l === 'en' ? /not a sandbox/i : /这不是沙箱/);
  assert.match(text, l === 'en' ? /cannot be undone/i : /撤不回/);
  assert.match(text, l === 'en' ? /Text in the repository/i : /仓库里的文字/);
  assert.equal(await page.isChecked('#pi-full-default-check'), false, 'the opt-in starts unchecked');
  await u.frame();
  await page.waitForTimeout(250);
  let path = resolve(out, `chat-pi-full-dialog-${l}.png`);
  await page.screenshot({ path });
  shots.push(path);

  await page.check('#pi-full-default-check');
  await page.click('#pi-full-confirm');
  await page.waitForSelector('#chat-part-dest .chat-full-badge');
  assert.equal(await page.locator('#chat-part-pi [data-pi-permission="full"]').isChecked(), true);
  assert.equal(await page.isChecked('#chat-part-pi #chat-pi-full-default'), true);
  await page.evaluate(() => document.querySelector('#chat-part-dest .chat-full-badge')?.scrollIntoView({ block: 'nearest' }));
  await u.frame();
  await page.waitForTimeout(250);
  path = resolve(out, `chat-pi-full-badge-${l}.png`);
  await page.screenshot({ path });
  shots.push(path);
  u.done();
  await u.browser.close();
}
console.log(`ok: ${shots.length} screenshots in ${out}`);
