// Plinth Live (MiniCPM-o 5.5 local pilot) screen, laid out as a voice call: one room, a voice orb that
// follows the microphone or the reply, live captions and a dock of round controls. Engine paths, start
// parameters, the transcript and tool results sit in side sheets. The page never opens a WebSocket itself:
// it sends one 16 kHz float32 unit (and optional JPEG frame) per IPC call, receives `live://event`, plays
// the returned 24 kHz PCM in memory, and asks for an explicit screen click before any write tool runs.
import { $, esc, ico, toast, openDlg, closeDlg, applyVars } from '../util.js';
import { api, listen } from '../api.js';
import { t, ta, raw, msgText } from '../i18n.js';
import {
  initialState,
  reduceLiveEvent,
  noteAudioUnitSent,
  liveStats,
  formatFigure,
  float32FromBase64,
  float32ToBase64,
  rms,
} from '../live/protocol.js';
import { createLivePlayback } from '../live/playback.js';
import { LiveCapture } from '../live/capture.js';

const el = () => $('[data-view=live]');
const SPEECH_RMS = 0.018;
const BARGE_RMS = 0.045;
/** The orb calls it speech above this analyser level; quieter is room noise. */
const HEARING_RMS = 0.02;
/** Silence this long after listening starts, with nothing heard at all, points at the microphone. */
const SILENT_HINT_MS = 8000;
const MIC_PREF = 'plinth.live.mic';

let generation = 0;
let live = null;

function toolName(name) {
  switch (name) {
    case 'get_hardware': return t('live.tool_name_get_hardware');
    case 'list_local_models': return t('live.tool_name_list_local_models');
    case 'search_models': return t('live.tool_name_search_models');
    case 'download_model': return t('live.tool_name_download_model');
    case 'list_engines': return t('live.tool_name_list_engines');
    case 'start_engine': return t('live.tool_name_start_engine');
    case 'stop_engine': return t('live.tool_name_stop_engine');
    default: return name || '';
  }
}

function sizeText(bytes) {
  const n = Number(bytes);
  if (!Number.isFinite(n) || n <= 0) return '—';
  if (n >= 1e9) return `${(n / 1e9).toFixed(2)} GB`;
  if (n >= 1e6) return `${(n / 1e6).toFixed(1)} MB`;
  return `${Math.round(n / 1e3)} KB`;
}

function giB(bytes) {
  const n = Number(bytes);
  return Number.isFinite(n) && n > 0 ? (n / 1073741824).toFixed(1) : '—';
}

function readMicPref() {
  try { return globalThis.localStorage?.getItem(MIC_PREF) || ''; } catch { return ''; }
}

function writeMicPref(id) {
  try {
    if (id) globalThis.localStorage?.setItem(MIC_PREF, id);
    else globalThis.localStorage?.removeItem(MIC_PREF);
  } catch { /* private storage */ }
}

function statusKey(state) {
  if (state.renewing) return 'live.status_renewing';
  if (state.status === 'idle') return 'live.orb_idle';
  if (state.status === 'error') return 'live.status_error';
  if (state.status === 'stopping') return 'live.status_stopping';
  if (state.stage === 'starting_engine') return 'live.status_starting';
  if (state.stage === 'initializing') return 'live.status_initializing';
  if (state.stage === 'connecting' || state.status === 'starting') return 'live.status_connecting';
  if (state.status === 'listening') return 'live.status_listening';
  return 'live.orb_idle';
}

function activeNow() {
  return !!live && ['starting', 'listening', 'stopping'].includes(live.state.status);
}

/** Stop is available while a session exists or an engine was requested; a server-side close or renewal
 *  failure keeps the engine alive and rejects nothing automatically, so the person can still stop it or
 *  leaving the page stops it. */
function stopAvailable() {
  return !!live && (activeNow() || !!live.starting || !!live.state.session || !!live.activeRequest || !!live.engineHeld || !!live.statusInfo?.engine?.running);
}

function cleanup(sendStop = false) {
  generation += 1;
  const old = live;
  live = null;
  if (!old) return;
  if (old.raf) globalThis.cancelAnimationFrame?.(old.raf);
  for (const off of old.unlisteners) { try { off?.(); } catch { /* detached */ } }
  try { old.capture?.stop(); } catch { /* already stopped */ }
  try { old.playback?.destroy(); } catch { /* already closed */ }
  if (sendStop && (old.activeRequest || old.engineHeld || old.statusInfo?.engine?.running)) {
    try { api.liveStop().catch(() => {}); } catch { /* best effort */ }
  }
}

export function destroy() {
  cleanup(true);
  el()?.replaceChildren();
}

function engineKindText(kind) {
  return kind === 'hybrid' ? t('live.engine_kind_hybrid') : t('live.engine_kind_llama_cpp');
}

function modelKindText(kind) {
  if (kind === 'fit') return t('live.model_kind_fit');
  if (kind === 'official') return t('live.model_kind_official');
  if (kind === 'custom') return t('live.model_kind_custom');
  return '';
}

function modelFileOf(path) {
  const text = String(path || '');
  if (!text) return '';
  const parts = text.split(/[\\/]/).filter(Boolean);
  return parts.length ? parts[parts.length - 1] : text;
}

function refreshEngineInUse(root) {
  if (!root || !live) return;
  const status = live.statusInfo || {};
  const session = live.state?.session;
  const kind = session?.kind || status.engine?.kind || status.engine?.component?.kind || 'llama_cpp';
  const engineEl = $('#live-engine-in-use', root);
  if (engineEl) engineEl.textContent = engineKindText(kind);
  const configuredModel = session?.model || status.engine?.model || status.model?.model_file || '';
  const fileEl = $('#live-model-in-use', root);
  if (fileEl) {
    const file = modelFileOf(configuredModel) || status.model?.file || '';
    const kindValue = status.model?.kind || (file === 'FIT-Q4-Min.gguf' ? 'fit' : file === 'MiniCPM-o-5_5-Q4_K_M.gguf' ? 'official' : '');
    fileEl.textContent = file ? `${file}${modelKindText(kindValue) ? ' · ' + modelKindText(kindValue) : ''}` : t('live.model_missing');
  }
}

