// Queued in-memory Web Audio playback of 24 kHz float32 PCM chunks from the local engine.
// No media element or blob URL is created; the production CSP needs no media-src exception.
// `clear()` stops every queued/playing source at once, which is the audio half of a barge-in.
// Every enqueue also carries an epoch: a clear()/destroy() while resume() or the decoder promise is
// pending makes that late enqueue return false so old audio can never start after a barge-in.
// Playback reports the exact PCM and wall-clock start time to the echo guard, and can move the
// AudioContext output with setSinkId so the chosen speaker/headphones (and Chromium's AEC
// reference) follow the selection without restarting the call.

import { analyserLevel } from './protocol.js';

export function createLivePlayback({
  createContext,
  sampleRate = 24000,
  onReference = null,
  onReferenceClear = null,
  onSinkError = null,
} = {}) {
  let context = null;
  let analyser = null;
  let nextTime = 0;
  let destroyed = false;
  let epoch = 0;
  let sinkId = '';
  let sinkPending = null;
  let sinkTicket = 0;
  let clockAnchor = null;
  const sources = new Set();
  let referenceHandlers = { onReference, onReferenceClear };

  const nowMs = () => globalThis.performance?.now?.() ?? Date.now();
  const wallClockFor = (ctx, contextTime) => {
    try {
      const ts = ctx.getOutputTimestamp?.();
      if (ts && Number(ts.contextTime) > 0 && Number(ts.performanceTime) > 0) {
        return Number(ts.performanceTime) + (contextTime - Number(ts.contextTime)) * 1000;
      }
    } catch { /* fall back to the anchor below */ }
    const perf = nowMs();
    const ctxNow = Number(ctx.currentTime) || 0;
    if (!clockAnchor) clockAnchor = { perf, ctx: ctxNow };
    return clockAnchor.perf + (contextTime - clockAnchor.ctx) * 1000;
  };

  /** Replies go through an analyser so the orb can move with the voice. */
  const output = (ctx) => {
    if (analyser) return analyser;
    if (!ctx.createAnalyser) return ctx.destination;
    analyser = ctx.createAnalyser();
    analyser.fftSize = 1024;
    analyser.connect(ctx.destination);
    return analyser;
  };

  const applySink = async (ctx, ticket = sinkTicket) => {
    if (!sinkId || typeof ctx.setSinkId !== 'function') return true;
    const wanted = sinkId;
    try {
      await ctx.setSinkId(wanted);
      return true;
    } catch (error) {
      // A stale attempt must not clear or report against a newer speaker choice.
      if (ticket !== sinkTicket || wanted !== sinkId) return true;
      // A vanished or refused output falls back to the system default; the call keeps playing.
      if (wanted !== '') {
        sinkId = '';
        try { await ctx.setSinkId(''); } catch { /* stay on the system default */ }
        if (ticket !== sinkTicket) return true;
        try { onSinkError?.(wanted, error); } catch { /* listener must not break playback */ }
      }
      return false;
    }
  };

  const ensureContext = () => {
    if (destroyed) throw new Error('The Live player was destroyed');
    if (!context) {
      const Ctx = createContext || globalThis.AudioContext || globalThis.webkitAudioContext;
      if (!Ctx) throw new Error('Web Audio is unavailable in this webview');
      context = new Ctx({ sampleRate });
      clockAnchor = null;
      if (sinkId) sinkPending = applySink(context, sinkTicket);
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
    get sinkId() { return sinkId; },

    level() { return sources.size ? analyserLevel(analyser) : 0; },

    /** The audio output currently selected for this player ('' = system default). */
    supportsSink() {
      const ctx = context;
      if (ctx) return typeof ctx.setSinkId === 'function';
      const Ctx = createContext || globalThis.AudioContext || globalThis.webkitAudioContext;
      return !!Ctx && typeof Ctx.prototype?.setSinkId === 'function';
    },

    setReferenceHandlers(handlers = {}) {
      referenceHandlers = { ...referenceHandlers, ...handlers };
    },

    async prepare() {
      if (destroyed) return;
      try {
        const ctx = ensureContext();
        if (sinkPending) await sinkPending;
        if (ctx.state === 'suspended') await ctx.resume?.();
      } catch { /* enqueue reports the refusal */ }
    },

    /** Changes the output device on the live context: queued/playing replies keep going. */
    async setSinkId(id) {
      const wanted = id || '';
      const ticket = ++sinkTicket;
      sinkId = wanted;
      if (!context) return true;
      if (typeof context.setSinkId !== 'function') return false;
      const ctx = context;
      const run = (async () => {
        if (wanted === '') {
          try {
            await ctx.setSinkId('');
            return true;
          } catch (error) {
            if (ticket !== sinkTicket) return true;
            try { onSinkError?.('', error); } catch { /* ignore */ }
            return false;
          }
        }
        return applySink(ctx, ticket);
      })();
      sinkPending = run;
      try {
        return await run;
      } finally {
        if (sinkPending === run) sinkPending = null;
      }
    },

    async enqueue(samples) {
      if (destroyed) throw new Error('The Live player was destroyed');
      if (!samples || !samples.length) return false;
      const ctx = ensureContext();
      const mine = epoch;
      while (sinkPending) {
        const pending = sinkPending;
        try { await pending; } catch { /* applySink handles failures */ }
        if (destroyed || epoch !== mine || context !== ctx) return false;
        if (sinkPending === pending) break;
      }
      if (ctx.state === 'suspended') {
        try { await ctx.resume?.(); } catch (error) {
          if (destroyed || epoch !== mine) return false;
          throw error;
        }
      }
      // A barge-in (clear) or destroy can happen while resume() is pending; never start the old chunk.
      if (destroyed || epoch !== mine || context !== ctx) return false;
      const buffer = ctx.createBuffer(1, samples.length, sampleRate);
      buffer.copyToChannel(samples, 0);
      const source = ctx.createBufferSource();
      source.buffer = buffer;
      source.connect(output(ctx));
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
      try {
        referenceHandlers.onReference?.(samples, sampleRate, wallClockFor(ctx, start));
      } catch { /* echo guard must not break playback */ }
      return true;
    },

    clear() {
      epoch += 1;
      const ctx = context;
      if (ctx) {
        try { referenceHandlers.onReferenceClear?.(wallClockFor(ctx, ctx.currentTime || 0)); } catch { /* ignore */ }
      }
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
      epoch += 1;
      const ctxNow = context;
      if (ctxNow) {
        try { referenceHandlers.onReferenceClear?.(wallClockFor(ctxNow, ctxNow.currentTime || 0)); } catch { /* ignore */ }
      }
      for (const source of [...sources]) drop(source);
      sources.clear();
      nextTime = 0;
      sinkPending = null;
      sinkTicket += 1;
      const ctx = context;
      context = null;
      analyser = null;
      clockAnchor = null;
      if (ctx) {
        try { const p = ctx.close?.(); p?.catch?.(() => {}); } catch { /* already closed */ }
      }
    },
  };
}
