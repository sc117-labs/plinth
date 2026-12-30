// Pi Agent write/edit in a real browser (Edge/WebView2): screenshots in Chinese and English of the Pi panel's two
// permission levels, the confirmation dialog with full input + before/after diff + new-file marker, and a finished
// reply with its diff card and per-reply undo row.
//   node tools/proof-chat-pi-write.mjs <output directory> [browser channel, default msedge]
// The rules are in tools/test-chat-pi-write.mjs; how the page is served: ui-in-edge.mjs.
import assert from 'node:assert/strict';
import { mkdirSync } from 'node:fs';
import { resolve } from 'node:path';
import { openUi } from './ui-in-edge.mjs';

const out = resolve(process.argv[2] || 'screenshots/chat-pi-write');
mkdirSync(out, { recursive: true });
const channel = process.argv[3] || 'msedge';

const WORDS = {
  en: {
    title: 'Update release notes',
    ask: 'Update the release notes for the new version.',
    answer: 'I updated notes.md with the release items.',
    prompt: 'Write the release notes to notes.md.',
    ws: 'C:\\Synthetic\\Project Folder',
    diff: '-# Old notes\n+# Release notes\n+\n+- item one\n+- item two',
    result: 'Successfully wrote to notes.md',
  },
  'zh-CN': {
    title: '更新发布说明',
    ask: '帮我把发布说明更新到新版本。',
    answer: '已经把发布条目写入 notes.md。',
    prompt: '把发布说明写进 notes.md。',
    ws: 'C:\\Synthetic\\Project Folder',
    diff: '-# 旧说明\n+# 发布说明\n+\n+- 条目一\n+- 条目二',
    result: 'Successfully wrote to notes.md',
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
    const c = window.fake.seed({
      title: word.title,
      target,
      settings: { mode: 'pi', params: {}, workspace: word.ws },
      turns: [],
    });
    await chats.open(c.id);
  }, w);
  await page.waitForSelector('#chat-part-pi .chat-pi-installed');
  await page.waitForSelector('#chat-part-pi [data-pi-permission="ask"]');
  assert.match(await page.textContent('#chat-part-pi'), l === 'en' ? /Ask every time/i : /每次问/);
  assert.match(await page.textContent('#chat-part-pi'), l === 'en' ? /Read only/i : /只看不改/);
  await u.frame();
  await page.waitForTimeout(250);
  let path = resolve(out, `chat-pi-write-panel-${l}.png`);
  await page.screenshot({ path });
  shots.push(path);

  // Start a turn and make Pi ask to write a file: full input, diff, new-file marker and remember checkbox.
  await page.fill('#chat-in', w.prompt);
  await page.evaluate(() => document.querySelector('#chat-in').dispatchEvent(new Event('input', { bubbles: true })));
  await page.click('#chat-send');
  await page.waitForFunction(() => window.fake.running.size > 0);
  await page.evaluate((word) => {
    const id = [...window.fake.running.keys()][0];
    window.fake.delta(id, '');
    window.fake.addTool(id, {
      server: 'file', tool: 'write', function_name: 'write',
      arguments: JSON.stringify({ path: 'notes.md', content: '# Release notes\n\n- item one\n- item two\n' }),
      diff: word.diff, new_file: true, inside: true, can_remember: true,
    });
  }, w);
  await page.waitForSelector('#dlg-chat-tool #chat-tool-allow');
  const dialogText = await page.textContent('#dlg-chat-tool');
  assert.ok(dialogText.includes('notes.md'), 'the confirm dialog shows the full input');
  assert.match(dialogText, /Release notes|发布说明/);
  assert.match(dialogText, l === 'en' ? /New file/i : /新建文件/);
  assert.ok(await page.$('#dlg-chat-tool .chat-tool-diff .diff-add'), 'the dialog shows the diff');
  assert.ok(await page.$('#chat-tool-remember'), 'inside writes offer remember');
  assert.doesNotMatch(dialogText, /沙箱|安全隔离|sandbox/i);
  await u.frame();
  await page.waitForTimeout(250);
  path = resolve(out, `chat-pi-write-confirm-${l}.png`);
  await page.screenshot({ path });
  shots.push(path);

  // A finished reply with the diff card and the per-reply undo row.
  const u2 = await openUi({ channel, viewport: { width: 1280, height: 1600 } });
  const p2 = u2.page;
  await u2.lang(l);
  await u2.theme('light');
  await p2.evaluate(async (word) => {
    window.fake.piInstalled = true;
    const chats = await import('/js/screens/chat/chats.js');
    const target = { kind: 'local', model: instanceFixture.library_id, instance_alias: instanceFixture.alias };
    const doneCall = {
      seq: 0, round: 0, at: 0, call_id: 'call_write_notes', server: 'file', tool: 'write', function_name: 'write',
      arguments: JSON.stringify({ path: 'notes.md', content: '# Release notes\n\n- item one\n- item two\n' }),
      status: 'done', result: word.result, is_error: false, ms: 6,
      diff: word.diff, new_file: true, change_state: 'done', applied: true, undo_state: 'available',
    };
    const undo = {
      state: 'available', available: true,
      files: [{ path: `${word.ws}\\notes.md`, new_file: true, status: 'new' }],
      conflicts: [], evicted: [],
    };
    const c = window.fake.seed({
      title: word.title,
      target,
      settings: { mode: 'pi', params: {}, workspace: word.ws },
      turns: [[word.ask, word.answer, { tools: [doneCall], undo }]],
    });
    await chats.open(c.id);
  }, w);
  await p2.waitForSelector('.chat-tool');
  await p2.waitForSelector('.chat-undo');
  await p2.click('.chat-tool [data-action="chat-tool-toggle"]');
  await p2.waitForSelector('.chat-tool-diff');
  await p2.evaluate(() => document.querySelector('.chat-undo')?.scrollIntoView({ block: 'end' }));
  const undoText = await p2.textContent('.chat-undo');
  assert.match(undoText, l === 'en' ? /Undo this reply's file changes \(1 files\)/i : /撤销本轮文件改动（1 个文件）/);
  assert.match(undoText, l === 'en' ? /Only undoes Pi's write and edit tools/i : /仅撤销 Pi 的写和改工具/);
  await u2.frame();
  await p2.waitForTimeout(250);
  path = resolve(out, `chat-pi-write-undo-${l}.png`);
  await p2.screenshot({ path });
  shots.push(path);

  u.done();
  await u.browser.close();
  u2.done();
  await u2.browser.close();
}
console.log(`ok: ${shots.length} screenshots in ${out}`);