function paramsInputs(status) {
  const d = status.defaults || {};
  const hybrid = status.engine?.kind === 'hybrid';
  if (hybrid) {
    return `
    <details class="live-advanced">
      <summary>${ico('tuning', true)}<span>${esc(t('live.advanced'))}</span></summary>
      <div class="live-params">
        <div class="live-param-row">
          <label for="live-p-max-vram">${esc(t('live.max_vram_mib'))}</label>
          <input class="input" id="live-p-max-vram" type="number" min="2400" max="131072" step="1" value="" placeholder="${esc(t('live.max_vram_auto'))}" data-live-param="max_vram_mib">
        </div>
        <div class="live-param-row">
          <label for="live-p-ram-experts">${esc(t('live.ram_experts_mib'))}</label>
          <input class="input" id="live-p-ram-experts" type="number" min="0" max="131072" step="1" value="${esc(String(d.ram_experts_mib ?? 4096))}" data-live-param="ram_experts_mib">
        </div>
        <p class="t-meta">${esc(t('live.hybrid_params_note'))}</p>
        <div class="chips">
          <button type="button" class="btn btn-ghost sm" data-action="live-params-reset">${ico('reset', true)}<span>${esc(t('live.params_reset'))}</span></button>
          <span class="t-meta" id="live-params-note">${esc(t('live.defaults_hint'))}</span>
        </div>
      </div>
    </details>`;
  }
  const cards = Array.isArray(d.cards) ? d.cards : [];
  const gpuSelect = cards.length > 1 ? `<div class="live-param-row">
          <label for="live-p-gpu">${esc(t('live.gpu_choice'))}</label>
          <select class="input" id="live-p-gpu" data-live-param="gpu_index">${cards.map((c) => `<option value="${esc(String(c.index))}"${Number(d.gpu?.index) === Number(c.index) ? ' selected' : ''}>${esc(`${c.name} · ${c.free_gib ?? '—'} GiB`)}</option>`).join('')}</select>
        </div>` : '';
  return `
    <details class="live-advanced">
      <summary>${ico('tuning', true)}<span>${esc(t('live.advanced'))}</span></summary>
      <div class="live-params">
        ${gpuSelect}
        <div class="live-param-row">
          <label for="live-p-ncmoe">${esc(t('live.n_cpu_moe'))}</label>
          <input class="input" id="live-p-ncmoe" type="number" min="0" max="128" step="1" value="${esc(String(d.n_cpu_moe ?? 26))}" data-live-param="n_cpu_moe">
        </div>
        <div class="live-param-row">
          <label for="live-p-ngl">${esc(t('live.ngl'))}</label>
          <input class="input" id="live-p-ngl" type="number" min="0" max="999" step="1" value="${esc(String(d.ngl ?? 99))}" data-live-param="ngl">
        </div>
        <div class="live-param-row">
          <label for="live-p-threads">${esc(t('live.threads'))}</label>
          <input class="input" id="live-p-threads" type="number" min="1" max="256" step="1" value="${esc(String(d.threads ?? 8))}" data-live-param="threads">
        </div>
        <label class="live-check" for="live-p-nommap">
          <input id="live-p-nommap" type="checkbox" data-live-param="no_mmap"${d.no_mmap ? ' checked' : ''}>
          <span>${esc(t('live.no_mmap'))}</span>
        </label>
        <div class="chips">
          <button type="button" class="btn btn-ghost sm" data-action="live-params-reset">${ico('reset', true)}<span>${esc(t('live.params_reset'))}</span></button>
          <span class="t-meta" id="live-params-note">${esc(t('live.defaults_hint'))}</span>
        </div>
      </div>
    </details>`;
}

function dockButton(id, attrs, icon, labelKey, cls = '') {
  return `<button type="button" class="live-dock-btn${cls ? ' ' + cls : ''}" id="${id}" ${attrs}><span class="live-dock-icon">${ico(icon)}</span><span class="live-dock-label">${esc(t(labelKey))}</span></button>`;
}

function sheet(id, titleKey, body) {
  return `<dialog class="live-sheet" id="${id}" aria-labelledby="${id}-t">
    <header class="live-sheet-head">
      <h2 class="t-section" id="${id}-t">${esc(t(titleKey))}</h2>
      <button type="button" class="icon-btn" data-action="dlg-close" data-dlg="${id}" aria-label="${ta('common.close')}">${ico('close')}</button>
    </header>
    <div class="live-sheet-body">${body}</div>
  </dialog>`;
}

function settingsSheet(status) {
  const comp = status.engine?.component || {};
  const model = status.model || {};
  const defaults = status.defaults || {};
  const engineDir = comp.source === 'settings' ? (comp.dir || '') : '';
  const modelDir = model.source === 'settings' ? (model.dir || '') : '';
  const engineKind = status.engine?.kind || comp.kind || 'llama_cpp';
  const modeLabel = engineKind === 'hybrid' ? t('live.mode_hybrid') : (defaults.full_gpu ? t('live.mode_full_gpu') : t('live.mode_cpu_moe'));
  const gpu = defaults.gpu
    ? t('live.gpu', { name: raw(defaults.gpu.name || ''), free: raw(String(defaults.gpu.free_gib ?? '—')) })
    : '';
  const engineState = comp.installed ? t('live.engine_ready') : t('live.engine_missing');
  const modelUseFile = modelFileOf(model.model_file || model.file || '');
  const modelUseKind = modelKindText(model.kind);
  const modelState = model.installed
    ? t('live.model_ready')
    : (model.missing?.length ? t('live.model_incomplete', { missing: (model.missing || []).join(', ') }) : t('live.model_missing'));
  return sheet('dlg-live-settings', 'live.settings_title', `
    <section class="live-sheet-section">
      <div class="field">
        <label for="live-mic">${esc(t('live.mic_device'))}</label>
        <select class="input" id="live-mic"><option value="">${esc(t('live.mic_default'))}</option></select>
        <p class="t-meta">${esc(t('live.mic_device_hint'))}</p>
      </div>
    </section>
    <section class="live-sheet-section">
      <h3 class="t-item">${esc(t('live.engine'))}</h3>
      <p class="live-ok" id="live-engine-state">${esc(engineState)}</p>
      <p class="t-meta">${esc(t('live.engine_in_use'))} <strong id="live-engine-in-use">${esc(engineKindText(engineKind))}</strong></p>
      <p class="t-meta" id="live-model-state">${esc(modelState)}</p>
      <p class="t-meta">${esc(t('live.model_file_in_use'))} <strong id="live-model-in-use">${esc(modelUseFile ? `${modelUseFile}${modelUseKind ? ' · ' + modelUseKind : ''}` : t('live.model_missing'))}</strong></p>
      <div class="field">
        <label for="live-engine-dir">${esc(t('live.engine_dir'))}</label>
        <input class="input mono" id="live-engine-dir" type="text" spellcheck="false" autocomplete="off" value="${esc(engineDir)}" placeholder="${ta('live.paths_placeholder')}">
        <p class="t-meta">${esc(t('live.engine_dir_hint'))}</p>
      </div>
      <div class="field">
        <label for="live-model-dir">${esc(t('live.model_dir'))}</label>
        <input class="input mono" id="live-model-dir" type="text" spellcheck="false" autocomplete="off" value="${esc(modelDir)}" placeholder="${ta('live.paths_placeholder')}">
      </div>
      <div class="chips">
        <button type="button" class="btn btn-outline sm" data-action="live-save-paths">${ico('save', true)}<span>${esc(t('live.save_paths'))}</span></button>
      </div>
    </section>
    <section class="live-sheet-section">
      <h3 class="t-item">${esc(t('live.params_title'))}</h3>
      <p class="t-meta">${esc(t(engineKind === 'hybrid' ? 'live.params_defaults_hybrid' : 'live.params_defaults', { mode: raw(esc(modeLabel)) }))}</p>
      ${gpu ? `<p class="t-meta">${esc(gpu)}</p>` : ''}
      <p class="t-meta">${esc(t('live.params_note'))}</p>
      ${paramsInputs(status)}
    </section>
    <section class="live-sheet-section">
      <h3 class="t-item">${esc(t('live.stats_title'))}</h3>
      <p class="t-meta" id="live-playback-state">${esc(t('live.audio_idle'))}</p>
      <div id="live-stats" class="live-stats" role="group" aria-label="${ta('live.stats_title')}" title="${ta('live.stats_note')}"></div>
    </section>
    <section class="live-sheet-section">
      <p class="t-meta">${esc(t('live.privacy_note'))}</p>
      <p class="t-meta live-network-note">${esc(t('live.network_note'))}</p>
    </section>`);
}

