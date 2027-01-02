// Pure helpers and event reducer for the Live page. No DOM or Tauri access here, so the node tests
// can exercise base64 padding, audio queue timing, barge-in expiry and the performance figures.

export function decodeBase64Loose(text, maxBytes = Infinity) {
  if (typeof text !== 'string') throw new Error('base64 text required');
  const cleaned = text.replace(/\s+/g, '').replaceAll('-', '+').replaceAll('_', '/');
  if (!/^[A-Za-z0-9+/]*={0,2}$/.test(cleaned) || cleaned.length % 4 === 1) {
    throw new Error('invalid base64');
  }
  if (cleaned.length > maxBytes * 2 + 4) throw new Error('base64 payload too large');
  const padded = cleaned.replace(/=+$/, '') + '='.repeat((4 - cleaned.replace(/=+$/, '').length % 4) % 4);
  let binary;
  try { binary = atob(padded); } catch { throw new Error('invalid base64'); }
  if (binary.length > maxBytes) throw new Error('base64 payload too large');
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) bytes[i] = binary.charCodeAt(i);
  return bytes;
}

export function bytesToBase64(bytes) {
  let binary = '';
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(binary);
}

/** Decodes little-endian float32 PCM from base64; padding may be missing and URL-safe chars accepted.
 *  The engine sends one reply chunk per unit, about a second of 24 kHz audio; the cap is 60 s. */
export function float32FromBase64(text, maxSamples = 24000 * 60) {
  const bytes = decodeBase64Loose(text, maxSamples * 4);
  if (bytes.length % 4 !== 0) throw new Error('float32 PCM length must be a multiple of 4');
  const count = bytes.length / 4;
  if (count > maxSamples) throw new Error('PCM chunk too long');
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const out = new Float32Array(count);
  for (let i = 0; i < count; i += 1) out[i] = view.getFloat32(i * 4, true);
  return out;
}

export function float32ToBase64(samples) {
  const view = new DataView(new ArrayBuffer(samples.length * 4));
  for (let i = 0; i < samples.length; i += 1) view.setFloat32(i * 4, samples[i], true);
  return bytesToBase64(new Uint8Array(view.buffer));
}

export function rms(samples) {
  if (!samples?.length) return 0;
  let sum = 0;
  for (let i = 0; i < samples.length; i += 1) sum += samples[i] * samples[i];
  return Math.sqrt(sum / samples.length);
}

/** RMS of what an AnalyserNode heard last; 0 where the webview has no analyser. */
export function analyserLevel(analyser) {
  if (!analyser?.getFloatTimeDomainData) return 0;
  const data = new Float32Array(analyser.fftSize);
  analyser.getFloatTimeDomainData(data);
  return rms(data);
}

export function initialState() {
  return {
    status: 'idle',
    stage: null,
    inputMode: 'audio',
    session: null,
    error: null,
    pendingError: null,
    transcript: [],
    userPartial: '',
    currentText: '',
    currentId: 0,
    currentStartedAt: null,
    awaitingFirstAudio: false,
    lastSpeechSentAt: null,
    firstAudioMs: null,
    units: [],
    lastUnitMs: null,
    tools: [],
    turn: 0,
    userTurnOpen: false,
    awaitingUser: true,
    turnHasReply: false,
    toolFollowup: false,
    speechActive: false,
    freshSpeech: false,
    confirms: [],
    downloadProgress: {},
    bargeCount: 0,
    renewing: false,
    contextNotice: null,
    lastEventAt: null,
  };
}

function pushTranscript(state, text, interrupted, firstAudioMs, extra = {}) {
  const value = String(text || '').trim();
  if (!value) return;
  const kind = extra.kind || (extra.user ? 'user' : 'assistant');
  state.transcript.push({
    id: ++state.currentId,
    kind,
    text: value,
    interrupted: !!interrupted,
    firstAudioMs: firstAudioMs ?? null,
    at: state.lastEventAt,
    user: extra.user === true || kind === 'user',
  });
  if (state.transcript.length > 12) state.transcript.splice(0, state.transcript.length - 12);
}

/** A typed user turn is shown in the record as the user and is the reference point for send-to-first-audio. */
export function noteTypedInput(state, text, atMs) {
  const value = String(text ?? '').trim();
  if (!value) return state;
  state.lastEventAt = atMs;
  startUserTurn(state);
  state.userTurnOpen = false;
  state.awaitingUser = false;
  state.turnHasReply = false;
  pushTranscript(state, value, false, null, { user: true });
  state.lastSpeechSentAt = atMs;
  state.awaitingFirstAudio = true;
  state.firstAudioMs = null;
  return state;
}

