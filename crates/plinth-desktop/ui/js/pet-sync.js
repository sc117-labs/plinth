// Mirrors the Live call state to the optional desktop pet window and forwards its small commands.
// The main window keeps owning the capture session and the call; while the pet is hidden this module
// does nothing, and while it is visible it only samples the audio level during an active call.
import { api, inTauri, listen } from './api.js';
import * as session from './live/call.js';
import { call } from './live/call.js';
import { setupView } from './live/setup.js';
import { readAvatarChoice, writeAvatarChoice } from './live/avatar-choice.js';
import { taskDeckEntries, orderTaskDeck } from './live/taskdeck.js';
import { S } from './store.js';

const HEARING_RMS = 0.02;
const CAPTION_HOLD_MS = 6000;
const CAPTION_LEAVE_MS = 220;
let visible = false;
let initialized = false;
let timer = 0;
let lvl = 0;
let lastVoiceAt = -Infinity;
let lastSent = '';
let captionsEnabled = true;
let captionUser = '';
let captionModel = '';
let captionLeaving = false;
let captionLastAt = 0;
let captionFadeTimer = 0;
let captionGoneTimer = 0;
let captionSessionKey = '';
let captionTurn = null;
let captionKnown = new WeakSet();
let lastUserPartial = '';
let captionUserOpen = false;
let captionSuppressUser = '';
let captionSuppressModel = '';
let publishBusy = false;
let publishQueued = false;
let publishQueuedForce = false;

function runningTool() {
  return [...call.state.tools].reverse().find((t) => t.status === 'running' || t.status === 'pending_result') || null;
}

function callActive() {
  return session.isActive() || !!call.starting || !!call.state.session;
}

/** The highest-priority card that needs the user (waiting approval, or a failed task), for the pet badge. */
function attentionTarget() {
  const entries = taskDeckEntries({
    confirms: call.state.confirms || [],
    agentCards: call.agentCards,
    run: session.visibleRun(),
    webTasks: call.webTasks,
    approvalSeen: call.approvalSeen,
    now: Date.now(),
  });
  const entry = orderTaskDeck(entries, { resultSeen: call.resultSeen }).find((e) => e.cls === 1 || e.cls === 2);
  return entry ? { key: entry.key, kind: entry.cls === 1 ? 'approval' : 'failed' } : null;
}

function clearCaptionTimers() {
  if (captionFadeTimer) { clearTimeout(captionFadeTimer); captionFadeTimer = 0; }
  if (captionGoneTimer) { clearTimeout(captionGoneTimer); captionGoneTimer = 0; }
}

function primeCaptionEntries(state) {
  for (const entry of state?.transcript || []) {
    if (entry && typeof entry === 'object') captionKnown.add(entry);
  }
}

function resetCaptions(clearKnown = false) {
  clearCaptionTimers();
  captionUser = '';
  captionModel = '';
  captionLeaving = false;
  captionLastAt = 0;
  lastUserPartial = '';
  captionUserOpen = false;
  captionTurn = null;
  if (clearKnown) captionKnown = new WeakSet();
}

/** Remembers the text that was already on screen when captions were cleared, so it never comes back. */
function suppressActiveText() {
  const state = call.state;
  captionSuppressUser = String(state.userPartial || '');
  captionSuppressModel = String(state.currentText || '');
}

function clearSuppression() {
  captionSuppressUser = '';
  captionSuppressModel = '';
}

function sessionKeyOf(state) {
  const s = state?.session;
  return s ? String(s.generation ?? s.port ?? 'active') : 'active';
}

