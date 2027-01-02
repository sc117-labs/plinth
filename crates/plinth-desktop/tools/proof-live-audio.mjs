// Plinth Live audio-device proof: the real ui/ in Edge (the engine of WebView2) with fake media
// devices and a fake Web Audio pipeline. Checks the framed dock button, the small panel, remembered
// mic/speaker choices, live mode meter, no-echo-mark on a device guess, mid-call switching and device-loss
// fallback, and writes screenshots in en/zh, light/dark and narrow sizes. No real microphone,
// speaker, engine, model or user data is touched.
import assert from 'node:assert/strict';
import { mkdirSync } from 'node:fs';
import { resolve } from 'node:path';
import { openUi } from './ui-in-edge.mjs';

const out = resolve(process.argv[2] || 'tmp/live-audio');
mkdirSync(out, { recursive: true });

function seed() {
  const now = Date.now();
  const baseInvoke = window.__TAURI__.core.invoke.bind(window.__TAURI__.core);
  const baseListen = window.__TAURI__.event.listen.bind(window.__TAURI__.event);
  const msg = (code, params = {}) => JSON.stringify({ code, params });
  function emit(name, payload) {
    const fn = window.events[name];
    if (fn) fn(structuredClone(payload));
  }
  window.emitMock = emit;
  const status = () => ({
    engine: {
      component: {
        installed: true, supported: true, state: 'installed', kind: 'hybrid', hybrid: true,
        poly_exe: 'F:\\Plinth\\live-engine\\bin\\strata-poly.exe', bin_dir: 'F:\\Plinth\\live-engine\\bin',
        pinned_version: 'o5.5-93d02467', version: 'o5.5-93d02467', exe: 'F:\\Plinth\\live-engine\\bin\\llama-omni-server.exe',
        dir: 'F:\\Plinth\\live-engine', source: 'settings', platform: 'windows-x64', download_bytes: 0, asset: null,
      },
      kind: 'hybrid', running: !!window.__mockLive.engineRunning, port: 0, pid: 0, poly_pid: null, poly_port: null, params: null, model: '',
    },
    model: {
      installed: true, source: 'library', dir: 'F:\\Plinth\\models\\SC117\\MiniCPM-o-5_5-FIT-GGUF\\main',
      file: 'MiniCPM-o-5_5-FIT-Q4_K_S.gguf', model_file: 'F:\\Plinth\\models\\SC117\\MiniCPM-o-5_5-FIT-GGUF\\main\\MiniCPM-o-5_5-FIT-Q4_K_S.gguf',
      kind: 'fit', missing: [],
    },
    model_tiers: [{ id: 'Q4_K_S', file: 'MiniCPM-o-5_5-FIT-Q4_K_S.gguf', bytes: 18391250208, exact: true, default: true, low_memory: false, fits: true, min_vram_gb: 8, recommended_vram_gb: 16 }],
    voices: { selected: 'default', default: 'default', repo: 'SC117/Plinth-Live-Voices', items: [{ id: 'default', builtin: true, installed: true, bytes: 0 }] },
    session: null,
    defaults: {
      mode: 'hybrid', full_gpu: true, n_cpu_moe: 26, no_mmap: false, ngl: 99, threads: 8,
      context: 65536, context_auto: true, context_choices: [16384, 32768, 65536, 131072, 262144],
      context_headroom_mib: 3980, context_cost: { fixed_mib: 63, bytes_per_token: 10714 },
      max_vram_mib: 8192, ram_experts_mib: 4096, gpu: { index: 0, name: 'NVIDIA GeForce RTX 5080', free_gib: 15.5, total_gib: 16 }, notes: [],
    },
    confirm_generation: 0,
    downloads: [],
    setup: {
      needed: false, ready: true,
      engine: { needed: false, installed: true, supported: true, reason: null, bytes: 0 },
      model: { needed: false, installed: true, bytes: 0, exact: true, approx: false, tier: 'Q4_K_S', main_present: true },
      pi: { needed: false, installed: true, supported: true, reused: 'component', bytes: 0, error: null },
      voice: { needed: false, id: 'default', bytes: 0 },
      total_bytes: 0, task: null,
    },
    privacy: { loopback_only: true, audio_saved: false, frames_saved: false, logs_media: false },
  });
  window.__mockLive = { engineRunning: false, starts: 0, lastStartReq: null, typing: [] };
  let liveStarted = false;
  const handlers = {
    live_status: () => status(),
    live_start: async (req) => {
      window.__mockLive.starts += 1;
      window.__mockLive.lastStartReq = req;
      window.__mockLive.engineRunning = true;
      emit('live://event', { type: 'live.started', input_mode: 'omni', port: 19095, pid: 4242, kind: 'hybrid', model: status().model.model_file, params: { preset: 'balanced', context_length: 65536, offload: 'fully on the GPU' }, generation: 1, conversation_id: 'conv-audio' });
      emit('live://event', { type: 'live.status', state: 'starting_engine' });
      emit('live://event', { type: 'live.status', state: 'initializing' });
      emit('live://event', { type: 'live.status', state: 'connecting' });
      setTimeout(() => { liveStarted = true; emit('live://event', { type: 'session.created' }); }, 20);
      return status();
    },
    live_stop: () => {
      window.__mockLive.engineRunning = false;
      liveStarted = false;
      emit('live://event', { type: 'live.stopped' });
      return status();
    },
    live_append_audio: () => ({ ok: true }),
    live_send_text: () => ({ ok: true }),
    live_set_typing: (req) => { window.__mockLive.typing.push(!!req.typing); return { ok: true }; },
    live_barge_in: () => ({ ok: true, expired: [] }),
    live_confirm: () => ({ ok: true }),
    live_confirm_shown: (req) => {
      const id = req && req.id || null;
      if (window.__mockLive) {
        if (!Array.isArray(window.__mockLive.shownReports)) window.__mockLive.shownReports = [];
        window.__mockLive.shownReports.push(id);
      }
      return { ok: true, shown: id };
    },
    live_history_list: () => [],
    live_history_get: () => ({ id: 'none', title: '', entries: [], updated_ms: now }),
    live_history_delete: () => ({ ok: true }),
    live_agents: () => ({ folder: '', access: 'ask', agents: [], pending: [], run: null }),
    live_set_voice: () => status(),
    live_component_status: () => status().engine.component,
    live_setup_status: () => null,
  };
  window.__TAURI__.core.invoke = async (cmd, args) => {
    if (Object.hasOwn(handlers, cmd)) return handlers[cmd](args?.req || {});
    return baseInvoke(cmd, args);
  };
  void baseListen;

  // ---- fake media devices + Web Audio ----
  const devices = [
    { kind: 'audioinput', deviceId: 'default', label: 'Default - Microphone (Realtek(R) Audio)', groupId: 'g1' },
    { kind: 'audioinput', deviceId: 'mic-a', label: 'Microphone (Realtek(R) Audio)', groupId: 'g1' },
    { kind: 'audioinput', deviceId: 'mic-b', label: 'Headset Microphone (Plantronics)', groupId: 'g2' },
    { kind: 'audioinput', deviceId: 'mic-usb', label: 'Microphone (BY-CM1)', groupId: 'g3' },
    { kind: 'audiooutput', deviceId: 'default', label: 'Default - Speakers (Realtek USB2.0 Audio)', groupId: 'g1' },
    { kind: 'audiooutput', deviceId: 'spk-a', label: 'Speakers (Realtek USB2.0 Audio)', groupId: 'g1' },
    { kind: 'audiooutput', deviceId: 'spk-b', label: 'Headphones (FIIO KA13)', groupId: 'g4' },
    { kind: 'audiooutput', deviceId: 'spk-usb', label: 'SPDIF 接口 (Realtek USB2.0 Audio)', groupId: 'g5' },
  ];
  const audio = window.__audioState = { devices, streams: [], contexts: [], sink: '', sinkCalls: [], failSink: null, level: 0.15, hideLabels: (() => { try { return localStorage.getItem('__hideLabels') === '1'; } catch { return false; } })() };
  const changeListeners = [];
  const streamFor = (device) => {
    const track = {
      kind: 'audio', label: device.label, enabled: true, _ended: false, stopCalls: 0, listeners: {},
      getSettings: () => ({ deviceId: device.deviceId, echoCancellation: true, sampleRate: 48000, channelCount: 1 }),
      addEventListener(name, fn) { (this.listeners[name] ||= []).push(fn); },
      stop() { this.stopCalls += 1; },
    };
    const stream = { track, deviceId: device.deviceId, getTracks: () => [track], getAudioTracks: () => [track] };
    audio.streams.push(stream);
    return stream;
  };
  const mediaDevices = {
    enumerateDevices: async () => audio.devices.map((d) => ({ ...d, label: audio.hideLabels ? '' : d.label })),
    getUserMedia: async (req) => {
      if (req?.video) return streamFor({ deviceId: 'cam', label: 'Mock camera' });
      if (audio.deferNextMic) {
        audio.deferNextMic = false;
        return new Promise((resolve, reject) => { audio.pendingMic = { req, resolve, reject }; });
      }
      const exact = req?.audio?.deviceId?.exact;
      let device;
      if (exact) {
        device = audio.devices.find((d) => d.kind === 'audioinput' && d.deviceId === exact);
        if (!device) throw Object.assign(new Error('device vanished'), { name: 'NotFoundError' });
      } else {
        device = audio.devices.find((d) => d.kind === 'audioinput' && d.deviceId === 'mic-a')
          || audio.devices.find((d) => d.kind === 'audioinput' && d.deviceId !== 'default');
        if (!device) throw Object.assign(new Error('no microphone'), { name: 'NotFoundError' });
      }
      audio.hideLabels = false;
      return streamFor(device);
    },
    getDisplayMedia: async () => streamFor({ deviceId: 'screen', label: 'Mock screen' }),
    addEventListener: (type, fn) => { if (type === 'devicechange') changeListeners.push(fn); },
  };
  Object.defineProperty(navigator, 'mediaDevices', { configurable: true, value: mediaDevices });
  const fireDeviceChange = () => { for (const fn of changeListeners) fn(); };
  window.__audioDevices = {
    remove(id) {
      audio.devices = audio.devices.filter((d) => d.deviceId !== id || d.deviceId === 'default');
      for (const s of audio.streams) {
        if (s.deviceId !== id) continue;
        s.track._ended = true;
        for (const fn of s.track.listeners.ended || []) fn();
      }
      fireDeviceChange();
    },
    add(device) {
      if (!audio.devices.some((d) => d.kind === device.kind && d.deviceId === device.deviceId)) audio.devices.push(device);
      fireDeviceChange();
    },
    failSink(id) { audio.failSink = id; },
    deferNextMic() { audio.deferNextMic = true; audio.pendingMic = null; },
    releaseMic(deviceId) {
      const pending = audio.pendingMic;
      audio.pendingMic = null;
      const device = audio.devices.find((d) => d.kind === 'audioinput' && d.deviceId === deviceId);
      if (!pending) throw new Error('no deferred microphone request');
      if (!device) pending.reject(Object.assign(new Error('device vanished'), { name: 'NotFoundError' }));
      else pending.resolve(streamFor(device));
    },
    setLevel(v) { audio.level = v; },
    state: audio,
    micPending: () => !!audio.pendingMic,
    streams: () => audio.streams.map((s) => ({ deviceId: s.deviceId, label: s.track.label, stopped: s.track.stopCalls, ended: s.track._ended })),
  };
  class FakeAudioContext {
    constructor(opts = {}) { this.sampleRate = opts.sampleRate || 48000; this.state = 'running'; this.destination = {}; this.currentTime = 1; audio.contexts.push(this); }
    createMediaStreamSource(stream) { return { stream, connect() {}, disconnect() {} }; }
    createScriptProcessor() { return { connect() {}, disconnect() {}, onaudioprocess: null }; }
    createGain() { return { gain: { value: 0 }, connect() {}, disconnect() {} }; }
    createAnalyser() {
      const a = { _fft: 1024, connect() {}, disconnect() {}, getFloatTimeDomainData(arr) { arr.fill(audio.level); } };
      Object.defineProperty(a, 'fftSize', { get() { return this._fft; }, set(v) { this._fft = v; } });
      return a;
    }
    createBuffer(ch, len, rate) { return { duration: len / rate, copyToChannel() {} }; }
    createBufferSource() { return { connect() {}, disconnect() {}, start() {}, stop() {} }; }
    async setSinkId(id) {
      audio.sinkCalls.push(id);
      if (audio.failSink && id === audio.failSink) throw Object.assign(new Error('sink missing'), { name: 'NotFoundError' });
      this.sinkId = id;
      audio.sink = id;
    }
    getOutputTimestamp() { return { contextTime: this.currentTime, performanceTime: performance.now() }; }
    resume() { return Promise.resolve(); }
    close() { this.closed = true; return Promise.resolve(); }
  }
  window.AudioContext = FakeAudioContext;
}

