// UI proof for the one-card task deck, chips, approval visibility, drafts and hang-up choice.
// Uses the real ui/ in Edge with the mocked Live backend (no app, engine or model).
//   PLINTH_PLAYWRIGHT_FROM=<file next to playwright-core> node tools/proof-live-tasks.mjs [outDir]
import assert from 'node:assert/strict';
import { mkdirSync } from 'node:fs';
import { resolve } from 'node:path';
import { openUi } from './ui-in-edge.mjs';

const out = resolve(process.argv[2] || new URL('../screenshots/live-task-activity', import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, '$1'));
const channel = process.argv[3] || 'msedge';
mkdirSync(out, { recursive: true });

function seed(arg) {
  const avatar = arg && arg.avatar === 'chan' ? 'chan' : 'orb';
  try { localStorage.setItem('plinth.live.avatar', avatar); } catch { /* storage unavailable */ }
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
    web_tasks: window.__mockLive.webs.map((task) => ({ ...task })),
  });
  window.__mockLive = {
    engineRunning: false,
    session: null,
    run: null,
    webs: [],
    lastStopChoice: null,
    lastTaskLine: null,
    lastAgentStop: null,
    lastConfirm: null,
  };
  const stopRun = () => {
    const run = window.__mockLive.run;
    if (!run) return;
    if (run.state !== 'running') return;
    Object.assign(run, { state: 'stopped', line: '已停止', line_code: 'stopping' });
    emit('live://event', { type: 'live.agent.status', ...run });
  };
  const stopWeb = (id) => {
    for (const task of window.__mockLive.webs) {
      if (task.id !== id || task.state !== 'running') continue;
      task.state = 'cancelled';
      emit('live://event', { type: 'live.web.status', ...task });
    }
  };
  const handlers = {
    live_status: () => makeStatus(),
    live_start: () => {
      window.__mockLive.engineRunning = true;
      window.__mockLive.session = { active: true, input_mode: 'omni', port: 19095, model: 'm', conversation_id: 'conv-tasks', generation: 1 };
      return makeStatus();
    },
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
        stopRun();
        for (const task of window.__mockLive.webs) stopWeb(task.id);
      }
      emit('live://event', { type: 'live.stopped' });
      return makeStatus();
    },
    live_append_audio: () => ({ ok: true }),
    live_send_text: () => ({ ok: true }),
    live_set_typing: () => ({ ok: true }),
    live_barge_in: () => ({ ok: true, expired: [] }),
    live_confirm: (req) => {
      window.__mockLive.lastConfirm = req;
      emit('live://event', { type: 'live.confirm.resolved', id: req.id, status: req.allow ? 'confirmed' : 'declined', reason: 'clicked' });
      return { ok: true, id: req.id };
    },
    live_history_list: () => [],
    live_history_get: (req) => ({ id: req.id, title: '', entries: [], updated_ms: now }),
    live_history_delete: () => ({ ok: true }),
    live_agents: () => ({ folder: 'F:\\Projects\\site', access: 'ask', agents: [], pending: [], run: window.__mockLive.run || null }),
    live_agent_folder: (req) => ({ folder: req.path, access: 'ask', agents: [], pending: [], run: null }),
    live_agent_access: (req) => ({ folder: 'F:\\Projects\\site', access: req.mode, agents: [], pending: [], run: null }),
    live_agent_draft: () => ({ ok: true }),
    live_agent_stop: (req) => {
      const id = req && req.id || null;
      window.__mockLive.lastAgentStop = id;
      const run = window.__mockLive.run;
      if (run && (!id || id === run.run_id)) stopRun();
      if (!id) for (const task of window.__mockLive.webs) stopWeb(task.id);
      else stopWeb(id);
      return { ok: true, stopped: true };
    },
    live_task_line: (req) => {
      window.__mockLive.lastTaskLine = req;
      const task = window.__mockLive.webs.find((item) => item.id === req.id);
      if (task) {
        task.notes = [...(task.notes || []), req.text];
        emit('live://event', { type: 'live.web.status', ...task });
        return { status: 'added', task_id: req.id, line: req.text };
      }
      const run = window.__mockLive.run;
      if (run) {
        run.lines = [...(run.lines || []), req.text];
        emit('live://event', { type: 'live.agent.status', ...run });
      }
      return { status: 'added', task_id: req.id, line: req.text };
    },
  };
  window.__TAURI__.core.invoke = async (cmd, args) => {
    if (Object.hasOwn(handlers, cmd)) return handlers[cmd](args?.req || {});
    return baseInvoke(cmd, args);
  };
}

