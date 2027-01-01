// UI proof for running task cards: elapsed time, step count, adding a line by typing, and the
// hang-up choice (Let it finish / Stop, default Stop) with kept-task Stop controls.
// Uses the real ui/ in Edge with the mocked Live backend (no app, engine or model).
//   PLINTH_PLAYWRIGHT_FROM=<file next to playwright-core> node tools/proof-live-tasks.mjs [outDir]
import assert from 'node:assert/strict';
import { mkdirSync } from 'node:fs';
import { resolve } from 'node:path';
import { openUi } from './ui-in-edge.mjs';

const out = resolve(process.argv[2] || new URL('../screenshots/live-task-activity', import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, '$1'));
const channel = process.argv[3] || 'msedge';
mkdirSync(out, { recursive: true });

function seed() {
  const baseInvoke = window.__TAURI__.core.invoke.bind(window.__TAURI__.core);
  const now = Date.now();
  window.events = window.events || {};
  const emit = (name, payload) => { const fn = window.events[name]; if (fn) fn(structuredClone(payload)); };
  window.emitMock = emit;
  const component = { installed: true, supported: true, state: 'installed', kind: 'hybrid', hybrid: true, poly_exe: 'F:\\Plinth\\live-engine\\bin\\strata-poly.exe', bin_dir: 'F:\\Plinth\\live-engine\\bin', pinned_version: 'o5.5-93d02467', version: 'o5.5-93d02467', exe: 'F:\\Plinth\\live-engine\\bin\\llama-omni-server.exe', dir: 'F:\\Plinth\\live-engine', source: 'settings', platform: 'windows-x64', license: null, download_bytes: 0, asset: null, dev_dir_env: 'PLINTH_LIVE_ENGINE_DIR' };
  const model = { installed: true, source: 'library', dir: 'F:\\Plinth\\models\\SC117\\MiniCPM-o-5_5-FIT-GGUF\\main', file: 'MiniCPM-o-5_5-FIT-Q4_K_S.gguf', model_file: 'F:\\Plinth\\models\\SC117\\MiniCPM-o-5_5-FIT-GGUF\\main\\MiniCPM-o-5_5-FIT-Q4_K_S.gguf', kind: 'fit', missing: [] };
  const makeStatus = () => ({
    engine: { component, kind: 'hybrid', running: window.__mockLive.engineRunning, port: 19095, pid: 4242, poly_pid: 4243, poly_port: 19096, params: null, model: '' },
    model,
    model_tiers: [],
    voices: { selected: 'default', default: 'default', repo: 'SC117/Plinth-Live-Voices', items: [{ id: 'default', builtin: true, installed: true, bytes: 0 }] },
    setup: {
      needed: false, ready: true,
      engine: { needed: false, installed: true, supported: true, reason: null, bytes: 0 },
      model: { needed: false, installed: true, bytes: 0, exact: true, approx: false, tier: 'Q4_K_S', main_present: false },
      pi: { needed: false, installed: true, supported: true, reused: 'component', bytes: 0, error: null },
      voice: { needed: false, id: 'default', bytes: 0 }, total_bytes: 0, task: null,
    },
    session: window.__mockLive.session || null,
    defaults: { mode: 'hybrid', full_gpu: false, n_cpu_moe: 26, no_mmap: true, ngl: 99, threads: 8, context: 65536, context_auto: true, context_choices: [16384, 32768, 65536], context_headroom_mib: 1000, context_cost: { fixed_mib: 63, bytes_per_token: 10714 }, max_vram_mib: 8192, ram_experts_mib: 4096, gpu: { index: 0, name: 'NVIDIA GeForce RTX 4080 SUPER', free_gib: 11.7, total_gib: 16 }, notes: [] },
    confirm_generation: 0, downloads: [],
    privacy: { loopback_only: true, audio_saved: false, frames_saved: false, logs_media: false },
    web_tasks: window.__mockLive.web ? [{ ...window.__mockLive.web }] : [],
  });
  window.__mockLive = {
    engineRunning: true,
    session: { active: true, input_mode: 'omni', port: 19095, model: 'm', conversation_id: 'conv-tasks', generation: 1 },
    run: null,
    web: null,
    lastStopChoice: null,
    lastTaskLine: null,
    lastAgentStop: 0,
  };
  const handlers = {
    live_status: () => makeStatus(),
    live_start: () => makeStatus(),
    live_stop: () => {
      window.__mockLive.lastStopChoice = { keep_tasks: false };
      window.__mockLive.engineRunning = false;
      window.__mockLive.session = null;
      emit('live://event', { type: 'live.stopped' });
      return makeStatus();
    },
    live_stop_choice: (req) => {
      window.__mockLive.lastStopChoice = req;
      window.__mockLive.session = null;
      if (req.keep_tasks) {
        window.__mockLive.engineRunning = true;
      } else {
        window.__mockLive.engineRunning = false;
        if (window.__mockLive.run) {
          window.__mockLive.run = { ...window.__mockLive.run, state: 'stopped', line: '已停止', line_code: 'stopping' };
          emit('live://event', { type: 'live.agent.status', ...window.__mockLive.run });
        }
        if (window.__mockLive.web) {
          window.__mockLive.web = { ...window.__mockLive.web, state: 'cancelled' };
          emit('live://event', { type: 'live.web.status', ...window.__mockLive.web });
        }
      }
      emit('live://event', { type: 'live.stopped' });
      return makeStatus();
    },
    live_append_audio: () => ({ ok: true }),
    live_send_text: () => ({ ok: true }),
    live_set_typing: () => ({ ok: true }),
    live_barge_in: () => ({ ok: true, expired: [] }),
    live_confirm: (req) => ({ ok: true, id: req.id }),
    live_history_list: () => [],
    live_history_get: (req) => ({ id: req.id, title: '', entries: [], updated_ms: now }),
    live_history_delete: () => ({ ok: true }),
    live_agents: () => ({ folder: 'F:\\Projects\\site', access: 'ask', agents: [], pending: [], run: null }),
    live_agent_folder: (req) => ({ folder: req.path, access: 'ask', agents: [], pending: [], run: null }),
    live_agent_access: (req) => ({ folder: 'F:\\Projects\\site', access: req.mode, agents: [], pending: [], run: null }),
    live_agent_stop: (req) => {
      const id = req?.id || null;
      window.__mockLive.lastAgentStop = id;
      if (!id || id === window.__mockLive.run?.run_id) {
        if (window.__mockLive.run) {
          window.__mockLive.run = { ...window.__mockLive.run, state: 'stopped', line: '已停止', line_code: 'stopping' };
          emit('live://event', { type: 'live.agent.status', ...window.__mockLive.run });
        }
      }
      if (!id || id === window.__mockLive.web?.id) {
        if (window.__mockLive.web) {
          window.__mockLive.web = { ...window.__mockLive.web, state: 'cancelled' };
          emit('live://event', { type: 'live.web.status', ...window.__mockLive.web });
        }
      }
      return { ok: true, stopped: true };
    },
    live_task_line: (req) => {
      window.__mockLive.lastTaskLine = req;
      if (window.__mockLive.web && window.__mockLive.web.id === req.id) {
        window.__mockLive.web = { ...window.__mockLive.web, notes: [...(window.__mockLive.web.notes || []), req.text] };
        emit('live://event', { type: 'live.web.status', ...window.__mockLive.web });
        return { status: 'added', task_id: req.id, line: req.text };
      }
      if (window.__mockLive.run) {
        window.__mockLive.run = { ...window.__mockLive.run, lines: [...(window.__mockLive.run.lines || []), req.text] };
        emit('live://event', { type: 'live.agent.status', ...window.__mockLive.run });
      }
      return { status: 'added', task_id: req.id, line: req.text };
    },
  };
  window.__TAURI__.core.invoke = async (cmd, args) => {
    if (Object.hasOwn(handlers, cmd)) return handlers[cmd](args?.req || {});
    return baseInvoke(cmd, args);
  };
}

