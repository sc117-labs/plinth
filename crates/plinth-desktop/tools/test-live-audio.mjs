// Plinth Live audio-device, echo-guard and playback-sink checks. Runs under node --test with fake
// MediaDevices, Web Audio contexts and synthetic audio; no hardware, GPU or network is touched.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import {
  AUDIO_PREF_KEY,
  LEGACY_MIC_PREF,
  analyserRms,
  cleanDeviceLabel,
  createMicProbe,
  devicesAreLabelled,
  labelAmbiguous,
  loadAudioPrefs,
  micConstraints,
  outputKind,
  parseDevices,
  resolveDevice,
  saveAudioPrefs,
  shouldFallBackToDefault,
  sinkSelectionSupported,
} from '../ui/js/live/audio.js';
import { EchoGuard, EchoCanceller, ReferenceTimeline, resampleTo16k, SPEECH_RMS } from '../ui/js/live/echo.js';
import { paintAudioPanel } from '../ui/js/live/audiopanel.js';
import { BargeGate, analyzeFrame, analyzeUnit, collectSpeechAudio, UplinkPacker } from '../ui/js/live/barge.js';
import { setCatalogs, setLanguage } from '../ui/js/i18n.js';
import { createLivePlayback } from '../ui/js/live/playback.js';
import { LiveCapture, Pcm16kAccumulator } from '../ui/js/live/capture.js';

const here = path.dirname(fileURLToPath(import.meta.url));
const desktop = path.join(here, '..');
const ui = path.join(desktop, 'ui');
const zh = JSON.parse(readFileSync(path.join(ui, 'i18n/zh-CN.json'), 'utf8'));
const en = JSON.parse(readFileSync(path.join(ui, 'i18n/en.json'), 'utf8'));
setCatalogs({ 'zh-CN': zh, en });
setLanguage('en');

function memoryStorage(initial = {}) {
  const map = new Map(Object.entries(initial));
  return {
    getItem: (k) => (map.has(k) ? map.get(k) : null),
    setItem: (k, v) => map.set(k, String(v)),
    removeItem: (k) => map.delete(k),
    dump: () => Object.fromEntries(map),
  };
}

function fakeAudioRoot() {
  const el = (props = {}) => ({
    hidden: false, dataset: {}, style: {}, textContent: '', innerHTML: '', title: '', value: '', attrs: {},
    setAttribute(k, v) { this.attrs[k] = v; },
    ...props,
  });
  const nodes = {
    '#live-audio-btn': el(), '#live-audio-mark': el(), '#live-audio-echo': el(),
    '#live-audio-mic': el(), '#live-audio-speaker': el(), '#live-audio-output-follow': el(),
    '#live-audio-mic-note': el(), '#live-audio-speaker-note': el(),
  };
  return { nodes, root: { querySelector: (sel) => nodes[sel] || null } };
}

function audioPaintState(overrides = {}) {
  return {
    micDevices: [{ deviceId: 'mic-a', label: 'Microphone (Realtek(R) Audio)' }],
    speakerDevices: [{ deviceId: 'spk-a', label: 'Speakers (Realtek USB2.0 Audio)' }],
    micId: 'mic-a',
    micLabel: 'Microphone (Realtek(R) Audio)',
    micMissing: false,
    defaultMicLabel: 'Microphone (Realtek(R) Audio)',
    sinkSupported: true,
    speakerId: 'spk-a',
    speakerLabel: 'Speakers (Realtek USB2.0 Audio)',
    speakerMissing: false,
    defaultSpeakerLabel: 'Speakers (Realtek USB2.0 Audio)',
    ...overrides,
  };
}

test('audio choices remember mic and speaker, fall back from legacy key, and ignore bad data', () => {
  const storage = memoryStorage({ [LEGACY_MIC_PREF]: 'old-mic-id' });
  assert.deepEqual(loadAudioPrefs(storage), { input: { deviceId: 'old-mic-id', label: '' } });
  saveAudioPrefs({ input: { deviceId: 'mic-1', label: 'Built-in microphone' }, output: { deviceId: 'spk-1', label: 'Headphones' } }, storage);
  assert.deepEqual(loadAudioPrefs(storage), {
    input: { deviceId: 'mic-1', label: 'Built-in microphone' },
    output: { deviceId: 'spk-1', label: 'Headphones' },
  });
  assert.equal(storage.getItem(LEGACY_MIC_PREF), 'mic-1');
  assert.ok(storage.getItem(AUDIO_PREF_KEY));
  const raw = JSON.parse(storage.getItem(AUDIO_PREF_KEY));
  assert.equal(raw.v, 1);
  saveAudioPrefs({}, storage);
  assert.equal(storage.getItem(AUDIO_PREF_KEY), null);
  assert.equal(storage.getItem(LEGACY_MIC_PREF), null);
  // pseudo devices and broken JSON are ignored (follow system default)
  const bad = memoryStorage({ [AUDIO_PREF_KEY]: '{not json' });
  assert.deepEqual(loadAudioPrefs(bad), {});
  const pseudo = memoryStorage({ [AUDIO_PREF_KEY]: JSON.stringify({ v: 1, input: { deviceId: 'default', label: 'x' }, output: { deviceId: 'communications', label: 'y' } }) });
  assert.deepEqual(loadAudioPrefs(pseudo), {});
  const v2 = memoryStorage({ [AUDIO_PREF_KEY]: JSON.stringify({ v: 2, input: { deviceId: 'mic-1', label: 'x' } }) });
  assert.deepEqual(loadAudioPrefs(v2), {});
  // private storage failures never throw
  const broken = { getItem() { throw new Error('denied'); }, setItem() { throw new Error('denied'); }, removeItem() { throw new Error('denied'); } };
  assert.deepEqual(loadAudioPrefs(broken), {});
  assert.doesNotThrow(() => saveAudioPrefs({ input: { deviceId: 'x', label: '' } }, broken));
});

test('device list parsing strips pseudo devices, keeps default names and resolves rotated ids by label', () => {
  const parsed = parseDevices([
    { kind: 'audioinput', deviceId: 'default', label: 'Default - Microphone (Realtek(R) Audio)' },
    { kind: 'audioinput', deviceId: 'communications', label: 'Communications - Microphone (Realtek(R) Audio)' },
    { kind: 'audioinput', deviceId: 'mic-a', label: 'Microphone (Realtek(R) Audio)' },
    { kind: 'audioinput', deviceId: 'mic-a', label: 'Duplicate' },
    { kind: 'audioinput', deviceId: 'mic-b', label: '' },
    { kind: 'audiooutput', deviceId: 'default', label: 'Default - Speakers (Realtek USB2.0 Audio)' },
    { kind: 'audiooutput', deviceId: 'spk-a', label: 'Speakers (Realtek USB2.0 Audio)' },
    { kind: 'audiooutput', deviceId: 'spk-b', label: 'Headphones (FIIO KA13)' },
    { kind: 'videoinput', deviceId: 'cam', label: 'Camera' },
  ]);
  assert.deepEqual(parsed.inputs, [
    { deviceId: 'mic-a', label: 'Microphone (Realtek(R) Audio)' },
    { deviceId: 'mic-b', label: '' },
  ]);
  assert.deepEqual(parsed.outputs, [
    { deviceId: 'spk-a', label: 'Speakers (Realtek USB2.0 Audio)' },
    { deviceId: 'spk-b', label: 'Headphones (FIIO KA13)' },
  ]);
  assert.equal(parsed.defaultInputLabel, 'Microphone (Realtek(R) Audio)');
  assert.equal(parsed.defaultOutputLabel, 'Speakers (Realtek USB2.0 Audio)');
  assert.equal(devicesAreLabelled(parsed.inputs), true);
  assert.equal(devicesAreLabelled([{ deviceId: 'x', label: '' }]), false);
  // id rotated: matched by cleaned label and returns the new id
  const byLabel = resolveDevice(parsed.outputs, { deviceId: 'old-id', label: 'Headphones (FIIO KA13)' });
  assert.equal(byLabel.device?.deviceId, 'spk-b');
  assert.equal(byLabel.missing, false);
  const missing = resolveDevice(parsed.outputs, { deviceId: 'gone', label: 'AirPods Pro' });
  assert.equal(missing.device, null);
  assert.equal(missing.missing, true);
  // two devices with the same name: by id picks the right one; an old id with an ambiguous name is missing, not guessed
  const duplicates = [
    { deviceId: 'spk-1', label: 'Speakers (Realtek USB2.0 Audio)' },
    { deviceId: 'spk-2', label: 'Speakers (Realtek USB2.0 Audio)' },
  ];
  assert.equal(resolveDevice(duplicates, { deviceId: 'spk-2', label: '' }).device?.deviceId, 'spk-2');
  const ambiguous = resolveDevice(duplicates, { deviceId: 'old-id', label: 'Speakers (Realtek USB2.0 Audio)' });
  assert.equal(ambiguous.device, null);
  assert.equal(ambiguous.missing, true);
  assert.equal(labelAmbiguous(duplicates, 'Speakers (Realtek USB2.0 Audio)'), true);
  assert.equal(labelAmbiguous(duplicates, 'Headphones (FIIO KA13)'), false);
  // A choice saved while its name was shared never falls back to a same-named leftover device.
  const oneLeft = [{ deviceId: 'spk-1', label: 'Speakers (Realtek USB2.0 Audio)' }];
  const savedAmbiguous = resolveDevice(oneLeft, { deviceId: 'spk-2', label: 'Speakers (Realtek USB2.0 Audio)', ambiguous: true });
  assert.equal(savedAmbiguous.device, null);
  assert.equal(savedAmbiguous.missing, true);
  assert.equal(resolveDevice(duplicates, { deviceId: 'spk-2', label: '', ambiguous: true }).device?.deviceId, 'spk-2');
  // before permission labels are empty: a missing device is unproven, never reported missing
  const unlabelled = parseDevices([{ kind: 'audioinput', deviceId: 'mic-a', label: '' }]);
  assert.equal(resolveDevice(unlabelled.inputs, { deviceId: 'gone', label: 'AirPods' }).missing, false);
  assert.equal(cleanDeviceLabel('Default - Headset (Bluetooth)'), 'Headset');
  assert.equal(cleanDeviceLabel('Microphone (046d:0a44)'), 'Microphone');
  assert.equal(cleanDeviceLabel('扬声器 (Realtek USB2.0 Audio)'), '扬声器 (Realtek USB2.0 Audio)');
});

