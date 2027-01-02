// Decides whether the residual microphone unit is real user speech that may interrupt playback.
// Loudness alone is never enough: sustained, speech-like frames are required, and residual audio
// explained by the playback reference (speaker echo, even when the guard cannot cancel it) is
// never treated as a user barge-in. While the model is speaking, the call also uses this decision
// to send silence instead of leaked audio to the model.

const DEFAULT_FRAME_MS = 20;
const DEFAULT_SPEECH_RMS = 0.02;
const DEFAULT_MIN_RUN_MS = 240;
const DEFAULT_MAX_GAP_MS = 140;
const DEFAULT_LATCH_RESET_MS = 400;
const DEFAULT_MIN_VARIATION = 0.12;
const DEFAULT_ECHO_CORRELATION = 0.7;
const MIN_PITCH_HZ = 80;
const MAX_PITCH_HZ = 400;

/** Frame features used by the barge decision. Pure and deterministic for node tests. */
export function analyzeFrame(frame, sampleRate = 16000, minRms = DEFAULT_SPEECH_RMS) {
  const n = frame?.length || 0;
  if (n < 16) return { speechLike: false, rms: 0, zcr: 0, tilt: 0, pitch: 0 };
  let sum = 0;
  for (let i = 0; i < n; i += 1) {
    const v = frame[i] ?? 0;
    sum += v * v;
  }
  const rms = Math.sqrt(sum / n);
  if (rms < minRms) return { speechLike: false, rms, zcr: 0, tilt: 0, pitch: 0 };
  let crossings = 0;
  let diffE = 0;
  for (let i = 0; i < n; i += 1) {
    const v = frame[i] ?? 0;
    if (i > 0) {
      const prev = frame[i - 1] ?? 0;
      if ((v >= 0) !== (prev >= 0)) crossings += 1;
      const d = v - prev;
      diffE += d * d;
    }
  }
  const zcr = crossings / Math.max(1, n - 1);
  const tilt = Math.sqrt(diffE / Math.max(1, n - 1)) / Math.max(rms, 1e-9);
  // Normalized autocorrelation peak in the voiced pitch range.
  const maxLag = Math.min(Math.floor(sampleRate / MIN_PITCH_HZ), Math.floor((n - 1) / 2));
  const minLag = Math.max(2, Math.floor(sampleRate / MAX_PITCH_HZ));
  let best = 0;
  let pitch = 0;
  if (maxLag > minLag) {
    for (let lag = minLag; lag <= maxLag; lag += 1) {
      let dot = 0;
      let e0 = 0;
      let e1 = 0;
      for (let i = 0; i + lag < n; i += 1) {
        const a = frame[i] ?? 0;
        const b = frame[i + lag] ?? 0;
        dot += a * b;
        e0 += a * a;
        e1 += b * b;
      }
      const score = e0 > 1e-12 && e1 > 1e-12 ? Math.abs(dot) / Math.sqrt(e0 * e1) : 0;
      if (score > best) { best = score; pitch = sampleRate / lag; }
    }
  }
  const speechLike = zcr >= 0.005 && zcr <= 0.35 && tilt >= 0.02 && tilt <= 0.9 && best >= 0.4;
  return { speechLike, rms, zcr, tilt, pitch, periodicity: best };
}

/** Analyzes one 16 kHz unit (usually 1 s) with fixed consecutive frames. */
export function analyzeUnit(unit, sampleRate = 16000, frameMs = DEFAULT_FRAME_MS, minRms = DEFAULT_SPEECH_RMS) {
  const frameLen = Math.max(16, Math.round((sampleRate * frameMs) / 1000));
  const frames = Math.floor((unit?.length || 0) / frameLen);
  const rms = unitRms(unit);
  let speechFrames = 0;
  for (let i = 0; i < frames; i += 1) {
    const frame = unit.subarray(i * frameLen, (i + 1) * frameLen);
    if (analyzeFrame(frame, sampleRate, minRms).speechLike) speechFrames += 1;
  }
  return { rms, frames, speechFrames, speechMs: (speechFrames * frameLen * 1000) / sampleRate };
}

export function unitRms(unit) {
  if (!unit?.length) return 0;
  let sum = 0;
  for (let i = 0; i < unit.length; i += 1) sum += (unit[i] ?? 0) ** 2;
  return Math.sqrt(sum / unit.length);
}

