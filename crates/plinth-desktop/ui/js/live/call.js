// The Live call itself, independent of any page: devices, playback, backend events and the requests that
// start and stop the engine. Leaving the Live page does not end it; the screen and the top-bar pill both
// subscribe and draw what is here. Only an explicit End (or hiding the window to the tray) ends a call.
import { api, listen } from '../api.js';
import { t } from '../i18n.js';
import { toast } from '../util.js';
import { refresh } from '../store.js';
import {
  initialState,
  reduceLiveEvent,
  noteAudioUnitSent,
  noteTypedInput,
  float32FromBase64,
  float32ToBase64,
  rms,
} from './protocol.js';
import { createLivePlayback } from './playback.js';
import { LiveCapture } from './capture.js';
import { EchoGuard, SPEECH_RMS } from './echo.js';
import { BargeGate, collectSpeechAudio, UplinkPacker } from './barge.js';
import {
  loadAudioPrefs,
  saveAudioPrefs,
  parseDevices,
  resolveDevice,
  labelAmbiguous,
  devicesAreLabelled,
  outputKind,
  sinkSelectionSupported,
} from './audio.js';

const initialAudioPrefs = loadAudioPrefs();
let echoGuard = null;
let bargeGate = new BargeGate();
let gatedHistory = [];
let uplinkPacker = new UplinkPacker();
let audioSync = null;
let audioAgain = false;
let deviceListenerInstalled = false;
let lastInputSignature = null;
let skipMicSwitchOnce = false;
let micSwitchBusy = 0;
let micRefreshAgain = false;
let micDirtyDuringStart = false;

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
  /** Numbers from the latest audio unit (barge gate + echo explanation) for real-machine diagnostics. */
  audioDiag: null,
  /** Camera or screen chosen before the call starts; during a call the capture's own mode counts. */
  videoChoice: 'none',
  micId: initialAudioPrefs.input?.deviceId || '',
  micLabel: initialAudioPrefs.input?.label || '',
  micAmbiguous: initialAudioPrefs.input?.ambiguous === true,
  speakerId: initialAudioPrefs.output?.deviceId || '',
  speakerLabel: initialAudioPrefs.output?.label || '',
  speakerAmbiguous: initialAudioPrefs.output?.ambiguous === true,
  micDevices: [],
  speakerDevices: [],
  defaultMicLabel: '',
  defaultSpeakerLabel: '',
  devicesLabelled: false,
  sinkSupported: sinkSelectionSupported(),
  micMissing: false,
  speakerMissing: false,
  micFallbackLabel: '',
  speakerFallbackLabel: '',
  /** True only for speaker audio that got past the guard (residual above speech, explained by reference). */
  echoDetected: false,
  echoActive: false,
  browserEchoCancellation: null,
  muted: false,
  /** No microphone (missing or denied): the call runs in typing mode. */
  typing: false,
  micOffKey: null,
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
  /** Running and recent web_search tasks (`live.web.status`). */
  webTasks: [],
  /** Finished search cards the user closed; restore snapshots and late events must not bring them back. */
  dismissedWebTasks: new Set(),
  /** Unsent text typed into a task card's add-line field, by task id, kept across status redraws. */
  taskLineDrafts: new Map(),
  /** When each pending approval card first arrived (epoch ms), for priority ordering. */
  approvalSeen: new Map(),
  /** Finished task-card keys whose result the user has seen (run:<id>, web:<id>). */
  resultSeen: new Set(),
  /** Card key requested from the pet attention badge; the Live screen shows it and clears it. */
  focusCard: null,
  /** Token of the shown approval card; audio/typed input is tagged with it so pre-switch input never counts. */
  shownToken: Math.floor(Math.random() * 0xffffffffffff) + 1,
  /** Task ids with an add-line request currently in flight, so Enter/click cannot submit twice. */
  taskLineSending: new Set(),
  /** Run the user closed, and the finished run already seen on the Live page. */
  agentDismissed: null,
  agentSeen: null,
  /** Connect progress by agent id. */
  agentConnect: {},
  /** A call the backend still holds after this page was reloaded (see restoreFromStatus). */
  detached: null,
  /** The one-click setup task (engine + model + Pi + voice): task id, step, percentage, speed and error. Survives leaving the page. */
  setup: null,
  /** The one-click model download: task id, state, percentage and bytes. It survives a page reload (live_status lists it). */
  modelDl: null,
  /** The one-click engine component download, likewise restored from live_status.downloads after a reload. */
  componentDl: null,
  /** The selected preset voice's download: voice id, state, percentage and bytes. Survives a page reload through live_status.downloads. */
  voiceDl: null,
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

/** Shows a specific task/approval card when its pet attention badge is clicked. */
export function focusTaskCard(key) {
  call.focusCard = key ? String(key) : null;
  changed('focus-card');
}

/** New shown-card epoch: audio/typed input captured before it cannot count for the newly shown card. */
export function newShownToken() {
  call.shownToken = (call.shownToken % 0xffffffffffff) + 1;
  return call.shownToken;
}

/** Drops microphone samples still buffered for the previous shown card so they are never sent under the new token. */
export function clearPendingAudio() {
  try { call.capture?.acc?.reset?.(); } catch { /* no capture */ }
  // Drop partial packed/gated audio captured under the previous shown card too.
  gatedHistory = [];
  uplinkPacker.reset();
}

const webTaskFinished = (state) => state === 'done' || state === 'failed' || state === 'cancelled';

function upsertWebTask(ev) {
  const id = String(ev?.id || '');
  if (!id || call.dismissedWebTasks.has(id)) return;
  const prev = call.webTasks.find((t) => t.id === id);
  // A late add-line event cloned before finish must not revive a terminal card as running.
  if (prev && webTaskFinished(prev.state) && !webTaskFinished(ev.state)) return;
  const task = { ...(prev || {}), ...ev, id, notes: Array.isArray(ev.notes) ? ev.notes : (prev?.notes || []) };
  const i = call.webTasks.findIndex((t) => t.id === id);
  if (i >= 0) call.webTasks[i] = task;
  else call.webTasks.push(task);
  // Prune only finished history: a running search keeps its card, Stop and add-line controls even
  // when more than eight searches are active at once.
  while (call.webTasks.length > 8) {
    const drop = call.webTasks.findIndex((t) => t.state !== 'running');
    if (drop < 0) break;
    call.webTasks.splice(drop, 1);
  }
}

