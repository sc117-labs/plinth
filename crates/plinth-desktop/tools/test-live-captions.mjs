// Live captions and stage layout checks: no scrollbar on the call stage, captions keep only the
// latest lines with a per-character fade while the newest line stays readable, reduced motion
// uses a static fade, tool chips belong to the turn that used them while 记录 keeps the full
// record, and approval/agent cards keep their own scrolling. Run: node --test tools/test-live-captions.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import {
  initialState,
  reduceLiveEvent,
  noteTypedInput,
  noteAudioUnitSent,
  visibleTools,
} from '../ui/js/live/protocol.js';
import {
  splitCaptionGraphemes, captionCharOpacity, captionRevealTiming, captionRevealOpacity, createCaptionView,
  CAPTION_REVEAL_MS, CAPTION_REVEAL_TOTAL_MS,
} from '../ui/js/live/captions.js';

const here = path.dirname(fileURLToPath(import.meta.url));
const desktop = path.join(here, '..');
const ui = path.join(desktop, 'ui');
const read = (f) => readFileSync(path.join(ui, f), 'utf8');

test('caption graphemes keep CJK, Latin, spaces and combined characters whole', () => {
  assert.deepEqual(splitCaptionGraphemes('中文 Ab'), ['中', '文', ' ', 'A', 'b']);
  assert.deepEqual(splitCaptionGraphemes('e\u0301🙂'), ['e\u0301', '🙂']);
  assert.deepEqual(splitCaptionGraphemes(''), []);
});

test('caption fade is progressive per character, reaches zero for old lines and never fades the newest line', () => {
  // No overflow: every character is fully readable.
  assert.equal(captionCharOpacity({ lineIndex: 0, xFraction: 0, overflow: 0, lineHeight: 30 }), 1);
  // With one line shifted out, line 0 is gone and line 1 is the top visible line:
  // it fades from 0 at the left edge to 1 at the right edge, one character at a time.
  assert.equal(captionCharOpacity({ lineIndex: 0, xFraction: 1, overflow: 30, lineHeight: 30 }), 0);
  assert.equal(captionCharOpacity({ lineIndex: 1, xFraction: 0, overflow: 30, lineHeight: 30 }), 0);
  assert.equal(captionCharOpacity({ lineIndex: 1, xFraction: 0.25, overflow: 30, lineHeight: 30 }), 0.25);
  assert.equal(captionCharOpacity({ lineIndex: 1, xFraction: 0.75, overflow: 30, lineHeight: 30 }), 0.75);
  assert.equal(captionCharOpacity({ lineIndex: 1, xFraction: 1, overflow: 30, lineHeight: 30 }), 1);
  // The newest line (line 2 with two visible lines) is always fully opaque.
  assert.equal(captionCharOpacity({ lineIndex: 2, xFraction: 0, overflow: 30, lineHeight: 30 }), 1);
  assert.equal(captionCharOpacity({ lineIndex: 3, xFraction: 0, overflow: 60, lineHeight: 30 }), 1);
  // Lines already above the viewport are gone.
  assert.equal(captionCharOpacity({ lineIndex: 1, xFraction: 1, overflow: 61, lineHeight: 30 }), 0);
  // During the slide old and new top lines are partially faded instead of jumping.
  assert.equal(captionCharOpacity({ lineIndex: 0, xFraction: 1, overflow: 15, lineHeight: 30 }), 0.5);
  assert.equal(captionCharOpacity({ lineIndex: 1, xFraction: 0, overflow: 15, lineHeight: 30 }), 0.5);
  assert.equal(captionCharOpacity({ lineIndex: 2, xFraction: 0, overflow: 15, lineHeight: 30 }), 1);
  // After old lines are pruned the track sits at 0, but the top remaining line still keeps its
  // character-by-character fade while the newest line stays fully readable.
  assert.equal(captionCharOpacity({ lineIndex: 0, xFraction: 0, overflow: 0, lineHeight: 30, active: true }), 0);
  assert.equal(captionCharOpacity({ lineIndex: 0, xFraction: 0.5, overflow: 0, lineHeight: 30, active: true }), 0.5);
  assert.equal(captionCharOpacity({ lineIndex: 1, xFraction: 0, overflow: 0, lineHeight: 30, active: true }), 1);
});