/** Joins the held gated units with the current one, starting shortly before the accepted speech run. */
export function collectSpeechAudio(history, unit, atMs, speechStartMs, { sampleRate = 16000, prerollMs = 40, maxMs = 3000 } = {}) {
  const entries = [...(history || []), { endMs: atMs, samples: unit }]
    .filter((entry) => entry?.samples?.length)
    .sort((a, b) => a.endMs - b.endMs);
  if (!entries.length) return new Float32Array(0);
  const endMs = entries[entries.length - 1].endMs;
  const startMs = Math.max(endMs - maxMs, (Number.isFinite(speechStartMs) ? speechStartMs : endMs) - prerollMs);
  const chunks = [];
  let total = 0;
  for (const entry of entries) {
    const durationMs = (entry.samples.length * 1000) / sampleRate;
    const entryStart = entry.endMs - durationMs;
    if (entry.endMs <= startMs) continue;
    const fromSample = Math.max(0, Math.floor(((Math.max(startMs, entryStart) - entryStart) * sampleRate) / 1000));
    if (fromSample >= entry.samples.length) continue;
    const slice = entry.samples.subarray(fromSample);
    chunks.push(slice);
    total += slice.length;
  }
  const out = new Float32Array(total);
  let offset = 0;
  for (const chunk of chunks) {
    out.set(chunk, offset);
    offset += chunk.length;
  }
  return out;
}

/** Keeps every engine append at one 16 kHz second: a partial barge-in onset is carried forward and
 *  joined with following captured samples instead of inserting padded silence. */
export class UplinkPacker {
  constructor(rate = 16000) {
    this.rate = rate;
    this.pending = new Float32Array(0);
  }

  get pendingSamples() {
    return this.pending.length;
  }

  reset() {
    this.pending = new Float32Array(0);
  }

  /** Queue samples and return every complete one-second unit now available. */
  push(samples) {
    if (!samples?.length) return [];
    let joined;
    if (!this.pending.length) joined = samples;
    else {
      joined = new Float32Array(this.pending.length + samples.length);
      joined.set(this.pending, 0);
      joined.set(samples, this.pending.length);
    }
    const chunks = [];
    let offset = 0;
    while (offset + this.rate <= joined.length) {
      chunks.push(joined.subarray(offset, offset + this.rate));
      offset += this.rate;
    }
    this.pending = offset < joined.length ? joined.slice(offset) : new Float32Array(0);
    return chunks;
  }
}

export class BargeGate {
  constructor(options = {}) {
    this.sampleRate = options.sampleRate > 0 ? options.sampleRate : 16000;
    this.frameMs = options.frameMs > 0 ? options.frameMs : DEFAULT_FRAME_MS;
    this.speechRms = options.speechRms > 0 ? options.speechRms : DEFAULT_SPEECH_RMS;
    this.minRunMs = options.minRunMs > 0 ? options.minRunMs : DEFAULT_MIN_RUN_MS;
    this.maxGapMs = options.maxGapMs > 0 ? options.maxGapMs : DEFAULT_MAX_GAP_MS;
    this.latchResetMs = options.latchResetMs > 0 ? options.latchResetMs : DEFAULT_LATCH_RESET_MS;
    this.minVariation = options.minVariation > 0 ? options.minVariation : DEFAULT_MIN_VARIATION;
    this.echoCorrelation = options.echoCorrelation > 0 ? options.echoCorrelation : DEFAULT_ECHO_CORRELATION;
    this.reset();
  }

  reset() {
    this.runStart = null;
    this.runEnd = null;
    this.runSum = 0;
    this.runSumSq = 0;
    this.runFrames = 0;
    this.latched = false;
  }