function logSheet() {
  return sheet('dlg-live-log', 'live.log_title', `
    <section class="live-sheet-section" aria-labelledby="live-history-t">
      <h3 class="t-item" id="live-history-t">${esc(t('live.transcript'))}</h3>
      <div id="live-history"></div>
    </section>
    <section class="live-sheet-section" aria-labelledby="live-tools-t">
      <h3 class="t-item" id="live-tools-t">${esc(t('live.tools_title'))}</h3>
      <div id="live-tools"></div>
    </section>
    <section class="live-sheet-section" id="live-downloads-card" hidden aria-labelledby="live-downloads-t">
      <h3 class="t-item" id="live-downloads-t">${esc(t('live.download_task'))}</h3>
      <div id="live-downloads"></div>
    </section>`);
}

function drawShell(root, status) {
  root.innerHTML = `
    <div class="live-stage live-room" id="live-stage" data-active="false" data-orb="idle" data-video="none">
      <header class="live-top">
        <div class="live-title">
          <h1 class="live-name" id="h-live" tabindex="-1">${esc(t('common.live'))}</h1>
          <span class="live-live-badge" id="live-badge" hidden><span class="live-dot" aria-hidden="true"></span>${esc(t('live.live_badge'))}</span>
          <p class="live-model-line">${esc(t('live.model_line'))}</p>
        </div>
        <div class="live-top-actions">
          <button type="button" class="live-top-btn" data-action="live-open-log" aria-haspopup="dialog">${ico('chat', true)}<span>${esc(t('live.open_log'))}</span></button>
          <button type="button" class="live-top-btn" data-action="live-open-settings" aria-haspopup="dialog">${ico('settings', true)}<span>${esc(t('live.open_settings'))}</span></button>
        </div>
      </header>
      <div id="live-notice" class="live-notice" role="status" hidden></div>
      <div class="live-center">
        <video class="live-preview" id="live-preview" muted playsinline hidden aria-hidden="true"></video>
        <button type="button" class="live-orb" id="live-orb" data-action="live-orb" aria-label="${ta('live.start')}">
          <span class="live-orb-ring" aria-hidden="true"></span><span class="live-orb-ring outer" aria-hidden="true"></span><span class="live-orb-core" aria-hidden="true"></span>
        </button>
        <p class="live-stage-status" id="live-stage-status" role="status">${esc(t('live.orb_idle'))}</p>
        <p class="live-stage-sub" id="live-stage-sub"></p>
        <div class="live-caption" id="live-subtitle" role="region" aria-live="polite" aria-label="${ta('live.subtitles')}"></div>
        <ul class="live-tool-strip" id="live-tool-strip"></ul>
      </div>
      <div class="live-overlay">
        <div id="live-error" role="alert"></div>
        <div id="live-downloads-mini"></div>
        <section id="live-confirms" class="live-confirms" aria-live="polite"></section>
      </div>
      <footer class="live-dock">
        <div class="live-stage-actions">
          ${dockButton('live-mic-btn', 'data-action="live-mute" aria-pressed="false"', 'mic', 'live.mute')}
          ${dockButton('live-cam-btn', 'data-action="live-video" data-mode="camera" aria-pressed="false"', 'video', 'live.camera')}
          ${dockButton('live-screen-btn', 'data-action="live-video" data-mode="screen" aria-pressed="false"', 'monitor', 'live.screen')}
          <button type="button" class="live-start" id="live-start-btn" data-action="live-start">${ico('mic', true)}<span>${esc(t('live.start'))}</span></button>
          ${dockButton('live-interrupt-btn', 'data-action="live-interrupt"', 'pause', 'live.interrupt_short', 'live-interrupt-btn')}
          ${dockButton('live-stop-btn', 'data-action="live-stop"', 'close', 'live.end', 'live-stop-btn')}
        </div>
        <p class="live-privacy">${esc(t('live.privacy_short'))}</p>
      </footer>
    </div>
    ${logSheet()}
    ${settingsSheet(status)}`;
}

function errorText(state) {
  let detail = '';
  if (state.error?.code && state.error.params) detail = msgText(state.error);
  else if (state.error?.detail) detail = String(state.error.detail);
  if (live?.lastError) detail = live.lastError;
  return detail;
}

function errorBlockHtml(state) {
  const detail = errorText(state);
  if (!detail) return '';
  return `<div class="err-block" role="alert">${ico('error')}<div class="grow"><p class="t-meta">${esc(t('live.error', { detail }))}</p></div></div>`;
}

