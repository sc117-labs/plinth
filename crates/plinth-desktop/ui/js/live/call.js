// The Live call itself, independent of any page: devices, playback, backend events and the requests that
// start and stop the engine. Leaving the Live page does not end it; the screen and the top-bar pill both
// subscribe and draw what is here. Only an explicit End (or hiding the window to the tray) ends a call.
import { api, listen } from '../api.js';
import { t } from '../i18n.js';
import {
  initialState,
  reduceLiveEvent,
  noteAudioUnitSent,
  float32FromBase64,
  float32ToBase64,
  rms,
} from './protocol.js';
import { createLivePlayback } from './playback.js';
import { LiveCapture } from './capture.js';

const SPEECH_RMS = 0.018;
const BARGE_RMS = 0.045;
const MIC_PREF = 'plinth.live.mic';

function readMicPref() {
  try { return globalThis.localStorage?.getItem(MIC_PREF) || ''; } catch { return ''; }
}

export const call = {
  state: initialState(),
  statusInfo: null,
  playback: null,
  capture: null,
  token: 0,
  starting: false,
  activeRequest: false,
  engineHeld: false,
  lastError: null,
  bargeLatched: false,
  /** Camera or screen chosen before the call starts; during a call the capture's own mode counts. */
  videoChoice: 'none',
  micId: readMicPref(),
  muted: false,
  heardSound: false,
  listenSince: 0,
  /** Names shown for downloads, keyed by confirm card id and then by task id. */
  names: new Map(),
  /** The saved conversation of the latest call; calling the Pilot back continues it. */
  conversationId: null,
  /** Latest deploy handoff, kept after the Pilot has stopped for it. */
  deploy: null,
  /** Set when calling the Pilot back would not fit beside the deployed model. */
  vramConflict: null,
  // The agent bridge. A run belongs to the app, not to the call, so none of this is reset by End,
  // barge-in or a new call.
  /** `live_agents()` answer: folder and agents. */
  agents: null,
  /** Cards of the bridge that still wait for a click. */
  agentCards: [],
  /** Task text as the user edited it, by card id. */
  agentDrafts: new Map(),
  /** Latest `live.agent.status`. */
  agentRun: null,
  /** Run the user closed, and the finished run already seen on the Live page. */
  agentDismissed: null,
  agentSeen: null,
  /** Connect progress by agent id. */
  agentConnect: {},
};

/** Cards already answered: a slow snapshot must not bring one back. */
const resolvedAgentCards = new Set();
let agentRunEvents = 0;

export function isAgentCard(card) {
  return card?.kind === 'agent_task' || card?.kind === 'agent_permission';
}

export function visibleRun() {
  return call.agentRun && call.agentRun.run_id !== call.agentDismissed ? call.agentRun : null;
}

export function dismissRun() {
  call.agentDismissed = call.agentRun?.run_id || null;
  changed();
}

function addAgentCard(card) {
  if (!card?.id || resolvedAgentCards.has(card.id) || call.agentCards.some((c) => c.id === card.id)) return;
  call.agentCards.push(card);
}

function dropAgentCard(id) {
  resolvedAgentCards.add(id);
  call.agentCards = call.agentCards.filter((c) => c.id !== id);
  call.agentDrafts.delete(id);
}

function applyAgents(snapshot, since = agentRunEvents) {
  if (!snapshot?.agents) return;
  call.agents = snapshot;
  for (const card of snapshot.pending || []) addAgentCard(card);
  // An event that arrived while the snapshot was on its way is newer than the snapshot.
  if (snapshot.run && since === agentRunEvents) call.agentRun = snapshot.run;
  changed('agents');
}

/** Cards and the run that outlived the page (a reload), and the list for the settings sheet. */
export async function restoreAgents() {
  await connect();
  const since = agentRunEvents;
  applyAgents(await api.liveAgents(), since);
}