/** Mirrors only the current Live turn into two caption bubbles; clears immediately on end/mute/hide. */
function updateCaptionState(now, active, muted, speaking) {
  const state = call.state;
  if (!visible || !captionsEnabled || !active || muted) {
    resetCaptions(false);
    primeCaptionEntries(state);
    if (!active) {
      clearSuppression();
      captionSessionKey = '';
    } else if (muted || !captionsEnabled || !visible) {
      suppressActiveText();
    }
    return { user: '', model: '', leaving: false };
  }
  const key = sessionKeyOf(state);
  if (key !== captionSessionKey) {
    captionSessionKey = key;
    resetCaptions(true);
    primeCaptionEntries(state);
    clearSuppression();
  }
  let changed = false;
  let activity = false;
  const turn = Number(state.turn) || 0;
  if (captionTurn !== null && turn !== captionTurn) {
    // A new protocol turn began (for example a second voice answer starts before its ASR final):
    // drop the previous turn's captions so its user bubble is not shown beside the new reply.
    if (captionUser) { captionUser = ''; changed = true; }
    if (captionModel) { captionModel = ''; changed = true; }
  }
  captionTurn = turn;
  for (const entry of state.transcript || []) {
    if (!entry || typeof entry !== 'object' || captionKnown.has(entry)) continue;
    captionKnown.add(entry);
    let text = String(entry.text || '').trim();
    if (!text) continue;
    if (entry.kind === 'user' || entry.user === true) {
      // A late ASR final for the utterance that the model already answered stays in the same turn
      // (the protocol keeps turnHasReply true); it updates the user bubble without clearing the reply.
      const lateForReply = state.turnHasReply === true;
      if (!captionUserOpen && !lateForReply) {
        if (captionModel) { captionModel = ''; changed = true; }
        captionSuppressModel = '';
      }
      if (captionSuppressUser) {
        if (text === captionSuppressUser) text = '';
        else if (text.startsWith(captionSuppressUser)) text = text.slice(captionSuppressUser.length).trim();
        captionSuppressUser = '';
      }
      if (text) {
        if (captionUser !== text) { captionUser = text; changed = true; }
        activity = true;
      }
      captionUserOpen = false;
      lastUserPartial = '';
    } else if (entry.kind === 'assistant') {
      if (captionSuppressModel) {
        if (text === captionSuppressModel) text = '';
        else if (text.startsWith(captionSuppressModel)) text = text.slice(captionSuppressModel.length).trim();
        else captionSuppressModel = '';
      }
      if (text) {
        if (captionModel !== text) { captionModel = text; changed = true; }
        activity = true;
      }
    }
  }
  const hadPartial = !!lastUserPartial;
  let rawPartial = String(state.userPartial || '').trim();
  let partial = rawPartial;
  if (partial && captionSuppressUser) {
    if (partial === captionSuppressUser) partial = '';
    else if (partial.startsWith(captionSuppressUser)) partial = partial.slice(captionSuppressUser.length).trim();
    else captionSuppressUser = '';
  }
  if (partial) {
    if (!hadPartial) {
      captionUserOpen = true;
      if (state.turnHasReply !== true) {
        captionSuppressModel = '';
        if (captionModel) { captionModel = ''; changed = true; }
      }
    }
    if (captionUser !== partial) { captionUser = partial; changed = true; }
    captionUserOpen = true;
    lastUserPartial = partial;
    activity = true;
  } else {
    if (hadPartial) activity = true;
    if (!rawPartial) { lastUserPartial = ''; captionUserOpen = false; captionSuppressUser = ''; }
  }
  let modelText = String(state.currentText || '').trim();
  const rawModel = modelText;
  if (modelText && captionSuppressModel) {
    if (modelText === captionSuppressModel) modelText = '';
    else if (modelText.startsWith(captionSuppressModel)) modelText = modelText.slice(captionSuppressModel.length).trim();
    else captionSuppressModel = '';
  }
  if (!rawModel) captionSuppressModel = '';
  if (modelText) {
    if (captionModel !== modelText) { captionModel = modelText; changed = true; }
    activity = true;
  }
  if (changed || activity) {
    captionLeaving = false;
    clearCaptionTimers();
    captionLastAt = now;
  }
  const streaming = !!partial || !!modelText;
  if (streaming || speaking) {
    captionLeaving = false;
    clearCaptionTimers();
    captionLastAt = now;
    return { user: captionUser, model: captionModel, leaving: false };
  }
  if (!captionUser && !captionModel) {
    captionLeaving = false;
    clearCaptionTimers();
    return { user: '', model: '', leaving: false };
  }
  if (captionLeaving) {
    if (!captionGoneTimer) {
      captionGoneTimer = setTimeout(() => {
        captionGoneTimer = 0;
        captionUser = '';
        captionModel = '';
        captionLeaving = false;
        captionLastAt = 0;
        if (visible) void publish(true);
      }, CAPTION_LEAVE_MS);
    }
    return { user: captionUser, model: captionModel, leaving: true };
  }
  const elapsed = now - captionLastAt;
  if (elapsed >= CAPTION_HOLD_MS) {
    clearCaptionTimers();
    captionLeaving = true;
    captionGoneTimer = setTimeout(() => {
      captionGoneTimer = 0;
      captionUser = '';
      captionModel = '';
      captionLeaving = false;
      captionLastAt = 0;
      if (visible) void publish(true);
    }, CAPTION_LEAVE_MS);
    return { user: captionUser, model: captionModel, leaving: true };
  }
  if (!captionFadeTimer) {
    captionFadeTimer = setTimeout(() => {
      captionFadeTimer = 0;
      if (visible) void publish(true);
    }, CAPTION_HOLD_MS - elapsed);
  }
  return { user: captionUser, model: captionModel, leaving: false };
}

