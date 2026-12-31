// Chat composer dictation: microphone capture (in memory only), IPC to plinth-asr, partial text while speaking,
// and a final second-pass transcript on stop. Pure helpers and the controller are injected so node tests can run
// them without a browser or Tauri.

/** TinyASR / plinth-asr expect 16 kHz mono float32. */
export const SAMPLE_RATE = 16000;
/** Chunk sent to the recognizer while speaking (250 ms): partial text updates several times a second. */
export const CHUNK_SAMPLES = 4000;

export function resampleLinear(samples, fromRate, toRate) {
  if (!samples?.length) return new Float32Array(0);
  if (fromRate === toRate) return Float32Array.from(samples);
  const ratio = fromRate / toRate;
  const outLen = Math.max(1, Math.floor(samples.length / ratio));
  const out = new Float32Array(outLen);
  for (let i = 0; i < outLen; i += 1) {
    const pos = i * ratio;
    const a = Math.floor(pos);
    const b = Math.min(samples.length - 1, a + 1);
    const t = pos - a;
    out[i] = samples[a] * (1 - t) + samples[b] * t;
  }
  return out;
}

/** Splits a stream of float samples into fixed-size chunks at 16 kHz, buffering the remainder. */
export class PcmChunker {
  constructor(onChunk, chunkSamples = CHUNK_SAMPLES) {
    this.onChunk = onChunk;
    this.chunkSamples = chunkSamples;
    this.buffer = new Float32Array(chunkSamples);
    this.filled = 0;
    this.carry = new Float32Array(0);
  }

  push(input, sourceRate = SAMPLE_RATE) {
    let data = input;
    if (sourceRate !== SAMPLE_RATE) {
      const joined = new Float32Array(this.carry.length + input.length);
      joined.set(this.carry, 0);
      joined.set(input, this.carry.length);
      const ratio = sourceRate / SAMPLE_RATE;
      const outLen = Math.max(1, Math.floor(joined.length / ratio));
      data = new Float32Array(outLen);
      for (let i = 0; i < outLen; i += 1) {
        const pos = i * ratio;
        const a = Math.floor(pos);
        const b = Math.min(joined.length - 1, a + 1);
        const t = pos - a;
        data[i] = joined[a] * (1 - t) + joined[b] * t;
      }
      // Keep the not-yet-resampled tail so the next push continues the phase cleanly.
      this.carry = joined.slice(Math.max(0, Math.floor(outLen * ratio) - 1));
    }
    let offset = 0;
    while (offset < data.length) {
      const take = Math.min(data.length - offset, this.chunkSamples - this.filled);
      this.buffer.set(data.subarray(offset, offset + take), this.filled);
      this.filled += take;
      offset += take;
      if (this.filled >= this.chunkSamples) {
        const out = this.buffer;
        this.buffer = new Float32Array(this.chunkSamples);
        this.filled = 0;
        this.onChunk(out);
      }
    }
  }

  flush() {
    if (this.filled <= 0) return;
    const out = this.buffer.slice(0, this.filled);
    this.filled = 0;
    this.buffer = new Float32Array(this.chunkSamples);
    this.onChunk(out);
  }

  reset() {
    this.buffer = new Float32Array(this.chunkSamples);
    this.filled = 0;
    this.carry = new Float32Array(0);
  }
}

/** Little-endian float32 PCM as standard base64 (btoa is available in WebView and node tests). */
export function float32ToBase64(samples) {
  const bytes = new Uint8Array(samples.length * 4);
  const view = new DataView(bytes.buffer);
  for (let i = 0; i < samples.length; i += 1) view.setFloat32(i * 4, samples[i], true);
  let binary = '';
  const step = 0x8000;
  for (let i = 0; i < bytes.length; i += step) binary += String.fromCharCode(...bytes.subarray(i, i + step));
  return btoa(binary);
}

