// Real-window proof of the Plinth Live preset-voice picker in the real ui/ (Edge / WebView2 engine),
// backed by a stand-in backend: download, progress, cancel, error + info, ready, switch/restart,
// active-call lock, zh/en, light/dark and a narrow window. Saves screenshots and audits geometry.
//   PLINTH_PLAYWRIGHT_FROM=<playwright-core>/package.json node tools/proof-live-voices.mjs <outDir>
import assert from 'node:assert/strict';
import { mkdirSync } from 'node:fs';
import { resolve } from 'node:path';
import { openUi } from './ui-in-edge.mjs';

const out = resolve(process.argv[2] || 'tmp/live-voices');
const channel = process.argv[3] || 'msedge';
mkdirSync(out, { recursive: true });

function seed(cfg) {
  const VOICES = [
    ['default', 0], ['qingling', 230032140], ['xiyin', 302549260], ['lively_girl', 232821260],
    ['warm_female', 243977740], ['cool_female', 280236300], ['calm_male', 202140940],
    ['bright_male', 193773580], ['neutral', 266290700],
  ];
  const baseInvoke = window.__TAURI__.core.invoke.bind(window.__TAURI__.core);
  const now = Date.now();
  window.__mockVoice = {
    selected: cfg.selected || 'default',
    installed: new Set(cfg.installed || []),
    active: false,
    engineRunning: false,
    pid: 4200,
    seq: 0,
    lastStart: null,
  };
  window.__emitVoice = (payload) => {
    const fn = window.events['task://progress'];
    if (fn) fn(structuredClone(payload));
  };
  function status() {
    const v = window.__mockVoice;
    const component = { installed: true, supported: true, state: 'installed', kind: 'hybrid', hybrid: true, poly_exe: 'strata-poly.exe', bin_dir: 'bin', pinned_version: 'o5.5-93d02467', version: 'o5.5-93d02467', exe: 'llama-omni-server.exe', dir: 'engine', source: 'component', platform: 'windows-x64', license: null, download_bytes: 0, asset: null, dev_dir_env: 'PLINTH_LIVE_ENGINE_DIR' };
    const model = { installed: true, source: 'library', dir: 'models/voices', file: 'MiniCPM-o-5_5-FIT-Q4_K_S.gguf', model_file: 'MiniCPM-o-5_5-FIT-Q4_K_S.gguf', kind: 'fit', missing: [] };
    return {
      engine: { component, kind: 'hybrid', running: v.engineRunning, port: v.engineRunning ? 19095 : 0, pid: v.engineRunning ? v.pid : 0, poly_pid: null, poly_port: null, params: null, model: '' },
      model,
      model_tiers: [{ id: 'Q4_K_S', file: 'MiniCPM-o-5_5-FIT-Q4_K_S.gguf', bytes: 18391250208, exact: true, default: true, low_memory: false, fits: true, min_vram_gb: 8, recommended_vram_gb: 16, vram_hint: 'recommended', small_card_ram_gb: null, ram_hint_ok: null }],
      voices: {
        selected: v.selected, default: 'default', repo: 'SC117/Plinth-Live-Voices',
        items: VOICES.map(([id, bytes]) => ({ id, builtin: id === 'default', installed: id === 'default' || v.installed.has(id), bytes })),
      },
      session: v.active ? { active: true, input_mode: 'omni', port: 19095, model: 'MiniCPM-o-5_5-FIT-Q4_K_S.gguf', conversation_id: 'conv-voice', generation: 1 } : null,
      defaults: { mode: 'hybrid', full_gpu: false, n_cpu_moe: 0, no_mmap: false, ngl: 0, threads: 8, context: 65536, context_auto: true, context_choices: [16384, 32768, 65536, 131072, 262144], context_headroom_mib: 3980, context_cost: { fixed_mib: 63, bytes_per_token: 10714 }, max_vram_mib: 8192, ram_experts_mib: 4096, gpu: { index: 0, name: 'NVIDIA GeForce RTX 5080', free_gib: 15.5, total_gib: 16 }, notes: [] },
      confirm_generation: 0, downloads: [], privacy: { loopback_only: true, audio_saved: false, frames_saved: false, logs_media: false },
    };
  }
  const msg = (code, params = {}) => JSON.stringify({ code, params });
  const handlers = {
    live_status: () => status(),
    live_set_voice: (req) => {
      if (window.__mockVoice.active) throw msg('live_call_active', { detail: req.id });
      window.__mockVoice.selected = req.id;
      return status();
    },
    live_voice_download: (req) => {
      const v = window.__mockVoice;
      if (v.installed.has(req.id)) return { status: 'present', voice: req.id };
      const taskId = `voice-${req.id}-${++v.seq}`;
      const bytes = (VOICES.find(([id]) => id === req.id) || [null, 0])[1];
      return { status: 'started', task_id: taskId, voice: req.id, repo: 'SC117/Plinth-Live-Voices', bytes_total: bytes };
    },
    download_cancel: () => ({ ok: true }),
    live_start: (req) => {
      const v = window.__mockVoice;
      v.active = true; v.engineRunning = true; v.pid += 1;
      v.lastStart = { voice: v.selected, params: req.params, pid: v.pid };
      const hit = (name, payload) => { const fn = window.events[name]; if (fn) fn(structuredClone(payload)); };
      hit('live://event', { type: 'live.started', input_mode: 'omni', port: 19095, pid: v.pid, kind: 'hybrid', model: 'MiniCPM-o-5_5-FIT-Q4_K_S.gguf', voice: v.selected, params: {}, generation: v.pid, conversation_id: 'conv-voice' });
      hit('live://event', { type: 'live.status', state: 'starting_engine' });
      hit('live://event', { type: 'live.status', state: 'connecting' });
      setTimeout(() => hit('live://event', { type: 'session.created' }), 15);
      return status();
    },
    live_stop: () => {
      const v = window.__mockVoice;
      v.active = false; v.engineRunning = false;
      const fn = window.events['live://event']; if (fn) fn({ type: 'live.stopped', reason: 'stopped' });
      return status();
    },
    live_stop_choice: () => {
      const v = window.__mockVoice;
      v.active = false; v.engineRunning = false;
      const fn = window.events['live://event']; if (fn) fn({ type: 'live.stopped', reason: 'stopped' });
      return status();
    },
    live_append_audio: () => ({ ok: true }),
    live_send_text: () => ({ ok: true }),
    live_set_typing: () => ({ ok: true }),
    live_barge_in: () => ({ ok: true, expired: [] }),
    live_confirm: (req) => ({ ok: true }),
    live_confirm_shown: (req) => {
      const id = req && req.id || null;
      if (window.__mockLive) {
        if (!Array.isArray(window.__mockLive.shownReports)) window.__mockLive.shownReports = [];
        window.__mockLive.shownReports.push(id);
      }
      return { ok: true, shown: id };
    },
    live_history_list: () => [],
    live_agents: () => ({ folder: null, access: 'ask', agents: [], pending: [] }),
  };
  window.__TAURI__.core.invoke = async (cmd, args) => {
    if (Object.hasOwn(handlers, cmd)) return handlers[cmd](args?.req || {});
    return baseInvoke(cmd, args);
  };
  void now;
}

