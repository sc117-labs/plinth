// Issue #767 screenshots: the Engines page with llama.cpp not installed, in both languages, card face and Details open.
// The real UI modules and stylesheets are served from this folder over 127.0.0.1 and driven by a stub bridge in a
// headless Edge window. Fixture data only: no backend, no engine, no download, no network beyond loopback.
//
//   node tools/shoot-llama-guide-767.mjs [--out <folder>]
//
// Edge is found at its usual Windows path, or through PLINTH_EDGE.
import { spawn } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const outArg = process.argv.indexOf('--out');
const OUT = path.resolve(outArg > 0 ? process.argv[outArg + 1] : path.join(here, '..', 'screenshots', 'issue-767'));
const EDGE = process.env.PLINTH_EDGE || 'C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe';
if (!existsSync(EDGE)) { console.error(`Edge was not found at ${EDGE}; set PLINTH_EDGE.`); process.exit(2); }

const MODULE = `<script type="module">
const q = new URLSearchParams(location.search);
window.addEventListener('error', (e) => { document.documentElement.dataset.error = String(e.message || e.error || e); });
window.addEventListener('unhandledrejection', (e) => { document.documentElement.dataset.error = String(e.reason?.stack || e.reason || e); });
window.__TAURI__ = { core: { invoke: async () => ({}) }, event: { listen: async () => {} } };
const i18n = await import('/js/i18n.js');
await i18n.loadCatalogs('');
i18n.setLanguage(q.get('lang') || 'en');
const store = await import('/js/store.js');
const engines = await import('/js/screens/engines.js');
const { S } = store;
const repo = 'demo/llama-guide';
const file = 'Qwen3-8B-Q4_K_M.gguf';
S.instance = { state: 'stopped' };
S.current = { repo, file, engine: 'llama_cpp' };
S.library = [{ id: repo + '/' + file, repo, files: [{ name: file, id: repo + '/' + file }] }];
S.cards.clear();
S.cards.set(repo, {
  repo, name: 'Qwen3-8B', recommended: 0, engines: ['strata', 'polystrata', 'llama_cpp'], engine_default: 'strata',
  engine_order: [
    { engine: 'strata', reason: { code: 'engine_choice_strata' } },
    { engine: 'polystrata', reason: { code: 'engine_choice_unlisted', params: { engine: 'PolyStrata' } } },
    { engine: 'llama_cpp', reason: { code: 'engine_choice_fallback' }, fallback: true },
  ],
  files: [{ name: file, size_gb: 5, quant: 'Q4_K_M', verdict: { ctx: 8192, gpu_layers: 99, cpu_moe: false, level: 'smooth', vram_gb: 6, ram_gb: 2, estimate: false } }],
});
S.settings = { app_control: {} };
S.engineTask = null;
S.engineScan = { folders: [], env: [] };
S.foundUse = null;
S.engUpd = null;
S.engUpdRun = { busy: false };
S.engines = [
  { id: 'llama_cpp', name: 'llama.cpp', note: { code: 'engine_note_llama' }, installed: false, size_mb: 375, support: { level: 'works', reasons: [] }, install_parts: [] },
  { id: 'strata', name: 'Strata', note: { code: 'engine_note_strata' }, installed: true, size_mb: 0, support: { level: 'recommended', reasons: [] }, install_parts: [] },
  {
    id: 'polystrata', name: 'PolyStrata', note: { code: 'engine_note_polystrata' }, installed: false, size_mb: 2410,
    support: { level: 'works', reasons: [] }, ram: { need_gb: 12, free_gb: 24 },
    install_parts: [
      { name: 'control', label: 'shared control folder', bytes: 214000000, present: true },
      { name: 'engine', label: 'PolyStrata engine, CUDA 13 package (polystrata-0.7.1-cuda13.zip)', bytes: 1930000000, present: false },
      { name: 'runtime', label: 'NVIDIA runtime libraries', bytes: 480000000, present: false },
    ],
  },
];
const view = document.querySelector('[data-view=engines]');
view.hidden = false;
engines.render();
if (q.get('open') === '1') document.querySelector('.eng-card[data-eng="llama_cpp"] details')?.setAttribute('open', '');
document.documentElement.dataset.ready = '1';
</script>`;

const HARNESS = readFileSync(path.join(ui, 'index.html'), 'utf8')
  .replace('<script type="module" src="js/main.js"></script>', () => MODULE);

