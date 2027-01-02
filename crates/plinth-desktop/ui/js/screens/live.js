// Plinth Live (MiniCPM-o 5.5 local pilot) screen, laid out as a voice call: one room, a voice orb that
// follows the microphone or the reply, live captions and a dock of round controls. Engine paths, start
// parameters, the transcript and tool results sit in side sheets. The call itself lives in ../live/call.js,
// so leaving this page keeps it going; the top-bar pill shows it elsewhere. Write tools need a click.
import { $, esc, ico, toast, openDlg, closeDlg, applyVars, confirmDialog, msgHtml } from '../util.js';
import { api, listen } from '../api.js';
import { t, ta, raw, msgText, parseCoded, fmtDateTime, hasKey } from '../i18n.js';
import { composing } from '../compose.js';
import { liveStats, formatFigure, captionText, visibleTools } from '../live/protocol.js';
import { createCaptionView } from '../live/captions.js';
import * as session from '../live/call.js';
import { syncAgentCards, runHtml, webTasksHtml, taskChipsHtml, elapsedText, paintAgentSettings, stateText, actionText as agentActionText, TERMINAL } from '../live/agentview.js';
import { taskDeckEntries, orderTaskDeck, retainDeckOrder, resolveTaskDeck, deckApprovalId } from '../live/taskdeck.js';
import { settingsBody, statusHtml, inUseHtml, setTier, getTier, contextWarnKey, advancedBody } from '../live/settings.js';
import { setupView, setupPanelHtml, setupPiNoteHtml } from '../live/setup.js';
import { orbModuleHtml, orbStateFor, applyOrbModule } from '../live/orb.js';
import { audioButtonHtml, audioPanelHtml, paintAudioPanel, setAudioLevel, fitAudioPanel } from '../live/audiopanel.js';
import { createMicProbe } from '../live/audio.js';
import { readAvatarChoice, paintAvatarPreviews } from '../live/avatar-choice.js';
import { personalizeBodyHtml } from '../live/personalize.js';
import { createAvatarController } from '../live/avatar-stage.js';
import { infoButton, toggleInfo, watchInfos } from '../live/info.js';
import { voiceSectionHtml, voiceReady } from '../live/voices.js';
import * as prompts from '../prompts.js';
import { S, refresh as refreshStore, invalidateInstancesScope, loadSettings } from '../store.js';

const { call } = session;
const el = () => $('[data-view=live]');
/** The orb calls it speech above this analyser level; quieter is room noise. */
const HEARING_RMS = 0.02;
/** Silence this long after listening starts, with nothing heard at all, points at the microphone. */
const SILENT_HINT_MS = 8000;
/** A swapped card's action buttons stay inert briefly so a click already on its way cannot hit them. */
const DECK_ARM_MS = 180;
/** A card the deck swaps in on its own (auto-show/advance) stays inert longer against stray clicks or words. */
const DECK_AUTO_ARM_MS = 600;
/** Debounce for re-checking the deck interaction guard while the pointer moves. */
const DECK_REFRESH_MS = 45;
let shownReportQueue = Promise.resolve();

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
    case 'web_search': return t('live.tool_name_web_search');
    case 'work_task': return t('live.tool_name_work_task');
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
  if (!old) return;
  el()?.querySelector?.('#live-stage')?.classList.add('is-paused');
  view = null;
  if (old.raf) globalThis.cancelAnimationFrame?.(old.raf);
  if (old.deckRefreshTimer) globalThis.clearTimeout?.(old.deckRefreshTimer);
  if (old.deckArmTimer) globalThis.clearTimeout?.(old.deckArmTimer);
  if (old.deckReportedShown !== null && old.deckReportedShown !== undefined) {
    old.deckReportedShown = null;
    const token = session.newShownToken();
    session.clearPendingAudio();
    queueShownReport(null, token);
  }
  if (old.audioTimer) { try { globalThis.clearInterval?.(old.audioTimer); } catch { /* detached */ } }
  stopAudioProbe(old);
  old.avatar?.destroy?.();
  old.caption?.destroy?.();
  old.mediaOff?.();
  old.off?.();
}

function prefersReducedMotion() {
  return !!globalThis.matchMedia?.('(prefers-reduced-motion: reduce)')?.matches;
}

/** Serialize shown-card reports so a clear and a following shown card cannot arrive out of order. */
function queueShownReport(id, token = null) {
  if (typeof api.liveConfirmShown !== 'function') return Promise.resolve();
  const next = id || null;
  shownReportQueue = shownReportQueue.catch(() => {}).then(() => api.liveConfirmShown(next, token)).catch(() => {});
  return shownReportQueue;
}

/** Any modal dialog covers the approval card; speech behind it must not answer the card. */
function modalCoversCard() {
  return !!globalThis.document?.querySelector?.('dialog[open]');
}

/** Report the approval card currently shown to the backend (null when no approval card is shown). */
function reportShownCard(id) {
  if (!view || typeof api.liveConfirmShown !== 'function') return;
  if (view.deckHidden || modalCoversCard()) { clearShownReport(); return; }
  const next = id || null;
  if (view.deckReportedShown === next) return;
  const mine = view;
  view.deckReportedShown = next;
  // A new shown-card epoch: buffered audio from before this switch is dropped and already-captured units keep the old token.
  const token = session.newShownToken();
  session.clearPendingAudio();
  shownReportQueue = shownReportQueue.catch(() => {}).then(() => api.liveConfirmShown(next, token)).then((res) => {
    if (res && typeof res === 'object' && 'shown' in res) {
      const actual = res.shown || null;
      if (view === mine && mine.deckReportedShown === next && actual !== next) mine.deckReportedShown = actual;
    }
  }).catch(() => {
    if (view === mine && mine.deckReportedShown === next) mine.deckReportedShown = undefined;
  });
}

function clearShownReport() {
  if (!view || view.deckReportedShown === null) return;
  view.deckReportedShown = null;
  const token = session.newShownToken();
  session.clearPendingAudio();
  queueShownReport(null, token);
}

/** A hidden or minimized main window counts as no card shown for the voice rule; restore re-reports the shown card. */
async function syncMainWindowHidden(mine) {
  if (!view || view !== mine) return;
  let hidden = !!globalThis.document?.hidden;
  if (!hidden) {
    const w = (() => { try { return globalThis.__TAURI__?.window?.getCurrentWindow?.() || null; } catch { return null; } })();
    if (w && typeof w.isMinimized === 'function' && typeof w.isVisible === 'function') {
      try { hidden = !!(await w.isMinimized()) || !(await w.isVisible()); } catch { /* older backend */ }
    }
  }
  if (!view || view !== mine) return;
  const was = !!view.deckHidden;
  view.deckHidden = hidden;
  if (hidden) {
    clearShownReport();
    if (view.raf) { globalThis.cancelAnimationFrame?.(view.raf); view.raf = 0; }
    syncPaused(el());
  } else if (was) {
    refresh(el());
  }
}

function scheduleDeckRefresh(delay = 0) {
  if (!view) return;
  if (view.deckRefreshTimer) globalThis.clearTimeout?.(view.deckRefreshTimer);
  const mine = view;
  view.deckRefreshTimer = globalThis.setTimeout?.(() => {
    if (view !== mine) return;
    view.deckRefreshTimer = 0;
    if (el()) refresh(el());
  }, Math.max(0, delay));
}

/** Interactions under which the deck must not swap, auto-advance or reorder. */
function deckInteractionBlocked(root) {
  if (!root || !view) return false;
  const active = document.activeElement;
  const typing = !!(active && root.contains(active) && (active.matches?.('input, textarea, select, [contenteditable="true"]') || active.isContentEditable));
  const card = view.deckSelected
    ? root.querySelector(`.live-overlay [data-deck-card="${CSS.escape(String(view.deckSelected))}"]:not([hidden])`)
    : null;
  const chips = root.querySelector('#live-task-chips:not([hidden])');
  const zones = [card, chips].filter(Boolean);
  const focused = !!(active && zones.some((zone) => zone.contains(active)));
  const hovering = zones.some((zone) => zone.matches?.(':hover'));
  const pointerDown = !!(view.deckPointerDown && view.deckPointerDownInDeck);
  return typing || focused || hovering || pointerDown;
}

/** Hold a newly swapped card's action row inert for a short arm delay. */
function applyDeckArm(root) {
  if (!root || !view) return;
  const armed = Date.now() >= (view.deckArmedUntil || 0);
  if (armed && view.deckArmTimer) {
    globalThis.clearTimeout?.(view.deckArmTimer);
    view.deckArmTimer = 0;
  }
  const key = view.deckSelected;
  const card = key ? root.querySelector(`.live-overlay [data-deck-card="${CSS.escape(String(key))}"]`) : null;
  if (card) {
    card.dataset.deckArmed = armed ? 'true' : 'false';
    for (const actions of card.querySelectorAll('.live-confirm-actions')) {
      if (armed) {
        actions.inert = false;
        actions.removeAttribute('inert');
      } else {
        actions.inert = true;
        actions.setAttribute('inert', '');
      }
    }
  }
  if (!armed && !view.deckArmTimer) {
    const mine = view;
    const delay = Math.max(0, (view.deckArmedUntil || 0) - Date.now());
    view.deckArmTimer = globalThis.setTimeout?.(() => {
      if (view !== mine) return;
      view.deckArmTimer = 0;
      applyDeckArm(el());
    }, delay);
  }
}

/** Leaving the page does not end the call: only End, or hiding the window, does. */
export function destroy() {
  leaveView();
  const root = el();
  root?.querySelector?.('#live-stage')?.classList.add('is-paused');
  root?.replaceChildren();
  paintPill();
}

/** Pauses every CSS orb animation while the window is hidden or another page is shown. */
function syncPaused(root = el()) {
  const stage = root?.querySelector?.('#live-stage');
  if (!stage) return false;
  const section = el();
  const onLive = !!view && !!section && !section.hidden
    && String(globalThis.location?.hash || '').startsWith('#/live');
  const paused = !!globalThis.document?.hidden || !!view?.deckHidden || !onLive;
  stage.classList.toggle('is-paused', paused);
  return paused;
}

/** A speaker with a stop square: "stop talking". Drawn here because the shared icon set has no such symbol. */
const ICON_SPEAK_STOP = '<svg class="icon" aria-hidden="true" focusable="false" viewBox="0 0 24 24"><path d="M3.5 9.8h3l4.2-3.6v11.6l-4.2-3.6h-3Z"/><rect x="14.5" y="9.5" width="5.5" height="5.5" rx="1.4"/></svg>';

function dockButton(id, attrs, icon, labelKey, cls = '') {
  return `<button type="button" class="live-dock-btn${cls ? ' ' + cls : ''}" id="${id}" ${attrs} aria-label="${ta(labelKey)}"><span class="live-dock-icon">${icon === 'speak-stop' ? ICON_SPEAK_STOP : ico(icon)}</span><span class="live-dock-label">${esc(t(labelKey))}</span></button>`;
}

function sheet(id, titleKey, body) {
  return `<dialog class="live-sheet" id="${id}" aria-labelledby="${id}-t">
    <header class="live-sheet-head">
      <h2 class="t-section" id="${id}-t">${esc(t(titleKey))}</h2>
      <button type="button" class="icon-btn" data-action="dlg-close" data-dlg="${id}" aria-label="${ta('common.close')}" title="${ta('common.close')}">${ico('close')}</button>
    </header>
    <div class="live-sheet-body">${body}</div>
  </dialog>`;
}

function settingsSheet(status) {
  return sheet('dlg-live-settings', 'live.settings_title', settingsBody(status, call.modelDl, call.componentDl, call.voiceDl));
}

function personalizeSheet() {
  return sheet('dlg-live-personalize', 'live.personalize_title', personalizeBodyHtml());
}

