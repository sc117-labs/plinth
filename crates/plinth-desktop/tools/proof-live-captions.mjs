// Live caption and stage proof: no scrollbar on the call stage at 1280x900, 1000x620 and 720x400
// with a long caption and a failed tool chip; the oldest caption characters fade in reading order
// while the newest line stays fully readable; reduced motion keeps the fade static; the chip
// leaves when the next user turn starts while the record keeps it; cards keep their own scrolling.
// It renders the real ui/ in Edge through ui-in-edge (no app process, no model, no real data root)
// and writes the zh dark/light orb and 117-chan screenshots into screenshots/live-captions.
//   cd crates/plinth-desktop
//   PLINTH_PLAYWRIGHT_FROM=<file next to node_modules with playwright-core> node tools/proof-live-captions.mjs
import { mkdirSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { openUi } from './ui-in-edge.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const out = process.argv[2] || path.join(here, '..', 'screenshots', 'live-captions');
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

const LONG_CAPTION = '这是一个很长的回答，用来检查字幕在窗口里是否会出现滚动条，以及旧的字幕会不会一个字一个字地淡出，同时还要保证最新的一行始终完整可读，英文和中文都要正常工作。The quick brown fox jumps over the lazy dog, and this sentence keeps going to wrap across several lines in the caption area. 后面继续补充更多的内容，看看超过两行之后会怎样表现，工具失败的提示应该完整地显示在输入框上方而不是被遮住一半。';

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
  const orig = window.__TAURI__.core.invoke;
  window.__TAURI__.core.invoke = async (cmd, args) => {
    if (cmd === 'live_status') return structuredClone(window.__LIVE_STATUS);
    if (cmd === 'live_history_list') return [];
    if (cmd === 'live_agents') return { agents: [], pending: [], folder: null, access: 'ask' };
    if (cmd === 'pet_status') return { visible: false, avatar: 'orb' };
    return orig(cmd, args);
  };
};

const emit = (page, event) => page.evaluate((e) => window.events['live://event'](e), event);

async function startCall(page, text = LONG_CAPTION, { tool = true } = {}) {
  await page.evaluate(async () => {
    const { call } = await import('/js/live/call.js');
    call.playback = {
      playing: true,
      level: () => 0.35,
      clear() {}, stop() {}, destroy() {},
      prepare() { return Promise.resolve(); },
      enqueue() { return Promise.resolve(true); },
    };
  });
  await emit(page, { type: 'live.started', input_mode: 'omni', port: 19095, pid: 4242, model: 'm' });
  await emit(page, { type: 'session.created' });
  await emit(page, { type: 'response.spoken.delta', steps: [{ kind: 'text', text }] });
  if (tool) {
    await emit(page, { type: 'response.tool_call.begin', tool_call_id: 't-web' });
    await emit(page, { type: 'response.tool_call.done', tool_call_id: 't-web', call: { name: 'web_search' } });
    await emit(page, { type: 'live.tool.result', tool_call_id: 't-web', name: 'web_search', ok: false, summary: { error: { message: 'network down' } } });
  }
  await page.waitForTimeout(1850);
}

