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
    shownReports: [],
    shownTokens: [],
    sendTexts: [],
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
    live_send_text: (req) => {
      window.__mockLive.sendTexts.push({ text: req && req.text || '', token: (req && req.shown_token) ?? null });
      return { ok: true };
    },
    live_set_typing: () => ({ ok: true }),
    live_barge_in: () => ({ ok: true, expired: [] }),
    live_confirm: (req) => {
      window.__mockLive.lastConfirm = req;
      emit('live://event', { type: 'live.confirm.resolved', id: req.id, status: req.allow ? 'confirmed' : 'declined', reason: 'clicked' });
      return { ok: true, id: req.id };
    },
    live_confirm_shown: (req) => {
      const id = req && req.id || null;
      if (window.__mockLive) {
        if (!Array.isArray(window.__mockLive.shownReports)) window.__mockLive.shownReports = [];
        window.__mockLive.shownReports.push(id);
        if (!Array.isArray(window.__mockLive.shownTokens)) window.__mockLive.shownTokens = [];
        window.__mockLive.shownTokens.push((req && req.shown_token) ?? null);
      }
      return { ok: true, shown: id };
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
    const ripples = [...document.querySelectorAll('#live-orb-module .live-orb-ripple')].filter(disp);
    const overlay = document.querySelector('.live-overlay');
    const typeRow = document.querySelector('#live-type-row');
    const typeInput = document.querySelector('#live-type-input');
    const top = document.querySelector('.live-top');
    const status = document.querySelector('#live-stage-status');
    const dock = document.querySelector('.live-dock');
    const room = document.querySelector('#live-stage');
    const center = document.querySelector('.live-center');
    const stageMain = document.querySelector('.live-stage-main');
    const moduleRect = r(module);
    const roomRect = r(room);
    const ringRects = rings.map((ring) => ({ rect: r(ring), insideModule: inside(r(ring), moduleRect), insideRoom: inside(r(ring), roomRect) }));
    const rippleRects = ripples.map((ripple) => ({ rect: r(ripple), insideModule: inside(r(ripple), moduleRect), insideRoom: inside(r(ripple), roomRect) }));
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
      card: visibleCards.length ? {
        key: visibleCards[0].dataset.deckCard, rect: r(visibleCards[0]), text: visibleCards[0].innerText,
        scrollH: visibleCards[0].scrollHeight, clientH: visibleCards[0].clientHeight,
        armed: visibleCards[0].dataset.deckArmed || '',
        actionsInert: [...visibleCards[0].querySelectorAll('.live-confirm-actions')].some((a) => a.inert || a.hasAttribute('inert')),
      } : null,
      orb: module ? { display: disp(module), rect: moduleRect, insideRoom: inside(moduleRect, roomRect) } : null,
      centerDisplay: center ? getComputedStyle(center).display : '',
      top: top ? { display: disp(top), rect: r(top) } : null,
      status: status ? { display: disp(status), text: (status.textContent || '').trim(), rect: r(status) } : null,
      dock: dock ? { display: disp(dock), rect: r(dock) } : null,
      canvas: canvas ? { frame: canvas.dataset.frame, scale: Number(canvas.dataset.scale), dpr: Number(canvas.dataset.dpr), still: canvas.dataset.still, rect: r(canvas), display: disp(canvas), insideRoom: inside(r(canvas), roomRect), insideMain: inside(r(canvas), r(stageMain)), imageRendering: getComputedStyle(canvas).imageRendering, filter: getComputedStyle(canvas).filter } : null,
      rings: ringRects,
      ripples: rippleRects,
      chipRow: chipRow ? { hidden: chipRow.hidden, display: disp(chipRow), rect: r(chipRow), sw: chipRow.scrollWidth, cw: chipRow.clientWidth, sh: chipRow.scrollHeight, ch: chipRow.clientHeight } : null,
      chips: chips.map((chip) => ({
        key: chip.dataset.taskKey, pressed: chip.getAttribute('aria-pressed'), pending: chip.dataset.pending || '',
        attention: chip.dataset.attention || '', failed: chip.dataset.failed || '',
        text: chip.innerText.replace(/\s+/g, ' ').trim(), hasIcon: !!chip.querySelector('svg.icon'),
        name: chip.querySelector('.live-task-chip-name')?.textContent || '',
        detail: chip.querySelector('.live-task-chip-detail')?.textContent || '',
        detailRect: r(chip.querySelector('.live-task-chip-detail')),
        status: chip.querySelector('.live-task-chip-status')?.textContent || '',
        elapsed: chip.querySelector('.live-task-chip-elapsed')?.textContent || '',
        style: (() => { const cs = getComputedStyle(chip); return { bg: cs.backgroundColor, color: cs.color, border: cs.borderColor }; })(),
        rect: r(chip), visible: disp(chip),
      })),
      type: typeRow ? { display: disp(typeRow), rect: r(typeRow) } : null,
      typeInput: typeInput ? { display: disp(typeInput), rect: r(typeInput), tag: typeInput.tagName } : null,
      actions: r(document.querySelector('.live-stage-actions')),
      activeKey: document.activeElement?.dataset?.taskKey || '',
      activeInput: document.activeElement?.dataset?.taskLineInput || '',
      shownReports: (window.__mockLive?.shownReports || []).slice(),
      shownTokens: (window.__mockLive?.shownTokens || []).slice(),
      sendTexts: (window.__mockLive?.sendTexts || []).slice(),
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
      assert.ok(chip.detail.length > 0, label + ': chip carries its command/query/task detail: ' + JSON.stringify(chip));
      if (!chip.pending) assert.ok(chip.elapsed.length > 0, label + ': task chip shows elapsed: ' + JSON.stringify(chip));
      assert.ok(chip.rect.x >= d.room.x - 1 && chip.rect.right <= d.room.x + d.room.w + 1, label + ': chip whole inside the room: ' + chip.key + ' ' + JSON.stringify({ chip: chip.rect, room: d.room }));
      assert.ok(chip.rect.x >= d.chipRow.rect.x - 1 && chip.rect.right <= d.chipRow.rect.right + 1, label + ': chip is not clipped by the row: ' + chip.key + ' ' + JSON.stringify({ chip: chip.rect, row: d.chipRow.rect }));
      assert.ok(chip.detailRect.w > 0 && chip.detailRect.right <= chip.rect.right + 1, label + ': chip detail stays inside the chip: ' + chip.key + ' ' + JSON.stringify({ detail: chip.detailRect, chip: chip.rect }));
    }
    assert.ok(d.chipRow.sw <= d.chipRow.cw + 1, label + ': chip row does not clip horizontally: ' + JSON.stringify({ sw: d.chipRow.sw, cw: d.chipRow.cw, row: d.chipRow.rect }));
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

