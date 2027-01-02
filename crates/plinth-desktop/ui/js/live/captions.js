// Live captions without a scrollbar. The caption keeps only its latest lines: every grapheme is a
// span in one track, the track slides up as new lines arrive, and the oldest visible characters
// fade out one by one in reading order before they leave the viewport. Newly arrived characters
// fade in one by one when they appear while existing characters are never reset or replayed.
// Lines above the viewport are dropped from the DOM and their measurements while the full text
// stays in the transcript sheet (记录), so a long answer keeps only the visible lines in memory
// and per-frame work. No CSS scroll container is used, so there is never a scrollbar beside it.

/** Splits text into grapheme clusters, so CJK, emoji and accented Latin characters stay whole. */
export function splitCaptionGraphemes(text) {
  const value = String(text ?? '');
  if (!value) return [];
  try {
    if (typeof Intl !== 'undefined' && typeof Intl.Segmenter === 'function') {
      return [...new Intl.Segmenter(undefined, { granularity: 'grapheme' }).segment(value)].map((part) => part.segment);
    }
  } catch { /* fall back to code points */ }
  return [...value];
}

/**
 * Opacity of one character while the visible lines overflow: line 0 is the oldest visible line
 * and fades from 0 at its left edge to 1 at its right edge; every newer line is already fully
 * opaque. With 2 or more visible lines the newest line is always fully readable. Pure, so node
 * tests can check the fade maths without a browser.
 */
export function captionCharOpacity({ lineIndex, xFraction, overflow, lineHeight, active }) {
  const fading = active === undefined ? Number(overflow) > 0.5 : !!active;
  if (!fading || !(Number(lineHeight) > 0)) return 1;
  const x = Math.max(0, Math.min(1, Number(xFraction) || 0));
  const t = ((Number(lineIndex) || 0) * lineHeight - (Number(overflow) || 0)) / lineHeight + x;
  return Math.max(0, Math.min(1, t));
}

export const CAPTION_REVEAL_MS = 160;
export const CAPTION_REVEAL_TOTAL_MS = 380;
export const CAPTION_REVEAL_STAGGER_MAX = 24;

/**
 * Stagger for a batch of newly arrived graphemes so the whole chunk finishes fading in within
 * about 400 ms even when a large delta arrives at once. Pure.
 */
export function captionRevealTiming(count) {
  const n = Math.max(1, Math.trunc(Number(count) || 1));
  const stagger = n <= 1
    ? 0
    : Math.min(CAPTION_REVEAL_STAGGER_MAX, Math.max(0, (CAPTION_REVEAL_TOTAL_MS - CAPTION_REVEAL_MS) / (n - 1)));
  return { duration: CAPTION_REVEAL_MS, stagger };
}

/** Fade-in opacity of one character from its reveal start to end. Pure. */
export function captionRevealOpacity(now, start, end) {
  if (!(Number.isFinite(start) && Number.isFinite(end)) || !(end > start)) return 1;
  if (now <= start) return 0;
  if (now >= end) return 1;
  return (now - start) / (end - start);
}

function nowMs() {
  return globalThis.performance?.now?.() ?? Date.now();
}

function parseMs(value, fallback) {
  const m = /(-?[\d.]+)\s*(ms|s)\b/i.exec(String(value || ''));
  if (!m) return fallback;
  const n = Number(m[1]);
  return m[2].toLowerCase() === 's' ? n * 1000 : n;
}

function styleOf(node) {
  const win = node?.ownerDocument?.defaultView || globalThis.window;
  return win?.getComputedStyle ? win.getComputedStyle(node) : null;
}

const REVEALED = -Infinity;

function placeholderMetric(revealStart = REVEALED, revealEnd = REVEALED) {
  return { top: 0, left: 0, width: 0, height: 0, lineIndex: 0, opacity: -1, revealStart, revealEnd };
}

/**
 * Owns the caption DOM and its fade/slide animation for one Live page. `update` is safe to call on
 * every refresh: an unchanged caption is a no-op, streamed text appends in place, only a replaced
 * caption rebuilds its spans, existing reveals are preserved across final-transcript replacement,
 * pruning and resize, and old lines are pruned after they leave the visible viewport.
 */