const TYPES = { '.css': 'text/css', '.js': 'text/javascript', '.json': 'application/json', '.svg': 'image/svg+xml', '.woff2': 'font/woff2', '.ttf': 'font/ttf' };
const server = http.createServer((req, res) => {
  const url = new URL(req.url, 'http://127.0.0.1');
  if (url.pathname === '/harness.html') { res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' }); res.end(HARNESS); return; }
  let file, relative;
  try { file = path.resolve(ui, decodeURIComponent(url.pathname.replace(/^\//, ''))); relative = path.relative(ui, file); } catch { res.writeHead(400); res.end('bad path'); return; }
  if (!relative || relative.startsWith('..') || path.isAbsolute(relative) || !existsSync(file)) { res.writeHead(404); res.end('not found'); return; }
  res.writeHead(200, { 'content-type': TYPES[path.extname(file)] || 'application/octet-stream' });
  res.end(readFileSync(file));
});
await new Promise((r) => server.listen(0, '127.0.0.1', r));
const port = server.address().port;

const profile = mkdtempSync(path.join(os.tmpdir(), 'plinth-edge-'));
const debugPort = 9300 + Math.floor(Math.random() * 500);
const edge = spawn(EDGE, ['--headless=new', '--disable-gpu', '--no-first-run', '--no-default-browser-check', '--hide-scrollbars', `--user-data-dir=${profile}`, `--remote-debugging-port=${debugPort}`, 'about:blank'], { stdio: 'ignore' });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function pageTarget() {
  for (let i = 0; i < 80; i++) {
    try {
      const list = await (await fetch(`http://127.0.0.1:${debugPort}/json/list`)).json();
      const page = list.find((t) => t.type === 'page');
      if (page) return page;
    } catch { /* not up yet */ }
    await sleep(250);
  }
  throw new Error('the headless window did not come up');
}

class Cdp {
  constructor(ws) {
    this.ws = ws; this.id = 0; this.waiting = new Map();
    ws.addEventListener('message', (m) => {
      const d = JSON.parse(m.data);
      if (d.id && this.waiting.has(d.id)) { this.waiting.get(d.id)(d); this.waiting.delete(d.id); return; }
      if (d.method === 'Runtime.exceptionThrown') console.error('page exception:', d.params?.exceptionDetails?.exception?.description || d.params?.exceptionDetails?.text);
      if (d.method === 'Log.entryAdded' && d.params?.entry?.level === 'error') console.error('page log:', d.params.entry.text, d.params.entry.url || '');
    });
  }
  send(method, params = {}) { const id = ++this.id; this.ws.send(JSON.stringify({ id, method, params })); return new Promise((r) => this.waiting.set(id, r)); }
}

mkdirSync(OUT, { recursive: true });
const STATES = [
  ['card', '0', 'the Engines page with llama.cpp not installed: guide and Prepare button on the card'],
  ['details', '1', 'the same card with Details open: no second copy of the guide inside the disclosure'],
];
const files = [];
try {
  const target = await pageTarget();
  const ws = new WebSocket(target.webSocketDebuggerUrl);
  await new Promise((r, j) => { ws.addEventListener('open', r); ws.addEventListener('error', j); });
  const cdp = new Cdp(ws);
  await cdp.send('Page.enable');
  await cdp.send('Runtime.enable');
  await cdp.send('Log.enable');
  for (const lang of ['zh-CN', 'en']) {
    for (const [state, open, what] of STATES) {
      await cdp.send('Emulation.setDeviceMetricsOverride', { width: 1600, height: 1100, deviceScaleFactor: 1, mobile: false });
      await cdp.send('Page.navigate', { url: `http://127.0.0.1:${port}/harness.html?lang=${lang}&open=${open}` });
      let ready = '';
      for (let i = 0; i < 120 && !ready.startsWith('1|'); i++) {
        await sleep(120);
        const r = await cdp.send('Runtime.evaluate', { expression: 'document.documentElement.dataset.ready + "|" + (document.documentElement.dataset.error || "")', returnByValue: true });
        ready = r.result?.result?.value || '';
        if (ready.split('|')[1]) throw new Error(`${state}/${lang}: the page failed: ${ready.split('|')[1]}`);
      }
      if (!ready.startsWith('1|')) throw new Error(`${state}/${lang}: the page did not finish (${ready})`);
      await sleep(250);
      await cdp.send('Runtime.evaluate', {
        expression: `(() => { const s = document.querySelector('section[aria-labelledby="h-englist"]'); const main = document.querySelector('#main'); main.scrollTop = s.offsetTop - 16; })()`,
        returnByValue: true,
      });
      await sleep(150);
      const rectResult = await cdp.send('Runtime.evaluate', {
        expression: `(() => { const r = document.querySelector('section[aria-labelledby="h-englist"]').getBoundingClientRect(); return JSON.stringify({ x: Math.max(0, r.left), y: Math.max(0, r.top), width: r.width, height: r.height }); })()`,
        returnByValue: true,
      });
      const rect = JSON.parse(rectResult.result.result.value);
      const name = `llama-guide-${lang}-${state}.png`;
      const png = await cdp.send('Page.captureScreenshot', { format: 'png', clip: { x: rect.x, y: rect.y, width: rect.width, height: rect.height, scale: 1 } });
      writeFileSync(path.join(OUT, name), Buffer.from(png.result.data, 'base64'));
      files.push({ name, lang, state, what });
    }
  }
  const md = [
    '# Issue #767: llama.cpp installation guidance on the Engines page',
    '',
    'Generated by `node tools/shoot-llama-guide-767.mjs` from the real UI modules and stylesheets in a headless Edge',
    'fixture (no backend, no engine, no download, no user data).',
    '',
    '| file | language | state |',
    '|---|---|---|',
    ...files.map((f) => `| ${f.name} | ${f.lang} | ${f.what} |`),
    '',
  ].join('\n');
  writeFileSync(path.join(OUT, 'README.md'), md);
  console.log(`${files.length} screenshots in ${OUT}`);
  ws.close();
} finally {
  edge.kill();
  server.close();
  await sleep(300);
  try { rmSync(profile, { recursive: true, force: true }); } catch { /* the browser may still be closing */ }
}