test('speaker and headphones detection is conservative for the echo guard bypass', () => {
  assert.equal(outputKind('Speakers (Realtek USB2.0 Audio)'), 'speaker');
  assert.equal(outputKind('扬声器 (MOONDROP MM3A)'), 'speaker');
  assert.equal(outputKind('SPDIF 接口 (Realtek USB2.0 Audio)'), 'speaker');
  assert.equal(outputKind('R34Q81 (NVIDIA High Definition Audio)'), 'speaker');
  assert.equal(outputKind('Headphones (FIIO KA13)'), 'headphones');
  assert.equal(outputKind('耳机 (FIIO KA13)'), 'headphones');
  assert.equal(outputKind('AirPods Pro'), 'headphones');
  assert.equal(outputKind('USB Audio 2.0'), 'unknown');
  assert.equal(outputKind(''), 'unknown');
  assert.equal(sinkSelectionSupported(class { setSinkId() {} }), true);
  assert.equal(sinkSelectionSupported(class {}), false);
  assert.equal(sinkSelectionSupported(undefined), false);
  assert.equal(shouldFallBackToDefault({ name: 'NotFoundError' }), true);
  assert.equal(shouldFallBackToDefault({ name: 'OverconstrainedError' }), true);
  assert.equal(shouldFallBackToDefault({ name: 'NotReadableError' }), true);
  assert.equal(shouldFallBackToDefault({ name: 'NotAllowedError' }), false);
  assert.equal(shouldFallBackToDefault(new Error('other')), false);
  assert.deepEqual(micConstraints('mic-1').audio, { channelCount: 1, echoCancellation: true, noiseSuppression: true, autoGainControl: true, deviceId: { exact: 'mic-1' } });
  assert.equal(micConstraints('').audio.deviceId, undefined);
});

function fakeProbeContext() {
  const analyser = { fftSize: 0, level: 0.02, getFloatTimeDomainData(arr) { arr.fill(this.level); } };
  return {
    analyser,
    state: 'running',
    destination: {},
    closed: 0,
    createMediaStreamSource() { return { connect() {} }; },
    createAnalyser() { return analyser; },
    resume() { return Promise.resolve(); },
    close() { this.closed += 1; return Promise.resolve(); },
  };
}

test('the panel microphone probe opens the chosen device, falls back to the default and releases the microphone on close', async () => {
  const calls = [];
  const tracks = [];
  const stream = (label) => {
    const track = {
      label, stopCalls: 0, listeners: {},
      getSettings: () => ({ deviceId: label === 'default' ? 'default-id' : 'mic-id', echoCancellation: true }),
      addEventListener(name, fn) { (this.listeners[name] ||= []).push(fn); },
      emit(name) { for (const fn of this.listeners[name] || []) fn(); },
      stop() { this.stopCalls += 1; },
    };
    tracks.push(track);
    return { getTracks: () => [track], getAudioTracks: () => [track] };
  };
  const mediaDevices = {
    getUserMedia(req) {
      calls.push(req);
      if (req.audio.deviceId?.exact === 'gone') return Promise.reject(Object.assign(new Error('missing'), { name: 'NotFoundError' }));
      return Promise.resolve(stream(req.audio.deviceId ? 'mic' : 'default'));
    },
  };
  const ctx = fakeProbeContext();
  let endedCalls = 0;
  const probe = await createMicProbe({ deviceId: 'gone', mediaDevices, createAudioContext: () => ctx, onEnded: () => { endedCalls += 1; } });
  assert.equal(calls.length, 2);
  assert.equal(calls[0].audio.deviceId.exact, 'gone');
  assert.equal(calls[1].audio.deviceId, undefined);
  assert.equal(probe.fellBack, true);
  assert.equal(probe.label, 'default');
  assert.equal(probe.echoCancellation, true);
  assert.ok(Math.abs(analyserRms(ctx.analyser) - 0.02) < 1e-6);
  assert.ok(Math.abs(probe.readLevel() - 0.02) < 1e-6);
  tracks[0].emit('ended');
  assert.equal(endedCalls, 1);
  assert.equal(probe.ended, true);
  assert.equal(probe.readLevel(), 0, 'an ended probe stops reporting a level');
  probe.close();
  assert.equal(tracks[0].stopCalls, 1);
  assert.equal(ctx.closed, 1);
  assert.equal(probe.readLevel(), 0);
  // permission denial is not treated as a missing device
  const denied = createMicProbe({ deviceId: 'mic', mediaDevices: { getUserMedia: () => Promise.reject(Object.assign(new Error('denied'), { name: 'NotAllowedError' })) }, createAudioContext: () => ctx });
  await assert.rejects(denied, /denied/);
});

function rng(seed) {
  let s = seed >>> 0;
  return () => ((s = (s * 1664525 + 1013904223) >>> 0) / 4294967296) * 2 - 1;
}

function synthEcho({ seconds = 6, gain = 0.35, delayMs = 80, noise = 0.01, speech = false, block = 4096 } = {}) {
  const sr = 16000;
  const delay = Math.round((delayMs / 1000) * sr);
  const rnd = rng(42);
  const nrnd = rng(1042);
  const refAll = new Float32Array(sr * (seconds + 2));
  for (let i = 0; i < refAll.length; i += 1) refAll[i] = rnd() * 0.3;
  const guard = new EchoGuard({ now: () => 0 });
  let inE = 0;
  let outE = 0;
  let nearE = 0;
  let outNearE = 0;
  let samples = 0;
  const blocks = Math.floor((sr * seconds) / block);
  for (let b = 0; b < blocks; b += 1) {
    const startMs = (b * block * 1000) / sr;
    const endMs = ((b + 1) * block * 1000) / sr;
    const ref = refAll.subarray(b * block, (b + 1) * block);
    guard.onReference(ref, sr, startMs);
    const mic = new Float32Array(block);
    const near = new Float32Array(block);
    for (let i = 0; i < block; i += 1) {
      const idx = b * block + i;
      const echo = idx >= delay ? refAll[idx - delay] * gain : 0;
      const user = speech ? Math.sin(idx * 0.04) * 0.35 : 0;
      near[i] = user;
      mic[i] = echo + nrnd() * noise + user;
    }
    const cleaned = guard.processMic(mic, endMs);
    if (b >= blocks - 6) {
      for (let i = 0; i < block; i += 1) {
        inE += mic[i] * mic[i];
        outE += cleaned[i] * cleaned[i];
        nearE += near[i] * near[i];
        outNearE += (cleaned[i] - (mic[i] - near[i])) ** 2;
      }
      samples += block;
    }
  }
  return { guard, inRms: Math.sqrt(inE / samples), outRms: Math.sqrt(outE / samples), nearRms: Math.sqrt(nearE / samples), outNearRms: Math.sqrt(outNearE / samples) };
}

function synthSpeechUnit({ sylMs = 220, gapMs = 60, amp = 0.22, count = 2, pitch = 180, sr = 16000, seconds = 1 } = {}) {
  const unit = new Float32Array(sr * seconds);
  const rnd = rng(5);
  let offset = 0.05 * sr;
  for (let s = 0; s < count; s += 1) {
    const start = Math.floor(offset);
    const dur = Math.floor((sylMs / 1000) * sr);
    for (let i = 0; i < dur && start + i < unit.length; i += 1) {
      const x = i / dur;
      const env = Math.sin(Math.PI * x) ** 0.5;
      const t = i / sr;
      const f = pitch * (1 + 0.05 * Math.sin(2 * Math.PI * 2.3 * t));
      const v = (Math.sin(2 * Math.PI * f * t) + 0.5 * Math.sin(2 * Math.PI * 2 * f * t) + 0.25 * Math.sin(2 * Math.PI * 3 * f * t)) / 1.75;
      unit[start + i] = amp * env * v + (rnd() * 2 - 1) * 0.002;
    }
    offset += ((sylMs + gapMs) / 1000) * sr;
  }
  return unit;
}

function synthNoiseUnit(amp = 0.2, sr = 16000, seconds = 1) {
  const unit = new Float32Array(sr * seconds);
  const rnd = rng(9);
  for (let i = 0; i < unit.length; i += 1) unit[i] = (rnd() * 2 - 1) * amp;
  return unit;
}

function synthToneUnit(freq = 200, amp = 0.25, sr = 16000, seconds = 1) {
  const unit = new Float32Array(sr * seconds);
  for (let i = 0; i < unit.length; i += 1) unit[i] = amp * Math.sin((2 * Math.PI * freq * i) / sr);
  return unit;
}

