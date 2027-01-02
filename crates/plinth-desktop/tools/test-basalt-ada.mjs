// Basalt-Ada (Community Edition) UI behaviour (issue #763): the card only appears on Ada/RTX 40
// cards, shows the localized community label and its source repository, keeps official Basalt
// unchanged, and the update row follows the same Ada-only rule.
// Run: node --test tools/test-basalt-ada.mjs
import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, writeFileSync, cpSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const js = path.join(ui, 'js');

const timers = [];
globalThis.window = globalThis;
globalThis.matchMedia = () => ({ matches: true });
globalThis.addEventListener = () => {};
globalThis.requestAnimationFrame = (fn) => { fn(0); return 1; };
globalThis.cancelAnimationFrame = () => {};
globalThis.setInterval = () => 1;
globalThis.clearInterval = () => {};
globalThis.setTimeout = (fn, ms) => { const id = timers.length + 1; timers.push({ id, fn, ms }); return id; };
globalThis.clearTimeout = () => {};
globalThis.MutationObserver = class { observe() {} disconnect() {} };
globalThis.getComputedStyle = () => ({ getPropertyValue: () => '' });
globalThis.HTMLDialogElement = class {};
const fakeEl = () => ({
  classList: { add() {}, remove() {}, contains: () => false, toggle() {} },
  style: { setProperty() {} }, dataset: {}, children: [], offsetWidth: 0,
  append() {}, remove() {}, animate: () => ({ finished: Promise.resolve() }),
  addEventListener() {}, setAttribute() {}, getAttribute: () => null, removeAttribute() {},
  querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => false,
  focus() {}, select() {}, matches: () => false, showPopover() {}, hidePopover() {},
});
const viewEl = { innerHTML: '', textContent: '', querySelector: () => null, querySelectorAll: () => [], contains: () => false, closest: () => null };
globalThis.document = {
  documentElement: { lang: 'en', style: { setProperty() {} } }, hidden: false, activeElement: null,
  addEventListener() {},
  querySelector: (s) => (s.startsWith('[data-view=') ? viewEl : fakeEl()),
  querySelectorAll: () => [], createElement: () => fakeEl(), body: fakeEl(), getElementById: () => null,
};
globalThis.location = { hash: '#/engines' };
let apiSettings = { presets: {}, current_model: null };
let apiHardware = { gpus: [], native_basalt_engine: 'basalt' };
const apiCalls = [];
globalThis.window.__TAURI__ = {
  core: {
    invoke: async (cmd, args) => {
      const req = args?.req;
      apiCalls.push([cmd, req]);
      if (cmd === 'settings_get') return JSON.parse(JSON.stringify(apiSettings));
      if (cmd === 'settings_set') {
        apiSettings = { ...apiSettings, ...(req?.patch || {}) };
        return JSON.parse(JSON.stringify(apiSettings));
      }
      if (cmd === 'hardware_profile') return JSON.parse(JSON.stringify(apiHardware));
      return {};
    },
  },
  event: { listen: async () => {} },
};

const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-basalt-ada-'));
cpSync(js, dir, { recursive: true });
writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
const file = (n) => new URL(`file:///${path.join(dir, n).replace(/\\/g, '/')}`);
const i18n = await import(file('i18n.js'));
const zh = JSON.parse(readFileSync(path.join(ui, 'i18n/zh-CN.json'), 'utf8'));
const en = JSON.parse(readFileSync(path.join(ui, 'i18n/en.json'), 'utf8'));
i18n.setCatalogs({ 'zh-CN': zh, en });
const { t } = i18n;
const store = await import(file('store.js'));
const kv = await import(file('kv.js'));
const nativepack = await import(file('nativepack.js'));
const hub = await import(file('hub.js'));
const engines = await import(file(path.join('screens', 'engines.js')));
const engupd = await import(file('engupd.js'));
const util = await import(file('util.js'));
const { S } = store;
const { H } = hub;