function findTool(state, id) {
  return state.tools.find((t) => t.id === id);
}

/** A new user turn starts: tool chips of the previous turn stop showing (their records stay). */
export function startUserTurn(state) {
  state.turn = (Number(state.turn) || 0) + 1;
  state.toolFollowup = false;
  state.freshSpeech = false;
  return state.turn;
}

/** Tools still active from an earlier turn stay visible until they finish. */
function toolStillActive(tool) {
  return tool.status === 'running' || tool.status === 'pending_result' || tool.status === 'awaiting_confirm';
}

/** The tool chips for the current turn: earlier turns' finished tools stay only in the record. */
export function visibleTools(state) {
  const turn = Number(state.turn) || 0;
  return (state.tools || []).filter((tool) => (Number(tool.turn) || 0) === turn || toolStillActive(tool));
}

/**
 * Assistant reply or tool activity. If the previous turn already ended (or the call just
 * started), this reply belongs to a new user turn even when the backend's ASR final for that
 * utterance has not arrived yet: start the turn here and keep the voice utterance open so the
 * late final or partial attaches to it instead of counting a second turn.
 */
function noteAssistantActivity(state) {
  if (state.awaitingUser) {
    if (state.toolFollowup) {
      // The reply continues the same user turn after a tool result; it is not a new user turn.
      state.awaitingUser = false;
      state.toolFollowup = false;
    } else {
      startUserTurn(state);
      state.awaitingUser = false;
      state.userTurnOpen = true;
      state.turnHasReply = false;
    }
  } else if (state.toolFollowup) {
    state.toolFollowup = false;
  }
  state.turnHasReply = true;
}