function computeSnapshot() {
  const now = performance.now();
  const state = call.state;
  const speaking = !!call.playback?.playing;
  const micLevel = call.capture?.level?.() || 0;
  if (!speaking && micLevel > HEARING_RMS) {
    lastVoiceAt = now;
    call.heardSound = true;
  }
  const busy = callActive() || session.isDeploying() || !!call.deploy || !!call.vramConflict;
  const sv = setupView({ status: call.statusInfo || {}, task: call.setup, tier: '', busy });
  const modeSource = call.capture?.level?.() || 0;
  const source = speaking ? (call.playback?.level?.() || 0) : ((call.muted || (state.status !== 'listening' && !call.starting)) ? 0 : modeSource);
  lvl = Math.max(Math.min(1, source * 6), lvl * 0.86);
  const tool = runningTool();
  let orbMode = 'idle';
  if (state.status === 'error') orbMode = 'error';
  else if (state.renewing || state.status === 'starting' || state.status === 'stopping') orbMode = 'connecting';
  else if (state.status !== 'listening') orbMode = 'idle';
  else if (speaking) orbMode = 'speaking';
  else if (call.muted) orbMode = 'muted';
  else if (now - lastVoiceAt < 600) orbMode = 'hearing';
  else if (tool) orbMode = 'tool';
  else if (state.awaitingFirstAudio && state.lastSpeechSentAt != null && now - state.lastSpeechSentAt < 8000) orbMode = 'thinking';
  else orbMode = 'listening';
  const downloads = call.state.downloadProgress || {};
  const downloading = sv.mode === 'running' || sv.mode === 'cancelled'
    || call.setup?.state === 'running'
    || call.modelDl?.state === 'running' || call.componentDl?.state === 'running' || call.voiceDl?.state === 'running'
    || Object.values(downloads).some((p) => p?.status === 'running');
  const active = state.status !== 'error' && callActive();
  const attention = attentionTarget();
  const captions = updateCaptionState(now, active, !!call.muted, speaking);
  return {
    ts: Date.now(),
    orbMode,
    setupMode: sv.mode || '',
    setupState: call.setup?.state || '',
    paused: sv.mode === 'cancelled',
    downloading,
    toolName: tool?.name || '',
    level: lvl,
    active,
    callOpen: active,
    speaking,
    muted: !!call.muted,
    error: state.status === 'error' || !!state.error,
    tools: state.tools.map((t) => ({ id: t.id, status: t.status, name: t.name || '' })),
    agentRun: session.visibleRun(),
    needsAttention: !!attention,
    attentionKey: attention?.key || '',
    attentionKind: attention?.kind || '',
    reducedMotion: !!globalThis.matchMedia?.('(prefers-reduced-motion: reduce)')?.matches,
    theme: S.settings?.theme || 'system',
    lang: globalThis.document?.documentElement?.lang || 'zh-CN',
    captions,
    avatar: readAvatarChoice(),
  };
}

