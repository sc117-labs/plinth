// Real-window proof for the one centred Live stage across sizes and languages:
// 1024x700, 1280x800, 1920x1080 and 720x400 narrow, en light and zh-CN dark, for missing,
// downloading, paused, failed and ready. Saves two frames one second apart per state/size to show
// the orb breathing/rippling (or the progress ring moving). Uses isolated profiles/libraries, a
// local fake registry with tiny GGUF files, a fake engine folder and a compatible fake local Pi;
// no GPU and no real download.
//
//   cargo build -p plinth-desktop --features custom-protocol
//   cd crates/plinth-desktop && PLINTH_PLAYWRIGHT_FROM=<a file next to playwright-core> node tools/proof-live-stage.mjs [outDir]
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launch } from './drive.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const repo = path.resolve(here, '../../..');
const out = path.resolve(process.argv[2] || path.join(here, '..', 'screenshots', 'live-setup-first', 'stage'));
mkdirSync(out, { recursive: true });
const base = mkdtempSync(path.join(process.env.PLINTH_TMP || os.tmpdir(), 'plinth-live-stage-'));
const exe = process.env.PLINTH_EXE || path.join(repo, 'target', 'debug', 'plinth-desktop.exe');
if (!existsSync(exe)) { console.error(`missing ${exe}: build it first`); process.exit(2); }

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let passed = 0, problems = 0;
const check = (name, ok, detail = '') => {
  if (ok) { passed += 1; console.log(`ok   ${name}`); }
  else { problems += 1; console.log(`FAIL ${name}${detail ? `  -- ${detail}` : ''}`); }
};
const SIZES = [
  ['1024x700', 1024, 700],
  ['1280x800', 1280, 800],
  ['1920x1080', 1920, 1080],
  ['narrow-720x400', 720, 400],
];
const DISPLAYS = [
  ['en-light', 'en', 'light'],
  ['zh-dark', 'zh-CN', 'dark'],
];
const REV = 'f0e75ebe7854ab8b4bb1455212127e2c04110512';
const REPO = 'SC117/MiniCPM-o-5_5-FIT-GGUF';
const MAINS = [
  'MiniCPM-o-5_5-FIT-Q4_K_S.gguf',
  'MiniCPM-o-5_5-FIT-Q3_K_M.gguf',
  'MiniCPM-o-5_5-FIT-Q4_K_M.gguf',
  'MiniCPM-o-5_5-FIT-Q5_K_M.gguf',
  'MiniCPM-o-5_5-FIT-Q6_K.gguf',
];
const Q8 = [
  'Q8_0/vision/MiniCPM-o-5_5-vision-Q8_0.gguf',
  'Q8_0/audio/MiniCPM-o-5_5-audio-Q8_0.gguf',
  'Q8_0/tts/MiniCPM-o-5_5-tts-Q8_0.gguf',
  'Q8_0/tts/MiniCPM-o-5_5-projector-Q8_0.gguf',
  'Q8_0/token2wav-gguf/flow_matching.gguf',
  'Q8_0/token2wav-gguf/encoder.gguf',
  'Q8_0/token2wav-gguf/flow_extra.gguf',
  'Q8_0/token2wav-gguf/causal_hift.gguf',
  'Q8_0/token2wav-gguf/prompt_cache.gguf',
];
const COMPONENTS = [
  'audio/MiniCPM-o-5_5-audio-F16.gguf',
  'vision/MiniCPM-o-5_5-vision-F16.gguf',
  'tts/MiniCPM-o-5_5-tts-F16.gguf',
  'tts/MiniCPM-o-5_5-projector-F16.gguf',
  'token2wav-gguf/encoder.gguf',
  'token2wav-gguf/flow_matching.gguf',
  'token2wav-gguf/flow_extra.gguf',
  'token2wav-gguf/causal_hift.gguf',
  'token2wav-gguf/prompt_cache.gguf',
];

