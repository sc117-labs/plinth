// The Live audio-device button and its small panel: microphone + speaker/headphones, remembered
// choices, a live microphone level bar and one short notice only when a device is missing, echo is
// likely or echo was detected. The button sits in the dock in idle and in-call states.
import { esc, ico } from '../util.js';
import { t, ta, raw } from '../i18n.js';
import { cleanDeviceLabel } from './audio.js';

const AUDIO_ICON = '<svg class="icon" aria-hidden="true" focusable="false" viewBox="0 0 24 24"><path d="M4.5 14v-2.25a7.5 7.5 0 0 1 15 0V14"/><rect x="3" y="13" width="4.2" height="6.5" rx="1.7"/><rect x="16.8" y="13" width="4.2" height="6.5" rx="1.7"/></svg>';

export function audioButtonHtml() {
  return `<button type="button" class="live-dock-btn live-audio-btn" id="live-audio-btn" data-action="live-audio" aria-haspopup="dialog" aria-expanded="false" aria-controls="live-audio-panel" aria-label="${ta('live.audio_title')}" title="${ta('live.audio_title')}">
    <span class="live-dock-icon">${AUDIO_ICON}<span class="live-audio-mark" id="live-audio-mark" data-echo="" hidden aria-hidden="true"></span></span>
    <span class="live-dock-label">${esc(t('live.audio_devices'))}</span>
  </button>`;
}

export function audioPanelHtml() {
  return `<div class="live-audio-pop" id="live-audio-panel" role="dialog" aria-labelledby="live-audio-title" hidden>
    <div class="live-audio-head">
      <h2 class="t-item" id="live-audio-title">${esc(t('live.audio_title'))}</h2>
      <button type="button" class="icon-btn" data-action="live-audio-close" aria-label="${ta('common.close')}" title="${ta('common.close')}">${ico('close', true)}</button>
    </div>
    <div class="live-audio-body">
      <div class="live-audio-section">
        <label for="live-audio-mic">${esc(t('live.audio_mic'))}</label>
        <select class="input" id="live-audio-mic" aria-label="${ta('live.audio_mic')}"></select>
        <div class="live-level" id="live-audio-level" role="meter" aria-label="${ta('live.audio_level')}" aria-valuemin="0" aria-valuemax="100" aria-valuenow="0"><i></i></div>
        <p class="live-audio-note" id="live-audio-mic-note" role="status" hidden></p>
      </div>
      <div class="live-audio-section">
        <label for="live-audio-speaker">${esc(t('live.audio_speaker'))}</label>
        <select class="input" id="live-audio-speaker" aria-label="${ta('live.audio_speaker')}"></select>
        <p class="live-audio-output-follow" id="live-audio-output-follow" hidden>${esc(t('live.audio_output_system'))}</p>
        <p class="live-audio-note" id="live-audio-speaker-note" role="status" hidden></p>
      </div>
      <p class="live-audio-echo" id="live-audio-echo" role="status" hidden></p>
    </div>
  </div>`;
}

function optionLabel(list, index, kind) {
  const device = list[index];
  if (device?.label) return device.label;
  return kind === 'input' ? t('live.mic_device_n', { n: raw(String(index + 1)) }) : t('live.audio_speaker_n', { n: raw(String(index + 1)) });
}

function buildOptions(list, kind, selected, label, missing, defaultLabel) {
  const fallback = kind === 'input' ? t('live.mic_default') : t('live.audio_default_speaker');
  const namedKey = kind === 'input' ? 'live.audio_default_mic_named' : 'live.audio_default_speaker_named';
  const out = [`<option value="">${esc(defaultLabel ? t(namedKey, { name: defaultLabel }) : fallback)}</option>`];
  const labelled = (list || []).some((d) => d.label);
  const counts = new Map();
  for (const d of list || []) {
    const key = cleanDeviceLabel(d.label || '').toLowerCase();
    if (key) counts.set(key, (counts.get(key) || 0) + 1);
  }
  const seen = new Map();
  list?.forEach((d, i) => {
    let text = d.label || optionLabel(list, i, kind);
    if (d.label) {
      const key = cleanDeviceLabel(d.label).toLowerCase();
      if ((counts.get(key) || 0) > 1) {
        const n = (seen.get(key) || 0) + 1;
        seen.set(key, n);
        text = t('live.audio_device_dup', { name: text, n: raw(String(n)) });
      }
    }
    out.push(`<option value="${esc(d.deviceId)}">${esc(text)}</option>`);
  });
  if (selected && missing && labelled) {
    const name = label || selected;
    out.push(`<option value="${esc(selected)}" disabled selected>${esc(name)}</option>`);
  }
  return out.join('');
}