async function open(lang, theme, size = [1280, 900], avatar = 'orb') {
  const u = await openUi({ channel, viewport: { width: size[0], height: size[1] }, hash: '#/live', seed, seedArg: { avatar }, args: ['--disable-gpu'] });
  await u.lang(lang);
  await u.theme(theme);
  await u.page.waitForSelector('#live-stage');
  await u.page.waitForTimeout(280);
  assert.equal(await u.page.evaluate(() => document.querySelector('#live-stage')?.dataset.avatar), avatar);
  return u;
}

async function startCall(page, { run = null, webs = [] } = {}) {
  await page.evaluate(({ run, webs }) => {
    window.__mockLive.engineRunning = true;
    window.__mockLive.session = { active: true, input_mode: 'omni', port: 19095, model: 'm', conversation_id: 'conv-tasks', generation: 1 };
    const emit = (ev) => window.emitMock('live://event', ev);
    emit({ type: 'live.started', input_mode: 'omni', port: 19095, pid: 4242, kind: 'hybrid', model: 'm', params: {}, generation: 1, conversation_id: 'conv-tasks' });
    emit({ type: 'session.created' });
    if (run) {
      window.__mockLive.run = run;
      emit({ type: 'live.agent.status', ...run });
    }
    window.__mockLive.webs = webs.map((task) => ({ ...task }));
    for (const task of window.__mockLive.webs) emit({ type: 'live.web.status', ...task });
  }, { run, webs });
  await page.waitForTimeout(280);
}

const now = Date.now();
const makeRun = (over = {}) => ({
  type: 'live.agent.status', agent: { id: 'pi', name: 'Pi' }, run_id: 'run-1', state: 'running',
  folder: 'F:\\Projects\\site', started_ms: now - 72000, access: 'ask', access_fallback: false,
  line: '正在修改文件', line_code: 'edit', steps: 5, lines: [], ...over,
});
const makeWeb = (id, query, over = {}) => ({
  type: 'live.web.status', id, query, host: 'api.search.brave.com', conversation_id: 'conv-tasks',
  started_ms: now - 13000, steps: 1, state: 'running', notes: [], ...over,
});
const threeTasks = () => ({ run: makeRun(), webs: [makeWeb('web-1', 'MiniCPM-o 5.5 release notes'), makeWeb('web-2', 'Plinth Live task cards')] });

async function deckState(page) {
  return page.evaluate(() => {
    const r = (e) => { if (!e) return null; const b = e.getBoundingClientRect(); return { x: b.x, y: b.y, w: b.width, h: b.height, right: b.right, bottom: b.bottom }; };
    const disp = (e) => !!e && getComputedStyle(e).display !== 'none' && getComputedStyle(e).visibility !== 'hidden' && e.getClientRects().length > 0;
    const inside = (a, b, t = 1) => !!(a && b) && a.x >= b.x - t && a.right <= b.right + t && a.y >= b.y - t && a.bottom <= b.bottom + t;
    const visibleCards = [...document.querySelectorAll('.live-overlay [data-deck-card]')].filter(disp);
    const chipRow = document.querySelector('#live-task-chips');
    const chips = [...document.querySelectorAll('.live-task-chip')];
    const module = document.querySelector('#live-orb-module');
    const canvas = document.querySelector('#live-avatar-canvas');
    const rings = [...document.querySelectorAll('#live-orb .live-orb-ring')].filter(disp);
    const overlay = document.querySelector('.live-overlay');
    const typeRow = document.querySelector('#live-type-row');
    const room = document.querySelector('#live-stage');
    const center = document.querySelector('.live-center');
    const stageMain = document.querySelector('.live-stage-main');
    const moduleRect = r(module);
    const roomRect = r(room);
    const ringRects = rings.map((ring) => ({ rect: r(ring), insideModule: inside(r(ring), moduleRect), insideRoom: inside(r(ring), roomRect) }));
    const panel = document.querySelector('#live-agent-run');
    return {
      avatar: room ? room.dataset.avatar : '',
      viewport: { w: innerWidth, h: innerHeight },
      bodyWidth: document.documentElement.scrollWidth,
      room: roomRect,
      center: r(center),
      stageMain: r(stageMain),
      overlay: r(overlay),
      overlayScroll: overlay ? { sh: overlay.scrollHeight, ch: overlay.clientHeight, sw: overlay.scrollWidth, cw: overlay.clientWidth, overflowY: getComputedStyle(overlay).overflowY } : null,
      panelGap: panel ? parseFloat(getComputedStyle(panel).rowGap) : null,
      visibleCards: visibleCards.map((node) => node.dataset.deckCard),
      card: visibleCards.length ? { key: visibleCards[0].dataset.deckCard, rect: r(visibleCards[0]), text: visibleCards[0].innerText, scrollH: visibleCards[0].scrollHeight, clientH: visibleCards[0].clientHeight } : null,
      orb: module ? { display: disp(module), rect: moduleRect, insideRoom: inside(moduleRect, roomRect) } : null,
      centerDisplay: center ? getComputedStyle(center).display : '',
      canvas: canvas ? { frame: canvas.dataset.frame, scale: Number(canvas.dataset.scale), dpr: Number(canvas.dataset.dpr), still: canvas.dataset.still, rect: r(canvas), display: disp(canvas), insideRoom: inside(r(canvas), roomRect), insideMain: inside(r(canvas), r(stageMain)), imageRendering: getComputedStyle(canvas).imageRendering, filter: getComputedStyle(canvas).filter } : null,
      rings: ringRects,
      chipRow: chipRow ? { hidden: chipRow.hidden, display: disp(chipRow), rect: r(chipRow), sw: chipRow.scrollWidth, cw: chipRow.clientWidth } : null,
      chips: chips.map((chip) => ({
        key: chip.dataset.taskKey, pressed: chip.getAttribute('aria-pressed'), pending: chip.dataset.pending || '',
        text: chip.innerText.replace(/\s+/g, ' ').trim(), hasIcon: !!chip.querySelector('svg.icon'),
        name: chip.querySelector('.live-task-chip-name')?.textContent || '',
        status: chip.querySelector('.live-task-chip-status')?.textContent || '',
        elapsed: chip.querySelector('.live-task-chip-elapsed')?.textContent || '',
        rect: r(chip), visible: disp(chip),
      })),
      type: typeRow ? { display: disp(typeRow), rect: r(typeRow) } : null,
      actions: r(document.querySelector('.live-stage-actions')),
      activeKey: document.activeElement?.dataset?.taskKey || '',
      activeInput: document.activeElement?.dataset?.taskLineInput || '',
    };
  });
}

