// Software acoustic echo guard for Plinth Live.
//
// The browser is asked for echoCancellation, but WebView2/Edge does not reliably feed Web Audio
// playback into the browser's echo reference (and even when it does, the official CPM-o Desktop
// docs note that speakers plus a laptop microphone can leave enough of the model's own voice in the
// uplink to make MiniCPM-o stop answering). This guard works on the audio we actually send:
// playback PCM is timestamped by wall clock, the microphone is cleaned at 16 kHz with a short
// adaptive filter (delay search + NLMS + Geigel double-talk freeze, linear subtraction only so the
// user can still interrupt). Detection reports only a real leak: the cleaned residual is above the
// speech level and still explained by the playback reference (speaker audio getting past the guard).
// It never suppresses or gates near-end speech.

export const AEC_SAMPLE_RATE = 16000;
/** NLMS taps at 16 kHz: 512 = 32 ms, covering the direct echo and early reflections. */
export const FILTER_TAPS = 512;
/** Coarse delay search window in ms (covers output buffering, acoustic path and scheduling jitter). */
export const DELAY_SEARCH_MS = 250;
const DELAY_DECIM = 8;
/** Wall-clock indexed reference ring buffer (preroll + queue depth + delay search). */
export const REFERENCE_TIMELINE_SEC = 4;
/** Hard cap for queued future audio, so a producer that never pays attention to playback cannot grow memory. */
export const MAX_REFERENCE_TIMELINE_SEC = 30;
const SAMPLE_MS = 1000 / AEC_SAMPLE_RATE;
/** Speech level shared with the call's speech/barge-in checks: a residual must exceed this. */
export const SPEECH_RMS = 0.018;
/** Residual must stay strongly correlated with the playback reference to count as unhandled echo. */
const RESIDUAL_EXPLAINED_MIN = 0.75;
/** How far back to search when the canceller has not locked its own acoustic delay. */
const RESIDUAL_LAG_SEARCH_MS = 1000;
/** Clean residual audio (no unhandled leak) clears a leak mark after this long. */
const CLEAN_CLEAR_SAMPLES = AEC_SAMPLE_RATE / 2;

/** Linear resampling to the 16 kHz guard rate; the filter adapts to the resampled waveform. */
export function resampleTo16k(samples, srcRate) {
  if (!samples?.length) return new Float32Array(0);
  const input = samples instanceof Float32Array ? samples : Float32Array.from(samples);
  if (!(srcRate > 0) || srcRate === AEC_SAMPLE_RATE) return srcRate === AEC_SAMPLE_RATE ? Float32Array.from(input) : input;
  const ratio = srcRate / AEC_SAMPLE_RATE;
  const outLen = Math.max(0, Math.round(input.length / ratio));
  const out = new Float32Array(outLen);
  for (let i = 0; i < outLen; i += 1) {
    const pos = i * ratio;
    const j = Math.floor(pos);
    const frac = pos - j;
    const a = input[j] ?? 0;
    const b = input[Math.min(j + 1, input.length - 1)] ?? 0;
    out[i] = a * (1 - frac) + b * frac;
  }
  return out;
}

/** Max normalized correlation between a cleaned residual block and recent playback reference at
 *  lags up to RESIDUAL_LAG_SEARCH_MS. Runs only when the residual is above speech and the canceller
 *  has not already explained it, so ordinary handled echo never pays for the search. */
