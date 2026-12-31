// Chat composer dictation: pure capture helpers, the controller state machine, and the real chat page inserting
// partial and final text without ever sending. No audio device, model, network or Tauri process is used.
// Run: node --test tools/test-chat-dictation.mjs
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import path from 'node:path';
import { chatPage, gate, MODEL } from './chat-harness.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const dict = await import(pathToFileURL(path.join(here, '../ui/js/screens/chat/dictation.js')).href);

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

function fakeApi(overrides = {}) {
  const calls = [];
  let stopGate = null;
  return {
    calls,
    setStopGate(g) { stopGate = g; },
    async asrDictationStart() { calls.push(['start']); if (overrides.startError) throw overrides.startError; return { id: 'asr-1' }; },
    async asrDictationAudio(id, data) {
      calls.push(['audio', id, data.length]);
      if (overrides.audioError) throw overrides.audioError;
      return { ok: true };
    },
    async asrDictationStop(id) {
      calls.push(['stop', id]);
      if (stopGate) await stopGate.wait;
      return { id, text: overrides.finalText ?? 'final words' };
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
  assert.equal(await c.start({ conversation: {} }), true);
  assert.deepEqual(phases, ['starting', 'recording']);
  assert.equal(c.active(), true);
  cap.onChunk(new Float32Array(4000).fill(0.2));
  await new Promise((r) => setImmediate(r));
  assert.deepEqual(api.calls.filter(([k]) => k === 'audio').map(([, id, len]) => [id, len > 0]), [['asr-1', true]]);

  c.onPartialEvent({ id: 'other', text: 'wrong' });
  c.onPartialEvent({ id: 'asr-1', text: '你好' });
  assert.deepEqual(partials, ['你好']);

  await c.stop();
  assert.deepEqual(phases, ['starting', 'recording', 'stopping', 'idle']);
  assert.deepEqual(finals, ['你好世界']);
  assert.deepEqual(errors, []);
  assert.equal(api.calls.filter(([k]) => k === 'stop').length, 1);
  assert.equal(api.calls.filter(([k]) => k === 'audio').length, 2, 'flush sent the tail chunk before stop');
  assert.equal(c.active(), false);
  c.onPartialEvent({ id: 'asr-1', text: 'late' });
  assert.deepEqual(partials, ['你好'], 'late partials after stop are ignored');
});

test('cancelling while the models prepare drops the session the backend creates', async () => {
  const g = gate();
  const calls = [];
  const api = {
    async asrDictationStart() { calls.push('start'); await g.wait; return { id: 'asr-slow' }; },
    async asrDictationAudio() {},
    async asrDictationStop() { throw new Error('must not stop'); },
    async asrDictationCancel(id) { calls.push(`cancel:${id}`); },
  };
  const cap = fakeCapture();
  const phases = [];
  const c = new dict.DictationController({ api, capture: cap, onPhase: (p) => phases.push(p) });
  const started = c.start({ conversation: {} });
  assert.equal(c.phase, 'starting');
  c.cancel();
  assert.equal(c.phase, 'idle');
  g.open();
  await started;
  assert.deepEqual(calls, ['start', 'cancel:asr-slow']);
  assert.equal(cap.started, 0, 'microphone was never opened after cancel');
  assert.equal(c.active(), false);
});

test('microphone refusal reports the browser error and cancels the backend session', async () => {
  const api = fakeApi();
  const cap = fakeCapture();
  cap.mode = 'denied';
  const errors = [], phases = [];
  const c = new dict.DictationController({ api, capture: cap, onPhase: (p) => phases.push(p), onError: (e) => errors.push(e) });
  assert.equal(await c.start({ conversation: {} }), false);
  assert.equal(errors[0].name, 'NotAllowedError');
  assert.deepEqual(phases, ['starting', 'idle']);
  assert.deepEqual(api.calls.map(([k]) => k), ['start', 'cancel']);
  assert.equal(c.active(), false);
});

const h = await chatPage();
const { S, chat, fake, $, settle, act } = h;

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
    fake.reset();
    S.instance = { ...MODEL };
    chat.render();
    await settle();
    h.commands.asr_dictation_start = async () => ({ id: 'asr-1' });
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

test('typing in the composer while dictating cancels it and keeps the edited text', async () => {
  const restore = stubAudio();
  try {
    fake.reset();
    S.instance = { ...MODEL };
    chat.render();
    await settle();
    let cancelled = 0;
    h.commands.asr_dictation_start = async () => ({ id: 'asr-2' });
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
  }
});
