// Audio device helpers for Plinth Live: remembered input/output choices, device labels and
// headset/speaker classification, fallback rules and a small level probe for the device panel.
// No DOM or Tauri access here, so node tests can exercise every decision.

export const AUDIO_PREF_KEY = 'plinth.live.audio';
export const LEGACY_MIC_PREF = 'plinth.live.mic';
const PSEUDO_DEVICE_IDS = ['default', 'communications'];

/** Chrome's device labels carry a connection suffix or USB id in parentheses; keep names readable. */
export function cleanDeviceLabel(label) {
  return String(label || '')
    .replace(/^(default|communications)\s*-\s*/i, '')
    .replace(/\s*\((built-in|bluetooth|virtual|usb|hdmi|displayport|airplay|thunderbolt|aggregate|pci|firewire|[0-9a-f]{4}:[0-9a-f]{4})\)\s*$/i, '')
    .trim();
}

// Device names are localized by Windows, so match the common local words as well as English.
const HEADPHONES_RE = /headphone|headset|earphone|earbud|airpods|earpods|\bbuds\b|(?:in|over|on)[- ]ear\b|\bwh-[a-z0-9]|\bwf-[a-z0-9]|quietcomfort|\bqc ?\d{2}\b|powerbeats|beats (?:solo|studio|fit|flex)|\u8033\u673a|\u8033\u6a5f|\u8033\u9ea6|\u8033\u9ea5|\u8033\u585e|\u30d8\u30c3\u30c9\u30d5\u30a9\u30f3|\u30d8\u30c3\u30c9\u30db\u30f3|\u30d8\u30c3\u30c9\u30bb\u30c3\u30c8|\u30a4\u30e4\u30db\u30f3|\ud5e4\ub4dc\ud3f0|\ud5e4\ub4dc\uc14b|\uc774\uc5b4\ud3f0|casque|\u00e9couteur|oreillette|\u043d\u0430\u0443\u0448\u043d\u0438\u043a|\u0433\u0430\u0440\u043d\u0438\u0442\u0443\u0440|kopfh\u00f6rer|auricular|aud\u00edfono|cuffie|auricolar/i;
const SPEAKER_RE = /speaker|soundbar|sound bar|boombox|subwoofer|homepod|beats pill|speakerphone|spdif|digital output|\u5916\u653e|\u97f3\u7bb1|\u97f3\u54cd|\u97f3\u97ff|\u626c\u58f0\u5668|\u63da\u8072\u5668|\u5587\u53ed|\u30b9\u30d4\u30fc\u30ab\u30fc|\uc2a4\ud53c\ucee4|haut-parleur|enceinte|\u0434\u0438\u043d\u0430\u043c\u0438\u043a|\u043a\u043e\u043b\u043e\u043d\u043a|lautsprecher|altavo|parlante|bocina|altoparlant|hdmi|displayport|display audio|airplay|nvidia high definition audio|\u6570\u5b57\u8f93\u51fa|\u6578\u4f4d\u8f38\u51fa/i;
const BUILTIN_RE = /built-?in|internal|integrated|microphone array|array microphone|realtek|high definition audio|conexant|synaptics|cirrus|intel smart sound|amd audio|\u5185\u7f6e|\u5167\u5efa|\u9635\u5217|\u9663\u5217|\u7b14\u8bb0\u672c|\u7b46\u9ec3/i;

/** 'headphones' | 'speaker' | 'unknown' from an output label. */
export function outputKind(label) {
  const s = cleanDeviceLabel(label);
  if (!s) return 'unknown';
  if (HEADPHONES_RE.test(s)) return 'headphones';
  if (SPEAKER_RE.test(s)) return 'speaker';
  return 'unknown';
}

/** 'headset' | 'builtin' | 'unknown' from an input label. */
export function inputKind(label) {
  const s = cleanDeviceLabel(label);
  if (!s) return 'unknown';
  if (HEADPHONES_RE.test(s)) return 'headset';
  if (BUILTIN_RE.test(s)) return 'builtin';
  return 'unknown';
}

/** Likely leakage: speakers plus a built-in microphone. Unknown or headset labels never claim risk. */
export function echoRiskFor(inputLabel, outputLabel) {
  return inputKind(inputLabel) === 'builtin' && outputKind(outputLabel) === 'speaker';
}