function confirmCardHtml(card) {
  const model = card.model || {};
  const kind = card.kind;
  const id = card.id;
  let title = '';
  let body = '';
  let rows = '';
  let extra = '';
  let okLabel = t('common.confirm');
  let offlineBtn = '';
  if (kind === 'download_model') {
    title = t('live.confirm_download_title', { name: model.name || model.repo || '' });
    body = t('live.confirm_download_body', { repo: model.repo || '', file: model.file || '', size: raw(sizeText(model.bytes)) });
    rows = `<span>${esc(t('live.confirm_size'))} <strong>${esc(sizeText(model.bytes))}</strong></span>`
      + (card.free_bytes != null ? `<span>${esc(t('live.confirm_free'))} <strong>${esc(sizeText(card.free_bytes))}</strong></span>` : '')
      + (card.target_path ? `<span>${esc(t('live.confirm_target'))} <strong>${esc(String(card.target_path))}</strong></span>` : '');
    okLabel = t('live.confirm_download_ok');
  } else if (kind === 'start_engine') {
    const fit = card.fit || {};
    title = t('live.confirm_start_title', { name: model.display || model.name || model.file || '' });
    body = t('live.confirm_start_body', { engine: model.engine || 'llama.cpp', file: model.file || '' });
    const need = giB(fit.need_vram_bytes);
    const freeV = fit.free_vram_bytes != null ? giB(fit.free_vram_bytes) : '—';
    let fitNote;
    if (card.vram_conflict || fit.code === 'not_enough_vram' || (fit.fits === false && !fit.code)) fitNote = t('live.confirm_vram_conflict', { need: raw(need), free: raw(freeV) });
    else if (fit.estimated === false || fit.fits === false) fitNote = t('live.confirm_fit_unknown');
    else fitNote = t('live.confirm_fit_ok', { need: raw(need) });
    rows = `<span>${esc(fitNote)}</span>${card.pilot_running ? `<span>${esc(t('live.confirm_pilot_running'))}</span>` : ''}`;
    if (card.running_model) rows += `<span>${esc(t('live.confirm_start_stops_current', { name: card.running_model.name || card.running_model.file || '' }))}</span>`;
    if (card.can_offline_pilot) {
      extra = `<p class="t-meta">${esc(t('live.confirm_offline_pilot_note'))}</p>`;
      offlineBtn = `<button type="button" class="btn btn-outline sm" data-action="live-confirm-offline" data-id="${esc(id)}">${ico('stop', true)}<span>${esc(t('live.confirm_offline_pilot'))}</span></button>`;
    }
    okLabel = t('live.confirm_start_ok');
  } else if (kind === 'stop_engine') {
    const targetName = card.target === 'pilot' ? (model.name || 'MiniCPM-o 5.5 (Pilot)') : (model.name || model.file || card.target || '');
    title = t('live.confirm_stop_title', { name: targetName });
    body = t('live.confirm_stop_body', { target: targetName });
    okLabel = t('live.confirm_stop_ok');
  }
  return `<article class="card live-confirm-card" data-confirm-id="${esc(id)}" tabindex="-1">
    <header>
      <span class="badge sand plain">${esc(t('live.confirm_needed'))}</span>
      <h2 class="t-card-title">${esc(title)}</h2>
    </header>
    <p class="t-item">${esc(body)}</p>
    <div class="live-confirm-meta">${rows}</div>
    ${extra}
    <p class="t-meta">${esc(t('live.confirm_voice_not_enough'))}</p>
    <div class="live-confirm-actions">
      <button type="button" class="btn btn-ghost sm" data-action="live-confirm-decline" data-id="${esc(id)}">${esc(t('live.confirm_decline'))}</button>
      ${offlineBtn}
      <button type="button" class="btn btn-primary sm" data-action="live-confirm-yes" data-id="${esc(id)}">${esc(okLabel)}</button>
    </div>
  </article>`;
}

function toolStatusLabel(status) {
  return {
    running: t('live.tool_running'),
    awaiting_confirm: t('live.tool_awaiting_confirm'),
    pending_result: t('live.tool_pending'),
    done: t('live.tool_done'),
    result_done: t('live.tool_done'),
    error: t('live.tool_error'),
    declined: t('live.tool_cancelled'),
    expired: t('live.tool_cancelled'),
    cancelled: t('live.tool_cancelled'),
  }[status] || status || '';
}

function toolCardHtml(tool) {
  const args = tool.args == null ? '' : (typeof tool.args === 'string' ? tool.args : JSON.stringify(tool.args));
  const result = tool.result == null ? '' : (typeof tool.result === 'string' ? tool.result : JSON.stringify(tool.result));
  return `<article class="live-tool-card" data-tool-id="${esc(tool.id)}" data-status="${esc(tool.status)}">
    <header><span class="t-item">${esc(toolName(tool.name))}</span><span class="chip sm">${esc(toolStatusLabel(tool.status))}</span></header>
    ${args && args !== '{}' ? `<p class="t-meta">${esc(t('live.tool_args'))} <code class="mono">${esc(args.length > 400 ? args.slice(0, 400) + '…' : args)}</code></p>` : ''}
    ${result ? `<p class="t-meta">${esc(t('live.tool_result'))} <code class="mono">${esc(result.length > 500 ? result.slice(0, 500) + '…' : result)}</code></p>` : ''}
  </article>`;
}

/** Rewrites an element only when its content changed, so live regions announce once and focus stays. */
function setHtml(node, html) {
  if (!node || node.dataset.html === html) return false;
  node.dataset.html = html;
  node.innerHTML = html;
  return true;
}

function setText(node, text) {
  if (node && node.textContent !== text) node.textContent = text;
}

function captionHtml(state) {
  const current = state.currentText.trim();
  if (current) return `<p class="live-subtitle-text">${esc(current)}<span class="caret" aria-hidden="true"></span></p>`;
  const last = state.transcript.at(-1);
  if (last && last.text && !last.confirmExpired) return `<p class="live-subtitle-text is-past">${esc(last.text)}</p>`;
  return '';
}