/** The composer text with the dictated span replaced; the text before and after the cursor is kept. */
export function spliceDictation(prefix, suffix, text) {
  return `${prefix}${text}${suffix}`;
}

function stopTracks(stream) {
  for (const track of stream?.getTracks?.() || []) {
    try { track.stop(); } catch { /* already ended */ }
  }
}

/** Microphone capture → 16 kHz mono chunks. Echo cancellation is requested from the browser; nothing is written to disk. */
export class MicCapture {
  constructor({ mediaDevices = null, createAudioContext = null } = {}) {
    this.mediaDevices = mediaDevices;
    this.createAudioContext = createAudioContext;
    this.stream = null;
    this.ctx = null;
    this.source = null;
    this.processor = null;
    this.chunker = null;
    this.onChunk = null;
    this.generation = 0;
    this.active = false;
  }

  async start(onChunk) {
    const md = this.mediaDevices || globalThis.navigator?.mediaDevices;
    if (!md?.getUserMedia) throw Object.assign(new Error('mediaDevices unavailable'), { name: 'NotFoundError' });
    const gen = ++this.generation;
    this.onChunk = onChunk;
    const stream = await md.getUserMedia({
      audio: { channelCount: 1, echoCancellation: true, noiseSuppression: true, autoGainControl: true },
      video: false,
    });
    if (gen !== this.generation) {
      stopTracks(stream);
      return false;
    }
    this.stream = stream;
    const factory = this.createAudioContext || ((opts) => {
      const Ctx = globalThis.AudioContext || globalThis.webkitAudioContext;
      if (!Ctx) throw new Error('Web Audio is unavailable');
      return new Ctx(opts);
    });
    let ctx;
    try { ctx = factory({ sampleRate: SAMPLE_RATE }); } catch { ctx = factory(); }
    this.ctx = ctx;
    const source = ctx.createMediaStreamSource(stream);
    const processor = ctx.createScriptProcessor(4096, 1, 1);
    this.source = source;
    this.processor = processor;
    this.chunker = new PcmChunker((chunk) => {
      if (!this.active || this.processor !== processor) return;
      this.onChunk?.(chunk);
    });
    processor.onaudioprocess = (ev) => {
      if (!this.active) return;
      this.chunker?.push(ev.inputBuffer.getChannelData(0), ctx.sampleRate || SAMPLE_RATE);
    };
    source.connect(processor);
    const mute = ctx.createGain();
    mute.gain.value = 0;
    processor.connect(mute);
    mute.connect(ctx.destination);
    if (ctx.state === 'suspended') Promise.resolve(ctx.resume?.()).catch(() => {});
    this.active = true;
    return true;
  }

  /** Stops the tracks and flushes the buffered tail as one last chunk. */
  stop() {
    this.generation += 1;
    const wasActive = this.active;
    this.active = false;
    if (wasActive) {
      try { this.chunker?.flush(); } catch { /* already gone */ }
    }
    this.onChunk = null;
    if (this.stream) stopTracks(this.stream);
    this.stream = null;
    try { this.processor?.disconnect?.(); } catch { /* already gone */ }
    try { this.source?.disconnect?.(); } catch { /* already gone */ }
    if (this.processor) this.processor.onaudioprocess = null;
    this.processor = null;
    this.source = null;
    if (this.ctx) {
      try { const p = this.ctx.close?.(); p?.catch?.(() => {}); } catch { /* already closed */ }
    }
    this.ctx = null;
    this.chunker?.reset?.();
    this.chunker = null;
  }
}

/**
 * Dictation controller: owns the IPC session and capture, calls back with partial/final text and phase changes.
 * `api` is `{ asrDictationStart, asrDictationAudio, asrDictationStop, asrDictationCancel }`; `capture` defaults to MicCapture.
 */
