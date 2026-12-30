// Microphone (required) + optional camera/screen capture. Devices are opened only from an explicit
// Start click and every track is stopped when the session ends or the page is left. Audio is
// accumulated to 1 second of 16 kHz mono float32 and handed to the page as a Float32Array; frames
// are grabbed from a canvas as JPEG when a unit is sent. Nothing is persisted or logged here.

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
  constructor(onUnit, rate = 16000) {
    this.onUnit = onUnit;
    this.rate = rate;
    this.buffer = new Float32Array(rate);
    this.filled = 0;
    this.sourceRate = rate;
    this.carry = new Float32Array(0);
  }

  push(input, sourceRate) {
    this.sourceRate = sourceRate || 16000;
    let data = input;
    if (this.sourceRate !== this.rate) {
      const joined = new Float32Array(this.carry.length + input.length);
      joined.set(this.carry, 0);
      joined.set(input, this.carry.length);
      data = resampleLinear(joined, this.sourceRate, this.rate);
      // Keep at most one source-sample worth for the next interpolation boundary.
      this.carry = new Float32Array(0);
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
        this.onUnit(unit);
      }
    }
  }

  flush() {
    if (this.filled <= 0) return;
    const out = this.buffer.slice(0, this.filled);
    // Pad a partial second with silence so the engine always receives a full 1 s unit.
    if (out.length < this.rate) {
      const padded = new Float32Array(this.rate);
      padded.set(out, 0);
      out.set;
      this.filled = 0;
      this.buffer = new Float32Array(this.rate);
      this.onUnit(padded);
      return;
    }
    this.filled = 0;
    this.buffer = new Float32Array(this.rate);
    this.onUnit(out);
  }

  reset() {
    this.buffer = new Float32Array(this.rate);
    this.filled = 0;
    this.carry = new Float32Array(0);
  }
}

export class LiveCapture {
  constructor({ onUnit, onError = () => {} } = {}) {
    this.onUnit = onUnit;
    this.onError = onError;
    this.streams = [];
    this.audioContext = null;
    this.source = null;
    this.processor = null;
    this.videoEl = null;
    this.canvas = null;
    this.videoMode = 'none';
    this.micReady = false;
    this.active = false;
    this.acc = null;
  }

  async start({ videoMode = 'none' } = {}) {
    if (this.active) return;
    if (!navigator.mediaDevices?.getUserMedia) throw new Error('mediaDevices unavailable');
    const audioConstraints = {
      audio: { channelCount: 1, echoCancellation: true, noiseSuppression: true, autoGainControl: true },
      video: false,
    };
    const mic = await navigator.mediaDevices.getUserMedia(audioConstraints);
    this.streams.push(mic);
    this.micReady = true;
    this.videoMode = ['camera', 'screen'].includes(videoMode) ? videoMode : 'none';
    if (this.videoMode === 'camera') {
      let cam;
      try {
        cam = await navigator.mediaDevices.getUserMedia({ audio: false, video: { width: { ideal: 640 }, height: { ideal: 360 } } });
      } catch (e) {
        this.stop();
        throw e;
      }
      this.streams.push(cam);
    } else if (this.videoMode === 'screen') {
      let screen;
      try {
        screen = await navigator.mediaDevices.getDisplayMedia({ audio: false, video: true });
      } catch (e) {
        this.stop();
        throw e;
      }
      this.streams.push(screen);
      // The browser's own "Stop sharing" button ends a screen track: end the whole Live session.
      screen.getVideoTracks?.()[0]?.addEventListener?.('ended', () => { this.onError(Object.assign(new Error('screen share ended'), { code: 'screen_ended' })); });
    }
    this.setupAudio(mic);
    if (this.videoMode !== 'none') this.setupVideo(this.streams[1]);
    this.active = true;
  }

  setupAudio(stream) {
    const Ctx = globalThis.AudioContext || globalThis.webkitAudioContext;
    // 16 kHz is requested directly where supported; otherwise every block is resampled.
    let ctx;
    try { ctx = new Ctx({ sampleRate: 16000 }); } catch { ctx = new Ctx(); }
    this.audioContext = ctx;
    const source = ctx.createMediaStreamSource(stream);
    const processor = ctx.createScriptProcessor(4096, 1, 1);
    this.source = source;
    this.processor = processor;
    this.acc = new Pcm16kAccumulator((unit) => {
      if (!this.active) return;
      this.onUnit?.(unit);
    }, 16000);
    processor.onaudioprocess = (ev) => {
      if (!this.active) return;
      const input = ev.inputBuffer.getChannelData(0);
      this.acc.push(input, ctx.sampleRate || 16000);
    };
    source.connect(processor);
    // Some webviews only run the processor when it is connected to the destination; a zero-gain node keeps it silent.
    const mute = ctx.createGain();
    mute.gain.value = 0;
    processor.connect(mute);
    mute.connect(ctx.destination);
    if (ctx.state === 'suspended') ctx.resume?.();
  }

  setupVideo(stream) {
    const video = document.createElement('video');
    video.muted = true;
    video.playsInline = true;
    video.srcObject = stream;
    video.style.display = 'none';
    document.body.appendChild(video);
    void video.play?.().catch(() => {});
    const canvas = document.createElement('canvas');
    canvas.width = 640;
    canvas.height = 360;
    this.videoEl = video;
    this.canvas = canvas;
  }

  async graspFrame() {
    if (this.videoMode === 'none') return null;
    const video = this.videoEl;
    if (!video || !this.canvas || !video.videoWidth) return null;
    const c = this.canvas;
    const ratio = Math.min(c.width / video.videoWidth, c.height / video.videoHeight);
    const w = Math.max(1, Math.round(video.videoWidth * ratio));
    const h = Math.max(1, Math.round(video.videoHeight * ratio));
    const ctx = c.getContext('2d');
    ctx.drawImage(video, Math.round((c.width - w) / 2), Math.round((c.height - h) / 2), w, h);
    const blob = await new Promise((resolve) => c.toBlob(resolve, 'image/jpeg', 0.78));
    if (!blob) return null;
    const bytes = new Uint8Array(await blob.arrayBuffer());
    let binary = '';
    for (let i = 0; i < bytes.length; i += 0x8000) binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
    return btoa(binary);
  }

  stop() {
    this.active = false;
    this.micReady = false;
    for (const stream of this.streams) {
      for (const track of stream.getTracks?.() || []) {
        try { track.stop(); } catch { /* already ended */ }
      }
    }
    this.streams = [];
    try { this.processor?.disconnect?.(); } catch { /* already gone */ }
    try { this.source?.disconnect?.(); } catch { /* already gone */ }
    if (this.processor) this.processor.onaudioprocess = null;
    this.processor = null;
    this.source = null;
    if (this.audioContext) {
      try { const p = this.audioContext.close?.(); p?.catch?.(() => {}); } catch { /* already closed */ }
    }
    this.audioContext = null;
    if (this.videoEl) {
      try { this.videoEl.srcObject = null; this.videoEl.remove?.(); } catch { /* detached */ }
    }
    this.videoEl = null;
    this.canvas = null;
    this.videoMode = 'none';
    this.acc?.reset?.();
    this.acc = null;
  }
}

export function encodeUnitPayload(unit, frameBase64 = null) {
  // Kept here so tests can check the exact request shape without a browser.
  return frameBase64 ? { audio: unit, videoFrame: frameBase64 } : { audio: unit };
}