export function reduceLiveEvent(state, event, meta = {}) {
  const now = Number.isFinite(meta.now) ? meta.now : Date.now();
  state.lastEventAt = now;
  const type = event?.type || '';
  if (type === 'live.started') {
    state.session = {
      input_mode: event.input_mode,
      port: event.port,
      pid: event.pid,
      kind: event.kind || null,
      model: event.model,
      params: event.params || null,
      generation: event.generation,
    };
    state.inputMode = event.input_mode === 'omni' ? 'omni' : 'audio';
    state.status = 'starting';
    state.stage = 'connecting';
    state.error = null;
    state.confirms = [];
    state.tools = [];
    state.turn = 0;
    state.userTurnOpen = false;
    state.awaitingUser = true;
    state.turnHasReply = false;
    state.toolFollowup = false;
    state.speechActive = false;
    state.freshSpeech = false;
    state.transcript = [];
    state.userPartial = '';
    state.currentText = '';
    state.units = [];
    state.lastUnitMs = null;
    state.firstAudioMs = null;
    state.bargeCount = 0;
    state.renewing = false;
    state.contextNotice = null;
    return state;
  }
  if (type === 'session.created') {
    state.status = 'listening';
    state.stage = null;
    state.session = { ...(state.session || {}), session_created: true };
    return state;
  }
  if (type === 'live.status' || type === 'live.failed') {
    if (event.state) {
      state.stage = event.state;
      if (['starting_engine', 'initializing', 'connecting'].includes(event.state)) {
        state.status = 'starting';
        state.error = null;
      }
    }
    if (type === 'live.failed') {
      state.status = 'error';
      state.error = { code: event.code || 'live_start_failed', params: { detail: event.detail || '' } };
    }
    return state;
  }
  if (type === 'live.stopped') {
    state.status = 'idle';
    state.stage = null;
    state.session = null;
    state.confirms = [];
    state.awaitingFirstAudio = false;
    state.renewing = false;
    state.contextNotice = null;
    state.userPartial = '';
    state.tools.forEach((t) => { if (t.status === 'awaiting_confirm' || t.status === 'pending_result') t.status = 'cancelled'; });
    return state;
  }
  if (type === 'live.context_renewing') {
    state.renewing = true;
    state.contextNotice = { kind: 'renewing', at: now };
    return state;
  }
  if (type === 'live.context_renewed') {
    state.renewing = false;
    state.status = 'listening';
    state.stage = null;
    state.error = null;
    state.awaitingFirstAudio = false;
    state.currentText = '';
    state.userTurnOpen = false;
    state.awaitingUser = true;
    state.turnHasReply = false;
    state.toolFollowup = false;
    state.speechActive = false;
    state.freshSpeech = false;
    state.confirms = [];
    state.contextNotice = { kind: 'renewed', summary: typeof event.summary === 'string' ? event.summary : '', at: now };
    return state;
  }
  if (type === 'live.context_renew_failed') {
    state.renewing = false;
    state.status = 'error';
    state.contextNotice = { kind: 'failed', at: now };
    state.error = { code: 'live_context_renew_failed', params: { detail: event.detail || '' } };
    return state;
  }
  if (type === 'live.session_closed' || type === 'session.closed' || type === 'live.socket_closed') {
    const reason = event.reason || event.detail || '';
    state.status = reason === 'client_closed' ? 'idle' : 'error';
    state.stage = null;
    if (reason && reason !== 'client_closed') state.error = { code: 'live_session_closed', params: { reason } };
    state.confirms = [];
    state.awaitingFirstAudio = false;
    state.renewing = false;
    // The context notice is about renewal only; a dropped connection is told by the error block.
    state.contextNotice = null;
    return state;
  }
  if (type === 'live.confirm.request') {
    const card = event.card;
    if (!card?.id) return state;
    noteAssistantActivity(state);
    if (!state.confirms.some((c) => c.id === card.id)) state.confirms.push(card);
    for (const callId of card.tool_call_ids || []) {
      const t = findTool(state, callId);
      if (t) {
        t.status = 'awaiting_confirm';
        t.confirmationId = card.id;
      }
    }
    return state;
  }
  if (type === 'live.confirm.resolved') {
    const id = event.id;
    state.confirms = state.confirms.filter((c) => c.id !== id);
    const tool = state.tools.find((t) => t.confirmationId === id);
    if (tool) {
      if (event.status === 'confirmed') tool.status = 'pending_result';
      else if (event.status === 'declined') tool.status = 'declined';
      else tool.status = 'expired';
    }
    return state;
  }
  if (type === 'live.barge_in') {
    // Speaking over the model only cuts its voice. A card waits for an answer (spoken or clicked) and goes only when it is
    // answered, replaced by a newer one, or times out.
    state.bargeCount += 1;
    if (state.currentText.trim()) pushTranscript(state, state.currentText, true, state.firstAudioMs);
    state.currentText = '';
    state.awaitingFirstAudio = false;
    // The next reply or transcript is a new user turn after the interrupted answer.
    state.awaitingUser = true;
    state.freshSpeech = true;
    return state;
  }
  if (type === 'response.tool_call.begin') {
    const id = event.tool_call_id || event.call?.id;
    if (id && !findTool(state, id)) {
      noteAssistantActivity(state);
      state.tools.push({ id, name: '', args: null, status: 'running', result: null, confirmationId: null, error: null, turn: Number(state.turn) || 0 });
    }
    return state;
  }
  if (type === 'response.tool_call.done') {
    const id = event.tool_call_id || event.call?.id || `tool-${state.tools.length + 1}`;
    let tool = findTool(state, id);
    if (!tool) {
      noteAssistantActivity(state);
      tool = { id, name: '', args: null, status: 'running', result: null, confirmationId: null, error: null, turn: Number(state.turn) || 0 };
      state.tools.push(tool);
    }
    tool.name = event.call?.name || tool.name || '';
    tool.args = event.call?.arguments ?? tool.args;
    if (event.error) {
      tool.status = 'error';
      tool.error = event.error;
    } else {
      tool.status = 'running';
    }
    if (state.tools.length > 30) state.tools.splice(0, state.tools.length - 30);
    return state;
  }
  if (type === 'live.tool.result') {
    const id = event.tool_call_id || event.id || `tool-${state.tools.length + 1}`;
    let tool = findTool(state, id);
    if (!tool) {
      noteAssistantActivity(state);
      tool = { id, name: event.name || '', args: null, status: 'done', result: null, confirmationId: null, error: null, turn: Number(state.turn) || 0 };
      state.tools.push(tool);
    }
    if (event.name) tool.name = event.name;
    tool.result = event.summary ?? null;
    tool.status = event.ok ? 'done' : 'error';
    if (!event.ok && event.summary?.error) tool.error = event.summary.error;
    if ((Number(tool.turn) || 0) === (Number(state.turn) || 0)) {
      // The model's next reply after this result is a continuation of the same user turn.
      state.toolFollowup = true;
      state.awaitingUser = false;
    }
    return state;
  }
  if (type === 'live.tool.status') {
    const tool = state.tools.find((t) => t.confirmationId === event.id) || findTool(state, event.id);
    if (tool) {
      if (event.status === 'done') tool.status = 'result_done';
      else if (event.status === 'failed') { tool.status = 'error'; tool.error = event.error || null; }
      else if (event.status === 'cancelled') tool.status = 'cancelled';
      else tool.status = 'pending_result';
    }
    if (event.task_id && event.tool === 'download_model') {
      const prev = state.downloadProgress[event.task_id] || {};
      state.downloadProgress[event.task_id] = {
        ...prev,
        status: event.status || prev.status || 'running',
        model: event.model || prev.model || '',
        pct: prev.pct || 0,
      };
    }
    return state;
  }
  if (type === 'live.transcript') {
    // Local user speech captions: partial text while the user talks, then one final entry for captions/history/recap.
    const text = String(event.text ?? '').trim();
    if (event.role === 'user' || !event.role) {
      if (event.final) {
        // A late final belongs to the utterance already open (from a partial or from a reply
        // that started before the asynchronous ASR final); only a fresh speech onset, or a final
        // seen while no utterance is open and no reply has taken the turn, starts a new turn.
        const hadOpen = !!state.userTurnOpen;
        const fresh = !!state.freshSpeech;
        state.userPartial = '';
        state.userTurnOpen = false;
        if (text) {
          if (fresh || (!hadOpen && (state.awaitingUser || !state.turnHasReply))) {
            startUserTurn(state);
            state.awaitingUser = false;
            state.turnHasReply = false;
          }
          state.freshSpeech = false;
          pushTranscript(state, text, false, null, { kind: 'user', user: true });
        }
      } else {
        // A delayed partial for the still-open utterance stays in the same turn; only a new speech
        // onset (audio VAD/barge-in) or a closed utterance starts another turn.
        if (text && (!state.userTurnOpen || state.freshSpeech)) {
          startUserTurn(state);
          state.awaitingUser = false;
          state.turnHasReply = false;
          state.userTurnOpen = true;
        }
        state.userPartial = text;
      }
    }
    return state;
  }
  if (type === 'response.spoken.delta') {
    const steps = Array.isArray(event.steps) ? event.steps : [];
    const hasText = steps.some((step) => step?.kind === 'text' && typeof step.text === 'string' && step.text.length > 0);
    const hasAudio = typeof event.audio === 'string' && event.audio.length > 0;
    if (hasText || hasAudio) noteAssistantActivity(state);
    if (Array.isArray(event.steps)) {
      for (const step of event.steps) {
        if (step?.kind === 'text' && typeof step.text === 'string') {
          if (!state.currentText && state.currentStartedAt == null) state.currentStartedAt = now;
          state.currentText += step.text;
          // The reply starting means any spoken user partial is over.
          state.userPartial = '';
        }
      }
    }
    if (typeof event.audio === 'string' && event.audio.length > 0) {
      if (state.awaitingFirstAudio && state.lastSpeechSentAt != null) {
        state.firstAudioMs = Math.max(0, Math.round(now - state.lastSpeechSentAt));
      }
      state.awaitingFirstAudio = false;
    }
    return state;
  }
  if (type === 'response.spoken.end') {
    // One unit ends here; the turn only ends on turn_eos or when the model goes back to listening.
    if (event.reason === 'slot_eos' || event.reason === 'tts_pad') return state;
    if (!state.turnHasReply) noteAssistantActivity(state);
    const full = typeof event.full_text === 'string' ? event.full_text : '';
    // full_text on turn_eos is that last unit's text, already appended by its delta.
    let text = state.currentText;
    if (!text.trim() || full.startsWith(text)) text = full || text;
    else if (full && !text.endsWith(full)) text += full;
    if (text.trim()) pushTranscript(state, text, false, state.firstAudioMs);
    state.currentText = '';
    state.currentStartedAt = null;
    if (event.reason !== 'listen') state.awaitingFirstAudio = false;
    state.awaitingUser = true;
    return state;
  }
  if (type === 'response.unit.metrics') {
    const prefill = Number(event.prefill_submit_ms);
    const generate = Number(event.generate_ms);
    const wall = Number(event.wall_clock_ms);
    const ms = Number.isFinite(prefill) && Number.isFinite(generate) ? prefill + generate : (Number.isFinite(wall) ? wall : null);
    if (ms != null && ms >= 0) {
      state.lastUnitMs = ms;
      state.units.push(ms);
      if (state.units.length > 240) state.units.shift();
    }
    return state;
  }
  if (type === 'live.protocol_error') {
    state.error = { code: 'live_protocol_error', params: { detail: event.detail || '' } };
    return state;
  }
  return state;
}