const REPO = 'demo/ada-cards';
const FILE = 'Qwen4-35B-A3B-Q4_K_XL.gguf';
const BASALT = {
  id: 'basalt', name: 'Basalt', note: { code: 'engine_note_basalt' }, installed: true,
  support: { level: 'limited', reasons: [] }, install_parts: [],
};
const ADA = {
  id: 'basalt_ada', name: 'Basalt-Ada (Community Edition)', note: { code: 'engine_note_basalt_ada' },
  source_repo: 'KurrynDev13/Basalt-Ada', community: true, installed: false,
  support: { level: 'limited', reasons: [] },
  install_parts: [
    { name: 'control', label: 'Python', bytes: 63_000_000, present: true },
    { name: 'engine', label: 'Basalt-Ada engine (basalt-v0.12.0-ada.2-windows-x64.zip)', bytes: 74_445_012, present: false },
  ],
  install_note: 'Basalt-Ada (Community Edition) is community-maintained by KurrynDev13/Basalt-Ada (MIT). Plinth has not verified it on real RTX 40 hardware.',
};

function setup(cc = '8.9') {
  S.instance = { state: 'stopped' };
  S.current = { repo: REPO, file: FILE, engine: 'llama_cpp' };
  S.library = [{ id: `${REPO}/${FILE}`, repo: REPO, files: [{ name: FILE, id: `${REPO}/${FILE}` }] }];
  S.cards.clear();
  S.cards.set(REPO, {
    repo: REPO, name: 'Qwen4-35B-A3B', recommended: 0, engines: ['llama_cpp'], engine_default: 'llama_cpp',
    engine_order: [{ engine: 'llama_cpp', reason: { code: 'engine_choice_fallback' }, fallback: true }],
    files: [{ name: FILE, size_gb: 18, quant: 'Q4_K_XL', verdict: { ctx: 8192, gpu_layers: 99, cpu_moe: false, level: 'smooth', vram_gb: 14, ram_gb: 4, estimate: false } }],
  });
  S.engines = [BASALT, ADA];
  S.engineScan = { folders: [], env: [] };
  S.foundUse = null;
  S.engineTask = null;
  S.engUpd = null;
  S.engUpdRun = { busy: false };
  S.hw = { native_basalt_engine: cc === '8.9' ? 'basalt_ada' : 'basalt', gpus: [{ name: cc === '8.9' ? 'NVIDIA GeForce RTX 4090' : 'NVIDIA GeForce RTX 5070 Ti', vendor: 'nvidia', cuda_cc: cc, vram_gb: 24 }], ram: { total_gb: 32 } };
  S.savedGb = 0;
  H.ready = true; H.loading = true; H.benchAsked = true; H.error = null;
  viewEl.innerHTML = '';
}

const card = (id) => {
  const marker = `data-eng="${id}"`;
  const i = viewEl.innerHTML.indexOf(`<div class="row eng-card`);
  const parts = viewEl.innerHTML.split('<div class="row eng-card');
  return parts.find((p) => p.includes(marker)) || '';
};