async function open(lang, theme, size = [1280, 900]) {
  const u = await openUi({ channel, viewport: { width: size[0], height: size[1] }, hash: '#/live', seed, args: ['--disable-gpu'] });
  await u.lang(lang);
  await u.theme(theme);
  await u.page.waitForTimeout(400);
  return u;
}

async function startCallAndTasks(page, { run, web } = {}) {
  await page.evaluate(({ run, web }) => {
    const emit = (ev) => window.emitMock('live://event', ev);
    emit({ type: 'live.started', input_mode: 'omni', port: 19095, pid: 4242, kind: 'hybrid', model: 'm', params: {}, generation: 1, conversation_id: 'conv-tasks' });
    emit({ type: 'session.created' });
    if (run) {
      window.__mockLive.run = run;
      emit({ type: 'live.agent.status', ...run });
    }
    if (web) {
      window.__mockLive.web = web;
      emit({ type: 'live.web.status', ...web });
    }
  }, { run, web });
  await page.waitForTimeout(250);
}

const now = Date.now();
const run = {
  type: 'live.agent.status', agent: { id: 'pi', name: 'Pi' }, run_id: 'run-1', state: 'running',
  folder: 'F:\\Projects\\site', started_ms: now - 72000, access: 'ask', access_fallback: false,
  line: '正在修改文件', line_code: 'edit', steps: 5, lines: [],
};
const web = {
  type: 'live.web.status', id: 'call-web-1', query: 'MiniCPM-o 5.5 release notes', host: 'api.search.brave.com',
  conversation_id: 'conv-tasks', started_ms: now - 13000, steps: 1, state: 'running', notes: [],
};