async function open(lang, theme, size) {
  const u = await openUi({
    channel: process.env.PLINTH_BROWSER || 'msedge',
    viewport: { width: size[0], height: size[1] },
    hash: '#/live',
    seed,
    args: ['--disable-gpu'],
  });
  await u.lang(lang);
  await u.theme(theme);
  await u.page.waitForSelector('#live-start-btn');
  await u.page.waitForTimeout(200);
  return u;
}

const shots = [];
async function shot(u, name) {
  await u.page.waitForTimeout(120);
  await u.page.screenshot({ path: resolve(out, `${name}.png`) });
  shots.push(name);
}

async function openPanel(u) {
  if (!(await u.page.locator('#live-audio-panel:not([hidden])').count())) await u.page.click('#live-audio-btn');
  await u.page.waitForSelector('#live-audio-panel:not([hidden])');
  await u.page.waitForSelector('#live-audio-mic option', { state: 'attached' });
}

async function dockMetrics(page, selector) {
  return page.locator(selector).evaluate((el) => {
    const icon = el.querySelector('.live-dock-icon');
    const s = icon ? getComputedStyle(icon) : null;
    const ir = icon?.getBoundingClientRect();
    const lbl = el.querySelector('.live-dock-label');
    const lr = lbl?.getBoundingClientRect();
    return {
      dockClass: el.classList.contains('live-dock-btn'),
      border: s ? parseFloat(s.borderTopWidth) : 0,
      icon: ir ? { w: ir.width, h: ir.height, top: ir.top, bottom: ir.bottom } : null,
      label: lr ? { top: lr.top, bottom: lr.bottom, w: lr.width, h: lr.height, text: lbl.textContent } : null,
      text: el.innerText.trim(),
    };
  });
}

function assertSameDockCircle(audio, neighbour, label) {
  assert.equal(audio.dockClass, true, `${label}: Audio uses the shared dock button class`);
  assert.ok(audio.border > 0, `${label}: Audio circle has the same framed circle as its neighbours`);
  assert.ok(audio.icon && neighbour.icon, `${label}: dock circles exist`);
  assert.ok(Math.abs(audio.icon.w - neighbour.icon.w) < 0.5 && Math.abs(audio.icon.h - neighbour.icon.h) < 0.5, `${label}: circle size matches neighbour: ${JSON.stringify({ a: audio.icon, b: neighbour.icon })}`);
  assert.ok(Math.abs(audio.icon.top - neighbour.icon.top) < 1, `${label}: circle top matches neighbour: ${JSON.stringify({ a: audio.icon, b: neighbour.icon })}`);
  const shown = (m) => !!m.label && m.label.w > 1 && m.label.h > 1;
  assert.equal(shown(audio), shown(neighbour), `${label}: label visibility matches neighbour`);
  if (shown(neighbour)) {
    assert.ok(audio.label.top >= audio.icon.bottom - 1, `${label}: label sits under the circle`);
    assert.ok(Math.abs(audio.label.top - neighbour.label.top) < 1, `${label}: label baseline matches neighbour: ${JSON.stringify({ a: audio.label, b: neighbour.label })}`);
  }
}