function refreshDynamic(root) {
  if (!root || !live) return;
  const state = live.state;
  setHtml($('#live-error', root), errorBlockHtml(state));
  const noticeEl = $('#live-notice', root);
  if (noticeEl) {
    const n = state.contextNotice;
    if (!n) {
      noticeEl.hidden = true;
      setHtml(noticeEl, '');
    } else {
      noticeEl.hidden = false;
      if (n.kind === 'renewing') setHtml(noticeEl, `${ico('refresh', true)}<span>${esc(t('live.context_renewing'))}</span>`);
      else if (n.kind === 'renewed') setHtml(noticeEl, `<div class="grow"><p class="t-item">${esc(t('live.context_renewed'))}</p>${n.summary ? `<details><summary>${esc(t('live.context_summary_label'))}</summary><p class="t-meta">${esc(n.summary)}</p></details>` : ''}</div>`);
      else setHtml(noticeEl, `${ico('error', true)}<span>${esc(t('live.context_renew_failed'))}</span>`);
    }
  }
  const caption = $('#live-subtitle', root);
  if (caption && setHtml(caption, captionHtml(state))) caption.scrollTop = caption.scrollHeight;
  const strip = $('#live-tool-strip', root);
  setHtml(strip, state.tools.slice(-3).map((tool) => `<li class="live-tool-chip" data-status="${esc(tool.status)}"><span>${esc(toolName(tool.name))}</span><span class="live-tool-chip-state">${esc(toolStatusLabel(tool.status))}</span></li>`).join(''));
  const statsBox = $('#live-stats', root);
  if (statsBox) {
    const s = liveStats(state);
    setHtml(statsBox, `<span>${esc(t('live.first_audio'))} <strong>${esc(formatFigure(s.firstAudioMs, 0))}</strong></span>`
      + `<span>${esc(t('live.unit_last'))} <strong>${esc(formatFigure(s.unitLastMs, 0))}</strong></span>`
      + `<span>${esc(t('live.unit_p50'))} <strong>${esc(formatFigure(s.unitP50Ms, 0))}</strong></span>`
      + `<span>${esc(t('live.unit_p95'))} <strong>${esc(formatFigure(s.unitP95Ms, 0))}</strong></span>`
      + `<span>${esc(t('live.unit_count'))} <strong>${esc(String(s.unitCount))}</strong></span>`);
  }
  const confirms = $('#live-confirms', root);
  if (confirms) {
    const fresh = state.confirms.some((c) => !confirms.querySelector(`[data-confirm-id="${CSS.escape(String(c.id))}"]`));
    setHtml(confirms, state.confirms.map(confirmCardHtml).join(''));
    if (fresh) {
      // A new card must be seen and clicked: nothing may stay on top of it.
      for (const id of ['#dlg-live-log', '#dlg-live-settings']) {
        const dlg = $(id, root);
        if (dlg?.open) closeDlg(dlg);
      }
      confirms.querySelector('.live-confirm-card')?.focus();
    }
  }
  const tools = $('#live-tools', root);
  setHtml(tools, state.tools.length
    ? state.tools.slice(-12).map(toolCardHtml).join('')
    : `<p class="t-meta">${esc(t('live.no_tools'))}</p>`);
  const history = $('#live-history', root);
  if (history) {
    const rows = state.transcript.filter((x) => x.text || x.confirmExpired);
    setHtml(history, rows.length
      ? rows.slice(-12).map((x) => x.confirmExpired
        ? `<p class="live-history-row t-meta">${esc(t('live.confirm_expired_status'))}</p>`
        : `<p class="live-history-row${x.interrupted ? ' interrupted' : ''}">${esc(x.text)}${x.interrupted ? ` <span class="t-meta">${esc(t('live.interrupted'))}</span>` : ''}</p>`).join('')
      : `<p class="t-meta">${esc(t('live.no_transcript'))}</p>`);
  }
  const dl = Object.entries(state.downloadProgress || {});
  const dlRows = dl.map(([taskId, p]) => {
    const pct = p.status === 'done' ? 100 : Math.round((Number(p.pct) || 0) * 100);
    return `<div class="live-download-row" data-task-id="${esc(taskId)}"><span class="t-item">${esc(p.model || taskId)}</span><span class="t-meta">${esc(String(pct))}%</span><div class="bar" data-p="${(pct / 100).toFixed(3)}" role="progressbar" aria-valuenow="${pct}" aria-valuemin="0" aria-valuemax="100"><i></i></div></div>`;
  }).join('');
  const dlCard = $('#live-downloads-card', root);
  if (dlCard) {
    dlCard.hidden = dl.length === 0;
    if (setHtml($('#live-downloads', root), dlRows)) applyVars(dlCard);
  }
  const mini = $('#live-downloads-mini', root);
  const running = dl.filter(([, p]) => p.status === 'running');
  if (setHtml(mini, running.length ? running.map(([taskId, p]) => {
    const pct = Math.round((Number(p.pct) || 0) * 100);
    return `<div class="live-download-row"><span class="t-item">${esc(p.model || taskId)}</span><span class="t-meta">${esc(String(pct))}%</span><div class="bar" data-p="${(pct / 100).toFixed(3)}" role="progressbar" aria-valuenow="${pct}" aria-valuemin="0" aria-valuemax="100"><i></i></div></div>`;
  }).join('') : '')) applyVars(mini);
}

function ready(status) {
  return !!status?.engine?.component?.installed && !!status?.model?.installed;
}

function runningTool() {
  return [...live.state.tools].reverse().find((tool) => tool.status === 'running' || tool.status === 'pending_result') || null;
}

/** What the orb shows: one of idle, connecting, listening, hearing, thinking, tool, speaking, muted, error. */
function orbMode(now) {
  const state = live.state;
  if (state.status === 'error') return 'error';
  if (state.renewing || state.status === 'starting' || state.status === 'stopping') return 'connecting';
  if (state.status !== 'listening') return 'idle';
  if (live.playback?.playing) return 'speaking';
  if (live.muted) return 'muted';
  if (now - live.lastVoiceAt < 600) return 'hearing';
  if (runningTool()) return 'tool';
  if (state.awaitingFirstAudio && state.lastSpeechSentAt != null && now - state.lastSpeechSentAt < 8000) return 'thinking';
  return 'listening';
}

function orbStatusText(mode) {
  if (mode === 'hearing') return t('live.status_hearing');
  if (mode === 'thinking') return t('live.status_thinking');
  if (mode === 'speaking') return t('live.status_speaking');
  if (mode === 'muted') return t('live.status_muted');
  if (mode === 'tool') return t('live.status_tool', { name: toolName(runningTool()?.name) });
  return t(statusKey(live.state));
}

function orbSubText(mode, now) {
  const state = live.state;
  // The error block under the orb carries the reason; here only the way back.
  if (state.error) return t('live.hint_retry');
  if (mode === 'idle') return ready(live.statusInfo) ? t('live.idle_ready') : t('live.idle_not_ready');
  if (mode === 'connecting') return state.status === 'stopping' ? '' : t('live.loading_hint');
  if (mode === 'muted') return t('live.hint_muted');
  if (mode === 'speaking') return t('live.hint_interrupt');
  if (mode === 'listening' && !live.heardSound && live.listenSince && now - live.listenSince > SILENT_HINT_MS) {
    return t('live.hint_silent', { name: live.capture?.deviceLabel || t('live.mic_default') });
  }
  return mode === 'listening' ? t('live.hint_talk') : '';
}

/** The orb, its level and the two lines under it. Runs on every event and on every animation frame. */
function paintOrb(root) {
  if (!root || !live) return;
  const now = performance.now();
  const speaking = !!live.playback?.playing;
  const micLevel = live.capture?.level?.() || 0;
  if (!speaking && micLevel > HEARING_RMS) live.lastVoiceAt = now;
  if (micLevel > HEARING_RMS) live.heardSound = true;
  const mode = orbMode(now);
  const source = mode === 'speaking' ? (live.playback?.level?.() || 0) : (mode === 'muted' || mode === 'idle' || mode === 'error' ? 0 : micLevel);
  live.lvl = Math.max(Math.min(1, source * 6), live.lvl * 0.86);
  const stage = $('#live-stage', root);
  if (stage && stage.dataset.orb !== mode) stage.dataset.orb = mode;
  const orb = $('#live-orb', root);
  if (orb) {
    orb.style.setProperty('--lvl', live.lvl < 0.005 ? '0' : live.lvl.toFixed(3));
    const label = mode === 'speaking' ? t('live.interrupt') : mode === 'idle' || mode === 'error' ? t('live.start') : orbStatusText(mode);
    if (orb.getAttribute('aria-label') !== label) orb.setAttribute('aria-label', label);
  }
  setText($('#live-stage-status', root), orbStatusText(mode));
  setText($('#live-stage-sub', root), orbSubText(mode, now));
  setText($('#live-playback-state', root), speaking ? t('live.playing') : t('live.audio_idle'));
}