function residualTimelineMatch(timeline, startMs, cleaned, n) {
  if (!timeline?.started || !cleaned?.length) return { score: 0, active: false };
  const maxLag = Math.min(Math.round((RESIDUAL_LAG_SEARCH_MS / 1000) * AEC_SAMPLE_RATE), timeline.historySamples - n);
  const step = DELAY_DECIM;
  const len = Math.floor(n / step);
  if (maxLag < step || len < 4) return { score: 0, active: false };
  const span = timeline.read(startMs - maxLag * SAMPLE_MS, n + maxLag);
  let maxAbs = 0;
  for (let i = 0; i < span.length; i += 1) {
    const a = Math.abs(span[i] ?? 0);
    if (a > maxAbs) maxAbs = a;
  }
  const active = maxAbs > 1e-4;
  if (!active) return { score: 0, active };
  // Smooth with a short box before decimating so delays that fall between the 8-sample grid
  // points still correlate at the nearest grid lag; then refine at full resolution.
  const smooth = (src, length) => {
    const out = new Float32Array(length);
    let sum = 0;
    for (let i = 0; i < length; i += 1) {
      const v = src[i] ?? 0;
      sum += v;
      if (i >= step) sum -= src[i - step] ?? 0;
      out[i] = sum / Math.min(i + 1, step);
    }
    return out;
  };
  const smM = smooth(cleaned, n);
  const smR = smooth(span, span.length);
  let downE = 0;
  for (let i = 0; i < len; i += 1) {
    const v = smM[i * step] ?? 0;
    downE += v * v;
  }
  if (downE <= 1e-12) return { score: 0, active };
  let bestScore = 0;
  let bestLag = 0;
  for (let lag = 0; lag <= maxLag; lag += step) {
    let dot = 0;
    let refE = 0;
    const base = maxLag - lag;
    for (let i = 0; i < len; i += 1) {
      const m = smM[i * step] ?? 0;
      const r = smR[base + i * step] ?? 0;
      dot += m * r;
      refE += r * r;
    }
    if (refE > 1e-12) {
      const score = Math.abs(dot) / Math.sqrt(downE * refE);
      if (score > bestScore) { bestScore = score; bestLag = lag; }
    }
  }
  if (bestScore < 0.1) return { score: 0, active };
  // The coarse score only picks the lag: a smoothed high-frequency component must not count as
  // leakage when full-resolution correlation is low.
  let fullE = 0;
  for (let i = 0; i < n; i += 1) {
    const v = cleaned[i] ?? 0;
    fullE += v * v;
  }
  if (fullE <= 1e-12) return { score: 0, active };
  let refined = 0;
  const lo = Math.max(0, bestLag - step);
  const hi = Math.min(maxLag, bestLag + step);
  for (let lag = lo; lag <= hi; lag += 1) {
    let dot = 0;
    let refE = 0;
    const base = maxLag - lag;
    for (let i = 0; i < n; i += 1) {
      const r = span[base + i] ?? 0;
      dot += (cleaned[i] ?? 0) * r;
      refE += r * r;
    }
    if (refE > 1e-12) {
      const score = Math.abs(dot) / Math.sqrt(fullE * refE);
      if (score > refined) refined = score;
    }
  }
  return { score: refined, active };
}

/** Wall-clock indexed 16 kHz ring buffer: write at emit time, read at capture time; gaps read as 0. */
export class ReferenceTimeline {
  constructor(capacitySamples = AEC_SAMPLE_RATE * REFERENCE_TIMELINE_SEC, maxSamples = AEC_SAMPLE_RATE * MAX_REFERENCE_TIMELINE_SEC) {
    this.historySamples = Math.max(AEC_SAMPLE_RATE, Math.floor(capacitySamples));
    this.maxSamples = Math.max(this.historySamples, Math.floor(maxSamples));
    this.capacity = this.historySamples;
    this.buf = new Float32Array(this.capacity);
    this.epochMs = undefined;
    this.started = false;
    this.writtenStart = 0;
    this.writtenEnd = 0;
  }

  idxOf(ms) {
    if (this.epochMs === undefined) this.epochMs = ms;
    return Math.round((ms - this.epochMs) / SAMPLE_MS);
  }

  slot(index) {
    return ((index % this.capacity) + this.capacity) % this.capacity;
  }

