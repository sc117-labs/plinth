// Queued in-memory Web Audio playback of 24 kHz float32 PCM chunks from the local engine.
// No media element or blob URL is created; the production CSP needs no media-src exception.
// `clear()` stops every queued/playing source at once, which is the audio half of a barge-in.

export function createLivePlayback({ createContext, sampleRate = 24000 } = {}) {
  let context = null;
  let nextTime = 0;
  let destroyed = false;
  const sources = new Set();

  const ensureContext = () => {
    if (destroyed) throw new Error('The Live player was destroyed');
    if (!context) {
      const Ctx = createContext || globalThis.AudioContext || globalThis.webkitAudioContext;
      if (!Ctx) throw new Error('Web Audio is unavailable in this webview');
      context = new Ctx({ sampleRate });
    }
    return context;
  };

  const drop = (source) => {
    if (!sources.delete(source)) return;
    try { source.onended = null; } catch { /* detached */ }
    try { source.stop(); } catch { /* already stopped */ }
    try { source.disconnect(); } catch { /* already disconnected */ }
  };

  return {
    get usesAudioElement() { return false; },
    get queued() { return sources.size; },
    get playing() { return sources.size > 0; },

    async prepare() {
      if (destroyed) return;
      try {
        const ctx = ensureContext();
        if (ctx.state === 'suspended') await ctx.resume?.();
      } catch { /* enqueue reports the refusal */ }
    },

    async enqueue(samples) {
      if (destroyed) throw new Error('The Live player was destroyed');
      if (!samples || !samples.length) return false;
      const ctx = ensureContext();
      if (ctx.state === 'suspended') await ctx.resume?.();
      if (destroyed) return false;
      const buffer = ctx.createBuffer(1, samples.length, sampleRate);
      buffer.copyToChannel(samples, 0);
      const source = ctx.createBufferSource();
      source.buffer = buffer;
      source.connect(ctx.destination);
      const now = ctx.currentTime || 0;
      const start = Math.max(now + 0.01, nextTime || 0);
      nextTime = start + buffer.duration;
      sources.add(source);
      source.onended = () => {
        sources.delete(source);
        try { source.disconnect(); } catch { /* already gone */ }
        if (!sources.size) nextTime = 0;
      };
      source.start(start);
      return true;
    },

    clear() {
      for (const source of [...sources]) drop(source);
      sources.clear();
      nextTime = 0;
      return true;
    },

    stop() {
      return this.clear();
    },

    destroy() {
      if (destroyed) return;
      destroyed = true;
      this.clear();
      const ctx = context;
      context = null;
      if (ctx) {
        try { const p = ctx.close?.(); p?.catch?.(() => {}); } catch { /* already closed */ }
      }
    },
  };
}