export async function connectAgent(id) {
  call.agentConnect[id] = { state: 'running', step: 'download', pct: 0 };
  changed();
  try {
    await connect();
    const started = await api.liveAgentConnect(id);
    if (call.agentConnect[id]?.state === 'running') call.agentConnect[id] = { ...call.agentConnect[id], task_id: started?.task_id };
  } catch (e) {
    call.agentConnect[id] = { state: 'error', error: e?.coded || String(e?.message || e) };
  }
  changed();
}

export async function setAgentFolder(folder) {
  applyAgents(await api.liveAgentFolder(folder));
}

/** "ask" or "full": whether tasks go out at once and the agent may act without asking. A run keeps the mode it started with. */
export async function setAgentAccess(mode) {
  applyAgents(await api.liveAgentAccess(mode));
}

export async function stopAgent() {
  await api.liveAgentStop();
}

function onAgentEvent(ev) {
  if (ev.type === 'live.confirm.request' && isAgentCard(ev.card)) addAgentCard(ev.card);
  else if (ev.type === 'live.confirm.resolved' && String(ev.id).startsWith('agent-')) {
    // Who asked decides what is said when the request ran out.
    ev = { ...ev, agent_id: call.agentCards.find((c) => c.id === ev.id)?.agent?.id };
    dropAgentCard(ev.id);
  } else if (ev.type === 'live.agent.status') {
    agentRunEvents += 1;
    call.agentRun = ev;
  } else return false;
  changed(ev.type, ev);
  return true;
}

export function isDeploying() {
  return call.deploy?.state === 'stopping_pilot' || call.deploy?.state === 'starting';
}

export function dismissConflict() {
  call.vramConflict = null;
  changed();
}

export function dismissDeploy() {
  call.deploy = null;
  changed();
}

const subscribers = new Set();
export function subscribe(fn) {
  subscribers.add(fn);
  return () => subscribers.delete(fn);
}
function changed(what = 'state', detail = null) {
  for (const fn of subscribers) fn(what, detail);
}

export function isActive() {
  return ['starting', 'listening', 'stopping'].includes(call.state.status);
}

/** True while a session exists or an engine may hold memory, so there is something to end. */
export function canStop() {
  return isActive() || call.starting || !!call.state.session || call.activeRequest || call.engineHeld || !!call.statusInfo?.engine?.running;
}

export function videoMode() {
  return call.capture?.active ? call.capture.videoMode : call.videoChoice;
}

let listening = null;
/** Subscribes to backend events once for the life of the app; a failure can be retried by the next call. */
export function connect() {
  if (!listening) {
    listening = (async () => {
      // A listener left behind would handle every event twice and play each reply twice.
      const offs = [];
      try {
        offs.push(await listen('live://event', onLiveEvent));
        offs.push(await listen('task://progress', onTaskProgress));
      } catch (e) {
        for (const off of offs.splice(0)) { try { off?.(); } catch { /* detached */ } }
        listening = null;
        throw e;
      }
    })();
  }
  return listening;
}

export function setStatusInfo(status) {
  call.statusInfo = status;
  call.engineHeld = !!status?.engine?.running;
  changed();
}

export function setMic(id) {
  call.micId = id || '';
  try {
    if (id) globalThis.localStorage?.setItem(MIC_PREF, id);
    else globalThis.localStorage?.removeItem(MIC_PREF);
  } catch { /* private storage */ }
}

export function setMuted(muted) {
  call.muted = !!muted;
  call.capture?.setMuted?.(call.muted);
  changed();
}

/** getUserMedia failures a person can act on; anything else keeps the browser's own words. */
function micCode(error) {
  if (error?.name === 'NotAllowedError' || error?.name === 'SecurityError') return 'live_mic_denied';
  if (error?.name === 'NotFoundError' || error?.name === 'OverconstrainedError') return 'live_mic_not_found';
  if (error?.name === 'NotReadableError') return 'live_mic_busy';
  return 'live_mic_failed';
}

