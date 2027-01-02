// The one-click Live setup view: before the click one primary button, one short line with what
// will be fetched and its size, and one small chip that opens the settings drawer. While it runs
// one progress view shows the current step, percent and speed with Cancel; errors show one short
// reason and Retry; a Pi failure never blocks talking and leaves one small retry.
import { esc, ico } from '../util.js';
import { t, ta, msgText, parseCoded, raw, hasKey } from '../i18n.js';

const GB = 1e9;

export function bytesText(bytes) {
  const n = Number(bytes);
  if (!Number.isFinite(n) || n <= 0) return '—';
  if (n >= 500e6) return `${(n / GB).toFixed(1)} GB`;
  if (n >= 1e6) return `${Math.round(n / 1e6)} MB`;
  if (n >= 1e3) return `${Math.round(n / 1e3)} KB`;
  return `${Math.round(n)} B`;
}

function voiceReady(status) {
  const voices = status?.voices;
  const selected = voices?.selected || voices?.default || 'default';
  if (selected === 'default') return true;
  const item = (voices?.items || []).find((x) => x.id === selected);
  return !item || !!item.builtin || !!item.installed;
}

/** Engine, model and selected voice are all ready, so the call can start. */
export function talkReady(status) {
  return !!status?.engine?.component?.installed && !!status?.model?.installed && voiceReady(status);
}

function taskUpdated(task) {
  return Number(task?.updated_ms ?? task?.ts_ms ?? task?.updated_at ?? 0) || 0;
}

function pickTask(fromStatus, live) {
  let task = null;
  for (const cand of [fromStatus, live]) {
    if (!cand || typeof cand !== 'object') continue;
    if (!task || taskUpdated(cand) >= taskUpdated(task) || (cand.task_id && cand.task_id === task.task_id && cand.state === task.state)) task = cand;
  }
  return task;
}

function stepKey(step) {
  const key = `live.setup_step_${step || 'configure'}`;
  return hasKey(key) ? key : 'live.setup_step_configure';
}

export function setupErrorText(error) {
  if (!error) return '';
  const coded = typeof error === 'string' ? parseCoded(error) : error;
  if (coded?.code) {
    if (coded.code === 'live_component_unsupported') {
      const reason = coded.params?.reason || coded.params?.detail || '';
      if (reason === 'unsupported_os') return t('live.engine_unsupported_os');
      if (reason === 'unsupported_gpu') return t('live.engine_unsupported_gpu');
      return t('live.engine_unsupported');
    }
    const key = `msg.${coded.code}`;
    if (hasKey(key)) return msgText(coded);
    return t('live.setup_error');
  }
  return String(coded?.detail || error.detail || error.message || error || '');
}

function unsupportedReason(comp) {
  const reason = comp?.reason || '';
  if (reason === 'unsupported_os') return t('live.engine_unsupported_os');
  if (reason === 'unsupported_gpu') return t('live.engine_unsupported_gpu');
  return t('live.engine_unsupported');
}

/**
 * The setup view derived from `live_status` and the live task event state. Returns the effective
 * mode, the size line pieces, progress figures and one short error reason. Pure, so the checks
 * can render every state.
 */
