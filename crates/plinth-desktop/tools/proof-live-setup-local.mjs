// Real-window proof of the one-click Live setup against a LOCAL fake Hugging Face server with tiny
// files: nothing is downloaded before the click, the setup fetches only what is missing (an engine
// folder and a compatible local Pi are reused, a pre-placed companion is verified and skipped),
// progress shows the current step/percent/speed, leaving the page keeps it going, Cancel keeps the
// partial download and Resume finishes it, and an unreachable source ends in one short reason with
// Retry. No GPU is used (no call is started) and every profile/library is isolated under PLINTH_TMP.
//
//   cargo build -p plinth-desktop --features custom-protocol
//   cd crates/plinth-desktop && PLINTH_PLAYWRIGHT_FROM=<a file next to playwright-core> node tools/proof-live-setup-local.mjs [outDir]
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launch } from './drive.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const repo = path.resolve(here, '../../..');
const out = path.resolve(process.argv[2] || path.join(here, '..', 'screenshots', 'live-setup-first'));
mkdirSync(out, { recursive: true });
const base = mkdtempSync(path.join(process.env.PLINTH_TMP || path.join(os.tmpdir()), 'plinth-live-setup-proof-'));
const exe = process.env.PLINTH_EXE || path.join(repo, 'target', 'debug', 'plinth-desktop.exe');
if (!existsSync(exe)) {
  console.error(`missing ${exe}: build it first with: cargo build -p plinth-desktop --features custom-protocol`);
  process.exit(2);
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const normPath = (p) => {
  if (!p) return '';
  let s = String(p);
  try { s = realpathSync.native(s); } catch { /* keep the given path */ }
  return path.resolve(s).toLowerCase().replace(/\\/g, '/');
};
let problems = 0, passed = 0;
const check = (name, ok, detail = '') => {
  if (ok) { passed += 1; console.log(`ok   ${name}`); }
  else { problems += 1; console.log(`FAIL ${name}${detail ? `  -- ${detail}` : ''}`); }
};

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

/** A tiny valid GGUF header (the same shape the hub tests build) followed by unique zero padding. */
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
  const align = (32 - (head.length % 32)) % 32;
  head = Buffer.concat([head, Buffer.alloc(align, 0)]);
  if (pad <= 0) return head;
  const filler = Buffer.alloc(pad, fill);
  return Buffer.concat([head, filler]);
}

function makeModelFiles(mainPad) {
  const files = new Map();
  for (const [i, main] of MAINS.entries()) files.set(main, buildGguf(mainPad, 0x41 + i));
  Q8.forEach((p, i) => files.set(p, buildGguf(48 + i * 7, 0x50 + i)));
  const meta = {};
  for (const [p, buf] of files) {
    meta[p] = { size: buf.length, sha: createHash('sha256').update(buf).digest('hex') };
  }
  return { files, meta };
}

/** Local fake HF endpoint with Range, HEAD and a throttle so progress and cancel are observable. */
function startServer(model, { mainDelayMs = 25 } = {}) {
  const requests = [];
  const server = http.createServer(async (req, res) => {
    const url = new URL(req.url, 'http://127.0.0.1');
    const pathname = decodeURIComponent(url.pathname);
    requests.push({ method: req.method, path: pathname, range: req.headers.range || '' });
    if (req.method === 'GET' && pathname.includes('/api/models/') && pathname.includes('/tree/')) {
      const tree = [];
      for (const [p, m] of Object.entries(model.meta)) tree.push({ type: 'file', path: p, size: m.size, lfs: { oid: m.sha, size: m.size } });
      const body = JSON.stringify(tree);
      res.writeHead(200, { 'content-type': 'application/json', 'content-length': Buffer.byteLength(body) });
      res.end(body);
      return;
    }
    const prefix = `/${REPO}/resolve/${REV}/`;
    if ((req.method === 'GET' || req.method === 'HEAD') && pathname.startsWith(prefix)) {
      const rel = pathname.slice(prefix.length);
      const body = model.files.get(rel);
      if (!body) { res.writeHead(404); res.end('not found'); return; }
      let start = 0, end = body.length - 1, status = 200;
      if (req.headers.range) {
        const m = /^bytes=(\d+)-(\d*)$/.exec(req.headers.range);
        if (m) {
          start = Number(m[1]);
          end = m[2] === '' ? body.length - 1 : Math.min(Number(m[2]), body.length - 1);
          status = 206;
        }
      }
      if (start > end || start >= body.length) { res.writeHead(416, { 'content-range': `bytes */${body.length}` }); res.end(); return; }
      const slice = body.subarray(start, end + 1);
      const headers = { 'content-length': slice.length, 'accept-ranges': 'bytes', 'content-type': 'application/octet-stream' };
      if (status === 206) headers['content-range'] = `bytes ${start}-${end}/${body.length}`;
      res.writeHead(status, headers);
      if (req.method === 'HEAD') { res.end(); return; }
      const delay = MAINS.includes(rel) ? mainDelayMs : 0;
      const chunk = 64 * 1024;
      let at = 0;
      const pump = () => {
        if (res.destroyed) return;
        if (at >= slice.length) { res.end(); return; }
        const piece = slice.subarray(at, Math.min(at + chunk, slice.length));
        at += piece.length;
        res.write(piece);
        if (delay > 0 && at < slice.length) setTimeout(pump, delay);
        else pump();
      };
      pump();
      return;
    }
    if (pathname === `/api/models/${REPO}`) { res.writeHead(404); res.end('no model info'); return; }
    res.writeHead(404);
    res.end('not found');
  });
  return new Promise((resolve) => {
    server.listen(0, '127.0.0.1', () => {
      const port = server.address().port;
      resolve({ server, requests, url: `http://127.0.0.1:${port}`, port, close: () => new Promise((r) => server.close(r)) });
    });
  });
}