async function panelGeometry(page) {
  return page.evaluate(() => {
    const panel = document.querySelector('#live-audio-panel');
    const room = document.querySelector('.live-room');
    const head = panel?.querySelector('.live-audio-head');
    const title = panel?.querySelector('#live-audio-title');
    const close = panel?.querySelector('[data-action="live-audio-close"]');
    const body = panel?.querySelector('.live-audio-body');
    if (!panel || !room || !head || !title || !close || !body) return null;
    const pr = panel.getBoundingClientRect();
    const rr = room.getBoundingClientRect();
    const hr = head.getBoundingClientRect();
    const tr = title.getBoundingClientRect();
    const cr = close.getBoundingClientRect();
    const hit = document.elementFromPoint(cr.left + cr.width / 2, cr.top + cr.height / 2);
    return {
      shown: !panel.hidden,
      panel: { top: pr.top, bottom: pr.bottom, left: pr.left, right: pr.right, width: pr.width, height: pr.height },
      room: { top: rr.top, bottom: rr.bottom, left: rr.left, right: rr.right },
      head: { top: hr.top, bottom: hr.bottom, height: hr.height },
      title: { text: title.textContent.trim(), top: tr.top, bottom: tr.bottom, width: tr.width, height: tr.height },
      close: { top: cr.top, bottom: cr.bottom, left: cr.left, right: cr.right },
      closeHit: hit?.closest?.('[data-action="live-audio-close"]') === close,
      panelOverflowY: getComputedStyle(panel).overflowY,
      bodyOverflowY: getComputedStyle(body).overflowY,
      bodyClient: body.clientHeight,
      bodyScroll: body.scrollHeight,
      panelClient: panel.clientHeight,
      panelScroll: panel.scrollHeight,
      maxHeight: getComputedStyle(panel).maxHeight,
    };
  });
}

function assertPanelFits(fit, label) {
  assert.ok(fit, `${label}: audio panel exists`);
  assert.equal(fit.shown, true, `${label}: panel visible`);
  assert.ok(fit.panel.top >= fit.room.top - 1 && fit.panel.bottom <= fit.room.bottom + 1 && fit.panel.left >= fit.room.left - 1 && fit.panel.right <= fit.room.right + 1, `${label}: panel fits inside the visible Live card: ${JSON.stringify({ panel: fit.panel, room: fit.room })}`);
  assert.ok(fit.head.height > 0 && fit.head.top >= fit.panel.top - 1 && fit.head.bottom <= fit.panel.bottom + 1, `${label}: header stays inside the panel: ${JSON.stringify(fit.head)}`);
  assert.ok(fit.title.width > 0 && fit.title.height > 0 && fit.title.text.length > 0, `${label}: panel title is readable: ${JSON.stringify(fit.title)}`);
  assert.ok(fit.close.top >= fit.panel.top - 1 && fit.close.bottom <= fit.panel.bottom + 1 && fit.close.left >= fit.panel.left - 1 && fit.close.right <= fit.panel.right + 1, `${label}: close control stays inside the panel: ${JSON.stringify(fit.close)}`);
  assert.equal(fit.closeHit, true, `${label}: close control is clickable`);
  assert.equal(fit.panelOverflowY, 'hidden', `${label}: panel itself does not scroll`);
  assert.equal(fit.bodyOverflowY, 'auto', `${label}: panel body scrolls`);
  assert.ok(fit.panelScroll <= fit.panelClient + 1, `${label}: panel scroll height equals its capped height`);
}

async function assertPanelScrolls(page, label, { requireOverflow = false } = {}) {
  const res = await page.evaluate(() => {
    const panel = document.querySelector('#live-audio-panel');
    const head = panel.querySelector('.live-audio-head');
    const close = panel.querySelector('[data-action="live-audio-close"]');
    const body = panel.querySelector('.live-audio-body');
    const headBefore = head.getBoundingClientRect().top;
    const closeBefore = close.getBoundingClientRect();
    const before = body.scrollTop;
    body.scrollTop = body.scrollHeight;
    const after = body.scrollTop;
    const headAfter = head.getBoundingClientRect().top;
    const closeAfter = close.getBoundingClientRect();
    const hit = document.elementFromPoint(closeAfter.left + closeAfter.width / 2, closeAfter.top + closeAfter.height / 2);
    return {
      scrollable: body.scrollHeight > body.clientHeight + 1,
      before,
      after,
      headFixed: Math.abs(headAfter - headBefore) < 0.5,
      closeFixed: Math.abs(closeAfter.top - closeBefore.top) < 0.5,
      closeHit: hit?.closest?.('[data-action="live-audio-close"]') === close,
    };
  });
  if (requireOverflow) assert.equal(res.scrollable, true, `${label}: body overflows at 720x400: ${JSON.stringify(res)}`);
  if (res.scrollable) assert.ok(res.after > res.before, `${label}: body scrolls: ${JSON.stringify(res)}`);
  else assert.equal(res.after, res.before, `${label}: body does not scroll when it fits: ${JSON.stringify(res)}`);
  assert.equal(res.headFixed, true, `${label}: header stays fixed while the body scrolls`);
  assert.equal(res.closeFixed, true, `${label}: close control stays fixed while the body scrolls`);
  assert.equal(res.closeHit, true, `${label}: close control stays clickable while the body scrolls`);
}

async function focusByKeyboard(page, selector) {
  await page.evaluate((sel) => {
    const el = document.querySelector(sel);
    const prev = el?.id === 'live-audio-speaker'
      ? document.querySelector('#live-audio-mic')
      : document.querySelector('#live-audio-panel [data-action="live-audio-close"]');
    prev?.focus();
  }, selector);
  await page.keyboard.press('Tab');
  await page.waitForFunction((sel) => {
    const el = document.querySelector(sel);
    if (!el || document.activeElement !== el || !el.matches(':focus-visible')) return false;
    const anims = el.getAnimations?.() || [];
    return anims.every((a) => a.playState === 'finished') && parseFloat(getComputedStyle(el).outlineOffset) < 0;
  }, selector, { timeout: 2000 });
}