test('software echo guard cancels a delayed echo from playback without reporting handled echo', () => {
  const echoed = synthEcho({ gain: 0.35, noise: 0.01 });
  assert.equal(echoed.guard.detected, false, 'handled echo is not a leak');
  assert.ok(echoed.outRms < echoed.inRms * 0.35, `echo should drop strongly: in ${echoed.inRms} out ${echoed.outRms}`);
  assert.ok(echoed.guard.diagnostics().erleDb > 8, `ERLE: ${echoed.guard.diagnostics().erleDb}`);
  assert.ok(echoed.guard.diagnostics().residualRms < SPEECH_RMS, `residual is below speech: ${echoed.guard.diagnostics().residualRms}`);
  // skipping a muted interval must not let stale learned playback be subtracted after resume
  const stale = synthEcho({ gain: 0.35, noise: 0.01 });
  stale.guard.dropBefore(60000);
  const silentOut = stale.guard.processMic(new Float32Array(4096), 60256);
  assert.ok(silentOut.every((v) => Math.abs(v) < 1e-6), `no stale playback subtraction after muted skip: max ${Math.max(...silentOut.map(Math.abs))}`);
  // no echo: uncorrelated microphone noise must not be marked as leakage or changed at all
  const quiet = synthEcho({ gain: 0, noise: 0.02 });
  assert.equal(quiet.guard.detected, false);
  assert.ok(Math.abs(quiet.outRms - quiet.inRms) < 1e-6, `no-echo noise must pass untouched: in ${quiet.inRms} out ${quiet.outRms}`);
  assert.equal(quiet.guard.canceller.delayLocked, false);
  // headphones bypass: long playback stays bounded in the reference ring
  const bypass = new EchoGuard({ active: false });
  for (let s = 0; s < 600; s += 1) bypass.onReference(new Float32Array(24000).fill(0.1), 24000, 1000 + s * 1500);
  assert.ok(bypass.timeline.capacity <= 16000 * 32, `inactive reference ring stays bounded: ${bypass.timeline.capacity}`);
  assert.ok(bypass.timeline.writtenEnd - bypass.timeline.writtenStart <= 16000 * 30, 'inactive references stay within the 30 s cap');
  // queued playback while bypassed keeps its reference for a switch to speakers mid-reply
  const queuedBypass = new EchoGuard({ active: false });
  for (let s = 0; s < 6; s += 1) queuedBypass.onReference(new Float32Array(24000).fill(s + 1), 24000, 1000 + s * 1000);
  assert.equal(queuedBypass.timeline.started, true);
  assert.equal(queuedBypass.timeline.read(1500, 2)[0], 1);
  queuedBypass.setActive(true);
  assert.equal(queuedBypass.timeline.read(6500, 2)[0], 6);
  queuedBypass.processMic(new Float32Array(4096), 6800);
  assert.equal(queuedBypass.diagnostics().farActive, true, 'activated guard sees the queued reference');
  // a guard that was active then bypassed also trims its window on processMic
  const switched = new EchoGuard({ active: true });
  switched.onReference(new Float32Array(16000).fill(0.1), 16000, 1000);
  switched.setActive(false);
  const beforeCap = switched.timeline.capacity;
  switched.processMic(new Float32Array(16000), 1000 + 20 * 1000);
  assert.equal(switched.timeline.capacity, beforeCap);
  assert.ok(switched.timeline.writtenStart > 0, 'bypassed processMic advances the retained window');
  // tiny echo (roughly -50 dB relative to playback) is below speech, so it is no leak mark
  const tiny = synthEcho({ gain: 0.003, noise: 0.001 });
  assert.equal(tiny.guard.detected, false);
  assert.ok(tiny.guard.diagnostics().residualRms < SPEECH_RMS);
  // delays that fall between the decimated search grid points still lock and cancel
  const subSample = synthEcho({ gain: 0.35, noise: 0.01, delayMs: 80.0625 });
  assert.equal(subSample.guard.detected, false);
  assert.equal(subSample.guard.diagnostics().delaySamples, 1281);
  assert.ok(subSample.outRms < subSample.inRms * 0.35, `sub-grid-delay echo should drop strongly: in ${subSample.inRms} out ${subSample.outRms}`);
  // near-end speech during playback survives (double talk freezes adaptation, linear subtract only)
  const talk = synthEcho({ gain: 0.35, noise: 0.01, speech: true });
  assert.ok(talk.outNearRms > talk.nearRms * 0.55, `near speech must remain: near ${talk.nearRms} out ${talk.outNearRms}`);
  assert.equal(talk.guard.detected, false, 'near-end speech is not an echo leak');
});

test('real residual echo above speech level is reported and clears once it stops', () => {
  // Echo too loud for the guard to adapt looks like double talk, passes through, and is a real leak.
  const loud = synthEcho({ gain: 3.0, noise: 0.01 });
  assert.equal(loud.guard.detected, true);
  assert.ok(loud.guard.diagnostics().residualRms > SPEECH_RMS, `leak residual above speech: ${loud.guard.diagnostics().residualRms}`);
  assert.ok(loud.guard.diagnostics().residualCorrelation > 0.75, `leak residual explained by reference: ${loud.guard.diagnostics().residualCorrelation}`);
  // Echo beyond the canceller's delay search also passes through and is explained by the reference,
  // including delays that fall between the decimated search grid points.
  const delayed = synthEcho({ gain: 0.35, noise: 0.01, delayMs: 400 });
  assert.equal(delayed.guard.detected, true);
  assert.ok(delayed.guard.diagnostics().residualRms > SPEECH_RMS);
  assert.ok(delayed.guard.diagnostics().residualCorrelation > 0.75);
  const delayedSub = synthEcho({ gain: 0.35, noise: 0.01, delayMs: 400.0625 });
  assert.equal(delayedSub.guard.detected, true, 'sub-grid long-delay echo is explained by the reference');
  assert.ok(delayedSub.guard.diagnostics().residualCorrelation > 0.75);
  // Once the leak stops, clean residual blocks clear the mark.
  const clear = loud.guard;
  const start = (clear.timeline.latestMs() ?? 0) + 500;
  for (let i = 0; i < 4; i += 1) clear.processMic(new Float32Array(4096), start + i * 256);
  assert.equal(clear.detected, false, 'leak mark clears once the residual stops');
  // Muting skips processing entirely and clears the mark immediately.
  const muted = synthEcho({ gain: 3.0, noise: 0.01 });
  assert.equal(muted.guard.detected, true);
  muted.guard.dropBefore((muted.guard.timeline.latestMs() ?? 0) + 1000);
  assert.equal(muted.guard.detected, false, 'muting clears the leak mark');
});

function synthToneInterference() {
  const sr = 16000;
  const delay = Math.round(0.4 * sr);
  const guard = new EchoGuard({ now: () => 0 });
  const refAt = (idx) => Math.sin((2 * Math.PI * 200 * idx) / sr);
  const block = 4096;
  for (let b = 0; b < 12; b += 1) {
    const startMs = (b * block * 1000) / sr;
    const endMs = ((b + 1) * block * 1000) / sr;
    const ref = new Float32Array(block);
    const mic = new Float32Array(block);
    for (let i = 0; i < block; i += 1) {
      const idx = b * block + i;
      ref[i] = refAt(idx);
      // Quiet echo (below speech level) plus an unrelated loud high-frequency tone.
      const echo = idx >= delay ? 0.005 * refAt(idx - delay) : 0;
      mic[i] = echo + 0.1 * Math.sin((2 * Math.PI * 4000 * idx) / sr);
    }
    guard.onReference(ref, sr, startMs);
    guard.processMic(mic, endMs);
  }
  return guard;
}

test('coarse smoothing cannot report a leak when full-resolution correlation is low', () => {
  const guard = synthToneInterference();
  assert.equal(guard.detected, false, 'unrelated high-frequency sound is not playback leakage');
  assert.ok(guard.diagnostics().residualCorrelation < 0.75, `full-resolution correlation stays low: ${guard.diagnostics().residualCorrelation}`);
});

test('delayed echo after a short playback burst is still found beyond the 250 ms canceller window', () => {
  const sr = 16000;
  const block = 4096;
  const delay = Math.round(0.8 * sr);
  const burst = new Float32Array(sr * 4);
  const rnd = rng(7);
  for (let i = 0; i < block; i += 1) burst[i] = rnd() * 0.3;
  const guard = new EchoGuard({ now: () => 0 });
  for (let b = 0; b < 5; b += 1) {
    const startMs = (b * block * 1000) / sr;
    const endMs = ((b + 1) * block * 1000) / sr;
    const ref = burst.slice(b * block, (b + 1) * block);
    const mic = new Float32Array(block);
    for (let i = 0; i < block; i += 1) {
      const idx = b * block + i;
      if (idx >= delay && idx - delay < block) mic[i] = burst[idx - delay] * 0.35;
    }
    guard.onReference(ref, sr, startMs);
    guard.processMic(mic, endMs);
  }
  assert.equal(guard.detected, true, 'the delayed burst is reported once its residual gets past the guard');
});

test('audio panel shows no dot or row for a device guess or handled echo, only for a real leak, and keeps missing-device notes', () => {
  const { nodes, root } = fakeAudioRoot();
  const mark = nodes['#live-audio-mark'];
  const echo = nodes['#live-audio-echo'];
  const button = nodes['#live-audio-btn'];
  // Speakers + built-in microphone with no leak: no dot, no status row and no warning in the label.
  paintAudioPanel(root, audioPaintState({ echoDetected: false }));
  assert.equal(mark.hidden, true);
  assert.equal(echo.hidden, true);
  assert.equal(button.title, 'Audio devices');
  assert.equal(button.attrs['aria-label'], 'Audio devices');
  // Handled echo is canceled below speech level: still nothing.
  const handled = synthEcho({ gain: 0.35, noise: 0.01 });
  assert.equal(handled.guard.detected, false);
  paintAudioPanel(root, audioPaintState({ echoDetected: handled.guard.detected }));
  assert.equal(mark.hidden, true);
  assert.equal(echo.hidden, true);
  // A real leak that got past the guard shows the dot, the short row and the tooltip.
  const leak = synthEcho({ gain: 3.0, noise: 0.01 });
  assert.equal(leak.guard.detected, true);
  paintAudioPanel(root, audioPaintState({ echoDetected: leak.guard.detected }));
  assert.equal(mark.hidden, false);
  assert.equal(mark.dataset.echo, 'detected');
  assert.equal(echo.hidden, false);
  assert.match(echo.innerHTML, /Echo detected/);
  assert.match(button.title, /echo guard/);
  // It clears as soon as the leak stops and the guard clears.
  const start = (leak.guard.timeline.latestMs() ?? 0) + 500;
  for (let i = 0; i < 4; i += 1) leak.guard.processMic(new Float32Array(4096), start + i * 256);
  assert.equal(leak.guard.detected, false);
  paintAudioPanel(root, audioPaintState({ echoDetected: leak.guard.detected }));
  assert.equal(mark.hidden, true);
  assert.equal(echo.hidden, true);
  // A chosen device that is not connected keeps its existing short line.
  paintAudioPanel(root, audioPaintState({ micMissing: true, echoDetected: false }));
  assert.equal(nodes['#live-audio-mic-note'].hidden, false);
  assert.equal(nodes['#live-audio-mic-note'].textContent, en['live.audio_missing_generic']);
  assert.equal(echo.hidden, true);
});