function logSheet() {
  return sheet('dlg-live-log', 'live.log_title', `
    <section class="live-sheet-section" id="live-convs-card" aria-labelledby="live-convs-t">
      <h3 class="t-item" id="live-convs-t">${esc(t('live.convs_title'))}</h3>
      <p class="t-meta">${esc(t('live.convs_note'))}</p>
      <div id="live-convs"></div>
    </section>
    <section class="live-sheet-section" id="live-transcript-card" hidden aria-labelledby="live-history-t">
      <h3 class="t-item" id="live-history-t">${esc(t('live.transcript'))}</h3>
      <div id="live-history"></div>
    </section>
    <section class="live-sheet-section" id="live-tools-card" hidden aria-labelledby="live-tools-t">
      <h3 class="t-item" id="live-tools-t">${esc(t('live.tools_title'))}</h3>
      <div id="live-tools"></div>
    </section>
    <section class="live-sheet-section" id="live-downloads-card" hidden aria-labelledby="live-downloads-t">
      <h3 class="t-item" id="live-downloads-t">${esc(t('live.download_task'))}</h3>
      <div id="live-downloads"></div>
    </section>`);
}

function drawShell(root, status) {
  if (view) view.typeStartedToken = null;
  root.innerHTML = `
    <div class="live-stage live-room" id="live-stage" data-active="false" data-orb="idle" data-video="none" data-avatar="${readAvatarChoice()}">
      <header class="live-top">
        <div class="live-title">
          <h1 class="live-name" id="h-live" tabindex="-1">${esc(t('common.live'))}</h1>
          <span class="live-live-badge" id="live-badge" hidden><span class="live-dot" aria-hidden="true"></span>${esc(t('live.live_badge'))}</span>
          <p class="live-model-line">${esc(t('live.model_line'))}</p>
        </div>
        <div class="live-top-actions">
          <button type="button" class="live-top-btn" data-action="live-open-log" aria-haspopup="dialog">${ico('chat', true)}<span>${esc(t('live.open_log'))}</span></button>
          <button type="button" class="live-top-btn" data-action="live-open-personalize" aria-haspopup="dialog">${ico('tuning', true)}<span>${esc(t('live.personalize'))}</span></button>
          <button type="button" class="live-top-btn" data-action="live-open-settings" aria-haspopup="dialog">${ico('settings', true)}<span>${esc(t('live.open_settings'))}</span></button>
        </div>
      </header>
      <div id="live-notice" class="live-notice" role="status" hidden></div>
      <div class="live-center">
        <div class="live-stage-main">
          <video class="live-preview" id="live-preview" muted playsinline hidden aria-hidden="true"></video>
          ${orbModuleHtml()}
          <div class="live-info-stack">
            <div id="live-setup" class="live-setup"></div>
            <p class="live-stage-status" id="live-stage-status" role="status">${esc(t('live.orb_idle'))}</p>
            <p class="live-stage-sub" id="live-stage-sub"></p>
            <div id="live-setup-pi" class="live-setup-pi"></div>
            <div class="live-resume" id="live-resume"></div>
          </div>
          <div class="live-caption" id="live-subtitle" role="region" aria-label="${ta('live.subtitles')}"></div>
          <ul class="live-tool-strip" id="live-tool-strip"></ul>
        </div>
      </div>
      <div class="live-overlay">
        <div id="live-error" role="alert"></div>
        <div id="live-downloads-mini"></div>
        <section id="live-deploy" class="live-deploy" aria-live="polite"></section>
        <section id="live-agent-run" class="live-agent-panel" aria-live="polite" aria-label="${ta('live.agent_section')}"></section>
        <section id="live-confirms" class="live-confirms" aria-live="polite"><div id="live-cards"></div><div id="live-agent-cards"></div></section>
      </div>
      <footer class="live-dock">
        <div class="live-task-chips" id="live-task-chips" role="group" aria-label="${ta('live.task_chip_group')}" hidden></div>
        <div class="live-type" id="live-type-row" hidden>
          <input class="live-type-input" id="live-type-input" type="text" maxlength="2000" autocomplete="off" spellcheck="false" placeholder="${ta('live.type_placeholder')}" aria-label="${ta('live.type_label')}">
          <button type="button" class="btn btn-outline sm live-type-send" id="live-type-send" data-action="live-type-send">${ico('send', true)}<span>${esc(t('live.type_send'))}</span></button>
        </div>
        <div class="live-stage-actions">
          ${dockButton('live-mic-btn', `data-action="live-mute" aria-pressed="false" aria-keyshortcuts="Control+D" title="${ta('live.mute_tip')}"`, 'mic', 'live.mute')}
          ${dockButton('live-cam-btn', 'data-action="live-video" data-mode="camera" aria-pressed="false"', 'video', 'live.camera')}
          ${dockButton('live-screen-btn', 'data-action="live-video" data-mode="screen" aria-pressed="false"', 'monitor', 'live.screen')}
          ${audioButtonHtml()}
          <button type="button" class="live-start" id="live-start-btn" data-action="live-start">${ico('mic', true)}<span>${esc(t('live.start'))}</span></button>
          ${dockButton('live-interrupt-btn', `data-action="live-interrupt" title="${ta('live.interrupt_tip')}"`, 'speak-stop', 'live.interrupt_short', 'live-interrupt-btn')}
          ${dockButton('live-stop-btn', 'data-action="live-stop"', 'close', 'live.end', 'live-stop-btn')}
        </div>
        ${audioPanelHtml()}
      </footer>
    </div>
    ${logSheet()}
    ${personalizeSheet()}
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
  const coded = state.error?.code && !call.lastError ? state.error : parseCoded(call.lastError || '');
  const line = coded ? msgHtml(coded) : esc(detail);
  return `<div class="err-block" role="alert">${ico('error')}<div class="grow"><p class="t-meta">${line}</p></div></div>`;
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

/** "1 2 3" with the current step marked and named: the stage the backend reports, not only the seconds waited. */
function stepsHtml(keys, current) {
  return `<ol class="live-steps" aria-label="${ta('live.stage_label')}">${keys.map((key, i) => `<li data-state="${i + 1 < current ? 'done' : i + 1 === current ? 'now' : 'todo'}"${i + 1 === current ? ' aria-current="step"' : ''}>${esc(t(key))}</li>`).join('')}</ol>`;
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
  const step = { stopping_pilot: 1, starting: 2, running: 3 }[d.state];
  const steps = step ? stepsHtml(['live.stage_pilot_exit', 'live.stage_load_model', 'live.stage_ready'], step) : '';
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
    const said = d.error_info?.code ? msgText(d.error_info) : '';
    body = `<p class="live-row-line" role="alert">${ico('warning', true)}<span>${esc(said || t('live.deploy_failed_plain'))}</span>${d.error ? infoButton([{ icon: 'terminal', text: String(d.error).slice(0, 400) }], 'live.model_dl_raw') : ''}</p><p class="t-meta">${esc(t('live.deploy_failed_next'))}</p>`;
    actions = `${deployButton('live-deploy-dismiss', 'common.close', 'btn-ghost')}${deployButton('live-call-back', 'live.call_back')}`;
  } else return '';
  return `<article class="card live-deploy-card" data-state="${esc(d.state)}">
    <p class="t-item">${esc(title)}</p>${steps}${body}
    ${actions ? `<div class="live-confirm-actions">${actions}</div>` : ''}
  </article>`;
}

function convTitle(conv) {
  const title = String(conv?.title || '').trim();
  // An empty title (or the Chinese placeholder older files carry) is a conversation nothing has named yet.
  return title && title !== '\u65b0\u7684\u5bf9\u8bdd' ? captionText(title) : t('live.conv_untitled');
}

function confirmLabel(status) {
  if (status === 'confirmed') return t('live.entry_confirm');
  if (status === 'declined') return t('live.entry_declined');
  if (status === 'expired') return t('live.entry_expired');
  return t('live.entry_pending');
}

/** The entry code -> the sentence's key. Entries written before codes existed (or with an unknown code) show their stored text. */
const ENTRY_KEYS = {
  confirm_download: 'live.entry_text.confirm_download',
  confirm_deploy: 'live.entry_text.confirm_deploy',
  confirm_stop: 'live.entry_text.confirm_stop',
  download_started: 'live.entry_text.download_started',
  download_done: 'live.entry_text.download_done',
  download_cancelled: 'live.entry_text.download_cancelled',
  download_failed: 'live.entry_text.download_failed',
  deploy_stopping: 'live.entry_text.deploy_stopping',
  deploy_starting: 'live.entry_text.deploy_starting',
  deploy_running: 'live.entry_text.deploy_running',
  deploy_failed: 'live.entry_text.deploy_failed',
  deploy_plan_failed: 'live.entry_text.deploy_plan_failed',
  model_not_found: 'live.entry_text.model_not_found',
  stop_running: 'live.entry_text.stop_running',
  stop_done: 'live.entry_text.stop_done',
  stop_failed: 'live.entry_text.stop_failed',
  agent_confirm_task: 'live.entry_text.agent_confirm_task',
  agent_confirm_permission: 'live.entry_text.agent_confirm_permission',
  agent_allowed_auto: 'live.entry_text.agent_allowed_auto',
  agent_sent: 'live.entry_text.agent_sent',
  agent_sent_full: 'live.entry_text.agent_sent_full',
  agent_done: 'live.entry_text.agent_done',
  agent_failed: 'live.entry_text.agent_failed',
  agent_stopped: 'live.entry_text.agent_stopped',
  confirm_web_search: 'live.entry_text.confirm_web_search',
  work_started: 'live.entry_text.work_started',
  work_done: 'live.entry_text.work_done',
  work_failed: 'live.entry_text.work_failed',
  work_stopped: 'live.entry_text.work_stopped',
};

function entryText(x) {
  const key = ENTRY_KEYS[x.code];
  if (!key || !hasKey(key)) return captionText(x.text || '');
  const p = { ...(x.params || {}) };
  if (p.error && typeof p.error === 'object') p.error = msgText(p.error);
  if (p.target) p.target = p.target === 'pilot' ? 'o5.5' : String(p.target);
  if (p.action) p.action = agentActionText(p.action);
  if (p.preset) p.preset = presetName(p.preset);
  return t(key, p);
}

let toolRawSeq = 0;

/** Parses a tool result whether it came as an event object or as the stored conversation text. */
function parseToolResult(value) {
  if (value == null) return { data: null, raw: '', structured: false };
  if (typeof value === 'string') {
    const text = value.trim();
    if (!text) return { data: null, raw: '', structured: false };
    try {
      const data = JSON.parse(text);
      return { data, raw: JSON.stringify(data, null, 2), structured: true };
    } catch {
      return { data: null, raw: text, structured: false };
    }
  }
  try {
    return { data: value, raw: JSON.stringify(value, null, 2), structured: true };
  } catch {
    return { data: null, raw: String(value), structured: false };
  }
}

function modelSize(m) {
  const fileSize = Array.isArray(m?.files) ? m.files.find((f) => Number(f?.size_gb) > 0)?.size_gb : null;
  const gb = Number(m?.size_gb ?? fileSize);
  if (Number.isFinite(gb) && gb > 0) return `${Math.round(gb * 10) / 10} GB`;
  const bytes = Number(m?.bytes);
  if (Number.isFinite(bytes) && bytes > 0) return sizeText(bytes);
  return '';
}

/** A compact list of models: name and size, capped so a search result never turns into a wall of text. */
function modelListHtml(items) {
  const list = (items || []).filter(Boolean);
  if (!list.length) return `<p class="t-meta">${esc(t('live.tool_list_empty'))}</p>`;
  const shown = list.slice(0, 5);
  const rows = shown.map((m) => {
    const name = String(m.say || m.name || m.repo || m.id || '').trim();
    const size = modelSize(m);
    return `<li><span class="live-tool-item-name">${esc(name)}</span>${size ? `<span class="t-meta live-tool-item-meta">${esc(size)}</span>` : ''}</li>`;
  }).join('');
  const more = list.length - shown.length;
  return `<ul class="live-tool-list">${rows}</ul>${more > 0 ? `<p class="t-meta">${esc(t('live.tool_more', { n: raw(String(more)) }))}</p>` : ''}`;
}

function genericToolSummary(data) {
  const parts = [];
  for (const key of ['say', 'model', 'name', 'status', 'reason', 'detail', 'error', 'message']) {
    const value = data[key];
    if (key === 'status' && typeof value === 'string' && value.trim()) {
      parts.push(toolStatusLabel(value) || value);
    } else if (typeof value === 'string' && value.trim()) {
      parts.push(value.trim());
    } else if (typeof value === 'number' && Number.isFinite(value)) {
      parts.push(String(value));
    } else if (key === 'error' && value && typeof value === 'object' && typeof value.message === 'string' && value.message.trim()) {
      parts.push(value.message.trim());
    }
    if (parts.length >= 2) break;
  }
  if (!parts.length) return `<p class="t-meta">${esc(t('live.tool_done'))}</p>`;
  const text = parts.join(' · ');
  return `<p class="live-tool-summary">${esc(text.length > 220 ? text.slice(0, 220) + '…' : text)}</p>`;
}

/** Search sources: a clickable title (opens in the system browser), the link and a short snippet. */
function sourceListHtml(data) {
  const list = Array.isArray(data?.sources) ? data.sources.filter((s) => s && typeof s === 'object') : [];
  if (!list.length) return `<p class="t-meta">${esc(t('live.tool_list_empty'))}</p>`;
  const rows = list.map((src, i) => {
    const title = String(src.title || src.url || '').trim();
    const url = String(src.url || '').trim();
    const snippet = String(src.snippet || '').trim();
    const safe = /^https?:\/\//i.test(url);
    const titleHtml = safe
      ? `<button type="button" class="live-source-link" data-action="live-open-url" data-url="${esc(url)}">${esc(title || url)}</button>`
      : `<span class="live-source-title">${esc(title)}</span>`;
    const shortSnippet = snippet.length > 240 ? snippet.slice(0, 240) + '…' : snippet;
    return `<li><span class="live-source-num">${i + 1}.</span><div class="live-source-body">${titleHtml}${shortSnippet ? `<p class="t-meta live-source-snippet">${esc(shortSnippet)}</p>` : ''}${safe ? `<span class="t-meta live-source-url">${esc(url)}</span>` : ''}</div></li>`;
  }).join('');
  return `<ol class="live-source-list">${rows}</ol>`;
}

/** Readable summary plus the raw JSON behind its own framed expand button, for every tool result. */
function toolResultHtml(name, value, key = '') {
  const parsed = parseToolResult(value);
  if (!parsed.raw && !parsed.structured) return '';
  const data = parsed.data;
  let summary;
  if (data && typeof data === 'object' && !Array.isArray(data)) {
    if (Array.isArray(data.sources)) summary = sourceListHtml(data);
    else if (Array.isArray(data.results)) summary = modelListHtml(data.results);
    else if (Array.isArray(data.models)) summary = modelListHtml(data.models);
    else if (Array.isArray(data.engines)) summary = modelListHtml(data.engines.map((e) => ({ name: e?.say || e?.name || e?.id || '' })));
    else if (typeof data.summary === 'string' && data.summary.trim()) summary = `<p class="live-tool-summary">${esc(data.summary.trim().slice(0, 240))}</p>`;
    else summary = genericToolSummary(data);
  } else if (Array.isArray(data)) {
    summary = modelListHtml(data);
  } else {
    summary = `<p class="live-tool-summary">${esc(String(data ?? parsed.raw).slice(0, 240))}</p>`;
  }
  const id = key
    ? `live-raw-${String(key).replace(/[^A-Za-z0-9_-]/g, '-')}`
    : `live-raw-${++toolRawSeq}`;
  const expanded = !!view?.rawOpen?.has(id);
  const rawButton = parsed.raw ? `<button type="button" class="btn btn-outline sm live-raw-btn" data-action="live-raw" aria-expanded="${expanded ? 'true' : 'false'}" aria-controls="${esc(id)}">${ico('chevron-down', true)}<span>${esc(t(expanded ? 'live.tool_raw_hide' : 'live.tool_raw'))}</span></button><pre id="${esc(id)}" class="live-raw-body mono"${expanded ? '' : ' hidden'}>${esc(parsed.raw)}</pre>` : '';
  return `<div class="live-tool-result" data-tool="${esc(name || '')}">${summary}${rawButton}</div>`;
}

function entryHtml(x) {
  let label = '';
  if (x.kind === 'tool') label = toolName(x.tool);
  else if (x.kind === 'confirm') label = confirmLabel(x.status);
  else if (x.kind === 'deploy') label = t('live.entry_deploy');
  else if (x.kind === 'user') label = t('live.you');
  const chip = label ? `<span class="chip sm">${esc(label)}</span> ` : '';
  if (x.kind === 'tool') {
    const parsed = parseToolResult(x.text);
    if (parsed.structured || /^\s*[[{]/.test(x.text || '')) {
      const key = `entry-${view?.openConv || ''}-${x.at_ms || 0}-${x.tool || ''}-${x.kind}`;
      return `<div class="live-history-row live-history-tool">${chip}${toolResultHtml(x.tool, x.text, key)}</div>`;
    }
  }
  return `<p class="live-history-row${x.kind === 'user' ? ' is-user' : ''}">${chip}${esc(entryText(x))}</p>`;
}

function logErrorHtml(err, action, id = '') {
  const said = err?.code ? msgText(err) : String(err?.message || err || '');
  const key = action === 'live-log-retry' ? 'live.convs_error' : 'live.conv_error';
  return `<div class="live-log-error"><p class="live-row-line" role="alert">${ico('warning', true)}<span>${esc(said || t(key))}</span></p><div class="live-row-actions"><button type="button" class="btn btn-outline sm" data-action="${action}"${id ? ` data-id="${esc(id)}"` : ''}>${ico('refresh', true)}<span>${esc(t('live.retry'))}</span></button></div></div>`;
}

function convEntryBody(id, open) {
  if (!open) return '';
  if (view.convEntriesError) return `<div class="live-conv-entries">${logErrorHtml(view.convEntriesError, 'live-conv-retry', id)}</div>`;
  if (!view.convEntries) return `<p class="t-meta live-log-state" role="status">${esc(t('live.loading'))}</p>`;
  const html = view.convEntries.length ? view.convEntries.slice(-30).map(entryHtml).join('') : `<p class="t-meta">${esc(t('live.no_transcript'))}</p>`;
  return `<div class="live-conv-entries">${html}</div>`;
}

function convsHtml() {
  const busy = session.isActive() || call.starting;
  const state = view.historyState || 'ready';
  if (state === 'loading') return `<p class="t-meta live-log-state" role="status">${esc(t('live.convs_loading'))}</p>`;
  if (state === 'error') return logErrorHtml(view.historyError, 'live-log-retry');
  if (!view.history?.length) return `<p class="t-meta live-log-state">${esc(t('live.convs_empty'))}</p>`;
  return (view.history || []).map((conv) => {
    const id = String(conv.id);
    const open = view.openConv === id;
    const n = Number(conv.count) || 0;
    const count = t(n === 1 ? 'live.conv_count_one' : 'live.conv_count', { n });
    return `<article class="live-conv" data-conv="${esc(id)}">
      <p class="live-conv-title">${esc(convTitle(conv))}</p>
      <p class="t-meta">${esc(fmtDateTime(conv.updated_ms))} · ${esc(count)}</p>
      <div class="chips">
        <button type="button" class="btn btn-outline sm" data-action="live-continue" data-id="${esc(id)}"${busy ? ' disabled' : ''}>${esc(t('live.conv_continue'))}</button>
        <button type="button" class="btn btn-ghost sm" data-action="live-view-conv" data-id="${esc(id)}" aria-expanded="${open ? 'true' : 'false'}">${esc(t(open ? 'live.conv_hide' : 'live.conv_show'))}</button>
        <button type="button" class="btn btn-ghost sm" data-action="live-delete-conv" data-id="${esc(id)}"${busy ? ' disabled' : ''}>${esc(t('chats.delete'))}</button>
      </div>
      ${convEntryBody(id, open)}
    </article>`;
  }).join('');
}

/** Under the orb when idle: pick up the latest saved conversation without opening the sheet. */
function resumeHtml() {
  if (call.detached && !session.isActive() && !call.starting) {
    return `<button type="button" class="live-top-btn live-resume-btn" data-action="live-attach">${ico('mic', true)}<span>${esc(t('live.attach'))}</span></button>`;
  }
  const last = view.history?.[0];
  if (!last || !ready(call.statusInfo) || session.isActive() || call.starting || call.deploy || call.vramConflict) return '';
  return `<button type="button" class="live-top-btn live-resume-btn" data-action="live-continue" data-id="${esc(String(last.id))}">${ico('reset', true)}<span>${esc(t('live.resume_last', { title: convTitle(last) }))}</span></button>`;
}

async function loadHistory(focusRetry = false) {
  const mine = view;
  if (!mine) return;
  mine.historyState = 'loading';
  mine.historyError = null;
  refresh(el());
  let list = null;
  let failure = null;
  // Without the history command the section explains that there is nothing saved yet.
  try { list = await api.liveHistoryList(); } catch (e) { failure = e; }
  if (view !== mine) return;
  if (failure) {
    mine.historyState = 'error';
    mine.history = null;
    mine.historyError = failure?.coded || { message: String(failure?.message || failure) };
  } else {
    mine.historyState = 'ready';
    mine.history = Array.isArray(list) ? list : [];
  }
  refresh(el());
  if (focusRetry) {
    const root = el();
    (root?.querySelector('#dlg-live-log [data-action="live-log-retry"]') || root?.querySelector('#dlg-live-log [data-action="dlg-close"]'))?.focus();
  }
}

async function loadConvEntries(id, after = null) {
  const mine = view;
  if (!mine) return;
  mine.convEntries = null;
  mine.convEntriesError = null;
  refresh(el());
  let entries = [];
  let failure = null;
  try { entries = (await api.liveHistoryGet(id))?.entries || []; } catch (e) { failure = e; }
  if (view !== mine || mine.openConv !== id) return;
  if (failure) {
    mine.convEntriesError = failure?.coded || { message: String(failure?.message || failure) };
    mine.convEntries = [];
  } else {
    mine.convEntries = entries;
  }
  refresh(el());
  after?.();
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
  let info = [];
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
      info.push({ icon: 'stop', text: t('live.confirm_offline_pilot_note') });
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
    if (card.pilot_stops) info.push({ icon: 'engine-llama', text: t('live.confirm_deploy_pilot') });
    // the resident model that this deploy replaces is named on the card, never hidden
    if (card.running_model) rows += `<div class="live-confirm-parts"><span>${esc(t('live.confirm_deploy_stops_current', { name: card.running_model.name || card.running_model.file || '' }))}</span></div>`;
    okLabel = t('live.confirm_deploy_ok');
  } else if (kind === 'stop_engine') {
    const targetName = card.target === 'pilot' ? 'o5.5' : (model.name || model.file || card.target || '');
    title = t('live.confirm_stop_title', { name: targetName });
    body = card.target === 'pilot' ? t('live.confirm_stop_pilot_body') : t('live.confirm_stop_body', { target: targetName });
    okLabel = t('live.confirm_stop_ok');
  } else if (kind === 'web_search') {
    title = t('live.confirm_search_title');
    body = card.host
      ? t('live.confirm_search_body', { host: card.host, query: card.query || '' })
      : t('live.confirm_search_body_local', { query: card.query || '' });
    okLabel = t('live.confirm_search_ok');
  }
  const typing = !!call.typing;
  const hintKey = typing ? 'live.confirm_type_or_click' : 'live.confirm_speak_or_click';
  return `<article class="card live-confirm-card" data-confirm-id="${esc(id)}" data-deck-card="confirm:${esc(id)}" tabindex="-1">
    <header>
      <span class="badge sand plain">${esc(t('live.confirm_needed'))}</span>
      <h2 class="t-card-title">${esc(title)}</h2>${info.length ? infoButton(info, 'live.info', id) : ''}
    </header>
    <p class="t-item">${esc(body)}</p>
    <div class="live-confirm-meta">${rows}</div>
    <p class="t-meta live-hint">${ico(typing ? 'send' : 'mic', true)}<span>${esc(t(hintKey))}</span></p>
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
    awaiting_confirmation: t('live.tool_awaiting_confirm'),
    confirmed: t('live.tool_confirmed'),
    not_running: t('live.tool_not_running'),
    stopping: t('live.tool_stopping'),
    already_running: t('live.tool_already_running'),
    already_downloaded: t('live.tool_already_downloaded'),
  }[status] || status || '';
}