function assertSingleDeck(d, expectedCount, label) {
  assert.equal(d.visibleCards.length, 1, label + ': exactly one card is shown, got ' + JSON.stringify(d.visibleCards));
  assert.equal(d.chipRow.hidden, expectedCount <= 1, label + ': chip row hidden only with one task');
  if (expectedCount > 1) {
    assert.equal(d.chipRow.display, true, label + ': chip row visible');
    assert.equal(d.chips.length, expectedCount, label + ': one chip per task, got ' + d.chips.length);
    assert.equal(d.chips.filter((c) => c.pressed === 'true').length, 1, label + ': one selected chip');
    for (const chip of d.chips) {
      assert.equal(chip.hasIcon, true, label + ': chip has an icon: ' + chip.key);
      assert.ok(chip.name.length > 0 && chip.status.length > 0, label + ': chip has short name and status: ' + JSON.stringify(chip));
      if (!chip.pending) assert.ok(chip.elapsed.length > 0, label + ': task chip shows elapsed: ' + JSON.stringify(chip));
      const scrollableRow = d.chipRow.sw > d.chipRow.cw + 1;
      assert.ok((chip.rect.x >= -1 && chip.rect.right <= d.viewport.w + 1) || scrollableRow, label + ': chip fits or the row scrolls: ' + chip.key + ' ' + JSON.stringify({ chip: chip.rect, row: d.chipRow, view: d.viewport, room: d.room, dock: d.actions }));
    }
    const selected = d.chips.find((c) => c.pressed === 'true');
    assert.equal(d.card.key, selected.key, label + ': selected chip matches shown card');
    const below = d.type && d.type.display ? d.type.rect : d.actions;
    assert.ok(d.chipRow.rect.bottom <= below.y + 1, label + ': chip row sits directly above the message box / dock controls');
  } else {
    assert.equal(d.chips.length, 0, label + ': no chips for one task');
  }
  assert.ok(d.panelGap === null || d.panelGap >= 11, label + ': task cards keep the normal card gap');
  assert.ok(d.bodyWidth <= d.viewport.w + 1, label + ': no horizontal page scroll');
}

function assertOrbWholeAbove(d, label) {
  assert.ok(d.orb && d.orb.display, label + ': orb visible');
  assert.ok(d.orb.insideRoom, label + ': orb whole inside room: ' + JSON.stringify({ orb: d.orb.rect, room: d.room }));
  assert.ok(d.orb.rect.bottom <= d.card.rect.y + 1, label + ': orb stays above the shown card');
}