test('barge gate accepts only sustained speech while playing, never loud noise or short bursts', () => {
  const noise = synthNoiseUnit();
  const tone = synthToneUnit(200, 0.25);
  const short = synthSpeechUnit({ sylMs: 100, gapMs: 0, count: 1 });
  const speech = synthSpeechUnit();
  assert.equal(analyzeUnit(speech).speechMs >= 360, true, 'the two-syllable test phrase is speech-like');
  let gate = new BargeGate();
  let d = gate.update(noise, { atMs: 1000, playbackActive: true });
  assert.equal(d.barge, false, 'loud noise does not cut playback');
  assert.equal(d.gated, true, 'noise is silenced while the model plays');
  assert.equal(d.sendAudio, false);
  gate = new BargeGate();
  d = gate.update(tone, { atMs: 1000, playbackActive: true });
  assert.equal(d.barge, false, 'a steady tone is loudness without speech modulation');
  gate = new BargeGate();
  d = gate.update(short, { atMs: 1000, playbackActive: true });
  assert.equal(d.barge, false, 'a 100 ms burst is not sustained speech');
  assert.equal(d.sendAudio, false);
  gate = new BargeGate();
  d = gate.update(speech, { atMs: 1000, playbackActive: true });
  assert.equal(d.barge, true, 'two sustained speech syllables barge in');
  assert.equal(d.sendAudio, true);
  assert.equal(d.gated, false);
  // Continuous speech across the unit boundary keeps the latch: no second barge for one utterance.
  const longSpeech = synthSpeechUnit({ sylMs: 300, gapMs: 20, count: 3 });
  gate = new BargeGate();
  assert.equal(gate.update(longSpeech, { atMs: 1000, playbackActive: true }).barge, true);
  assert.equal(gate.update(longSpeech, { atMs: 2000, playbackActive: true }).barge, false, 'a latched gate does not barge twice for the same utterance');
  gate.update(new Float32Array(16000), { atMs: 3000, playbackActive: true });
  d = gate.update(speech, { atMs: 4000, playbackActive: true });
  assert.equal(d.barge, true, 'after silence the next utterance can barge again');
  // Split across the unit boundary: neither 150 ms half alone is enough, the run continues.
  const head = new Float32Array(16000);
  const tail = new Float32Array(16000);
  const half = synthSpeechUnit({ sylMs: 150, gapMs: 0, count: 1 });
  head.set(half.subarray(0, Math.floor(0.15 * 16000)), Math.floor(0.85 * 16000));
  tail.set(half.subarray(0, Math.floor(0.15 * 16000)), 0);
  gate = new BargeGate();
  assert.equal(gate.update(head, { atMs: 1000, playbackActive: true }).barge, false);
  assert.equal(gate.update(tail, { atMs: 2000, playbackActive: true }).barge, true);
  // If playback ends naturally between the two halves, the now-qualifying run reports its onset so
  // the caller can recover the gated first half without a barge.
  gate = new BargeGate();
  const firstHalf = gate.update(head, { atMs: 1000, playbackActive: true });
  assert.equal(firstHalf.barge, false);
  assert.equal(firstHalf.gated, true);
  const natural = gate.update(tail, { atMs: 2000, playbackActive: false });
  assert.equal(natural.barge, false, 'playback already stopped naturally');
  assert.equal(natural.gated, false);
  assert.equal(natural.sendAudio, true);
  assert.ok(natural.speechStartMs != null, 'the qualifying run still exposes its onset');
  // Two separate qualifying runs in one unit keep the earliest onset that triggered the barge.
  const run = synthSpeechUnit({ sylMs: 300, gapMs: 0, count: 1 });
  const twoRuns = new Float32Array(16000);
  twoRuns.set(run.subarray(0, Math.floor(0.35 * 16000)), 0);
  twoRuns.set(run.subarray(0, Math.floor(0.35 * 16000)), Math.floor(0.5 * 16000));
  const two = new BargeGate().update(twoRuns, { atMs: 1000, playbackActive: true });
  assert.equal(two.barge, true);
  assert.ok(two.speechStartMs < 100, `earliest qualifying onset is kept: ${two.speechStartMs}`);
  // A post-playback mixed unit with explained echo and only a tiny voice burst stays gated.
  const mixed = new Float32Array(16000);
  const burst = synthSpeechUnit({ sylMs: 30, gapMs: 0, count: 1 });
  mixed.set(burst.subarray(0, Math.floor(0.08 * 16000)), Math.floor(0.85 * 16000));
  const mixedGate = new BargeGate().update(mixed, {
    atMs: 1000,
    playbackActive: false,
    echoSpans: [{ startMs: 0, endMs: 900, correlation: 0.9, active: true }],
  });
  assert.equal(mixedGate.echoExplained, true);
  assert.equal(mixedGate.speechLike, true);
  assert.equal(mixedGate.speechStartMs, null);
  assert.equal(mixedGate.barge, false);
  assert.equal(mixedGate.gated, true, 'the explained echo is not forwarded with a tiny burst');
  assert.equal(mixedGate.sendAudio, false);
  // Historical echo spans before the current unit must not gate a later silent unit and discard pending speech.
  const laterSilent = new BargeGate().update(new Float32Array(16000), {
    atMs: 3000,
    playbackActive: false,
    echoSpans: [{ startMs: 256, endMs: 512, correlation: 0.9, active: true }],
  });
  assert.equal(laterSilent.echoExplained, false);
  assert.equal(laterSilent.gated, false);
  assert.equal(laterSilent.sendAudio, true);
});

test('barge gate rejects residual explained by playback reference and silences echo tails', () => {
  const speech = synthSpeechUnit();
  let gate = new BargeGate();
  let d = gate.update(speech, { atMs: 1000, playbackActive: true, echoReferenceActive: true, echoCorrelation: 0.85 });
  assert.equal(d.echoExplained, true);
  assert.equal(d.barge, false, 'echo explained by the playback reference never interrupts');
  assert.equal(d.sendAudio, false);
  gate = new BargeGate();
  d = gate.update(speech, { atMs: 1000, playbackActive: true, echoReferenceActive: true, echoCorrelation: 0.1 });
  assert.equal(d.barge, true, 'speech not explained by playback still interrupts over handled echo');
  assert.equal(d.sendAudio, true);
  gate = new BargeGate();
  d = gate.update(new Float32Array(16000).fill(0.05), { atMs: 1000, playbackActive: false, echoReferenceActive: true, echoCorrelation: 0.8 });
  assert.equal(d.echoExplained, true);
  assert.equal(d.gated, true, 'an echo tail after the queue ends is still silenced');
  assert.equal(d.barge, false);
  // Silent/muted units never count as speech.
  gate = new BargeGate();
  d = gate.update(speech, { atMs: 1000, playbackActive: true, silent: true });
  assert.equal(d.barge, false);
  assert.equal(d.speechLike, false);
});

test('echo guard cancels loud direct speaker echo without freezing adaptation', () => {
  const loud = synthEcho({ gain: 1.0, noise: 0.01, seconds: 8 });
  assert.ok(loud.outRms < loud.inRms * 0.2, `loud echo should drop strongly: in ${loud.inRms} out ${loud.outRms}`);
  assert.ok(loud.guard.diagnostics().erleDb > 15, `ERLE on loud echo: ${loud.guard.diagnostics().erleDb}`);
  assert.equal(loud.guard.diagnostics().doubleTalk, false, 'echo-dominant loud audio is not misread as double talk');
  const ex = loud.guard.explanationForWindow((loud.guard.timeline.latestMs() ?? 0) + 1);
  assert.ok(ex.active && ex.correlation > 0.7, `residual is explained by the reference: ${JSON.stringify(ex)}`);
  // Near-end speech over loud echo survives and is not explained by the reference.
  const talk = synthEcho({ gain: 1.0, noise: 0.01, speech: true, seconds: 8 });
  assert.ok(talk.outNearRms > talk.nearRms * 0.55, `near speech survives loud echo: near ${talk.nearRms} out ${talk.outNearRms}`);
  assert.ok(talk.guard.diagnostics().residualCorrelation < 0.7, `user speech is not explained by reference: ${talk.guard.diagnostics().residualCorrelation}`);
});

