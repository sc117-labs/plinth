// Chat composer dictation: pure capture helpers, the controller state machine (first-use pack preparation progress,
// cancel/retry, recording), and the real chat page inserting partial and final text without ever sending.
// No audio device, model, network or Tauri process is used.
// Run: node --test tools/test-chat-dictation.mjs
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import path from 'node:path';
import { chatPage, gate, MODEL } from './chat-harness.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const dict = await import(pathToFileURL(path.join(here, '../ui/js/screens/chat/dictation.js')).href);
const TOTAL = 75_265_126; // both language packs + Silero VAD + tinylid (about 75 MB)

test('PCM chunker emits 250 ms chunks and flushes the tail; float32 base64 round-trips little-endian', () => {
  const chunks = [];
  const c = new dict.PcmChunker((x) => chunks.push(Float32Array.from(x)), 4);
  c.push(Float32Array.from([1, 2, 3, 4, 5, 6]), 16000);
  assert.deepEqual(chunks.map((x) => [...x]), [[1, 2, 3, 4]]);
  c.push(Float32Array.from([7, 8]), 24000); // resampled and buffered
  c.flush();
  assert.equal(chunks.length >= 2, true);
  assert.equal(chunks[0].length, 4);

  const b64 = dict.float32ToBase64(Float32Array.from([0.25, -0.5, 1]));
  const raw = Buffer.from(b64, 'base64');
  assert.equal(raw.length, 12);
  assert.equal(raw.readFloatLE(0), 0.25);
  assert.equal(raw.readFloatLE(4), -0.5);
  assert.equal(raw.readFloatLE(8), 1);
  assert.equal(dict.spliceDictation('before ', ' after', 'said'), 'before said after');
});

function fakeCapture() {
  const cap = {
    started: 0,
    stopped: 0,
    active: false,
    onChunk: null,
    chunk: new Float32Array(4000).fill(0.1),
    mode: 'ok',
    async start(onChunk) {
      if (cap.mode === 'denied') throw Object.assign(new Error('denied'), { name: 'NotAllowedError' });
      cap.started += 1;
      cap.onChunk = onChunk;
      cap.active = true;
      return true;
    },
    stop() {
      if (cap.active && cap.onChunk) cap.onChunk(cap.chunk);
      cap.active = false;
      cap.onChunk = null;
      cap.stopped += 1;
    },
  };
  return cap;
}

function readyResult(id, lang = 'zh', text = undefined) {
  return { id, ready: true, lang, total_bytes: TOTAL, prep: { state: 'ready', done_bytes: TOTAL, total_bytes: TOTAL }, ...(text == null ? {} : {}) };
}

function fakeApi(overrides = {}) {
  const calls = [];
  const state = { ready: true, finalText: 'final words', startError: null, audioError: null, id: 'asr-1', lang: 'zh', prep: { state: 'downloading', done_bytes: 1_000_000, total_bytes: TOTAL }, ...overrides };
  return {
    calls,
    state,
    async asrDictationStart(lang) {
      calls.push(['start', lang]);
      if (state.startError) throw state.startError;
      if (state.ready) return readyResult(state.id, state.lang || lang);
      return { id: state.id, ready: false, lang: state.lang || lang, total_bytes: TOTAL, prep: state.prep };
    },
    async asrDictationAudio(id, data) {
      calls.push(['audio', id, data.length]);
      if (state.audioError) throw state.audioError;
      return { ok: true };
    },
    async asrDictationStop(id) {
      calls.push(['stop', id]);
      return { id, text: state.finalText };
    },
    async asrDictationCancel(id) { calls.push(['cancel', id]); return { ok: true }; },
  };
}

