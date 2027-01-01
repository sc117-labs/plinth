// Real-window proof for the 117 pixel avatar: standalone module demo plus the Live stage swap.
//   node tools/proof-avatar.mjs [outDir] [browser channel, default msedge]
// Screenshots every Live avatar state in zh-CN dark and en light (two frames a second apart where
// the state animates), the enlarged mouth-open frames, 125%/150% device scaling, reduced motion and
// a hidden page stopping the loop. Uses Edge/WebView2's engine in a real window, isolated profiles
// only, no GPU, no app data, no model or engine.
import { mkdirSync, readFileSync } from 'node:fs';
import http from 'node:http';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { createRequire } from 'node:module';
import { openUi } from './ui-in-edge.mjs';
import { avatarProofSeed } from './avatar-proof-fixture.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const repo = path.resolve(here, '../../..');
const flags = new Set(process.argv.slice(2).filter((a) => a.startsWith('--')));
const positional = process.argv.slice(2).filter((a) => !a.startsWith('--'));
const out = path.resolve(positional[0] || path.join(here, '..', 'screenshots', 'live-avatar'));
const channel = positional[1] || 'msedge';
mkdirSync(out, { recursive: true });
const require = createRequire(process.env.PLINTH_PLAYWRIGHT_FROM || path.join(repo, 'design', 'mockups', 'package.json'));
const { chromium } = require('playwright-core');

let passed = 0, problems = 0;
function check(name, ok, detail = '') {
  if (ok) { passed += 1; console.log(`ok   ${name}`); }
  else { problems += 1; console.log(`FAIL ${name}${detail ? `  -- ${detail}` : ''}`); }
}

const TYPES = {
  '.html': 'text/html', '.js': 'text/javascript', '.mjs': 'text/javascript', '.css': 'text/css',
  '.json': 'application/json', '.png': 'image/png', '.svg': 'image/svg+xml', '.woff2': 'font/woff2',
};
const ui = path.join(here, '..', 'ui');
function serveUi() {
  const server = http.createServer((req, res) => {
    const url = new URL(req.url, 'http://127.0.0.1');
    const rel = decodeURIComponent(url.pathname).replace(/^\/+/, '') || 'avatar-demo/index.html';
    const file = path.resolve(ui, rel);
    if (file !== ui && !file.startsWith(ui + path.sep)) { res.writeHead(403); res.end(); return; }
    try {
      const body = readFileSync(file);
      res.writeHead(200, { 'content-type': TYPES[path.extname(file)] || 'application/octet-stream', 'cache-control': 'no-store' });
      res.end(body);
    } catch {
      res.writeHead(404); res.end('not found');
    }
  });
  return new Promise((resolve) => server.listen(0, '127.0.0.1', () => resolve({ server, port: server.address().port })));
}

const HEADED_ARGS = ['--disable-gpu', '--window-position=-30000,-30000', '--window-size=1280,1000'];

async function demoPage(browser, port, contextOptions = {}, initScript = null) {
  const context = await browser.newContext({ viewport: { width: 1280, height: 1100 }, ...contextOptions });
  const page = await context.newPage();
  const errors = [];
  page.on('pageerror', (e) => errors.push(e.stack || e.message));
  page.on('console', (m) => { if (m.type() === 'error') errors.push(m.text()); });
  if (initScript) await page.addInitScript(initScript);
  await page.goto(`http://127.0.0.1:${port}/avatar-demo/index.html`);
  await page.waitForFunction(() => {
    const c = document.querySelector('#avatar-canvas');
    const previews = [...document.querySelectorAll('.mouth-canvas')];
    return c?.dataset.frame && previews.length === 3 && previews.every((p) => p.dataset.frame);
  });
  return { context, page, errors };
}

const dataset = (page, sel = '#avatar-canvas') => page.evaluate((s) => {
  const el = document.querySelector(s);
  return { ...el.dataset, cssWidth: getComputedStyle(el).width, cssHeight: getComputedStyle(el).height };
}, sel);

const STATE_FRAMES = {
  callStart: ['wave1', 'wave2', 'wave3', 'wave4'],
  downloading: ['chip1', 'chip2', 'chip3', 'chip4'],
  search: ['lookL', 'lookR'],
  thinking: ['think'],
  work: ['write'],
  success: ['thumb', 'heart', 'idle'],
  error: ['startle', 'drag4'],
  sleep: ['sleep1', 'sleep2', 'sleep3', 'sleep4'],
  callEnd: ['bow', 'idle'],
  jump: ['jump1', 'jump2', 'jump3', 'jump4', 'idle'],
  drag: ['drag1', 'drag2', 'drag3'],
  land: ['drag4', 'idle'],
};