test('caption fade-in timing staggers small batches and keeps large chunks within about 400 ms', () => {
  assert.deepEqual(captionRevealTiming(1), { duration: CAPTION_REVEAL_MS, stagger: 0 });
  assert.deepEqual(captionRevealTiming(5), { duration: CAPTION_REVEAL_MS, stagger: 24 });
  for (const n of [2, 10, 40, 200, 1000]) {
    const { duration, stagger } = captionRevealTiming(n);
    const total = duration + stagger * (n - 1);
    assert.ok(stagger >= 0 && stagger <= 24, `stagger ${n}`);
    assert.ok(total <= CAPTION_REVEAL_TOTAL_MS + 1e-9, `whole chunk ${n} visible within ~400ms (${total})`);
    if (n <= 5) assert.ok(total >= CAPTION_REVEAL_MS, `small batches keep the base fade (${total})`);
  }
  assert.equal(captionRevealOpacity(0, 100, 260), 0);
  assert.equal(captionRevealOpacity(100, 100, 260), 0);
  assert.equal(captionRevealOpacity(180, 100, 260), 0.5);
  assert.equal(captionRevealOpacity(260, 100, 260), 1);
  assert.equal(captionRevealOpacity(999, 100, 260), 1);
  assert.equal(captionRevealOpacity(50, -Infinity, -Infinity), 1);
});