test('controller streams partials, flushes the last chunk on stop and returns the final second pass', async () => {
  const api = fakeApi({ finalText: '你好世界' });
  const cap = fakeCapture();
  const phases = [], partials = [], finals = [], errors = [];
  const c = new dict.DictationController({
    api, capture: cap,
    onPhase: (p) => phases.push(p), onPartial: (t) => partials.push(t),
    onFinal: (t) => finals.push(t), onError: (e) => errors.push(e),
  });
  assert.equal(await c.start({ conversation: {}, lang: 'zh' }), true);
  assert.deepEqual(phases, ['preparing', 'recording']);
  assert.equal(c.active(), true);
  assert.deepEqual(api.calls[0], ['start', 'zh']);
  cap.onChunk(new Float32Array(4000).fill(0.2));
  await new Promise((r) => setImmediate(r));
  assert.deepEqual(api.calls.filter(([k]) => k === 'audio').map(([, id, len]) => [id, len > 0]), [['asr-1', true]]);

  c.onPartialEvent({ id: 'other', text: 'wrong' });
  c.onPartialEvent({ id: 'asr-1', text: '你好' });
  assert.deepEqual(partials, ['你好']);

  await c.stop();
  assert.deepEqual(phases, ['preparing', 'recording', 'stopping', 'idle']);
  assert.deepEqual(finals, ['你好世界']);
  assert.deepEqual(errors, []);
  assert.equal(api.calls.filter(([k]) => k === 'stop').length, 1);
  assert.equal(api.calls.filter(([k]) => k === 'audio').length, 2, 'flush sent the tail chunk before stop');
  assert.equal(c.active(), false);
  c.onPartialEvent({ id: 'asr-1', text: 'late' });
  assert.deepEqual(partials, ['你好'], 'late partials after stop are ignored');
});

test('preparing shows progress, leaves preparing to record when ready, and keeps the 75 MB total', async () => {
  const api = fakeApi({ ready: false, prep: { state: 'downloading', done_bytes: 5_000_000, total_bytes: TOTAL } });
  const cap = fakeCapture();
  const phases = [], preps = [];
  const c = new dict.DictationController({ api, capture: cap, onPhase: (p) => phases.push(p), onPrep: (p) => preps.push(p) });
  assert.equal(await c.start({ conversation: {}, lang: 'zh' }), true);
  assert.equal(c.phase, 'preparing');
  assert.equal(c.prep.done_bytes, 5_000_000);
  assert.equal(c.prep.total_bytes, TOTAL);
  assert.equal(cap.started, 0, 'microphone waits until the preferred packs are ready');
  c.onPrepEvent({ id: 'other', state: 'downloading', done_bytes: 9_000_000, total_bytes: TOTAL });
  assert.equal(c.prep.done_bytes, 5_000_000, 'other sessions are ignored');
  c.onPrepEvent({ id: 'asr-1', state: 'downloading', done_bytes: 37_000_000, total_bytes: TOTAL });
  assert.equal(c.prep.done_bytes, 37_000_000);
  c.onPrepEvent({ id: 'asr-1', state: 'ready', done_bytes: TOTAL, total_bytes: TOTAL });
  await new Promise((r) => setImmediate(r));
  await new Promise((r) => setImmediate(r));
  assert.equal(c.phase, 'recording');
  assert.equal(cap.started, 1, 'microphone starts automatically when preparation finishes');
  assert.deepEqual(phases, ['preparing', 'recording']);
  assert.equal(preps.at(-1).done_bytes, TOTAL);
  await c.stop();
});

test('MicCapture flushes the buffered tail before marking capture inactive', async () => {
  const stopped = [];
  let closed = false;
  let processor = null;
  const stream = { getTracks: () => [{ stop() { stopped.push('track'); } }] };
  const ctx = {
    sampleRate: 16000,
    state: 'running',
    destination: {},
    createMediaStreamSource() { return { connect() {}, disconnect() {} }; },
    createScriptProcessor() {
      processor = { connect() {}, disconnect() {}, onaudioprocess: null };
      return processor;
    },
    createGain() { return { gain: { value: 1 }, connect() {} }; },
    resume() { return Promise.resolve(); },
    close() { closed = true; return Promise.resolve(); },
  };
  const cap = new dict.MicCapture({
    mediaDevices: { async getUserMedia() { return stream; } },
    createAudioContext: () => ctx,
  });
  const chunks = [];
  assert.equal(await cap.start((chunk) => chunks.push(Float32Array.from(chunk))), true);
  assert.ok(processor.onaudioprocess);
  processor.onaudioprocess({ inputBuffer: { getChannelData: () => Float32Array.from({ length: 4096 }, (_, i) => (i + 1) / 4096) } });
  assert.equal(chunks.length, 1);
  assert.equal(chunks[0].length, 4000);
  cap.stop();
  assert.equal(chunks.length, 2, 'the buffered tail is flushed while the callback is still enabled');
  assert.equal(chunks[1].length, 96);
  assert.equal(chunks.reduce((n, c) => n + c.length, 0), 4096);
  assert.ok(Math.abs(chunks[1][95] - 1) < 1e-6, 'tail keeps the final samples');
  assert.deepEqual(stopped, ['track']);
  assert.equal(closed, true);
});

