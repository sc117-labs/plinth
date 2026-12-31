// Plinth Live (MiniCPM-o 5.5 local pilot) screen, laid out as a voice call: one room, a voice orb that
// follows the microphone or the reply, live captions and a dock of round controls. Engine paths, start
// parameters, the transcript and tool results sit in side sheets. The call itself lives in ../live/call.js,
// so leaving this page keeps it going; the top-bar pill shows it elsewhere. Write tools need a click.
import { $, esc, ico, toast, openDlg, closeDlg, applyVars, confirmDialog } from '../util.js';
import { api } from '../api.js';
import { t, ta, raw, msgText, fmtDateTime } from '../i18n.js';
import { liveStats, formatFigure, captionText } from '../live/protocol.js';
import * as session from '../live/call.js';
import { syncAgentCards, runHtml, elapsedText, agentSettingsHtml, paintAgentSettings, stateText, TERMINAL } from '../live/agentview.js';

const { call } = session;
const el = () => $('[data-view=live]');
/** The orb calls it speech above this analyser level; quieter is room noise. */
const HEARING_RMS = 0.02;
/** Silence this long after listening starts, with nothing heard at all, points at the microphone. */
const SILENT_HINT_MS = 8000;

let generation = 0;
/** What only the page on screen needs; null while another page is shown. */
let view = null;