function assertChanWorkAbove(d, label, above = true) {
  assert.ok(d.canvas && d.canvas.display, label + ': 117-chan visible');
  assert.ok(Number.isInteger(d.canvas.scale) && d.canvas.scale >= 2, label + ': 117-chan at 2x or more integer scale: ' + JSON.stringify(d.canvas));
  assert.equal(d.canvas.frame, 'write', label + ': 117-chan shows its work pose (write) while tasks run');
  assert.equal(d.canvas.imageRendering, 'pixelated', label + ': 117-chan crisp pixels');
  assert.equal(d.canvas.filter, 'none', label + ': 117-chan pixels untouched');
  assert.ok(d.canvas.insideRoom && d.canvas.insideMain, label + ': 117-chan whole and never clipped: ' + JSON.stringify({ canvas: d.canvas.rect, room: d.room, main: d.stageMain }));
  for (const ring of d.rings) assert.ok(ring.insideModule && ring.insideRoom, label + ': visible ring fits unclipped: ' + JSON.stringify(ring));
  if (above) assert.ok(d.canvas.rect.bottom <= d.card.rect.y + 1, label + ': 117-chan stays above the shown card');
  else {
    const apart = d.canvas.rect.bottom <= d.card.rect.y + 1 || d.canvas.rect.right <= d.card.rect.x + 1 || d.card.rect.right <= d.canvas.rect.x + 1;
    assert.ok(apart, label + ': 117-chan stays clear of the shown card: ' + JSON.stringify({ canvas: d.canvas.rect, card: d.card.rect }));
  }
}

async function waitWork(page) {
  await page.waitForFunction(() => {
    const c = document.querySelector('#live-avatar-canvas');
    return c && c.dataset.frame === 'write' && Number(c.dataset.scale) >= 2;
  }, null, { timeout: 8000 });
}

// 1. 1280x900, 3 tasks, both appearance choices.
for (const avatar of ['orb', 'chan']) {
  const u = await open('zh-CN', 'dark', [1280, 900], avatar);
  const page = u.page;
  await startCall(page, threeTasks());
  if (avatar === 'chan') await waitWork(page);
  await page.mouse.move(5, 5);
  await page.waitForTimeout(180);
  await page.screenshot({ path: resolve(out, avatar === 'orb' ? '01-tasks-orb-1280x900-zh-dark.png' : '02-tasks-chan-1280x900-zh-dark.png') });
  const d = await deckState(page);
  assertSingleDeck(d, 3, avatar + ' 1280');
  assert.equal(d.visibleCards[0], 'run:run-1');
  if (avatar === 'orb') {
    assertOrbWholeAbove(d, 'orb 1280');
    assert.equal(d.canvas, null);
  } else {
    assertChanWorkAbove(d, 'chan 1280');
  }

  // Clicking chips switches the one shown card and keeps keyboard focus on the chip.
  await page.click('.live-task-chip[data-task-key="web:web-1"]');
  await page.waitForTimeout(150);
  let s = await deckState(page);
  assert.deepEqual(s.visibleCards, ['web:web-1']);
  assert.equal(s.chips.find((c) => c.key === 'web:web-1').pressed, 'true');
  assert.equal(s.activeKey, 'web:web-1', 'keyboard focus stays on the clicked chip');
  assert.match(s.card.text, /MiniCPM-o 5\.5 release notes/);
  await page.locator('.live-task-chip[data-task-key="web:web-2"]').focus();
  await page.keyboard.press('Enter');
  await page.waitForTimeout(120);
  s = await deckState(page);
  assert.deepEqual(s.visibleCards, ['web:web-2'], 'keyboard Enter on a chip switches the card');
  assert.equal(s.activeKey, 'web:web-2', 'keyboard focus stays on the active chip');
  assert.match(s.card.text, /Plinth Live task cards/);

  // Draft text survives a switch: type in the run add-line field, switch away and back.
  await page.click('.live-task-chip[data-task-key="run:run-1"]');
  await page.waitForTimeout(100);
  await page.fill('.live-agent-run[data-run="run-1"] [data-task-line-input]', '顺便检查测试结果');
  await page.click('.live-task-chip[data-task-key="web:web-1"]');
  await page.waitForTimeout(120);
  assert.equal(await page.locator('.live-agent-run[data-run="run-1"]').isVisible(), false, 'hidden run card is not shown');
  await page.click('.live-task-chip[data-task-key="run:run-1"]');
  await page.waitForTimeout(120);
  assert.equal(await page.locator('.live-agent-run[data-run="run-1"] [data-task-line-input]').inputValue(), '顺便检查测试结果', 'draft text survives switching chips');
  await page.press('.live-agent-run[data-run="run-1"] [data-task-line-input]', 'Enter');
  await page.waitForTimeout(160);
  assert.equal(await page.evaluate(() => window.__mockLive.lastTaskLine?.text), '顺便检查测试结果');
  assert.match(await page.locator('.live-agent-run[data-run="run-1"] .live-task-lines').innerText(), /顺便检查测试结果/);

  // Every running task keeps its Stop reachable through its chip.
  for (const [key, id] of [['web:web-1', 'web-1'], ['web:web-2', 'web-2'], ['run:run-1', 'run-1']]) {
    await page.click('.live-task-chip[data-task-key="' + key + '"]');
    await page.waitForTimeout(100);
    const stop = page.locator('.live-overlay [data-deck-card="' + key + '"] [data-action="live-agent-stop"]');
    assert.equal(await stop.count(), 1, 'running task card has a Stop: ' + key);
    assert.equal(await stop.getAttribute('data-id'), id, 'Stop carries its own task id: ' + key);
  }

  // Stopping the Pi task leaves the web tasks running, and the work pose stays while they run.
  await page.click('.live-task-chip[data-task-key="run:run-1"]');
  await page.waitForTimeout(100);
  await page.click('.live-overlay [data-deck-card="run:run-1"] [data-action="live-agent-stop"]');
  await page.waitForTimeout(220);
  assert.equal(await page.evaluate(() => window.__mockLive.run?.state), 'stopped');
  assert.equal(await page.evaluate(() => window.__mockLive.webs.map((t) => t.state).join(',')), 'running,running');
  if (avatar === 'chan') {
    await page.waitForTimeout(120);
    const after = await deckState(page);
    assert.equal(after.canvas.frame, 'write', 'work pose remains while web tasks still run');
  }
  u.done();
  await u.browser.close();
}