function paintSelect(select, key, list, kind, selected, label, missing, defaultLabel) {
  if (!select) return;
  const sig = `${key}|${selected}|${label || ''}|${missing ? 1 : 0}|${defaultLabel || ''}|${(list || []).map((d) => `${d.deviceId}:${d.label}`).join('|')}`;
  if (select.dataset.sig !== sig) {
    select.innerHTML = buildOptions(list, kind, selected, label, missing, defaultLabel);
    select.dataset.sig = sig;
  }
  const wanted = selected || '';
  if (select.value !== wanted) {
    select.value = wanted;
    if (select.value !== wanted) select.value = '';
  }
}

function missingText() {
  return t('live.audio_missing_generic');
}

/** Repaints the button mark, panel selects, missing notices and echo status from `call`. */
export function paintAudioPanel(root, call) {
  if (!root || !call) return;
  const button = root.querySelector('#live-audio-btn');
  const mark = root.querySelector('#live-audio-mark');
  const echoState = call.echoDetected ? 'detected' : call.echoRisk ? 'likely' : '';
  const tip = echoState === 'detected' ? t('live.echo_detected_tip') : echoState === 'likely' ? t('live.echo_likely_tip') : t('live.audio_title');
  if (button) {
    button.title = tip;
    button.setAttribute('aria-label', `${t('live.audio_title')}${echoState ? ` — ${tip}` : ''}`);
  }
  if (mark) {
    mark.hidden = !echoState;
    mark.dataset.echo = echoState;
  }
  const echo = root.querySelector('#live-audio-echo');
  if (echo) {
    echo.hidden = !echoState;
    echo.dataset.echo = echoState;
    if (echoState) {
      const key = echoState === 'detected' ? 'live.echo_detected' : 'live.echo_likely';
      const html = `${ico('warning', true)}<span>${esc(t(key))}</span>`;
      if (echo.dataset.key !== key) {
        echo.innerHTML = html;
        echo.dataset.key = key;
      }
    }
  }
  const mic = root.querySelector('#live-audio-mic');
  paintSelect(mic, 'mic', call.micDevices, 'input', call.micId, call.micLabel, call.micMissing, call.defaultMicLabel);
  const speaker = root.querySelector('#live-audio-speaker');
  const follow = root.querySelector('#live-audio-output-follow');
  if (speaker) speaker.hidden = !call.sinkSupported;
  if (follow) follow.hidden = !!call.sinkSupported;
  if (call.sinkSupported) paintSelect(speaker, 'speaker', call.speakerDevices, 'output', call.speakerId, call.speakerLabel, call.speakerMissing, call.defaultSpeakerLabel);
  const micNote = root.querySelector('#live-audio-mic-note');
  if (micNote) {
    const show = !!(call.micMissing || call.micFallbackLabel);
    micNote.hidden = !show;
    const text = missingText();
    if (micNote.textContent !== text) micNote.textContent = text;
  }
  const spkNote = root.querySelector('#live-audio-speaker-note');
  if (spkNote) {
    const show = !!(call.speakerMissing || call.speakerFallbackLabel);
    spkNote.hidden = !show;
    const text = missingText();
    if (spkNote.textContent !== text) spkNote.textContent = text;
  }
  fitAudioPanel(root);
}

/** Keeps the open panel inside the visible Live card: cap its height above the dock so the header
 *  and close button always stay on screen and only the body scrolls on short windows. */
export function fitAudioPanel(root) {
  const panel = root?.querySelector('#live-audio-panel');
  if (!panel || panel.hidden) return;
  const room = panel.closest?.('.live-room');
  const dock = panel.closest?.('.live-dock');
  if (!room || !dock) return;
  const roomRect = room.getBoundingClientRect();
  const dockRect = dock.getBoundingClientRect();
  if (!(dockRect.top > roomRect.top)) return;
  const panelRect = panel.getBoundingClientRect();
  const border = parseFloat(getComputedStyle(room).borderTopWidth) || 0;
  const inset = 8;
  const available = Math.floor(panelRect.bottom - (roomRect.top + border) - inset);
  const rem = parseFloat(getComputedStyle(document.documentElement).fontSize) || 16;
  const cap = Math.floor(22 * rem);
  panel.style.maxHeight = `${Math.max(0, Math.min(cap, available))}px`;
}

/** Sets the level bar width from an RMS reading (scaled like the orb, muted shows zero). */
export function setAudioLevel(root, level, muted = false) {
  const bar = root?.querySelector('#live-audio-level');
  if (!bar) return;
  const rawLevel = muted ? 0 : Number(level) || 0;
  const scaled = Math.max(0, Math.min(1, rawLevel * 6));
  bar.style.setProperty('--lvl', scaled.toFixed(3));
  bar.setAttribute('aria-valuenow', String(Math.round(scaled * 100)));
  bar.dataset.muted = muted ? 'true' : 'false';
}