  /** Grow the ring when queued future audio spans more than the current window (never drop unplayed audio). */
  growTo(needed) {
    if (needed <= this.capacity) return;
    let cap = this.capacity;
    while (cap < needed) cap *= 2;
    const next = new Float32Array(cap);
    for (let i = this.writtenStart; i < this.writtenEnd; i += 1) next[((i % cap) + cap) % cap] = this.buf[this.slot(i)];
    this.buf = next;
    this.capacity = cap;
  }

  write(samples, startMs) {
    if (!samples?.length) return;
    const start = this.idxOf(startMs);
    const end = start + samples.length;
    if (!this.started) {
      this.started = true;
      this.writtenStart = start;
      this.writtenEnd = start;
    }
    if (end - this.writtenStart > this.maxSamples) {
      // Keep the newest bounded window; samples beyond the cap are dropped oldest-first.
      this.writtenStart = Math.max(this.writtenStart, end - this.maxSamples);
      if (this.writtenEnd < this.writtenStart) this.writtenEnd = this.writtenStart;
    }
    if (start > this.writtenEnd) {
      const gap = start - this.writtenEnd;
      // A silence longer than the retained history makes the old window irrelevant; do not grow for it.
      if (gap > this.historySamples) {
        this.writtenStart = start;
        this.writtenEnd = start;
      } else {
        this.growTo(end - this.writtenStart);
        for (let i = this.writtenEnd; i < start; i += 1) this.buf[this.slot(i)] = 0;
      }
    }
    if (end <= this.writtenStart) return;
    this.growTo(end - this.writtenStart);
    const from = Math.max(start, this.writtenStart);
    for (let i = from; i < end; i += 1) this.buf[this.slot(i)] = samples[i - start] ?? 0;
    this.writtenEnd = Math.max(this.writtenEnd, end);
  }

  read(startMs, len) {
    const out = new Float32Array(Math.max(0, len));
    if (!this.started) return out;
    const start = this.idxOf(startMs);
    for (let k = 0; k < out.length; k += 1) {
      const idx = start + k;
      if (idx >= this.writtenStart && idx < this.writtenEnd) out[k] = this.buf[this.slot(idx)];
    }
    // Trim only behind the capture cursor; future queued audio stays intact however far ahead it was written.
    const keepFrom = Math.max(this.writtenStart, start - this.historySamples);
    if (keepFrom > this.writtenStart) this.writtenStart = Math.min(keepFrom, this.writtenEnd);
    return out;
  }

  truncateFrom(ms) {
    if (!this.started) return;
    this.writtenEnd = Math.min(this.writtenEnd, Math.max(this.writtenStart, this.idxOf(ms)));
  }

  latestMs() {
    return this.started ? this.epochMs + this.writtenEnd * SAMPLE_MS : undefined;
  }
}

export class EchoCanceller {
  constructor(options = {}) {
    this.taps = Math.max(16, Math.floor(options.taps ?? FILTER_TAPS));
    this.mu = options.stepSize !== undefined && options.stepSize > 0 ? Math.min(2, options.stepSize) : 0.5;
    this.eps = options.regularization !== undefined && options.regularization > 0 ? options.regularization : 1e-3;
    this.maxDelay = Math.max(0, Math.floor(options.maxDelaySamples ?? Math.round((DELAY_SEARCH_MS / 1000) * AEC_SAMPLE_RATE)));
    this.geigelT = options.geigelThreshold !== undefined && options.geigelThreshold > 0 ? options.geigelThreshold : 0.5;
    this.leak = options.leakage !== undefined && options.leakage >= 0 ? options.leakage : 1e-4;
    this.weights = new Float32Array(this.taps);
    this.histLen = this.maxDelay + this.taps + 4096;
    this.refHist = new Float32Array(this.histLen);
    this.pushed = 0;
    this.delay = 0;
    this.delayLocked = false;
    this.lastDiag = { doubleTalk: false, farActive: false, delaySamples: 0, erleDb: 0, echoRatio: 0, correlation: 0, residualRms: 0, residualCorrelation: 0 };
  }

