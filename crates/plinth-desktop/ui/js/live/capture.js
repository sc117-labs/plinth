// Microphone (required) + optional camera/screen capture. Devices are opened only from an explicit
// Start click and every track is stopped when the session ends or the page is left. A start carries
// its own generation: if stop()/leave() happens while a permission prompt is pending, every late
// stream is stopped immediately and never attached to the capture (or to a newer session).
// Audio is accumulated to 1 second of 16 kHz mono float32 and handed to the page as a Float32Array;
// frames are grabbed from a canvas as JPEG when a unit is sent. Nothing is persisted or logged here.

import { analyserLevel } from './protocol.js';
import { micConstraints, shouldFallBackToDefault } from './audio.js';

/** Camera frames keep their original 640x360 canvas. Screen frames use a 1440x810 canvas
 * (16:9, JPEG q0.78) so normal-size on-screen text survives upload; the engine slices the
 * detailed units (6 slices -> 3x2 grid, 444 vision tokens). Measured 29/30 reading accuracy
 * on the 30-question small-text set, while 1280x720 read 27/30 and 640x360 read 40% on the
 * subset. */
export const CAMERA_FRAME = Object.freeze({ width: 640, height: 360 });
export const SCREEN_FRAME = Object.freeze({ width: 1440, height: 810 });

export function fitFrameRect(videoWidth, videoHeight, canvasWidth, canvasHeight) {
  const ratio = Math.min(canvasWidth / videoWidth, canvasHeight / videoHeight);
  const w = Math.max(1, Math.round(videoWidth * ratio));
  const h = Math.max(1, Math.round(videoHeight * ratio));
  return { x: Math.round((canvasWidth - w) / 2), y: Math.round((canvasHeight - h) / 2), w, h };
}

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

export class Pcm16kAccumulator {
  constructor(onUnit, rate = 16000, transform = null) {
    this.onUnit = onUnit;
    this.rate = rate;
    this.transform = transform;
    this.buffer = new Float32Array(rate);
    this.filled = 0;
    this.sourceRate = rate;
    this.carry = new Float32Array(0);
    this.lastEndMs = null;
  }

  /** Push one input block; `endMs` is the block's last-sample timestamp, and emitted units carry
   *  their own sample-boundary end timestamp (not the callback time after later samples). */
  push(input, sourceRate, endMs = null) {
    this.sourceRate = sourceRate || 16000;
    let data = input;
    if (this.sourceRate !== this.rate) {
      const joined = new Float32Array(this.carry.length + input.length);
      joined.set(this.carry, 0);
      joined.set(input, this.carry.length);
      data = resampleLinear(joined, this.sourceRate, this.rate);
      this.carry = new Float32Array(0);
    }
    const dataMs = (data.length * 1000) / this.rate;
    const dataEndMs = Number.isFinite(endMs) ? endMs : (Number.isFinite(this.lastEndMs) ? this.lastEndMs + dataMs : dataMs);
    if (this.transform) {
      const next = this.transform(data, dataEndMs);
      if (next?.length) data = next;
    }
    let offset = 0;
    while (offset < data.length) {
      const take = Math.min(data.length - offset, this.rate - this.filled);
      this.buffer.set(data.subarray(offset, offset + take), this.filled);
      this.filled += take;
      offset += take;
      if (this.filled >= this.rate) {
        const unit = this.buffer;
        this.buffer = new Float32Array(this.rate);
        this.filled = 0;
        const remainingMs = ((data.length - offset) * 1000) / this.rate;
        this.onUnit(unit, dataEndMs - remainingMs);
      }
    }
    this.lastEndMs = dataEndMs;
  }

  flush() {
    if (this.filled <= 0) return;
    const out = this.buffer.slice(0, this.filled);
    // Pad a partial second with silence so the engine always receives a full 1 s unit.
    if (out.length < this.rate) {
      const padded = new Float32Array(this.rate);
      padded.set(out, 0);
      this.filled = 0;
      this.buffer = new Float32Array(this.rate);
      this.onUnit(padded, Number.isFinite(this.lastEndMs) ? this.lastEndMs : 0);
      return;
    }
    this.filled = 0;
    this.buffer = new Float32Array(this.rate);
    this.onUnit(out, Number.isFinite(this.lastEndMs) ? this.lastEndMs : 0);
  }