// 2. 720x400, 3 tasks, both appearance choices.
for (const avatar of ['orb', 'chan']) {
  const u = await open('zh-CN', 'dark', [720, 400], avatar);
  const page = u.page;
  await startCall(page, threeTasks());
  if (avatar === 'chan') await waitWork(page);
  await page.mouse.move(5, 5);
  await page.waitForTimeout(180);
  await page.screenshot({ path: resolve(out, avatar === 'orb' ? '03-tasks-orb-720x400-zh-dark.png' : '04-tasks-chan-720x400-zh-dark.png') });
  const d = await deckState(page);
  assertSingleDeck(d, 3, avatar + ' 720');
  assert.ok(d.overlayScroll && /auto|scroll/.test(d.overlayScroll.overflowY), avatar + ' 720: overlay scrolls the card: ' + JSON.stringify(d.overlayScroll));
  if (avatar === 'orb') {
    assert.ok(!d.orb.display || d.orb.insideRoom, 'orb 720: may hide but if shown must be whole');
    if (d.orb.display) assert.ok(d.orb.rect.bottom <= d.card.rect.y + 1, 'orb 720: if visible it stays above the card');
  } else {
    assertChanWorkAbove(d, 'chan 720', false);
  }
  // All three chips stay reachable and switch the shown card at 720x400 too.
  for (const key of ['web:web-1', 'web:web-2', 'run:run-1']) {
    await page.click('.live-task-chip[data-task-key="' + key + '"]');
    await page.waitForTimeout(100);
    const s = await deckState(page);
    assert.deepEqual(s.visibleCards, [key], avatar + ' 720: chip switches card ' + key);
    const stop = page.locator('.live-overlay [data-deck-card="' + key + '"] [data-action="live-agent-stop"]');
    await stop.scrollIntoViewIfNeeded();
    assert.equal(await stop.count(), 1, avatar + ' 720: Stop reachable on ' + key);
  }
  u.done();
  await u.browser.close();
}

// 3. One task: no chip row, compact card, 117-chan work pose (web search only keeps work pose too).
{
  const u = await open('zh-CN', 'dark', [1280, 900], 'chan');
  const page = u.page;
  await startCall(page, { webs: [makeWeb('web-only', 'single web search task')] });
  await waitWork(page);
  await page.mouse.move(5, 5);
  await page.waitForTimeout(160);
  const d = await deckState(page);
  assertSingleDeck(d, 1, 'single web task');
  assert.deepEqual(d.visibleCards, ['web:web-only']);
  assertChanWorkAbove(d, 'single web task');
  u.done();
  await u.browser.close();
}