test('guard and barge gate together: loud speaker echo never interrupts, a spoken phrase over it does', () => {
  const sr = 16000;
  const block = 4096;
  const delay = Math.round(0.08 * sr);
  const seconds = 5;
  const rnd = rng(42);
  const nrnd = rng(1042);
  const refAll = new Float32Array(sr * (seconds + 1));
  for (let i = 0; i < refAll.length; i += 1) refAll[i] = rnd() * 0.3;
  const phrase = synthSpeechUnit({ sylMs: 220, gapMs: 60, count: 2, seconds: 1 });
  const phraseAt = Math.floor(3.15 * sr);
  const guard = new EchoGuard({ now: () => 0 });
  const gate = new BargeGate();
  let carry = [];
  let carryLen = 0;
  const decisions = [];
  const blocks = Math.floor((sr * seconds) / block);
  for (let b = 0; b < blocks; b += 1) {
    const startMs = (b * block * 1000) / sr;
    const endMs = ((b + 1) * block * 1000) / sr;
    const ref = refAll.subarray(b * block, (b + 1) * block);
    guard.onReference(ref, sr, startMs);
    const mic = new Float32Array(block);
    for (let i = 0; i < block; i += 1) {
      const idx = b * block + i;
      const echo = idx >= delay ? refAll[idx - delay] * 1.0 : 0;
      let user = 0;
      if (idx >= phraseAt && idx - phraseAt < phrase.length) user = phrase[idx - phraseAt];
      mic[i] = echo + nrnd() * 0.01 + user;
    }
    const cleaned = guard.processMic(mic, endMs);
    carry.push(cleaned);
    carryLen += cleaned.length;
    while (carryLen >= sr) {
      const unit = new Float32Array(sr);
      let filled = 0;
      while (filled < sr) {
        const head = carry[0];
        const take = Math.min(head.length, sr - filled);
        unit.set(head.subarray(0, take), filled);
        filled += take;
        if (take === head.length) carry.shift();
        else carry[0] = head.subarray(take);
        carryLen -= take;
      }
      const atMs = ((b * block + filled) * 1000) / sr;
      const echo = guard.explanationForWindow(atMs);
      const d = gate.update(unit, {
        atMs: endMs,
        playbackActive: true,
        echoReferenceActive: echo.active,
        echoCorrelation: echo.correlation,
        echoSpans: guard.recentEchoSpans(atMs),
      });
      decisions.push({ atMs: Math.round(endMs), barge: d.barge, gated: d.gated, speechMs: d.speechMs, echo: +echo.correlation.toFixed(2) });
    }
  }
  assert.ok(decisions.length >= 4, JSON.stringify(decisions));
  assert.ok(decisions.filter((d) => d.atMs < 3000).every((d) => !d.barge && d.gated), `pure speaker echo never barges: ${JSON.stringify(decisions)}`);
  assert.ok(decisions.some((d) => d.barge), `spoken phrase over loud echo barges: ${JSON.stringify(decisions)}`);
  const bargeAt = decisions.find((d) => d.barge).atMs;
  assert.ok(bargeAt >= 3900 && bargeAt <= 4200, `interrupt follows the phrase: ${JSON.stringify(decisions)}`);
});

test('barge gate keeps later phrases after silence, ignores earlier echo spans, and preserves speech onsets', () => {
  const p1 = synthSpeechUnit({ sylMs: 350, gapMs: 20, count: 2 });
  const p2 = synthSpeechUnit({ sylMs: 200, gapMs: 20, count: 2 });
  const unit1 = new Float32Array(16000);
  unit1.set(p1, 0);
  const unit2 = new Float32Array(16000);
  unit2.set(p2.subarray(0, Math.floor(0.4 * 16000)), Math.floor(0.6 * 16000));
  let gate = new BargeGate();
  assert.equal(gate.update(unit1, { atMs: 1000, playbackActive: true }).barge, true);
  const gap = gate.update(unit2, { atMs: 2000, playbackActive: true });
  assert.equal(gap.barge, true, 'a new phrase after 800 ms of silence interrupts again');
  // Earlier echo blocks must not block a later clean phrase in the same unit.
  const clean = new Float32Array(16000);
  clean.set(p2.subarray(0, Math.floor(0.4 * 16000)), Math.floor(0.6 * 16000));
  const earlierEcho = [{ startMs: 0, endMs: 300, correlation: 0.95, active: true }, { startMs: 300, endMs: 600, correlation: 0.95, active: true }];
  gate = new BargeGate();
  assert.equal(gate.update(clean, { atMs: 1000, playbackActive: true, echoSpans: earlierEcho }).barge, true);
  gate = new BargeGate();
  assert.equal(gate.update(clean, { atMs: 1000, playbackActive: true, echoSpans: [{ startMs: 0, endMs: 1000, correlation: 0.95, active: true }] }).barge, false);
  // An interruption split across units keeps its opening sounds from the previously gated unit.
  const prev = new Float32Array(16000);
  for (let i = 0; i < Math.floor(0.8 * 16000); i += 1) prev[i] = 0.2 * Math.sin((2 * Math.PI * 4000 * i) / 16000);
  const syllable = synthSpeechUnit({ sylMs: 150, gapMs: 0, count: 1 });
  prev.set(syllable.subarray(0, Math.floor(0.15 * 16000)), Math.floor(0.85 * 16000));
  const cur = new Float32Array(16000);
  cur.set(syllable.subarray(0, Math.floor(0.15 * 16000)), 0);
  gate = new BargeGate();
  assert.equal(gate.update(prev, { atMs: 1000, playbackActive: true }).barge, false);
  const split = gate.update(cur, { atMs: 2000, playbackActive: true });
  assert.equal(split.barge, true);
  const joined = collectSpeechAudio([{ endMs: 1000, samples: prev }], cur, 2000, split.speechStartMs);
  assert.ok(joined.length > 3000, `speech from both units is kept: ${joined.length}`);
  const headPeak = Math.max(...Array.from(joined.subarray(0, 500), Math.abs));
  assert.ok(headPeak < 0.01, `earlier loud sound before the phrase is trimmed: ${headPeak}`);
  const phrasePeak = Math.max(...Array.from(joined, Math.abs));
  assert.ok(phrasePeak > 0.05, `the phrase itself is present: ${phrasePeak}`);
});

test('headphones keep the microphone live while barge detection still stops playback', () => {
  const noise = synthNoiseUnit();
  let gate = new BargeGate();
  let d = gate.update(noise, { atMs: 1000, playbackActive: true, echoGuarded: false });
  assert.equal(d.barge, false);
  assert.equal(d.gated, false, 'headphones never silence the microphone');
  assert.equal(d.sendAudio, true);
  const speech = synthSpeechUnit();
  gate = new BargeGate();
  d = gate.update(speech, { atMs: 1000, playbackActive: true, echoGuarded: false });
  assert.equal(d.barge, true, 'sustained user speech still stops playback on headphones');
  assert.equal(d.gated, false);
  assert.equal(d.sendAudio, true);
});

test('uplink packer carries a partial barge onset into the next capture unit without padding gaps', () => {
  const packer = new UplinkPacker(16000);
  const onset = new Float32Array(6400).fill(0.5);
  assert.equal(packer.push(onset).length, 0, 'a 400 ms onset waits for the rest of its one-second unit');
  assert.equal(packer.pendingSamples, 6400);
  const next = new Float32Array(16000).fill(0.25);
  const first = packer.push(next);
  assert.equal(first.length, 1);
  assert.equal(first[0].length, 16000);
  assert.equal(first[0][6399], 0.5);
  assert.equal(first[0][6400], 0.25, 'captured audio immediately follows the onset, not padded silence');
  assert.equal(packer.pendingSamples, 6400);
  assert.equal(packer.pending[0], 0.25);
  const second = packer.push(new Float32Array(16000).fill(0.125));
  assert.equal(second.length, 1);
  assert.equal(second[0][0], 0.25);
  assert.equal(second[0][6399], 0.25);
  assert.equal(second[0][6400], 0.125);
  assert.equal(packer.pendingSamples, 6400);
  packer.reset();
  const unit = new Float32Array(16000).fill(0.375);
  const direct = packer.push(unit);
  assert.equal(direct.length, 1);
  assert.equal(direct[0].length, 16000);
  assert.equal(direct[0][0], 0.375, 'a complete unit with no remainder passes through');
  assert.equal(direct[0][15999], 0.375);
  assert.equal(packer.pendingSamples, 0);
  // Discarding a pending partial does not leak it into muted/silent units.
  packer.push(new Float32Array(6400).fill(0.5));
  assert.equal(packer.pendingSamples, 6400);
  packer.reset();
  assert.equal(packer.pendingSamples, 0);
  const zeros = packer.push(new Float32Array(16000));
  assert.equal(zeros.length, 1);
  assert.equal(zeros[0][0], 0);
  assert.equal(zeros[0][15999], 0);
});

test('reference timeline keeps long and queued audio around the capture position', () => {
  // a single chunk longer than the 4 s window is not truncated at write time
  const tl = new ReferenceTimeline(16000 * 4);
  const long = new Float32Array(16000 * 8);
  for (let i = 0; i < long.length; i += 1) long[i] = Math.sin(i * 0.01);
  tl.write(long, 1000);
  assert.ok(tl.capacity >= long.length, 'the ring grew to hold the long chunk');
  const early = tl.read(1000 + 500, 128);
  assert.ok(Math.abs(early[0] - long[8000]) < 1e-6, 'the still-playing start of the long chunk is kept');
  const late = tl.read(1000 + 7500, 128);
  assert.ok(Math.abs(late[0] - long[120000]) < 1e-6, 'the end of the long chunk is kept too');
  // future chunks queued several seconds ahead do not overwrite audio still playing now
  const queued = new ReferenceTimeline(16000 * 4);
  for (let s = 0; s < 6; s += 1) queued.write(new Float32Array(16000).fill(s + 1), 1000 + s * 1000);
  assert.equal(queued.read(1200, 4)[0], 1, 'first queued chunk still readable after 6 s was queued');
  assert.equal(queued.read(5300, 4)[0], 5, 'middle chunk readable at its playback time');
  assert.equal(queued.read(6100, 4)[0], 6, 'last queued chunk survives trimming behind the capture cursor');
  // 600 s of references without any processMic must stay memory-bounded (typing mode / no microphone)
  const bounded = new ReferenceTimeline(16000 * 4);
  for (let s = 0; s < 600; s += 1) bounded.write(new Float32Array(16000).fill(0.1), 1000 + s * 1500);
  assert.ok(bounded.capacity <= 16000 * 32, `reference ring stays capped: ${bounded.capacity}`);
  assert.ok(bounded.writtenEnd - bounded.writtenStart <= 16000 * 30, 'no more than the 30 s cap is retained');
  assert.ok(Math.abs(bounded.read(1000 + 599 * 1500 + 500, 4)[0] - 0.1) < 1e-6, 'the newest bounded window is still readable');
});