  reset() {
    this.buffer = new Float32Array(this.rate);
    this.filled = 0;
    this.carry = new Float32Array(0);
    this.lastEndMs = null;
  }
}

function stopTracks(stream) {
  for (const track of stream?.getTracks?.() || []) {
    try { track.stop(); } catch { /* already ended */ }
  }
}

export class LiveCapture {
  constructor({
    onUnit,
    onError = () => {},
    onVideoEnded = () => {},
    onMicEnded = () => {},
    mediaDevices = null,
    createAudioContext = null,
    createElement = null,
    echo = null,
  } = {}) {
    this.onUnit = onUnit;
    this.onError = onError;
    this.onVideoEnded = onVideoEnded;
    this.onMicEnded = onMicEnded;
    /** Optional software echo guard (live/echo.js); processMic is called on 16 kHz blocks. */
    this.echo = echo;
    /** Bumped by every video switch so a slow permission answer cannot override a newer choice. */
    this.videoTicket = 0;
    this.mediaDevices = mediaDevices;
    this.createAudioContext = createAudioContext;
    this.createElement = createElement;
    this.streams = [];
    this.audioContext = null;
    this.source = null;
    this.processor = null;
    this.videoEl = null;
    this.canvas = null;
    this.videoMode = 'none';
    this.videoStream = null;
    this.micReady = false;
    this.micStream = null;
    this.micError = null;
    this.analyser = null;
    this.muted = false;
    /** Chosen input device; empty means the system default. */
    this.deviceId = null;
    /** The device actually requested for the stream currently open (null = system default). */
    this.requestedDeviceId = null;
    this.actualDeviceId = null;
    this.browserEchoCancellation = null;
    this.micTrackSettings = null;
    this.micFallback = false;
    /** Bumped by every microphone switch so a slow permission answer cannot replace a newer choice. */
    this.micTicket = 0;
    this.deviceLabel = '';
    this.active = false;
    this.starting = false;
    /** Bumped by stop(); every awaited permission result checks its own start generation. */
    this.generation = 0;
    this.acc = null;
  }

  openMic(md, deviceId) {
    if (!md?.getUserMedia) return Promise.reject(Object.assign(new Error('mediaDevices unavailable'), { name: 'NotFoundError' }));
    return md.getUserMedia(micConstraints(deviceId || ''));
  }

  readTrack(stream) {
    const track = stream?.getAudioTracks?.()[0] || stream?.getTracks?.()[0] || null;
    let settings = {};
    try { settings = track?.getSettings?.() || {}; } catch { settings = {}; }
    this.micTrackSettings = settings;
    this.deviceLabel = track?.label || '';
    this.actualDeviceId = settings.deviceId || null;
    this.browserEchoCancellation = typeof settings.echoCancellation === 'boolean' ? settings.echoCancellation : null;
    return track;
  }

  bindMicEnded(stream) {
    const track = stream?.getAudioTracks?.()[0] || stream?.getTracks?.()[0];
    track?.addEventListener?.('ended', () => {
      if (this.micStream !== stream || !this.active) return;
      this.micReady = false;
      this.acc?.reset?.();
      this.onMicEnded?.();
    });
  }