function parsePref(value) {
  if (!value || typeof value !== 'object') return undefined;
  const id = typeof value.deviceId === 'string' ? value.deviceId : '';
  if (!id || PSEUDO_DEVICE_IDS.includes(id)) return undefined;
  return {
    deviceId: id,
    label: typeof value.label === 'string' ? value.label : '',
    ...(value.ambiguous === true ? { ambiguous: true } : {}),
  };
}

export function loadAudioPrefs(storage = globalThis.localStorage) {
  try {
    const raw = storage?.getItem(AUDIO_PREF_KEY);
    if (raw) {
      const parsed = JSON.parse(raw);
      if (parsed && parsed.v === 1) {
        const input = parsePref(parsed.input);
        const output = parsePref(parsed.output);
        return { ...(input ? { input } : {}), ...(output ? { output } : {}) };
      }
    }
    const legacy = storage?.getItem(LEGACY_MIC_PREF);
    if (legacy) return { input: { deviceId: legacy, label: '' } };
  } catch { /* private storage or bad JSON: follow the system default */ }
  return {};
}

export function saveAudioPrefs(prefs, storage = globalThis.localStorage) {
  try {
    const input = parsePref(prefs?.input);
    const output = parsePref(prefs?.output);
    if (!input && !output) storage?.removeItem(AUDIO_PREF_KEY);
    else storage?.setItem(AUDIO_PREF_KEY, JSON.stringify({ v: 1, ...(input ? { input } : {}), ...(output ? { output } : {}) }));
    // Keep the old microphone key in step for a downgrade or another reader.
    if (input) storage?.setItem(LEGACY_MIC_PREF, input.deviceId);
    else storage?.removeItem(LEGACY_MIC_PREF);
  } catch { /* choices still apply to this session */ }
}

export function devicesAreLabelled(list) {
  return (list || []).some((item) => item.label !== '');
}

/** enumerateDevices → real inputs/outputs (without Chrome's default/communications pseudo entries). */
export function parseDevices(devices) {
  const inputs = [];
  const outputs = [];
  const seenIn = new Set();
  const seenOut = new Set();
  let defaultInputLabel = '';
  let defaultOutputLabel = '';
  for (const d of devices || []) {
    if (!d || !d.deviceId) continue;
    if (d.kind === 'audioinput') {
      if (d.deviceId === 'default') { defaultInputLabel = cleanDeviceLabel(d.label); continue; }
      if (PSEUDO_DEVICE_IDS.includes(d.deviceId) || seenIn.has(d.deviceId)) continue;
      seenIn.add(d.deviceId);
      inputs.push({ deviceId: d.deviceId, label: d.label || '' });
    } else if (d.kind === 'audiooutput') {
      if (d.deviceId === 'default') { defaultOutputLabel = cleanDeviceLabel(d.label); continue; }
      if (PSEUDO_DEVICE_IDS.includes(d.deviceId) || seenOut.has(d.deviceId)) continue;
      seenOut.add(d.deviceId);
      outputs.push({ deviceId: d.deviceId, label: d.label || '' });
    }
  }
  return { inputs, outputs, defaultInputLabel, defaultOutputLabel };
}

/** Choice → current device: by id first, then by saved label when ids rotated. */
export function resolveDevice(list, pref) {
  if (!pref || !pref.deviceId) return { device: null, missing: false };
  const byId = (list || []).find((item) => item.deviceId === pref.deviceId);
  if (byId) return { device: byId, missing: false };
  const name = cleanDeviceLabel(pref.label).toLowerCase();
  // A label shared by two endpoints cannot identify the selected one after its id is gone.
  if (name && pref.ambiguous !== true) {
    const matches = (list || []).filter((item) => cleanDeviceLabel(item.label).toLowerCase() === name);
    // Two endpoints can share one name: never restore an arbitrary one when the id is gone.
    if (matches.length === 1) return { device: matches[0], missing: false };
    if (matches.length > 1) return { device: null, missing: true };
  }
  return { device: null, missing: devicesAreLabelled(list) };
}