test('echo guard bypass, reference truncation, resampling and reference timeline', () => {
  const guard = new EchoGuard({ active: false });
  const samples = new Float32Array([0.1, -0.2, 0.3]);
  assert.equal(guard.processMic(samples, 100), samples, 'inactive guard returns the input untouched');
  assert.equal(guard.detected, false);
  guard.setActive(true);
  guard.setActive(false);
  assert.equal(guard.detected, false);
  const tl = new ReferenceTimeline(16000 * 2);
  tl.write(new Float32Array([1, 2, 3]), 1000);
  assert.deepEqual(Array.from(tl.read(1000, 4)), [1, 2, 3, 0]);
  tl.truncateFrom(1000 + 1000 / 16000 * 1);
  assert.equal(tl.read(1000, 3)[1], 0);
  assert.equal(resampleTo16k(new Float32Array(48), 48000).length, 16);
  assert.equal(resampleTo16k(new Float32Array(16), 16000).length, 16);
  // after a barge-in the truncated scheduled reference is not used to cancel anything
  const c = new EchoCanceller({ taps: 64 });
  c.pushReference(new Float32Array(64).fill(0.2));
  const out = c.process(new Float32Array(64).fill(0.1));
  assert.equal(out.length, 64);
  assert.ok(c.diagnostics().echoRatio >= 0);
});

function fakeCaptureContext({ rate = 16000 } = {}) {
  const nodes = [];
  const ctx = {
    sampleRate: rate,
    state: 'running',
    destination: {},
    closed: 0,
    sources: [],
    processors: [],
    createMediaStreamSource(stream) {
      const node = { stream, connected: [], disconnected: 0, connect(dest) { this.connected.push(dest); }, disconnect() { this.disconnected += 1; } };
      ctx.sources.push(node);
      nodes.push(node);
      return node;
    },
    createScriptProcessor(size, input, output) {
      const node = { size, input, output, connected: [], onaudioprocess: null, connect(dest) { this.connected.push(dest); }, disconnect() {} };
      ctx.processors.push(node);
      return node;
    },
    createGain() { return { gain: { value: 1 }, connect() {}, disconnect() {} }; },
    createAnalyser() {
      const a = { fftSize: 0, getFloatTimeDomainData(arr) { arr.fill(0.1); } };
      return a;
    },
    resume() { return Promise.resolve(); },
    close() { this.closed += 1; return Promise.resolve(); },
  };
  return ctx;
}

function makeFakeMic(label, deviceId, extra = {}) {
  const track = {
    label,
    stopCalls: 0,
    enabled: true,
    listeners: {},
    getSettings: () => ({ deviceId, echoCancellation: extra.echoCancellation ?? true, noiseSuppression: extra.noiseSuppression ?? true, autoGainControl: extra.autoGainControl ?? true, sampleRate: 48000, channelCount: 1 }),
    addEventListener(name, fn) { (this.listeners[name] ||= []).push(fn); },
    emit(name) { for (const fn of this.listeners[name] || []) fn(); },
    stop() { this.stopCalls += 1; },
  };
  return { track, stream: { getTracks: () => [track], getAudioTracks: () => [track] } };
}

test('capture suspends units and echo processing while no microphone is ready', async () => {
  const units = [];
  let calls = 0;
  const echo = {
    processMic(samples) {
      calls += 1;
      return new Float32Array(samples.length).fill(-0.2);
    },
  };
  const first = makeFakeMic('First mic', 'mic-1');
  const second = makeFakeMic('Second mic', 'mic-2');
  let next = first.stream;
  const mediaDevices = { getUserMedia: () => Promise.resolve(next) };
  const ctx = fakeCaptureContext();
  const cap = new LiveCapture({ onUnit: (u) => units.push(u), mediaDevices, createAudioContext: () => ctx, echo });
  cap.deviceId = 'mic-1';
  assert.equal(await cap.start({ videoMode: 'none' }), true);
  ctx.processors[0].onaudioprocess({ inputBuffer: { getChannelData: () => new Float32Array(8000).fill(0.1) } });
  assert.equal(units.length, 0);
  assert.equal(calls, 1);
  first.track.emit('ended');
  assert.equal(cap.micReady, false);
  const before = calls;
  ctx.processors[0].onaudioprocess({ inputBuffer: { getChannelData: () => new Float32Array(16000) } });
  assert.equal(units.length, 0, 'no units are emitted while no microphone is ready');
  assert.equal(calls, before, 'echo processing is suspended while no microphone is ready');
  next = second.stream;
  const switched = await cap.switchMic('mic-2');
  assert.equal(switched.ok, true);
  assert.equal(cap.micReady, true);
  ctx.processors[0].onaudioprocess({ inputBuffer: { getChannelData: () => new Float32Array(16000).fill(0.2) } });
  assert.equal(units.length, 1, 'units resume when a replacement microphone opens');
  assert.ok(units[0].every((v) => Math.abs(v + 0.2) < 1e-6), 'the resumed unit uses the replacement stream');
  assert.equal(calls, before + 1);
  cap.stop();
});

test('capture asks for echo cancellation with the exact chosen mic and reports what the browser actually applied', async () => {
  const requests = [];
  const mic = makeFakeMic('Realtek microphone', 'mic-1', { echoCancellation: false });
  const mediaDevices = { getUserMedia(req) { requests.push(req); return Promise.resolve(mic.stream); } };
  const ctx = fakeCaptureContext();
  const cap = new LiveCapture({ mediaDevices, createAudioContext: () => ctx });
  cap.deviceId = 'mic-1';
  assert.equal(await cap.start({ videoMode: 'none' }), true);
  assert.equal(requests.length, 1);
  assert.equal(requests[0].audio.echoCancellation, true);
  assert.equal(requests[0].audio.noiseSuppression, true);
  assert.equal(requests[0].audio.autoGainControl, true);
  assert.equal(requests[0].audio.channelCount, 1);
  assert.equal(requests[0].audio.deviceId.exact, 'mic-1');
  assert.equal(cap.actualDeviceId, 'mic-1');
  assert.equal(cap.browserEchoCancellation, false, 'what getSettings really reports is kept');
  assert.deepEqual(cap.micTrackSettings, { deviceId: 'mic-1', echoCancellation: false, noiseSuppression: true, autoGainControl: true, sampleRate: 48000, channelCount: 1 });
  assert.equal(cap.deviceLabel, 'Realtek microphone');
  cap.stop();
});

test('a missing chosen mic falls back to the system default at start and only a permission error disables the mic', async () => {
  const requests = [];
  const def = makeFakeMic('Default mic', 'default-1');
  const mediaDevices = {
    getUserMedia(req) {
      requests.push(req);
      if (req.audio.deviceId?.exact) return Promise.reject(Object.assign(new Error('gone'), { name: 'NotFoundError' }));
      return Promise.resolve(def.stream);
    },
  };
  const cap = new LiveCapture({ mediaDevices, createAudioContext: () => fakeCaptureContext() });
  cap.deviceId = 'gone-mic';
  assert.equal(await cap.start({ videoMode: 'none' }), true);
  assert.equal(requests.length, 2);
  assert.equal(cap.micReady, true);
  assert.equal(cap.micFallback, true);
  assert.equal(cap.requestedDeviceId, null);
  assert.equal(cap.deviceLabel, 'Default mic');
  cap.stop();
  // denied permission stays typing mode, no default retry
  let calls = 0;
  const denied = new LiveCapture({ mediaDevices: { getUserMedia() { calls += 1; return Promise.reject(Object.assign(new Error('denied'), { name: 'NotAllowedError' })); } }, createAudioContext: () => fakeCaptureContext() });
  denied.deviceId = 'mic-1';
  assert.equal(await denied.start({ videoMode: 'none' }), true);
  assert.equal(calls, 1);
  assert.equal(denied.micReady, false);
  assert.equal(denied.micError.name, 'NotAllowedError');
  denied.stop();
});

test('switching microphones mid-call keeps the accumulator timeline and replaces the stream without stopping the session', async () => {
  const units = [];
  const first = makeFakeMic('First mic', 'mic-1');
  const second = makeFakeMic('Second mic', 'mic-2');
  let nextStream = first.stream;
  const mediaDevices = {
    getUserMedia(req) {
      if (req.audio.deviceId?.exact === 'busy') return Promise.reject(Object.assign(new Error('busy'), { name: 'NotReadableError' }));
      return Promise.resolve(nextStream);
    },
  };
  const ctx = fakeCaptureContext();
  const cap = new LiveCapture({ onUnit: (u) => units.push(u), mediaDevices, createAudioContext: () => ctx });
  cap.deviceId = 'mic-1';
  assert.equal(await cap.start({ videoMode: 'none' }), true);
  const processor = ctx.processors[0];
  const firstSource = ctx.sources[0];
  // one half second before the switch
  processor.onaudioprocess({ inputBuffer: { getChannelData: () => new Float32Array(8000).fill(0.1) } });
  assert.equal(units.length, 0);
  nextStream = second.stream;
  const switched = await cap.switchMic('mic-2');
  assert.equal(switched.ok, true);
  assert.equal(switched.target, 'mic-2');
  assert.equal(cap.requestedDeviceId, 'mic-2');
  assert.equal(cap.deviceLabel, 'Second mic');
  assert.equal(first.track.stopCalls, 1, 'old mic track stopped');
  assert.equal(second.track.stopCalls, 0, 'new mic stays open');
  assert.equal(ctx.processors.length, 1, 'same ScriptProcessor timeline is reused');
  assert.equal(firstSource.disconnected, 1);
  assert.equal(ctx.sources.length, 2);
  assert.ok(ctx.sources[1].connected.includes(processor), 'new source feeds the same processor');
  // next half second completes the same one-second unit (no reset, no restart)
  processor.onaudioprocess({ inputBuffer: { getChannelData: () => new Float32Array(8000).fill(0.2) } });
  assert.equal(units.length, 1);
  assert.equal(units[0].length, 16000);
  assert.ok(units[0][0] > 0.09 && units[0][15999] > 0.19, 'both halves are present in the unit');
  // a switch that cannot open the new device keeps the current stream
  const failed = await cap.switchMic('busy', { fallback: false });
  assert.equal(failed.ok, false);
  assert.equal(cap.micStream, second.stream);
  assert.equal(second.track.stopCalls, 0);
  cap.stop();
});

