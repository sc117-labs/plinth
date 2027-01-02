// Plinth Live UI checks: base64 padding, 24 kHz queue clearing on barge-in, confirm-card expiry,
// first-audio / unit metrics, capture unit sizing, and the wiring/security boundaries.
// Run: node --test tools/test-live.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import {
  decodeBase64Loose,
  float32FromBase64,
  float32ToBase64,
  captionText,
  liveStats,
  initialState,
  noteAudioUnitSent,
  noteTypedInput,
  reduceLiveEvent,
  rms,
} from '../ui/js/live/protocol.js';
import { createLivePlayback } from '../ui/js/live/playback.js';
import { LiveCapture, Pcm16kAccumulator, resampleLinear, fitFrameRect, SCREEN_FRAME, CAMERA_FRAME } from '../ui/js/live/capture.js';

const here = path.dirname(fileURLToPath(import.meta.url));
const desktop = path.join(here, '..');
const ui = path.join(desktop, 'ui');
const zh = JSON.parse(readFileSync(path.join(ui, 'i18n/zh-CN.json'), 'utf8'));
const en = JSON.parse(readFileSync(path.join(ui, 'i18n/en.json'), 'utf8'));

test('base64 decoding accepts missing padding and URL-safe characters, and float32 round-trips', () => {
  const samples = new Float32Array([0, 0.25, -0.5, 1, -1, 0.125]);
  const b64 = float32ToBase64(samples);
  for (const variant of [b64, b64.replace(/=+$/, ''), b64.replaceAll('+', '-').replaceAll('/', '_').replace(/=+$/, '')]) {
    const out = float32FromBase64(variant);
    assert.equal(out.length, samples.length);
    for (let i = 0; i < samples.length; i += 1) assert.equal(out[i], samples[i]);
  }
  assert.deepEqual(decodeBase64Loose('AA'), new Uint8Array([0]));
  assert.throws(() => decodeBase64Loose('A'), /invalid base64/);
  assert.throws(() => decodeBase64Loose('A'.repeat(100), 4), /too large/);
});

test('24 kHz playback schedules queued PCM and clearing drops every old source', async () => {
  let clock = 10;
  const made = [];
  const buffers = [];
  const fakeCtx = {
    state: 'running',
    sampleRate: 24000,
    get currentTime() { return clock; },
    destination: {},
    resume: async () => {},
    close: async () => {},
    createBuffer(channels, length, rate) {
      const b = {
        channels, length, sampleRate: rate, duration: length / rate,
        copied: null,
        copyToChannel(samples) { this.copied = Array.from(samples); },
      };
      buffers.push(b);
      return b;
    },
    createBufferSource() {
      const src = {
        buffer: null, connected: false, stopped: 0, startedAt: null,
        connect() { this.connected = true; },
        disconnect() {},
        stop() { this.stopped += 1; },
        start(at) { this.startedAt = at; },
      };
      made.push(src);
      return src;
    },
  };
  const playback = createLivePlayback({ createContext: class { constructor() { return fakeCtx; } } });
  const a = new Float32Array(24000).fill(0.1);
  const b = new Float32Array(12000).fill(-0.2);
  await playback.enqueue(a);
  await playback.enqueue(b);
  assert.equal(made.length, 2);
  assert.equal(made[0].connected, true);
  assert.equal(made[0].startedAt, 10.01);
  assert.ok(Math.abs(made[1].startedAt - 11.01) < 1e-9, `queued chunk starts after the first ends: ${made[1].startedAt}`);
  assert.equal(playback.playing, true);
  assert.equal(playback.queued, 2);
  playback.clear();
  assert.equal(made[0].stopped, 1);
  assert.equal(made[1].stopped, 1);
  assert.equal(playback.playing, false);
  assert.equal(playback.queued, 0);
  clock = 20;
  await playback.enqueue(a);
  assert.equal(made[2].startedAt, 20.01, 'a new reply starts now, not after the cleared reply');
  playback.destroy();
});

test('capture accumulator emits 1 s 16 kHz units and resamples source rates', () => {
  const units = [];
  const acc = new Pcm16kAccumulator((u) => units.push(u), 16000);
  acc.push(new Float32Array(16000).fill(0.5), 16000);
  assert.equal(units.length, 1);
  assert.equal(units[0].length, 16000);
  assert.equal(units[0][0], 0.5);
  acc.push(new Float32Array(8000).fill(0.1), 16000);
  assert.equal(units.length, 1);
  acc.flush();
  assert.equal(units.length, 2);
  assert.ok(Math.abs(units[1][0] - 0.1) < 1e-6);
  assert.equal(units[1][15999], 0);
  const down = resampleLinear(new Float32Array(32000).fill(0.25), 32000, 16000);
  assert.equal(down.length, 16000);
  assert.equal(down[100], 0.25);
  assert.equal(rms(new Float32Array([0, 0, 0])), 0);
  // Units carry their own sample-boundary end time, not the callback's later time.
  const stamped = [];
  const timed = new Pcm16kAccumulator((u, at) => stamped.push({ len: u.length, at }), 16000);
  let end = 0;
  for (let i = 0; i < 8; i += 1) {
    end += 256;
    timed.push(new Float32Array(4096), 16000, end);
  }
  assert.deepEqual(stamped, [{ len: 16000, at: 1000 }, { len: 16000, at: 2000 }]);
});

const deferred = () => {
  let resolve, reject;
  const promise = new Promise((res, rej) => { resolve = res; reject = rej; });
  return { promise, resolve, reject };
};

function fakeStream(label) {
  const track = { label, stopCalls: 0, ended: false, stop() { this.stopCalls += 1; this.ended = true; } };
  return { label, tracks: [track], getTracks() { return this.tracks; }, getVideoTracks() { return this.tracks; } };
}

function fakeMediaContext() {
  return {
    sampleRate: 16000, state: 'running', destination: {}, closed: 0,
    createMediaStreamSource() { return { connect() {}, disconnect() {} }; },
    createScriptProcessor() { return { connect() {}, disconnect() {}, onaudioprocess: null }; },
    createGain() { return { gain: { value: 1 }, connect() {}, disconnect() {} }; },
    resume() { return Promise.resolve(); },
    close() { return Promise.resolve(); },
  };
}

function fakeDom() {
  return {
    body: { appendChild() {} },
    createElement(tag) {
      if (tag === 'video') {
        return { muted: false, playsInline: false, srcObject: null, style: {}, videoWidth: 640, videoHeight: 360, play() { return Promise.resolve(); }, remove() {} };
      }
      return { width: 0, height: 0, getContext() { return { drawImage() {} }; }, toBlob(cb) { cb(null); } };
    },
  };
}

test('capture cancels pending mic/camera/screen permission and stops late tracks', async () => {
  {
    const mic = deferred();
    const cap = new LiveCapture({ mediaDevices: { getUserMedia: () => mic.promise }, createAudioContext: fakeMediaContext });
    const p = cap.start({ videoMode: 'none' });
    cap.stop();
    const late = fakeStream('mic-late');
    mic.resolve(late);
    assert.equal(await p, false);
    assert.equal(late.tracks[0].stopCalls, 1);
    assert.equal(cap.active, false);
    assert.equal(cap.micReady, false);
    assert.equal(cap.streams.length, 0);
  }
  {
    const cam = deferred();
    const mic = fakeStream('mic');
    let calls = 0;
    const mediaDevices = {
      getUserMedia(req) { calls += 1; return req.video ? cam.promise : Promise.resolve(mic); },
    };
    const cap = new LiveCapture({ mediaDevices, createAudioContext: fakeMediaContext });
    const p = cap.start({ videoMode: 'camera' });
    await new Promise((r) => setImmediate(r));
    await new Promise((r) => setImmediate(r));
    assert.equal(calls, 2);
    cap.stop();
    const lateCam = fakeStream('cam-late');
    cam.resolve(lateCam);
    assert.equal(await p, false);
    assert.equal(mic.tracks[0].stopCalls, 1);
    assert.equal(lateCam.tracks[0].stopCalls, 1);
    assert.equal(cap.active, false);
    assert.equal(cap.streams.length, 0);
  }
  {
    const screen = deferred();
    const mic = fakeStream('mic-screen');
    let displays = 0;
    const mediaDevices = {
      getUserMedia: () => Promise.resolve(mic),
      getDisplayMedia() { displays += 1; return screen.promise; },
    };
    const cap = new LiveCapture({ mediaDevices, createAudioContext: fakeMediaContext });
    const p = cap.start({ videoMode: 'screen' });
    await new Promise((r) => setImmediate(r));
    await new Promise((r) => setImmediate(r));
    assert.equal(displays, 1);
    cap.stop();
    const lateScreen = fakeStream('screen-late');
    screen.resolve(lateScreen);
    assert.equal(await p, false);
    assert.equal(mic.tracks[0].stopCalls, 1);
    assert.equal(lateScreen.tracks[0].stopCalls, 1);
    assert.equal(cap.active, false);
    assert.equal(cap.streams.length, 0);
  }
});

test('a late old permission never attaches to a newer session and leaves its tracks alone', async () => {
  {
    const oldMic = deferred();
    const newMic = fakeStream('new-mic');
    const newCam = fakeStream('new-cam');
    let call = 0;
    const mediaDevices = {
      getUserMedia(req) {
        call += 1;
        if (call === 1) return oldMic.promise;
        return Promise.resolve(req.video ? newCam : newMic);
      },
    };
    const cap = new LiveCapture({ mediaDevices, createAudioContext: fakeMediaContext, createElement: fakeDom().createElement });
    const oldStart = cap.start({ videoMode: 'none' });
    cap.stop();
    const newStart = cap.start({ videoMode: 'camera' });
    assert.equal(await newStart, true);
    assert.equal(cap.active, true);
    assert.equal(cap.videoMode, 'camera');
    const lateOld = fakeStream('old-mic');
    oldMic.resolve(lateOld);
    assert.equal(await oldStart, false);
    assert.equal(lateOld.tracks[0].stopCalls, 1, 'the late old stream is stopped immediately');
    assert.equal(newMic.tracks[0].stopCalls, 0, 'the new session microphone stays open');
    assert.equal(newCam.tracks[0].stopCalls, 0, 'the new session camera stays open');
    assert.equal(cap.streams.length, 2);
    assert.equal(cap.active, true);
    cap.stop();
    assert.equal(newMic.tracks[0].stopCalls, 1);
    assert.equal(newCam.tracks[0].stopCalls, 1);
  }
  {
    const oldMic = fakeStream('old-mic-screen');
    const oldScreen = deferred();
    const newMic2 = fakeStream('new-mic-screen');
    const newScreen = fakeStream('new-screen');
    let micCalls = 0;
    let displayCalls = 0;
    const mediaDevices = {
      getUserMedia() { micCalls += 1; return Promise.resolve(micCalls === 1 ? oldMic : newMic2); },
      getDisplayMedia() { displayCalls += 1; return displayCalls === 1 ? oldScreen.promise : Promise.resolve(newScreen); },
    };
    const cap = new LiveCapture({ mediaDevices, createAudioContext: fakeMediaContext, createElement: fakeDom().createElement });
    const oldStart = cap.start({ videoMode: 'screen' });
    await new Promise((r) => setImmediate(r));
    await new Promise((r) => setImmediate(r));
    assert.equal(displayCalls, 1);
    cap.stop();
    assert.equal(oldMic.tracks[0].stopCalls, 1);
    const newStart = cap.start({ videoMode: 'screen' });
    assert.equal(await newStart, true);
    assert.equal(cap.active, true);
    assert.equal(cap.streams.length, 2);
    const lateOldScreen = fakeStream('old-screen-late');
    oldScreen.resolve(lateOldScreen);
    assert.equal(await oldStart, false);
    assert.equal(lateOldScreen.tracks[0].stopCalls, 1, 'the late old screen stream is stopped immediately');
    assert.equal(newScreen.tracks[0].stopCalls, 0);
    assert.equal(newMic2.tracks[0].stopCalls, 0);
    assert.equal(cap.active, true);
    assert.deepEqual(cap.streams, [newMic2, newScreen]);
    cap.stop();
    assert.equal(newScreen.tracks[0].stopCalls, 1);
    assert.equal(newMic2.tracks[0].stopCalls, 1);
  }
});

test('playback clear during a pending AudioContext resume never starts the old chunk', async () => {
  const resume = deferred();
  let sources = 0;
  const fakeCtx = {
    state: 'suspended', sampleRate: 24000, currentTime: 1, destination: {},
    resume: () => resume.promise,
    close: () => Promise.resolve(),
    createBuffer(channels, length, rate) { return { duration: length / rate, copyToChannel() {} }; },
    createBufferSource() { sources += 1; return { connect() {}, disconnect() {}, stop() {}, start() {} }; },
  };
  const playback = createLivePlayback({ createContext: class { constructor() { return fakeCtx; } } });
  const pending = playback.enqueue(new Float32Array(24000));
  playback.clear();
  resume.resolve();
  assert.equal(await pending, false);
  assert.equal(sources, 0, 'cleared chunk never creates a source');
  assert.equal(playback.playing, false);
});

test('confirm cards are resolved only by the backend (click or voice answer) and survive barge-in', () => {
  const state = initialState();
  reduceLiveEvent(state, { type: 'live.started', input_mode: 'audio', port: 1234, model: 'm' }, { now: 1 });
  reduceLiveEvent(state, { type: 'session.created' }, { now: 2 });
  assert.equal(state.status, 'listening');
  reduceLiveEvent(state, { type: 'response.tool_call.done', tool_call_id: 'c1', call: { name: 'download_model', arguments: { name: 'Qwen4 35B' } } }, { now: 3 });
  reduceLiveEvent(state, { type: 'live.confirm.request', card: { id: 'confirm-1', tool_call_ids: ['c1'], kind: 'download_model', model: { name: 'Qwen4 35B' } } }, { now: 4 });
  assert.equal(state.confirms.length, 1);
  assert.equal(state.tools[0].status, 'awaiting_confirm');
  // Transcript text never resolves a confirmation: only live.confirm.resolved (the backend, after a click or a voice answer) can.
  reduceLiveEvent(state, { type: 'response.spoken.delta', steps: [{ kind: 'text', text: '好的' }] }, { now: 5 });
  assert.equal(state.confirms.length, 1);
  assert.equal(state.tools[0].status, 'awaiting_confirm');
  reduceLiveEvent(state, { type: 'live.barge_in', expired: [] }, { now: 6 });
  assert.equal(state.confirms.length, 1, 'speaking over the model does not take the card away');
  assert.equal(state.tools[0].status, 'awaiting_confirm');
  assert.equal(state.currentText, '', 'interrupted speech is cleared');
  assert.equal(state.transcript.at(-1).interrupted, true);
  // a spoken answer arrives as the backend's resolved event, the same as a click
  reduceLiveEvent(state, { type: 'live.confirm.resolved', id: 'confirm-1', status: 'confirmed' }, { now: 7 });
  assert.equal(state.confirms.length, 0);
  assert.equal(state.tools[0].status, 'pending_result');
});

test('start conflict card offers taking Pilot offline but never auto-stops anything', () => {
  const state = initialState();
  reduceLiveEvent(state, { type: 'live.confirm.request', card: { id: 's1', tool_call_ids: ['t1'], kind: 'start_engine', can_offline_pilot: true, vram_conflict: true, model: { name: 'Qwen4', file: 'q4.gguf' } } }, { now: 1 });
  assert.equal(state.confirms[0].can_offline_pilot, true);
  assert.equal(state.confirms[0].vram_conflict, true);
  reduceLiveEvent(state, { type: 'live.confirm.resolved', id: 's1', status: 'confirmed' }, { now: 2 });
  assert.equal(state.confirms.length, 0);
  const screen = readFileSync(path.join(ui, 'js/screens/live.js'), 'utf8');
  assert.match(screen, /data-action="live-confirm-offline"/);
  assert.match(screen, /data-action="live-confirm-yes"/);
  assert.match(screen, /confirmCard\(b\.dataset\.id, true, true\)/);
  assert.match(readFileSync(path.join(ui, 'js/live/call.js'), 'utf8'), /api\.liveConfirm\(id, allow, offlinePilot, text\)/);
  assert.doesNotMatch(screen, /liveConfirm\([^)]*offline_pilot[^)]*auto/i);
  const tools = readFileSync(path.join(desktop, 'src/real/live/tools.rs'), 'utf8');
  assert.match(tools, /if offline_pilot \{\s*let stopped = super::stop_owned_inner/);
  assert.match(tools, /can_offline_pilot/);
});

test('first-audio latency and per-unit processing figures are measured like chat stats', () => {
  const state = initialState();
  noteAudioUnitSent(state, 1000, true);
  reduceLiveEvent(state, { type: 'response.spoken.delta', steps: [{ kind: 'text', text: '显卡是' }], audio: 'AAAA' }, { now: 1380 });
  assert.equal(state.firstAudioMs, 380);
  reduceLiveEvent(state, { type: 'response.unit.metrics', prefill_submit_ms: 120, generate_ms: 45 }, { now: 1400 });
  reduceLiveEvent(state, { type: 'response.unit.metrics', prefill_submit_ms: 160, generate_ms: 50 }, { now: 1500 });
  reduceLiveEvent(state, { type: 'response.unit.metrics', prefill_submit_ms: 90, generate_ms: 30 }, { now: 1600 });
  assert.equal(state.lastUnitMs, 120);
  const s = liveStats(state);
  assert.equal(s.firstAudioMs, 380);
  assert.equal(s.unitLastMs, 120);
  assert.equal(s.unitP50Ms, 165);
  assert.equal(s.unitP95Ms, 210);
  assert.equal(s.unitCount, 3);
  reduceLiveEvent(state, { type: 'response.spoken.end', full_text: '显卡是 RTX 4080 SUPER' }, { now: 1700 });
  assert.equal(state.transcript.at(-1).text, '显卡是 RTX 4080 SUPER');
  assert.equal(state.currentText, '');
});

test('context_full automatically renews the session with a recap notice and keeps the transcript', () => {
  const state = initialState();
  reduceLiveEvent(state, { type: 'live.started', input_mode: 'audio', port: 1234, model: 'm' }, { now: 1 });
  reduceLiveEvent(state, { type: 'session.created' }, { now: 2 });
  reduceLiveEvent(state, { type: 'response.spoken.end', full_text: '之前已经帮你看过显卡' }, { now: 3 });
  reduceLiveEvent(state, { type: 'live.confirm.request', card: { id: 'c-old', kind: 'download_model', tool_call_ids: ['t-old'] } }, { now: 4 });
  reduceLiveEvent(state, { type: 'live.context_renewing' }, { now: 5 });
  assert.equal(state.renewing, true);
  assert.equal(state.contextNotice.kind, 'renewing');
  assert.equal(state.status, 'listening', 'capture stays active while the session renews');
  reduceLiveEvent(state, { type: 'session.created' }, { now: 6 });
  reduceLiveEvent(state, { type: 'live.context_renewed', reason: 'context_full', summary: '之前已经帮你看过显卡；下载任务进行中' }, { now: 7 });
  assert.equal(state.renewing, false);
  assert.equal(state.status, 'listening');
  assert.equal(state.error, null);
  assert.equal(state.contextNotice.kind, 'renewed');
  assert.match(state.contextNotice.summary, /下载任务/);
  assert.equal(state.confirms.length, 0, 'old cards do not survive the new session');
  assert.equal(state.transcript.at(-1).text, '之前已经帮你看过显卡', 'the page keeps its transcript');
  const screen = readFileSync(path.join(ui, 'js/screens/live.js'), 'utf8');
  assert.match(screen, /live.context_renewing/);
  assert.match(screen, /live.context_renewed/);
  assert.match(screen, /live-notice/);
  const tools = readFileSync(path.join(desktop, 'src/real/live/tools.rs'), 'utf8');
  assert.match(tools, /"context_full"/);
  assert.match(tools, /renew_after_context_full/);
  const mod = readFileSync(path.join(desktop, 'src/real/live/mod.rs'), 'utf8');
  assert.match(mod, /pub async fn renew_after_context_full/);
  assert.match(mod, /session_init_message_with_context/);
  assert.match(mod, /build_context_summary/);
  for (const lang of ['zh-CN', 'en']) {
    const copy = JSON.parse(readFileSync(path.join(ui, 'i18n', lang + '.json'), 'utf8'));
    for (const key of ['live.status_renewing', 'live.context_renewing', 'live.context_renewed', 'live.context_renew_failed']) assert.ok(copy[key], key);
  }
  reduceLiveEvent(state, { type: 'live.context_renew_failed', detail: 'socket closed' }, { now: 8 });
  assert.equal(state.status, 'error');
  assert.equal(state.contextNotice.kind, 'failed');
});

