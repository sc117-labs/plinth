// The tools page on the real built app with a real CPU llama.cpp model: imports a small local model (hardlinks), starts
// it, saves a made-up search key (Brave answers 401), walks to a failed tool card, clears the service while the dialog
// waits (the call fails without being sent), then continues a stopped reply twice with tools on (llama.cpp prefill).
// Usage: PLINTH_MODEL_DIR=<folder with a .gguf> PLINTH_ENGINE_SCAN=<llama.cpp build folder> PLINTH_PROOF_DIR=<screenshots>
//        PLINTH_PLAYWRIGHT_FROM=<package.json next to node_modules> node tools/proof-chat-tools-real.mjs
import { mkdirSync, writeFileSync, rmSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { launch } from './drive.mjs';
import { armProofCredentialCleanup } from './cred-clean.mjs';
import { WORK } from './workdir.mjs';

const shots = process.env.PLINTH_PROOF_DIR || `${WORK}/tmp/chat-tools-real-shots`;
mkdirSync(shots, { recursive: true });
const base = process.env.PLINTH_REAL_DIR || `${WORK}/tmp/chat-tools-real`;
const profile = `${base}/profile`, lib = `${base}/lib`;
rmSync(profile, { recursive: true, force: true });
rmSync(lib, { recursive: true, force: true });
mkdirSync(profile, { recursive: true });
mkdirSync(lib, { recursive: true });
const model = process.env.PLINTH_MODEL_DIR || `${WORK}/tmp/chat-tools-real/model`;
const scan = process.env.PLINTH_ENGINE_SCAN || path.join(os.tmpdir(), 'llama');
const win = (p) => p.replace(/\//g, '\\');
writeFileSync(`${profile}/settings.json`, JSON.stringify({ schema: 1, library_roots: [win(lib)], active_library: win(lib), endpoints: ['https://hf-mirror.com', 'https://huggingface.co'], gateway_port: 17875, language: 'zh-CN', telemetry: false }));
writeFileSync(`${profile}/desktop-ui.json`, JSON.stringify({ theme: 'light', ui_language: 'zh-CN', onboarding: { done: true, step: 0, choices: {} } }));
const t0 = Date.now();
const say = (...a) => console.log(`[${((Date.now() - t0) / 1000).toFixed(1)}s]`, ...a);
const KEY = 'BSA-not-a-real-key-for-pr-e-000000000001';
const cleanupCredentials = armProofCredentialCleanup('Plinth/test-6e-tools', { name: 'proof-chat-tools-real' });
const app = await launch({ data: profile, port: 9333, env: { PLINTH_ENGINE_SCAN: win(scan), PLINTH_CRED_TARGET: 'Plinth/test-6e-tools' } });
const { page } = app;
const inv = (c, r) => page.evaluate(([c2, r2]) => window.__TAURI_INTERNALS__.invoke(c2, r2), [c, r]);
const click = (action, sel = '') => page.locator(`[data-action="${action}"]${sel}`).first().click();
const shot = (n) => page.screenshot({ path: `${shots}/${n}.png` });
const lastReply = () => page.evaluate(() => {
  const m = window.__plinth.S.chat.messages.at(-1);
  return m ? { id: m.id, status: m.status, done: m.done, content: m.content, tools: (m.tools || []).map((t) => ({ seq: t.seq, state: t.status, result: t.result })) } : null;
});
let checks = 0;
const ok = (cond, msg) => { if (!cond) throw new Error(msg); checks += 1; say('ok:', msg); };
let failed = null;
try {
  await page.waitForTimeout(2500);
  say('language:', await page.evaluate(() => document.documentElement.lang));
  // import the model folder (hardlinks), no download
  await page.evaluate(() => { location.hash = '#/models/find'; });
  await page.waitForSelector('#imp-path', { timeout: 30000 });
  await page.fill('#imp-path', win(model));
  await click('imp-scan');
  await page.waitForSelector('[data-action="imp-add"]', { timeout: 60000 });
  await click('imp-add');
  await page.waitForSelector('[data-action="imp-use"]', { timeout: 300000 });
  await click('imp-use');
  await page.waitForSelector('#btn-run', { timeout: 60000 });
  const plan = await inv('prepare_plan', { req: { repo: 'local/' + path.basename(model), file: null, engine: 'llama_cpp', library_root: null } });
  say('plan:', JSON.stringify({ download_gb: plan.download_gb, reuse_gb: plan.reuse_gb, ok: plan.ok, engine: plan.engine, build: plan.build }));
  if (!(plan.download_gb <= 0.01)) throw new Error('refusing to start: the plan would download ' + plan.download_gb + ' GB');
  await click('prep-run', '[data-mode="prepare_and_start"]');
  let st = null;
  for (let i = 0; i < 150; i++) {
    st = (await inv('instance_status')).instance;
    if (st.state === 'running' || st.state === 'error') break;
    await page.waitForTimeout(1000);
  }
  say('instance:', JSON.stringify({ state: st.state, name: st.name, engine: st.engine, ctx: st.ctx, error: st.error || null }));
  if (st.state !== 'running') throw new Error('the model did not start: ' + JSON.stringify(st));

  // chat: save a made-up search key, turn search on
  await page.evaluate(() => { location.hash = '#/chat'; });
  await page.waitForSelector('#chat-in', { timeout: 20000 });
  await page.waitForTimeout(500);
  await page.click('#chat-tools-button');
  await page.waitForSelector('#chat-tools #chat-tools-search');
  await page.click('#chat-tools [data-action="chat-search-settings"]');
  await page.waitForFunction(() => document.querySelector('#dlg-chat-search')?.open);
  await page.click('label[for="chat-search-brave"]');
  await page.waitForSelector('#chat-search-key');
  await page.fill('#chat-search-key', KEY);
  await page.click('[data-action="chat-search-save"]');
  await page.waitForFunction(() => !document.querySelector('#dlg-chat-search')?.open);
  await page.click('#chat-tools-button');
  await page.waitForFunction(() => document.querySelector('#chat-tools #chat-tools-search') && !document.querySelector('#chat-tools-search').disabled);
  await shot('real-01-tools-menu');
  await page.click('#chat-tools-search');
  await page.waitForFunction(() => document.querySelector('#chat-part-dest')?.innerText.includes('api.search.brave.com'));
  await page.keyboard.press('Escape');
  ok(await page.evaluate((key) => !document.body.innerHTML.includes(key), KEY), 'the saved search key is not in the page');

  // a turn where the model is asked to call web_search
  async function searchTurn(prompt) {
    await page.fill('#chat-in', prompt);
    await page.click('#chat-send');
    await page.waitForFunction(() => document.querySelector('#dlg-chat-tool')?.open || document.querySelector('#chat-send[data-action="chat-send"]'), null, { timeout: 120000 });
    if (!(await page.evaluate(() => !!document.querySelector('#dlg-chat-tool')?.open))) {
      const r = await lastReply();
      say('no tool call, reply:', JSON.stringify(r).slice(0, 300));
      return false;
    }
    return true;
  }
  let called = await searchTurn('请调用 web_search 工具搜索 "rust programming language"，然后告诉我一条事实。');
  if (!called) called = await searchTurn('你必须使用 web_search 工具。请调用它，参数是 {"query":"rust programming language"}。');
  if (!called) throw new Error('the model did not ask for web_search');
  const dlg1 = await page.evaluate(() => ({
    active: document.activeElement?.id, input: document.querySelector('#dlg-chat-tool .chat-tool-pre')?.textContent || '',
    text: document.querySelector('#dlg-chat-tool')?.innerText || '', remember: document.querySelector('#chat-tool-remember')?.checked,
  }));
  ok(dlg1.active === 'chat-tool-cancel', 'the confirmation dialog starts with the focus on Cancel');
  ok(dlg1.remember === false && dlg1.input.includes('query'), 'the whole query is shown and remember is not ticked');
  ok(/api.search.brave.com/.test(dlg1.text) && /qwen3/i.test(dlg1.text), 'the dialog names the search service and the local model');
  await shot('real-02-confirm');
  await page.click('#chat-tool-allow');
  await page.waitForSelector('#chat-list .chat-tool[data-state="failed"], #chat-list .chat-tool[data-state="done"]', { timeout: 90000 });
  const card1 = await page.evaluate(() => { const c = [...document.querySelectorAll('#chat-list .chat-tool')].at(-1); return { state: c.dataset.state, text: c.innerText }; });
  say('first search card:', JSON.stringify(card1).slice(0, 400));
  ok(card1.state === 'failed' && /401|搜索失败|Search failed/.test(card1.text), 'a made-up key ends in a failed card, not a sent success');
  await shot('real-03-failed-card');
  await page.waitForFunction(() => document.querySelector('#chat-send')?.dataset.action === 'chat-send', null, { timeout: 120000 });
  const rep1 = await page.evaluate(() => { const m = window.__plinth.S.chat.messages.at(-1); return { status: m?.status, done: m?.done, content: m?.content || '', thinking: m?.thinking || '', error: window.__plinth.S.chat.error }; });
  say('after failed tool:', JSON.stringify({ status: rep1.status, done: rep1.done, content: rep1.content.length, thinking: rep1.thinking.length, error: rep1.error }));
  ok(rep1.done === true && !rep1.error, 'the turn ends cleanly after the failed tool');
  const stats = await page.locator('.reply-block.last .reply-stats').innerText();
  say('stats:', stats.replace(/s+/g, ' '));
  ok(stats.includes('暂无统计') || ['首字延迟', '累计', '输入速度', '输出速度', '生成'].every((k) => stats.includes(k)), 'the figures line is there under a reply with a tool card');
  await shot('real-04-failed-reply');

  // clear the search service while the confirmation dialog waits: the call fails without a request
  called = await searchTurn('再用 web_search 搜索一次 "rust"');
  if (!called) called = await searchTurn('请再次调用 web_search，搜索词是 rust');
  if (!called) throw new Error('the model did not ask for web_search the second time');
  await page.evaluate(() => window.__TAURI_INTERNALS__.invoke('chats_tools_save_search', { req: { clear: true } }));
  await page.waitForTimeout(300);
  await page.click('#chat-tool-allow');
  await page.waitForFunction(() => [...document.querySelectorAll('#chat-list .chat-tool')].at(-1)?.dataset.state === 'failed', null, { timeout: 30000 });
  const card2 = await page.evaluate(() => { const c = [...document.querySelectorAll('#chat-list .chat-tool')].at(-1); return { state: c.dataset.state, text: c.innerText }; });
  say('cleared card:', JSON.stringify(card2).slice(0, 400));
  ok(card2.state === 'failed' && (card2.text.includes('换成') || card2.text.includes('清除')), 'clearing the service while the dialog waits fails the call with a reason and sends nothing');
  await shot('real-05-cleared-fail');
  await page.waitForFunction(() => document.querySelector('#chat-send')?.dataset.action === 'chat-send', null, { timeout: 120000 });
  // save a key again so the next turns carry tools (the backend reads the service at the start of each turn)
  await page.evaluate((key) => window.__TAURI_INTERNALS__.invoke('chats_tools_save_search', { req: { provider: 'brave', key } }), KEY);

  // continue a stopped reply twice with tools on: llama.cpp prefill must see a single assistant message
  await page.fill('#chat-in', '请写一首关于秋天的长诗，至少 30 行，每行一句。');
  await page.click('#chat-send');
  await page.waitForFunction(() => { const m = window.__plinth.S.chat.messages.at(-1); return m && m.content.length >= 12; }, null, { timeout: 90000 });
  await page.click('#chat-send[data-action="chat-stop"]');
  await page.waitForFunction(() => document.querySelector('#chat-send')?.dataset.action === 'chat-send', null, { timeout: 30000 });
  const p1 = await lastReply();
  say('stopped reply:', JSON.stringify({ status: p1.status, len: p1.content.length }));
  ok(p1.status === 'stopped' && p1.content.trim().length > 0, 'the first reply stops with words to continue');
  // first continue
  await page.locator('.reply-block.last .msg-foot [data-action="chats-continue"]').click({ force: true });
  await page.waitForFunction((len) => { const m = window.__plinth.S.chat.messages.at(-1); return m && m.content.length > len + 8; }, p1.content.length, { timeout: 90000 });
  await page.click('#chat-send[data-action="chat-stop"]');
  await page.waitForFunction(() => document.querySelector('#chat-send')?.dataset.action === 'chat-send', null, { timeout: 30000 });
  const p2 = await lastReply();
  say('first continue stopped:', JSON.stringify({ status: p2.status, len: p2.content.length }));
  ok(p2.status === 'stopped' && p2.content.length > p1.content.length, 'the first continue writes more words');
  // second continue: before the fix llama.cpp refused the two assistant messages at the end
  await page.locator('.reply-block.last .msg-foot [data-action="chats-continue"]').click({ force: true });
  await page.waitForFunction((len) => { const m = window.__plinth.S.chat.messages.at(-1); return m && m.content.length > len + 8; }, p2.content.length, { timeout: 90000 });
  const p3 = await lastReply();
  const err = await page.evaluate(() => ({ err: window.__plinth.S.chat.error, block: document.querySelector('#chat-card .err-block')?.innerText || '' }));
  ok(!err.err && !err.block.includes('assistant messages'), 'the second continue runs with tools on (no two-assistant refusal)');
  ok(p3.content.length > p2.content.length, 'the second continue writes more words');
  await shot('real-06-continue');
  await page.click('#chat-send[data-action="chat-stop"]');
  await page.waitForFunction(() => document.querySelector('#chat-send')?.dataset.action === 'chat-send', null, { timeout: 30000 });
  ok(true, 'real app tool round + continue passed');
} catch (e) {
  failed = e;
  say('FAILED:', e.message);
  await shot('real-failed').catch(() => {});
  say('logs:', app.logs.slice(-12).join('\n'));
}
try { await inv('chats_tools_save_search', { req: { clear: true } }); } catch { /* ignore */ }
try { await inv('instance_stop'); } catch { /* ignore */ }
await page.waitForTimeout(1500);
await app.close(true);
cleanupCredentials();
if (failed) process.exit(1);
console.log(`PASS: ${checks} checks, screenshots in ${shots}`);
