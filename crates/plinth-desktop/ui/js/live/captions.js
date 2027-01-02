// Live captions without a scrollbar. The caption keeps only its latest lines: every grapheme is a
// span in one track, the track slides up as new lines arrive, and the oldest visible characters
// fade out one by one in reading order before they leave the viewport. No CSS scroll container is
// used, so there is never a scrollbar beside the text and the layout around it never jumps.
// The full text is not kept here: the transcript sheet (记录) owns it.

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
export function captionCharOpacity({ lineIndex, xFraction, overflow, lineHeight }) {
  if (!(Number(overflow) > 0.5) || !(Number(lineHeight) > 0)) return 1;
  const x = Math.max(0, Math.min(1, Number(xFraction) || 0));
  const t = ((Number(lineIndex) || 0) * lineHeight - overflow) / lineHeight + x;
  return Math.max(0, Math.min(1, t));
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

/**
 * Owns the caption DOM and its fade/slide animation for one Live page. `update` is safe to call on
 * every refresh: an unchanged caption is a no-op, streamed text appends in place, and only a
 * replaced caption rebuilds its spans.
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
  let overflow = 0;
  let targetOverflow = 0;
  let raf = 0;
  let animFrom = 0;
  let animTo = 0;
  let animStart = 0;
  let animDur = 0;
  let reduced = false;
  let destroyed = false;

  function cancelAnimation() {
    if (raf) {
      try { globalThis.cancelAnimationFrame?.(raf); } catch { /* detached */ }
      raf = 0;
    }
  }

  function reset() {
    cancelAnimation();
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
    overflow = 0;
    targetOverflow = 0;
  }

  function clearCaption() {
    cancelAnimation();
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

  function appendSpans(part) {
    const graphemes = splitCaptionGraphemes(part);
    if (!graphemes.length) return [];
    const doc = textEl.ownerDocument || globalThis.document;
    const frag = doc.createDocumentFragment();
    const added = [];
    for (const g of graphemes) {
      const span = doc.createElement('span');
      span.className = 'live-caption-char';
      span.textContent = g;
      frag.append(span);
      added.push(span);
    }
    if (caretEl && caretEl.parentNode === textEl) textEl.insertBefore(frag, caretEl);
    else textEl.append(frag);
    for (const span of added) spans.push(span);
    return added;
  }

  function rebuildSpans(nextText, nextCaret) {
    textEl.replaceChildren();
    spans = [];
    metrics = [];
    lineBounds.clear();
    caretEl = null;
    appendSpans(nextText);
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
    while (metrics.length < list.length) metrics.push({ top: 0, left: 0, width: 0, height: 0, lineIndex: 0, opacity: -1 });
    for (let i = Math.max(0, start); i < list.length; i += 1) {
      const r = list[i].getBoundingClientRect();
      const top = r.top - trackRect.top;
      const left = r.left - trackRect.left;
      const height = r.height;
      const lineIndex = Math.max(0, Math.floor((top + height / 2) / Math.max(1, lineHeight)));
      metrics[i] = { top, left, width: r.width, height, lineIndex, opacity: -1 };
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

  function apply(currentOverflow) {
    if (!track || !textEl) return;
    const value = Math.max(0, Number(currentOverflow) || 0);
    track.style.transform = value > 0.5 ? `translateY(${-value.toFixed(2)}px)` : '';
    const active = value > 0.5;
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
        opacity = captionCharOpacity({ lineIndex: m.lineIndex, xFraction, overflow: value, lineHeight });
      }
      const rounded = Math.round(opacity * 1000) / 1000;
      if (m.opacity !== rounded) {
        m.opacity = rounded;
        span.style.opacity = rounded >= 0.999 ? '' : String(rounded);
      }
    }
  }

  function animate(now) {
    raf = 0;
    if (destroyed || !track) return;
    const duration = animDur > 0 ? animDur : 1;
    const t = Math.min(1, Math.max(0, (now - animStart) / duration));
    const eased = 1 - Math.pow(1 - t, 3);
    overflow = animFrom + (animTo - animFrom) * eased;
    if (t >= 1) {
      overflow = animTo;
      apply(overflow);
      return;
    }
    apply(overflow);
    raf = globalThis.requestAnimationFrame?.(animate) || 0;
  }

  function moveTo(nextOverflow, { instant = false } = {}) {
    targetOverflow = Math.max(0, Number(nextOverflow) || 0);
    cancelAnimation();
    if (instant || reduced || targetOverflow === overflow) {
      overflow = targetOverflow;
      apply(overflow);
      return;
    }
    const doc = el?.ownerDocument || globalThis.document;
    const css = doc?.documentElement ? styleOf(doc.documentElement) : null;
    const token = parseMs(css?.getPropertyValue?.('--motion-base'), 220);
    if (!(token > 0) || typeof globalThis.requestAnimationFrame !== 'function') {
      overflow = targetOverflow;
      apply(overflow);
      return;
    }
    animFrom = overflow;
    animTo = targetOverflow;
    animStart = (globalThis.performance?.now?.() ?? Date.now());
    animDur = Math.min(360, Math.max(120, token));
    apply(overflow);
    raf = globalThis.requestAnimationFrame(animate) || 0;
  }

  function relayout({ reducedMotion = reduced, instant = false } = {}) {
    if (!el || !track || !textEl || !text) return;
    reduced = !!reducedMotion;
    const prev = { lineHeight, maxHeight, width };
    const got = readLayout();
    const changed = Math.abs(got.nextLineHeight - prev.lineHeight) > 0.01
      || Math.abs(got.nextMaxHeight - prev.maxHeight) > 0.01
      || Math.abs(got.nextWidth - prev.width) > 0.5;
    lineHeight = got.nextLineHeight;
    maxHeight = got.nextMaxHeight;
    width = got.nextWidth;
    if (!width) return;
    if (changed || !metrics.length || metrics.length !== spans.length) measureRange(0);
    const trackHeight = track.offsetHeight || textEl.offsetHeight || 0;
    const prevTarget = targetOverflow;
    const nextTarget = Math.max(0, trackHeight - maxHeight);
    targetOverflow = nextTarget < 0.5 ? 0 : nextTarget;
    if (changed) {
      overflow = targetOverflow;
      cancelAnimation();
      apply(overflow);
      return;
    }
    if (instant) {
      overflow = targetOverflow;
      cancelAnimation();
      apply(overflow);
      return;
    }
    if (Math.abs(targetOverflow - overflow) > 0.5) {
      // A streaming update that adds no line must not restart the slide already in flight.
      if (raf && Math.abs(targetOverflow - prevTarget) <= 0.5) {
        apply(overflow);
        return;
      }
      moveTo(targetOverflow, { instant });
    } else {
      overflow = targetOverflow;
      cancelAnimation();
      apply(overflow);
    }
  }

  function update(captionEl, spec, { reducedMotion = false } = {}) {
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
      rebuildSpans(nextText, nextCaret);
      measureRange(0);
      relayout({ reducedMotion, instant: true });
      return;
    }
    let rebuilt = false;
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
        appendSpans(nextText.slice(text.length));
        text = nextText;
        const got = readLayout();
        const dimsChanged = Math.abs(got.nextLineHeight - lineHeight) > 0.01
          || Math.abs(got.nextMaxHeight - maxHeight) > 0.01
          || Math.abs(got.nextWidth - width) > 0.5;
        if (dimsChanged) {
          lineHeight = got.nextLineHeight;
          maxHeight = got.nextMaxHeight;
          width = got.nextWidth;
          measureRange(0);
        } else {
          measureRange(lastStart);
        }
      } else {
        rebuildSpans(nextText, nextCaret);
        rebuilt = true;
        measureRange(0);
      }
    }
    relayout({ reducedMotion, instant: rebuilt });
  }

  function destroy() {
    destroyed = true;
    cancelAnimation();
    reset();
    el = null;
  }

  return { update, relayout, destroy };
}