// 1. zh-CN dark: running task cards (elapsed, steps, add-line), add a line, End dialog with Stop focused, then Stop.
{
  const u = await open('zh-CN', 'dark');
  await startCallAndTasks(u.page, { run: { ...run, lines: ['请用中文总结'] }, web });
  await u.page.screenshot({ path: resolve(out, '01-running-tasks-zh-dark.png') });
  const orb = await u.page.evaluate(() => {
    const mod = document.querySelector('#live-orb-module');
    const center = document.querySelector('.live-center');
    if (!mod || !center) return { hidden: true };
    const s = getComputedStyle(mod);
    const r = mod.getBoundingClientRect();
    if (s.display === 'none' || s.visibility === 'hidden' || r.width === 0 || r.height === 0) return { hidden: true };
    const c = center.getBoundingClientRect();
    return { hidden: false, inside: r.top >= c.top - 0.5 && r.bottom <= c.bottom + 0.5 && r.left >= c.left - 0.5 && r.right <= c.right + 0.5, orb: [r.top, r.bottom], center: [c.top, c.bottom] };
  });
  assert.ok(orb.hidden || orb.inside, `the orb must be whole or hidden, never clipped: ${JSON.stringify(orb)}`);
  const cardGap = await u.page.evaluate(() => {
    const panel = document.querySelector('#live-agent-run');
    const cards = [...panel.children].filter((n) => n.matches('.live-agent-run'));
    if (cards.length < 2) return null;
    return { gap: cards[1].getBoundingClientRect().top - cards[0].getBoundingClientRect().bottom, cssGap: parseFloat(getComputedStyle(panel).rowGap) };
  });
  assert.ok(cardGap && cardGap.cssGap >= 11 && Math.abs(cardGap.gap - cardGap.cssGap) < 0.5, `task cards use the normal card gap: ${JSON.stringify(cardGap)}`);
  assert.equal(await u.page.locator('.live-agent-run[data-run="run-1"] [data-agent-steps]').textContent(), '已 5 步');
  assert.equal(await u.page.locator('.live-web-task [data-web-steps]').textContent(), '已 1 步');
  assert.match(await u.page.locator('.live-agent-run[data-run="run-1"] [data-agent-elapsed]').textContent(), /分|秒/);
  assert.match(await u.page.locator('.live-web-task [data-web-elapsed]').textContent(), /秒/);

  await u.page.fill('.live-agent-run[data-run="run-1"] [data-task-line-input]', '顺便检查测试结果');
  // A progress status redraw while typing keeps the replacement input focused with the draft intact.
  await u.page.evaluate(() => {
    Object.assign(window.__mockLive.run, { steps: 6, line: '正在运行命令', line_code: 'execute' });
    window.emitMock('live://event', { type: 'live.agent.status', ...window.__mockLive.run });
  });
  await u.page.waitForTimeout(150);
  assert.equal(await u.page.evaluate(() => document.activeElement?.dataset?.taskLineInput), 'run-1', 'progress redraw keeps add-line focus');
  assert.equal(await u.page.locator('.live-agent-run[data-run="run-1"] [data-task-line-input]').inputValue(), '顺便检查测试结果');
  await u.page.press('.live-agent-run[data-run="run-1"] [data-task-line-input]', 'Enter');
  await u.page.waitForTimeout(200);
  assert.equal(await u.page.evaluate(() => window.__mockLive.lastTaskLine?.text), '顺便检查测试结果');
  assert.match(await u.page.locator('.live-agent-run[data-run="run-1"] .live-task-lines').innerText(), /顺便检查测试结果/);
  assert.equal(await u.page.locator('.live-agent-run[data-run="run-1"] [data-task-line-input]').inputValue(), '', 'the submitted text is cleared from the redrawn input');
  await u.page.screenshot({ path: resolve(out, '02-added-line-zh-dark.png') });

  await u.page.click('#live-stop-btn');
  await u.page.waitForTimeout(200);
  assert.equal(await u.page.locator('#dlg-confirm').getAttribute('open'), '');
  assert.equal(await u.page.locator('#dc-ok').innerText(), '让它做完');
  assert.equal(await u.page.locator('#dc-cancel').innerText(), '停掉');
  assert.equal(await u.page.locator('#dc-cancel').getAttribute('class'), 'btn btn-primary', 'Stop is the filled primary button');
  assert.equal(await u.page.locator('#dc-ok').getAttribute('class'), 'btn btn-outline', 'Let it finish is the outline alternative');
  assert.equal(await u.page.locator('#dc-body').innerText(), '没批准的操作会被拒绝', 'the dialog body is one short line');
  assert.equal(await u.page.evaluate(() => document.activeElement?.id), 'dc-cancel', 'Stop is the default focused action');
  const ring = await u.page.locator('#dc-cancel').evaluate((el) => { const s = getComputedStyle(el); return { style: s.outlineStyle, width: parseFloat(s.outlineWidth) }; });
  assert.notEqual(ring.style, 'none', `Stop has a visible focus ring: ${JSON.stringify(ring)}`);
  assert.ok(ring.width >= 2, `Stop focus ring is visible: ${JSON.stringify(ring)}`);
  await u.page.screenshot({ path: resolve(out, '03-end-choice-zh-dark.png') });
  await u.page.keyboard.press('Escape');
  await u.page.waitForTimeout(250);
  assert.equal(await u.page.evaluate(() => window.__mockLive.lastStopChoice?.keep_tasks), false, 'Escape defaults to Stop');
  await u.page.screenshot({ path: resolve(out, '04-after-stop-zh-dark.png') });
  u.done();
  await u.browser.close();
}