async function assertPanelFocusRings(page, label) {
  for (const selector of ['#live-audio-mic', '#live-audio-speaker']) {
    await focusByKeyboard(page, selector);
    const info = await page.evaluate((sel) => {
      const el = document.querySelector(sel);
      const body = el.closest('.live-audio-body');
      const s = getComputedStyle(el);
      const r = el.getBoundingClientRect();
      const br = body.getBoundingClientRect();
      const width = parseFloat(s.outlineWidth) || 0;
      const offset = parseFloat(s.outlineOffset) || 0;
      return {
        id: el.id,
        focusVisible: el.matches(':focus-visible'),
        style: s.outlineStyle,
        color: s.outlineColor,
        borderColor: s.borderTopColor,
        width,
        offset,
        ringInsideControl: offset < 0 && offset + width <= 0,
        rect: { left: r.left, right: r.right, top: r.top, bottom: r.bottom },
        body: { left: br.left, right: br.right, top: br.top, bottom: br.bottom },
      };
    }, selector);
    assert.equal(info.focusVisible, true, `${label}: ${selector} is keyboard focused`);
    assert.equal(info.style, 'solid', `${label}: ${selector} has a solid focus ring`);
    assert.ok(info.width > 0 && info.ringInsideControl, `${label}: ${selector} ring is drawn inset so the scroll container cannot clip it: ${JSON.stringify(info)}`);
    assert.equal(info.color, info.borderColor, `${label}: ${selector} focus ring uses the ink color on pebble: ${JSON.stringify(info)}`);
    assert.ok(info.rect.left >= info.body.left - 0.5 && info.rect.right <= info.body.right + 0.5 && info.rect.top >= info.body.top - 0.5 && info.rect.bottom <= info.body.bottom + 0.5, `${label}: ${selector} sits inside the scroll body: ${JSON.stringify(info)}`);
  }
  await focusByKeyboard(page, '#live-audio-mic');
  await page.evaluate(() => { const body = document.querySelector('#live-audio-panel .live-audio-body'); if (body) body.scrollTop = 0; });
}

/* 1. idle: one framed button in the dock, panel opens with devices and a live meter */
{
  const u = await open('en', 'light', [1280, 800]);
  assert.equal(await u.page.locator('#live-audio-btn').isVisible(), true, 'audio button visible while idle');
  assertSameDockCircle(await dockMetrics(u.page, '#live-audio-btn'), await dockMetrics(u.page, '#live-cam-btn'), 'idle en');
  await openPanel(u);
  const selectStyle = await u.page.locator('#live-audio-mic').evaluate((el) => {
    const s = getComputedStyle(el);
    return { overflow: s.overflowX, textOverflow: s.textOverflow, whiteSpace: s.whiteSpace };
  });
  assert.equal(selectStyle.textOverflow, 'ellipsis', 'long device names end with an ellipsis');
  assert.ok(['hidden', 'clip'].includes(selectStyle.overflow), `clip overflow: ${selectStyle.overflow}`);
  assert.equal(selectStyle.whiteSpace, 'nowrap');
  const opts = await u.page.locator('#live-audio-mic option').allInnerTexts();
  assert.ok(opts.length >= 4, `mic options: ${opts}`);
  assert.ok(opts.some((x) => x.includes('Realtek')) && opts.some((x) => x.includes('Plantronics')));
  const spkOpts = await u.page.locator('#live-audio-speaker option').allInnerTexts();
  assert.ok(spkOpts.some((x) => x.includes('FIIO')) && spkOpts.some((x) => x.includes('Realtek')));
  await u.page.waitForFunction(() => Number(document.querySelector('#live-audio-level')?.getAttribute('aria-valuenow') || 0) > 20);
  const level1 = Number(await u.page.locator('#live-audio-level').getAttribute('aria-valuenow'));
  await u.page.evaluate(() => { window.__audioState.level = 0; });
  await u.page.waitForFunction((prev) => Number(document.querySelector('#live-audio-level')?.getAttribute('aria-valuenow') || 0) < prev, level1);
  await u.page.evaluate(() => { window.__audioState.level = 0.12; });
  await u.page.waitForFunction(() => Number(document.querySelector('#live-audio-level')?.getAttribute('aria-valuenow') || 0) > 20);
  await shot(u, '01-idle-panel-en-light');
  // built-in mic + speakers with no leak -> no dot and no status row (a name guess is not a problem)
  await u.page.selectOption('#live-audio-mic', 'mic-a');
  await u.page.selectOption('#live-audio-speaker', 'spk-a');
  await u.page.waitForFunction(() => document.querySelector('#live-audio-mark')?.hidden === true && document.querySelector('#live-audio-echo')?.hidden === true);
  assert.equal(await u.page.locator('#live-audio-mark').isVisible(), false);
  await shot(u, '02-idle-speakers-no-leak-en-light');
  // headset mic or headphones -> no mark
  await u.page.selectOption('#live-audio-mic', 'mic-b');
  await u.page.waitForFunction(() => document.querySelector('#live-audio-mark')?.hidden === true && document.querySelector('#live-audio-echo')?.hidden === true);
  await u.page.selectOption('#live-audio-mic', 'mic-a');
  await u.page.selectOption('#live-audio-speaker', 'spk-b');
  await u.page.waitForFunction(() => document.querySelector('#live-audio-mark')?.hidden === true && document.querySelector('#live-audio-echo')?.hidden === true);
  await shot(u, '03-idle-headphones-no-mark-en-light');
  // remember choices across a reload
  await u.page.selectOption('#live-audio-mic', 'mic-b');
  await u.page.selectOption('#live-audio-speaker', 'spk-b');
  const stored = await u.page.evaluate(() => JSON.parse(localStorage.getItem('plinth.live.audio') || '{}'));
  assert.equal(stored.input?.deviceId, 'mic-b');
  assert.equal(stored.output?.deviceId, 'spk-b');
  await u.page.reload();
  await u.page.waitForSelector('#live-start-btn');
  await openPanel(u);
  assert.equal(await u.page.locator('#live-audio-mic').inputValue(), 'mic-b');
  assert.equal(await u.page.locator('#live-audio-speaker').inputValue(), 'spk-b');
  // close on Escape and outside click
  await u.page.keyboard.press('Escape');
  await u.page.waitForFunction(() => document.querySelector('#live-audio-panel')?.hidden === true);
  await u.page.click('#live-audio-btn');
  await u.page.waitForSelector('#live-audio-panel:not([hidden])');
  await u.page.click('.live-top-actions');
  await u.page.waitForFunction(() => document.querySelector('#live-audio-panel')?.hidden === true);
  u.done();
  await u.browser.close();
}

/* 1b. idle probe follows devices and stops when the panel closes or the page is left */
{
  const u = await open('en', 'light', [1280, 800]);
  await openPanel(u);
  await u.page.waitForFunction(() => window.__audioDevices.streams().some((s) => s.deviceId === 'mic-a' && s.stopped === 0));
  await u.page.selectOption('#live-audio-mic', 'mic-b');
  await u.page.waitForFunction(() => window.__audioDevices.streams().some((s) => s.deviceId === 'mic-b' && s.stopped === 0));
  const afterSwitch = await u.page.evaluate(() => window.__audioDevices.streams());
  assert.ok(afterSwitch.some((s) => s.deviceId === 'mic-a' && s.stopped >= 1), 'old probe is closed after switching microphone');
  // unplug the selected microphone while the idle panel is open -> probe replaces it with the default
  await u.page.evaluate(() => window.__audioDevices.remove('mic-b'));
  await u.page.waitForFunction(() => window.__audioDevices.streams().filter((s) => s.deviceId === 'mic-b').every((s) => s.stopped >= 1));
  await u.page.waitForFunction(() => window.__audioDevices.streams().some((s) => s.deviceId === 'mic-a' && s.stopped === 0));
  await u.page.keyboard.press('Escape');
  await u.page.waitForFunction(() => document.querySelector('#live-audio-panel')?.hidden === true);
  await u.page.waitForFunction(() => window.__audioDevices.streams().every((s) => s.stopped >= 1));
  // reopen and leave the page -> probe stops
  await openPanel(u);
  await u.page.waitForFunction(() => window.__audioDevices.streams().some((s) => s.stopped === 0));
  await u.page.evaluate(() => { location.hash = '#/chat'; });
  await u.page.waitForFunction(() => window.__audioDevices.streams().every((s) => s.stopped >= 1));
  u.done();
  await u.browser.close();
}