test('Basalt-Ada appears on Ada with its localized name, source repository and community note', () => {
  for (const [lang, name, summary, noteNeedle] of [
    ['zh-CN', 'Basalt-Ada（社区版）', /社区维护/, /社区维护/],
    ['en', 'Basalt-Ada (Community Edition)', /Community Basalt-Ada fork/, /not verified on real RTX 40 hardware/],
  ]) {
    i18n.setLanguage(lang);
    setup('8.9');
    engines.render();
    const html = viewEl.innerHTML;
    const ada = card('basalt_ada');
    assert.ok(ada, `${lang}: Basalt-Ada card is rendered on Ada hardware`);
    assert.ok(ada.includes(name), `${lang}: the localized community label is on the card`);
    assert.ok(ada.includes('KurrynDev13/Basalt-Ada'), `${lang}: the source repository is visible`);
    assert.match(ada, summary, `${lang}: the summary says it is community maintained`);
    assert.ok(ada.includes(t('studio.engine_summary_basalt_ada')), `${lang}: summary comes from the catalog`);
    assert.ok(ada.includes(util.esc(t('msg.engine_note_basalt_ada'))), `${lang}: details carry the note`);
    assert.match(ada, /not verified|未在 RTX 40 实机验证/, `${lang}: the note says RTX 40 hardware was not verified`);
    assert.ok(ada.includes('data-action="eng-install" data-eng="basalt_ada"'), `${lang}: an uninstalled Ada build has its Install button`);
    // Official Basalt is untouched: its own row, name and note still render beside it.
    const official = card('basalt');
    assert.ok(official, `${lang}: official Basalt keeps its own card on Ada`);
    assert.ok(official.includes('>Basalt<'), `${lang}: official Basalt keeps its own name`);
    assert.ok(official.includes(util.esc(t('msg.engine_note_basalt'))), `${lang}: official Basalt keeps its note`);
    assert.ok(!official.includes('basalt_ada') && !official.includes('KurrynDev13'), `${lang}: official Basalt has no Ada fields`);
  }
});

test('Basalt-Ada does not appear on Blackwell, Ampere or other cards', () => {
  for (const cc of ['12.0', '8.6', '7.5', '']) {
    i18n.setLanguage('zh-CN');
    setup(cc);
    engines.render();
    assert.ok(!card('basalt_ada'), `cc ${cc}: the Ada card must not appear on another card`);
    assert.ok(card('basalt'), `cc ${cc}: official Basalt remains listed`);
    assert.ok(!viewEl.innerHTML.includes('data-action="eng-install" data-eng="basalt_ada"'), `cc ${cc}: no Ada install button`);
  }
});

test('the update card follows the same Ada-only rule and keeps the official Basalt row', () => {
  for (const [lang, cc, expectAda] of [['zh-CN', '8.9', true], ['en', '8.9', true], ['en', '12.0', false], ['zh-CN', '8.6', false]]) {
    i18n.setLanguage(lang);
    setup(cc);
    S.engUpd = { checked_ms: Date.now(), engines: [
      { id: 'basalt', installed: true, installed_version: 'v0.12.0', latest_version: 'v0.12.0', can_update: false, update_available: false, trust: 'pinned' },
      { id: 'basalt_ada', installed: true, installed_version: 'v0.12.0-ada.1', latest_version: 'v0.12.0-ada.2', upstream_version: 'v0.12.0-ada.2', verified_version: 'v0.12.0-ada.2', update_available: true, can_update: true, trust: 'github_official', download_bytes: 74_445_012, other_gpus: true },
    ] };
    const html = engupd.engUpdCard('engines');
    assert.ok(html.includes('data-engine="basalt"'), `${lang}/${cc}: official Basalt update row remains`);
    assert.equal(html.includes('data-engine="basalt_ada"'), expectAda, `${lang}/${cc}: Ada update row visibility`);
    if (expectAda) {
      assert.ok(html.includes(t('engupd.gpus.basalt_ada')), `${lang}: Ada update row carries the community/not-verified sentence`);
      assert.ok(html.includes('v0.12.0-ada.2'), `${lang}: Ada update action uses its own version`);
      assert.ok(html.includes(util.ENGINE_NAME.basalt_ada), `${lang}: update row uses the localized community name`);
    }
  }
});

