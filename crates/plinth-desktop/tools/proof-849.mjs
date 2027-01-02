// Issue #849 usability acceptance and screenshots: real desktop app, isolated throw-away data root
// (update_mode remind — the build's non-automatic mode — with no staged update), fake engine builds
// named v0.7.1 and v0.12.0 and a fake llama.cpp build, no real model library and no GPU/network.
// Build first: cargo build -p plinth-desktop --features custom-protocol
//              cargo build -p plinth-engines --bin plinth_fake_engine --example fake_llama_server
// Run: PLINTH_PLAYWRIGHT_FROM=<path to playwright-core/package.json> node tools/proof-849.mjs
// Screenshots: crates/plinth-desktop/screenshots/849/
import { copyFileSync, existsSync, mkdirSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launch } from './drive.mjs';
import { WORK } from './workdir.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.join(here, '../../..');
const shots = path.join(here, '../screenshots/849');
mkdirSync(shots, { recursive: true });
const base = `${process.env.PLINTH_PROOF_DIR || `${WORK}/tmp`}/proof-849`;
const lib = `${base}/lib`;
const profile = `${base}/profile`;
const ex = path.join(root, 'target', 'debug', 'examples');
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const results = [];
const check = (name, ok, detail = '') => { results.push({ name, ok: !!ok, detail }); console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? '  -- ' + detail : ''}`); };
const win = (p) => p.replace(/\//g, '\\');

rmSync(base, { recursive: true, force: true });
mkdirSync(profile, { recursive: true });
mkdirSync(`${lib}/instances`, { recursive: true });
mkdirSync(`${lib}/models/org/demo/main`, { recursive: true });

function gguf() {
  const s = (x) => { const b = Buffer.from(x); const l = Buffer.alloc(8); l.writeBigUInt64LE(BigInt(b.length)); return Buffer.concat([l, b]); };
  const h = Buffer.alloc(24); h.write('GGUF'); h.writeUInt32LE(3, 4); h.writeBigUInt64LE(2n, 8); h.writeBigUInt64LE(1n, 16);
  const ty = Buffer.alloc(4); ty.writeUInt32LE(8);
  const matrix = (name, offset) => {
    const info = Buffer.alloc(32);
    info.writeUInt32LE(2); info.writeBigUInt64LE(4n, 4); info.writeBigUInt64LE(4n, 12); info.writeBigUInt64LE(offset, 24);
    return Buffer.concat([s(name), info]);
  };
  const body = Buffer.concat([h, s('general.architecture'), ty, s('llama'), matrix('a.weight', 0n), matrix('b.weight', 64n)]);
  return Buffer.concat([body, Buffer.alloc(4096 - body.length)]);
}
const modelBytes = gguf();
const modelPath = `${lib}/models/org/demo/main/demo.gguf`;
writeFileSync(modelPath, modelBytes);
// The model page's current default: a saved profile with context 32768.
writeFileSync(`${lib}/models/org/demo/main/plinth.model.json`, JSON.stringify({
  schema: 1,
  models: { 'demo.gguf': {
    profiles: [{ name: 'Long chat', engine: 'llama_cpp', preset: 'balanced', context: 32768 }],
    default_profile: 'Long chat',
  } },
}, null, 2));

// Two fake builds named v0.7.1 and v0.12.0 (the issue's Basalt-style version names). They are listed
// and switched in the page; the running instance below uses the llama.cpp fake server.
const engineJson = (engine, version, backend, exeName) => JSON.stringify({
  engine, version, backend, commit: null, mode: 'downloaded', server_exe: exeName, bin_dir: '',
  components: {}, imported_from: null, created_at: '2026-01-01T00:00:00.000Z', manifest: false,
});
for (const version of ['v0.7.1', 'v0.12.0']) {
  const dir = `${lib}/engines/polystrata/${version}-cuda13`;
  mkdirSync(dir, { recursive: true });
  copyFileSync(`${ex}/fake_llama_server.exe`, `${dir}/strata-poly.exe`);
  writeFileSync(`${dir}/engine.json`, engineJson('polystrata', version, 'cuda13', 'strata-poly.exe'));
}
writeFileSync(`${lib}/engines/polystrata/active.json`, JSON.stringify({
  active: 'v0.12.0-cuda13', previous: 'v0.7.1-cuda13', switched_at: '2027-01-01T00:00:00.000Z', note: 'test switch',
}));
// The llama.cpp fake build that actually starts (no GPU, a real loopback fake server).
const lamaDir = `${lib}/engines/llama_cpp/b100-cpu`;
mkdirSync(lamaDir, { recursive: true });
copyFileSync(`${ex}/fake_llama_server.exe`, `${lamaDir}/llama-server.exe`);
writeFileSync(`${lamaDir}/fake.txt`, 'build=100\nmode=ok\n');
writeFileSync(`${lamaDir}/engine.json`, JSON.stringify({
  engine: 'llama_cpp', version: 'b100', backend: 'cpu', commit: null, mode: 'downloaded',
  external_dir: null, imported_from: null, created_at: '2026-01-01T00:00:00.000Z',
}));
// A crashing build for the failed-start row and its log entry.
const crashDir = `${lib}/engines/llama_cpp/b101-cpu`;
mkdirSync(crashDir, { recursive: true });
copyFileSync(`${ex}/fake_llama_server.exe`, `${crashDir}/llama-server.exe`);
writeFileSync(`${crashDir}/fake.txt`, 'build=101\nmode=crash\n');
writeFileSync(`${crashDir}/engine.json`, JSON.stringify({
  engine: 'llama_cpp', version: 'b101', backend: 'cpu', commit: null, mode: 'downloaded',
  external_dir: null, imported_from: null, created_at: '2026-01-01T00:00:00.000Z',
}));

const model = { sha256: null, library_id: 'org/demo/main/demo.gguf', name: 'demo.gguf', size_bytes: modelBytes.length, shards: 1 };
const now = '2027-01-01T00:00:00.000Z';
const baseInst = (alias, modelAlias, engine, launch = {}) => ({
  schema: 1, alias, model_alias: modelAlias, created_at: now, updated_at: now,
  engine, model,
  launch: { preset: 'balanced', devices: 'auto', embedding: false, extra_args: [], ...launch },
});
writeFileSync(`${lib}/instances/default.json`, JSON.stringify(baseInst('default', 'default-chat', {
  id: 'polystrata', version: 'v0.7.1', backend: 'cuda13', commit: null, build_dir: 'engines/polystrata/v0.7.1-cuda13',
}, { context: 205824, threads: 6 }), null, 2));
writeFileSync(`${lib}/instances/follower.json`, JSON.stringify(baseInst('follower', 'follower-chat', {
  id: 'polystrata', version: null, backend: null, commit: null, build_dir: null, follow_active: true,
}, { context: 32768 }), null, 2));
writeFileSync(`${lib}/instances/runner.json`, JSON.stringify(baseInst('runner', 'runner-chat', {
  id: 'llama_cpp', version: 'b100', backend: 'cpu', commit: null, build_dir: 'engines/llama_cpp/b100-cpu',
}, { context: 32768 }), null, 2));
writeFileSync(`${lib}/instances/failing.json`, JSON.stringify(baseInst('failing', 'failing-chat', {
  id: 'llama_cpp', version: 'b101', backend: 'cpu', commit: null, build_dir: 'engines/llama_cpp/b101-cpu',
}, { context: 32768 }), null, 2));

// Isolated data root: no staged update, non-automatic update mode (remind), no real credentials.
writeFileSync(`${profile}/settings.json`, JSON.stringify({
  schema: 1, library_roots: [win(lib)], active_library: win(lib), library_root: win(lib), library_root_chosen: true,
  gateway_port: 17949, language: 'zh-CN', telemetry: false,
}));
writeFileSync(`${profile}/desktop-ui.json`, JSON.stringify({
  theme: 'dark', ui_language: 'zh-CN', update_mode: 'remind', update_endpoint: '', update_sources: [],
  onboarding: { done: true, step: 8, choices: {} },
}));
rmSync(`${profile}/updates`, { recursive: true, force: true });

const app = await launch({ data: profile, port: 9251, env: {
  PLINTH_LEGACY_DIR: `${profile}/empty-legacy`,
  PLINTH_MAX_NEW_BYTES: '5000000000',
  PLINTH_CHECK_DELAY_SECS: '99999',
} });
const { page, logs } = app;
const inv = (c, r) => page.evaluate(([c2, r2]) => window.__TAURI_INTERNALS__.invoke(c2, r2 === undefined ? {} : { req: r2 }), [c, r]);
const go = async (h) => { await page.evaluate((h2) => { location.hash = h2; }, h); await page.waitForTimeout(900); };
const theme = (t) => page.evaluate((t2) => { document.documentElement.dataset.theme = t2; }, t);
const shot = async (name) => { await page.waitForTimeout(250); await page.screenshot({ path: `${shots}/${name}.png` }); };
const rowText = (alias) => page.locator(`.ins-row[data-alias="${alias}"]`).innerText();
const readInst = (alias) => JSON.parse(readFileSync(`${lib}/instances/${alias}.json`, 'utf8'));

let failures = 0;
const fail = (name, detail) => { failures += 1; check(name, false, detail); };
try {
  await page.setViewportSize({ width: 1280, height: 900 });
  await page.waitForTimeout(3500);
  if (await page.evaluate(() => document.getElementById('onb')?.open)) { await page.click('#onb [data-action="onb-skip"]').catch(() => {}); await page.waitForTimeout(400); }
  check('isolated profile has update_mode remind and no staged update', readFileSync(`${profile}/desktop-ui.json`, 'utf8').includes('"update_mode":"remind"') && !existsSync(`${profile}/updates/pending.bin`) && !existsSync(`${profile}/updates/pending.json`));
  const us = await inv('update_status', {});
  check('the running app reports no pending update', us.pending === null, JSON.stringify(us));

  // ---- A + B: instances page provenance chips, pinned build chip/action, launch settings dialog ----
  await go('#/workspace/instances');
  await page.waitForSelector('.ins-row[data-alias="default"]', { timeout: 30000 });
  let dflt = await rowText('default');
  check('the old default instance shows a short pinned-build chip with v0.7.1', dflt.includes('固定 v0.7.1'), dflt.replace(/\s+/g, ' '));
  check('it offers an explicit action to switch to the current v0.12.0 build', dflt.includes('切换到 v0.12.0') && await page.locator('[data-action="ins-use-build"][data-alias="default"]').count() === 1);
  check('the launch override chip names the effective context and the model default', dflt.includes('上下文长度 205824 · 模型默认 32768') && dflt.includes('CPU 线程 6 · 模型默认未设置'), dflt.replace(/\s+/g, ' '));
  const actionGeom = async () => page.evaluate(() => {
    const row = document.querySelector('.ins-row[data-alias="default"]');
    const act = row?.querySelector('.ins-act');
    if (!act) return null;
    const groups = [...act.children].filter((c) => c.classList?.contains('chips'));
    return {
      inGrow: !!row.querySelector('.ins-launch-row [data-action="ins-launch"], .ins-launch-row [data-action="ins-use-build"]'),
      groups: groups.map((g) => {
        const bs = [...g.querySelectorAll('.btn')];
        const first = bs[0]?.getBoundingClientRect();
        const last = bs[bs.length - 1]?.getBoundingClientRect();
        return { actions: bs.map((b) => b.dataset.action), firstLeft: first?.left, lastRight: last?.right };
      }),
    };
  });
  const geom1280 = await actionGeom();
  check('saved-model row actions share one aligned action area, right edges flush', geom1280 && !geom1280.inGrow && geom1280.groups.length === 2 && geom1280.groups.some((g) => g.actions.includes('ins-launch')) && geom1280.groups.some((g) => g.actions.includes('ins-use-build')) && Math.abs(geom1280.groups[0].lastRight - geom1280.groups[1].lastRight) <= 1, JSON.stringify(geom1280));
  const followerRow = await rowText('follower');
  check('the follow_active row says it follows the active build and has Start enabled', followerRow.includes('跟随活动构建') && !followerRow.includes('还没有选引擎版本') && await page.locator('[data-action="ins-start"][data-alias="follower"]').getAttribute('aria-disabled') !== 'true', followerRow.replace(/\s+/g, ' '));
  await theme('dark'); await shot('instances-zh-dark');
  await theme('light'); await shot('instances-zh-light');

  // Launch settings dialog: model vs effective, per-field reset keeps the other explicit setting, undo restores it.
  await theme('dark');
  await page.click('[data-action="ins-launch"][data-alias="default"]');
  await page.waitForSelector('#dlg-instance-launch[open]', { timeout: 8000 });
  let dlg = await page.locator('#dlg-instance-launch').innerText();
  const ctxRow = await page.evaluate(() => {
    const row = document.querySelector('#dlg-instance-launch .ins-launch-line[data-field="context"]');
    return {
      model: row?.querySelector('[data-role="model-value"]')?.textContent?.trim(),
      value: row?.querySelector('[data-il-field="context"]')?.value,
      chip: !!row?.querySelector('.ins-launch-override'),
    };
  });
  check('launch settings dialog shows model default and effective value labels', dlg.includes('模型默认值') && dlg.includes('实际使用') && ctxRow.model === '32768' && ctxRow.value === '205824', JSON.stringify(ctxRow));
  check('the overridden field carries the override chip and Use model default action', ctxRow.chip && dlg.includes('实例覆盖') && dlg.includes('使用模型默认值') && dlg.includes('全部使用模型默认值'));
  const dialogChrome = await page.evaluate(() => {
    const d = document.getElementById('dlg-instance-launch');
    const closers = [...d.querySelectorAll('[data-action="il-close"]')];
    return {
      eyebrows: d.querySelectorAll('.t-eyebrow').length,
      closers: closers.length,
      visibleClosers: closers.filter((b) => b.getClientRects().length > 0).length,
      infoBtn: !!d.querySelector('.title-info .info-btn'),
      rows: [...d.querySelectorAll('.ins-launch-line')].map((r) => ({ key: r.dataset.field, saved: r.dataset.savedOverride, reset: !!r.querySelector('[data-action="il-use-default"]') })),
    };
  });
  check('launch dialog has no repeated eyebrow and exactly one Close button', dialogChrome.eyebrows === 0 && dialogChrome.closers === 1 && dialogChrome.visibleClosers === 1 && dialogChrome.infoBtn, JSON.stringify(dialogChrome));
  check('Use model default appears only on rows saved as overrides', dialogChrome.rows.length > 0 && dialogChrome.rows.every((r) => r.reset === (r.saved === 'true')), JSON.stringify(dialogChrome.rows));
  check('the two explanatory lines are not inline in the dialog', !dlg.includes('实例值会覆盖模型页') && !dlg.includes('模型默认值来源'), dlg.replace(/\s+/g, ' ').slice(0, 320));
  await page.click('#dlg-instance-launch .title-info .info-btn');
  await page.waitForTimeout(300);
  const infoText = await page.locator('#info-card').innerText();
  check('info popover holds the explanatory lines and model default source', infoText.includes('实例值会覆盖模型页') && infoText.includes('模型默认值来源'), infoText.replace(/\s+/g, ' '));
  await page.keyboard.press('Escape');
  await page.waitForTimeout(300);
  check('Esc closes the info popover without closing the launch dialog', await page.locator('#dlg-instance-launch[open]').count() === 1 && await page.locator('#info-card:popover-open').count() === 0);
  await shot('launch-dialog-zh-dark');
  await theme('light'); await shot('launch-dialog-zh-light');

  await page.click('#dlg-instance-launch .ins-launch-line[data-field="context"] [data-action="il-use-default"]');
  await page.waitForSelector('#dlg-instance-launch .ins-launch-undo', { timeout: 10000 });
  await page.waitForTimeout(500);
  let file = readInst('default');
  check('Use model default on context changes only that field (32768), keeping threads 6 explicit', file.launch.context === 32768 && file.launch.threads === 6, JSON.stringify(file.launch));
  check('the dialog says what changed and offers Undo', (await page.locator('#dlg-instance-launch').innerText()).includes('撤销'));
  await shot('launch-reset-undo-zh-dark');
  await page.click('#dlg-instance-launch [data-action="il-undo"]');
  await page.waitForTimeout(700);
  file = readInst('default');
  check('Undo restores the explicit context 205824 and leaves threads 6', file.launch.context === 205824 && file.launch.threads === 6, JSON.stringify(file.launch));

  // "Use model defaults" resets only the overridden fields, then Undo brings both back.
  await page.click('#dlg-instance-launch [data-action="il-use-all"]');
  await page.waitForTimeout(700);
  let afterAll = readInst('default');
  check('Use model defaults resets context to the model default and threads to unset (the model has none)', afterAll.launch.context === 32768 && afterAll.launch.threads === undefined && afterAll.launch.preset === 'balanced' && afterAll.launch.devices === 'auto', JSON.stringify(afterAll.launch));
  await page.click('#dlg-instance-launch [data-action="il-undo"]');
  await page.waitForTimeout(700);
  afterAll = readInst('default');
  check('Undo after Use model defaults restores every previous explicit value', afterAll.launch.context === 205824 && afterAll.launch.threads === 6, JSON.stringify(afterAll.launch));
  await page.click('#dlg-instance-launch [data-action="il-close"]');
  await page.waitForTimeout(400);

  // 720x400: page and dialog must fit (no horizontal overflow, no clipped controls).
  await page.setViewportSize({ width: 720, height: 400 });
  await page.waitForTimeout(500);
  await page.evaluate(() => { const m = document.getElementById('main'); const row = document.querySelector('.ins-row[data-alias="default"]'); m.scrollTop += row.getBoundingClientRect().top - m.getBoundingClientRect().top - 8; });
  await page.waitForTimeout(300);
  const geom720 = await actionGeom();
  check('at 720x400 all row action buttons share the same left edge', geom720 && !geom720.inGrow && geom720.groups.length === 2 && Math.abs(geom720.groups[0].firstLeft - geom720.groups[1].firstLeft) <= 1, JSON.stringify(geom720));
  await theme('dark'); await shot('instances-720x400-zh-dark');
  await theme('light'); await shot('instances-720x400-zh-light');
  const overflow = await page.evaluate(() => ({ sw: document.documentElement.scrollWidth, cw: document.documentElement.clientWidth }));
  check('the instances page has no horizontal overflow at 720x400', overflow.sw <= overflow.cw + 1, JSON.stringify(overflow));
  await theme('dark');
  await page.click('[data-action="ins-launch"][data-alias="default"]');
  await page.waitForSelector('#dlg-instance-launch[open]');
  await page.waitForTimeout(400);
  await page.evaluate(() => { const d = document.getElementById('dlg-instance-launch'); d.scrollTop = 112; });
  await page.waitForTimeout(200);
  const dlgOverflow = await page.evaluate(() => { const d = document.getElementById('dlg-instance-launch'); return { sw: d.scrollWidth, cw: d.clientWidth, top: d.getBoundingClientRect().top, bottom: d.getBoundingClientRect().bottom, vh: innerHeight }; });
  check('the launch dialog fits 720x400 with its close button on screen', dlgOverflow.sw <= dlgOverflow.cw + 1 && dlgOverflow.top >= 0 && dlgOverflow.bottom <= dlgOverflow.vh + 1, JSON.stringify(dlgOverflow));
  await shot('launch-dialog-720x400-zh-dark');
  await theme('light'); await shot('launch-dialog-720x400-zh-light');
  await page.click('#dlg-instance-launch [data-action="il-close"]');
  await page.waitForTimeout(300);
  await page.setViewportSize({ width: 1280, height: 900 });
  await page.waitForTimeout(400);

  // Explicit build switch pins v0.12.0 (fixed semantics, never automatic).
  await theme('dark');
  await page.click('[data-action="ins-use-build"][data-alias="default"]');
  await page.waitForTimeout(1200);
  const switched = readInst('default');
  check('switching pins the record to v0.12.0 with fixed semantics (no follow_active)', switched.engine.version === 'v0.12.0' && !switched.engine.follow_active && switched.engine.build_dir.endsWith('v0.12.0-cuda13'), JSON.stringify(switched.engine));
  const dfltAfter = await rowText('default');
  check('the pinned-build chip and switch action are gone once it is on the active build', !dfltAfter.includes('固定 v0.7.1') && await page.locator('[data-action="ins-use-build"][data-alias="default"]').count() === 0);

  // ---- C: workspace run bar's full log + diagnostics preview/confirm; running version matches page ----
  await page.click('[data-action="ins-start"][data-alias="runner"]');
  await page.waitForFunction(async () => {
    try {
      const r = await window.__TAURI_INTERNALS.invoke('instance_status', {});
      return r.instance?.state === 'running';
    } catch { return false; }
  }, null, { timeout: 60000 });
  await page.waitForTimeout(1000);
  const status = await inv('instance_status', {});
  const listed = await inv('instances_list', {});
  const runnerRow = listed.instances.find((r) => r.alias === 'runner');
  const runDir = runnerRow.run_dir;
  check('the running instance reports b100 and the page/list agree on the same build version', status.instance.build?.version === 'b100' && runnerRow.build_state.resolved_version === 'b100' && runnerRow.state === 'running', JSON.stringify({ page: status.instance.build?.version, row: runnerRow.build_state.resolved_version, state: runnerRow.state }));
  const launchBat = readFileSync(`${runDir.replace(/\//g, path.sep)}/launch.bat`, 'utf8');
  check('the real launched process command line comes from the b100 build folder', launchBat.includes('b100-cpu'), launchBat.slice(0, 160));

  await go('#/workspace');
  await page.waitForSelector('#ws-full-log', { timeout: 10000 });
  check('the workspace run bar shows Full log and Export diagnostics while running', await page.locator('#ws-full-log').isVisible() && await page.locator('#ws-diag-export').isVisible());
  await theme('dark'); await shot('workspace-running-zh-dark');
  await theme('light'); await shot('workspace-running-zh-light');
  await page.waitForTimeout(3200);
  await page.setViewportSize({ width: 720, height: 400 });
  await page.waitForTimeout(500);
  await page.evaluate(() => { const m = document.getElementById('main'); const slab = document.getElementById('slab'); m.scrollTop += slab.getBoundingClientRect().top - m.getBoundingClientRect().top - 8; });
  await page.waitForTimeout(300);
  await theme('dark'); await shot('workspace-running-720x400-zh-dark');
  await theme('light'); await shot('workspace-running-720x400-zh-light');
  const wsOverflow = await page.evaluate(() => ({ sw: document.documentElement.scrollWidth, cw: document.documentElement.clientWidth }));
  check('the workspace run bar has no horizontal overflow at 720x400', wsOverflow.sw <= wsOverflow.cw + 1, JSON.stringify(wsOverflow));
  await page.setViewportSize({ width: 1280, height: 900 });
  await page.waitForTimeout(400);
  await theme('dark');

  // Full log dialog: reuses the supervisor log reader and names the run folder.
  await page.click('#ws-full-log');
  await page.waitForSelector('#dlg-info[open]', { timeout: 8000 });
  const logText = await page.locator('#dlg-info').innerText();
  check('Full log opens a visible dialog with the run folder and the fake engine log', logText.includes(runDir.replace(/\//g, '/').split('/').pop()) || logText.includes('runs') || logText.includes('fake llama-server') || logText.includes('[stderr.log]'), logText.replace(/\s+/g, ' ').slice(0, 300));
  await shot('workspace-full-log-zh-dark');
  await page.click('#dlg-info [data-action="dlg-close"]');
  await page.waitForTimeout(300);

  // Diagnostics: preview first, nothing written; cancel writes nothing; confirm writes the bundle.
  check('no diagnostics folder exists before export', !existsSync(`${profile}/diagnostics`));
  await page.click('#ws-diag-export');
  await page.waitForSelector('#dlg-confirm[open]', { timeout: 10000 });
  const previewText = await page.locator('#dlg-confirm').innerText();
  check('export opens a local preview that says nothing is saved yet and keys/tokens/paths are redacted', previewText.includes('诊断包预览') && previewText.includes('还没有写入文件') && previewText.includes('已剔除'), previewText.replace(/\s+/g, ' ').slice(0, 400));
  check('the preview lists the bundle files and the engine-log option', previewText.includes('README.txt') && previewText.includes('app.log') && previewText.includes('引擎原始日志'));
  check('nothing is written while the preview is open', !existsSync(`${profile}/diagnostics`));
  await shot('diagnostics-preview-zh-dark');
  await theme('light'); await shot('diagnostics-preview-zh-light');
  await page.click('#dc-cancel');
  await page.waitForTimeout(400);
  check('Cancel writes no diagnostics folder', !existsSync(`${profile}/diagnostics`));
  await theme('dark');
  await page.click('#ws-diag-export');
  await page.waitForSelector('#dlg-confirm[open]');
  await page.click('#dc-ok');
  await page.waitForSelector('#dlg-info[open]', { timeout: 10000 });
  const savedText = await page.locator('#dlg-info').innerText();
  const zipMatch = savedText.match(/plinth-diagnostics-[^\s]+\.zip/);
  check('Confirm saves the diagnostics bundle and shows its path', !!zipMatch && existsSync(`${profile}/diagnostics/${zipMatch[0]}`) && statSync(`${profile}/diagnostics/${zipMatch[0]}`).size > 1000, zipMatch?.[0] || savedText.slice(0, 200));
  await page.click('#dlg-info [data-action="dlg-close"]');

  // A failed start also shows the same visible entries in its row and its log card.
  await go('#/workspace/instances');
  await page.click('[data-action="ins-start"][data-alias="failing"]');
  await page.waitForSelector('.ins-row[data-alias="failing"][data-state="failed"]', { timeout: 30000 });
  await page.click('[data-action="ins-logs"][data-alias="failing"]');
  await page.waitForSelector('#ins-logs', { timeout: 10000 });
  await page.waitForTimeout(700);
  const cardText = await page.locator('#ins-logs').innerText();
  check('a failed instance log card shows Full log and Export diagnostics entries', cardText.includes('完整日志') && cardText.includes('导出诊断包'), cardText.replace(/\s+/g, ' ').slice(0, 300));
  await shot('failed-instance-logs-zh-dark');
  await theme('light'); await shot('failed-instance-logs-zh-light');

  // Export diagnostics from the failed instance's own log card: the preview and saved bundle carry
  // this instance and its run folder, not another run's state.
  await theme('dark');
  await page.click('#ins-logs [data-action="diag-export"]');
  await page.waitForSelector('#dlg-confirm[open]', { timeout: 10000 });
  await page.click('#dc-ok');
  await page.waitForSelector('#dlg-info[open]', { timeout: 10000 });
  const failedSaved = await page.locator('#dlg-info').innerText();
  const failedZip = failedSaved.match(/plinth-diagnostics-[^\s]+\.zip/);
  let selectedOk = false, selectedDetail = failedSaved.slice(0, 160);
  if (failedZip) {
    const zip = `${profile}/diagnostics/${failedZip[0]}`;
    const { execFileSync } = await import('node:child_process');
    const text = execFileSync('powershell', ['-NoProfile', '-Command',
      `Add-Type -AssemblyName System.IO.Compression.FileSystem; $z=[IO.Compression.ZipFile]::OpenRead('${zip}'); foreach($n in @('summary.txt','engine-stderr.log')) { $e=$z.GetEntry($n); if($e){ $r=New-Object IO.StreamReader($e.Open()); Write-Output ('---'+$n); Write-Output $r.ReadToEnd(); $r.Close() } }; $z.Dispose()`],
      { encoding: 'utf8' });
    selectedOk = text.includes('Selected instance: failing') && text.includes('boom: the backend could not be initialised');
    selectedDetail = `${text.includes('Selected instance: failing')} ${text.includes('boom: the backend could not be initialised')}`;
  }
  check('diagnostics exported from the failed instance log card names that instance and its run', selectedOk, selectedDetail);
  await page.click('#dlg-info [data-action="dlg-close"]');
  await page.waitForTimeout(300);

  // Clean up the running fake engine.
  await inv('instance_stop', {});
  await page.waitForTimeout(600);

  await page.setViewportSize({ width: 1280, height: 900 });
  await go('#/workspace');
  await theme('light'); await shot('workspace-after-zh-light');
  const pageErrors = logs.filter((l) => l.startsWith('[pageerror]') || l.startsWith('[error]'));
  check('no page errors', pageErrors.length === 0, pageErrors.join('\n'));
  const failed = results.filter((r) => !r.ok);
  console.log(`\n${results.length - failed.length}/${results.length} checks passed`);
  writeFileSync(`${shots}/proof.txt`, `${results.map((r) => `${r.ok ? 'PASS' : 'FAIL'}  ${r.name}${r.detail ? '  -- ' + r.detail : ''}`).join('\n')}\n`);
  if (failed.length) process.exitCode = 1;
} catch (e) {
  console.error('PROOF ERROR', e.stack || e);
  console.error('PAGE LOGS', logs.join('\n'));
  process.exitCode = 1;
} finally {
  await app.close();
}