function ensureLoop() {
  if (!live || live.raf || !activeNow() || typeof globalThis.requestAnimationFrame !== 'function') return;
  const mine = live;
  const tick = () => {
    if (live !== mine) return;
    mine.raf = 0;
    const root = el();
    paintOrb(root);
    if (activeNow()) mine.raf = requestAnimationFrame(tick);
  };
  mine.raf = requestAnimationFrame(tick);
}

function refreshPreview(root) {
  const preview = $('#live-preview', root);
  const stage = $('#live-stage', root);
  if (!preview || !live) return;
  const stream = live.capture?.active ? live.capture.videoStream : null;
  const mode = stream ? live.capture.videoMode : 'none';
  if (stage) stage.dataset.video = mode;
  if (preview.srcObject !== (stream || null)) {
    preview.srcObject = stream || null;
    if (stream) Promise.resolve(preview.play?.()).catch(() => {});
  }
  preview.hidden = !stream;
}

function refreshControls(root) {
  if (!root || !live) return;
  const state = live.state;
  const active = activeNow();
  const canStop = stopAvailable();
  const stage = $('#live-stage', root);
  if (stage) {
    stage.dataset.active = active ? 'true' : 'false';
    stage.classList.toggle('is-live', active);
    stage.classList.toggle('has-stop', canStop);
  }
  const badge = $('#live-badge', root);
  if (badge) badge.hidden = !active;
  const startBtn = $('#live-start-btn', root);
  if (startBtn) startBtn.disabled = active || !!live.starting;
  const stopBtn = $('#live-stop-btn', root);
  if (stopBtn) stopBtn.disabled = !canStop || state.status === 'stopping';
  const interruptBtn = $('#live-interrupt-btn', root);
  if (interruptBtn) interruptBtn.disabled = !active;
  const micBtn = $('#live-mic-btn', root);
  if (micBtn) {
    micBtn.setAttribute('aria-pressed', live.muted ? 'true' : 'false');
    setHtml($('.live-dock-icon', micBtn), ico(live.muted ? 'mic-off' : 'mic'));
    setText($('.live-dock-label', micBtn), t(live.muted ? 'live.unmute' : 'live.mute'));
  }
  const chosen = active || live.starting ? (live.capture?.videoMode || live.videoChoice) : live.videoChoice;
  for (const id of ['#live-cam-btn', '#live-screen-btn']) {
    const btn = $(id, root);
    if (!btn) continue;
    btn.setAttribute('aria-pressed', chosen === btn.dataset.mode ? 'true' : 'false');
    btn.disabled = active || !!live.starting;
    btn.title = active ? t('live.video_locked') : '';
  }
  refreshPreview(root);
}

function refresh(root) {
  refreshControls(root);
  refreshDynamic(root);
  refreshEngineInUse(root);
  paintOrb(root);
  ensureLoop();
}

async function refreshDevices(root) {
  const select = $('#live-mic', root);
  const md = globalThis.navigator?.mediaDevices;
  if (!select || !md?.enumerateDevices) return;
  let devices = [];
  try { devices = (await md.enumerateDevices()).filter((d) => d.kind === 'audioinput' && d.deviceId !== 'default' && d.deviceId !== 'communications'); } catch { return; }
  const options = [`<option value="">${esc(t('live.mic_default'))}</option>`];
  devices.forEach((d, i) => {
    if (d.deviceId) options.push(`<option value="${esc(d.deviceId)}">${esc(d.label || t('live.mic_device_n', { n: raw(String(i + 1)) }))}</option>`);
  });
  select.innerHTML = options.join('');
  select.value = devices.some((d) => d.deviceId === live?.micId) ? live.micId : '';
}

async function triggerBargeIn(root) {
  if (!live) return;
  try { live.playback?.clear(); } catch { /* already gone */ }
  reduceLiveEvent(live.state, { type: 'live.barge_in' }, { now: performance.now() });
  try { await api.liveBargeIn(); } catch { /* the next audio unit still reaches the engine */ }
  refresh(root);
}

function collectParams(root) {
  if (!live?.paramsDirty) return {};
  const params = {};
  if (live.statusInfo?.engine?.kind === 'hybrid') {
    const maxVram = Number($('#live-p-max-vram', root)?.value);
    if (Number.isFinite(maxVram) && maxVram > 0) params.max_vram_mib = Math.max(2400, Math.trunc(maxVram));
    const ramExperts = Number($('#live-p-ram-experts', root)?.value);
    if (Number.isFinite(ramExperts)) params.ram_experts_mib = Math.max(0, Math.trunc(ramExperts));
    return params;
  }
  const n = Number($('#live-p-ncmoe', root)?.value);
  if (Number.isFinite(n)) params.n_cpu_moe = Math.max(0, Math.trunc(n));
  const ngl = Number($('#live-p-ngl', root)?.value);
  if (Number.isFinite(ngl)) params.ngl = Math.max(0, Math.trunc(ngl));
  const th = Number($('#live-p-threads', root)?.value);
  if (Number.isFinite(th)) params.threads = Math.max(1, Math.trunc(th));
  const mm = $('#live-p-nommap', root);
  if (mm) params.no_mmap = !!mm.checked;
  const gpu = $('#live-p-gpu', root);
  if (gpu && gpu.value !== '') {
    const n = Number(gpu.value);
    if (Number.isFinite(n)) params.gpu_index = Math.max(0, Math.trunc(n));
  }
  return params;
}