function fail(code, detail) {
  call.lastError = null;
  call.state.error = { code, params: { detail: String(detail) } };
}

/** Turns camera or screen on or off. Before a call this only records the choice. */
export async function setVideo(mode) {
  const next = ['camera', 'screen'].includes(mode) ? mode : 'none';
  if (!call.capture?.active) {
    call.videoChoice = next;
    changed();
    return;
  }
  const capture = call.capture;
  if (call.state.error?.code === 'live_video_failed') call.state.error = null;
  try {
    await capture.setVideo(next);
  } catch (e) {
    // The call goes on with sound; only the picture could not be opened.
    if (call.capture === capture) fail('live_video_failed', e?.message || e);
  }
  if (call.capture === capture) call.videoChoice = capture.videoMode;
  changed('video');
}

export async function bargeIn() {
  try { call.playback?.clear(); } catch { /* already gone */ }
  reduceLiveEvent(call.state, { type: 'live.barge_in' }, { now: performance.now() });
  try { await api.liveBargeIn(); } catch { /* the next audio unit still reaches the engine */ }
  changed();
}

function releaseCapture() {
  const capture = call.capture;
  call.capture = null;
  try { capture?.stop(); } catch { /* already stopped */ }
}

function clearPlayback() {
  try { call.playback?.clear(); } catch { /* already gone */ }
}

/**
 * Starts a call. Must run inside a click so the webview allows sound and screen capture. A
 * conversation id continues that saved conversation; stopInstance also stops the running model.
 */
export async function start({ params = {}, conversationId = null, stopInstance = false } = {}) {
  if (call.starting || isActive()) return;
  call.starting = true;
  call.lastError = null;
  call.vramConflict = null;
  const token = ++call.token;
  const video = ['camera', 'screen'].includes(call.videoChoice) ? call.videoChoice : 'none';
  call.state = { ...initialState(), status: 'starting' };
  call.muted = false;
  call.heardSound = false;
  call.listenSince = 0;
  if (!call.playback) call.playback = createLivePlayback();
  // Create and resume the output context inside the click, before any await can lose the gesture.
  try { void call.playback.prepare?.(); } catch { /* later play reports */ }
  const capture = new LiveCapture({
    onUnit: (unit) => { void onAudioUnit(unit, token); },
    onError: (err) => {
      if (call.token !== token || call.capture !== capture) return;
      call.lastError = String(err?.message || err);
      call.state.error = { detail: call.lastError };
      changed();
    },
    onVideoEnded: () => {
      if (call.capture !== capture) return;
      call.videoChoice = 'none';
      changed('video');
    },
  });
  capture.deviceId = call.micId || null;
  call.capture = capture;
  changed();
  let captureStarted = false;
  try {
    await connect();
    captureStarted = await capture.start({ videoMode: video });
  } catch (e) {
    capture.stop();
    if (call.token === token && call.capture === capture) {
      call.starting = false;
      call.state.status = 'error';
      fail(video === 'none' ? micCode(e) : 'live_video_failed', e?.message || e);
      changed();
    }
    return;
  }
  if (call.token !== token || call.capture !== capture || captureStarted === false) { capture.stop(); return; }
  call.activeRequest = true;
  changed();
  try {
    // Always a picture-capable session, so camera and screen can be switched during the call.
    const extra = {};
    if (conversationId) extra.conversation_id = conversationId;
    if (stopInstance) extra.stop_instance = true;
    const started = await api.liveStart('omni', params, extra);
    if (call.token === token) {
      if (started && started.engine) {
        call.statusInfo = started;
        call.engineHeld = !!started.engine.running;
      } else {
        call.engineHeld = true;
      }
    }
  } catch (e) {
    if (call.token !== token) { capture.stop(); return; }
    call.starting = false;
    call.activeRequest = false;
    try { capture.stop(); } catch { /* already stopped */ }
    call.lastError = null;
    if (e?.code === 'live_vram_conflict') {
      // Not a failure: the user decides whether the running model makes room.
      call.vramConflict = { conversationId, params, model: String(e.params?.model || e.params?.detail || '') };
      call.state.status = 'idle';
      changed();
      return;
    }
    call.state.status = 'error';
    call.state.error = { code: e?.code || 'live_start_failed', params: e?.params || { detail: e?.message || String(e) } };
    changed();
    // A rejected start can be a validation error that happens before the old engine is stopped;
    // ask the backend whether an owned engine is still holding VRAM so End stays available.
    try {
      const st = await api.liveStatus();
      if (call.token === token) setStatusInfo(st);
    } catch { /* keep the conservative engineHeld value */ }
    return;
  }
  if (call.token !== token) return;
  call.starting = false;
  if (call.state.status === 'idle') call.state.status = 'starting';
  changed();
}