test('server close or renewal failure keeps the stop control and leaving stops the engine; start card warns about the old model', () => {
  const state = initialState();
  reduceLiveEvent(state, { type: 'live.started', input_mode: 'audio', port: 1234, model: 'm' }, { now: 1 });
  reduceLiveEvent(state, { type: 'session.created' }, { now: 2 });
  reduceLiveEvent(state, { type: 'live.confirm.request', card: { id: 'c1', kind: 'start_engine', model: { name: 'X' }, running_model: { name: 'OldModel', file: 'old.gguf' } } }, { now: 3 });
  assert.equal(state.confirms[0].running_model.name, 'OldModel');
  reduceLiveEvent(state, { type: 'live.session_closed', reason: 'backend_error' }, { now: 4 });
  assert.equal(state.status, 'error');
  assert.ok(state.session, 'backend session record is kept so the stop button stays available');
  assert.equal(state.confirms.length, 0);
  const state2 = initialState();
  reduceLiveEvent(state2, { type: 'live.started', input_mode: 'audio', port: 1234, model: 'm' }, { now: 1 });
  reduceLiveEvent(state2, { type: 'session.created' }, { now: 2 });
  reduceLiveEvent(state2, { type: 'live.context_renewing' }, { now: 3 });
  reduceLiveEvent(state2, { type: 'live.context_renew_failed', detail: 'closed' }, { now: 4 });
  assert.equal(state2.status, 'error');
  assert.ok(state2.session, 'failed renewal also keeps the stop control available');
  reduceLiveEvent(state2, { type: 'live.stopped', reason: 'stopped' }, { now: 5 });
  assert.equal(state2.session, null);
  assert.equal(state2.status, 'idle');

  const screen = readFileSync(path.join(ui, 'js/screens/live.js'), 'utf8');
  const controller = readFileSync(path.join(ui, 'js/live/call.js'), 'utf8');
  assert.match(controller, /export function canStop\(\)/);
  assert.match(controller, /!!call\.state\.session \|\| call\.activeRequest/);
  assert.match(screen, /stage\.classList\.toggle\('has-stop', canStop\)/);
  assert.match(screen, /if \(stopBtn\) stopBtn\.disabled = !canStop/);
  assert.match(controller, /keep End usable/);
  assert.match(controller, /if \(ev\.type === 'live\.stopped'\)[\s\S]*?call\.activeRequest = false/);
  assert.match(screen, /live\.confirm_start_stops_current/);
  assert.match(readFileSync(path.join(ui, 'js/live/settings.js'), 'utf8'), /live\.privacy_search/);
  assert.match(screen, /live\.confirm_deploy_stops_current/);
  assert.match(screen, /card\.running_model/);
  const css = readFileSync(path.join(ui, 'css/live.css'), 'utf8');
  assert.match(css, /\.live-stage:not\(\.is-live\):not\(\.has-stop\) \.live-stop-btn/);
  for (const lang of ['zh-CN', 'en']) {
    const copy = JSON.parse(readFileSync(path.join(ui, 'i18n', lang + '.json'), 'utf8'));
    for (const key of ['live.privacy_search', 'live.confirm_start_stops_current', 'live.confirm_deploy_stops_current']) assert.ok(copy[key], key);
    assert.match(copy['live.privacy_search'], /Hugging Face \/ ModelScope/);
    assert.match(copy['live.confirm_start_stops_current'], /\{name\}/);
    assert.match(copy['live.confirm_deploy_stops_current'], /\{name\}/);
  }
});