async function startFlow(root) {
  if (!live || live.starting || activeNow()) return;
  live.starting = true;
  live.lastError = null;
  const token = ++live.token;
  const videoMode = ['camera', 'screen'].includes(live.videoChoice) ? live.videoChoice : 'none';
  const inputMode = videoMode === 'none' ? 'audio' : 'omni';
  live.state = { ...initialState(), inputMode, status: 'starting' };
  live.state.error = null;
  live.muted = false;
  live.heardSound = false;
  live.listenSince = 0;
  live.lastVoiceAt = -Infinity;
  // Create and resume the output context inside the click, before any await can lose the gesture.
  try { void live.playback?.prepare?.(); } catch { /* later play reports */ }
  const capture = new LiveCapture({
    onUnit: (unit) => { void onAudioUnit(unit, token); },
    onError: (err) => {
      if (!live || live.token !== token || live.capture !== capture) return;
      live.lastError = String(err?.message || err);
      live.state.error = { detail: live.lastError };
      if (err?.code === 'screen_ended') void stopFlow(root);
      refresh(root);
    },
  });
  capture.deviceId = live.micId || null;
  live.capture = capture;
  refresh(root);
  let captureStarted = false;
  try {
    captureStarted = await capture.start({ videoMode });
  } catch (e) {
    capture.stop();
    if (live?.token === token && live.capture === capture) {
      live.starting = false;
      live.state.status = 'error';
      live.lastError = null;
      live.state.error = { code: videoMode === 'none' ? 'live_mic_failed' : 'live_video_failed', params: { detail: String(e?.message || e) } };
      refresh(root);
    }
    return;
  }
  if (!live || live.token !== token || live.capture !== capture || captureStarted === false) { capture.stop(); return; }
  live.activeRequest = true;
  refresh(root);
  try {
    const started = await api.liveStart(inputMode, collectParams(root));
    if (live && live.token === token) {
      if (started && started.engine) {
        live.statusInfo = started;
        live.engineHeld = !!started.engine.running;
      } else {
        live.engineHeld = true;
      }
    }
  } catch (e) {
    if (!live || live.token !== token) { capture.stop(); return; }
    live.starting = false;
    live.activeRequest = false;
    try { capture.stop(); } catch { /* already stopped */ }
    live.state.status = 'error';
    live.state.error = { code: e?.code || 'live_start_failed', params: e?.params || { detail: e?.message || String(e) } };
    live.lastError = null;
    refresh(root);
    // A rejected start can be a validation error that happens before the old engine is stopped;
    // ask the backend whether an owned engine is still holding VRAM so Stop/leave stay available.
    try {
      const st = await api.liveStatus();
      if (live && live.token === token) {
        live.statusInfo = st;
        live.engineHeld = !!st?.engine?.running;
        refresh(root);
      }
    } catch { /* keep the conservative engineHeld value */ }
    return;
  }
  if (!live || live.token !== token) return;
  live.starting = false;
  if (live.state.status === 'starting' || live.state.status === 'idle') live.state.status = 'starting';
  refresh(root);
}

async function stopFlow(root) {
  if (!live) return;
  live.token += 1;
  live.starting = false;
  live.activeRequest = false;
  const cap = live.capture;
  live.capture = null;
  try { cap?.stop(); } catch { /* already stopped */ }
  try { live.playback?.clear(); } catch { /* already gone */ }
  live.state.status = 'stopping';
  live.state.confirms = [];
  refresh(root);
  let nextStatus = null;
  try { nextStatus = await api.liveStop(); } catch (e) { live.lastError = e?.message || String(e); }
  if (!live) return;
  live.state = initialState();
  live.muted = false;
  if (nextStatus) {
    live.statusInfo = nextStatus;
    live.engineHeld = !!nextStatus?.engine?.running;
  }
  refresh(root);
  if (nextStatus) {
    drawShell(root, nextStatus);
    refresh(root);
  }
}

async function onAudioUnit(unit, token) {
  if (!live || live.token !== token || !live.capture?.active) return;
  const state = live.state;
  if (state.status !== 'listening') return;
  const level = rms(unit);
  const hasSpeech = level > SPEECH_RMS;
  if (hasSpeech && live.playback?.playing && level > BARGE_RMS && !live.bargeLatched) {
    live.bargeLatched = true;
    if (el()) await triggerBargeIn(el());
    else { live.playback?.clear(); try { await api.liveBargeIn(); } catch { /* noop */ } }
  } else if (level < SPEECH_RMS * 0.5) {
    live.bargeLatched = false;
  }
  let frame = null;
  if (state.inputMode === 'omni') {
    try { frame = await live.capture.graspFrame(); } catch { frame = null; }
  }
  if (!live || live.token !== token) return;
  const audio = float32ToBase64(unit);
  noteAudioUnitSent(state, performance.now(), hasSpeech);
  try {
    await api.liveAppendAudio(audio, frame);
  } catch (e) {
    if (!live || live.token !== token) return;
    if (e?.code === 'live_no_session') return;
    live.lastError = null;
    live.state.error = { code: e?.code || 'live_start_failed', params: e?.params || { detail: e?.message || String(e) } };
  }
  if (el()) refreshDynamic(el());
}

async function confirmCard(id, allow, offlinePilot = false) {
  try {
    await api.liveConfirm(id, allow, offlinePilot);
  } catch (e) {
    toast(e?.message || String(e), 'error');
  }
  if (el()) refreshDynamic(el());
}

const ACTIONS = {
  'live-start': () => { if (el()) void startFlow(el()); },
  'live-stop': () => { if (el()) void stopFlow(el()); },
  'live-interrupt': () => { if (el()) void triggerBargeIn(el()); },
  'live-orb': () => {
    if (!el() || !live) return;
    if (live.playback?.playing) void triggerBargeIn(el());
    else if (!activeNow()) void startFlow(el());
  },
  'live-mute': () => {
    if (!el() || !live) return;
    live.muted = !live.muted;
    live.capture?.setMuted?.(live.muted);
    refresh(el());
  },
  'live-video': (b) => {
    if (!el() || !live || activeNow() || live.starting) return;
    live.videoChoice = live.videoChoice === b.dataset.mode ? 'none' : b.dataset.mode;
    refresh(el());
  },
  'live-open-log': () => { openDlg($('#dlg-live-log', el())); },
  'live-open-settings': () => {
    const root = el();
    if (!root) return;
    openDlg($('#dlg-live-settings', root));
    void refreshDevices(root);
  },
  'live-confirm-yes': (b) => { void confirmCard(b.dataset.id, true, false); },
  'live-confirm-offline': (b) => { void confirmCard(b.dataset.id, true, true); },
  'live-confirm-decline': (b) => { void confirmCard(b.dataset.id, false, false); },
  async 'live-save-paths'() {
    const root = el();
    if (!root || !live) return;
    const engineDir = $('#live-engine-dir', root)?.value ?? '';
    const modelDir = $('#live-model-dir', root)?.value ?? '';
    try {
      const status = await api.liveSetPaths(engineDir, modelDir);
      if (!live) return;
      live.statusInfo = status;
      drawShell(root, status);
      refresh(root);
      openDlg($('#dlg-live-settings', root));
      void refreshDevices(root);
      toast(t('live.paths_saved'), 'save');
    } catch (e) {
      toast(t('live.save_failed', { detail: e?.message || String(e) }), 'error');
    }
  },
  'live-params-reset'() {
    const root = el();
    if (!root || !live) return;
    const d = live.statusInfo?.defaults || {};
    if ($('#live-p-ncmoe', root)) $('#live-p-ncmoe', root).value = String(d.n_cpu_moe ?? 26);
    if ($('#live-p-ngl', root)) $('#live-p-ngl', root).value = String(d.ngl ?? 99);
    if ($('#live-p-threads', root)) $('#live-p-threads', root).value = String(d.threads ?? 8);
    if ($('#live-p-nommap', root)) $('#live-p-nommap', root).checked = !!d.no_mmap;
    if ($('#live-p-gpu', root) && d.gpu) $('#live-p-gpu', root).value = String(d.gpu.index);
    if ($('#live-p-max-vram', root)) $('#live-p-max-vram', root).value = '';
    if ($('#live-p-ram-experts', root)) $('#live-p-ram-experts', root).value = String(d.ram_experts_mib ?? 4096);
    live.paramsDirty = false;
    const note = $('#live-params-note', root);
    if (note) note.textContent = t('live.defaults_hint');
  },
};

