// Measures the idle Live page's CPU by rendering the real ui/ in Edge over CDP and sampling the
// whole msedge process tree with PowerShell (total, GPU process, renderer, browser). It alternates
// the old smooth orb animations ("before"), the shipped stepped ones ("after"), and any optional
// candidate step rates in alternating fresh page loads, then checks that hiding the window pauses every orb
// animation, drops GPU work to zero, resumes when visible, and that leaving Live removes the stage.
// Windows-only like the other real-Edge proofs; no app process, no model, no real user data.
//   PLINTH_PLAYWRIGHT_FROM=<file next to node_modules with playwright-core> node tools/measure-live-orb-cpu.mjs [seconds] [candidate-fps ...]
// Example comparing the shipped 20 fps against the candidate 30 fps:
//   node tools/measure-live-orb-cpu.mjs 7 30
import http from 'node:http';
import { spawn, execFileSync } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const desktop = path.join(here, '..');
const repo = path.join(desktop, '..', '..');
const ui = path.join(desktop, 'ui');
const design = path.join(repo, 'design');
const SECONDS = Math.max(4, Number(process.argv[2]) || 7);
const CYCLES = 3;
const EXTRA_FPS = [...new Set(process.argv.slice(3).map(Number).filter((n) => Number.isFinite(n) && n > 0))];
const require = createRequire(process.env.PLINTH_PLAYWRIGHT_FROM || path.join(design, 'mockups', 'package.json'));
const { chromium } = require('playwright-core');
const EDGE = process.env.PLINTH_EDGE || 'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe';
if (!existsSync(EDGE)) { console.error(`missing Edge at ${EDGE} (set PLINTH_EDGE)`); process.exit(2); }

const VENDOR = {
  'vendor/mockup.css': 'mockups/app.css',
  'vendor/tokens.css': 'tokens/tokens.css',
  'vendor/sprite.svg': 'icons/sprite.svg',
  'vendor/brand/favicon.svg': 'brand/icons/favicon.svg',
};
const TYPES = {
  '.html': 'text/html', '.js': 'text/javascript', '.mjs': 'text/javascript', '.css': 'text/css',
  '.json': 'application/json', '.svg': 'image/svg+xml', '.png': 'image/png', '.woff2': 'font/woff2',
};
const server = http.createServer((req, res) => {
  const url = new URL(req.url, 'http://127.0.0.1');
  let rel;
  try { rel = decodeURIComponent(url.pathname).slice(1) || 'index.html'; } catch { res.writeHead(400); res.end('bad path'); return; }
  const mapped = Object.hasOwn(VENDOR, rel) ? path.join(design, VENDOR[rel]) : path.resolve(ui, rel);
  const allowed = Object.hasOwn(VENDOR, rel)
    || mapped === ui || mapped.startsWith(`${ui}${path.sep}`);
  if (!allowed) { res.writeHead(403); res.end('forbidden'); return; }
  try {
    const body = readFileSync(mapped);
    res.writeHead(200, { 'content-type': TYPES[path.extname(mapped)] || 'application/octet-stream' });
    res.end(body);
  } catch { res.writeHead(404); res.end('not found'); }
});
await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
const origin = `http://127.0.0.1:${server.address().port}`;

const LIVE_STATUS = {
  engine: { component: { installed: true, supported: true, state: 'installed', version: 'o5.5', platform: 'windows-x64', download_bytes: 0, asset: null }, running: false, port: 0, pid: 0, params: null, model: '' },
  model: { installed: true, source: 'none', dir: 'x', missing: [] },
  voices: { selected: 'default', default: 'default', repo: 'r', items: [{ id: 'default', builtin: true, installed: true, bytes: 0 }] },
  session: null,
  defaults: { mode: 'full_gpu', full_gpu: true, n_cpu_moe: 0, no_mmap: false, ngl: 99, threads: 8, context: 32768, max_spoken_tokens: 24, threshold_gib: 27.5, vram_free_gb: 24, gpu: { index: 0, name: 'GPU', uuid: null, free_gib: 24 }, notes: [] },
  model_tiers: [], confirm_generation: 0, downloads: [],
  setup: { needed: false, ready: true, engine: { needed: false }, model: { needed: false }, pi: { needed: false }, voice: { needed: false }, total_bytes: 0, task: null },
  privacy: { loopback_only: true, audio_saved: false, frames_saved: false, logs_media: false },
};

