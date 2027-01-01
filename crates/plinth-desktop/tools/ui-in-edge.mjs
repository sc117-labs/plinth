// The real ui/ in Edge (the engine of WebView2) for a proof: no app process, no build, no model, no user data. The backend is a
// stand-in, with the saved conversations of fake-chats.mjs. Every file is served with the CSP of tauri.conf.json. What the CSP
// blocks, what is asked from anywhere but this checkout, and every error of the page is collected; `done()` fails on any.
//
// playwright-core comes from design/mockups or PLINTH_PLAYWRIGHT_FROM, as in drive.mjs.
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { readFileSync } from 'node:fs';
import { extname, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';
import { FakeChats } from './fake-chats.mjs';

const here = fileURLToPath(new URL('.', import.meta.url));
const ui = resolve(here, '../ui'), design = resolve(ui, '../../../design');
const vendor = {
  'vendor/mockup.css': 'mockups/app.css', 'vendor/tokens.css': 'tokens/tokens.css',
  'vendor/sprite.svg': 'icons/sprite.svg', 'vendor/brand/favicon.svg': 'brand/icons/favicon.svg',
};
const TYPES = { '.html': 'text/html', '.js': 'text/javascript', '.mjs': 'text/javascript', '.css': 'text/css', '.json': 'application/json', '.svg': 'image/svg+xml', '.woff2': 'font/woff2' };

/** Runs in the page before anything else. `running`: whether a model runs. */
function backend({ running }) {
  const settings = { theme: 'light', ui_language: 'en', onboarding: { done: true }, presets: {} };
  const instance = { state: 'running', name: 'Qwen3.5-9B', repo: 'Qwen/Qwen3.5-9B-GGUF', file: 'qwen3.5-9b-q4.gguf', library_id: 'Qwen/Qwen3.5-9B-GGUF/qwen3.5-9b-q4.gguf', alias: 'qwen3.5-9b', ctx: 32768, started_ms: 1 };
  window.events = {}; window.opened = []; window.copied = []; window.clipboardWorks = true;
  window.model = running ? instance : { state: 'stopped' };
  window.fake = new window.FakeChats({ emit: (name, p) => window.events[name]?.(structuredClone(p)), instance: () => window.model });
  window.setModel = (m) => { window.model = m; window.events['instance://state'](m); };
  window.instanceFixture = instance;
  const answers = {
    hardware_profile: { gpus: [] }, settings_get: settings, settings_set: settings, gateway_status: { listening: false },
    engine_list: [], engine_scan_list: { folders: [], env: [] }, library_list: [], logs_tail: [],
    metrics_snapshot: { available: false }, update_status: { state: 'idle' }, chat_capabilities: { model: instance.name, vision: true, tools: { supported: true, why: 'chat_template' } },
  };
  // A proof may change what the backend would answer next (the model's template support, for one).
  window.capAnswers = answers;
  Object.defineProperty(navigator, 'clipboard', { value: { writeText: async (text) => { if (!window.clipboardWorks) throw new Error('denied'); window.copied.push(text); } } });
  window.__TAURI__ = {
    core: { async invoke(cmd, args) {
      if (window.fake.handles(cmd)) return window.fake.handle(cmd, args.req);
      if (cmd === 'instance_status') return { instance: window.model };
      if (cmd === 'settings_set') return Object.assign(settings, args.req.patch);
      // what the backend's own check does: https, or http to this PC
      if (cmd === 'open_url') { window.opened.push(args.req.url); if (!/^https:/.test(args.req.url)) throw JSON.stringify({ code: 'fb_not_web_url', params: {} }); return null; }
      if (cmd in answers) return answers[cmd];
      throw Error('no fixture for ' + cmd);
    } },
    event: { async listen(name, cb) { window.events[name] = (payload) => cb({ payload }); } },
  };
}

export async function openUi({ channel = 'msedge', viewport = { width: 1280, height: 900 }, running = true, seed = null, seedArg = null, hash = '#/chat', touch = false, args = [], headless = true } = {}) {
  const require = createRequire(process.env.PLINTH_PLAYWRIGHT_FROM || resolve(design, 'mockups/package.json'));
  // args is only for a proof that needs a launch flag (for example to let page.route see an opaque sandboxed frame).
  const browser = await require('playwright-core').chromium.launch({ channel, args, headless });
  const csp = JSON.parse(readFileSync(resolve(here, '../tauri.conf.json'), 'utf8')).app.security.csp;
  const outside = [], blocked = [], errors = [];
  const page = await browser.newPage({ viewport, hasTouch: touch, isMobile: touch });
  page.setDefaultTimeout(8000);
  page.on('pageerror', (e) => errors.push(e.stack || e.message));
  page.on('console', (m) => { if (/Content.Security.Policy/i.test(m.text())) blocked.push(m.text()); });
  await page.route('**/*', (route) => {
    const url = new URL(route.request().url());
    const path = url.pathname.slice(1) || 'index.html';
    const file = Object.hasOwn(vendor, path) ? resolve(design, vendor[path]) : resolve(ui, path);
    if (url.origin !== 'https://plinth.test' || !(file.startsWith(ui + sep) || file.startsWith(design + sep))) { outside.push(url.href); return route.abort(); }
    return route.fulfill({ body: readFileSync(file), headers: { 'content-type': TYPES[extname(file)] || 'application/octet-stream', 'content-security-policy': csp } });
  });
  await page.addInitScript({ content: `window.FakeChats = ${FakeChats};\n(${backend})(${JSON.stringify({ running })});` });
  if (seed) await page.addInitScript(seed, seedArg);
  await page.goto(`https://plinth.test/?noonb${hash}`);
  await page.waitForSelector('#main:not([aria-busy])');
  await page.evaluate(() => document.fonts.ready);
  return {
    browser, page,
    lang: (l) => page.evaluate(async (l) => { await (await import('/js/main.js')).changeLanguage(l); }, l),
    theme: (v) => page.evaluate((v) => { document.documentElement.dataset.theme = v; }, v),
    frame: () => page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)))),
    done() { assert.deepEqual(errors, []); assert.deepEqual(blocked, []); assert.deepEqual(outside, []); },
  };
}