function toolName(name) {
  switch (name) {
    case 'get_hardware': return t('live.tool_name_get_hardware');
    case 'list_local_models': return t('live.tool_name_list_local_models');
    case 'search_models': return t('live.tool_name_search_models');
    case 'download_model': return t('live.tool_name_download_model');
    case 'list_engines': return t('live.tool_name_list_engines');
    case 'start_engine': return t('live.tool_name_start_engine');
    case 'deploy_model': return t('live.tool_name_deploy_model');
    case 'stop_engine': return t('live.tool_name_stop_engine');
    case 'agent_task': return t('live.tool_name_agent_task');
    case 'agent_status': return t('live.tool_name_agent_status');
    case 'agent_stop': return t('live.tool_name_agent_stop');
    case 'agent_permission': return t('live.tool_name_agent_permission');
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

function leaveView() {
  generation += 1;
  const old = view;
  view = null;
  if (!old) return;
  if (old.raf) globalThis.cancelAnimationFrame?.(old.raf);
  old.off?.();
}

/** Leaving the page does not end the call: only End, or hiding the window, does. */
export function destroy() {
  leaveView();
  el()?.replaceChildren();
  paintPill();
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
  if (!root || !view) return;
  const status = call.statusInfo || {};
  const running = call.state.session;
  const kind = running?.kind || status.engine?.kind || status.engine?.component?.kind || 'llama_cpp';
  const engineEl = $('#live-engine-in-use', root);
  if (engineEl) engineEl.textContent = engineKindText(kind);
  const configuredModel = running?.model || status.engine?.model || status.model?.model_file || '';
  const fileEl = $('#live-model-in-use', root);
  if (fileEl) {
    const file = modelFileOf(configuredModel) || status.model?.file || '';
    const kindValue = status.model?.kind || (file === 'MiniCPM-o-5_5-FIT-Q4_K_S.gguf' || file === 'FIT-Q4-Min.gguf' ? 'fit' : file === 'MiniCPM-o-5_5-Q4_K_M.gguf' ? 'official' : '');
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
    ${agentSettingsHtml()}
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
    <section class="live-sheet-section" id="live-convs-card" hidden aria-labelledby="live-convs-t">
      <h3 class="t-item" id="live-convs-t">${esc(t('live.convs_title'))}</h3>
      <p class="t-meta">${esc(t('live.convs_note'))}</p>
      <div id="live-convs"></div>
    </section>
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
        <div class="live-resume" id="live-resume"></div>
        <div class="live-caption" id="live-subtitle" role="region" aria-live="polite" aria-label="${ta('live.subtitles')}"></div>
        <ul class="live-tool-strip" id="live-tool-strip"></ul>
      </div>
      <div class="live-overlay">
        <div id="live-error" role="alert"></div>
        <div id="live-downloads-mini"></div>
        <section id="live-deploy" class="live-deploy" aria-live="polite"></section>
        <section id="live-agent-run" class="live-agent-panel" aria-live="polite" aria-label="${ta('live.agent_section')}"></section>
        <section id="live-confirms" class="live-confirms" aria-live="polite"><div id="live-cards"></div><div id="live-agent-cards"></div></section>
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
  if (call.lastError) detail = call.lastError;
  return detail;
}

function errorBlockHtml(state) {
  const detail = errorText(state);
  if (!detail) return '';
  return `<div class="err-block" role="alert">${ico('error')}<div class="grow"><p class="t-meta">${esc(t('live.error', { detail }))}</p></div></div>`;
}

function breakdownHtml(b) {
  if (!b) return '';
  const parts = [['live.size_model', b.model_bytes], ['live.size_projector', b.projector_bytes], ['live.size_engine', b.engine_bytes]]
    .filter(([, bytes]) => Number(bytes) > 0)
    .map(([key, bytes]) => `<span>${esc(t(key))} <strong>${esc(sizeText(bytes))}</strong></span>`)
    .join('');
  return parts ? `<div class="live-confirm-parts"><span>${esc(t('live.size_parts'))}</span>${parts}</div>` : '';
}

function presetName(preset) {
  if (preset === 'balanced') return t('live.preset_balanced');
  if (preset === 'long_context') return t('live.preset_long_context');
  if (preset === 'speed') return t('live.preset_speed');
  return String(preset);
}

/** The planner's English offload sentence (plinth_hub::probe::offload_label) in the page's language. */
function offloadText(value) {
  const text = String(value || '');
  if (text === 'fully on the GPU') return t('live.offload_gpu');
  if (text === 'CPU only') return t('live.offload_cpu');
  let m = text.match(/^(\d+)\/(\d+) layers on the GPU$/);
  if (m) return t('live.offload_layers', { n: raw(m[1]), total: raw(m[2]) });
  m = text.match(/^experts of (\d+)\/(\d+) layers in RAM$/);
  if (m) return t('live.offload_moe', { n: raw(m[1]), total: raw(m[2]) });
  return '';
}

/** The launch settings worth reading. The planner's byte counts and flags stay out: the fit note covers memory. */
function paramRows(params) {
  const rows = [];
  if (params?.context_length) rows.push([t('live.param_context'), String(params.context_length)]);
  if (params?.preset) rows.push([t('live.param_preset'), presetName(params.preset)]);
  const offload = offloadText(params?.offload);
  if (offload) rows.push([t('live.param_offload'), offload]);
  return rows.map(([label, value]) => `<span>${esc(label)} <strong>${esc(value)}</strong></span>`).join('');
}

function engineName(id) {
  return !id || id === 'llama_cpp' ? 'llama.cpp' : String(id);
}

/** Elapsed wall time, so a long load does not look like a frozen screen. */
function waited(since, now) {
  const s = Math.floor((now - since) / 1000);
  return since && s >= 3 ? t('live.waited', { n: raw(String(s)) }) : '';
}

function deployButton(action, labelKey, cls = 'btn-primary') {
  return `<button type="button" class="btn ${cls} sm" data-action="${action}">${esc(t(labelKey))}</button>`;
}

/** The handoff after a deploy click, or the choice when the Pilot no longer fits beside the model. */
function deployHtml() {
  const conflict = call.vramConflict;
  if (conflict) {
    return `<article class="card live-deploy-card" data-state="conflict">
      <p class="t-item">${esc(t('live.conflict_body', { model: conflict.model || t('live.running_model') }))}</p>
      <div class="live-confirm-actions">${deployButton('live-conflict-dismiss', 'live.conflict_keep', 'btn-ghost')}${deployButton('live-call-back-stop', 'live.conflict_stop')}</div>
    </article>`;
  }
  const d = call.deploy;
  if (!d || (!session.isDeploying() && (session.isActive() || call.starting))) return '';
  const model = d.model || t('live.running_model');
  let title;
  let body = '';
  let actions = '';
  if (d.state === 'stopping_pilot') title = t('live.deploy_stopping');
  else if (d.state === 'starting') {
    title = t('live.deploy_starting', { model });
    actions = `<a class="btn btn-ghost sm" href="#/instances">${esc(t('live.deploy_view'))}</a>`;
  } else if (d.state === 'running') {
    title = t('live.deploy_running', { model });
    const facts = (d.port ? `<span>${esc(t('live.deploy_port'))} <strong>${esc(String(d.port))}</strong></span>` : '')
      + (d.load_seconds != null ? `<span>${esc(t('live.deploy_load'))} <strong>${esc(t('live.seconds', { n: Math.round(Number(d.load_seconds)) }))}</strong></span>` : '')
      + paramRows(d.params);
    body = facts ? `<div class="live-confirm-meta">${facts}</div>` : '';
    actions = `${deployButton('live-deploy-dismiss', 'common.close', 'btn-ghost')}<a class="btn btn-ghost sm" href="#/instances">${esc(t('live.deploy_view'))}</a>${deployButton('live-call-back', 'live.call_back')}`;
  } else if (d.state === 'failed') {
    title = t('live.deploy_failed', { model });
    body = `${d.error ? `<p class="t-meta">${esc(d.error)}</p>` : ''}<p class="t-meta">${esc(t('live.deploy_failed_next'))}</p>`;
    actions = `${deployButton('live-deploy-dismiss', 'common.close', 'btn-ghost')}${deployButton('live-call-back', 'live.call_back')}`;
  } else return '';
  return `<article class="card live-deploy-card" data-state="${esc(d.state)}">
    <p class="t-item">${esc(title)}</p>${body}
    ${actions ? `<div class="live-confirm-actions">${actions}</div>` : ''}
  </article>`;
}

function convTitle(conv) {
  const title = String(conv?.title || '').trim();
  // The backend stores this Chinese placeholder until a reply names the conversation.
  return title && title !== '\u65b0\u7684\u5bf9\u8bdd' ? captionText(title) : t('live.conv_untitled');
}

function confirmLabel(status) {
  if (status === 'confirmed') return t('live.entry_confirm');
  if (status === 'declined') return t('live.entry_declined');
  if (status === 'expired') return t('live.entry_expired');
  return t('live.entry_pending');
}

function entryHtml(x) {
  let label = '';
  if (x.kind === 'tool') label = toolName(x.tool);
  else if (x.kind === 'confirm') label = confirmLabel(x.status);
  else if (x.kind === 'deploy') label = t('live.entry_deploy');
  // Read tools store their raw JSON for the model's recap; the label alone says what happened.
  const raw = x.kind === 'tool' && /^\s*[[{]/.test(x.text || '');
  return `<p class="live-history-row">${label ? `<span class="chip sm">${esc(label)}</span> ` : ''}${raw ? '' : esc(captionText(x.text || ''))}</p>`;
}

function convsHtml() {
  const busy = session.isActive() || call.starting;
  return (view.history || []).map((conv) => {
    const id = String(conv.id);
    const open = view.openConv === id;
    let entries = '';
    if (open) {
      if (!view.convEntries) entries = `<p class="t-meta">${esc(t('monitor.loading'))}</p>`;
      else entries = view.convEntries.length ? view.convEntries.slice(-30).map(entryHtml).join('') : `<p class="t-meta">${esc(t('live.no_transcript'))}</p>`;
    }
    return `<article class="live-conv" data-conv="${esc(id)}">
      <p class="live-conv-title">${esc(convTitle(conv))}</p>
      <p class="t-meta">${esc(fmtDateTime(conv.updated_ms))} · ${esc(t('live.conv_count', { n: Number(conv.count) || 0 }))}</p>
      <div class="chips">
        <button type="button" class="btn btn-outline sm" data-action="live-continue" data-id="${esc(id)}"${busy ? ' disabled' : ''}>${esc(t('live.conv_continue'))}</button>
        <button type="button" class="btn btn-ghost sm" data-action="live-view-conv" data-id="${esc(id)}" aria-expanded="${open ? 'true' : 'false'}">${esc(t(open ? 'live.conv_hide' : 'live.conv_show'))}</button>
        <button type="button" class="btn btn-ghost sm" data-action="live-delete-conv" data-id="${esc(id)}"${busy ? ' disabled' : ''}>${esc(t('chats.delete'))}</button>
      </div>
      ${entries ? `<div class="live-conv-entries">${entries}</div>` : ''}
    </article>`;
  }).join('');
}

/** Under the orb when idle: pick up the latest saved conversation without opening the sheet. */
function resumeHtml() {
  const last = view.history?.[0];
  if (!last || !ready(call.statusInfo) || session.isActive() || call.starting || call.deploy || call.vramConflict) return '';
  return `<button type="button" class="live-top-btn live-resume-btn" data-action="live-continue" data-id="${esc(String(last.id))}">${ico('reset', true)}<span>${esc(t('live.resume_last', { title: convTitle(last) }))}</span></button>`;
}

async function loadHistory() {
  const mine = view;
  if (!mine) return;
  let list = null;
  // Without the history commands the section and the resume button simply stay away.
  try { list = await api.liveHistoryList(); } catch { list = null; }
  if (view !== mine) return;
  mine.history = Array.isArray(list) ? list : null;
  refresh(el());
}

/** Calls the Pilot back into the same conversation, so it keeps the choice and the settings. */
function callBack() {
  const root = el();
  if (root && view) void session.start({ params: collectParams(root), conversationId: call.conversationId });
}

/** Starts from a click: nothing may be awaited before session.start. */
function continueConversation(id) {
  const root = el();
  if (!root || !view || !id || session.isActive() || call.starting) return;
  const log = $('#dlg-live-log', root);
  if (log?.open) closeDlg(log);
  void session.start({ params: collectParams(root), conversationId: id });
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
    rows = ''
      + (card.free_bytes != null ? `<span>${esc(t('live.confirm_free'))} <strong>${esc(sizeText(card.free_bytes))}</strong></span>` : '')
      + (card.target_path ? `<span>${esc(t('live.confirm_target'))} <strong>${esc(String(card.target_path))}</strong></span>` : '')
      + breakdownHtml(card.breakdown);
    okLabel = t('live.confirm_download_ok');
  } else if (kind === 'start_engine') {
    const fit = card.fit || {};
    title = t('live.confirm_start_title', { name: model.display || model.name || model.file || '' });
    body = t('live.confirm_start_body', { engine: engineName(model.engine), file: model.file || '' });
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
  } else if (kind === 'deploy') {
    const fit = card.fit || {};
    title = t('live.confirm_deploy_title', { name: model.name || model.file || '' });
    body = t('live.confirm_deploy_body', { engine: engineName(model.engine), file: model.file || '' });
    const need = giB(fit.need_vram_bytes);
    const freeV = fit.free_vram_bytes != null ? giB(fit.free_vram_bytes) : '—';
    // The free figure was read while o5.5 still held memory, so "does not fit" is not the last word here.
    let fitNote;
    if (fit.fits === false && card.pilot_stops) fitNote = t('live.confirm_fit_after_pilot', { need: raw(need), free: raw(freeV) });
    else if (fit.fits === false) fitNote = t('live.confirm_vram_conflict', { need: raw(need), free: raw(freeV) });
    else fitNote = t('live.confirm_fit_ok', { need: raw(need) });
    rows = paramRows(card.params) + `<div class="live-confirm-parts"><span>${esc(fitNote)}</span></div>`;
    if (card.pilot_stops) extra = `<p class="t-meta">${esc(t('live.confirm_deploy_pilot'))}</p>`;
    okLabel = t('live.confirm_deploy_ok');
  } else if (kind === 'stop_engine') {
    const targetName = card.target === 'pilot' ? 'o5.5' : (model.name || model.file || card.target || '');
    title = t('live.confirm_stop_title', { name: targetName });
    body = card.target === 'pilot' ? t('live.confirm_stop_pilot_body') : t('live.confirm_stop_body', { target: targetName });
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
    <p class="t-meta">${esc(t('live.confirm_speak_or_click'))}</p>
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
  const current = captionText(state.currentText.trim());
  if (current) return `<p class="live-subtitle-text">${esc(current)}<span class="caret" aria-hidden="true"></span></p>`;
  const last = state.transcript.at(-1);
  if (last && last.text && !last.confirmExpired) return `<p class="live-subtitle-text is-past">${esc(captionText(last.text))}</p>`;
  return '';
}

function refreshDynamic(root) {
  if (!root || !view) return;
  const state = call.state;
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
  setHtml($('#live-resume', root), resumeHtml());
  setHtml($('#live-deploy', root), deployHtml());
  const convs = $('#live-convs-card', root);
  if (convs) {
    convs.hidden = !view.history?.length;
    setHtml($('#live-convs', root), convsHtml());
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
  const confirms = $('#live-cards', root);
  if (confirms) {
    const fresh = state.confirms.some((c) => !confirms.querySelector(`[data-confirm-id="${CSS.escape(String(c.id))}"]`));
    setHtml(confirms, state.confirms.map(confirmCardHtml).join(''));
    const agentCard = syncAgentCards($('#live-agent-cards', root), call.agentCards, call.agentDrafts);
    if (fresh || agentCard) {
      // A new card must be seen and clicked: nothing may stay on top of it.
      for (const id of ['#dlg-live-log', '#dlg-live-settings']) {
        const dlg = $(id, root);
        if (dlg?.open) closeDlg(dlg);
      }
      // Typing in a task is not interrupted by the next card.
      if (!document.activeElement?.matches?.('.live-agent-task')) (agentCard || confirms.querySelector('.live-confirm-card'))?.focus();
    }
  }
  const run = session.visibleRun();
  setHtml($('#live-agent-run', root), runHtml(run));
  setText($('[data-agent-elapsed]', root), elapsedText(run));
  if (run && TERMINAL.includes(run.state)) call.agentSeen = run.run_id;
  paintAgentSettings(root, call.agents, call.agentConnect);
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
        : `<p class="live-history-row${x.interrupted ? ' interrupted' : ''}">${esc(captionText(x.text))}${x.interrupted ? ` <span class="t-meta">${esc(t('live.interrupted'))}</span>` : ''}</p>`).join('')
      : `<p class="t-meta">${esc(t('live.no_transcript'))}</p>`);
  }
  const dl = Object.entries(state.downloadProgress || {});
  const dlRows = dl.map(downloadRowHtml).join('');
  const dlCard = $('#live-downloads-card', root);
  if (dlCard) {
    dlCard.hidden = dl.length === 0;
    if (setHtml($('#live-downloads', root), dlRows)) applyVars(dlCard);
  }
  const mini = $('#live-downloads-mini', root);
  const shown = dl.filter(([, p]) => p.status === 'running' || p.status === 'failed');
  if (setHtml(mini, shown.map(downloadRowHtml).join(''))) applyVars(mini);
}

function downloadRowHtml([taskId, p]) {
  const pct = p.status === 'done' ? 100 : Math.round((Number(p.pct) || 0) * 100);
  const name = p.model || taskId;
  let title = t('live.download_row', { name });
  if (p.status === 'done') title = t('live.download_done', { file: name });
  else if (p.status === 'failed') title = t('live.download_row_failed', { name });
  else if (p.status === 'cancelled') title = t('live.download_row_cancelled', { name });
  const bar = p.status === 'failed' || p.status === 'cancelled' ? ''
    : `<div class="bar" data-p="${(pct / 100).toFixed(3)}" role="progressbar" aria-label="${esc(title)}" aria-valuenow="${pct}" aria-valuemin="0" aria-valuemax="100"><i></i></div>`;
  return `<div class="live-download-row" data-task-id="${esc(taskId)}"><span class="t-item">${esc(title)}</span><span class="t-meta">${bar ? `${esc(String(pct))}%` : ''}</span>${bar}</div>`;
}

function ready(status) {
  return !!status?.engine?.component?.installed && !!status?.model?.installed;
}

function runningTool() {
  return [...call.state.tools].reverse().find((tool) => tool.status === 'running' || tool.status === 'pending_result') || null;
}

/** What the orb shows: one of idle, connecting, listening, hearing, thinking, tool, speaking, muted, error. */
function orbMode(now) {
  const state = call.state;
  if (state.status === 'error') return 'error';
  if (state.renewing || state.status === 'starting' || state.status === 'stopping') return 'connecting';
  if (state.status !== 'listening') return 'idle';
  if (call.playback?.playing) return 'speaking';
  if (call.muted) return 'muted';
  if (now - view.lastVoiceAt < 600) return 'hearing';
  if (runningTool()) return 'tool';
  if (state.awaitingFirstAudio && state.lastSpeechSentAt != null && now - state.lastSpeechSentAt < 8000) return 'thinking';
  return 'listening';
}

function orbStatusText(mode) {
  if (mode === 'idle' && session.isDeploying()) return t('live.pill_deploying');
  if (mode === 'idle' && call.vramConflict) return t('live.orb_pilot_waiting');
  if (mode === 'idle' && call.deploy) return t('live.orb_pilot_left');
  if (mode === 'idle' && !ready(call.statusInfo)) return t('live.orb_not_ready');
  if (mode === 'hearing') return t('live.status_hearing');
  if (mode === 'thinking') return t('live.status_thinking');
  if (mode === 'speaking') return t('live.status_speaking');
  if (mode === 'muted') return t('live.status_muted');
  if (mode === 'tool') return t('live.status_tool', { name: toolName(runningTool()?.name) });
  return t(statusKey(call.state));
}

function orbSubText(mode, now) {
  const state = call.state;
  // The error block under the orb carries the reason; here only the way back.
  if (state.error) return t('live.hint_retry');
  if (mode === 'idle' && session.isDeploying()) return [t('live.deploy_wait_hint'), waited(call.deploy?.since, now)].filter(Boolean).join(' \u00b7 ');
  if (mode === 'idle' && (call.deploy || call.vramConflict)) return '';
  if (mode === 'idle') {
    if (ready(call.statusInfo)) return t('live.idle_ready');
    const engine = !!call.statusInfo?.engine?.component?.installed;
    const model = !!call.statusInfo?.model?.installed;
    return t(!engine && !model ? 'live.idle_not_ready' : engine ? 'live.idle_no_model' : 'live.idle_no_engine');
  }
  if (mode === 'connecting') return state.status === 'stopping' ? '' : [t('live.loading_hint'), waited(view.connectingSince, now)].filter(Boolean).join(' \u00b7 ');
  if (mode === 'muted') return t('live.hint_muted');
  if (mode === 'speaking') return t('live.hint_interrupt');
  if (mode === 'listening' && !call.heardSound && call.listenSince && now - call.listenSince > SILENT_HINT_MS) {
    return t('live.hint_silent', { name: call.capture?.deviceLabel || t('live.mic_default') });
  }
  return mode === 'listening' ? t('live.hint_talk') : '';
}

/** The orb, its level and the two lines under it. Runs on every change and on every animation frame. */
function paintOrb(root) {
  if (!root || !view) return;
  const now = performance.now();
  const speaking = !!call.playback?.playing;
  const micLevel = call.capture?.level?.() || 0;
  if (!speaking && micLevel > HEARING_RMS) view.lastVoiceAt = now;
  if (micLevel > HEARING_RMS) call.heardSound = true;
  const mode = orbMode(now);
  view.connectingSince = mode === 'connecting' ? (view.connectingSince || now) : 0;
  const source = mode === 'speaking' ? (call.playback?.level?.() || 0) : (mode === 'muted' || mode === 'idle' || mode === 'error' ? 0 : micLevel);
  view.lvl = Math.max(Math.min(1, source * 6), view.lvl * 0.86);
  const stage = $('#live-stage', root);
  if (stage && stage.dataset.orb !== mode) stage.dataset.orb = mode;
  const orb = $('#live-orb', root);
  if (orb) {
    orb.style.setProperty('--lvl', view.lvl < 0.005 ? '0' : view.lvl.toFixed(3));
    const label = mode === 'speaking' ? t('live.interrupt') : mode === 'idle' || mode === 'error' ? t(call.deploy && !session.isDeploying() ? 'live.call_back' : ready(call.statusInfo) ? 'live.start' : 'live.open_setup') : orbStatusText(mode);
    if (orb.getAttribute('aria-label') !== label) orb.setAttribute('aria-label', label);
  }
  setText($('#live-stage-status', root), orbStatusText(mode));
  setText($('#live-stage-sub', root), orbSubText(mode, now));
  setText($('#live-playback-state', root), speaking ? t('live.playing') : t('live.audio_idle'));
}

function ensureLoop() {
  if (!view || view.raf || !(session.isActive() || session.isDeploying()) || typeof globalThis.requestAnimationFrame !== 'function') return;
  const mine = view;
  const tick = () => {
    if (view !== mine) return;
    mine.raf = 0;
    paintOrb(el());
    if (session.isActive() || session.isDeploying()) mine.raf = requestAnimationFrame(tick);
  };
  mine.raf = requestAnimationFrame(tick);
}

function refreshPreview(root) {
  const preview = $('#live-preview', root);
  const stage = $('#live-stage', root);
  if (!preview) return;
  const stream = call.capture?.active ? call.capture.videoStream : null;
  const mode = stream ? call.capture.videoMode : 'none';
  if (stage) stage.dataset.video = mode;
  if (preview.srcObject !== (stream || null)) {
    preview.srcObject = stream || null;
    if (stream) Promise.resolve(preview.play?.()).catch(() => {});
  }
  preview.hidden = !stream;
}

function refreshControls(root) {
  if (!root || !view) return;
  const state = call.state;
  const active = session.isActive();
  const canStop = session.canStop();
  const stage = $('#live-stage', root);
  if (stage) {
    stage.dataset.active = active ? 'true' : 'false';
    stage.classList.toggle('is-live', active);
    stage.classList.toggle('has-stop', canStop);
  }
  const badge = $('#live-badge', root);
  if (badge) badge.hidden = !active;
  const startBtn = $('#live-start-btn', root);
  if (startBtn) {
    startBtn.disabled = active || !!call.starting;
    // After a deploy the card holds the way back; a plain Start would open a new conversation.
    startBtn.hidden = !!(call.deploy || call.vramConflict);
    const isReady = ready(call.statusInfo);
    startBtn.dataset.action = isReady ? 'live-start' : 'live-open-settings';
    setHtml(startBtn, `${ico(isReady ? 'mic' : 'settings', true)}<span>${esc(t(isReady ? 'live.start' : 'live.open_setup'))}</span>`);
  }
  const stopBtn = $('#live-stop-btn', root);
  if (stopBtn) stopBtn.disabled = !canStop || state.status === 'stopping';
  const interruptBtn = $('#live-interrupt-btn', root);
  if (interruptBtn) interruptBtn.disabled = state.status !== 'listening';
  const micBtn = $('#live-mic-btn', root);
  if (micBtn) {
    micBtn.setAttribute('aria-pressed', call.muted ? 'true' : 'false');
    setHtml($('.live-dock-icon', micBtn), ico(call.muted ? 'mic-off' : 'mic'));
    setText($('.live-dock-label', micBtn), t(call.muted ? 'live.unmute' : 'live.mute'));
  }
  const chosen = session.videoMode();
  for (const id of ['#live-cam-btn', '#live-screen-btn']) {
    const btn = $(id, root);
    if (btn) btn.setAttribute('aria-pressed', chosen === btn.dataset.mode ? 'true' : 'false');
  }
  refreshPreview(root);
}

/** A keyboard user keeps a place: when the focused control goes away, focus moves to the call's main one. */
function focusMain(root) {
  const target = session.isActive() ? $('#live-mic-btn', root) : $('#live-start-btn', root)?.getClientRects().length ? $('#live-start-btn', root) : $('#live-orb', root);
  target?.focus();
}

function refresh(root) {
  const focused = root?.contains(document.activeElement) ? document.activeElement : null;
  refreshControls(root);
  refreshDynamic(root);
  refreshEngineInUse(root);
  paintOrb(root);
  ensureLoop();
  if (focused && (!focused.isConnected || !focused.getClientRects().length)) focusMain(root);
}

/** The call shown in the top bar while another page is open. */
function paintPill() {
  const pill = $('#live-pill');
  if (!pill) return;
  const here = String(globalThis.location?.hash || '').startsWith('#/live');
  const deploying = session.isDeploying();
  const held = session.canStop() || deploying;
  const card = call.agentCards[0];
  const run = session.visibleRun();
  // A finished run stays up until the Live page has shown it.
  const news = run && (!TERMINAL.includes(run.state) || call.agentSeen !== run.run_id);
  const show = !here && (held || !!card || !!news);
  pill.hidden = !show;
  if (!show) return;
  const active = session.isActive();
  const waiting = call.state.confirms.length > 0;
  pill.dataset.state = waiting || card ? 'confirm' : call.muted ? 'muted' : active ? 'live' : held ? 'held' : 'agent';
  let text;
  if (card) text = card.kind === 'agent_permission' ? t('live.pill_agent_permission', { name: card.agent?.name || '' }) : t('live.pill_agent_task');
  else if (!held) text = t('live.pill_agent', { name: run.agent?.name || '', state: stateText(run.state) });
  else {
    const key = deploying ? 'live.pill_deploying' : waiting ? 'live.pill_confirm' : !active ? 'live.pill_held' : call.muted ? 'live.status_muted'
      : call.playback?.playing ? 'live.status_speaking' : statusKey(call.state);
    text = news ? `${t(key)} \u00b7 ${run.agent?.name || ''}` : t(key);
  }
  setText($('#live-pill-text'), text);
  const end = $('#live-pill-end');
  if (end) end.hidden = !session.canStop();
  const mute = $('#live-pill-mute');
  if (mute) {
    mute.hidden = !active || deploying;
    mute.setAttribute('aria-pressed', call.muted ? 'true' : 'false');
    mute.setAttribute('aria-label', t(call.muted ? 'live.unmute' : 'live.mute'));
    setHtml(mute, ico(call.muted ? 'mic-off' : 'mic', true));
  }
}

session.subscribe(paintPill);
// A task that ends while another page is open is announced there.
session.subscribe((what, ev) => {
  if (what !== 'live.agent.status' || !TERMINAL.includes(ev?.state) || String(globalThis.location?.hash || '').startsWith('#/live')) return;
  toast(t('live.pill_agent', { name: ev.agent?.name || '', state: stateText(ev.state) }), ev.state === 'failed' ? 'error' : 'success');
});
// The elapsed time of a running task moves once a second while the page shows it.
globalThis.setInterval?.(() => {
  const run = session.visibleRun();
  const node = view && run && !TERMINAL.includes(run.state) ? el()?.querySelector('[data-agent-elapsed]') : null;
  if (node) node.textContent = elapsedText(run);
}, 1000)?.unref?.();
// A deploy that finishes while another page is open is announced there.
session.subscribe((what) => {
  if (what !== 'live.deploy.status' || String(globalThis.location?.hash || '').startsWith('#/live')) return;
  const d = call.deploy;
  if (d?.state === 'running') toast(t('live.deploy_running', { model: d.model || t('live.running_model') }));
  else if (d?.state === 'failed') toast(t('live.deploy_failed', { model: d.model || t('live.running_model') }), 'error');
});
globalThis.addEventListener?.('hashchange', paintPill);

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
  select.value = devices.some((d) => d.deviceId === call.micId) ? call.micId : '';
}

function collectParams(root) {
  if (!view?.paramsDirty) return {};
  const params = {};
  if (call.statusInfo?.engine?.kind === 'hybrid') {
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
  await session.start({ params: collectParams(root) });
}

async function stopFlow() {
  const hadFocus = !!el()?.contains(document.activeElement);
  await session.stop();
  const root = el();
  if (view && root && call.statusInfo) {
    drawShell(root, call.statusInfo);
    refresh(root);
    if (hadFocus) focusMain(root);
  }
}

async function confirmCard(id, allow, offlinePilot = false, text = null) {
  // One click, one answer: the buttons wait for the backend.
  const buttons = [...(el()?.querySelectorAll(`[data-confirm-id="${CSS.escape(String(id))}"] button`) || [])];
  buttons.forEach((b) => { b.disabled = true; });
  try {
    await session.confirm(id, allow, offlinePilot, text);
  } catch (e) {
    toast(e?.message || String(e), 'error');
  } finally {
    buttons.forEach((b) => { if (b.isConnected) b.disabled = false; });
  }
}

/** An agent action from a button: the failure is told, nothing else changes. */
async function agentAction(run) {
  try { await run(); } catch (e) { toast(e?.message || String(e), 'error'); }
}

const ACTIONS = {
  'live-start': () => { if (el()) void startFlow(el()); },
  // End, interrupt and mute also work from the top-bar pill, with the page not drawn.
  'live-stop': () => { void stopFlow(); },
  'live-interrupt': () => { void session.bargeIn(); },
  'live-orb': () => {
    if (!el() || !view) return;
    if (call.playback?.playing) void session.bargeIn();
    else if (session.isActive() || session.isDeploying() || call.vramConflict) return;
    else if (call.deploy) callBack();
    else if (!ready(call.statusInfo)) ACTIONS['live-open-settings']();
    else void startFlow(el());
  },
  'live-mute': () => { session.setMuted(!call.muted); },
  // Screen capture needs the click itself: nothing may be awaited before setVideo.
  'live-video': (b) => { void session.setVideo(session.videoMode() === b.dataset.mode ? 'none' : b.dataset.mode); },
  'live-open-log': () => { openDlg($('#dlg-live-log', el())); void loadHistory(); },
  'live-continue': (b) => { continueConversation(b.dataset.id); },
  'live-call-back': () => { callBack(); },
  'live-deploy-dismiss': () => { session.dismissDeploy(); },
  'live-call-back-stop': () => {
    const c = call.vramConflict;
    if (c) void session.start({ params: c.params, conversationId: c.conversationId, stopInstance: true });
  },
  'live-conflict-dismiss': () => { session.dismissConflict(); },
  async 'live-view-conv'(b) {
    const mine = view;
    const id = b.dataset.id;
    if (!mine) return;
    const redraw = () => {
      refresh(el());
      el()?.querySelector(`[data-action="live-view-conv"][data-id="${CSS.escape(id)}"]`)?.focus();
    };
    mine.openConv = mine.openConv === id ? null : id;
    mine.convEntries = null;
    redraw();
    if (mine.openConv !== id) return;
    let entries = [];
    try { entries = (await api.liveHistoryGet(id))?.entries || []; } catch (e) { toast(e?.message || String(e), 'error'); }
    if (view !== mine || mine.openConv !== id) return;
    mine.convEntries = entries;
    redraw();
  },
  async 'live-delete-conv'(b) {
    const id = b.dataset.id;
    const conv = view?.history?.find((c) => String(c.id) === id);
    const ok = await confirmDialog({ title: t('live.conv_delete_title'), body: `<p>${esc(t('live.conv_delete_body', { title: convTitle(conv) }))}</p>`, ok: t('chats.delete'), danger: true });
    if (!ok) return;
    try { await api.liveHistoryDelete(id); } catch (e) { toast(e?.message || String(e), 'error'); }
    if (call.conversationId === id) call.conversationId = null;
    await loadHistory();
  },
  'live-open-settings': () => {
    const root = el();
    if (!root) return;
    openDlg($('#dlg-live-settings', root));
    void refreshDevices(root);
    // What is on this PC may have changed since the page opened.
    void session.restoreAgents().catch(() => {});
  },
  'live-confirm-yes': (b) => { void confirmCard(b.dataset.id, true, false); },
  'live-confirm-offline': (b) => { void confirmCard(b.dataset.id, true, true); },
  'live-confirm-decline': (b) => { void confirmCard(b.dataset.id, false, false); },
  'live-agent-send': (b) => {
    const box = el()?.querySelector(`[data-agent-draft="${CSS.escape(b.dataset.id)}"]`);
    const text = box?.value.trim();
    if (!text) { toast(t('live.agent_task_empty'), 'error'); box?.focus(); return; }
    void confirmCard(b.dataset.id, true, false, text);
  },
  // Stop also lives on the panel only; the call's End leaves the agent working.
  'live-agent-stop': () => { void agentAction(() => session.stopAgent()); },
  'live-agent-dismiss': () => { session.dismissRun(); },
  'live-agent-connect': (b) => { void session.connectAgent(b.dataset.id); },
  'live-agent-cancel': (b) => {
    const task = call.agentConnect[b.dataset.id]?.task_id;
    if (task) void agentAction(() => api.downloadCancel(task));
  },
  'live-agent-pick': () => {
    void agentAction(async () => {
      const folder = await api.pickFolder();
      if (folder) await session.setAgentFolder(folder);
    });
  },
  'live-agent-clear': () => { void agentAction(() => session.setAgentFolder(null)); },
  async 'live-save-paths'() {
    const root = el();
    if (!root || !view) return;
    const engineDir = $('#live-engine-dir', root)?.value ?? '';
    const modelDir = $('#live-model-dir', root)?.value ?? '';
    try {
      const status = await api.liveSetPaths(engineDir, modelDir);
      if (!view) return;
      session.setStatusInfo(status);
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
    if (!root || !view) return;
    const d = call.statusInfo?.defaults || {};
    if ($('#live-p-ncmoe', root)) $('#live-p-ncmoe', root).value = String(d.n_cpu_moe ?? 26);
    if ($('#live-p-ngl', root)) $('#live-p-ngl', root).value = String(d.ngl ?? 99);
    if ($('#live-p-threads', root)) $('#live-p-threads', root).value = String(d.threads ?? 8);
    if ($('#live-p-nommap', root)) $('#live-p-nommap', root).checked = !!d.no_mmap;
    if ($('#live-p-gpu', root) && d.gpu) $('#live-p-gpu', root).value = String(d.gpu.index);
    if ($('#live-p-max-vram', root)) $('#live-p-max-vram', root).value = '';
    if ($('#live-p-ram-experts', root)) $('#live-p-ram-experts', root).value = String(d.ram_experts_mib ?? 4096);
    view.paramsDirty = false;
    const note = $('#live-params-note', root);
    if (note) note.textContent = t('live.defaults_hint');
  },
};

export const actions = ACTIONS;

/** Called once at start-up, whatever page is open. */
export async function restore() {
  try { await session.restoreAgents(); } catch { /* a build without the agent bridge */ }
}

export function onInput(e) {
  const root = el();
  if (!root || !view || !root.contains(e.target)) return;
  if (e.target.matches('[data-live-agent-access]')) {
    const box = e.target;
    void session.setAgentAccess(box.checked ? 'full' : 'ask').catch((err) => {
      box.checked = !box.checked;
      toast(t('live.agent_access_failed', { detail: err?.message || String(err) }), 'error');
    });
  }
  if (e.target.matches('[data-agent-draft]')) call.agentDrafts.set(e.target.dataset.agentDraft, e.target.value);
  if (e.target.matches('[data-live-param]')) {
    view.paramsDirty = true;
    const note = $('#live-params-note', root);
    if (note) note.textContent = t('live.params_overridden');
  }
}

export function onChange(e) {
  const root = el();
  if (root && view && root.contains(e.target) && e.target.id === 'live-mic') session.setMic(e.target.value);
  onInput(e);
}

export async function render() {
  const root = el();
  if (!root) return;
  leaveView();
  const mine = ++generation;
  let status;
  let listenError = null;
  try {
    status = await api.liveStatus();
  } catch (e) {
    if (mine !== generation) return;
    root.innerHTML = `<div class="page-head"><div><h1 class="t-display" id="h-live" tabindex="-1">${esc(t('common.live'))}</h1></div></div><div class="err-block" role="alert">${ico('error')}<div class="grow"><p class="t-meta">${esc(e?.message || String(e))}</p></div></div>`;
    return;
  }
  // Without these events the page can never leave "connecting": say so instead of hiding it.
  try { await session.connect(); } catch (e) { listenError = String(e?.message || e); }
  if (mine !== generation || !root.isConnected) return;
  session.setStatusInfo(status);
  if (listenError) {
    call.state.status = 'error';
    call.state.error = { detail: listenError };
  }
  view = { paramsDirty: false, lvl: 0, raf: 0, lastVoiceAt: -Infinity, off: null, history: null, openConv: null, convEntries: null };
  drawShell(root, status);
  view.off = session.subscribe((what, detail) => {
    refresh(el());
    // A card that ran out is said once; the other endings are visible on screen.
    if (what === 'live.confirm.resolved' && detail?.reason === 'no_answer') toast(t(detail.agent_id === 'pi' ? 'live.agent_no_answer_pi' : 'live.agent_no_answer'), 'error');
    if (what === 'stopped' || what === 'live.stopped' || what === 'live.started') void loadHistory();
  });
  refresh(root);
  paintPill();
  void loadHistory();
  void session.restoreAgents().catch(() => {});
}