  async start({ videoMode = 'none' } = {}) {
    if (this.active || this.starting) return false;
    const md = this.mediaDevices || globalThis.navigator?.mediaDevices;
    const gen = ++this.generation;
    const micTicket = ++this.micTicket;
    this.starting = true;
    this.micError = null;
    this.micFallback = false;
    const stale = () => gen !== this.generation || micTicket !== this.micTicket;
    const mode = ['camera', 'screen'].includes(videoMode) ? videoMode : 'none';
    const chosen = this.deviceId || null;
    let mic = null;
    try {
      try {
        mic = await this.openMic(md, chosen);
      } catch (error) {
        if (stale()) { if (mic) stopTracks(mic); return false; }
        if (!chosen || !shouldFallBackToDefault(error)) throw error;
        mic = await this.openMic(md, null);
        this.micFallback = true;
      }
      if (stale()) {
        stopTracks(mic);
        return false;
      }
      this.streams.push(mic);
      this.micStream = mic;
      this.requestedDeviceId = this.micFallback ? null : chosen;
      this.readTrack(mic);
      this.micReady = true;
    } catch (error) {
      if (stale()) {
        if (mic) stopTracks(mic);
        return false;
      }
      // No microphone (missing, permission denied, busy): the call continues in typing mode; this is not an error.
      mic = null;
      this.micReady = false;
      this.micStream = null;
      this.requestedDeviceId = null;
      this.micError = { name: String(error?.name || ''), message: String(error?.message || error) };
    }
    let videoStream = null;
    if (mode !== 'none') {
      try {
        if (!md || (mode === 'screen' && !md.getDisplayMedia)) {
          throw Object.assign(new Error('capture unavailable'), { name: 'NotFoundError' });
        }
        videoStream = await this.openVideo(md, mode);
      } catch (error) {
        if (stale()) return false;
        this.stop();
        throw error;
      }
      if (stale()) {
        stopTracks(videoStream);
        return false;
      }
    }
    if (stale()) {
      if (videoStream) stopTracks(videoStream);
      return false;
    }
    if (this.micReady && mic) {
      this.setupAudio(mic);
      this.bindMicEnded(mic);
    }
    if (videoStream) this.attachVideo(mode, videoStream);
    this.active = true;
    this.starting = false;
    return true;
  }

  /**
   * Switches the microphone during a call without disturbing the backend session, the one-second
   * accumulator or the playback queue. A chosen device that disappeared falls back to the system
   * default; if even that fails the previous stream stays open and the result says why.
   */
  async switchMic(deviceId, { fallback = true } = {}) {
    if (!this.active) return { ok: false, error: Object.assign(new Error('no active capture'), { name: 'NotFoundError' }) };
    const md = this.mediaDevices || globalThis.navigator?.mediaDevices;
    const gen = this.generation;
    const ticket = ++this.micTicket;
    const wanted = deviceId || null;
    let stream = null;
    let fellBack = false;
    try {
      try {
        stream = await this.openMic(md, wanted);
      } catch (error) {
        if (gen !== this.generation || ticket !== this.micTicket) return { ok: false, cancelled: true };
        if (!wanted || !fallback || !shouldFallBackToDefault(error)) return { ok: false, error };
        try {
          stream = await this.openMic(md, null);
          fellBack = true;
        } catch (fallbackError) {
          if (gen !== this.generation || ticket !== this.micTicket) return { ok: false, cancelled: true };
          return { ok: false, error: fallbackError, targetError: error };
        }
      }
      if (gen !== this.generation || ticket !== this.micTicket) {
        stopTracks(stream);
        return { ok: false, cancelled: true };
      }
      const oldStream = this.micStream;
      if (this.audioContext && this.processor) {
        let nextSource = null;
        try {
          nextSource = this.audioContext.createMediaStreamSource(stream);
          try { this.source?.disconnect?.(); } catch { /* already detached */ }
          nextSource.connect(this.processor);
          if (this.analyser) nextSource.connect(this.analyser);
        } catch (error) {
          stopTracks(stream);
          try { nextSource?.disconnect?.(); } catch { /* detached */ }
          // Reattach the old source if it was already disconnected before the new graph failed.
          if (oldStream && this.audioContext) {
            try {
              const again = this.audioContext.createMediaStreamSource(oldStream);
              again.connect(this.processor);
              if (this.analyser) again.connect(this.analyser);
              this.source = again;
            } catch { /* old stream is gone too */ }
          }
          return { ok: false, error };
        }
        this.source = nextSource;
      } else {
        this.setupAudio(stream);
      }
      if (oldStream) {
        this.streams = this.streams.filter((s) => s !== oldStream);
        stopTracks(oldStream);
      }
      this.streams.push(stream);
      this.micStream = stream;
      this.requestedDeviceId = fellBack ? null : wanted;
      this.micFallback = fellBack;
      this.readTrack(stream);
      this.micReady = true;
      this.micError = null;
      this.bindMicEnded(stream);
      if (this.muted) for (const track of stream.getTracks?.() || []) track.enabled = false;
      return { ok: true, fellBack, target: this.requestedDeviceId, label: this.deviceLabel, actualDeviceId: this.actualDeviceId };
    } catch (error) {
      return { ok: false, error };
    }
  }