function buildGguf(pad, fill) {
  const chunks = [];
  const u32 = (n) => { const b = Buffer.alloc(4); b.writeUInt32LE(n); chunks.push(b); };
  const u64 = (n) => { const b = Buffer.alloc(8); b.writeBigUInt64LE(BigInt(n)); chunks.push(b); };
  const str = (s) => { u64(Buffer.byteLength(s)); chunks.push(Buffer.from(s)); };
  const kvStr = (k, v) => { str(k); u32(8); str(v); };
  const kvU32 = (k, v) => { str(k); u32(4); u32(v); };
  chunks.push(Buffer.from('GGUF'));
  u32(3); u64(1); u64(9);
  kvStr('general.architecture', 'llama');
  kvStr('general.name', 'FakeMiniCPM');
  kvU32('general.file_type', 15);
  kvU32('llama.block_count', 2);
  kvU32('llama.embedding_length', 64);
  kvU32('llama.context_length', 4096);
  kvU32('llama.attention.head_count', 2);
  kvU32('llama.attention.head_count_kv', 1);
  kvU32('llama.feed_forward_length', 128);
  str('blk.0.attn_q.weight'); u32(2); u64(4); u64(4); u32(0); u64(0);
  let head = Buffer.concat(chunks);
  head = Buffer.concat([head, Buffer.alloc((32 - (head.length % 32)) % 32, 0)]);
  return pad > 0 ? Buffer.concat([head, Buffer.alloc(pad, fill)]) : head;
}

function makeModelFiles() {
  const files = new Map();
  for (const [i, main] of MAINS.entries()) files.set(main, buildGguf(3 * 1024 * 1024, 0x41 + i));
  Q8.forEach((p, i) => files.set(p, buildGguf(40 + i, 0x50 + i)));
  const meta = {};
  for (const [p, buf] of files) meta[p] = { size: buf.length, sha: createHash('sha256').update(buf).digest('hex') };
  return { files, meta };
}

/** Local fake HF endpoint; `holdMainAfter` stalls the main file at a fixed byte count until released/cancelled. */
function startServer(model, { holdMainAfter = null } = {}) {
  const state = { requests: [], release: null };
  const server = http.createServer(async (req, res) => {
    const url = new URL(req.url, 'http://127.0.0.1');
    const pathname = decodeURIComponent(url.pathname);
    state.requests.push(pathname);
    if (req.method === 'GET' && pathname.includes('/api/models/') && pathname.includes('/tree/')) {
      const tree = Object.entries(model.meta).map(([p, m]) => ({ type: 'file', path: p, size: m.size, lfs: { oid: m.sha, size: m.size } }));
      const body = JSON.stringify(tree);
      res.writeHead(200, { 'content-type': 'application/json', 'content-length': Buffer.byteLength(body) });
      res.end(body);
      return;
    }
    const prefix = `/${REPO}/resolve/${REV}/`;
    if ((req.method === 'GET' || req.method === 'HEAD') && pathname.startsWith(prefix)) {
      const rel = pathname.slice(prefix.length);
      const body = model.files.get(rel);
      if (!body) { res.writeHead(404); res.end(); return; }
      let start = 0, end = body.length - 1, status = 200;
      if (req.headers.range) {
        const m = /^bytes=(\d+)-(\d*)$/.exec(req.headers.range);
        if (m) { start = Number(m[1]); end = m[2] === '' ? body.length - 1 : Math.min(Number(m[2]), body.length - 1); status = 206; }
      }
      if (start > end || start >= body.length) { res.writeHead(416, { 'content-range': `bytes */${body.length}` }); res.end(); return; }
      const slice = body.subarray(start, end + 1);
      const headers = { 'content-length': slice.length, 'accept-ranges': 'bytes', 'content-type': 'application/octet-stream' };
      if (status === 206) headers['content-range'] = `bytes ${start}-${end}/${body.length}`;
      res.writeHead(status, headers);
      if (req.method === 'HEAD') { res.end(); return; }
      let at = 0, held = false;
      res.on('close', () => { if (held) state.release = true; });
      const pump = async () => {
        while (at < slice.length) {
          if (res.destroyed) return;
          if (holdMainAfter != null && MAINS.includes(rel) && at >= holdMainAfter && !held) {
            held = true;
            await new Promise((resolve) => {
              const timer = setInterval(() => {
                if (state.release || res.destroyed) { clearInterval(timer); resolve(); }
              }, 50);
            });
            if (res.destroyed) return;
          }
          const piece = slice.subarray(at, Math.min(at + 64 * 1024, slice.length));
          at += piece.length;
          res.write(piece);
          await new Promise((r) => setImmediate(r));
        }
        res.end();
      };
      pump();
      return;
    }
    if (pathname === `/api/models/${REPO}`) { res.writeHead(404); res.end(); return; }
    res.writeHead(404);
    res.end();
  });
  return new Promise((resolve) => {
    server.listen(0, '127.0.0.1', () => {
      const url = `http://127.0.0.1:${server.address().port}`;
      resolve({ server, url, state, release: () => { state.release = true; }, close: () => new Promise((r) => server.close(r)) });
    });
  });
}