async function publish(force = false) {
  if (!inTauri || !visible) return;
  if (publishBusy) {
    publishQueued = true;
    publishQueuedForce = publishQueuedForce || force;
    return;
  }
  const snap = computeSnapshot();
  const json = JSON.stringify(snap);
  if (!force && json === lastSent) return;
  lastSent = json;
  publishBusy = true;
  try { await api.petPublish(snap); } catch { /* pet closed or backend busy */ }
  finally {
    publishBusy = false;
    if (publishQueued) {
      const queuedForce = publishQueuedForce;
      publishQueued = false;
      publishQueuedForce = false;
      if (visible) void publish(queuedForce);
    }
  }
}

function needsLoop() {
  return visible && (session.isActive() || !!call.starting || !!call.state.session || session.isDeploying());
}

function loop() {
  timer = 0;
  if (!needsLoop()) return;
  void publish();
  if (needsLoop()) timer = setTimeout(loop, 70);
}

function syncLoop() {
  if (timer) { clearTimeout(timer); timer = 0; }
  if (needsLoop()) loop();
}

function onCommand(ev) {
  const action = ev?.action || ev;
  if (action === 'start') {
    if (!session.isActive() && !call.starting) void session.start({}).catch(() => {});
  } else if (action === 'stop') {
    // The pet has no keep/stop choice dialog: ending a call from the pet must stop running tasks (safe default).
    if (session.canStop()) void session.stop().catch(() => {});
  } else if (action === 'mute') {
    session.setMuted(!call.muted);
  } else if (action === 'interrupt') {
    void session.bargeIn().catch(() => {});
  }
}

/** Called once at boot from main.js; harmless when Tauri is absent (the page proof). */
export async function init() {
  if (initialized || !inTauri) return;
  initialized = true;
  void listen('pet://command', onCommand).catch(() => {});
  void listen('pet://ready', () => { if (visible) { void publish(true); syncLoop(); } }).catch(() => {});
  void listen('pet://show-card', (payload) => {
    const card = payload?.card || payload?.key || '';
    if (!card) return;
    session.focusTaskCard(String(card));
    if (globalThis.location && globalThis.location.hash !== '#/live') globalThis.location.hash = '#/live';
  }).catch(() => {});
  void listen('pet://changed', (payload) => {
    if (!payload) return;
    const was = visible;
    const hadCaptions = captionsEnabled;
    visible = !!payload.visible;
    captionsEnabled = payload.captions !== false;
    if (!visible || !captionsEnabled || !hadCaptions || (visible && !was)) {
      resetCaptions(false);
      primeCaptionEntries(call.state);
      suppressActiveText();
      if (call.state.session) captionSessionKey = sessionKeyOf(call.state);
    }
    if (visible && !was) lastSent = '';
    if (payload.avatar === 'orb' || payload.avatar === 'chan') {
      try { if (readAvatarChoice() !== payload.avatar) writeAvatarChoice(payload.avatar); } catch { /* page choice already set */ }
    }
    if (visible) { lastSent = ''; void publish(true); syncLoop(); } else syncLoop();
  }).catch(() => {});
  try {
    const st = await api.petStatus();
    if (st && typeof st === 'object') {
      visible = !!st.visible;
      captionsEnabled = st.captions !== false;
      // Only an explicitly saved pet avatar overrides the existing Live choice; a missing pet prefs file
      // reports the backend default orb and must not reset a user who already picked 117-chan.
      if (st.avatar_set === true && (st.avatar === 'orb' || st.avatar === 'chan')) {
        try { writeAvatarChoice(st.avatar); } catch { /* page choice kept */ }
      }
    }
  } catch { /* no pet commands in this build */ }
  // Seed the new pet avatar preference from the existing Live choice on first use.
  try { await api.petSetAvatar(readAvatarChoice()); } catch { /* old backend */ }
  if (!call.statusInfo) {
    try {
      const status = await api.liveStatus();
      if (status) session.setStatusInfo(status);
    } catch { /* live screen will read it later */ }
  }
  session.subscribe(() => {
    if (!visible) return;
    void publish(true);
    syncLoop();
  });
  if (visible) { void publish(true); syncLoop(); }
}