/* 2. zh dark + narrow panel */
{
  const u = await open('zh-CN', 'dark', [1280, 800]);
  await openPanel(u);
  await u.page.selectOption('#live-audio-mic', 'mic-a');
  await u.page.selectOption('#live-audio-speaker', 'spk-a');
  await u.page.waitForFunction(() => document.querySelector('#live-audio-mark')?.hidden === true && document.querySelector('#live-audio-echo')?.hidden === true);
  await shot(u, '04-idle-panel-zh-dark');
  u.done();
  await u.browser.close();
}
{
  const u = await open('en', 'light', [720, 400]);
  await openPanel(u);
  await u.page.selectOption('#live-audio-mic', 'mic-a');
  await u.page.selectOption('#live-audio-speaker', 'spk-a');
  assertSameDockCircle(await dockMetrics(u.page, '#live-audio-btn'), await dockMetrics(u.page, '#live-cam-btn'), 'idle narrow');
  const box = await u.page.locator('#live-audio-panel').boundingBox();
  assert.ok(box && box.x >= 0 && box.y >= 0 && box.x + box.width <= 720 && box.y + box.height <= 400, `panel inside narrow window: ${JSON.stringify(box)}`);
  await assertPanelFocusRings(u.page, 'idle narrow en');
  const fit = await panelGeometry(u.page);
  assertPanelFits(fit, 'idle narrow en');
  await shot(u, '05-idle-panel-narrow-en-light');
  await assertPanelScrolls(u.page, 'idle narrow en');
  await u.page.keyboard.press('Escape');
  const noScroll = await u.page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1);
  assert.equal(noScroll, true, 'no horizontal overflow');
  u.done();
  await u.browser.close();
}

/* 3. in-call: button stays in the controls, switch mic/speaker without restarting the call */
{
  const u = await open('en', 'light', [1280, 800]);
  await openPanel(u);
  await u.page.selectOption('#live-audio-mic', 'mic-a');
  await u.page.selectOption('#live-audio-speaker', 'spk-a');
  await u.page.keyboard.press('Escape');
  await u.page.waitForFunction(() => document.querySelector('#live-audio-panel')?.hidden === true);
  await u.page.click('#live-start-btn');
  await u.page.waitForFunction(() => window.__plinth && document.querySelector('#live-stage')?.dataset.active === 'true' && document.querySelector('#live-badge')?.hidden === false);
  await u.page.waitForTimeout(150);
  assert.equal(await u.page.locator('#live-audio-btn').isVisible(), true, 'audio button visible in call');
  assertSameDockCircle(await dockMetrics(u.page, '#live-audio-btn'), await dockMetrics(u.page, '#live-cam-btn'), 'in-call en');
  await u.page.evaluate(() => { window.__audioState.level = 0.18; });
  await openPanel(u);
  await u.page.waitForFunction(() => document.querySelector('#live-audio-mark')?.hidden === true && document.querySelector('#live-audio-echo')?.hidden === true);
  await u.page.waitForFunction(() => Number(document.querySelector('#live-audio-level')?.getAttribute('aria-valuenow') || 0) > 15);
  await shot(u, '06-incall-panel-en-light');
  const starts = await u.page.evaluate(() => window.__mockLive.starts);
  const beforeStreams = await u.page.evaluate(() => window.__audioDevices.streams());
  // switch microphone mid-call: old stream stops, new opens, session is not restarted
  await u.page.selectOption('#live-audio-mic', 'mic-b');
  await u.page.waitForFunction(() => window.__audioDevices.streams().some((s) => s.deviceId === 'mic-b' && s.stopped === 0));
  await u.page.waitForTimeout(150);
  const afterMic = await u.page.evaluate(() => ({ starts: window.__mockLive.starts, streams: window.__audioDevices.streams(), active: document.querySelector('#live-stage')?.classList.contains('is-live') }));
  assert.equal(afterMic.starts, starts, 'switching microphone does not restart the call');
  assert.equal(afterMic.active, true);
  assert.ok(afterMic.streams.some((s) => s.deviceId === 'mic-a' && s.stopped >= 1), 'old mic stream stopped');
  // switch speaker mid-call: sink moves without clearing playback/call
  await u.page.selectOption('#live-audio-speaker', 'spk-b');
  await u.page.waitForFunction(() => window.__audioState.sink === 'spk-b');
  assert.equal(await u.page.evaluate(() => window.__mockLive.starts), starts);
  // headphones now -> mark disappears
  await u.page.waitForFunction(() => document.querySelector('#live-audio-mark')?.hidden === true);
  await shot(u, '07-incall-switched-en-light');
  // speaker disappears mid-call -> fall back to system default and keep the call
  await u.page.selectOption('#live-audio-speaker', 'spk-a');
  await u.page.waitForFunction(() => window.__audioState.sink === 'spk-a');
  await u.page.evaluate(() => window.__audioDevices.remove('spk-a'));
  await u.page.waitForFunction(() => window.__audioState.sink === '');
  await u.page.waitForSelector('#live-audio-speaker-note:not([hidden])');
  assert.match(await u.page.locator('#live-audio-speaker-note').innerText(), /not connected/i);
  assert.equal(await u.page.locator('#live-stage').evaluate((el) => el.classList.contains('is-live')), true, 'call survives speaker loss');
  // microphone disappears mid-call -> fall back to default, call survives
  await u.page.selectOption('#live-audio-mic', 'mic-a');
  await u.page.waitForFunction(() => !document.querySelector('#live-audio-mic')?.disabled);
  await u.page.evaluate(() => window.__audioDevices.remove('mic-a'));
  await u.page.waitForFunction(() => window.__audioDevices.streams().some((s) => s.deviceId === 'mic-a' && s.stopped >= 1));
  await u.page.waitForSelector('#live-audio-mic-note:not([hidden])');
  assert.equal(await u.page.locator('#live-stage').evaluate((el) => el.classList.contains('is-live')), true, 'call survives microphone loss');
  assert.equal(await u.page.evaluate(() => window.__mockLive.starts), starts, 'fallback does not restart the call');
  await shot(u, '08-incall-device-lost-en-light');
  // device returns -> chosen device is used again
  await u.page.evaluate(() => {
    window.__audioDevices.add({ kind: 'audiooutput', deviceId: 'spk-a', label: 'Speakers (Realtek USB2.0 Audio)', groupId: 'g1' });
    window.__audioDevices.add({ kind: 'audioinput', deviceId: 'mic-a', label: 'Microphone (Realtek(R) Audio)', groupId: 'g1' });
  });
  await u.page.waitForFunction(() => window.__audioState.sink === 'spk-a');
  await u.page.waitForFunction(() => window.__audioDevices.streams().filter((s) => s.deviceId === 'mic-a').length >= 2);
  await u.page.waitForFunction(() => document.querySelector('#live-audio-speaker-note')?.hidden === true && document.querySelector('#live-audio-mic-note')?.hidden === true);
  await shot(u, '09-incall-restored-en-light');
  u.done();
  await u.browser.close();
}