const shots = [];
const findings = [];
async function audit(u, name) {
  const list = await u.page.evaluate(() => {
    const out = [];
    const dlg = document.querySelector('#dlg-live-settings[open]');
    const box = document.querySelector('#live-voice-box');
    if (!dlg || !box) { out.push('voice box or open settings missing'); return out; }
    const panel = box.querySelector('.live-voice-panel');
    const sel = box.querySelector('#live-voice');
    const vis = (el) => el && el.checkVisibility({ opacityProperty: true, visibilityProperty: true });
    const r = (el) => el.getBoundingClientRect();
    const checkW = (label, el) => {
      if (!el) return;
      if (r(el).width < 1 || r(el).height < 1) out.push(`${label} has no size`);
      if (el.scrollWidth > el.clientWidth + 1) out.push(`${label} clipped-x ${el.scrollWidth}>${el.clientWidth}`);
      if (r(el).right > innerWidth + 1 || r(el).left < -1) out.push(`${label} outside viewport ${Math.round(r(el).left)}..${Math.round(r(el).right)}`);
    };
    checkW('dialog', dlg); checkW('voice-panel', panel); checkW('voice-select', sel);
    const dr = r(dlg), pr = r(panel);
    if (pr.right > dr.right + 1 || pr.left < dr.left - 1) out.push(`voice panel outside dialog: ${Math.round(pr.left)}..${Math.round(pr.right)} vs ${Math.round(dr.left)}..${Math.round(dr.right)}`);
    if (vis(sel)) {
      const sr = r(sel);
      if (sr.height < 30) out.push(`voice select short ${Math.round(sr.height)}`);
    }
    for (const b of [...box.querySelectorAll('button')].filter(vis)) {
      const br = r(b);
      if (br.height < 31 || br.width < 31) out.push(`voice button target ${Math.round(br.width)}x${Math.round(br.height)} ${b.dataset.action || b.className}`);
      if (br.right > dr.right + 1) out.push(`voice button outside dialog ${b.dataset.action || ''}`);
    }
    const line = box.querySelector('.live-row-line');
    if (!line || !line.textContent.trim()) out.push('restart line missing');
    return out;
  });
  if (list.length) { findings.push({ name, list }); console.log(`AUDIT ${name}: ${list.join(' | ')}`); }
}
async function shot(u, name) {
  await u.page.waitForTimeout(160);
  const file = resolve(out, `${name}.png`);
  await u.page.screenshot({ path: file });
  shots.push(file);
  await audit(u, name);
}
async function open(lang, theme, size, fixture = {}) {
  const u = await openUi({
    channel, viewport: { width: size[0], height: size[1] }, hash: '#/live',
    seed, seedArg: fixture, args: ['--disable-gpu'], headless: false,
  });
  u.page.on('pageerror', (e) => console.log('PAGEERR', lang, theme, e.message));
  u.page.on('console', (m) => { if (m.type() === 'error') console.log('CONSOLE', lang, theme, m.text()); });
  await u.lang(lang);
  await u.theme(theme);
  await u.page.waitForTimeout(200);
  return u;
}
async function closeSettings(u) {
  if (await u.page.locator('#dlg-live-settings[open]').count()) {
    await u.page.click('#dlg-live-settings [data-action="dlg-close"]');
    await u.page.waitForSelector('#dlg-live-settings[open]', { state: 'detached' }).catch(() => {});
    await u.page.waitForTimeout(100);
  }
}
async function openSettings(u) {
  if (!(await u.page.locator('#dlg-live-settings[open]').count())) {
    await u.page.click('[data-action="live-open-settings"]');
    await u.page.waitForSelector('#dlg-live-settings[open]');
  }
  await u.page.waitForSelector('#live-voice');
  await u.page.evaluate(() => { const d = document.querySelector('#dlg-live-settings'); if (d) d.scrollTop = 0; });
  await u.page.waitForTimeout(120);
}
const progress = (u, id, state, extra = {}) => u.page.evaluate(({ id, state, extra }) => {
  window.__emitVoice({ task_id: `voice-${id}-1`, kind: 'live_voice', step: 'download', state, voice_id: id, ts_ms: Date.now(), ...extra });
}, { id, state, extra });
const markInstalled = (u, id) => u.page.evaluate((id) => window.__mockVoice.installed.add(id), id);