export const actions = ACTIONS;

export function onInput(e) {
  const root = el();
  if (!root || !live || !root.contains(e.target)) return;
  if (e.target.matches('[data-live-param]')) {
    live.paramsDirty = true;
    const note = $('#live-params-note', root);
    if (note) note.textContent = t('live.params_overridden');
  }
}

export function onChange(e) {
  const root = el();
  if (root && live && root.contains(e.target) && e.target.id === 'live-mic') {
    live.micId = e.target.value;
    writeMicPref(live.micId);
  }
  onInput(e);
}

function onTaskProgress(payload) {
  if (!live || !payload || payload.kind !== 'live_model') return;
  const state = live.state;
  const prev = state.downloadProgress[payload.task_id] || {};
  state.downloadProgress[payload.task_id] = {
    ...prev,
    status: payload.state === 'done' ? 'done' : payload.state === 'error' ? 'failed' : payload.state === 'cancelled' ? 'cancelled' : 'running',
    model: prev.model || prev.file || String(payload.file || payload.task_id || ''),
    file: payload.file || prev.file || '',
    pct: Number(payload.pct) || prev.pct || 0,
  };
  if (el()) refreshDynamic(el());
}

/** A reply chunk that cannot be decoded or played is shown on screen: silence must never be silent. */
function playReply(audio) {
  const fail = (error) => {
    if (!live) return;
    live.lastError = t('live.audio_failed', { detail: String(error?.message || error) });
    if (el()) refreshDynamic(el());
  };
  try {
    const samples = float32FromBase64(audio);
    if (samples.length) live.playback?.enqueue(samples)?.catch(fail);
  } catch (error) {
    fail(error);
  }
}

function onLiveEvent(ev) {
  if (!live) return;
  const root = el();
  const wasStatus = live.state.status;
  reduceLiveEvent(live.state, ev, { now: performance.now() });
  if (ev.type === 'response.spoken.delta' && typeof ev.audio === 'string' && ev.audio.length > 0) {
    playReply(ev.audio);
  }
  if (ev.type === 'session.created') {
    live.listenSince = performance.now();
    live.heardSound = false;
  }
  if (ev.type === 'live.started') {
    live.engineHeld = true;
  }
  if (ev.type === 'live.failed') {
    // The start itself failed or the engine exited; the backend already cleaned up its owned engine.
    try { live.capture?.stop(); } catch { /* already stopped */ }
    try { live.playback?.clear(); } catch { /* already gone */ }
    live.starting = false;
    live.activeRequest = false;
    live.engineHeld = false;
    if (live.statusInfo?.engine) live.statusInfo.engine.running = false;
  } else if (ev.type === 'live.context_renew_failed' || ev.type === 'live.session_closed' || ev.type === 'live.socket_closed' || ev.type === 'session.closed') {
    // The server closed the session or renewal failed, but the engine stays alive with VRAM held:
    // close capture/playback, keep activeRequest true and stopAvailable() true so the stop button
    // stays usable and leaving the page calls live_stop.
    try { live.capture?.stop(); } catch { /* already stopped */ }
    try { live.playback?.clear(); } catch { /* already gone */ }
    live.starting = false;
  }
  if (ev.type === 'live.stopped') {
    // Invalidate any in-flight start/capture permission belonging to the stopped session.
    live.token += 1;
    const cap = live.capture;
    live.capture = null;
    try { cap?.stop(); } catch { /* already stopped */ }
    try { live.playback?.clear(); } catch { /* already gone */ }
    live.starting = false;
    live.activeRequest = false;
    live.engineHeld = false;
    if (live.statusInfo?.engine) live.statusInfo.engine.running = false;
  }
  if (ev.type === 'live.barge_in') {
    try { live.playback?.clear(); } catch { /* already gone */ }
  }
  if (root) refresh(root);
  if (ev.type === 'live.session_closed' || ev.type === 'session.closed') {
    if (wasStatus === 'listening' && live.state.status === 'idle') live.state.status = 'idle';
  }
}

export async function render() {
  const root = el();
  if (!root) return;
  cleanup(false);
  const mine = ++generation;
  let status;
  try {
    status = await api.liveStatus();
  } catch (e) {
    if (mine !== generation) return;
    root.innerHTML = `<div class="page-head"><div><h1 class="t-display" id="h-live" tabindex="-1">${esc(t('common.live'))}</h1></div></div><div class="err-block" role="alert">${ico('error')}<div class="grow"><p class="t-meta">${esc(e?.message || String(e))}</p></div></div>`;
    return;
  }
  if (mine !== generation || !root.isConnected) return;
  live = {
    state: initialState(),
    statusInfo: status,
    playback: createLivePlayback(),
    capture: null,
    unlisteners: [],
    token: 0,
    starting: false,
    activeRequest: false,
    engineHeld: !!status.engine?.running,
    paramsDirty: false,
    lastError: null,
    bargeLatched: false,
    videoChoice: 'none',
    micId: readMicPref(),
    muted: false,
    heardSound: false,
    listenSince: 0,
    lastVoiceAt: -Infinity,
    lvl: 0,
    raf: 0,
  };
  drawShell(root, status);
  refresh(root);
  // A listener left behind would handle the next visit's events too and play each reply twice.
  const offs = [];
  const release = () => { for (const off of offs.splice(0)) { try { off?.(); } catch { /* detached */ } } };
  try {
    offs.push(await listen('live://event', onLiveEvent));
    offs.push(await listen('task://progress', onTaskProgress));
    if (!live || mine !== generation) { release(); return; }
    live.unlisteners.push(...offs);
  } catch (e) {
    release();
    // Without these events the page can never leave "connecting": say so instead of hiding it.
    if (!live || mine !== generation) return;
    live.state.status = 'error';
    live.state.error = { detail: String(e?.message || e) };
    refresh(root);
  }
}