export class DictationController {
  constructor({ api, capture = null, onPhase = () => {}, onPartial = () => {}, onFinal = () => {}, onError = () => {} }) {
    this.api = api;
    this.capture = capture || new MicCapture();
    this.onPhase = onPhase;
    this.onPartial = onPartial;
    this.onFinal = onFinal;
    this.onError = onError;
    this.phase = 'idle';
    this.id = null;
    this.token = 0;
    this.sending = Promise.resolve();
    this.base = null;
  }

  active() {
    return this.phase !== 'idle';
  }

  conversation() {
    return this.base?.conversation ?? null;
  }

  setPhase(phase) {
    this.phase = phase;
    this.onPhase(phase);
  }

  async start(base) {
    if (this.active()) return false;
    const token = ++this.token;
    this.base = base;
    this.setPhase('starting');
    let id;
    try {
      ({ id } = await this.api.asrDictationStart());
    } catch (e) {
      if (this.token !== token) return false;
      this.base = null;
      this.id = null;
      this.setPhase('idle');
      this.onError(e);
      return false;
    }
    if (this.token !== token) {
      // Cancelled while the models were loading: drop the session the backend just created.
      try { await this.api.asrDictationCancel(id); } catch { /* already gone */ }
      return false;
    }
    this.id = id;
    this.sending = Promise.resolve();
    try {
      const started = await this.capture.start((chunk) => this.send(chunk, token));
      if (!started || this.token !== token) {
        try { await this.api.asrDictationCancel(id); } catch { /* already gone */ }
        if (this.token === token) { this.id = null; this.base = null; this.setPhase('idle'); }
        return false;
      }
    } catch (e) {
      if (this.token === token) {
        try { await this.api.asrDictationCancel(id); } catch { /* already gone */ }
        this.id = null;
        this.base = null;
        this.setPhase('idle');
        this.onError(e);
      }
      return false;
    }
    if (this.token !== token) {
      this.capture.stop();
      try { await this.api.asrDictationCancel(id); } catch { /* already gone */ }
      return false;
    }
    this.setPhase('recording');
    return true;
  }

  send(chunk, token) {
    if (token !== this.token || !this.id) return;
    const id = this.id;
    const data = float32ToBase64(chunk);
    this.sending = this.sending
      .then(() => (token === this.token && this.id === id ? this.api.asrDictationAudio(id, data) : null))
      .catch((e) => {
        if (token === this.token) this.failed(e);
      });
  }

  failed(e) {
    const id = this.id;
    this.token += 1;
    this.capture.stop();
    this.id = null;
    this.base = null;
    this.setPhase('idle');
    if (id) { try { void this.api.asrDictationCancel(id); } catch { /* already gone */ } }
    this.onError(e);
  }

  /** Partial text event from the backend (`asr://partial`); ignored for another/ended session. */
  onPartialEvent(payload) {
    if (!payload || payload.id !== this.id || this.phase !== 'recording' && this.phase !== 'stopping') return;
    this.onPartial(String(payload.text ?? ''));
  }

  /** Stop the microphone, flush the last chunk and wait for the final second pass. */
  async stop() {
    if (this.phase !== 'recording') {
      // Starting: cancel the pending start; idle/stopping: nothing to add.
      if (this.phase === 'starting') this.cancel();
      return;
    }
    const token = this.token;
    const id = this.id;
    this.setPhase('stopping');
    this.capture.stop();
    try {
      await this.sending;
      if (token !== this.token || !id) return;
      const result = await this.api.asrDictationStop(id);
      if (token !== this.token) return;
      this.id = null;
      this.base = null;
      this.setPhase('idle');
      this.onFinal(String(result?.text ?? ''));
    } catch (e) {
      if (token === this.token) this.failed(e);
    }
  }

  /** Drop the session and microphone without a final pass; text already inserted stays in the composer. */
  cancel() {
    const id = this.id;
    this.token += 1;
    this.capture.stop();
    this.id = null;
    this.base = null;
    if (this.active()) this.setPhase('idle');
    if (id) { try { void this.api.asrDictationCancel(id); } catch { /* already gone */ } }
  }
}