/* ---------- en / light / wide: default, progress, cancel, error + info, retry, ready ---------- */
{
  const u = await open('en', 'light', [1280, 900], { selected: 'default', installed: [] });
  await openSettings(u);
  assert.equal(await u.page.locator('#live-voice option').count(), 9, 'built-in default + 8 presets');
  assert.equal(await u.page.locator('#live-voice').inputValue(), 'default');
  assert.equal(await u.page.locator('#live-voice').isDisabled(), false, 'voice picker enabled before a call');
  await shot(u, '01-voice-default-en-light');

  await u.page.selectOption('#live-voice', 'qingling');
  await u.page.waitForSelector('#live-voice-box .live-download-row');
  const taskId = await u.page.locator('[data-action="live-voice-cancel"]').getAttribute('data-id');
  await progress(u, 'qingling', 'running', { task_id: taskId, pct: 0.42, bytes_done: 96600000, bytes_total: 230032140, rate_bps: 18200000 });
  await shot(u, '02-voice-progress-en-light');
  await u.page.click('[data-action="live-voice-cancel"]');
  await progress(u, 'qingling', 'cancelled', { task_id: taskId });
  await u.page.waitForSelector('#live-voice-box [data-action="live-voice-download"]');
  await shot(u, '03-voice-cancelled-en-light');

  await u.page.click('#live-voice-box [data-action="live-voice-download"]');
  await u.page.waitForSelector('#live-voice-box .live-download-row');
  const taskId2 = await u.page.locator('[data-action="live-voice-cancel"]').getAttribute('data-id');
  await progress(u, 'qingling', 'error', { task_id: taskId2, error: 'Network error: connection reset by peer (mirror hf-mirror.com)' });
  await u.page.waitForSelector('#live-voice-box [data-action="live-voice-download"]');
  await shot(u, '04-voice-error-en-light');
  await u.page.click('#live-voice-box [role="alert"] .live-info-btn');
  await u.page.waitForSelector('#live-voice-box [role="alert"] .live-info-card:not([hidden])');
  await shot(u, '05-voice-error-info-en-light');
  await closeSettings(u);
  await u.page.waitForTimeout(120);
  if (await u.page.locator('#dlg-live-settings[open]').count() === 0) await openSettings(u);

  await u.page.click('#live-voice-box [data-action="live-voice-download"]');
  await u.page.waitForSelector('#live-voice-box .live-download-row');
  const taskId3 = await u.page.locator('[data-action="live-voice-cancel"]').getAttribute('data-id');
  await progress(u, 'qingling', 'running', { task_id: taskId3, pct: 0.84, bytes_done: 193000000, bytes_total: 230032140, rate_bps: 21000000 });
  await markInstalled(u, 'qingling');
  await progress(u, 'qingling', 'done', { task_id: taskId3, pct: 1, bytes_done: 230032140, bytes_total: 230032140 });
  await u.page.waitForFunction(() => document.querySelector('#live-voice-box')?.textContent.includes('Downloaded'));
  await shot(u, '06-voice-ready-en-light');

  // Switch to an already-installed voice: no download, ready immediately.
  await markInstalled(u, 'xiyin');
  await u.page.selectOption('#live-voice', 'xiyin');
  await u.page.waitForFunction(() => document.querySelector('#live-voice')?.value === 'xiyin' && document.querySelector('#live-voice-box')?.textContent.includes('Downloaded'));
  await shot(u, '07-voice-switch-ready-en-light');

  // Start a call with xiyin; during the call the picker is disabled with the restart line visible.
  await closeSettings(u);
  await u.page.click('#live-start-btn');
  await u.page.waitForFunction(() => window.__mockVoice.active === true);
  await u.page.waitForSelector('#live-stage.is-live');
  assert.equal(await u.page.evaluate(() => window.__mockVoice.lastStart.voice), 'xiyin');
  await openSettings(u);
  assert.equal(await u.page.locator('#live-voice').isDisabled(), true, 'voice picker disabled while a call is active');
  await shot(u, '08-voice-active-disabled-en-light');

  // Stop, change voice to cool_female, start again: new engine pid and new voice.
  await closeSettings(u);
  await u.page.click('#live-stop-btn');
  await u.page.waitForFunction(() => window.__mockVoice.active === false && document.querySelector('#live-stage')?.dataset.active === 'false');
  await u.page.waitForTimeout(200);
  await openSettings(u);
  await u.page.waitForFunction(() => document.querySelector('#live-voice') && !document.querySelector('#live-voice').disabled);
  assert.equal(await u.page.locator('#live-voice').isDisabled(), false, 'voice picker re-enabled after stopping the call');
  await markInstalled(u, 'cool_female');
  await u.page.selectOption('#live-voice', 'cool_female');
  await u.page.waitForFunction(() => document.querySelector('#live-voice')?.value === 'cool_female' && !document.querySelector('#live-voice').disabled);
  await shot(u, '09-voice-switched-cool-en-light');
  await closeSettings(u);
  await u.page.click('#live-start-btn');
  await u.page.waitForFunction(() => window.__mockVoice.active === true && window.__mockVoice.lastStart.voice === 'cool_female');
  const restart = await u.page.evaluate(() => ({ ...window.__mockVoice.lastStart }));
  assert.equal(restart.voice, 'cool_female');
  assert.equal(restart.pid, 4202, 'second call restarted the engine with a new pid');
  await openSettings(u);
  await shot(u, '10-voice-after-restart-active-en-light');
  u.done();
  await u.browser.close();
}

