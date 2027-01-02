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
let visible = false;
let initialized = false;
let timer = 0;
let lvl = 0;
let lastVoiceAt = -Infinity;
let lastSent = '';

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
    avatar: readAvatarChoice(),
  };
}

async function publish(force = false) {
  if (!inTauri || !visible) return;
  const snap = computeSnapshot();
  const json = JSON.stringify(snap);
  if (!force && json === lastSent) return;
  lastSent = json;
  try { await api.petPublish(snap); } catch { /* pet closed or backend busy */ }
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
    visible = !!payload.visible;
    if (visible && !was) lastSent = '';
    if (visible) { void publish(true); syncLoop(); } else syncLoop();
    if (payload.avatar === 'orb' || payload.avatar === 'chan') {
      try { if (readAvatarChoice() !== payload.avatar) writeAvatarChoice(payload.avatar); } catch { /* page choice already set */ }
    }
    if (visible) { lastSent = ''; void publish(true); syncLoop(); }
  }).catch(() => {});
  try {
    const st = await api.petStatus();
    if (st && typeof st === 'object') {
      visible = !!st.visible;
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