test('tool chips belong to the turn that used them; running tools stay until they finish and the record keeps all tools', () => {
  const state = initialState();
  reduceLiveEvent(state, { type: 'live.started', input_mode: 'omni', port: 1, model: 'm' }, { now: 1 });
  reduceLiveEvent(state, { type: 'session.created' }, { now: 2 });
  reduceLiveEvent(state, { type: 'response.tool_call.begin', tool_call_id: 't1' }, { now: 3 });
  reduceLiveEvent(state, { type: 'response.tool_call.done', tool_call_id: 't1', call: { name: 'web_search' } }, { now: 4 });
  reduceLiveEvent(state, { type: 'live.tool.result', tool_call_id: 't1', name: 'web_search', ok: false, summary: { error: { message: 'network down' } } }, { now: 5 });
  assert.equal(visibleTools(state).length, 1);
  assert.equal(visibleTools(state)[0].status, 'error');

  // The next user turn (new speech onset then partial) hides the finished tool chip, not the record.
  noteAudioUnitSent(state, 590, true);
  reduceLiveEvent(state, { type: 'live.transcript', role: 'user', final: false, text: '下一个问题' }, { now: 6 });
  assert.equal(visibleTools(state).length, 0, 'old finished tool chip leaves when the next user turn starts');
  assert.equal(state.tools.length, 1, 'the tool stays in the call record for 记录');
  // The final of the same user turn does not start another turn or change anything.
  const turnOfPartial = state.turn;
  reduceLiveEvent(state, { type: 'live.transcript', role: 'user', final: true, text: '下一个问题' }, { now: 7 });
  assert.equal(state.turn, turnOfPartial);

  // A tool begun in this turn shows while running and survives the next user turn until it finishes.
  reduceLiveEvent(state, { type: 'response.tool_call.begin', tool_call_id: 't2' }, { now: 8 });
  reduceLiveEvent(state, { type: 'response.tool_call.done', tool_call_id: 't2', call: { name: 'work_task' } }, { now: 9 });
  reduceLiveEvent(state, { type: 'live.tool.result', tool_call_id: 't2', name: 'work_task', ok: true, summary: { status: 'ok' } }, { now: 10 });
  assert.equal(visibleTools(state).length, 1);
  assert.equal(visibleTools(state)[0].id, 't2');
  reduceLiveEvent(state, { type: 'response.tool_call.begin', tool_call_id: 't3' }, { now: 11 });
  reduceLiveEvent(state, { type: 'response.tool_call.done', tool_call_id: 't3', call: { name: 'search_models' } }, { now: 12 });
  reduceLiveEvent(state, { type: 'live.transcript', role: 'user', final: false, text: '再问一句' }, { now: 13 });
  reduceLiveEvent(state, { type: 'live.transcript', role: 'user', final: true, text: '再问一句' }, { now: 13 });
  assert.deepEqual(visibleTools(state).map((t) => t.id), ['t3'], 'the running old tool stays until it finishes; the finished one is hidden');
  reduceLiveEvent(state, { type: 'live.tool.result', tool_call_id: 't3', name: 'search_models', ok: true, summary: { results: [] } }, { now: 14 });
  // A tool waiting for approval is still active; resolving it to declined lets the old chip leave.
  reduceLiveEvent(state, { type: 'response.tool_call.begin', tool_call_id: 't4' }, { now: 15 });
  reduceLiveEvent(state, { type: 'live.confirm.request', card: { id: 'c1', kind: 'web_search', tool_call_ids: ['t4'] } }, { now: 16 });
  assert.equal(visibleTools(state).length, 1);
  reduceLiveEvent(state, { type: 'live.transcript', role: 'user', final: false, text: '又一句' }, { now: 17 });
  assert.deepEqual(visibleTools(state).map((t) => t.id), ['t4'], 'a tool waiting for approval stays visible across a new user turn');
  reduceLiveEvent(state, { type: 'live.confirm.resolved', id: 'c1', status: 'declined' }, { now: 18 });
  assert.equal(visibleTools(state).length, 0);

  // Backend ordering: local partial -> reply starts (displayed partial clears) -> tool begins ->
  // asynchronous final transcript. The final belongs to the already-open user turn and must not
  // start another one, or the tool chip would vanish without a new user turn.
  {
    const late = initialState();
    reduceLiveEvent(late, { type: 'live.started', input_mode: 'omni' }, { now: 1 });
    reduceLiveEvent(late, { type: 'live.transcript', role: 'user', final: false, text: '帮我查一下' }, { now: 2 });
    assert.equal(late.turn, 1);
    assert.equal(late.userTurnOpen, true);
    reduceLiveEvent(late, { type: 'response.spoken.delta', steps: [{ kind: 'text', text: '好的' }] }, { now: 3 });
    assert.equal(late.userPartial, '', 'the displayed partial clears when the reply starts');
    assert.equal(late.userTurnOpen, true, 'the utterance is still the same user turn');
    reduceLiveEvent(late, { type: 'response.tool_call.begin', tool_call_id: 'late-tool' }, { now: 4 });
    reduceLiveEvent(late, { type: 'live.transcript', role: 'user', final: true, text: '帮我查一下' }, { now: 5 });
    assert.equal(late.turn, 1, 'the late final of the same utterance does not start another turn');
    assert.equal(late.userTurnOpen, false);
    reduceLiveEvent(late, { type: 'live.tool.result', tool_call_id: 'late-tool', name: 'web_search', ok: true, summary: { status: 'ok' } }, { now: 6 });
    assert.deepEqual(visibleTools(late).map((t) => t.id), ['late-tool'], 'the tool stays as the current turn chip after its result');
    reduceLiveEvent(late, { type: 'live.transcript', role: 'user', final: false, text: '下一个问题' }, { now: 7 });
    assert.equal(visibleTools(late).length, 0, 'the chip leaves on the next real user turn');
    assert.equal(late.tools.length, 1);
  }

  // Backend ordering: partial -> spoken delta -> tool begin -> delayed partial of the SAME utterance
  // -> final -> tool result. The delayed partial must stay in the open turn, not hide the chip.
  {
    const delayed = initialState();
    reduceLiveEvent(delayed, { type: 'live.started', input_mode: 'omni' }, { now: 1 });
    reduceLiveEvent(delayed, { type: 'live.transcript', role: 'user', final: false, text: '帮我' }, { now: 2 });
    const turnBefore = delayed.turn;
    reduceLiveEvent(delayed, { type: 'response.spoken.delta', steps: [{ kind: 'text', text: '好的' }] }, { now: 3 });
    reduceLiveEvent(delayed, { type: 'response.tool_call.begin', tool_call_id: 'delayed-tool' }, { now: 4 });
    reduceLiveEvent(delayed, { type: 'response.tool_call.done', tool_call_id: 'delayed-tool', call: { name: 'web_search' } }, { now: 5 });
    reduceLiveEvent(delayed, { type: 'live.transcript', role: 'user', final: false, text: '帮我查一下' }, { now: 6 });
    assert.equal(delayed.turn, turnBefore, 'a delayed partial of the open utterance does not start a new turn');
    reduceLiveEvent(delayed, { type: 'live.transcript', role: 'user', final: true, text: '帮我查一下' }, { now: 7 });
    assert.equal(delayed.turn, turnBefore, 'the final of the same utterance stays in the same turn');
    reduceLiveEvent(delayed, { type: 'live.tool.result', tool_call_id: 'delayed-tool', name: 'web_search', ok: true, summary: { status: 'ok' } }, { now: 8 });
    assert.deepEqual(visibleTools(delayed).map((t) => t.id), ['delayed-tool'], 'the completed chip stays visible after a delayed partial and final');
    // New speech onset + partial still starts the next turn and hides it.
    noteAudioUnitSent(delayed, 850, true);
    reduceLiveEvent(delayed, { type: 'live.transcript', role: 'user', final: false, text: '新问题' }, { now: 9 });
    assert.equal(visibleTools(delayed).length, 0);
  }

  // Backend ordering for a short spoken request with no ASR partial: reply starts -> tool begins ->  // Backend ordering for a short spoken request with no ASR partial: reply starts -> tool begins ->
  // final-only user transcript arrives late. The tool belongs to that same turn and stays visible
  // after its result; the next utterance (even another final-only one) starts a new turn.
  {
    const short = initialState();
    reduceLiveEvent(short, { type: 'live.started', input_mode: 'omni' }, { now: 1 });
    reduceLiveEvent(short, { type: 'session.created' }, { now: 2 });
    reduceLiveEvent(short, { type: 'response.spoken.delta', steps: [{ kind: 'text', text: '好的' }] }, { now: 3 });
    reduceLiveEvent(short, { type: 'response.tool_call.begin', tool_call_id: 'final-only' }, { now: 4 });
    reduceLiveEvent(short, { type: 'response.tool_call.done', tool_call_id: 'final-only', call: { name: 'web_search' } }, { now: 5 });
    reduceLiveEvent(short, { type: 'live.transcript', role: 'user', final: true, text: '帮我查一下' }, { now: 6 });
    assert.equal(short.userPartial, '', 'a final-only transcript has no displayed partial');
    reduceLiveEvent(short, { type: 'live.tool.result', tool_call_id: 'final-only', name: 'web_search', ok: true, summary: { status: 'ok' } }, { now: 7 });
    assert.deepEqual(visibleTools(short).map((t) => t.id), ['final-only'], 'the late final-only transcript does not hide the tool chip');
    reduceLiveEvent(short, { type: 'response.spoken.end', reason: 'turn_eos', full_text: '好的' }, { now: 8 });
    assert.deepEqual(visibleTools(short).map((t) => t.id), ['final-only'], 'the chip remains until the next user turn');
    // The next short utterance has no partial either: its speech onset clears the pending tool
    // follow-up, then its reply starts a new turn before its final.
    noteAudioUnitSent(short, 850, true);
    reduceLiveEvent(short, { type: 'response.spoken.delta', steps: [{ kind: 'text', text: '第二段' }] }, { now: 9 });
    reduceLiveEvent(short, { type: 'response.tool_call.begin', tool_call_id: 'final-only-2' }, { now: 10 });
    assert.deepEqual(visibleTools(short).map((t) => t.id), ['final-only-2'], 'a new turn starts when the next reply does, before its final-only transcript');
    reduceLiveEvent(short, { type: 'live.transcript', role: 'user', final: true, text: '再帮我查一下' }, { now: 11 });
    reduceLiveEvent(short, { type: 'live.tool.result', tool_call_id: 'final-only-2', name: 'web_search', ok: true, summary: { status: 'ok' } }, { now: 12 });
    assert.deepEqual(visibleTools(short).map((t) => t.id), ['final-only-2'], 'the second request tool stays visible after its late final and result');
    assert.equal(short.tools.length, 2, 'both tool records stay in 记录');
  }

  // A filler reply can end (turn_eos) before a tool result; the follow-up summary after the tool
  // result still belongs to the same user turn and must not hide the completed tool chip.
  {
    const cont = initialState();
    reduceLiveEvent(cont, { type: 'live.started', input_mode: 'omni' }, { now: 1 });
    reduceLiveEvent(cont, { type: 'session.created' }, { now: 2 });
    noteTypedInput(cont, '查一下模型', 3);
    reduceLiveEvent(cont, { type: 'response.spoken.delta', steps: [{ kind: 'text', text: '我先看看' }] }, { now: 4 });
    reduceLiveEvent(cont, { type: 'response.tool_call.begin', tool_call_id: 'tool-cont' }, { now: 5 });
    reduceLiveEvent(cont, { type: 'response.spoken.end', reason: 'turn_eos', full_text: '我先看看' }, { now: 6 });
    reduceLiveEvent(cont, { type: 'live.tool.result', tool_call_id: 'tool-cont', name: 'search_models', ok: true, summary: { models: [] } }, { now: 7 });
    assert.equal(cont.awaitingUser, false);
    assert.equal(cont.toolFollowup, true);
    const turnBeforeSummary = cont.turn;
    reduceLiveEvent(cont, { type: 'response.spoken.delta', steps: [{ kind: 'text', text: '找到了这些模型' }] }, { now: 8 });
    assert.equal(cont.turn, turnBeforeSummary, 'the tool-result summary stays in the same user turn');
    assert.deepEqual(visibleTools(cont).map((t) => t.id), ['tool-cont'], 'the completed tool chip stays visible during the tool-result summary');
    reduceLiveEvent(cont, { type: 'response.spoken.end', reason: 'turn_eos', full_text: '找到了这些模型' }, { now: 9 });
    reduceLiveEvent(cont, { type: 'live.transcript', role: 'user', final: false, text: '下一个问题' }, { now: 10 });
    assert.equal(visibleTools(cont).length, 0, 'the chip leaves on the next real user turn');
    assert.equal(cont.tools.length, 1);
  }

  // A typed turn also starts a new turn and hides earlier finished tools.
  reduceLiveEvent(state, { type: 'response.tool_call.begin', tool_call_id: 't5' }, { now: 19 });
  reduceLiveEvent(state, { type: 'live.tool.result', tool_call_id: 't5', name: 'get_hardware', ok: true, summary: { status: 'ok' } }, { now: 20 });
  assert.equal(visibleTools(state).length, 1);
  noteTypedInput(state, '请用中文回答', 21);
  assert.equal(visibleTools(state).length, 0);
  assert.ok(state.tools.length >= 5, 'all tool records remain in state for 记录');
  assert.equal(state.transcript.at(-1).text, '请用中文回答');
});

