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
};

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
function changed(what = 'state') {
  for (const fn of subscribers) fn(what);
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

export async function confirm(id, allow, offlinePilot = false) {
  await api.liveConfirm(id, allow, offlinePilot);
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