/* ---------- zh / dark / wide: progress, error, ready, active ---------- */
{
  const u = await open('zh-CN', 'dark', [1280, 900], { selected: 'default', installed: [] });
  await openSettings(u);
  assert.match(await u.page.locator('#live-voice-box').innerText(), /更换音色会重启引擎/);
  assert.equal(await u.page.locator('#live-voice option').first().innerText(), '内置默认');
  await shot(u, '11-voice-default-zh-dark');
  await u.page.selectOption('#live-voice', 'lively_girl');
  await u.page.waitForSelector('#live-voice-box .live-download-row');
  const taskId = await u.page.locator('[data-action="live-voice-cancel"]').getAttribute('data-id');
  await progress(u, 'lively_girl', 'running', { task_id: taskId, pct: 0.65, bytes_done: 151000000, bytes_total: 232821260, rate_bps: 19400000 });
  await shot(u, '12-voice-progress-zh-dark');
  await progress(u, 'lively_girl', 'error', { task_id: taskId, error: '下载校验失败：SHA-256 不匹配' });
  await u.page.waitForSelector('#live-voice-box [data-action="live-voice-download"]');
  await shot(u, '13-voice-error-zh-dark');
  await u.page.click('#live-voice-box [data-action="live-voice-download"]');
  await u.page.waitForSelector('#live-voice-box .live-download-row');
  const taskId2 = await u.page.locator('[data-action="live-voice-cancel"]').getAttribute('data-id');
  await markInstalled(u, 'lively_girl');
  await progress(u, 'lively_girl', 'done', { task_id: taskId2, pct: 1, bytes_done: 232821260, bytes_total: 232821260 });
  await u.page.waitForFunction(() => document.querySelector('#live-voice-box')?.textContent.includes('已下载'));
  await shot(u, '14-voice-ready-zh-dark');
  await closeSettings(u);
  await u.page.click('#live-start-btn');
  await u.page.waitForFunction(() => window.__mockVoice.active === true);
  await openSettings(u);
  assert.equal(await u.page.locator('#live-voice').isDisabled(), true);
  await shot(u, '15-voice-active-disabled-zh-dark');
  u.done();
  await u.browser.close();
}