  openVideo(md, mode) {
    if (mode === 'camera') return md.getUserMedia({ audio: false, video: { width: { ideal: 640 }, height: { ideal: 360 } } });
    if (!md.getDisplayMedia) throw new Error('screen capture unavailable');
    return md.getDisplayMedia({ audio: false, video: true });
  }

  attachVideo(mode, stream) {
    this.streams.push(stream);
    this.videoMode = mode;
    this.setupVideo(stream);
    // The system's own "Stop sharing" (or an unplugged camera) turns the picture off; the call goes on.
    stream.getVideoTracks?.()[0]?.addEventListener?.('ended', () => {
      if (this.videoStream !== stream) return;
      this.releaseVideo();
      this.onVideoEnded();
    });
  }

  /** Switches the picture during a call. The microphone and its one-second timeline are not touched. */
  async setVideo(mode) {
    if (!this.active) return false;
    const next = ['camera', 'screen'].includes(mode) ? mode : 'none';
    const ticket = ++this.videoTicket;
    if (next === 'none') {
      this.releaseVideo();
      return true;
    }
    const gen = this.generation;
    const md = this.mediaDevices || globalThis.navigator?.mediaDevices;
    const stream = await this.openVideo(md, next);
    if (gen !== this.generation || ticket !== this.videoTicket) {
      stopTracks(stream);
      return false;
    }
    this.releaseVideo();
    this.attachVideo(next, stream);
    return true;
  }

  releaseVideo() {
    const stream = this.videoStream;
    if (stream) {
      stopTracks(stream);
      this.streams = this.streams.filter((s) => s !== stream);
    }
    if (this.videoEl) {
      try { this.videoEl.srcObject = null; this.videoEl.remove?.(); } catch { /* detached */ }
    }
    this.videoEl = null;
    this.videoStream = null;
    this.canvas = null;
    this.videoMode = 'none';
  }

  setupAudio(stream) {
    const factory = this.createAudioContext || ((opts) => {
      const Ctx = globalThis.AudioContext || globalThis.webkitAudioContext;
      if (!Ctx) throw new Error('Web Audio is unavailable in this webview');
      return new Ctx(opts);
    });
    // 16 kHz is requested directly where supported; otherwise every block is resampled.
    let ctx;
    try { ctx = factory({ sampleRate: 16000 }); } catch { ctx = factory(); }
    this.audioContext = ctx;
    const source = ctx.createMediaStreamSource(stream);
    const processor = ctx.createScriptProcessor(4096, 1, 1);
    this.source = source;
    this.processor = processor;
    this.acc = new Pcm16kAccumulator((unit, unitEndMs) => {
      if (!this.active || !this.micReady || this.processor !== processor) return;
      this.onUnit?.(unit, unitEndMs);
    }, 16000, (samples, blockEndMs) => {
      // No ready microphone (ended track, no replacement yet): suspend units and never subtract a
      // learned estimate from silence; resuming starts from a clean accumulator.
      if (!this.micReady) return new Float32Array(samples.length);
      // Muted tracks deliver zeros; never subtract a learned echo estimate from those zeros (that
      // would synthesize inverted playback audio into the uplink). Bypassing also freezes adaptation.
      if (this.muted) {
        const now = Number.isFinite(blockEndMs) ? blockEndMs : (globalThis.performance?.now?.() ?? Date.now());
        try { this.echo?.dropBefore?.(now); } catch { /* ignore */ }
        return new Float32Array(samples.length);
      }
      if (!this.echo) return samples;
      const now = Number.isFinite(blockEndMs) ? blockEndMs : (globalThis.performance?.now?.() ?? Date.now());
      return this.echo.processMic(samples, now);
    });
    processor.onaudioprocess = (ev) => {
      if (!this.active || !this.micReady) return;
      const input = ev.inputBuffer.getChannelData(0);
      const now = globalThis.performance?.now?.() ?? Date.now();
      this.acc?.push(input, ctx.sampleRate || 16000, now);
    };
    source.connect(processor);
    // The level meter under the orb reads the microphone directly.
    if (ctx.createAnalyser) {
      this.analyser = ctx.createAnalyser();
      this.analyser.fftSize = 1024;
      source.connect(this.analyser);
    }
    // Some webviews only run the processor when it is connected to the destination; a zero-gain node keeps it silent.
    const mute = ctx.createGain();
    mute.gain.value = 0;
    processor.connect(mute);
    mute.connect(ctx.destination);
    if (ctx.state === 'suspended') Promise.resolve(ctx.resume?.()).catch(() => {});
  }