  reset() {
    this.weights.fill(0);
    this.refHist.fill(0);
    this.pushed = 0;
    this.delay = 0;
    this.delayLocked = false;
    this.lastDiag = { doubleTalk: false, farActive: false, delaySamples: 0, erleDb: 0, echoRatio: 0, correlation: 0, residualRms: 0, residualCorrelation: 0 };
  }

  /** Flush old reference history when microphone processing is skipped (muted/bypassed). */
  forgetReferenceHistory() {
    this.refHist.fill(0);
    this.pushed = 0;
  }

  pushReference(ref) {
    const n = ref.length;
    if (n === 0) return;
    if (n >= this.histLen) this.refHist.set(ref.subarray(n - this.histLen));
    else {
      this.refHist.copyWithin(0, n);
      this.refHist.set(ref, this.histLen - n);
    }
    this.pushed += n;
  }

  diagnostics() {
    return { ...this.lastDiag };
  }

  /** Subtracts only the echo estimate correlated with the reference; near-end speech stays. */
  process(mic) {
    const n = mic.length;
    const out = new Float32Array(n);
    if (n === 0) return out;
    const base = this.histLen - n;
    let farMax = 0;
    for (let j = Math.max(0, base - this.maxDelay); j < this.histLen; j += 1) {
      const a = Math.abs(this.refHist[j] ?? 0);
      if (a > farMax) farMax = a;
    }
    const farActive = farMax > 1e-4;
    let nearMax = 0;
    let micE = 0;
    for (let i = 0; i < n; i += 1) {
      const d = mic[i] ?? 0;
      const a = Math.abs(d);
      if (a > nearMax) nearMax = a;
      micE += d * d;
    }
    let doubleTalk = farActive && nearMax > this.geigelT * farMax;
    let adapt = farActive && !doubleTalk;
    // Estimate the delay even during double talk when no path is locked yet: loud uncancelled echo
    // can look like double talk, and we still need its reference alignment to judge residual leakage.
    if (farActive && this.pushed >= this.maxDelay + this.taps && (adapt || !this.delayLocked)) {
      const lag = this.estimateDelay(mic, base);
      if (lag !== null) {
        this.delay = lag;
        this.delayLocked = true;
      }
    }
    // Without a confident echo path (correlation peak in the delay search) the microphone passes
    // through untouched: no noise amplification on muted/absent speakers or headphone-like outputs.
    if (!this.delayLocked) {
      out.set(mic);
      this.lastDiag = { doubleTalk, farActive, delaySamples: 0, erleDb: 0, echoRatio: 0, correlation: 0, residualRms: Math.sqrt(micE / n), residualCorrelation: 0 };
      return out;
    }
    const delay = this.delay;
    const w = this.weights;
    const taps = this.taps;
    const ref = this.refHist;
    // A loud direct echo (laptop speakers close to the microphone) can exceed the Geigel near-end
    // threshold and freeze adaptation forever. If the microphone is still tightly correlated with
    // the aligned reference, it is echo-dominant: adapt and cancel it instead of treating it as
    // double talk. Genuine near-end speech is uncorrelated and still freezes adaptation.
    if (doubleTalk) {
      let rawDot = 0;
      let rawRefE = 0;
      for (let i = 0; i < n; i += 1) {
        const r = ref[base + i - delay] ?? 0;
        rawDot += (mic[i] ?? 0) * r;
        rawRefE += r * r;
      }
      if (micE > 0 && rawRefE > 0 && Math.abs(rawDot) / Math.sqrt(micE * rawRefE) > 0.65) {
        doubleTalk = false;
        adapt = true;
      }
    }
    let errE = 0;
    let echoE = 0;
    let refE = 0;
    let dot = 0;
    let resDot = 0;
    for (let i = 0; i < n; i += 1) {
      const xEnd = base + i - delay;
      const xStart = xEnd - (taps - 1);
      let yhat = 0;
      let xNorm = 0;
      for (let k = 0; k < taps; k += 1) {
        const xi = ref[xStart + k] ?? 0;
        yhat += w[k] * xi;
        xNorm += xi * xi;
      }
      const d = mic[i] ?? 0;
      const e = d - yhat;
      out[i] = e;
      errE += e * e;
      echoE += yhat * yhat;
      const rAligned = ref[base + i - delay] ?? 0;
      refE += rAligned * rAligned;
      dot += d * rAligned;
      resDot += e * rAligned;
      if (adapt) {
        const g = (this.mu * e) / (xNorm + this.eps);
        const oneMinusLeak = 1 - this.leak;
        for (let k = 0; k < taps; k += 1) w[k] = w[k] * oneMinusLeak + g * (ref[xStart + k] ?? 0);
      }
    }
    this.lastDiag = {
      doubleTalk,
      farActive,
      delaySamples: delay,
      erleDb: errE > 0 && micE > 0 ? 10 * Math.log10(micE / errE) : 0,
      echoRatio: micE > 0 ? echoE / micE : 0,
      correlation: micE > 0 && refE > 0 ? Math.abs(dot) / Math.sqrt(micE * refE) : 0,
      residualRms: Math.sqrt(errE / n),
      residualCorrelation: errE > 0 && refE > 0 ? Math.abs(resDot) / Math.sqrt(errE * refE) : 0,
    };
    return out;
  }

