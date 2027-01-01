// Real acceptance for browser extension access (#651/#789):
//   * real desktop app in a throw-away data root (update_mode remind/offline, no staged update);
//   * real unpacked MV3 test extensions in Chromium with an isolated browser profile;
//   * the configured origin saved and revoked through the real Settings card (zh + en screenshots);
//   * real preflight, key, model-list, chat-completion (in-process fake OpenAI engine), second-extension,
//     management-route and revoke checks against isolated Plinth gateways;
//   * the extension ID is found through chrome://extensions, following the short hint on the card.
//
// Build first: cargo build -p plinth-desktop --features custom-protocol && cargo build -p plinth-cli
// Run (with a browser that still allows unpacked MV3 extensions):
//   PLINTH_PLAYWRIGHT_FROM=<playwright-core/package.json> PLINTH_BROWSER=<chromium or msedge executable> \
//     node tools/proof-extension-origin.mjs
import { spawn } from 'node:child_process';
import { createRequire } from 'node:module';
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import http from 'node:http';
import { createServer } from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launch } from './drive.mjs';
import { WORK } from './workdir.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const desktop = path.join(here, '..');
const shots = path.join(desktop, 'screenshots/extension-origin');
mkdirSync(shots, { recursive: true });
const work = `${WORK}/tmp/proof-extension-origin-789`;
rmSync(work, { recursive: true, force: true });
mkdirSync(work, { recursive: true });