  /** Current microphone loudness (0 while muted or not capturing). */
  level() {
    return this.active && this.micReady && !this.muted ? analyserLevel(this.analyser) : 0;
  }

  /** Muted tracks deliver silence, so the model's one-second timeline keeps running. */
  setMuted(muted) {
    this.muted = !!muted;
    for (const track of this.micStream?.getTracks?.() || []) track.enabled = !this.muted;
  }

  setupVideo(stream) {
    const make = this.createElement || ((tag) => globalThis.document.createElement(tag));
    const video = make('video');
    video.muted = true;
    video.playsInline = true;
    video.srcObject = stream;
    video.style.display = 'none';
    if (typeof globalThis.document !== 'undefined') globalThis.document.body?.appendChild?.(video);
    Promise.resolve(video.play?.()).catch(() => {});
    const canvas = make('canvas');
    const frame = this.videoMode === 'screen' ? SCREEN_FRAME : CAMERA_FRAME;
    canvas.width = frame.width;
    canvas.height = frame.height;
    this.videoEl = video;
    this.canvas = canvas;
    this.videoStream = stream;
  }

  async graspFrame() {
    if (this.videoMode === 'none') return null;
    const video = this.videoEl;
    if (!video || !this.canvas || !video.videoWidth) return null;
    const c = this.canvas;
    const rect = fitFrameRect(video.videoWidth, video.videoHeight, c.width, c.height);
    const ctx = c.getContext('2d');
    ctx.drawImage(video, rect.x, rect.y, rect.w, rect.h);
    const blob = await new Promise((resolve) => c.toBlob(resolve, 'image/jpeg', 0.78));
    if (!blob) return null;
    const bytes = new Uint8Array(await blob.arrayBuffer());
    let binary = '';
    for (let i = 0; i < bytes.length; i += 0x8000) binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
    return btoa(binary);
  }

  stop() {
    // Invalidate any permission request still awaiting its result before releasing current devices.
    this.generation += 1;
    this.active = false;
    this.starting = false;
    this.micReady = false;
    this.micError = null;
    this.micTicket += 1;
    this.requestedDeviceId = null;
    this.actualDeviceId = null;
    this.browserEchoCancellation = null;
    this.micTrackSettings = null;
    this.micFallback = false;
    this.videoTicket += 1;
    this.releaseVideo();
    const streams = this.streams;
    this.streams = [];
    for (const stream of streams) stopTracks(stream);
    try { this.processor?.disconnect?.(); } catch { /* already gone */ }
    try { this.source?.disconnect?.(); } catch { /* already gone */ }
    if (this.processor) this.processor.onaudioprocess = null;
    this.processor = null;
    this.source = null;
    if (this.audioContext) {
      try { const p = this.audioContext.close?.(); p?.catch?.(() => {}); } catch { /* already closed */ }
    }
    this.audioContext = null;
    this.muteGain = null;
    this.micStream = null;
    this.analyser = null;
    this.muted = false;
    this.acc?.reset?.();
    this.acc = null;
  }
}

export function encodeUnitPayload(unit, frameBase64 = null) {
  // Kept here so tests can check the exact request shape without a browser.
  return frameBase64 ? { audio: unit, videoFrame: frameBase64 } : { audio: unit };
}