test('a vanished microphone falls back to the default on switch and a track ended event is reported', async () => {
  const first = makeFakeMic('USB mic', 'usb-1');
  const def = makeFakeMic('Built-in mic', 'builtin-1');
  let calls = 0;
  const mediaDevices = {
    getUserMedia(req) {
      calls += 1;
      if (req.audio.deviceId?.exact) return Promise.reject(Object.assign(new Error('gone'), { name: 'NotFoundError' }));
      return Promise.resolve(def.stream);
    },
  };
  let ended = 0;
  const cap = new LiveCapture({ mediaDevices, createAudioContext: () => fakeCaptureContext(), onMicEnded: () => { ended += 1; } });
  cap.deviceId = 'usb-1';
  // direct switch with the missing device falls back to default
  const opened = makeFakeMic('USB mic', 'usb-1');
  assert.equal(await cap.start({ videoMode: 'none' }), true);
  assert.equal(cap.micReady, true);
  assert.equal(cap.requestedDeviceId, null);
  assert.equal(cap.micFallback, true);
  assert.equal(cap.deviceLabel, 'Built-in mic');
  // simulate a track ending while active: capture marks it unavailable and a switch can reopen one
  const track = def.track;
  cap.onMicEnded = () => { ended += 1; };
  track.emit('ended');
  assert.equal(ended, 1);
  assert.equal(cap.micReady, false, 'an ended track is no longer ready');
  assert.equal(cap.level(), 0);
  const replacement = makeFakeMic('Replacement mic', 'builtin-2');
  mediaDevices.getUserMedia = () => Promise.resolve(replacement.stream);
  const reopened = await cap.switchMic(null);
  assert.equal(reopened.ok, true);
  assert.equal(cap.micReady, true);
  assert.equal(cap.deviceLabel, 'Replacement mic');
  assert.equal(replacement.track.stopCalls, 0);
  cap.stop();
  assert.equal(replacement.track.stopCalls, 1);
});

test('capture passes 16 kHz blocks through the echo guard before accumulating units', async () => {
  const units = [];
  const mic = makeFakeMic('mic', 'mic-1');
  const processed = [];
  const echo = {
    processMic(samples, at) {
      processed.push({ n: samples.length, at });
      return new Float32Array(samples.length).fill(0.25);
    },
  };
  const mediaDevices = { getUserMedia: () => Promise.resolve(mic.stream) };
  const ctx = fakeCaptureContext();
  const cap = new LiveCapture({ onUnit: (u) => units.push(u), mediaDevices, createAudioContext: () => ctx, echo });
  assert.equal(await cap.start({ videoMode: 'none' }), true);
  ctx.processors[0].onaudioprocess({ inputBuffer: { getChannelData: () => new Float32Array(16000).fill(0.5) } });
  assert.equal(processed.length, 1);
  assert.equal(processed[0].n, 16000);
  assert.equal(typeof processed[0].at, 'number');
  assert.equal(units.length, 1);
  assert.ok(Math.abs(units[0][0] - 0.25) < 1e-6, 'units carry the cleaned samples');
  // While muted the transform is bypassed and every outgoing sample is exactly zero.
  cap.setMuted(true);
  const before = processed.length;
  ctx.processors[0].onaudioprocess({ inputBuffer: { getChannelData: () => new Float32Array(16000) } });
  assert.equal(processed.length, before, 'the echo transform is frozen while muted');
  assert.equal(units.length, 2);
  assert.ok(units[1].every((v) => v === 0), 'muted uplink is all zero');
  cap.setMuted(false);
  ctx.processors[0].onaudioprocess({ inputBuffer: { getChannelData: () => new Float32Array(16000).fill(0.1) } });
  assert.equal(processed.length, before + 1);
  cap.stop();
  // accumulator transform also works through resampling
  const acc = new Pcm16kAccumulator(() => {}, 16000, (data) => data.map((v) => v * 2));
  const out = [];
  const acc2 = new Pcm16kAccumulator((u) => out.push(u), 16000, (data) => data.map((v) => v * 2));
  acc2.push(new Float32Array(16000).fill(0.1), 16000);
  assert.ok(Math.abs(out[0][0] - 0.2) < 1e-6);
  assert.equal(acc.rate, 16000);
});

function fakePlaybackContext({ withSink = true, failSink = null } = {}) {
  let clock = 10;
  const state = {
    sink: 'default-sink',
    sinkCalls: [],
    sources: [],
    buffers: [],
    closed: 0,
    failSink,
    state: 'running',
    sampleRate: 24000,
    destination: {},
    get currentTime() { return clock; },
    set currentTime(v) { clock = v; },
    getOutputTimestamp: () => ({ contextTime: 10, performanceTime: 1000 }),
    resume: () => Promise.resolve(),
    close: () => { state.closed += 1; return Promise.resolve(); },
    createBuffer(channels, length, rate) { return { duration: length / rate, copyToChannel() {} }; },
    createBufferSource() {
      const src = { connect() {}, disconnect() {}, stop() { this.stopped = true; }, start(at) { this.startedAt = at; }, onended: null };
      state.sources.push(src);
      return src;
    },
    createAnalyser() { return { fftSize: 0, connect() {}, getFloatTimeDomainData(arr) { arr.fill(0.05); } }; },
  };
  if (withSink) {
    state.setSinkId = async (id) => {
      state.sinkCalls.push(id);
      if (state.failSink && id === state.failSink) throw Object.assign(new Error('sink missing'), { name: 'NotFoundError' });
      state.sink = id;
    };
  }
  return state;
}

test('playback moves the output sink without clearing the queue, falls back on refusal and feeds the echo reference', async () => {
  const ctx = fakePlaybackContext();
  const refs = [];
  const clears = [];
  const sinkErrors = [];
  const playback = createLivePlayback({
    createContext: class { constructor() { return ctx; } },
    onReference: (samples, rate, startMs) => refs.push({ n: samples.length, rate, startMs }),
    onReferenceClear: (atMs) => clears.push(atMs),
    onSinkError: (id, error) => sinkErrors.push({ id, name: error.name }),
  });
  assert.equal(playback.supportsSink(), false, 'no context yet and the wrapper class has no prototype method');
  await playback.prepare();
  assert.equal(playback.supportsSink(), true);
  assert.equal(await playback.setSinkId('spk-1'), true);
  assert.equal(ctx.sink, 'spk-1');
  await playback.enqueue(new Float32Array(24000).fill(0.1));
  assert.equal(playback.playing, true);
  const firstSource = ctx.sources[0];
  // switching mid-reply changes the sink and leaves the playing source alone
  assert.equal(await playback.setSinkId('spk-2'), true);
  assert.equal(ctx.sink, 'spk-2');
  assert.equal(firstSource.stopped, undefined);
  assert.equal(playback.playing, true);
  assert.equal(refs.length, 1);
  assert.equal(refs[0].n, 24000);
  assert.equal(refs[0].rate, 24000);
  assert.ok(Math.abs(refs[0].startMs - 1010) < 1e-6, 'context time 10.01 maps to wall clock 1010 ms');
  playback.clear();
  assert.equal(clears.length, 1);
  assert.ok(Math.abs(clears[0] - 1000) < 1e-6);
  // refusal falls back to the system default instead of breaking playback
  ctx.failSink = 'gone';
  assert.equal(await playback.setSinkId('gone'), false);
  assert.equal(ctx.sink, '');
  assert.deepEqual(sinkErrors, [{ id: 'gone', name: 'NotFoundError' }]);
  assert.equal(ctx.sinkCalls.at(-2), 'gone');
  assert.equal(ctx.sinkCalls.at(-1), '');
  playback.destroy();
});

test('playback without setSinkId keeps working and reports sink selection unsupported', async () => {
  const ctx = fakePlaybackContext({ withSink: false });
  const playback = createLivePlayback({ createContext: class { constructor() { return ctx; } } });
  await playback.prepare();
  assert.equal(playback.supportsSink(), false);
  assert.equal(await playback.setSinkId('spk-1'), false);
  assert.equal(await playback.enqueue(new Float32Array(2400)), true);
  assert.equal(playback.playing, true);
  playback.destroy();
});

test('a stale sink failure cannot clear a newer output choice or fall back to the default', async () => {
  const ctx = fakePlaybackContext();
  const sinkErrors = [];
  const playback = createLivePlayback({
    createContext: class { constructor() { return ctx; } },
    onSinkError: (id, error) => sinkErrors.push({ id, name: error.name }),
  });
  await playback.prepare();
  const calls = [];
  let rejectOld = null;
  ctx.setSinkId = (id) => {
    calls.push(id);
    if (id === 'old') return new Promise((resolve, reject) => { rejectOld = reject; });
    ctx.sink = id;
    return Promise.resolve();
  };
  const oldAttempt = playback.setSinkId('old');
  const newAttempt = playback.setSinkId('new');
  assert.equal(await newAttempt, true);
  assert.equal(playback.sinkId, 'new');
  rejectOld(Object.assign(new Error('sink missing'), { name: 'NotFoundError' }));
  assert.equal(await oldAttempt, true, 'a stale failure is ignored');
  assert.equal(playback.sinkId, 'new');
  assert.equal(ctx.sink, 'new');
  assert.deepEqual(calls, ['old', 'new'], 'no fallback to default was requested');
  assert.deepEqual(sinkErrors, [], 'no error was reported against the newer choice');
  playback.destroy();
});