function toolCardHtml(tool) {
  const result = tool.result == null ? '' : toolResultHtml(tool.name, tool.result, `card-${tool.id}`);
  return `<article class="live-tool-card" data-tool-id="${esc(tool.id)}" data-status="${esc(tool.status)}">
    <header><span class="t-item">${esc(toolName(tool.name))}</span><span class="chip sm">${esc(toolStatusLabel(tool.status))}</span></header>
    ${result ? `<p class="t-meta">${esc(t('live.tool_result'))}</p>${result}` : ''}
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

/** What the caption shows: the streaming reply, the local user partial, or the last saved line. */
function captionSpec(state) {
  const current = captionText(state.currentText.trim());
  if (current) return { text: current, className: 'live-subtitle-text', caret: true };
  const user = captionText(String(state.userPartial || '').trim());
  if (user) return { text: user, className: 'live-subtitle-text is-user', caret: true };
  const last = state.transcript.at(-1);
  if (last && last.text && !last.confirmExpired) {
    return {
      text: captionText(last.text),
      className: `live-subtitle-text is-past${last.kind === 'user' ? ' is-user' : ''}`,
      caret: false,
    };
  }
  return null;
}

/** The one-click setup panel and the small Pi retry note; empty once everything needed is ready. */
function refreshSetup(root) {
  if (!root || !view) return;
  const sv = setupView({
    status: call.statusInfo || {},
    task: call.setup,
    tier: getTier(),
    busy: session.isActive() || !!call.starting || session.isDeploying() || !!call.deploy || !!call.vramConflict,
  });
  const setupNode = $('#live-setup', root);
  if (setupNode && setHtml(setupNode, setupPanelHtml(sv))) applyVars(setupNode);
  const piNode = $('#live-setup-pi', root);
  if (piNode) setHtml(piNode, setupPiNoteHtml(sv));
  applyOrbModule($('#live-orb-module', root), orbStateFor({
    ready: ready(call.statusInfo),
    active: session.isActive(),
    starting: !!call.starting || !!call.detached,
    deploying: session.isDeploying(),
    setupMode: sv.mode,
    setupPct: sv.pct,
  }));
  const stage = $('#live-stage', root);
  if (stage) {
    stage.dataset.setup = sv.panel ? 'true' : 'false';
    stage.dataset.setupMode = sv.panel ? sv.mode : '';
  }
  view.setup = sv;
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
      else if (n.kind === 'renewed') setHtml(noticeEl, `${ico('refresh', true)}<p class="t-item grow">${esc(t('live.context_renewed'))}</p>${n.summary ? infoButton([{ icon: 'chat', text: String(n.summary).slice(0, 400) }], 'live.context_summary_label') : ''}`);
      else setHtml(noticeEl, `${ico('error', true)}<span>${esc(t('live.context_renew_failed'))}</span>`);
    }
  }
  const voiceBusy = session.isActive() || call.starting || call.detached || session.isDeploying();
  setHtml($('#live-voice-box', root), voiceSectionHtml(call.statusInfo || {}, call.voiceDl, voiceBusy));
  setHtml($('#live-status', root), statusHtml(call.statusInfo || {}, call.modelDl, call.componentDl));
  setHtml($('#live-in-use', root), inUseHtml(call.statusInfo || {}, call.state.session));
  setHtml($('#live-resume', root), resumeHtml());
  setHtml($('#live-deploy', root), deployHtml());
  const convs = $('#live-convs-card', root);
  if (convs) {
    convs.hidden = false;
    setHtml($('#live-convs', root), convsHtml());
  }
  const strip = $('#live-tool-strip', root);
  setHtml(strip, visibleTools(state).slice(-3).map((tool) => `<li class="live-tool-chip" data-status="${esc(tool.status)}"><span>${esc(toolName(tool.name))}</span><span class="live-tool-chip-state">${esc(toolStatusLabel(tool.status))}</span></li>`).join(''));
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
  const agentCardsBox = $('#live-agent-cards', root);
  const run = session.visibleRun();
  const activeLine = document.activeElement?.matches?.('[data-task-line-input]')
    ? { id: document.activeElement.dataset.taskLineInput, value: document.activeElement.value, start: document.activeElement.selectionStart, end: document.activeElement.selectionEnd }
    : null;
  const focusedChip = document.activeElement?.matches?.('.live-task-chip') ? document.activeElement.dataset.taskKey : null;
  const now = Date.now();
  const rawEntries = taskDeckEntries({
    confirms: state.confirms,
    agentCards: call.agentCards,
    run,
    webTasks: call.webTasks,
    approvalSeen: call.approvalSeen,
    now,
  });
  const prevSelected = view.deckSelected;
  const focusKey = call.focusCard || null;
  const prevShownCard = prevSelected
    ? root.querySelector(`.live-overlay [data-deck-card="${CSS.escape(String(prevSelected))}"]:not([hidden])`)
    : null;
  const blocked = deckInteractionBlocked(root);
  let ordered = orderTaskDeck(rawEntries, { resultSeen: call.resultSeen });
  const focusEntry = focusKey ? ordered.find((entry) => entry.key === focusKey) : null;
  if (focusEntry) call.focusCard = null;
  const prevClasses = view.deckPrevClasses || new Map();
  const attention = new Set(view.deckAttentionKeys || []);
  const nextClasses = new Map();
  for (const entry of ordered) {
    nextClasses.set(entry.key, entry.cls);
    const old = prevClasses.get(entry.key);
    if ((entry.cls === 1 || entry.cls === 2) && (old === undefined || (old !== 1 && old !== 2))) attention.add(entry.key);
  }
  for (const key of [...attention]) {
    const cls = nextClasses.get(key);
    if (cls !== 1 && cls !== 2) attention.delete(key);
  }
  const resolved = resolveTaskDeck({
    entries: ordered,
    selected: focusEntry ? focusEntry.key : prevSelected,
    attentionKeys: [...attention],
    pendingAdvance: !!view.deckPendingAdvance,
    blocked,
  });
  const selectedKey = resolved.selected;
  let selectedEntry = selectedKey ? ordered.find((entry) => entry.key === selectedKey) : null;
  // A finished card the user can now see is no longer an unseen result (class 3) on the next order pass.
  if (selectedEntry && selectedEntry.cls === 3) {
    call.resultSeen.add(selectedEntry.key);
    ordered = orderTaskDeck(rawEntries, { resultSeen: call.resultSeen });
    selectedEntry = ordered.find((entry) => entry.key === selectedKey) || null;
    nextClasses.set(selectedKey, 5);
  }
  view.deckPrevClasses = nextClasses;
  view.deckAttentionKeys = resolved.attentionKeys;
  view.deckPendingAdvance = resolved.pendingAdvance;
  view.deckSelected = selectedKey;
  const displayOrder = blocked ? retainDeckOrder(ordered, view.deckOrder) : ordered;
  const sortedKeys = ordered.map((entry) => entry.key).join('\u0000');
  const displayKeys = displayOrder.map((entry) => entry.key).join('\u0000');
  if (blocked) {
    if (!Array.isArray(view.deckOrder) || !view.deckOrder.length) view.deckOrder = displayOrder.map((entry) => entry.key);
    view.deckPending = !!(resolved.pendingAdvance || resolved.attentionKeys.length || sortedKeys !== displayKeys);
  } else {
    view.deckOrder = displayOrder.map((entry) => entry.key);
    view.deckPending = false;
  }
  if (selectedKey && selectedKey !== prevSelected) {
    view.deckArmedUntil = now + (focusEntry ? DECK_ARM_MS : DECK_AUTO_ARM_MS);
    if (view.deckArmTimer) { globalThis.clearTimeout?.(view.deckArmTimer); view.deckArmTimer = 0; }
  }
  view.deckShownKey = selectedKey || null;

  const oldConfirmIds = new Set([...(confirms?.children || [])].map((node) => node.dataset.confirmId));
  const freshConfirmKeys = state.confirms.filter((card) => !oldConfirmIds.has(String(card.id))).map((card) => `confirm:${card.id}`);
  const oldAgentIds = new Set([...(agentCardsBox?.children || [])].map((node) => node.dataset.confirmId));
  const freshAgentKeys = call.agentCards.filter((card) => !oldAgentIds.has(String(card.id))).map((card) => `confirm:${card.id}`);
  const freshPending = freshConfirmKeys.length > 0 || freshAgentKeys.length > 0;

  if (confirms) setHtml(confirms, state.confirms.map(confirmCardHtml).join(''));
  if (agentCardsBox) syncAgentCards(agentCardsBox, call.agentCards, call.agentDrafts);
  const draftOf = (id) => call.taskLineDrafts.get(id) || '';
  const panelBox = $('#live-agent-run', root);
  const panelScroll = [];
  let panelFocus = null;
  if (panelBox) {
    for (const node of panelBox.querySelectorAll('[data-deck-card]')) {
      const reply = node.querySelector('.live-agent-reply');
      panelScroll.push({ key: node.dataset.deckCard, top: node.scrollTop, replyTop: reply?.scrollTop || 0 });
    }
    const activeNow = document.activeElement;
    if (activeNow && panelBox.contains(activeNow)
      && !activeNow.matches?.('input, textarea, select, [contenteditable="true"]') && !activeNow.isContentEditable) {
      const cardEl = activeNow.closest?.('[data-deck-card]');
      if (cardEl?.dataset.deckCard) {
        let selector = '';
        if (activeNow.dataset?.action) selector = `[data-action="${CSS.escape(activeNow.dataset.action)}"]${activeNow.dataset?.id ? `[data-id="${CSS.escape(activeNow.dataset.id)}"]` : ''}`;
        else if (activeNow.matches?.('.live-agent-reply')) selector = '.live-agent-reply';
        if (selector) panelFocus = { key: cardEl.dataset.deckCard, selector };
      }
    }
  }
  if (panelBox) setHtml(panelBox, runHtml(run, draftOf(run?.run_id)) + webTasksHtml(call.webTasks, call.taskLineDrafts));
  for (const card of root.querySelectorAll('.live-overlay [data-deck-card]')) {
    card.hidden = card.dataset.deckCard !== view.deckSelected;
  }
  for (const saved of panelScroll) {
    const node = panelBox?.querySelector(`[data-deck-card="${CSS.escape(String(saved.key))}"]`);
    if (!node) continue;
    if (node.scrollTop !== saved.top) node.scrollTop = saved.top;
    const reply = node.querySelector('.live-agent-reply');
    if (reply && reply.scrollTop !== saved.replyTop) reply.scrollTop = saved.replyTop;
  }
  const chips = $('#live-task-chips', root);
  if (chips) {
    const chipScroll = chips.scrollLeft;
    const chipHtml = taskChipsHtml(displayOrder, view.deckSelected);
    if (setHtml(chips, chipHtml)) chips.scrollLeft = chipScroll;
    const showChips = displayOrder.length > 1 || (displayOrder.length === 1 && view.deckSelected !== displayOrder[0].key);
    chips.hidden = !showChips;
  }
  applyDeckArm(root);
  paintTaskElapsed(root, run);
  reportShownCard(deckApprovalId(selectedEntry));

  if (freshPending) {
    // A new card must be seen and clicked: nothing may stay on top of it.
    for (const id of ['#dlg-live-log', '#dlg-live-settings', '#dlg-live-personalize']) {
      const dlg = $(id, root);
      if (dlg?.open) closeDlg(dlg);
    }
    const freshKey = [...freshConfirmKeys, ...freshAgentKeys].includes(view.deckSelected) ? view.deckSelected : null;
    if (freshKey) {
      const node = root.querySelector(`.live-overlay [data-deck-card="${CSS.escape(String(freshKey))}"]`);
      const nowActive = document.activeElement;
      const typing = !!nowActive && (nowActive.matches?.('input, textarea, select, [contenteditable="true"]') || nowActive.isContentEditable);
      if (node && !node.hidden && !blocked && !typing) node.focus({ preventScroll: true });
    }
  }
  if (activeLine) {
    const input = root.querySelector(`[data-task-line-input="${CSS.escape(String(activeLine.id))}"]`);
    if (input) {
      input.value = activeLine.value;
      input.focus({ preventScroll: true });
      try { input.setSelectionRange(activeLine.start, activeLine.end); } catch { /* not a text selection */ }
    }
  }
  if (focusedChip) {
    root.querySelector(`.live-task-chip[data-task-key="${CSS.escape(String(focusedChip))}"]`)?.focus({ preventScroll: true });
  }
  if (panelFocus) {
    const node = panelBox?.querySelector(`[data-deck-card="${CSS.escape(String(panelFocus.key))}"]`);
    const target = node?.querySelector(panelFocus.selector);
    if (target && !node.hidden && !target.hidden) target.focus({ preventScroll: true });
  }
  // The old shown card was removed/hidden while an interaction blocked the swap: re-check once the DOM changed,
  // and still let the interaction listeners re-check on focus/pointer end if a persistent guard remains.
  if (blocked && view.deckPending && prevSelected && prevSelected !== view.deckSelected && prevShownCard) {
    scheduleDeckRefresh(0);
  }
  if (run && TERMINAL.includes(run.state)) call.agentSeen = run.run_id;
  paintAgentSettings(root, call.agents, call.agentConnect);
  // After the card overlays changed: a confirm card hides the caption, and removing it must let
  // the caption measure and place its latest lines in the same refresh.
  const caption = $('#live-subtitle', root);
  if (caption) view.caption?.update(caption, captionSpec(state), { reducedMotion: prefersReducedMotion() });
  const tools = $('#live-tools', root);
  const toolsCard = $('#live-tools-card', root);
  if (toolsCard) toolsCard.hidden = !state.tools.length;
  setHtml(tools, state.tools.slice(-12).map(toolCardHtml).join(''));
  const history = $('#live-history', root);
  if (history) {
    const rows = state.transcript.filter((x) => x.text);
    const card = $('#live-transcript-card', root);
    if (card) card.hidden = !rows.length;
    setHtml(history, rows.slice(-12).map((x) => `<p class="live-history-row${x.user ? ' is-user' : ''}${x.interrupted ? ' interrupted' : ''}">${x.user ? `<span class="chip sm">${esc(t('live.you'))}</span> ` : ''}${esc(captionText(x.text))}${x.interrupted ? ` <span class="t-meta">${esc(t('live.interrupted'))}</span>` : ''}</p>`).join(''));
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

/** Paint every elapsed label, including the chip row, from the same clock. */
function paintTaskElapsed(root, run = session.visibleRun()) {
  if (!root) return;
  const node = root.querySelector('[data-agent-elapsed]');
  if (node) node.textContent = elapsedText(run);
  for (const task of call.webTasks) {
    const tNode = root.querySelector(`[data-task-id="${CSS.escape(String(task.id))}"] [data-web-elapsed]`);
    if (tNode) tNode.textContent = elapsedText(task);
  }
  for (const chip of root.querySelectorAll('[data-chip-elapsed]')) {
    const key = chip.dataset.chipElapsed;
    if (key === `run:${run?.run_id}`) chip.textContent = elapsedText(run);
    else {
      const task = call.webTasks.find((item) => `web:${item.id}` === key);
      if (task) chip.textContent = elapsedText(task);
    }
  }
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
  return !!status?.engine?.component?.installed && !!status?.model?.installed && voiceReady(status);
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
  if (mode === 'listening' && call.typing) return t('live.status_typing');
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
    if (ready(call.statusInfo)) return '';
    const engine = !!call.statusInfo?.engine?.component?.installed;
    const model = !!call.statusInfo?.model?.installed;
    if (engine && model && !voiceReady(call.statusInfo)) return t('live.idle_no_voice');
    return t(!engine && !model ? 'live.idle_not_ready' : engine ? 'live.idle_no_model' : 'live.idle_no_engine');
  }
  if (mode === 'connecting') {
    if (state.status === 'stopping') return '';
    const n = { connecting: 1, starting_engine: 2, initializing: 3 }[state.stage] || 1;
    const name = t(['live.stage_connect', 'live.stage_start_engine', 'live.stage_load_model'][n - 1]);
    return [t('live.stage_step', { n, total: 3, name }), waited(view.connectingSince, now)].filter(Boolean).join(' \u00b7 ');
  }
  if (mode === 'muted') return t('live.hint_muted');
  if (mode === 'listening' && call.typing) return t(call.micOffKey || 'live.hint_type');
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
    const setupMode = view?.setup?.mode;
    const label = mode === 'speaking' ? t('live.interrupt') : mode === 'idle' || mode === 'error'
      ? t(call.deploy && !session.isDeploying() ? 'live.call_back'
        : ready(call.statusInfo) ? 'live.start'
          : (setupMode === 'setup' || setupMode === 'failed' || setupMode === 'cancelled') ? 'live.setup_start' : 'live.open_setup')
      : orbStatusText(mode);
    if (orb.getAttribute('aria-label') !== label) orb.setAttribute('aria-label', label);
  }
  setText($('#live-stage-status', root), orbStatusText(mode));
  setText($('#live-stage-sub', root), orbSubText(mode, now));
  setText($('#live-playback-state', root), speaking ? t('live.playing') : t('live.audio_idle'));
  const interrupt = $('#live-interrupt-btn', root);
  if (interrupt) interrupt.classList.toggle('is-answering', mode === 'speaking');
  const avatar = view.avatar;
  if (avatar && readAvatarChoice() === 'chan') {
    const setup = view.setup || {};
    const downloads = call.state.downloadProgress || {};
    const downloading = setup.mode === 'running' || setup.mode === 'cancelled'
      || call.setup?.state === 'running'
      || call.modelDl?.state === 'running' || call.componentDl?.state === 'running' || call.voiceDl?.state === 'running'
      || Object.values(downloads).some((p) => p?.status === 'running');
    avatar.paint(root, {
      now,
      orbMode: mode,
      setupMode: setup.mode || '',
      setupState: call.setup?.state || '',
      paused: setup.mode === 'cancelled',
      downloading,
      toolName: runningTool()?.name || '',
      level: view.lvl,
      callOpen: session.isActive() || !!call.starting || !!call.state.session,
      error: call.state.status === 'error' || !!call.state.error,
      tools: call.state.tools,
      agentRun: session.visibleRun(),
      tasksActive: session.hasRunningTasks(),
      reducedMotion: prefersReducedMotion(),
    });
  }
}

function loopNeeded() {
  if (!view || globalThis.document?.hidden || typeof globalThis.requestAnimationFrame !== 'function') return false;
  // A call needs its status/level updates; idle is a still sprite with only the platform, so no loop runs.
  return session.isActive() || session.isDeploying();
}

function ensureLoop() {
  if (!view || view.raf || !loopNeeded()) return;
  const mine = view;
  const tick = () => {
    if (view !== mine) return;
    mine.raf = 0;
    paintOrb(el());
    if (loopNeeded()) mine.raf = requestAnimationFrame(tick);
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

function paintPetSwitch(root) {
  if (!root || !view) return;
  const input = $('#live-pet-switch', root);
  if (!input) return;
  input.checked = !!view.pet?.visible;
}

async function setPetVisible(next, root) {
  if (!view) return;
  const input = $('#live-pet-switch', root);
  view.pet = { ...(view.pet || {}), visible: !!next };
  paintPetSwitch(root);
  if (input) input.disabled = true;
  try {
    const st = await api.petSetVisible(!!next);
    if (!view) return;
    view.pet = st || { ...(view.pet || {}), visible: !!next };
  } catch (e) {
    if (view) view.pet = { ...(view.pet || {}), visible: !next };
    toast(e?.message || String(e), 'error');
  } finally {
    if (view) {
      paintPetSwitch(root);
      const box = $('#live-pet-switch', root);
      if (box) box.disabled = false;
    }
  }
}

async function syncPet(root, mine) {
  if (!view || generation !== mine) return;
  paintPetSwitch(root);
  try {
    const st = await api.petStatus();
    if (!view || generation !== mine || !st) return;
    view.pet = st;
    paintPetSwitch(root);
  } catch { /* pet commands absent (page proof) */ }
}

function refreshControls(root) {
  if (!root || !view) return;
  paintPetSwitch(root);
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
    const isReady = ready(call.statusInfo);
    startBtn.hidden = !!(call.deploy || call.vramConflict) || !isReady;
    startBtn.dataset.action = 'live-start';
    setHtml(startBtn, `${ico('mic', true)}<span>${esc(t('live.start'))}</span>`);
  }
  const stopBtn = $('#live-stop-btn', root);
  if (stopBtn) stopBtn.disabled = !canStop || state.status === 'stopping';
  const interruptBtn = $('#live-interrupt-btn', root);
  if (interruptBtn) interruptBtn.disabled = state.status !== 'listening' || !!call.muted;
  const micBtn = $('#live-mic-btn', root);
  if (micBtn) {
    micBtn.hidden = !!call.typing;
    micBtn.setAttribute('aria-pressed', call.muted ? 'true' : 'false');
    setHtml($('.live-dock-icon', micBtn), ico(call.muted ? 'mic-off' : 'mic'));
    setText($('.live-dock-label', micBtn), t(call.muted ? 'live.unmute' : 'live.mute'));
    micBtn.title = t(call.muted ? 'live.unmute_tip' : 'live.mute_tip');
  }
  const typeRow = $('#live-type-row', root);
  if (typeRow) typeRow.hidden = state.status !== 'listening';
  const chosen = session.videoMode();
  for (const id of ['#live-cam-btn', '#live-screen-btn']) {
    const btn = $(id, root);
    if (btn) btn.setAttribute('aria-pressed', chosen === btn.dataset.mode ? 'true' : 'false');
  }
  refreshPreview(root);
}

/** A keyboard user keeps a place: when the focused control goes away, focus moves to the call's main one. */
function focusMain(root) {
  const setupTarget = root?.querySelector('#live-setup [data-action], #live-setup-pi [data-action]');
  const target = session.isActive()
    ? (call.typing ? $('#live-type-input', root) : $('#live-mic-btn', root))
    : (setupTarget || ($('#live-start-btn', root)?.getClientRects().length ? $('#live-start-btn', root) : $('#live-orb', root)));
  target?.focus();
}

function refresh(root) {
  const focused = root?.contains(document.activeElement) ? document.activeElement : null;
  refreshControls(root);
  refreshSetup(root);
  refreshDynamic(root);
  paintAudioPanel(root, call);
  if (view?.audioOpen) {
    const inCall = audioInCall();
    if (inCall !== view.audioLive) {
      view.audioLive = inCall;
      if (inCall) stopAudioProbe(view);
      else { view.audioProbeFailedSig = ''; void ensureAudioProbe(); }
    }
    if (!inCall) void ensureAudioProbe();
    tickAudioLevel();
  }
  paintOrb(root);
  syncPaused(root);
  ensureLoop();
  const lost = focused && (!focused.isConnected || !focused.getClientRects().length);
  const kept = document.activeElement && document.activeElement !== document.body && root?.contains(document.activeElement);
  if (lost && !kept) {
    const open = root?.querySelector('dialog[open]');
    if (open) (open.querySelector('[data-action="dlg-close"]') || open).focus?.();
    else focusMain(root);
  }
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
  const show = !here && (held || !!card || !!news || session.hasRunningTasks());
  pill.hidden = !show;
  if (!show) return;
  const active = session.isActive();
  const waiting = call.state.confirms.length > 0;
  pill.dataset.state = waiting || card ? 'confirm' : call.muted ? 'muted' : active ? 'live' : held ? 'held' : 'agent';
  let text;
  if (card) text = card.kind === 'agent_permission' ? t('live.pill_agent_permission', { name: card.agent?.name || '' }) : t('live.pill_agent_task');
  else if (!held) text = t('live.pill_agent', { name: run.agent?.name || '', state: stateText(run.state) });
  else {
    const engineHeld = !!call.engineHeld || !!call.statusInfo?.engine?.running;
    const key = deploying ? 'live.pill_deploying' : waiting ? 'live.pill_confirm' : !active ? (session.hasRunningTasks() ? 'live.pill_task_running' : engineHeld ? 'live.pill_held' : 'live.pill_task_running') : call.muted ? 'live.status_muted'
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
// Once the last kept task ends, refresh status so a held engine that has now been released no longer shows a stop control.
session.subscribe((what, ev) => {
  if (what !== 'live.agent.status' && what !== 'live.web.status') return;
  const terminal = what === 'live.web.status' ? ev?.state !== 'running' : TERMINAL.includes(ev?.state);
  if (!terminal || session.hasRunningTasks() || session.isActive() || call.starting || call.detached) return;
  globalThis.setTimeout?.(() => {
    if (session.hasRunningTasks() || session.isActive() || call.starting || call.detached) return;
    void api.liveStatus().then((st) => {
      if (st && !session.isActive() && !call.starting && !session.hasRunningTasks()) session.setStatusInfo(st);
    }).catch(() => {});
  }, 900);
});
// The elapsed time of a running task moves once a second while the page shows it.
globalThis.setInterval?.(() => {
  const root = view ? el() : null;
  if (root) paintTaskElapsed(root);
}, 1000)?.unref?.();
// A deploy that finishes while another page is open is announced there.
session.subscribe((what) => {
  if (what !== 'live.deploy.status' || String(globalThis.location?.hash || '').startsWith('#/live')) return;
  const d = call.deploy;
  if (d?.state === 'running') toast(t('live.deploy_running', { model: d.model || t('live.running_model') }));
  else if (d?.state === 'failed') toast(t('live.deploy_failed', { model: d.model || t('live.running_model') }), 'error');
});
globalThis.addEventListener?.('hashchange', paintPill);

function audioInCall() {
  return session.isActive() || !!call.capture || !!call.starting;
}

function stopAudioProbe(target = view) {
  if (!target) return;
  const probe = target.audioProbe;
  target.audioProbe = null;
  target.audioProbeDevice = null;
  target.audioProbeSig = '';
  target.audioProbePendingSig = null;
  target.audioProbeGen = (target.audioProbeGen || 0) + 1;
  try { probe?.close?.(); } catch { /* already closed */ }
}

function audioProbeSignature(deviceId) {
  const devices = (call.micDevices || []).map((d) => `${d.deviceId}:${d.label}`).join('|');
  return `${deviceId}|${call.micMissing ? 1 : 0}|${call.defaultMicLabel || ''}|${devices}`;
}

async function ensureAudioProbe({ force = false } = {}) {
  if (!view || !view.audioOpen) return;
  if (audioInCall()) { stopAudioProbe(view); return; }
  const deviceId = call.micId && !call.micMissing ? call.micId : '';
  const signature = audioProbeSignature(deviceId);
  if (!force && view.audioProbe && view.audioProbeDevice === deviceId && view.audioProbeSig === signature && !view.audioProbe.ended) return;
  if (!force && view.audioProbePendingSig === signature) return;
  if (!force && view.audioProbeFailedSig === signature) return;
  stopAudioProbe(view);
  const mine = view;
  const gen = ++mine.audioProbeGen;
  mine.audioProbeDevice = deviceId;
  mine.audioProbeSig = signature;
  mine.audioProbePendingSig = signature;
  mine.audioProbeFailedSig = '';
  try {
    const probe = await createMicProbe({
      deviceId,
      mediaDevices: globalThis.navigator?.mediaDevices,
      onEnded: () => {
        if (view !== mine || !mine.audioOpen || audioInCall()) return;
        mine.audioProbeSig = '';
        mine.audioProbeFailedSig = '';
        void ensureAudioProbe({ force: true });
      },
    });
    if (view !== mine || !mine.audioOpen || gen !== mine.audioProbeGen) { probe.close(); return; }
    mine.audioProbe = probe;
    mine.audioProbeDevice = deviceId;
    mine.audioProbeSig = signature;
    // Permission now exposes device labels and outputs; refresh the lists once.
    void session.refreshAudioDevices().then(() => { if (view === mine) refresh(el()); });
  } catch {
    if (view === mine && gen === mine.audioProbeGen) mine.audioProbeFailedSig = signature;
  } finally {
    if (mine.audioProbePendingSig === signature) mine.audioProbePendingSig = null;
  }
}

function tickAudioLevel() {
  const root = el();
  if (!view || !view.audioOpen || !root) return;
  const inCall = audioInCall();
  const muted = !!call.muted;
  const level = inCall ? (call.capture?.micReady ? (call.capture.level?.() || 0) : 0) : (view.audioProbe?.readLevel?.() || 0);
  setAudioLevel(root, level, muted);
}

function stopAudioLoop() {
  if (!view?.audioTimer) return;
  try { globalThis.clearInterval?.(view.audioTimer); } catch { /* detached */ }
  view.audioTimer = 0;
}

function openAudioPanel() {
  if (!view) return;
  const root = el();
  view.audioOpen = true;
  view.audioLive = audioInCall();
  const panel = root?.querySelector('#live-audio-panel');
  if (panel) panel.hidden = false;
  const btn = root?.querySelector('#live-audio-btn');
  if (btn) btn.setAttribute('aria-expanded', 'true');
  paintAudioPanel(root, call);
  tickAudioLevel();
  if (!view.audioTimer) view.audioTimer = globalThis.setInterval?.(() => tickAudioLevel(), 80);
  void session.refreshAudioDevices().then(() => {
    if (view && view.audioOpen) { refresh(el()); ensureAudioProbe(); }
  });
  void ensureAudioProbe();
}

function closeAudioPanel(refocus = false) {
  if (!view) return;
  view.audioOpen = false;
  stopAudioLoop();
  stopAudioProbe(view);
  const root = el();
  const panel = root?.querySelector('#live-audio-panel');
  if (panel) panel.hidden = true;
  const btn = root?.querySelector('#live-audio-btn');
  if (btn) {
    btn.setAttribute('aria-expanded', 'false');
    if (refocus) btn.focus?.();
  }
}

function toggleAudioPanel() {
  if (!view) return;
  if (view.audioOpen) closeAudioPanel(true);
  else openAudioPanel();
}

async function refreshDevices(root) {
  await session.refreshAudioDevices();
  if (view && el()) paintAudioPanel(root || el(), call);
}

function collectParams(root) {
  if (!view?.paramsDirty) return {};
  // Only send fields the person actually edited: changing context alone must keep the
  // backend's automatic n_cpu_moe sizing (and its context/model-tier adjustments), not submit
  // the stale displayed default as an explicit override.
  const edited = view.paramsEdited instanceof Set ? view.paramsEdited : null;
  const has = (key) => !edited || edited.has(key);
  const params = {};
  // a length typed in is passed as it is (a warning, never a limit); empty keeps the default
  const ctxField = $('#live-p-context', root);
  if (has('context') && ctxField && ctxField.value !== '' && ctxField.value !== 'auto') {
    const c = Number(ctxField.value);
    if (Number.isFinite(c)) params.context = Math.min(4194304, Math.max(1024, Math.trunc(c)));
  }
  if (call.statusInfo?.engine?.kind === 'hybrid') {
    if (has('max_vram_mib')) {
      const maxVram = Number($('#live-p-max-vram', root)?.value);
      if (Number.isFinite(maxVram) && maxVram > 0) params.max_vram_mib = Math.max(2400, Math.trunc(maxVram));
    }
    if (has('ram_experts_mib')) {
      const ramExperts = Number($('#live-p-ram-experts', root)?.value);
      if (Number.isFinite(ramExperts)) params.ram_experts_mib = Math.max(0, Math.trunc(ramExperts));
    }
    return params;
  }
  if (has('n_cpu_moe')) {
    const n = Number($('#live-p-ncmoe', root)?.value);
    if (Number.isFinite(n)) params.n_cpu_moe = Math.max(0, Math.trunc(n));
  }
  if (has('ngl')) {
    const ngl = Number($('#live-p-ngl', root)?.value);
    if (Number.isFinite(ngl)) params.ngl = Math.max(0, Math.trunc(ngl));
  }
  if (has('threads')) {
    const th = Number($('#live-p-threads', root)?.value);
    if (Number.isFinite(th)) params.threads = Math.max(1, Math.trunc(th));
  }
  if (has('no_mmap')) {
    const mm = $('#live-p-nommap', root);
    if (mm) params.no_mmap = !!mm.checked;
  }
  if (has('gpu_index')) {
    const gpu = $('#live-p-gpu', root);
    if (gpu && gpu.value !== '') {
      const n = Number(gpu.value);
      if (Number.isFinite(n)) params.gpu_index = Math.max(0, Math.trunc(n));
    }
  }
  return params;
}

async function startFlow(root) {
  await session.start({ params: collectParams(root) });
}

async function changeVoice(id) {
  try {
    await session.setVoice(id);
  } catch (e) {
    const coded = parseCoded(e);
    toast(t('live.voice_switch_failed', { detail: coded ? msgText(coded) : (e?.message || String(e)) }), 'error');
  }
  if (view && el()) $('#live-voice', el())?.focus();
}

async function stopFlow() {
  const hadFocus = !!el()?.contains(document.activeElement);
  const liveCall = session.isActive() || !!call.starting || !!call.detached || !!call.state.session;
  let keep = false;
  if (session.hasRunningTasks() && liveCall) {
    // Default is Stop: the Stop button (Cancel) is filled, focused and the keyboard default, so Enter or Esc
    // stops and never keeps by accident.
    keep = await confirmDialog({
      title: t('live.end_tasks_title'),
      body: `<p>${esc(t('live.end_tasks_body'))}</p>`,
      ok: t('live.end_tasks_keep'),
      cancel: t('live.end_tasks_stop'),
      cancelPrimary: true,
    });
  }
  await session.stop(keep);
  const root = el();
  if (view && root && call.statusInfo) {
    drawShell(root, call.statusInfo);
  paintAvatarPreviews(root);
    refresh(root);
    if (hadFocus) focusMain(root);
  }
}

async function sendTaskLine(id) {
  const root = el();
  if (!root) return;
  const key = String(id ?? '');
  if (call.taskLineSending.has(key)) return;
  const field = () => el()?.querySelector(`[data-task-line-input="${CSS.escape(key)}"]`);
  const button = () => el()?.querySelector(`[data-action="live-task-line"][data-id="${CSS.escape(key)}"]`);
  const input = field();
  const raw = input?.value ?? call.taskLineDrafts.get(id) ?? '';
  const text = raw.trim();
  if (!text) { input?.focus(); return; }
  call.taskLineSending.add(key);
  const btn = button();
  if (btn) btn.disabled = true;
  try {
    await session.addTaskLine(id, text);
    const latest = call.taskLineDrafts.get(key);
    if (latest === undefined || latest === raw) call.taskLineDrafts.delete(id);
    // The backend status event redraws the card while the await is in flight; update the current
    // replacement input with any newer draft the user typed meanwhile (empty only when none is kept).
    const current = field();
    if (current) {
      current.value = call.taskLineDrafts.get(key) ?? '';
      current.focus({ preventScroll: true });
    }
    if (view && el()) refresh(el());
  } catch (e) {
    const coded = parseCoded(e);
    toast(t('live.task_line_failed', { detail: coded ? msgText(coded) : (e?.message || String(e)) }), 'error');
  } finally {
    call.taskLineSending.delete(key);
    const currentBtn = button();
    if (currentBtn) currentBtn.disabled = false;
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
/** A folder chosen in the system dialog becomes the engine or model folder at once; the other one is kept as it is. */
async function pickPath(which) {
  const root = el();
  if (!root || !view) return;
  const folder = await api.pickFolder().catch((e) => { toast(e?.message || String(e), 'error'); return null; });
  if (!folder) return;
  const engineField = $('#live-engine-dir', root);
  const modelField = $('#live-model-dir', root);
  const comp = call.statusInfo?.engine?.component || {};
  const model = call.statusInfo?.model || {};
  const engineDir = which === 'engine' ? folder : (engineField?.value ?? (comp.source === 'settings' ? comp.dir || '' : ''));
  const modelDir = which === 'model' ? folder : (modelField?.value ?? (model.source === 'settings' ? model.dir || '' : ''));
  try {
    const next = await api.liveSetPaths(engineDir, modelDir);
    if (!view) return;
    session.setStatusInfo(next);
    // The engine kind (hybrid vs llama.cpp) decides which launch fields the sheet shows, so rebuild
    // the shell from the fresh status instead of leaving the old form in place.
    drawShell(root, next);
  paintAvatarPreviews(root);
    refresh(root);
    openDlg($('#dlg-live-settings', root));
    void refreshDevices(root);
    toast(t('live.paths_saved'), 'save');
  } catch (e) {
    toast(t('live.save_failed', { detail: e?.message || String(e) }), 'error');
  }
}

async function agentAction(run) {
  try { await run(); } catch (e) { toast(e?.message || String(e), 'error'); }
}

/** Insufficient disk space: pick another library folder, switch to it and retry the setup. */
async function chooseSetupFolder() {
  const folder = await api.pickFolder().catch((e) => { toast(e?.message || String(e), 'error'); return null; });
  if (!folder) return;
  try {
    const added = await api.libraryRootAdd(folder);
    if (added && typeof added === 'object') S.settings = { ...(S.settings || {}), ...added };
    const activated = await api.libraryRootActivate(folder, 'path');
    if (activated?.settings && typeof activated.settings === 'object') S.settings = { ...(S.settings || {}), ...activated.settings };
    else if (!added || typeof added !== 'object' || !('library_root' in added)) await loadSettings();
    invalidateInstancesScope();
    await refreshStore(['library', 'engines']).catch(() => {});
    if (!view) return;
    const status = await api.liveStatus();
    if (!view) return;
    session.setStatusInfo(status);
    refresh(el());
    await session.startSetup(setupTier());
  } catch (e) {
    toast(e?.message || String(e), 'error');
  }
}

/** The chosen drawer tier, else the tier remembered by the setup task (so Resume after a reload keeps it). */
function setupTier() {
  return getTier() || call.setup?.tier || '';
}

const ACTIONS = {
  ...prompts.actions,
  'live-start': () => { if (el()) void startFlow(el()); },
  // End, interrupt and mute also work from the top-bar pill, with the page not drawn.
  'live-stop': () => { void stopFlow(); },
  'live-interrupt': () => { void session.bargeIn(); },
  'live-orb': () => {
    if (!el() || !view) return;
    if (readAvatarChoice() === 'chan') view.avatar?.trigger('jump');
    if (call.playback?.playing) void session.bargeIn();
    else if (session.isActive() || session.isDeploying() || call.vramConflict) return;
    else if (call.deploy) callBack();
    else if (!ready(call.statusInfo)) {
      const m = view.setup?.mode;
      if (m === 'setup' || m === 'failed' || m === 'cancelled') void session.startSetup(setupTier());
      else ACTIONS['live-open-settings']();
    } else void startFlow(el());
  },
  'live-mute': () => { session.setMuted(!call.muted); },
  'live-audio': () => { toggleAudioPanel(); },
  'live-audio-close': () => { closeAudioPanel(true); },
  'live-avatar-pick': (b) => {
    const root = el();
    if (!root || !view) return;
    view.avatar?.select(b.dataset.avatar);
    paintAvatarPreviews(root);
    void api.petSetAvatar(b.dataset.avatar).catch(() => {});
    refresh(root);
  },
  'live-pet-toggle': async () => {
    const root = el();
    if (!root || !view) return;
    await setPetVisible(!view.pet?.visible, root);
  },
  'live-type-send': () => { void sendTyped(); },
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
  'live-log-retry': () => { void loadHistory(true); },
  'live-conv-retry': (b) => {
    const id = b.dataset.id;
    if (!view || !id) return;
    void loadConvEntries(id, () => {
      const root = el();
      (root?.querySelector(`[data-action="live-conv-retry"][data-id="${CSS.escape(id)}"]`) || root?.querySelector(`[data-action="live-view-conv"][data-id="${CSS.escape(id)}"]`))?.focus();
    });
  },
  async 'live-view-conv'(b) {
    const mine = view;
    const id = b.dataset.id;
    if (!mine) return;
    const btn = () => el()?.querySelector(`[data-action="live-view-conv"][data-id="${CSS.escape(id)}"]`);
    mine.openConv = mine.openConv === id ? null : id;
    mine.convEntries = null;
    mine.convEntriesError = null;
    refresh(el());
    btn()?.focus();
    if (mine.openConv !== id) return;
    void loadConvEntries(id, () => btn()?.focus());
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
  'live-open-personalize': () => {
    const root = el();
    if (!root) return;
    void prompts.ensure();
    if (view) void syncPet(root, generation);
    paintAvatarPreviews(root);
    openDlg($('#dlg-live-personalize', root));
  },
  'live-open-settings': () => {
    const root = el();
    if (!root) return;
    openDlg($('#dlg-live-settings', root));
    void refreshDevices(root);
    // What is on this PC may have changed since the page opened.
    void session.restoreAgents().catch(() => {});
  },
  'live-info': (b) => { toggleInfo(b); },
  'live-attach': () => { void session.start({ attach: true }); },
  'live-advanced': (b) => {
    const body = $('#live-advanced-body', el());
    if (!body) return;
    body.hidden = !body.hidden;
    b.setAttribute('aria-expanded', body.hidden ? 'false' : 'true');
    b.classList.toggle('is-open', !body.hidden);
  },
  async 'live-open-url'(b) {
    const url = String(b.dataset.url || '');
    if (!/^https?:\/\//i.test(url)) return;
    try { await api.openUrl(url); } catch (e) { toast(e?.message || String(e), 'error'); }
  },
  'live-raw': (b) => {
    const body = b.closest('.live-tool-result')?.querySelector('.live-raw-body');
    if (!body) return;
    const open = body.hidden;
    body.hidden = !open;
    b.setAttribute('aria-expanded', open ? 'true' : 'false');
    const label = b.querySelector('span');
    if (label) label.textContent = t(open ? 'live.tool_raw_hide' : 'live.tool_raw');
    if (view) {
      view.rawOpen ||= new Set();
      if (open) view.rawOpen.add(body.id);
      else view.rawOpen.delete(body.id);
    }
  },
  'live-voice-download': () => {
    const id = $('#live-voice', el())?.value || call.statusInfo?.voices?.selected;
    if (id) void agentAction(() => session.downloadVoice(id));
  },
  'live-voice-cancel': (b) => { void agentAction(() => session.cancelVoiceDownload(b.dataset.id)); },
  'live-setup-start': () => { void session.startSetup(setupTier()); },
  'live-setup-pi-retry': () => { void session.startSetup(setupTier()); },
  'live-setup-cancel': (b) => { void session.cancelSetup(b.dataset.id || ''); },
  'live-setup-choose-folder': () => { void chooseSetupFolder(); },
  'live-model-variant': (b) => { void agentAction(() => session.setModelVariant(b?.dataset?.variant || 'original')); },
  'live-model-download': () => { void agentAction(() => session.downloadModel($('#live-model-tier', el())?.value || '')); },
  'live-model-cancel': (b) => { void agentAction(() => session.cancelModelDownload(b.dataset.id)); },
  'live-component-download': () => { void agentAction(() => session.downloadComponent()); },
  'live-component-cancel': (b) => { void agentAction(() => session.cancelComponentDownload(b.dataset.id)); },
  'live-pick-engine': () => { void pickPath('engine'); },
  'live-pick-model': () => { void pickPath('model'); },
  'live-confirm-yes': (b) => { void confirmCard(b.dataset.id, true, false); },
  'live-confirm-offline': (b) => { void confirmCard(b.dataset.id, true, true); },
  'live-confirm-decline': (b) => { void confirmCard(b.dataset.id, false, false); },
  'live-agent-send': (b) => {
    const box = el()?.querySelector(`[data-agent-draft="${CSS.escape(b.dataset.id)}"]`);
    const text = box?.value.trim();
    if (!text) { toast(t('live.agent_task_empty'), 'error'); box?.focus(); return; }
    void confirmCard(b.dataset.id, true, false, text);
  },
  'live-agent-stop': (b) => { void agentAction(() => session.stopAgent(b?.dataset?.id || null)); },
  'live-agent-dismiss': () => { session.dismissRun(); },
  'live-task-select': (b) => {
    const key = b?.dataset?.taskKey || '';
    if (!view || !key) return;
    if (view.deckSelected !== key) {
      view.deckSelected = key;
      view.deckArmedUntil = Date.now() + DECK_ARM_MS;
      if (view.deckArmTimer) { globalThis.clearTimeout?.(view.deckArmTimer); view.deckArmTimer = 0; }
    }
    refresh(el());
    el()?.querySelector(`.live-task-chip[data-task-key="${CSS.escape(key)}"]`)?.focus();
  },
  'live-task-line': (b) => { void sendTaskLine(b.dataset.id); },
  'live-web-dismiss': (b) => { session.dismissWebTask(b.dataset.id); },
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
      const prevKind = call.statusInfo?.engine?.kind || 'llama_cpp';
      const status = await api.liveSetPaths(engineDir, modelDir);
      if (!view) return;
      session.setStatusInfo(status);
      if (prevKind !== (status?.engine?.kind || 'llama_cpp')) {
        const advanced = $('#live-advanced-body', root);
        if (advanced) advanced.innerHTML = advancedBody(status);
        view.paramsDirty = false;
        view.paramsEdited = new Set();
      }
      const ef = $('#live-engine-dir', root);
      if (ef) ef.value = engineDir;
      const mf = $('#live-model-dir', root);
      if (mf) mf.value = modelDir;
      refresh(root);
      void refreshDevices(root);
      root.querySelector('[data-action="live-save-paths"]')?.focus();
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
    view.paramsEdited = new Set();
    const note = $('#live-params-note', root);
    if (note) note.textContent = t('live.defaults_hint');
  },
};

export const actions = ACTIONS;

/** Called once at start-up, whatever page is open. */
export async function restore() {
  try { await session.restoreAgents(); } catch { /* a build without the agent bridge */ }
  globalThis.document?.addEventListener('keydown', (e) => {
    if (!(e.ctrlKey || e.metaKey) || e.altKey || e.shiftKey || String(e.key).toLowerCase() !== 'd' || !session.isActive()) return;
    e.preventDefault();
    session.setMuted(!call.muted);
    toast(t(call.muted ? 'live.status_muted' : 'live.unmuted_toast'), call.muted ? 'mic-off' : 'mic');
  });
}

async function sendTyped() {
  const root = el();
  if (!root || !view) return;
  const mine = view;
  const input = $('#live-type-input', root);
  const text = input?.value.trim() || '';
  if (!text) { input?.focus(); return; }
  // Bind the typed answer to the card shown when typing started, not whichever card is shown at send time.
  const startedToken = mine.typeStartedToken ?? call.shownToken;
  mine.typeStartedToken = null;
  input.value = '';
  try {
    await session.sendText(text, startedToken);
  } catch (e) {
    if (view === mine && input && !input.value) {
      input.value = text;
      mine.typeStartedToken = startedToken;
    }
    const coded = parseCoded(e);
    toast(t('live.type_failed', { detail: coded ? msgText(coded) : (e?.message || String(e)) }), 'error');
  }
  if (view === mine && el() === root) $('#live-type-input', root)?.focus();
}

export function onKey(e) {
  if (e.target?.matches?.('[data-task-line-input]') && !composing(e)) {
    if (e.key === 'Enter' && !e.shiftKey) {
      e.preventDefault();
      void sendTaskLine(e.target.dataset.taskLineInput);
    }
    return;
  }
  if (e.target?.id !== 'live-type-input' || composing(e)) return;
  if (e.key === 'Enter' && !e.shiftKey) {
    e.preventDefault();
    void sendTyped();
  }
}

export function onInput(e) {
  const root = el();
  if (!root || !view || !root.contains(e.target)) return;
  if (e.target.id === 'live-type-input') {
    if (e.target.value) {
      if (view.typeStartedToken == null) view.typeStartedToken = call.shownToken;
    } else {
      view.typeStartedToken = null;
    }
  }
  if (e.target.id === 'live-p-context') {
    const warn = $('#live-context-warn', root);
    const auto = e.target.value === 'auto';
    const line = $('#live-context-line', root);
    if (line) line.hidden = !auto;
    const key = auto ? '' : contextWarnKey(Number(e.target.value), e.target);
    if (warn) {
      warn.hidden = !key;
      warn.innerHTML = key ? `${ico('warning', true)}<span>${esc(t(key))}</span>` : '';
    }
  }
  if (e.target.matches('[data-live-agent-access]')) {
    const box = e.target;
    void session.setAgentAccess(box.checked ? 'full' : 'ask').catch((err) => {
      box.checked = !box.checked;
      toast(t('live.agent_access_failed', { detail: err?.message || String(err) }), 'error');
    });
  }
  if (e.target.matches('[data-agent-draft]')) {
    const id = e.target.dataset.agentDraft;
    call.agentDrafts.set(id, e.target.value);
    void api.liveAgentDraft(id, e.target.value).catch(() => {});
  }
  if (e.target.matches('[data-task-line-input]')) {
    call.taskLineDrafts.set(e.target.dataset.taskLineInput, e.target.value);
  }
  if (e.target.matches('[data-live-param]')) {
    view.paramsDirty = true;
    if (!(view.paramsEdited instanceof Set)) view.paramsEdited = new Set();
    view.paramsEdited.add(e.target.dataset.liveParam);
    const note = $('#live-params-note', root);
    if (note) note.textContent = t('live.params_overridden');
  }
}

export function onChange(e) {
  if (prompts.onChange(e)) return;
  const root = el();
  if (root && view && root.contains(e.target) && e.target.id === 'live-pet-switch') {
    void setPetVisible(e.target.checked, root);
    return;
  }
  if (root && view && e.target?.id === 'live-model-tier') {
    setTier(e.target.value);
    refresh(root);
    $('#live-model-tier', root)?.focus();
  }
  if (root && view && root.contains(e.target) && e.target.id === 'live-voice') {
    void changeVoice(e.target.value);
    return;
  }
  if (root && view && root.contains(e.target) && e.target.id === 'live-audio-mic') {
    const select = e.target;
    void session.setMic(select.value).then(() => {
      if (!view) return;
      const next = el()?.querySelector('#live-audio-mic');
      next?.focus?.();
      void refreshDevices(el());
      void ensureAudioProbe();
    });
    return;
  }
  if (root && view && root.contains(e.target) && e.target.id === 'live-audio-speaker') {
    session.setSpeaker(e.target.value);
    return;
  }
  onInput(e);
}

export async function render() {
  const root = el();
  if (!root) return;
  leaveView();
  const mine = ++generation;
  const clearReports = queueShownReport(null);
  void prompts.ensure();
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
  // A reloaded/left page has not reported a shown card yet: clear any stale backend report before the first refresh.
  await clearReports;
  if (mine !== generation || !root.isConnected) return;
  session.setStatusInfo(status);
  if (listenError) {
    call.state.status = 'error';
    call.state.error = { detail: listenError };
  }
  view = { paramsDirty: false, paramsEdited: new Set(), lvl: 0, raf: 0, lastVoiceAt: -Infinity, off: null, history: null, historyState: 'loading', historyError: null, openConv: null, convEntries: null, convEntriesError: null, rawOpen: new Set(), audioOpen: false, audioTimer: 0, audioProbe: null, audioProbeDevice: null, audioProbeSig: '', audioProbePendingSig: null, audioProbeFailedSig: '', audioProbeGen: 0, audioLive: false, pet: null, caption: createCaptionView(), deckSelected: null, deckOrder: [], deckPrevClasses: new Map(), deckAttentionKeys: [], deckPendingAdvance: false, deckPending: false, deckRefreshTimer: 0, deckShownKey: null, deckArmedUntil: 0, deckArmTimer: 0, deckPointerDown: false, deckPointerDownInDeck: false, deckReportedShown: null, deckHidden: !!globalThis.document?.hidden, typeStartedToken: null };
  session.restoreFromStatus(status);
  drawShell(root, status);
  paintAvatarPreviews(root);
  const offInfos = watchInfos(root);
  const onDocClick = (e) => {
    if (!view?.audioOpen) return;
    if (e.target.closest?.('#live-audio-panel, #live-audio-btn')) return;
    closeAudioPanel();
  };
  const onDocKey = (e) => {
    if (e.key !== 'Escape' || !view?.audioOpen) return;
    e.preventDefault();
    e.stopPropagation();
    closeAudioPanel(true);
  };
  document.addEventListener('click', onDocClick);
  document.addEventListener('keydown', onDocKey, true);
  const onResize = () => { if (view?.audioOpen) fitAudioPanel(el()); if (view) { paintOrb(el()); view.caption?.relayout(prefersReducedMotion()); } };
  globalThis.addEventListener?.('resize', onResize);
  let offPet = null;
  void listen('pet://changed', (payload) => {
    if (!view || generation !== mine || !payload) return;
    view.pet = payload;
    paintPetSwitch(el());
  }).then((off) => { if (view && generation === mine) offPet = off; else off?.(); }).catch(() => {});
  void syncPet(root, mine);
  const media = globalThis.matchMedia?.('(prefers-reduced-motion: reduce)') || null;
  const onDeckPointerDown = (e) => {
    if (!view) return;
    view.deckPointerDown = true;
    view.deckPointerDownInDeck = !!e.target?.closest?.('.live-overlay, #live-task-chips');
  };
  const onDeckPointerUp = () => {
    if (!view) return;
    const was = view.deckPointerDownInDeck;
    view.deckPointerDown = false;
    view.deckPointerDownInDeck = false;
    if (was && view.deckPending) scheduleDeckRefresh(0);
  };
  const onDeckPointerMove = () => { if (view?.deckPending) scheduleDeckRefresh(DECK_REFRESH_MS); };
  const onDeckFocusOut = () => { if (view?.deckPending) scheduleDeckRefresh(0); };
  const onPageHide = () => { if (view) view.deckHidden = true; el()?.querySelector?.('#live-stage')?.classList.add('is-paused'); clearShownReport(); };
  const onWinBlur = () => { if (view?.deckPending) scheduleDeckRefresh(0); if (view) void syncMainWindowHidden(view); };
  const onDialogToggle = () => { if (view) refresh(el()); };
  document.addEventListener('toggle', onDialogToggle, true);
  document.addEventListener('close', onDialogToggle, true);
  document.addEventListener('pointerdown', onDeckPointerDown, true);
  document.addEventListener('pointerup', onDeckPointerUp, true);
  document.addEventListener('pointercancel', onDeckPointerUp, true);
  document.addEventListener('pointermove', onDeckPointerMove, { passive: true });
  root.addEventListener('focusout', onDeckFocusOut);
  globalThis.addEventListener?.('pagehide', onPageHide);
  globalThis.addEventListener?.('blur', onWinBlur);
  const onVisibility = () => {
    if (!view) return;
    syncPaused(el());
    if (globalThis.document?.hidden) {
      view.deckHidden = true;
      if (view.raf) { globalThis.cancelAnimationFrame?.(view.raf); view.raf = 0; }
      clearShownReport();
    } else if (view.deckHidden) void syncMainWindowHidden(view);
    else refresh(el());
  };
  let offWindowEvents = null;
  const onWindowMaybeHidden = () => {
    if (!view || generation !== mine) return;
    void syncMainWindowHidden(view).then(() => { if (view && generation === mine && !view.deckHidden) refresh(el()); });
  };
  {
    const appWin = (() => { try { return globalThis.__TAURI__?.window?.getCurrentWindow?.() || null; } catch { return null; } })();
    const offs = [];
    if (appWin) {
      const add = (promise) => {
        if (!promise || typeof promise.then !== 'function') return;
        void promise.then((off) => {
          if (view && generation === mine) offs.push(off);
          else { try { off?.(); } catch { /* gone */ } }
        }).catch(() => {});
      };
      if (typeof appWin.onResized === 'function') add(appWin.onResized(onWindowMaybeHidden));
      if (typeof appWin.onFocusChanged === 'function') add(appWin.onFocusChanged(onWindowMaybeHidden));
    }
    offWindowEvents = () => { for (const off of offs.splice(0)) { try { off?.(); } catch { /* gone */ } } };
    void syncMainWindowHidden(view);
  }
  const onReduced = () => { if (view) refresh(el()); };
  globalThis.document?.addEventListener('visibilitychange', onVisibility);
  globalThis.addEventListener?.('pagehide', onPageHide);
  media?.addEventListener?.('change', onReduced);
  view.mediaOff = () => {
    offWindowEvents?.();
    globalThis.document?.removeEventListener('visibilitychange', onVisibility);
    globalThis.removeEventListener?.('pagehide', onPageHide);
    media?.removeEventListener?.('change', onReduced);
    globalThis.removeEventListener?.('resize', onResize);
    document.removeEventListener('pointerdown', onDeckPointerDown, true);
    document.removeEventListener('pointerup', onDeckPointerUp, true);
    document.removeEventListener('pointercancel', onDeckPointerUp, true);
    document.removeEventListener('pointermove', onDeckPointerMove);
    root.removeEventListener('focusout', onDeckFocusOut);
    globalThis.removeEventListener?.('blur', onWinBlur);
    document.removeEventListener('toggle', onDialogToggle, true);
    document.removeEventListener('close', onDialogToggle, true);
  };
  view.avatar = createAvatarController({ onChange: () => { if (view && el() && !globalThis.document?.hidden) refresh(el()); } });
  view.off = session.subscribe((what, detail) => {
    // A renewed model session has not been told about the still-shown card yet: re-report it with a fresh token
    // so the replacement model gets the shown-card prompt and its id.
    if (what === 'live.context_renewed' && view && view.deckReportedShown) view.deckReportedShown = undefined;
    refresh(el());
    // A card that ran out is said once; the other endings are visible on screen.
    if (what === 'live.confirm.resolved' && detail?.reason === 'no_answer') toast(t('live.agent_no_answer', { minutes: Math.max(1, Math.round((Number(detail.timeout_s) || 600) / 60)) }), 'error');
    if (what === 'stopped' || what === 'live.stopped' || what === 'live.started') void loadHistory();
  });
  refresh(root);
  paintPill();
  void loadHistory();
  void session.restoreAgents().catch(() => {});
  void session.refreshAudioDevices().then(() => { if (view) refresh(el()); });
  const offSubscribe = view.off;
  view.off = () => {
    offSubscribe?.();
    offInfos();
    document.removeEventListener('click', onDocClick);
    document.removeEventListener('keydown', onDocKey, true);
    globalThis.removeEventListener?.('resize', onResize);
    try { offPet?.(); } catch { /* already gone */ }
  };
}
