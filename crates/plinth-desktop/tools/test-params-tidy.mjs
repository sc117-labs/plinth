// Parameters screen tidy: only the options the selected engine really takes are drawn, every option keeps one short
// line, an unsupported saved value stays in the file and is named once, and Basalt's cache details live in the info
// popover instead of paragraphs under the control. The real modules run in Node on the fixture catalog of
// tools/params-tidy-fixture.mjs (the shape `GET /params/catalog` answers). No backend or engine starts.
// Run: node --test tools/test-params-tidy.mjs
import assert from 'node:assert/strict';
import { cpSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { buildCatalog, scenario, ENGINES } from './params-tidy-fixture.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const js = path.join(here, '..', 'ui', 'js');
const i18nDir = path.join(here, '..', 'ui', 'i18n');
const EN = JSON.parse(readFileSync(path.join(i18nDir, 'en.json'), 'utf8'));
const ZH = JSON.parse(readFileSync(path.join(i18nDir, 'zh-CN.json'), 'utf8'));

globalThis.window = globalThis;
globalThis.matchMedia = () => ({ matches: true });
globalThis.addEventListener = () => {};
globalThis.requestAnimationFrame = (fn) => { fn(0); return 1; };
globalThis.cancelAnimationFrame = () => {};
globalThis.setInterval = () => 1;
globalThis.clearInterval = () => {};
globalThis.setTimeout = () => 1;
globalThis.clearTimeout = () => {};
globalThis.MutationObserver = class { observe() {} disconnect() {} };
globalThis.getComputedStyle = () => ({ getPropertyValue: () => '' });
globalThis.HTMLDialogElement = class {};
globalThis.CSS = { escape: (s) => String(s).replace(/["\\]/g, '\\$&') };

function fakeEl(extra = {}) {
  const node = {
    classList: { add() {}, remove() {}, contains: () => false, toggle() {} },
    style: { setProperty() {} }, dataset: {}, children: [], offsetWidth: 0, open: false,
    append() {}, remove() {}, animate: () => ({ finished: Promise.resolve(), cancel() {} }),
    addEventListener() {}, setAttribute() {}, getAttribute: () => null, removeAttribute() {},
    querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => false,
    focus() {}, select() {}, matches: () => false, showPopover() {}, hidePopover() {},
    showModal() { node.open = true; }, close() { node.open = false; },
    get textContent() { return String(node.innerHTML || '').replace(/<[^>]*>/g, ' ').trim(); },
    set textContent(v) { node.innerHTML = v; },
    ...extra,
  };
  return node;
}

const viewEl = fakeEl({ id: 'view', innerHTML: '' });
const toasts = fakeEl({ id: 'toasts' });
const profName = { value: '' };
const dialog = fakeEl({ innerHTML: 'Confirm' });
globalThis.document = {
  documentElement: { lang: 'en', style: { setProperty() {} } },
  hidden: false, activeElement: null,
  addEventListener() {},
  querySelector: (s) => (s.startsWith('[data-view=') ? viewEl : s === '#toasts' ? toasts : s === '#params-prof-name' ? profName : s === '#dlg-confirm' ? dialog : s.startsWith('#dc-') ? fakeEl() : null),
  querySelectorAll: () => [],
  createElement: () => fakeEl(),
  body: fakeEl(),
  getElementById: () => null,
};
globalThis.location = { hash: '#/models/downloaded' };

let serial = 0;
const state = { sc: null, catalog: [], onDisk: new Map(), saveCalls: [], writes: [], profileCalls: [], version: 0 };
const fingerprint = () => ({ identity: 'fixture', mtime_ms: 1000 + ++state.version, size: 100 + state.version, sha256: `sha-${state.version}` });

globalThis.window.__TAURI__ = {
  core: {
    invoke: async (cmd, args) => {
      const req = args?.req || {};
      switch (cmd) {
        case 'settings_get': return { presets: {}, current_model: null, library_files: {} };
        case 'hub_search': return [];
        case 'library': return [];
        case 'settings_set': return req.patch || {};
        case 'hub_probe': return { layers: 32, ctx_train: 32768, kv_heads: 8, head_dim: 64, mtp: true, vision: true };
        case 'instance_start': return { state: 'starting' };
        case 'hub_call': {
          const { method, path: p } = req;
          const ok = (body) => ({ status: 200, body });
          if (p === '/models') return ok({ data: [] });
          if (p === '/models/settings') return ok({ settings: { profiles: [] }, model: { id: state.sc.id } });
          if (p === '/models/profiles' && method === 'POST') {
            state.profileCalls.push(req.body);
            return ok({ model: req.body.model, settings: { profiles: [{ name: req.body.profile.name }], default_profile: null } });
          }
          if (p === '/models/fit') return ok({ fits: true, estimated: true, need_vram_bytes: 8e9, need_ram_bytes: 2e9, offload: 'All on the GPU' });
          if (p === '/params/catalog') {
            const q = new URLSearchParams(req.query || '');
            const engine = q.get('engine') || state.sc.engine;
            const native = q.get('native') === 'true';
            return ok({ schemaVersion: 1, engine, native, owned_flags: [], params: buildCatalog(engine, { native }) });
          }
          if (p === '/models/params' && method === 'GET') {
            const id = decodeURIComponent((req.query || '').match(/model=(.*)$/)?.[1] || '');
            const file = state.onDisk.get(id) || null;
            return ok({ model: id, path: `C:\\params\\${state.sc.file}.launch.json`, exists: !!file, file, fingerprint: file ? fingerprint() : null });
          }
          if (p === '/models/params' && method === 'POST') {
            state.saveCalls.push(req.body);
            state.writes.push(req.body);
            state.onDisk.set(req.body.model, req.body.file);
            return ok({ model: req.body.model, path: `C:\\params\\${state.sc.file}.launch.json`, exists: true, file: req.body.file, fingerprint: fingerprint() });
          }
          return ok({});
        }
        default: return {};
      }
    },
  },
  event: { listen: async () => {} },
};

const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-params-tidy-'));
cpSync(js, dir, { recursive: true });
writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
const file = (n) => new URL(`file:///${path.join(dir, n).replace(/\\/g, '/')}`);
const I = await import(file('i18n.js'));
I.setCatalogs({ en: EN, 'zh-CN': ZH });
I.setLanguage('en');
const store = await import(file('store.js'));
const params = await import(file(path.join('screens', 'params.js')));
const { S } = store;
const btn = () => ({ classList: { add() {}, remove() {} }, dataset: {}, addEventListener() {} });
const html = () => viewEl.innerHTML;
const has = (needle, label) => assert.ok(html().includes(needle), `${label}: expected ${JSON.stringify(needle)} in the page`);
const lacks = (needle, label) => assert.ok(!html().includes(needle), `${label}: ${JSON.stringify(needle)} must not be on the page`);

/** Open one engine's fixture page, with a unique id so the page reloads its file for this test. */
async function open(engine, { launch = null, name = null, native = false } = {}) {
  const sc = scenario(engine);
  const suffix = ++serial;
  const base = String(sc.file).replace(/(\.[^.]+)$/, `-${suffix}$1`);
  const fname = name || base;
  sc.file = fname;
  sc.id = `${sc.repo}/main/${fname}`;
  sc.row.files = [{ id: sc.id, name: fname, size_gb: 20, kind: 'model', hash_state: 'ok' }];
  sc.card.files[0].name = fname;
  const disk = { ...sc.launch, model: sc.id, ...(launch || {}) };
  if (launch?.tuning) disk.tuning = launch.tuning;
  state.sc = sc;
  state.onDisk.clear();
  state.onDisk.set(sc.id, disk);
  state.saveCalls.length = 0;
  state.writes.length = 0;
  state.profileCalls.length = 0;
  viewEl.innerHTML = '';
  S.library = [sc.row];
  S.cards = new Map([[sc.repo, sc.card]]);
  S.current = { repo: sc.repo, file: fname, engine, revision: 'main' };
  S.instance = { state: 'stopped' };
  S.hw = { os: 'Windows', gpus: [{ name: 'Synthetic GPU', engine_index: 0, vram_gb: 12, free_gb: 10 }], cpu: { cores: 16, threads: 32 }, ram_gb: 64 };
  location.hash = `#/models/params/${encodeURIComponent(sc.id)}`;
  await params.render();
  return { sc, disk, catalog: buildCatalog(engine, { native }) };
}
const sliceParam = (key) => {
  const h = html();
  const at = h.indexOf(`data-pkey="${key}"`);
  if (at < 0) return '';
  const next = h.indexOf('<div class="param"', at + 1);
  return h.slice(at, next < 0 ? undefined : next);
};

test('every engine renders only the options it really takes, none disabled as a placeholder', async () => {
  for (const engine of ENGINES) {
    const { catalog } = await open(engine);
    const supported = new Set(catalog.filter((p) => p.supported).map((p) => p.key));
    const rendered = [...html().matchAll(/class="param" data-pkey="([^"]+)"/g)].map((m) => m[1]);
    const extra = rendered.filter((k) => !supported.has(k));
    assert.deepEqual(extra, [], `${engine}: unsupported rows are not rendered`);
    for (const p of catalog.filter((x) => !x.supported)) {
      assert.ok(!html().includes(`data-pkey="${p.key}"`), `${engine}: ${p.key} is unsupported and absent`);
      assert.ok(!html().includes(`id="why-${p.key}"`), `${engine}: ${p.key} has no placeholder reason`);
    }
    assert.ok(!/id="why-/.test(html()), `${engine}: no unsupported reason paragraph exists`);
    assert.ok(!/data-note=/.test(html()), `${engine}: no backend note paragraph is drawn under a control`);
    assert.ok(!/role="note"/.test(html()), `${engine}: no note placeholders remain`);
    // The unsupported option group is gone; a supported row is present and enabled.
    const switchable = catalog.find((p) => p.supported && p.key === 'context');
    assert.ok(switchable && rendered.includes('context'), `${engine}: context is drawn`);
    assert.ok(!/id="p-kv"[^>]*disabled|id="p-preset"[^>]*disabled/.test(html()), `${engine}: supported controls are enabled`);
  }
});

test('Basalt cache precision keeps one short line and the details in the info popover', async () => {
  await open('basalt');
  const block = sliceParam('tuning.cache_type');
  assert.ok(block, 'the cache precision row is drawn');
  assert.equal((block.match(/<p class="why"/g) || []).length, 1, 'exactly one short line under the control');
  assert.match(block, /class="icon-btn info-btn"/, 'an info popover button sits beside the label');
  assert.ok(block.includes('<template>'), 'the extra details are in the existing info popover');
  assert.ok(block.includes(EN['params.cache_type_info_config']) && block.includes(EN['params.cache_type_info_log']), 'the popover carries the two short details');
  assert.ok(!block.includes('params.kv_note.basalt_control'), 'the old long control note is not a paragraph');
  assert.ok(!html().includes('does not report the precision it uses'), 'the old long requested-value sentence is not visible');
  I.setLanguage('zh-CN');
  try {
    await open('basalt');
    const zh = sliceParam('tuning.cache_type');
    assert.ok(zh.includes(ZH['params.cache_type_info_config']) && zh.includes(ZH['params.cache_type_info_log']), 'Chinese popover carries the same short details');
  } finally { I.setLanguage('en'); }
});

test('long lists group common options first and fold the rest under More options', async () => {
  await open('ninfer');
  const h = html();
  const advancedAt = h.indexOf('id="params-advanced"');
  assert.ok(advancedAt > 0, 'the advanced fold exists');
  assert.ok(h.indexOf('id="p-ninfer_kv_dtype"') > 0 && h.indexOf('id="p-ninfer_kv_dtype"') < advancedAt, 'a common memory option comes before the fold');
  assert.ok(h.indexOf('id="p-ninfer_cuda_graphs"') > advancedAt, 'an advanced option sits inside the fold');
  assert.match(h, /data-group="memory"[\s\S]*?<h3 class="t-item">Memory<\/h3>/, 'the existing section style groups the list');
  assert.match(h, /data-group="speed"[\s\S]*?<h3 class="t-item">Speed and precision<\/h3>/, 'and the speed group keeps its own heading');
});

test('saving keeps values of options the engine does not take and says so once in one short line', async () => {
  const launch = {
    context: 8192, preset: 'balanced', gpu_layers: 28, n_cpu_moe: 4, embedding: true,
    tuning: {
      threads: 4, cache_type: 'q8_0', flash_attn: true, parallel: 3, projector_on_cpu: true,
      yarn_target: 65536, resident_experts: true,
    },
  };
  const { sc } = await open('strata', { launch });
  // The supported controls are drawn, the unsupported ones are not.
  for (const id of ['p-kv', 'p-preset']) assert.ok(html().includes(`id="${id}"`), `${id} is drawn`);
  for (const id of ['p-ngl', 'p-cpu_moe', 'p-embedding', 'p-fa', 'p-threads', 'p-parallel', 'p-projector_on_cpu', 'p-yarn', 'p-resident_experts']) {
    assert.ok(!html().includes(`id="${id}"`), `${id} is not drawn for Strata`);
  }
  // One line names every kept value once.
  assert.equal((html().match(/id="params-kept-values"/g) || []).length, 1, 'the kept-values line is said once');
  const kept = (html().match(/id="params-kept-values"[^>]*>([^<]*)</) || [])[1] || '';
  for (const [key, value] of [
    ['params.gpu_layers', 28], ['params.cpu_moe', 4], ['params.embedding', true], ['params.flash_attn', true],
    ['params.threads', 4], ['params.parallel', 3], ['params.projector_on_cpu', true], ['params.yarn_target', 65536], ['params.resident_experts', true],
  ]) {
    assert.ok(kept.includes(`${EN[key]} = ${typeof value === 'string' ? value : JSON.stringify(value)}`), `the line names ${key} = ${value}: ${kept}`);
  }
  assert.ok(kept.includes(EN['params.kept_unused'].split('{list}')[0].replace('{engine}', 'Strata')), 'the line says this engine does not use them');
  // Saving keeps all of them in the launch file, never silently deleting any.
  await params.actions['params-save'](btn());
  assert.equal(state.saveCalls.length, 1, 'one save was sent');
  const saved = state.saveCalls[0].file;
  assert.equal(saved.model, sc.id);
  assert.equal(saved.engine, 'strata');
  assert.equal(saved.gpu_layers, 28, 'gpu_layers kept');
  assert.equal(saved.n_cpu_moe, 4, 'n_cpu_moe kept');
  assert.equal(saved.embedding, true, 'embedding kept');
  assert.equal(saved.tuning.threads, 4, 'the unsupported threads value is kept');
  assert.equal(saved.tuning.cache_type, 'q8_0', 'the shown cache precision is kept');
  assert.equal(saved.tuning.flash_attn, true, 'flash_attn kept');
  assert.equal(saved.tuning.parallel, 3, 'parallel kept');
  assert.equal(saved.tuning.projector_on_cpu, true, 'projector_on_cpu kept');
  assert.equal(saved.tuning.yarn_target, 65536, 'yarn_target kept');
  assert.equal(saved.tuning.resident_experts, true, 'resident_experts kept');
  // A saved profile carries the same kept values: what is written to a profile is unchanged.
  profName.value = 'kept-profile';
  await params.actions['params-save-profile'](btn());
  assert.equal(state.profileCalls.length, 1, 'one profile save was sent');
  const profile = state.profileCalls[0].profile;
  assert.equal(profile.tuning.flash_attn, true, 'profile keeps flash_attn');
  assert.equal(profile.tuning.threads, 4, 'profile keeps threads');
  assert.equal(profile.tuning.parallel, 3, 'profile keeps parallel');
  assert.equal(profile.tuning.projector_on_cpu, true, 'profile keeps projector_on_cpu');
  assert.equal(profile.tuning.yarn_target, 65536, 'profile keeps yarn_target');
  assert.equal(profile.tuning.resident_experts, true, 'profile keeps resident_experts');
  assert.equal(profile.gpu_layers, 28, 'profile keeps gpu_layers');
  assert.equal(profile.n_cpu_moe, 4, 'profile keeps n_cpu_moe');
  assert.equal(profile.embedding, true, 'profile keeps embedding');
});

test('NInfer keeps a saved cache precision the engine does not take and names it in the kept line', async () => {
  const { sc } = await open('ninfer', { launch: { context: 16384, tuning: { cache_type: 'q8_0', threads: 8, ninfer_kv_dtype: 'k8v4' } } });
  lacks('id="p-kv"', 'NInfer has no cache precision control');
  const kept = (html().match(/id="params-kept-values"[^>]*>([^<]*)</) || [])[1] || '';
  assert.ok(kept.includes(`${EN['params.cache_type']} = q8_0`), `cache precision is named once: ${kept}`);
  assert.ok(kept.includes(`${EN['params.threads']} = 8`), `threads is named once: ${kept}`);
  await params.actions['params-save'](btn());
  const saved = state.saveCalls[0].file;
  assert.equal(saved.model, sc.id);
  assert.equal(saved.tuning.cache_type, 'q8_0', 'NInfer keeps the saved cache precision in the file');
  assert.equal(saved.tuning.threads, 8, 'and the saved threads');
  assert.equal(saved.tuning.ninfer_kv_dtype, 'k8v4', 'the supported NInfer option is kept');
});

test('a saved word the engine takes the option for is kept and its short warning is shown once', async () => {
  await open('strata', { launch: { context: 8192, tuning: { cache_type: 'nvfp4' } } });
  const warn = (html().match(/id="p-kv-not-for-engine"[^>]*>([^<]*)</) || [])[1] || '';
  const expected = EN['params.kv_not_for_engine'].replace('{word}', 'nvfp4').replace('{engine}', 'Strata').replace('{options}', 'f16, q8_0, q4_0');
  assert.equal(warn, expected.replace(/'/g, '&#39;'), 'the short params warning is drawn once');
  assert.equal((html().match(/id="p-kv-not-for-engine"/g) || []).length, 1, 'only one warning sits with the control');
  assert.ok(!html().includes(EN['tuning.kv_not_for_engine'].split('{word}')[0]), 'the long legacy sentence is not drawn on this page');
  await params.actions['params-save'](btn());
  assert.equal(state.saveCalls[0].file.tuning.cache_type, 'nvfp4', 'the file keeps its own word for the next decision');
});

test('catalog option names and their one-line descriptions stay short in both languages', () => {
  const labels = new Set(), descriptions = new Set();
  for (const engine of ENGINES) {
    for (const native of engine === 'strata' ? [false, true] : [false]) {
      for (const p of buildCatalog(engine, { native })) {
        if (!p.advanced && p.key === 'engine') continue;
        labels.add(p.label);
        descriptions.add(p.description);
      }
    }
  }
  for (const key of labels) {
    assert.ok(EN[key].length <= 30, `en label short: ${key} (${EN[key].length}) ${EN[key]}`);
    assert.ok(ZH[key].length <= 18, `zh label short: ${key} (${ZH[key].length}) ${ZH[key]}`);
  }
  for (const key of descriptions) {
    assert.ok(EN[key].length <= 60, `en description one short line: ${key} (${EN[key].length}) ${EN[key]}`);
    assert.ok(ZH[key].length <= 28, `zh description one short line: ${key} (${ZH[key].length}) ${ZH[key]}`);
  }
});

test('labels that name their unit do not print it a second time', async () => {
  await open('llama_cpp');
  for (const key of ['gpu_layers', 'tuning.threads', 'tuning.parallel', 'tuning.vision_max_tokens', 'tuning.pool_workers']) {
    const block = sliceParam(key);
    if (!block) continue;
    assert.ok(!/class="t-meta">/.test(block.slice(0, block.indexOf('</label>'))), `${key}: no repeated unit next to the label`);
  }
  assert.ok(!/CPU threads <span class="t-meta">threads<\/span>/.test(html()));
  assert.ok(!/Layers on GPU \(of 32\) <span class="t-meta">layers<\/span>/.test(html()));
  I.setLanguage('zh-CN');
  try {
    await open('llama_cpp');
    assert.ok(!/CPU 线程 <span class="t-meta">线程<\/span>/.test(html()), 'no CPU 线程 线程');
    assert.ok(!/GPU 层数（共 32 层） <span class="t-meta">层<\/span>/.test(html()), 'no GPU 层数（共 32 层） 层');
  } finally { I.setLanguage('en'); }
});

test('the self-repeating next-start card is absent while nothing runs', async () => {
  await open('llama_cpp');
  lacks('id="params-apply-card"', 'no Apply card while stopped');
  lacks('params.next_start', 'and no next-start pill');
  lacks('params.restart_note', 'and no next-start sentence');
});

test('the old static explanation keys are gone from both catalogs', () => {
  for (const key of [
    'params.why_no_option', 'params.why_format_only', 'params.why_capabilities_unknown',
    'params.yarn_off', 'params.kvmem_note', 'params.intro', 'params.next_start', 'params.restart_note',
  ]) {
    assert.ok(!(key in EN) && !(key in ZH), `${key} is removed from both catalogs`);
  }
});
