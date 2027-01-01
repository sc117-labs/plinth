// The Live settings sheet. By default it shows the microphone and the status (engine, model, coding assistants) and nothing
// else; folders, start parameters and performance figures sit behind "Advanced". Explanations are info buttons, never text blocks.
import { esc, ico } from '../util.js';
import { t, ta, raw, msgText, parseCoded } from '../i18n.js';
import { infoButton } from './info.js';
import { agentSettingsHtml } from './agentview.js';
import { voiceSectionHtml } from './voices.js';

const GB = 1e9;

export function bytesText(bytes) {
  const n = Number(bytes);
  if (!Number.isFinite(n) || n <= 0) return '—';
  if (n >= GB) return `${(n / GB).toFixed(1)} GB`;
  if (n >= 1e6) return `${Math.round(n / 1e6)} MB`;
  return `${Math.round(n / 1e3)} KB`;
}

function modelFileOf(path) {
  const parts = String(path || '').split(/[\\/]/).filter(Boolean);
  return parts.length ? parts[parts.length - 1] : '';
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

/** The engine and the model file actually in use (the running session's, else the configured ones). */
export function inUseHtml(status, running) {
  const kind = running?.kind || status?.engine?.kind || status?.engine?.component?.kind || 'llama_cpp';
  const path = running?.model || status?.engine?.model || status?.model?.model_file || '';
  const file = modelFileOf(path) || status?.model?.file || '';
  const kindValue = status?.model?.kind || (file === 'MiniCPM-o-5_5-FIT-Q4_K_S.gguf' || file === 'FIT-Q4-Min.gguf' ? 'fit' : file === 'MiniCPM-o-5_5-Q4_K_M.gguf' ? 'official' : '');
  const kindText = modelKindText(kindValue);
  return `<p class="live-row-line">${ico('engine-llama', true)}<span>${esc(t('live.engine_in_use'))}<strong id="live-engine-in-use">${esc(engineKindText(kind))}</strong></span></p>
    <p class="live-row-line">${ico('download', true)}<span>${esc(t('live.model_file_in_use'))}<strong id="live-model-in-use">${esc(file ? `${file}${kindText ? ' · ' + kindText : ''}` : t('live.model_missing'))}</strong></span></p>`;
}

/** The version picked in the picker; empty means the default one. */
let chosenTier = '';
export function setTier(id) { chosenTier = String(id || ''); }

function sizeLabel(tier) {
  return (tier.exact ? '' : '~') + bytesText(tier.bytes);
}

/** The short picker: one line per published version with its size; a version that may not fit says so but is never refused. */
function tierPickerHtml(status) {
  const tiers = Array.isArray(status?.model_tiers) ? status.model_tiers : [];
  if (!tiers.length) return { picker: '', chosen: null };
  const chosen = tiers.find((x) => x.id === chosenTier) || tiers.find((x) => x.default) || tiers[0];
  const options = tiers.map((x) => {
    const tag = x.default ? t('live.tier_default') : x.low_memory ? t('live.tier_low_memory') : '';
    return `<option value="${esc(x.id)}"${x.id === chosen.id ? ' selected' : ''}>${esc(`${x.id} · ${sizeLabel(x)}${tag ? ` (${tag})` : ''}`)}</option>`;
  }).join('');
  const hints = [];
  if (Number(chosen.min_vram_gb) > 0 && Number(chosen.recommended_vram_gb) > 0) {
    hints.push(t('live.tier_vram_hint', { min: String(chosen.min_vram_gb), recommended: String(chosen.recommended_vram_gb) }));
  }
  if (chosen.small_card_ram_gb) hints.push(t('live.tier_ram_hint', { ram: String(chosen.small_card_ram_gb) }));
  const hint = hints.length ? `<p class="live-row-line" id="live-tier-hint">${ico('gauge', true)}<span>${esc(hints.join(' \u00b7 '))}</span></p>` : '';
  const warn = chosen.fits === false ? `<p class="live-row-line" role="status">${ico('warning', true)}<span>${esc(t('live.tier_may_not_fit', { min: String(chosen.min_vram_gb) }))}</span></p>` : '';
  return { picker: `<select class="input live-tier" id="live-model-tier" aria-label="${ta('live.model_tier')}">${options}</select>${hint}${warn}`, chosen };
}

function chip(kind, text) {
  return `<span class="chip sm live-chip" data-kind="${esc(kind)}">${esc(text)}</span>`;
}

/** What went wrong with a component/model download, in the user's words; the raw text stays behind the info button. */
function failureHtml(dl, fallbackKey = 'live.model_dl_failed', rawKey = 'live.model_dl_raw') {
  const err = dl.error;
  const coded = typeof err === 'string' ? parseCoded(err) : err;
  const said = coded?.code ? msgText(coded) : '';
  const rawText = typeof err === 'string' && !coded?.code ? err : String(coded?.params?.detail || '');
  return `<p class="live-row-line" role="alert">${ico('warning', true)}<span>${esc(said || t(fallbackKey))}</span>${rawText ? infoButton([{ icon: 'terminal', text: rawText.slice(0, 300) }], rawKey) : ''}</p>`;
}

function modelDownloadHtml(dl) {
  if (!dl) return '';
  if (dl.state === 'error') {
    return `${failureHtml(dl)}<div class="live-row-actions"><button type="button" class="btn btn-outline sm" data-action="live-model-download">${ico('refresh', true)}<span>${esc(t('live.model_dl_retry'))}</span></button></div>`;
  }
  if (dl.state === 'cancelled') return '';
  if (dl.state === 'done') return `<p class="live-row-line">${ico('success', true)}<span>${esc(t('live.model_dl_done'))}</span></p>`;
  const pct = Math.max(0, Math.min(100, Math.round((Number(dl.pct) || 0) * 100)));
  const rate = Number(dl.rate_bps) > 0 ? ` · ${bytesText(dl.rate_bps)}/s` : '';
  return `<div class="live-download-row" data-task-id="${esc(dl.task_id || '')}">
    <span class="t-meta">${esc(t('live.model_dl_progress', { done: raw(bytesText(dl.bytes_done)), total: raw(bytesText(dl.bytes_total)) }))}${esc(rate)}</span>
    <span class="t-meta">${pct}%</span>
    <div class="bar" data-p="${(pct / 100).toFixed(3)}" role="progressbar" aria-label="${ta('live.model_dl_title')}" aria-valuenow="${pct}" aria-valuemin="0" aria-valuemax="100"><i></i></div>
  </div>
  <div class="live-row-actions"><button type="button" class="btn btn-outline sm" data-action="live-model-cancel" data-id="${esc(dl.task_id || '')}">${ico('close', true)}<span>${esc(t('common.cancel'))}</span></button></div>`;
}

/** The engine component download row: progress and cancel while running, failure text and a resume hint otherwise. */
function engineDownloadHtml(dl) {
  if (!dl) return '';
  if (dl.state === 'error') return failureHtml(dl, 'live.engine_dl_failed', 'live.engine_dl_raw');
  if (dl.state === 'cancelled') return '';
  if (dl.state === 'done') return `<p class="live-row-line">${ico('success', true)}<span>${esc(t('live.engine_dl_done'))}</span></p>`;
  const pct = Math.max(0, Math.min(100, Math.round((Number(dl.pct) || 0) * 100)));
  const step = dl.step === 'unpack' ? t('live.engine_dl_unpacking') : t('live.engine_dl_downloading');
  const done = Number(dl.bytes_done), total = Number(dl.bytes_total);
  const bytes = total > 0 ? ` · ${t('live.model_dl_progress', { done: raw(bytesText(done)), total: raw(bytesText(total)) })}` : '';
  return `<div class="live-download-row" data-task-id="${esc(dl.task_id || '')}">
    <span class="t-meta">${esc(step + bytes)}</span>
    <span class="t-meta">${pct}%</span>
    <div class="bar" data-p="${(pct / 100).toFixed(3)}" role="progressbar" aria-label="${ta('live.engine_dl_title')}" aria-valuenow="${pct}" aria-valuemin="0" aria-valuemax="100"><i></i></div>
  </div>
  <div class="live-row-actions"><button type="button" class="btn btn-outline sm" data-action="live-component-cancel" data-id="${esc(dl.task_id || '')}">${ico('close', true)}<span>${esc(t('common.cancel'))}</span></button></div>`;
}

/** The two status rows. `dl` is the one-click model download and `compDl` the engine download, if either ran on this page. */
export function statusHtml(status, dl, compDl) {
  const comp = status?.engine?.component || {};
  const model = status?.model || {};
  const running = dl?.state === 'running';
  const compRunning = compDl?.state === 'running';
  const modelFile = modelFileOf(model.model_file || model.file);
  const tierPicker = tierPickerHtml(status);
  const supported = comp.supported !== false;
  const reasonKey = comp.reason === 'unsupported_os' ? 'live.engine_unsupported_os' : comp.reason === 'unsupported_gpu' ? 'live.engine_unsupported_gpu' : 'live.engine_unsupported';
  const engineReason = supported ? '' : `<p class="live-row-line" role="status" data-reason="${esc(comp.reason || '')}">${ico('warning', true)}<span>${esc(t(reasonKey))}</span></p>`;
  const warningKey = comp.warning === 'igpu_ram_short' ? 'live.engine_igpu_ram_short' : comp.warning === 'vulkan_experimental' ? 'live.engine_vulkan_experimental' : comp.warning === 'untested_gpu' ? 'live.engine_untested_gpu' : '';
  const engineWarning = supported && warningKey ? `<p class="live-row-line" role="status" data-warning="${esc(comp.warning)}">${ico('warning', true)}<span>${esc(t(warningKey))}</span></p>` : '';
  const engineSize = Number(comp.download_bytes) > 0 ? bytesText(comp.download_bytes) : '';
  const engineAction = compDl?.state === 'error' ? t('live.engine_dl_retry') : engineSize ? t('live.engine_download_size', { size: engineSize }) : t('live.engine_download');
  const engineRow = comp.installed
    ? `<li class="live-status-row" data-row="engine"><div class="live-row-head">${ico('engine-llama', true)}<span class="t-item">${esc(t('live.row_engine'))}</span>${chip('ok', t('live.row_ready'))}</div>${engineWarning}</li>`
    : `<li class="live-status-row" data-row="engine">
        <div class="live-row-head">${ico('engine-llama', true)}<span class="t-item">${esc(t('live.row_engine'))}</span>${chip('warn', t('live.row_missing'))}${infoButton([
          { icon: 'download', text: t('live.engine_info_soon') },
          { icon: 'folder', text: t('live.engine_info_folder') },
        ])}</div>
        ${engineReason}${engineWarning}${supported ? `${engineDownloadHtml(compDl)}${compRunning ? '' : `<div class="live-row-actions">
          <button type="button" class="btn btn-primary sm" data-action="live-component-download">${ico('download', true)}<span>${esc(engineAction)}</span></button>
          <button type="button" class="btn btn-outline sm" data-action="live-pick-engine">${ico('folder', true)}<span>${esc(t('live.choose_folder'))}</span></button>
        </div>`}` : ''}
      </li>`;
  const modelHead = `<div class="live-row-head">${ico('download', true)}<span class="t-item">${esc(t('live.row_model'))}</span>${model.installed ? chip('ok', t('live.row_ready')) : chip('warn', t('live.row_missing'))}${infoButton([
    { icon: 'download', text: t('live.model_info_all') },
    { icon: 'resume', text: t('live.model_info_resume') },
    { icon: 'globe', text: t('live.model_info_mirror') },
  ])}</div>`;
  // Installed models keep the version picker and download controls so another tier (for example a
  // smaller one after starting with the default) can still be fetched without removing the current file.
  const installed = model.installed && modelFile ? `<p class="live-row-line mono">${esc(modelFile)}</p>` : '';
  const other = model.installed && !running ? `<p class="live-row-line">${ico('download', true)}<span>${esc(t('live.model_other_version'))}</span></p>` : '';
  const modelDownloads = `${modelDownloadHtml(dl)}${running ? '' : `${other}${tierPicker.picker}<div class="live-row-actions">
        <button type="button" class="btn ${model.installed ? 'btn-outline' : 'btn-primary'} sm" data-action="live-model-download">${ico('download', true)}<span>${esc(tierPicker.chosen ? t('live.model_download_size', { size: sizeLabel(tierPicker.chosen) }) : t('live.model_download'))}</span></button>
        <button type="button" class="btn btn-outline sm" data-action="live-pick-model">${ico('folder', true)}<span>${esc(t('live.choose_folder'))}</span></button>
      </div>`}`;
  const modelBody = `${installed}${modelDownloads}`;
  return `<ul class="live-status-list">${engineRow}<li class="live-status-row" data-row="model">${modelHead}${modelBody}</li></ul>`;
}

function pathField(id, labelKey, value, pickAction, infoPoints) {
  return `<div class="field">
    <div class="live-label-row"><label for="${id}">${esc(t(labelKey))}</label>${infoPoints ? infoButton(infoPoints) : ''}</div>
    <div class="live-path-row">
      <input class="input mono" id="${id}" type="text" spellcheck="false" autocomplete="off" value="${esc(value)}" placeholder="${ta('live.paths_placeholder')}">
      <button type="button" class="btn btn-outline sm" data-action="${pickAction}">${ico('folder', true)}<span>${esc(t('live.choose_folder'))}</span></button>
    </div>
  </div>`;
}

/** 32768 -> "32K". */
export function contextLabel(n) {
  return `${Math.round(Number(n) / 1024)}K`;
}

/**
 * The warning key for a context length: beyond what the model was trained for, or more memory than is free (the cost figures and the
 * room come from the backend's table, `select.dataset`). A warning only, nothing is refused.
 */
export function contextWarnKey(n, select) {
  if (!Number.isFinite(n) || n <= 0) return '';
  if (n > 262144) return 'live.context_warn_beyond';
  const room = Number(select?.dataset.roomMib);
  const fixed = Number(select?.dataset.fixedMib);
  const perToken = Number(select?.dataset.bytesPerToken);
  if (select?.dataset.roomMib !== '' && Number.isFinite(room) && Number.isFinite(fixed) && Number.isFinite(perToken)) {
    return fixed + Math.ceil((n * perToken) / 1048576) > room ? 'live.context_warn_more_memory' : '';
  }
  return n >= 98304 ? 'live.context_warn_more_memory' : '';
}

export function paramsInputs(status) {
  const d = status.defaults || {};
  const hybrid = status.engine?.kind === 'hybrid';
  const num = (id, key, labelKey, value, min, max, extra = '') => `<div class="live-param-row">
          <label for="${id}">${esc(t(labelKey))}</label>
          <input class="input" id="${id}" type="number" min="${min}" max="${max}" step="1" value="${esc(String(value))}" data-live-param="${key}"${extra}>
        </div>`;
  const reset = `<div class="chips">
          <button type="button" class="btn btn-outline sm" data-action="live-params-reset">${ico('reset', true)}<span>${esc(t('live.params_reset'))}</span></button>
          <span class="t-meta" id="live-params-note">${esc(t('live.defaults_hint'))}</span>
        </div>`;
  // Auto by default (the backend picks from the free memory); the lengths of its table can be chosen by hand
  const choices = Array.isArray(d.context_choices) && d.context_choices.length ? d.context_choices : [16384, 32768, 65536, 131072, 262144];
  const room = d.context_headroom_mib ?? '';
  const cost = d.context_cost ? ` data-fixed-mib="${esc(String(d.context_cost.fixed_mib))}" data-bytes-per-token="${esc(String(d.context_cost.bytes_per_token))}"` : '';
  const context = `<div class="live-param-row">
          <label for="live-p-context">${esc(t('live.context_length'))}</label>
          <select class="input" id="live-p-context" data-live-param="context" data-room-mib="${esc(String(room))}"${cost}>
            <option value="auto" selected>${esc(t('live.context_auto'))}</option>${choices.map((c) => `<option value="${c}">${esc(contextLabel(c))}</option>`).join('')}
          </select>
        </div>
        <p class="live-row-line" id="live-context-line">${ico('gauge', true)}<span>${esc(t('live.context_auto_line', { size: contextLabel(d.context ?? 32768) }))}</span></p>
        <p class="live-row-line" id="live-context-warn" role="status" hidden></p>`;
  if (hybrid) {
    return `<div class="live-params">
        ${num('live-p-max-vram', 'max_vram_mib', 'live.max_vram_mib', '', 2400, 131072, ` placeholder="${ta('live.max_vram_auto')}"`)}
        ${num('live-p-ram-experts', 'ram_experts_mib', 'live.ram_experts_mib', d.ram_experts_mib ?? 4096, 0, 131072)}
        ${context}
        ${reset}
      </div>`;
  }
  const cards = Array.isArray(d.cards) ? d.cards : [];
  const gpuSelect = cards.length > 1 ? `<div class="live-param-row">
          <label for="live-p-gpu">${esc(t('live.gpu_choice'))}</label>
          <select class="input" id="live-p-gpu" data-live-param="gpu_index">${cards.map((c) => `<option value="${esc(String(c.index))}"${Number(d.gpu?.index) === Number(c.index) ? ' selected' : ''}>${esc(`${c.name} · ${c.free_gib ?? '—'} GiB`)}</option>`).join('')}</select>
        </div>` : '';
  return `<div class="live-params">
        ${gpuSelect}
        ${num('live-p-ncmoe', 'n_cpu_moe', 'live.n_cpu_moe', d.n_cpu_moe ?? 26, 0, 128)}
        ${num('live-p-ngl', 'ngl', 'live.ngl', d.ngl ?? 99, 0, 999)}
        ${num('live-p-threads', 'threads', 'live.threads', d.threads ?? 8, 1, 256)}
        ${context}
        <label class="live-check" for="live-p-nommap">
          <input id="live-p-nommap" type="checkbox" data-live-param="no_mmap"${d.no_mmap ? ' checked' : ''}>
          <span>${esc(t('live.no_mmap'))}</span>
        </label>
        ${reset}
      </div>`;
}

export function advancedBody(status) {
  const comp = status.engine?.component || {};
  const model = status.model || {};
  const engineDir = comp.source === 'settings' ? (comp.dir || '') : '';
  const modelDir = model.source === 'settings' ? (model.dir || '') : '';
  const engineKind = status.engine?.kind || comp.kind || 'llama_cpp';
  const defaults = status.defaults || {};
  const gpu = defaults.gpu ? t('live.gpu', { name: raw(defaults.gpu.name || ''), free: raw(String(defaults.gpu.free_gib ?? '—')) }) : '';
  return `
    <div id="live-in-use">${inUseHtml(status, null)}</div>
    ${pathField('live-engine-dir', 'live.engine_dir', engineDir, 'live-pick-engine', [
      { icon: 'folder', text: t('live.engine_dir_info') },
      { icon: 'key', text: t('live.engine_dir_env') },
    ])}
    ${pathField('live-model-dir', 'live.model_dir', modelDir, 'live-pick-model', null)}
    <div class="chips"><button type="button" class="btn btn-outline sm" data-action="live-save-paths">${ico('save', true)}<span>${esc(t('live.save_paths'))}</span></button></div>
    <div class="live-label-row"><h3 class="t-item">${esc(t('live.params_title'))}</h3>${infoButton([
      { icon: 'tuning', text: t(engineKind === 'hybrid' ? 'live.params_info_hybrid' : 'live.params_info') },
      { icon: 'reset', text: t('live.params_info_reset') },
      { icon: 'gauge', text: t('live.context_info') },
      { icon: 'warning', text: t('live.context_info_never') },
    ])}</div>
    ${gpu ? `<p class="live-row-line">${ico('gpu', true)}<span>${esc(gpu)}</span></p>` : ''}
    ${paramsInputs(status)}
    <div class="live-label-row"><h3 class="t-item">${esc(t('live.stats_title'))}</h3>${infoButton([{ icon: 'gauge', text: t('live.stats_note') }])}</div>
    <p class="t-meta" id="live-playback-state">${esc(t('live.audio_idle'))}</p>
    <div id="live-stats" class="live-stats" role="group" aria-label="${ta('live.stats_title')}"></div>
    <div class="live-label-row"><h3 class="t-item">${esc(t('live.privacy_title'))}</h3>${infoButton([
      { icon: 'lock', text: t('live.privacy_local') },
      { icon: 'eye-off', text: t('live.privacy_nothing_saved') },
      { icon: 'globe', text: t('live.privacy_search') },
    ])}</div>`;
}

/** The sheet's whole body. */
export function settingsBody(status, dl, compDl, voiceDl) {
  return `
    <section class="live-sheet-section">
      <div class="field">
        <div class="live-label-row"><label for="live-mic">${esc(t('live.mic_device'))}</label>${infoButton([
          { icon: 'mic', text: t('live.mic_info_default') },
          { icon: 'refresh', text: t('live.mic_info_change') },
        ])}</div>
        <select class="input" id="live-mic"><option value="">${esc(t('live.mic_default'))}</option></select>
      </div>
    </section>
    <section class="live-sheet-section" aria-labelledby="live-voice-t">
      <h3 class="t-item" id="live-voice-t">${esc(t('live.voice_title'))}</h3>
      <div id="live-voice-box">${voiceSectionHtml(status, voiceDl, false)}</div>
    </section>
    <section class="live-sheet-section" aria-labelledby="live-status-t">
      <h3 class="t-item" id="live-status-t">${esc(t('live.status_title'))}</h3>
      <div id="live-status">${statusHtml(status, dl, compDl)}</div>
    </section>
    ${agentSettingsHtml()}
    <section class="live-sheet-section">
      <button type="button" class="btn btn-outline sm live-advanced-btn" data-action="live-advanced" aria-expanded="false" aria-controls="live-advanced-body">${ico('tuning', true)}<span>${esc(t('live.advanced'))}</span>${ico('chevron-down', true)}</button>
      <div id="live-advanced-body" class="live-advanced-body" hidden>${advancedBody(status)}</div>
    </section>`;
}
