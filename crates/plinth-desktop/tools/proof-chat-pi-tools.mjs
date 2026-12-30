// Pi Agent read-only tools in a real browser (Edge/WebView2): screenshots in Chinese and English of the Pi panel with
// the tools switch and loaded project-instruction paths, a completed read card, and the existing confirmation dialog
// for an outside read with its full input and truthful wording.
//   node tools/proof-chat-pi-tools.mjs <output directory> [browser channel, default msedge]
// The rules are in tools/test-chat-pi-tools.mjs; how the page is served: ui-in-edge.mjs.
import assert from 'node:assert/strict';
import { mkdirSync } from 'node:fs';
import { resolve } from 'node:path';
import { openUi } from './ui-in-edge.mjs';

const out = resolve(process.argv[2] || 'screenshots/chat-pi-tools');
mkdirSync(out, { recursive: true });
const channel = process.argv[3] || 'msedge';

const WORDS = {
  en: {
    title: 'Review the budget files',
    ask: 'What is in the project notes?',
    answer: 'Start with the notes in the working folder.',
    prompt: 'Read the budget spreadsheet outside the folder.',
    ws: 'C:\\Synthetic\\Project Folder',
    outside: 'C:\\Synthetic\\Shared\\budget-2026.csv',
    result: 'Meeting notes: one item for the spring release.',
  },
  'zh-CN': {
    title: '查看预算文件',
    ask: '项目说明里有什么？',
    answer: '先看工作目录里的说明文件。',
    prompt: '读取工作目录外的预算表。',
    ws: 'C:\\Synthetic\\Project Folder',
    outside: 'C:\\Synthetic\\Shared\\budget-2026.csv',
    result: '会议记录：春季发布有一项待办。',
  },
};

const shots = [];
for (const l of ['zh-CN', 'en']) {
  const w = WORDS[l];
  const u = await openUi({ channel });
  const { page } = u;
  await u.lang(l);
  await u.theme('light');
  await page.evaluate(async (word) => {
    window.fake.piInstalled = true;
    const chats = await import('/js/screens/chat/chats.js');
    const target = { kind: 'local', model: instanceFixture.library_id, instance_alias: instanceFixture.alias };
    const doneCall = {
      seq: 0, round: 0, at: 0, call_id: 'call_notes_1', server: 'file', tool: 'read', function_name: 'read',
      arguments: JSON.stringify({ path: 'notes.md' }), status: 'done', result: word.result, is_error: false, ms: 4,
    };
    const c = window.fake.seed({
      title: word.title,
      target,
      settings: { mode: 'pi', params: {}, workspace: word.ws },
      turns: [[word.ask, word.answer, { tools: [doneCall] }]],
    });
    window.fake.conversations.get(c.id).piContextFiles = [`${word.ws}\\AGENTS.md`, `${word.ws}\\CLAUDE.md`];
    await chats.open(c.id);
  }, w);
  await page.waitForSelector('#chat-part-pi .chat-pi-installed');
  await page.waitForSelector('.chat-tool');
  assert.match(await page.textContent('#chat-part-pi'), l === 'en' ? /Pi tools/i : /Pi 工具/);
  assert.match(await page.textContent('#chat-part-pi .chat-pi-context'), /AGENTS\.md/);
  assert.match(await page.textContent('#chat-part-pi .chat-pi-context'), /CLAUDE\.md/);
  await u.frame();
  await page.waitForTimeout(250);
  let path = resolve(out, `chat-pi-tools-panel-${l}.png`);
  await page.screenshot({ path });
  shots.push(path);

  // Start a second turn and make Pi ask about an outside read: the existing confirm dialog shows the full input.
  await page.fill('#chat-in', w.prompt);
  await page.evaluate(() => document.querySelector('#chat-in').dispatchEvent(new Event('input', { bubbles: true })));
  await page.click('#chat-send');
  await page.waitForFunction(() => window.fake.running.size > 0);
  await page.evaluate((word) => {
    const id = [...window.fake.running.keys()][0];
    window.fake.delta(id, '');
    window.fake.addTool(id, {
      server: 'file', tool: 'read', function_name: 'read',
      arguments: JSON.stringify({ path: word.outside }),
    });
  }, w);
  await page.waitForSelector('#dlg-chat-tool #chat-tool-allow');
  const dialogText = await page.textContent('#dlg-chat-tool');
  assert.ok(dialogText.includes('budget-2026.csv'), 'the confirm dialog carries the full path');
  assert.match(dialogText, l === 'en' ? /only decides whether this one call runs/i : /只决定这一次调用是否执行/);
  assert.doesNotMatch(dialogText, /沙箱|安全隔离|sandbox/i);
  await u.frame();
  await page.waitForTimeout(250);
  path = resolve(out, `chat-pi-tools-confirm-${l}.png`);
  await page.screenshot({ path });
  shots.push(path);

  u.done();
  await u.browser.close();
}
console.log(`ok: ${shots.length} screenshots in ${out}`);