export function dismissWebTask(id) {
  const key = String(id || '');
  if (!key) return;
  call.dismissedWebTasks.add(key);
  call.webTasks = call.webTasks.filter((t) => t.id !== key);
  call.taskLineDrafts.delete(key);
  changed();
}

export function activeAgentRun() {
  const run = call.agentRun;
  return run && !['done', 'failed', 'stopped'].includes(run.state) ? run : null;
}

export function runningTaskCount() {
  return (activeAgentRun() ? 1 : 0) + call.webTasks.filter((t) => t.state === 'running').length;
}

export function hasRunningTasks() {
  return runningTaskCount() > 0;
}

/** Adds a typed line to the running task card (Pi/ACP task or web search). */
export async function addTaskLine(id, text) {
  const line = String(text ?? '').trim();
  if (!line) return false;
  const res = await api.liveTaskLine(id || null, line);
  changed('task-line', res);
  return res;
}

function addAgentCard(card) {
  if (!card?.id || resolvedAgentCards.has(card.id) || call.agentCards.some((c) => c.id === card.id)) return;
  if (!call.approvalSeen.has(card.id)) call.approvalSeen.set(card.id, Date.now());
  call.agentCards.push(card);
}

function dropAgentCard(id) {
  resolvedAgentCards.add(id);
  call.agentCards = call.agentCards.filter((c) => c.id !== id);
  call.agentDrafts.delete(id);
  call.approvalSeen.delete(id);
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

export async function stopAgent(id = null) {
  await api.liveAgentStop(id);
}

function onAgentEvent(ev) {
  if (ev.type === 'live.confirm.request' && isAgentCard(ev.card)) addAgentCard(ev.card);
  else if (ev.type === 'live.confirm.resolved' && String(ev.id).startsWith('agent-')) {
    // Who asked decides what is said when the request ran out.
    const card = call.agentCards.find((c) => c.id === ev.id);
    ev = { ...ev, agent_id: card?.agent?.id, timeout_s: card?.timeout_s };
    dropAgentCard(ev.id);
  } else if (ev.type === 'live.agent.status') {
    agentRunEvents += 1;
    call.agentRun = ev;
  } else if (ev.type === 'live.web.status') {
    upsertWebTask(ev);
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
  return isActive() || call.starting || !!call.state.session || call.activeRequest || call.engineHeld || !!call.statusInfo?.engine?.running || hasRunningTasks();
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

function persistAudio() {
  saveAudioPrefs({
    ...(call.micId ? { input: { deviceId: call.micId, label: call.micLabel || '', ...(call.micAmbiguous ? { ambiguous: true } : {}) } } : {}),
    ...(call.speakerId ? { output: { deviceId: call.speakerId, label: call.speakerLabel || '', ...(call.speakerAmbiguous ? { ambiguous: true } : {}) } } : {}),
  }, globalThis.localStorage);
}

function currentSpeakerLabel() {
  if (!call.sinkSupported) return call.defaultSpeakerLabel || '';
  if (call.speakerId && !call.speakerMissing) return call.speakerLabel || '';
  return call.defaultSpeakerLabel || '';
}

function updateEchoState() {
  const speaker = currentSpeakerLabel();
  const active = outputKind(speaker) !== 'headphones';
  if (echoGuard) {
    if (echoGuard.active !== active) {
      echoGuard.setActive(active);
      uplinkPacker.reset();
    }
  }
  call.echoActive = echoGuard ? echoGuard.active : active;
  if (!call.echoActive && call.echoDetected) call.echoDetected = false;
  if (call.capture) call.browserEchoCancellation = call.capture.browserEchoCancellation ?? null;
}

function makeEchoGuard() {
  return new EchoGuard({
    active: true,
    onDetect: (detected) => {
      if (call.echoDetected === detected) return;
      call.echoDetected = detected;
      changed('audio');
    },
  });
}

function ensurePlayback() {
  if (!call.playback) {
    call.playback = createLivePlayback({
      // Retention only makes sense while a microphone processor consumes it; typing mode has no uplink.
      onReference: (samples, rate, startMs) => { try { if (echoGuard && call.capture?.audioContext) echoGuard.onReference(samples, rate, startMs); } catch { /* guard must not break playback */ } },
      onReferenceClear: (atMs) => { try { echoGuard?.onReferenceClear(atMs); } catch { /* ignore */ } },
      onSinkError: (attempted) => handleSinkError(attempted),
    });
  }
  return call.playback;
}

function handleSinkError(attempted) {
  if (!attempted) return;
  const label = call.speakerLabel || '';
  const first = !call.speakerFallbackLabel;
  call.speakerMissing = true;
  call.speakerFallbackLabel = label || attempted;
  updateEchoState();
  changed('audio');
  if (first && isActive()) toast(t('live.audio_speaker_lost'), 'warning');
}

function installDeviceListener() {
  if (deviceListenerInstalled) return;
  const md = globalThis.navigator?.mediaDevices;
  if (!md || typeof md.addEventListener !== 'function') return;
  deviceListenerInstalled = true;
  md.addEventListener('devicechange', () => { void refreshAudioDevices(); });
}

/** Re-reads the device list, resolves remembered choices and lets a live call follow devices. */
export function refreshAudioDevices({ skipMicSwitch = false } = {}) {
  installDeviceListener();
  if (skipMicSwitch) skipMicSwitchOnce = true;
  if (audioSync) {
    audioAgain = true;
    return audioSync;
  }
  audioSync = (async () => {
    try {
      do {
        audioAgain = false;
        const skip = skipMicSwitchOnce;
        skipMicSwitchOnce = false;
        await refreshAudioDevicesOnce({ skipMicSwitch: skip });
      } while (audioAgain);
    } finally {
      skipMicSwitchOnce = false;
      audioSync = null;
    }
  })();
  return audioSync;
}

async function switchCaptureMic(capture, target, reason = 'switch', options = {}) {
  if (!capture?.active) return { ok: false, cancelled: true };
  const beforeFallback = call.micFallbackLabel;
  const result = await capture.switchMic(target, options);
  if (call.capture !== capture) return result;
  if (!result.ok) {
    if (!result.cancelled && !capture.micReady) {
      call.micFallbackLabel = call.micLabel || '';
      if (!call.typing) {
        call.typing = true;
        call.micOffKey = micOffKey(result.error);
        try { await api.liveSetTyping?.(true); } catch { /* the next typed turn carries the flag */ }
      }
    }
    updateEchoState();
    changed('audio');
    return result;
  }
  const fellBack = !!result.fellBack;
  call.browserEchoCancellation = capture.browserEchoCancellation ?? null;
  try { echoGuard?.resetFilter?.(); } catch { /* guard must not block a switch */ }
  if (call.micId && (fellBack || call.micMissing)) call.micFallbackLabel = call.micLabel || '';
  else if (!call.micId || !call.micMissing) {
    if (!fellBack) call.micFallbackLabel = '';
  }
  if (call.typing) {
    call.typing = false;
    call.micOffKey = null;
    try { await api.liveSetTyping?.(false); } catch { /* the next typed turn carries the flag */ }
  }
  if (fellBack && beforeFallback !== call.micFallbackLabel && isActive() && call.micId) toast(t('live.audio_mic_lost'), 'mic-off');
  updateEchoState();
  changed('audio');
  return result;
}

async function refreshAudioDevicesOnce({ skipMicSwitch = false } = {}) {
  const md = globalThis.navigator?.mediaDevices;
  if (call.capture) call.browserEchoCancellation = call.capture.browserEchoCancellation ?? null;
  call.sinkSupported = call.playback?.supportsSink?.() ?? sinkSelectionSupported();
  if (!md?.enumerateDevices) {
    updateEchoState();
    changed('audio');
    return;
  }
  let all = [];
  try { all = await md.enumerateDevices(); } catch { updateEchoState(); changed('audio'); return; }
  const parsed = parseDevices(all);
  const inputsLabelled = devicesAreLabelled(parsed.inputs);
  const outputsLabelled = devicesAreLabelled(parsed.outputs);
  const inputSignature = parsed.inputs.map((d) => d.deviceId).sort().join('|');
  const changedInputs = lastInputSignature !== null && lastInputSignature !== inputSignature;
  lastInputSignature = inputSignature;
  call.micDevices = parsed.inputs;
  call.speakerDevices = parsed.outputs;
  if (parsed.defaultInputLabel) call.defaultMicLabel = parsed.defaultInputLabel;
  if (parsed.defaultOutputLabel) call.defaultSpeakerLabel = parsed.defaultOutputLabel;
  call.devicesLabelled = inputsLabelled;
  const micRes = call.micId ? resolveDevice(parsed.inputs, { deviceId: call.micId, label: call.micLabel, ambiguous: call.micAmbiguous }) : { device: null, missing: false };
  const spkRes = call.speakerId ? resolveDevice(parsed.outputs, { deviceId: call.speakerId, label: call.speakerLabel, ambiguous: call.speakerAmbiguous }) : { device: null, missing: false };
  let saved = false;
  if (micRes.device) {
    if (call.micId && micRes.device.deviceId !== call.micId) { call.micId = micRes.device.deviceId; saved = true; }
    if (micRes.device.label && micRes.device.label !== call.micLabel) { call.micLabel = micRes.device.label; saved = true; }
    if (call.micId === micRes.device.deviceId) {
      const ambiguous = labelAmbiguous(parsed.inputs, micRes.device.label);
      if (ambiguous !== call.micAmbiguous) { call.micAmbiguous = ambiguous; saved = true; }
    }
  }
  if (spkRes.device) {
    if (call.speakerId && spkRes.device.deviceId !== call.speakerId) { call.speakerId = spkRes.device.deviceId; saved = true; }
    if (spkRes.device.label && spkRes.device.label !== call.speakerLabel) { call.speakerLabel = spkRes.device.label; saved = true; }
    if (call.speakerId === spkRes.device.deviceId) {
      const ambiguous = labelAmbiguous(parsed.outputs, spkRes.device.label);
      if (ambiguous !== call.speakerAmbiguous) { call.speakerAmbiguous = ambiguous; saved = true; }
    }
  }
  if (saved) persistAudio();
  const wasMicMissing = call.micMissing;
  const wasSpeakerMissing = call.speakerMissing;
  const micMissing = !!call.micId && inputsLabelled && !micRes.device;
  const spkMissing = !!call.speakerId && outputsLabelled && !spkRes.device;
  call.micMissing = micMissing;
  call.speakerMissing = spkMissing;
  const fellBackLive = !!(call.capture?.active && call.capture.micFallback && call.capture.requestedDeviceId === null && call.micId);
  if (micMissing) call.micFallbackLabel = call.micLabel || '';
  else if (fellBackLive) call.micFallbackLabel = call.micLabel || '';
  else if (!call.micId || micRes.device) call.micFallbackLabel = '';
  if (spkMissing) call.speakerFallbackLabel = call.speakerLabel || '';
  else if (!call.speakerId || spkRes.device) call.speakerFallbackLabel = '';

  const capture = call.capture;
  if (capture?.active && !skipMicSwitch) {
    if (micSwitchBusy > 0) {
      micRefreshAgain = true;
    } else {
      const chosenPresent = !!call.micId && !!micRes.device;
      const current = capture.requestedDeviceId ?? null;
      let target = null;
      let reason = 'switch';
      let shouldSwitch = false;
      if (chosenPresent) {
        target = micRes.device.deviceId;
        if (current !== target || !capture.micReady) { shouldSwitch = true; reason = capture.micFallback || call.micFallbackLabel ? 'restore' : 'switch'; }
      } else if (call.micId) {
        target = null;
        if (current !== null || !capture.micReady) { shouldSwitch = true; reason = 'lost'; }
      } else if (!call.micId) {
        if (current !== null || !capture.micReady || (changedInputs && capture.micReady)) { shouldSwitch = true; target = null; reason = 'follow'; }
      }
      if (shouldSwitch) await switchCaptureMic(capture, target, reason);
    }
  } else if (capture?.active && capture.micReady && !call.typing) {
    // even with skipMicSwitch the one-second timeline and risk state stay in sync
    updateEchoState();
  }

  const playback = call.playback;
  if (playback) {
    const desired = call.sinkSupported && call.speakerId && !call.speakerMissing ? (spkRes.device?.deviceId || call.speakerId) : '';
    if (call.sinkSupported && desired !== (playback.sinkId || '')) {
      const ok = await playback.setSinkId(desired);
      if (!ok && desired) {
        call.speakerMissing = true;
        call.speakerFallbackLabel = call.speakerLabel || desired;
      }
    }
  }
  updateEchoState();
  if (!wasMicMissing && call.micMissing && capture?.active && call.micId) toast(t('live.audio_mic_lost'), 'mic-off');
  if (spkMissing && !wasSpeakerMissing && playback?.playing) toast(t('live.audio_speaker_lost'), 'warning');
  changed('audio');
}

/** Picks a microphone (empty = system default); a live call switches its capture without restarting. */
export async function setMic(id) {
  const deviceId = id || '';
  const device = call.micDevices.find((d) => d.deviceId === deviceId);
  const prev = { id: call.micId, label: call.micLabel, missing: call.micMissing, fallback: call.micFallbackLabel, ambiguous: call.micAmbiguous };
  call.micId = deviceId;
  call.micLabel = deviceId ? (device?.label ?? (deviceId === prev.id ? prev.label : '')) : '';
  call.micAmbiguous = deviceId ? labelAmbiguous(call.micDevices, call.micLabel) : false;
  if (!deviceId) {
    call.micMissing = false;
    call.micFallbackLabel = '';
  } else {
    const res = resolveDevice(call.micDevices, { deviceId, label: call.micLabel });
    call.micMissing = !!call.devicesLabelled && !res.device;
    call.micFallbackLabel = call.micMissing ? call.micLabel : '';
  }
  persistAudio();
  const capture = call.capture;
  if (!capture?.active) {
    // A change during capture.start() (permission prompt / video open) is applied when startup finishes.
    if (capture && (capture.starting || call.starting)) micDirtyDuringStart = true;
    updateEchoState();
    changed('audio');
    return;
  }
  micSwitchBusy += 1;
  try {
    if (deviceId && call.micMissing) {
      const result = await switchCaptureMic(capture, null, 'lost');
      if (!result.ok && !result.cancelled) call.micFallbackLabel = call.micLabel;
      updateEchoState();
      changed('audio');
      return;
    }
    const result = await switchCaptureMic(capture, deviceId || null, deviceId ? 'switch' : 'follow', deviceId ? { fallback: false } : {});
    if (!result.ok && !result.cancelled) {
      call.micId = prev.id;
      call.micLabel = prev.label;
      call.micMissing = prev.missing;
      call.micFallbackLabel = prev.fallback;
      call.micAmbiguous = prev.ambiguous;
      persistAudio();
      toast(t('live.audio_switch_failed', { detail: result.error?.message || String(result.error) }), 'error');
    }
  } finally {
    micSwitchBusy -= 1;
    if (micSwitchBusy === 0 && micRefreshAgain) {
      micRefreshAgain = false;
      void refreshAudioDevices();
    }
  }
  updateEchoState();
  changed('audio');
}

/** Picks a speaker/headphones (empty = system default); a live call moves the playback sink in place. */
export function setSpeaker(id) {
  const deviceId = id || '';
  const device = call.speakerDevices.find((d) => d.deviceId === deviceId);
  call.speakerId = deviceId;
  call.speakerLabel = deviceId ? (device?.label ?? call.speakerLabel ?? '') : '';
  call.speakerAmbiguous = deviceId ? labelAmbiguous(call.speakerDevices, call.speakerLabel) : false;
  call.speakerMissing = false;
  call.speakerFallbackLabel = '';
  persistAudio();
  const playback = call.playback;
  if (playback) {
    const sink = call.sinkSupported && deviceId ? deviceId : '';
    if (sink !== (playback.sinkId || '')) {
      try { echoGuard?.resetFilter?.(); } catch { /* guard must not block a switch */ }
      // onSinkError reports a current failure; stale failures are ignored by the player.
      void Promise.resolve(playback.setSinkId(sink)).catch(() => {});
    }
  }
  updateEchoState();
  changed('audio');
}

export function setMuted(muted) {
  call.muted = !!muted;
  if (call.muted) {
    gatedHistory = [];
    uplinkPacker.reset();
    bargeGate.reset();
  }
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

function micOffKey(error) {
  if (error?.name === 'NotAllowedError' || error?.name === 'SecurityError') return 'live.mic_off_denied';
  if (error?.name === 'NotFoundError' || error?.name === 'OverconstrainedError') return 'live.mic_off_missing';
  if (error?.name === 'NotReadableError') return 'live.mic_off_busy';
  return 'live.mic_off_unavailable';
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
  gatedHistory = [];
  try { call.playback?.clear(); } catch { /* already gone */ }
  reduceLiveEvent(call.state, { type: 'live.barge_in' }, { now: performance.now() });
  try { await api.liveBargeIn(); } catch { /* the next audio unit still reaches the engine */ }
  changed();
}

function releaseCapture() {
  const capture = call.capture;
  call.capture = null;
  try { capture?.stop(); } catch { /* already stopped */ }
  if (echoGuard) {
    echoGuard.reset();
    echoGuard = null;
  }
  call.echoDetected = false;
  call.echoActive = false;
  call.browserEchoCancellation = null;
  bargeGate.reset();
  gatedHistory = [];
  uplinkPacker.reset();
}

function clearPlayback() {
  try { call.playback?.clear(); } catch { /* already gone */ }
}

/**
 * Starts a call. Must run inside a click so the webview allows sound and screen capture. A
 * conversation id continues that saved conversation; stopInstance also stops the running model.
 */
export async function start({ params = {}, conversationId = null, stopInstance = false, attach = false } = {}) {
  if (call.starting || isActive()) return;
  call.starting = true;
  call.lastError = null;
  call.vramConflict = null;
  const token = ++call.token;
  const video = ['camera', 'screen'].includes(call.videoChoice) ? call.videoChoice : 'none';
  call.state = { ...initialState(), status: 'starting' };
  call.muted = false;
  call.typing = false;
  call.micOffKey = null;
  call.heardSound = false;
  call.listenSince = 0;
  call.echoDetected = false;
  call.echoActive = true;
  micDirtyDuringStart = false;
  echoGuard = makeEchoGuard();
  bargeGate = new BargeGate();
  gatedHistory = [];
  uplinkPacker.reset();
  const playback = ensurePlayback();
  const initialSink = call.sinkSupported && call.speakerId && !call.speakerMissing ? call.speakerId : '';
  if ((playback.sinkId || '') !== initialSink) {
    // onSinkError reports a current failure; stale failures are ignored by the player.
    void playback.setSinkId(initialSink).catch(() => {});
  }
  // Create and resume the output context inside the click, before any await can lose the gesture.
  try { void playback.prepare?.(); } catch { /* later play reports */ }
  const capture = new LiveCapture({
    onUnit: (unit, unitEndMs) => { void onAudioUnit(unit, token, unitEndMs); },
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
    onMicEnded: () => {
      if (call.capture !== capture) return;
      call.micMissing = !!call.micId;
      if (call.micId) call.micFallbackLabel = call.micLabel || '';
      updateEchoState();
      changed('audio');
      void refreshAudioDevices();
    },
    echo: echoGuard,
  });
  const startedMicId = call.micId;
  capture.deviceId = call.micId || null;
  call.capture = capture;
  changed();
  let captureStarted = false;
  try {
    await connect();
    captureStarted = await capture.start({ videoMode: video });
  } catch (e) {
    micDirtyDuringStart = false;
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
  call.typing = !capture.micReady;
  call.micOffKey = call.typing ? micOffKey(capture.micError) : null;
  call.browserEchoCancellation = capture.browserEchoCancellation ?? null;
  if (call.micId && capture.micFallback) call.micFallbackLabel = call.micLabel || '';
  call.activeRequest = true;
  await refreshAudioDevices({ skipMicSwitch: true }).catch(() => {});
  if (call.token !== token || call.capture !== capture) { capture.stop(); return; }
  if (micDirtyDuringStart || call.micId !== startedMicId) {
    micDirtyDuringStart = false;
    const res = call.micId
      ? resolveDevice(call.micDevices, { deviceId: call.micId, label: call.micLabel, ambiguous: call.micAmbiguous })
      : { device: null, missing: false };
    const chosenPresent = !!call.micId && !!res.device;
    const target = chosenPresent ? res.device.deviceId : null;
    const current = capture.requestedDeviceId ?? null;
    if (!capture.micReady || target !== current) {
      const previousLabel = call.micLabel;
      const result = await switchCaptureMic(capture, target, chosenPresent ? 'switch' : 'lost', chosenPresent ? { fallback: false } : {});
      if (!result.ok && !result.cancelled) {
        // Keep the panel honest about the microphone the capture actually opened.
        const actual = current ? call.micDevices.find((d) => d.deviceId === current) : null;
        call.micId = actual ? actual.deviceId : '';
        call.micLabel = actual?.label || '';
        call.micAmbiguous = actual ? labelAmbiguous(call.micDevices, actual.label) : false;
        call.micMissing = !!call.micId && call.devicesLabelled && !actual;
        call.micFallbackLabel = call.micMissing ? (previousLabel || '') : '';
        persistAudio();
        toast(t('live.audio_switch_failed', { detail: result.error?.message || String(result.error) }), 'error');
      }
      updateEchoState();
      changed('audio');
    }
  }
  if (call.token !== token || call.capture !== capture) { capture.stop(); return; }
  if (call.micId && capture.micFallback && capture.requestedDeviceId === null) call.micFallbackLabel = call.micLabel || '';
  if (attach && call.detached) {
    // The backend call outlived a page reload: only the microphone is opened again, nothing is restarted.
    call.starting = false;
    call.engineHeld = true;
    call.conversationId = call.detached.conversation_id;
    call.detached = null;
    call.state.status = 'listening';
    call.state.session = { ...(call.state.session || {}), session_created: true, input_mode: 'omni' };
    call.listenSince = performance.now();
    try { await api.liveSetTyping?.(!!call.typing); } catch { /* the next typed turn carries the flag again */ }
    changed('attached');
    return;
  }
  changed();
  try {
    // Always a picture-capable session, so camera and screen can be switched during the call.
    const extra = {};
    if (conversationId) extra.conversation_id = conversationId;
    if (stopInstance) extra.stop_instance = true;
    if (call.typing) extra.typing = true;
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

export async function stop(keepTasks = false) {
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
  try { next = await api.liveStopChoice(!!keepTasks); } catch (e) { failure = e?.message || String(e); }
  const downloads = call.state.downloadProgress;
  const transcript = call.state.transcript;
  call.state = { ...initialState(), downloadProgress: downloads, transcript };
  call.muted = false;
  call.typing = false;
  call.micOffKey = null;
  call.echoDetected = false;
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

/** Sends a typed user turn. Works with the microphone off (typing mode) and with it on; sending while the model is speaking
 *  barges in first, like speaking over it. In typing mode the backend sends one on-demand unit so the model answers now. */
export async function sendText(text, shownToken = call.shownToken) {
  const value = String(text ?? '').trim();
  if (!value) return false;
  if (!isActive() || call.state.status !== 'listening') {
    const e = new Error('Live is not listening');
    e.code = 'live_no_session';
    throw e;
  }
  if (call.playback?.playing || call.state.currentText.trim()) {
    await bargeIn();
  }
  let frame = null;
  let frameMode = 'none';
  const capture = call.capture;
  if (capture?.active && capture.videoMode !== 'none') {
    // Save the source before awaiting the JPEG encode: switching camera/screen mid-grasp must not
    // relabel the old frame with the new source.
    const mode = capture.videoMode;
    try { frame = await capture.graspFrame(); frameMode = mode; } catch { frame = null; }
  }
  noteTypedInput(call.state, value, performance.now());
  const typedId = call.state.currentId;
  try {
    await api.liveSendText(value, frame, !!call.typing, shownToken, frame ? frameMode : 'none');
    changed('typed');
    return true;
  } catch (e) {
    // The turn never reached the session: drop the optimistic User row and leave the record honest.
    call.state.transcript = call.state.transcript.filter((x) => x.id !== typedId);
    if (!call.state.currentText.trim()) call.state.awaitingFirstAudio = false;
    changed();
    throw e;
  }
}

async function onAudioUnit(unit, token, unitEndMs) {
  const capture = call.capture;
  if (call.token !== token || !capture?.active) return;
  if (call.state.status !== 'listening') return;
  // No microphone ready (typing mode / device lost): never upload periodic units or touch the
  // backend's typing flag until a replacement microphone is open.
  if (!capture.micReady || call.typing) return;
  // Bind this unit to the card shown when it was captured, before any await can lose the race to a switch.
  const shownToken = call.shownToken;
  // Muted uplink stays exactly zero even if a transform produced anything; discard any retained speech.
  if (call.muted) {
    unit = new Float32Array(unit.length);
    gatedHistory = [];
    uplinkPacker.reset();
  }
  const now = Number.isFinite(unitEndMs) ? unitEndMs : performance.now();
  const playbackActive = !!call.playback?.playing;
  const echoGuarded = !!call.echoActive;
  const headphones = !echoGuarded;
  const echoInfo = echoGuard?.explanationForWindow?.(now) || { active: false, correlation: 0, residualRms: 0 };
  const echoSpans = echoGuard?.recentEchoSpans?.(now) || [];
  const decision = bargeGate.update(unit, {
    atMs: now,
    playbackActive,
    echoGuarded,
    echoReferenceActive: !!echoInfo.active,
    echoCorrelation: echoInfo.correlation || 0,
    echoSpans,
    silent: call.muted,
  });
  const level = decision.level ?? rms(unit);
  // Page-established quiet: the echo-cancelled residual before any speaker gating is below speech level.
  const voiceQuiet = !call.muted && level <= SPEECH_RMS;
  call.audioDiag = {
    at: Math.round(now),
    level: Number(level.toFixed(4)),
    speechMs: Math.round(decision.speechMs || 0),
    variation: Number((decision.variation || 0).toFixed(2)),
    speechLike: !!decision.speechLike,
    echoCorrelation: Number((echoInfo.correlation || 0).toFixed(3)),
    echoActive: !!echoInfo.active,
    echoResidualRms: Number((echoInfo.residualRms || 0).toFixed(4)),
    barge: !!decision.barge,
    gated: !!decision.gated,
    headphones,
  };
  let outUnit = unit;
  let collectedOnset = false;
  if (echoGuarded && decision.speechStartMs != null && (decision.barge || gatedHistory.length > 0 || decision.echoExplained)) {
    // Speakers held the onset while gated; recover it for a barge or when the qualifying speech
    // run finishes after playback ended naturally. Headphones already sent every unit unchanged.
    const speechAudio = collectSpeechAudio(gatedHistory, unit, now, decision.speechStartMs);
    if (speechAudio.length) {
      outUnit = speechAudio;
      collectedOnset = true;
    }
    gatedHistory = [];
  }
  if (decision.barge) {
    gatedHistory = [];
    await bargeIn();
    if (call.token !== token) return;
  }
  const stillPlaying = !!call.playback?.playing;
  // Only recognised speakers need echo gating. With headphones the microphone stays live in
  // both directions while the model speaks; barge detection still stops playback.
  const sendSilence = decision.barge ? false : (echoGuarded && (decision.gated || stillPlaying));
  if (sendSilence) {
    gatedHistory.push({ endMs: now, samples: new Float32Array(unit) });
    if (gatedHistory.length > 3) gatedHistory.shift();
  } else if (!decision.barge) {
    const keepsOnset = echoGuarded && decision.speechLike && gatedHistory.length > 0;
    if (!keepsOnset) gatedHistory = [];
  }
  const modelSpeaking = echoGuarded && (sendSilence || stillPlaying);
  let chunks;
  if (call.muted) chunks = [unit];
  else if (sendSilence) {
    // A gating boundary ends the previous utterance; never splice its remainder into later speech.
    uplinkPacker.reset();
    chunks = [new Float32Array(unit.length)];
  } else if (headphones) {
    uplinkPacker.reset();
    chunks = [unit];
  } else if (collectedOnset) chunks = uplinkPacker.push(outUnit);
  else if (uplinkPacker.pendingSamples > 0) chunks = uplinkPacker.push(unit);
  else chunks = [unit];
  if (call.audioDiag) {
    call.audioDiag.sentSilence = sendSilence;
    call.audioDiag.modelSpeaking = modelSpeaking;
    call.audioDiag.headphones = headphones;
    call.audioDiag.forwardedSamples = outUnit.length;
    call.audioDiag.forwardedUnits = chunks.length;
  }
  const hasSpeech = !sendSilence && (decision.speechLike || level > SPEECH_RMS);
  if (hasSpeech) call.heardSound = true;
  if (!chunks.length) return;
  let frame = null;
  let frameMode = 'none';
  const mode = capture.videoMode;
  if (mode !== 'none') {
    try { frame = await capture.graspFrame(); frameMode = mode; } catch { frame = null; }
  }
  if (call.token !== token) return;
  noteAudioUnitSent(call.state, performance.now(), hasSpeech);
  for (let i = 0; i < chunks.length; i += 1) {
    if (call.token !== token) return;
    const audio = float32ToBase64(chunks[i]);
    try {
      await api.liveAppendAudio(audio, i === 0 ? frame : null, modelSpeaking, headphones, shownToken, voiceQuiet, i === 0 && frame ? frameMode : 'none');
    } catch (e) {
      if (call.token !== token || e?.code === 'live_no_session') return;
      call.lastError = null;
      call.state.error = { code: e?.code || 'live_start_failed', params: e?.params || { detail: e?.message || String(e) } };
      break;
    }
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

/** Remembers the model choice for the next call; the current call keeps its model and downloads stay on disk. */
export async function setModelVariant(variant) {
  const status = await api.liveSetModelVariant(variant);
  if (status) setStatusInfo(status);
  else changed('model-variant');
  return status;
}

/** The one-click model download shown in the settings; `live_status.downloads` brings it back after a reload. */
export async function downloadModel(tier) {
  const started = await api.liveModelDownload(tier);
  if (started?.status === 'present') {
    call.modelDl = { state: 'done', task_id: '', pct: 1 };
    setStatusInfo(await api.liveStatus());
    return;
  }
  call.modelDl = { state: 'running', task_id: started?.task_id || '', pct: 0, bytes_done: 0, bytes_total: Number(started?.bytes_total) || 0 };
  changed('model-download');
}

export async function startSetup(tier = '') {
  try {
    const started = await api.liveSetupStart(tier);
    if (started?.setup) {
      const cur = call.setup;
      const next = started.setup;
      if (!cur || cur.task_id !== next.task_id || (Number(cur.updated_ms) || 0) <= (Number(next.updated_ms) || 0)) {
        call.setup = { ...next, updated_ms: next.updated_ms || Date.now() };
        changed('setup');
      }
    }
    if (started?.status === 'present' || started?.status === 'done') {
      call.setup = null;
      setStatusInfo(await api.liveStatus());
      changed('setup');
    }
    return started;
  } catch (e) {
    call.setup = { task_id: '', state: 'failed', error: e?.coded || { code: 'live_setup_config_failed', params: {}, detail: String(e?.message || e) }, updated_ms: Date.now() };
    changed('setup');
    return null;
  }
}

export async function cancelSetup(taskId) {
  const id = taskId || call.setup?.task_id;
  if (id) await api.downloadCancel(id);
}

export async function cancelModelDownload(taskId) {
  if (taskId) await api.downloadCancel(taskId);
}

/** The one-click engine download; a healthy install answers `present` and just refreshes status. */
export async function downloadComponent() {
  const started = await api.liveComponentInstall();
  if (started?.status === 'present') {
    call.componentDl = { state: 'done', task_id: '', pct: 1 };
    setStatusInfo(await api.liveStatus());
    return;
  }
  call.componentDl = { state: 'running', task_id: started?.task_id || '', pct: 0, bytes_done: 0, bytes_total: Number(started?.bytes_total) || 0, step: 'download' };
  changed('component-download');
}

export async function cancelComponentDownload(taskId) {
  if (taskId) await api.downloadCancel(taskId);
}

/** Saves the preset voice chosen before a call starts; a non-default voice not yet on disk downloads on demand. */
export async function setVoice(id) {
  const status = await api.liveSetVoice(id);
  if (status) setStatusInfo(status);
  const item = status?.voices?.items?.find((x) => x.id === id);
  if (id !== 'default' && item && !item.installed) {
    await downloadVoice(id);
  } else {
    call.voiceDl = null;
    changed('voice');
  }
}

/** Downloads the pinned files of one preset voice; a healthy install answers `present` and refreshes status. */
export async function downloadVoice(id) {
  const started = await api.liveVoiceDownload(id);
  if (started?.status === 'present') {
    call.voiceDl = null;
    setStatusInfo(await api.liveStatus());
    changed('voice-download');
    return;
  }
  call.voiceDl = { voice_id: id, state: 'running', task_id: started?.task_id || '', pct: 0, bytes_done: 0, bytes_total: Number(started?.bytes_total) || 0 };
  changed('voice-download');
}

export async function cancelVoiceDownload(taskId) {
  if (taskId) await api.downloadCancel(taskId);
}

const FIT_REPO = 'SC117/MiniCPM-o-5_5-FIT-GGUF';
const ABLITERATED_FIT_REPO = 'SC117/MiniCPM-o-5_5-abliterated-FIT-GGUF';
const LIVE_ENGINE_REPO = 'sc117-labs/plinth-live-engine';
const VOICE_REPO = 'SC117/Plinth-Live-Voices';

/**
 * What a reload loses and the backend still has: the running model download and a call that is still going. The download shows
 * its figures again; the call is offered as "reconnect" because the microphone has to be opened again by this page.
 */
export function restoreFromStatus(status) {
  if (!status) return;
  for (const d of status.downloads || []) {
    if (d.repo === LIVE_ENGINE_REPO) {
      const state = d.status === 'running' ? 'running' : d.status === 'done' ? 'done' : d.status === 'failed' ? 'error' : 'cancelled';
      if (!call.componentDl || call.componentDl.task_id === d.task_id || call.componentDl.state !== 'running') {
        call.componentDl = { task_id: d.task_id, state, pct: d.bytes_total ? d.bytes_done / d.bytes_total : 0, bytes_done: d.bytes_done, bytes_total: d.bytes_total, error: d.error, step: 'download' };
      }
    } else if (d.repo === FIT_REPO || d.repo === ABLITERATED_FIT_REPO) {
      const state = d.status === 'running' ? 'running' : d.status === 'done' ? 'done' : d.status === 'failed' ? 'error' : 'cancelled';
      if (!call.modelDl || call.modelDl.task_id === d.task_id || call.modelDl.state !== 'running') {
        call.modelDl = { task_id: d.task_id, state, pct: d.bytes_total ? d.bytes_done / d.bytes_total : 0, bytes_done: d.bytes_done, bytes_total: d.bytes_total, error: d.error };
      }
    } else if (d.repo === VOICE_REPO) {
      const voiceId = String(d.file || '').split('/')[0] || '';
      const selected = status.voices?.selected || status.voices?.default || 'default';
      const state = d.status === 'running' ? 'running' : d.status === 'failed' ? 'error' : d.status === 'cancelled' ? 'cancelled' : 'done';
      if (voiceId === selected && (state === 'running' || state === 'error')) {
        call.voiceDl = { voice_id: voiceId, task_id: d.task_id, state, pct: d.bytes_total ? d.bytes_done / d.bytes_total : 0, bytes_done: d.bytes_done, bytes_total: d.bytes_total, error: d.error || null };
      }
    } else if (d.status === 'running' && !call.state.downloadProgress[d.task_id]) {
      call.state.downloadProgress[d.task_id] = { status: 'running', model: String(d.file || d.repo || d.task_id), file: String(d.file || ''), pct: d.bytes_total ? d.bytes_done / d.bytes_total : 0 };
    }
  }
  const setupTask = status.setup?.task;
  if (setupTask && setupTask.task_id) {
    const same = call.setup?.task_id === setupTask.task_id;
    const keep = setupTask.state === 'running' || setupTask.state === 'failed' || setupTask.state === 'cancelled' || setupTask.pi_failed === true;
    if (keep && (!same || (Number(call.setup?.updated_ms) || 0) <= (Number(setupTask.updated_ms) || 0))) call.setup = setupTask;
    else if (!keep && same && call.setup?.state === 'running') call.setup = null;
  }
  for (const t of status.web_tasks || []) {
    if (call.dismissedWebTasks.has(String(t.id || ''))) continue;
    const existing = call.webTasks.find((x) => x.id === t.id);
    // A task id is unique per backend search: once terminal it can never run again, and a live event
    // already received is newer than this snapshot, so a stale running snapshot never revives/overwrites it.
    if (existing && (existing.state !== 'running' || t.state === 'running')) continue;
    upsertWebTask(t);
  }
  const s = status.session;
  call.detached = s?.active && !isActive() && !call.starting ? { input_mode: s.input_mode, conversation_id: s.conversation_id || null } : null;
  changed('restore');
}

function onTaskProgress(payload) {
  if (!payload) return;
  if (payload.kind === 'live_setup') {
    const prev = call.setup && (!call.setup.task_id || call.setup.task_id === payload.task_id) ? call.setup : {};
    call.setup = { ...prev, ...payload, updated_ms: payload.ts_ms ?? payload.updated_ms ?? Date.now() };
    if (payload.state === 'done' || payload.state === 'failed' || payload.state === 'cancelled') {
      void api.liveStatus().then((st) => { if (st) setStatusInfo(st); changed('setup'); }).catch(() => {});
    }
    if (payload.state === 'done') void refresh(['library', 'engines', 'settings']).catch(() => {});
    changed('setup');
    return;
  }
  if (payload.kind === 'live_engine' && (!call.componentDl || payload.task_id === call.componentDl.task_id)) {
    const state = payload.state === 'done' ? 'done' : payload.state === 'error' ? 'error' : payload.state === 'cancelled' ? 'cancelled' : 'running';
    const prev = call.componentDl || {};
    call.componentDl = {
      ...prev,
      task_id: payload.task_id || prev.task_id || '',
      state,
      step: payload.step || prev.step || 'download',
      pct: state === 'done' ? 1 : Number(payload.pct) || prev.pct || 0,
      bytes_done: payload.bytes_done ?? prev.bytes_done,
      bytes_total: payload.bytes_total ?? prev.bytes_total,
      error: state === 'error' ? (payload.error || payload.message || '') : null,
    };
    if (state === 'done') {
      if (payload.component && call.statusInfo) call.statusInfo = { ...call.statusInfo, engine: { ...call.statusInfo.engine, component: payload.component } };
      void api.liveStatus().then(setStatusInfo).catch(() => {});
    }
    changed('component-download');
    return;
  }
  if (payload.kind === 'live_voice') {
    const voiceId = payload.voice_id || call.voiceDl?.voice_id || '';
    if (call.voiceDl?.voice_id && voiceId && call.voiceDl.voice_id !== voiceId) return;
    const state = payload.state === 'done' ? 'done' : payload.state === 'error' ? 'error' : payload.state === 'cancelled' ? 'cancelled' : 'running';
    if (state === 'done' || state === 'cancelled') {
      call.voiceDl = null;
      void api.liveStatus().then(setStatusInfo).catch(() => {});
    } else {
      call.voiceDl = {
        ...(call.voiceDl || {}),
        voice_id: voiceId,
        task_id: payload.task_id || call.voiceDl?.task_id || '',
        state,
        pct: Number(payload.pct) || call.voiceDl?.pct || 0,
        bytes_done: payload.bytes_done ?? call.voiceDl?.bytes_done,
        bytes_total: payload.bytes_total ?? call.voiceDl?.bytes_total,
        rate_bps: payload.rate_bps ?? call.voiceDl?.rate_bps,
        error: state === 'error' ? (payload.error || payload.message || '') : null,
      };
    }
    changed('voice-download');
    return;
  }
  if (payload.kind === 'live_model' && call.modelDl && payload.task_id === call.modelDl.task_id) {
    const state = payload.state === 'done' ? 'done' : payload.state === 'error' ? 'error' : payload.state === 'cancelled' ? 'cancelled' : 'running';
    call.modelDl = {
      ...call.modelDl,
      state,
      pct: state === 'done' ? 1 : Number(payload.pct) || call.modelDl.pct || 0,
      bytes_done: payload.bytes_done ?? call.modelDl.bytes_done,
      bytes_total: payload.bytes_total ?? call.modelDl.bytes_total,
      rate_bps: payload.rate_bps ?? call.modelDl.rate_bps,
      error: state === 'error' ? (payload.error || payload.message || '') : null,
    };
    if (state === 'done') void api.liveStatus().then(setStatusInfo).catch(() => {});
    changed('model-download');
    return;
  }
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
  if (ev.type === 'live.confirm.request' && ev.card?.id && !call.approvalSeen.has(ev.card.id)) call.approvalSeen.set(ev.card.id, Date.now());
  if (ev.type === 'live.confirm.resolved') call.approvalSeen.delete(ev.id);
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
      error_info: ev.error_info || null,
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
    call.typing = false;
    call.micOffKey = null;
    releaseCapture();
    clearPlayback();
    call.starting = false;
    call.activeRequest = false;
    // A kept Pi task can still hold the engine after the call ended; the stop response sets the exact state.
    if (!activeAgentRun()) {
      call.engineHeld = false;
      if (call.statusInfo?.engine) call.statusInfo.engine.running = false;
    }
  }
  if (ev.type === 'live.barge_in') clearPlayback();
  changed(ev.type);
}