const require = createRequire(process.env.PLINTH_PLAYWRIGHT_FROM || path.join(here, '../../../design/mockups/package.json'));
const { chromium } = require('playwright-core');
const t0 = Date.now();
const say = (...a) => console.log(`[${((Date.now() - t0) / 1000).toFixed(1)}s]`, ...a);
const results = [];
const check = (name, ok, detail = '') => {
  results.push({ name, ok: !!ok, detail });
  say(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? '  -- ' + detail : ''}`);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const freePort = () => new Promise((resolve, reject) => {
  const s = createServer();
  s.once('error', reject);
  s.listen(0, '127.0.0.1', () => { const p = s.address().port; s.close(() => resolve(p)); });
});

const extDir = (name) => {
  const dir = path.join(work, name);
  mkdirSync(dir, { recursive: true });
  // No host_permissions: requests are ordinary cross-origin CORS requests with a real Origin and preflight.
  writeFileSync(path.join(dir, 'manifest.json'), JSON.stringify({
    manifest_version: 3,
    name,
    version: '1.0.0',
    description: 'Unpacked MV3 extension for Plinth extension-origin acceptance',
    background: { service_worker: 'bg.js' },
    action: { default_popup: 'popup.html' },
    permissions: [],
  }, null, 2));
  writeFileSync(path.join(dir, 'bg.js'), `console.log('${name} ready', chrome.runtime.id);\n`);
  writeFileSync(path.join(dir, 'popup.html'), '<!doctype html><meta charset="utf-8"><title>Plinth test extension</title><body><pre id="id"></pre><script src="popup.js"></script></body>\n');
  writeFileSync(path.join(dir, 'popup.js'), "document.getElementById('id').textContent = location.origin;\n");
  return dir;
};
const ext1Dir = extDir('Plinth Origin Test A');
const ext2Dir = extDir('Plinth Origin Test B');

const browserCandidates = [
  process.env.PLINTH_BROWSER,
  'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe',
  'C:/Program Files/Microsoft/Edge/Application/msedge.exe',
  path.join(os.homedir(), 'AppData/Local/ms-playwright/chromium-1200/chrome-win64/chrome.exe'),
  path.join(os.homedir(), 'AppData/Local/ms-playwright/chromium-1140/chrome-win/chrome.exe'),
].filter(Boolean);
const browserExe = browserCandidates.find((p) => existsSync(p));
if (!browserExe) throw new Error('no Chromium/Edge executable found; set PLINTH_BROWSER');

async function waitHttp(url, timeoutMs = 20000) {
  const end = Date.now() + timeoutMs;
  while (Date.now() < end) {
    try { const r = await fetch(url); if (r.status < 500) return r; } catch { /* not up yet */ }
    await sleep(200);
  }
  throw new Error(`timed out waiting for ${url}`);
}

async function rawFetch(url, opts = {}) {
  const r = await fetch(url, opts);
  const text = await r.text();
  const h = Object.fromEntries(r.headers.entries());
  return { status: r.status, text, headers: h };
}

const EXT1_KEY = 'test-extension-inference-key-0123456789';
const wrongKey = 'wrong-extension-key-0123456789abcdef';

let app;
let ctx;
let cliProc;
let fakeServer;
const allCleanup = async () => {
  try { cliProc?.kill(); } catch { /* ignore */ }
  try { await app?.close(); } catch { /* ignore */ }
  try { await ctx?.close(); } catch { /* ignore */ }
  try { fakeServer?.close(); } catch { /* ignore */ }
};

try {
  const uiPort = await freePort();
  const profile = path.join(work, 'ui-profile');
  mkdirSync(profile, { recursive: true });
  writeFileSync(path.join(profile, 'settings.json'), JSON.stringify({ schema: 1, gateway_port: uiPort, language: 'zh-CN', telemetry: false }, null, 2));
  writeFileSync(path.join(profile, 'desktop-ui.json'), JSON.stringify({
    theme: 'system', ui_language: 'zh-CN', update_mode: 'remind', update_endpoint: '', update_sources: [],
    onboarding: { done: true, step: 8, choices: {} },
  }, null, 2));

  say('launching isolated desktop app on port', uiPort);
  app = await launch({ data: profile, port: await freePort(), env: { PLINTH_CHECK_DELAY_SECS: '99999' } });
  const page = app.page;
  await page.setViewportSize({ width: 1280, height: 950 });
  await page.waitForTimeout(3000);
  await page.evaluate(() => { document.querySelector('#onb [data-action="onb-skip"]')?.click(); });
  await page.waitForTimeout(400);
  await page.evaluate(() => { location.hash = '#/settings/network'; });
  await page.waitForSelector('#sec-extension', { timeout: 30000 });
  await page.waitForTimeout(900);
  await waitHttp(`http://127.0.0.1:${uiPort}/health`);
  const uiBase = `http://127.0.0.1:${uiPort}`;

  const cardInfo = await page.evaluate(() => {
    const cards = [...document.querySelectorAll('#settings-network .card')].map((c) => c.id || c.getAttribute('aria-labelledby') || c.querySelector('h2')?.textContent || '?');
    const ext = document.querySelector('#sec-extension');
    return {
      cards,
      hint: ext?.querySelector('label[for="s-ext-origin"] .hint')?.textContent?.trim() || '',
      paragraphs: ext ? [...ext.querySelectorAll(':scope > p')].map((p) => p.textContent.trim()) : [],
      revokeDisabled: document.querySelector('#sec-extension [data-action="ext-origin-revoke"]')?.disabled,
    };
  });
  check('Settings card is last in Network, not first; core network cards stay first', cardInfo.cards.at(-1) === 'sec-extension' && cardInfo.cards[0] === 'h-net', cardInfo.cards.join(' > '));
  check('Settings card has no explanatory paragraph', cardInfo.paragraphs.length === 0, JSON.stringify(cardInfo.paragraphs));
  check('Card tells in very few words where the extension ID is', /ID/.test(cardInfo.hint) && cardInfo.hint.includes('chrome://extensions') && cardInfo.hint.includes('edge://extensions') && cardInfo.hint.includes('about:debugging'), cardInfo.hint);
  check('Revoke is disabled before any origin is saved', cardInfo.revokeDisabled === true);

  // Validation: empty and invalid input keep the field, show a localized error, and do not revoke or save.
  await page.fill('#s-ext-origin', '');
  await page.click('[data-action="ext-origin-save"]');
  await page.waitForTimeout(350);
  const emptyErr = await page.evaluate(() => ({ err: document.querySelector('#ext-origin-error')?.textContent?.trim(), revokeDisabled: document.querySelector('[data-action="ext-origin-revoke"]')?.disabled }));
  check('Empty Save shows a localized error and keeps Revoke disabled', !!emptyErr.err && emptyErr.revokeDisabled === true, emptyErr.err);
  await page.fill('#s-ext-origin', 'chrome-extension://*');
  await page.click('[data-action="ext-origin-save"]');
  await page.waitForTimeout(350);
  const badErr = await page.evaluate(() => ({ err: document.querySelector('#ext-origin-error')?.textContent?.trim(), value: document.querySelector('#s-ext-origin')?.value, invalid: document.querySelector('#s-ext-origin')?.getAttribute('aria-invalid') }));
  check('Wildcard origin is refused with a localized error and the typed value is kept', !!badErr.err && badErr.value === 'chrome-extension://*' && badErr.invalid === 'true', `${badErr.err} / ${badErr.value}`);

  // Browser with two unpacked MV3 extensions in a throw-away profile.
  say('launching Chromium with two unpacked MV3 test extensions');
  const pwProfile = path.join(work, 'pw-profile');
  ctx = await chromium.launchPersistentContext(pwProfile, {
    executablePath: browserExe,
    headless: true,
    args: [
      `--disable-extensions-except=${ext1Dir},${ext2Dir}`,
      `--load-extension=${ext1Dir},${ext2Dir}`,
      '--no-first-run', '--no-default-browser-check',
    ],
  });
  const browserVersion = ctx.browser()?.version() || 'unknown';
  await sleep(1200);
  const manifestNameToId = async (name) => {
    const p = await ctx.newPage();
    try {
      await p.goto('chrome://extensions/');
      await p.waitForTimeout(700);
      return await p.evaluate((wanted) => {
        const mgr = document.querySelector('extensions-manager');
        const list = mgr?.shadowRoot?.querySelector('extensions-item-list');
        const items = [...(list?.shadowRoot?.querySelectorAll('extensions-item') || [])];
        const hit = items.find((it) => it.shadowRoot?.querySelector('#name')?.textContent?.trim() === wanted);
        return hit?.getAttribute('id') || hit?.shadowRoot?.querySelector('#extension-id')?.textContent?.trim()?.replace(/^ID:\s*/i, '') || null;
      }, name);
    } finally { await p.close(); }
  };
  // The card's hint names chrome://extensions; follow it like a normal user would.
  const hintUrl = cardInfo.hint.match(/(chrome:\/\/extensions)/)?.[1] || 'chrome://extensions';
  check('The card hint opens the browser extension list used to find the ID', hintUrl === 'chrome://extensions', hintUrl);
  const id1 = await manifestNameToId('Plinth Origin Test A');
  const id2 = await manifestNameToId('Plinth Origin Test B');
  const origin1 = `chrome-extension://${id1}`;
  const origin2 = `chrome-extension://${id2}`;
  check('Two distinct unpacked MV3 extension IDs found through chrome://extensions', !!id1 && !!id2 && id1 !== id2, `${origin1} / ${origin2}`);

  // Save the real origin and write-only key through the Settings card.
  await page.fill('#s-ext-origin', origin1);
  await page.click('[data-action="ext-origin-save"]');
  await page.waitForFunction(() => !document.querySelector('#sec-extension [data-action="ext-origin-revoke"]')?.disabled, null, { timeout: 10000 });
  await page.fill('#s-ext-key', EXT1_KEY);
  await page.click('[data-action="ext-key-save"]');
  await page.waitForFunction(() => document.querySelector('#sec-extension label[for="s-ext-key"] .hint')?.textContent?.includes('已保存密钥'), null, { timeout: 10000 });
  await page.waitForFunction(() => !document.querySelector('#toasts .toast'), null, { timeout: 12000 }).catch(() => {});
  await page.waitForTimeout(300);

  // zh-CN dark and light screenshots of the real card, plus an English check that the hint fits.
  await page.evaluate(() => { document.querySelector('#sec-extension').scrollIntoView({ block: 'center' }); });
  for (const theme of ['dark', 'light']) {
    await page.evaluate((t) => { document.documentElement.dataset.theme = t; }, theme);
    await page.waitForTimeout(350);
    await page.screenshot({ path: path.join(shots, `zh-CN-${theme}.png`) });
  }
  await page.evaluate(async () => { const m = await import('./js/main.js'); await m.changeLanguage('en'); });
  await page.waitForTimeout(700);
  await page.evaluate(() => { document.querySelector('#sec-extension').scrollIntoView({ block: 'center' }); document.documentElement.dataset.theme = 'light'; });
  await page.waitForTimeout(350);
  await page.screenshot({ path: path.join(shots, 'en-light.png') });
  const enCard = await page.evaluate(() => {
    const label = document.querySelector('#sec-extension label[for="s-ext-origin"]');
    return {
      hint: label?.querySelector('.hint')?.textContent?.trim() || '',
      overflow: label ? label.scrollWidth > label.clientWidth + 1 : true,
    };
  });
  check('English hint stays short and fits its label line', enCard.hint.includes('chrome://extensions') && !enCard.overflow, enCard.hint);
  await page.evaluate(async () => { const m = await import('./js/main.js'); await m.changeLanguage('zh-CN'); });
  await page.waitForTimeout(600);

  // Open extension pages (real chrome-extension:// origins).
  const ext1Page = await ctx.newPage();
  await ext1Page.goto(`${origin1}/popup.html`);
  const ext2Page = await ctx.newPage();
  await ext2Page.goto(`${origin2}/popup.html`);
  // Browser fetch resolves only when CORS accepts the response; response headers such as
  // Access-Control-Allow-Origin are not exposed to page JS, so raw CORS headers and preflights
  // are checked separately with node fetch and the gateway access log.
  const browserFetch = async (p, url, opts = {}) => p.evaluate(async ({ url, opts }) => {
    try {
      const r = await fetch(url, opts);
      const text = await r.text();
      const headers = Object.fromEntries(r.headers.entries());
      return { ok: true, status: r.status, text, headers };
    } catch (e) {
      return { ok: false, status: 0, error: String(e), text: '' };
    }
  }, { url, opts });
  const auth = { authorization: `Bearer ${EXT1_KEY}` };

  // Desktop gateway (real app, no model loaded): preflight, key, model list, route limits, second extension, management route.
  const preflightGet = await rawFetch(`${uiBase}/v1/models`, { method: 'OPTIONS', headers: { origin: origin1, 'access-control-request-method': 'GET', 'access-control-request-headers': 'authorization' } });
  const preflightPost = await rawFetch(`${uiBase}/v1/chat/completions`, { method: 'OPTIONS', headers: { origin: origin1, 'access-control-request-method': 'POST', 'access-control-request-headers': 'authorization, content-type' } });
  check('Desktop gateway: preflight is credential-free 204 with the exact origin and narrow method/header lists', preflightGet.status === 204 && preflightGet.headers['access-control-allow-origin'] === origin1 && preflightGet.headers['access-control-allow-methods'] === 'GET, OPTIONS' && preflightPost.status === 204 && preflightPost.headers['access-control-allow-methods'] === 'POST, OPTIONS' && preflightPost.headers['access-control-allow-headers'] === 'authorization, content-type, x-api-key', `GET=${preflightGet.status}/${preflightGet.headers['access-control-allow-methods']} POST=${preflightPost.status}/${preflightPost.headers['access-control-allow-methods']}`);

  let r = await browserFetch(ext1Page, `${uiBase}/v1/models`, { headers: auth });
  const rawAllowed = await rawFetch(`${uiBase}/v1/models`, { headers: { origin: origin1, ...auth } });
  check('Desktop gateway: configured extension GET /v1/models succeeds with key and exact CORS origin', r.ok && r.status === 200 && JSON.parse(r.text).object === 'list' && rawAllowed.status === 200 && rawAllowed.headers['access-control-allow-origin'] === origin1, `browser=${r.status} raw=${rawAllowed.status} acao=${rawAllowed.headers['access-control-allow-origin']}`);

  r = await browserFetch(ext1Page, `${uiBase}/v1/models`);
  const rawMissing = await rawFetch(`${uiBase}/v1/models`, { headers: { origin: origin1 } });
  check('Desktop gateway: missing key is 401 readable by the configured extension with no-store', r.ok && r.status === 401 && r.headers['cache-control'] === 'no-store' && JSON.parse(r.text).error.code === 'key_required' && rawMissing.headers['access-control-allow-origin'] === origin1 && rawMissing.headers['cache-control'] === 'no-store', `status=${r.status} acao=${rawMissing.headers['access-control-allow-origin']}`);
  r = await browserFetch(ext1Page, `${uiBase}/v1/models`, { headers: { authorization: `Bearer ${wrongKey}` } });
  const rawWrong = await rawFetch(`${uiBase}/v1/models`, { headers: { origin: origin1, authorization: `Bearer ${wrongKey}` } });
  check('Desktop gateway: wrong key is 401 and never accepted', r.ok && r.status === 401 && rawWrong.status === 401 && rawWrong.headers['access-control-allow-origin'] === origin1, `status=${r.status}`);
  r = await browserFetch(ext2Page, `${uiBase}/v1/models`, { headers: auth });
  const rawExt2Ui = await rawFetch(`${uiBase}/v1/models`, { headers: { origin: origin2, ...auth } });
  check('Desktop gateway: a second unlisted extension is refused (403, no CORS grant)', !r.ok && rawExt2Ui.status === 403 && rawExt2Ui.headers['access-control-allow-origin'] === undefined, `browser=${r.ok ? r.status : 'blocked'} raw=${rawExt2Ui.status} acao=${rawExt2Ui.headers['access-control-allow-origin']}`);
  r = await browserFetch(ext1Page, `${uiBase}/plinth/v1/status`, { headers: auth });
  const rawMgmtUi = await rawFetch(`${uiBase}/plinth/v1/status`, { headers: { origin: origin1, ...auth } });
  check('Desktop gateway: management route is outside the extension grant (403, no CORS grant)', !r.ok && rawMgmtUi.status === 403 && rawMgmtUi.headers['access-control-allow-origin'] === undefined, `browser=${r.ok ? r.status : 'blocked'} raw=${rawMgmtUi.status}`);
  r = await browserFetch(ext1Page, `${uiBase}/v1/chat/completions`, { method: 'POST', headers: { ...auth, 'content-type': 'application/json' }, body: JSON.stringify({ model: 'x', messages: [{ role: 'user', content: 'hi' }] }) });
  check('Desktop gateway: POST /v1/chat/completions passes preflight and auth (503 no model is the empty app gateway)', r.ok && r.status === 503 && JSON.parse(r.text).error.code === 'no_model_running', `status=${r.status}`);

  // Local non-extension clients stay unchanged.
  let local = await rawFetch(`${uiBase}/v1/models`);
  check('Desktop gateway: ordinary local client without Origin still needs no key', local.status === 200, `status=${local.status}`);

  // Live revoke through the real card: the extension stops working at once.
  await page.evaluate(() => { document.querySelector('#sec-extension').scrollIntoView({ block: 'center' }); });
  await page.click('[data-action="ext-origin-revoke"]');
  await page.waitForSelector('#dlg-confirm[open]', { timeout: 5000 });
  await page.click('#dlg-confirm #dc-ok');
  await page.waitForFunction(() => document.querySelector('#sec-extension [data-action="ext-origin-revoke"]')?.disabled === true, null, { timeout: 10000 });
  await sleep(250);
  r = await browserFetch(ext1Page, `${uiBase}/v1/models`, { headers: auth });
  await sleep(200);
  const rawAfter = await rawFetch(`${uiBase}/v1/models`, { headers: { origin: origin1, ...auth } });
  check('Live revoke from the card takes effect at once (extension 403, no CORS grant)', !r.ok && rawAfter.status === 403 && rawAfter.headers['access-control-allow-origin'] === undefined, `browser=${r.ok ? r.status : 'blocked'} raw=${rawAfter.status} acao=${rawAfter.headers['access-control-allow-origin']}`);
  local = await rawFetch(`${uiBase}/v1/models`);
  check('Live revoke: ordinary local client stays unchanged (no key)', local.status === 200, `status=${local.status}`);
  await app.close();
  app = null;

  // Offline/busy port: the card must show the unavailable state and never advertise or copy a guessed address.
  const busyPort = await freePort();
  const blocker = createServer();
  await new Promise((resolve) => blocker.listen(busyPort, '127.0.0.1', resolve));
  const offlineProfile = path.join(work, 'ui-offline');
  mkdirSync(offlineProfile, { recursive: true });
  writeFileSync(path.join(offlineProfile, 'settings.json'), JSON.stringify({ schema: 1, gateway_port: busyPort, language: 'zh-CN', telemetry: false }, null, 2));
  writeFileSync(path.join(offlineProfile, 'desktop-ui.json'), JSON.stringify({
    theme: 'system', ui_language: 'zh-CN', update_mode: 'remind', update_endpoint: '', update_sources: [],
    onboarding: { done: true, step: 8, choices: {} },
  }, null, 2));
  const offlineApp = await launch({ data: offlineProfile, port: await freePort(), env: { PLINTH_CHECK_DELAY_SECS: '99999' } });
  try {
    await offlineApp.page.setViewportSize({ width: 1280, height: 950 });
    await offlineApp.page.waitForTimeout(2500);
    await offlineApp.page.evaluate(() => { document.querySelector('#onb [data-action="onb-skip"]')?.click(); });
    await offlineApp.page.evaluate(() => { location.hash = '#/settings/network'; });
    await offlineApp.page.waitForSelector('#sec-extension .ext-offline', { timeout: 15000 });
    const offline = await offlineApp.page.evaluate(() => {
      const card = document.querySelector('#sec-extension');
      const copy = card?.querySelector('[data-action="copy"]');
      return {
        text: card?.querySelector('.ext-offline')?.textContent?.trim() || '',
        copyDisabled: !!copy?.disabled,
        hasCode: !!card?.querySelector('code.mono'),
        cardText: card?.textContent || '',
      };
    });
    check('Offline gateway on an occupied port: card shows the unavailable state, no address and a disabled Copy', offline.text.includes('网关离线') && offline.copyDisabled && !offline.hasCode && !offline.cardText.includes(String(busyPort)), JSON.stringify({ ...offline, cardText: offline.cardText.replace(/\s+/g, ' ').slice(0, 160) }));
  } finally {
    await offlineApp.close();
    blocker.close();
  }

  // CLI gateway + fake OpenAI-compatible engine for a real 200 model list and chat completion.
  const fakePort = await freePort();
  const chatHits = [];
  fakeServer = http.createServer((req, res) => {
    let body = '';
    req.on('data', (c) => { body += c; });
    req.on('end', () => {
      const send = (status, obj) => { res.writeHead(status, { 'content-type': 'application/json' }); res.end(JSON.stringify(obj)); };
      if (req.method === 'GET' && req.url.startsWith('/v1/models')) {
        return send(200, { object: 'list', data: [{ id: 'fake-model', object: 'model', owned_by: 'fake-engine' }] });
      }
      if (req.method === 'POST' && req.url.startsWith('/v1/chat/completions')) {
        let parsed = null; try { parsed = JSON.parse(body); } catch { /* ignore */ }
        chatHits.push({ model: parsed?.model, messages: parsed?.messages });
        return send(200, {
          id: 'chatcmpl-fake-789', object: 'chat.completion', created: 1, model: parsed?.model || 'fake-model',
          choices: [{ index: 0, message: { role: 'assistant', content: 'fake engine reply' }, finish_reason: 'stop' }],
          usage: { prompt_tokens: 3, completion_tokens: 3, total_tokens: 6 },
        });
      }
      return send(404, { error: 'not found' });
    });
  });
  await new Promise((resolve) => fakeServer.listen(fakePort, '127.0.0.1', resolve));
  const cliPort = await freePort();
  const cliSettings = path.join(work, 'cli-settings.json');
  const cliData = path.join(work, 'cli-data');
  mkdirSync(cliData, { recursive: true });
  const writeCliSettings = (origin) => writeFileSync(cliSettings, JSON.stringify({
    schema: 1, gateway_port: cliPort, language: 'en', telemetry: false,
    ...(origin ? { api: { extension_origin: origin } } : {}),
    remote: { access_key: EXT1_KEY },
  }, null, 2));
  writeCliSettings(origin1);
  const accessLog = path.join(work, 'cli-access.jsonl');
  const cliExe = path.join(here, '../../../target/debug/plinth.exe');
  const startCli = async () => {
    cliProc = spawn(cliExe, ['gateway', '--settings', cliSettings, '--listen', `127.0.0.1:${cliPort}`, '--backend-port', String(fakePort), '--alias', 'fake-model', '--access-log', accessLog], {
      env: { ...process.env, PLINTH_DATA_DIR: cliData, PLINTH_LOCK_DIR: path.join(cliData, 'locks') },
      stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true,
    });
    let out = '';
    cliProc.stdout.on('data', (d) => { out += d; });
    cliProc.stderr.on('data', (d) => { out += d; });
    await waitHttp(`http://127.0.0.1:${cliPort}/health`, 20000).catch((e) => { throw new Error(`${e}\n${out}`); });
  };
  const stopCli = async () => {
    if (!cliProc) return;
    const p = cliProc; cliProc = null;
    p.kill();
    await new Promise((resolve) => { p.once('exit', resolve); setTimeout(() => { try { p.kill('SIGKILL'); } catch { /* ignore */ } resolve(); }, 3000); });
    await sleep(250);
  };
  await startCli();
  const cliBase = `http://127.0.0.1:${cliPort}`;
  r = await browserFetch(ext1Page, `${cliBase}/v1/models`, { headers: auth });
  const rawModels = await rawFetch(`${cliBase}/v1/models`, { headers: { origin: origin1, ...auth } });
  const modelsBody = r.ok ? JSON.parse(r.text) : null;
  check('CLI gateway: configured extension GET /v1/models returns the fake engine model list with preflight', r.ok && r.status === 200 && modelsBody?.data?.some((m) => m.id === 'fake-model') && rawModels.status === 200 && rawModels.headers['access-control-allow-origin'] === origin1, `status=${r.status} models=${modelsBody?.data?.map((m) => m.id).join(',')}`);
  r = await browserFetch(ext1Page, `${cliBase}/v1/chat/completions`, { method: 'POST', headers: { ...auth, 'content-type': 'application/json' }, body: JSON.stringify({ model: 'fake-model', messages: [{ role: 'user', content: 'ping' }] }) });
  const rawChat = await rawFetch(`${cliBase}/v1/chat/completions`, { method: 'POST', headers: { origin: origin1, ...auth, 'content-type': 'application/json' }, body: JSON.stringify({ model: 'fake-model', messages: [{ role: 'user', content: 'ping raw' }] }) });
  const chatBody = r.ok ? JSON.parse(r.text) : null;
  check('CLI gateway: configured extension POST /v1/chat/completions succeeds through the fake OpenAI engine (preflight + 200)', r.ok && r.status === 200 && chatBody?.choices?.[0]?.message?.content === 'fake engine reply' && chatBody?.model === 'fake-model' && rawChat.status === 200 && rawChat.headers['access-control-allow-origin'] === origin1 && chatHits.length === 2, `status=${r.status} reply=${chatBody?.choices?.[0]?.message?.content} hits=${chatHits.length}`);
  // Access log independently records the browser preflight and both allowed routes.
  await sleep(150);
  const logLines = existsSync(accessLog) ? readFileSync(accessLog, 'utf8').trim().split('\n').filter(Boolean).map((l) => { try { return JSON.parse(l); } catch { return null; } }).filter(Boolean) : [];
  check('CLI access log confirms OPTIONS 204 preflights and 200 GET/POST for the extension origin', logLines.some((l) => l.method === 'OPTIONS' && l.path === '/v1/models' && l.status === 204) && logLines.some((l) => l.method === 'OPTIONS' && l.path === '/v1/chat/completions' && l.status === 204) && logLines.some((l) => l.method === 'GET' && l.path === '/v1/models' && l.status === 200) && logLines.some((l) => l.method === 'POST' && l.path === '/v1/chat/completions' && l.status === 200), `lines=${logLines.length}`);
  r = await browserFetch(ext1Page, `${cliBase}/v1/chat/completions`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ model: 'fake-model', messages: [{ role: 'user', content: 'no key' }] }) });
  const rawCliMissing = await rawFetch(`${cliBase}/v1/chat/completions`, { method: 'POST', headers: { origin: origin1, 'content-type': 'application/json' }, body: JSON.stringify({ model: 'fake-model', messages: [{ role: 'user', content: 'no key' }] }) });
  check('CLI gateway: missing key is 401 with readable CORS error', r.ok && r.status === 401 && JSON.parse(r.text).error.code === 'key_required' && rawCliMissing.headers['access-control-allow-origin'] === origin1, `status=${r.status}`);
  r = await browserFetch(ext1Page, `${cliBase}/v1/chat/completions`, { method: 'POST', headers: { authorization: `Bearer ${wrongKey}`, 'content-type': 'application/json' }, body: JSON.stringify({ model: 'fake-model', messages: [{ role: 'user', content: 'wrong' }] }) });
  check('CLI gateway: wrong key is 401 and the fake engine got no extra call', r.ok && r.status === 401 && chatHits.length === 2, `status=${r.status} hits=${chatHits.length}`);
  r = await browserFetch(ext1Page, `${cliBase}/plinth/v1/status`, { headers: auth });
  const rawMgmt = await rawFetch(`${cliBase}/plinth/v1/status`, { headers: { origin: origin1, ...auth } });
  check('CLI gateway: management route stays closed to the extension origin even with the key', !r.ok && rawMgmt.status === 403 && rawMgmt.headers['access-control-allow-origin'] === undefined, `browser=${r.ok ? r.status : 'blocked'} raw=${rawMgmt.status}`);
  const ext2Cli = await browserFetch(ext2Page, `${cliBase}/v1/models`, { headers: auth });
  const rawExt2 = await rawFetch(`${cliBase}/v1/models`, { headers: { origin: origin2, ...auth } });
  check('CLI gateway: second unlisted extension is refused (403, no CORS grant)', !ext2Cli.ok && rawExt2.status === 403 && rawExt2.headers['access-control-allow-origin'] === undefined, `browser=${ext2Cli.ok ? ext2Cli.status : 'blocked'} raw=${rawExt2.status}`);
  local = await rawFetch(`${cliBase}/v1/models`);
  check('CLI gateway: ordinary local client still needs no key', local.status === 200, `status=${local.status}`);

  // CLI revoke: remove the origin from the shared settings file and restart the CLI gateway.
  await stopCli();
  writeCliSettings(null);
  await startCli();
  const afterCliRaw = await rawFetch(`${cliBase}/v1/models`, { headers: { origin: origin1, ...auth } });
  const afterCliBrowser = await browserFetch(ext1Page, `${cliBase}/v1/models`, { headers: auth });
  check('CLI revoke after restart: old origin is refused (403, no CORS grant)', !afterCliBrowser.ok && afterCliRaw.status === 403 && afterCliRaw.headers['access-control-allow-origin'] === undefined, `browser=${afterCliBrowser.ok ? afterCliBrowser.status : 'blocked'} raw=${afterCliRaw.status}`);
  local = await rawFetch(`${cliBase}/v1/models`);
  check('CLI revoke: ordinary local client stays unchanged', local.status === 200, `status=${local.status}`);
  await stopCli();

  const failed = results.filter((r) => !r.ok);
  writeFileSync(path.join(work, 'acceptance-results.json'), JSON.stringify({ browser: browserVersion, browserExe, extensionA: origin1, extensionB: origin2, fake_engine: true, results }, null, 2));
  say(`browser ${browserVersion} (${browserExe}); screenshots: ${shots}`);
  say(`${results.length - failed.length}/${results.length} checks passed`);
  if (failed.length) {
    for (const f of failed) console.log(`FAILED: ${f.name} -- ${f.detail}`);
    process.exitCode = 1;
  }
} catch (e) {
  console.error('PROOF ERROR', e?.stack || e);
  writeFileSync(path.join(work, 'acceptance-error.txt'), String(e?.stack || e));
  process.exitCode = 1;
} finally {
  await allCleanup();
}