function makeEnv(work, endpoint, { completeModel = false } = {}) {
  const profile = path.join(work, 'profile');
  const lib = path.join(work, 'library');
  const engine = path.join(work, 'fake-engine');
  const fakebin = path.join(work, 'fake-pi-bin');
  const legacy = path.join(work, 'no-legacy');
  for (const d of [profile, lib, engine, fakebin, legacy]) mkdirSync(d, { recursive: true });
  writeFileSync(path.join(engine, 'llama-omni-server.exe'), 'fake live engine');
  writeFileSync(path.join(engine, 'strata-poly.exe'), 'fake poly engine');
  writeFileSync(path.join(fakebin, 'pi.cmd'), '@echo off\r\n');
  writeFileSync(path.join(fakebin, 'pi-launcher.js'), "console.log('1.12.0');\n");
  if (completeModel) {
    const dir = path.join(lib, 'models', 'SC117', 'MiniCPM-o-5_5-FIT-GGUF', REV);
    mkdirSync(dir, { recursive: true });
    writeFileSync(path.join(dir, MAINS[0]), buildGguf(1024, 0x42));
    for (const rel of COMPONENTS) {
      const p = path.join(dir, rel);
      mkdirSync(path.dirname(p), { recursive: true });
      writeFileSync(p, 'companion');
    }
  }
  writeFileSync(path.join(profile, 'settings.json'), JSON.stringify({
    gateway_port: 39840, active_library: lib, library_roots: [lib], endpoints: [endpoint],
    source_order: 'huggingface_only', github_mirrors: [],
  }, null, 2));
  writeFileSync(path.join(profile, 'desktop-ui.json'), JSON.stringify({
    ui_language: 'en', theme: 'light', onboarding: { done: true, step: 5, choices: {} }, live_engine_dir: engine,
    update_mode: 'remind', update_last_check_ms: Date.now(),
  }, null, 2));
  rmSync(path.join(profile, 'updates'), { recursive: true, force: true });
  return {
    profile, lib, engine, legacy,
    env: {
      PLINTH_LEGACY_DIR: legacy,
      PLINTH_CRED_TARGET: `Plinth-live-stage-proof-${process.pid}`,
      PLINTH_RUN_KEY: `Plinth-live-stage-proof-${process.pid}`,
      PLINTH_DATA_DIR: profile,
      PLINTH_LOCK_DIR: path.join(profile, 'locks'),
      WEBVIEW2_USER_DATA_FOLDER: path.join(profile, 'wv'),
      PATH: `${fakebin};${process.env.PATH}`,
    },
  };
}

const ev = async (page, fn, arg) => {
  try { return await page.evaluate(fn, arg); } catch (e) {
    if (!/Execution context was destroyed|Cannot find context|Target closed/i.test(e.message)) throw e;
    await sleep(1000);
    return page.evaluate(fn, arg);
  }
};
async function waitFor(page, fn, arg, timeout = 30000) {
  const end = Date.now() + timeout;
  let last;
  while (Date.now() < end) {
    try { if (await ev(page, fn, arg)) return; } catch (e) { last = e; }
    await sleep(100);
  }
  throw last || new Error(`waitFor timed out after ${timeout}ms`);
}

async function openLive(env, port) {
  const app = await launch({ data: env.profile, port, env: env.env, offscreen: true });
  const page = app.page;
  page.setDefaultTimeout(20000);
  try {
    await waitFor(page, () => !!window.__plinth?.S?.settings?.library_root, null, 25000);
    await ev(page, () => { location.hash = '#/live'; });
    await waitFor(page, () => !!document.querySelector('#live-orb-module') && !!document.querySelector('.live-stage-main'), null, 25000);
    await sleep(500);
    const prefs = JSON.parse(readFileSync(path.join(env.profile, 'desktop-ui.json'), 'utf8'));
    const pending = ['pending.json', 'pending.bin'].filter((n) => existsSync(path.join(env.profile, 'updates', n)));
    const badge = await ev(page, () => ({
      mode: window.__plinth?.S?.settings?.update_mode || '',
      visible: document.querySelector('#update-badge')?.hidden === false,
      text: document.body.innerText,
    }));
    check('test profile: updater in remind mode, no pending package and no update chip',
      prefs.update_mode === 'remind' && pending.length === 0 && badge.mode === 'remind' && !badge.visible && !/Downloading update|Update ready|正在下载更新|更新已就绪/.test(badge.text),
      JSON.stringify({ mode: prefs.update_mode, pending, badge }));
  } catch (e) {
    await app.close(true);
    throw e;
  }
  return app;
}