export function createCaptionView() {
  let el = null;
  let track = null;
  let textEl = null;
  let caretEl = null;
  let text = '';
  let classes = '';
  let caret = false;
  let spans = [];
  let metrics = [];
  let lineBounds = new Map();
  let lineHeight = 0;
  let maxHeight = 0;
  let width = 0;
  let overflowing = false;
  let overflow = 0;
  let targetOverflow = 0;
  let raf = 0;
  let slideActive = false;
  let animFrom = 0;
  let animTo = 0;
  let animStart = 0;
  let animDur = 0;
  let reduced = false;
  let destroyed = false;

  function cancelFrame() {
    if (raf) {
      try { globalThis.cancelAnimationFrame?.(raf); } catch { /* detached */ }
      raf = 0;
    }
  }

  function stopSlide() {
    slideActive = false;
    animDur = 0;
  }

  function reset() {
    cancelFrame();
    stopSlide();
    spans = [];
    metrics = [];
    lineBounds.clear();
    track = null;
    textEl = null;
    caretEl = null;
    text = '';
    classes = '';
    caret = false;
    lineHeight = 0;
    maxHeight = 0;
    width = 0;
    overflowing = false;
    overflow = 0;
    targetOverflow = 0;
  }

  function clearCaption() {
    cancelFrame();
    if (el) {
      try { el.replaceChildren(); } catch { el.textContent = ''; }
    }
    reset();
  }

  function buildDom() {
    const doc = el.ownerDocument || globalThis.document;
    track = doc.createElement('div');
    track.className = 'live-caption-track';
    textEl = doc.createElement('p');
    textEl.className = classes;
    track.append(textEl);
    el.replaceChildren(track);
    caretEl = null;
  }

  function appendCaret() {
    if (caretEl || !textEl) return;
    const doc = textEl.ownerDocument || globalThis.document;
    caretEl = doc.createElement('span');
    caretEl.className = 'caret';
    caretEl.setAttribute('aria-hidden', 'true');
    textEl.append(caretEl);
  }

  function setCaret(next) {
    caret = !!next;
    if (caret) appendCaret();
    else if (caretEl) {
      caretEl.remove();
      caretEl = null;
    }
  }

  function makeSpan(grapheme) {
    const doc = textEl.ownerDocument || globalThis.document;
    const span = doc.createElement('span');
    span.className = 'live-caption-char';
    span.textContent = grapheme;
    return span;
  }

  function revealSchedule(graphemes, reveal, start = nowMs()) {
    if (!reveal || reduced) return graphemes.map(() => ({ start: REVEALED, end: REVEALED }));
    const { duration, stagger } = captionRevealTiming(graphemes.length);
    return graphemes.map((_, i) => {
      const s = start + i * stagger;
      return { start: s, end: s + duration };
    });
  }

  function appendSpans(part, { reveal = false, now = nowMs() } = {}) {
    const graphemes = splitCaptionGraphemes(part);
    if (!graphemes.length) return [];
    const doc = textEl.ownerDocument || globalThis.document;
    const frag = doc.createDocumentFragment();
    const schedule = revealSchedule(graphemes, reveal, now);
    const added = [];
    for (let i = 0; i < graphemes.length; i += 1) {
      const span = makeSpan(graphemes[i]);
      frag.append(span);
      added.push(span);
      spans.push(span);
      metrics.push(placeholderMetric(schedule[i].start, schedule[i].end));
    }
    if (caretEl && caretEl.parentNode === textEl) textEl.insertBefore(frag, caretEl);
    else textEl.append(frag);
    return added;
  }

  function truncateSpans(count) {
    const keep = Math.max(0, Math.min(count, spans.length));
    for (let i = keep; i < spans.length; i += 1) spans[i]?.remove?.();
    spans = spans.slice(0, keep);
    metrics = metrics.slice(0, keep);
  }

  /**
   * Rebuilds the full DOM for `nextText`. With `preserve`, characters that remain on screen at the
   * same suffix position keep their previous reveal timing, so resize/prune rebuilds never replay.
   */
  function rebuildSpans(nextText, nextCaret, { reveal = false, preserve = null, now = nowMs() } = {}) {
    const oldSpans = preserve ? spans.slice() : [];
    const oldMetrics = preserve ? metrics.slice() : [];
    textEl.replaceChildren();
    spans = [];
    metrics = [];
    lineBounds.clear();
    caretEl = null;
    const graphemes = splitCaptionGraphemes(nextText);
    const offset = preserve ? graphemes.length - oldSpans.length : -1;
    const fresh = reveal ? revealSchedule(graphemes, true, now) : null;
    const frag = textEl.ownerDocument?.createDocumentFragment?.() || null;
    const doc = textEl.ownerDocument || globalThis.document;
    const host = frag || textEl;
    for (let i = 0; i < graphemes.length; i += 1) {
      const span = makeSpan(graphemes[i]);
      if (frag) frag.append(span); else textEl.append(span);
      spans.push(span);
      let meta = null;
      if (preserve && offset >= 0 && i >= offset) {
        const oi = i - offset;
        const old = oldSpans[oi];
        if (old && old.textContent === graphemes[i]) {
          const m = oldMetrics[oi];
          meta = placeholderMetric(m?.revealStart ?? REVEALED, m?.revealEnd ?? REVEALED);
        }
      }
      if (!meta) meta = placeholderMetric(fresh?.[i]?.start ?? REVEALED, fresh?.[i]?.end ?? REVEALED);
      metrics.push(meta);
    }
    if (frag) {
      if (caret && caretEl) textEl.append(frag);
      else textEl.append(frag);
    }
    caret = false;
    setCaret(nextCaret);
    text = nextText;
  }

  function readLayout() {
    const cs = styleOf(textEl);
    const elCs = styleOf(el);
    const nextLineHeight = parseFloat(cs?.lineHeight)
      || (parseFloat(cs?.fontSize) || 19) * 1.6;
    const computedMax = parseFloat(elCs?.maxHeight);
    const lines = parseFloat(elCs?.getPropertyValue?.('--live-caption-lines'))
      || parseFloat(cs?.getPropertyValue?.('--live-caption-lines'))
      || 3;
    const nextMaxHeight = Number.isFinite(computedMax) && computedMax > 0
      ? computedMax
      : nextLineHeight * lines;
    const rect = track?.getBoundingClientRect?.();
    const nextWidth = (rect?.width || track?.clientWidth || el?.clientWidth || 0);
    return { nextLineHeight, nextMaxHeight, nextWidth };
  }

  function measureRange(start) {
    if (!track || !textEl) return;
    const trackRect = track.getBoundingClientRect();
    const list = spans;
    while (metrics.length < list.length) metrics.push(placeholderMetric());
    for (let i = Math.max(0, start); i < list.length; i += 1) {
      const prev = metrics[i];
      const r = list[i].getBoundingClientRect();
      const top = r.top - trackRect.top;
      const left = r.left - trackRect.left;
      const height = r.height;
      const lineIndex = Math.max(0, Math.floor((top + height / 2) / Math.max(1, lineHeight)));
      metrics[i] = {
        top, left, width: r.width, height, lineIndex,
        opacity: prev?.opacity ?? -1,
        revealStart: prev?.revealStart ?? REVEALED,
        revealEnd: prev?.revealEnd ?? REVEALED,
      };
    }
    metrics.length = list.length;
    recomputeLineBounds();
  }

  function recomputeLineBounds() {
    lineBounds = new Map();
    for (const m of metrics) {
      if (!(m.width > 0) || !(m.height > 0)) continue;
      const b = lineBounds.get(m.lineIndex);
      if (!b) lineBounds.set(m.lineIndex, { min: m.left, max: m.left + m.width });
      else {
        if (m.left < b.min) b.min = m.left;
        if (m.left + m.width > b.max) b.max = m.left + m.width;
      }
    }
  }

  function hasPendingReveal(now = nowMs()) {
    for (const m of metrics) if (m.revealEnd > now) return true;
    return false;
  }

  function apply(currentOverflow, now = nowMs()) {
    if (!track || !textEl) return;
    const value = Math.max(0, Number(currentOverflow) || 0);
    track.style.transform = value > 0.5 ? `translateY(${-value.toFixed(2)}px)` : '';
    const active = overflowing || value > 0.5;
    let lastLine = 0;
    for (const m of metrics) if (m && m.lineIndex > lastLine) lastLine = m.lineIndex;
    for (let i = 0; i < spans.length; i += 1) {
      const m = metrics[i];
      const span = spans[i];
      if (!m || !span) continue;
      let opacity = 1;
      if (active && m.lineIndex < lastLine && m.width > 0 && m.height > 0) {
        const b = lineBounds.get(m.lineIndex);
        const spanW = b && b.max > b.min ? b.max - b.min : 1;
        const xFraction = b ? Math.max(0, Math.min(1, (m.left + m.width / 2 - b.min) / spanW)) : 0;
        opacity = captionCharOpacity({ lineIndex: m.lineIndex, xFraction, overflow: value, lineHeight, active: true });
      }
      opacity *= captionRevealOpacity(now, m.revealStart, m.revealEnd);
      const rounded = Math.round(opacity * 1000) / 1000;
      if (m.opacity !== rounded) {
        m.opacity = rounded;
        span.style.opacity = rounded >= 0.999 ? '' : String(rounded);
      }
    }
  }

  function scheduleFrame(now = nowMs()) {
    if (destroyed || !track || reduced || raf) return;
    if (typeof globalThis.requestAnimationFrame !== 'function') return;
    if (slideActive || hasPendingReveal(now)) raf = globalThis.requestAnimationFrame(tick) || 0;
  }

  /** Drops complete lines that have moved above the viewport, keeping only the visible lines in the DOM. */
  function pruneHidden(now = nowMs()) {
    if (!track || !textEl || slideActive || !spans.length || !overflowing) return false;
    const L = lineHeight;
    if (!(L > 0)) return false;
    const maxRemovedLine = Math.floor((overflow + 0.5) / L) - 1;
    if (maxRemovedLine < 0) return false;
    let cut = 0;
    while (cut < metrics.length && (metrics[cut]?.lineIndex ?? 0) <= maxRemovedLine) cut += 1;
    if (cut <= 0 || cut >= spans.length) return false;
    if (cut < metrics.length && (metrics[cut]?.lineIndex ?? 0) <= maxRemovedLine) return false;
    for (let i = 0; i < cut; i += 1) spans[i]?.remove?.();
    spans = spans.slice(cut);
    metrics = metrics.slice(cut);
    measureRange(0);
    const trackHeight = track.offsetHeight || textEl.offsetHeight || 0;
    const nextTarget = Math.max(0, trackHeight - maxHeight);
    targetOverflow = nextTarget < 0.5 ? 0 : nextTarget;
    overflow = targetOverflow;
    apply(overflow, now);
    return true;
  }

  function tick(now) {
    raf = 0;
    if (destroyed || !track) return;
    if (slideActive) {
      const duration = animDur > 0 ? animDur : 1;
      const t = Math.min(1, Math.max(0, (now - animStart) / duration));
      const eased = 1 - Math.pow(1 - t, 3);
      overflow = animFrom + (animTo - animFrom) * eased;
      if (t >= 1) {
        overflow = animTo;
        stopSlide();
      }
    }
    apply(overflow, now);
    if (!slideActive) pruneHidden(now);
    if (slideActive || hasPendingReveal(now)) scheduleFrame(now);
  }

  function moveTo(nextOverflow, { instant = false, now = nowMs() } = {}) {
    targetOverflow = Math.max(0, Number(nextOverflow) || 0);
    stopSlide();
    cancelFrame();
    if (instant || reduced || targetOverflow === overflow) {
      overflow = targetOverflow;
      apply(overflow, now);
      scheduleFrame(now);
      return;
    }
    const doc = el?.ownerDocument || globalThis.document;
    const css = doc?.documentElement ? styleOf(doc.documentElement) : null;
    const token = parseMs(css?.getPropertyValue?.('--motion-base'), 220);
    if (!(token > 0) || typeof globalThis.requestAnimationFrame !== 'function') {
      overflow = targetOverflow;
      apply(overflow, now);
      scheduleFrame(now);
      return;
    }
    animFrom = overflow;
    animTo = targetOverflow;
    animStart = now;
    animDur = Math.min(360, Math.max(120, token));
    slideActive = true;
    apply(overflow, now);
    scheduleFrame(now);
  }

  function relayout({ reducedMotion = reduced, instant = false, rebuild = false, now = nowMs() } = {}) {
    if (!el || !track || !textEl || !text) return;
    reduced = !!reducedMotion;
    if (reduced) {
      for (const m of metrics) {
        if (m.revealEnd > REVEALED || m.revealStart > REVEALED) {
          m.revealStart = REVEALED;
          m.revealEnd = REVEALED;
        }
      }
    }
    const prev = { lineHeight, maxHeight, width };
    const got = readLayout();
    const changed = rebuild
      || Math.abs(got.nextLineHeight - prev.lineHeight) > 0.01
      || Math.abs(got.nextMaxHeight - prev.maxHeight) > 0.01
      || Math.abs(got.nextWidth - prev.width) > 0.5;
    lineHeight = got.nextLineHeight;
    maxHeight = got.nextMaxHeight;
    width = got.nextWidth;
    if (!width) return;
    if (changed) {
      // Build from the full caption text so a widened window can show more of it again, while
      // preserving the reveal state of the characters already on screen (no replay on resize).
      rebuildSpans(text, caret, { reveal: false, preserve: true, now });
      measureRange(0);
      const fullHeight = track.offsetHeight || textEl.offsetHeight || 0;
      overflowing = fullHeight > maxHeight + 0.5;
      const nextTarget = Math.max(0, fullHeight - maxHeight);
      targetOverflow = nextTarget < 0.5 ? 0 : nextTarget;
      overflow = targetOverflow;
      stopSlide();
      cancelFrame();
      apply(overflow, now);
      pruneHidden(now);
      scheduleFrame(now);
      return;
    }
    const trackHeight = track.offsetHeight || textEl.offsetHeight || 0;
    if (trackHeight > maxHeight + 0.5) overflowing = true;
    const prevTarget = targetOverflow;
    const nextTarget = Math.max(0, trackHeight - maxHeight);
    targetOverflow = nextTarget < 0.5 ? 0 : nextTarget;
    if (instant) {
      overflow = targetOverflow;
      stopSlide();
      cancelFrame();
      apply(overflow, now);
      pruneHidden(now);
      scheduleFrame(now);
      return;
    }
    if (Math.abs(targetOverflow - overflow) > 0.5) {
      // A streaming update that adds no line must not restart the slide already in flight.
      if (slideActive && Math.abs(targetOverflow - prevTarget) <= 0.5) {
        apply(overflow, now);
        scheduleFrame(now);
        return;
      }
      moveTo(targetOverflow, { instant: false, now });
      if (!slideActive) pruneHidden(now);
      scheduleFrame(now);
    } else {
      overflow = targetOverflow;
      stopSlide();
      cancelFrame();
      apply(overflow, now);
      pruneHidden(now);
      scheduleFrame(now);
    }
  }

  function update(captionEl, spec, { reducedMotion = false, now = nowMs() } = {}) {
    if (destroyed || !captionEl) return;
    reduced = !!reducedMotion;
    if (captionEl !== el) {
      reset();
      el = captionEl;
    }
    const nextText = String(spec?.text ?? '');
    if (!nextText) {
      clearCaption();
      return;
    }
    const nextClasses = String(spec?.className || 'live-subtitle-text');
    const nextCaret = !!spec?.caret;
    if (!track) {
      classes = nextClasses;
      buildDom();
      const got = readLayout();
      lineHeight = got.nextLineHeight;
      maxHeight = got.nextMaxHeight;
      width = got.nextWidth;
      rebuildSpans(nextText, nextCaret, { reveal: !reduced, now });
      measureRange(0);
      overflowing = false;
      relayout({ reducedMotion, instant: true, now });
      return;
    }
    if (nextClasses !== classes) {
      classes = nextClasses;
      textEl.className = classes;
    }
    if (nextCaret !== caret) setCaret(nextCaret);
    if (nextText !== text) {
      if (nextText.startsWith(text)) {
        const oldCount = spans.length;
        let lastLine = 0;
        for (let i = 0; i < metrics.length; i += 1) {
          if ((metrics[i]?.lineIndex || 0) > lastLine) lastLine = metrics[i].lineIndex;
        }
        let lastStart = oldCount;
        for (let i = oldCount - 1; i >= 0; i -= 1) {
          if ((metrics[i]?.lineIndex || 0) === lastLine) lastStart = i;
          else break;
        }
        appendSpans(nextText.slice(text.length), { reveal: !reduced, now });
        text = nextText;
        const got = readLayout();
        const dimsChanged = Math.abs(got.nextLineHeight - lineHeight) > 0.01
          || Math.abs(got.nextMaxHeight - maxHeight) > 0.01
          || Math.abs(got.nextWidth - width) > 0.5;
        if (dimsChanged) {
          relayout({ reducedMotion, instant: true, rebuild: true, now });
          return;
        }
        measureRange(lastStart);
      } else {
        // Final transcript or a revision replaces a partial: keep every matching prefix character
        // (and its reveal state) and only fade in the newly arrived suffix.
        const oldChars = spans.map((span) => span.textContent);
        const nextChars = splitCaptionGraphemes(nextText);
        let common = 0;
        while (common < oldChars.length && common < nextChars.length && oldChars[common] === nextChars[common]) common += 1;
        if (common === 0) {
          rebuildSpans(nextText, nextCaret, { reveal: !reduced, now });
          measureRange(0);
          overflowing = false;
          relayout({ reducedMotion, instant: true, now });
          return;
        }
        if (common < spans.length) truncateSpans(common);
        if (common < nextChars.length) appendSpans(nextChars.slice(common).join(''), { reveal: !reduced, now });
        text = nextText;
        measureRange(0);
        relayout({ reducedMotion, instant: true, now });
        return;
      }
    }
    relayout({ reducedMotion, instant: false, now });
  }

  function destroy() {
    destroyed = true;
    cancelFrame();
    reset();
    el = null;
  }

  return { update, relayout, destroy };
}