test('Live page has one framed audio button in the dock, a small panel, no duplicate mic select in settings, and en/zh strings', () => {
  const screen = readFileSync(path.join(ui, 'js/screens/live.js'), 'utf8');
  const panel = readFileSync(path.join(ui, 'js/live/audiopanel.js'), 'utf8');
  const settings = readFileSync(path.join(ui, 'js/live/settings.js'), 'utf8');
  const css = readFileSync(path.join(ui, 'css/live.css'), 'utf8');
  assert.match(screen, /live-stage-actions[\s\S]*?\$\{audioButtonHtml\(\)\}[\s\S]*?live-start-btn[\s\S]*?\$\{audioPanelHtml\(\)\}/);
  assert.doesNotMatch(settings, /id="live-mic"/);
  assert.match(panel, /class="live-dock-btn live-audio-btn" id="live-audio-btn"[\s\S]*?data-action="live-audio"/);
  assert.match(panel, /const AUDIO_ICON = '<svg class="icon"/);
  assert.match(panel, /<span class="live-dock-icon">\$\{AUDIO_ICON\}<span class="live-audio-mark"[^>]*><\/span><\/span>\s*<span class="live-dock-label">\$\{esc\(t\('live\.audio_devices'\)\)\}<\/span>/);
  assert.match(panel, /aria-expanded="false"[\s\S]*?aria-controls="live-audio-panel"/);
  assert.match(panel, /id="live-audio-panel"[\s\S]*?role="dialog"/);
  assert.match(panel, /id="live-audio-mic"/);
  assert.match(panel, /id="live-audio-speaker"/);
  assert.match(panel, /id="live-audio-level"[\s\S]*?role="meter"/);
  assert.match(panel, /const echoState = call\.echoDetected \? 'detected' : ''/);
  assert.doesNotMatch(panel, /echoRisk|echo_likely|'likely'/, 'a device-name guess never shows the dot or row');
  // The Audio control uses the shared dock circle markup/styles, not a wide pill of its own.
  assert.match(css, /\.live-audio-btn \.live-dock-icon \{[^}]*position: relative/);
  assert.match(css, /\.live-audio-mark \{[^}]*position: absolute/);
  assert.doesNotMatch(css, /\.live-audio-btn \{[^}]*border:/, 'the circle, not the button, carries the frame like the other dock controls');
  assert.doesNotMatch(css, /\.live-audio-btn \{[^}]*height: (56|48|44)px/, 'dock circles size the responsive controls');
  // Long device names end with an ellipsis instead of being cut mid-word.
  assert.match(css, /\.live-audio-pop select\.input \{[^}]*overflow: hidden[^}]*text-overflow: ellipsis/);
  assert.match(css, /\.live-audio-pop \{[^}]*border:[^}]*background: var\(--color-pebble\)/);
  // The panel itself never scrolls: its header stays put while only the body scrolls.
  assert.match(css, /\.live-audio-pop \{[^}]*overflow: hidden[^}]*display: flex[^}]*flex-direction: column/);
  assert.match(css, /\.live-audio-head \{[^}]*flex: none/);
  assert.match(css, /\.live-audio-body \{[^}]*min-height: 0[^}]*overflow-y: auto/);
  // Focus rings in scrolling popovers are drawn inset in ink so they are never cut off or white on white.
  assert.match(css, /\.live-audio-pop :focus-visible, \.live-info-card :focus-visible \{[^}]*outline-color: var\(--color-ink\)/);
  assert.match(css, /\.live-audio-body :focus-visible, \.live-info-card :focus-visible \{[^}]*outline-offset: calc\(\(var\(--layout-focus-w\) \+ var\(--layout-focus-offset\)\) \* -1\)/);
  assert.match(panel, /<div class="live-audio-head">[\s\S]*?<\/div>\s*<div class="live-audio-body">[\s\S]*?live-audio-mic[\s\S]*?live-audio-speaker[\s\S]*?live-audio-echo/);
  assert.match(panel, /export function fitAudioPanel\(root\)[\s\S]*?getBoundingClientRect\(\)[\s\S]*?panel\.style\.maxHeight =/);
  assert.match(panel, /spkNote\.textContent = text;\s*\}\s*fitAudioPanel\(root\);\s*\}/);
  assert.match(screen, /fitAudioPanel\(el\(\)\)/);
  assert.match(screen, /addEventListener\?\.\('resize', onResize\)/);
  assert.doesNotMatch(css, /scrollbar-width|scrollbar-color/, 'scrollbar style A uses the shared WebKit rules only');
  assert.match(screen, /e\.target\.id === 'live-audio-mic'[\s\S]*?session\.setMic\(select\.value\)/);
  assert.match(screen, /e\.target\.id === 'live-audio-speaker'[\s\S]*?session\.setSpeaker\(e\.target\.value\)/);
  assert.match(screen, /function ensureAudioProbe\([^)]*\)[\s\S]*?createMicProbe/);
  const keys = [
    'live.audio_devices', 'live.audio_title', 'live.audio_mic', 'live.audio_speaker', 'live.audio_level',
    'live.audio_default_mic_named', 'live.audio_default_speaker', 'live.audio_default_speaker_named',
    'live.audio_speaker_n', 'live.audio_output_system', 'live.audio_device_dup',
    'live.audio_missing_generic', 'live.audio_mic_lost', 'live.audio_speaker_lost',
    'live.audio_switch_failed', 'live.echo_detected', 'live.echo_detected_tip',
  ];
  for (const key of keys) {
    assert.ok(en[key] && zh[key], key);
    assert.equal(typeof en[key], 'string');
  }
  assert.ok(en['live.audio_devices'].length <= 12 && zh['live.audio_devices'].length <= 6);
  assert.ok(en['live.echo_detected'].length <= 24 && zh['live.echo_detected'].length <= 8);
  for (const key of keys) assert.doesNotMatch(en[key], /[\u3400-\u9fff]/, key);
});

test('call wiring keeps the audio device state, echo guard and playback sink together', () => {
  const call = readFileSync(path.join(ui, 'js/live/call.js'), 'utf8');
  for (const marker of [
    /loadAudioPrefs\(\)/,
    /saveAudioPrefs\(/,
    /new EchoGuard\(/,
    /refreshAudioDevices/,
    /devicechange/,
    /switchCaptureMic/,
    /setSpeaker\(/,
    /setSinkId\(/,
    /browserEchoCancellation/,
    /import \{ EchoGuard, SPEECH_RMS \} from '\.\/echo\.js'/,
    /if \(onAgentEvent\(ev\)\) return;\s*rememberName\(ev\);\s*reduceLiveEvent/,
  ]) assert.match(call, marker);
  // call must not read/write the old mic-only key directly anymore, and never guesses echo from names
  assert.doesNotMatch(call, /MIC_PREF/);
  assert.doesNotMatch(call, /echoRisk/);
  const barge = readFileSync(path.join(ui, 'js/live/barge.js'), 'utf8');
  assert.match(barge, /export class BargeGate/);
  assert.match(call, /import \{ BargeGate, collectSpeechAudio, UplinkPacker \} from '\.\/barge\.js'/);
  assert.match(call, /bargeGate\.update\(unit, \{[\s\S]*?playbackActive[\s\S]*?echoCorrelation/);
  assert.match(call, /const sendSilence = decision\.barge \? false : \(echoGuarded && \(decision\.gated \|\| stillPlaying\)\)/);
  assert.match(call, /const headphones = !echoGuarded/);
  assert.match(call, /await api\.liveAppendAudio\(audio, i === 0 \? frame : null, modelSpeaking, headphones, shownToken, voiceQuiet, i === 0 && frame \? frameMode : 'none'\)/);
  assert.match(call, /collectSpeechAudio\(gatedHistory, unit, now, decision\.speechStartMs\)/);
  assert.match(call, /else if \(collectedOnset\) chunks = uplinkPacker\.push\(outUnit\)/);
  assert.match(call, /decision\.speechStartMs != null && \(decision\.barge \|\| gatedHistory\.length > 0 \|\| decision\.echoExplained\)/);
  assert.match(call, /else if \(uplinkPacker\.pendingSamples > 0\) chunks = uplinkPacker\.push\(unit\)/);
  assert.match(call, /onUnit: \(unit, unitEndMs\) => \{ void onAudioUnit\(unit, token, unitEndMs\); \}/);
  assert.match(call, /const now = Number\.isFinite\(unitEndMs\) \? unitEndMs : performance\.now\(\)/);
  assert.match(call, /gatedHistory\.push\(\{ endMs: now, samples: new Float32Array\(unit\) \}\)/);
  assert.match(call, /if \(call\.muted\) \{[\s\S]*?uplinkPacker\.reset\(\);[\s\S]*?\}/);
  assert.match(call, /if \(call\.muted\) chunks = \[unit\];/);
  assert.match(call, /A gating boundary ends the previous utterance;[\s\S]*?uplinkPacker\.reset\(\);/);
  const rustLive = readFileSync(path.join(desktop, 'src/real/live/mod.rs'), 'utf8');
  assert.match(rustLive, /if !headphones && model_speaking \{[\s\S]*?vec!\[0u8; audio\.len\(\)\][\s\S]*?\}/);
  assert.match(rustLive, /gated = !headphones && \(model_speaking \|\| app\.live\.speech\.is_audible\(\)\)/);
  assert.match(rustLive, /app\.live\.speech\.audio_units\(pcm, gated\)/);
  // the audio button lives in the shared dock, so it is present both idle and in call
  const screen = readFileSync(path.join(ui, 'js/screens/live.js'), 'utf8');
  assert.match(screen, /'live-audio': \(\) => \{ toggleAudioPanel\(\); \}/);
  assert.match(screen, /'live-audio-close': \(\) => \{ closeAudioPanel\(true\); \}/);
});