  estimateDelay(mic, base) {
    const n = mic.length;
    const decim = DELAY_DECIM;
    const len = Math.floor(n / decim);
    if (len < 4) return null;
    const ref = this.refHist;
    // Smooth with a short box (8 samples) before decimating, so delays that fall between the
    // eight-sample grid still correlate at the nearest grid lag; then refine at full resolution.
    const boxSmooth = (src, start, length) => {
      const out = new Float32Array(length);
      let sum = 0;
      for (let i = 0; i < length; i += 1) {
        const v = src[start + i] ?? 0;
        sum += v;
        if (i >= decim) sum -= src[start + i - decim] ?? 0;
        out[i] = sum / Math.min(i + 1, decim);
      }
      return out;
    };
    const micS = boxSmooth(mic, 0, n);
    const refS = boxSmooth(ref, 0, this.histLen);
    let micE = 0;
    for (let p = 0; p < len; p += 1) micE += (micS[p * decim] ?? 0) ** 2;
    if (micE < 1e-9) return null;
    const scoreAt = (lag) => {
      let dot = 0;
      let re = 0;
      for (let p = 0; p < len; p += 1) {
        const r = refS[base + p * decim - lag] ?? 0;
        dot += (micS[p * decim] ?? 0) * r;
        re += r * r;
      }
      return re > 1e-9 ? Math.abs(dot) / Math.sqrt(micE * re) : 0;
    };
    let coarseLag = 0;
    let coarseScore = -1;
    const maxLagBlocks = Math.floor(this.maxDelay / decim);
    for (let lb = 0; lb <= maxLagBlocks; lb += 1) {
      const score = scoreAt(lb * decim);
      if (score > coarseScore) {
        coarseScore = score;
        coarseLag = lb * decim;
      }
    }
    if (coarseScore < 0.22) return null;
    // Full-resolution refinement around the coarse peak (covers every sub-grid phase).
    const fullScoreAt = (lag) => {
      let dot = 0;
      let me = 0;
      let re = 0;
      for (let i = 0; i < n; i += 1) {
        const m = mic[i] ?? 0;
        const r = ref[base + i - lag] ?? 0;
        dot += m * r;
        me += m * m;
        re += r * r;
      }
      return me > 1e-9 && re > 1e-9 ? Math.abs(dot) / Math.sqrt(me * re) : 0;
    };
    const lo = Math.max(0, coarseLag - decim);
    const hi = Math.min(this.maxDelay, coarseLag + decim);
    let bestLag = coarseLag;
    let bestScore = -1;
    for (let lag = lo; lag <= hi; lag += 1) {
      const score = fullScoreAt(lag);
      if (score > bestScore) {
        bestScore = score;
        bestLag = lag;
      }
    }
    if (bestScore < 0.22) return null;
    if (this.delayLocked && bestLag !== this.delay && fullScoreAt(this.delay) >= bestScore * 0.9) return this.delay;
    return bestLag;
  }
}

