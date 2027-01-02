// 117-chan pixel floor proof: the approved platform + stepped outward/inward ripple, speaking quiet,
// speaking loud (big mouth, bob, second ripple) and listening (reverse ripple, blink) at 1280x900,
// 1000x620 and 720x400 in zh dark and light, plus the desktop pet window in both themes. Renders the
// real ui/ in headless Edge through ui-in-edge (no app process, no model, no real data root) and
// checks that neither she nor the ripple overlaps any text.
//   cd crates/plinth-desktop
//   PLINTH_PLAYWRIGHT_FROM=<file next to node_modules with playwright-core> node tools/proof-live-floor.mjs
import { mkdirSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { openUi } from './ui-in-edge.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const out = process.argv[2] || path.join(here, '..', 'screenshots', 'live-floor');
mkdirSync(out, { recursive: true });

const SIZES = [
  ['1280x900', 1280, 900],
  ['1000x620', 1000, 620],
  ['720x400', 720, 400],
];
const DISPLAYS = [
  ['zh-dark', 'zh-CN', 'dark'],
  ['zh-light', 'zh-CN', 'light'],
];

const LIVE_STATUS = {
  engine: {
    component: {
      installed: true, supported: true, state: 'installed', pinned_version: 'o5.5', version: 'o5.5',
      exe: 'plinth_live.exe', dir: 'C:/Plinth/live', source: 'none', platform: 'windows-x64',
      download_bytes: 0, asset: null,
    },
    running: false, port: 0, pid: 0, params: null, model: '',
  },
  model: { installed: true, source: 'none', dir: 'C:/Plinth/models', missing: [] },
  voices: {
    selected: 'default', default: 'default', repo: 'SC117/Plinth-Live-Voices',
    items: [{ id: 'default', builtin: true, installed: true, bytes: 0 }],
  },
  session: null,
  defaults: {
    mode: 'full_gpu', full_gpu: true, n_cpu_moe: 0, no_mmap: false, ngl: 99, threads: 8,
    context: 32768, max_spoken_tokens: 24, threshold_gib: 27.5, vram_free_gb: 24,
    gpu: { index: 0, name: 'GPU', uuid: null, free_gib: 24 }, notes: [],
  },
  model_tiers: [],
  confirm_generation: 0,
  downloads: [],
  setup: {
    needed: false, ready: true, engine: { needed: false }, model: { needed: false },
    pi: { needed: false }, voice: { needed: false }, total_bytes: 0, task: null,
  },
  privacy: { loopback_only: true, audio_saved: false, frames_saved: false, logs_media: false },
};

const seed = (status) => {
  window.__LIVE_STATUS = status;
  window.__PET_SNAPSHOT = null;
  const orig = window.__TAURI__.core.invoke;
  window.__TAURI__.core.invoke = async (cmd, args) => {
    if (cmd === 'live_status') return structuredClone(window.__LIVE_STATUS);
    if (cmd === 'live_history_list') return [];
    if (cmd === 'live_agents') return { agents: [], pending: [], folder: null, access: 'ask' };
    if (cmd === 'pet_status') {
      return { avatar: 'chan', avatar_set: true, size: 'medium', visible: true, lang: 'zh-CN', snapshot: window.__PET_SNAPSHOT };
    }
    if (cmd === 'pet_ready' || cmd === 'pet_publish' || cmd === 'pet_set_avatar' || cmd === 'pet_set_visible' || cmd === 'pet_set_size') return { ok: true };
    return orig(cmd, args);
  };
};

const results = [];
const check = (name, ok, detail = '') => {
  results.push({ name, ok });
  console.log(`${ok ? 'ok  ' : 'FAIL'} ${name}${detail ? `  -- ${detail}` : ''}`);
};
const inside = (inner, outer, slop = 1) => !!inner && !!outer
  && inner.left >= outer.left - slop && inner.right <= outer.right + slop
  && inner.top >= outer.top - slop && inner.bottom <= outer.bottom + slop;
const intersects = (a, b, slop = 0.5) => !!a && !!b && a.w > 0 && a.h > 0 && b.w > 0 && b.h > 0
  && a.left < b.right - slop && a.right > b.left + slop && a.top < b.bottom - slop && a.bottom > b.top + slop;

async function openPage(lang, theme, viewport) {
  const ui = await openUi({ viewport, hash: '#/live', seed, seedArg: LIVE_STATUS });
  await ui.page.waitForSelector('.live-room');
  await ui.lang(lang);
  await ui.page.waitForSelector('.live-room');
  await ui.theme(theme);
  await ui.page.waitForTimeout(250);
  return ui;
}

async function prepareLive(en) {
  const { page } = en;
  await page.evaluate(() => localStorage.setItem('plinth.live.avatar', 'chan'));
  await en.ui.lang('zh-CN');
  await en.ui.theme(en.theme);
  await page.waitForSelector('.live-room[data-avatar="chan"]');
  await page.evaluate(async () => {
    window.__fakePlaying = true;
    window.__fakePlaybackLevel = 0.04;
    window.__fakeMicLevel = 0;
    const { call } = await import('/js/live/call.js');
    call.playback = {
      get playing() { return window.__fakePlaying; },
      level() { return window.__fakePlaybackLevel; },
      clear() {}, stop() {}, destroy() {},
      prepare() { return Promise.resolve(); },
      enqueue() { return Promise.resolve(true); },
    };
    call.capture = {
      active: true, videoStream: null, videoMode: 'none', requestedDeviceId: null, micReady: true, micFallback: false, micError: null,
      level() { return window.__fakeMicLevel; },
      switchMic() { return Promise.resolve({ ok: false, cancelled: true }); },
      stop() {}, setVideo() { return Promise.resolve(); },
    };
    const emit = (ev) => window.events['live://event'](ev);
    emit({ type: 'live.started', input_mode: 'omni', port: 19095, pid: 4242, model: 'm' });
    emit({ type: 'session.created' });
    emit({
      type: 'response.spoken.delta',
      steps: [{ kind: 'text', text: '这是正在说话时的长字幕，用来确认像素地板波纹、字幕与控件互不遮挡。The quick brown fox jumps over the lazy dog and keeps going across lines. 后面继续补充一些内容。' }],
    });
    emit({ type: 'response.tool_call.begin', tool_call_id: 't-web' });
    emit({ type: 'response.tool_call.done', tool_call_id: 't-web', call: { name: 'web_search' } });
    emit({ type: 'live.tool.result', tool_call_id: 't-web', name: 'web_search', ok: false, summary: { error: { message: 'network down' } } });
  });
  // Let the error transient finish and the floor start settled before sampling states.
  await page.waitForTimeout(2200);
}

async function setState(page, state) {
  await page.evaluate((s) => {
    if (s === 'speaking-quiet') {
      window.__fakePlaying = true; window.__fakePlaybackLevel = 0.04; window.__fakeMicLevel = 0;
    } else if (s === 'speaking-loud') {
      window.__fakePlaying = true; window.__fakePlaybackLevel = 0.30; window.__fakeMicLevel = 0;
    } else if (s === 'listening') {
      window.__fakePlaying = false; window.__fakePlaybackLevel = 0; window.__fakeMicLevel = 0.13;
    } else {
      window.__fakePlaying = false; window.__fakePlaybackLevel = 0; window.__fakeMicLevel = 0;
      window.events['live://event']({ type: 'live.stopped' });
    }
  }, state);
  await page.waitForTimeout(state === 'listening' ? 650 : 550);
}

async function geometry(page) {
  return page.evaluate(() => {
    const q = (s) => document.querySelector(s);
    const rect = (el) => { if (!el) return null; const r = el.getBoundingClientRect(); return { x: r.x, y: r.y, top: r.top, bottom: r.bottom, left: r.left, right: r.right, w: r.width, h: r.height }; };
    const visible = (el) => { if (!el) return false; const cs = getComputedStyle(el); const r = el.getBoundingClientRect(); return cs.display !== 'none' && cs.visibility !== 'hidden' && r.width > 0 && r.height > 0; };
    const stage = q('#live-stage');
    const canvas = q('#live-avatar-canvas');
    const module = q('#live-orb-module');
    const center = q('.live-center');
    const caption = q('#live-subtitle');
    const status = q('#live-stage-status');
    const sub = q('#live-stage-sub');
    const top = q('.live-top');
    const strip = q('#live-tool-strip');
    const chips = [...document.querySelectorAll('.live-tool-chip')].map((el) => rect(el));
    const dock = q('.live-dock');
    const typeInput = q('#live-type-input');
    const ringEls = [...document.querySelectorAll('#live-orb .live-orb-ring')];
    let platformPixel = null;
    let painted = 0;
    if (canvas && canvas.width > 0) {
      try {
        const ctx = canvas.getContext('2d');
        const scale = Number(canvas.dataset.scale) || 1;
        const data = ctx.getImageData(0, 0, canvas.width, canvas.height).data;
        for (let i = 0; i < data.length; i += 4) if (data[i + 3] > 0) painted += 1;
        const px = Math.floor((15 - -10) * scale + scale / 2);
        const py = Math.floor(86 * scale + scale / 2);
        const i = (py * canvas.width + px) * 4;
        platformPixel = [data[i], data[i + 1], data[i + 2], data[i + 3]];
      } catch { /* tainted canvas */ }
    }
    return {
      avatar: stage?.dataset.avatar || '',
      stage: rect(stage), center: rect(center), module: rect(module), canvas: rect(canvas),
      canvasData: canvas ? { ...canvas.dataset } : null,
      ringHidden: ringEls.length > 0 && ringEls.every((el) => getComputedStyle(el).display === 'none' || !visible(el)),
      status: rect(status), sub: rect(sub), top: rect(top), caption: rect(caption), strip: rect(strip), chips, dock: rect(dock), typeInput: rect(typeInput),
      painted, platformPixel,
      scrollers: [...document.querySelectorAll('#live-stage, #live-stage *')]
        .filter((el) => visible(el) && /(auto|scroll)/.test(getComputedStyle(el).overflowY) && el.scrollHeight > el.clientHeight + 1)
        .map((el) => `${el.tagName.toLowerCase()}${el.id ? '#' + el.id : ''} ${el.clientHeight}/${el.scrollHeight}`),
      centerOverflow: q('.live-center') ? getComputedStyle(q('.live-center')).overflowY : '',
    };
  });
}

function floorIssues(g, state) {
  const issues = [];
  const textRects = [['top', g.top], ['status', g.status], ['sub', g.sub], ['caption', g.caption], ['strip', g.strip], ['dock', g.dock], ...g.chips.map((c, i) => [`chip${i}`, c])];
  if (g.avatar !== 'chan') issues.push(`avatar ${g.avatar}`);
  if (!g.canvas) issues.push('no canvas'); else {
    if (!inside(g.canvas, g.module)) issues.push('canvas outside module');
    if (!inside(g.module, g.center)) issues.push('module outside centre');
    if (!inside(g.module, g.stage)) issues.push('module outside stage');
    for (const [name, box] of textRects) if (intersects(g.canvas, box)) issues.push(`canvas/ripple overlaps ${name}`);
    // The 72x88 sprite cell itself must also clear every text box.
    const scale = Number(g.canvasData?.scale) || 1;
    const cell = { left: g.canvas.left + 10 * scale, top: g.canvas.top + (Number(g.canvasData?.dy) || 0) * scale, right: g.canvas.left + 82 * scale, bottom: g.canvas.top + (88 + (Number(g.canvasData?.dy) || 0)) * scale, w: 72 * scale, h: 88 * scale };
    for (const [name, box] of textRects) if (intersects(cell, box)) issues.push(`117 overlaps ${name}`);
  }
  if (!g.ringHidden) issues.push('CSS ring layer visible');
  if (!(g.painted > 500)) issues.push(`canvas painted pixels ${g.painted}`);
  if (g.platformPixel && !(g.platformPixel[2] > g.platformPixel[0] && g.platformPixel[3] > 0)) issues.push(`platform pixel ${JSON.stringify(g.platformPixel)}`);
  const d = g.canvasData || {};
  if (state === 'speaking-quiet') {
    if (d.frame !== 'talk1') issues.push(`quiet mouth ${d.frame}`);
    if (String(d.ripple).includes(',')) issues.push(`quiet has a second ripple ${d.ripple}`);
  }
  if (state === 'speaking-loud') {
    if (d.frame !== 'talk2') issues.push(`loud mouth ${d.frame}`);
    if (d.dy !== '-1') issues.push(`loud bob ${d.dy}`);
    if (!String(d.ripple).includes(',')) issues.push(`loud missing second ripple ${d.ripple}`);
  }
  if (state === 'listening') {
    if (!['idle', 'blink'].includes(d.frame)) issues.push(`listening frame ${d.frame}`);
    if (d.dy !== '0' || d.sway !== '0') issues.push(`listening moves ${d.dy}/${d.sway}`);
    if (!String(d.ripple).length || !(Number(d.rippleStrength) > 0)) issues.push(`listening ripple ${d.ripple} strength ${d.rippleStrength}`);
  }
  if (state === 'idle') {
    if (d.frame !== 'idle' || String(d.ripple).length || d.sway !== '0') issues.push(`idle not still ${JSON.stringify(d)}`);
  }
  return issues;
}

async function runLive() {
  for (const [label, lang, theme] of DISPLAYS) {
    const ui = await openPage(lang, theme, { width: 1280, height: 900 });
    const en = { ui, page: ui.page, theme };
    try {
      await prepareLive(en);
      for (const state of ['speaking-quiet', 'speaking-loud', 'listening']) {
        await setState(en.page, state);
        for (const [size, width, height] of SIZES) {
          await en.page.setViewportSize({ width, height });
          await en.page.waitForTimeout(380);
          const g = await geometry(en.page);
          const tag = `${state} ${label} ${size}`;
          check(`${tag}: 117 floor sprite/ripple stays whole, clear of all text, with no scrollbar`,
            g.scrollers.length === 0 && g.centerOverflow === 'hidden'
            && floorIssues(g, state).length === 0,
            floorIssues(g, state).join('; ') || JSON.stringify({ canvas: g.canvas, module: g.module, center: g.center, scrollers: g.scrollers }));
          const shot = path.join(out, `live-floor-${state}-${label}-${size}.png`);
          await en.page.screenshot({ path: shot });
          console.log(`     screenshot ${shot}`);
        }
      }
      // Idle: platform only, no running animation (the canvas stays byte-identical after a quiet wait).
      await setState(en.page, 'idle');
      await en.page.setViewportSize({ width: 1000, height: 620 });
      await en.page.waitForTimeout(500);
      const idle1 = await en.page.evaluate(() => {
        const c = document.querySelector('#live-avatar-canvas');
        return { data: { ...c.dataset }, png: c.toDataURL() };
      });
      await en.page.waitForTimeout(500);
      const idle2 = await en.page.evaluate(() => {
        const c = document.querySelector('#live-avatar-canvas');
        return { data: { ...c.dataset }, png: c.toDataURL() };
      });
      const gIdle = await geometry(en.page);
      check(`idle ${label}: platform only, sprite still, no running animation`,
        floorIssues(gIdle, 'idle').length === 0 && idle1.data.frame === 'idle'
        && idle1.data.ripple === '' && idle1.png === idle2.png,
        floorIssues(gIdle, 'idle').join('; ') || JSON.stringify({ data: idle1.data, same: idle1.png === idle2.png }));
    } finally {
      ui.done();
      await ui.browser.close();
    }
  }
}

async function runPet() {
  for (const [label, lang, theme] of DISPLAYS) {
    const ui = await openUi({ viewport: { width: 264, height: 264 }, hash: '#/live', seed, seedArg: LIVE_STATUS });
    const { page } = ui;
    try {
      await page.waitForSelector('#main:not([aria-busy])');
      const baseSnap = (state) => ({
        ts: Date.now(),
        orbMode: state === 'speaking-quiet' || state === 'speaking-loud' ? 'speaking' : state === 'listening' ? 'hearing' : 'idle',
        setupMode: '', setupState: '', paused: false, downloading: false, toolName: '',
        level: state === 'speaking-quiet' ? 0.2 : state === 'speaking-loud' ? 0.9 : state === 'listening' ? 0.6 : 0,
        active: state !== 'idle', callOpen: state !== 'idle',
        speaking: state === 'speaking-quiet' || state === 'speaking-loud',
        muted: false, error: false, tools: [], agentRun: null, reducedMotion: false,
        theme, lang, avatar: 'chan',
      });
      await page.addInitScript((snap) => { window.__PET_SNAPSHOT = snap; }, baseSnap('speaking-loud'));
      await page.goto('https://plinth.test/pet.html');
      await page.waitForSelector('#pet-root[data-mode]');
      await page.waitForFunction(() => !!document.querySelector('#pet-canvas')?.dataset.frame);
      await page.evaluate((bg) => { document.body.style.background = bg; }, theme === 'light' ? '#f4efe6' : '#141820');
      for (const state of ['speaking-quiet', 'speaking-loud', 'listening', 'idle']) {
        await page.evaluate((snap) => { window.events['pet://state']?.(snap); }, baseSnap(state));
        await page.waitForTimeout(state === 'idle' ? 1250 : state === 'listening' ? 650 : 450);
        const info = await page.evaluate(() => {
          const root = document.querySelector('#pet-root');
          const canvas = document.querySelector('#pet-canvas');
          const r = canvas.getBoundingClientRect();
          const rings = [...document.querySelectorAll('#pet-orb .pet-orb-ring')];
          let platformPixel = null;
          let painted = 0;
          try {
            const ctx = canvas.getContext('2d');
            const scale = Number(canvas.dataset.scale) || 1;
            const data = ctx.getImageData(0, 0, canvas.width, canvas.height).data;
            for (let i = 0; i < data.length; i += 4) if (data[i + 3] > 0) painted += 1;
            const px = Math.floor(25 * scale + scale / 2);
            const py = Math.floor(86 * scale + scale / 2);
            const i = (py * canvas.width + px) * 4;
            platformPixel = [data[i], data[i + 1], data[i + 2], data[i + 3]];
          } catch { /* tainted */ }
          return {
            avatar: root?.dataset.avatar, mode: root?.dataset.mode, data: { ...canvas.dataset },
            canvas: { left: r.left, top: r.top, right: r.right, bottom: r.bottom, w: r.width, h: r.height },
            win: { w: innerWidth, h: innerHeight },
            ringHidden: rings.length > 0 && rings.every((el) => getComputedStyle(el).display === 'none'),
            painted, platformPixel,
            errors: 0,
          };
        });
        const insideWin = info.canvas.left >= -1 && info.canvas.top >= -1 && info.canvas.right <= info.win.w + 1 && info.canvas.bottom <= info.win.h + 1;
        let ok = info.avatar === 'chan' && info.ringHidden && insideWin && info.painted > 500 && info.platformPixel && info.platformPixel[3] > 0;
        if (state === 'speaking-quiet') ok = ok && info.data.frame === 'talk1' && !String(info.data.ripple).includes(',');
        if (state === 'speaking-loud') ok = ok && info.data.frame === 'talk2' && info.data.dy === '-1' && String(info.data.ripple).includes(',');
        if (state === 'listening') ok = ok && ['idle', 'blink'].includes(info.data.frame) && String(info.data.ripple).length > 0 && Number(info.data.rippleStrength) > 0;
        if (state === 'idle') ok = ok && info.data.frame === 'idle' && info.data.ripple === '';
        check(`pet ${state} ${label}: 117 floor renders inside the pet window with no CSS ring`, ok, JSON.stringify(info));
        if (state !== 'idle') {
          const shot = path.join(out, `pet-floor-${state}-${label}.png`);
          await page.screenshot({ path: shot });
          console.log(`     screenshot ${shot}`);
        }
      }
      ui.done();
    } finally {
      await ui.browser.close();
    }
  }
}

/* Phase 1: Live page; phase 2: pet window. */
await runLive();
await runPet();

const failed = results.filter((r) => !r.ok);
console.log(`\n${results.length - failed.length}/${results.length} checks passed; screenshots in ${out}`);
process.exit(failed.length ? 1 : 0);