/** Called by the page right after an audio unit was handed to IPC. */
export function noteAudioUnitSent(state, atMs, hasSpeech) {
  if (hasSpeech) {
    state.lastSpeechSentAt = atMs;
    state.awaitingFirstAudio = true;
    state.firstAudioMs = null;
    if (!state.speechActive) {
      // A fresh spoken onset is what marks a genuinely new utterance, not the assistant having
      // replied: delayed ASR partials of an old utterance must stay in the open turn.
      state.freshSpeech = true;
      if (state.toolFollowup || state.turnHasReply) state.awaitingUser = true;
      state.toolFollowup = false;
    }
  }
  state.speechActive = !!hasSpeech;
  return state;
}

function percentile(sorted, p) {
  if (!sorted.length) return null;
  const idx = Math.min(sorted.length - 1, Math.max(0, Math.ceil((p / 100) * sorted.length) - 1));
  return sorted[idx];
}

export function liveStats(state) {
  const values = state.units.slice().sort((a, b) => a - b);
  return {
    firstAudioMs: Number.isFinite(state.firstAudioMs) ? state.firstAudioMs : null,
    unitLastMs: Number.isFinite(state.lastUnitMs) ? state.lastUnitMs : null,
    unitP50Ms: percentile(values, 50),
    unitP95Ms: percentile(values, 95),
    unitCount: values.length,
  };
}