export function setupView({ status, task: liveTask = null, tier = '', busy = false } = {}) {
  const s = status?.setup || null;
  const comp = status?.engine?.component || {};
  const setupTask = pickTask(s?.task, liveTask);
  const engineInstalled = !!comp.installed;
  const engineSupported = comp.supported !== false;
  const modelInstalled = !!status?.model?.installed;
  const talk = talkReady(status);

  const tiers = Array.isArray(status?.model_tiers) ? status.model_tiers : [];
  const tierChoice = tier ? tiers.find((x) => x.id === tier) : null;

  const engineNeeded = s?.engine ? !!s.engine.needed : (!engineInstalled && engineSupported);
  const engineBytes = s?.engine ? Number(s.engine.bytes) || 0 : (Number(comp.asset?.size ?? comp.download_bytes) || 0);

  const modelNeeded = s?.model ? !!s.model.needed : !modelInstalled;
  let modelBytes = s?.model ? Number(s.model.bytes) || 0 : Number(tiers.find((x) => x.default)?.bytes ?? tiers[0]?.bytes) || 0;
  let modelExact = s?.model ? s.model.exact !== false && !s.model.approx : true;
  if (s?.model?.needed && tierChoice) {
    const companionsBytes = Number(s.model.companions_bytes) || 0;
    const mainReused = !!s.model.main_present && s.model.main_tier === tierChoice.id;
    modelBytes = (mainReused ? 0 : Number(tierChoice.bytes) || 0) + companionsBytes;
    modelExact = !!tierChoice.exact && s.model.approx !== true;
  }

  const voiceSelected = status?.voices?.selected || status?.voices?.default || 'default';
  const voiceItem = (status?.voices?.items || []).find((x) => x.id === voiceSelected);
  const voiceNeeded = s?.voice ? !!s.voice.needed : (voiceSelected !== 'default' && !!voiceItem && !voiceItem.installed && !voiceItem.builtin);
  const voiceBytes = s?.voice ? Number(s.voice.bytes) || 0 : (voiceNeeded ? Number(voiceItem?.bytes) || 0 : 0);

  const piNeeded = s?.pi ? !!s.pi.needed : false;
  const piBytes = s?.pi ? Number(s.pi.bytes) || 0 : 0;
  const piSupported = s?.pi ? s.pi.supported !== false : true;

  const pieces = [];
  if (engineNeeded) pieces.push({ id: 'engine', label: t('live.setup_piece_engine'), text: bytesText(engineBytes), bytes: engineBytes });
  if (modelNeeded) pieces.push({ id: 'model', label: t('live.setup_piece_model'), text: `${modelExact ? '' : '~'}${bytesText(modelBytes)}`, bytes: modelBytes });
  if (piNeeded) pieces.push({ id: 'pi', label: t('live.setup_piece_pi'), text: bytesText(piBytes), bytes: piBytes });
  if (voiceNeeded) pieces.push({ id: 'voice', label: t('live.setup_piece_voice'), text: bytesText(voiceBytes), bytes: voiceBytes });

  const state = setupTask?.state || '';
  let mode = 'ready';
  let panel = false;
  let piFailed = null;
  if (!busy) {
    if (talk) {
      if (state === 'running') {
        mode = 'running';
        panel = true;
      } else if (piNeeded && (s?.pi?.error || setupTask?.pi_failed)) {
        mode = 'pi_error';
        piFailed = setupTask?.pi_error || s?.pi?.error || { code: 'live_setup_pi_failed', params: {} };
      } else if (piNeeded && piSupported) {
        mode = 'pi_error';
        piFailed = null;
      } else {
        mode = 'ready';
      }
    } else if (state === 'running') {
      mode = 'running';
      panel = true;
    } else if (state === 'failed' || (setupTask?.error && state !== 'cancelled')) {
      mode = 'failed';
      panel = true;
    } else if (state === 'cancelled') {
      mode = 'cancelled';
      panel = true;
    } else if (!engineInstalled && !engineSupported) {
      mode = 'unsupported';
      panel = true;
    } else if (s || engineNeeded || modelNeeded || voiceNeeded) {
      mode = 'setup';
      panel = true;
    } else {
      mode = 'unsupported';
      panel = true;
    }
  } else {
    mode = 'none';
  }

  const step = setupTask?.step || 'prepare';
  const stepIndex = Number(setupTask?.step_index) || 1;
  const stepTotal = Math.max(stepIndex, Number(setupTask?.step_total) || 1);
  const pct = Math.max(0, Math.min(1, Number(setupTask?.pct) || 0));
  const rate = Number(setupTask?.rate_bps) || 0;
  const error = setupTask?.error || null;
  const errorText = error ? setupErrorText(error) : '';
  const noSpace = !!(error && (error.code === 'live_setup_no_space' || parseCoded(error)?.code === 'live_setup_no_space'));

  return {
    mode,
    panel,
    talk,
    pieces,
    engineNeeded,
    modelNeeded,
    piNeeded,
    piSupported,
    voiceNeeded,
    task: setupTask,
    step,
    stepIndex,
    stepTotal,
    pct,
    rate,
    error,
    errorText,
    noSpace,
    unsupported: mode === 'unsupported' ? unsupportedReason(comp) : '',
    piFailed,
    piFailedText: piFailed ? setupErrorText(piFailed) : '',
    piError: !!(piFailed || s?.pi?.error),
    busy,
  };
}

function chipHtml() {
  return `<button type="button" class="live-setup-chip" data-action="live-open-settings">${esc(t('live.setup_change'))}</button>`;
}

function lineHtml(view) {
  if (!view.pieces.length) return '';
  return `<p class="live-setup-line">${view.pieces.map((p) => `<span class="live-setup-piece" data-piece="${esc(p.id)}">${esc(p.label)} ${esc(p.text)}</span>`).join('<span aria-hidden="true"> · </span>')}</p>`;
}