function backend(status) {
  const settings = { theme: 'dark', ui_language: 'zh-CN', onboarding: { done: true }, presets: {}, update_mode: 'remind', update_endpoint: '' };
  window.events = {};
  window.__LIVE_STATUS = status;
  try { localStorage.setItem('plinth.live.avatar', 'orb'); } catch { /* storage blocked */ }
  const answers = {
    hardware_profile: { gpus: [] }, settings_get: settings, settings_set: settings, gateway_status: { listening: false },
    engine_list: [], engine_scan_list: { folders: [], env: [] }, library_list: [], logs_tail: [], metrics_snapshot: { available: false },
    update_status: { state: 'idle' }, task_active: [], download_history: [], download_active: [], instance_list: [], download_list: [],
    audio_hosts_status: { listening: false, transcriptions: { state: 'unconfigured' }, speech: { state: 'unconfigured' }, candidates: { engines: [], transcriptions: [], speech: [] } },
    live_history_list: [], live_agents: { agents: [], pending: [], folder: null, access: 'ask' }, pet_status: { visible: false, avatar: 'orb' },
    prompt_get: {}, prompts_get: { max: 4000, defaults: {}, custom: [], selected: {} },
  };
  window.__TAURI__ = {
    core: {
      async invoke(cmd, args) {
        if (cmd === 'live_status') return structuredClone(window.__LIVE_STATUS);
        if (cmd === 'instance_status') return { instance: { state: 'stopped' } };
        if (cmd in answers) return structuredClone(answers[cmd]);
        return {};
      },
    },
    event: { async listen(name, cb) { window.events[name] = (payload) => cb({ payload }); return () => {}; } },
  };
}

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const ps = (script) => execFileSync('powershell', ['-NoProfile', '-NonInteractive', '-Command', script], { encoding: 'utf8', timeout: 15000 }).trim();

function treeSample(root) {
  const script = `$all = Get-CimInstance Win32_Process | Select-Object ProcessId,ParentProcessId,Name,CommandLine; $ids = New-Object System.Collections.Generic.List[int]; $ids.Add(${root}); $changed=$true; while($changed){ $changed=$false; foreach($p in $all){ if($ids.Contains([int]$p.ParentProcessId) -and -not $ids.Contains([int]$p.ProcessId)){ $ids.Add([int]$p.ProcessId); $changed=$true } } }; $out=@(); foreach($id in $ids){ try { $pr=Get-Process -Id $id -ErrorAction Stop; $ci=$all|Where-Object{$_.ProcessId -eq $id}|Select-Object -First 1; $out += [pscustomobject]@{pid=$id; cpu=$pr.TotalProcessorTime.TotalMilliseconds; name=$pr.ProcessName; cmd=if($ci){[string]$ci.CommandLine}else{''}} } catch {} }; $out|ConvertTo-Json -Compress`;
  return JSON.parse(ps(script) || '[]');
}

async function measure(root, label, seconds = SECONDS) {
  const before = treeSample(root);
  const t0 = Date.now();
  await sleep(seconds * 1000);
  const after = treeSample(root);
  const wall = Date.now() - t0;
  const prev = new Map(before.map((x) => [x.pid, x]));
  let total = 0;
  const parts = [];
  for (const p of after) {
    const q = prev.get(p.pid);
    const delta = q ? p.cpu - q.cpu : p.cpu;
    total += delta;
    const kind = /--type=gpu-process/.test(p.cmd) ? 'gpu'
      : /--type=renderer/.test(p.cmd) ? 'renderer'
        : /--type=utility/.test(p.cmd) ? 'utility'
          : /--type=crashpad-handler/.test(p.cmd) ? 'crashpad' : 'browser';
    parts.push({ kind, d: delta });
  }
  const sum = (kind) => parts.filter((p) => p.kind === kind).reduce((s, p) => s + p.d, 0);
  const result = {
    label,
    total: total / wall * 100,
    gpu: sum('gpu') / wall * 100,
    renderer: sum('renderer') / wall * 100,
    browser: sum('browser') / wall * 100,
  };
  console.log(`${label.padEnd(18)} total ${result.total.toFixed(1)}%  gpu ${result.gpu.toFixed(1)}%  renderer ${result.renderer.toFixed(1)}%  browser ${result.browser.toFixed(1)}%`);
  return result;
}

const median = (list) => {
  const sorted = [...list].sort((a, b) => a - b);
  return sorted[Math.floor(sorted.length / 2)];
};