export async function stop() {
  call.token += 1;
  call.starting = false;
  call.activeRequest = false;
  releaseCapture();
  clearPlayback();
  call.state.status = 'stopping';
  call.state.confirms = [];
  changed();
  let next = null;
  let failure = null;
  try { next = await api.liveStop(); } catch (e) { failure = e?.message || String(e); }
  const downloads = call.state.downloadProgress;
  const transcript = call.state.transcript;
  call.state = { ...initialState(), downloadProgress: downloads, transcript };
  call.muted = false;
  call.lastError = failure;
  if (failure) call.state.error = { detail: failure };
  if (next) {
    call.statusInfo = next;
    call.engineHeld = !!next?.engine?.running;
  }
  changed('stopped');
}

export async function confirm(id, allow, offlinePilot = false, text = null) {
  try {
    await api.liveConfirm(id, allow, offlinePilot, text);
    if (String(id).startsWith('agent-')) dropAgentCard(id);
  } catch (e) {
    // A card the backend no longer knows cannot be answered; keeping it would only mislead.
    if (String(id).startsWith('agent-') && (e?.code === 'live_confirmation_expired' || e?.code === 'live_agent_busy')) dropAgentCard(id);
    changed();
    throw e;
  }
  changed();
}

async function onAudioUnit(unit, token) {
  const capture = call.capture;
  if (call.token !== token || !capture?.active) return;
  if (call.state.status !== 'listening') return;
  const level = rms(unit);
  const hasSpeech = level > SPEECH_RMS;
  if (hasSpeech) call.heardSound = true;
  if (hasSpeech && call.playback?.playing && level > BARGE_RMS && !call.bargeLatched) {
    call.bargeLatched = true;
    await bargeIn();
  } else if (level < SPEECH_RMS * 0.5) {
    call.bargeLatched = false;
  }
  let frame = null;
  if (capture.videoMode !== 'none') {
    try { frame = await capture.graspFrame(); } catch { frame = null; }
  }
  if (call.token !== token) return;
  const audio = float32ToBase64(unit);
  noteAudioUnitSent(call.state, performance.now(), hasSpeech);
  try {
    await api.liveAppendAudio(audio, frame);
  } catch (e) {
    if (call.token !== token || e?.code === 'live_no_session') return;
    call.lastError = null;
    call.state.error = { code: e?.code || 'live_start_failed', params: e?.params || { detail: e?.message || String(e) } };
  }
  changed('unit');
}

/** A reply chunk that cannot be decoded or played is shown on screen: silence must never be silent. */
function playReply(audio) {
  const report = (error) => {
    call.lastError = t('live.audio_failed', { detail: String(error?.message || error) });
    changed();
  };
  try {
    const samples = float32FromBase64(audio);
    if (samples.length) call.playback?.enqueue(samples)?.catch(report);
  } catch (error) {
    report(error);
  }
}

