// Real-window proof for the Live audio-device panel in the built desktop app (WebView2), with an
// isolated profile, update_mode=remind and no pending update. The real WebView2 capabilities are
// recorded first (AudioContext.setSinkId and enumerateDevices); then fake media devices and a fake
// Web Audio pipeline drive the panel so no real microphone, speaker, model or engine is touched.
//
//   cargo build -p plinth-desktop --features custom-protocol
//   cd crates/plinth-desktop && PLINTH_PLAYWRIGHT_FROM=<a file next to playwright-core> node tools/proof-live-audio-window.mjs [outDir]
import assert from 'node:assert/strict';
import { existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launch, exe } from './drive.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const out = path.resolve(process.argv[2] || path.join(here, '..', 'screenshots', 'live-audio'));
mkdirSync(out, { recursive: true });
if (!existsSync(exe)) { console.error(`missing ${exe}: build with cargo build -p plinth-desktop --features custom-protocol`); process.exit(2); }
const base = mkdtempSync(path.join(process.env.PLINTH_TMP || os.tmpdir(), 'plinth-live-audio-window-'));
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let passed = 0, problems = 0;
const check = (name, ok, detail = '') => {
  if (ok) { passed += 1; console.log(`ok   ${name}`); }
  else { problems += 1; console.log(`FAIL ${name}${detail ? `  -- ${detail}` : ''}`); }
};

function makeProfile() {
  const profile = mkdtempSync(path.join(base, 'profile-'));
  const lib = path.join(profile, 'library');
  mkdirSync(lib, { recursive: true });
  writeFileSync(path.join(profile, 'settings.json'), JSON.stringify({
    gateway_port: 39865, active_library: lib, library_roots: [lib], endpoints: [], source_order: 'huggingface_only', github_mirrors: [],
  }, null, 2));
  writeFileSync(path.join(profile, 'desktop-ui.json'), JSON.stringify({
    theme: 'light', ui_language: 'en', onboarding: { done: true, step: 5, choices: {} },
    update_mode: 'remind', update_endpoint: '', update_sources: [],
    close_to_tray: false, hf_update_check: false,
  }, null, 2));
  return {
    profile, lib,
    env: {
      PLINTH_LEGACY_DIR: path.join(profile, 'legacy'),
      PLINTH_CRED_TARGET: `Plinth-live-audio-proof-${process.pid}`,
      PLINTH_RUN_KEY: `Plinth-live-audio-proof-${process.pid}`,
      PLINTH_DATA_DIR: profile,
      PLINTH_LOCK_DIR: path.join(profile, 'locks'),
      WEBVIEW2_USER_DATA_FOLDER: path.join(profile, 'wv'),
      // Fake media devices for the WebView2 AEC settings probe; the app itself stays isolated.
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: '--remote-debugging-port=39866 --use-fake-ui-for-media-stream --use-fake-device-for-media-stream --autoplay-policy=no-user-gesture-required',
    },
  };
}

const ev = async (page, fn, arg) => {
  try { return await page.evaluate(fn, arg); } catch (e) {
    if (!/Execution context was destroyed|Cannot find context|Target closed/i.test(e.message)) throw e;
    await sleep(1000);
    return page.evaluate(fn, arg);
  }
};
async function waitFor(page, fn, arg, timeout = 30000) {
  const end = Date.now() + timeout;
  let last;
  while (Date.now() < end) {
    try { if (await ev(page, fn, arg)) return; } catch (e) { last = e; }
    await sleep(100);
  }
  throw last || new Error(`waitFor timed out after ${timeout}ms`);
}