/**
 * Ties the playback reference and the microphone into one guard. `setActive(false)` bypasses
 * processing (headphones) and clears the filter; detection is reported through `onDetect` only
 * when speaker audio gets past the guard: the cleaned residual is above speech level and still
 * explained by the playback reference, so it can interrupt or start a turn.
 */
export class EchoGuard {
  constructor({ now = () => globalThis.performance?.now?.() ?? Date.now(), onDetect = () => {}, active = true, speechRms = SPEECH_RMS, ...options } = {}) {
    this.timeline = new ReferenceTimeline();
    this.canceller = new EchoCanceller(options);
    this.now = now;
    this.onDetect = onDetect;
    this.active = !!active;
    this.speechRms = speechRms > 0 ? speechRms : SPEECH_RMS;
    this.detected = false;
    this.refCursorMs = undefined;
    this.leakBlocks = 0;
    this.cleanBlocks = 0;
    this.cleanSamples = 0;
    this.recentBlocks = [];
  }

  setActive(active) {
    const next = !!active;
    if (this.active === next) return;
    this.active = next;
    this.canceller.reset();
    this.leakBlocks = 0;
    this.cleanBlocks = 0;
    this.cleanSamples = 0;
    this.recentBlocks = [];
    if (!next) this.setDetected(false);
  }

  setDetected(value) {
    const next = !!value;
    if (this.detected === next) return;
    this.detected = next;
    try { this.onDetect(next); } catch { /* UI listener must not break audio */ }
  }

  onReference(samples, sampleRate, emitStartMs) {
    // Keep bounded references even while bypassed (headphones): if speakers are chosen mid-reply, the
    // already queued playback moves to them and the newly active guard still has its reference.
    if (!samples?.length) return;
    if (this.timeline.epochMs === undefined) this.timeline.epochMs = emitStartMs;
    this.timeline.write(resampleTo16k(samples, sampleRate || 24000), emitStartMs);
  }

  onReferenceClear(atMs) {
    this.timeline.truncateFrom(atMs ?? this.now());
  }

  /** Advance the reference window while muted without adapting or synthesizing uplink audio. */
  dropBefore(nowMs) {
    // Old reference history must not survive a skipped interval: on resume the learned filter
    // would otherwise subtract pre-mute playback samples from fresh microphone audio.
    this.canceller.forgetReferenceHistory();
    this.leakBlocks = 0;
    this.cleanBlocks = 0;
    this.cleanSamples = 0;
    this.recentBlocks = [];
    this.setDetected(false);
    if (!this.timeline.started) return;
    const idx = this.timeline.idxOf(nowMs);
    const keepFrom = Math.max(this.timeline.writtenStart, idx - this.timeline.historySamples);
    if (keepFrom > this.timeline.writtenStart) this.timeline.writtenStart = Math.min(keepFrom, this.timeline.writtenEnd);
    this.refCursorMs = undefined;
  }