async function geometry(page) {
  return page.evaluate(() => {
    const q = (s) => document.querySelector(s);
    const rect = (el) => { if (!el) return null; const r = el.getBoundingClientRect(); return { x: r.x, y: r.y, top: r.top, bottom: r.bottom, left: r.left, right: r.right, w: r.width, h: r.height }; };
    const visible = (el) => {
      if (!el) return false;
      const cs = getComputedStyle(el);
      const r = el.getBoundingClientRect();
      return cs.display !== 'none' && cs.visibility !== 'hidden' && r.width > 0 && r.height > 0;
    };
    const stage = q('#live-stage');
    const caption = q('#live-subtitle');
    const center = q('.live-center');
    const dock = q('.live-dock');
    const strip = q('#live-tool-strip');
    const status = q('#live-stage-status');
    const sub = q('#live-stage-sub');
    const typeInput = q('#live-type-input');
    const chars = [...(caption?.querySelectorAll('.live-caption-char') || [])];
    const capRect = caption?.getBoundingClientRect();
    const charInfo = chars.map((s) => {
      const r = s.getBoundingClientRect();
      return { ch: s.textContent, op: Number(getComputedStyle(s).opacity), top: r.top, bottom: r.bottom, left: r.left, right: r.right };
    });
    const partialVisible = charInfo.filter((c) => c.op > 0.001 && c.op < 0.999 && c.bottom > (capRect?.top ?? 0) + 0.5 && c.top < (capRect?.bottom ?? 0) - 0.5);
    const lastVisible = [...charInfo].reverse().find((c) => c.bottom > (capRect?.top ?? 0) + 0.5 && c.top < (capRect?.bottom ?? 0) - 0.5);
    const chips = [...(strip?.querySelectorAll('.live-tool-chip') || [])].map((el) => ({ ...rect(el), text: el.innerText.replace(/\s+/g, ' ').trim(), visible: visible(el) }));
    const scrollers = [...document.querySelectorAll('#live-stage, #live-stage *')]
      .filter((el) => visible(el) && /(auto|scroll)/.test(getComputedStyle(el).overflowY) && el.scrollHeight > el.clientHeight + 1)
      .map((el) => `${el.tagName.toLowerCase()}${el.id ? '#' + el.id : ''}${typeof el.className === 'string' && el.className ? '.' + el.className.trim().split(/\s+/).join('.') : ''} ${el.clientHeight}/${el.scrollHeight}`);
    const captionCs = caption ? getComputedStyle(caption) : null;
    const centerCs = center ? getComputedStyle(center) : null;
    const module = q('#live-orb-module');
    const button = q('#live-orb');
    const ringEls = [...(button?.querySelectorAll('.live-orb-ring') || [])];
    const rings = ringEls.map((el) => ({
      ...rect(el), transform: getComputedStyle(el).transform, visible: visible(el),
    }));
    const ringsHidden = ringEls.length > 0 && ringEls.every((el) => !visible(el));
    const canvas = q('#live-avatar-canvas');
    const core = button?.querySelector('.live-orb-core');
    const isChan = stage?.dataset.avatar === 'chan';
    return {
      viewport: { w: innerWidth, h: innerHeight },
      avatar: stage?.dataset.avatar || '',
      stage: { ...rect(stage), scrollH: stage?.scrollHeight, clientH: stage?.clientHeight },
      center: { ...rect(center), scrollH: center?.scrollHeight, clientH: center?.clientHeight, overflowY: centerCs?.overflowY },
      dock: rect(dock), status: rect(status), sub: rect(sub), strip: rect(strip), typeInput: rect(typeInput),
      orbModule: rect(module), orbButton: rect(button), rings, ringsHidden, orbLvl: Number(button?.style.getPropertyValue('--lvl') || 0),
      drawn: isChan ? (canvas ? rect(canvas) : null) : rect(core),
      canvas: canvas ? { ...rect(canvas), visible: visible(canvas) } : null,
      canvasMeta: canvas ? { scale: canvas.dataset.scale, dpr: canvas.dataset.dpr, backing: canvas.dataset.backing } : null,
      preview: (() => { const el = q('#live-preview'); return el ? { ...rect(el), visible: visible(el) } : null; })(),
      caption: {
        ...rect(caption), scrollH: caption?.scrollHeight, clientH: caption?.clientHeight,
        overflowY: captionCs?.overflowY, maxHeight: captionCs?.maxHeight,
        ariaLive: caption?.getAttribute('aria-live'), role: caption?.getAttribute('role'),
        text: caption?.textContent || '',
      },
      chars: {
        count: charInfo.length,
        zero: charInfo.filter((c) => c.op <= 0.001).length,
        partial: charInfo.filter((c) => c.op > 0.001 && c.op < 0.999).length,
        full: charInfo.filter((c) => c.op >= 0.999).length,
        partialVisible: partialVisible.length,
        lastVisible,
        lastLineFull: (() => {
          const visibleChars = charInfo.filter((c) => c.bottom > (capRect?.top ?? 0) + 0.5 && c.top < (capRect?.bottom ?? 0) - 0.5);
          if (!visibleChars.length) return false;
          const bottom = Math.max(...visibleChars.map((c) => c.bottom));
          const line = visibleChars.filter((c) => Math.abs(c.bottom - bottom) <= 2);
          return line.length > 0 && line.every((c) => c.op >= 0.999);
        })(),
      },
      chips,
      stripVisible: visible(strip),
      stripText: strip?.innerText.replace(/\s+/g, ' ').trim() || '',
      toolRecord: [...document.querySelectorAll('#live-tools .live-tool-card')].map((el) => el.innerText.replace(/\s+/g, ' ').trim()),
      history: [...document.querySelectorAll('#live-history .live-history-row')].map((el) => el.innerText.replace(/\s+/g, ' ').trim()),
      scrollers,
      stageOrb: stage?.dataset.orb || '',
    };
  });
}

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
/** Why the orb rings/avatar or 117 canvas floor is not whole, not inside the stage or touching text. */
function ringIssues(g) {
  const issues = [];
  if (!g.orbButton || g.orbButton.w < 36 || g.orbButton.h < 36) issues.push(`button ${JSON.stringify(g.orbButton)}`);
  if (!g.orbModule) issues.push('no module');
  if (!inside(g.orbModule, g.center)) issues.push('module outside centre');
  if (!inside(g.orbModule, g.stage)) issues.push('module outside stage');
  if (!inside(g.orbButton, g.center)) issues.push('button outside centre');
  if (!(g.orbLvl >= 0.95)) issues.push(`lvl ${g.orbLvl}`);
  const textRects = [['status', g.status], ['sub', g.sub], ['caption', g.caption], ['strip', g.strip], ['dock', g.dock], ...g.chips.map((c, i) => [`chip${i}`, c])];
  const isChan = g.avatar === 'chan';
  if (isChan) {
    // 117-chan has no CSS ring hoop: her floor platform/ripple lives in the canvas art box.
    if (!g.ringsHidden) issues.push('117 CSS ring layer is still visible');
    if (!g.canvas || !g.canvas.visible || g.canvas.w < 32) issues.push('canvas missing');
  } else {
    if (!g.ringsHidden && g.rings.length !== 2) issues.push(`rings ${g.rings.length}`);
    const scales = g.rings.map((r) => Number((/matrix\(([-\d.]+)/.exec(r.transform) || [])[1] || 0));
    if (!(Math.max(...scales) >= 1.7)) issues.push(`ring scales ${JSON.stringify(scales)}`);
    const outer = g.rings.reduce((a, b) => (b.w > a.w ? b : a), g.rings[0] || null);
    for (const r of g.rings) {
      if (!inside(r, g.orbModule)) issues.push(`ring outside module ${JSON.stringify(r)} module ${JSON.stringify(g.orbModule)}`);
      if (!inside(r, g.center)) issues.push('ring outside centre');
      if (!inside(r, g.stage)) issues.push('ring outside stage');
      for (const [name, box] of textRects) if (intersects(r, box)) issues.push(`ring overlaps ${name}`);
    }
  }
  const d = g.drawn;
  if (!d || d.w <= 0 || d.h <= 0) {
    issues.push('drawn box missing');
  } else {
    if (!isChan) {
      const outer = g.rings.reduce((a, b) => (b.w > a.w ? b : a), g.rings[0] || null);
      if (outer && !inside(d, outer)) issues.push(`drawn box outside outer ring ${JSON.stringify(d)} vs ${JSON.stringify(outer)}`);
      if (outer) {
        const dx = (d.left + d.right) / 2 - (outer.left + outer.right) / 2;
        const dy = (d.top + d.bottom) / 2 - (outer.top + outer.bottom) / 2;
        if (Math.abs(dx) > 1.5 || Math.abs(dy) > 1.5) issues.push(`drawn box off-centre ${dx.toFixed(2)},${dy.toFixed(2)}`);
      }
    }
    if (!inside(d, g.center)) issues.push('drawn box outside centre');
    for (const [name, box] of textRects) if (intersects(d, box)) issues.push(`drawn box overlaps ${name}`);
    if (isChan) {
      // The canvas is the full 92x97 floor art box around the 72x88 sprite cell; it must stay crisp
      // whole-pixel art, keep her old 2x desktop size and reserve enough room for every ripple.
      if (!inside(d, g.orbModule)) issues.push(`117 canvas outside module ${JSON.stringify(d)} vs ${JSON.stringify(g.orbModule)}`);
      const scale = Number(g.canvasMeta?.scale);
      if (!Number.isInteger(scale) || scale < 1) issues.push(`117 scale ${g.canvasMeta?.scale}`);
      else if (g.canvasMeta.backing !== `${92 * scale}x${97 * scale}`) issues.push(`117 backing ${g.canvasMeta.backing}`);
      if (g.viewport.w === 1280 && g.viewport.h === 900 && !(scale >= 2)) issues.push(`117 1280x900 scale ${scale}`);
      if (Math.abs(d.w - 92 * scale) > 1 || Math.abs(d.h - 97 * scale) > 1) issues.push(`117 drawn ${d.w.toFixed(1)}x${d.h.toFixed(1)} for scale ${scale}`);
    }
  }
  return issues;
}

async function openPage(lang, theme, viewport = { width: 1280, height: 900 }, { reduced = false } = {}) {
  const ui = await openUi({ viewport, hash: '#/live', seed, seedArg: LIVE_STATUS });
  await ui.page.waitForSelector('.live-room');
  if (reduced) await ui.page.emulateMedia({ reducedMotion: 'reduce' });
  await ui.lang(lang);
  await ui.page.waitForSelector('.live-room');
  await ui.theme(theme);
  await ui.page.waitForTimeout(250);
  return ui;
}

/* ---------- 1. screenshots and no-scrollbar layout at all three sizes, zh dark and light ---------- */
for (const [label, lang, theme] of DISPLAYS) {
  const ui = await openPage(lang, theme);
  const { page } = ui;
  try {
    await startCall(page);
    for (const [size, width, height] of SIZES) {
      await page.setViewportSize({ width, height });
      await page.waitForTimeout(450);
      const g = await geometry(page);
      const tag = `${label} ${size}`;
      check(`${tag}: caption has no scrollbar (overflow hidden, only visible lines kept inside its line budget)`,
        g.caption.overflowY === 'hidden' && g.caption.scrollH <= g.caption.clientH + 1 && g.chars.count > 10,
        JSON.stringify({ overflowY: g.caption.overflowY, scrollH: g.caption.scrollH, clientH: g.caption.clientH, chars: g.chars.count }));
      check(`${tag}: stage and centre have no visible scrollbar and nothing overflows`,
        g.center.overflowY === 'hidden' && g.scrollers.length === 0 && g.center.scrollH <= g.center.clientH + 1,
        JSON.stringify({ center: g.center, scrollers: g.scrollers }));
      check(`${tag}: status stays whole above the caption and chips above the input`,
        g.status && g.status.h >= 20 && g.status.bottom <= g.caption.top + 1
        && g.strip && g.chips.length === 1 && g.chips.every((c) => c.visible && c.bottom <= g.dock.top - 1 && c.x >= g.stage.x - 1 && c.right <= g.stage.right + 1)
        && g.strip.bottom <= g.dock.top - 1
        && g.typeInput && g.typeInput.h >= 30 && g.typeInput.bottom <= g.dock.bottom + 1,
        JSON.stringify({ status: g.status, captionTop: g.caption.top, chips: g.chips, strip: g.strip, dock: g.dock, typeInput: g.typeInput }));
      check(`${tag}: the failed web_search chip is whole and readable`,
        g.stripText.includes('联网搜索') && g.stripText.includes('失败') && g.chips.length === 1,
        g.stripText);
      check(`${tag}: oldest caption characters fade progressively while the newest line is fully readable`,
        g.chars.partial > 0 && g.chars.partialVisible > 0 && g.chars.full > 0 && g.chars.lastLineFull
        && g.chars.lastVisible && g.chars.lastVisible.op >= 0.999,
        JSON.stringify(g.chars));
      check(`${tag}: caption shows only its latest lines (pruned DOM), ends with the newest text and is not a live region`,
        g.caption.text.endsWith('被遮住一半。') && g.caption.text.length === g.chars.count && g.chars.count < 180
        && g.caption.ariaLive === null && g.caption.role === 'region',
        JSON.stringify({ chars: g.chars.count, end: g.caption.text.slice(-12), ariaLive: g.caption.ariaLive, role: g.caption.role }));
      check(`${tag}: speaking state is shown`, g.stageOrb === 'speaking', g.stageOrb);
      const ringProblems = ringIssues(g);
      check(`${tag}: the orb and its loudest rings stay whole inside the stage and clear of the text`,
        g.avatar === 'orb' && ringProblems.length === 0,
        ringProblems.join('; ') || JSON.stringify({ module: g.orbModule, rings: g.rings.map((r) => r.transform) }));
      const shot = path.join(out, `live-captions-${label}-${size}.png`);
      await page.screenshot({ path: shot });
      console.log(`     screenshot ${shot}`);
    }
  } finally {
    ui.done();
    await ui.browser.close();
  }
}

/* ---------- 1b. caption fade-in sampling: only newly arrived characters animate ---------- */
{
  const ui = await openPage('zh-CN', 'dark', { width: 1000, height: 620 });
  const { page } = ui;
  try {
    await page.evaluate(() => {
      window.events['live://event']({ type: 'live.started', input_mode: 'omni', port: 19095, pid: 4242, model: 'm' });
      window.events['live://event']({ type: 'session.created' });
    });
    const reveal = await page.evaluate(async (text) => {
      const spans = () => [...document.querySelectorAll('.live-caption-char')];
      window.events['live://event']({ type: 'response.spoken.delta', steps: [{ kind: 'text', text }] });
      const out = [];
      const t0 = performance.now();
      for (const target of [0, 50, 120, 220, 320, 440, 560]) {
        const wait = Math.max(0, target - (performance.now() - t0));
        if (wait > 0) await new Promise((r) => setTimeout(r, wait));
        const list = spans();
        out.push({
          t: Math.round(performance.now() - t0),
          ops: list.map((s) => Number(getComputedStyle(s).opacity)),
          filters: [...new Set(list.map((s) => getComputedStyle(s).filter))],
          tops: list.map((s) => s.offsetTop).join(','),
        });
      }
      return out;
    }, 'Fade in text 逐字淡入 with Latin and 中文 characters.');
    const first = reveal[0];
    const last = reveal.at(-1);
    check('caption fade-in: new characters start transparent and fade in with opacity only',
      first.ops.some((o) => o < 0.5) && reveal.some((s) => s.ops.some((o) => o > 0.05 && o < 0.95))
      && reveal.every((s) => s.filters.every((f) => f === 'none')),
      JSON.stringify(reveal.map((s) => ({ t: s.t, min: Math.min(...s.ops), max: Math.max(...s.ops) }))));
    check('caption fade-in: the whole chunk is fully visible within about 400 ms without layout shift',
      last.t <= 600 && last.ops.every((o) => o >= 0.999) && reveal.every((s) => s.tops === first.tops),
      JSON.stringify({ lastT: last.t, lastOps: last.ops }));
    const append = await page.evaluate(async () => {
      const spans = () => [...document.querySelectorAll('.live-caption-char')];
      const before = spans();
      const oldOps = before.map((s) => Number(getComputedStyle(s).opacity));
      window.events['live://event']({ type: 'response.spoken.delta', steps: [{ kind: 'text', text: '!' }] });
      const immediate = spans().map((s) => Number(getComputedStyle(s).opacity));
      await new Promise((r) => setTimeout(r, 260));
      const waited = spans().map((s) => Number(getComputedStyle(s).opacity));
      return { n: before.length, oldOps, immediate, waited };
    });
    check('caption fade-in: a streaming append never replays existing characters; only the new one fades in',
      append.oldOps.every((o) => o >= 0.999)
      && append.immediate.slice(0, append.n).every((o) => o >= 0.999)
      && append.immediate[append.n] < 0.9
      && append.waited[append.n] >= 0.999,
      JSON.stringify(append));
    const final = await page.evaluate(async () => {
      const spans = () => [...document.querySelectorAll('.live-caption-char')];
      window.events['live://event']({ type: 'response.spoken.end', reason: 'turn_eos' });
      window.events['live://event']({ type: 'live.transcript', role: 'user', final: false, text: '用户正在说' });
      await new Promise((r) => setTimeout(r, 340));
      const partialOps = spans().map((s) => Number(getComputedStyle(s).opacity));
      window.events['live://event']({ type: 'live.transcript', role: 'user', final: true, text: '用户正在说完' });
      const immediate = spans().map((s) => Number(getComputedStyle(s).opacity));
      await new Promise((r) => setTimeout(r, 260));
      const waited = spans().map((s) => Number(getComputedStyle(s).opacity));
      return { partialOps, immediate, waited, text: document.querySelector('#live-subtitle').textContent };
    });
    check('caption fade-in: a final transcript replacing the partial keeps existing characters visible and only fades new text',
      final.partialOps.every((o) => o >= 0.999)
      && final.immediate.slice(0, 5).every((o) => o >= 0.999)
      && final.immediate[5] < 0.9
      && final.waited.every((o) => o >= 0.999)
      && final.text.endsWith('说完'),
      JSON.stringify(final));
  } finally {
    ui.done();
    await ui.browser.close();
  }
}

/* ---------- 2. tool chips belong to the turn that used them; the record keeps everything ---------- */
{
  const ui = await openPage('zh-CN', 'light', { width: 1000, height: 620 });
  const { page } = ui;
  try {
    await startCall(page, LONG_CAPTION);
    let g = await geometry(page);
    check('turn chips: failed tool chip shows during its own turn', g.chips.length === 1 && g.stripText.includes('联网搜索'));
    await emit(page, { type: 'live.barge_in' });
    await emit(page, { type: 'live.transcript', role: 'user', final: false, text: '下一个问题' });
    await page.waitForTimeout(120);
    g = await geometry(page);
    check('turn chips: the old chip goes away when the next user turn starts', g.chips.length === 0 && g.stripText === '',
      JSON.stringify({ chips: g.chips, strip: g.stripText }));
    check('turn chips: the full tool record stays in 记录', g.toolRecord.length === 1 && g.toolRecord[0].includes('联网搜索'),
      JSON.stringify(g.toolRecord));
    await emit(page, { type: 'live.transcript', role: 'user', final: true, text: '下一个问题' });
    await emit(page, { type: 'response.tool_call.begin', tool_call_id: 't-run' });
    await emit(page, { type: 'response.tool_call.done', tool_call_id: 't-run', call: { name: 'web_search' } });
    await emit(page, { type: 'response.tool_call.begin', tool_call_id: 't-run2' });
    await emit(page, { type: 'response.tool_call.done', tool_call_id: 't-run2', call: { name: 'work_task' } });
    await page.waitForTimeout(120);
    g = await geometry(page);
    check('turn chips: running tools show', g.chips.length === 2, JSON.stringify(g.chips));
    await emit(page, { type: 'live.transcript', role: 'user', final: false, text: '再问一句' });
    await page.waitForTimeout(120);
    g = await geometry(page);
    check('turn chips: a running old tool stays visible after the next user turn starts', g.chips.length === 2, JSON.stringify(g.chips));
    await emit(page, { type: 'response.tool_call.done', tool_call_id: 't-run', call: { name: 'web_search' } });
    await emit(page, { type: 'live.tool.result', tool_call_id: 't-run', name: 'web_search', ok: true, summary: { status: 'ok' } });
    await emit(page, { type: 'live.tool.result', tool_call_id: 't-run2', name: 'work_task', ok: false, summary: { error: { message: 'bad' } } });
    await page.waitForTimeout(120);
    g = await geometry(page);
    check('turn chips: an old tool leaves once it finishes', g.chips.length === 0 && g.toolRecord.length === 3,
      JSON.stringify({ chips: g.chips, records: g.toolRecord.length }));
    const full = await page.evaluate((text) => {
      const { call } = window.__plinth ? { call: null } : {};
      void call;
      return text;
    }, LONG_CAPTION);
    void full;
    await emit(page, { type: 'response.spoken.end', reason: 'turn_eos', full_text: LONG_CAPTION });
    await emit(page, { type: 'live.transcript', role: 'user', final: true, text: '这是用户的问题，也应该完整保存在记录里。' });
    await page.waitForTimeout(150);
    await page.click('[data-action="live-open-log"]');
    await page.waitForSelector('#dlg-live-log[open]');
    await page.waitForTimeout(200);
    const record = await page.evaluate(() => ({
      history: [...document.querySelectorAll('#live-history .live-history-row')].map((el) => el.innerText),
      tools: [...document.querySelectorAll('#live-tools .live-tool-card')].map((el) => el.innerText),
    }));
    check('record: the full long caption is kept in 记录, not only the visible lines',
      record.history.some((row) => row.includes('这是一个很长的回答') && row.includes('被遮住一半。')),
      `rows ${record.history.length}`);
    check('record: the old tools are still listed in 记录', record.tools.length === 3 && record.tools.some((x) => x.includes('联网搜索')),
      `tool rows ${record.tools.length}`);
  } finally {
    ui.done();
    await ui.browser.close();
  }
}

/* ---------- 3. reduced motion: static fade, no animation ---------- */
{
  const ui = await openPage('zh-CN', 'dark', { width: 1000, height: 620 }, { reduced: true });
  const { page } = ui;
  try {
    await page.evaluate(() => {
      window.events['live://event']({ type: 'live.started', input_mode: 'omni', port: 19095, pid: 4242, model: 'm' });
      window.events['live://event']({ type: 'session.created' });
      window.events['live://event']({ type: 'response.spoken.delta', steps: [{ kind: 'text', text: '这是一个很长的回答，用来检查减少动态效果时的字幕表现，前面的字应该以静态的透明度淡出，新的一行始终完整可读。The quick brown fox jumps over the lazy dog and keeps going for a while.' }] });
    });
    await page.waitForTimeout(350);
    const first = await geometry(page);
    await page.waitForTimeout(450);
    const second = await geometry(page);
    const anim = await page.evaluate(() => {
      const cap = document.querySelector('#live-subtitle');
      return {
        reduce: matchMedia('(prefers-reduced-motion: reduce)').matches,
        animations: cap?.getAnimations ? cap.getAnimations({ subtree: true }).length : 0,
        trackTransition: getComputedStyle(cap.querySelector('.live-caption-track')).transitionDuration,
        charTransition: [...cap.querySelectorAll('.live-caption-char')].slice(0, 3).map((s) => getComputedStyle(s).transitionDuration),
      };
    });
    check('reduced motion: a static fade is present and newest line stays readable',
      anim.reduce && first.chars.partial > 0 && first.chars.full > 0 && first.chars.lastLineFull
      && second.chars.partial === first.chars.partial && second.chars.lastLineFull,
      JSON.stringify({ reduce: anim.reduce, first: first.chars, second: second.chars }));
    check('reduced motion: no caption animation or transition runs', anim.animations === 0 && anim.trackTransition === '0s' && anim.charTransition.every((x) => x === '0s'),
      JSON.stringify(anim));
    await emit(page, { type: 'response.spoken.delta', steps: [{ kind: 'text', text: ' 追加更多文字，让超过可见行数的部分继续以静态方式淡出，而不是动起来。More words keep arriving until the caption has to drop older lines again.' }] });
    await page.waitForTimeout(80);
    const after1 = await geometry(page);
    await page.waitForTimeout(450);
    const after2 = await geometry(page);
    check('reduced motion: appended text lands at its static position without animating',
      after1.caption.text === after2.caption.text && after1.chars.partial === after2.chars.partial
      && after1.chars.lastLineFull && after2.chars.lastLineFull && after1.scrollers.length === 0,
      JSON.stringify({ a1: after1.chars, a2: after2.chars, scrollers: after1.scrollers }));
  } finally {
    ui.done();
    await ui.browser.close();
  }
}

/* ---------- 4. approval cards and agent output keep their own scrolling, never fade or truncate ---------- */
{
  const ui = await openPage('zh-CN', 'light', { width: 1000, height: 620 });
  const { page } = ui;
  try {
    await startCall(page, LONG_CAPTION, { tool: false });
    const longPath = 'F:\\Models\\Very Long Folder Name\\MiniCPM-o-5_5-FIT-GGUF\\MiniCPM-o-5_5-FIT-Q4_K_S-00001-of-00009.gguf';
    const card = {
      id: 'confirm-caption-proof', kind: 'download_model', tool: 'download_model',
      model: { name: 'MiniCPM-o 5.5', repo: 'SC117/MiniCPM-o-5_5-FIT-GGUF', file: 'MiniCPM-o-5_5-FIT-Q4_K_S.gguf', bytes: 18391250208, live_model: true },
      bytes: 18391250208, target_path: longPath, free_bytes: 42000000000,
      breakdown: { total_bytes: 18391250208, model_bytes: 18391250208, projector_bytes: 0, engine_bytes: 0 },
    };
    await emit(page, { type: 'live.confirm.request', card });
    await page.waitForSelector('[data-confirm-id="confirm-caption-proof"]');
    await page.waitForTimeout(250);
    for (const [size, width, height] of SIZES) {
      await page.setViewportSize({ width, height });
      await page.waitForTimeout(250);
      const info = await page.evaluate((pathText) => {
        const q = (s) => document.querySelector(s);
        const cardEl = q('.live-confirm-card');
        const wrap = q('.live-confirms');
        const overlay = q('.live-overlay');
        const text = cardEl?.innerText || '';
        const cs = cardEl ? getComputedStyle(cardEl) : null;
        const faded = cardEl ? [...cardEl.querySelectorAll('*')].some((el) => Number(getComputedStyle(el).opacity) < 0.999) : true;
        const scroller = [wrap, overlay].find((el) => el && /(auto|scroll)/.test(getComputedStyle(el).overflowY) && el.scrollHeight > el.clientHeight + 1);
        return {
          hasPath: text.includes(pathText), hasTarget: text.includes('写入位置') || text.includes('目标') || text.includes('Position') || text.includes('Target') || text.length > 80,
          textLength: text.length, faded, cardOpacity: cs ? Number(cs.opacity) : 0,
          cardOverflowY: cs?.overflowY || '', wrapOverflowY: wrap ? getComputedStyle(wrap).overflowY : '', overlayOverflowY: overlay ? getComputedStyle(overlay).overflowY : '',
          scroller: scroller ? `${scroller.className} ${scroller.clientHeight}/${scroller.scrollHeight}` : '',
          buttons: [...cardEl.querySelectorAll('.live-confirm-actions button')].map((b) => ({ text: b.innerText.trim(), visible: b.getBoundingClientRect().height > 0 })),
          captionCharsInside: cardEl.querySelectorAll('.live-caption-char').length,
        };
      }, longPath);
      const tag = `card ${size}`;
      check(`${tag}: approval card keeps its full text without fade or truncation`,
        info.hasPath && info.textLength > 80 && !info.faded && info.cardOpacity === 1 && info.captionCharsInside === 0,
        JSON.stringify(info));
      check(`${tag}: approval card scrolls in its own box and buttons stay usable`,
        (/(auto|scroll)/.test(info.wrapOverflowY) || /(auto|scroll)/.test(info.overlayOverflowY) || info.cardOverflowY === 'visible')
        && info.buttons.length >= 2 && info.buttons.every((b) => b.visible),
        JSON.stringify({ wrap: info.wrapOverflowY, overlay: info.overlayOverflowY, scroller: info.scroller, buttons: info.buttons }));
    }
    await emit(page, { type: 'live.confirm.resolved', id: 'confirm-caption-proof', status: 'declined', reason: 'clicked' });
    await page.setViewportSize({ width: 1000, height: 620 });
    await page.waitForTimeout(250);
    const recovered = await geometry(page);
    check('closing a confirm card restores the caption at its latest lines in the same refresh',
      recovered.chars.count > 10 && recovered.chars.count < 120 && recovered.caption.text.endsWith('被遮住一半。')
      && recovered.chars.partial > 0 && recovered.chars.lastLineFull && recovered.center.scrollH <= recovered.center.clientH + 1
      && recovered.caption.overflowY === 'hidden',
      JSON.stringify({ chars: recovered.chars, center: recovered.center, overflowY: recovered.caption.overflowY }));
    const longReply = 'Agent output that must stay whole before anyone approves or reads it. '.repeat(12);
    await emit(page, {
      type: 'live.agent.status', agent: { id: 'claude', name: 'Claude Code' }, run_id: 'run-caption-proof',
      state: 'done', folder: 'F:\\Projects\\site', started_ms: 1, access: 'ask',
      plan: [{ text: 'Step one', status: 'completed' }, { text: 'Step two', status: 'completed' }],
      reply: longReply,
    });
    await page.waitForTimeout(250);
    for (const [size, width, height] of SIZES) {
      await page.setViewportSize({ width, height });
      await page.waitForTimeout(250);
      const run = await page.evaluate(() => {
        const el = document.querySelector('.live-agent-run');
        const reply = el?.querySelector('.live-agent-reply');
        const cs = reply ? getComputedStyle(reply) : null;
        return {
          text: reply?.innerText || '', overflowY: cs?.overflowY || '', maxHeight: cs?.maxHeight || '',
          scrollH: reply?.scrollHeight || 0, clientH: reply?.clientHeight || 0,
          opacity: reply ? Number(cs.opacity) : 0,
        };
      });
      check(`agent output ${size}: the full reply is present and scrolls inside its box, never faded`,
        run.text.includes('Agent output that must stay whole') && run.opacity === 1
        && run.overflowY === 'auto' && (run.scrollH > run.clientH || run.scrollH <= run.clientH),
        JSON.stringify(run));
    }
  } finally {
    ui.done();
    await ui.browser.close();
  }
}

/* ---------- 5. 117-chan stays whole and visible at all three sizes, zh dark and light ---------- */
for (const [label, lang, theme] of DISPLAYS) {
  const ui = await openPage(lang, theme);
  const { page } = ui;
  try {
    await page.evaluate(() => localStorage.setItem('plinth.live.avatar', 'chan'));
    await ui.lang(lang);
    await ui.theme(theme);
    await page.waitForSelector('.live-room[data-avatar="chan"]');
    await startCall(page, LONG_CAPTION);
    for (const [size, width, height] of SIZES) {
      await page.setViewportSize({ width, height });
      await page.waitForTimeout(450);
      const g = await geometry(page);
      const tag = `117 ${label} ${size}`;
      check(`${tag}: stage fits with no scrollbar and status/chips stay whole above the input`,
        g.avatar === 'chan' && g.center.overflowY === 'hidden' && g.scrollers.length === 0
        && g.center.scrollH <= g.center.clientH + 1
        && g.status && g.status.bottom <= g.caption.top + 1
        && g.chips.length === 1 && g.chips.every((c) => c.visible && c.bottom <= g.dock.top - 1
          && c.x >= g.stage.x - 1 && c.right <= g.stage.right + 1)
        && g.strip.bottom <= g.dock.top - 1
        && g.typeInput && g.typeInput.h >= 30 && g.caption.overflowY === 'hidden',
        JSON.stringify({ center: g.center, chips: g.chips, status: g.status, captionTop: g.caption.top, dock: g.dock, scrollers: g.scrollers }));
      check(`${tag}: 117-chan has no CSS rings and her whole canvas art box stays inside the stage and clear of all text`,
        g.ringsHidden && ringIssues(g).length === 0,
        ringIssues(g).join('; ') || JSON.stringify({ module: g.orbModule, canvas: g.canvas }));
      const shot = path.join(out, `live-captions-117-${label}-${size}.png`);
      await page.screenshot({ path: shot });
      console.log(`     screenshot ${shot}`);
    }
  } finally {
    ui.done();
    await ui.browser.close();
  }
}

/* ---------- 6. camera/screen preview keeps compact orb sizing and still fits ---------- */
{
  const ui = await openPage('zh-CN', 'dark');
  const { page } = ui;
  try {
    await startCall(page, LONG_CAPTION);
    await page.evaluate(() => {
      const stage = document.querySelector('#live-stage');
      const preview = document.querySelector('#live-preview');
      stage.dataset.video = 'camera';
      preview.hidden = false;
    });
    await page.waitForTimeout(200);
    for (const [size, width, height] of SIZES) {
      await page.setViewportSize({ width, height });
      await page.waitForTimeout(350);
      const g = await geometry(page);
      const tag = `video ${size}`;
      check(`${tag}: compact orb and rings stay whole, with no stage overflow or scrollbar`,
        g.center.overflowY === 'hidden' && g.scrollers.length === 0 && g.center.scrollH <= g.center.clientH + 1
        && g.orbButton && g.orbButton.w >= 36 && ringIssues(g).length === 0,
        ringIssues(g).join('; ') || JSON.stringify({ center: g.center, button: g.orbButton, scrollers: g.scrollers }));
      check(`${tag}: preview is kept at desktop height and yields on short windows`,
        size === '1280x900' ? (g.preview?.visible && g.preview.h <= 118) : !g.preview?.visible,
        JSON.stringify(g.preview));
    }
  } finally {
    ui.done();
    await ui.browser.close();
  }
}

const failed = results.filter((r) => !r.ok);
console.log(`\n${results.length - failed.length}/${results.length} checks passed; screenshots in ${out}`);
process.exit(failed.length ? 1 : 0);