// 4. Approval safety: flag chips, auto-switch only when safe, never under the pointer, drafts survive.
{
  const u = await open('zh-CN', 'dark', [1280, 900], 'orb');
  const page = u.page;
  await startCall(page, threeTasks());
  await page.mouse.move(5, 5);
  await page.waitForTimeout(160);
  const emitPermission = (id, title) => page.evaluate(({ id, title }) => {
    window.emitMock('live://event', { type: 'live.confirm.request', card: { id, kind: 'agent_permission', tool: 'agent_permission', requires_click: true, agent: { id: 'pi', name: 'Pi' }, action: 'execute', title, detail: 'rm -rf build', can_allow: true, timeout_s: 600 } });
  }, { id, title });

  // Typing in the shown task: a new approval must not steal focus or switch the card; its chip is flagged.
  await page.fill('.live-agent-run[data-run="run-1"] [data-task-line-input]', '正在输入');
  await emitPermission('agent-perm-1', 'rm -rf build');
  await page.waitForTimeout(180);
  let d = await deckState(page);
  assert.deepEqual(d.visibleCards, ['run:run-1'], 'typing keeps the task card shown');
  assert.equal(d.activeInput, 'run-1', 'typing keeps input focus');
  assert.equal(await page.locator('.live-agent-run[data-run="run-1"] [data-task-line-input]').inputValue(), '正在输入');
  assert.equal(d.chips.length, 4);
  const p1 = d.chips.find((c) => c.key === 'confirm:agent-perm-1');
  assert.ok(p1 && p1.pending === 'true' && p1.pressed === 'false', 'blocked approval chip is flagged and not selected: ' + JSON.stringify(p1));
  assert.match(p1.status, /需要批准/);
  assert.equal(await page.locator('.live-confirm-card[data-confirm-id="agent-perm-1"]').isVisible(), false, 'blocked approval card stays hidden while chip flags it');
  assert.equal(p1.rect.x <= d.chipRow.rect.right && p1.rect.right >= d.chipRow.rect.x, true, 'approval chip at the visible start of the row');

  // Pointer over the shown card blocks a switch so an approve button can never appear under it.
  await page.click('.live-task-chip[data-task-key="run:run-1"]');
  const cardBox = await page.locator('.live-overlay [data-deck-card="run:run-1"]').boundingBox();
  await page.mouse.move(cardBox.x + cardBox.width / 2, cardBox.y + cardBox.height / 2);
  await page.waitForTimeout(80);
  await emitPermission('agent-perm-2', 'npm test');
  await page.waitForTimeout(180);
  d = await deckState(page);
  assert.deepEqual(d.visibleCards, ['run:run-1'], 'hovering the shown card blocks auto-switch');
  const p2 = d.chips.find((c) => c.key === 'confirm:agent-perm-2');
  assert.ok(p2 && p2.pending === 'true' && p2.pressed === 'false', 'hover-blocked approval chip is flagged');
  assert.equal(await page.locator('[data-deck-card="confirm:agent-perm-2"]').isVisible(), false, 'hover-blocked approval card is not under the pointer');

  // Pointer away and no typing/focus in the card: the new approval opens automatically; its button is not under the pointer.
  await page.mouse.move(8, 8);
  await page.waitForTimeout(80);
  await emitPermission('agent-perm-3', 'git push');
  await page.waitForTimeout(180);
  d = await deckState(page);
  assert.deepEqual(d.visibleCards, ['confirm:agent-perm-3'], 'safe arrival auto-switches to the approval card');
  const selected = d.chips.find((c) => c.key === 'confirm:agent-perm-3');
  assert.ok(selected && selected.pressed === 'true' && selected.pending === 'true', 'selected approval chip is marked and flagged');
  const approve = await page.locator('.live-confirm-card[data-confirm-id="agent-perm-3"] [data-action="live-confirm-yes"]').boundingBox();
  assert.ok(approve && !(8 >= approve.x && 8 <= approve.x + approve.width && 8 >= approve.y && 8 <= approve.y + approve.height), 'approve button is not under the pointer');
  await page.screenshot({ path: resolve(out, '09-approval-flagged-orb-zh-dark.png') });

  // While a pending approval is shown, another approval arrives: stay on the shown approval, flag the new chip.
  await emitPermission('agent-perm-4', 'format disk');
  await page.waitForTimeout(180);
  d = await deckState(page);
  assert.deepEqual(d.visibleCards, ['confirm:agent-perm-3'], 'shown pending approval is not replaced by another arrival');
  assert.ok(d.chips.find((c) => c.key === 'confirm:agent-perm-4')?.pending === 'true', 'second approval chip is flagged');
  assert.equal(await page.locator('.live-confirm-card[data-confirm-id="agent-perm-4"]').isVisible(), false);

  // If the shown approval disappears while the pointer is over its button, another pending approval must not open under it.
  const approve3 = await page.locator('.live-confirm-card[data-confirm-id="agent-perm-3"] [data-action="live-confirm-yes"]').boundingBox();
  await page.mouse.move(approve3.x + approve3.width / 2, approve3.y + approve3.height / 2);
  await page.waitForTimeout(80);
  await page.evaluate(() => window.emitMock('live://event', { type: 'live.confirm.resolved', id: 'agent-perm-3', status: 'confirmed', reason: 'clicked' }));
  await page.waitForTimeout(160);
  const afterGone = await deckState(page);
  assert.equal(afterGone.visibleCards.length, 0, 'resolving the shown approval under the pointer does not open another card');
  assert.equal(afterGone.chipRow.display, true, 'flagged chips stay visible after the shown card disappears');
  assert.ok(afterGone.chips.some((c) => c.key === 'confirm:agent-perm-4' && c.pending === 'true'), 'remaining pending approval chip stays flagged');
  assert.equal(await page.locator('.live-overlay [data-deck-card]:not([hidden])').count(), 0, 'no approve button appears under the pointer');

  // Draft survival for the task add-line field after switching through approvals and back.
  await page.click('.live-task-chip[data-task-key="run:run-1"]');
  await page.waitForTimeout(120);
  assert.equal(await page.locator('.live-agent-run[data-run="run-1"] [data-task-line-input]').inputValue(), '正在输入', 'task draft survives switching through approval cards');

  // Pending approvals first remain visible in the chip row at 720x400 too.
  await page.setViewportSize({ width: 720, height: 400 });
  await page.waitForTimeout(200);
  const narrow = await deckState(page);
  assert.ok(narrow.chipRow.display, 'approval chip row visible at 720x400');
  assert.ok(narrow.chips.some((c) => c.key.startsWith('confirm:') && c.pending === 'true'), 'pending approval chip visible at 720x400');
  await page.setViewportSize({ width: 1280, height: 900 });
  await page.waitForTimeout(160);

  // Typing in the message box also defers an arriving approval; its chip stays flagged.
  await page.click('.live-task-chip[data-task-key="run:run-1"]');
  await page.locator('#live-type-input').focus();
  await page.keyboard.type('typed while waiting');
  await emitPermission('agent-perm-msg', 'echo hi');
  await page.waitForTimeout(160);
  const msgD = await deckState(page);
  assert.deepEqual(msgD.visibleCards, ['run:run-1'], 'typing in the message box keeps the shown card');
  assert.equal(await page.locator('#live-type-input').inputValue(), 'typed while waiting');
  assert.equal(msgD.chips.find((c) => c.key === 'confirm:agent-perm-msg')?.pending, 'true', 'message-box-blocked approval chip is flagged');

  // Draft survival for an agent_task proposal textarea across a switch.
  await page.click('.live-task-chip[data-task-key="run:run-1"]');
  await page.mouse.move(8, 8);
  await page.waitForTimeout(80);
  await page.evaluate(() => window.emitMock('live://event', { type: 'live.confirm.request', card: { id: 'agent-task-draft', kind: 'agent_task', tool: 'agent_task', requires_click: true, agent: { id: 'pi', name: 'Pi' }, task: 'Update the README live section and check that every link still works.', folder: 'F:\\Projects\\site', cloud: false } }));
  await page.waitForTimeout(180);
  d = await deckState(page);
  assert.deepEqual(d.visibleCards, ['confirm:agent-task-draft'], 'new task proposal opens automatically when safe');
  const draftBox = page.locator('[data-agent-draft="agent-task-draft"]');
  await draftBox.fill('改一下标题，再检查链接');
  await page.click('.live-task-chip[data-task-key="web:web-1"]');
  await page.waitForTimeout(120);
  assert.equal(await draftBox.isVisible(), false);
  await page.click('.live-task-chip[data-task-key="confirm:agent-task-draft"]');
  await page.waitForTimeout(120);
  assert.equal(await draftBox.inputValue(), '改一下标题，再检查链接', 'agent task draft survives switching chips');
  u.done();
  await u.browser.close();
}