async function applyDisplay(page, lang, theme, width, height) {
  await page.setViewportSize({ width, height });
  const cur = await ev(page, () => ({ lang: document.documentElement.lang, theme: document.documentElement.dataset.theme || 'system' }));
  if (cur.lang !== lang || cur.theme !== theme) {
    await ev(page, async ([l, th, langChanged, themeChanged]) => {
      const m = await import('./js/main.js');
      if (themeChanged) await m.setTheme(th, true);
      if (langChanged) await m.changeLanguage(l);
    }, [lang, theme, cur.lang !== lang, cur.theme !== theme]);
    await waitFor(page, () => !!document.querySelector('#live-orb-module') && !!document.querySelector('.live-stage-main'), null, 15000);
    await page.waitForTimeout(400);
  } else {
    await page.waitForTimeout(150);
  }
}

async function geometry(page) {
  return page.evaluate(() => {
    const q = (s) => document.querySelector(s);
    const rect = (el) => { if (!el) return null; const r = el.getBoundingClientRect(); return { x: r.x, y: r.y, w: r.width, h: r.height, cx: r.x + r.width / 2, cy: r.y + r.height / 2, bottom: r.bottom, right: r.right }; };
    const orb = q('#live-orb-module');
    const button = q('.live-orb');
    const main = q('.live-stage-main');
    const center = q('.live-center');
    const stage = q('#live-stage');
    const cs = orb ? getComputedStyle(orb) : null;
    const core = q('.live-orb-core');
    const line = q('.live-setup-line');
    const lineCs = line ? getComputedStyle(line) : null;
    return {
      state: orb?.dataset.state || '',
      progress: Number(orb?.dataset.progress || 0),
      paused: orb?.dataset.paused || '',
      orb: rect(orb), button: rect(button), main: rect(main), center: rect(center), stage: rect(stage), line: rect(line),
      lineVisible: !!line && lineCs.display !== 'none' && lineCs.visibility !== 'hidden' && Number(lineCs.opacity) > 0.5,
      lineText: line ? line.textContent.trim() : '',
      orbOpacity: cs ? Number(cs.opacity) : 0,
      coreAnimation: core ? getComputedStyle(core).animationName : '',
      rippleAnimation: q('.live-orb-ripple') ? getComputedStyle(q('.live-orb-ripple')).animationName : '',
      progressOpacity: q('.live-orb-progress') ? Number(getComputedStyle(q('.live-orb-progress')).opacity) : 0,
      bodyScrollW: document.documentElement.scrollWidth,
      innerW: innerWidth,
      innerH: innerHeight,
      htmlLang: document.documentElement.lang,
      theme: document.documentElement.dataset.theme || '',
    };
  });
}

async function captureTwoFrames(page, prefix) {
  const p1 = path.join(out, `${prefix}-f1.png`);
  const p2 = path.join(out, `${prefix}-f2.png`);
  await page.waitForTimeout(120);
  await page.screenshot({ path: p1 });
  await sleep(1000);
  await page.screenshot({ path: p2 });
  return { p1, p2, differs: !readFileSync(p1).equals(readFileSync(p2)) };
}

function checkStage(geo, label, expectedState, { dimmed = false, ring = null } = {}) {
  check(`${label}: orb state ${expectedState}`, geo.state === expectedState, `state=${geo.state}`);
  check(`${label}: orb is visible and large`, !!geo.orb && geo.orb.w >= 88 && geo.orb.h >= 88, JSON.stringify(geo.orb));
  check(`${label}: composition centred horizontally and vertically`,
    !!geo.main && !!geo.center && Math.abs(geo.main.cx - geo.center.cx) <= 2 && Math.abs(geo.main.cy - geo.center.cy) <= 4,
    JSON.stringify({ main: geo.main, center: geo.center }));
  check(`${label}: no horizontal page scroll`, geo.bodyScrollW <= geo.innerW + 1, `${geo.bodyScrollW} > ${geo.innerW}`);
  check(`${label}: orb is alive (breathing + ripple animations)`, /live-breathe/.test(geo.coreAnimation) && /live-ripple/.test(geo.rippleAnimation), `${geo.coreAnimation} / ${geo.rippleAnimation}`);
  if (dimmed) check(`${label}: failed orb is dimmed`, geo.orbOpacity < 1, String(geo.orbOpacity));
  if (ring != null) check(`${label}: progress ring is shown`, geo.progressOpacity > 0.5 && geo.progress === ring, `${geo.progressOpacity} / ${geo.progress}%`);
}