// 2. en light: End dialog, choose Let it finish, kept task keeps its visible Stop button; stop it from the card.
{
  const u = await open('en', 'light');
  await startCallAndTasks(u.page, { run, web });
  await u.page.click('#live-stop-btn');
  await u.page.waitForTimeout(200);
  assert.equal(await u.page.locator('#dc-ok').innerText(), 'Let it finish');
  assert.equal(await u.page.locator('#dc-cancel').innerText(), 'Stop it');
  assert.equal(await u.page.locator('#dc-cancel').getAttribute('class'), 'btn btn-primary');
  assert.equal(await u.page.locator('#dc-ok').getAttribute('class'), 'btn btn-outline');
  assert.equal(await u.page.locator('#dc-body').innerText(), 'Unapproved actions are refused');
  await u.page.screenshot({ path: resolve(out, '05-end-choice-en-light.png') });
  await u.page.click('#dc-ok');
  await u.page.waitForTimeout(300);
  assert.equal(await u.page.evaluate(() => window.__mockLive.lastStopChoice?.keep_tasks), true);
  assert.equal(await u.page.locator('.live-agent-run[data-run="run-1"] [data-action="live-agent-stop"]').count(), 1, 'kept task keeps a visible Stop button');
  assert.equal(await u.page.locator('.live-web-task [data-action="live-agent-stop"]').count(), 1, 'kept web task keeps a visible Stop button');
  assert.equal(await u.page.locator('#live-stop-btn').isEnabled(), true, 'the call End control remains usable while the engine is held');
  await u.page.screenshot({ path: resolve(out, '06-kept-task-stop-en-light.png') });
  await u.page.click('.live-agent-run[data-run="run-1"] [data-action="live-agent-stop"]');
  await u.page.waitForTimeout(200);
  assert.equal(await u.page.evaluate(() => window.__mockLive.lastAgentStop), 'run-1', 'the card Stop passes its own task id');
  assert.equal(await u.page.evaluate(() => window.__mockLive.web?.state), 'running', 'stopping the Pi card leaves the web search running');
  assert.equal(await u.page.locator('.live-web-task [data-action="live-agent-stop"]').count(), 1);
  await u.page.click('.live-web-task [data-action="live-agent-stop"]');
  await u.page.waitForTimeout(200);
  assert.equal(await u.page.evaluate(() => window.__mockLive.lastAgentStop), 'call-web-1', 'the web card Stop passes its own task id');
  assert.equal(await u.page.evaluate(() => window.__mockLive.web?.state), 'cancelled');
  u.done();
  await u.browser.close();
}

console.log(`screenshots written to ${out}`);