// 4b. A first approval arriving while typing with no shown card stays behind its flagged chip.
{
  const u = await open('zh-CN', 'dark', [1280, 900], 'orb');
  const page = u.page;
  await startCall(page, {});
  await page.locator('#live-type-input').focus();
  await page.keyboard.type('hello');
  await page.evaluate(() => window.emitMock('live://event', { type: 'live.confirm.request', card: { id: 'agent-first', kind: 'agent_permission', tool: 'agent_permission', requires_click: true, agent: { id: 'pi', name: 'Pi' }, action: 'execute', title: 'rm -rf build', detail: 'rm -rf build', can_allow: true, timeout_s: 600 } }));
  await page.waitForTimeout(160);
  const first = await deckState(page);
  assert.equal(first.visibleCards.length, 0, 'first approval does not auto-open while typing with no shown card');
  assert.equal(first.chipRow.display, true, 'single pending approval remains accessible as a flagged chip');
  assert.equal(first.chips.length, 1);
  assert.equal(first.chips[0].key, 'confirm:agent-first');
  assert.equal(first.chips[0].pending, 'true');
  assert.equal(first.chips[0].pressed, 'false');
  assert.equal(await page.locator('.live-confirm-card[data-confirm-id="agent-first"]').isVisible(), false);
  assert.equal(await page.locator('#live-type-input').inputValue(), 'hello');
  await page.click('.live-task-chip[data-task-key="confirm:agent-first"]');
  await page.waitForTimeout(140);
  const opened = await deckState(page);
  assert.deepEqual(opened.visibleCards, ['confirm:agent-first'], 'clicking the flagged chip opens the approval');
  assert.equal(opened.chipRow.hidden, true, 'with the one card shown there is no chip row');
  u.done();
  await u.browser.close();
}