/* ---------- dark / en and light / zh ready states ---------- */
{
  const u = await open('en', 'dark', [1280, 900], { selected: 'warm_female', installed: ['warm_female'] });
  await openSettings(u);
  await shot(u, '16-voice-ready-en-dark');
  u.done();
  await u.browser.close();
}
{
  const u = await open('zh-CN', 'light', [1280, 900], { selected: 'neutral', installed: ['neutral'] });
  await openSettings(u);
  await shot(u, '17-voice-ready-zh-light');
  u.done();
  await u.browser.close();
}

/* ---------- narrow window (480 x 800): progress, error, ready, active ---------- */
{
  const u = await open('en', 'light', [480, 800], { selected: 'default', installed: [] });
  await openSettings(u);
  await shot(u, '18-voice-narrow-default-en-light');
  await u.page.selectOption('#live-voice', 'qingling');
  await u.page.waitForSelector('#live-voice-box .live-download-row');
  const taskId = await u.page.locator('[data-action="live-voice-cancel"]').getAttribute('data-id');
  await progress(u, 'qingling', 'running', { task_id: taskId, pct: 0.37, bytes_done: 85000000, bytes_total: 230032140, rate_bps: 16500000 });
  await shot(u, '19-voice-narrow-progress-en-light');
  await progress(u, 'qingling', 'error', { task_id: taskId, error: 'Network error: connection reset by peer (mirror hf-mirror.com)' });
  await u.page.waitForSelector('#live-voice-box [data-action="live-voice-download"]');
  await shot(u, '20-voice-narrow-error-en-light');
  u.done();
  await u.browser.close();
}
{
  const u = await open('zh-CN', 'dark', [480, 800], { selected: 'xiyin', installed: ['xiyin'] });
  await openSettings(u);
  await shot(u, '21-voice-narrow-ready-zh-dark');
  await closeSettings(u);
  await u.page.click('#live-start-btn');
  await u.page.waitForFunction(() => window.__mockVoice.active === true);
  await openSettings(u);
  await shot(u, '22-voice-narrow-active-zh-dark');
  u.done();
  await u.browser.close();
}

console.log(`\n${shots.length} screenshots in ${out}`);
if (findings.length) {
  console.log(`${findings.length} screenshots had geometry findings`);
  process.exitCode = 1;
}