test('Live wiring keeps WS in Rust, devices closed until Start, and CSP unchanged', () => {
  const html = readFileSync(path.join(ui, 'index.html'), 'utf8');
  assert.match(html, /<section class="view" data-view="live" hidden aria-labelledby="h-live"><\/section>/);
  assert.match(html, /<link rel="stylesheet" href="css\/live.css">/);
  const rail = readFileSync(path.join(ui, 'js/rail.js'), 'utf8');
  assert.match(rail, /\{ id: 'live', icon: 'bolt', label: lz\('nav\.live'\) \}/);
  const main = readFileSync(path.join(ui, 'js/main.js'), 'utf8');
  assert.match(main, /import \* as live from '\.\/screens\/live\.js'/);
  assert.match(main, /SCREENS = \{[\s\S]*help, live \}/);
  const api = readFileSync(path.join(ui, 'js/api.js'), 'utf8');
  for (const cmd of ['live_status', 'live_start', 'live_stop', 'live_append_audio', 'live_barge_in', 'live_confirm', 'live_set_paths', 'live_component_status', 'live_component_install']) {
    assert.ok(api.includes(`'${cmd}'`), cmd);
  }
  const screen = readFileSync(path.join(ui, 'js/screens/live.js'), 'utf8');
  const controller = readFileSync(path.join(ui, 'js/live/call.js'), 'utf8');
  assert.match(controller, /LiveCapture/);
  assert.match(controller, /createLivePlayback/);
  assert.match(screen, /data-action="live-start"/);
  assert.match(screen, /data-action="live-stop"/);
  assert.match(screen, /data-action="live-interrupt"/);
  assert.match(controller, /const capture = new LiveCapture/);
  assert.match(controller, /call\.capture = capture/);
  assert.match(controller, /captureStarted = await capture\.start\(\{ videoMode: video \}\)/);
  assert.match(controller, /call\.capture !== capture \|\| captureStarted === false\) \{ capture\.stop\(\)/);
  assert.match(controller, /if \(ev\.type === 'live\.stopped'\)[\s\S]*?call\.token \+= 1[\s\S]*?call\.activeRequest = false/);
  assert.match(screen, /live\.confirm_speak_or_click/);
  for (const file of ['js/screens/live.js', 'js/live/call.js', 'js/live/protocol.js', 'js/live/playback.js', 'js/live/capture.js']) {
    const src = readFileSync(path.join(ui, file), 'utf8');
    assert.doesNotMatch(src, /new WebSocket\s*\(/, `${file} must not open a WebSocket in the webview`);
    assert.doesNotMatch(src, /\bfetch\s*\(/, `${file} must not fetch a URL`);
    assert.doesNotMatch(src, /http:\/\/|https:\/\//, `${file} must not build an engine URL`);
  }
  const conf = JSON.parse(readFileSync(path.join(desktop, 'tauri.conf.json'), 'utf8'));
  assert.equal(conf.app.security.csp, "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; font-src 'self'; connect-src 'self' ipc: http://ipc.localhost; base-uri 'none'; form-action 'none'; frame-ancestors 'none'");
  const caps = JSON.parse(readFileSync(path.join(desktop, 'capabilities/default.json'), 'utf8'));
  assert.deepEqual(caps.permissions, ['core:default', 'dialog:allow-open']);
  const engine = readFileSync(path.join(desktop, 'src/real/live/engine.rs'), 'utf8');
  assert.match(engine, /"--host"\.to_string\(\),\s*"127\.0\.0\.1"/);
  assert.match(engine, /CONTEXT_SIZE: u32 = 32768/);
  assert.doesNotMatch(engine, /0\.0\.0\.0/);
  assert.match(engine, /VRAM_FULL_GPU_GIB: f64 = 27\.5/);
  assert.match(engine, /"CUDA_VISIBLE_DEVICES"/);
  const mod = readFileSync(path.join(desktop, 'src/real/live/mod.rs'), 'utf8');
  assert.match(mod, /"audio_saved": false/);
  assert.match(mod, /"frames_saved": false/);
  assert.match(mod, /"logs_media": false/);
  assert.doesNotMatch(screen, /live\.privacy_short/);
  assert.doesNotMatch(screen, /live-privacy/);
});

test('Live shows which engine and model file are in use and exposes hybrid parameters', () => {
  const screen = readFileSync(path.join(ui, 'js/live/settings.js'), 'utf8');
  assert.match(screen, /live-engine-in-use/);
  assert.match(screen, /live-model-in-use/);
  assert.match(screen, /live.engine_in_use/);
  assert.match(screen, /live.model_file_in_use/);
  assert.match(screen, /live.params_info_hybrid/);
  assert.match(screen, /max_vram_mib/);
  assert.match(screen, /ram_experts_mib/);
  const proto = readFileSync(path.join(ui, 'js/live/protocol.js'), 'utf8');
  assert.match(proto, /kind: event.kind/);
  const engine = readFileSync(path.join(desktop, 'src/real/live/engine.rs'), 'utf8');
  assert.match(engine, /FIT_MODEL_FILE/);
  assert.match(engine, /MiniCPM-o-5_5-FIT-Q4_K_S\.gguf/);
  assert.match(engine, /LEGACY_FIT_MODEL_FILE/);
  assert.match(screen, /MiniCPM-o-5_5-FIT-Q4_K_S\.gguf/);
  assert.match(screen, /FIT-Q4-Min\.gguf/);
  assert.match(engine, /poly_exe_name/);
  assert.doesNotMatch(engine, /0\.0\.0\.0/);
  for (const lang of ['zh-CN', 'en']) {
    const copy = JSON.parse(readFileSync(path.join(ui, 'i18n', lang + '.json'), 'utf8'));
    for (const key of ['live.engine_kind_hybrid', 'live.engine_kind_llama_cpp', 'live.model_kind_fit', 'live.model_kind_official', 'live.model_file_in_use', 'live.params_info_hybrid', 'msg.live_hybrid_vram_too_low', 'msg.live_engine_exited']) assert.ok(copy[key], key);
  }
});

test('leaving the Live page keeps the call; End stays available while an engine may hold VRAM', () => {
  const screen = readFileSync(path.join(ui, 'js/screens/live.js'), 'utf8');
  const controller = readFileSync(path.join(ui, 'js/live/call.js'), 'utf8');
  const destroy = screen.slice(screen.indexOf('export function destroy()'), screen.indexOf('function dockButton'));
  assert.doesNotMatch(destroy, /liveStop|session\.stop|releaseCapture/);
  const html = readFileSync(path.join(ui, 'index.html'), 'utf8');
  assert.match(html, /id="live-pill"[\s\S]*?data-action="live-stop"/);
  assert.match(controller, /function canStop\(\) \{[\s\S]*?call\.engineHeld[\s\S]*?call\.statusInfo\?\.engine\?\.running/);
  assert.match(controller, /const started = await api\.liveStart[\s\S]*?call\.engineHeld = !!started\.engine\.running/);
  assert.match(controller, /const st = await api\.liveStatus\(\)[\s\S]*?setStatusInfo\(st\)/);
  assert.match(controller, /function setStatusInfo\(status\) \{[\s\S]*?call\.engineHeld = !!status\?\.engine\?\.running/);
  assert.match(controller, /ev\.type === 'live\.started'[\s\S]*?call\.engineHeld = true/);
  assert.match(controller, /ev\.type === 'live\.stopped'[\s\S]*?call\.engineHeld = false/);
});

test('Live catalogs keep identical keys and the security copy in both languages', () => {
  assert.deepEqual(Object.keys(en).sort(), Object.keys(zh).sort());
  assert.equal(zh['live.privacy_short'], undefined);
  assert.equal(en['live.privacy_short'], undefined);
  for (const key of ['live.start', 'live.stop', 'live.confirm_speak_or_click', 'live.agent_access', 'live.agent_access_note', 'live.confirm_offline_pilot', 'live.privacy_nothing_saved', 'live.first_audio', 'live.unit_p95', 'msg.live_confirmation_expired']) {
    assert.ok(zh[key] && en[key], key);
  }
  assert.match(zh['live.confirm_speak_or_click'], /说“好的”.*说“不用了”/);
  assert.match(en['live.confirm_speak_or_click'], /Say "okay"/);
  assert.match(zh['live.agent_access_note'], /不再逐步问你；说“停”可以随时停下/);
  // the old click-only rules are gone from both languages
  for (const key of Object.keys(en).filter((k) => k.startsWith('live.'))) {
    assert.doesNotMatch(zh[key], /需要你点击确认|只说“好的”不会发送|每次发送和每个操作批准都要你点击|不算确认/, key);
    assert.doesNotMatch(en[key], /does not count|Needs your click|Every send and every approval needs your click|does not send it/, key);
  }
  assert.match(zh['live.privacy_nothing_saved'], /不写盘/);
  assert.match(en['live.privacy_nothing_saved'], /saved or logged/);
});

test('the Live page subscribes to backend events through an export that really exists', () => {
  // api.listen was never a member of `api`: the call threw, the catch swallowed it, and the page
  // waited in "connecting" for a session.created it could not receive.
  const apiSrc = readFileSync(path.join(ui, 'js/api.js'), 'utf8');
  const screen = readFileSync(path.join(ui, 'js/screens/live.js'), 'utf8');
  const controller = readFileSync(path.join(ui, 'js/live/call.js'), 'utf8');
  const start = apiSrc.indexOf('export const api = {');
  const body = apiSrc.slice(start, apiSrc.indexOf('\n};', start));
  const members = new Set([...body.matchAll(/^ {2}(\w+)\s*[:(]/gm)].map((m) => m[1]));
  for (const [, name] of (screen + controller).matchAll(/(?<![/.])\bapi\.(\w+)/g)) {
    assert.ok(members.has(name), `api.${name} is used by the Live page but is not in ui/js/api.js`);
  }
  assert.match(apiSrc, /export const listen =/);
  assert.match(controller, /import \{ api, listen \} from '\.\.\/api\.js';/);
  assert.match(controller, /await listen\('live:\/\/event', onLiveEvent\)/);
});

test('a full one-second reply chunk decodes: the engine sends about 24000 samples per unit', () => {
  // The old cap was 24 * 120 samples (0.12 s): every real chunk threw, was swallowed, and Live stayed silent.
  const second = new Float32Array(24000).fill(0.25);
  const out = float32FromBase64(float32ToBase64(second));
  assert.equal(out.length, 24000);
  assert.equal(out[23999], 0.25);
});

test('a spoken turn keeps every unit until the model ends it', () => {
  const state = initialState();
  const delta = (text) => reduceLiveEvent(state, { type: 'response.spoken.delta', steps: [{ kind: 'text', text }] }, { now: 1 });
  delta('你的电脑有两块显卡，');
  reduceLiveEvent(state, { type: 'response.spoken.end', reason: 'slot_eos' }, { now: 2 });
  delta('能跑很大的模型。');
  reduceLiveEvent(state, { type: 'response.spoken.end', reason: 'turn_eos', full_text: '能跑很大的模型。' }, { now: 3 });
  assert.equal(state.transcript.at(-1).text, '你的电脑有两块显卡，能跑很大的模型。');
  delta('还需要别的吗');
  reduceLiveEvent(state, { type: 'response.spoken.end', reason: 'listen' }, { now: 4 });
  assert.equal(state.transcript.at(-1).text, '还需要别的吗');
  assert.equal(state.currentText, '');
});

test('muting keeps the one-second timeline and silences the microphone tracks', async () => {
  const mic = fakeStream('mic');
  const cap = new LiveCapture({ mediaDevices: { getUserMedia: () => Promise.resolve(mic) }, createAudioContext: fakeMediaContext });
  assert.equal(await cap.start({ videoMode: 'none' }), true);
  cap.setMuted(true);
  assert.equal(mic.tracks[0].enabled, false);
  assert.equal(cap.level(), 0);
  cap.setMuted(false);
  assert.equal(mic.tracks[0].enabled, true);
  cap.stop();
  assert.equal(cap.muted, false);
});

test('camera and screen switch during a call without touching the microphone', async () => {
  const mic = fakeStream('mic');
  const cam = fakeStream('cam');
  const screenStream = deferred();
  const mediaDevices = {
    getUserMedia: (req) => Promise.resolve(req.video ? cam : mic),
    getDisplayMedia: () => screenStream.promise,
  };
  const cap = new LiveCapture({ mediaDevices, createAudioContext: fakeMediaContext, createElement: fakeDom().createElement });
  assert.equal(await cap.start({ videoMode: 'none' }), true);
  assert.equal(await cap.setVideo('camera'), true);
  assert.equal(cap.videoMode, 'camera');
  assert.equal(await cap.setVideo('none'), true);
  assert.equal(cap.videoMode, 'none');
  assert.equal(cam.tracks[0].stopCalls, 1);
  assert.equal(mic.tracks[0].stopCalls, 0);
  // A permission answer that arrives after the call ended is stopped, not attached.
  const pending = cap.setVideo('screen');
  cap.stop();
  const late = fakeStream('screen-late');
  screenStream.resolve(late);
  assert.equal(await pending, false);
  assert.equal(late.tracks[0].stopCalls, 1);
  assert.equal(cap.videoStream, null);
});

test('screen frames get a larger canvas while the camera stays at 640x360, encoded as JPEG q0.78', async () => {
  assert.deepEqual(CAMERA_FRAME, { width: 640, height: 360 });
  assert.deepEqual(SCREEN_FRAME, { width: 1440, height: 810 });
  assert.ok(SCREEN_FRAME.width > 640 && SCREEN_FRAME.height > 360, 'screen upload is larger than the camera canvas');
  assert.ok(SCREEN_FRAME.width * 9 === SCREEN_FRAME.height * 16, 'screen canvas keeps the 16:9 frame shape');
  // 1200x800 (3:2) letterboxes inside a 16:9 screen canvas, centered; a 16:9 screen fills it.
  const ratio = Math.min(SCREEN_FRAME.width / 1200, SCREEN_FRAME.height / 800);
  const w = Math.round(1200 * ratio);
  const h = Math.round(800 * ratio);
  assert.deepEqual(fitFrameRect(1200, 800, SCREEN_FRAME.width, SCREEN_FRAME.height), { x: Math.round((SCREEN_FRAME.width - w) / 2), y: Math.round((SCREEN_FRAME.height - h) / 2), w, h });
  assert.deepEqual(fitFrameRect(1920, 1080, SCREEN_FRAME.width, SCREEN_FRAME.height), { x: 0, y: 0, w: SCREEN_FRAME.width, h: SCREEN_FRAME.height });

  function videoCanvasDom(videoWidth, videoHeight) {
    const canvases = [];
    return {
      canvases,
      createElement(tag) {
        if (tag === 'video') {
          return { muted: false, playsInline: false, srcObject: null, style: {}, videoWidth, videoHeight, play() { return Promise.resolve(); }, remove() {} };
        }
        const canvas = {
          width: 0, height: 0, drawArgs: null, blob: null,
          getContext() { return { drawImage: (source, x, y, w, h) => { canvas.drawArgs = { x, y, w, h, videoWidth: source.videoWidth, videoHeight: source.videoHeight }; } }; },
          toBlob(cb, type, quality) {
            canvas.blob = { type, quality };
            cb(new Blob([new Uint8Array([0xFF, 0xD8, 0xFF, 0xE0, 0, 1, 2, 3])], { type: 'image/jpeg' }));
          },
        };
        canvases.push(canvas);
        return canvas;
      },
    };
  }

  const mic = fakeStream('mic');
  const camDom = videoCanvasDom(1280, 720);
  const camCap = new LiveCapture({
    mediaDevices: { getUserMedia: (req) => Promise.resolve(req.video ? fakeStream('cam') : mic), getDisplayMedia: () => Promise.resolve(fakeStream('screen')) },
    createAudioContext: fakeMediaContext,
    createElement: camDom.createElement,
  });
  assert.equal(await camCap.start({ videoMode: 'camera' }), true);
  assert.equal(camCap.canvas.width, 640);
  assert.equal(camCap.canvas.height, 360);
  const camFrame = await camCap.graspFrame();
  assert.equal(typeof camFrame, 'string');
  assert.deepEqual(camDom.canvases[0].drawArgs, { x: 0, y: 0, w: 640, h: 360, videoWidth: 1280, videoHeight: 720 });
  assert.deepEqual(camDom.canvases[0].blob, { type: 'image/jpeg', quality: 0.78 });
  camCap.stop();

  const screenDom = videoCanvasDom(1920, 1080);
  const screenCap = new LiveCapture({
    mediaDevices: { getUserMedia: () => Promise.resolve(fakeStream('mic2')), getDisplayMedia: () => Promise.resolve(fakeStream('screen2')) },
    createAudioContext: fakeMediaContext,
    createElement: screenDom.createElement,
  });
  assert.equal(await screenCap.start({ videoMode: 'screen' }), true);
  assert.equal(screenCap.canvas.width, SCREEN_FRAME.width);
  assert.equal(screenCap.canvas.height, SCREEN_FRAME.height);
  const screenFrame = await screenCap.graspFrame();
  assert.equal(typeof screenFrame, 'string');
  assert.deepEqual(screenDom.canvases[0].drawArgs, { x: 0, y: 0, w: SCREEN_FRAME.width, h: SCREEN_FRAME.height, videoWidth: 1920, videoHeight: 1080 });
  assert.deepEqual(screenDom.canvases[0].blob, { type: 'image/jpeg', quality: 0.78 });
  screenCap.stop();
});

test('captions write model names and sizes back the way they are read, and leave Chinese alone', () => {
  assert.equal(captionText('gemma杠四杠 E二B杠 it杠 Artemis，Q三下划线 K下划线 M量化，约二点二 GB'), 'gemma-4-E2B-it-Artemis，Q3_K_M量化，约2.2 GB');
  assert.equal(captionText('任务 ID是 task杠三。几个两B左右的模型'), '任务 ID是 task-3。几个2B左右的模型');
  const plain = '这是一个很好的问题，我有三个建议，杠杆原理。';
  assert.equal(captionText(plain), plain);
});

test('every live_ error the backend can return has wording in both languages', () => {
  const dir = path.join(desktop, 'src/real/live');
  const codes = new Set();
  for (const file of ['mod.rs', 'cmds.rs', 'conversation.rs', 'engine.rs', 'hybrid.rs', 'tools.rs', 'setup.rs', 'agent/mod.rs', 'agent/cmds.rs']) {
    const text = readFileSync(path.join(dir, file), 'utf8');
    for (const m of text.matchAll(/(?:coded|coded_err|err|live_error|SetupError::new)\("(live_[a-z_]+)"|"code": "(live_[a-z_]+)"/g)) codes.add(m[1] || m[2]);
  }
  codes.add('live_session_closed');
  for (const lang of ['zh-CN', 'en']) {
    const copy = JSON.parse(readFileSync(path.join(ui, 'i18n', lang + '.json'), 'utf8'));
    // live_vram_conflict is a choice card (live.conflict_body), not an error message.
    const missing = [...codes].filter((c) => c !== 'live_vram_conflict' && !copy['msg.' + c]);
    assert.deepEqual(missing, [], lang);
  }
});

test('a dropped connection is not reported as a failed context renewal', () => {
  const state = initialState();
  reduceLiveEvent(state, { type: 'live.started', input_mode: 'omni' }, { now: 1 });
  reduceLiveEvent(state, { type: 'live.socket_closed', reason: 'connection reset' }, { now: 2 });
  assert.equal(state.status, 'error');
  assert.equal(state.contextNotice, null);
  assert.equal(state.error.code, 'live_session_closed');
});

test('deploy card shows no raw planner keys, and prepare downloads move the progress row', () => {
  const screen = readFileSync(path.join(ui, 'js/screens/live.js'), 'utf8');
  const rows = screen.slice(screen.indexOf('function paramRows'), screen.indexOf('function engineName'));
  assert.doesNotMatch(rows, /Object\.entries/);
  // The offload sentences the page translates are the ones plinth_hub writes.
  const probe = readFileSync(path.join(desktop, '../plinth-hub/src/probe.rs'), 'utf8');
  for (const sentence of ['fully on the GPU', 'CPU only', 'layers on the GPU', 'layers in RAM']) {
    assert.ok(probe.includes(sentence), sentence);
    assert.ok(screen.includes(sentence), sentence);
  }
  const call = readFileSync(path.join(ui, 'js/live/call.js'), 'utf8');
  assert.match(call, /payload\.kind === 'prepare' && payload\.step === 'download'/);
});

test('agent bridge: agent text is escaped, cards survive barge-in and call end, and a send is answered by voice or click', () => {
  const view = readFileSync(path.join(ui, 'js/live/agentview.js'), 'utf8');
  for (const field of ['card.task', 'card.title', 'card.detail', 'card.folder', 'run.reply', 'run.error', 'item.text', 'run.folder']) {
    const uses = [...view.matchAll(/\$\{([^{}]*)\}/g)].map((m) => m[1]).filter((x) => x.includes(field));
    for (const use of uses) assert.match(use, /esc\(|t\(/, `${field}: ${use}`);
  }
  assert.doesNotMatch(view, /renderMarkdown|insertAdjacentHTML/);
  assert.doesNotMatch(view, /allow_always|allow-always/);
  const call = readFileSync(path.join(ui, 'js/live/call.js'), 'utf8');
  // Agent events never reach the call reducer, which clears its cards on barge-in and End.
  assert.match(call, /if \(onAgentEvent\(ev\)\) return;\s*rememberName\(ev\);\s*reduceLiveEvent/);
  const stop = call.slice(call.indexOf('export async function stop()'), call.indexOf('export async function confirm('));
  assert.doesNotMatch(stop, /agent/);
  const screen = readFileSync(path.join(ui, 'js/screens/live.js'), 'utf8');
  assert.match(screen, /confirmCard\(b\.dataset\.id, true, false, text\)/);
  // The Chinese activity sentences translated for other languages are the ones the hub writes.
  const hub = readFileSync(path.join(desktop, 'src/real/live/agent/hub.rs'), 'utf8');
  const codes = [...hub.slice(hub.indexOf('pub(crate) const LINE_CODES'), hub.indexOf('pub(crate) fn line_code')).matchAll(/"([a-z_]+)"\),/g)].map((m) => m[1]);
  assert.ok(codes.length >= 20, 'the backend lists its status line codes');
  const keys = Object.fromEntries([...view.slice(view.indexOf('const LINE_KEYS'), view.indexOf('function lineText')).matchAll(/(\w+): '(live\.[a-z_]+)'/g)].map((m) => [m[1], m[2]]));
  const copy = { zh: JSON.parse(readFileSync(path.join(ui, 'i18n/zh-CN.json'), 'utf8')), en: JSON.parse(readFileSync(path.join(ui, 'i18n/en.json'), 'utf8')) };
  // terminal lines are not shown (the state chip says it); every other code has a sentence in both languages
  const terminal = new Set(['done', 'stopped', 'failed_connect', 'failed_session', 'failed_mode', 'refused', 'limit', 'exited', 'needs_login', 'error', 'odd_end', 'failed_start_pi']);
  for (const code of codes.filter((c) => !terminal.has(c))) {
    assert.ok(keys[code], `the page knows the status line code ${code}`);
    assert.ok(copy.zh[keys[code]] && copy.en[keys[code]], keys[code]);
  }
});

test('full access: one switch in the coding-assistant settings, saved through live_agent_access, shown on the run', () => {
  const view = readFileSync(path.join(ui, 'js/live/agentview.js'), 'utf8');
  const screen = readFileSync(path.join(ui, 'js/screens/live.js'), 'utf8');
  const call = readFileSync(path.join(ui, 'js/live/call.js'), 'utf8');
  const api = readFileSync(path.join(ui, 'js/api.js'), 'utf8');
  assert.match(api, /liveAgentAccess: \(mode\) => call\('live_agent_access', \{ mode \}\)/);
  assert.match(api, /liveAgentDraft: \(id, text\) => call\('live_agent_draft', \{ id, text \}\)/);
  assert.match(screen, /api\.liveAgentDraft\(id, e\.target\.value\)/);
  assert.match(readFileSync(path.join(desktop, 'src/real/live/agent/cmds.rs'), 'utf8'), /pub async fn live_agent_draft/);
  assert.match(call, /api\.liveAgentAccess\(mode\)/);
  assert.match(view, /id="live-agent-access"[^>]*data-live-agent-access/);
  assert.match(readFileSync(path.join(desktop, 'src/real/live/agent/hub.rs'), 'utf8'), /pub fn update_task_draft/);
  assert.match(view, /<div class="live-agent-access-row"><label class="switch">/);
  assert.match(readFileSync(path.join(ui, 'css/live.css'), 'utf8'), /\.live-agent-access-row \{ display: flex; align-items: center; \}/);
  assert.match(view, /live\.agent_access_note/);
  assert.match(screen, /session\.setAgentAccess\(box\.checked \? 'full' : 'ask'\)/);
  assert.match(view, /snapshot\.access === 'full'/);
  assert.match(view, /run\.access === 'full'/);
  assert.match(view, /run\.access_fallback/);
  // the run panel keeps its Stop button while a task runs
  assert.match(view, /data-action="live-agent-stop"/);
  assert.match(readFileSync(path.join(desktop, 'src/real/mod.rs'), 'utf8'), /live_agent_access/);
  assert.match(readFileSync(path.join(desktop, 'src/lib.rs'), 'utf8'), /live_agent_access/);
});

test('Live page fixes: simple settings, one-click model download, stages, history and the mute shortcut', () => {
  const read = (f) => readFileSync(path.join(ui, f), 'utf8');
  const screen = read('js/screens/live.js');
  const settings = read('js/live/settings.js');
  const call = read('js/live/call.js');
  const info = read('js/live/info.js');
  const css = read('css/live.css');
  const view = read('js/live/agentview.js');
  const zh = JSON.parse(read('i18n/zh-CN.json'));
  const en = JSON.parse(read('i18n/en.json'));
  // 2: the sheet shows the voice and the status; the microphone/speaker panel lives in the dock button; folders, parameters and figures sit behind Advanced
  const body = settings.slice(settings.indexOf('export function settingsBody'));
  assert.ok(body.indexOf('live-voice') < body.indexOf('live-status') && body.indexOf('live-status') < body.indexOf('live-advanced-body'));
  assert.doesNotMatch(body, /id="live-mic"/, 'the old microphone select moved to the audio panel');
  const advanced = settings.slice(settings.indexOf('function advancedBody'), settings.indexOf('export function settingsBody'));
  for (const marker of ['live-engine-dir', 'live-model-dir', 'paramsInputs', 'live-stats', 'live.privacy_title']) assert.ok(advanced.includes(marker), marker);
  const visible = body.slice(0, body.indexOf('<div id="live-advanced-body"'));
  assert.doesNotMatch(visible, /live-engine-dir|live-model-dir|live-stats|PLINTH_LIVE/);
  assert.doesNotMatch(screen, /live\.requirements|live-req-line/);
  assert.doesNotMatch(css, /live-req-line/);
  // 1: choose-folder buttons and a one-click model download that survives a reload
  assert.match(settings, /data-action="live-pick-engine"/);
  assert.match(settings, /data-action="live-pick-model"/);
  assert.match(settings, /data-action="live-model-download"/);
  assert.match(screen, /'live-model-download': \(\) => \{ void agentAction\(\(\) => session\.downloadModel\(/);
  assert.match(call, /api\.liveModelDownload\(tier\)/);
  // the version picker (default Q4_K_S, sizes shown, a version that may not fit only warns) and the context length
  assert.match(settings, /id="live-model-tier"/);
  assert.match(settings, /tiers\.find\(\(x\) => x\.default\)/);
  assert.match(settings, /live\.tier_may_not_fit/);
  assert.match(settings, /data-live-param="context"/);
  assert.match(settings, /<option value="auto" selected>/, 'the context defaults to Auto');
  assert.match(settings, /live\.context_auto_line/);
  assert.match(screen, /params\.context = Math\.min\(4194304/);
  assert.match(read('js/api.js'), /live_model_download', tier \? \{ tier \} : undefined/);
  assert.match(call, /export function restoreFromStatus/);
  assert.match(call, /status\.downloads/);
  assert.match(call, /status\.session/);
  assert.match(screen, /session\.restoreFromStatus\(status\)/);
  assert.match(settings, /const modelDownloads = [\s\S]*?tierPicker\.picker[\s\S]*?live-model-download/);
  assert.match(settings, /const modelBody = [^\n]*modelDownloads/);
  assert.match(screen, /const next = await api\.liveSetPaths\(engineDir, modelDir\);[\s\S]*?drawShell\(root, next\);[\s\S]*?openDlg\(\$\('#dlg-live-settings', root\)\)/);
  assert.match(info, /function infoId\(label, points\)[\s\S]*?Math\.imul/);
  assert.doesNotMatch(info, /\+\+counter/);
  assert.match(read('../../../docs/live.md'), /answer_confirm[\s\S]*?TTS echo[\s\S]*?Deploying a model ends the current voice call/);
  assert.doesNotMatch(read('../../../docs/live.md'), /voice "okay"\s*\n?\s*never confirms/);
  assert.match(settings, /data-action="live-component-download"/);
  assert.match(settings, /data-action="live-component-cancel"/);
  assert.match(settings, /live\.engine_unsupported_gpu/);
  assert.match(settings, /live\.engine_unsupported_os/);
  assert.match(settings, /live\.engine_untested_gpu/);
  assert.match(settings, /live\.engine_vulkan_experimental/);
  assert.match(settings, /data-warning=/);
  // Changing context alone must not submit the displayed (stale) n_cpu_moe as an override.
  assert.match(screen, /paramsEdited/);
  assert.match(screen, /edited\.has\(key\)/);
  assert.match(screen, /if \(has\('n_cpu_moe'\)\)/);
  assert.match(call, /export async function downloadComponent/);
  assert.match(call, /api\.liveComponentInstall\(\)/);
  assert.match(call, /payload\.kind === 'live_engine'/);
  // 3: a failed deploy is told from its code, the raw text is one press away
  assert.match(screen, /d\.error_info\?\.code \? msgText\(d\.error_info\)/);
  // 5: stages
  assert.match(screen, /live\.stage_step/);
  assert.match(screen, /stepsHtml\(\['live\.stage_pilot_exit', 'live\.stage_load_model', 'live\.stage_ready'\]/);
  // 6: empty history blocks stay away
  assert.match(screen, /id="live-transcript-card" hidden/);
  assert.match(screen, /id="live-tools-card" hidden/);
  assert.match(screen, /toolsCard\.hidden = !state\.tools\.length/);
  // 7: the interrupt control and the shortcut
  assert.match(screen, /'speak-stop'/);
  assert.match(screen, /classList\.toggle\('is-answering', mode === 'speaking'\)/);
  assert.match(screen, /String\(e\.key\)\.toLowerCase\(\) !== 'd'/);
  assert.match(screen, /aria-keyshortcuts="Control\+D"/);
  assert.match(en['live.mute_tip'], /Ctrl\+D/);
  assert.match(zh['live.unmute_tip'], /Ctrl\+D/);
  // 8: sentences are written from codes; sizes and waits come from the payload
  assert.match(screen, /const ENTRY_KEYS = \{/);
  assert.match(view, /const LINE_KEYS = \{/);
  assert.match(view, /card\.timeout_s/);
  assert.match(view, /agent\.download_bytes/);
  assert.doesNotMatch(view, /254 MB|62 MB|10 \u5206\u949f/);
  for (const code of Object.keys(JSON.parse(JSON.stringify({ confirm_download: 1 })))) assert.ok(zh['live.entry_text.' + code] && en['live.entry_text.' + code], code);
  const entryKeys = [...screen.slice(screen.indexOf('const ENTRY_KEYS'), screen.indexOf('function entryText')).matchAll(/'(live\.entry_text\.[a-z_]+)'/g)].map((m) => m[1]);
  assert.ok(entryKeys.length >= 20);
  for (const key of entryKeys) assert.ok(zh[key] && en[key], key);
  // the design rules: info buttons (not folds) with an icon per point, framed clickable things
  assert.match(info, /class="live-info-btn"/);
  assert.match(info, /aria-expanded="false"/);
  // The popover lives inside its span with span rows, so it survives inside a <p> error line.
  assert.match(info, /<span class="live-info-card"/);
  assert.match(info, /<span class="live-info-row">/);
  assert.match(info, /function placeInfoCard\(card, btn\)/);
  assert.match(info, /card\.dataset\.placement = up \? 'up' : 'down'/);
  assert.match(css, /\.live-info-card \{[^}]*max-height:[^}]*overflow-y: auto/);
  assert.match(css, /\.live-info-card\[data-placement="up"\]/);
  assert.match(css, /\.live-info-card \.live-info-row \{/);
  assert.doesNotMatch(settings + view, /<details/);
  assert.match(css, /\.live-info-btn[^{]*\{[^}]*border/);
  assert.match(css, /\.live-pill-btn \{ border-color: currentcolor; \}/);
  // no full stops in the Chinese Live text
  for (const [key, value] of Object.entries(zh)) {
    if (key.startsWith('live.') || key.startsWith('msg.live_')) assert.doesNotMatch(String(value), /\u3002/, key);
  }
});

test('statusHtml renders the untested-card warning in installed and missing engine states', async () => {
  const hadWindow = Object.prototype.hasOwnProperty.call(globalThis, 'window');
  const hadDocument = Object.prototype.hasOwnProperty.call(globalThis, 'document');
  const oldWindow = globalThis.window;
  const oldDocument = globalThis.document;
  // settings.js reaches util.js -> call.js -> api.js, which reads window.__TAURI__ at import time.
  globalThis.window = globalThis.window || {};
  globalThis.document = globalThis.document || { documentElement: {}, querySelector: () => null, querySelectorAll: () => [] };
  try {
    const i18n = await import(pathToFileURL(path.join(ui, 'js/i18n.js')).href);
    i18n.setCatalogs({ en, 'zh-CN': zh });
    i18n.setLanguage('en');
    const { statusHtml } = await import(pathToFileURL(path.join(ui, 'js/live/settings.js')).href);
    const asset = {
      name: 'plinth-live-engine-windows-x64-cuda13.4-sm75-sm80-sm86-sm89-sm120.zip',
      url: 'https://github.com/sc117-labs/plinth-live-engine/releases/download/v0.1.1/plinth-live-engine-windows-x64-cuda13.4-sm75-sm80-sm86-sm89-sm120.zip',
      size: 784_531_297,
      sha256: 'bddcac68f7e77354354a5c263e219df8ded139e222ec21b6809c76c87ac70ada',
    };
    const status = (component) => ({
      engine: { kind: 'hybrid', component: { supported: true, reason: null, warning: 'untested_gpu', download_bytes: 784_531_297, pinned_version: '0.1.1', asset, ...component } },
      model: { installed: false },
      model_tiers: [],
    });
    const installed = statusHtml(status({ installed: true, state: 'installed', version: '0.1.1' }), null, null);
    assert.match(installed, /data-warning="untested_gpu"/);
    assert.match(installed, /Not tested on this card/);
    assert.doesNotMatch(installed, /data-action="live-component-download"/);
    const missing = statusHtml(status({ installed: false, state: 'not_installed', version: null }), null, null);
    assert.match(missing, /data-warning="untested_gpu"/);
    assert.match(missing, /Not tested on this card/);
    assert.match(missing, /data-action="live-component-download"/, 'an untested supported card keeps the engine download button');
    i18n.setLanguage('zh-CN');
    const zhMissing = statusHtml(status({ installed: false, state: 'not_installed', version: null }), null, null);
    assert.match(zhMissing, /data-warning="untested_gpu"/);
    assert.match(zhMissing, /未在这张显卡上测试过/);
    assert.match(zhMissing, /data-action="live-component-download"/);
    i18n.setLanguage('en');
    const igpu = statusHtml(status({ warning: 'igpu_ram_short', installed: false, state: 'not_installed', version: null }), null, null);
    assert.match(igpu, /data-warning="igpu_ram_short"/);
    assert.match(igpu, /shares system RAM/);
    i18n.setLanguage('zh-CN');
    assert.match(statusHtml(status({ warning: 'igpu_ram_short', installed: false, state: 'not_installed', version: null }), null, null), /显存与系统内存共用/);
    i18n.setLanguage('en');
    const tested = statusHtml(status({ warning: null, installed: false, state: 'not_installed', version: null }), null, null);
    assert.doesNotMatch(tested, /data-warning=/);
  } finally {
    if (hadWindow) globalThis.window = oldWindow; else delete globalThis.window;
    if (hadDocument) globalThis.document = oldDocument; else delete globalThis.document;
  }
});

test('statusHtml renders the experimental Vulkan warning in installed and missing engine states', async () => {
  const hadWindow = Object.prototype.hasOwnProperty.call(globalThis, 'window');
  const hadDocument = Object.prototype.hasOwnProperty.call(globalThis, 'document');
  const oldWindow = globalThis.window;
  const oldDocument = globalThis.document;
  globalThis.window = globalThis.window || {};
  globalThis.document = globalThis.document || { documentElement: {}, querySelector: () => null, querySelectorAll: () => [] };
  try {
    const i18n = await import(pathToFileURL(path.join(ui, 'js/i18n.js')).href);
    i18n.setCatalogs({ en, 'zh-CN': zh });
    i18n.setLanguage('en');
    const { statusHtml } = await import(pathToFileURL(path.join(ui, 'js/live/settings.js')).href);
    const asset = { name: 'plinth-live-engine-windows-x64-vulkan.zip', url: 'https://github.com/sc117-labs/plinth-live-engine/releases/download/v0.1.2/plinth-live-engine-windows-x64-vulkan.zip', size: 25936288, sha256: '1096ed3681f4d7cfd15713e32933f3a27e1ee46a1db724947d8c3bc7bda7d169' };
    const status = (component) => ({
      engine: { kind: 'llama_cpp', component: { supported: true, reason: null, warning: 'vulkan_experimental', bundle: 'vulkan_standalone', download_bytes: 25936288, pinned_version: '0.1.2', asset, ...component } },
      model: { installed: false },
      model_tiers: [],
    });
    const installed = statusHtml(status({ installed: true, state: 'installed', version: '0.1.2' }), null, null);
    assert.match(installed, /data-warning="vulkan_experimental"/);
    assert.match(installed, /Experimental Vulkan engine/);
    assert.doesNotMatch(installed, /data-action="live-component-download"/);
    const missing = statusHtml(status({ installed: false, state: 'not_installed', version: null }), null, null);
    assert.match(missing, /data-warning="vulkan_experimental"/);
    assert.match(missing, /Experimental Vulkan engine/);
    assert.match(missing, /data-action="live-component-download"/, 'an experimental supported card keeps the engine download button');
    i18n.setLanguage('zh-CN');
    const zhMissing = statusHtml(status({ installed: false, state: 'not_installed', version: null }), null, null);
    assert.match(zhMissing, /data-warning="vulkan_experimental"/);
    assert.match(zhMissing, /实验性 Vulkan 引擎/);
    assert.match(zhMissing, /data-action="live-component-download"/);
    i18n.setLanguage('en');
    const tested = statusHtml(status({ warning: null, installed: false, state: 'not_installed', version: null }), null, null);
    assert.doesNotMatch(tested, /data-warning=/);
  } finally {
    if (hadWindow) globalThis.window = oldWindow; else delete globalThis.window;
    if (hadDocument) globalThis.document = oldDocument; else delete globalThis.document;
  }
});

test('local user speech captions show partial text, then a final user transcript, and never become an assistant turn', () => {
  const state = initialState();
  reduceLiveEvent(state, { type: 'live.started', input_mode: 'audio', port: 1234, model: 'm' }, { now: 1 });
  reduceLiveEvent(state, { type: 'session.created' }, { now: 2 });
  reduceLiveEvent(state, { type: 'live.transcript', role: 'user', final: false, text: '帮我把 Plinth' }, { now: 3 });
  assert.equal(state.userPartial, '帮我把 Plinth');
  assert.equal(state.transcript.length, 0, 'partial words are not history yet');
  reduceLiveEvent(state, { type: 'live.transcript', role: 'user', final: true, text: '帮我把 Plinth 的 GitHub 仓库 commit 一下' }, { now: 4 });
  assert.equal(state.userPartial, '');
  assert.equal(state.transcript.at(-1).kind, 'user');
  assert.equal(state.transcript.at(-1).text, '帮我把 Plinth 的 GitHub 仓库 commit 一下');
  reduceLiveEvent(state, { type: 'response.spoken.end', full_text: '好的，我来看看' }, { now: 5 });
  assert.equal(state.transcript.at(-1).kind, 'assistant');
  const screen = readFileSync(path.join(ui, 'js/screens/live.js'), 'utf8');
  assert.match(screen, /state\.userPartial/);
  assert.match(screen, /is-user/);
  assert.match(screen, /live\.you/);
  const protocol = readFileSync(path.join(ui, 'js/live/protocol.js'), 'utf8');
  assert.match(protocol, /live\.transcript/);
  const controller = readFileSync(path.join(ui, 'js/live/call.js'), 'utf8');
  assert.match(controller, /api\.liveAppendAudio\(audio, i === 0 \? frame : null, modelSpeaking, headphones, shownToken, voiceQuiet, i === 0 && frame \? frameMode : 'none'\)/);
  assert.match(controller, /uplinkPacker\.push\(outUnit\)/);
  assert.match(controller, /const shownToken = call\.shownToken;[\s\S]*?const voiceQuiet = !call\.muted && level <= SPEECH_RMS;/);
  assert.match(controller, /const mode = capture\.videoMode;[\s\S]*?frame = await capture\.graspFrame\(\); frameMode = mode/);
  const rust = readFileSync(path.join(desktop, 'src/real/live/speech.rs'), 'utf8');
  assert.match(rust, /response\.spoken\.delta/);
  assert.match(rust, /is_audible/);
  assert.match(rust, /append_entry\(&self\.app, &self\.conversation_id, "user"/);
  assert.match(rust, /plinth_asr::SpeechDetector/);
});

test('measured q8 context and tier fields: q8_0 KV, ceilings and no static requirement hints', () => {
  const read = (f) => readFileSync(path.join(desktop, f), 'utf8');
  const engine = read('src/real/live/engine.rs');
  assert.match(engine, /CONTEXT_BYTES_PER_TOKEN: u64 = 10_714;/);
  assert.match(engine, /\(8 \* 1024, 32_768\),[\s\S]*?\(12 \* 1024, 65_536\),[\s\S]*?\(16 \* 1024, 131_072\),[\s\S]*?\(u64::MAX, 262_144\)/);
  assert.match(engine, /min_vram_gb: 8, recommended_vram_gb: 12/);
  assert.match(engine, /min_vram_gb: 8, recommended_vram_gb: 16/);
  assert.match(engine, /min_vram_gb: 10, recommended_vram_gb: 16/);
  assert.match(engine, /min_vram_gb: 10, recommended_vram_gb: 24/);
  assert.match(engine, /min_vram_gb: 12, recommended_vram_gb: 24/);
  assert.match(read('src/real/live/hybrid.rs'), /"--kv"\.into\(\), "q8_0"\.into\(\)/);
  const settings = read('ui/js/live/settings.js');
  assert.doesNotMatch(settings, /live\.tier_vram_hint|live\.tier_ram_hint|live-tier-hint/);
  assert.doesNotMatch(settings, /recommended_vram_gb|small_card_ram_gb/);
  assert.match(settings, /live\.tier_may_not_fit/);
  for (const key of ['live.tier_vram_hint', 'live.tier_ram_hint', 'live.requirements']) assert.ok(!(key in zh) && !(key in en), key);
  assert.ok(zh['live.tier_may_not_fit'] && en['live.tier_may_not_fit']);
});

test('typing mode: call without a microphone, keep camera, typed turns enter the record and measure first audio', async () => {
  // Missing microphone: the call starts in typing mode instead of failing.
  const denied = new LiveCapture({
    mediaDevices: { getUserMedia: () => Promise.reject(Object.assign(new Error('denied'), { name: 'NotAllowedError' })) },
    createAudioContext: fakeMediaContext,
  });
  assert.equal(await denied.start({ videoMode: 'none' }), true);
  assert.equal(denied.active, true);
  assert.equal(denied.micReady, false);
  assert.equal(denied.micError.name, 'NotAllowedError');
  denied.stop();

  // No microphone, camera still works: typing mode does not cost the picture.
  const cam = fakeStream('cam-typing');
  let calls = 0;
  const cap = new LiveCapture({
    mediaDevices: {
      getUserMedia(req) {
        calls += 1;
        return req.video ? Promise.resolve(cam) : Promise.reject(Object.assign(new Error('missing'), { name: 'NotFoundError' }));
      },
    },
    createAudioContext: fakeMediaContext,
    createElement: fakeDom().createElement,
  });
  assert.equal(await cap.start({ videoMode: 'camera' }), true);
  assert.equal(calls, 2);
  assert.equal(cap.micReady, false);
  assert.equal(cap.micError.name, 'NotFoundError');
  assert.equal(cap.videoMode, 'camera');
  assert.ok(cap.streams.includes(cam));
  cap.stop();

  // A typed turn is shown as the user; the first reply audio measures from the typed send time.
  const state = initialState();
  reduceLiveEvent(state, { type: 'live.started', input_mode: 'omni' }, { now: 0 });
  noteTypedInput(state, '  请用中文回答  ', 100);
  assert.equal(state.transcript.at(-1).text, '请用中文回答');
  assert.equal(state.transcript.at(-1).user, true);
  assert.equal(state.awaitingFirstAudio, true);
  reduceLiveEvent(state, { type: 'response.spoken.delta', steps: [{ kind: 'text', text: '好的' }], audio: 'AACAPw' }, { now: 350 });
  assert.equal(state.firstAudioMs, 250);
  reduceLiveEvent(state, { type: 'response.spoken.end', reason: 'turn_eos', full_text: '好的' }, { now: 380 });
  assert.equal(state.transcript.at(-1).text, '好的');
  assert.equal(state.transcript.at(-1).user, false);

  // Sending while the model is speaking barges in, marking the spoken reply interrupted.
  reduceLiveEvent(state, { type: 'response.spoken.delta', steps: [{ kind: 'text', text: '还在说话' }], audio: 'AACAPw' }, { now: 400 });
  reduceLiveEvent(state, { type: 'live.barge_in' }, { now: 420 });
  assert.equal(state.transcript.at(-1).interrupted, true);
  assert.equal(state.currentText, '');

  const read = (f) => readFileSync(path.join(ui, f), 'utf8');
  const screen = read('js/screens/live.js');
  const controller = read('js/live/call.js');
  const api = read('js/api.js');
  const css = read('css/live.css');
  assert.match(screen, /id="live-type-input"[^>]*type="text"/);
  assert.match(screen, /id="live-type-send"[^>]*data-action="live-type-send"/);
  assert.doesNotMatch(screen, /id="live-mic-off"/);
  assert.match(screen, /if \(mode === 'listening' && call\.typing\) return t\(call\.micOffKey \|\| 'live\.hint_type'\)/);
  assert.match(screen, /export function onKey\(e\) \{[\s\S]*?composing\(e\)[\s\S]*?void sendTyped\(\)/);
  assert.match(screen, /const typeRow = \$\('#live-type-row', root\);\s*if \(typeRow\) typeRow\.hidden = state\.status !== 'listening';/);
  assert.match(controller, /call\.typing = !capture\.micReady/);
  assert.match(controller, /if \(call\.typing\) extra\.typing = true/);
  assert.match(controller, /export async function sendText\(text, shownToken = call\.shownToken\) \{[\s\S]*?await bargeIn\(\)[\s\S]*?noteTypedInput\(call\.state, value, performance\.now\(\)\)[\s\S]*?api\.liveSendText\(value, frame, !!call\.typing, shownToken, frame \? frameMode : 'none'\)/);
  assert.match(screen, /view\.typeStartedToken/);
  assert.match(screen, /if \(e\.target\.id === 'live-type-input'\) \{[\s\S]*?if \(e\.target\.value\) \{[\s\S]*?if \(view\.typeStartedToken == null\) view\.typeStartedToken = call\.shownToken;/);
  assert.match(screen, /const startedToken = mine\.typeStartedToken \?\? call\.shownToken;[\s\S]*?await session\.sendText\(text, startedToken\)/);
  assert.match(api, /liveSendText: \(text, video_frame = null, typing = false, shown_token = null, video_mode = 'none'\) => call\('live_send_text'/);
  assert.match(api, /liveSetTyping: \(typing\) => call\('live_set_typing'/);
  assert.match(css, /\.live-type \{[^}]*display: flex/);
  assert.match(css, /\.live-room \.live-type-send\.btn \{[^}]*border:/);
  assert.doesNotMatch(css, /\.live-mic-off/);
  const backend = readFileSync(path.join(desktop, 'src/real/live/mod.rs'), 'utf8');
  assert.match(backend, /pub async fn send_text\(app: &Arc<App>, text: &str/);
  assert.match(backend, /pub async fn send_text_for_shown\(app: &Arc<App>, text: &str/);
  assert.match(backend, /\"type\": \"input\.standalone_event\"/);
  assert.match(backend, /pub fn pump_typing_unit/);
  assert.match(backend, /pub fn silent_audio_b64/);
  assert.match(readFileSync(path.join(desktop, 'src/real/live/cmds.rs'), 'utf8'), /pub async fn live_send_text/);
  for (const key of ['live.status_typing', 'live.hint_type', 'live.type_label', 'live.type_placeholder', 'live.type_send', 'live.type_failed', 'live.mic_off_missing', 'live.mic_off_denied', 'live.mic_off_busy', 'live.mic_off_unavailable', 'msg.live_invalid_text']) {
    assert.ok(zh[key] && en[key], key);
  }
  // One short reason line in typing mode, no duplicate pill; the card hint follows typing vs voice.
  assert.match(screen, /typing \? 'live\.confirm_type_or_click' : 'live\.confirm_speak_or_click'/);
  assert.match(screen, /ico\(typing \? 'send' : 'mic', true\)/);
  for (const key of ['live.confirm_type_or_click', 'live.agent_type_send_or_click', 'live.agent_perm_type']) {
    assert.ok(zh[key] && en[key], key);
  }
  assert.match(en['live.confirm_type_or_click'], /Type "yes".*"no"/);
  assert.match(zh['live.confirm_type_or_click'], /输入“yes”.*“no”/);
  assert.match(en['live.mic_off_missing'], /No microphone/);
  assert.match(zh['live.mic_off_missing'], /没有找到麦克风/);
  for (const key of ['live.mic_off_missing', 'live.mic_off_denied', 'live.mic_off_busy', 'live.mic_off_unavailable', 'live.hint_type']) {
    assert.ok(String(en[key]).length <= 40 && String(zh[key]).length <= 18, key);
  }
  // The card is focused for screen readers; no second clipped focus ring around its border.
  assert.match(css, /\.live-confirm-card:focus, \.live-confirm-card:focus-visible \{ outline: none; \}/);
  assert.match(en['live.convs_note'], /typed messages|messages/);
  assert.match(zh['live.convs_note'], /输入的文字/);
  assert.doesNotMatch(en['live.convs_note'], /gives no text/);
  assert.doesNotMatch(zh['live.convs_note'], /不提供你说话的文字/);
});

test('coding assistant cards read Installed with version, name what Connect installs and never show 0 MB', () => {
  const read = (f) => readFileSync(path.join(desktop, f), 'utf8');
  const view = read('ui/js/live/agentview.js');
  assert.doesNotMatch(view, /fmtBytes/);
  assert.match(view, /export function agentStatusText\(agent\)/);
  assert.match(view, /if \(agent\.ready\) return t\('live\.agent_connected'\)/);
  assert.match(view, /if \(agent\.found\) return t\('live\.agent_installed'\)/);
  assert.match(view, /function agentDownloadSize\(bytes\) \{[\s\S]*?n >= 1e6[\s\S]*?MB[\s\S]*?n >= 1e3[\s\S]*?KB/);
  assert.match(view, /function connectLine\(agent\) \{[\s\S]*?live\.agent_connect_installs[\s\S]*?live\.agent_connect_checks/);
  assert.match(view, /const size = bytes > 0 \? agentDownloadSize\(bytes\) : ''/);
  assert.match(view, /const connectLabel = size \? t\('live\.agent_connect_size', \{ size \}\) : t\('live\.agent_connect'\)/);
  assert.doesNotMatch(view, /live-agent-download-size/);
  assert.ok(zh['live.agent_connect_size'] && en['live.agent_connect_size']);
  assert.match(en['live.agent_connect_size'], /Connect \{size\}/);
  assert.match(zh['live.agent_connect_size'], /连接 \{size\}/);
  for (const key of ['live.agent_installed', 'live.agent_connect_installs', 'live.agent_connect_checks', 'live.agent_what_claude', 'live.agent_what_codex', 'live.agent_what_pi', 'live.agent_what_bridge', 'live.agent_note_cli_too_old', 'live.agent_note_pi_too_old']) {
    assert.ok(zh[key] && en[key], key);
  }
  assert.match(view, /agent\.id === 'pi' \? t\('live\.agent_note_pi_too_old'\)/);
  assert.doesNotMatch(en['live.agent_note_pi_too_old'], /Update it/i);
  assert.match(en['live.agent_note_pi_too_old'], /Connect installs/i);
  assert.match(zh['live.agent_note_pi_too_old'], /连接会安装/);
  assert.match(en['live.agent_connect_installs'], /Installs/);
  assert.match(zh['live.agent_connect_installs'], /需要安装/);
  assert.match(en['live.agent_connect_checks'], /nothing is downloaded/i);
  assert.match(zh['live.agent_connect_checks'], /不下载/);
  const defs = read('src/real/live/agent/defs.rs');
  assert.match(defs, /let mut download_bytes: Option<u64> = None;/);
  assert.match(defs, /download_bytes = acp_component::spec_for\(id\)\.map\(\|s\| s\.size\);/);
  assert.ok(defs.indexOf('download_bytes = acp_component') < defs.indexOf('Source::Pi => {}'));
  const pi = read('src/real/live/agent/pi.rs');
  assert.match(pi, /pi_component::local_pi\(\)/);
  assert.match(pi, /pi_component::LOCAL_MIN_VERSION/);
  assert.match(pi, /out\.download_bytes = None/);
  assert.match(pi, /out\.version = local\.version\.clone\(\)/);
  const engines = readFileSync(path.join(desktop, '..', 'plinth-engines/src/pi_component.rs'), 'utf8');
  assert.match(engines, /pub const LOCAL_MIN_VERSION: &str = "1\.10\.0";/);
  assert.match(engines, /pub fn local_pi\(\) -> Option<LocalPi>/);
});

test('conversation record shows a readable tool list and keeps raw JSON behind a framed expand button', () => {
  const read = (f) => readFileSync(path.join(ui, f), 'utf8');
  const screen = read('js/screens/live.js');
  const css = read('css/live.css');
  assert.match(screen, /function parseToolResult\(value\)/);
  assert.match(screen, /function modelListHtml\([\s\S]*?slice\(0, 5\)[\s\S]*?live\.tool_more/);
  assert.match(screen, /function toolResultHtml\(name, value(?:, key = '')?\)/);
  assert.match(screen, /class="btn btn-outline sm live-raw-btn" data-action="live-raw" aria-expanded="\$\{expanded \? 'true' : 'false'\}" aria-controls="\$\{esc\(id\)\}"/);
  assert.match(screen, /<pre id="\$\{esc\(id\)\}" class="live-raw-body mono"\$\{expanded \? '' : ' hidden'\}>/);
  assert.match(screen, /rawOpen: new Set\(\)/);
  assert.match(screen, /view\.rawOpen\.add\(body\.id\)/);
  assert.match(screen, /if \(x\.kind === 'tool'\) \{[\s\S]*?toolResultHtml\(x\.tool, x\.text, key\)/);
  assert.match(screen, /toolCardHtml[\s\S]*?toolResultHtml\(tool\.name, tool\.result, `card-\$\{tool\.id\}`\)/);
  assert.match(screen, /'live-raw': \(b\) => \{[\s\S]*?body\.hidden = !open[\s\S]*?aria-expanded/);
  assert.match(css, /\.live-tool-list li \{[^}]*border:/);
  assert.match(css, /\.live-raw-body \{[^}]*border:/);
  assert.match(css, /\.live-raw-body\[hidden\] \{ display: none; \}/);
  assert.match(read('i18n/zh-CN.json'), /"live\.tool_raw": "原始数据"/);
  assert.match(read('i18n/en.json'), /"live\.tool_raw": "Raw data"/);
  for (const key of ['live.tool_raw', 'live.tool_raw_hide', 'live.tool_list_empty', 'live.tool_more', 'live.tool_not_running', 'live.tool_stopping', 'live.tool_already_running', 'live.tool_already_downloaded']) {
    assert.ok(zh[key] && en[key], key);
  }
  const tools = readFileSync(path.join(desktop, 'src/real/live/tools.rs'), 'utf8');
  assert.match(tools, /\.chars\(\)\.take\(64_000\)/);
  // Web search sources show in the record panel as clickable titles with snippets; the model gets a URL-free text.
  assert.match(screen, /function sourceListHtml\(data\)/);
  assert.match(screen, /Array\.isArray\(data\.sources\)[\s\S]*?sourceListHtml\(data\)/);
  assert.match(screen, /data-action="live-open-url" data-url=/);
  assert.match(screen, /case 'web_search': return t\('live\.tool_name_web_search'\)/);
  assert.match(screen, /case 'work_task': return t\('live\.tool_name_work_task'\)/);
  assert.match(screen, /kind === 'web_search'/);
  assert.ok(zh['live.tool_name_web_search'] && en['live.tool_name_web_search']);
  assert.ok(zh['live.tool_name_work_task'] && en['live.tool_name_work_task']);
  assert.ok(zh['live.confirm_search_title'] && en['live.confirm_search_title']);
  assert.ok(zh['live.confirm_search_body'] && en['live.confirm_search_body']);
  assert.ok(zh['live.entry_text.confirm_web_search'] && en['live.entry_text.confirm_web_search']);
  for (const code of ['confirm_web_search', 'work_started', 'work_done', 'work_failed', 'work_stopped']) {
    assert.match(screen, new RegExp(`${code}: 'live\.entry_text\.${code}'`), `history code ${code} is translated`);
  }
  const websearch = readFileSync(path.join(desktop, 'src/real/live/websearch.rs'), 'utf8');
  assert.match(websearch, /fn speakable_text/);
  assert.match(websearch, /search_backend::run\(&proxy, config, query/);
  assert.match(websearch, /check_after_confirm/);
});

test('preset voices: built-in default, pinned on-demand downloads, restart line and framed control', async () => {
  const read = (f) => readFileSync(path.join(ui, f), 'utf8');
  const readRust = (f) => readFileSync(path.join(desktop, 'src/real/live', f), 'utf8');
  const voices = read('js/live/voices.js');
  const settings = read('js/live/settings.js');
  const screen = read('js/screens/live.js');
  const call = read('js/live/call.js');
  const api = read('js/api.js');
  const css = read('css/live.css');
  const rust = readRust('voices.rs');
  const engine = readRust('engine.rs');
  const mod = readRust('mod.rs');
  const cmds = readRust('cmds.rs');
  // Display names in both languages, with the built-in default kept as the default choice.
  for (const [id, enName, zhName] of [
    ['default', 'Built-in default', '内置默认'],
    ['qingling', 'Qingling · Captain', '晴铃 · 小队长'],
    ['xiyin', 'Xiyin · Night Flight', '汐音 · 夜航'],
    ['lively_girl', 'Lively', '元气少女'],
    ['warm_female', 'Warm', '温柔女声'],
    ['cool_female', 'Composed', '清冷御姐'],
    ['calm_male', 'Calm', '沉稳男声'],
    ['bright_male', 'Bright', '阳光男声'],
    ['neutral', 'Neutral', '中性声线'],
  ]) {
    assert.equal(en[`live.voice_${id}`], enName);
    assert.equal(zh[`live.voice_${id}`], zhName);
  }
  assert.match(en['live.voice_restart'], /restarts the engine/);
  assert.match(zh['live.voice_restart'], /重启引擎/);
  assert.match(voices, /t\(`live\.voice_\$\{id\}`\)/);
  assert.match(voices, /status\?\.voices\?\.selected \|\| status\?\.voices\?\.default \|\| 'default'/);
  assert.match(voices, /builtin: true/);
  assert.match(voices, /data-action="live-voice-download"/);
  assert.match(voices, /data-action="live-voice-cancel"/);
  assert.match(voices, /live\.voice_download_size/);
  assert.match(voices, /live\.voice_restart/);
  assert.match(voices, /disabled/);
  // The row with infoButton must be a div: a <ul> inside <p> would be reparsed out of the button's span and the info card would never open.
  assert.match(voices, /<div class="live-row-line">\$\{ico\('refresh', true\)\}<span>\$\{esc\(t\('live\.voice_restart'\)\)\}<\/span>\$\{info\}<\/div>/);
  assert.match(voices, /<div class="live-row-line" role="alert">[\s\S]*?infoButton\([\s\S]*?<\/div>/);
  assert.doesNotMatch(voices, /<p class="live-row-line"[^>]*>[^<]*\$\{info\}/);
  // The settings sheet places the voice section before the status rows and outside Advanced (no walls of text).
  const body = settings.slice(settings.indexOf('export function settingsBody'));
  assert.ok(body.indexOf('live-voice') < body.indexOf('live-status'));
  assert.doesNotMatch(body, /id="live-mic"/, 'the audio device panel lives in the dock button');
  assert.match(body, /id="live-voice-box"[\s\S]*?voiceSectionHtml/);
  // Chosen before a call starts: disabled while a call/deploy is running, updated through live_set_voice + live_voice_download.
  assert.match(screen, /const voiceBusy = session\.isActive\(\) \|\| call\.starting \|\| call\.detached \|\| session\.isDeploying\(\)/);
  assert.match(screen, /voiceSectionHtml\(call\.statusInfo \|\| \{\}, call\.voiceDl, voiceBusy\)/);
  assert.match(screen, /e\.target\.id === 'live-voice'[\s\S]*?void changeVoice\(e\.target\.value\)/);
  assert.match(screen, /'live-voice-download':[\s\S]*?session\.downloadVoice/);
  assert.match(screen, /'live-voice-cancel':[\s\S]*?session\.cancelVoiceDownload/);
  assert.match(call, /export async function setVoice\(id\)[\s\S]*?api\.liveSetVoice\(id\)[\s\S]*?await downloadVoice\(id\)/);
  assert.match(call, /export async function downloadVoice\(id\)[\s\S]*?api\.liveVoiceDownload\(id\)/);
  assert.match(call, /payload\.kind === 'live_voice'/);
  assert.match(call, /const VOICE_REPO = 'SC117\/Plinth-Live-Voices'/);
  assert.match(api, /liveSetVoice: \(id\) => call\('live_set_voice', \{ id \}\)/);
  assert.match(api, /liveVoiceDownload: \(id\) => call\('live_voice_download', \{ id \}\)/);
  assert.match(readFileSync(path.join(desktop, 'src/real/mod.rs'), 'utf8'), /live::cmds::live_voice_download/);
  assert.match(readFileSync(path.join(desktop, 'src/lib.rs'), 'utf8'), /mock_audio::live_set_voice/);
  // Framed controls: a bordered panel, the select and buttons are framed by the shared styles.
  assert.match(css, /\.live-voice-panel \{[^}]*border:/);
  assert.match(css, /\.live-voice-panel \.input \{[^}]*max-width: 100%/);
  // On-demand download uses the shared downloader settings (HF / hf-mirror / ModelScope order) and pins size + SHA-256.
  assert.match(rust, /DownloaderConfig::from_settings\(&app\.settings\(\)\)/);
  assert.match(rust, /expected_sha256: Some/);
  assert.match(rust, /expected_size: Some/);
  assert.match(rust, /sha256: "[0-9a-f]{64}"/);
  assert.match(rust, /pub const VOICE_REPO: &str = "SC117\/Plinth-Live-Voices"/);
  assert.match(rust, /pub const VOICE_REPO_REVISION: &str = "[0-9a-f]{40}"/);
  assert.match(rust, /pub const VOICE_DEFAULT: &str = "default"/);
  for (const id of ['qingling', 'xiyin', 'lively_girl', 'warm_female', 'cool_female', 'calm_male', 'bright_male', 'neutral']) {
    assert.match(rust, new RegExp(`id: "${id}"`), id);
  }
  assert.match(cmds, /pub async fn live_set_voice/);
  assert.match(cmds, /pub async fn live_voice_download/);
  assert.match(cmds, /live_voice_unknown/);
  // The built-in default keeps the existing session.init segments; a preset voice adds its audio reference.
  assert.match(engine, /fn session_init_message_with_voice/);
  assert.match(engine, /"kind": "audio"/);
  assert.match(engine, /模仿音频样本的音色并生成新的内容/);
  assert.match(mod, /session_init_message_with_context_prompt\(input_mode, max_tokens, recap\.as_deref\(\), Some\(&call_prompt\)\)/);
  assert.match(mod, /session_init_message_with_voice_prompt\(input_mode, max_tokens, recap\.as_deref\(\), Some\(ref_b64\), Some\(&call_prompt\)\)/);
  assert.match(mod, /check_voice_dir/);
  assert.match(mod, /live_voice_unlinkable/);
  assert.match(mod, /VoiceOverlayGuard/);
  assert.match(mod, /prepare_overlay/);
  assert.match(mod, /"voice": selected_voice/);
  // The staged overlay never edits the user's model folder and is removed with the engine.
  assert.match(rust, /\.plinth-live-voice-roots/);
  assert.match(rust, /std::fs::hard_link/);
  assert.match(engine, /voice_root: Option<PathBuf>/);
  assert.match(engine, /remove_overlay\(&root\)/);
  // Error codes have wording in both languages.
  for (const key of ['msg.live_voice_unknown', 'msg.live_voice_missing', 'msg.live_voice_invalid', 'msg.live_voice_stage_failed', 'msg.live_voice_unlinkable']) {
    assert.ok(zh[key] && en[key], key);
  }
  for (const key of Object.keys(zh).filter((k) => k.startsWith('live.'))) assert.doesNotMatch(zh[key], /\u3002/, key);
});

test('one-click setup: one primary button, one size line, one progress view, cancel/resume and Pi retry in both languages', async () => {
  const hadWindow = Object.prototype.hasOwnProperty.call(globalThis, 'window');
  const hadDocument = Object.prototype.hasOwnProperty.call(globalThis, 'document');
  const oldWindow = globalThis.window;
  const oldDocument = globalThis.document;
  globalThis.window = globalThis.window || {};
  globalThis.document = globalThis.document || { documentElement: {}, querySelector: () => null, querySelectorAll: () => [] };
  try {
    const i18n = await import(pathToFileURL(path.join(ui, 'js/i18n.js')).href);
    i18n.setCatalogs({ en, 'zh-CN': zh });
    i18n.setLanguage('en');
    const { setupView, setupPanelHtml, setupPiNoteHtml, setupErrorText } = await import(pathToFileURL(path.join(ui, 'js/live/setup.js')).href);
    const { orbModuleHtml, orbStateFor, applyOrbModule } = await import(pathToFileURL(path.join(ui, 'js/live/orb.js')).href);
    const setupStatus = (over = {}) => ({
      engine: { component: { installed: false, supported: true, reason: null, download_bytes: 784531297, asset: { size: 784531297 }, kind: 'hybrid' } },
      model: { installed: false },
      model_tiers: [
        { id: 'Q4_K_S', bytes: 18391250208, default: true, exact: true },
        { id: 'Q3_K_M', bytes: 15503491360, default: false, exact: true },
      ],
      voices: { selected: 'default', default: 'default', items: [{ id: 'default', builtin: true, installed: true, bytes: 0 }] },
      setup: {
        needed: true, ready: false,
        engine: { needed: true, installed: false, supported: true, reason: null, bytes: 784531297 },
        model: { needed: true, installed: false, bytes: 18391250208, exact: true, approx: false, tier: 'Q4_K_S', main_present: false },
        pi: { needed: true, installed: false, supported: true, reused: null, bytes: 62104500, error: null },
        voice: { needed: false, id: 'default', bytes: 0 },
        total_bytes: 19235776005,
        task: null,
      },
      ...over,
    });

    // Missing engine, model and Pi: one primary button, one short size line and one change chip.
    const sv = setupView({ status: setupStatus(), tier: '' });
    assert.equal(sv.mode, 'setup');
    const html = setupPanelHtml(sv);
    assert.match(html, /data-action="live-setup-start"/);
    assert.match(html, /data-action="live-open-settings"/);
    assert.match(html, /live-setup-chip/);
    assert.ok(html.indexOf('Engine 0.8 GB') > 0 && html.indexOf('Model 18.4 GB') > 0 && html.indexOf('Pi 62 MB') > 0, html);
    assert.ok(html.indexOf('Engine 0.8 GB') < html.indexOf('Model 18.4 GB') && html.indexOf('Model 18.4 GB') < html.indexOf('Pi 62 MB'));
    assert.doesNotMatch(html, /<details|live\.idle_|live\.requirements|Setup will|This will/);
    // Changing the model tier in the drawer updates the size line before the click.
    i18n.setLanguage('zh-CN');
    const zhHtml = setupPanelHtml(setupView({ status: setupStatus(), tier: 'Q3_K_M' }));
    assert.match(zhHtml, /引擎 0\.8 GB/);
    assert.match(zhHtml, /模型 15\.5 GB/);
    assert.match(zhHtml, /Pi 62 MB/);
    assert.match(zhHtml, /一键准备就绪/);
    assert.match(zhHtml, /更改版本或文件夹/);
    i18n.setLanguage('en');

    // The size line adds the missing main model and only the companions still missing; a tier
    // choice updates only the main-model part and keeps the companion estimate.
    const withCompanions = setupStatus();
    withCompanions.setup.model = {
      ...withCompanions.setup.model,
      bytes: 18391250208 + 3497163840,
      main_bytes: 18391250208,
      companions_bytes: 3497163840,
      exact: false,
      approx: true,
      main_present: false,
    };
    const bothHtml = setupPanelHtml(setupView({ status: withCompanions, tier: '' }));
    assert.match(bothHtml, /Model ~21\.9 GB/);
    const reTiered = setupPanelHtml(setupView({ status: withCompanions, tier: 'Q3_K_M' }));
    assert.match(reTiered, /Model ~19\.0 GB/);
    const mainReused = setupStatus();
    mainReused.setup.model = {
      ...mainReused.setup.model,
      bytes: 3497163840,
      main_bytes: 0,
      companions_bytes: 3497163840,
      exact: false,
      approx: true,
      main_present: true,
      main_tier: 'Q4_K_S',
    };
    const companionsOnly = setupPanelHtml(setupView({ status: mainReused, tier: '' }));
    assert.match(companionsOnly, /Model ~3\.5 GB/);
    assert.match(setupPanelHtml(setupView({ status: mainReused, tier: 'Q4_K_S' })), /Model ~3\.5 GB/);
    assert.match(setupPanelHtml(setupView({ status: mainReused, tier: 'Q3_K_M' })), /Model ~19\.0 GB/);

    // Reuse: an installed engine/model and a compatible local Pi are left out of the line.
    const reused = setupStatus();
    reused.engine.component.installed = true;
    reused.model.installed = true;
    reused.setup.engine = { ...reused.setup.engine, needed: false, installed: true, bytes: 0 };
    reused.setup.model = { ...reused.setup.model, needed: false, installed: true, bytes: 0 };
    reused.setup.pi = { ...reused.setup.pi, needed: false, installed: true, reused: 'local', bytes: 0 };
    reused.setup.needed = false;
    reused.setup.ready = true;
    const ready = setupView({ status: reused, tier: '' });
    assert.equal(ready.mode, 'ready');
    assert.equal(ready.pieces.length, 0);
    assert.equal(setupPanelHtml(ready), '');
    assert.equal(setupPiNoteHtml(ready), '');

    // A Pi failure never blocks talking: ready page + one short retry.
    const piFailed = setupStatus();
    piFailed.engine.component.installed = true;
    piFailed.model.installed = true;
    piFailed.setup.engine = { ...piFailed.setup.engine, needed: false, installed: true, bytes: 0 };
    piFailed.setup.model = { ...piFailed.setup.model, needed: false, installed: true, bytes: 0 };
    piFailed.setup.pi = { ...piFailed.setup.pi, needed: true, bytes: 62104500, error: { code: 'live_setup_pi_failed', params: {} } };
    piFailed.setup.task = { task_id: 'live-setup-pi', state: 'done', pi_failed: true, pi_error: { code: 'live_setup_pi_failed', params: {} }, pct: 1, updated_ms: 50 };
    const piView = setupView({ status: piFailed, task: piFailed.setup.task, tier: '' });
    assert.equal(piView.mode, 'pi_error');
    assert.equal(setupPanelHtml(piView), '');
    const note = setupPiNoteHtml(piView);
    assert.match(note, /Pi did not finish/);
    assert.match(note, /data-action="live-setup-pi-retry"/);
    assert.match(note, /Retry Pi/);

    // One progress view: current step, percent and speed, with Cancel.
    const running = setupStatus();
    running.setup.task = { task_id: 'live-setup-1', state: 'running', step: 'engine', step_index: 2, step_total: 5, pct: 0.42, step_pct: 0.6, rate_bps: 48200000, updated_ms: 10 };
    const runningView = setupView({ status: running, task: running.setup.task, tier: '' });
    assert.equal(runningView.mode, 'running');
    const runHtml = setupPanelHtml(runningView);
    assert.match(runHtml, /role="progressbar"/);
    assert.match(runHtml, /aria-valuenow="42"/);
    assert.match(runHtml, /live-setup-headline/);
    assert.match(runHtml, /Downloading engine/);
    assert.match(runHtml, /42%/);
    assert.match(runHtml, /48 MB\/s/);
    assert.match(runHtml, /Step 2 of 5/);
    assert.match(runHtml, /data-action="live-setup-cancel" data-id="live-setup-1"/);
    assert.doesNotMatch(runHtml, /class="bar[ \"]/);
    assert.doesNotMatch(runHtml, /<details/);

    // Cancel ends in a resumable state; a second click resumes the same setup.
    const cancelled = setupStatus();
    cancelled.setup.task = { task_id: 'live-setup-1', state: 'cancelled', step: 'model', step_index: 3, step_total: 5, pct: 0.4, updated_ms: 20 };
    const cancelView = setupView({ status: cancelled, task: cancelled.setup.task, tier: '' });
    assert.equal(cancelView.mode, 'cancelled');
    const cancelHtml = setupPanelHtml(cancelView);
    assert.match(cancelHtml, /Paused/);
    assert.match(cancelHtml, /40%/);
    assert.match(cancelHtml, /data-action="live-setup-start"/);
    assert.match(cancelHtml, /Resume/);

    // Error: one short reason and Retry; short disk space also lets the user choose a folder.
    const failed = setupStatus();
    failed.setup.task = { task_id: 'live-setup-1', state: 'failed', step: 'engine', step_index: 2, step_total: 5, pct: 0.1, updated_ms: 30, error: { code: 'live_setup_engine_failed', params: {}, detail: 'connection reset' } };
    const failView = setupView({ status: failed, task: failed.setup.task, tier: '' });
    assert.equal(failView.mode, 'failed');
    const failHtml = setupPanelHtml(failView);
    assert.match(failHtml, /The engine did not finish downloading/);
    assert.match(failHtml, /data-action="live-setup-start"/);
    assert.match(failHtml, /Retry/);
    assert.doesNotMatch(failHtml, /live-setup-choose-folder/);
    assert.doesNotMatch(failHtml, /connection reset/);
    const noSpace = setupStatus();
    noSpace.setup.task = { task_id: 'live-setup-2', state: 'failed', step: 'prepare', step_index: 1, step_total: 1, pct: 0, updated_ms: 40, error: { code: 'live_setup_no_space', params: { needed: '20.6 GB', free: '12.0 GB' } } };
    const spaceView = setupView({ status: noSpace, task: noSpace.setup.task, tier: '' });
    assert.match(spaceView.errorText, /Not enough disk space/);
    assert.match(spaceView.errorText, /20\.6 GB/);
    assert.match(spaceView.errorText, /12\.0 GB/);
    assert.equal(spaceView.noSpace, true);
    assert.match(setupPanelHtml(spaceView), /data-action="live-setup-choose-folder"/);
    i18n.setLanguage('zh-CN');
    assert.match(setupErrorText({ code: 'live_setup_no_space', params: { needed: '20.6 GB', free: '12.0 GB' } }), /磁盘空间不够.*20\.6 GB.*12\.0 GB/);
    i18n.setLanguage('en');

    // Unsupported hardware: one short reason, no download button.
    const unsupported = setupStatus();
    unsupported.engine.component.supported = false;
    unsupported.engine.component.reason = 'unsupported_gpu';
    unsupported.setup.engine = { needed: false, installed: false, supported: false, reason: 'unsupported_gpu', bytes: 0 };
    unsupported.setup.model.needed = false;
    unsupported.setup.pi.needed = false;
    unsupported.setup.needed = false;
    const unsupView = setupView({ status: unsupported, tier: '' });
    assert.equal(unsupView.mode, 'unsupported');
    const unsupHtml = setupPanelHtml(unsupView);
    assert.match(unsupHtml, /NVIDIA, AMD or Intel/);
    assert.doesNotMatch(unsupHtml, /live-setup-start/);

    // Nothing renders while a call is active, and the setup state survives leaving the page.
    assert.equal(setupPanelHtml(setupView({ status: setupStatus(), busy: true })), '');
    const call = readFileSync(path.join(ui, 'js/live/call.js'), 'utf8');
    assert.match(call, /payload\.kind === 'live_setup'/);
    assert.match(call, /if \(payload\.state === 'done'\) void refresh\(\['library', 'engines', 'settings'\]\)/);
    assert.match(call, /call\.setup = \{ \.\.\.prev, \.\.\.payload/);
    assert.match(call, /api\.liveSetupStart\(tier\)/);
    assert.match(call, /status\.setup\?\.task/);
    assert.match(call, /export async function cancelSetup/);
    assert.match(call, /api\.downloadCancel\(id\)/);
    const screen = readFileSync(path.join(ui, 'js/screens/live.js'), 'utf8');
    assert.match(screen, /refreshSetup\(root\)/);
    assert.match(screen, /if \(ready\(call\.statusInfo\)\) return '';/);
    assert.ok(!zh['live.idle_ready'] && !en['live.idle_ready'], 'the ready state has no standing explanation line');
    assert.match(screen, /'live-setup-start':/);
    assert.match(screen, /function setupTier\(\) \{\s*return getTier\(\) \|\| call\.setup\?\.tier \|\| ''/);
    assert.ok(zh['live.setup_start'] && en['live.setup_start']);
    assert.match(screen, /'live-setup-cancel':/);
    assert.match(screen, /'live-setup-pi-retry':/);
    assert.match(screen, /'live-setup-choose-folder':/);
    assert.match(screen, /api\.libraryRootAdd\(folder\)[\s\S]*?S\.settings = \{ \.\.\.\(S\.settings \|\| \{\}\), \.\.\.added \}[\s\S]*?api\.libraryRootActivate\(folder, 'path'\)[\s\S]*?S\.settings = \{ \.\.\.\(S\.settings \|\| \{\}\), \.\.\.activated\.settings \}[\s\S]*?invalidateInstancesScope\(\)[\s\S]*?refreshStore\(\['library', 'engines'\]\)[\s\S]*?session\.startSetup/);
    const api = readFileSync(path.join(ui, 'js/api.js'), 'utf8');
    assert.match(api, /live_setup_start/);
    assert.match(readFileSync(path.join(ui, 'js/live/setup.js'), 'utf8'), /live\.setup_start/);
    // The orb is one swappable module with a state attribute (idle/downloading/failed/ready/in_call),
    // always present in the centred stage, with soft ripples and a progress ring.
    const orbMarkup = orbModuleHtml();
    assert.match(orbMarkup, /id="live-orb-module" data-state="idle" data-progress="0" data-paused="false"/);
    assert.match(orbMarkup, /id="live-orb"/);
    assert.match(orbMarkup, /live-orb-ripple/);
    assert.match(orbMarkup, /live-orb-progress-fill/);
    assert.deepEqual(orbStateFor({ ready: false, active: false, starting: false, deploying: false, setupMode: 'setup', setupPct: 0 }), { state: 'idle', pct: 0, paused: false });
    assert.deepEqual(orbStateFor({ ready: false, active: false, starting: false, deploying: false, setupMode: 'running', setupPct: 0.42 }), { state: 'downloading', pct: 0.42, paused: false });
    assert.deepEqual(orbStateFor({ ready: false, active: false, starting: false, deploying: false, setupMode: 'cancelled', setupPct: 0.4 }), { state: 'downloading', pct: 0.4, paused: true });
    assert.deepEqual(orbStateFor({ ready: false, active: false, starting: false, deploying: false, setupMode: 'failed', setupPct: 0 }), { state: 'failed', pct: 0, paused: false });
    assert.deepEqual(orbStateFor({ ready: true, active: false, starting: false, deploying: false, setupMode: 'ready', setupPct: 0 }), { state: 'ready', pct: 0, paused: false });
    assert.deepEqual(orbStateFor({ ready: true, active: true, starting: false, deploying: false, setupMode: 'ready', setupPct: 0 }), { state: 'in_call', pct: 0, paused: false });
    const fakeOrb = { dataset: {}, style: { props: {}, setProperty(k, v) { this.props[k] = v; } } };
    applyOrbModule(fakeOrb, { state: 'downloading', pct: 0.42, paused: true });
    assert.equal(fakeOrb.dataset.state, 'downloading');
    assert.equal(fakeOrb.dataset.progress, '42');
    assert.equal(fakeOrb.dataset.paused, 'true');
    assert.equal(fakeOrb.style.props['--live-orb-progress'], '0.420');
    assert.match(screen, /orbModuleHtml\(\)/);
    assert.match(screen, /applyOrbModule\(/);
    assert.match(screen, /live-stage-main/);
    assert.match(screen, /live-info-stack/);
    assert.equal(en['live.setup_cancelled'], 'Paused');
    assert.equal(zh['live.setup_cancelled'], '已暂停');
    const css = readFileSync(path.join(ui, 'css/live.css'), 'utf8');
    assert.match(css, /\.live-stage-main \{[^}]*margin-block: auto/);
    assert.match(css, /\.live-room\[data-setup="true"\] :is\(\.live-stage-status/);
    assert.doesNotMatch(css, /data-setup="true"\][^{]*\.live-orb[,)]/);
    assert.match(css, /\.live-setup-chip \{[^}]*border:/);
    assert.match(css, /\.live-orb-module \{/);
    assert.match(css, /\.live-orb-ripple \{[^}]*animation: live-ripple/);
    assert.match(css, /@keyframes live-ripple/);
    assert.match(css, /\.live-orb-module\[data-state="downloading"\] \.live-orb-progress \{ opacity: 1/);
    assert.match(css, /\.live-orb-module\[data-state="failed"\] \{ opacity:/);
    assert.match(css, /\.live-orb-module\[data-paused="true"\]/);
    assert.match(css, /@media \(prefers-reduced-motion: reduce\) \{[\s\S]*?\.live-orb-ripple/);
    assert.match(readFileSync(path.join(desktop, 'src/real/live/setup.rs'), 'utf8'), /live_setup_start|pub async fn start/);
    assert.match(readFileSync(path.join(desktop, 'src/real/mod.rs'), 'utf8'), /live::cmds::live_setup_start/);
    assert.match(readFileSync(path.join(desktop, 'src/lib.rs'), 'utf8'), /mock_audio::live_setup_start/);
    // catalogs carry the same setup keys, and the Chinese text has no full stop.
    for (const key of ['live.setup_start', 'live.setup_change', 'live.setup_piece_engine', 'live.setup_piece_model', 'live.setup_piece_pi', 'live.setup_step_prepare', 'live.setup_step_engine', 'live.setup_step_model', 'live.setup_step_pi', 'live.setup_step_configure', 'live.setup_cancelled', 'live.setup_resume', 'live.setup_choose_folder', 'live.setup_pi_failed', 'live.setup_pi_retry', 'msg.live_setup_no_space', 'msg.live_setup_engine_failed', 'msg.live_setup_model_failed', 'msg.live_setup_pi_failed', 'msg.live_setup_voice_failed', 'msg.live_setup_config_failed']) {
      assert.ok(zh[key] && en[key], key);
      assert.doesNotMatch(zh[key], /\u3002/, key);
    }
  } finally {
    if (!hadWindow) delete globalThis.window; else globalThis.window = oldWindow;
    if (!hadDocument) delete globalThis.document; else globalThis.document = oldDocument;
  }
});

test('task activity: elapsed, steps, add-a-line by typing or voice, and the hang-up keep/stop choice', () => {
  const read = (f) => readFileSync(path.join(ui, f), 'utf8');
  const view = read('js/live/agentview.js');
  const call = read('js/live/call.js');
  const screen = read('js/screens/live.js');
  const api = read('js/api.js');
  const util = read('js/util.js');
  const css = read('css/live.css');
  const desktopCss = read('css/desktop.css');
  const hub = readFileSync(path.join(desktop, 'src/real/live/agent/hub.rs'), 'utf8');
  const websearch = readFileSync(path.join(desktop, 'src/real/live/websearch.rs'), 'utf8');
  const liveMod = readFileSync(path.join(desktop, 'src/real/live/mod.rs'), 'utf8');
  const tool = readFileSync(path.join(desktop, 'src/real/live/agent/tool.rs'), 'utf8');
  const piTurn = readFileSync(path.join(desktop, 'src/real/chats/pi/turn.rs'), 'utf8');
  const fakePi = readFileSync(path.join(desktop, 'src/real/chats/tests/fixtures/fake_pi.mjs'), 'utf8');

  // Cards show elapsed time and step count for running tasks (Pi/ACP and web search).
  assert.match(view, /export function stepsText\(steps\)/);
  assert.match(view, /data-agent-steps/);
  assert.match(view, /data-web-steps/);
  assert.match(view, /data-web-elapsed/);
  assert.match(view, /live\.task_steps/);
  assert.match(view, /export function webTaskHtml\(task/);
  assert.match(view, /export function webTasksHtml\(tasks/);
  assert.match(view, /live\.web_state_running/);
  assert.match(hub, /"steps": g\.steps/);
  assert.match(hub, /step_seqs: HashSet<i64>/);
  assert.match(hub, /step_ids: HashSet<String>/);
  assert.match(websearch, /steps: 1/);
  assert.match(websearch, /"steps": t\.steps/);

  // Add a line by typing on the card or by voice (task_add_line).
  assert.match(view, /data-task-line-input="\$\{esc\(String\(id\)\)\}"/);
  assert.match(view, /data-action="live-task-line"/);
  assert.match(view, /live\.task_line_placeholder/);
  assert.match(view, /taskLinesHtml\(run\.lines\)/);
  assert.match(view, /taskLinesHtml\(task\.notes\)/);
  assert.match(screen, /'live-task-line': \(b\) => \{ void sendTaskLine\(b\.dataset\.id\); \}/);
  assert.match(screen, /async function sendTaskLine\(id\)/);
  assert.match(screen, /session\.addTaskLine\(id, text\)/);
  assert.match(screen, /const raw = input\?\.value \?\? call\.taskLineDrafts\.get\(id\) \?\? '';/);
  assert.match(screen, /const text = raw\.trim\(\);/);
  assert.match(screen, /const latest = call\.taskLineDrafts\.get\(key\);[\s\S]*?if \(latest === undefined \|\| latest === raw\) call\.taskLineDrafts\.delete\(id\);/);
  assert.match(screen, /current\.value = call\.taskLineDrafts\.get\(key\) \?\? '';[\s\S]*?refresh\(el\(\)\)/);
  assert.match(screen, /if \(call\.taskLineSending\.has\(key\)\) return;/);
  assert.match(view, /call\.taskLineSending\?\.has\(String\(id\)\) \? ' disabled' : ''/);
  assert.match(screen, /const lost = focused && \(!focused\.isConnected \|\| !focused\.getClientRects\(\)\.length\);/);
  assert.match(screen, /const kept = document\.activeElement && document\.activeElement !== document\.body/);
  assert.match(screen, /data-task-line-input/);
  assert.match(screen, /call\.taskLineDrafts\.set/);
  assert.match(call, /export async function addTaskLine\(id, text\)/);
  assert.match(call, /api\.liveTaskLine\(id \|\| null, line\)/);
  assert.match(api, /liveTaskLine: \(id, text\) => call\('live_task_line'/);
  assert.match(api, /liveAgentStop: \(id = null\) => call\('live_agent_stop'/);
  assert.match(tool, /TASK_LINE_TOOL/);
  assert.match(tool, /"task_add_line"/);
  assert.match(tool, /super::super::add_task_line\(app, handle, Some\(task_id\), &line\)/);
  assert.match(tool, /"task_target_required"["\s\S]*?agent_status/);
  assert.match(tool, /"task_not_found"/);
  assert.match(tool, /"required": \["task", "line"\]/);
  assert.match(tool, /status\["web_tasks"\] = json!\(super::super::websearch::model_tasks\(app\)\)/);
  assert.match(websearch, /pub fn model_tasks\(app: &Arc<App>\) -> Vec<Value>/);
  assert.match(hub, /"id": r\.id,/);
  assert.match(liveMod, /pub async fn add_task_line/);
  assert.match(websearch, /pub async fn add_line/);
  assert.match(hub, /pub fn add_line\(&self, task_id: Option<&str>, line: &str\)/);
  assert.match(piTurn, /"type": "steer"/);
  assert.match(fakePi, /cmd\.type === "steer"/);
  assert.match(readFileSync(path.join(desktop, 'src/real/live/cmds.rs'), 'utf8'), /pub async fn live_task_line/);
  assert.match(readFileSync(path.join(desktop, 'src/real/mod.rs'), 'utf8'), /live::cmds::live_task_line/);
  assert.match(readFileSync(path.join(desktop, 'src/lib.rs'), 'utf8'), /mock_audio::live_task_line/);
  assert.match(css, /\.live-task-add/);
  assert.match(css, /\.live-task-lines/);
  // One compact shown task card keeps the normal card gap; the orb module is never hidden by a card.
  assert.match(css, /\.live-agent-panel \{[^}]*gap: var\(--layout-card-gap\)/);
  assert.doesNotMatch(css, /^[ \t]*\.live-orb-module \{ display: none; \}/m, 'no global orb-module hide rule (the 400px setup rule is scoped to data-setup)');
  assert.match(css, /\.live-room:not\(\[data-avatar="chan"\]\):has\(:where\(\.live-agent-run:not\(\[hidden\]\)\)\) \.live-orb \{[^}]*width: 6rem/);
  assert.match(css, /\.live-agent-panel \.live-agent-run \{[^}]*padding: var\(--space-12\);[^}]*gap: var\(--space-4\)/);
  // The deck shows one card at a time, with a chip row above the message box and a flagged approval chip.
  assert.match(view, /export function taskChipsHtml\(entries, selectedKey/);
  assert.match(view, /data-action="live-task-select" data-task-key=/);
  assert.match(view, /aria-pressed="\$\{pressed\}"/);
  assert.match(view, /data-pending="true"/);
  assert.match(view, /data-attention="true"/);
  assert.match(view, /data-failed="true"/);
  assert.match(view, /data-chip-elapsed=/);
  assert.match(view, /live\.task_chip_approval/);
  assert.match(view, /live-task-chip-detail/);
  assert.match(view, /function chipDetailText\(entry\)/);
  assert.match(view, /detail\.trim\(\) !== title/, 'an approval card whose detail repeats its title shows it once');
  assert.match(view, /card\.kind === 'agent_permission'\) return String\(card\.title \|\| card\.detail/, 'approval chip carries its command');
  assert.match(view, /if \(entry\?\.type === 'run'\) \{[\s\S]*?return lineText\(run\) \|\| String\(run\.line \|\| run\.folder/, 'running-task chip detail uses the translated progress text');
  assert.match(view, /data-deck-card="run:\$\{esc\(run\.run_id\)\}"/);
  assert.match(view, /data-deck-card="web:\$\{esc\(task\.id\)\}"/);
  assert.match(screen, /taskDeckEntries\(\{[\s\S]*?confirms: state\.confirms,[\s\S]*?agentCards: call\.agentCards,[\s\S]*?run,[\s\S]*?webTasks: call\.webTasks,[\s\S]*?approvalSeen: call\.approvalSeen/);
  assert.match(screen, /orderTaskDeck\(rawEntries, \{ resultSeen: call\.resultSeen \}\)/);
  assert.match(screen, /resolveTaskDeck\(\{/);
  assert.match(screen, /retainDeckOrder\(ordered, view\.deckOrder\)/);
  assert.match(screen, /entry\.cls === 1 \|\| entry\.cls === 2/);
  assert.match(screen, /deckInteractionBlocked\(root\)/);
  assert.match(screen, /const card = view\.deckSelected\s*\?\s*root\.querySelector/);
  assert.match(screen, /const chips = root\.querySelector\('#live-task-chips:not\(\[hidden\]\)'\);/);
  assert.match(screen, /const hovering = zones\.some\(\(zone\) => zone\.matches\?\.\(':hover'\)\);/);
  assert.match(screen, /const pointerDown = !!\(view\.deckPointerDown && view\.deckPointerDownInDeck\);/);
  assert.match(screen, /card\.hidden = card\.dataset\.deckCard !== view\.deckSelected/);
  assert.match(screen, /const showChips = displayOrder\.length > 1 \|\| \(displayOrder\.length === 1 && view\.deckSelected !== displayOrder\[0\]\.key\);/);
  assert.match(screen, /const panelScroll = \[\];/);
  assert.match(screen, /panelScroll\.push\(\{ key: node\.dataset\.deckCard, top: node\.scrollTop, replyTop: reply\?\.scrollTop \|\| 0 \}\);/);
  assert.match(screen, /if \(node\.scrollTop !== saved\.top\) node\.scrollTop = saved\.top;/);
  assert.match(screen, /if \(reply && reply\.scrollTop !== saved\.replyTop\) reply\.scrollTop = saved\.replyTop;/);
  assert.match(screen, /if \(activeNow\.dataset\?\.action\) selector = `\[data-action=/);
  assert.match(screen, /if \(panelFocus\) \{[\s\S]*?const target = node\?\.querySelector\(panelFocus\.selector\);[\s\S]*?target\.focus\(\{ preventScroll: true \}\)/, 'task card scroll and focus survive unrelated redraws');
  assert.match(screen, /chips\.hidden = !showChips;/);
  // The page reports only the shown approval id, clears it on hide/leave/reload, and arms swapped buttons briefly.
  assert.match(screen, /reportShownCard\(deckApprovalId\(selectedEntry\)\)/);
  assert.match(screen, /api\.liveConfirmShown/);
  assert.match(screen, /clearShownReport\(\)/);
  assert.match(screen, /await clearReports;/);
  assert.match(screen, /const DECK_ARM_MS = 180;/);
  assert.match(screen, /const DECK_AUTO_ARM_MS = 600;/);
  assert.match(screen, /card\.dataset\.deckArmed = armed \? 'true' : 'false';/);
  assert.match(screen, /actions\.inert = true;/);
  assert.match(screen, /actions\.removeAttribute\('inert'\)/);
  assert.match(screen, /if \(selectedKey && selectedKey !== prevSelected\) \{[\s\S]*?view\.deckArmedUntil = now \+ \(focusEntry \? DECK_ARM_MS : DECK_AUTO_ARM_MS\);/);
  assert.match(css, /\[data-deck-armed="false"\] \.live-confirm-actions \{ pointer-events: none; \}/);
  assert.match(css, /\.live-task-chip\[data-failed="true"\]/);
  assert.match(css, /\.live-task-chip\[data-failed="true"\]\[aria-pressed="true"\]/);
  assert.match(api, /liveConfirmShown: \(id = null, shown_token = null\) => call\('live_confirm_shown', \{ id: id \|\| null, \.\.\.\(shown_token != null \? \{ shown_token \} : \{\}\) \}\)/);
  assert.match(screen, /const token = session\.newShownToken\(\);[\s\S]*?session\.clearPendingAudio\(\);[\s\S]*?api\.liveConfirmShown\(next, token\)/, 'a shown-card switch drops buffered audio and reports a new token');
  assert.match(screen, /function clearShownReport\(\)[\s\S]*?const token = session\.newShownToken\(\);[\s\S]*?session\.clearPendingAudio\(\);[\s\S]*?queueShownReport\(null, token\)/);
  assert.match(screen, /function modalCoversCard\(\) \{\s*return !!globalThis\.document\?\.querySelector\?\.\('dialog\[open\]'\);\s*\}/);
  assert.match(screen, /if \(view\.deckHidden \|\| modalCoversCard\(\)\) \{ clearShownReport\(\); return; \}/, 'a modal covering the approval clears its shown report');
  assert.match(screen, /const onDialogToggle = \(\) => \{ if \(view\) refresh\(el\(\)\); \};/);
  assert.match(screen, /document\.addEventListener\('toggle', onDialogToggle, true\);/);
  assert.match(screen, /document\.addEventListener\('close', onDialogToggle, true\);/);
  assert.match(screen, /document\.removeEventListener\('toggle', onDialogToggle, true\);/);
  assert.match(screen, /document\.removeEventListener\('close', onDialogToggle, true\);/);
  assert.match(screen, /if \(what === 'live\.context_renewed' && view && view\.deckReportedShown\) view\.deckReportedShown = undefined;/, 'a renewed session re-reports the still-shown card with a fresh token');
  assert.match(call, /shownToken: Math\.floor\(Math\.random\(\) \* 0xffffffffffff\) \+ 1/);
  assert.match(call, /export function newShownToken\(\)/);
  assert.match(call, /export function clearPendingAudio\(\)[\s\S]*?call\.capture\?\.acc\?\.reset\?\.\(\)/);
  assert.match(call, /async function onAudioUnit\(unit, token, unitEndMs\)[\s\S]*?const shownToken = call\.shownToken;[\s\S]*?const voiceQuiet = !call\.muted && level <= SPEECH_RMS;[\s\S]*?await api\.liveAppendAudio\(audio, i === 0 \? frame : null, modelSpeaking, headphones, shownToken, voiceQuiet, i === 0 && frame \? frameMode : 'none'\)/, 'audio is tagged with the shown token and page quiet captured at unit start');
  assert.match(call, /export async function sendText\(text, shownToken = call\.shownToken\)/);
  const cmds = readFileSync(path.join(desktop, 'src/real/live/cmds.rs'), 'utf8');
  assert.match(cmds, /pub struct LiveAudioReq[\s\S]*?shown_token: Option<u64>/);
  assert.match(cmds, /pub struct LiveTextReq[\s\S]*?shown_token: Option<u64>/);
  assert.match(cmds, /pub struct LiveConfirmShownReq[\s\S]*?shown_token: Option<u64>/);
  assert.match(cmds, /append_audio_for_shown_video\(app\.inner\(\), &req\.audio_base64, req\.video_frame\.as_deref\(\), req\.model_speaking, req\.headphones, req\.voice_quiet, req\.shown_token, req\.video_mode\.as_deref\(\)\)/);
  assert.match(cmds, /voice_quiet: bool/);
  assert.match(cmds, /send_text_for_shown_video\(app\.inner\(\), &req\.text, req\.video_frame\.as_deref\(\), req\.typing, req\.shown_token, req\.video_mode\.as_deref\(\)\)/);
  assert.match(cmds, /report_shown_with_token\(app\.inner\(\), shown, req\.shown_token\)/);
  const voice = readFileSync(path.join(desktop, 'src/real/live/vconfirm.rs'), 'utf8');
  assert.match(voice, /pub fn page_shown_with_token\(&self, id: Option<&str>, token: Option<u64>\) -> bool/);
  assert.match(voice, /pub fn note_level_for\(&self, level: f32, shown_token: Option<u64>\)/);
  assert.match(voice, /pub fn note_text_with_token\(&self, shown_token: Option<u64>\)/);
  assert.match(voice, /if !shown_token_matches\(&g\.shown, shown_token\) \{\s*return;\s*\}/);
  assert.match(readFileSync(path.join(desktop, 'src/real/live/mod.rs'), 'utf8'), /pub async fn append_audio_for_shown_video\([\s\S]*?let level = vconfirm::rms_of\(&audio\);\s*gated = !headphones && \(model_speaking \|\| app\.live\.speech\.is_audible\(\)\);\s*let mut user_spoke = false;\s*if gated \{\s*if voice_quiet \{\s*app\.live\.voice\.note_level_for\(0\.0, shown_token\);[\s\S]*?\} else \{[\s\S]*?note_level_for\(level, shown_token\);/, 'playback-gated loud audio is unknown; only page-established quiet may count, and headphones bypass gating');
  assert.match(voice, /quiet_since_shown: bool/);
  assert.match(voice, /if g\.shown\.is_some\(\) && !g\.quiet_since_shown \{[\s\S]*?return;/);
  assert.match(voice, /g\.quiet_since_shown = false;\s*g\.shown = next\.map/);
  assert.match(readFileSync(path.join(desktop, 'src/real/live/mod.rs'), 'utf8'), /pub async fn send_text_for_shown_video\([\s\S]*?app\.live\.voice\.note_text_with_token\(shown_token\)/);
  assert.match(readFileSync(path.join(desktop, 'src/real/live/cmds.rs'), 'utf8'), /pub async fn live_confirm_shown/);
  assert.match(readFileSync(path.join(desktop, 'src/real/mod.rs'), 'utf8'), /live::cmds::live_confirm_shown/);
  assert.match(readFileSync(path.join(desktop, 'src/lib.rs'), 'utf8'), /mock_audio::live_confirm_shown/);
  assert.match(readFileSync(path.join(desktop, 'src/real/live/vconfirm.rs'), 'utf8'), /pub fn page_shown\(&self, id: Option<&str>\)/);
  assert.match(readFileSync(path.join(desktop, 'src/real/live/vconfirm.rs'), 'utf8'), /pub fn shown_open\(&self, is_open: impl Fn\(&str\) -> bool\)/);
  assert.match(voice, /pub fn shown_open_for_answer\(&self, is_open: impl Fn\(&str\) -> bool\) -> Option<\(String, bool, bool\)>/);
  assert.match(voice, /"card": \{ "type": "string", "description": "屏幕上当前显示的确认卡 id/);
  assert.match(voice, /"required": \["allow", "card"\]/);
  assert.match(voice, /let prompt = format!\("屏幕确认卡 id：\{id\}（调用 answer_confirm 时必须把 card 参数原样填成这个 id/);
  assert.match(voice, /if card != id \{[\s\S]*?waiting_for_user/, 'an answer naming another card never settles the shown card');
  assert.match(voice, /if requires_card && card\.is_none\(\) \{[\s\S]*?waiting_for_user/, 'a tokenized shown card requires the card id');
  assert.doesNotMatch(readFileSync(path.join(desktop, 'src/real/live/vconfirm.rs'), 'utf8'), /newest_open/);
  assert.match(view, /entries\.length === 1 && entries\[0\]\.key === selectedKey/);
  assert.match(screen, /'live-task-select': \(b\) => \{/);
  assert.match(screen, /view\.deckSelected = key;/);
  assert.match(screen, /'live-task-select': \(b\) => \{[\s\S]*?if \(view\.deckSelected !== key\) \{[\s\S]*?view\.deckArmedUntil = Date\.now\(\) \+ DECK_ARM_MS;/, 'manual chip switches also start the arm delay');
  assert.match(screen, /class="live-task-chips" id="live-task-chips"/);
  assert.match(screen, /role="group" aria-label="\$\{ta\('live\.task_chip_group'\)\}"/);
  assert.match(screen, /data-deck-card="confirm:\$\{esc\(id\)\}"/);
  assert.match(css, /\.live-task-chips \{[^}]*flex-wrap: wrap[^}]*max-height: calc\(var\(--layout-control-h-sm\) \* 2 \+ var\(--space-12\)\)[^}]*overflow-y: auto/, 'chip list wraps, is height-bounded and scrolls instead of hiding controls');
  assert.match(css, /\.live-room:has\(:is\(\.live-agent-run:not\(\[hidden\]\)[\s\S]*?\) \.live-task-chips \{[^}]*max-height: var\(--layout-control-h-sm\)/, '400px chip list is bounded to one row so card and controls stay visible');
  assert.match(css, /\.live-task-chip-detail \{[^}]*text-overflow: ellipsis/);
  assert.match(css, /\.live-task-chip\[aria-pressed="true"\]/);
  assert.match(css, /\.live-task-chip\[data-pending="true"\]/);
  assert.match(css, /\.live-task-chip\[aria-pressed="true"\], \.live-task-chip\[data-pending="true"\]\[aria-pressed="true"\][^}]*background: var\(--color-slab-button\)/, 'selected approval chip uses the selected fill');
  assert.match(css, /@media \(max-width: 860px\) \{[\s\S]*?\.live-task-chip-elapsed \{ display: none; \}/);
  assert.match(css, /\.live-room:not\(\[data-avatar="chan"\]\):has\(:is\(\.live-agent-run:not\(\[hidden\]\)[\s\S]*?\) \.live-orb-module \{[^}]*calc\(6rem \* 1\.32\)[^}]*calc\(6rem \* 1\.32\)/, 'orb module stays square with a card so rings stay circles');
  assert.match(css, /@media \(max-height: 500px\) \{[\s\S]*?\.live-room:has\(:is\(\.live-agent-run:not\(\[hidden\]\)[\s\S]*?\) \.live-top \{ grid-area: top; display: flex;/, 'compact 400px layout keeps the header visible');
  assert.match(css, /@media \(max-height: 500px\) \{[\s\S]*?\.live-room:has\(:is\(\.live-agent-run:not\(\[hidden\]\)[\s\S]*?\) \.live-stage-status \{ display: block; margin: 0; font: var\(--type-section-head\)/, 'compact 400px layout keeps the status beside the small avatar');
  assert.match(css, /\.live-room:not\(\[data-avatar="chan"\]\):has\(:is\(\.live-agent-run:not\(\[hidden\]\)[\s\S]*?\) \.live-orb \{ display: block; width: 2\.625rem; margin-block: 0; \}/, 'compact 400px layout keeps a small orb visible');
  assert.match(css, /@media \(max-height: 500px\) \{[\s\S]*?\.live-room:has\(:is\(\.live-agent-run:not\(\[hidden\]\)[\s\S]*?\) \.live-type:not\(\[hidden\]\) \{ display: flex;/, 'compact 400px layout keeps the one-line message input');
  // A running task shows the 117 work pose, and switching chips only hides cards, never clearing drafts.
  assert.match(screen, /tasksActive: session\.hasRunningTasks\(\)/);
  assert.match(readFileSync(path.join(ui, 'js/live/avatar-stage.js'), 'utf8'), /snapshot\.tasksActive === true/);
  const selectAction = screen.slice(screen.indexOf("'live-task-select':"), screen.indexOf("'live-task-line':"));
  assert.doesNotMatch(selectAction, /taskLineDrafts|agentDrafts/);
  assert.match(screen, /call\.taskLineDrafts\.set\(e\.target\.dataset\.taskLineInput, e\.target\.value\)/);
  assert.match(screen, /const draftOf = \(id\) => call\.taskLineDrafts\.get\(id\) \|\| ''/);
  assert.match(view, /draft \? ` value="\$\{esc\(String\(draft\)\)\}"` : ''/);

  // Web task cards live outside the call state and update from live.web.status.
  assert.match(call, /webTasks: \[\]/);
  assert.match(call, /dismissedWebTasks: new Set\(\)/);
  assert.match(call, /if \(!id \|\| call\.dismissedWebTasks\.has\(id\)\) return;/);
  assert.match(call, /export function dismissWebTask\(id\)[\s\S]*?call\.dismissedWebTasks\.add\(key\)/);
  assert.match(call, /if \(call\.dismissedWebTasks\.has\(String\(t\.id \|\| ''\)\)\) continue;/, 'dismissed search cards stay closed across restore snapshots');
  assert.match(call, /ev\.type === 'live\.web\.status'/);
  assert.match(call, /upsertWebTask\(ev\)/);
  assert.match(call, /const webTaskFinished = \(state\) => state === 'done' \|\| state === 'failed' \|\| state === 'cancelled';/);
  assert.match(call, /if \(prev && webTaskFinished\(prev\.state\) && !webTaskFinished\(ev\.state\)\) return;/, 'a late running event cannot revive a finished search card');
  assert.match(call, /export function hasRunningTasks\(\)/);
  assert.match(screen, /webTasksHtml\(call\.webTasks, call\.taskLineDrafts\)/);
  assert.match(screen, /'live-web-dismiss': \(b\) => \{ session\.dismissWebTask\(b\.dataset\.id\); \}/);
  assert.match(view, /live\.web_state_/);
  assert.match(call, /status\.web_tasks/);
  assert.match(call, /existing\.state !== 'running' \|\| t\.state === 'running'/);
  assert.match(call, /while \(call\.webTasks\.length > 8\) \{[\s\S]*?const drop = call\.webTasks\.findIndex\(\(t\) => t\.state !== 'running'\);/);
  assert.match(call, /if \(drop < 0\) break;/);

  // Ending a call while tasks run asks Let it finish / Stop, with Stop focused (default).
  const stopFlow = screen.slice(screen.indexOf('async function stopFlow()'), screen.indexOf('async function sendTaskLine('));
  assert.match(stopFlow, /session\.hasRunningTasks\(\)/);
  assert.match(stopFlow, /confirmDialog\(\{/);
  assert.match(stopFlow, /ok: t\('live\.end_tasks_keep'\)/);
  assert.match(stopFlow, /cancel: t\('live\.end_tasks_stop'\)/);
  assert.match(stopFlow, /cancelPrimary: true/);
  assert.match(stopFlow, /session\.stop\(keep\)/);
  assert.match(util, /cancelPrimary = false/);
  assert.match(util, /cancelPrimary \? 'btn-outline' : danger \? 'btn-danger' : 'btn-primary'/);
  assert.match(util, /cancelPrimary \? 'btn-primary' : 'btn-ghost'/);
  assert.match(util, /cancelb\.focus\(\)/);
  assert.match(desktopCss, /#dlg-confirm #dc-cancel\.btn-primary:focus \{[^}]*outline: var\(--layout-focus-w\) solid var\(--color-focus\)/);
  assert.ok(stopFlow.indexOf("ok: t('live.end_tasks_keep')") < stopFlow.indexOf("cancel: t('live.end_tasks_stop')"));
  assert.match(screen, /live\.end_tasks_title/);
  assert.match(screen, /live\.end_tasks_body/);
  assert.match(call, /export async function stop\(keepTasks = false\)/);
  assert.match(call, /api\.liveStopChoice\(!!keepTasks\)/);
  assert.match(api, /liveStopChoice: \(keep_tasks\) => call\('live_stop_choice'/);
  assert.match(readFileSync(path.join(desktop, 'src/real/live/cmds.rs'), 'utf8'), /pub async fn live_stop_choice/);
  assert.match(readFileSync(path.join(desktop, 'src/real/mod.rs'), 'utf8'), /live::cmds::live_stop_choice/);
  assert.match(readFileSync(path.join(desktop, 'src/lib.rs'), 'utf8'), /mock_audio::live_stop_choice/);
  assert.match(liveMod, /pub async fn stop_with_choice/);

  assert.match(view, /data-action="live-agent-stop" data-id="\$\{esc\(run\.run_id\)\}"/);
  assert.match(view, /data-action="live-agent-stop" data-id="\$\{esc\(task\.id\)\}"/);
  assert.match(call, /export async function stopAgent\(id = null\)/);
  assert.match(screen, /session\.stopAgent\(b\?\.dataset\?\.id \|\| null\)/);
  assert.match(readFileSync(path.join(desktop, 'src/real/live/mod.rs'), 'utf8'), /pub async fn stop_task/);
  assert.match(readFileSync(path.join(desktop, 'src/real/live/agent/cmds.rs'), 'utf8'), /req: Option<Value>/);
  assert.match(hub, /pub async fn stop_run/);
  assert.match(hub, /r\.tool == super::tool::WORK_TOOL && g\.pi\.is_none\(\) && !g\.stop_requested && !g\.call_ended/);
  assert.match(websearch, /"status": "cancelled",\s*"reason": "stopped"/);
  assert.match(readFileSync(path.join(desktop, 'src/real/chats/pi/turn.rs'), 'utf8'), /s\.add_steering\(reply, &line\)/);
  assert.match(readFileSync(path.join(desktop, 'src/real/chats/pi/turn.rs'), 'utf8'), /let mut had_steer = false;/);
  assert.match(readFileSync(path.join(desktop, 'src/real/chats/pi/turn.rs'), 'utf8'), /if status == Status::Done && !had_steer/);
  assert.match(readFileSync(path.join(desktop, 'src/real/chats/pi/turn.rs'), 'utf8'), /runtime\.forget_reusable\(generation\);/);
  assert.match(readFileSync(path.join(desktop, 'src/real/chats/pi/mod.rs'), 'utf8'), /pub\(super\) fn forget_reusable\(&self, generation: u64\)/);
  assert.match(readFileSync(path.join(desktop, '../plinth-chatstore/src/turns.rs'), 'utf8'), /pub fn add_steering\(&self, reply: MessageId, content: &str\)/);
  assert.match(readFileSync(path.join(desktop, '../plinth-chatstore/src/turns.rs'), 'utf8'), /Anchor to the generating reply and its existing steering messages/);
  assert.match(readFileSync(path.join(desktop, '../plinth-chatstore/src/turns.rs'), 'utf8'), /parent_id = \?2 AND role = 'user'/);
  assert.match(hub, /conn\.client\.start_request\("session\/prompt"/);
  assert.match(readFileSync(path.join(desktop, '../plinth-chatstore/src/turns.rs'), 'utf8'), /live_conversation\(tx, conversation\)\?;[\s\S]*?live_message\(tx, conversation, reply\)\?\.role != Role::Assistant/);
  assert.match(readFileSync(path.join(desktop, 'src/real/live/agent/acp.rs'), 'utf8'), /pub\(crate\) fn start_request/);
  assert.match(hub, /if g\.stop_requested \|\| g\.call_ended \{\s*AcpNext::Cancelled/);
  assert.match(hub, /AcpNext::Cancelled => self\.finish\(&run, "stopped", "已停止", None\)/);

  assert.match(websearch, /if alive \{\s*tools::emit_live\(handle, json!\(\{ "type": "live\.tool\.result"/);
  assert.match(hub, /const MAX_PENDING_LINES: usize = 8;/);
  assert.match(hub, /if g\.follow_ups\.len\(\) >= MAX_PENDING_LINES \{\s*return Err\("too_many_lines"\.into\(\)\);/);
  assert.match(hub, /const MAX_TASK_LINES: usize = 8;/);
  assert.match(websearch, /if line\.chars\(\)\.count\(\) > MAX_NOTE_CHARS \{\s*return Err\("note_too_long"\.into\(\)\);/);
  assert.match(websearch, /fn bounded_notes\(notes: &\[String\]\) -> Vec<String> \{\s*\/\/ add_line rejects anything over MAX_NOTE_CHARS, so accepted lines are delivered whole here\.\s*notes\.to_vec\(\)/);
  assert.match(websearch, /let id = format!\("web-\{\}", app\.seq\.fetch_add\(1, Ordering::SeqCst\)\);/);
  assert.match(websearch, /pub call_id: String/);
  assert.match(hub, /let kept = run\.inner\.lock\(\)[\s\S]*?kept_after_call;[\s\S]*?if !kept \{\s*self\.cancel_run_with/);
  assert.match(websearch, /pub fn cancel_task/);
  assert.match(websearch, /pub fn cancel_running\(app: &Arc<App>, _handle: Option<&AppHandle>, include_kept: bool\)/);
  assert.match(websearch, /if !include_kept && t\.keep\.load/);
  assert.match(liveMod, /websearch::keep_running\(app\);\s*\} else \{\s*websearch::cancel_running\(app, Some\(h\), true\)/);
  assert.match(liveMod, /websearch::cancel_running\(app, Some\(handle\), false\)/);
  assert.match(hub, /let suppress_delivery = \{/);
  assert.match(hub, /g\.kept_after_call \|\| g\.call_ended \|\| g\.stop_requested/);
  assert.match(hub, /perm_gate: Mutex<\(\)>/);
  assert.match(hub, /is_terminal\(g\.state\)/);
  // Safety: unanswered cards are denied at hang-up; kept tasks never get a new approval after hang-up.
  assert.match(hub, /pub fn on_call_end_choice\(&self, keep: bool\)/);
  assert.match(hub, /kept_after_call/);
  assert.match(hub, /a_line_added_while_pi_is_starting_is_delivered_once_pi_is_ready|follow_ups\.drain/);
  assert.match(readFileSync(path.join(desktop, 'src/real/chats/pi/turn.rs'), 'utf8'), /held\.set_steer\(steer_tx\)/);
  assert.match(readFileSync(path.join(desktop, 'src/real/chats/turn.rs'), 'utf8'), /pub\(super\) fn close_steer\(&self\)/);
  assert.match(piTurn, /held\.close_steer\(\);\s*while let Ok\(line\) = steer_rx\.try_recv\(\)[\s\S]*?let stopped = stopping/);
  assert.match(piTurn, /line = steer_rx\.recv\(\), if !steer_closed => match line/, 'steering is forwarded while approvals and host searches wait');
  assert.match(hub, /self\.drop_run_perms\(&run, "call_ended"\)/);
  assert.match(hub, /kept_after_call \{/);
  assert.match(hub, /driver\.decide\(turn\.conversation, &turn\.request, seq, false\)/);
  assert.match(hub, /outcome.*cancelled/);
  assert.match(websearch, /pub fn keep_running/);
  assert.match(websearch, /pub fn cancel_running/);
  assert.match(websearch, /fn finish_task/);
  assert.match(liveMod, /websearch::keep_running\(app\)/);
  assert.match(liveMod, /websearch::cancel_running\(app, Some\(h\), true\)/);
  assert.match(liveMod, /matches!\(reason, "stopped" \| "session_replaced"\) && app\.live\.agent\.has_live_model_run\(\)/);
  assert.match(liveMod, /A Pi task started in the tiny gap[\s\S]*?live_agent_pi_busy/);

  // Kept tasks keep a visible stop button on the card and the top-bar pill.
  assert.match(view, /data-action="live-agent-stop"/);
  assert.match(call, /call\.engineHeld \|\| !!call\.statusInfo\?\.engine\?\.running \|\| hasRunningTasks\(\)/);
  assert.match(screen, /session\.hasRunningTasks\(\)/);
  assert.match(screen, /live\.pill_task_running/);

  for (const key of ['live.task_steps', 'live.task_line_placeholder', 'live.task_line_label', 'live.task_line_send', 'live.task_line_added', 'live.task_line_failed', 'live.task_chip_group', 'live.task_chip_approval', 'live.web_state_running', 'live.web_state_done', 'live.web_state_failed', 'live.web_state_cancelled', 'live.end_tasks_title', 'live.end_tasks_body', 'live.end_tasks_keep', 'live.end_tasks_stop', 'live.pill_task_running', 'msg.live_task_line_no_task', 'msg.live_task_line_stopping', 'msg.live_task_line_invalid']) {
    assert.ok(zh[key] && en[key], key);
    assert.doesNotMatch(String(zh[key]), /\u3002/, key);
  }
  assert.match(zh['live.end_tasks_keep'], /做完/);
  assert.match(zh['live.end_tasks_stop'], /停/);
  assert.match(en['live.end_tasks_keep'], /finish/i);
  assert.match(en['live.end_tasks_stop'], /stop/i);
  assert.ok(zh['live.end_tasks_body'].length <= 20, 'the Chinese dialog body stays one short line');
  assert.ok(en['live.end_tasks_body'].length <= 40, 'the English dialog body stays one short line');
  assert.match(zh['live.end_tasks_body'], /拒绝/);
  assert.match(en['live.end_tasks_body'], /refused/i);
});

test('task deck: priority order, approval auto-show guards, shown reports and draft preservation', async () => {
  const {
    taskDeckEntries, orderTaskDeck, retainDeckOrder, resolveTaskDeck, deckApprovalId, taskDeckClass,
  } = await import(pathToFileURL(path.join(ui, 'js/live/taskdeck.js')).href);

  // Priority order: 1 waiting (soonest expiry first, then longest waiting), 2 failed/stuck, 3 finished unseen,
  // 4 running stable, 5 rest. Chips follow this order.
  const manual = [
    { key: 'web:cancel', type: 'web', pendingApproval: false, task: { state: 'cancelled' } },
    { key: 'web:running', type: 'web', pendingApproval: false, task: { state: 'running' } },
    { key: 'web:seen', type: 'web', pendingApproval: false, task: { state: 'done' } },
    { key: 'web:unseen', type: 'web', pendingApproval: false, task: { state: 'done' } },
    { key: 'run:failed', type: 'run', pendingApproval: false, task: { state: 'failed' } },
    { key: 'confirm:c', type: 'confirm', pendingApproval: true, card: { id: 'c', kind: 'deploy' }, seen_ms: 10, deadline_ms: 50 },
    { key: 'run:running', type: 'run', pendingApproval: false, task: { state: 'running' } },
  ];
  const ordered = orderTaskDeck(manual, { resultSeen: new Set(['web:seen']) });
  assert.deepEqual(ordered.map((e) => e.key), ['confirm:c', 'run:failed', 'web:unseen', 'web:running', 'run:running', 'web:cancel', 'web:seen']);
  assert.deepEqual(ordered.map((e) => e.cls), [1, 2, 3, 4, 4, 5, 5]);
  assert.equal(taskDeckClass(manual[2], { resultSeen: new Set() }), 3);
  assert.equal(taskDeckClass(manual[2], { resultSeen: new Set(['web:seen']) }), 5);

  // Two waiting approvals: one that expires sooner goes first even if it arrived later; ties/longest waiting first.
  const approvalSeen = new Map([['conf-old', 100], ['conf-new', 300], ['agent-ext', 200], ['agent-pi', 250], ['agent-task', 400]]);
  const waitRaw = taskDeckEntries({
    confirms: [{ id: 'conf-old', kind: 'web_search', query: 'old' }, { id: 'conf-new', kind: 'web_search', query: 'new' }],
    agentCards: [
      { id: 'agent-ext', kind: 'agent_permission', agent: { name: 'A' }, action: 'edit', timeout_s: 600 },
      { id: 'agent-pi', kind: 'agent_permission', agent: { name: 'Pi' }, action: 'execute', timeout_s: 120 },
      { id: 'agent-task', kind: 'agent_task', agent: { name: 'Pi' } },
    ],
    approvalSeen,
    now: 500,
  });
  const waitOrdered = orderTaskDeck(waitRaw, { resultSeen: new Set() });
  assert.deepEqual(waitOrdered.map((e) => e.key), ['confirm:agent-pi', 'confirm:agent-ext', 'confirm:conf-old', 'confirm:conf-new', 'confirm:agent-task']);
  assert.equal(waitOrdered[0].deadline_ms, 120250);
  assert.equal(waitOrdered[1].deadline_ms, 600200);
  assert.equal(waitOrdered[2].deadline_ms, null);

  // resolveTaskDeck: manual selection holds against existing approvals, new class 1/2 attention shows when
  // the shown card needs nothing, blocked defers it, shown-waiting keeps itself, disappeared advances top order.
  const baseEntries = (extra = []) => orderTaskDeck(taskDeckEntries({
    confirms: [{ id: 'c-old', kind: 'web_search', query: 'old' }],
    agentCards: extra,
    run: { run_id: 'r', state: 'running', started_ms: 1 },
    approvalSeen: new Map([['c-old', 100], ...extra.map((c, i) => [c.id, 200 + i])]),
    now: 300,
  }), { resultSeen: new Set() });
  let entries = baseEntries();
  let s = resolveTaskDeck({ entries, selected: null, attentionKeys: [], pendingAdvance: false, blocked: false });
  assert.equal(s.selected, 'confirm:c-old', 'first show prefers the waiting approval');
  assert.equal(s.changed, true);
  // Manual selection of a running task holds while existing approvals remain.
  s = resolveTaskDeck({ entries, selected: 'run:r', attentionKeys: [], pendingAdvance: false, blocked: false });
  assert.equal(s.selected, 'run:r');
  assert.equal(s.changed, false);
  // A new approval appears: shown card needs nothing -> show it at once (top among newly appeared).
  const withNew = baseEntries([{ id: 'c-new', kind: 'agent_permission', agent: { name: 'Pi' }, action: 'read', timeout_s: 60 }]);
  s = resolveTaskDeck({ entries: withNew, selected: 'run:r', attentionKeys: ['confirm:c-new'], pendingAdvance: false, blocked: false });
  assert.equal(s.selected, 'confirm:c-new');
  assert.equal(s.changed, true);
  assert.equal(s.consumeAttention, true);
  assert.deepEqual(s.attentionKeys, []);
  // Same arrival while typing/focused/hovering: keep shown card and pending attention; apply after the guard ends.
  s = resolveTaskDeck({ entries: withNew, selected: 'run:r', attentionKeys: ['confirm:c-new'], pendingAdvance: false, blocked: true });
  assert.equal(s.selected, 'run:r');
  assert.equal(s.pendingAdvance, true);
  assert.deepEqual(s.attentionKeys, ['confirm:c-new']);
  s = resolveTaskDeck({ entries: withNew, selected: 'run:r', attentionKeys: s.attentionKeys, pendingAdvance: true, blocked: false });
  assert.equal(s.selected, 'confirm:c-new', 'the deferred new card opens as soon as the interaction ends');
  assert.equal(s.pendingAdvance, false);
  // Shown card is itself waiting: keep it and light the other chip; attention is accounted, no steal
  // even if the new card has an earlier deadline.
  s = resolveTaskDeck({ entries: waitOrdered, selected: 'confirm:conf-new', attentionKeys: ['confirm:agent-pi'], pendingAdvance: false, blocked: false });
  assert.equal(s.selected, 'confirm:conf-new', 'a shown waiting approval is never replaced by a newly arrived one');
  assert.equal(s.changed, false);
  assert.equal(s.consumeAttention, true);
  // A failed task appearing (class 2) also auto-shows when the shown card needs nothing, and never when blocked.
  const failedEntries = orderTaskDeck(taskDeckEntries({
    confirms: [{ id: 'c-old', kind: 'web_search', query: 'old' }],
    run: { run_id: 'r', state: 'running', started_ms: 1 },
    webTasks: [{ id: 'w-fail', state: 'failed', started_ms: 2 }],
    approvalSeen: new Map([['c-old', 100]]),
    now: 300,
  }), { resultSeen: new Set() });
  s = resolveTaskDeck({ entries: failedEntries, selected: 'run:r', attentionKeys: ['web:w-fail'], pendingAdvance: false, blocked: false });
  assert.equal(s.selected, 'web:w-fail', 'a newly failed task opens when the shown card needs nothing');
  // Selected card disappeared: advance to first in priority order; blocked defers but keeps pendingAdvance.
  s = resolveTaskDeck({ entries: withNew, selected: 'confirm:c-gone', attentionKeys: [], pendingAdvance: false, blocked: false });
  assert.equal(s.selected, withNew[0].key, 'a vanished card advances to the top of priority order');
  s = resolveTaskDeck({ entries: withNew, selected: 'confirm:c-gone', attentionKeys: [], pendingAdvance: false, blocked: true });
  assert.equal(s.selected, null, 'a vanished card does not swap anything in while blocked');
  assert.equal(s.pendingAdvance, true);
  s = resolveTaskDeck({ entries: withNew, selected: null, attentionKeys: [], pendingAdvance: s.pendingAdvance, blocked: false });
  assert.equal(s.selected, withNew[0].key, 'the deferred advance applies as soon as interaction ends');
  s = resolveTaskDeck({ entries: withNew, selected: null, attentionKeys: [], pendingAdvance: false, blocked: true });
  assert.equal(s.selected, null, 'a first card does not auto-open while typing with no shown card');
  assert.equal(s.pendingAdvance, true);

  // Order freeze while interacting keeps existing chip order and appends new entries until released.
  const frozen = retainDeckOrder(['confirm:c-new', 'confirm:c-old', 'run:r'].map((key) => withNew.find((e) => e.key === key) || { key }), ['run:r', 'confirm:c-old']);
  assert.deepEqual(frozen.map((e) => e.key), ['run:r', 'confirm:c-old', 'confirm:c-new']);
  assert.equal(deckApprovalId({ pendingApproval: true, type: 'confirm', card: { id: 'c1' } }), 'c1');
  assert.equal(deckApprovalId({ pendingApproval: true, type: 'agent-card', card: { id: 'agent-1' } }), 'agent-1');
  assert.equal(deckApprovalId({ pendingApproval: false, type: 'run', task: { run_id: 'r' } }), null);

  // Drafts live in call.taskLineDrafts/agentDrafts and are restored into markup; switching never clears them.
  const screen = readFileSync(path.join(ui, 'js/screens/live.js'), 'utf8');
  const view = readFileSync(path.join(ui, 'js/live/agentview.js'), 'utf8');
  const selectAction = screen.slice(screen.indexOf("'live-task-select':"), screen.indexOf("'live-task-line':"));
  assert.doesNotMatch(selectAction, /taskLineDrafts|agentDrafts/);
  assert.match(screen, /const draftOf = \(id\) => call\.taskLineDrafts\.get\(id\) \|\| ''/);
  assert.match(screen, /runHtml\(run, draftOf\(run\?\.run_id\)\) \+ webTasksHtml\(call\.webTasks, call\.taskLineDrafts\)/);
  assert.match(screen, /call\.taskLineDrafts\.set\(e\.target\.dataset\.taskLineInput, e\.target\.value\)/);
  assert.match(screen, /call\.agentDrafts\.set\(id, e\.target\.value\)/);
  assert.match(view, /value="\$\{esc\(String\(draft\)\)\}"/);
  assert.match(screen, /syncAgentCards\(agentCardsBox, call\.agentCards, call\.agentDrafts\)/);
});

test('model choice: small framed Original/Abliterated setting in zh and en, remembered next call, short error', async () => {
  const hadWindow = Object.prototype.hasOwnProperty.call(globalThis, 'window');
  const oldWindow = globalThis.window;
  const oldDocument = globalThis.document;
  globalThis.window = globalThis.window || {};
  globalThis.document = globalThis.document || { documentElement: {}, querySelector: () => null, querySelectorAll: () => [] };
  try {
    const i18n = await import(pathToFileURL(path.join(ui, 'js/i18n.js')).href);
    i18n.setCatalogs({ en, 'zh-CN': zh });
    const { statusHtml } = await import(pathToFileURL(path.join(ui, 'js/live/settings.js')).href);
    const { setupErrorText } = await import(pathToFileURL(path.join(ui, 'js/live/setup.js')).href);
    const { restoreFromStatus } = await import(pathToFileURL(path.join(ui, 'js/live/call.js')).href);
    const base = (variant) => ({
      model_variant: variant,
      model: { installed: true, file: variant === 'abliterated' ? 'MiniCPM-o-5_5-abliterated-FIT-Q4_K_S.gguf' : 'MiniCPM-o-5_5-FIT-Q4_K_S.gguf', kind: 'fit' },
      model_tiers: [{ id: 'Q4_K_S', file: `MiniCPM-o-5_5${variant === 'abliterated' ? '-abliterated' : ''}-FIT-Q4_K_S.gguf`, bytes: 18391250208, exact: true, default: true, low_memory: false, fits: true, min_vram_gb: 8, recommended_vram_gb: 16 }],
      engine: { component: { installed: true, supported: true } },
    });
    for (const [lang, expected] of [['en', ['Original', 'Abliterated']], ['zh-CN', ['原版', 'Abliterated']]]) {
      i18n.setLanguage(lang);
      const originalHtml = statusHtml(base('original'), null, null);
      const abliteratedHtml = statusHtml(base('abliterated'), null, null);
      const options = (html) => [...html.matchAll(/<button[^>]*data-action="live-model-variant"[^>]*>([^<]*)<\/button>/g)].map((m) => ({ text: m[1], pressed: /aria-pressed="true"/.test(m[0]) }));
      assert.deepEqual(options(originalHtml).map((o) => o.text), expected);
      assert.deepEqual(options(originalHtml).map((o) => o.pressed), [true, false]);
      assert.deepEqual(options(abliteratedHtml).map((o) => o.pressed), [false, true]);
      assert.doesNotMatch(originalHtml, /data-action="live-model-variant"[^>]*>[^<]*<p/);
      const error = setupErrorText({ code: 'live_model_tier_unavailable', params: { tier: 'Q4_K_S' } });
      assert.equal(error, lang === 'en' ? 'This tier is not on Hugging Face yet.' : '这个档位还没有上传到 Hugging Face');
      assert.ok(error.length < 60);
    }
    const apiSrc = readFileSync(path.join(ui, 'js/api.js'), 'utf8');
    const callSrc = readFileSync(path.join(ui, 'js/live/call.js'), 'utf8');
    const settingsSrc = readFileSync(path.join(ui, 'js/live/settings.js'), 'utf8');
    assert.match(apiSrc, /liveSetModelVariant: \(variant\) => call\('live_set_model_variant'/);
    assert.match(callSrc, /export async function setModelVariant\(variant\)/);
    assert.match(callSrc, /ABLITERATED_FIT_REPO/);
    assert.match(settingsSrc, /data-action="live-model-variant"/);
    assert.match(settingsSrc, /role="group" aria-label="\$\{ta\('live\.model_variant'\)\}"/);
    assert.match(readFileSync(path.join(ui, 'css/live.css'), 'utf8'), /\.live-model-option\[aria-pressed="true"\]/);
  } finally {
    if (!hadWindow) delete globalThis.window;
    else globalThis.window = oldWindow;
    if (oldDocument === undefined) delete globalThis.document;
    else globalThis.document = oldDocument;
  }
});