const profile = mkdtempSync(path.join(os.tmpdir(), 'plinth-orb-cpu-'));
const port = 9360 + Math.floor(Math.random() * 100);
const edge = spawn(EDGE, [
  '--headless=new', `--remote-debugging-port=${port}`, `--user-data-dir=${profile}`,
  '--no-first-run', '--no-default-browser-check', '--disable-extensions',
  '--disable-component-extensions-with-background-pages', '--disable-background-networking', '--disable-component-update', '--disable-sync', '--disable-default-apps',
  '--disable-features=Translate,MediaRouter,OptimizationHints,BackForwardCache', '--window-size=1280,900', 'about:blank',
], { stdio: 'ignore' });
let browser = null;
try {
  for (let i = 0; i < 80; i += 1) {
    try { browser = await chromium.connectOverCDP(`http://127.0.0.1:${port}`); break; } catch { await sleep(250); }
  }
  if (!browser) throw new Error(`could not attach to Edge at ${EDGE}`);
  const ctx = browser.contexts()[0];
  const page = ctx.pages()[0] || await ctx.newPage();
  await page.addInitScript(`(${backend.toString()})(${JSON.stringify(LIVE_STATUS)})`);
  await page.goto(`${origin}/index.html?noonb#/live`);
  await page.waitForSelector('.live-room', { timeout: 20000 });
  await page.evaluate(() => document.fonts.ready);
  await page.waitForTimeout(1500);
  const state = await page.evaluate(() => ({
    orb: document.querySelector('#live-stage')?.dataset.orb,
    avatar: document.querySelector('#live-stage')?.dataset.avatar,
    animations: document.getAnimations().map((a) => a.animationName),
  }));
  console.log('idle Live page:', JSON.stringify(state));
  if (state.orb !== 'idle' || state.avatar !== 'orb' || state.animations.length === 0) throw new Error('idle orb page did not load');

  const smoothCss = `
    .live-orb-ripple { animation: live-ripple 3.6s cubic-bezier(0.2, 0.6, 0.3, 1) infinite !important; }
    .live-orb-ripple.r2 { animation-delay: 1.2s !important; }
    .live-orb-ripple.r3 { animation-delay: 2.4s !important; }
    .live-room[data-orb="idle"] .live-orb-core { animation: live-breathe 4s var(--motion-ease-standard) infinite alternate !important; }
  `;
  const steppedCss = (fps) => {
    const core = Math.round(4 * fps);
    const ripple = Math.round(3.6 * fps);
    return `
      .live-orb-ripple { animation: live-ripple 3.6s steps(${ripple}, end) infinite !important; }
      .live-orb-ripple.r2 { animation-delay: 1.2s !important; }
      .live-orb-ripple.r3 { animation-delay: 2.4s !important; }
      .live-room[data-orb="idle"] .live-orb-core { animation: live-breathe 4s steps(${core}, end) infinite alternate !important; }
    `;
  };
  // Each mode gets a fresh load with its timing CSS injected before first paint, so no animation is
  // left running with a previous timing while the page is measured.
  let modeCss = '';
  let nav = 0;
  await page.route('**/index.html*', async (route) => {
    const response = await route.fetch();
    let body = await response.text();
    if (modeCss) body = body.replace('</head>', `<style id="orb-mode">
${modeCss}
</style>
</head>`);
    await route.fulfill({ response, body });
  });
  const loadMode = async (mode) => {
    modeCss = mode.key === 'before' ? smoothCss : mode.fps ? steppedCss(mode.fps) : '';
    nav += 1;
    // Unload the previous page first so no old renderer/bfcached animations are counted.
    await page.goto('about:blank');
    await page.waitForTimeout(200);
    await page.goto(`${origin}/index.html?noonb&m=${nav}#/live`);
    await page.waitForSelector('.live-room', { timeout: 20000 });
    await page.evaluate(() => document.fonts.ready);
    await page.waitForTimeout(1200);
    const ms = await page.evaluate(() => ({
      hidden: document.hidden,
      paused: document.querySelector('#live-stage')?.classList.contains('is-paused') ?? null,
      plays: document.getAnimations().map((a) => a.playState),
      timings: document.getAnimations().map((a) => a.effect.getKeyframes?.()[0]?.easing),
    }));
    const wantSteps = mode.key !== 'before';
    const stepsOk = ms.timings.length > 0 && ms.timings.every((t) => String(t).startsWith('steps(')) === wantSteps;
    if (ms.hidden || ms.paused || ms.plays.some((p) => p !== 'running') || !stepsOk) {
      throw new Error(`orb not running as expected for ${mode.label ?? mode.key}: ${JSON.stringify(ms)}`);
    }
  };
  const modes = [
    { key: 'before', label: 'smooth (before)' },
    { key: 'after', label: 'stepped 20fps (after)' },
    ...EXTRA_FPS.map((fps) => ({
      key: `${fps}fps`,
      fps,
      label: `${fps}fps (${Math.round(4 * fps)}/${Math.round(3.6 * fps)} steps)`,
    })),
  ];
  const results = Object.fromEntries(modes.map((m) => [m.key, []]));
  for (let cycle = 0; cycle < CYCLES; cycle += 1) {
    const order = cycle % 2 === 0 ? modes : [...modes].reverse();
    for (const mode of order) {
      await loadMode(mode);
      results[mode.key].push(await measure(edge.pid, `${mode.label} c${cycle + 1}`));
    }
  }
  await loadMode({ key: 'after' });
  // Off the Live page the orb stage is removed (and paused first), so no Live animation remains.
  await page.evaluate(() => { location.hash = '#/workspace'; });
  await page.waitForTimeout(900);
  const offLive = await page.evaluate(() => ({
    liveStage: !!document.querySelector('#live-stage'),
    liveAnims: document.getAnimations().filter((a) => /live-(breathe|ripple|spin|pulse)/.test(a.animationName)).length,
  }));
  console.log('off-Live page:', JSON.stringify(offLive));
  await page.evaluate(() => { location.hash = '#/live'; });
  await page.waitForSelector('.live-room', { timeout: 20000 });
  await page.waitForTimeout(700);

  // Hidden window: visibilitychange pauses every CSS animation; no GPU work should remain.
  await page.evaluate(() => {
    window.__forceHidden = true;
    Object.defineProperty(document, 'hidden', { configurable: true, get: () => window.__forceHidden === true });
    Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => (window.__forceHidden === true ? 'hidden' : 'visible') });
    document.dispatchEvent(new Event('visibilitychange'));
  });
  const paused = await page.evaluate(() => ({
    stagePaused: document.querySelector('#live-stage')?.classList.contains('is-paused') || false,
    plays: document.getAnimations().map((a) => `${a.animationName}:${a.playState}`),
  }));
  await page.waitForTimeout(300);
  const hidden = await measure(edge.pid, 'hidden (paused)');
  console.log('hidden pause:', JSON.stringify(paused));
  // Visible again: the same visibilitychange handler must remove the pause and resume every orb animation.
  await page.evaluate(() => {
    window.__forceHidden = false;
    document.dispatchEvent(new Event('visibilitychange'));
  });
  await page.waitForTimeout(500);
  const resumed = await page.evaluate(() => ({
    stagePaused: document.querySelector('#live-stage')?.classList.contains('is-paused') || false,
    plays: document.getAnimations().map((a) => `${a.animationName}:${a.playState}`),
  }));
  console.log('visible again:', JSON.stringify(resumed));
  const summary = new Map();
  for (const mode of modes) {
    const rows = results[mode.key];
    const total = median(rows.map((x) => x.total));
    const gpu = median(rows.map((x) => x.gpu));
    summary.set(mode.key, { total, gpu, rows });
    console.log(`median ${mode.label}: total ${total.toFixed(1)}%, gpu ${gpu.toFixed(1)}%`);
  }
  const before = summary.get('before');
  const after = summary.get('after');
  for (const mode of modes.filter((m) => m.fps)) {
    const row = summary.get(mode.key);
    console.log(`ratio ${mode.label} vs smooth: total ${(row.total / before.total).toFixed(2)}x, gpu ${(row.gpu / before.gpu).toFixed(2)}x (halves at <= 0.50x)`);
  }
  console.log(`ratio ${'stepped 20fps (after)'} vs smooth: total ${(after.total / before.total).toFixed(2)}x, gpu ${(after.gpu / before.gpu).toFixed(2)}x (halves at <= 0.50x)`);
  const ok = offLive.liveStage === false && offLive.liveAnims === 0
    && paused.stagePaused && paused.plays.length > 0 && paused.plays.every((p) => p.endsWith(':paused'))
    && resumed.stagePaused === false && resumed.plays.length > 0 && resumed.plays.every((p) => p.endsWith(':running'))
    && after.total <= before.total * 0.5 && after.gpu <= before.gpu * 0.5 && hidden.gpu < 1.5;
  console.log(ok ? 'PASS' : 'FAIL');
  if (!ok) process.exitCode = 1;
} finally {
  try { await browser?.close(); } catch { /* ignore */ }
  try { edge.kill(); } catch { /* ignore */ }
  server.close();
  try { rmSync(profile, { recursive: true, force: true }); } catch { /* ignore */ }
}
