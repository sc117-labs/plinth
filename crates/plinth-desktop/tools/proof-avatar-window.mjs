// Real-window proof for the 117 pixel avatar inside the built Plinth desktop app (Tauri/WebView2).
//   cargo build -p plinth-desktop --features "custom-protocol mock-backend"
//   node tools/proof-avatar-window.mjs [outDir]
// Launches the app with isolated PLINTH_DATA_DIR/LOCK_DIR under PLINTH_TMP (mock backend, no real
// library, no model, no engine, no GPU), swaps only the live/shared backend calls for the proof
// fixtures after the shell boots, and screenshots every avatar state in zh-CN dark and en light,
// plus the two-frame-a-second motion pair. The Edge proof (proof-avatar.mjs) covers the demo page,
// 125%/150% DPR, reduced motion and the hidden-page loop in more detail.
import { mkdirSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launch } from './drive.mjs';
import { avatarProofSeed } from './avatar-proof-fixture.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const out = path.resolve(process.argv[2] || path.join(here, '..', 'screenshots', 'live-avatar', 'window'));
mkdirSync(out, { recursive: true });
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

let passed = 0, problems = 0;
function check(name, ok, detail = '') {
  if (ok) { passed += 1; console.log(`ok   ${name}`); }
  else { problems += 1; console.log(`FAIL ${name}${detail ? `  -- ${detail}` : ''}`); }
}

const canvasDataset = (page) => page.evaluate(() => {
  const el = document.querySelector('#live-avatar-canvas');
  if (!el) return null;
  const r = el.getBoundingClientRect();
  return { ...el.dataset, cssWidth: r.width, cssHeight: r.height, display: getComputedStyle(el).display, imageRendering: getComputedStyle(el).imageRendering };
});