  /**
   * @param {Float32Array} unit cleaned residual audio
   * @param {{atMs?: number, playbackActive?: boolean, echoReferenceActive?: boolean, echoCorrelation?: number, silent?: boolean}} ctx
   * @returns {{barge: boolean, sendAudio: boolean, gated: boolean, speechLike: boolean, speechMs: number, level: number, echoExplained: boolean}}
   */
  update(unit, ctx = {}) {
    const sr = this.sampleRate;
    const n = unit?.length || 0;
    const atMs = Number.isFinite(ctx.atMs) ? ctx.atMs : 0;
    const frameLen = Math.max(16, Math.round((sr * this.frameMs) / 1000));
    const frameMs = (frameLen * 1000) / sr;
    const unitMs = (n * 1000) / sr;
    const unitStart = atMs - unitMs;
    const playbackActive = !!ctx.playbackActive;
    const echoGuarded = ctx.echoGuarded !== false;
    const echoCorr = Math.max(0, Math.min(1, Number(ctx.echoCorrelation) || 0));
    const hasSpans = Array.isArray(ctx.echoSpans);
    const echoSpans = hasSpans ? ctx.echoSpans : [];
    const legacyEchoExplained = !hasSpans && !!ctx.echoReferenceActive && echoCorr >= this.echoCorrelation;
    const unitEchoExplained = echoSpans.some((span) => span?.active && (Number(span.correlation) || 0) >= this.echoCorrelation
      && span.endMs > unitStart && span.startMs < atMs);
    const echoExplained = hasSpans ? unitEchoExplained : legacyEchoExplained;
    const frameEchoExplained = (start, end) => legacyEchoExplained
      || echoSpans.some((span) => span?.active && (Number(span.correlation) || 0) >= this.echoCorrelation && span.endMs > start && span.startMs < end);
    const level = unitRms(unit);
    if (ctx.silent) {
      this.runStart = null;
      this.runEnd = null;
      this.runSum = 0;
      this.runSumSq = 0;
      this.runFrames = 0;
      this.latched = false;
    }
    const gapBefore = this.runEnd !== null ? unitStart - this.runEnd : Infinity;
    if (gapBefore > this.maxGapMs) {
      this.runStart = null;
      this.runEnd = null;
      this.runSum = 0;
      this.runSumSq = 0;
      this.runFrames = 0;
    }
    if (gapBefore > this.latchResetMs) this.latched = false;
    let barge = false;
    let speechFrames = 0;
    let qualifiedSpeechStartMs = null;
    const frames = Math.floor(n / frameLen);
    if (!ctx.silent && n > 0) {
      for (let i = 0; i < frames; i += 1) {
        const start = unitStart + i * frameMs;
        const end = start + frameMs;
        if (frameEchoExplained(start, end)) continue;
        const frame = unit.subarray(i * frameLen, (i + 1) * frameLen);
        const f = analyzeFrame(frame, sr, this.speechRms);
        if (!f.speechLike) continue;
        speechFrames += 1;
        const gap = this.runEnd !== null ? start - this.runEnd : Infinity;
        if (gap > this.latchResetMs) this.latched = false;
        if (this.runEnd !== null && gap <= this.maxGapMs) this.runEnd = end;
        else {
          this.runStart = start;
          this.runEnd = end;
          this.runSum = 0;
          this.runSumSq = 0;
          this.runFrames = 0;
        }
        this.runSum += f.rms;
        this.runSumSq += f.rms * f.rms;
        this.runFrames += 1;
        const mean = this.runSum / this.runFrames;
        const variation = mean > 1e-9 ? Math.sqrt(Math.max(0, this.runSumSq / this.runFrames - mean * mean)) / mean : 0;
        if (this.runEnd - this.runStart >= this.minRunMs && variation >= this.minVariation) {
          if (qualifiedSpeechStartMs === null) qualifiedSpeechStartMs = this.runStart;
          if (!this.latched && playbackActive) {
            this.latched = true;
            barge = true;
          }
        }
      }
    }
    const speechMs = this.runEnd !== null && this.runStart !== null ? Math.max(0, this.runEnd - this.runStart) : 0;
    const speechLike = speechFrames > 0;
    const meanRms = this.runFrames > 0 ? this.runSum / this.runFrames : 0;
    const variation = this.runFrames > 0 && meanRms > 1e-9 ? Math.sqrt(Math.max(0, this.runSumSq / this.runFrames - meanRms * meanRms)) / meanRms : 0;
    // While the model is playing (or its reference is strongly explaining a residual tail) the
    // uplink carries silence unless real user speech was accepted as a barge-in.
    const echoTail = !playbackActive && echoExplained && qualifiedSpeechStartMs === null;
    const gated = echoGuarded && (playbackActive || echoTail) && !barge;
    return {
      barge,
      sendAudio: !gated,
      gated,
      speechLike,
      speechMs,
      variation,
      level,
      echoExplained,
      echoCorrelation: echoCorr,
      speechStartMs: qualifiedSpeechStartMs,
    };
  }
}