test('a stale microphone start does not cancel the replacement session', async () => {
  const pending = [];
  const cap = {
    stopped: 0,
    start() { return new Promise((resolve) => pending.push(resolve)); },
    stop() { cap.stopped += 1; },
  };
  const ids = ['asr-old', 'asr-new'];
  const cancels = [];
  const api = {
    async asrDictationStart() { return readyResult(ids.shift(), 'zh'); },
    async asrDictationAudio() { return { ok: true }; },
    async asrDictationStop(id) { return { id, text: '' }; },
    async asrDictationCancel(id) { cancels.push(id); return { ok: true }; },
  };
  const errors = [];
  const c = new dict.DictationController({ api, capture: cap, onError: (e) => errors.push(e) });
  const oldStart = c.start({ conversation: {}, lang: 'zh' });
  await new Promise((r) => setImmediate(r));
  assert.equal(pending.length, 1);
  assert.equal(c.id, 'asr-old');
  c.cancel();
  const newStart = c.start({ conversation: {}, lang: 'zh' });
  await new Promise((r) => setImmediate(r));
  assert.equal(pending.length, 2);
  assert.equal(c.id, 'asr-new');
  pending[0](false); // old microphone start settles after the replacement began
  assert.equal(await oldStart, false);
  assert.deepEqual(cancels, ['asr-old'], 'stale completion must not cancel asr-new');
  assert.equal(c.id, 'asr-new');
  assert.equal(c.phase, 'preparing');
  pending[1](true);
  assert.equal(await newStart, true);
  assert.equal(c.phase, 'recording');
  assert.equal(c.id, 'asr-new');
  assert.deepEqual(errors, []);
  await c.stop();
  assert.deepEqual(cancels, ['asr-old']);
});

test('Web Audio setup failure stops the microphone tracks and closes the context', async () => {
  const tracks = [];
  let closed = 0;
  let created = 0;
  const stream = { getTracks: () => [{ stop() { tracks.push('stopped'); } }] };
  const ctx = {
    sampleRate: 16000,
    state: 'running',
    destination: {},
    createMediaStreamSource() { return { connect() {}, disconnect() {} }; },
    createScriptProcessor() { throw new Error('Web Audio setup failed'); },
    createGain() { return { gain: { value: 1 }, connect() {} }; },
    close() { closed += 1; return Promise.resolve(); },
  };
  const cap = new dict.MicCapture({
    mediaDevices: { async getUserMedia() { created += 1; return stream; } },
    createAudioContext: () => ctx,
  });
  const api = fakeApi({ id: 'asr-setup' });
  const errors = [], phases = [];
  const c = new dict.DictationController({ api, capture: cap, onPhase: (p) => phases.push(p), onError: (e) => errors.push(e) });
  assert.equal(await c.start({ conversation: {}, lang: 'zh' }), false);
  assert.equal(created, 1);
  assert.deepEqual(tracks, ['stopped'], 'granted stream tracks are stopped');
  assert.equal(closed, 1, 'audio context is closed');
  assert.equal(errors.length, 1);
  assert.match(errors[0].message, /Web Audio setup failed/);
  assert.deepEqual(phases, ['preparing', 'idle']);
  assert.deepEqual(api.calls.filter(([k]) => k === 'cancel'), [['cancel', 'asr-setup']]);
  assert.equal(c.active(), false);
  assert.equal(c.id, null);

  // Failing before a context exists must still release the granted stream.
  const tracks2 = [];
  const cap2 = new dict.MicCapture({
    mediaDevices: { async getUserMedia() { return { getTracks: () => [{ stop() { tracks2.push('stopped'); } }] }; } },
    createAudioContext() { throw new Error('no audio context'); },
  });
  await assert.rejects(cap2.start(() => {}), /no audio context/);
  assert.deepEqual(tracks2, ['stopped']);
});

test('cancelling while the start call is pending drops the session the backend creates', async () => {
  const g = gate();
  const calls = [];
  const api = {
    async asrDictationStart() { calls.push('start'); await g.wait; return readyResult('asr-slow', 'zh'); },
    async asrDictationAudio() {},
    async asrDictationStop() { throw new Error('must not stop'); },
    async asrDictationCancel(id) { calls.push(`cancel:${id}`); },
  };
  const cap = fakeCapture();
  const phases = [];
  const c = new dict.DictationController({ api, capture: cap, onPhase: (p) => phases.push(p) });
  const started = c.start({ conversation: {}, lang: 'zh' });
  assert.equal(c.phase, 'preparing');
  c.cancel();
  assert.equal(c.phase, 'idle');
  g.open();
  await started;
  assert.deepEqual(calls, ['start', 'cancel:asr-slow']);
  assert.equal(cap.started, 0, 'microphone was never opened after cancel');
  assert.equal(c.active(), false);
});