export function formatFigure(ms, digits = 0) {
  return Number.isFinite(ms) ? `${ms.toFixed(digits)} ms` : '—';
}

const HAN_DIGITS = { '\u96f6': '0', '\u3007': '0', '\u4e00': '1', '\u4e8c': '2', '\u4e24': '2', '\u4e09': '3', '\u56db': '4', '\u4e94': '5', '\u516d': '6', '\u4e03': '7', '\u516b': '8', '\u4e5d': '9' };
const D = '\u96f6\u3007\u4e00\u4e8c\u4e24\u4e09\u56db\u4e94\u516d\u4e03\u516b\u4e5d';
const toDigits = (s) => [...s].map((c) => HAN_DIGITS[c] ?? c).join('');

/**
 * Captions only: the model writes what it speaks, so "E2B-it" can arrive as "E二B杠 it" and "2.2 GB" as
 * "二点二 GB". Restores the written form only next to Latin letters, digits or size units; ordinary
 * Chinese ("一个", "三个模型") is left alone.
 */
export function captionText(text) {
  let out = String(text ?? '');
  // 二点二 GB -> 2.2 GB
  out = out.replace(new RegExp(`([${D}]+)\u70b9([${D}]+)(?=\\s*(?:GB|MB|TB|G\\b|B\\b|GiB))`, 'g'), (_, a, b) => `${toDigits(a)}.${toDigits(b)}`);
  // 两B, 八 GB -> 2B, 8 GB
  out = out.replace(new RegExp(`(?<![${D}\u5341\u767e\u5343])([${D}])(?=\\s*(?:GB|MB|TB|GiB)|B(?![A-Za-z]))`, 'g'), (_, a) => toDigits(a));
  // E二B, Q三, IQ三 -> E2B, Q3, IQ3
  out = out.replace(new RegExp(`(?<=[A-Za-z])([${D}]+)`, 'g'), (_, a) => toDigits(a));
  // task杠三, gemma杠四杠 E2B -> task-3, gemma-4-E2B
  out = out.replace(new RegExp(`(?<=[A-Za-z0-9])\\s*\u6760\\s*([${D}]+)`, 'g'), (_, a) => `-${toDigits(a)}`);
  out = out.replace(/(?<=[A-Za-z0-9])\s*\u6760\s*(?=[A-Za-z0-9])/g, '-');
  out = out.replace(new RegExp(`(?<=[A-Za-z0-9])\\s*\u4e0b\u5212\u7ebf\\s*([${D}]+)`, 'g'), (_, a) => `_${toDigits(a)}`);
  out = out.replace(/(?<=[A-Za-z0-9])\s*\u4e0b\u5212\u7ebf\s*(?=[A-Za-z0-9])/g, '_');
  return out;
}