function assertCircles(d, label) {
  for (const ring of d.rings) assert.ok(Math.abs(ring.rect.w - ring.rect.h) <= 1, label + ': orb ring is a circle, not an ellipse: ' + JSON.stringify(ring.rect));
  for (const ripple of d.ripples || []) assert.ok(Math.abs(ripple.rect.w - ripple.rect.h) <= 1, label + ': orb ripple is a circle, not an ellipse: ' + JSON.stringify(ripple.rect));
  assert.ok(d.orb && Math.abs(d.orb.rect.w - d.orb.rect.h) <= 1, label + ': orb module box is square: ' + JSON.stringify(d.orb && d.orb.rect));
}

function assertOrbWholeAbove(d, label) {
  assert.ok(d.orb && d.orb.display, label + ': orb visible');
  assert.ok(d.orb.insideRoom, label + ': orb whole inside room: ' + JSON.stringify({ orb: d.orb.rect, room: d.room }));
  assert.ok(d.orb.rect.bottom <= d.card.rect.y + 1, label + ': orb stays above the shown card');
  assertCircles(d, label);
}

function assertChanWorkAbove(d, label, above = true, minScale = 2) {
  assert.ok(d.canvas && d.canvas.display, label + ': 117-chan visible');
  assert.ok(Number.isInteger(d.canvas.scale) && d.canvas.scale >= minScale, label + ': 117-chan crisp integer scale >= ' + minScale + ': ' + JSON.stringify(d.canvas));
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

async function waitWork(page, minScale = 2) {
  await page.waitForFunction((min) => {
    const c = document.querySelector('#live-avatar-canvas');
    return c && c.dataset.frame === 'write' && Number(c.dataset.scale) >= min;
  }, minScale, { timeout: 8000 });
}

async function waitArmed(page, key) {
  await page.waitForFunction((k) => {
    const card = document.querySelector('.live-overlay [data-deck-card="' + CSS.escape(k) + '"]:not([hidden])');
    return !!card && card.dataset.deckArmed === 'true' && [...card.querySelectorAll('.live-confirm-actions')].every((a) => !a.inert && !a.hasAttribute('inert'));
  }, key, { timeout: 3000 });
}

async function blurAndMoveAway(page) {
  await page.mouse.move(8, 8);
  await page.evaluate(() => { if (document.activeElement && document.activeElement !== document.body) document.activeElement.blur?.(); });
  await page.waitForTimeout(80);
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
  await waitArmed(page, 'run:run-1');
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
  if (avatar === 'chan') await waitWork(page, 1);
  await page.mouse.move(5, 5);
  await page.waitForTimeout(180);
  await page.screenshot({ path: resolve(out, avatar === 'orb' ? '03-tasks-orb-720x400-zh-dark.png' : '04-tasks-chan-720x400-zh-dark.png') });
  const d = await deckState(page);
  assertSingleDeck(d, 3, avatar + ' 720');
  assert.ok(d.overlayScroll && /auto|scroll/.test(d.overlayScroll.overflowY), avatar + ' 720: overlay scrolls the card: ' + JSON.stringify(d.overlayScroll));
  // The header, status, small avatar and one-line message box stay on screen with a task card at 720x400.
  assert.ok(d.top && d.top.display, avatar + ' 720: header stays visible');
  assert.ok(d.status && d.status.display && d.status.text.length > 0, avatar + ' 720: status text stays visible');
  assert.ok(d.type && d.type.display, avatar + ' 720: message input row stays visible with a task card');
  assert.ok(d.typeInput && d.typeInput.display && d.typeInput.rect.h >= 30, avatar + ' 720: one-line message input is visible: ' + JSON.stringify(d.typeInput));
  assert.ok(d.typeInput.rect.x >= d.room.x - 1 && d.typeInput.rect.right <= d.room.x + d.room.w + 1, avatar + ' 720: message input stays inside the room');
  assert.ok(d.typeInput.rect.bottom <= d.room.bottom + 1, avatar + ' 720: message input stays inside the room vertically');
  assert.ok(d.chipRow.rect.bottom <= d.type.rect.y + 1, avatar + ' 720: chips sit above the one-line input');
  assert.ok(d.overlay.x >= d.center.x && d.overlay.right <= d.room.x + d.room.w + 1, avatar + ' 720: card sits beside the avatar/status column');
  assert.ok(d.overlay.bottom <= d.chipRow.rect.y + 1, avatar + ' 720: card stays above the chip row');
  if (avatar === 'orb') {
    assert.ok(d.orb && d.orb.display && d.orb.insideRoom, 'orb 720: orb stays visible and whole with a task card');
    assert.ok(d.orb.rect.right <= d.card.rect.x + 1, 'orb 720: orb sits clear of the shown card');
    assert.ok(d.status.rect.x >= d.orb.rect.right - 1 && Math.abs((d.status.rect.y + d.status.rect.bottom) / 2 - (d.orb.rect.y + d.orb.rect.bottom) / 2) <= 4, 'orb 720: small orb sits beside the status text');
    assertCircles(d, 'orb 720');
  } else {
    assertChanWorkAbove(d, 'chan 720', false, 1);
    assert.ok(d.canvas.rect.right <= d.card.rect.x + 1, 'chan 720: 117-chan sits clear of the shown card');
    assert.ok(d.status.rect.x >= d.canvas.rect.right - 1 && Math.abs((d.status.rect.y + d.status.rect.bottom) / 2 - (d.canvas.rect.y + d.canvas.rect.bottom) / 2) <= 4, 'chan 720: 117-chan sits beside the status text');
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
    const stopBox = await stop.boundingBox();
    assert.ok(stopBox && stopBox.y >= s.overlay.y - 1 && stopBox.y + stopBox.height <= s.overlay.bottom + 1, avatar + ' 720: Stop is visible inside the card viewport on ' + key + ': ' + JSON.stringify({ stopBox, overlay: s.overlay }));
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

// 4. Approval safety, priority show/advance, interaction guards, arm delay, shown reports, drafts.
{
  const u = await open('zh-CN', 'dark', [1280, 900], 'orb');
  const page = u.page;
  await startCall(page, threeTasks());
  await page.mouse.move(5, 5);
  await page.waitForTimeout(160);
  const emitPermission = (id, title, timeout_s = 600) => page.evaluate(({ id, title, timeout_s }) => {
    window.emitMock('live://event', { type: 'live.confirm.request', card: { id, kind: 'agent_permission', tool: 'agent_permission', requires_click: true, agent: { id: 'pi', name: 'Pi' }, action: 'execute', title, detail: 'rm -rf build', can_allow: true, timeout_s } });
  }, { id, title, timeout_s });
  const emitResolved = (id, status = 'confirmed') => page.evaluate(({ id, status }) => {
    window.emitMock('live://event', { type: 'live.confirm.resolved', id, status, reason: 'clicked' });
  }, { id, status });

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
  assert.ok(p1 && p1.pending === 'true' && p1.attention === 'true' && p1.pressed === 'false', 'blocked approval chip is flagged and not selected: ' + JSON.stringify(p1));
  assert.match(p1.status, /需要批准/);
  assert.equal(p1.detail, 'rm -rf build', 'blocked approval chip carries its command');
  assert.equal(await page.locator('.live-confirm-card[data-confirm-id="agent-perm-1"]').isVisible(), false, 'blocked approval card stays hidden while chip flags it');
  assert.equal(d.shownReports.includes('agent-perm-1'), false, 'a hidden approval is never reported as shown');

  // Hover/focus on the shown card or chip row blocks the swap; ending the interaction applies it promptly.
  await page.click('.live-task-chip[data-task-key="run:run-1"]');
  const cardBox = await page.locator('.live-overlay [data-deck-card="run:run-1"]').boundingBox();
  await page.mouse.move(cardBox.x + cardBox.width / 2, cardBox.y + cardBox.height / 2);
  await page.waitForTimeout(80);
  await emitPermission('agent-perm-2', 'npm test');
  await page.waitForTimeout(180);
  d = await deckState(page);
  assert.deepEqual(d.visibleCards, ['run:run-1'], 'hovering/focusing the shown card blocks auto-switch');
  const p2 = d.chips.find((c) => c.key === 'confirm:agent-perm-2');
  assert.ok(p2 && p2.pending === 'true' && p2.attention === 'true' && p2.pressed === 'false', 'hover-blocked approval chip is flagged');
  assert.equal(await page.locator('[data-deck-card="confirm:agent-perm-2"]').isVisible(), false, 'hover-blocked approval card is not under the pointer');
  await blurAndMoveAway(page);
  await page.waitForTimeout(240);
  d = await deckState(page);
  assert.deepEqual(d.visibleCards, ['confirm:agent-perm-1'], 'the deferred approvals open at once after the interaction, oldest waiting first');
  const selected = d.chips.find((c) => c.key === 'confirm:agent-perm-1');
  assert.ok(selected && selected.pressed === 'true' && selected.pending === 'true' && selected.attention === 'true', 'selected approval chip is marked and flagged');
  assert.equal(d.shownReports[d.shownReports.length - 1], 'agent-perm-1', 'the shown approval id is reported to the backend');
  assert.equal(d.shownReports.includes('agent-perm-2'), false, 'the newer hidden approval is not reported');
  const approve = await page.locator('.live-confirm-card[data-confirm-id="agent-perm-1"] [data-action="live-confirm-yes"]').boundingBox();
  assert.ok(approve && !(8 >= approve.x && 8 <= approve.x + approve.width && 8 >= approve.y && 8 <= approve.y + approve.height), 'approve button is not under the pointer');
  await waitArmed(page, 'confirm:agent-perm-1');
  const shownPerm1 = await page.locator('.live-confirm-card[data-confirm-id="agent-perm-1"]').innerText();
  assert.equal((shownPerm1.match(/rm -rf build/g) || []).length, 1, 'approval card shows the command once, not twice');
  const selectedPerm = d.chips.find((c) => c.key === 'confirm:agent-perm-1');
  const otherPerm = d.chips.find((c) => c.key === 'confirm:agent-perm-2');
  assert.equal(selectedPerm.detail, 'rm -rf build', 'approval chip carries its command');
  assert.equal(otherPerm.detail, 'npm test', 'the second approval chip carries its different command');
  assert.notEqual(selectedPerm.style.bg, otherPerm.style.bg, 'selected approval chip differs from the pending-approval colour');
  assertCircles(d, 'approval 1280');
  await page.screenshot({ path: resolve(out, '09-approval-flagged-orb-zh-dark.png') });

  // While a pending approval is shown, another approval arrives: stay on the shown approval, flag the new chip.
  await emitPermission('agent-perm-3', 'git push');
  await page.waitForTimeout(180);
  d = await deckState(page);
  assert.deepEqual(d.visibleCards, ['confirm:agent-perm-1'], 'shown pending approval is not replaced by another arrival');
  const p3 = d.chips.find((c) => c.key === 'confirm:agent-perm-3');
  assert.ok(p3 && p3.pending === 'true' && p3.attention === 'true', 'second approval chip is flagged');
  assert.equal(d.shownReports.includes('agent-perm-3'), false, 'hidden newer approval is not reported as shown');
  assert.equal(await page.locator('.live-confirm-card[data-confirm-id="agent-perm-3"]').isVisible(), false);

  // Answering/resolving the shown card advances to the next in priority order, but not under a pressed pointer;
  // the swapped-in button stays inert briefly so a click already on its way cannot approve it.
  const approve2 = await page.locator('.live-confirm-card[data-confirm-id="agent-perm-1"] [data-action="live-confirm-yes"]').boundingBox();
  await page.mouse.move(approve2.x + approve2.width / 2, approve2.y + approve2.height / 2);
  await page.waitForTimeout(60);
  await page.mouse.down();
  await page.waitForTimeout(40);
  await emitResolved('agent-perm-1');
  await page.waitForTimeout(120);
  d = await deckState(page);
  assert.equal(d.visibleCards.length, 0, 'pointer down on the card defers the auto-advance');
  assert.equal(d.chipRow.display, true, 'flagged chips stay visible after the shown card disappears');
  assert.ok(d.chips.some((c) => c.key === 'confirm:agent-perm-2' && c.pending === 'true'), 'remaining pending approval chip stays flagged');
  const confirmBefore = await page.evaluate(() => window.__mockLive.lastConfirm);
  await page.mouse.up();
  await page.waitForFunction(() => document.querySelector('.live-overlay [data-deck-card="confirm:agent-perm-2"]:not([hidden])')?.dataset.deckArmed === 'false', null, { timeout: 1500 });
  d = await deckState(page);
  assert.deepEqual(d.visibleCards, ['confirm:agent-perm-2'], 'after the press ends it advances to the next waiting approval in priority order');
  assert.equal(d.card.armed, 'false', 'the swapped-in card starts in the short arm delay');
  assert.equal(d.card.actionsInert, true, 'swapped-in actions are inert during the arm delay');
  const approve1 = await page.locator('.live-confirm-card[data-confirm-id="agent-perm-2"] [data-action="live-confirm-yes"]').boundingBox();
  await page.mouse.click(approve1.x + approve1.width / 2, approve1.y + approve1.height / 2);
  await page.waitForTimeout(60);
  assert.equal(await page.evaluate(() => window.__mockLive.lastConfirm), confirmBefore, 'a click already on its way during the swap hits nothing');
  d = await deckState(page);
  assert.deepEqual(d.visibleCards, ['confirm:agent-perm-2']);
  assert.equal(d.chips.find((c) => c.key === 'confirm:agent-perm-2')?.pending, 'true', 'the approval stays pending until armed and clicked');
  await waitArmed(page, 'confirm:agent-perm-2');
  d = await deckState(page);
  assert.equal(d.card.armed, 'true');
  assert.equal(d.card.actionsInert, false, 'actions arm after the short delay');

  // Draft survival for the task add-line field after switching through approvals and back.
  await page.click('.live-task-chip[data-task-key="run:run-1"]');
  await page.waitForTimeout(120);
  assert.equal(await page.locator('.live-agent-run[data-run="run-1"] [data-task-line-input]').inputValue(), '正在输入', 'task draft survives switching through approval cards');

  // Typing in the message box defers an arriving approval, then applies it as soon as focus leaves.
  await page.locator('#live-type-input').focus();
  await page.keyboard.type('typed while waiting');
  await emitPermission('agent-perm-msg', 'echo hi');
  await page.waitForTimeout(180);
  d = await deckState(page);
  assert.deepEqual(d.visibleCards, ['run:run-1'], 'typing in the message box keeps the shown card');
  assert.equal(await page.locator('#live-type-input').inputValue(), 'typed while waiting');
  assert.equal(d.chips.find((c) => c.key === 'confirm:agent-perm-msg')?.attention, 'true', 'message-box-blocked approval chip is flagged');
  assert.equal(d.shownReports.includes('agent-perm-msg'), false);
  await blurAndMoveAway(page);
  await page.waitForTimeout(240);
  d = await deckState(page);
  assert.deepEqual(d.visibleCards, ['confirm:agent-perm-msg'], 'the approval opens once typing ends');
  assert.equal(d.shownReports[d.shownReports.length - 1], 'agent-perm-msg');

  // Hovering the shown card blocks a swap; moving away applies it.
  await page.click('.live-task-chip[data-task-key="run:run-1"]');
  await blurAndMoveAway(page);
  const runBox2 = await page.locator('.live-overlay [data-deck-card="run:run-1"]').boundingBox();
  await page.mouse.move(runBox2.x + runBox2.width / 2, runBox2.y + runBox2.height / 2);
  await page.waitForTimeout(80);
  await emitPermission('agent-perm-hover', 'format disk');
  await page.waitForTimeout(180);
  d = await deckState(page);
  assert.deepEqual(d.visibleCards, ['run:run-1'], 'hovering the card blocks the new approval');
  assert.equal(d.chips.find((c) => c.key === 'confirm:agent-perm-hover')?.attention, 'true');
  await page.mouse.move(8, 8);
  await page.waitForTimeout(280);
  d = await deckState(page);
  assert.deepEqual(d.visibleCards, ['confirm:agent-perm-hover'], 'moving the pointer away applies the pending approval');

  // Draft survival for an agent_task proposal textarea across a switch.
  await page.evaluate(() => window.emitMock('live://event', { type: 'live.confirm.request', card: { id: 'agent-task-draft', kind: 'agent_task', tool: 'agent_task', requires_click: true, agent: { id: 'pi', name: 'Pi' }, task: 'Update the README live section and check that every link still works.', folder: 'F:\\Projects\\site', cloud: false } }));
  await page.waitForTimeout(180);
  d = await deckState(page);
  assert.deepEqual(d.visibleCards, ['confirm:agent-perm-hover'], 'a shown approval keeps its card when a task proposal arrives');
  await page.click('.live-task-chip[data-task-key="confirm:agent-task-draft"]');
  await page.waitForTimeout(120);
  d = await deckState(page);
  assert.deepEqual(d.visibleCards, ['confirm:agent-task-draft']);
  const draftBox = page.locator('[data-agent-draft="agent-task-draft"]');
  await draftBox.fill('改一下标题，再检查链接');
  await page.click('.live-task-chip[data-task-key="web:web-1"]');
  await page.waitForTimeout(120);
  assert.equal(await draftBox.isVisible(), false);
  await page.click('.live-task-chip[data-task-key="confirm:agent-task-draft"]');
  await page.waitForTimeout(120);
  assert.equal(await draftBox.inputValue(), '改一下标题，再检查链接', 'agent task draft survives switching chips');

  // Switching away clears the backend shown id; switching back reports it again (re-arms the speech guard).
  await page.click('.live-task-chip[data-task-key="run:run-1"]');
  await page.waitForTimeout(140);
  d = await deckState(page);
  assert.equal(d.shownReports[d.shownReports.length - 1], null, 'showing a task card clears the shown approval id');
  await page.click('.live-task-chip[data-task-key="confirm:agent-perm-3"]');
  await page.waitForTimeout(140);
  d = await deckState(page);
  assert.deepEqual(d.visibleCards, ['confirm:agent-perm-3']);
  assert.equal(d.shownReports[d.shownReports.length - 1], 'agent-perm-3');
  assert.equal(d.shownReports.filter((id) => id === 'agent-perm-3').length, 1);
  await page.click('.live-task-chip[data-task-key="run:run-1"]');
  await page.waitForTimeout(120);
  await page.click('.live-task-chip[data-task-key="confirm:agent-perm-3"]');
  await page.waitForTimeout(120);
  d = await deckState(page);
  assert.ok(d.shownReports.filter((id) => id === 'agent-perm-3').length >= 2, 'switching away and back reports the shown approval again');

  // Pending approvals remain visible in the chip row at 720x400 too.
  await page.click('.live-task-chip[data-task-key="run:run-1"]');
  await page.setViewportSize({ width: 720, height: 400 });
  await page.waitForTimeout(220);
  const narrow = await deckState(page);
  assert.ok(narrow.chipRow.display, 'approval chip row visible at 720x400');
  assert.ok(narrow.chips.some((c) => c.key.startsWith('confirm:') && c.pending === 'true' && c.attention === 'true'), 'pending approval chip visible at 720x400');
  assert.ok(narrow.top && narrow.top.display && narrow.status && narrow.status.display, 'header and status stay visible with an approval at 720x400');
  assert.ok(narrow.orb && narrow.orb.display && narrow.orb.insideRoom, 'orb stays visible with an approval at 720x400');
  assert.ok(narrow.type && narrow.type.display && narrow.typeInput && narrow.typeInput.display, 'one-line input stays visible with an approval at 720x400');
  // Many chips at 720x400 are bounded to one scrollable row so the card and call controls stay on screen.
  assert.ok(narrow.chipRow.rect.h <= 40, 'many-chip row is bounded to one row at 720x400: ' + JSON.stringify(narrow.chipRow));
  assert.ok(narrow.chipRow.sw <= narrow.chipRow.cw + 1, 'approval chips are not clipped horizontally at 720x400');
  for (const chip of narrow.chips) assert.ok(chip.rect.x >= narrow.chipRow.rect.x - 1 && chip.rect.right <= narrow.chipRow.rect.right + 1, 'approval chip fits horizontally at 720x400: ' + JSON.stringify(chip.rect));
  assert.ok(narrow.chipRow.sh > narrow.chipRow.ch + 1, 'overflowing chip rows scroll at 720x400: ' + JSON.stringify(narrow.chipRow));
  assert.ok(narrow.overlay.bottom - narrow.overlay.y >= 90 && narrow.center.y >= narrow.top.rect.bottom && narrow.dock.rect.bottom <= narrow.room.bottom + 1, 'card area and controls stay visible under many chips: ' + JSON.stringify({ overlay: narrow.overlay, center: narrow.center, dock: narrow.dock.rect, room: narrow.room }));
  const narrowStop = await page.locator('#live-stop-btn').boundingBox();
  assert.ok(narrowStop && narrowStop.y + narrowStop.height <= narrow.room.y + narrow.room.h + 1 && narrowStop.y >= narrow.room.y - 1, 'End control stays inside the room under many chips: ' + JSON.stringify(narrowStop));
  await page.click('.live-task-chip[data-task-key="web:web-1"]');
  await page.waitForTimeout(140);
  const narrowSwitched = await deckState(page);
  assert.deepEqual(narrowSwitched.visibleCards, ['web:web-1'], 'a scrolled chip still switches the shown card at 720x400');
  assert.ok(narrowSwitched.type.display && narrowSwitched.typeInput.display, 'message input stays visible after switching with many chips');
  const narrowStop2 = await page.locator('#live-stop-btn').boundingBox();
  assert.ok(narrowStop2 && narrowStop2.y + narrowStop2.height <= narrowSwitched.room.y + narrowSwitched.room.h + 1, 'End control stays visible after switching with many chips');
  await page.setViewportSize({ width: 1280, height: 900 });
  await page.waitForTimeout(160);
  u.done();
  await u.browser.close();
}

// 4b. A first approval arriving while typing with no shown card stays behind its flagged chip, then opens after blur.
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
  assert.equal(first.chips[0].attention, 'true');
  assert.equal(first.chips[0].pressed, 'false');
  assert.equal(await page.locator('.live-confirm-card[data-confirm-id="agent-first"]').isVisible(), false);
  assert.equal(await page.locator('#live-type-input').inputValue(), 'hello');
  await blurAndMoveAway(page);
  await page.waitForFunction(() => document.querySelector('.live-overlay [data-deck-card="confirm:agent-first"]:not([hidden])')?.dataset.deckArmed === 'false', null, { timeout: 1500 });
  const opened = await deckState(page);
  assert.deepEqual(opened.visibleCards, ['confirm:agent-first'], 'leaving the input opens the pending approval');
  assert.equal(opened.chipRow.hidden, true, 'with the one card shown there is no chip row');
  assert.equal(opened.card.armed, 'false', 'auto-opened card starts in its longer 600ms arm delay');
  assert.equal(opened.card.actionsInert, true);
  await page.waitForTimeout(200);
  const openedMid = await deckState(page);
  assert.equal(openedMid.card.armed, 'false', 'auto-opened card is still inert 200ms after opening');
  assert.equal(openedMid.card.actionsInert, true);
  await waitArmed(page, 'confirm:agent-first');
  u.done();
  await u.browser.close();
}

// 4c. Priority-order screenshot: two waiting approvals and one failed task.
{
  const u = await open('zh-CN', 'dark', [1280, 900], 'orb');
  const page = u.page;
  await startCall(page, {});
  await page.mouse.move(5, 5);
  await page.waitForTimeout(160);
  const emitPermission = (id, title) => page.evaluate(({ id, title }) => {
    window.emitMock('live://event', { type: 'live.confirm.request', card: { id, kind: 'agent_permission', tool: 'agent_permission', requires_click: true, agent: { id: 'pi', name: 'Pi' }, action: 'execute', title, detail: title, can_allow: true, timeout_s: 600 } });
  }, { id, title });
  await emitPermission('agent-perm-old', 'git status');
  await page.waitForTimeout(160);
  await emitPermission('agent-perm-new', 'npm test');
  await page.waitForTimeout(160);
  await page.evaluate(() => {
    const failed = { type: 'live.agent.status', agent: { id: 'pi', name: 'Pi' }, run_id: 'run-failed', state: 'failed', folder: 'F:\\Projects\\site', started_ms: Date.now() - 40000, access: 'ask', access_fallback: false, line: '', line_code: '', steps: 2, lines: [], error: 'exit status 1' };
    window.__mockLive.run = failed;
    window.emitMock('live://event', failed);
  });
  await page.waitForTimeout(240);
  const d = await deckState(page);
  assert.deepEqual(d.visibleCards, ['confirm:agent-perm-old'], 'the shown waiting approval stays while the second approval and failed task arrive');
  assert.deepEqual(d.chips.map((c) => c.key), ['confirm:agent-perm-old', 'confirm:agent-perm-new', 'run:run-failed'], 'chips follow priority: waiting approvals then the failed task');
  assert.ok(d.chips[0].pending === 'true' && d.chips[0].attention === 'true' && d.chips[0].pressed === 'true');
  assert.ok(d.chips[1].pending === 'true' && d.chips[1].attention === 'true' && d.chips[1].pressed === 'false');
  assert.ok(d.chips[2].failed === 'true' && d.chips[2].attention === 'true' && d.chips[2].pending === '');
  assert.match(d.chips[2].status, /没做成/);
  assert.equal((d.card.text.match(/git status/g) || []).length, 1, 'approval card shows git status once, not twice');
  assert.equal(d.chips[0].detail, 'git status', 'selected approval chip names its command');
  assert.equal(d.chips[1].detail, 'npm test', 'second approval chip names its command');
  assert.notEqual(d.chips[0].style.bg, d.chips[1].style.bg, 'selected chip is clearly different from the needs-approval colour');
  assertCircles(d, '10 approval');
  await waitArmed(page, 'confirm:agent-perm-old');
  await page.screenshot({ path: resolve(out, '10-two-approvals-failed-task-zh-dark.png') });
  await page.evaluate(() => window.emitMock('live://event', { type: 'live.confirm.resolved', id: 'agent-perm-old', status: 'declined', reason: 'clicked' }));
  await page.waitForTimeout(280);
  const next = await deckState(page);
  assert.deepEqual(next.visibleCards, ['confirm:agent-perm-new'], 'after the shown approval resolves it advances to the next waiting approval before the failed task');
  u.done();
  await u.browser.close();
}

// 4d. A late running web event never revives a finished card, and manual chip switches also arm buttons briefly.
{
  const u = await open('zh-CN', 'dark', [1280, 900], 'orb');
  const page = u.page;
  await startCall(page, threeTasks());
  await page.mouse.move(5, 5);
  await page.waitForTimeout(160);
  // Chip switch to web:web-1 carries the arm delay even though the previous delay had expired.
  await page.click('.live-task-chip[data-task-key="web:web-1"]');
  await page.waitForFunction(() => document.querySelector('.live-overlay [data-deck-card="web:web-1"]:not([hidden])')?.dataset.deckArmed === 'false', null, { timeout: 1500 });
  let d = await deckState(page);
  assert.deepEqual(d.visibleCards, ['web:web-1']);
  assert.equal(d.card.armed, 'false', 'a manual chip switch starts the arm delay');
  assert.equal(d.card.actionsInert, true, 'the swapped-in web Stop/Close actions are inert during the arm delay');
  await waitArmed(page, 'web:web-1');
  d = await deckState(page);
  assert.equal(d.card.armed, 'true');
  assert.equal(d.card.actionsInert, false);

  // Finished search card then a stale running add_line snapshot: it stays done and disappears from running tasks.
  await page.evaluate(() => window.emitMock('live://event', { type: 'live.web.status', id: 'web-2', query: 'Plinth Live task cards', host: 'api.search.brave.com', conversation_id: 'conv-tasks', started_ms: Date.now() - 13000, steps: 2, state: 'done', notes: ['只看第一条结果'] }));
  await page.waitForTimeout(120);
  await page.evaluate(() => window.emitMock('live://event', { type: 'live.web.status', id: 'web-2', query: 'Plinth Live task cards', host: 'api.search.brave.com', conversation_id: 'conv-tasks', started_ms: Date.now() - 13000, steps: 1, state: 'running', notes: [] }));
  await page.waitForTimeout(160);
  const chip = await deckState(page);
  const web2 = chip.chips.find((c) => c.key === 'web:web-2');
  assert.ok(web2 && /完成/.test(web2.status), 'finished search chip stays done after the stale running event: ' + JSON.stringify(web2));
  await page.click('.live-task-chip[data-task-key="web:web-2"]');
  await page.waitForFunction(() => document.querySelector('.live-overlay [data-deck-card="web:web-2"]:not([hidden])'), null, { timeout: 1500 });
  const state = await page.locator('.live-overlay [data-deck-card="web:web-2"]:not([hidden])').getAttribute('data-state');
  assert.equal(state, 'done', 'the stale running event does not revive a finished search card');

  // Closing a finished search removes it for good: a restore snapshot or late event cannot bring it back.
  await page.click('.live-overlay [data-deck-card="web:web-2"] [data-action="live-web-dismiss"]');
  await page.waitForTimeout(140);
  const dismissed = await deckState(page);
  assert.ok(!dismissed.chips.some((c) => c.key === 'web:web-2') && !dismissed.visibleCards.includes('web:web-2'), 'closed search card is gone');
  await page.evaluate(async () => {
    const m = await import('./js/live/call.js');
    const tasks = window.__mockLive.webs.map((t) => (t.id === 'web-2' ? { ...t, state: 'done', steps: 2, notes: ['只看第一条结果'] } : { ...t }));
    m.restoreFromStatus({ web_tasks: tasks });
  });
  await page.waitForTimeout(140);
  const restored = await deckState(page);
  assert.ok(!restored.chips.some((c) => c.key === 'web:web-2') && !restored.visibleCards.includes('web:web-2'), 'dismissed finished search does not return from a restore snapshot');
  await page.evaluate(() => window.emitMock('live://event', { type: 'live.web.status', id: 'web-2', query: 'Plinth Live task cards', host: 'api.search.brave.com', conversation_id: 'conv-tasks', started_ms: Date.now() - 13000, steps: 2, state: 'done', notes: ['只看第一条结果'] }));
  await page.waitForTimeout(120);
  const late = await deckState(page);
  assert.ok(!late.chips.some((c) => c.key === 'web:web-2') && !late.visibleCards.includes('web:web-2'), 'late event for a dismissed search stays gone');

  // A modal dialog covering a shown approval clears its shown report; closing re-reports it fresh.
  await page.mouse.move(5, 5);
  await page.evaluate(() => window.emitMock('live://event', { type: 'live.confirm.request', card: { id: 'agent-cover', kind: 'agent_permission', tool: 'agent_permission', requires_click: true, agent: { id: 'pi', name: 'Pi' }, action: 'execute', title: 'git status', detail: 'git status', can_allow: true, timeout_s: 600 } }));
  await page.waitForTimeout(220);
  let covered = await deckState(page);
  assert.deepEqual(covered.visibleCards, ['confirm:agent-cover'], 'approval card shown before opening a modal');
  assert.equal(covered.shownReports[covered.shownReports.length - 1], 'agent-cover');
  await page.click('[data-action="live-open-settings"]');
  await page.waitForFunction(() => !!document.querySelector('#dlg-live-settings[open]'), null, { timeout: 2000 });
  await page.waitForTimeout(160);
  covered = await deckState(page);
  assert.equal(covered.shownReports[covered.shownReports.length - 1], null, 'opening a modal clears the shown approval report');
  await page.keyboard.press('Escape');
  await page.waitForFunction(() => !document.querySelector('#dlg-live-settings')?.open, null, { timeout: 3000 });
  await page.waitForTimeout(260);
  covered = await deckState(page);
  assert.equal(covered.shownReports[covered.shownReports.length - 1], 'agent-cover', 'closing the modal reports the shown approval again');
  const beforeRenew = covered.shownReports.length;
  await page.evaluate(() => window.emitMock('live://event', { type: 'live.context_renewed', reason: 'context_full', attempt: 1, summary: '已压缩上下文' }));
  await page.waitForTimeout(180);
  covered = await deckState(page);
  assert.equal(covered.shownReports[covered.shownReports.length - 1], 'agent-cover', 'a context renewal re-reports the still-shown approval');
  assert.ok(covered.shownReports.length > beforeRenew, 'renewal issues a fresh shown report for the replacement model');
  u.done();
  await u.browser.close();
}

// 4e. Reading a task card keeps its scroll and focus when another task updates.
{
  const u = await open('zh-CN', 'dark', [1280, 900], 'orb');
  const page = u.page;
  const longReply = Array.from({ length: 60 }, (_, i) => `结果第 ${i + 1} 行：这是一段需要滚动阅读的长回复`).join('\n');
  const run = makeRun({ state: 'done', reply: longReply });
  await startCall(page, { run, webs: [makeWeb('web-1', '另一条搜索'), makeWeb('web-2', '已完成的搜索')] });
  await page.mouse.move(5, 5);
  await page.waitForTimeout(220);
  if (!(await deckState(page)).visibleCards.includes('run:run-1')) {
    await page.click('.live-task-chip[data-task-key="run:run-1"]');
    await page.waitForTimeout(200);
  }
  await page.evaluate(() => {
    const reply = document.querySelector('.live-overlay [data-deck-card="run:run-1"] .live-agent-reply');
    reply.scrollTop = reply.scrollHeight;
    reply.focus();
  });
  await page.waitForTimeout(80);
  const before = await page.evaluate(() => {
    const reply = document.querySelector('.live-overlay [data-deck-card="run:run-1"] .live-agent-reply');
    return { top: reply.scrollTop, max: reply.scrollHeight - reply.clientHeight, focused: document.activeElement === reply };
  });
  assert.ok(before.max > 0 && before.top > 0 && before.focused, 'finished reply is scrollable and focused: ' + JSON.stringify(before));
  await page.evaluate(() => window.emitMock('live://event', { type: 'live.web.status', id: 'web-1', query: '另一条搜索', host: 'api.search.brave.com', conversation_id: 'conv-tasks', started_ms: Date.now() - 13000, steps: 2, state: 'running', notes: ['补充一句'] }));
  await page.waitForTimeout(160);
  const after = await page.evaluate(() => {
    const reply = document.querySelector('.live-overlay [data-deck-card="run:run-1"] .live-agent-reply');
    return { top: reply.scrollTop, focused: document.activeElement === reply };
  });
  assert.equal(Math.round(after.top), Math.round(before.top), 'reply scroll position survives another search update');
  assert.equal(after.focused, true, 'focus inside the reply survives another search update');

  await page.evaluate(() => window.emitMock('live://event', { type: 'live.web.status', id: 'web-2', query: '已完成的搜索', host: 'api.search.brave.com', conversation_id: 'conv-tasks', started_ms: Date.now() - 1000, steps: 1, state: 'done', notes: [] }));
  await page.waitForTimeout(140);
  await page.click('.live-task-chip[data-task-key="web:web-2"]');
  await page.waitForFunction(() => document.querySelector('.live-overlay [data-deck-card="web:web-2"]:not([hidden]) [data-action="live-web-dismiss"]'), null, { timeout: 1500 });
  await waitArmed(page, 'web:web-2');
  await page.locator('.live-overlay [data-deck-card="web:web-2"] [data-action="live-web-dismiss"]').focus();
  await page.waitForTimeout(40);
  await page.evaluate(() => window.emitMock('live://event', { type: 'live.web.status', id: 'web-1', query: '另一条搜索', host: 'api.search.brave.com', conversation_id: 'conv-tasks', started_ms: Date.now() - 13000, steps: 3, state: 'running', notes: ['再补一句'] }));
  await page.waitForTimeout(160);
  const closeFocused = await page.evaluate(() => document.activeElement?.matches?.('.live-overlay [data-deck-card="web:web-2"] [data-action="live-web-dismiss"]') === true);
  assert.equal(closeFocused, true, 'focus on a finished search card Close button survives another card update');
  u.done();
  await u.browser.close();
}

// 4f. Typed answers keep the card token from when typing started; an auto-swapped card keeps a longer arm delay.
{
  const u = await open('zh-CN', 'dark', [1280, 900], 'orb');
  const page = u.page;
  await startCall(page, {});
  await page.mouse.move(5, 5);
  await page.waitForTimeout(120);
  const perm = (id, title) => page.evaluate(({ id, title }) => window.emitMock('live://event', { type: 'live.confirm.request', card: { id, kind: 'agent_permission', tool: 'agent_permission', requires_click: true, agent: { id: 'pi', name: 'Pi' }, action: 'execute', title, detail: title, can_allow: true, timeout_s: 600 } }), { id, title });
  await perm('agent-typed-a', 'git status');
  await waitArmed(page, 'confirm:agent-typed-a');
  let d = await deckState(page);
  assert.deepEqual(d.visibleCards, ['confirm:agent-typed-a']);
  const tokenA = d.shownTokens[d.shownReports.length - 1];
  assert.ok(tokenA != null, 'approval A was reported with a shown token');

  // Start typing while A is shown.
  await page.locator('#live-type-input').focus();
  await page.keyboard.type('好的');
  await page.waitForTimeout(60);
  // B arrives while typing; the deck keeps A shown and flags B's chip.
  await perm('agent-typed-b', 'npm test');
  await page.waitForTimeout(150);
  d = await deckState(page);
  assert.deepEqual(d.visibleCards, ['confirm:agent-typed-a'], 'typing keeps approval A shown when B arrives');
  assert.ok(d.chips.find((c) => c.key === 'confirm:agent-typed-b')?.pending === 'true');
  assert.equal(await page.locator('#live-type-input').inputValue(), '好的');

  // Leave the input (draft stays); A resolves and the deck auto-advances to B.
  await page.evaluate(() => document.activeElement?.blur());
  await page.evaluate(() => window.emitMock('live://event', { type: 'live.confirm.resolved', id: 'agent-typed-a', status: 'declined', reason: 'clicked' }));
  await page.waitForFunction(() => document.querySelector('.live-overlay [data-deck-card="confirm:agent-typed-b"]:not([hidden])')?.dataset.deckArmed === 'false', null, { timeout: 1500 });
  await page.waitForTimeout(220);
  d = await deckState(page);
  assert.deepEqual(d.visibleCards, ['confirm:agent-typed-b']);
  assert.equal(d.card.armed, 'false', 'an auto-swapped card keeps its longer arm delay at 220ms');
  assert.equal(d.card.actionsInert, true);
  const tokenB = d.shownTokens[d.shownReports.length - 1];
  assert.ok(tokenB != null && tokenB !== tokenA, 'approval B reported with a fresh shown token');
  await waitArmed(page, 'confirm:agent-typed-b');
  d = await deckState(page);
  assert.equal(d.card.armed, 'true');

  // Sending the draft started under A still carries A's token, not the newly shown B.
  await page.locator('#live-type-input').focus();
  await page.keyboard.press('Enter');
  await page.waitForTimeout(140);
  let sent = await page.evaluate(() => window.__mockLive.sendTexts.slice());
  assert.equal(sent.at(-1)?.text, '好的');
  assert.equal(sent.at(-1)?.token, tokenA, 'typed answer is bound to the card shown when typing started');
  assert.equal(await page.locator('#live-type-input').inputValue(), '');

  // Typing fresh while B is shown carries B's token.
  await page.keyboard.type('不用了');
  await page.keyboard.press('Enter');
  await page.waitForTimeout(140);
  sent = await page.evaluate(() => window.__mockLive.sendTexts.slice());
  assert.equal(sent.at(-1)?.text, '不用了');
  assert.equal(sent.at(-1)?.token, tokenB, 'typing started under B uses B token');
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
      const minScale = label === '720' ? 1 : 2;
      assert.ok(idle.canvas && idle.canvas.display && Number.isInteger(idle.canvas.scale) && idle.canvas.scale >= minScale, 'chan ' + label + ' idle: crisp sprite visible at its layout scale');
      assert.ok(idle.canvas.insideRoom && idle.canvas.insideMain, 'chan ' + label + ' idle: sprite whole');
      for (const ring of idle.rings) assert.ok(ring.insideModule && ring.insideRoom, 'chan ' + label + ' idle: ring whole');
      if (label === '1280') await page.screenshot({ path: resolve(out, '06-idle-chan-zh-dark.png') });
    }

    // Hang-up dialog with running tasks: Stop filled/focused/default, one short line, both choices.
    await startCall(page, threeTasks());
    if (avatar === 'chan') await waitWork(page, label === '720' ? 1 : 2);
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