test('cancel during a running preparation calls the backend cancel and stays idle', async () => {
  const api = fakeApi({ ready: false, id: 'asr-prep', prep: { state: 'downloading', done_bytes: 1_000_000, total_bytes: TOTAL } });
  const cap = fakeCapture();
  const c = new dict.DictationController({ api, capture: cap });
  await c.start({ conversation: {}, lang: 'en' });
  assert.equal(c.phase, 'preparing');
  c.cancel();
  await new Promise((r) => setImmediate(r));
  assert.equal(c.phase, 'idle');
  assert.deepEqual(api.calls.filter(([k]) => k === 'cancel'), [['cancel', 'asr-prep']]);
  assert.equal(cap.started, 0);
  c.onPrepEvent({ id: 'asr-prep', state: 'ready', done_bytes: TOTAL, total_bytes: TOTAL });
  await new Promise((r) => setImmediate(r));
  assert.equal(cap.started, 0, 'cancelled preparation never starts the microphone');
});

test('preparation errors show a readable error phase and retry resumes with a new session', async () => {
  const api = fakeApi({ ready: false, id: 'asr-fail', prep: { state: 'downloading', done_bytes: 12_000_000, total_bytes: TOTAL } });
  const cap = fakeCapture();
  const phases = [], errors = [], preps = [];
  const c = new dict.DictationController({ api, capture: cap, onPhase: (p) => phases.push(p), onPrep: (p) => preps.push(p), onError: (e) => errors.push(e) });
  await c.start({ conversation: {}, lang: 'zh' });
  c.onPrepEvent({ id: 'asr-fail', state: 'error', error: JSON.stringify({ code: 'asr_download_stalled', params: { seconds: 25 } }) });
  assert.equal(c.phase, 'error');
  assert.equal(c.prep, null);
  assert.match(c.error, /asr_download_stalled/);
  assert.equal(cap.started, 0);
  assert.equal(errors.length, 0, 'preparation errors stay in the status strip, not a toast');
  // Retry uses a fresh id and the backend resumes its partial files.
  api.state.ready = true;
  api.state.id = 'asr-retry';
  assert.equal(await c.retry(), true);
  assert.equal(c.phase, 'recording');
  assert.equal(cap.started, 1);
  assert.deepEqual(api.calls.filter(([k]) => k === 'start').map(([, lang]) => lang), ['zh', 'zh']);
  assert.equal(c.id, 'asr-retry');
  await c.stop();
});

test('microphone refusal reports the browser error and cancels the backend session', async () => {
  const api = fakeApi();
  const cap = fakeCapture();
  cap.mode = 'denied';
  const errors = [], phases = [];
  const c = new dict.DictationController({ api, capture: cap, onPhase: (p) => phases.push(p), onError: (e) => errors.push(e) });
  assert.equal(await c.start({ conversation: {}, lang: 'zh' }), false);
  assert.equal(errors[0].name, 'NotAllowedError');
  assert.deepEqual(phases, ['preparing', 'idle']);
  assert.deepEqual(api.calls.map(([k]) => k), ['start', 'cancel']);
  assert.equal(c.active(), false);
});

const h = await chatPage();
const { S, chat, fake, $, settle, act, i18n } = h;

async function freshChat(langName = 'en') {
  try { chat.actions['chat-voice-cancel'](); } catch { /* no dictation action on the first render */ }
  fake.reset();
  i18n.setLanguage(langName);
  S.instance = { ...MODEL };
  Object.assign(S.chat, { draft: '', attachments: [], error: null, temporary: false, queue: [] });
  chat.render();
  await settle();
  const box = $('#chat-in');
  if (box) { box.value = ''; box.selectionStart = 0; box.selectionEnd = 0; }
}