function captionTestDom() {
  const layout = { width: 640, lineHeight: 30.4, maxLines: 3, charsPerLine: 40 };
  const doc = {};
  const walk = (node, out = []) => { for (const child of node.childNodes || []) { if (child.nodeType === 1) { out.push(child); walk(child, out); } } return out; };
  const isChar = (n) => n.nodeType === 1 && n.className.split(/\s+/).includes('live-caption-char');
  const lineCount = (node) => Math.max(1, Math.ceil(walk(node).filter(isChar).length / layout.charsPerLine));
  class E {
    constructor(tag) {
      this.nodeName = String(tag).toUpperCase();
      this.nodeType = tag === '#fragment' ? 11 : 1;
      this.ownerDocument = doc;
      this.childNodes = [];
      this.parentNode = null;
      this._className = '';
      this._text = '';
      this.style = {};
      this.attrs = new Map();
    }
    get className() { return this._className; }
    set className(v) { this._className = String(v); }
    get textContent() { return this.childNodes.length ? this.childNodes.map((c) => c.textContent).join('') : this._text; }
    set textContent(v) { this._text = String(v); this.childNodes = []; }
    append(...nodes) {
      for (const n of nodes) {
        if (n.nodeType === 11) { for (const c of n.childNodes.slice()) this.append(c); n.childNodes = []; continue; }
        if (n.parentNode) n.remove();
        n.parentNode = this;
        this.childNodes.push(n);
      }
    }
    insertBefore(n, before) {
      if (n.nodeType === 11) { for (const c of n.childNodes.slice()) this.insertBefore(c, before); n.childNodes = []; return n; }
      if (n.parentNode) n.remove();
      const i = before ? this.childNodes.indexOf(before) : -1;
      if (i < 0) this.childNodes.push(n); else this.childNodes.splice(i, 0, n);
      n.parentNode = this;
      return n;
    }
    replaceChildren(...nodes) { this.childNodes = []; this.append(...nodes); }
    remove() { if (this.parentNode) { const i = this.parentNode.childNodes.indexOf(this); if (i >= 0) this.parentNode.childNodes.splice(i, 1); this.parentNode = null; } }
    setAttribute(k, v) { this.attrs.set(k, String(v)); }
    getAttribute(k) { return this.attrs.get(k) ?? null; }
    get clientWidth() { return layout.width; }
    get offsetHeight() { return this.nodeName === 'P' || this.className.includes('live-caption-track') ? lineCount(this) * layout.lineHeight : 0; }
    getBoundingClientRect() {
      if (this.className.includes('live-caption-track')) {
        const h = lineCount(this) * layout.lineHeight;
        return { top: 0, left: 0, width: layout.width, height: h, right: layout.width, bottom: h, x: 0, y: 0 };
      }
      if (isChar(this)) {
        const chars = this.parentNode.childNodes.filter(isChar);
        const idx = chars.indexOf(this);
        const top = Math.floor(idx / layout.charsPerLine) * layout.lineHeight;
        const left = (idx % layout.charsPerLine) * 14;
        return { top, left, width: 14, height: 19, right: left + 14, bottom: top + 19, x: left, y: top };
      }
      return { top: 0, left: 0, width: layout.width, height: 0, right: layout.width, bottom: 0, x: 0, y: 0 };
    }
  }
  doc.createElement = (tag) => new E(tag);
  doc.createDocumentFragment = () => new E('#fragment');
  doc.documentElement = {};
  let outer = null;
  const styleFor = (node) => {
    if (node === outer) return { maxHeight: `${layout.lineHeight * layout.maxLines}px`, getPropertyValue: (n) => (n === '--live-caption-lines' ? String(layout.maxLines) : '') };
    if (node?.nodeName === 'P') return { lineHeight: `${layout.lineHeight}px`, fontSize: '19px', getPropertyValue: (n) => (n === '--live-caption-lines' ? String(layout.maxLines) : '') };
    return { getPropertyValue: () => '' };
  };
  doc.defaultView = { getComputedStyle: styleFor };
  outer = new E('div');
  outer.className = 'live-caption';
  return {
    el: outer, layout,
    chars: () => walk(outer).filter(isChar),
  };
}

