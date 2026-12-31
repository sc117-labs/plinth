// Plinth Live (MiniCPM-o 5.5 local pilot) screen. The page never opens a WebSocket itself: it sends
// one 16 kHz float32 unit (and optional JPEG frame) per IPC call, receives `live://event`, plays the
// returned 24 kHz PCM in memory, and asks for an explicit screen click before any write tool runs.
import { $, esc, ico, toast, bad } from '../util.js';
import { api, listen } from '../api.js';
import { S } from '../store.js';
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

let generation = 0;
let live = null;

const TOOL_LABEL = {
  get_hardware: 'get_hardware',
  list_local_models: 'list_local_models',
  search_models: 'search_models',
  download_model: 'download_model',
  list_engines: 'list_engines',
  start_engine: 'start_engine',
  stop_engine: 'stop_engine',
};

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

function statusKey(state) {
  if (state.renewing) return 'live.status_renewing';
  if (state.status === 'idle') return 'live.status_idle';
  if (state.status === 'error') return 'live.status_error';
  if (state.status === 'stopping') return 'live.status_stopping';
  if (state.stage === 'starting_engine') return 'live.status_starting';
  if (state.stage === 'initializing') return 'live.status_initializing';
  if (state.stage === 'connecting' || state.status === 'starting') return 'live.status_connecting';
  if (state.status === 'listening') return 'live.status_listening';
  return 'live.status_idle';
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
    <details class="live-advanced card">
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
    <details class="live-advanced card">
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

function drawShell(root, status) {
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
  root.innerHTML = `
    <div class="page-head live-head">
      <div>
        <p class="t-eyebrow">${esc(t('live.eyebrow'))}</p>
        <h1 class="t-display" id="h-live" tabindex="-1">${esc(t('common.live'))}</h1>
      </div>
      <p class="t-meta" id="live-page-status" role="status"></p>
    </div>
    <p class="t-meta live-intro">${esc(t('live.intro'))}</p>
    <p class="t-meta live-network-note">${esc(t('live.network_note'))}</p>
    <div class="live-grid">
      <section class="live-stage card" id="live-stage" data-active="false" aria-labelledby="live-stage-t">
        <div class="live-stage-head">
          <span class="live-live-badge" id="live-badge" hidden><span class="live-dot" aria-hidden="true"></span>${esc(t('live.live_badge'))}</span>
          <h2 class="t-card-title" id="live-stage-t">${esc(t('live.ready_to_start'))}</h2>
        </div>
        <p class="live-stage-status" id="live-stage-status" role="status">${esc(t('live.status_idle'))}</p>
        <p class="live-stage-sub" id="live-stage-sub">${esc(t('live.ready_to_start'))}</p>
        <div class="live-devices" id="live-devices"></div>
        <div class="live-indicator" id="live-indicator" hidden role="status">
          ${ico('pulse', true)}<span>${esc(t('live.indicator_active'))}</span>
        </div>
        <p class="live-privacy">${esc(t('live.privacy_note'))}</p>
        <div class="live-stage-actions">
          <button type="button" class="btn btn-primary" id="live-start-btn" data-action="live-start">${ico('start', true)}<span>${esc(t('live.start'))}</span></button>
          <button type="button" class="btn btn-primary live-stop-btn" id="live-stop-btn" data-action="live-stop">${ico('stop', true)}<span>${esc(t('live.stop'))}</span></button>
          <button type="button" class="btn btn-pebble" id="live-interrupt-btn" data-action="live-interrupt">${ico('pause', true)}<span>${esc(t('live.interrupt'))}</span></button>
        </div>
        <div class="live-setup">
          <div class="field">
            <label for="live-video">${esc(t('live.video_label'))}</label>
            <select class="input" id="live-video">
              <option value="none">${esc(t('live.video_none'))}</option>
              <option value="camera">${esc(t('live.video_camera'))}</option>
              <option value="screen">${esc(t('live.video_screen'))}</option>
            </select>
          </div>
          <p class="t-meta">${esc(t('live.mic_required'))} · ${esc(t('live.interrupt_hint'))}</p>
        </div>
      </section>
      <div class="live-side stack">
        <section class="card live-setup-card">
          <header><h2 class="t-section">${esc(t('live.engine'))}</h2></header>
          <p class="live-ok" id="live-engine-state">${esc(engineState)}</p>
          <p class="t-meta live-engine-kind">${esc(t('live.engine_in_use'))} <strong id="live-engine-in-use">${esc(engineKindText(engineKind))}</strong></p>
          <div class="field">
            <label for="live-engine-dir">${esc(t('live.engine_dir'))}</label>
            <input class="input mono" id="live-engine-dir" type="text" spellcheck="false" autocomplete="off" value="${esc(engineDir)}" placeholder="${ta('live.paths_placeholder')}">
            <p class="t-meta">${esc(t('live.engine_dir_hint'))}</p>
          </div>
          <div class="field">
            <label for="live-model-dir">${esc(t('live.model_dir'))}</label>
            <input class="input mono" id="live-model-dir" type="text" spellcheck="false" autocomplete="off" value="${esc(modelDir)}" placeholder="${ta('live.paths_placeholder')}">
          </div>
          <div class="field">
            <p class="t-meta" id="live-model-state">${esc(modelState)}</p>
            <p class="t-meta live-model-in-use">${esc(t('live.model_file_in_use'))} <strong id="live-model-in-use">${esc(modelUseFile ? `${modelUseFile}${modelUseKind ? ' · ' + modelUseKind : ''}` : t('live.model_missing'))}</strong></p>
          </div>
          <div class="chips">
            <button type="button" class="btn btn-outline sm" data-action="live-save-paths">${ico('save', true)}<span>${esc(t('live.save_paths'))}</span></button>
          </div>
        </section>
        <section class="card live-params-card">
          <header><h2 class="t-section">${esc(t('live.params_title'))}</h2></header>
          <p class="t-meta">${esc(t(engineKind === 'hybrid' ? 'live.params_defaults_hybrid' : 'live.params_defaults', { mode: raw(esc(modeLabel)) }))}</p>
          ${gpu ? `<p class="t-meta">${esc(gpu)}</p>` : ''}
          <p class="t-meta">${esc(t('live.params_note'))}</p>
          ${paramsInputs(status)}
        </section>
      </div>
    </div>
    <div id="live-error" role="alert"></div>
    <div id="live-notice" class="live-notice" role="status" hidden></div>
    <section class="card live-subtitle-card" aria-labelledby="live-subtitle-t">
      <header>
        <h2 class="t-section" id="live-subtitle-t">${esc(t('live.subtitles'))}</h2>
        <span class="t-meta" id="live-playback-state">${esc(t('live.audio_idle'))}</span>
      </header>
      <div id="live-subtitle"></div>
      <div id="live-stats" class="reply-stats live-stats" role="group" aria-live="off" aria-label="${ta('live.stats_title')}" title="${ta('live.stats_note')}"></div>
    </section>
    <section id="live-confirms" class="live-confirms" aria-live="polite"></section>
    <div class="live-grid-2">
      <section class="card live-tools-card" aria-labelledby="live-tools-t">
        <header><h2 class="t-section" id="live-tools-t">${esc(t('live.tools_title'))}</h2></header>
        <div id="live-tools"></div>
      </section>
      <section class="card live-history-card" aria-labelledby="live-history-t">
        <header><h2 class="t-section" id="live-history-t">${esc(t('live.transcript'))}</h2></header>
        <div id="live-history"></div>
      </section>
    </div>
    <section class="card live-downloads-card" id="live-downloads-card" hidden aria-labelledby="live-downloads-t">
      <header><h2 class="t-section" id="live-downloads-t">${esc(t('live.download_task'))}</h2></header>
      <div id="live-downloads"></div>
    </section>`;
}

function errorBlockHtml(state) {
  let detail = '';
  if (state.error?.code && state.error.params) detail = msgText(state.error);
  else if (state.error?.detail) detail = String(state.error.detail);
  if (live?.lastError) detail = live.lastError;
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
  return `<article class="card live-confirm-card" data-confirm-id="${esc(id)}">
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
  const label = TOOL_LABEL[tool.name] || tool.name || '';
  return `<article class="live-tool-card" data-tool-id="${esc(tool.id)}" data-status="${esc(tool.status)}">
    <header><span class="t-item">${esc(label)}</span><span class="chip sm">${esc(toolStatusLabel(tool.status))}</span></header>
    ${args ? `<p class="t-meta">${esc(t('live.tool_args'))} <code class="mono">${esc(args.length > 400 ? args.slice(0, 400) + '…' : args)}</code></p>` : ''}
    ${result ? `<p class="t-meta">${esc(t('live.tool_result'))} <code class="mono">${esc(result.length > 500 ? result.slice(0, 500) + '…' : result)}</code></p>` : ''}
  </article>`;
}

function refreshDynamic(root) {
  if (!root || !live) return;
  const state = live.state;
  const errBox = $('#live-error', root);
  if (errBox) errBox.innerHTML = errorBlockHtml(state);
  const noticeEl = $('#live-notice', root);
  if (noticeEl) {
    const n = state.contextNotice;
    if (!n) {
      noticeEl.hidden = true;
      noticeEl.innerHTML = '';
    } else {
      noticeEl.hidden = false;
      if (n.kind === 'renewing') noticeEl.innerHTML = `${ico('refresh', true)}<span>${esc(t('live.context_renewing'))}</span>`;
      else if (n.kind === 'renewed') noticeEl.innerHTML = `<div class="grow"><p class="t-item">${esc(t('live.context_renewed'))}</p>${n.summary ? `<details><summary>${esc(t('live.context_summary_label'))}</summary><p class="t-meta">${esc(n.summary)}</p></details>` : ''}</div>`;
      else noticeEl.innerHTML = `${ico('error', true)}<span>${esc(t('live.context_renew_failed'))}</span>`;
    }
  }
  const sub = $('#live-subtitle', root);
  if (sub) {
    const current = state.currentText.trim();
    const last = state.transcript.at(-1);
    if (current) {
      sub.innerHTML = `<p class="live-subtitle-text" aria-live="polite">${esc(current)}<span class="caret" aria-hidden="true"></span></p>`;
    } else if (last && !last.interrupted && !last.confirmExpired) {
      sub.innerHTML = `<p class="live-subtitle-text" aria-live="polite">${esc(last.text)}</p>`;
    } else {
      sub.innerHTML = `<p class="t-meta live-subtitle-placeholder">${esc(t('live.listening_placeholder'))}</p>`;
    }
  }
  const statsBox = $('#live-stats', root);
  if (statsBox) {
    const s = liveStats(state);
    const measured = s.unitCount > 0 || s.firstAudioMs != null;
    statsBox.innerHTML = `<span class="badge ${measured ? 'sage' : 'mist'} plain">${esc(measured ? t('studio.measured') : t('live.stats_title'))}</span>`
      + `<span>${esc(t('live.first_audio'))} <strong>${esc(formatFigure(s.firstAudioMs, 0))}</strong></span>`
      + `<span>${esc(t('live.unit_last'))} <strong>${esc(formatFigure(s.unitLastMs, 0))}</strong></span>`
      + `<span>${esc(t('live.unit_p50'))} <strong>${esc(formatFigure(s.unitP50Ms, 0))}</strong></span>`
      + `<span>${esc(t('live.unit_p95'))} <strong>${esc(formatFigure(s.unitP95Ms, 0))}</strong></span>`
      + `<span>${esc(t('live.unit_count'))} <strong>${raw(String(s.unitCount))}</strong></span>`;
  }
  const confirms = $('#live-confirms', root);
  if (confirms) {
    confirms.innerHTML = state.confirms.map(confirmCardHtml).join('');
  }
  const tools = $('#live-tools', root);
  if (tools) {
    tools.innerHTML = state.tools.length
      ? state.tools.slice(-12).map(toolCardHtml).join('')
      : `<p class="t-meta">${esc(t('live.no_transcript'))}</p>`;
  }
  const history = $('#live-history', root);
  if (history) {
    const rows = state.transcript.filter((x) => x.text || x.confirmExpired);
    history.innerHTML = rows.length
      ? rows.slice(-8).map((x) => x.confirmExpired
        ? `<p class="live-history-row t-meta">${esc(t('live.confirm_expired_status'))}</p>`
        : `<p class="live-history-row${x.interrupted ? ' interrupted' : ''}">${esc(x.text)}${x.interrupted ? ` <span class="t-meta">${esc(t('live.interrupted'))}</span>` : ''}</p>`).join('')
      : `<p class="t-meta">${esc(t('live.no_transcript'))}</p>`;
  }
  const dlCard = $('#live-downloads-card', root);
  const dl = Object.entries(state.downloadProgress || {});
  if (dlCard) {
    dlCard.hidden = dl.length === 0;
    const box = $('#live-downloads', root);
    if (box) {
      box.innerHTML = dl.map(([taskId, p]) => {
        const pct = p.status === 'done' ? 100 : Math.round((Number(p.pct) || 0) * 100);
        return `<div class="live-download-row" data-task-id="${esc(taskId)}"><span class="t-item">${esc(p.model || taskId)}</span><span class="t-meta">${esc(String(pct))}%</span><div class="bar" data-p="${(pct / 100).toFixed(3)}" role="progressbar" aria-valuenow="${pct}" aria-valuemin="0" aria-valuemax="100"><i></i></div></div>`;
      }).join('');
    }
  }
  const playbackState = $('#live-playback-state', root);
  if (playbackState) {
    playbackState.textContent = live.playback?.playing ? t('live.playing') : t('live.audio_idle');
  }
  const indicator = $('#live-indicator', root);
  if (indicator) indicator.hidden = !(live.capture?.active || activeNow());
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
  const statusText = $('#live-stage-status', root);
  if (statusText) statusText.textContent = t(statusKey(state));
  const pageStatus = $('#live-page-status', root);
  if (pageStatus) pageStatus.textContent = t(statusKey(state));
  const sub = $('#live-stage-sub', root);
  if (sub) {
    if (state.error) sub.textContent = state.error.code ? msgText(state.error) : String(state.error.detail || '');
    else if (live.capture?.active) sub.textContent = t('live.indicator_active');
    else sub.textContent = t('live.ready_to_start');
  }
  const devices = $('#live-devices', root);
  if (devices) {
    const bits = [];
    bits.push(`<span class="chip sm">${ico(live.capture?.micReady ? 'check' : 'close', true)}${esc(t(live.capture?.micReady ? 'live.mic_on' : 'live.mic_off'))}</span>`);
    if (live.capture?.videoMode === 'camera') bits.push(`<span class="chip sm">${ico('check', true)}${esc(t('live.camera_on'))}</span>`);
    if (live.capture?.videoMode === 'screen') bits.push(`<span class="chip sm">${ico('check', true)}${esc(t('live.screen_on'))}</span>`);
    devices.innerHTML = bits.join('');
  }
  const startBtn = $('#live-start-btn', root);
  if (startBtn) startBtn.disabled = active || !!live.starting;
  const stopBtn = $('#live-stop-btn', root);
  if (stopBtn) stopBtn.disabled = !canStop || state.status === 'stopping';
  const interruptBtn = $('#live-interrupt-btn', root);
  if (interruptBtn) interruptBtn.disabled = !active;
  const videoSelect = $('#live-video', root);
  if (videoSelect) videoSelect.disabled = active || !!live.starting;
  const indicator = $('#live-indicator', root);
  if (indicator) indicator.hidden = !(live.capture?.active || active);
  const playbackState = $('#live-playback-state', root);
  if (playbackState) playbackState.textContent = live.playback?.playing ? t('live.playing') : t('live.audio_idle');
}

function refresh(root) {
  refreshControls(root);
  refreshDynamic(root);
  refreshEngineInUse(root);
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
  const videoMode = $('#live-video', root)?.value || 'none';
  const inputMode = videoMode === 'none' ? 'audio' : 'omni';
  live.state = { ...initialState(), inputMode, status: 'starting' };
  live.state.error = null;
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
  try { live.playback?.prepare?.(); } catch { /* later play reports */ }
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

function onLiveEvent(ev) {
  if (!live) return;
  const root = el();
  const wasStatus = live.state.status;
  reduceLiveEvent(live.state, ev, { now: performance.now() });
  if (ev.type === 'response.spoken.delta' && typeof ev.audio === 'string' && ev.audio.length > 0) {
    try {
      const samples = float32FromBase64(ev.audio);
      if (samples.length) live.playback?.enqueue(samples).catch(() => {});
    } catch { /* malformed/empty audio chunk is ignored, not logged */ }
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
    root.innerHTML = `<div class="page-head"><div><p class="t-eyebrow">${esc(t('live.eyebrow'))}</p><h1 class="t-display" id="h-live" tabindex="-1">${esc(t('common.live'))}</h1></div></div><div class="err-block" role="alert">${ico('error')}<div class="grow"><p class="t-meta">${esc(e?.message || String(e))}</p></div></div>`;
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
  };
  drawShell(root, status);
  refresh(root);
  try {
    const off1 = await listen('live://event', onLiveEvent);
    const off2 = await listen('task://progress', onTaskProgress);
    if (!live || mine !== generation) { off1?.(); off2?.(); return; }
    live.unlisteners.push(off1, off2);
  } catch (e) {
    // Without these events the page can never leave "connecting": say so instead of hiding it.
    if (!live || mine !== generation) return;
    live.state.status = 'error';
    live.state.error = { detail: String(e?.message || e) };
    refresh(root);
  }
}