/* 3b. system default microphone unplugged and replugged during a call */
{
  const u = await open('en', 'light', [1280, 800]);
  await openPanel(u);
  await u.page.selectOption('#live-audio-mic', '');
  await u.page.selectOption('#live-audio-speaker', 'spk-a');
  await u.page.keyboard.press('Escape');
  await u.page.waitForFunction(() => document.querySelector('#live-audio-panel')?.hidden === true);
  await u.page.click('#live-start-btn');
  await u.page.waitForFunction(() => document.querySelector('#live-stage')?.classList.contains('is-live') === true);
  await u.page.waitForFunction(() => window.__audioDevices.streams().some((s) => s.deviceId === 'mic-a' && s.stopped === 0));
  const before = await u.page.evaluate(() => window.__audioDevices.streams().filter((s) => s.deviceId === 'mic-a').length);
  const starts = await u.page.evaluate(() => window.__mockLive.starts);
  await u.page.evaluate(() => { window.__audioDevices.remove('mic-a'); window.__audioDevices.remove('mic-b'); window.__audioDevices.remove('mic-usb'); });
  await u.page.waitForFunction(() => window.__mockLive.typing.includes(true));
  assert.equal(await u.page.locator('#live-stage').evaluate((el) => el.classList.contains('is-live')), true, 'call stays active while no microphone remains');
  await u.page.evaluate(() => window.__audioDevices.add({ kind: 'audioinput', deviceId: 'mic-a', label: 'Microphone (Realtek(R) Audio)', groupId: 'g1' }));
  await u.page.waitForFunction((n) => window.__audioDevices.streams().filter((s) => s.deviceId === 'mic-a').length >= n + 1 && window.__audioDevices.streams().some((s) => s.deviceId === 'mic-a' && s.stopped === 0), before);
  await u.page.waitForFunction(() => window.__mockLive.typing.at(-1) === false);
  assert.equal(await u.page.evaluate(() => window.__mockLive.starts), starts, 'reconnect does not restart the call');
  u.done();
  await u.browser.close();
}

/* 3c. a replaced choice is not restored when the old device returns */
{
  const u = await open('en', 'light', [1280, 800]);
  await openPanel(u);
  await u.page.selectOption('#live-audio-mic', 'mic-b');
  await u.page.selectOption('#live-audio-speaker', 'spk-b');
  await u.page.keyboard.press('Escape');
  await u.page.waitForFunction(() => document.querySelector('#live-audio-panel')?.hidden === true);
  await u.page.click('#live-start-btn');
  await u.page.waitForFunction(() => document.querySelector('#live-stage')?.classList.contains('is-live') === true);
  await u.page.evaluate(() => { window.__audioDevices.remove('mic-b'); window.__audioDevices.remove('spk-b'); });
  await u.page.waitForFunction(() => window.__audioDevices.streams().some((s) => s.deviceId === 'mic-a' && s.stopped === 0));
  await u.page.waitForFunction(() => window.__audioState.sink === '');
  await openPanel(u);
  // Choose the system defaults explicitly while the old choices are still missing.
  await u.page.selectOption('#live-audio-mic', '');
  await u.page.selectOption('#live-audio-speaker', '');
  const saved = await u.page.evaluate(() => JSON.parse(localStorage.getItem('plinth.live.audio') || '{}'));
  assert.equal(saved.input, undefined);
  assert.equal(saved.output, undefined);
  // The old devices return: the explicit default choices must win, not the old saved devices.
  await u.page.evaluate(() => {
    window.__audioDevices.add({ kind: 'audiooutput', deviceId: 'spk-b', label: 'Headphones (FIIO KA13)', groupId: 'g4' });
    window.__audioDevices.add({ kind: 'audioinput', deviceId: 'mic-b', label: 'Headset Microphone (Plantronics)', groupId: 'g2' });
  });
  await u.page.waitForTimeout(350);
  const state = await u.page.evaluate(() => ({
    sink: window.__audioState.sink,
    mic: document.querySelector('#live-audio-mic')?.value,
    speaker: document.querySelector('#live-audio-speaker')?.value,
    active: [...document.querySelectorAll('#live-audio-mic option')].some((o) => o.value === 'mic-b'),
  }));
  assert.equal(state.sink, '', 'old headphones are not restored after choosing system default');
  assert.equal(state.mic, '', 'old headset mic is not restored after choosing system default');
  assert.equal(state.speaker, '', 'speaker select stays on system default');
  assert.equal(await u.page.evaluate(() => window.__audioDevices.streams().some((s) => s.deviceId === 'mic-b' && s.stopped === 0)), false, 'no new stream opens on the returned old mic');
  u.done();
  await u.browser.close();
}

/* 3d. two endpoints with the same name stay distinguishable and never restore the wrong one */
{
  const u = await open('en', 'light', [1280, 800]);
  await u.page.evaluate(() => {
    window.__audioDevices.add({ kind: 'audioinput', deviceId: 'mic-a2', label: 'Microphone (Realtek(R) Audio)', groupId: 'g1' });
    window.__audioDevices.add({ kind: 'audiooutput', deviceId: 'spk-a2', label: 'Speakers (Realtek USB2.0 Audio)', groupId: 'g1' });
  });
  await openPanel(u);
  const micTexts = await u.page.locator('#live-audio-mic option').allInnerTexts();
  const spkTexts = await u.page.locator('#live-audio-speaker option').allInnerTexts();
  assert.ok(micTexts.some((x) => x.includes('Microphone (Realtek(R) Audio) (1)')) && micTexts.some((x) => x.includes('Microphone (Realtek(R) Audio) (2)')), `duplicate mic names are numbered: ${JSON.stringify(micTexts)}`);
  assert.ok(spkTexts.some((x) => x.includes('Speakers (Realtek USB2.0 Audio) (1)')) && spkTexts.some((x) => x.includes('Speakers (Realtek USB2.0 Audio) (2)')), `duplicate speaker names are numbered: ${JSON.stringify(spkTexts)}`);
  await u.page.selectOption('#live-audio-mic', 'mic-a2');
  await u.page.selectOption('#live-audio-speaker', 'spk-a2');
  const dupPrefs = await u.page.evaluate(() => JSON.parse(localStorage.getItem('plinth.live.audio') || '{}'));
  assert.equal(dupPrefs.input?.deviceId, 'mic-a2');
  assert.equal(dupPrefs.input?.ambiguous, true, 'a choice with a shared name records that label fallback would be ambiguous');
  assert.equal(dupPrefs.output?.deviceId, 'spk-a2');
  assert.equal(dupPrefs.output?.ambiguous, true);
  await shot(u, '12-idle-duplicate-names-en-light');
  await u.page.keyboard.press('Escape');
  await u.page.waitForFunction(() => document.querySelector('#live-audio-panel')?.hidden === true);
  await u.page.click('#live-start-btn');
  await u.page.waitForFunction(() => document.querySelector('#live-stage')?.classList.contains('is-live') === true);
  await u.page.waitForFunction(() => window.__audioDevices.streams().some((s) => s.deviceId === 'mic-a2' && s.stopped === 0));
  await u.page.waitForFunction(() => window.__audioState.sink === 'spk-a2');
  // The selected duplicates disappear while the same-named originals stay connected.
  await u.page.evaluate(() => { window.__audioDevices.remove('mic-a2'); window.__audioDevices.remove('spk-a2'); });
  await u.page.waitForFunction(() => window.__audioState.sink === '');
  await u.page.waitForFunction(() => window.__audioDevices.streams().some((s) => s.deviceId === 'mic-a' && s.stopped === 0));
  await openPanel(u);
  assert.match(await u.page.locator('#live-audio-mic-note').innerText(), /Not connected/i);
  assert.match(await u.page.locator('#live-audio-speaker-note').innerText(), /Not connected/i);
  assert.equal(await u.page.evaluate(() => window.__audioState.sink), '', 'the same-named original speaker is not substituted');
  // The selected duplicates return: their own ids are restored, not the same-named originals.
  await u.page.evaluate(() => {
    window.__audioDevices.add({ kind: 'audiooutput', deviceId: 'spk-a2', label: 'Speakers (Realtek USB2.0 Audio)', groupId: 'g1' });
    window.__audioDevices.add({ kind: 'audioinput', deviceId: 'mic-a2', label: 'Microphone (Realtek(R) Audio)', groupId: 'g1' });
  });
  await u.page.waitForFunction(() => window.__audioState.sink === 'spk-a2');
  await u.page.waitForFunction(() => window.__audioDevices.streams().filter((s) => s.deviceId === 'mic-a2' && s.stopped === 0).length >= 1);
  assert.equal(await u.page.locator('#live-audio-mic').inputValue(), 'mic-a2');
  assert.equal(await u.page.locator('#live-audio-speaker').inputValue(), 'spk-a2');
  assert.equal(await u.page.locator('#live-stage').evaluate((el) => el.classList.contains('is-live')), true);
  u.done();
  await u.browser.close();
}