test('caption fade-in only animates newly arrived characters and never replays existing ones', () => {
  const oldRaf = globalThis.requestAnimationFrame;
  globalThis.requestAnimationFrame = undefined;
  try {
    // Streaming: old character keeps its fade progress; only the appended character starts at 0.
    {
      const dom = captionTestDom();
      const view = createCaptionView();
      const spec = (text, more = {}) => ({ text, className: 'live-subtitle-text', caret: true, ...more });
      view.update(dom.el, spec('hello'), { reducedMotion: false, now: 1000 });
      const old = dom.chars();
      assert.equal(old.length, 5);
      assert.equal(old[0].style.opacity, '0');
      view.update(dom.el, spec('hello!'), { reducedMotion: false, now: 1080 });
      const after = dom.chars();
      assert.equal(after.length, 6);
      for (let i = 0; i < old.length; i += 1) assert.equal(after[i], old[i], 'existing spans are the same nodes');
      assert.equal(after[0].style.opacity, '0.5', 'existing character continues its original fade instead of replaying');
      assert.equal(after[5].style.opacity, '0', 'the new character starts its fade');
      // Final transcript replacing a partial with a revised suffix keeps the common prefix untouched.
      const view2 = createCaptionView();
      const dom2 = captionTestDom();
      view2.update(dom2.el, spec('hello x'), { reducedMotion: false, now: 1000 });
      const before = dom2.chars();
      view2.update(dom2.el, { text: 'hello y.', className: 'live-subtitle-text is-past', caret: false }, { reducedMotion: false, now: 1080 });
      const revised = dom2.chars();
      assert.equal(revised.length, 8);
      for (let i = 0; i < 6; i += 1) assert.equal(revised[i], before[i], `common prefix char ${i} is kept`);
      assert.equal(revised[0].style.opacity, '0.5', 'kept prefix does not restart its fade');
      assert.equal(revised[6].style.opacity, '0', 'replaced suffix characters fade in as new');
      // Same text with a class/caret change (final transcript equals the partial) changes nothing on the spans.
      view2.update(dom2.el, { text: 'hello y.', className: 'live-subtitle-text is-past', caret: false }, { reducedMotion: false, now: 1200 });
      const same = dom2.chars();
      for (let i = 0; i < revised.length; i += 1) assert.equal(same[i], revised[i], 'class/caret update keeps spans');
      assert.equal(same[0].style.opacity, '', 'a finished character is fully visible');
    }
    // Pruning old lines keeps the reveal state of the visible suffix; only the appended text fades in.
    {
      const dom = captionTestDom();
      const view = createCaptionView();
      const first = 'a'.repeat(150);
      view.update(dom.el, { text: first, className: 'live-subtitle-text', caret: true }, { reducedMotion: false, now: 1000 });
      view.update(dom.el, { text: first, className: 'live-subtitle-text', caret: true }, { reducedMotion: false, now: 2000 });
      const before = dom.chars();
      assert.ok(before.length < 150, 'old full lines were pruned from the DOM');
      const kept = before.at(-1);
      const next = `${first}${'b'.repeat(20)}`;
      view.update(dom.el, { text: next, className: 'live-subtitle-text', caret: true }, { reducedMotion: false, now: 2050 });
      const after = dom.chars();
      assert.ok(after.includes(kept), 'a visible old span survives pruning');
      assert.ok(Number(kept.style.opacity === '' ? 1 : kept.style.opacity) >= 0.999, 'retained old text does not reset to the fade-in start');
      const newest = after.at(-1);
      assert.equal(newest.style.opacity, '0', 'newly appended characters still fade in after a prune');
    }
    // Resize rebuilds layout from the full text but never replays the fade-in.
    {
      const dom = captionTestDom();
      const view = createCaptionView();
      const spec = { text: 'hello', className: 'live-subtitle-text', caret: true };
      view.update(dom.el, spec, { reducedMotion: false, now: 1000 });
      view.update(dom.el, spec, { reducedMotion: false, now: 2000 });
      dom.layout.width = 320;
      view.update(dom.el, spec, { reducedMotion: false, now: 2100 });
      const spans = dom.chars();
      assert.equal(spans.length, 5);
      assert.ok(spans.every((s) => s.style.opacity === ''), 'no character replays its fade on resize');
    }
    // Reduced motion: text appears at once without any reveal opacity.
    {
      const dom = captionTestDom();
      const view = createCaptionView();
      view.update(dom.el, { text: 'hello', className: 'live-subtitle-text', caret: true }, { reducedMotion: true, now: 1000 });
      assert.ok(dom.chars().every((s) => s.style.opacity === ''), 'reduced motion shows every character at once');
    }
  } finally {
    if (oldRaf === undefined) delete globalThis.requestAnimationFrame; else globalThis.requestAnimationFrame = oldRaf;
  }
});