  processMic(samples, arrivalMs) {
    if (!samples?.length) return samples;
    if (!this.active) {
      this.dropBefore(arrivalMs ?? this.now());
      return samples;
    }
    const n = samples.length;
    const end = arrivalMs ?? this.now();
    const span = (n / AEC_SAMPLE_RATE) * 1000;
    let startMs = end - span;
    if (this.refCursorMs !== undefined && Math.abs(startMs - this.refCursorMs) < span) startMs = this.refCursorMs;
    const ref = this.timeline.read(startMs, n);
    this.refCursorMs = startMs + span;
    this.canceller.pushReference(ref);
    const cleaned = this.canceller.process(samples);
    // Detection: only residual speaker audio that got past the guard counts. It must be above the
    // speech level (so it can interrupt or start a turn) and still explained by the playback
    // reference (strong residual correlation), not merely echo that the filter removed.
    const d = this.canceller.diagnostics();
    const residualRms = d.residualRms ?? Math.sqrt(cleaned.reduce((sum, v) => sum + v * v, 0) / n);
    let explained = d.residualCorrelation || 0;
    let referenceActive = d.farActive;
    if (residualRms > this.speechRms && this.timeline.started && (!referenceActive || explained < RESIDUAL_EXPLAINED_MIN)) {
      const match = residualTimelineMatch(this.timeline, startMs, cleaned, n);
      referenceActive = referenceActive || match.active;
      if (match.score > explained) {
        explained = match.score;
        if (this.canceller.lastDiag) this.canceller.lastDiag.residualCorrelation = explained;
      }
    }
    const realLeak = referenceActive && residualRms > this.speechRms && explained >= RESIDUAL_EXPLAINED_MIN;
    if (realLeak) {
      this.leakBlocks += 1;
      this.cleanBlocks = 0;
      this.cleanSamples = 0;
      if (this.leakBlocks >= 2) this.setDetected(true);
    } else {
      this.leakBlocks = 0;
      this.cleanBlocks += 1;
      this.cleanSamples += n;
      if (this.detected && this.cleanSamples >= CLEAN_CLEAR_SAMPLES) this.setDetected(false);
    }
    this.recentBlocks.push({ endMs: end, durationMs: (n / AEC_SAMPLE_RATE) * 1000, residualRms, explained, referenceActive });
    if (this.recentBlocks.length > 16) this.recentBlocks.shift();
    return cleaned;
  }

  /** Recent blocks whose residual is above the floor, with their time span and echo correlation. */
  recentEchoSpans(atMs, { windowMs = 2400, minRms = this.speechRms * 0.5 } = {}) {
    const from = atMs - windowMs;
    const spans = [];
    for (const block of this.recentBlocks) {
      if (block.endMs < from || !block.referenceActive || block.residualRms < minRms) continue;
      const durationMs = block.durationMs || 256;
      const startMs = block.endMs - durationMs;
      if (startMs >= atMs) continue;
      spans.push({
        startMs,
        endMs: block.endMs,
        correlation: block.explained || 0,
        active: true,
      });
    }
    return spans;
  }

  /** How much of the recent residual audio is explained by playback reference (for barge/gate decisions). */
  explanationForWindow(atMs, { windowMs = 1200, minRms = this.speechRms * 0.5 } = {}) {
    const from = atMs - windowMs;
    let weight = 0;
    let explainedEnergy = 0;
    let active = false;
    let residualRms = 0;
    let blocks = 0;
    for (const block of this.recentBlocks) {
      if (block.endMs < from) continue;
      if (block.referenceActive) active = true;
      if (block.residualRms < minRms) continue;
      const w = block.residualRms * block.residualRms;
      weight += w;
      explainedEnergy += w * (block.explained || 0);
      if (block.residualRms > residualRms) residualRms = block.residualRms;
      blocks += 1;
    }
    return { active, correlation: weight > 0 ? explainedEnergy / weight : 0, residualRms, blocks };
  }

  diagnostics() {
    return this.canceller.diagnostics();
  }

  reset() {
    this.timeline = new ReferenceTimeline();
    this.canceller.reset();
    this.refCursorMs = undefined;
    this.leakBlocks = 0;
    this.cleanBlocks = 0;
    this.cleanSamples = 0;
    this.recentBlocks = [];
    this.setDetected(false);
  }

  /** Forget the learned acoustic path after a device switch; the reference timeline stays. */
  resetFilter() {
    this.canceller.reset();
    this.leakBlocks = 0;
    this.cleanBlocks = 0;
    this.cleanSamples = 0;
    this.recentBlocks = [];
    this.setDetected(false);
  }
}