function stubAudio() {
  const orig = { AudioContext: globalThis.AudioContext, mediaDevices: globalThis.navigator?.mediaDevices };
  const tracks = [];
  Object.defineProperty(globalThis.navigator, 'mediaDevices', {
    configurable: true,
    value: { async getUserMedia() { return { getTracks: () => [{ stop() { tracks.push('stopped'); } }] }; } },
  });
  globalThis.AudioContext = class {
    constructor() { this.sampleRate = 16000; this.state = 'running'; this.destination = {}; }
    createMediaStreamSource() { return { connect() {} }; }
    createScriptProcessor() { return { connect() {}, disconnect() {}, onaudioprocess: null }; }
    createGain() { return { gain: { value: 1 }, connect() {} }; }
    resume() { return Promise.resolve(); }
    close() { return Promise.resolve(); }
  };
  return () => {
    Object.defineProperty(globalThis.navigator, 'mediaDevices', { configurable: true, value: orig.mediaDevices });
    globalThis.AudioContext = orig.AudioContext;
  };
}

test('chat page mic inserts partial and final text at the cursor and never sends it', async () => {
  const restore = stubAudio();
  try {
    await freshChat('en');
    h.commands.asr_dictation_start = async () => readyResult('asr-1', 'en');
    h.commands.asr_dictation_audio = async () => ({ ok: true });
    h.commands.asr_dictation_stop = async () => ({ id: 'asr-1', text: 'and final words' });
    h.commands.asr_dictation_cancel = async () => ({ ok: true });
    const box = $('#chat-in');
    box.value = 'before  after';
    box.selectionStart = 7;
    box.selectionEnd = 7;
    chat.onInput({ target: box });
    assert.match($('#chat-mic').getAttribute('aria-label'), /Voice input/);
    await act('chat-mic');
    await settle();
    assert.equal($('#chat-mic').getAttribute('aria-pressed'), 'true');
    assert.match($('#chat-mic').getAttribute('aria-label'), /Stop voice input/);
    h.event('asr://partial', { id: 'asr-1', text: 'hello' });
    assert.equal(box.value, 'before hello after');
    assert.equal(S.chat.draft, 'before hello after');
    assert.equal(h.calls('chats_send').length, 0, 'partial text never auto-sends');
    await act('chat-mic');
    await settle();
    assert.equal(box.value, 'before and final words after');
    assert.equal(S.chat.draft, 'before and final words after');
    assert.equal(h.calls('chats_send').length, 0, 'final text lands in the input box only');
    assert.equal($('#chat-mic').getAttribute('aria-pressed'), 'false');
    assert.equal(document.activeElement, box);
  } finally {
    restore();
  }
});

test('chat page shows download progress with 75 MB total and a framed cancel button, then records when ready', async () => {
  const restore = stubAudio();
  try {
    await freshChat('en');
    const starts = [];
    h.commands.asr_dictation_start = async (req) => {
      starts.push(req);
      return { id: 'asr-slow', ready: false, lang: 'en', total_bytes: TOTAL, prep: { state: 'downloading', done_bytes: 1_200_000, total_bytes: TOTAL } };
    };
    h.commands.asr_dictation_audio = async () => ({ ok: true });
    h.commands.asr_dictation_stop = async () => ({ id: 'asr-slow', text: 'final' });
    h.commands.asr_dictation_cancel = async () => ({ ok: true });
    await act('chat-mic');
    await settle();
    assert.deepEqual(starts, [{ lang: 'en' }]);
    const status = $('#chat-voice-status');
    assert.ok(status, 'preparation status strip is shown');
    assert.match(status.textContent, /Downloading speech packs/);
    assert.match(status.textContent, /1\.2 \/ 75\.3 MB \(2%\)/);
    const cancel = status.querySelector('[data-action="chat-voice-cancel"]');
    assert.ok(cancel, 'framed cancel button is present');
    assert.match(cancel.className, /btn-outline/, 'cancel button is framed');
    assert.equal($('#chat-mic').getAttribute('aria-label'), 'Preparing voice input');
    assert.equal($('#chat-mic').getAttribute('aria-busy'), 'true');
    assert.equal($('#chat-mic').getAttribute('aria-pressed'), 'true');
    assert.equal(h.calls('asr_dictation_audio').length, 0, 'no audio is sent before ready');

    h.event('asr://prep', { id: 'asr-slow', lang: 'en', state: 'downloading', done_bytes: 37_000_000, total_bytes: TOTAL });
    await settle();
    assert.match($('#chat-voice-status').textContent, /37\.0 \/ 75\.3 MB \(49%\)/);

    h.event('asr://prep', { id: 'asr-slow', lang: 'en', state: 'ready', done_bytes: TOTAL, total_bytes: TOTAL });
    await settle();
    assert.equal($('#chat-voice-status'), null, 'preparing strip leaves when dictation starts');
    assert.equal($('#chat-mic').getAttribute('aria-label'), 'Stop voice input');
    assert.equal($('#chat-mic').getAttribute('aria-pressed'), 'true');
    assert.equal($('#chat-mic').getAttribute('aria-busy'), null);
    h.event('asr://partial', { id: 'asr-slow', text: 'hello' });
    assert.equal($('#chat-in').value, 'hello');
    await act('chat-mic');
    await settle();
    assert.equal($('#chat-in').value, 'final');
  } finally {
    restore();
  }
});

