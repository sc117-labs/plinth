// Issue #814 screenshots and checks: the Engines page engine-update rows against the UI's in-Edge mock backend
// (tools/ui-in-edge.mjs): no app build, no network, no real engine or library. The fixtures mirror the report in #806:
// PolyStrata installed from v0.2.20-poly.19 has base engine build 0.1.66+3232ad0b (cuda13), with the older build kept
// for rollback; Strata shows the same two version lines.
//
//   node tools/shoot-engupd-814.mjs [outDir]
//
// PLINTH_PLAYWRIGHT_FROM may point at a package.json next to a node_modules that has playwright-core.
import { mkdirSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { openUi } from './ui-in-edge.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const out = path.resolve(process.argv[2] || path.join(here, '..', 'screenshots', 'issue-814'));
mkdirSync(out, { recursive: true });
const lines = [];
let failures = 0;
const check = (name, ok, detail = '') => {
  if (!ok) failures++;
  const line = `${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? '  -- ' + detail.replace(/\s+/g, ' ').slice(0, 240) : ''}`;
  lines.push(line);
  console.log(line);
};

const now = Date.now();
const engines = [
  { id: 'llama_cpp', name: 'llama.cpp', role: 'general', note: { code: 'engine_note_llama' }, build: 'b12971', size_mb: 0, needs_convert: false, installed: true, found: [], support: { level: 'works', reasons: [] }, install_parts: [] },
  { id: 'strata', name: 'Strata', role: 'specialist', note: { code: 'engine_note_strata' }, build: '0.1.85', size_mb: 0, needs_convert: false, installed: true, found: [], support: { level: 'recommended', reasons: [] }, install_parts: [] },
  { id: 'polystrata', name: 'PolyStrata', role: 'specialist', note: { code: 'engine_note_polystrata' }, build: '0.1.66+3232ad0b', size_mb: 0, needs_convert: false, installed: true, found: [], support: { level: 'works', reasons: [] }, install_parts: [] },
  { id: 'basalt', name: 'Basalt', role: 'specialist', note: { code: 'engine_note_basalt' }, build: 'v0.7.1', size_mb: 0, needs_convert: false, installed: true, found: [], support: { level: 'works', reasons: [] }, install_parts: [] },
];
const fixture = {
  checked_ms: now,
  engines: [
    {
      id: 'llama_cpp', label: 'llama.cpp', support: 'automatic', installed: true, installed_version: 'b12971', installed_backend: 'cuda13', installed_release: null,
      latest_version: 'b13040', upstream_version: 'b13040', verified_version: 'b13040', latest_release: null, update_available: true, can_update: true,
      trust: 'github_official', sha256_published: true, download_bytes: 420_000_000, blocked: null, problem: null, control_repair: false,
      notes_url: 'https://github.com/ggml-org/llama.cpp/releases', previous: null,
    },
    {
      id: 'strata', label: 'Strata', support: 'automatic', installed: true, installed_version: '0.1.85', installed_backend: 'hip_rdna4', installed_release: 'v0.2.34',
      latest_version: '0.1.85', upstream_version: 'v0.2.35', verified_version: '0.1.85', latest_release: 'v0.2.35', update_available: true, can_update: true,
      trust: 'github_official', sha256_published: true, download_bytes: 10_000_000, blocked: null, problem: null, control_repair: false,
      notes_url: 'https://github.com/Niko1221/Strata/releases/tag/v0.2.35', previous: { folder: '0.1.84-hip_rdna4', version: '0.1.84', backend: 'hip_rdna4' },
    },
    {
      id: 'polystrata', label: 'PolyStrata', support: 'automatic', installed: true, installed_version: '0.1.66+3232ad0b', installed_backend: 'cuda13', installed_release: 'v0.2.20-poly.19',
      latest_version: 'v0.2.20-poly.19', upstream_version: 'v0.2.20-poly.19', verified_version: 'v0.2.20-poly.19', latest_release: null, update_available: false, can_update: false,
      trust: 'github_official', sha256_published: true, download_bytes: 164_469_144, blocked: null, problem: null, control_repair: false, other_gpus: true,
      notes_url: 'https://github.com/simplexai-labs/PolyStrata/releases/tag/v0.2.20-poly.19', previous: { folder: '0.1.66+7519242a-cuda13', version: '0.1.66+7519242a', backend: 'cuda13' },
    },
    {
      id: 'basalt', label: 'Basalt', support: 'automatic', installed: true, installed_version: 'v0.7.1', installed_backend: 'cuda13', installed_release: 'v0.7.1',
      latest_version: 'v0.7.1', upstream_version: 'v0.7.1', verified_version: 'v0.7.1', latest_release: null, update_available: false, can_update: false,
      trust: 'pinned', sha256_published: true, download_bytes: 282_000_000, blocked: null, problem: null, control_repair: false,
      notes_url: 'https://github.com/jesdga95/basalt/releases/tag/v0.7.1', previous: null,
    },
  ],
};

for (const lang of ['zh-CN', 'en']) {
  const u = await openUi({ viewport: { width: 1280, height: 900 }, hash: '#/engines' });
  const { page } = u;
  try {
    await u.lang(lang);
    await page.evaluate(async ({ fixture, engines }) => {
      const { S } = await import('/js/store.js');
      S.instance = { state: 'stopped' };
      S.current = null;
      S.engines = engines;
      S.engineTask = null;
      S.engineScan = { folders: [], env: [] };
      S.foundUse = null;
      S.engUpd = fixture;
      S.engUpdRun = { busy: false, progress: null, last: null };
      const screen = await import('/js/screens/engines.js');
      await screen.render();
    }, { fixture, engines });
    await page.waitForSelector('#engines-sec-engupd [data-engine="polystrata"]');
    await page.evaluate(() => document.getElementById('engines-sec-engupd')?.scrollIntoView({ block: 'start' }));
    await page.waitForTimeout(300);

    const info = await page.evaluate(() => {
      const card = document.getElementById('engines-sec-engupd');
      const row = (id) => card.querySelector(`li[data-engine="${id}"]`);
      const text = (id) => row(id)?.innerText || '';
      const clickable = [...card.querySelectorAll('button, a')].map((el) => ({ tag: el.tagName, text: el.innerText.trim(), cls: el.className }));
      const poly = row('polystrata');
      const strata = row('strata');
      return {
        polyText: text('polystrata'),
        strataText: text('strata'),
        basaltText: text('basalt'),
        llamaText: text('llama_cpp'),
        polyRelease: poly?.querySelector('[data-installed-release]')?.getAttribute('data-installed-release'),
        polyBuild: poly?.querySelector('[data-installed-build]')?.getAttribute('data-installed-build'),
        polyBack: poly?.querySelector('[data-action="engupd-back"]')?.innerText || '',
        strataRelease: strata?.querySelector('[data-installed-release]')?.getAttribute('data-installed-release'),
        strataBuild: strata?.querySelector('[data-installed-build]')?.getAttribute('data-installed-build'),
        clickable,
        overflow: Math.max(card.scrollWidth - card.clientWidth, document.documentElement.scrollWidth - window.innerWidth, 0),
        cardText: card.innerText,
      };
    });

    const expect = lang === 'zh-CN'
      ? { installed: '已安装 v0.2.20-poly.19', upstream: '上游 v0.2.20-poly.19', base: '基础引擎 0.1.66+3232ad0b', wrong: '已安装 0.1.66', strataInstalled: '已安装 v0.2.34', strataBase: '基础引擎 0.1.85', strataUpstream: '上游 v0.2.35', back: '切回 0.1.66+7519242a' }
      : { installed: 'Installed v0.2.20-poly.19', upstream: 'Upstream v0.2.20-poly.19', base: 'Base engine 0.1.66+3232ad0b', wrong: 'Installed 0.1.66', strataInstalled: 'Installed v0.2.34', strataBase: 'Base engine 0.1.85', strataUpstream: 'Upstream v0.2.35', back: 'Go back to 0.1.66+7519242a' };
    check(`${lang}: PolyStrata shows the installed release tag beside upstream`, info.polyText.includes(expect.installed) && info.polyText.includes(expect.upstream) && info.polyRelease === 'v0.2.20-poly.19', info.polyText);
    check(`${lang}: PolyStrata labels the base engine build as secondary`, info.polyText.includes(expect.base) && info.polyBuild === '0.1.66+3232ad0b' && info.polyText.includes('(cuda13)'), info.polyText);
    check(`${lang}: PolyStrata no longer words the base build as the installed release`, !info.polyText.includes(expect.wrong), info.polyText);
    check(`${lang}: previous build folder keeps its framed rollback button`, info.polyBack.includes(expect.back) && info.clickable.some((c) => c.tag === 'BUTTON' && c.text.includes(expect.back) && /\bbtn\b/.test(c.cls)), JSON.stringify(info.clickable));
    check(`${lang}: Strata shows its release tag and labelled base build against upstream`, info.strataText.includes(expect.strataInstalled) && info.strataText.includes(expect.strataBase) && info.strataText.includes(expect.strataUpstream), info.strataText);
    check(`${lang}: Basalt and llama.cpp keep their single build line`, (lang === 'zh-CN' ? !info.basaltText.includes('基础引擎') && !info.llamaText.includes('基础引擎') : !info.basaltText.includes('Base engine') && !info.llamaText.includes('Base engine')), `${info.basaltText} | ${info.llamaText}`);
    check(`${lang}: every clickable control in the card is a framed button`, info.clickable.length > 0 && info.clickable.every((c) => c.tag === 'BUTTON' && c.cls.split(/\s+/).some((x) => x === 'btn' || x === 'icon-btn')), JSON.stringify(info.clickable));
    check(`${lang}: no horizontal overflow in the card`, info.overflow === 0, String(info.overflow));

    const card = page.locator('#engines-sec-engupd');
    await card.screenshot({ path: path.join(out, `engines-814-${lang}-light.png`) });
    await page.screenshot({ path: path.join(out, `engines-814-${lang}-light-page.png`) });
    if (lang === 'zh-CN') {
      await u.theme('dark');
      await page.waitForTimeout(250);
      await card.screenshot({ path: path.join(out, `engines-814-${lang}-dark.png`) });
      await page.screenshot({ path: path.join(out, `engines-814-${lang}-dark-page.png`) });
      await u.theme('light');
    }
    u.done();
    check(`${lang}: no page, CSP or outside-origin errors`, true);
  } finally {
    await u.browser.close();
  }
}

writeFileSync(path.join(out, 'engines-814-proof.txt'), lines.join('\n') + '\n');
console.log(failures ? `${failures} FAILED` : `all ${lines.length} passed`);
process.exit(failures ? 1 : 0);
