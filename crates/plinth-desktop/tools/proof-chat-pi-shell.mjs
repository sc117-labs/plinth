// Pi Agent commands in a real browser (Edge/WebView2): Chinese and English screenshots of the command confirmation
// dialog (full command, working folder, timeout, no remember option, honest not-a-sandbox wording), a completed command
// card with command/exit code/output and the undo caveat, and timeout/stopped card states.
//   node tools/proof-chat-pi-shell.mjs <output directory> [browser channel, default msedge]
// The rules are in tools/test-chat-pi-shell.mjs; how the page is served: ui-in-edge.mjs.
import assert from 'node:assert/strict';
import { mkdirSync } from 'node:fs';
import { resolve } from 'node:path';
import { openUi } from './ui-in-edge.mjs';

const out = resolve(process.argv[2] || 'screenshots/chat-pi-shell');
mkdirSync(out, { recursive: true });
const channel = process.argv[3] || 'msedge';
const SHELL = process.platform === 'win32' ? 'powershell' : 'bash';

const WORDS = {
  en: {
    title: 'Run the project check',
    ask: 'Run the checks and tell me the exit code.',
    answer: 'The command printed the synthetic result and exited with code 0.',
    prompt: 'Run the command in the working folder.',
    ws: 'C:\\Synthetic\\Project Folder',
    command: 'Write-Output "Checking synthetic files"\nWrite-Output "synthetic result: OK"',
    timeout: 90,
    result: 'Checking synthetic files\nsynthetic result: OK\n\n[exit code: 0]',
    timeoutResult: 'still running...\n\n[Command timed out after 1 seconds; the process tree was killed.]',
    stoppedResult: 'started\n\n[Command stopped; the process tree was killed.]',
  },
  'zh-CN': {
    title: '运行项目检查',
    ask: '跑一下检查，告诉我退出码。',
    answer: '命令输出了合成结果，退出码是 0。',
    prompt: '在工作目录里运行这条命令。',
    ws: 'C:\\Synthetic\\Project Folder',
    command: 'Write-Output "正在检查合成文件"\nWrite-Output "合成结果：正常"',
    timeout: 90,
    result: '正在检查合成文件\n合成结果：正常\n\n[exit code: 0]',
    timeoutResult: 'still running...\n\n[Command timed out after 1 seconds; the process tree was killed.]',
    stoppedResult: 'started\n\n[Command stopped; the process tree was killed.]',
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
  assert.match(await page.textContent('#chat-part-pi'), l === 'en' ? /Commands.*ask every time/i : /命令.*每次都先确认/);
  await page.fill('#chat-in', w.prompt);
  await page.evaluate(() => document.querySelector('#chat-in').dispatchEvent(new Event('input', { bubbles: true })));
  await page.click('#chat-send');
  await page.waitForFunction(() => window.fake.running.size > 0);
  await page.evaluate(({ word, shell }) => {
    const id = [...window.fake.running.keys()][0];
    window.fake.delta(id, '');
    window.fake.addTool(id, {
      server: 'shell', tool: shell, function_name: shell,
      arguments: JSON.stringify({ command: word.command, timeout: word.timeout }),
      shell: { shell, command: word.command, cwd: word.ws, timeout_secs: word.timeout, started: false },
    });
  }, { word: w, shell: SHELL });
  await page.waitForSelector('#dlg-chat-tool #chat-tool-allow');
  const dialogText = await page.textContent('#dlg-chat-tool');
  assert.ok(dialogText.includes('synthetic result') || dialogText.includes('合成结果'), 'full command shown');
  assert.match(dialogText, l === 'en' ? /Not a sandbox/i : /这不是沙箱/);
  assert.equal(await page.$('#chat-tool-remember'), null, 'no remember option');
  await u.frame();
  await page.waitForTimeout(250);
  let path = resolve(out, `chat-pi-shell-confirm-${l}.png`);
  await page.screenshot({ path });
  shots.push(path);

  // Finished command card plus timed-out and stopped cards, expanded to show command, exit code and output.
  const u2 = await openUi({ channel, viewport: { width: 1280, height: 1400 } });
  const p2 = u2.page;
  await u2.lang(l);
  await u2.theme('light');
  await p2.evaluate(async ({ word, shell }) => {
    window.fake.piInstalled = true;
    const chats = await import('/js/screens/chat/chats.js');
    const target = { kind: 'local', model: instanceFixture.library_id, instance_alias: instanceFixture.alias };
    const doneCall = {
      seq: 0, round: 0, at: 0, call_id: 'call_shell_done', server: 'shell', tool: shell, function_name: shell,
      arguments: JSON.stringify({ command: word.command, timeout: word.timeout }),
      status: 'done', result: word.result, is_error: false, ms: 12,
      shell: { shell, command: word.command, cwd: word.ws, timeout_secs: word.timeout, started: true, exit_code: 0, timed_out: false, stopped: false, truncated: false },
    };
    const timeoutCall = {
      seq: 1, round: 0, at: 0, call_id: 'call_shell_timeout', server: 'shell', tool: shell, function_name: shell,
      arguments: JSON.stringify({ command: 'Start-Sleep -Seconds 60', timeout: 1 }),
      status: 'failed', result: word.timeoutResult, is_error: true, ms: 1002,
      shell: { shell, command: 'Start-Sleep -Seconds 60', cwd: word.ws, timeout_secs: 1, started: true, exit_code: null, timed_out: true, stopped: false, truncated: false },
    };
    const stoppedCall = {
      seq: 2, round: 0, at: 0, call_id: 'call_shell_stopped', server: 'shell', tool: shell, function_name: shell,
      arguments: JSON.stringify({ command: 'Start-Sleep -Seconds 60', timeout: 120 }),
      status: 'stopped', result: null, is_error: false, ms: null,
      shell: { shell, command: 'Start-Sleep -Seconds 60', cwd: word.ws, timeout_secs: 120, started: true, exit_code: null, timed_out: false, stopped: true, truncated: false },
    };
    const c = window.fake.seed({
      title: word.title,
      target,
      settings: { mode: 'pi', params: {}, workspace: word.ws },
      turns: [[word.ask, word.answer, { tools: [doneCall, timeoutCall, stoppedCall] }]],
    });
    await chats.open(c.id);
  }, { word: w, shell: SHELL });
  await p2.waitForSelector('.chat-tool');
  for (const btn of await p2.$$('.chat-tool [data-action="chat-tool-toggle"]')) await btn.click();
  await p2.waitForSelector('.chat-tool-result');
  assert.match(await p2.textContent('.chat-tool[data-seq="0"]'), l === 'en' ? /Exit code: 0/i : /退出码：0/);
  assert.match(await p2.textContent('.chat-tool[data-seq="1"]'), l === 'en' ? /Timed out/i : /超时/);
  assert.match(await p2.textContent('.chat-tool[data-seq="2"]'), l === 'en' ? /Stopped/i : /已停止/);
  assert.match(await p2.textContent('.chat-tool[data-seq="0"]'), l === 'en' ? /not tracked and cannot be undone/i : /不跟踪，撤不回/);
  await p2.evaluate(() => document.querySelector('.chat-tool[data-seq="0"]')?.scrollIntoView({ block: 'start' }));
  await u2.frame();
  await p2.waitForTimeout(250);
  path = resolve(out, `chat-pi-shell-cards-${l}.png`);
  await p2.screenshot({ path });
  shots.push(path);

  u.done();
  await u.browser.close();
  u2.done();
  await u2.browser.close();
}
console.log(`ok: ${shots.length} screenshots in ${out}`);