test('chat page cancel button stops preparation and a failed download shows an error with retry (zh)', async () => {
  const restore = stubAudio();
  try {
    await freshChat('zh-CN');
    let readyNext = false;
    const starts = [];
    h.commands.asr_dictation_start = async (req) => {
      starts.push(req);
      if (readyNext) return readyResult('asr-ok', 'zh');
      return { id: 'asr-zh', ready: false, lang: 'zh', total_bytes: TOTAL, prep: { state: 'downloading', done_bytes: 8_000_000, total_bytes: TOTAL } };
    };
    h.commands.asr_dictation_audio = async () => ({ ok: true });
    h.commands.asr_dictation_stop = async () => ({ id: 'asr-ok', text: '完成' });
    const cancels = [];
    h.commands.asr_dictation_cancel = async (req) => { cancels.push(req.id); return { ok: true }; };
    await act('chat-mic');
    await settle();
    assert.match($('#chat-voice-status').textContent, /正在下载语音包/);
    assert.match($('#chat-voice-status').textContent, /8\.0 \/ 75\.3 MB（11%）/);
    assert.equal($('#chat-voice-status').querySelector('[data-action="chat-voice-cancel"]').textContent, '取消下载');
    await act('chat-voice-cancel');
    await settle();
    assert.deepEqual(cancels, ['asr-zh']);
    assert.equal($('#chat-voice-status'), null);
    assert.equal($('#chat-mic').getAttribute('aria-label'), '语音输入');
    assert.equal($('#chat-in').value, '');

    // A stalled download shows the readable error and a retry button; retry begins recording.
    await act('chat-mic');
    await settle();
    h.event('asr://prep', { id: 'asr-zh', lang: 'zh', state: 'error', error: JSON.stringify({ code: 'asr_download_stalled', params: { seconds: 25 } }) });
    await settle();
    assert.match($('#chat-voice-status').textContent, /语音包下载停滞/);
    assert.match($('#chat-voice-status').textContent, /25 秒/);
    const retry = $('#chat-voice-status').querySelector('[data-action="chat-voice-retry"]');
    assert.ok(retry, 'retry button present');
    assert.match(retry.className, /btn-outline/);
    assert.equal($('#chat-mic').getAttribute('aria-label'), '语音输入');
    readyNext = true;
    await act('chat-voice-retry');
    await settle();
    assert.deepEqual(starts.map((s) => s.lang), ['zh', 'zh', 'zh']);
    assert.equal($('#chat-voice-status'), null);
    assert.equal($('#chat-mic').getAttribute('aria-label'), '停止语音输入');
    await act('chat-mic');
    await settle();
    assert.equal($('#chat-in').value, '完成');
  } finally {
    restore();
  }
});

test('typing in the composer while dictating cancels it and keeps the edited text', async () => {
  const restore = stubAudio();
  try {
    await freshChat('en');
    let cancelled = 0;
    h.commands.asr_dictation_start = async () => readyResult('asr-2', 'en');
    h.commands.asr_dictation_audio = async () => ({ ok: true });
    h.commands.asr_dictation_stop = async () => ({ id: 'asr-2', text: 'must not replace' });
    h.commands.asr_dictation_cancel = async (req) => { cancelled += req.id === 'asr-2' ? 1 : 0; return { ok: true }; };
    const box = $('#chat-in');
    box.value = '';
    box.selectionStart = 0;
    box.selectionEnd = 0;
    await act('chat-mic');
    await settle();
    h.event('asr://partial', { id: 'asr-2', text: 'dictated' });
    assert.equal(box.value, 'dictated');
    box.value = 'dictated by hand';
    chat.onInput({ target: box });
    await settle();
    assert.equal(cancelled, 1);
    assert.equal(box.value, 'dictated by hand');
    assert.equal($('#chat-mic').getAttribute('aria-pressed'), 'false');
  } finally {
    restore();
    i18n.setLanguage('en');
  }
});