async function proveDemo(browser) {
  const srv = await serveUi();
  try {
    // ---- default demo page, modules, mouth frames ----
    const { context, page, errors } = await demoPage(browser, srv.port);
    const first = await dataset(page);
    check('demo: canvas is 4x integer scale at DPR 1', first.scale === '4' && first.dpr === '1' && first.backing === '288x352', JSON.stringify(first));
    check('demo: CSS box is 288x352 at 100%', first.cssWidth === '288px' && first.cssHeight === '352px', JSON.stringify(first));
    const mouth = await page.evaluate(() => [...document.querySelectorAll('.mouth-canvas')].map((c) => ({ ...c.dataset, cssWidth: getComputedStyle(c).width })));
    check('demo: enlarged mouth frames are 5x and derived from idle', mouth.length === 3 && mouth.map((m) => m.frame).join(',') === 'idle,talk1,talk2' && mouth.every((m) => m.scale === '5' && m.backing === '360x440'), JSON.stringify(mouth));
    check('demo: pixelated rendering is in effect', await page.evaluate(() => getComputedStyle(document.querySelector('#avatar-canvas')).imageRendering === 'pixelated'));
    await page.screenshot({ path: path.join(out, 'avatar-demo-en-dark.png'), fullPage: true });
    await page.locator('.mouth-panel').screenshot({ path: path.join(out, 'mouth-open-frames-demo.png') });

    // ---- state buttons and audio level ----
    for (const [mode, frames] of Object.entries(STATE_FRAMES)) {
      await page.click(`[data-mode="${mode}"]`);
      await page.waitForTimeout(60);
      const seen = new Set();
      const until = Date.now() + 900;
      while (Date.now() < until) {
        seen.add((await dataset(page)).frame);
        if (seen.size >= Math.min(frames.length, 2)) break;
        await page.waitForTimeout(30);
      }
      const bad = [...seen].filter((f) => !frames.includes(f));
      check(`demo state ${mode}`, bad.length === 0, `saw ${[...seen].join(',')}`);
    }
    // idle blinks/glances: all five frames over a few glance cycles
    await page.click('[data-mode="idle"]');
    await page.waitForTimeout(60);
    const idleSeen = new Set();
    const idleUntil = Date.now() + 26000;
    while (Date.now() < idleUntil) {
      idleSeen.add((await dataset(page)).frame);
      await page.waitForTimeout(80);
    }
    check('demo idle blinks and looks around', ['idle', 'blink', 'lookL', 'lookR', 'lookUp'].every((f) => idleSeen.has(f)), [...idleSeen].join(','));
    // long idle sleeps
    await page.click('text=long idle');
    await page.waitForTimeout(100);
    const longIdle = await dataset(page);
    check('demo long idle sleeps', ['sleep1', 'sleep2', 'sleep3', 'sleep4'].includes(longIdle.frame), longIdle.frame);
    // speaking reacts to audio level through the derived mouth frames
    await page.click('[data-mode="speaking"]');
    await page.evaluate(() => { const l = document.querySelector('#level'); l.value = '0.1'; l.dispatchEvent(new Event('input', { bubbles: true })); });
    await page.waitForTimeout(80);
    const small = await dataset(page);
    check('demo speaking low level -> talk1', small.frame === 'talk1', small.frame);
    await page.evaluate(() => { const l = document.querySelector('#level'); l.value = '0.8'; l.dispatchEvent(new Event('input', { bubbles: true })); });
    await page.waitForTimeout(80);
    const wide = await dataset(page);
    check('demo speaking high level -> talk2 with whole-pixel bob', wide.frame === 'talk2' && wide.dy === '-1', JSON.stringify(wide));
    await page.screenshot({ path: path.join(out, 'avatar-demo-speaking-talk2.png'), fullPage: false });
    await page.click('[data-mode="listening"]');
    await page.evaluate(() => { const l = document.querySelector('#level'); l.value = '0.5'; l.dispatchEvent(new Event('input', { bubbles: true })); });
    await page.waitForTimeout(80);
    const listen = await dataset(page);
    check('demo listening reacts to level', listen.frame === 'half' && listen.dy === '-1', JSON.stringify(listen));
    check('demo console clean', errors.length === 0, errors.join(' | '));
    await context.close();

    // ---- hidden page stops the rAF loop and visible resumes ----
    const hidden = await demoPage(browser, srv.port, {}, () => {
      window.__rafCount = 0;
      const orig = window.requestAnimationFrame.bind(window);
      window.requestAnimationFrame = (cb) => { window.__rafCount += 1; return orig(cb); };
    });
    await hidden.page.waitForTimeout(300);
    await hidden.page.evaluate(() => { Object.defineProperty(document, 'hidden', { configurable: true, get: () => true }); document.dispatchEvent(new Event('visibilitychange')); });
    await hidden.page.waitForTimeout(120);
    const countHidden1 = await hidden.page.evaluate(() => window.__rafCount);
    await hidden.page.waitForTimeout(600);
    const countHidden2 = await hidden.page.evaluate(() => window.__rafCount);
    const hiddenText = await hidden.page.locator('#loop-state').textContent();
    check('demo hidden page stops the animation loop', countHidden1 === countHidden2 && /stopped \(page hidden\)/.test(hiddenText), `${countHidden1} -> ${countHidden2}, ${hiddenText}`);
    await hidden.page.evaluate(() => { Object.defineProperty(document, 'hidden', { configurable: true, get: () => false }); document.dispatchEvent(new Event('visibilitychange')); });
    await hidden.page.waitForTimeout(400);
    const countVisible = await hidden.page.evaluate(() => window.__rafCount);
    const visibleText = await hidden.page.locator('#loop-state').textContent();
    check('demo visible page resumes the animation loop', countVisible > countHidden2 && /running/.test(visibleText), `${countHidden2} -> ${countVisible}`);
    await hidden.context.close();

    // ---- reduced motion: still frame, no loop ----
    const reduced = await demoPage(browser, srv.port, { reducedMotion: 'reduce' });
    const r1 = await dataset(reduced.page);
    await reduced.page.click('[data-mode="speaking"]');
    await reduced.page.evaluate(() => { const l = document.querySelector('#level'); l.value = '0.9'; l.dispatchEvent(new Event('input', { bubbles: true })); });
    await reduced.page.waitForTimeout(120);
    const r2 = await dataset(reduced.page);
    const rLoop = await reduced.page.locator('#loop-state').textContent();
    check('demo reduced motion still: idle stays idle', r1.still === 'true' && r1.frame === 'idle', JSON.stringify(r1));
    check('demo reduced motion still: speaking stays talk1', r2.still === 'true' && r2.frame === 'talk1' && r2.dy === '0', JSON.stringify(r2));
    check('demo reduced motion stops the loop', /stopped \(reduced motion\)/.test(rLoop), rLoop);
    await reduced.page.screenshot({ path: path.join(out, 'avatar-demo-reduced-motion.png'), fullPage: false });
    await reduced.context.close();

    // ---- devicePixelRatio 1.25, 1.5 and 2: integer backing sizes, constant CSS box ----
    for (const [dpr, scale, backing] of [[1.25, 5, '360x440'], [1.5, 6, '432x528'], [2, 8, '576x704']]) {
      const d = await demoPage(browser, srv.port, { deviceScaleFactor: dpr });
      const ds = await dataset(d.page);
      const cssDeviceW = Math.round(Number.parseFloat(ds.cssWidth) * dpr);
      const cssDeviceH = Math.round(Number.parseFloat(ds.cssHeight) * dpr);
      check(`demo DPR ${dpr}: ${scale}x integer backing ${backing}`, ds.dpr === String(dpr) && ds.scale === String(scale) && ds.backing === backing && cssDeviceW === Number(backing.split('x')[0]) && cssDeviceH === Number(backing.split('x')[1]), JSON.stringify(ds));
      if (dpr === 1.25 || dpr === 1.5) {
        await d.page.locator('.stage-box').screenshot({ path: path.join(out, `avatar-dpr-${String(dpr).replace('.', '')}.png`) });
      }
      await d.context.close();
    }
  } finally {
    await new Promise((resolve) => srv.server.close(resolve));
  }
}

const LIVE_ARGS = [...HEADED_ARGS];
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const canvasDataset = (page) => page.evaluate(() => {
  const el = document.querySelector('#live-avatar-canvas');
  if (!el) return null;
  const r = el.getBoundingClientRect();
  return { ...el.dataset, cssWidth: r.width, cssHeight: r.height, display: getComputedStyle(el).display, imageRendering: getComputedStyle(el).imageRendering };
});
const orbDataset = (page) => page.evaluate(() => {
  const b = document.querySelector('#live-orb');
  const m = document.querySelector('#live-orb-module');
  const s = document.querySelector('#live-stage');
  return { button: b ? { ...b.dataset, aria: b.getAttribute('aria-label') } : null, module: m ? { ...m.dataset } : null, stage: s ? { ...s.dataset } : null };
});

async function freshLive(u, lang, theme, { clearPref = true } = {}) {
  if (clearPref) await u.page.evaluate(() => localStorage.removeItem('plinth.live.avatar')).catch(() => {});
  await u.page.reload();
  await u.page.waitForSelector('#main:not([aria-busy])');
  await u.lang(lang);
  await u.theme(theme);
  await u.page.waitForSelector('#live-stage');
  await u.page.waitForTimeout(140);
}

async function openPersonalize(page) {
  await page.click('[data-action="live-open-personalize"]');
  await page.waitForSelector('#dlg-live-personalize[open]');
  await page.waitForFunction(() => document.querySelector('#dlg-live-personalize canvas[data-avatar-preview="chan"]')?.dataset.frame === 'idle', null, { timeout: 5000 }).catch(() => {});
  await page.waitForFunction(() => !document.querySelector('#dlg-live-personalize #prompt-select-live')?.disabled, null, { timeout: 5000 }).catch(() => {});
  await page.waitForTimeout(120);
}

async function closePersonalize(page) {
  if (await page.evaluate(() => !!document.querySelector('#dlg-live-personalize')?.open)) {
    await page.keyboard.press('Escape');
    await page.waitForFunction(() => !document.querySelector('#dlg-live-personalize')?.open);
    await page.waitForTimeout(90);
  }
}

async function selectChan(page) {
  await openPersonalize(page);
  await page.click('#dlg-live-personalize [data-avatar="chan"]');
  await page.waitForFunction(() => document.querySelector('#live-stage')?.dataset.avatar === 'chan'
    && document.querySelector('#live-avatar-canvas')?.dataset.frame
    && document.querySelector('#live-orb')?.dataset.avatarState);
  await closePersonalize(page);
  await page.waitForTimeout(120);
}

async function selectOrb(page) {
  await openPersonalize(page);
  await page.click('#dlg-live-personalize [data-avatar="orb"]');
  await page.waitForFunction(() => document.querySelector('#live-stage')?.dataset.avatar === 'orb');
  await closePersonalize(page);
  await page.waitForTimeout(100);
}