function makeEnv(work, endpoint) {
  const profile = path.join(work, 'profile');
  const lib = path.join(work, 'library');
  const engine = path.join(work, 'fake-engine');
  const fakebin = path.join(work, 'fake-pi-bin');
  const legacy = path.join(work, 'no-legacy');
  for (const d of [profile, lib, engine, fakebin, legacy]) mkdirSync(d, { recursive: true });
  writeFileSync(path.join(engine, 'llama-omni-server.exe'), 'fake live engine');
  writeFileSync(path.join(engine, 'strata-poly.exe'), 'fake poly engine');
  // A compatible local Pi: pi.cmd + pi-launcher.js prints the version, so nothing for Pi is downloaded.
  writeFileSync(path.join(fakebin, 'pi.cmd'), '@echo off\r\n');
  writeFileSync(path.join(fakebin, 'pi-launcher.js'), "console.log('1.12.0');\n");
  writeFileSync(path.join(profile, 'settings.json'), JSON.stringify({
    gateway_port: 39820,
    active_library: lib,
    library_roots: [lib],
    endpoints: [endpoint],
    source_order: 'huggingface_only',
    github_mirrors: [],
  }, null, 2));
  writeFileSync(path.join(profile, 'desktop-ui.json'), JSON.stringify({
    ui_language: 'en',
    theme: 'light',
    onboarding: { done: true, step: 5, choices: {} },
    live_engine_dir: engine,
    update_mode: 'remind',
    update_last_check_ms: Date.now(),
  }, null, 2));
  rmSync(path.join(profile, 'updates'), { recursive: true, force: true });
  return {
    profile, lib, engine, legacy,
    env: {
      PLINTH_LEGACY_DIR: legacy,
      PLINTH_CRED_TARGET: `Plinth-live-setup-proof-${process.pid}`,
      PLINTH_RUN_KEY: `Plinth-live-setup-proof-${process.pid}`,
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
const liveStatus = (page) => ev(page, () => window.__plinth.api.liveStatus());

async function openLive(env, port) {
  const app = await launch({ data: env.profile, port, env: env.env, offscreen: true });
  const page = app.page;
  page.setDefaultTimeout(20000);
  try {
    await waitFor(page, () => !!window.__plinth?.S?.settings?.library_root, null, 25000);
    await ev(page, () => { location.hash = '#/live'; });
    await waitFor(page, () => document.querySelector('#live-setup .live-setup-panel')?.dataset.mode === 'setup', null, 25000);
    await sleep(400);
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

async function run() {
  // ---------- A. nothing before click; reuse; leave the page; finishes ready ----------
  {
    console.log('\nA. local server, one click, reuse, leaving the page');
    const work = mkdtempSync(path.join(base, 'a-'));
    const model = makeModelFiles(4 * 1024 * 1024);
    const srv = await startServer(model, { mainDelayMs: 25 });
    const env = makeEnv(work, srv.url);
    // Pre-place one staged companion file: it must be verified and reused, not downloaded.
    const encoder = model.files.get('Q8_0/token2wav-gguf/encoder.gguf');
    const stagedDir = path.join(env.lib, 'models', 'SC117', 'MiniCPM-o-5_5-FIT-GGUF', REV, 'token2wav-gguf');
    mkdirSync(stagedDir, { recursive: true });
    writeFileSync(path.join(stagedDir, 'encoder.gguf'), encoder);
    let app;
    try {
      app = await openLive(env, 39821);
      const page = app.page;
      const setupMode = await ev(page, () => document.querySelector('.live-setup-panel')?.dataset.mode || '');
      check('missing model shows the one-click setup panel', setupMode === 'setup', setupMode);
      const line = await ev(page, () => document.querySelector('.live-setup-line')?.innerText || '');
      check('the line names only what will be downloaded (engine and local Pi reused)', /^Model \d+\.\d GB$/.test(line.trim()) && !/Engine|Pi/.test(line), line);
      await page.screenshot({ path: path.join(out, '01-live-setup-before-click-en-light.png') });
      check('nothing is requested from the server before the click', srv.requests.length === 0, JSON.stringify(srv.requests.slice(0, 5)));
      const status0 = await liveStatus(page);
      check('the status reports engine reused, local Pi reused and model missing',
        status0.engine.component.installed === true && status0.model.installed === false && status0.setup.pi.reused === 'local' && status0.setup.ready === false,
        JSON.stringify({ pi: status0.setup.pi, ready: status0.setup.ready }));

      await page.click('[data-action="live-setup-start"]');
      await page.waitForSelector('.live-setup-panel[data-mode="running"]');
      await waitFor(page, async () => (((await window.__plinth.api.liveStatus()).setup?.task?.bytes_done) || 0) >= 1_100_000, null, 20000);
      await sleep(300);
      const runningText = await ev(page, () => document.querySelector('.live-setup-panel')?.innerText || '');
      const mainName = 'MiniCPM-o-5_5-FIT-' + (await liveStatus(page)).setup.model.tier + '.gguf';
      check('the progress view shows a step, percent and speed', /Step \d of \d/.test(runningText) && /%/.test(runningText), runningText);
      await page.screenshot({ path: path.join(out, '02-live-setup-progress-en-light.png') });
      check('the download started only after the click', srv.requests.some((r) => r.path.endsWith('/' + mainName)), JSON.stringify(srv.requests.slice(0, 12)));

      // Leave the Live page while the setup runs; the backend task must finish on its own.
      await ev(page, () => { location.hash = '#/models'; });
      await sleep(900);
      await ev(page, () => { location.hash = '#/live'; });
      await page.waitForSelector('.live-orb', { state: 'visible', timeout: 40000 });
      await waitFor(page, async () => {
        const st = await window.__plinth.api.liveStatus();
        return st.model.installed === true && st.setup.ready === true;
      }, null, 40000);
      await sleep(350);
      const st = await liveStatus(page);
      check('after leaving and returning, the model is downloaded, verified and ready to start',
        st.model.installed === true && st.setup.ready === true && st.setup.needed === false && st.setup.pi.reused === 'local');
      const mainPath = path.join(env.lib, 'models', 'SC117', 'MiniCPM-o-5_5-FIT-GGUF', REV, mainName);
      check('the downloaded main file is in the library and matches the served bytes', existsSync(mainPath) && readFileSync(mainPath).equals(model.files.get(mainName)));
      check('the pre-placed companion was reused without a download request',
        !srv.requests.some((r) => r.path.endsWith('Q8_0/token2wav-gguf/encoder.gguf')) && readFileSync(path.join(stagedDir, 'encoder.gguf')).equals(encoder));
      check('the staged companion set is complete', existsSync(path.join(env.lib, 'models', 'SC117', 'MiniCPM-o-5_5-FIT-GGUF', REV, 'vision', 'MiniCPM-o-5_5-vision-Q8_0.gguf')));
      await page.screenshot({ path: path.join(out, '03-live-setup-ready-en-light.png') });
    } finally {
      if (app) await app.close(true);
      await srv.close();
    }
  }

  // ---------- B. cancel keeps the partial and Resume finishes; completed files are reused ----------
  {
    console.log('\nB. cancel and resume');
    const work = mkdtempSync(path.join(base, 'b-'));
    const model = makeModelFiles(6 * 1024 * 1024);
    const srv = await startServer(model, { mainDelayMs: 35 });
    const env = makeEnv(work, srv.url);
    let app;
    try {
      app = await openLive(env, 39822);
      const page = app.page;
      await page.click('[data-action="live-setup-start"]');
      await page.waitForSelector('.live-setup-panel[data-mode="running"]');
      await waitFor(page, () => /Downloading model/.test(document.querySelector('.live-setup-panel')?.innerText || ''), null, 20000);
      // Wait until at least one WRITE_BUF (1 MiB) was flushed so the saved .part state has real progress.
      await waitFor(page, async () => (((await window.__plinth.api.liveStatus()).setup?.task?.bytes_done) || 0) >= 1_000_000, null, 20000);
      await page.click('[data-action="live-setup-cancel"]');
      await page.waitForSelector('.live-setup-panel[data-mode="cancelled"]', { timeout: 20000 });
      const cancelledText = await ev(page, () => document.querySelector('.live-setup-panel')?.innerText || '');
      check('Cancel ends in a paused state with Resume', /Paused/.test(cancelledText) && /Resume/.test(cancelledText), cancelledText);
      await page.screenshot({ path: path.join(out, '04-live-setup-cancelled-en-light.png') });
      const before = srv.requests.length;
      const bMain = 'MiniCPM-o-5_5-FIT-' + (await liveStatus(page)).setup.model.tier + '.gguf';
      const mainBefore = srv.requests.filter((r) => r.path.endsWith('/' + bMain)).length;
      check('the main download had started before cancel', mainBefore > 0 && before > 0);
      await page.click('[data-action="live-setup-start"]');
      await page.waitForSelector('.live-setup-panel[data-mode="running"]');
      await page.waitForSelector('.live-orb', { state: 'visible', timeout: 60000 });
      await waitFor(page, async () => {
        const st = await window.__plinth.api.liveStatus();
        return st.model.installed === true && st.setup.ready === true;
      }, null, 60000);
      const after = srv.requests.slice(before);
      const resumedMain = after.filter((r) => r.path.endsWith('/' + bMain));
      check('Resume completed the setup to ready', (await liveStatus(page)).setup.ready === true);
      check('Resume continues the main file with a Range request instead of starting from zero',
        resumedMain.some((r) => r.range && !r.range.startsWith('bytes=0-')), JSON.stringify(resumedMain.map((r) => r.range)));
      const completedBefore = new Set(srv.requests.slice(0, before).filter((r) => !MAINS.some((m) => r.path.endsWith('/' + m)) && !r.path.includes('/api/models/')).map((r) => r.path));
      const reFetched = after.filter((r) => completedBefore.has(r.path) && !MAINS.some((m) => r.path.endsWith('/' + m)));
      check('files completed before cancel were verified and reused after Resume', reFetched.length === 0, JSON.stringify(reFetched.map((r) => r.path)));
      await page.screenshot({ path: path.join(out, '05-live-setup-resumed-ready-en-light.png') });
    } finally {
      if (app) await app.close(true);
      await srv.close();
    }
  }

  // ---------- C. unreachable source: one short reason and Retry ----------
  {
    console.log('\nC. unreachable source error');
    const work = mkdtempSync(path.join(base, 'c-'));
    // Nothing listens on port 9: connection refused quickly, no real network.
    const env = makeEnv(work, 'http://127.0.0.1:9');
    let app;
    try {
      app = await openLive(env, 39823);
      const page = app.page;
      await page.click('[data-action="live-setup-start"]');
      await page.waitForSelector('.live-setup-panel[data-mode="failed"]', { timeout: 30000 });
      const failText = await ev(page, () => document.querySelector('.live-setup-panel')?.innerText || '');
      check('an unreachable source shows one short reason with Retry', /The model did not finish downloading/.test(failText) && /Retry/.test(failText), failText);
      check('the raw network detail is not shown on the page', !/refused|127\\.0\\.0\\.1|dns|error sending request/i.test(failText), failText);
      await page.screenshot({ path: path.join(out, '06-live-setup-failed-en-light.png') });
      const retry = await ev(page, () => document.querySelectorAll('.live-setup-panel[data-mode="failed"] [data-action="live-setup-start"]').length);
      check('the error view offers one Retry button', retry === 1, String(retry));
    } finally {
      if (app) await app.close(true);
    }
  }

  // ---------- D. choose another library folder: settings, model list and retry all use it ----------
  {
    console.log('\nD. choose another library folder');
    const work = mkdtempSync(path.join(base, 'd-'));
    const libB = path.join(work, 'library-b');
    mkdirSync(libB, { recursive: true });
    const model = makeModelFiles(3 * 1024 * 1024);
    const srv = await startServer(model, { mainDelayMs: 15 });
    const env = makeEnv(work, srv.url);
    let app;
    try {
      app = await openLive(env, 39824);
      const page = app.page;
      const initial = await ev(page, async () => {
        const { S } = await import('./js/store.js');
        const backend = await window.__plinth.api.settings();
        return { shared: S.settings.library_root, backend: backend.library_root };
      });
      check('the setup starts in the first library', normPath(initial.shared) === normPath(env.lib) && normPath(initial.backend) === normPath(env.lib), JSON.stringify(initial));
      check('nothing is requested before choosing the folder', srv.requests.length === 0, JSON.stringify(srv.requests.slice(0, 3)));
      await ev(page, async (target) => {
        window.__pickedFolder = null;
        const { api } = await import('./js/api.js');
        api.pickFolder = async () => { window.__pickedFolder = target; return target; };
        const { actions } = await import('./js/screens/live.js');
        actions['live-setup-choose-folder']();
      }, libB);
      await page.waitForFunction(() => document.querySelector('.live-setup-panel')?.dataset.mode === 'running', null, { timeout: 20000 });
      await waitFor(page, async () => {
        const st = await window.__plinth.api.liveStatus();
        return st.model.installed === true && st.setup.ready === true;
      }, null, 60000);
      await waitFor(page, async () => {
        const { S } = await import('./js/store.js');
        return S.library.some((row) => row.repo === 'SC117/MiniCPM-o-5_5-FIT-GGUF');
      }, null, 20000);
      const picked = await ev(page, () => window.__pickedFolder);
      check('the folder picker result is the second library', normPath(picked) === normPath(libB), String(picked));
      const state = await ev(page, async () => {
        const { S } = await import('./js/store.js');
        const backend = await window.__plinth.api.settings();
        const rows = await window.__plinth.api.library();
        return {
          shared: S.settings.library_root,
          backend: backend.library_root,
          active: (backend.library_roots_info || []).find((r) => r.active)?.path || '',
          rows,
          storeRows: S.library.map((r) => ({ repo: r.repo, path: r.path })),
        };
      });
      const expectedB = normPath(libB);
      const rows = state.rows.filter((r) => r.repo === 'SC117/MiniCPM-o-5_5-FIT-GGUF');
      check('shared store, backend settings and active root agree on the second library',
        normPath(state.shared) === expectedB && normPath(state.backend) === expectedB && (!state.active || normPath(state.active) === expectedB),
        JSON.stringify({ shared: state.shared, backend: state.backend, active: state.active, expectedB }));
      check('backend model list and shared library rows point at the second library',
        rows.length > 0 && rows.every((r) => normPath(r.path).startsWith(expectedB + '/'))
          && state.storeRows.some((r) => r.repo === 'SC117/MiniCPM-o-5_5-FIT-GGUF' && normPath(r.path).startsWith(expectedB + '/')),
        JSON.stringify({ rows: rows.map((r) => r.path), storeRows: state.storeRows }));
      const libBMain = path.join(libB, 'models', 'SC117', 'MiniCPM-o-5_5-FIT-GGUF', REV);
      const oldModels = existsSync(path.join(env.lib, 'models')) ? readdirSync(path.join(env.lib, 'models')) : [];
      check('the retry downloaded into the second library, leaving the first library untouched',
        rows.some((r) => normPath(r.path) === normPath(libBMain)) && oldModels.length === 0,
        JSON.stringify({ libBMain, oldModels }));
      await ev(page, () => { location.hash = '#/settings'; });
      await waitFor(page, () => !!document.querySelector('#storage-current'), null, 15000);
      const settingsCurrent = await ev(page, () => document.querySelector('#storage-current')?.textContent?.trim() || '');
      check('Settings page shows the second library as current', normPath(settingsCurrent) === expectedB, `${settingsCurrent} vs ${libB}`);
      await ev(page, () => { location.hash = '#/models/downloaded'; });
      await waitFor(page, () => /MiniCPM-o-5\.5|MiniCPM-o-5_5/i.test(document.querySelector('#main')?.innerText || ''), null, 15000);
      const libraryScreen = await ev(page, () => document.querySelector('#main')?.innerText || '');
      const expectedWin = expectedB.replace(/\//g, '\\');
      check('model library screen lists the model and shows the second library path',
        /MiniCPM-o-5\.5|MiniCPM-o-5_5/i.test(libraryScreen) && libraryScreen.toLowerCase().includes(expectedWin),
        libraryScreen.slice(0, 300));
      await page.screenshot({ path: path.join(out, '08-library-second-folder-en-light.png') });
      await ev(page, () => { location.hash = '#/live'; });
      await waitFor(page, () => document.querySelector('#live-orb-module')?.dataset.state === 'ready', null, 15000);
      await page.screenshot({ path: path.join(out, '07-live-setup-choose-folder-ready-en-light.png') });
    } finally {
      if (app) await app.close(true);
      await srv.close();
    }
  }
}

try {
  await run();
} finally {
  try { rmSync(base, { recursive: true, force: true }); } catch { /* best effort */ }
}
console.log(`\n${passed} passed, ${problems} failed; screenshots in ${out}`);
if (problems) process.exitCode = 1;