// 5. Idle and hang-up dialog at both sizes and both appearance choices.
for (const [size, label] of [[[1280, 900], '1280'], [[720, 400], '720']]) {
  for (const avatar of ['orb', 'chan']) {
    const u = await open('zh-CN', 'dark', size, avatar);
    const page = u.page;
    await page.mouse.move(5, 5);
    await page.waitForTimeout(220);
    const idle = await deckState(page);
    assert.equal(idle.visibleCards.length, 0, avatar + ' ' + label + ' idle: no card');
    assert.equal(idle.chipRow.hidden, true, avatar + ' ' + label + ' idle: no chip row');
    assert.ok(idle.bodyWidth <= idle.viewport.w + 1, avatar + ' ' + label + ' idle: no horizontal scroll');
    if (avatar === 'orb') {
      assert.ok(idle.orb.display && idle.orb.insideRoom, 'orb ' + label + ' idle: orb whole inside room');
      if (label === '1280') await page.screenshot({ path: resolve(out, '05-idle-orb-zh-dark.png') });
    } else {
      assert.ok(idle.canvas && idle.canvas.display && Number.isInteger(idle.canvas.scale) && idle.canvas.scale >= 2, 'chan ' + label + ' idle: 2x sprite visible');
      assert.ok(idle.canvas.insideRoom && idle.canvas.insideMain, 'chan ' + label + ' idle: sprite whole');
      for (const ring of idle.rings) assert.ok(ring.insideModule && ring.insideRoom, 'chan ' + label + ' idle: ring whole');
      if (label === '1280') await page.screenshot({ path: resolve(out, '06-idle-chan-zh-dark.png') });
    }

    // Hang-up dialog with running tasks: Stop filled/focused/default, one short line, both choices.
    await startCall(page, threeTasks());
    if (avatar === 'chan') await waitWork(page);
    await page.mouse.move(5, 5);
    await page.waitForTimeout(140);
    await page.click('#live-stop-btn');
    await page.waitForTimeout(180);
    assert.equal(await page.locator('#dlg-confirm').getAttribute('open'), '');
    assert.equal(await page.locator('#dc-ok').innerText(), '让它做完');
    assert.equal(await page.locator('#dc-cancel').innerText(), '停掉');
    assert.equal(await page.locator('#dc-cancel').getAttribute('class'), 'btn btn-primary');
    assert.equal(await page.locator('#dc-ok').getAttribute('class'), 'btn btn-outline');
    assert.equal(await page.locator('#dc-body').innerText(), '没批准的操作会被拒绝');
    assert.equal(await page.evaluate(() => document.activeElement?.id), 'dc-cancel');
    const ring = await page.locator('#dc-cancel').evaluate((el) => { const st = getComputedStyle(el); return { style: st.outlineStyle, width: parseFloat(st.outlineWidth) }; });
    assert.notEqual(ring.style, 'none');
    assert.ok(ring.width >= 2);
    if (label === '1280') await page.screenshot({ path: resolve(out, avatar === 'orb' ? '07-end-choice-orb-zh-dark.png' : '08-end-choice-chan-zh-dark.png') });
    const under = await deckState(page);
    assert.deepEqual(under.visibleCards, ['run:run-1'], 'dialog does not disturb the task deck');
    await page.keyboard.press('Escape');
    await page.waitForTimeout(220);
    assert.equal(await page.evaluate(() => window.__mockLive.lastStopChoice?.keep_tasks), false, 'Escape defaults to Stop');
    assert.equal(await page.evaluate(() => window.__mockLive.run?.state), 'stopped');
    assert.equal(await page.evaluate(() => window.__mockLive.webs.every((t) => t.state === 'cancelled')), true);
    u.done();
    await u.browser.close();
  }
}

console.log('screenshots written to ' + out);