test('the catalogs name the community fork, MIT and the unverified RTX 40 status in both languages', () => {
  for (const [lang, cat, needle] of [['en', en, /community-maintained|Community/i], ['zh-CN', zh, /社区/]]) {
    for (const key of ['common.basalt_ada_engine', 'msg.engine_note_basalt_ada', 'msg.engine_choice_basalt_ada', 'msg.basalt_ada_gguf_compat', 'studio.engine_summary_basalt_ada', 'engupd.gpus.basalt_ada']) {
      assert.ok(cat[key], `${lang}: ${key} exists`);
      if (key !== 'common.basalt_ada_engine') assert.match(cat[key], needle, `${lang}: ${key} says who maintains it`);
    }
    assert.match(cat['msg.engine_note_basalt_ada'], /KurrynDev13\/Basalt-Ada/, `${lang}: note names the source repository`);
    assert.match(cat['msg.engine_note_basalt_ada'], /MIT/, `${lang}: note names the license`);
    assert.match(cat['msg.engine_note_basalt_ada'], lang === 'en' ? /not verified.*RTX 40|not.*verified.*RTX 40/i : /没有在 RTX 40 实机上验证/, `${lang}: note says Plinth has not verified it on RTX 40 hardware`);
    assert.match(cat['msg.engine_note_basalt_ada'], /GitHub(?:'s)? official API|GitHub 官方 API/, `${lang}: note states the checksum source`);
    assert.match(cat['msg.engine_note_basalt_ada'], lang === 'en' ? /not placed ahead of existing engines/i : /不排在现有引擎之前/, `${lang}: note states the recommendation order rule`);
    assert.ok(cat['studio.engine_summary_basalt_ada'].length <= (lang === 'en' ? 90 : 60), `${lang}: summary stays one line`);
  }
  // Official Basalt's own copy is unchanged.
  assert.match(en['msg.engine_note_basalt'], /Basalt v0\.7\.1 was tested/);
  assert.equal(String(util.ENGINE_NAME.basalt), t('common.basalt_engine'));
  assert.equal(String(util.ENGINE_NAME.basalt_ada), t('common.basalt_ada_engine'));
});

test('a native .basalt pack follows the backend card choice, not the first GPU in the list', () => {
  // 4090 24G + 5070 Ti 16G: the UI lists the 4090 first, but the backend anchors on the Blackwell card.
  S.hw = {
    native_basalt_engine: 'basalt',
    gpus: [
      { name: 'RTX 4090', vendor: 'nvidia', cuda_cc: '8.9', vram_gb: 24, virtual_display: false, engine_index: 0 },
      { name: 'RTX 5070 Ti', vendor: 'nvidia', cuda_cc: '12.0', vram_gb: 16, virtual_display: false, engine_index: 1 },
    ],
  };
  assert.equal(store.packEngineOfFile('Model.basalt'), 'basalt');
  const legacy = { repo: 'r', file: 'Model.basalt', engine: 'llama_cpp', build: { version: 'old', backend: 'cuda13' } };
  const corrected = store.withPackEngine(legacy);
  assert.equal(corrected.engine, 'basalt');
  assert.equal(corrected.build, undefined, 'a build of the previous engine is not carried to the pack reader');
  const chosenAda = { repo: 'r', file: 'Model.basalt', engine: 'basalt_ada', build: { version: 'v0.12.0-ada.2', backend: 'cuda13' } };
  assert.equal(store.withPackEngine(chosenAda), chosenAda, 'an explicit Basalt-Ada choice is preserved');
  const chosenOfficial = { repo: 'r', file: 'Model.basalt', engine: 'basalt', build: { version: 'v0.12.0', backend: 'cuda13' } };
  assert.equal(store.withPackEngine(chosenOfficial), chosenOfficial, 'an explicit official Basalt choice is preserved');

  // 3090 24G + 4070 12G: the 3090 is listed first, but the backend anchors on the Ada 4070.
  S.hw = {
    native_basalt_engine: 'basalt_ada',
    gpus: [
      { name: 'RTX 3090', vendor: 'nvidia', cuda_cc: '8.6', vram_gb: 24, virtual_display: false, engine_index: 0 },
      { name: 'RTX 4070', vendor: 'nvidia', cuda_cc: '8.9', vram_gb: 12, virtual_display: false, engine_index: 1 },
    ],
  };
  assert.equal(store.packEngineOfFile('Model.basalt'), 'basalt_ada');
  assert.equal(store.withPackEngine({ repo: 'r', file: 'Model.basalt', engine: 'llama_cpp' }).engine, 'basalt_ada');
  const explicitOfficial = { repo: 'r', file: 'Model.basalt', engine: 'basalt', build: { version: 'v0.12.0', backend: 'cuda13' } };
  assert.equal(store.withPackEngine(explicitOfficial), explicitOfficial, 'explicit official Basalt is kept on the Ada-mixed card too');

  // No backend hint yet (hardware not loaded or older backend): derive nothing from the raw GPU list.
  S.hw = { gpus: [{ name: 'RTX 4080', cuda_cc: '8.9', vram_gb: 16, engine_index: 0 }] };
  assert.equal(store.packEngineOfFile('Model.basalt'), '');
  const before = { repo: 'r', file: 'Model.basalt', engine: 'basalt_ada', build: { version: 'v0.12.0-ada.2', backend: 'cuda13' } };
  assert.equal(store.withPackEngine(before), before, 'nothing is rewritten before hardware arrives');
});

test('settings arriving before hardware neither rewrite nor save a pack selection', async () => {
  const saved = { repo: 'r', file: 'Model.basalt', engine: 'basalt_ada', build: { version: 'v0.12.0-ada.2', backend: 'cuda13' } };
  S.hw = null; S.settings = null; S.current = null;
  apiSettings = { presets: {}, current_model: JSON.parse(JSON.stringify(saved)) };
  apiCalls.length = 0;
  await store.refresh(['settings']);
  assert.deepEqual(S.current, saved, 'a saved Basalt-Ada selection is kept when settings arrive first');
  assert.ok(!apiCalls.some(([c]) => c === 'settings_set'), 'no guessed rewrite is persisted before hardware arrives');

  const legacy = { repo: 'r', file: 'Model.basalt', engine: 'llama_cpp', build: { version: 'old', backend: 'cuda13' } };
  apiSettings = { presets: {}, current_model: JSON.parse(JSON.stringify(legacy)) };
  apiCalls.length = 0;
  await store.refresh(['settings']);
  assert.deepEqual(S.current, legacy, 'a legacy selection is not rewritten before hardware arrives');
  assert.ok(!apiCalls.some(([c]) => c === 'settings_set'));

  apiHardware = {
    native_basalt_engine: 'basalt_ada',
    gpus: [{ name: 'RTX 4080', vendor: 'nvidia', cuda_cc: '8.9', vram_gb: 16, engine_index: 0 }],
  };
  await store.refresh(['hw']);
  assert.equal(S.current.engine, 'basalt_ada', 'once hardware arrives the legacy pack goes to the backend reader');
  assert.equal(S.current.build, undefined);
  assert.ok(apiCalls.some(([c, req]) => c === 'settings_set' && req?.patch?.current_model?.engine === 'basalt_ada'), JSON.stringify(apiCalls));

  // An explicit official Basalt choice on the same Ada card stays, and is never written over.
  apiSettings = { presets: {}, current_model: { repo: 'r', file: 'Model.basalt', engine: 'basalt', build: { version: 'v0.12.0', backend: 'cuda13' } } };
  apiCalls.length = 0;
  await store.refresh(['hw', 'settings']);
  assert.equal(S.current.engine, 'basalt');
  assert.deepEqual(S.current.build, { version: 'v0.12.0', backend: 'cuda13' });
  assert.ok(!apiCalls.some(([c]) => c === 'settings_set'));
});

test('.strata and .ninfer reader fixes persist in settings-first and hardware-first order', async () => {
  const hw = {
    native_basalt_engine: 'basalt',
    gpus: [{ name: 'RTX 5070 Ti', vendor: 'nvidia', cuda_cc: '12.0', vram_gb: 16, engine_index: 0 }],
  };
  for (const [file, reader] of [['Model.strata', 'strata'], ['Model.ninfer', 'ninfer']]) {
    for (const order of ['settings-first', 'hardware-first']) {
      apiHardware = JSON.parse(JSON.stringify(hw));
      apiSettings = {
        presets: {},
        current_model: { repo: 'r', file, engine: 'llama_cpp', build: { version: 'old', backend: 'cuda13' } },
      };
      S.hw = null; S.settings = null; S.current = null;
      apiCalls.length = 0;
      if (order === 'settings-first') {
        await store.refresh(['settings']);
        assert.equal(S.current.engine, reader, `${file}/${order}: corrected in memory`);
        assert.equal(S.current.build, undefined, `${file}/${order}: the previous engine's build is dropped`);
        assert.equal(apiSettings.current_model.engine, reader, `${file}/${order}: fixed reader saved before hardware arrives`);
        assert.ok(apiCalls.some(([c, req]) => c === 'settings_set' && req?.patch?.current_model?.engine === reader), `${file}/${order}: settings_set sent while hardware is still unknown`);
        await store.refresh(['hw']);
        assert.equal(apiSettings.current_model.engine, reader, `${file}/${order}: stays saved after hardware arrives`);
      } else {
        await store.refresh(['hw']);
        await store.refresh(['settings']);
        assert.equal(S.current.engine, reader, `${file}/${order}: corrected in memory`);
        assert.equal(S.current.build, undefined, `${file}/${order}: the previous engine's build is dropped`);
        assert.equal(apiSettings.current_model.engine, reader, `${file}/${order}: fixed reader saved with hardware already present`);
        assert.ok(apiCalls.some(([c, req]) => c === 'settings_set' && req?.patch?.current_model?.engine === reader), `${file}/${order}: settings_set sent`);
      }
    }
  }
});

test('Basalt-Ada is in the shared KV and native-pack engine tables', () => {
  assert.deepEqual(kv.kvAcceptedOptions('basalt_ada'), kv.kvAcceptedOptions('basalt'));
  assert.ok(kv.kvAcceptedOptions('basalt_ada').includes('nvfp4'));
  assert.ok(kv.kvOptions([], 'basalt_ada').includes('nvfp4'));
  assert.equal(kv.kvAccepted('basalt_ada', 'nvfp4'), true);
  const pack = { repo: 'SC117/Qwen4-35B-A3B-abliterated-Basalt', file: 'Qwen4-35B-A3B-abliterated-NVFP4.basalt', size_bytes: 34_384_266_513, known: true };
  assert.equal(nativepack.publishedPack([{ id: 'basalt_ada', native_pack: pack }]).file, pack.file);
  const ggufCard = { repo: 'SC117/Qwen4-35B-A3B-abliterated', name: 'Qwen4', recommended: 0, engines: ['basalt_ada'], files: [{ name: 'Qwen4-35B-A3B-abliterated-Q4_K_M.gguf', size_gb: 21.5 }] };
  const line = nativepack.packLine({ card: ggufCard, engines: [{ id: 'basalt_ada', native_pack: pack }], library: [{ repo: ggufCard.repo, files: ggufCard.files }] });
  assert.equal(line?.kind, 'hint', 'a Basalt-Ada-capable card still offers the published pack');
  const root = path.join(here, '..', 'ui', 'js');
  assert.match(readFileSync(path.join(root, 'screens', 'params.js'), 'utf8'), /basalt_ada:\s*\{\s*kv:\s*true,\s*devices:\s*true,\s*parallel:\s*true,\s*resident_experts:\s*true,\s*resident_budget_gib:\s*true,\s*checkpoint_pool_mib:\s*true,\s*fit_max_tokens:\s*true,\s*spec:\s*true\s*\}/);
  assert.match(readFileSync(path.join(root, 'screens', 'tuning.js'), 'utf8'), /basalt_ada:\s*\{\s*kv:\s*true,\s*devices:\s*true\s*\}/);
  assert.match(readFileSync(path.join(root, 'screens', 'monitor.js'), 'utf8'), /basalt_ada:\s*t\('common\.basalt_ada_engine'\)/);
});