const READY_STATUS = () => ({
  engine: {
    component: {
      installed: true, supported: true, state: 'installed', kind: 'hybrid', hybrid: true,
      poly_exe: '', bin_dir: '', pinned_version: 'o5.5-93d02467', version: 'o5.5-93d02467', exe: '',
      dir: '', source: 'settings', platform: 'windows-x64', download_bytes: 0, asset: null,
    },
    kind: 'hybrid', running: false, port: 0, pid: 0, poly_pid: null, poly_port: null, params: null, model: '',
  },
  model: { installed: true, source: 'library', dir: '', file: 'MiniCPM-o-5_5-FIT-Q4_K_S.gguf', model_file: 'MiniCPM-o-5_5-FIT-Q4_K_S.gguf', kind: 'fit', missing: [] },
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

async function stubLive(page) {
  await page.evaluate(() => {
    const api = window.__plinth.api;
    window.__mockLive = { starts: 0, stop: 0, typing: [] };
    const status = () => ({
      engine: { component: { installed: true, supported: true, state: 'installed', kind: 'hybrid', hybrid: true, pinned_version: 'o5.5-93d02467', version: 'o5.5-93d02467', dir: '', source: 'settings', platform: 'windows-x64', download_bytes: 0 }, kind: 'hybrid', running: false },
      model: { installed: true, source: 'library', dir: '', file: 'MiniCPM-o-5_5-FIT-Q4_K_S.gguf', model_file: 'MiniCPM-o-5_5-FIT-Q4_K_S.gguf', kind: 'fit', missing: [] },
      model_tiers: [{ id: 'Q4_K_S', file: 'MiniCPM-o-5_5-FIT-Q4_K_S.gguf', bytes: 18391250208, exact: true, default: true, fits: true }],
      voices: { selected: 'default', default: 'default', repo: 'SC117/Plinth-Live-Voices', items: [{ id: 'default', builtin: true, installed: true, bytes: 0 }] },
      session: null,
      defaults: { mode: 'hybrid', context: 65536, context_auto: true, context_choices: [32768, 65536], context_headroom_mib: 3980, context_cost: { fixed_mib: 63, bytes_per_token: 10714 }, max_vram_mib: 8192, ram_experts_mib: 4096, gpu: { index: 0, name: 'NVIDIA GeForce RTX 5080', free_gib: 15.5, total_gib: 16 } },
      confirm_generation: 0, downloads: [],
      setup: { needed: false, ready: true, engine: { needed: false, installed: true, supported: true, bytes: 0 }, model: { needed: false, installed: true, bytes: 0, tier: 'Q4_K_S' }, pi: { needed: false, installed: true, supported: true, bytes: 0 }, voice: { needed: false, id: 'default', bytes: 0 }, total_bytes: 0, task: null },
      privacy: { loopback_only: true, audio_saved: false, frames_saved: false, logs_media: false },
    });
    api.liveStatus = async () => status();
    api.liveStart = async (req) => { window.__mockLive.starts += 1; window.__mockLive.lastStart = req; return status(); };
    api.liveStop = async () => { window.__mockLive.stop += 1; return status(); };
    api.liveAgents = async () => ({ folder: '', access: 'ask', agents: [], pending: [], run: null });
    api.liveHistoryList = async () => [];
    api.liveSetTyping = async (typing) => { window.__mockLive.typing.push(!!typing); return { ok: true }; };
    api.liveAppendAudio = async () => ({ ok: true });
    api.liveBargeIn = async () => ({ ok: true, expired: [] });
  });
}

async function installFakeAudio(page) {
  await page.evaluate(() => {
    const devices = [
      { kind: 'audioinput', deviceId: 'default', label: 'Default - Microphone (Realtek(R) Audio)', groupId: 'g1' },
      { kind: 'audioinput', deviceId: 'mic-a', label: 'Microphone (Realtek(R) Audio)', groupId: 'g1' },
      { kind: 'audioinput', deviceId: 'mic-b', label: 'Headset Microphone (Plantronics)', groupId: 'g2' },
      { kind: 'audiooutput', deviceId: 'default', label: 'Default - Speakers (Realtek USB2.0 Audio)', groupId: 'g1' },
      { kind: 'audiooutput', deviceId: 'spk-a', label: 'Speakers (Realtek USB2.0 Audio)', groupId: 'g1' },
      { kind: 'audiooutput', deviceId: 'spk-b', label: 'Headphones (FIIO KA13)', groupId: 'g4' },
    ];
    const audio = window.__audioState = { devices, streams: [], contexts: [], sink: '', sinkCalls: [], failSink: null, level: 0.12 };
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
      enumerateDevices: async () => audio.devices.map((d) => ({ ...d })),
      getUserMedia: async (req) => {
        if (req?.video) return streamFor({ deviceId: 'cam', label: 'Mock camera' });
        const exact = req?.audio?.deviceId?.exact;
        let device;
        if (exact) {
          device = audio.devices.find((d) => d.kind === 'audioinput' && d.deviceId === exact);
          if (!device) throw Object.assign(new Error('device vanished'), { name: 'NotFoundError' });
        } else {
          device = audio.devices.find((d) => d.kind === 'audioinput' && d.deviceId === 'mic-a');
          if (!device) throw Object.assign(new Error('no microphone'), { name: 'NotFoundError' });
        }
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
      state: audio,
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
  });
}

async function applyDisplay(page, lang, theme, width, height) {
  await page.setViewportSize({ width, height });
  const cur = await ev(page, () => ({ lang: document.documentElement.lang, theme: document.documentElement.dataset.theme || 'system' }));
  if (cur.lang !== lang || cur.theme !== theme) {
    await ev(page, async ([l, th, langChanged, themeChanged]) => {
      const m = await import('./js/main.js');
      if (themeChanged) await m.setTheme(th, true);
      if (langChanged) await m.changeLanguage(l);
    }, [lang, theme, cur.lang !== lang, cur.theme !== theme]);
    await waitFor(page, () => !!document.querySelector('#live-audio-btn'), null, 15000);
    await page.waitForTimeout(350);
  } else await page.waitForTimeout(150);
}

async function openPanel(page) {
  if (!(await page.locator('#live-audio-panel:not([hidden])').count())) await page.click('#live-audio-btn');
  await page.waitForSelector('#live-audio-panel:not([hidden])');
  await page.waitForSelector('#live-audio-mic option', { state: 'attached' });
  await page.waitForTimeout(120);
}

let app;
try {
  const env = makeProfile();
  app = await launch({ data: env.profile, port: 39866, env: env.env, offscreen: true });
  const page = app.page;
  page.setDefaultTimeout(20000);
  await waitFor(page, () => !!window.__plinth?.api, null, 25000);
  // Real WebView2 engine facts before any fake device is installed.
  const real = await ev(page, async () => {
    let devices = [];
    let error = null;
    try {
      devices = (await navigator.mediaDevices.enumerateDevices()).map((d) => ({ kind: d.kind, label: d.label, deviceId: d.deviceId }));
    } catch (e) { error = String(e); }
    return {
      ua: navigator.userAgent,
      secure: isSecureContext,
      setSinkId: typeof AudioContext.prototype.setSinkId,
      enumerate: typeof navigator.mediaDevices?.enumerateDevices,
      devices,
      error,
    };
  });
  console.log('real WebView2 audio facts', JSON.stringify(real));
  check('real WebView2 is a secure context', real.secure === true);
  check('real WebView2 exposes enumerateDevices', real.enumerate === 'function');
  check('real WebView2 supports AudioContext.setSinkId (speaker selection)', real.setSinkId === 'function', real.setSinkId);
  check('real WebView2 device enumeration did not throw', real.error === null, String(real.error));
  const aec = await ev(page, async () => {
    const stream = await navigator.mediaDevices.getUserMedia({ audio: { channelCount: 1, echoCancellation: true, noiseSuppression: true, autoGainControl: true }, video: false });
    const track = stream.getAudioTracks()[0];
    const out = { label: track?.label || '', settings: track?.getSettings?.() || {}, caps: track?.getCapabilities?.() || {} };
    stream.getTracks().forEach((t) => t.stop());
    return out;
  });
  console.log('real WebView2 getUserMedia echo settings', JSON.stringify(aec));
  check('real WebView2 applies echoCancellation=true from the capture constraints', aec.settings.echoCancellation === true, JSON.stringify(aec.settings));
  check('real WebView2 exposes echoCancellation in track capabilities', Array.isArray(aec.caps.echoCancellation) && aec.caps.echoCancellation.includes(true), JSON.stringify(aec.caps.echoCancellation));

  await stubLive(page);
  await installFakeAudio(page);
  await page.evaluate(() => { location.hash = '#/workspace'; });
  await page.waitForTimeout(150);
  await page.evaluate(() => { location.hash = '#/live'; });
  await waitFor(page, () => !!document.querySelector('#live-audio-btn') && !!document.querySelector('#live-start-btn'), null, 25000);
  await page.waitForTimeout(400);

  await applyDisplay(page, 'en', 'light', 1280, 800);
  check('framed Audio button is visible while idle in the real app', await page.locator('#live-audio-btn').isVisible());
  const frame = await page.locator('#live-audio-btn').evaluate((el) => {
    const icon = el.querySelector('.live-dock-icon');
    const s = icon ? getComputedStyle(icon) : null;
    const ir = icon?.getBoundingClientRect();
    const camIcon = document.querySelector('#live-cam-btn .live-dock-icon');
    const cr = camIcon?.getBoundingClientRect();
    const lbl = el.querySelector('.live-dock-label')?.getBoundingClientRect();
    return {
      dock: el.classList.contains('live-dock-btn'),
      border: s ? parseFloat(s.borderTopWidth) : 0,
      w: ir?.width || 0, h: ir?.height || 0, top: ir?.top || 0,
      camW: cr?.width || 0, camH: cr?.height || 0, camTop: cr?.top || 0,
      labelBelow: !!lbl && !!ir && lbl.top >= ir.bottom - 1,
    };
  });
  check('Audio control uses the dock circle + label-under layout aligned with Camera', frame.dock && frame.border > 0 && Math.abs(frame.w - frame.camW) < 0.5 && Math.abs(frame.h - frame.camH) < 0.5 && Math.abs(frame.top - frame.camTop) < 1 && frame.labelBelow, JSON.stringify(frame));
  await openPanel(page);
  const selectStyle = await page.locator('#live-audio-mic').evaluate((el) => {
    const s = getComputedStyle(el);
    return { overflow: s.overflowX, textOverflow: s.textOverflow, whiteSpace: s.whiteSpace };
  });
  check('device select text ends with an ellipsis when clipped', selectStyle.textOverflow === 'ellipsis' && ['hidden', 'clip'].includes(selectStyle.overflow) && selectStyle.whiteSpace === 'nowrap', JSON.stringify(selectStyle));
  const opts = await page.locator('#live-audio-mic option').allInnerTexts();
  check('panel lists the fake microphones', opts.length === 3 && opts.some((x) => x.includes('Plantronics')), JSON.stringify(opts));
  const spks = await page.locator('#live-audio-speaker option').allInnerTexts();
  check('panel lists speakers and headphones', spks.length === 3 && spks.some((x) => x.includes('FIIO')), JSON.stringify(spks));
  await page.waitForFunction(() => Number(document.querySelector('#live-audio-level')?.getAttribute('aria-valuenow') || 0) > 20);
  await page.evaluate(() => { window.__audioState.level = 0; });
  await page.waitForFunction(() => Number(document.querySelector('#live-audio-level')?.getAttribute('aria-valuenow') || 0) === 0);
  await page.evaluate(() => { window.__audioState.level = 0.14; });
  await page.waitForFunction(() => Number(document.querySelector('#live-audio-level')?.getAttribute('aria-valuenow') || 0) > 20);
  check('live level bar follows the microphone probe in the panel', true);
  await page.selectOption('#live-audio-mic', 'mic-a');
  await page.selectOption('#live-audio-speaker', 'spk-a');
  await page.waitForSelector('#live-audio-mark:not([hidden])');
  check('built-in mic + speakers shows the likely-echo mark', (await page.locator('#live-audio-mark').getAttribute('data-echo')) === 'likely');
  await page.screenshot({ path: path.join(out, 'window-idle-panel-en-light.png') });
  await page.selectOption('#live-audio-mic', 'mic-b');
  await page.waitForFunction(() => document.querySelector('#live-audio-mark')?.hidden === true);
  check('headset mic hides the mark', true);
  await page.selectOption('#live-audio-mic', 'mic-a');
  await page.selectOption('#live-audio-speaker', 'spk-b');
  await page.waitForFunction(() => document.querySelector('#live-audio-mark')?.hidden === true);
  check('headphones hide the mark', true);

  await applyDisplay(page, 'zh-CN', 'dark', 1280, 800);
  await openPanel(page);
  await page.selectOption('#live-audio-mic', 'mic-a');
  await page.selectOption('#live-audio-speaker', 'spk-a');
  await page.waitForSelector('#live-audio-mark:not([hidden])');
  await page.screenshot({ path: path.join(out, 'window-idle-panel-zh-dark.png') });

  await applyDisplay(page, 'en', 'light', 1280, 800);
  await openPanel(page);
  await page.selectOption('#live-audio-mic', 'mic-a');
  await page.selectOption('#live-audio-speaker', 'spk-a');
  await page.keyboard.press('Escape');
  await page.waitForFunction(() => document.querySelector('#live-audio-panel')?.hidden === true);
  await page.click('#live-start-btn');
  await waitFor(page, () => document.querySelector('#live-stage')?.classList.contains('is-live') === true, null, 15000);
  await page.waitForTimeout(250);
  check('Audio button stays in the in-call controls', await page.locator('#live-audio-btn').isVisible());
  const callAlign = await page.evaluate(() => {
    const m = (id) => {
      const icon = document.querySelector(`${id} .live-dock-icon`)?.getBoundingClientRect();
      const label = document.querySelector(`${id} .live-dock-label`)?.getBoundingClientRect();
      return { w: icon?.width || 0, h: icon?.height || 0, top: icon?.top || 0, labelTop: label?.top || 0, iconBottom: icon?.bottom || 0 };
    };
    return { audio: m('#live-audio-btn'), cam: m('#live-cam-btn') };
  });
  check('in-call Audio circle matches Camera size/top and label baseline', Math.abs(callAlign.audio.w - callAlign.cam.w) < 0.5 && Math.abs(callAlign.audio.h - callAlign.cam.h) < 0.5 && Math.abs(callAlign.audio.top - callAlign.cam.top) < 1 && Math.abs(callAlign.audio.labelTop - callAlign.cam.labelTop) < 1 && callAlign.audio.labelTop >= callAlign.audio.iconBottom - 1, JSON.stringify(callAlign));
  await openPanel(page);
  await page.waitForSelector('#live-audio-mark:not([hidden])');
  await page.waitForFunction(() => Number(document.querySelector('#live-audio-level')?.getAttribute('aria-valuenow') || 0) > 20);
  const starts = await page.evaluate(() => window.__mockLive.starts);
  await page.screenshot({ path: path.join(out, 'window-incall-panel-en-light.png') });
  await page.selectOption('#live-audio-mic', 'mic-b');
  await waitFor(page, () => window.__audioDevices.streams().some((s) => s.deviceId === 'mic-b' && s.stopped === 0), null, 15000);
  const switched = await page.evaluate(() => ({
    starts: window.__mockLive.starts,
    active: document.querySelector('#live-stage')?.classList.contains('is-live'),
    oldStopped: window.__audioDevices.streams().some((s) => s.deviceId === 'mic-a' && s.stopped >= 1),
  }));
  check('mid-call mic switch keeps the call (no restart)', switched.starts === starts && switched.active === true && switched.oldStopped, JSON.stringify(switched));
  await page.selectOption('#live-audio-speaker', 'spk-b');
  await waitFor(page, () => window.__audioState.sink === 'spk-b', null, 15000);
  check('mid-call speaker switch moves the output sink', true);
  await page.evaluate(() => window.__audioDevices.remove('spk-b'));
  await waitFor(page, () => window.__audioState.sink === '', null, 15000);
  await page.waitForSelector('#live-audio-speaker-note:not([hidden])');
  check('lost speaker falls back to the system default and keeps the call', await page.locator('#live-stage').evaluate((el) => el.classList.contains('is-live')));
  await page.screenshot({ path: path.join(out, 'window-incall-device-lost-en-light.png') });

  // Two endpoints with the same name: selectable apart, and the same-named leftover is never substituted.
  await page.evaluate(() => {
    window.__audioDevices.add({ kind: 'audiooutput', deviceId: 'spk-a2', label: 'Speakers (Realtek USB2.0 Audio)', groupId: 'g1' });
    window.__audioDevices.add({ kind: 'audioinput', deviceId: 'mic-a2', label: 'Microphone (Realtek(R) Audio)', groupId: 'g1' });
  });
  await waitFor(page, () => [...document.querySelectorAll('#live-audio-speaker option')].some((o) => o.textContent.includes('(2)')) && [...document.querySelectorAll('#live-audio-mic option')].some((o) => o.textContent.includes('(2)')));
  await page.selectOption('#live-audio-mic', 'mic-a2');
  await page.selectOption('#live-audio-speaker', 'spk-a2');
  await waitFor(page, () => window.__audioState.sink === 'spk-a2' && window.__audioDevices.streams().some((s) => s.deviceId === 'mic-a2' && s.stopped === 0));
  await page.screenshot({ path: path.join(out, 'window-incall-duplicate-names-en-light.png') });
  await page.evaluate(() => { window.__audioDevices.remove('mic-a2'); window.__audioDevices.remove('spk-a2'); });
  await waitFor(page, () => window.__audioState.sink === '' && document.querySelector('#live-audio-speaker-note')?.hidden === false);
  check('same-named leftover speaker is not substituted after the chosen duplicate disappears', await page.locator('#live-stage').evaluate((el) => el.classList.contains('is-live')));
  await page.evaluate(() => {
    window.__audioDevices.add({ kind: 'audiooutput', deviceId: 'spk-a2', label: 'Speakers (Realtek USB2.0 Audio)', groupId: 'g1' });
    window.__audioDevices.add({ kind: 'audioinput', deviceId: 'mic-a2', label: 'Microphone (Realtek(R) Audio)', groupId: 'g1' });
  });
  await waitFor(page, () => window.__audioState.sink === 'spk-a2' && window.__audioDevices.streams().some((s) => s.deviceId === 'mic-a2' && s.stopped === 0));
  check('chosen duplicate devices are restored by id, not the same-named originals', await page.locator('#live-audio-mic').inputValue() === 'mic-a2' && await page.locator('#live-audio-speaker').inputValue() === 'spk-a2');

  const errors = app.logs.filter((l) => /\[pageerror\]|\[error\]/i.test(l));
  check('no page errors in the real window', errors.length === 0, errors.join('\n'));
  await app.close();
  app = null;
  rmSync(env.profile, { recursive: true, force: true });
} finally {
  if (app) { try { await app.close(); } catch { /* ignore */ } }
  try { rmSync(base, { recursive: true, force: true }); } catch { /* ignore */ }
}
console.log(`\n${passed} passed, ${problems} failed; screenshots in ${out}`);
process.exit(problems ? 1 : 0);