/* 3e. microphone selection changed while capture startup is pending */
{
  const u = await open('en', 'light', [1280, 800]);
  await openPanel(u);
  await u.page.selectOption('#live-audio-mic', 'mic-a');
  await u.page.selectOption('#live-audio-speaker', 'spk-a');
  await u.page.keyboard.press('Escape');
  await u.page.waitForFunction(() => document.querySelector('#live-audio-panel')?.hidden === true);
  await u.page.evaluate(() => window.__audioDevices.deferNextMic());
  await u.page.click('#live-start-btn');
  await u.page.waitForFunction(() => window.__audioDevices.micPending());
  // Pick another microphone while the startup capture is still awaiting permission.
  await openPanel(u);
  await u.page.selectOption('#live-audio-mic', 'mic-b');
  await u.page.waitForFunction(() => document.querySelector('#live-audio-mic')?.value === 'mic-b');
  // Startup finishes with the old mic-a stream; it must reconcile to the chosen mic-b.
  await u.page.evaluate(() => window.__audioDevices.releaseMic('mic-a'));
  await u.page.waitForFunction(() => window.__mockLive.starts === 1);
  await u.page.waitForFunction(() => window.__audioDevices.streams().some((s) => s.deviceId === 'mic-b' && s.stopped === 0));
  await u.page.waitForFunction(() => window.__audioDevices.streams().some((s) => s.deviceId === 'mic-a' && s.stopped >= 1));
  assert.equal(await u.page.locator('#live-audio-mic').inputValue(), 'mic-b');
  const saved = await u.page.evaluate(() => JSON.parse(localStorage.getItem('plinth.live.audio') || '{}'));
  assert.equal(saved.input?.deviceId, 'mic-b');
  assert.equal(await u.page.locator('#live-stage').evaluate((el) => el.classList.contains('is-live')), true);
  u.done();
  await u.browser.close();
}

/* 3f. a saved microphone id that rotated is reconciled after permission resolves its label */
{
  const u = await open('en', 'light', [1280, 800]);
  await u.page.evaluate(() => {
    localStorage.setItem('plinth.live.audio', JSON.stringify({
      v: 1,
      input: { deviceId: 'old-usb', label: 'Microphone (BY-CM1)' },
      output: { deviceId: 'spk-a', label: 'Speakers (Realtek USB2.0 Audio)' },
    }));
    localStorage.setItem('__hideLabels', '1');
  });
  await u.page.reload();
  await u.page.waitForSelector('#live-start-btn');
  await u.page.waitForTimeout(200);
  await u.page.click('#live-start-btn');
  await u.page.waitForFunction(() => window.__mockLive.starts === 1);
  await u.page.waitForFunction(() => window.__audioDevices.streams().some((s) => s.deviceId === 'mic-usb' && s.stopped === 0));
  await u.page.waitForFunction(() => window.__audioDevices.streams().some((s) => s.deviceId === 'mic-a' && s.stopped >= 1));
  await openPanel(u);
  assert.equal(await u.page.locator('#live-audio-mic').inputValue(), 'mic-usb');
  const updated = await u.page.evaluate(() => JSON.parse(localStorage.getItem('plinth.live.audio') || '{}'));
  assert.equal(updated.input?.deviceId, 'mic-usb', 'the rotated id is saved back');
  assert.equal(await u.page.locator('#live-stage').evaluate((el) => el.classList.contains('is-live')), true);
  u.done();
  await u.browser.close();
}

/* 4. zh dark in-call and narrow in-call */
{
  const u = await open('zh-CN', 'dark', [1280, 800]);
  await u.page.click('#live-start-btn');
  await u.page.waitForFunction(() => document.querySelector('#live-stage')?.dataset.active === 'true');
  await openPanel(u);
  await shot(u, '10-incall-panel-zh-dark');
  u.done();
  await u.browser.close();
}
{
  const u = await open('en', 'light', [720, 400]);
  await u.page.click('#live-start-btn');
  await u.page.waitForFunction(() => document.querySelector('#live-stage')?.dataset.active === 'true');
  await openPanel(u);
  await u.page.selectOption('#live-audio-mic', 'mic-a');
  await u.page.selectOption('#live-audio-speaker', 'spk-a');
  await u.page.waitForFunction(() => document.querySelector('#live-audio-echo')?.hidden === true);
  await assertPanelFocusRings(u.page, 'in-call narrow en');
  const fit = await panelGeometry(u.page);
  assertPanelFits(fit, 'in-call narrow en');
  await shot(u, '11-incall-panel-narrow-en-light');
  await assertPanelScrolls(u.page, 'in-call narrow en', { requireOverflow: true });
  u.done();
  await u.browser.close();
}

/* 4b. narrow zh dark idle and in-call: header + close visible and clickable, body scrolls */
{
  const u = await open('zh-CN', 'dark', [720, 400]);
  await openPanel(u);
  await u.page.selectOption('#live-audio-mic', 'mic-a');
  await u.page.selectOption('#live-audio-speaker', 'spk-a');
  await u.page.waitForFunction(() => document.querySelector('#live-audio-echo')?.hidden === true);
  await assertPanelFocusRings(u.page, 'idle narrow zh');
  const fit = await panelGeometry(u.page);
  assertPanelFits(fit, 'idle narrow zh');
  await shot(u, '13-idle-panel-narrow-zh-dark');
  await assertPanelScrolls(u.page, 'idle narrow zh');
  await u.page.locator('#live-audio-panel [data-action="live-audio-close"]').click();
  await u.page.waitForFunction(() => document.querySelector('#live-audio-panel')?.hidden === true);
  await u.page.click('#live-start-btn');
  await u.page.waitForFunction(() => document.querySelector('#live-stage')?.dataset.active === 'true');
  await openPanel(u);
  await u.page.selectOption('#live-audio-mic', 'mic-a');
  await u.page.selectOption('#live-audio-speaker', 'spk-a');
  await u.page.waitForFunction(() => document.querySelector('#live-audio-echo')?.hidden === true);
  await assertPanelFocusRings(u.page, 'in-call narrow zh');
  const callFit = await panelGeometry(u.page);
  assertPanelFits(callFit, 'in-call narrow zh');
  await shot(u, '14-incall-panel-narrow-zh-dark');
  await assertPanelScrolls(u.page, 'in-call narrow zh', { requireOverflow: true });
  u.done();
  await u.browser.close();
}

/* 4c. resizing down to 720x400 while the panel is open refits it inside the card */
{
  const u = await open('en', 'light', [1280, 800]);
  await openPanel(u);
  await u.page.setViewportSize({ width: 720, height: 400 });
  await u.page.waitForTimeout(180);
  await assertPanelFocusRings(u.page, 'resized idle to 720x400');
  const fit = await panelGeometry(u.page);
  assertPanelFits(fit, 'resized idle to 720x400');
  await assertPanelScrolls(u.page, 'resized idle to 720x400');
  await u.page.setViewportSize({ width: 1280, height: 800 });
  await u.page.waitForTimeout(180);
  const back = await panelGeometry(u.page);
  assertPanelFits(back, 'resized idle back to 1280x800');
  assert.ok(back.panel.height <= 352 + 1, `desktop cap restored: ${JSON.stringify(back.panel)}`);
  u.done();
  await u.browser.close();
}