const effectMetrics = (page) => page.evaluate(() => {
  const rect = (e) => { if (!e) return null; const r = e.getBoundingClientRect(); return { x: r.x, y: r.y, w: r.width, h: r.height, right: r.right, bottom: r.bottom, cx: r.x + r.width / 2, cy: r.y + r.height / 2 }; };
  const ringInfo = (e) => {
    if (!e) return null;
    const cs = getComputedStyle(e); const m = /matrix\(([-\d.]+)/.exec(cs.transform);
    return { transform: cs.transform, scale: m ? Number(m[1]) : 1, opacity: Number(cs.opacity), borderColor: cs.borderTopColor, animation: cs.animationName, transition: cs.transitionDuration, background: cs.backgroundColor, shadow: cs.boxShadow, rect: rect(e) };
  };
  const rings = [...document.querySelectorAll('#live-orb .live-orb-ring')];
  const wrap = document.querySelector('.live-avatar-wrap');
  const canvas = document.querySelector('#live-avatar-canvas');
  const moduleEl = document.querySelector('#live-orb-module');
  const center = document.querySelector('.live-center');
  return {
    mode: document.querySelector('#live-stage')?.dataset.orb,
    lvl: Number(document.querySelector('#live-orb')?.style.getPropertyValue('--lvl') || 0),
    rings: rings.map(ringInfo),
    module: rect(moduleEl),
    center: rect(center),
    wrapBackground: wrap ? getComputedStyle(wrap).backgroundColor : null,
    canvas: canvas ? { ...canvas.dataset, rect: rect(canvas), filter: getComputedStyle(canvas).filter, imageRendering: getComputedStyle(canvas).imageRendering, background: getComputedStyle(canvas).backgroundColor } : null,
    ringBehindCanvas: rings.length > 0 && !!wrap && !!(rings[0].compareDocumentPosition(wrap) & Node.DOCUMENT_POSITION_FOLLOWING),
    rippleDisplay: (() => { const e = document.querySelector('.live-orb-ripple'); return e ? getComputedStyle(e).display : null; })(),
  };
});

function inside(inner, outer, slop = 1) {
  return !!inner && !!outer && inner.x >= outer.x - slop && inner.y >= outer.y - slop && inner.right <= outer.right + slop && inner.bottom <= outer.bottom + slop;
}

function circlesConcentric(m) {
  if (!m || m.rings?.length !== 2 || !m.module) return false;
  const cx = m.module.x + m.module.w / 2;
  const cy = m.module.y + m.module.h / 2;
  return m.rings.every((r) => r.background === 'rgba(0, 0, 0, 0)' && r.shadow === 'none'
      && Math.abs(r.rect.w - r.rect.h) <= 1 && Math.abs(r.rect.cx - cx) <= 1 && Math.abs(r.rect.cy - cy) <= 1
      && Math.abs(r.rect.cx - m.rings[0].rect.cx) <= 1 && Math.abs(r.rect.cy - m.rings[0].rect.cy) <= 1)
    && m.canvas?.background === 'rgba(0, 0, 0, 0)' && m.wrapBackground === 'rgba(0, 0, 0, 0)';
}

async function waitState(page, state, timeout = 5000) {
  await page.waitForFunction((s) => document.querySelector('#live-orb')?.dataset.avatarState === s, state, { timeout });
}

async function waitFrame(page, frames, timeout = 5000) {
  await page.waitForFunction((fs) => fs.includes(document.querySelector('#live-avatar-canvas')?.dataset.frame), frames, { timeout });
}

async function shotLive(page, name, wait = 70) {
  if (wait) await page.waitForTimeout(wait);
  const file = path.join(out, `${name}.png`);
  await page.screenshot({ path: file });
  return file;
}

async function startCall(page, { hold = false } = {}) {
  await page.evaluate((h) => { window.__mockLive.holdSession = h; }, hold);
  const startVisible = await page.locator('#live-start-btn').isVisible().catch(() => false);
  await page.click(startVisible ? '#live-start-btn' : '#live-orb');
  await page.waitForFunction(() => document.querySelector('#live-stage')?.dataset.active === 'true');
}

async function releaseCallSession(page) {
  await page.evaluate(() => window.__mockLive.releaseSession?.());
  await waitState(page, 'listening', 5000);
  await page.waitForTimeout(150);
}

async function openLive(lang, theme, fixture = {}) {
  const u = await openUi({
    channel,
    viewport: { width: 1280, height: 900 },
    hash: '#/live',
    seed: avatarProofSeed,
    seedArg: { fakeMic: true, status: 'ready', history: 'empty', ...fixture },
    args: LIVE_ARGS,
    headless: false,
  });
  await u.page.waitForSelector('#live-stage');
  await u.lang(lang);
  await u.theme(theme);
  await u.page.waitForTimeout(180);
  return u;
}

async function proveLiveDisplay(display, lang, theme) {
  const want = lang === 'en' ? { orb: 'Orb', chan: '117-chan', group: 'Live avatar' } : { orb: '光球', chan: '117酱', group: 'Live 形象' };
  const u = await openLive(lang, theme);
  const page = u.page;
  try {
    // ---- default orb, no stage toggle; the top-right Personalize chip opens previews + the Live prompt picker ----
    await freshLive(u, lang, theme);
    const stageChrome = await page.evaluate(() => {
      const btn = document.querySelector('[data-action="live-open-personalize"]');
      const cs = btn ? getComputedStyle(btn) : null;
      const dlg = document.querySelector('#dlg-live-settings');
      return {
        stagePick: !!document.querySelector('#live-avatar-stage-pick'),
        stageChoice: !!document.querySelector('.live-center .live-avatar-choice'),
        btn: btn ? { text: btn.innerText.replace(/\s+/g, ' ').trim(), icon: !!btn.querySelector('svg.icon'), cls: btn.className, border: cs.borderTopWidth, minH: btn.getBoundingClientRect().height } : null,
        settingsPrompt: !!dlg?.querySelector('#live-prompt-section, #live-prompt-box, #prompt-select-live'),
        settingsAvatar: !!dlg?.querySelector('.live-avatar-setting, .live-avatar-option'),
        orbDisplay: getComputedStyle(document.querySelector('.live-orb-core')).display,
        canvas: !!document.querySelector('#live-avatar-canvas'),
        stage: document.querySelector('#live-stage')?.dataset.avatar,
      };
    });
    check(`${display}: stage has no always-visible avatar toggle`, !stageChrome.stagePick && !stageChrome.stageChoice, JSON.stringify({ stagePick: stageChrome.stagePick, stageChoice: stageChrome.stageChoice }));
    check(`${display}: top-right Personalize is a framed icon+label chip`, stageChrome.btn?.cls === 'live-top-btn' && stageChrome.btn.icon && stageChrome.btn.text === (lang === 'en' ? 'Personalize' : '个性化') && stageChrome.btn.border !== '0px' && stageChrome.btn.minH >= 32, JSON.stringify(stageChrome.btn));
    check(`${display}: Orb is the default and visibly shown without a canvas`, stageChrome.stage === 'orb' && stageChrome.orbDisplay !== 'none' && !stageChrome.canvas, JSON.stringify(stageChrome));
    check(`${display}: Live settings no longer carries the appearance or prompt picker`, !stageChrome.settingsPrompt && !stageChrome.settingsAvatar, JSON.stringify(stageChrome));
    await shotLive(page, `live-orb-default-${display}`, 120);

    await openPersonalize(page);
    const panel = await page.evaluate(() => {
      const dlg = document.querySelector('#dlg-live-personalize');
      const box = dlg.querySelector('#live-prompt-box');
      const select = box?.querySelector('#prompt-select-live');
      const sheet = dlg.getBoundingClientRect();
      const opts = [...dlg.querySelectorAll('.live-avatar-option')];
      return {
        labels: opts.map((b) => b.querySelector('.live-avatar-option-label')?.textContent.trim()),
        text: dlg.querySelector('#live-avatar-choice')?.innerText.replace(/\s+/g, ' ').trim(),
        group: dlg.querySelector('.live-avatar-choice')?.getAttribute('aria-label'),
        pressed: opts.map((b) => `${b.dataset.avatar}:${b.getAttribute('aria-pressed')}`),
        minH: Math.min(...opts.map((b) => b.getBoundingClientRect().height)),
        orbPreview: !!dlg.querySelector('.live-avatar-preview-orb .live-avatar-preview-orb-core'),
        preview: (() => { const c = dlg.querySelector('canvas[data-avatar-preview="chan"]'); return c ? { ...c.dataset, imageRendering: getComputedStyle(c).imageRendering } : null; })(),
        title: dlg.querySelector('h2')?.textContent.trim(),
        sections: [...dlg.querySelectorAll('.live-sheet-section h3')].map((h) => h.textContent.trim()),
        promptSelect: select ? { value: select.value, options: [...select.options].map((o) => [o.value, o.textContent]), disabled: select.disabled } : null,
        promptEdit: !!box?.querySelector('[data-action="prompt-edit"][data-mode="live"]'),
        promptFrameBorder: (() => { const f = select?.closest('.prompt-frame'); return f ? getComputedStyle(f).borderTopWidth : ''; })(),
        sheet: { w: sheet.width, h: sheet.height, overflowY: getComputedStyle(dlg).overflowY },
      };
    });
    check(`${display}: Personalize holds the two preview options only`, panel.labels.length === 2 && panel.labels[0] === want.orb && panel.labels[1] === want.chan && panel.text === `${want.orb} ${want.chan}` && panel.group === want.group && panel.pressed.join(' ') === 'orb:true chan:false' && panel.minH >= 32, JSON.stringify(panel));
    check(`${display}: Personalize shows an orb preview and a drawn 117-chan pixel preview`, panel.orbPreview && panel.preview?.frame === 'idle' && panel.preview?.backing === '72x88' && panel.preview?.imageRendering === 'pixelated', JSON.stringify({ orbPreview: panel.orbPreview, preview: panel.preview }));
    check(`${display}: Personalize holds the Live prompt picker (not Settings)`, panel.title === (lang === 'en' ? 'Personalize' : '个性化') && panel.sections.includes(lang === 'en' ? 'Appearance' : '形象') && panel.sections.includes(lang === 'en' ? 'Prompt' : '提示词') && panel.promptSelect?.value === 'plinth:live' && panel.promptSelect.options.some(([v]) => v === '__new__') && panel.promptEdit && panel.promptFrameBorder !== '0px', JSON.stringify({ title: panel.title, sections: panel.sections, prompt: panel.promptSelect, edit: panel.promptEdit }));
    check(`${display}: Personalize is a framed right sheet`, panel.sheet.w <= 433 && panel.sheet.h >= 600 && /auto|scroll/.test(panel.sheet.overflowY), JSON.stringify(panel.sheet));
    await shotLive(page, `live-personalize-${display}`, 140);

    // Narrow window: the panel keeps both options and the prompt picker inside the sheet.
    await page.setViewportSize({ width: 720, height: 400 });
    await sleep(280);
    const panelNarrow = await page.evaluate(() => {
      const dlg = document.querySelector('#dlg-live-personalize');
      const r = dlg.getBoundingClientRect();
      const opts = [...dlg.querySelectorAll('.live-avatar-option')].map((b) => { const q = b.getBoundingClientRect(); return { w: q.width, h: q.height, left: q.left, right: q.right, top: q.top, bottom: q.bottom }; });
      const sel = dlg.querySelector('#prompt-select-live'); const sr = sel?.getBoundingClientRect();
      const h2 = dlg.querySelector('h2'); const hr = h2?.getBoundingClientRect();
      const close = dlg.querySelector('[data-action="dlg-close"]'); const cr = close?.getBoundingClientRect();
      return {
        w: r.width, h: r.height, left: r.left, right: r.right,
        opts, promptVisible: !!sel && sr.width > 40 && sr.height >= 24 && sr.bottom <= r.bottom + 1 && sr.top >= r.top,
        bodyScrollW: document.documentElement.scrollWidth, innerW: innerWidth,
        title: h2 ? { text: h2.textContent.trim(), top: hr.top, bottom: hr.bottom, h: hr.height } : null,
        button: cr ? { w: cr.width, h: cr.height, right: cr.right, top: cr.top, bottom: cr.bottom } : null,
      };
    });
    check(`${display}: Personalize works in the 720x400 window`, panelNarrow.w <= 720 && panelNarrow.w >= 300 && panelNarrow.opts.every((o) => o.h >= 32 && o.left >= panelNarrow.left && o.right <= panelNarrow.right + 1 && o.bottom <= panelNarrow.h + 1) && panelNarrow.promptVisible && panelNarrow.bodyScrollW <= panelNarrow.innerW + 1 && panelNarrow.title?.text === (lang === 'en' ? 'Personalize' : '个性化') && panelNarrow.title.top >= 0 && panelNarrow.title.bottom <= panelNarrow.h && panelNarrow.title.h >= 16 && panelNarrow.button?.h >= 32 && panelNarrow.button.w >= 32 && panelNarrow.button.top >= 0 && panelNarrow.button.bottom <= panelNarrow.h && panelNarrow.button.right <= panelNarrow.right + 1, JSON.stringify(panelNarrow));
    await shotLive(page, `live-personalize-narrow-${display}`, 140);
    await page.setViewportSize({ width: 1280, height: 900 });
    await sleep(220);
    await closePersonalize(page);

    // The settings sheet is still there, without the moved appearance and prompt sections.
    await page.click('[data-action="live-open-settings"]');
    await page.waitForSelector('#dlg-live-settings[open]');
    const setting = await page.evaluate(() => ({
      avatar: !!document.querySelector('#dlg-live-settings .live-avatar-setting, #dlg-live-settings .live-avatar-option'),
      prompt: !!document.querySelector('#dlg-live-settings #live-prompt-section, #dlg-live-settings #prompt-select-live'),
      hasVoice: !!document.querySelector('#dlg-live-settings #live-voice-box'),
    }));
    check(`${display}: Live settings has neither appearance chip nor prompt picker`, !setting.avatar && !setting.prompt && setting.hasVoice, JSON.stringify(setting));
    await shotLive(page, `live-settings-orb-${display}`, 140);
    await page.keyboard.press('Escape');
    await page.waitForFunction(() => !document.querySelector('#dlg-live-settings')?.open);

    // ---- pixel avatar idle, motion pair one second apart, remembered choice ----
    await freshLive(u, lang, theme);
    await selectChan(page);
    const idle = await canvasDataset(page);
    check(`${display}: pixel canvas is visible, pixelated and at least 2x integer scaled`, idle.display !== 'none' && idle.imageRendering === 'pixelated' && Number(idle.scale) >= 2 && Number(idle.backing.split('x')[0]) === 72 * Number(idle.scale), JSON.stringify(idle));
    const chanChip = await page.evaluate(() => ({
      pressed: [...document.querySelectorAll('#dlg-live-personalize .live-avatar-option')].map((b) => `${b.dataset.avatar}:${b.getAttribute('aria-pressed')}`),
      stage: document.querySelector('#live-stage')?.dataset.avatar,
      module: document.querySelector('#live-orb-module')?.dataset.avatar,
      orbCore: getComputedStyle(document.querySelector('.live-orb-core')).display,
    }));
    check(`${display}: 117-chan chosen swaps the visual inside the same stage`, chanChip.stage === 'chan' && chanChip.module === 'chan' && chanChip.pressed.join(' ') === 'orb:false chan:true' && chanChip.orbCore === 'none', JSON.stringify(chanChip));
    await shotLive(page, `live-idle-${display}`, 60);
    await waitFrame(page, ['blink', 'lookL', 'lookR', 'lookUp'], 15000);
    const f1 = (await canvasDataset(page)).frame;
    const t0 = Date.now();
    await page.screenshot({ path: path.join(out, `live-idle-motion1-${display}.png`) });
    await sleep(Math.max(0, 1000 - (Date.now() - t0)));
    await page.screenshot({ path: path.join(out, `live-idle-motion2-${display}.png`) });
    const f2 = (await canvasDataset(page)).frame;
    check(`${display}: idle motion two frames one second apart differ`, f1 !== f2 && ['blink', 'lookL', 'lookR', 'lookUp'].includes(f1), `${f1} -> ${f2}`);
    await openPersonalize(page);
    const settingChan = await page.evaluate(() => [...document.querySelectorAll('#dlg-live-personalize .live-avatar-option')].map((b) => `${b.dataset.avatar}:${b.getAttribute('aria-pressed')}`));
    check(`${display}: Personalize reflects 117-chan`, settingChan.join(' ') === 'orb:false chan:true', settingChan.join(' '));
    await shotLive(page, `live-personalize-chan-${display}`, 140);
    await closePersonalize(page);
    await page.reload();
    await page.waitForSelector('#main:not([aria-busy])');
    await u.lang(lang); await u.theme(theme);
    await page.waitForSelector('#live-stage');
    await page.waitForFunction(() => document.querySelector('#live-stage')?.dataset.avatar === 'chan' && document.querySelector('#live-avatar-canvas')?.dataset.frame);
    const remembered = await page.evaluate(() => ({ pref: localStorage.getItem('plinth.live.avatar'), pressed: [...document.querySelectorAll('#dlg-live-personalize .live-avatar-option')].map((b) => b.getAttribute('aria-pressed')), stage: document.querySelector('#live-stage')?.dataset.avatar }));
    check(`${display}: choice is remembered across reload`, remembered.pref === 'chan' && remembered.stage === 'chan' && remembered.pressed.join(',') === 'false,true', JSON.stringify(remembered));

    // ---- call start (wave) ----
    await freshLive(u, lang, theme);
    await selectChan(page);
    await startCall(page, { hold: true });
    await waitState(page, 'callStart');
    await waitFrame(page, ['wave1', 'wave2', 'wave3', 'wave4']);
    await shotLive(page, `live-callStart-${display}`, 60);
    await releaseCallSession(page);

    // ---- listening reacts to microphone level ----
    await page.evaluate(async () => {
      const { call } = await import('/js/live/call.js');
      window.__fakeMic = () => [0.035, 0.075, 0.14][Math.floor(performance.now() / 700) % 3];
      if (call.capture) call.capture.level = () => window.__fakeMic();
    });
    await waitState(page, 'listening');
    const listenFrames = new Set();
    const listenDy = new Set();
    const listenUntil = Date.now() + 2600;
    while (Date.now() < listenUntil) {
      const ds = await canvasDataset(page);
      listenFrames.add(ds.frame);
      listenDy.add(ds.dy);
      await sleep(60);
    }
    check(`${display}: listening reacts to level`, listenFrames.has('half') && listenFrames.has('lookUp') && listenDy.has('-1') && listenDy.has('-2'), `${[...listenFrames].join(',')} dy ${[...listenDy].join(',')}`);
    await waitFrame(page, ['lookUp']);
    await shotLive(page, `live-listening-${display}`, 40);

    // ---- speaking reacts to playback level with talk1/talk2 ----
    await page.evaluate(async () => {
      const { call } = await import('/js/live/call.js');
      call.playback = {
        get playing() { return true; },
        level() { return 0.02 + 0.12 * (Math.floor(performance.now() / 1000) % 2); },
        clear() {}, stop() {}, destroy() {}, prepare() { return Promise.resolve(); }, enqueue() { return Promise.resolve(true); },
      };
    });
    await waitState(page, 'speaking');
    const speakFrames = new Set();
    const speakUntil = Date.now() + 2400;
    while (Date.now() < speakUntil) {
      speakFrames.add((await canvasDataset(page)).frame);
      await sleep(60);
    }
    check(`${display}: speaking uses talk1 and talk2 from the audio level`, speakFrames.has('talk1') && speakFrames.has('talk2'), [...speakFrames].join(','));
    await waitFrame(page, ['talk2']);
    await shotLive(page, `live-speaking-${display}`, 40);

    // ---- web search lookL/lookR ----
    await freshLive(u, lang, theme);
    await selectChan(page);
    await startCall(page);
    await releaseCallSession(page);
    await page.evaluate(() => window.emitMock('live://event', { type: 'response.tool_call.done', tool_call_id: 't-search', call: { name: 'web_search', arguments: { query: 'test' } } }));
    await waitState(page, 'search');
    const searchFrames = new Set();
    const searchUntil = Date.now() + 1500;
    while (Date.now() < searchUntil) {
      searchFrames.add((await canvasDataset(page)).frame);
      await sleep(50);
    }
    check(`${display}: web search shows lookL and lookR`, searchFrames.has('lookL') && searchFrames.has('lookR'), [...searchFrames].join(','));
    await shotLive(page, `live-search-${display}`, 50);

    // ---- thinking ----
    await freshLive(u, lang, theme);
    await selectChan(page);
    await startCall(page);
    await releaseCallSession(page);
    await page.evaluate(async () => {
      const { call } = await import('/js/live/call.js');
      call.state.awaitingFirstAudio = true;
      call.state.lastSpeechSentAt = performance.now();
    });
    await waitState(page, 'thinking');
    await waitFrame(page, ['think']);
    await shotLive(page, `live-thinking-${display}`, 60);

    // ---- Pi work write ----
    await freshLive(u, lang, theme);
    await selectChan(page);
    await startCall(page);
    await releaseCallSession(page);
    await page.evaluate(() => window.emitMock('live://event', { type: 'response.tool_call.done', tool_call_id: 't-work', call: { name: 'work_task', arguments: { task: 'write a note' } } }));
    await waitState(page, 'work');
    await waitFrame(page, ['write']);
    await shotLive(page, `live-work-${display}`, 60);

    // ---- active coding-agent run still shows Pi work after agent_task returned ----
    await freshLive(u, lang, theme);
    await selectChan(page);
    await startCall(page);
    await releaseCallSession(page);
    await page.evaluate(() => window.emitMock('live://event', { type: 'live.agent.status', run_id: 'run-1', state: 'running', agent: { id: 'pi', name: 'Pi' }, folder: 'F:\\Projects\\site', access: 'ask', line_code: 'edit', started_ms: Date.now() }));
    await waitState(page, 'work');
    await waitFrame(page, ['write']);
    check(`${display}: active coding-agent run shows Pi work while listening`, true);

    // ---- success thumb then heart ----
    await freshLive(u, lang, theme);
    await selectChan(page);
    await startCall(page);
    await releaseCallSession(page);
    await page.evaluate(() => window.emitMock('live://event', { type: 'response.tool_call.done', tool_call_id: 't-ok', call: { name: 'get_hardware', arguments: {} } }));
    await sleep(80);
    await page.evaluate(() => window.emitMock('live://event', { type: 'live.tool.result', tool_call_id: 't-ok', name: 'get_hardware', ok: true, summary: { status: 'ok' } }));
    await waitState(page, 'success');
    await waitFrame(page, ['thumb']);
    await shotLive(page, `live-success-thumb-${display}`, 20);
    await waitFrame(page, ['heart'], 2500);
    await shotLive(page, `live-success-heart-${display}`, 20);

    // ---- error startle then drag4 ----
    await freshLive(u, lang, theme);
    await selectChan(page);
    await startCall(page);
    await releaseCallSession(page);
    await page.evaluate(() => window.emitMock('live://event', { type: 'live.failed', code: 'live_start_failed', detail: 'mock failure' }));
    await waitState(page, 'error');
    await waitFrame(page, ['startle']);
    await shotLive(page, `live-error-startle-${display}`, 20);
    await waitFrame(page, ['drag4'], 2500);
    await shotLive(page, `live-error-drag4-${display}`, 20);

    // ---- muted sleep ----
    await freshLive(u, lang, theme);
    await selectChan(page);
    await startCall(page);
    await releaseCallSession(page);
    await page.click('#live-mic-btn');
    await waitState(page, 'sleep');
    await waitFrame(page, ['sleep1', 'sleep2', 'sleep3', 'sleep4']);
    await shotLive(page, `live-sleep-${display}`, 60);

    // ---- call end bow ----
    await freshLive(u, lang, theme);
    await selectChan(page);
    await startCall(page);
    await releaseCallSession(page);
    await page.click('#live-stop-btn');
    await waitState(page, 'callEnd');
    await waitFrame(page, ['bow']);
    await shotLive(page, `live-callEnd-${display}`, 60);

    // ---- click jump ----
    await freshLive(u, lang, theme);
    await selectChan(page);
    await startCall(page);
    await releaseCallSession(page);
    await page.click('#live-orb');
    await waitState(page, 'jump');
    await waitFrame(page, ['jump1', 'jump2', 'jump3', 'jump4']);
    await shotLive(page, `live-jump-${display}`, 40);

    // ---- dragging drag1-3 with landing frame drag4 ----
    await freshLive(u, lang, theme);
    await selectChan(page);
    await startCall(page);
    await releaseCallSession(page);
    const box = await page.locator('#live-orb').boundingBox();
    // Pointer capture from the press: releasing outside before the 6px threshold must not leave a stale drag.
    await page.mouse.move(box.x + box.width - 2, box.y + box.height / 2);
    await page.mouse.down();
    await page.mouse.move(box.x + box.width + 3, box.y + box.height / 2);
    await page.mouse.up();
    await sleep(60);
    await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
    await sleep(250);
    const stale = await page.evaluate(() => ({ transform: document.querySelector('#live-orb').style.transform, mode: document.querySelector('#live-orb')?.dataset.avatarState, orb: document.querySelector('#live-stage')?.dataset.orb }));
    check(`${display}: a release outside before the drag threshold leaves no stale drag`, stale.transform === '' && stale.mode !== 'drag' && stale.orb !== 'drag', JSON.stringify(stale));
    await page.waitForFunction(() => document.querySelector('#live-orb')?.dataset.avatarState !== 'jump', null, { timeout: 2500 }).catch(() => {});
    await sleep(80);
    await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
    await page.mouse.down();
    await page.mouse.move(box.x + box.width / 2 + 46, box.y + box.height / 2 + 28, { steps: 6 });
    await waitState(page, 'drag');
    await waitFrame(page, ['drag1', 'drag2', 'drag3']);
    await shotLive(page, `live-drag-${display}`, 40);
    const dragTransform = await page.evaluate(() => document.querySelector('#live-orb').style.transform);
    check(`${display}: drag moves by whole pixels`, /^translate\((-?\d+(?:\.\d+)?)px, (-?\d+(?:\.\d+)?)px\)$/.test(dragTransform), dragTransform);
    await page.mouse.up();
    await waitState(page, 'land');
    await waitFrame(page, ['drag4']);
    await shotLive(page, `live-land-${display}`, 30);
    await page.waitForFunction(() => document.querySelector('#live-orb').style.transform === '' && document.querySelector('#live-stage')?.dataset.orb === 'listening', null, { timeout: 4000 });

    // ---- agent task card: 117-chan stays 2x readable and the status stays visible at 1280x900 and 720x400 ----
    await freshLive(u, lang, theme);
    await selectChan(page);
    await startCall(page);
    await releaseCallSession(page);
    await openPersonalize(page);
    await page.evaluate(() => window.emitMock('live://event', { type: 'live.confirm.request', card: { id: 'agent-task-proof', kind: 'agent_task', tool: 'agent_task', requires_click: true, agent: { id: 'pi', name: 'Pi' }, task: 'Update the README live section and check that every link still works.', folder: 'F:\\Projects\\site', cloud: false } }));
    await page.waitForSelector('[data-confirm-id="agent-task-proof"]');
    await page.waitForFunction(() => !document.querySelector('#dlg-live-personalize')?.open, null, { timeout: 4000 });
    await sleep(220);
    check(`${display}: an arriving task card closes Personalize instead of being covered`, await page.evaluate(() => !document.querySelector('#dlg-live-personalize')?.open && !!document.querySelector('[data-confirm-id="agent-task-proof"]')), 'Personalize stayed open');
    const cardGeom = (p) => p.evaluate(() => {
      const r = (s) => { const e = document.querySelector(s); if (!e) return null; const b = e.getBoundingClientRect(); return { x: b.x, y: b.y, w: b.width, h: b.height, right: b.right, bottom: b.bottom }; };
      const c = document.querySelector('#live-avatar-canvas');
      const card = document.querySelector('.live-confirm-card');
      const center = document.querySelector('.live-center');
      return {
        canvas: c ? { ...c.dataset, rect: r('#live-avatar-canvas'), filter: getComputedStyle(c).filter } : null,
        card: r('.live-confirm-card'), overlay: r('.live-overlay'), center: r('.live-center'), status: r('#live-stage-status'), stage: r('#live-stage'), module: r('#live-orb-module'), dock: r('.live-dock'),
        overlayScroll: (() => { const e = document.querySelector('.live-overlay'); return e ? { sh: e.scrollHeight, ch: e.clientHeight, oy: getComputedStyle(e).overflowY } : null; })(),
        statusText: document.querySelector('#live-stage-status')?.textContent.trim(),
        statusDisplay: getComputedStyle(document.querySelector('#live-stage-status')).display,
        cardText: card?.innerText || '',
        cardScroll: card ? { sh: card.scrollHeight, ch: card.clientHeight } : null,
        centerScroll: center ? { sh: center.scrollHeight, ch: center.clientHeight, oy: getComputedStyle(center).overflowY } : null,
        bodyScrollW: document.documentElement.scrollWidth, innerW: innerWidth,
      };
    });
    const cardWide = await cardGeom(page);
    check(`${display}: task card keeps the 117-chan sprite at 2x or more`, cardWide.canvas?.scale >= '2' && cardWide.canvas?.rect.w >= 144 && cardWide.canvas?.rect.h >= 176 && cardWide.canvas?.filter === 'none', JSON.stringify(cardWide.canvas));
    check(`${display}: task card keeps the status visible beside the readable avatar`, cardWide.statusDisplay !== 'none' && cardWide.status.h >= 20 && cardWide.statusText.length > 0 && inside(cardWide.status, cardWide.center, 1) && cardWide.card && cardWide.card.w > 300, JSON.stringify({ status: cardWide.status, center: cardWide.center, card: cardWide.card, statusText: cardWide.statusText }));
    check(`${display}: task card shows whole at 1280x900 without scrolling or composer overlap`, cardWide.card && cardWide.overlay && cardWide.card.y >= cardWide.overlay.y - 1 && cardWide.card.bottom <= cardWide.overlay.bottom + 1 && cardWide.overlayScroll && cardWide.overlayScroll.sh <= cardWide.overlayScroll.ch + 1 && cardWide.card.bottom <= cardWide.dock.y + 1, JSON.stringify({ card: cardWide.card, overlay: cardWide.overlay, dock: cardWide.dock, scroll: cardWide.overlayScroll }));
    check(`${display}: task card shows the working folder (no empty folder line)`, /F:\\Projects\\site/.test(cardWide.cardText) && !/(Folder|工作文件夹)[:：]\s*$/m.test(cardWide.cardText), cardWide.cardText.slice(0, 180));
    await shotLive(page, `live-agent-task-${display}`, 120);
    await page.setViewportSize({ width: 720, height: 400 });
    await sleep(280);
    const cardNarrow = await cardGeom(page);
    check(`${display}: narrow task card keeps the 2x sprite, full status and the card on screen`, cardNarrow.canvas?.scale >= '2' && cardNarrow.canvas?.rect.w >= 144 && cardNarrow.canvas?.rect.h >= 176 && cardNarrow.statusDisplay !== 'none' && inside(cardNarrow.status, cardNarrow.center, 1) && inside(cardNarrow.status, cardNarrow.stage, 1) && cardNarrow.card && cardNarrow.card.w > 200 && cardNarrow.card.h > 120 && cardNarrow.bodyScrollW <= cardNarrow.innerW + 1, JSON.stringify({ canvas: cardNarrow.canvas?.rect, status: cardNarrow.status, center: cardNarrow.center, card: cardNarrow.card }));
    await shotLive(page, `live-agent-task-narrow-${display}`, 140);
    await page.setViewportSize({ width: 1280, height: 900 });
    await sleep(220);

    // ---- 117-chan outer ring follows the same level and state colours as the orb ----
    await freshLive(u, lang, theme);
    await selectChan(page);
    await startCall(page);
    await releaseCallSession(page);
    await page.evaluate(async () => {
      const { call } = await import('/js/live/call.js');
      window.__fakeMic = () => 0.001;
      if (call.capture) call.capture.level = () => window.__fakeMic();
    });
    await waitState(page, 'listening');
    await page.waitForFunction(() => Number(document.querySelector('#live-orb')?.style.getPropertyValue('--lvl') || 0) < 0.01, null, { timeout: 4000 }).catch(() => {});
    await sleep(240);
    const quiet = await effectMetrics(page);
    check(`${display}: 117-chan quiet ring matches the orb rings as calm concentric circles`, quiet.mode === 'listening' && quiet.lvl < 0.05 && quiet.rings.length === 2 && quiet.rings.every((r) => r.animation === 'none') && Math.abs(quiet.rings[0].scale - 1.16) < 0.05 && Math.abs(quiet.rings[1].scale - 1.3) < 0.05 && quiet.rings[0].opacity > 0.95 && Math.abs(quiet.rings[1].opacity - 0.55) < 0.05 && circlesConcentric(quiet), JSON.stringify({ mode: quiet.mode, lvl: quiet.lvl, rings: quiet.rings, module: quiet.module }));
    check(`${display}: 117-chan ring sits behind the sprite with no dark disc and never filters the pixels`, quiet.ringBehindCanvas && quiet.canvas?.filter === 'none' && quiet.rippleDisplay === 'none' && quiet.rings.every((r) => inside(r.rect, quiet.module, 1)), JSON.stringify({ behind: quiet.ringBehindCanvas, filter: quiet.canvas?.filter, ripple: quiet.rippleDisplay, module: quiet.module, rings: quiet.rings.map((r) => r.rect) }));
    await shotLive(page, `live-effect-quiet-${display}`, 120);

    await page.evaluate(async () => {
      const { call } = await import('/js/live/call.js');
      window.__fakePlaying = true;
      call.playback = {
        get playing() { return window.__fakePlaying; },
        level() { return 0.96; },
        clear() {}, stop() {}, destroy() {}, prepare() { return Promise.resolve(); }, enqueue() { return Promise.resolve(true); },
      };
    });
    await waitState(page, 'speaking');
    await page.waitForFunction(() => Number(document.querySelector('#live-orb')?.style.getPropertyValue('--lvl') || 0) > 0.9, null, { timeout: 4000 });
    await sleep(280);
    const loud = await effectMetrics(page);
    check(`${display}: 117-chan loud ring follows the model voice level with the orb ring motion`, loud.mode === 'speaking' && loud.lvl > 0.9 && loud.rings[0].scale > quiet.rings[0].scale + 0.3 && loud.rings[1].scale > quiet.rings[1].scale + 0.3 && Math.abs(loud.rings[0].scale - 1.56) < 0.05 && Math.abs(loud.rings[1].scale - 1.72) < 0.05 && Math.abs(loud.rings[1].opacity - 0.55) < 0.05, JSON.stringify({ mode: loud.mode, lvl: loud.lvl, rings: loud.rings }));
    check(`${display}: 117-chan loud ring uses the speaking theme colour and stays circular, transparent and inside its box`, loud.rings[0].borderColor !== quiet.rings[0].borderColor && loud.rings.every((r) => r.animation === 'none' && inside(r.rect, loud.module, 1) && inside(r.rect, loud.center, 1)) && circlesConcentric(loud) && loud.canvas?.filter === 'none' && loud.ringBehindCanvas, JSON.stringify({ colors: [quiet.rings[0].borderColor, loud.rings[0].borderColor], module: loud.module, center: loud.center, rings: loud.rings }));
    await shotLive(page, `live-effect-loud-${display}`, 120);

    // User voice (hearing) uses the other theme ring colour and responds to the microphone level.
    await page.evaluate(async () => {
      const { call } = await import('/js/live/call.js');
      window.__fakePlaying = false;
      call.playback = null;
      window.__fakeMic = () => 0.32;
      if (call.capture) call.capture.level = () => window.__fakeMic();
    });
    await page.waitForFunction(() => document.querySelector('#live-stage')?.dataset.orb === 'hearing', null, { timeout: 5000 });
    await page.waitForFunction(() => Number(document.querySelector('#live-orb')?.style.getPropertyValue('--lvl') || 0) > 0.6, null, { timeout: 4000 });
    await sleep(260);
    const hearing = await effectMetrics(page);
    check(`${display}: 117-chan follows the microphone level with the hearing theme colour`, hearing.mode === 'hearing' && hearing.rings[0].borderColor !== loud.rings[0].borderColor && hearing.rings[0].scale > quiet.rings[0].scale + 0.2 && hearing.rings[1].scale > quiet.rings[1].scale + 0.2 && hearing.rings.every((r) => inside(r.rect, hearing.module, 1)) && circlesConcentric(hearing) && hearing.canvas?.filter === 'none', JSON.stringify({ mode: hearing.mode, lvl: hearing.lvl, colors: [loud.rings[0].borderColor, hearing.rings[0].borderColor], rings: hearing.rings }));
    // During a call Personalize still opens and keeps the active call.
    await openPersonalize(page);
    const callPanel = await page.evaluate(() => ({ open: !!document.querySelector('#dlg-live-personalize')?.open, pressed: [...document.querySelectorAll('#dlg-live-personalize .live-avatar-option')].map((b) => `${b.dataset.avatar}:${b.getAttribute('aria-pressed')}`), callActive: document.querySelector('#live-stage')?.dataset.active }));
    check(`${display}: Personalize is usable during a call`, callPanel.open && callPanel.pressed.join(' ') === 'orb:false chan:true' && callPanel.callActive === 'true', JSON.stringify(callPanel));
    await closePersonalize(page);
    // Narrow window: the loud ring is not clipped at 720x400 either.
    await page.evaluate(async () => {
      const { call } = await import('/js/live/call.js');
      window.__fakePlaying = true;
      call.playback = {
        get playing() { return window.__fakePlaying; },
        level() { return 0.96; },
        clear() {}, stop() {}, destroy() {}, prepare() { return Promise.resolve(); }, enqueue() { return Promise.resolve(true); },
      };
    });
    await waitState(page, 'speaking');
    await page.waitForFunction(() => Number(document.querySelector('#live-orb')?.style.getPropertyValue('--lvl') || 0) > 0.9, null, { timeout: 4000 });
    await page.setViewportSize({ width: 720, height: 400 });
    await sleep(360);
    const narrowRing = await effectMetrics(page);
    check(`${display}: loud 117-chan ring is not clipped at 720x400`, narrowRing.rings.every((r) => r.animation === 'none' && inside(r.rect, narrowRing.module, 1) && inside(r.rect, narrowRing.center, 1) && inside(r.rect, { x: 0, y: 0, right: 720, bottom: 400 }, 1)) && circlesConcentric(narrowRing) && narrowRing.canvas?.filter === 'none', JSON.stringify({ module: narrowRing.module, center: narrowRing.center, rings: narrowRing.rings }));
    await shotLive(page, `live-effect-loud-narrow-${display}`, 120);
    await page.setViewportSize({ width: 1280, height: 900 });
    await sleep(220);
    u.done();
  } finally {
    await u.browser.close();
  }

  // ---- missing stage: downloading chips, paused chip1, failed error ----
  const m = await openLive(lang, theme, { status: 'setup-missing' });
  const mp = m.page;
  try {
    await selectChan(mp);
    const panel = await mp.locator('.live-setup-panel').getAttribute('data-mode');
    check(`${display}: missing stage keeps the pixel avatar beside the setup panel`, panel === 'setup' && (await mp.locator('#live-orb').isVisible()), panel);
    await shotLive(mp, `live-missing-${display}`, 100);
    await mp.setViewportSize({ width: 720, height: 400 });
    await sleep(260);
    const narrowSetup = await mp.evaluate(() => {
      const rect = (s) => { const e = document.querySelector(s); if (!e) return null; const b = e.getBoundingClientRect(); return { x: b.x, y: b.y, w: b.width, h: b.height, right: b.right, bottom: b.bottom }; };
      const c = document.querySelector('#live-avatar-canvas');
      const btn = document.querySelector('[data-action="live-open-personalize"]');
      const setup = document.querySelector('.live-setup-panel');
      return {
        canvas: c ? { ...c.dataset, rect: rect('#live-avatar-canvas'), filter: getComputedStyle(c).filter } : null,
        top: rect('.live-top'), setup: rect('.live-setup-panel'), setupMode: setup?.dataset.mode,
        btn: btn ? { text: btn.innerText.replace(/\s+/g, ' ').trim(), rect: rect('[data-action="live-open-personalize"]'), border: getComputedStyle(btn).borderTopWidth } : null,
        center: rect('.live-center'), centerScroll: (() => { const e = document.querySelector('.live-center'); return e ? { sh: e.scrollHeight, ch: e.clientHeight, oy: getComputedStyle(e).overflowY } : null; })(),
        bodyScrollW: document.documentElement.scrollWidth, innerW: innerWidth,
      };
    });
    check(`${display}: narrow first-run setup keeps the 2x avatar, Personalize chip and one-click setup visible without overlap`, narrowSetup.canvas?.scale >= '2' && narrowSetup.btn && narrowSetup.btn.text === (lang === 'en' ? 'Personalize' : '个性化') && narrowSetup.btn.border !== '0px' && narrowSetup.setup && narrowSetup.setupMode === 'setup' && narrowSetup.setup.w > 250 && narrowSetup.setup.h > 40 && inside(narrowSetup.setup, narrowSetup.center, 1) && narrowSetup.top.bottom <= narrowSetup.setup.y + 1 && narrowSetup.bodyScrollW <= narrowSetup.innerW + 1, JSON.stringify(narrowSetup));
    await shotLive(mp, `live-missing-narrow-${display}`, 120);
    await mp.setViewportSize({ width: 1280, height: 900 });
    await sleep(200);
    await mp.click('[data-action="live-setup-start"]');
    await mp.waitForSelector('.live-setup-panel[data-mode="running"]');
    await mp.waitForFunction(() => document.querySelector('#live-orb-module')?.dataset.state === 'downloading');
    await waitState(mp, 'downloading');
    await waitFrame(mp, ['chip1', 'chip2', 'chip3', 'chip4']);
    await shotLive(mp, `live-downloading-${display}`, 80);
    await mp.click('[data-action="live-setup-cancel"]');
    await mp.waitForSelector('.live-setup-panel[data-mode="cancelled"]');
    await mp.waitForFunction(() => document.querySelector('#live-orb-module')?.dataset.paused === 'true');
    await waitState(mp, 'downloading');
    await shotLive(mp, `live-paused-${display}`, 80);
    const pausedFrame = (await canvasDataset(mp)).frame;
    check(`${display}: paused download freezes on chip1`, pausedFrame === 'chip1', pausedFrame);
    await mp.evaluate(() => window.emitMock('task://progress', { task_id: 'live-setup-mock', kind: 'live_setup', state: 'failed', step: 'engine', step_index: 2, step_total: 5, pct: 0.42, error: { code: 'live_setup_engine_failed', params: {} }, updated_ms: Date.now() + 100 }));
    await mp.waitForFunction(() => document.querySelector('.live-setup-panel')?.dataset.mode === 'failed');
    await waitState(mp, 'error');
    await waitFrame(mp, ['startle']);
    await shotLive(mp, `live-stage-failed-startle-${display}`, 20);
    await waitFrame(mp, ['drag4'], 2500);
    await shotLive(mp, `live-stage-failed-drag4-${display}`, 20);
    m.done();
  } finally {
    await m.browser.close();
  }
}

async function proveLive() {
  for (const [display, lang, theme] of [['en-light', 'en', 'light'], ['zh-dark', 'zh-CN', 'dark']]) {
    await proveLiveDisplay(display, lang, theme);
  }
  // ---- reduced motion still frame on the Live stage ----
  for (const [display, lang, theme] of [['en-light', 'en', 'light'], ['zh-dark', 'zh-CN', 'dark']]) {
    const u = await openLive(lang, theme);
    const page = u.page;
    try {
      await page.emulateMedia({ reducedMotion: 'reduce' });
      await selectChan(page);
      const stillQuiet = await effectMetrics(page);
      const a = await canvasDataset(page);
      await sleep(1050);
      const b = await canvasDataset(page);
      check(`${display}: reduced motion holds one still frame`, a.still === 'true' && b.still === 'true' && a.frame === b.frame && a.frame === 'idle', `${a.frame}/${a.still} -> ${b.frame}/${b.still}`);
      await shotLive(page, `live-reduced-motion-${display}`, 60);
      // Resizing the window while reduced motion stops the loop must still repaint the canvas at the new box size.
      await page.setViewportSize({ width: 1280, height: 400 });
      await sleep(350);
      const fit = await page.evaluate(() => {
        const c = document.querySelector('#live-avatar-canvas').getBoundingClientRect();
        const b = document.querySelector('#live-orb').getBoundingClientRect();
        const el = document.querySelector('#live-avatar-canvas');
        return { cw: c.width, ch: c.height, bw: b.width, bh: b.height, backing: el.dataset.backing, scale: el.dataset.scale, still: el.dataset.still };
      });
      check(`${display}: reduced motion still repaints on window resize`, fit.still === 'true' && fit.cw <= fit.bw + 1 && fit.ch <= fit.bh + 1, JSON.stringify(fit));
      await page.setViewportSize({ width: 1280, height: 900 });
      await sleep(350);
      const restored = await canvasDataset(page);
      check(`${display}: canvas returns to its full box after resize back`, restored.still === 'true' && restored.cssWidth <= 288 && restored.cssWidth > 0, JSON.stringify(restored));
      // Dragging under reduced motion lands on drag4 and then returns to the still idle frame.
      const rbox = await page.locator('#live-orb').boundingBox();
      await page.mouse.move(rbox.x + rbox.width / 2, rbox.y + rbox.height / 2);
      await page.mouse.down();
      await page.mouse.move(rbox.x + rbox.width / 2 + 34, rbox.y + rbox.height / 2 + 22, { steps: 5 });
      await waitState(page, 'drag');
      await page.mouse.up();
      await waitState(page, 'land');
      await waitFrame(page, ['drag4']);
      await sleep(700);
      const landed = await canvasDataset(page);
      check(`${display}: reduced motion landing returns to still idle`, landed.still === 'true' && landed.frame === 'idle', `${landed.frame}/${landed.still}`);
      // A typing-only call with reduced motion still refreshes status when playback starts/ends.
      await freshLive(u, lang, theme);
      await selectChan(page);
      await startCall(page);
      await releaseCallSession(page);
      await page.evaluate(async () => {
        const { call } = await import('/js/live/call.js');
        window.__fakePlaying = true;
        call.playback = {
          get playing() { return window.__fakePlaying; },
          level() { return 0.9; },
          clear() {}, stop() {}, destroy() {}, prepare() { return Promise.resolve(); }, enqueue() { return Promise.resolve(true); },
        };
      });
      await waitState(page, 'speaking');
      await waitFrame(page, ['talk1']);
      await sleep(160);
      const stillLoud = await effectMetrics(page);
      check(`${display}: reduced-motion 117-chan ring stays still and only changes opacity with level`, stillQuiet.rings.every((r) => r.transition === '0s' && r.animation === 'none') && stillLoud.rings.every((r) => r.transition === '0s' && r.animation === 'none') && Math.abs(stillQuiet.rings[0].scale - 1.16) < 0.01 && Math.abs(stillQuiet.rings[1].scale - 1.32) < 0.01 && Math.abs(stillLoud.rings[0].scale - 1.16) < 0.01 && Math.abs(stillLoud.rings[1].scale - 1.32) < 0.01 && stillLoud.rings[0].opacity > stillQuiet.rings[0].opacity + 0.3 && Math.abs(stillLoud.rings[1].opacity - 0.55) < 0.05 && Math.abs(stillQuiet.rings[1].opacity - 0.55) < 0.05 && circlesConcentric(stillQuiet) && circlesConcentric(stillLoud), JSON.stringify({ quiet: stillQuiet.rings, loud: stillLoud.rings }));
      await page.evaluate(() => { window.__fakePlaying = false; });
      await waitState(page, 'listening', 4000);
      await waitFrame(page, ['half'], 4000);
      check(`${display}: reduced motion still refreshes status when playback ends`, (await canvasDataset(page)).still === 'true', JSON.stringify(await canvasDataset(page)));
      u.done();
    } finally {
      await u.browser.close();
    }
  }
  // ---- hidden page stops the Live loop and visible resumes ----
  {
    const u = await openLive('en', 'light');
    const page = u.page;
    try {
      await page.addInitScript(() => {
        window.__rafCount = 0;
        const orig = window.requestAnimationFrame.bind(window);
        window.requestAnimationFrame = (cb) => { window.__rafCount += 1; return orig(cb); };
      });
      await freshLive(u, 'en', 'light');
      await selectChan(page);
      await sleep(250);
      await page.evaluate(() => { Object.defineProperty(document, 'hidden', { configurable: true, get: () => true }); document.dispatchEvent(new Event('visibilitychange')); });
      await sleep(120);
      const c1 = await page.evaluate(() => window.__rafCount);
      await sleep(550);
      const c2 = await page.evaluate(() => window.__rafCount);
      await page.evaluate(() => { Object.defineProperty(document, 'hidden', { configurable: true, get: () => false }); document.dispatchEvent(new Event('visibilitychange')); });
      await sleep(350);
      const c3 = await page.evaluate(() => window.__rafCount);
      check('Live hidden page stops the animation loop and visible resumes', c1 === c2 && c3 > c2, `${c1} -> ${c2} -> ${c3}`);
      u.done();
    } finally {
      await u.browser.close();
    }
  }
  // ---- devicePixelRatio 1.25 and 1.5 on the Live stage ----
  {
    const u = await openLive('en', 'light');
    const page = u.page;
    try {
      await selectChan(page);
      const cdp = await page.context().newCDPSession(page);
      for (const [dpr, scale] of [[1.25, 3], [1.5, 4]]) {
        await cdp.send('Emulation.setDeviceMetricsOverride', { width: 1280, height: 900, deviceScaleFactor: dpr, mobile: false });
        await page.waitForTimeout(250);
        const ds = await canvasDataset(page);
        const cssDeviceW = Math.round(ds.cssWidth * dpr);
        const cssDeviceH = Math.round(ds.cssHeight * dpr);
        const backingW = Number(ds.backing.split('x')[0]);
        const backingH = Number(ds.backing.split('x')[1]);
        check(`Live DPR ${dpr}: integer ${ds.scale}x backing and CSS size matches device pixels`, ds.dpr === String(dpr) && Number(ds.scale) >= 1 && backingW % 72 === 0 && backingH % 88 === 0 && backingW / 72 === Number(ds.scale) && backingH / 88 === Number(ds.scale) && cssDeviceW === backingW && cssDeviceH === backingH && Number(ds.scale) >= scale - 1, JSON.stringify(ds));
        await page.locator('#live-orb-module').screenshot({ path: path.join(out, `live-dpr-${String(dpr).replace('.', '')}.png`) });
      }
      await cdp.send('Emulation.clearDeviceMetricsOverride');
      u.done();
    } finally {
      await u.browser.close();
    }
  }
}

if (!flags.has('--live-only')) {
  const browser = await chromium.launch({ channel, headless: false, args: HEADED_ARGS });
  try {
    await proveDemo(browser);
  } catch (e) {
    problems += 1;
    console.log(`FAIL demo proof crashed: ${e?.stack || e}`);
  } finally {
    await browser.close();
  }
}
if (!flags.has('--demo-only')) {
  try {
    await proveLive();
  } catch (e) {
    problems += 1;
    console.log(`FAIL live proof crashed: ${e?.stack || e}`);
  }
}
console.log(`\n${passed} passed, ${problems} problem(s)`);
if (problems) process.exit(1);