function onTaskProgress(payload) {
  if (!payload) return;
  if (payload.kind === 'live_agent') {
    const prev = call.agentConnect[payload.agent] || {};
    call.agentConnect[payload.agent] = { ...prev, ...payload, error: payload.error || null };
    // Pi ends at its download step, the others at the check; both carry the new list.
    if (payload.state === 'done') {
      delete call.agentConnect[payload.agent];
      applyAgents(payload.status);
    } else if (payload.state === 'cancelled') delete call.agentConnect[payload.agent];
    changed('agent-connect');
    return;
  }
  const state = call.state;
  const prev = state.downloadProgress[payload.task_id] || {};
  // The o5.5 weights report as live_model; every other model the Pilot downloads is a prepare run,
  // followed only when this call started it.
  const prepare = payload.kind === 'prepare' && payload.step === 'download' && !!state.downloadProgress[payload.task_id];
  if (payload.kind !== 'live_model' && !prepare) return;
  state.downloadProgress[payload.task_id] = {
    ...prev,
    status: payload.state === 'done' ? 'done' : payload.state === 'error' ? 'failed' : payload.state === 'cancelled' ? 'cancelled' : 'running',
    model: call.names.get(payload.task_id) || prev.model || prev.file || String(payload.file || payload.task_id || ''),
    file: payload.file || prev.file || '',
    pct: Number(payload.pct) || prev.pct || 0,
  };
  changed();
}

function rememberName(ev) {
  if (ev.type === 'live.confirm.request' && ev.card?.id) {
    const name = ev.card.model?.name || ev.card.model?.display || ev.card.model?.file;
    if (name) call.names.set(ev.card.id, String(name));
  }
  if (ev.type === 'live.tool.status' && ev.task_id && call.names.has(ev.id)) call.names.set(ev.task_id, call.names.get(ev.id));
}

function onLiveEvent(ev) {
  // Agent cards stay out of the call state: barge-in and call end must not clear them.
  if (onAgentEvent(ev)) return;
  rememberName(ev);
  reduceLiveEvent(call.state, ev, { now: performance.now() });
  if (ev.type === 'response.spoken.delta' && typeof ev.audio === 'string' && ev.audio.length > 0) {
    playReply(ev.audio);
  }
  if (ev.type === 'session.created') {
    call.listenSince = performance.now();
    call.heardSound = false;
  }
  if (ev.type === 'live.started') {
    call.engineHeld = true;
    call.conversationId = ev.conversation_id || null;
    // The handoff card has done its job once the Pilot is back.
    call.deploy = null;
  }
  if (ev.type === 'live.deploy.status') {
    call.deploy = {
      state: ev.state,
      model: String(ev.model?.name || ev.model?.file || ev.model || call.deploy?.model || ''),
      params: ev.params || call.deploy?.params || null,
      since: call.deploy?.since || performance.now(),
      port: ev.port ?? null,
      load_seconds: ev.load_seconds ?? null,
      error: ev.error ? String(ev.error?.detail || ev.error?.message || ev.error) : '',
    };
  }
  if (ev.type === 'live.failed') {
    // The start itself failed or the engine exited; the backend already cleaned up its owned engine.
    releaseCapture();
    clearPlayback();
    call.starting = false;
    call.activeRequest = false;
    call.engineHeld = false;
    if (call.statusInfo?.engine) call.statusInfo.engine.running = false;
  } else if (ev.type === 'live.context_renew_failed' || ev.type === 'live.session_closed' || ev.type === 'live.socket_closed' || ev.type === 'session.closed') {
    // The server closed the session or renewal failed, but the engine stays alive with VRAM held:
    // close capture and playback and keep End usable.
    releaseCapture();
    clearPlayback();
    call.starting = false;
  }
  if (ev.type === 'live.stopped') {
    // Invalidate any in-flight start or capture permission belonging to the stopped session.
    call.token += 1;
    releaseCapture();
    clearPlayback();
    call.starting = false;
    call.activeRequest = false;
    call.engineHeld = false;
    if (call.statusInfo?.engine) call.statusInfo.engine.running = false;
  }
  if (ev.type === 'live.barge_in') clearPlayback();
  changed(ev.type);
}