test('Live page and CSS: no stage/caption scrollbar, accessible non-live captions, card scrolling and scrollbar style kept', () => {
  const screen = read('js/screens/live.js');
  const captions = read('js/live/captions.js');
  const css = read('css/live.css');
  const desktopCss = read('css/desktop.css');

  // The caption region is no longer a live region, so screen readers do not re-read it per change.
  assert.match(screen, /<div class="live-caption" id="live-subtitle" role="region" aria-label="\$\{ta\('live\.subtitles'\)\}"><\/div>/);
  assert.doesNotMatch(screen, /class="live-caption"[^>]*aria-live/);
  // The caption view is wired for updates, resize relayout and cleanup.
  assert.match(screen, /import \{ createCaptionView \} from '\.\.\/live\/captions\.js'/);
  assert.match(screen, /if \(caption\) view\.caption\?\.update\(caption, captionSpec\(state\), \{ reducedMotion: prefersReducedMotion\(\) \}\);/);
  assert.match(screen, /view\.caption\?\.relayout\(prefersReducedMotion\(\)\)/);
  assert.match(screen, /old\.caption\?\.destroy\?\.\(\)/);
  assert.match(screen, /captionSpec\(state\)[\s\S]*?state\.currentText[\s\S]*?state\.userPartial[\s\S]*?is-user[\s\S]*?last\.text[\s\S]*?is-past/);
  // Chips use the turn-scoped helper while the record still lists every tool.
  assert.match(screen, /visibleTools\(state\)\.slice\(-3\)/);
  assert.match(screen, /state\.tools\.slice\(-12\)\.map\(toolCardHtml\)/);
  assert.match(screen, /toolsCard\.hidden = !state\.tools\.length/);

  // No scroll container on the call stage or caption; short windows get fewer lines and a smaller
  // but visible orb / 117 sprite (beside the status line at 400px). The orb module reserves the
  // loudest ring and ripple extent around the button, and the 117 ring follows the sprite width.
  assert.match(css, /\.live-center \{[^}]*overflow: hidden/);
  assert.doesNotMatch(css, /\.live-center \{[^}]*overflow-y: auto/);
  assert.match(css, /\.live-caption \{[^}]*--live-caption-lines: 3[^}]*max-height: calc\(var\(--live-caption-lines\) \* 1\.6em\)[^}]*overflow: hidden/);
  assert.doesNotMatch(css, /\.live-caption \{[^}]*overflow-y: auto/);
  assert.match(css, /@media \(max-height: 700px\) \{[\s\S]*?\.live-caption \{ --live-caption-lines: 2;/);
  assert.match(css, /\.live-room \{ --live-orb-size: clamp\(8\.5rem, 21vmin, 12rem\); --live-chan-width: 9rem; \}/);
  assert.match(css, /\.live-room:not\(\[data-video="none"\]\) \{ --live-orb-size: 4rem; --live-chan-width: 4.5rem; \}/);
  assert.match(css, /\.live-preview \{ max-height: min\(13vh, 10rem\); \}/);
  assert.match(css, /@media \(max-height: 800px\) \{[\s\S]*?\.live-preview \{ display: none; \}/);
  assert.match(css, /\.live-orb-module \{ width: calc\(var\(--live-orb-size\) \* 1\.32\); height: calc\(var\(--live-orb-size\) \* 1\.32\); padding: calc\(var\(--live-orb-size\) \* 0\.16\); \}/);
  assert.match(css, /\.live-orb-progress \{ inset: calc\(var\(--live-orb-size\) \* 0\.16\); width: auto; height: auto; \}/);
  assert.match(css, /\.live-orb-ripple \{ inset: calc\(var\(--live-orb-size\) \* 0\.30\); \}/);
  assert.match(css, /\.live-room\[data-avatar="chan"\][^{]*\.live-orb \{ width: var\(--live-chan-width\); \}/);
  assert.match(css, /@media \(max-height: 900px\) \{[\s\S]*?--live-orb-size: clamp\(7rem, 19vmin, 12rem\)/);
  assert.match(css, /@media \(max-height: 770px\) \{[\s\S]*?\.live-room \{ --live-chan-width: 4\.5rem; \}/);
  assert.match(css, /@media \(max-height: 500px\) \{[\s\S]*?\.live-room \{ --live-orb-size: 2\.625rem; --live-chan-width: 4\.5rem; \}/);
  assert.match(css, /grid-template-areas: "\. orb info \." "caption caption caption caption" "strip strip strip strip";/);
  // 117-chan at 400px keeps the 1x crisp sprite inside its ring and puts the chip beside the status line.
  assert.match(css, /grid-template-areas: "\. orb info strip \." "caption caption caption caption caption";/);
  assert.match(css, /\.live-room\[data-avatar="chan"\] \.live-orb-ring \{ display: none; \}/);
  assert.match(css, /\.live-room\[data-avatar="chan"\] \.live-orb-module \{[^}]*width: calc\(var\(--live-chan-width\) \* 92 \/ 72\);\s*height: calc\(var\(--live-chan-width\) \* 97 \/ 72\);\s*padding: 0/);
  assert.match(css, /\.live-room\[data-avatar="chan"\][^{]*\.live-type \{ display: flex; \}/);
  assert.match(css, /\.live-room\[data-setup="true"\][^{]*\.live-orb-module \{ display: none; \}/);
  assert.match(css, /@media \(prefers-reduced-motion: reduce\) \{[\s\S]*?\.live-caption-track, \.live-caption-char, \.live-caption \.caret \{ transition: none !important; animation: none !important; \}/);
  // Caption characters are spans and the text is appended in place instead of replacing the whole node.
  assert.match(captions, /span\.className = 'live-caption-char'/);
  assert.match(captions, /nextText\.startsWith\(text\)/);
  assert.match(captions, /createDocumentFragment/);
  assert.match(captions, /instant \|\| reduced/);
  assert.match(captions, /m\.lineIndex < lastLine/);
  assert.match(captions, /slideActive && Math\.abs\(targetOverflow - prevTarget\) <= 0\.5/);
  assert.match(captions, /export const CAPTION_REVEAL_MS = 160;/);
  assert.match(captions, /export const CAPTION_REVEAL_TOTAL_MS = 380;/);
  assert.match(captions, /export function captionRevealTiming\(count\)/);
  assert.match(captions, /function revealSchedule\(graphemes, reveal, start = nowMs\(\)\)/);
  assert.match(captions, /preserve: true/);
  assert.match(captions, /captionRevealOpacity\(now, m\.revealStart, m\.revealEnd\)/);
  assert.match(captions, /only fade in the newly arrived suffix/);
  assert.match(captions, /function pruneHidden\(/);
  assert.match(captions, /spans = spans\.slice\(cut\)/);
  assert.match(captions, /const active = overflowing \|\| value > 0\.5/);
  assert.match(screen, /const confirms = \$\('#live-cards', root\);[\s\S]*?paintAgentSettings\(root, call\.agents, call\.agentConnect\);[\s\S]*?view\.caption\?\.update\(caption, captionSpec\(state\)/);

  // Approval, confirm, agent and side-sheet scroll boxes are unchanged.
  assert.match(css, /\.live-confirms \{[^}]*max-height: 45vh[^}]*overflow-y: auto/);
  assert.match(css, /\.live-agent-run \{[^}]*max-height: 34vh[^}]*overflow-y: auto/);
  assert.match(css, /\.live-agent-reply \{[^}]*max-height: 8em[^}]*overflow-y: auto/);
  assert.match(css, /\.live-agent-detail \{[^}]*max-height: 9em[^}]*overflow: auto/);
  assert.match(css, /dialog\.live-sheet \{[^}]*overflow-y: auto/);
  // The shared app scrollbar style elsewhere is untouched.
  assert.match(desktopCss, /::-webkit-scrollbar \{ width: 12px; height: 12px; \}/);
  assert.match(desktopCss, /::-webkit-scrollbar-thumb \{/);
  assert.doesNotMatch(css, /scrollbar-width|scrollbar-color/);
});

test('caption fade implementation stays pure and importable in node', async () => {
  const mod = await import(pathToFileURL(path.join(ui, 'js/live/captions.js')).href);
  assert.equal(typeof mod.createCaptionView, 'function');
  assert.equal(typeof mod.splitCaptionGraphemes, 'function');
  assert.equal(typeof mod.captionCharOpacity, 'function');
});
