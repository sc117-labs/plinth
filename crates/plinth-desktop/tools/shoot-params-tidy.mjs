// Parameters screen evidence without an app build: the real ui/ modules and stylesheets run in headless Edge against the
// in-Edge stub of tools/ui-in-edge.mjs, with the catalog and launch-file fixtures of tools/params-tidy-fixture.mjs.
// No backend, installed engine, model file or user data is touched.
//
//   node tools/shoot-params-tidy.mjs <outDir> [--check]
//
// Screenshots: every engine in zh-CN dark at 1280x900, llama.cpp in en light, llama.cpp at 720x400, and a Basalt page
// with two long real GPU names. `--check` runs the tidy/layout/keyboard/GPU-row assertions and writes <outDir>/proof.txt;
// it exits non-zero when one fails.
import { mkdirSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { openUi } from './ui-in-edge.mjs';
import { buildCatalog, scenario, ENGINES } from './params-tidy-fixture.mjs';
import { AUDIT, FIT } from './layout-audit.mjs';

const out = path.resolve(process.argv[2] || 'screenshots/params-tidy');
const checkMode = process.argv.includes('--check');
mkdirSync(out, { recursive: true });

const lines = [];
let failures = 0;
const say = (line) => { lines.push(line); console.log(line); };
const check = (name, ok, detail = '') => {
  if (!ok) failures++;
  say(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? '  -- ' + String(detail).replace(/\s+/g, ' ').slice(0, 300) : ''}`);
};

const UI_KEY = new Set([
  'context', 'preset', 'gpu_layers', 'n_cpu_moe', 'alias', 'embedding', 'tuning.cache_type', 'tuning.flash_attn',
  'tuning.batch', 'tuning.threads', 'tuning.parallel', 'tuning.vram_reserve_mib', 'tuning.ram_keep_gib',
  'tuning.pool_workers', 'tuning.prefill', 'tuning.conversation_cache_mib', 'tuning.projector_on_cpu',
  'tuning.drafting', 'tuning.devices', 'tuning.yarn_target', 'tuning.mmap_experts', 'tuning.vision_gpu',
  'tuning.vision_max_tokens', 'tuning.resident_experts', 'tuning.resident_budget_gib', 'tuning.checkpoint_pool_mib',
  'tuning.fit_max_tokens', 'tuning.spec', 'extra_args',
  'tuning.ninfer_vision', 'tuning.ninfer_kv_dtype', 'tuning.ninfer_kv_capacity', 'tuning.ninfer_host_kv_mib',
  'tuning.ninfer_host_cache_mib', 'tuning.ninfer_kv_headroom_mib', 'tuning.ninfer_cuda_graphs',
  'tuning.ninfer_cuda_graph_allowance_mib', 'tuning.ninfer_disk_kv_path', 'tuning.ninfer_disk_kv_gib',
  'tuning.ninfer_disk_kv_restore', 'tuning.ninfer_kv_ring', 'tuning.ninfer_kv_ring_window',
  'tuning.ninfer_kv_ring_retrieve', 'tuning.ninfer_default_max_tokens', 'tuning.ninfer_reasoning_effort',
  'tuning.ninfer_thinking_budget', 'tuning.ninfer_temperature', 'tuning.ninfer_top_p', 'tuning.ninfer_top_k',
  'tuning.ninfer_presence_penalty', 'tuning.ninfer_min_p', 'tuning.ninfer_greedy', 'tuning.ninfer_structured_output',
  'tuning.ninfer_vision_residency', 'tuning.ninfer_vision_max_merged', 'tuning.ninfer_media_cache_mib',
  'tuning.ninfer_context_cache_policy', 'tuning.ninfer_max_shared_prefixes', 'tuning.ninfer_derive_session_keys',
  'tuning.ninfer_auto_long_anchors', 'tuning.ninfer_long_anchor_spacing', 'tuning.ninfer_draft_tokens',
  'tuning.ninfer_mtp_attention_window',
]);

/** The init script that stubs every command the Parameters screen asks for. Runs before the UI's own modules. */
function seed({ sc, catalog, settings, calls, gpus }) {
  window.__TAURI__.core.invoke = async (cmd, args) => {
    const req = (args && args.req) || {};
    if (cmd === 'settings_get') return settings;
    if (cmd === 'settings_set') { Object.assign(settings, req.patch || {}); calls.push([cmd, req]); return settings; }
    if (cmd === 'hardware_profile') return { os: 'Windows', gpus: gpus || [{ name: 'Synthetic GPU', engine_index: 0, vram_gb: 12, free_gb: 10 }], cpu: { cores: 16, threads: 32 }, ram_gb: 64 };
    if (cmd === 'library_list') return [sc.row];
    if (cmd === 'instance_status') return { instance: { state: 'stopped' } };
    if (cmd === 'gateway_status') return { listening: false };
    if (cmd === 'task_active') return { tasks: [], partials: [] };
    if (cmd === 'metrics_snapshot') return { available: false };
    if (cmd === 'engine_list') return [];
    if (cmd === 'engine_scan_list') return { folders: [], env: [] };
    if (cmd === 'logs_tail') return [];
    if (cmd === 'update_status') return { state: 'idle' };
    if (cmd === 'engine_update_status') return { busy: false, progress: null, last: null };
    if (cmd === 'remote_status') return { enabled: false };
    if (cmd === 'hub_search') return [];
    if (cmd === 'hub_probe') return { layers: 32, ctx_train: 32768, kv_heads: 8, head_dim: 64, mtp: true, vision: true };
    if (cmd === 'hub_call') {
      calls.push([cmd, req]);
      const m = req.method || 'GET', p = req.path || '';
      const ok = (body) => ({ status: 200, body });
      if (p === '/models') return ok({ data: [] });
      if (p === '/models/settings') return ok({ model: sc.id, settings: { profiles: [], default_profile: null } });
      if (p === '/models/fit') return ok({ fits: true, estimated: true, need_vram_bytes: 8e9, need_ram_bytes: 2e9, offload: 'All on the GPU' });
      if (p === '/params/catalog') {
        const q = new URLSearchParams(req.query || '');
        const engine = q.get('engine') || sc.engine;
        return ok({ schemaVersion: 1, engine, native: q.get('native') === 'true', owned_flags: ['-m', '--model', '--host', '--port', '-a', '--alias', '--embedding', '--embeddings', '-ot', '--override-tensor', '-mm', '--mmproj', '--mmproj-auto', '--no-mmproj', '--no-mmproj-auto', '-md', '--model-draft', '--spec-draft-model', '--webui', '--ui', '--no-webui', '--no-ui'], params: catalog });
      }
      if (p === '/models/params' && m === 'GET') {
        const id = decodeURIComponent(String(req.query || '').match(/model=(.*)$/)?.[1] || '');
        return ok({ model: id, path: 'C:\\tmp\\params\\' + sc.file + '.launch.json', exists: true, file: { ...sc.launch, model: id }, fingerprint: { identity: 'fixture', mtime_ms: 1000, size: 100, sha256: 'sha-fixture' } });
      }
      if (p === '/models/params' && m === 'POST') {
        const id = req.body.model;
        const file = req.body.file;
        sc.launch = file;
        return ok({ model: id, path: 'C:\\tmp\\params\\' + sc.file + '.launch.json', exists: true, file, fingerprint: { identity: 'fixture', mtime_ms: 1001, size: 100, sha256: 'sha-fixture-2' } });
      }
      return ok({});
    }
    if (cmd === 'linux_update_status' || cmd === 'legacy_notice' || cmd === 'pet_status' || cmd === 'live_status') return null;
    return {};
  };
  window.__stubCalls = calls;
}

async function openScenario(engine, { lang = 'zh-CN', theme = 'dark', viewport = { width: 1280, height: 900 }, launch = null, gpus = null } = {}) {
  const sc = scenario(engine);
  if (launch) sc.launch = launch;
  const catalog = buildCatalog(engine);
  const settings = {
    theme, ui_language: lang, ui_language_effective: lang, onboarding: { done: true }, presets: {},
    library_root: 'C:/tmp/plinth-fixture/library', library_roots: ['C:/tmp/plinth-fixture/library'], library_root_chosen: true,
    current_model: { repo: sc.repo, file: sc.file, engine: sc.engine, revision: 'main' },
  };
  const calls = [];
  const u = await openUi({ viewport, hash: `#/models/params/${encodeURIComponent(sc.id)}`, seed, seedArg: { sc, catalog, settings, calls, gpus } });
  await u.page.waitForSelector('#params-controls-card');
  await u.page.waitForTimeout(400);
  return { u, page: u.page, sc, catalog, calls };
}

const shot = async (page, name) => {
  await page.evaluate(() => { const m = document.getElementById('main'); if (m) m.scrollTop = 0; });
  await page.waitForTimeout(250);
  await page.screenshot({ path: path.join(out, name) });
  say(`shot ${name}`);
};

async function verifyPage(label, page, engine, catalog) {
  // n_cpu_moe is drawn only for a mixture-of-experts card; the fixture cards are dense.
  const expected = new Set(catalog.filter((p) => UI_KEY.has(p.key) && p.supported && p.key !== 'n_cpu_moe').map((p) => p.key));
  const info = await page.evaluate(() => {
    const rendered = [...document.querySelectorAll('.param[data-pkey]')].map((n) => n.dataset.pkey);
    const hiddenUnsupported = [...document.querySelectorAll('.param[data-pkey]')].filter((n) => {
      const p = n.dataset.pkey;
      const ctrl = n.querySelector('select, input, button:not(.info-btn)');
      return ctrl && ctrl.disabled && /why-no|why-/.test(ctrl.id || '');
    }).length;
    const notes = document.querySelectorAll('.param [data-note]').length;
    const whyUnderOption = [...document.querySelectorAll('.param')].map((n) => n.querySelectorAll(':scope > .why:not([hidden]):not([role])').length);
    const infoCount = [...document.querySelectorAll('.param .lbl .info-btn')].length;
    const labelRows = [...document.querySelectorAll('.param .lbl')].map((n) => ({ h: Math.round(n.getBoundingClientRect().height), text: n.innerText.trim() })).filter((r) => r.h > 0);
    const grids = [...document.querySelectorAll('.param-grid')].map((grid) => {
      const cells = [...grid.children].filter((c) => c.classList.contains('param') && c.getBoundingClientRect().height > 0);
      const rows = new Map();
      for (const c of cells) {
        const r = c.getBoundingClientRect();
        const k = Math.round(r.top / 8);
        const ctrl = c.querySelector('input:not([type=checkbox]), select') || c.querySelector('input[type=checkbox], .switch');
        const cr = ctrl?.getBoundingClientRect();
        (rows.get(k) || rows.set(k, []).get(k)).push({ key: c.dataset.pkey, controlTop: cr ? Math.round(cr.top) : null });
      }
      return [...rows.values()].filter((g) => g.length > 1).map((g) => ({ keys: g.map((x) => x.key), tops: g.map((x) => x.controlTop), delta: Math.max(...g.map((x) => x.controlTop ?? 0)) - Math.min(...g.map((x) => x.controlTop ?? 0)) }));
    }).flat();
    return {
      rendered, hiddenUnsupported, notes, whyUnderOption, infoCount, labelRows, grids,
      noOptionText: document.querySelectorAll('[id^="why-tuning."]').length,
      applyCard: !!document.getElementById('params-apply-card'),
      horizontal: Math.max(document.documentElement.scrollWidth - window.innerWidth, document.getElementById('main').scrollWidth - document.getElementById('main').clientWidth, 0),
      status: document.getElementById('params-save-bar')?.getBoundingClientRect().height || 0,
    };
  });
  const extra = info.rendered.filter((k) => !expected.has(k));
  const missing = [...expected].filter((k) => !info.rendered.includes(k));
  check(`${label}: only supported options are rendered`, extra.length === 0 && missing.length === 0, `extra=${extra.join(',')} missing=${missing.join(',')}`);
  check(`${label}: no unsupported placeholders or 'why' rows`, info.noOptionText === 0 && info.hiddenUnsupported === 0 && info.notes === 0, `why=${info.noOptionText} dis=${info.hiddenUnsupported} notes=${info.notes}`);
  check(`${label}: at most one short line under every option`, info.whyUnderOption.every((n) => n <= 1), `max=${Math.max(...info.whyUnderOption)}`);
  check(`${label}: no self-repeating apply card while nothing is running`, !info.applyCard, String(info.applyCard));
  const misaligned = info.grids.filter((g) => g.delta > 1);
  check(`${label}: controls in a row align`, misaligned.length === 0, JSON.stringify(misaligned));
  const labelHeights = [...new Set(info.labelRows.map((l) => l.h))];
  check(`${label}: option labels keep one row height`, labelHeights.length <= 1, JSON.stringify(labelHeights));
  check(`${label}: no horizontal overflow`, info.horizontal === 0, String(info.horizontal));
  const audit = await page.evaluate(AUDIT), fit = await page.evaluate(FIT);
  check(`${label}: layout row audit`, audit.length === 0, audit.join(' | '));
  check(`${label}: one-line labels fit (en)`, engine !== 'llama_cpp' || !label.includes('en') || fit.length === 0, fit.join(' | '));
}

// Every engine in zh-CN, dark theme.
for (const engine of ENGINES) {
  const { u, page, catalog } = await openScenario(engine);
  try {
    await shot(page, `${engine}-zh-dark.png`);
    if (checkMode) await verifyPage(`${engine} zh-CN dark 1280x900`, page, engine, catalog);
    u.done();
  } finally { await u.browser.close(); }
}

// llama.cpp in English, light theme.
{
  const { u, page, catalog } = await openScenario('llama_cpp', { lang: 'en', theme: 'light' });
  try {
    await shot(page, 'llama_cpp-en-light.png');
    if (checkMode) await verifyPage('llama.cpp en light 1280x900', page, 'llama_cpp', catalog);
    u.done();
  } finally { await u.browser.close(); }
}

// llama.cpp at 720x400 (narrow, Chinese, dark): the window the owner named.
{
  const { u, page, catalog } = await openScenario('llama_cpp', { viewport: { width: 720, height: 400 } });
  try {
    await shot(page, 'llama_cpp-720x400-zh-dark.png');
    if (checkMode) {
      await verifyPage('llama.cpp zh-CN dark 720x400', page, 'llama_cpp', catalog);
      // Real Tab presses, not a direct focus() call: every visible focusable control in the card (inputs, selects,
      // ranges, checkboxes, info buttons and their buttons) must be reached in its DOM order.
      const expected = await page.evaluate(() => {
        const card = document.getElementById('params-controls-card');
        const list = [...card.querySelectorAll('input, select, button, summary')].filter((e) => {
          const r = e.getBoundingClientRect();
          return r.width > 0 && r.height > 0 && !e.disabled && !e.closest('details:not([open])') && e.tabIndex >= 0;
        });
        return list.map((e, i) => { const k = `tab-${i + 1}`; e.dataset.tabkey = k; return k; });
      });
      await page.evaluate(() => { const m = document.getElementById('main'); if (m) m.scrollTop = 0; document.getElementById('h-params')?.focus(); });
      const seen = [];
      for (let i = 0; i < 160 && seen.length < expected.length; i++) {
        await page.keyboard.press('Tab');
        const k = await page.evaluate(() => document.activeElement?.dataset?.tabkey || '');
        if (k && !seen.includes(k)) seen.push(k);
      }
      check('llama.cpp 720x400: keyboard reaches every visible control in order', expected.length > 0 && JSON.stringify(seen) === JSON.stringify(expected), `expected ${expected.length}: ${expected.join(',')} | saw ${seen.length}: ${seen.join(',')}`);
      const bar = await page.evaluate(() => {
        const b = document.getElementById('params-save-bar').getBoundingClientRect();
        return { visible: b.top >= 0 && b.bottom <= innerHeight + 1 && b.width <= innerWidth + 1, bottom: Math.round(b.bottom), inner: innerHeight };
      });
      check('llama.cpp 720x400: save bar stays inside the window', bar.visible, JSON.stringify(bar));
    }
    u.done();
  } finally { await u.browser.close(); }
}

// Two long real GPU names: the graphics-card checkbox rows use the full column width, wrap inside it and never clip.
async function verifyGpuRows(label, page) {
  const info = await page.evaluate(() => {
    const list = document.getElementById('p-devices-list');
    if (!list) return { missing: true };
    const param = list.closest('.param');
    const listRect = list.getBoundingClientRect();
    const paramRect = param.getBoundingClientRect();
    const columns = getComputedStyle(list).gridTemplateColumns.split(/\s+/).filter((x) => x && x !== 'none');
    const rows = [...list.querySelectorAll('.switch')].map((sw) => {
      const r = sw.getBoundingClientRect();
      const text = sw.querySelector('span:last-child');
      const range = document.createRange();
      range.selectNodeContents(text);
      const tops = new Set([...range.getClientRects()].filter((q) => q.width > 1).map((q) => Math.round(q.top)));
      const tRect = text.getBoundingClientRect();
      return { text: text.textContent.trim(), width: Math.round(r.width), lines: tops.size, overflow: tRect.right > r.right + 1 || tRect.left < r.left - 1 || sw.scrollWidth > sw.clientWidth + 1 };
    });
    return {
      missing: false, count: rows.length, columns: columns.length, listWidth: Math.round(listRect.width), paramWidth: Math.round(paramRect.width), rows,
      applyCard: !!document.getElementById('params-apply-card'),
      horizontal: Math.max(document.documentElement.scrollWidth - window.innerWidth, document.getElementById('main').scrollWidth - document.getElementById('main').clientWidth, 0),
    };
  });
  check(`${label}: two GPU cards are shown`, !info.missing && info.count === 2, JSON.stringify(info));
  if (info.missing) return;
  check(`${label}: GPU rows use the column width`, info.columns === 1 && info.listWidth >= info.paramWidth - 2 && info.rows.every((r) => r.width >= info.listWidth - 2), JSON.stringify({ columns: info.columns, param: info.paramWidth, list: info.listWidth, widths: info.rows.map((r) => r.width) }));
  check(`${label}: long GPU names wrap within the column without clipping`, info.rows.every((r) => !r.overflow && r.lines <= 2) && info.horizontal === 0, JSON.stringify(info.rows));
  check(`${label}: the apply card stays hidden while nothing runs`, !info.applyCard, String(info.applyCard));
}

const LONG_GPUS = [
  { name: 'NVIDIA GeForce RTX 5080 Laptop GPU', engine_index: 0, vram_gb: 16, free_gb: 13 },
  { name: 'NVIDIA GeForce RTX 4070 Laptop GPU', engine_index: 1, vram_gb: 8, free_gb: 7 },
];
for (const engine of ENGINES) {
  const base = scenario(engine);
  const launch = { ...base.launch, tuning: { ...(base.launch.tuning || {}), devices: [0, 1] } };
  const { u, page } = await openScenario(engine, { gpus: LONG_GPUS, launch });
  try {
    if (engine === 'basalt') await shot(page, 'basalt-gpus-two-cards-zh-dark.png');
    if (checkMode) await verifyGpuRows(`${engine} two long GPU names zh-CN dark`, page);
    u.done();
  } finally { await u.browser.close(); }
}

// Basalt cache precision: the info popover carries the essential details instead of paragraphs under the control.
if (checkMode) {
  const { u, page, catalog } = await openScenario('basalt');
  try {
    await verifyPage('basalt zh-CN dark 1280x900', page, 'basalt', catalog);
    const count = await page.evaluate(() => ({
      why: [...document.querySelectorAll('.param[data-pkey="tuning.cache_type"] > .why')].map((e) => e.textContent.trim()),
      notes: document.querySelectorAll('.param [data-note]').length,
      info: !!document.querySelector('.param[data-pkey="tuning.cache_type"] .info-btn + template'),
      popoverText: document.querySelector('.param[data-pkey="tuning.cache_type"] .info-btn + template')?.innerHTML || '',
    }));
    check('basalt cache precision: one short line, details in the info popover', count.why.length === 1 && count.notes === 0 && count.info, JSON.stringify(count));
    u.done();
  } finally { await u.browser.close(); }
}

if (checkMode) {
  writeFileSync(path.join(out, 'proof.txt'), lines.join('\n') + '\n');
  console.log(failures ? `\n${failures} FAILED` : `\nall ${lines.length} checks passed`);
  process.exit(failures ? 1 : 0);
}
console.log(`screenshots written to ${out}`);