async function captureStateForAll(app, state, expected, { ring = false, dimmed = false, sizeLine = false } = {}) {
  const page = app.page;
  for (const [disp, lang, theme] of DISPLAYS) {
    for (const [size, width, height] of SIZES) {
      await applyDisplay(page, lang, theme, width, height);
      const label = `${state} ${disp} ${size}`;
      const geo = await geometry(page);
      checkStage(geo, label, expected, { dimmed, ring: ring ? (geo.progress > 0 ? geo.progress : null) : null });
      if (sizeLine) {
        check(`${label}: size line is visible inside the stage`, geo.lineVisible && !!geo.line && geo.line.h >= 14 && geo.line.bottom <= geo.center.bottom + 1 && geo.lineText.length > 0, JSON.stringify({ line: geo.line, centerBottom: geo.center?.bottom, text: geo.lineText }));
      }
      const { differs } = await captureTwoFrames(page, `${state}-${disp}-${size}`);
      check(`${label}: two frames one second apart differ (orb moving)`, differs);
    }
  }
}

async function run() {
  // ---------- 1. missing + downloading + paused on a local server ----------
  {
    console.log('\n1. missing, downloading and paused');
    const work = mkdtempSync(path.join(base, 'download-'));
    const model = makeModelFiles();
    const srv = await startServer(model, { holdMainAfter: 1_200_000 });
    const env = makeEnv(work, srv.url);
    let app;
    try {
      app = await openLive(env, 39841);
      const page = app.page;
      await captureStateForAll(app, 'missing', 'idle', { sizeLine: true });
      check('nothing requested before the click', srv.state.requests.length === 0, JSON.stringify(srv.state.requests.slice(0, 3)));

      await applyDisplay(page, 'en', 'light', 1280, 800);
      await page.click('[data-action="live-setup-start"]');
      await page.waitForSelector('.live-setup-panel[data-mode="running"]');
      await waitFor(page, async () => (((await window.__plinth.api.liveStatus()).setup?.task?.bytes_done) || 0) >= 1_000_000, null, 30000);
      await captureStateForAll(app, 'downloading', 'downloading', { ring: true });
      const runGeo = await geometry(page);
      check('downloading has progress on the orb ring', runGeo.progress > 0 && runGeo.progress < 100, String(runGeo.progress));

      await page.click('[data-action="live-setup-cancel"]');
      await page.waitForSelector('.live-setup-panel[data-mode="cancelled"]', { timeout: 20000 });
      await captureStateForAll(app, 'paused', 'downloading');
      const pauseGeo = await geometry(page);
      check('paused keeps the progress ring paused', pauseGeo.paused === 'true' && pauseGeo.progress > 0, JSON.stringify({ paused: pauseGeo.paused, p: pauseGeo.progress }));
    } finally {
      if (app) await app.close(true);
      srv.release();
      await srv.close();
    }
  }

  // ---------- 2. failed (unreachable source) ----------
  {
    console.log('\n2. failed');
    const work = mkdtempSync(path.join(base, 'failed-'));
    const env = makeEnv(work, 'http://127.0.0.1:9');
    let app;
    try {
      app = await openLive(env, 39842);
      const page = app.page;
      await page.click('[data-action="live-setup-start"]');
      await page.waitForSelector('.live-setup-panel[data-mode="failed"]', { timeout: 30000 });
      await captureStateForAll(app, 'failed', 'failed', { dimmed: true });
    } finally {
      if (app) await app.close(true);
    }
  }

  // ---------- 3. ready (complete library model) ----------
  {
    console.log('\n3. ready');
    const work = mkdtempSync(path.join(base, 'ready-'));
    const env = makeEnv(work, 'http://127.0.0.1:9', { completeModel: true });
    let app;
    try {
      app = await openLive(env, 39843);
      await captureStateForAll(app, 'ready', 'ready');
      const page = app.page;
      await applyDisplay(page, 'en', 'light', 1280, 800);
      await waitFor(page, async () => {
        const st = await window.__plinth.api.liveStatus();
        return st.model.installed === true && st.engine.component.installed === true;
      }, null, 10000);
      check('ready stage has the start button and dock visible', await page.locator('#live-start-btn').isVisible());
    } finally {
      if (app) await app.close(true);
    }
  }
}

try { await run(); }
finally { try { rmSync(base, { recursive: true, force: true }); } catch { /* ignore */ } }
console.log(`\n${passed} passed, ${problems} failed; screenshots in ${out}`);
if (problems) process.exitCode = 1;
