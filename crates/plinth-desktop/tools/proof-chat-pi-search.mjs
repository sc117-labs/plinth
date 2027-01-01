// Pi Agent web search in a real browser (Edge/WebView2): Chinese and English screenshots of the shared Tools menu
// and destination line in Pi mode, the confirmation dialog with the full query, search service host and remember
// option, and the completed search card with its formatted result. The rules are in tools/test-chat-pi-search.mjs;
// how the page is served: ui-in-edge.mjs.
//   node tools/proof-chat-pi-search.mjs <output directory> [browser channel, default msedge]
import assert from 'node:assert/strict';
import { mkdirSync } from 'node:fs';
import { resolve } from 'node:path';
import { openUi } from './ui-in-edge.mjs';

const out = resolve(process.argv[2] || 'screenshots/chat-pi-search');
mkdirSync(out, { recursive: true });
const channel = process.argv[3] || 'msedge';
const KEY = 'BSA-mock-search-key-000000000001';

const WORDS = {
  en: {
    title: 'Pi Agent web search',
    ask: 'What changed in the X100 firmware?',
    answer: 'Let me check the latest release notes.',
    prompt: 'Search the web for the latest X100 firmware fixes.',
    query: 'Fujifilm X100 latest firmware fixes',
    result: '1. X100 firmware notes\n   https://example.com/x100-firmware\n   Better autofocus and burst fixes\n2. Hands-on with the new firmware\n   https://example.org/x100-fw\n   Faster bursts',
    ws: 'C:\\Synthetic\\Project Folder',
  },
  'zh-CN': {
    title: 'Pi Agent 联网搜索',
    ask: 'X100 最新固件改了什么？',
    answer: '我先查一下最新的更新说明。',
    prompt: '联网查一下 X100 最新固件修复了哪些问题。',
    query: '富士 X100 最新固件 修复',
    result: '1. X100 固件更新说明\n   https://example.com/x100-firmware\n   改善自动对焦和连拍\n2. 新版固件实测\n   https://example.org/x100-fw\n   连拍速度更快',
    ws: 'C:\\Synthetic\\Project Folder',
  },
};

const shots = [];
for (const l of ['zh-CN', 'en']) {
  const w = WORDS[l];
  const u = await openUi({ channel, viewport: { width: 1280, height: 1180 } });
  const { page } = u;
  await u.lang(l);
  await u.theme('light');
  await page.evaluate(async (word) => {
    window.fake.piInstalled = true;
    window.fake.search = { provider: 'brave', key: 'BSA-mock-search-key-000000000001' };
    const chats = await import('/js/screens/chat/chats.js');
    const tools = await import('/js/screens/chat/tools.js');
    Object.assign(tools.lib, { loaded: false, loading: null, error: null, search: { configured: false, provider: 'auto', host: 'www.bing.com', has_key: false, keys: {}, providers: [] }, mcp: [] });
    const target = { kind: 'local', model: instanceFixture.library_id, instance_alias: instanceFixture.alias };
    const c = window.fake.seed({
      title: word.title,
      target,
      settings: { mode: 'pi', params: {}, workspace: word.ws },
      tools: { search: true, mcp: [] },
      turns: [[word.ask, word.answer]],
    });
    await chats.open(c.id);
    await tools.ensure();
  }, w);
  await page.waitForSelector('#chat-part-pi .chat-pi-installed');
  await page.waitForSelector('#chat-part-tools #chat-tools-button');
  await page.waitForFunction(() => document.querySelector('#chat-part-dest .chat-dest-search'));
  assert.match(await page.textContent('#chat-part-dest'), /api\.search\.brave\.com/);
  assert.match(await page.textContent('#chat-part-dest'), l === 'en' ? /Web search/ : /联网搜索/);

  await page.click('#chat-tools-button');
  await page.waitForFunction(() => document.querySelector('#chat-tools #chat-tools-search'));
  const menuText = await page.locator('#chat-tools').innerText();
  assert.match(menuText, /api\.search\.brave\.com/);
  assert.match(menuText, l === 'en' ? /Brave Search/ : /Brave Search/);
  assert.ok(await page.evaluate(() => document.querySelector('#chat-tools-search').checked), 'search is on in the menu');
  await u.frame();
  await page.waitForTimeout(250);
  let path = resolve(out, `chat-pi-search-menu-${l}.png`);
  await page.screenshot({ path });
  shots.push(path);
  await page.keyboard.press('Escape');

  // A Pi search call waiting for confirmation: full query, host and remember option.
  await page.fill('#chat-in', w.prompt);
  await page.evaluate(() => document.querySelector('#chat-in').dispatchEvent(new Event('input', { bubbles: true })));
  await page.click('#chat-send');
  await page.waitForFunction(() => window.fake.running.size > 0);
  await page.evaluate((word) => {
    const id = [...window.fake.running.keys()][0];
    window.fake.delta(id, '');
    window.fake.addTool(id, {
      server: 'search', tool: 'web_search', function_name: 'web_search',
      arguments: JSON.stringify({ query: word.query }),
    });
  }, w);
  await page.waitForSelector('#dlg-chat-tool #chat-tool-allow');
  const dialogText = await page.textContent('#dlg-chat-tool');
  assert.ok(dialogText.includes(w.query), 'the dialog shows the full query');
  assert.match(dialogText, /api\.search\.brave\.com/);
  assert.ok(await page.evaluate(() => !!document.querySelector('#chat-tool-remember')), 'remember is offered');
  assert.ok(!(await page.evaluate(() => document.querySelector('#dlg-chat-tool').innerHTML.includes('BSA-'))), 'no key in dialog');
  await u.frame();
  await page.waitForTimeout(250);
  path = resolve(out, `chat-pi-search-confirm-${l}.png`);
  await page.screenshot({ path });
  shots.push(path);

  // Allow once and show the completed search card with its formatted result and link.
  await page.click('#chat-tool-allow');
  await page.waitForFunction(() => !document.querySelector('#dlg-chat-tool')?.open);
  await page.evaluate((word) => {
    const id = [...window.fake.running.keys()][0];
    window.fake.stepTool(id, 0, { status: 'done', result: word.result, is_error: false, ms: 84 });
    window.fake.end(id, 'done');
  }, w);
  await page.waitForFunction(() => !window.fake.running.size && document.querySelectorAll('.chat-tool').length > 0);
  await page.evaluate(() => {
    const card = document.querySelector('#chat-list .chat-tool');
    card?.scrollIntoView({ block: 'center' });
    card?.querySelector('[data-action="chat-tool-toggle"]')?.click();
  });
  await page.waitForSelector('#chat-list .chat-tool .chat-tool-result');
  const cardText = await page.textContent('#chat-list .chat-tool');
  assert.ok(cardText.includes(w.result.split('\n')[0]), 'the formatted result is on the card');
  assert.ok(await page.evaluate(() => !!document.querySelector('#chat-list .chat-tool [data-action="chat-link"]')), 'source links stay clickable');
  await page.evaluate(() => document.querySelector('#chat-list .chat-tool-result')?.scrollIntoView({ block: 'center' }));
  await u.frame();
  await page.waitForTimeout(250);
  path = resolve(out, `chat-pi-search-card-${l}.png`);
  await page.screenshot({ path });
  shots.push(path);

  u.done();
  await u.browser.close();
}
console.log(`ok: ${shots.length} screenshots in ${out}`);