/* 5. other Live popovers and sheets at 720x400 stay usable */
{
  const u = await open('en', 'light', [720, 400]);
  await u.page.click('[data-action="live-open-settings"]');
  await u.page.waitForSelector('#dlg-live-settings[open]');
  await u.page.waitForTimeout(150);
  const sheet = await u.page.evaluate(() => {
    const d = document.querySelector('#dlg-live-settings');
    const head = d.querySelector('.live-sheet-head');
    const close = d.querySelector('[data-action="dlg-close"]');
    const dr = d.getBoundingClientRect();
    const hr = head.getBoundingClientRect();
    const cr = close.getBoundingClientRect();
    const hit = document.elementFromPoint(cr.left + cr.width / 2, cr.top + cr.height / 2);
    return {
      dialog: { top: dr.top, bottom: dr.bottom, left: dr.left, right: dr.right },
      head: { top: hr.top, bottom: hr.bottom },
      close: { top: cr.top, bottom: cr.bottom, left: cr.left, right: cr.right },
      hit: hit?.closest?.('[data-action="dlg-close"]') === close,
      scrollable: d.scrollHeight > d.clientHeight + 1,
    };
  });
  assert.ok(sheet.dialog.top >= -1 && sheet.dialog.bottom <= 401 && sheet.dialog.left >= -1 && sheet.dialog.right <= 721, `settings sheet inside 720x400: ${JSON.stringify(sheet.dialog)}`);
  assert.ok(sheet.head.top >= -1 && sheet.close.top >= 0 && sheet.close.bottom <= 400 && sheet.hit, `settings sheet header/close visible and clickable: ${JSON.stringify(sheet)}`);
  assert.equal(sheet.scrollable, true, 'settings sheet scrolls on a short window');
  await u.page.evaluate(() => { const d = document.querySelector('#dlg-live-settings'); d.scrollTop = Math.min(d.scrollHeight, 240); });
  await u.page.waitForTimeout(80);
  const scrolled = await u.page.evaluate(() => {
    const d = document.querySelector('#dlg-live-settings');
    const close = d.querySelector('[data-action="dlg-close"]');
    const cr = close.getBoundingClientRect();
    const hit = document.elementFromPoint(cr.left + cr.width / 2, cr.top + cr.height / 2);
    return { top: d.scrollTop, closeTop: cr.top, closeBottom: cr.bottom, hit: hit?.closest?.('[data-action="dlg-close"]') === close };
  });
  assert.ok(scrolled.top > 0 && scrolled.closeTop >= 0 && scrolled.closeBottom <= 400 && scrolled.hit, `settings sheet close stays pinned while scrolling: ${JSON.stringify(scrolled)}`);
  // Info popover near the bottom of the sheet flips instead of opening below the viewport.
  const infoTarget = await u.page.evaluate(() => {
    const d = document.querySelector('#dlg-live-settings');
    const btns = [...d.querySelectorAll('.live-info-btn')];
    const idx = btns.findIndex((b) => b.getClientRects().length);
    const b = btns[idx];
    const br = b.getBoundingClientRect();
    d.scrollTop += br.top - 290;
    return { idx, label: b.getAttribute('aria-label') };
  });
  await u.page.locator('#dlg-live-settings .live-info-btn').nth(infoTarget.idx).click();
  await u.page.waitForSelector('#dlg-live-settings .live-info-card:not([hidden])');
  const info = await u.page.evaluate(() => {
    const d = document.querySelector('#dlg-live-settings');
    const head = d.querySelector('.live-sheet-head').getBoundingClientRect();
    const card = [...d.querySelectorAll('.live-info-card')].find((c) => !c.hidden);
    const r = card.getBoundingClientRect();
    const hit = document.elementFromPoint(r.left + Math.min(20, r.width / 2), r.top + Math.min(20, r.height / 2));
    return {
      card: { top: r.top, bottom: r.bottom, left: r.left, right: r.right },
      headBottom: head.bottom,
      dialog: { top: d.getBoundingClientRect().top, bottom: d.getBoundingClientRect().bottom },
      overflowY: getComputedStyle(card).overflowY,
      hit: hit?.closest?.('.live-info-card') === card,
      placement: card.dataset.placement,
    };
  });
  assert.ok(info.card.top >= info.headBottom - 1 && info.card.bottom <= info.dialog.bottom + 1 && info.card.left >= 0 && info.card.right <= 720, `settings info popover stays inside the visible sheet: ${JSON.stringify(info)}`);
  assert.equal(info.overflowY, 'auto', 'info popover scrolls when long');
  assert.equal(info.hit, true, 'settings info popover is clickable');
  await u.page.click('#dlg-live-settings [data-action="dlg-close"]');
  await u.page.waitForFunction(() => !document.querySelector('#dlg-live-settings')?.open);
  await u.page.click('[data-action="live-open-log"]');
  await u.page.waitForSelector('#dlg-live-log[open]');
  await u.page.waitForTimeout(120);
  const log = await u.page.evaluate(() => {
    const d = document.querySelector('#dlg-live-log');
    const close = d.querySelector('[data-action="dlg-close"]');
    const cr = close.getBoundingClientRect();
    const hit = document.elementFromPoint(cr.left + cr.width / 2, cr.top + cr.height / 2);
    const dr = d.getBoundingClientRect();
    return { dialog: { top: dr.top, bottom: dr.bottom }, closeTop: cr.top, closeBottom: cr.bottom, hit: hit?.closest?.('[data-action="dlg-close"]') === close };
  });
  assert.ok(log.dialog.top >= -1 && log.dialog.bottom <= 401 && log.closeTop >= 0 && log.closeBottom <= 400 && log.hit, `log sheet header/close visible and clickable: ${JSON.stringify(log)}`);
  await u.page.click('#dlg-live-log [data-action="dlg-close"]');
  await u.page.waitForFunction(() => !document.querySelector('#dlg-live-log')?.open);
  // A long deploy error info popover in the scrollable overlay caps its height instead of being cut off.
  await u.page.evaluate(() => {
    window.emitMock('live://event', { type: 'live.deploy.status', state: 'failed', model: { name: 'Test model' }, error: 'Error detail '.repeat(60) });
  });
  await u.page.waitForSelector('.live-deploy-card .live-info-btn');
  await u.page.click('.live-deploy-card .live-info-btn');
  await u.page.waitForSelector('.live-deploy-card .live-info-card:not([hidden])');
  const deployInfo = await u.page.evaluate(() => {
    const ov = document.querySelector('.live-overlay');
    const card = document.querySelector('.live-deploy-card .live-info-card');
    const r = card.getBoundingClientRect();
    const o = ov.getBoundingClientRect();
    const hit = document.elementFromPoint(r.left + Math.min(20, r.width / 2), r.top + Math.min(20, r.height / 2));
    return {
      card: { top: r.top, bottom: r.bottom, left: r.left, right: r.right },
      overlay: { top: o.top, bottom: o.bottom, left: o.left, right: o.right },
      overflowY: getComputedStyle(card).overflowY,
      scrollable: card.scrollHeight > card.clientHeight + 1,
      hit: hit?.closest?.('.live-info-card') === card,
      placement: card.dataset.placement,
    };
  });
  assert.ok(deployInfo.card.top >= deployInfo.overlay.top - 1 && deployInfo.card.bottom <= deployInfo.overlay.bottom + 1 && deployInfo.card.left >= deployInfo.overlay.left - 1 && deployInfo.card.right <= deployInfo.overlay.right + 1, `deploy error info popover stays inside the visible overlay: ${JSON.stringify(deployInfo)}`);
  assert.equal(deployInfo.overflowY, 'auto', 'deploy error info popover scrolls');
  assert.equal(deployInfo.hit, true, 'deploy error info popover is clickable');
  await shot(u, '15-popover-sheet-narrow-en-light');
  u.done();
  await u.browser.close();
}

console.log(`${shots.length} screenshots in ${out}`);
