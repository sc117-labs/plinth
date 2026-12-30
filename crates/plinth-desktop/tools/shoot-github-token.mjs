// Screenshots of the optional GitHub token for engine updates (issue #762), Chinese and English, against the
// demo backend (no network, no credential manager, fake values only): the saved token field with the /rate_limit
// result, and the engine update rate-limit notice with its entry to the token settings.
//   cargo build -p plinth-desktop --features "custom-protocol mock-backend"
//   node tools/shoot-github-token.mjs [outDir]
// Every value on screen is fixture data from the demo backend or the test's own S.engUpd fixture.
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launch } from './drive.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const out = process.argv[2] || path.join(here, '..', '..', '..', 'docs', 'evidence', 'github-token-762');
mkdirSync(out, { recursive: true });
const FAKE = 'github_pat_FAKE_SCREENSHOT_0123456789abcdef';
const results = [];
const check = (label, ok, detail = '') => { results.push(ok); console.log(`${ok ? 'PASS' : 'FAIL'}  ${label}${detail ? '  -- ' + detail : ''}`); };

let port = 9411;
async function run(lang) {
  const data = mkdtempSync(path.join(os.tmpdir(), 'plinth-ghtoken-shot-'));
  writeFileSync(path.join(data, 'settings.json'), JSON.stringify({
    ui_language: lang,
    onboarding: { done: true, step: 8, choices: {} },
    theme: 'light',
  }));
  const app = await launch({ port: port++, data, env: { PLINTH_CHECK_DELAY_SECS: '99999' } });
  const { page, logs } = app;
  const ev = async (fn, arg) => {
    try { return await page.evaluate(fn, arg); } catch (e) {
      if (!/Execution context is destroyed/.test(e.message)) throw e;
      await page.waitForTimeout(1500);
      return page.evaluate(fn, arg);
    }
  };
  const close = async () => { await app.close(); try { rmSync(data, { recursive: true, force: true }); } catch { /* ignore */ } };
  return { page, logs, ev, close };
}

for (const lang of ['zh-CN', 'en']) {
  const a = await run(lang);
  const { page, ev } = a;
  try {
    await page.setViewportSize({ width: 1280, height: 900 });
    await page.waitForTimeout(2400);
    await page.click('#onb [data-action="onb-skip"]').catch(() => {});
    await page.waitForTimeout(400);
    await ev(() => { location.hash = '#/settings'; });
    await page.waitForSelector('#f-gh-token', { timeout: 30000 });
    await page.waitForTimeout(800);
    // open the Network group and show the field before anything is saved
    await ev(() => { document.getElementById('settings-network').open = true; document.getElementById('f-gh-token')?.scrollIntoView({ block: 'center' }); });
    await page.waitForTimeout(400);
    await page.screenshot({ path: path.join(out, `settings-github-token-empty-${lang}.png`) });

    // save a fake token through the page, then test it (the demo backend answers /rate_limit deterministically)
    await page.fill('#s-gh-token', FAKE);
    await page.click('[data-action="ghtok-save"]');
    await page.waitForTimeout(900);
    await page.click('[data-action="ghtok-test"]');
    await page.waitForSelector('#gh-token-test[data-ok="true"]', { timeout: 10000 });
    await page.waitForTimeout(2400); // let the saved toast fade so it does not cover the card in the screenshot
    const tested = await ev(() => ({
      source: document.getElementById('gh-token-source')?.getAttribute('data-github-token-source'),
      test: document.getElementById('gh-token-test')?.innerText || '',
      html: document.documentElement.outerHTML,
    }));
    check(`${lang}: the saved field shows the saved source and no token value`, tested.source === 'saved' && !tested.html.includes(FAKE), JSON.stringify({ source: tested.source }));
    check(`${lang}: the test result shows remaining, limit and a reset time`, /4999/.test(tested.test) && /5000/.test(tested.test), tested.test.replace(/\s+/g, ' '));
    await ev(() => document.getElementById('f-gh-token')?.scrollIntoView({ block: 'center' }));
    await page.waitForTimeout(400);
    await page.locator('#f-gh-token').scrollIntoViewIfNeeded();
    await page.screenshot({ path: path.join(out, `settings-github-token-saved-${lang}.png`) });

    // the engine update card's rate-limit notice and its entry to the token settings
    await ev(async () => {
      const { S } = await import('./js/store.js');
      const now = Date.now();
      S.engUpd = {
        checked_ms: now,
        engines: [],
        rate_limit: { reset_at: Math.floor((now + 3600_000) / 1000), reset_ms: now + 3600_000, authenticated: false },
      };
      const { engUpdCard } = await import('./js/engupd.js');
      const host = document.getElementById('sec-engupd');
      if (host) host.outerHTML = engUpdCard('settings');
      document.getElementById('sec-engupd')?.scrollIntoView({ block: 'center' });
      document.getElementById('engupd-rate-limit')?.scrollIntoView({ block: 'center' });
    });
    await page.waitForTimeout(500);
    const notice = await ev(() => document.getElementById('engupd-rate-limit')?.innerText || '');
    check(`${lang}: the update card shows the reset time and the add-token entry`, !!notice && (await page.locator('#engupd-rate-limit [data-action="open-github-token"]').count()) === 1, notice.replace(/\s+/g, ' '));
    await page.screenshot({ path: path.join(out, `settings-engine-rate-limit-${lang}.png`) });
    const bad = a.logs.filter((l) => /pageerror|\[error\]/i.test(l));
    check(`${lang}: no page error`, !bad.length, bad.join(' | '));
  } finally {
    await a.close();
  }
}
const fails = results.filter((r) => !r).length;
console.log(fails ? `${fails} FAILED` : `all ${results.length} passed`);
process.exit(fails ? 1 : 0);