/** True when more than one device in the list carries this name. */
export function labelAmbiguous(list, label) {
  const name = cleanDeviceLabel(label).toLowerCase();
  if (!name) return false;
  let count = 0;
  for (const item of list || []) {
    if (cleanDeviceLabel(item.label).toLowerCase() === name) {
      count += 1;
      if (count > 1) return true;
    }
  }
  return false;
}

/** Opening a chosen device failed because it is gone/busy: fall back to the system default. Permission errors do not. */
export function shouldFallBackToDefault(error) {
  const name = String(error?.name || '');
  return name === 'OverconstrainedError' || name === 'NotFoundError' || name === 'NotReadableError' || name === 'AbortError';
}

/** Whether this webview can direct playback to a chosen output (Chromium's AudioContext.setSinkId). */
export function sinkSelectionSupported(Context = globalThis.AudioContext || globalThis.webkitAudioContext) {
  return !!Context && typeof Context.prototype?.setSinkId === 'function';
}

/** Current RMS of an analyser (0 when absent). */
export function analyserRms(analyser) {
  if (!analyser?.getFloatTimeDomainData) return 0;
  const data = new Float32Array(analyser.fftSize || 1024);
  analyser.getFloatTimeDomainData(data);
  let sum = 0;
  for (let i = 0; i < data.length; i += 1) sum += data[i] * data[i];
  return Math.sqrt(sum / data.length);
}

function stopStream(stream) {
  for (const track of stream?.getTracks?.() || []) {
    try { track.stop(); } catch { /* already stopped */ }
  }
}

export function micConstraints(deviceId) {
  const audio = { channelCount: 1, echoCancellation: true, noiseSuppression: true, autoGainControl: true };
  if (deviceId) audio.deviceId = { exact: deviceId };
  return { audio, video: false };
}

/**
 * A microphone level probe for the panel while no call is running: only the analyser is opened,
 * nothing is uploaded. A selected device that disappeared falls back to the system default.
 */
export async function createMicProbe({ deviceId = '', mediaDevices = null, createAudioContext = null, onEnded = null } = {}) {
  const md = mediaDevices || globalThis.navigator?.mediaDevices;
  if (!md?.getUserMedia) throw Object.assign(new Error('mediaDevices unavailable'), { name: 'NotFoundError' });
  let stream = null;
  let fellBack = false;
  try {
    stream = await md.getUserMedia(micConstraints(deviceId || ''));
  } catch (error) {
    if (!deviceId || !shouldFallBackToDefault(error)) throw error;
    stream = await md.getUserMedia(micConstraints(''));
    fellBack = true;
  }
  let ctx = null;
  try {
    const factory = createAudioContext || ((opts) => {
      const Ctx = globalThis.AudioContext || globalThis.webkitAudioContext;
      if (!Ctx) throw new Error('Web Audio is unavailable in this webview');
      return new Ctx(opts);
    });
    ctx = factory();
    const source = ctx.createMediaStreamSource(stream);
    const analyser = ctx.createAnalyser?.();
    if (analyser) {
      analyser.fftSize = 1024;
      source.connect(analyser);
    }
    if (ctx.state === 'suspended') Promise.resolve(ctx.resume?.()).catch(() => {});
    const track = stream.getAudioTracks?.()[0] || stream.getTracks?.()[0];
    let closed = false;
    let trackEnded = false;
    track?.addEventListener?.('ended', () => {
      if (closed) return;
      trackEnded = true;
      try { onEnded?.(); } catch { /* listener must not break cleanup */ }
    });
    return {
      readLevel: () => (closed || trackEnded ? 0 : analyserRms(analyser)),
      close() {
        if (closed) return;
        closed = true;
        stopStream(stream);
        try { const p = ctx?.close?.(); p?.catch?.(() => {}); } catch { /* closed */ }
      },
      get ended() { return closed || trackEnded; },
      label: track?.label || '',
      deviceId: track?.getSettings?.().deviceId || null,
      fellBack,
      echoCancellation: track?.getSettings?.().echoCancellation ?? null,
    };
  } catch (error) {
    stopStream(stream);
    try { const p = ctx?.close?.(); p?.catch?.(() => {}); } catch { /* closed */ }
    throw error;
  }
}