function progressHtml(view) {
  const task = view.task || {};
  const percent = Math.round(view.pct * 100);
  const speed = view.rate > 0 ? `${bytesText(view.rate)}/s` : '';
  const stepText = t('live.stage_step', { n: raw(String(view.stepIndex)), total: raw(String(view.stepTotal)) });
  const meta = [speed, stepText].filter(Boolean).join(' · ');
  return `<div class="live-setup-progress">
    <div class="live-setup-progress-meter" role="progressbar" aria-label="${ta(stepKey(view.step))}" aria-valuenow="${percent}" aria-valuemin="0" aria-valuemax="100">
      <p class="live-setup-headline"><span class="live-setup-step">${esc(t(stepKey(view.step)))}</span><span aria-hidden="true"> · </span><span class="live-setup-pct">${percent}%</span></p>
      <p class="live-setup-meta">${esc(meta)}</p>
    </div>
    <div class="live-setup-row">
      <button type="button" class="btn btn-outline sm" data-action="live-setup-cancel" data-id="${esc(task.task_id || '')}">${ico('close', true)}<span>${esc(t('common.cancel'))}</span></button>
      ${chipHtml()}
    </div>
  </div>`;
}

/** The center setup panel: empty when the page is ready to start. */
export function setupPanelHtml(view) {
  if (!view || !view.panel) return '';
  if (view.mode === 'setup') {
    return `<section class="live-setup-panel" data-mode="setup">
      <div class="live-setup-row">
        <button type="button" class="btn btn-slab live-setup-primary" data-action="live-setup-start">${ico('download', true)}<span>${esc(t('live.setup_start'))}</span></button>
        ${chipHtml()}
      </div>
      ${lineHtml(view)}
    </section>`;
  }
  if (view.mode === 'running') {
    return `<section class="live-setup-panel" data-mode="running">${progressHtml(view)}</section>`;
  }
  if (view.mode === 'failed') {
    const reason = view.errorText || t('live.setup_error');
    return `<section class="live-setup-panel" data-mode="failed">
      <p class="live-setup-error" role="alert">${ico('warning', true)}<span class="live-setup-error-text">${esc(reason)}</span></p>
      <div class="live-setup-row">
        <button type="button" class="btn btn-slab live-setup-primary" data-action="live-setup-start">${ico('refresh', true)}<span>${esc(t('live.retry'))}</span></button>
        ${view.noSpace ? `<button type="button" class="btn btn-outline sm" data-action="live-setup-choose-folder">${ico('folder', true)}<span>${esc(t('live.setup_choose_folder'))}</span></button>` : ''}
        ${chipHtml()}
      </div>
    </section>`;
  }
  if (view.mode === 'cancelled') {
    return `<section class="live-setup-panel" data-mode="cancelled">
      <p class="live-setup-headline live-setup-cancelled" role="status">${esc(t('live.setup_cancelled'))} · <span class="live-setup-pct">${Math.round(view.pct * 100)}%</span></p>
      <p class="live-setup-meta">${esc(t(stepKey(view.step)))}</p>
      <div class="live-setup-row">
        <button type="button" class="btn btn-slab live-setup-primary" data-action="live-setup-start">${ico('refresh', true)}<span>${esc(t('live.setup_resume'))}</span></button>
        ${chipHtml()}
      </div>
    </section>`;
  }
  if (view.mode === 'unsupported') {
    return `<section class="live-setup-panel" data-mode="unsupported">
      <p class="live-setup-error" role="status">${ico('warning', true)}<span class="live-setup-error-text">${esc(view.unsupported || t('live.engine_unsupported'))}</span></p>
      <div class="live-setup-row">${chipHtml()}</div>
    </section>`;
  }
  return '';
}

/** The small non-blocking Pi retry under the ready orb. */
export function setupPiNoteHtml(view) {
  if (!view || view.busy || view.mode === 'running') return '';
  if (view.mode !== 'pi_error') return '';
  if (!view.piSupported) return '';
  if (!view.piError && !view.piNeeded) return '';
  const text = view.piError ? (view.piFailedText || t('live.setup_pi_failed')) : t('live.setup_pi_missing');
  const label = view.piError ? t('live.setup_pi_retry') : t('live.setup_pi_install');
  return `<div class="live-setup-pi-row">
    <span class="t-meta">${esc(text)}</span>
    <button type="button" class="btn btn-outline sm" data-action="live-setup-pi-retry">${ico('refresh', true)}<span>${esc(label)}</span></button>
  </div>`;
}