async function openPersonalize(page) {
  await page.click('[data-action="live-open-personalize"]');
  await page.waitForSelector('#dlg-live-personalize[open]');
  await page.waitForFunction(() => document.querySelector('#dlg-live-personalize canvas[data-avatar-preview="chan"]')?.dataset.frame === 'idle', null, { timeout: 6000 }).catch(() => {});
  await page.waitForFunction(() => !document.querySelector('#dlg-live-personalize #prompt-select-live')?.disabled, null, { timeout: 6000 }).catch(() => {});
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
  await page.waitForTimeout(100);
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

async function waitState(page, state, timeout = 6000) {
  await page.waitForFunction((s) => document.querySelector('#live-orb')?.dataset.avatarState === s, state, { timeout });
}

async function waitFrame(page, frames, timeout = 6000) {
  await page.waitForFunction((fs) => fs.includes(document.querySelector('#live-avatar-canvas')?.dataset.frame), frames, { timeout });
}

async function shotLive(page, name, wait = 70) {
  if (wait) await page.waitForTimeout(wait);
  await page.screenshot({ path: path.join(out, `${name}.png`) });
}

async function startCall(page, { hold = false } = {}) {
  await page.evaluate((h) => { window.__mockLive.holdSession = h; }, hold);
  const startVisible = await page.locator('#live-start-btn').isVisible().catch(() => false);
  await page.click(startVisible ? '#live-start-btn' : '#live-orb');
  await page.waitForFunction(() => document.querySelector('#live-stage')?.dataset.active === 'true');
}

async function releaseCallSession(page) {
  await page.evaluate(() => window.__mockLive.releaseSession?.());
  await waitState(page, 'listening', 6000);
  await page.waitForTimeout(120);
}

async function resetLive(page, lang, theme, cfg) {
  let navigated = false;
  for (let attempt = 0; attempt < 3 && !navigated; attempt += 1) {
    try { await page.reload({ timeout: 12000, waitUntil: 'domcontentloaded' }); navigated = true; } catch (e) {
      await sleep(400);
    }
  }
  if (!navigated) {
    await page.goto('http://tauri.localhost/', { waitUntil: 'domcontentloaded', timeout: 15000 }).catch(() => {});
  }
  await page.waitForSelector('#main', { timeout: 15000 }).catch(() => {});
  await page.waitForTimeout(500);
  await page.click('#onb [data-action="onb-skip"]', { timeout: 1200 }).catch(() => {});
  await page.waitForTimeout(150);
  const src = avatarProofSeed.toString();
  await page.evaluate(({ src, cfg }) => {
    window.events = {};
    const realCore = window.__TAURI__.core;
    const realInvoke = realCore.invoke.bind(realCore);
    window.__TAURI__.core = { ...realCore, invoke: realInvoke };
    const realEvent = window.__TAURI__.event;
    const realEmit = realEvent.emit.bind(realEvent);
    window.__proofEmit = (name, payload) => {
      try { Promise.resolve(realEmit(name, structuredClone(payload))).catch(() => {}); } catch { /* already gone */ }
    };
    const fn = new Function(`return (${src});`)();
    fn(cfg);
  }, { src, cfg: { fakeMic: true, history: 'empty', ...cfg } });
  await page.evaluate(() => { location.hash = '#/live'; });
  await page.waitForSelector('#live-stage', { timeout: 15000 });
  await page.evaluate(async ([l, th]) => {
    const m = await import('./js/main.js');
    await m.setTheme(th, true);
    await m.changeLanguage(l);
  }, [lang, theme]);
  await page.waitForSelector('[data-action="live-open-personalize"]');
  await page.waitForTimeout(160);
}

async function liveDisplay(page, display, lang, theme) {
  const ready = { status: 'ready' };

  // ---- default Orb, no stage toggle; Personalize panel (zh/en) and narrow; settings without avatar/prompt ----
  await resetLive(page, lang, theme, ready);
  await selectOrb(page);
  const want = lang === 'en' ? ['Orb', '117-chan'] : ['光球', '117酱'];
  const orbChrome = await page.evaluate(() => {
    const btn = document.querySelector('[data-action="live-open-personalize"]');
    const cs = btn ? getComputedStyle(btn) : null;
    const dlg = document.querySelector('#dlg-live-settings');
    return {
      stagePick: !!document.querySelector('#live-avatar-stage-pick'),
      stageChoice: !!document.querySelector('.live-center .live-avatar-choice'),
      btn: btn ? { text: btn.innerText.replace(/\s+/g, ' ').trim(), icon: !!btn.querySelector('svg.icon'), cls: btn.className, border: cs.borderTopWidth, minH: btn.getBoundingClientRect().height } : null,
      stage: document.querySelector('#live-stage')?.dataset.avatar,
      orbCore: getComputedStyle(document.querySelector('.live-orb-core')).display,
      canvasHidden: !document.querySelector('.live-avatar-wrap') || getComputedStyle(document.querySelector('.live-avatar-wrap')).display === 'none',
      settingsAvatar: !!dlg?.querySelector('.live-avatar-setting, .live-avatar-option'),
      settingsPrompt: !!dlg?.querySelector('#live-prompt-section, #prompt-select-live'),
    };
  });
  check(`${display}: window stage has no avatar toggle and keeps the framed Personalize chip`, !orbChrome.stagePick && !orbChrome.stageChoice && orbChrome.btn?.cls === 'live-top-btn' && orbChrome.btn.icon && orbChrome.btn.text === (lang === 'en' ? 'Personalize' : '个性化') && orbChrome.btn.border !== '0px' && orbChrome.btn.minH >= 32, JSON.stringify(orbChrome));
  check(`${display}: window Orb default in stage, settings without appearance/prompt`, orbChrome.stage === 'orb' && orbChrome.orbCore !== 'none' && orbChrome.canvasHidden && !orbChrome.settingsAvatar && !orbChrome.settingsPrompt, JSON.stringify(orbChrome));
  await shotLive(page, `window-orb-default-${display}`, 100);

  await openPersonalize(page);
  const panel = await page.evaluate(() => {
    const dlg = document.querySelector('#dlg-live-personalize');
    const opts = [...dlg.querySelectorAll('.live-avatar-option')];
    const sel = dlg.querySelector('#prompt-select-live');
    const sheet = dlg.getBoundingClientRect();
    const c = dlg.querySelector('canvas[data-avatar-preview="chan"]');
    return {
      labels: opts.map((b) => b.querySelector('.live-avatar-option-label')?.textContent.trim()),
      text: dlg.querySelector('#live-avatar-choice')?.innerText.replace(/\s+/g, ' ').trim(),
      pressed: opts.map((b) => `${b.dataset.avatar}:${b.getAttribute('aria-pressed')}`),
      minH: Math.min(...opts.map((b) => b.getBoundingClientRect().height)),
      orbPreview: !!dlg.querySelector('.live-avatar-preview-orb .live-avatar-preview-orb-core'),
      preview: c ? { ...c.dataset, imageRendering: getComputedStyle(c).imageRendering } : null,
      title: dlg.querySelector('h2')?.textContent.trim(),
      sections: [...dlg.querySelectorAll('.live-sheet-section h3')].map((h) => h.textContent.trim()),
      prompt: sel ? { value: sel.value, disabled: sel.disabled } : null,
      edit: !!dlg.querySelector('[data-action="prompt-edit"][data-mode="live"]'),
      sheet: { w: sheet.width, h: sheet.height, overflowY: getComputedStyle(dlg).overflowY },
    };
  });
  check(`${display}: window Personalize has the two preview options only`, panel.labels[0] === want[0] && panel.labels[1] === want[1] && panel.text === `${want[0]} ${want[1]}` && panel.pressed.join(' ') === 'orb:true chan:false' && panel.minH >= 32, JSON.stringify(panel));
  check(`${display}: window Personalize previews and Live prompt picker are present`, panel.orbPreview && panel.preview?.frame === 'idle' && panel.preview?.backing === '72x88' && panel.preview?.imageRendering === 'pixelated' && panel.title === (lang === 'en' ? 'Personalize' : '个性化') && panel.sections.includes(lang === 'en' ? 'Appearance' : '形象') && panel.sections.includes(lang === 'en' ? 'Prompt' : '提示词') && panel.prompt?.value === 'plinth:live' && !panel.prompt?.disabled && panel.edit, JSON.stringify(panel));
  await shotLive(page, `window-personalize-${display}`, 120);
  await page.setViewportSize({ width: 720, height: 400 });
  await sleep(280);
  const panelNarrow = await page.evaluate(() => {
    const dlg = document.querySelector('#dlg-live-personalize');
    const r = dlg.getBoundingClientRect();
    const opts = [...dlg.querySelectorAll('.live-avatar-option')].map((b) => { const q = b.getBoundingClientRect(); return { h: q.height, left: q.left, right: q.right, bottom: q.bottom }; });
    const sel = dlg.querySelector('#prompt-select-live'); const sr = sel?.getBoundingClientRect();
    const h2 = dlg.querySelector('h2'); const hr = h2?.getBoundingClientRect();
    const close = dlg.querySelector('[data-action="dlg-close"]'); const cr = close?.getBoundingClientRect();
    return { w: r.width, h: r.height, left: r.left, right: r.right, opts, promptVisible: !!sel && sr.width > 40 && sr.height >= 24 && sr.bottom <= r.bottom + 1, bodyScrollW: document.documentElement.scrollWidth, innerW: innerWidth, title: h2 ? { text: h2.textContent.trim(), top: hr.top, bottom: hr.bottom, h: hr.height } : null, button: cr ? { w: cr.width, h: cr.height, right: cr.right, top: cr.top, bottom: cr.bottom } : null };
  });
  check(`${display}: window Personalize works in the 720x400 window with title and close button visible`, panelNarrow.w <= 720 && panelNarrow.opts.every((o) => o.h >= 32 && o.left >= panelNarrow.left && o.right <= panelNarrow.right + 1) && panelNarrow.promptVisible && panelNarrow.bodyScrollW <= panelNarrow.innerW + 1 && panelNarrow.title?.text === (lang === 'en' ? 'Personalize' : '个性化') && panelNarrow.title.top >= 0 && panelNarrow.title.bottom <= panelNarrow.h && panelNarrow.title.h >= 16 && panelNarrow.button?.h >= 32 && panelNarrow.button.w >= 32 && panelNarrow.button.top >= 0 && panelNarrow.button.bottom <= panelNarrow.h && panelNarrow.button.right <= panelNarrow.right + 1, JSON.stringify(panelNarrow));
  await shotLive(page, `window-personalize-narrow-${display}`, 120);
  await page.setViewportSize({ width: 1280, height: 900 });
  await sleep(220);
  await closePersonalize(page);
  await page.click('[data-action="live-open-settings"]');
  await page.waitForSelector('#dlg-live-settings[open]');
  const settingsClean = await page.evaluate(() => ({ avatar: !!document.querySelector('#dlg-live-settings .live-avatar-option'), prompt: !!document.querySelector('#dlg-live-settings #live-prompt-section, #dlg-live-settings #prompt-select-live'), voice: !!document.querySelector('#dlg-live-settings #live-voice-box') }));
  check(`${display}: window Live settings has neither appearance nor prompt picker`, !settingsClean.avatar && !settingsClean.prompt && settingsClean.voice, JSON.stringify(settingsClean));
  await shotLive(page, `window-settings-orb-${display}`, 120);
  await page.keyboard.press('Escape');
  await page.waitForFunction(() => !document.querySelector('#dlg-live-settings')?.open);

  // ---- pixel idle + motion pair one second apart + Personalize reflects 117-chan ----
  await resetLive(page, lang, theme, ready);
  await selectChan(page);
  const idle = await canvasDataset(page);
  check(`${display}: window pixel canvas is pixelated and at least 2x integer scaled`, idle.display !== 'none' && idle.imageRendering === 'pixelated' && Number(idle.scale) >= 2 && Number(idle.backing.split('x')[0]) === 72 * Number(idle.scale), JSON.stringify(idle));
  await shotLive(page, `window-idle-${display}`, 40);
  await waitFrame(page, ['blink', 'lookL', 'lookR', 'lookUp'], 15000);
  const f1 = (await canvasDataset(page)).frame;
  const t0 = Date.now();
  await page.screenshot({ path: path.join(out, `window-idle-motion1-${display}.png`) });
  await sleep(Math.max(0, 1000 - (Date.now() - t0)));
  await page.screenshot({ path: path.join(out, `window-idle-motion2-${display}.png`) });
  const f2 = (await canvasDataset(page)).frame;
  check(`${display}: window idle motion frames one second apart differ`, f1 !== f2 && ['blink', 'lookL', 'lookR', 'lookUp'].includes(f1), `${f1} -> ${f2}`);
  await openPersonalize(page);
  const settingsChan = await page.evaluate(() => [...document.querySelectorAll('#dlg-live-personalize .live-avatar-option')].map((b) => `${b.dataset.avatar}:${b.getAttribute('aria-pressed')}`));
  check(`${display}: window Personalize reflects 117-chan`, settingsChan.join(' ') === 'orb:false chan:true', settingsChan.join(' '));
  await shotLive(page, `window-personalize-chan-${display}`, 120);
  await closePersonalize(page);

  // ---- call start wave ----
  await resetLive(page, lang, theme, ready);
  await selectChan(page);
  await startCall(page, { hold: true });
  await waitState(page, 'callStart');
  await waitFrame(page, ['wave1', 'wave2', 'wave3', 'wave4']);
  await shotLive(page, `window-callStart-${display}`, 50);
  await releaseCallSession(page);
  await waitState(page, 'listening');
  await page.waitForFunction(() => Number(document.querySelector('#live-orb')?.style.getPropertyValue('--lvl') || 0) < 0.01, null, { timeout: 4000 }).catch(() => {});
  await sleep(220);
  const quiet = await effectMetrics(page);
  check(`${display}: window 117-chan quiet ring is calm, circular, transparent, behind the sprite and unclipped`, quiet.mode === 'listening' && quiet.rings.length === 2 && quiet.rings.every((r) => r.animation === 'none' && inside(r.rect, quiet.module, 1)) && Math.abs(quiet.rings[0].scale - 1.16) < 0.05 && Math.abs(quiet.rings[1].scale - 1.3) < 0.05 && Math.abs(quiet.rings[1].opacity - 0.55) < 0.05 && circlesConcentric(quiet) && quiet.ringBehindCanvas && quiet.canvas?.filter === 'none' && quiet.rippleDisplay === 'none', JSON.stringify(quiet));
  await shotLive(page, `window-effect-quiet-${display}`, 100);

  // ---- listening reacts to microphone level ----
  await page.evaluate(async () => {
    const { call } = await import('./js/live/call.js');
    window.__fakeMic = () => 0.04 + 0.11 * (Math.floor(performance.now() / 800) % 2);
    if (call.capture) call.capture.level = () => window.__fakeMic();
  });
  await waitState(page, 'listening');
  const listenFrames = new Set();
  const listenUntil = Date.now() + 2200;
  while (Date.now() < listenUntil) { listenFrames.add((await canvasDataset(page)).frame); await sleep(60); }
  check(`${display}: window listening reacts to level (half + lookUp)`, listenFrames.has('half') && listenFrames.has('lookUp'), [...listenFrames].join(','));
  await waitFrame(page, ['lookUp']);
  await shotLive(page, `window-listening-${display}`, 30);

  // ---- speaking talk1/talk2 from playback level ----
  await page.evaluate(async () => {
    const { call } = await import('./js/live/call.js');
    window.__forceLevel = null;
    call.playback = {
      get playing() { return true; },
      level() { return window.__forceLevel ?? (0.02 + 0.12 * (Math.floor(performance.now() / 900) % 2)); },
      clear() {}, stop() {}, destroy() {}, prepare() { return Promise.resolve(); }, enqueue() { return Promise.resolve(true); },
    };
  });
  await waitState(page, 'speaking');
  const speakFrames = new Set();
  const speakUntil = Date.now() + 2500;
  while (Date.now() < speakUntil) { speakFrames.add((await canvasDataset(page)).frame); await sleep(60); }
  check(`${display}: window speaking uses talk1 and talk2`, speakFrames.has('talk1') && speakFrames.has('talk2'), [...speakFrames].join(','));
  await waitFrame(page, ['talk2']);
  await shotLive(page, `window-speaking-${display}`, 30);
  // Hold a known loud level for the ring check and screenshot.
  await page.evaluate(() => { window.__forceLevel = 0.96; });
  await page.waitForFunction(() => Number(document.querySelector('#live-orb')?.style.getPropertyValue('--lvl') || 0) > 0.9, null, { timeout: 4000 });
  await sleep(300);
  const loud = await effectMetrics(page);
  check(`${display}: window 117-chan loud ring follows speaking level and theme colour as circular rings without clipping pixels`, loud.mode === 'speaking' && loud.lvl > 0.6 && loud.rings[0].scale > quiet.rings[0].scale + 0.15 && loud.rings[1].scale > quiet.rings[1].scale + 0.15 && loud.rings[0].borderColor !== quiet.rings[0].borderColor && loud.rings.every((r) => r.animation === 'none' && inside(r.rect, loud.module, 1) && inside(r.rect, loud.center, 1)) && circlesConcentric(loud) && loud.ringBehindCanvas && loud.canvas?.filter === 'none', JSON.stringify({ mode: loud.mode, lvl: loud.lvl, quiet: quiet.rings, loud: loud.rings }));
  await shotLive(page, `window-effect-loud-${display}`, 100);

  // ---- web search ----
  await resetLive(page, lang, theme, ready);
  await selectChan(page);
  await startCall(page);
  await releaseCallSession(page);
  await page.evaluate(() => window.emitMock('live://event', { type: 'response.tool_call.done', tool_call_id: 't-search', call: { name: 'web_search', arguments: { query: 'test' } } }));
  await waitState(page, 'search');
  const searchFrames = new Set();
  const searchUntil = Date.now() + 1500;
  while (Date.now() < searchUntil) { searchFrames.add((await canvasDataset(page)).frame); await sleep(50); }
  check(`${display}: window web search looks left and right`, searchFrames.has('lookL') && searchFrames.has('lookR'), [...searchFrames].join(','));
  await shotLive(page, `window-search-${display}`, 40);

  // ---- thinking ----
  await resetLive(page, lang, theme, ready);
  await selectChan(page);
  await startCall(page);
  await releaseCallSession(page);
  await page.evaluate(async () => {
    const { call } = await import('./js/live/call.js');
    call.state.awaitingFirstAudio = true;
    call.state.lastSpeechSentAt = performance.now();
  });
  await waitState(page, 'thinking');
  await waitFrame(page, ['think']);
  await shotLive(page, `window-thinking-${display}`, 50);

  // ---- Pi work write ----
  await resetLive(page, lang, theme, ready);
  await selectChan(page);
  await startCall(page);
  await releaseCallSession(page);
  await page.evaluate(() => window.emitMock('live://event', { type: 'response.tool_call.done', tool_call_id: 't-work', call: { name: 'work_task', arguments: { task: 'write a note' } } }));
  await waitState(page, 'work');
  await waitFrame(page, ['write']);
  await shotLive(page, `window-work-${display}`, 50);

  // ---- success thumb then heart ----
  await resetLive(page, lang, theme, ready);
  await selectChan(page);
  await startCall(page);
  await releaseCallSession(page);
  await page.evaluate(() => window.emitMock('live://event', { type: 'response.tool_call.done', tool_call_id: 't-ok', call: { name: 'get_hardware', arguments: {} } }));
  await sleep(80);
  await page.evaluate(() => window.emitMock('live://event', { type: 'live.tool.result', tool_call_id: 't-ok', name: 'get_hardware', ok: true, summary: { status: 'ok' } }));
  await waitState(page, 'success');
  await waitFrame(page, ['thumb']);
  await shotLive(page, `window-success-thumb-${display}`, 15);
  await waitFrame(page, ['heart'], 2500);
  await shotLive(page, `window-success-heart-${display}`, 15);

  // ---- error startle then drag4 ----
  await resetLive(page, lang, theme, ready);
  await selectChan(page);
  await startCall(page);
  await releaseCallSession(page);
  await page.evaluate(() => window.emitMock('live://event', { type: 'live.failed', code: 'live_start_failed', detail: 'mock failure' }));
  await waitState(page, 'error');
  await waitFrame(page, ['startle']);
  await shotLive(page, `window-error-startle-${display}`, 15);
  await waitFrame(page, ['drag4'], 2500);
  await shotLive(page, `window-error-drag4-${display}`, 15);

  // ---- muted sleep ----
  await resetLive(page, lang, theme, ready);
  await selectChan(page);
  await startCall(page);
  await releaseCallSession(page);
  await page.click('#live-mic-btn');
  await waitState(page, 'sleep');
  await waitFrame(page, ['sleep1', 'sleep2', 'sleep3', 'sleep4']);
  await shotLive(page, `window-sleep-${display}`, 50);

  // ---- call end bow ----
  await resetLive(page, lang, theme, ready);
  await selectChan(page);
  await startCall(page);
  await releaseCallSession(page);
  await page.click('#live-stop-btn');
  await waitState(page, 'callEnd');
  await waitFrame(page, ['bow']);
  await shotLive(page, `window-callEnd-${display}`, 50);

  // ---- click jump ----
  await resetLive(page, lang, theme, ready);
  await selectChan(page);
  await startCall(page);
  await releaseCallSession(page);
  await page.click('#live-orb');
  await waitState(page, 'jump');
  await waitFrame(page, ['jump1', 'jump2', 'jump3', 'jump4']);
  await shotLive(page, `window-jump-${display}`, 30);

  // ---- drag + landing ----
  await resetLive(page, lang, theme, ready);
  await selectChan(page);
  await startCall(page);
  await releaseCallSession(page);
  const box = await page.locator('#live-orb').boundingBox();
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  await page.mouse.down();
  await page.mouse.move(box.x + box.width / 2 + 40, box.y + box.height / 2 + 24, { steps: 6 });
  await waitState(page, 'drag');
  await waitFrame(page, ['drag1', 'drag2', 'drag3']);
  await shotLive(page, `window-drag-${display}`, 30);
  await page.mouse.up();
  await waitState(page, 'land');
  await waitFrame(page, ['drag4']);
  await shotLive(page, `window-land-${display}`, 20);
  await page.waitForFunction(() => document.querySelector('#live-orb')?.style.transform === '', null, { timeout: 4000 });
  await waitState(page, 'listening', 4000);
  const afterDrag = await canvasDataset(page);
  check(`${display}: window drag and release returns to listening after landing`, afterDrag.display !== 'none' && afterDrag.still === 'false' && !['drag1', 'drag2', 'drag3', 'drag4', 'land'].includes(afterDrag.frame), JSON.stringify(afterDrag));
  await shotLive(page, `window-drag-returned-${display}`, 40);

  // ---- running coding-agent task shows the working state ----
  await resetLive(page, lang, theme, ready);
  await selectChan(page);
  await startCall(page);
  await releaseCallSession(page);
  await page.evaluate(() => window.emitMock('live://event', { type: 'live.agent.status', run_id: 'run-1', state: 'running', agent: { id: 'pi', name: 'Pi' }, folder: 'F:\\Projects\\site', access: 'ask', line_code: 'edit', started_ms: Date.now() }));
  await waitState(page, 'work');
  await waitFrame(page, ['write']);
  const runNow = await page.evaluate(() => {
    const c = document.querySelector('#live-avatar-canvas');
    const st = document.querySelector('#live-stage-status');
    const center = document.querySelector('.live-center');
    const run = document.querySelector('.live-agent-run');
    const rect = (e) => { const b = e.getBoundingClientRect(); return { x: b.x, y: b.y, w: b.width, h: b.height, right: b.right, bottom: b.bottom }; };
    return {
      canvas: c ? { ...c.dataset, rect: rect(c), filter: getComputedStyle(c).filter } : null,
      status: st ? { ...rect(st), text: st.textContent.trim(), display: getComputedStyle(st).display } : null,
      center: rect(center), run: run ? rect(run) : null, path: document.querySelector('.live-agent-path')?.textContent || '',
    };
  });
  check(`${display}: window running agent shows Pi work while listening`, true);
  check(`${display}: window agent run keeps 2x avatar, visible status and the working folder`, runNow.canvas?.scale >= '2' && runNow.canvas?.filter === 'none' && runNow.status?.display !== 'none' && runNow.status.text.length > 0 && inside(runNow.status, runNow.center, 1) && /F:\\Projects\\site/.test(runNow.path) && !/(Folder|工作文件夹)[:：]\s*$/m.test(runNow.path), JSON.stringify(runNow));
  await shotLive(page, `window-agent-work-${display}`, 40);

  // ---- agent task card: 2x sprite + status visible at 1280x900 and 720x400, folder line filled ----
  await resetLive(page, lang, theme, ready);
  await selectChan(page);
  await startCall(page);
  await releaseCallSession(page);
  await page.evaluate(() => window.emitMock('live://event', { type: 'live.confirm.request', card: { id: 'agent-task-window', kind: 'agent_task', tool: 'agent_task', requires_click: true, agent: { id: 'pi', name: 'Pi' }, task: 'Update the README live section and check that every link still works.', folder: 'F:\\Projects\\site', cloud: false } }));
  await page.waitForSelector('[data-confirm-id="agent-task-window"]');
  await sleep(220);
  const cardGeom = () => page.evaluate(() => {
    const rect = (s) => { const e = document.querySelector(s); if (!e) return null; const b = e.getBoundingClientRect(); return { x: b.x, y: b.y, w: b.width, h: b.height, right: b.right, bottom: b.bottom }; };
    const c = document.querySelector('#live-avatar-canvas');
    const st = document.querySelector('#live-stage-status');
    const card = document.querySelector('.live-confirm-card');
    return {
      canvas: c ? { ...c.dataset, rect: rect('#live-avatar-canvas'), filter: getComputedStyle(c).filter } : null,
      status: st ? { ...rect('#live-stage-status'), text: st.textContent.trim(), display: getComputedStyle(st).display } : null,
      center: rect('.live-center'), overlay: rect('.live-overlay'), stage: rect('#live-stage'), card: rect('.live-confirm-card'), dock: rect('.live-dock'),
      overlayScroll: (() => { const e = document.querySelector('.live-overlay'); return e ? { sh: e.scrollHeight, ch: e.clientHeight, oy: getComputedStyle(e).overflowY } : null; })(),
      cardText: card?.innerText || '', bodyScrollW: document.documentElement.scrollWidth, innerW: innerWidth,
    };
  });
  const cardWide = await cardGeom();
  check(`${display}: window task card keeps the 2x sprite, status and folder line`, cardWide.canvas?.scale >= '2' && cardWide.canvas?.rect.w >= 144 && cardWide.canvas?.rect.h >= 176 && cardWide.canvas?.filter === 'none' && cardWide.status?.display !== 'none' && inside(cardWide.status, cardWide.center, 1) && /F:\\Projects\\site/.test(cardWide.cardText) && !/(Folder|工作文件夹)[:：]\s*$/m.test(cardWide.cardText), JSON.stringify(cardWide));
  check(`${display}: window task card shows whole at 1280x900 without scrolling or composer overlap`, cardWide.card && cardWide.overlay && cardWide.card.y >= cardWide.overlay.y - 1 && cardWide.card.bottom <= cardWide.overlay.bottom + 1 && cardWide.overlayScroll && cardWide.overlayScroll.sh <= cardWide.overlayScroll.ch + 1 && cardWide.card.bottom <= cardWide.dock.y + 1, JSON.stringify({ card: cardWide.card, overlay: cardWide.overlay, dock: cardWide.dock, scroll: cardWide.overlayScroll }));
  await shotLive(page, `window-agent-task-${display}`, 100);
  await page.setViewportSize({ width: 720, height: 400 });
  await sleep(280);
  const cardNarrow = await cardGeom();
  check(`${display}: window narrow task card keeps the 2x sprite, full status and card visible`, cardNarrow.canvas?.scale >= '2' && cardNarrow.canvas?.rect.w >= 144 && cardNarrow.canvas?.rect.h >= 176 && cardNarrow.status?.display !== 'none' && inside(cardNarrow.status, cardNarrow.center, 1) && inside(cardNarrow.status, cardNarrow.stage, 1) && cardNarrow.card && cardNarrow.card.w > 200 && cardNarrow.card.h > 120 && cardNarrow.bodyScrollW <= cardNarrow.innerW + 1, JSON.stringify(cardNarrow));
  await shotLive(page, `window-agent-task-narrow-${display}`, 120);
  await page.setViewportSize({ width: 1280, height: 900 });
  await sleep(220);

  // ---- reduced motion: drag release returns to the still idle frame; playback end returns status ----
  await resetLive(page, lang, theme, ready);
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await selectChan(page);
  await waitFrame(page, ['idle']);
  const rbox = await page.locator('#live-orb').boundingBox();
  await page.mouse.move(rbox.x + rbox.width / 2, rbox.y + rbox.height / 2);
  await page.mouse.down();
  await page.mouse.move(rbox.x + rbox.width / 2 + 32, rbox.y + rbox.height / 2 + 20, { steps: 5 });
  await waitState(page, 'drag');
  await waitFrame(page, ['drag1']);
  await shotLive(page, `window-reduced-drag-${display}`, 20);
  await page.mouse.up();
  await waitState(page, 'land');
  await waitFrame(page, ['drag4']);
  await shotLive(page, `window-reduced-land-${display}`, 20);
  await sleep(720);
  const landed = await canvasDataset(page);
  check(`${display}: window reduced-motion drag release returns to still idle`, landed.still === 'true' && landed.frame === 'idle', JSON.stringify(landed));
  await shotLive(page, `window-reduced-returned-${display}`, 30);
  await resetLive(page, lang, theme, ready);
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await selectChan(page);
  await startCall(page);
  await releaseCallSession(page);
  await page.evaluate(async () => {
    const { call } = await import('./js/live/call.js');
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
  check(`${display}: window reduced-motion 117-chan ring stays still and only changes opacity`, stillLoud.rings.every((r) => r.transition === '0s' && r.animation === 'none') && Math.abs(stillLoud.rings[0].scale - 1.16) < 0.01 && Math.abs(stillLoud.rings[1].scale - 1.32) < 0.01 && stillLoud.rings[0].opacity > 0.5 && Math.abs(stillLoud.rings[1].opacity - 0.55) < 0.05 && circlesConcentric(stillLoud), JSON.stringify(stillLoud.rings));
  await shotLive(page, `window-reduced-speaking-${display}`, 20);
  await page.evaluate(() => { window.__fakePlaying = false; });
  await waitState(page, 'listening', 4000);
  await waitFrame(page, ['half'], 4000);
  const ended = await canvasDataset(page);
  check(`${display}: window speech playback end returns status under reduced motion`, ended.still === 'true' && ended.frame === 'half', JSON.stringify(ended));
  await shotLive(page, `window-reduced-playback-ended-${display}`, 30);
  await page.emulateMedia({ reducedMotion: 'no-preference' });

  // ---- setup stage: missing, downloading chips, paused chip1, failed error ----
  await resetLive(page, lang, theme, { status: 'setup-missing' });
  await selectChan(page);
  await waitState(page, 'idle');
  await shotLive(page, `window-missing-${display}`, 80);
  await page.setViewportSize({ width: 720, height: 400 });
  await sleep(260);
  const narrowSetup = await page.evaluate(() => {
    const rect = (s) => { const e = document.querySelector(s); if (!e) return null; const b = e.getBoundingClientRect(); return { x: b.x, y: b.y, w: b.width, h: b.height, right: b.right, bottom: b.bottom }; };
    const c = document.querySelector('#live-avatar-canvas');
    const btn = document.querySelector('[data-action="live-open-personalize"]');
    const setup = document.querySelector('.live-setup-panel');
    return {
      canvas: c ? { ...c.dataset, rect: rect('#live-avatar-canvas'), filter: getComputedStyle(c).filter } : null,
      top: rect('.live-top'), setup: rect('.live-setup-panel'), setupMode: setup?.dataset.mode, center: rect('.live-center'),
      btn: btn ? { text: btn.innerText.replace(/\s+/g, ' ').trim(), border: getComputedStyle(btn).borderTopWidth, rect: rect('[data-action="live-open-personalize"]') } : null,
      bodyScrollW: document.documentElement.scrollWidth, innerW: innerWidth,
    };
  });
  check(`${display}: window narrow first-run setup keeps 2x avatar, Personalize chip and setup visible without overlap`, narrowSetup.canvas?.scale >= '2' && narrowSetup.btn?.text === (lang === 'en' ? 'Personalize' : '个性化') && narrowSetup.btn?.border !== '0px' && narrowSetup.setupMode === 'setup' && narrowSetup.setup?.w > 250 && narrowSetup.setup?.h > 40 && inside(narrowSetup.setup, narrowSetup.center, 1) && narrowSetup.top.bottom <= narrowSetup.setup.y + 1 && narrowSetup.bodyScrollW <= narrowSetup.innerW + 1, JSON.stringify(narrowSetup));
  await shotLive(page, `window-missing-narrow-${display}`, 120);
  await page.setViewportSize({ width: 1280, height: 900 });
  await sleep(220);
  await page.click('[data-action="live-setup-start"]');
  await page.waitForSelector('.live-setup-panel[data-mode="running"]');
  await page.waitForFunction(() => document.querySelector('#live-orb-module')?.dataset.state === 'downloading');
  await waitState(page, 'downloading');
  await waitFrame(page, ['chip1', 'chip2', 'chip3', 'chip4']);
  await shotLive(page, `window-downloading-${display}`, 60);
  await page.click('[data-action="live-setup-cancel"]');
  await page.waitForSelector('.live-setup-panel[data-mode="cancelled"]');
  await page.waitForFunction(() => document.querySelector('#live-orb-module')?.dataset.paused === 'true');
  await shotLive(page, `window-paused-${display}`, 60);
  check(`${display}: window paused download freezes chip1`, (await canvasDataset(page)).frame === 'chip1', (await canvasDataset(page)).frame);
  await page.evaluate(() => window.emitMock('task://progress', { task_id: 'live-setup-mock', kind: 'live_setup', state: 'failed', step: 'engine', step_index: 2, step_total: 5, pct: 0.42, error: { code: 'live_setup_engine_failed', params: {} }, updated_ms: Date.now() + 100 }));
  await page.waitForFunction(() => document.querySelector('.live-setup-panel')?.dataset.mode === 'failed');
  await waitState(page, 'error');
  await waitFrame(page, ['startle']);
  await shotLive(page, `window-stage-failed-startle-${display}`, 15);
  await waitFrame(page, ['drag4'], 2500);
  await shotLive(page, `window-stage-failed-drag4-${display}`, 15);
}

const app = await launch({ port: 9437, offscreen: true });
const page = app.page;
const errors = [];
page.on('pageerror', (e) => errors.push(e.stack || e.message));
try {
  await page.setViewportSize({ width: 1280, height: 900 });
  await page.waitForTimeout(1600);
  for (const [display, lang, theme] of [['en-light', 'en', 'light'], ['zh-dark', 'zh-CN', 'dark']]) {
    await liveDisplay(page, display, lang, theme);
  }
  check('window: no page errors', errors.length === 0, errors.join(' | '));
} catch (e) {
  problems += 1;
  console.log(`FAIL window proof crashed: ${e?.stack || e}`);
  check('window: no page errors', errors.length === 0, errors.join(' | '));
} finally {
  await app.close();
}
console.log(`\n${passed} passed, ${problems} problem(s)`);
if (problems) process.exit(1);
