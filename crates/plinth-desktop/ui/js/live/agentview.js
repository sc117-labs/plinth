// What the agent bridge puts on the Live screen: the two click cards, the run panel and the settings list.
// Everything an agent writes (title, detail, plan, reply, error) is untrusted and only ever escaped text.
import { $, esc, ico, applyVars } from '../util.js';
import { t, raw, hasKey, msgText, parseCoded } from '../i18n.js';
import { infoButton } from './info.js';
import { call } from './call.js';

export const TERMINAL = ['done', 'failed', 'stopped'];

/** The status line in the user's language, from the code the backend sends next to its Chinese line. */
const LINE_KEYS = {
  connecting: 'live.agent_line_connecting',
  sent: 'live.agent_line_sent',
  edit: 'live.agent_line_edit',
  execute: 'live.agent_line_execute',
  read: 'live.agent_line_read',
  fetch: 'live.agent_line_fetch',
  working: 'live.agent_line_working',
  waiting_approval: 'live.agent_line_waiting',
  mode_restored: 'live.agent_line_mode_reset',
  mode_failed: 'live.agent_line_mode_failed',
  no_full_access: 'live.agent_line_no_full',
  stopping: 'live.agent_line_stopping',
};

function lineText(run) {
  if (TERMINAL.includes(run.state)) return '';
  const key = LINE_KEYS[run.line_code];
  return key && hasKey(key) ? t(key, { name: run.agent?.name || '' }) : '';
}

export function stateText(state) {
  if (state === 'running') return t('live.agent_state_running');
  if (state === 'waiting') return t('live.agent_state_waiting');
  if (state === 'done') return t('live.agent_state_done');
  if (state === 'failed') return t('live.agent_state_failed');
  if (state === 'stopped') return t('live.agent_state_stopped');
  return String(state || '');
}

export function actionText(action) {
  if (action === 'edit') return t('live.agent_action_edit');
  if (action === 'execute') return t('live.agent_action_execute');
  if (action === 'read') return t('live.agent_action_read');
  if (action === 'fetch') return t('live.agent_action_fetch');
  return t('live.agent_action_other');
}

function cardHtml(card, draft) {
  const id = esc(card.id);
  const name = card.agent?.name || card.agent?.id || '';
  const badge = `<span class="badge sand plain">${esc(t('live.confirm_needed'))}</span>`;
  const minutes = Math.max(1, Math.round((Number(card.timeout_s) || 600) / 60));
  if (card.kind === 'agent_task') {
    const where = card.cloud
      ? [{ icon: 'globe', text: t('live.agent_cloud_info_sent', { name }) }, { icon: 'eye', text: t('live.agent_cloud_info_read') }]
      : [{ icon: 'lock', text: t('live.agent_local_info_here', { name }) }, { icon: 'check', text: t('live.agent_local_info_ask') }];
    return `<header>${badge}<h2 class="t-card-title">${esc(t('live.agent_task_title', { name }))}</h2>${infoButton(where, 'live.info', card.id)}</header>
      <p class="t-meta live-agent-path">${esc(t('live.agent_folder_in', { folder: card.folder || '' }))}</p>
      <p class="live-agent-cloud">${ico(card.cloud ? 'globe' : 'lock', true)}<span>${esc(t(card.cloud ? 'live.agent_cloud_short' : 'live.agent_local_short', { name }))}</span></p>
      <div class="field">
        <label for="live-task-${id}">${esc(t('live.agent_task_label'))}</label>
        <textarea class="input live-agent-task" id="live-task-${id}" rows="3" maxlength="2000" data-agent-draft="${id}">${esc(draft ?? card.task ?? '')}</textarea>
      </div>
      <p class="t-meta live-hint">${ico(call.typing ? 'send' : 'mic', true)}<span>${esc(t(call.typing ? 'live.agent_type_send_or_click' : 'live.agent_speak_or_click'))}</span></p>
      <div class="live-confirm-actions">
        <button type="button" class="btn btn-ghost sm" data-action="live-confirm-decline" data-id="${id}">${esc(t('common.cancel'))}</button>
        <button type="button" class="btn btn-primary sm" data-action="live-agent-send" data-id="${id}">${esc(t('live.agent_send'))}</button>
      </div>`;
  }
  const title = String(card.title || '').trim();
  const detail = String(card.detail || '').slice(0, 4000);
  const showDetail = detail.trim() !== '' && detail.trim() !== title;
  return `<header>${badge}<h2 class="t-card-title">${esc(t('live.agent_perm_title', { name, action: actionText(card.action) }))}</h2>${infoButton([{ icon: 'check', text: t('live.agent_perm_once') }, { icon: 'clock', text: t('live.agent_perm_wait', { minutes }) }], 'live.info', card.id)}</header>
    ${title ? `<p class="t-item live-agent-plain">${esc(title)}</p>` : ''}
    ${showDetail ? `<pre class="live-agent-detail mono" tabindex="0" aria-label="${esc(t('live.agent_detail'))}">${esc(detail)}</pre>` : ''}
    <p class="t-meta live-hint">${ico(card.can_allow && call.typing ? 'send' : 'mic', true)}<span>${esc(t(!card.can_allow ? 'live.agent_perm_only_reject' : call.typing ? 'live.agent_perm_type' : 'live.agent_perm_speak'))}</span></p>
    <div class="live-confirm-actions">
      <button type="button" class="btn ${card.can_allow ? 'btn-ghost' : 'btn-primary'} sm" data-action="live-confirm-decline" data-id="${id}">${esc(t('live.agent_reject'))}</button>
      ${card.can_allow ? `<button type="button" class="btn btn-primary sm" data-action="live-confirm-yes" data-id="${id}">${esc(t('live.agent_allow_once'))}</button>` : ''}
    </div>`;
}

/**
 * Adds and removes agent cards without rewriting the ones already there, so an edited task, the caret
 * and the detail's scroll position survive other updates. Returns the first card that is new.
 */
export function syncAgentCards(box, cards, drafts) {
  if (!box) return null;
  const want = new Set(cards.map((c) => String(c.id)));
  for (const node of [...box.children]) if (!want.has(node.dataset.confirmId)) node.remove();
  let fresh = null;
  for (const card of cards) {
    if (box.querySelector(`[data-confirm-id="${CSS.escape(String(card.id))}"]`)) continue;
    const node = document.createElement('article');
    node.className = 'card live-confirm-card live-agent-card';
    node.dataset.confirmId = String(card.id);
    node.dataset.deckCard = `confirm:${card.id}`;
    node.tabIndex = -1;
    node.innerHTML = cardHtml(card, drafts.get(card.id));
    box.append(node);
    fresh ||= node;
  }
  return fresh;
}

function activeState(state) {
  return !['done', 'failed', 'stopped', 'cancelled'].includes(state);
}

export function elapsedText(run, now = Date.now()) {
  if (!run?.started_ms || !activeState(run.state)) return '';
  const s = Math.max(0, Math.floor((now - run.started_ms) / 1000));
  return s < 60 ? t('live.agent_elapsed_s', { s: raw(String(s)) }) : t('live.agent_elapsed_m', { m: raw(String(Math.floor(s / 60))), s: raw(String(s % 60)) });
}

export function stepsText(steps) {
  const n = Math.max(0, Math.floor(Number(steps) || 0));
  return t('live.task_steps', { n: raw(String(n)) });
}

function taskLinesHtml(lines) {
  if (!Array.isArray(lines) || !lines.length) return '';
  return `<div class="live-task-lines"><p class="t-meta">${esc(t('live.task_line_added'))}</p><ul>${lines.map((line) => `<li>${esc(String(line))}</li>`).join('')}</ul></div>`;
}

function addLineHtml(id, draft) {
  const value = draft ? ` value="${esc(String(draft))}"` : '';
  const sending = call.taskLineSending?.has(String(id)) ? ' disabled' : '';
  return `<div class="live-task-add"><input class="input live-task-add-input" type="text" maxlength="2000" autocomplete="off" data-task-line-input="${esc(String(id))}" placeholder="${esc(t('live.task_line_placeholder'))}" aria-label="${esc(t('live.task_line_label'))}"${value}><button type="button" class="btn btn-outline sm" data-action="live-task-line" data-id="${esc(String(id))}"${sending}>${esc(t('live.task_line_send'))}</button></div>`;
}

export function webStateText(state) {
  if (state === 'running') return t('live.web_state_running');
  if (state === 'done') return t('live.web_state_done');
  if (state === 'failed') return t('live.web_state_failed');
  if (state === 'cancelled') return t('live.web_state_cancelled');
  return String(state || '');
}

/** A pending confirmation's short chip name: the tool it guards, or a generic label for an unknown kind. */
function confirmChipName(card) {
  const kind = card?.kind || '';
  const key = {
    download_model: 'live.tool_name_download_model',
    start_engine: 'live.tool_name_start_engine',
    stop_engine: 'live.tool_name_stop_engine',
    deploy: 'live.tool_name_deploy_model',
    web_search: 'live.tool_name_web_search',
  }[kind];
  return key && hasKey(key) ? t(key) : t('live.confirm_needed');
}

/** The command, query or task line that tells otherwise identical chips apart (truncated in CSS). */
function chipDetailText(entry) {
  if (entry?.type === 'run') {
    const run = entry.task || {};
    return lineText(run) || String(run.line || run.folder || '').replace(/\s+/g, ' ').trim();
  }
  if (entry?.type === 'web') return String(entry.task?.query || '').replace(/\s+/g, ' ').trim();
  const card = entry?.card || {};
  if (card.kind === 'agent_permission') return String(card.title || card.detail || '').split('\n')[0].replace(/\s+/g, ' ').trim();
  if (card.kind === 'agent_task') return String(card.task || '').replace(/\s+/g, ' ').trim();
  if (card.kind === 'web_search') return String(card.query || '').replace(/\s+/g, ' ').trim();
  if (card.model) return String(card.model.name || card.model.file || '').replace(/\s+/g, ' ').trim();
  if (card.kind === 'stop_engine') return String(card.target || '').replace(/\s+/g, ' ').trim();
  return String(card.title || card.query || '').replace(/\s+/g, ' ').trim();
}

/** One chip's icon, short name, distinguishing detail, status, elapsed and pending-approval flag. */
export function taskChipView(entry, now = Date.now()) {
  const pending = !!entry?.pendingApproval;
  const detail = chipDetailText(entry);
  if (entry?.type === 'run') {
    const run = entry.task || {};
    return {
      icon: 'terminal', name: run.agent?.name || run.agent?.id || '', detail, status: stateText(run.state),
      elapsed: elapsedText(run, now), pending: false,
    };
  }
  if (entry?.type === 'web') {
    const task = entry.task || {};
    return {
      icon: 'search', name: t('live.tool_name_web_search'), detail, status: webStateText(task.state),
      elapsed: elapsedText(task, now), pending: false,
    };
  }
  const card = entry?.card || {};
  const agent = card.agent?.name || card.agent?.id || '';
  let name = agent;
  if (entry?.type === 'confirm') name = confirmChipName(card);
  else if (entry?.type === 'agent-card') {
    name = card.kind === 'agent_permission' && agent
      ? `${agent} · ${actionText(card.action)}`
      : (agent || t('live.confirm_needed'));
  }
  return { icon: 'warning', name, detail, status: t('live.task_chip_approval'), elapsed: '', pending };
}

/** The small framed chip row above the message box. Empty with one shown card (no row with one task). */
export function taskChipsHtml(entries, selectedKey, now = Date.now()) {
  if (!Array.isArray(entries) || !entries.length) return '';
  if (entries.length === 1 && entries[0].key === selectedKey) return '';
  return entries.map((entry) => {
    const chip = taskChipView(entry, now);
    const cls = Number(entry.cls) || (entry.pendingApproval ? 1 : 0);
    const pressed = entry.key === selectedKey ? 'true' : 'false';
    const pending = chip.pending ? ' data-pending="true"' : '';
    const attention = (cls === 1 || cls === 2) ? ' data-attention="true"' : '';
    const failed = cls === 2 ? ' data-failed="true"' : '';
    const label = [chip.name, chip.detail, chip.status, chip.elapsed].filter(Boolean).join(' ');
    return `<button type="button" class="live-task-chip" data-action="live-task-select" data-task-key="${esc(entry.key)}" aria-pressed="${pressed}"${pending}${attention}${failed} title="${esc(label)}">${ico(chip.icon, true)}<span class="live-task-chip-name">${esc(chip.name)}</span>${chip.detail ? `<span class="live-task-chip-detail">${esc(chip.detail)}</span>` : ''}<span class="live-task-chip-status">${esc(chip.status)}</span><span class="live-task-chip-elapsed" data-chip-elapsed="${esc(entry.key)}">${esc(chip.elapsed)}</span></button>`;
  }).join('');
}

/** A running or finished web_search task card: query, elapsed time, step count, added lines and stop/close. */
export function webTaskHtml(task, draft = '') {
  if (!task) return '';
  const live = task.state === 'running';
  const query = String(task.query || '');
  const host = task.host ? ` · ${task.host}` : '';
  const lines = taskLinesHtml(task.notes);
  const add = live ? addLineHtml(task.id, draft) : '';
  return `<article class="card live-agent-run live-web-task" data-state="${esc(task.state)}" data-task-id="${esc(task.id)}" data-deck-card="web:${esc(task.id)}">
    <header>${ico('search', true)}<span class="t-item">${esc(t('live.tool_name_web_search'))}</span><span class="chip sm">${esc(webStateText(task.state))}</span><span class="t-meta" data-web-elapsed></span><span class="t-meta" data-web-steps>${esc(stepsText(task.steps))}</span></header>
    <p class="live-agent-line">${esc(query)}${host ? `<span class="t-meta">${esc(host)}</span>` : ''}</p>
    ${lines}${add}
    <div class="live-confirm-actions">${live
    ? `<button type="button" class="btn btn-outline sm" data-action="live-agent-stop" data-id="${esc(task.id)}">${ico('stop', true)}<span>${esc(t('live.agent_stop'))}</span></button>`
    : `<button type="button" class="btn btn-ghost sm" data-action="live-web-dismiss" data-id="${esc(task.id)}">${esc(t('common.close'))}</button>`}</div>
  </article>`;
}

export function webTasksHtml(tasks, drafts = new Map()) {
  return (Array.isArray(tasks) ? tasks : []).map((task) => webTaskHtml(task, drafts?.get?.(task.id) || '')).join('');
}

function planMark(status) {
  if (status === 'completed') return [t('live.agent_plan_done'), '\u2713'];
  if (status === 'in_progress') return [t('live.agent_plan_now'), '\u25cf'];
  return [t('live.agent_plan_todo'), '\u25cb'];
}

/** The panel of the running or just finished task. The elapsed time is filled in by the caller. */
export function runHtml(run, draft = '') {
  if (!run) return '';
  const name = run.agent?.name || '';
  const live = activeState(run.state);
  const line = lineText(run);
  const lines = taskLinesHtml(run.lines);
  const add = live ? addLineHtml(run.run_id, draft) : '';
  const plan = Array.isArray(run.plan) && run.plan.length
    ? `<ul class="live-agent-plan">${run.plan.map((item) => {
      const [label, mark] = planMark(item.status);
      return `<li data-status="${esc(item.status)}"><span role="img" aria-label="${esc(label)}">${mark}</span><span>${esc(item.text)}</span></li>`;
    }).join('')}</ul>` : '';
  const reply = !live && run.reply
    ? `<div class="live-agent-reply-box"><p class="t-meta">${esc(t('live.agent_reply', { name }))}</p><div class="live-agent-reply" tabindex="0">${esc(run.reply)}</div></div>` : '';
  const error = run.state === 'failed'
    ? `<p class="live-row-line live-agent-fail" role="status">${ico('warning', true)}<span>${esc(t('live.agent_failed_next'))}</span>${run.error ? infoButton([{ icon: 'terminal', text: String(run.error).slice(0, 400) }], 'live.agent_error_detail', run.run_id) : ''}</p>` : '';
  return `<article class="card live-agent-run" data-state="${esc(run.state)}" data-run="${esc(run.run_id)}" data-deck-card="run:${esc(run.run_id)}">
    <header>${ico('terminal', true)}<span class="t-item">${esc(name)}</span><span class="chip sm">${esc(stateText(run.state))}</span>${run.access === 'full' ? `<span class="chip sm">${esc(t('live.agent_run_full'))}</span>` : ''}<span class="t-meta" data-agent-elapsed></span><span class="t-meta" data-agent-steps>${esc(stepsText(run.steps))}</span></header>
    <p class="t-meta live-agent-path">${esc(t('live.agent_folder_in', { folder: run.folder || '' }))}</p>
    ${run.access_fallback ? `<p class="t-meta">${esc(t('live.agent_line_no_full'))}</p>` : ''}${line ? `<p class="live-agent-line">${esc(line)}</p>` : ''}${plan}${lines}${add}${reply}${error}
    <div class="live-confirm-actions">${live
    ? `<button type="button" class="btn btn-outline sm" data-action="live-agent-stop" data-id="${esc(run.run_id)}">${ico('stop', true)}<span>${esc(t('live.agent_stop'))}</span></button>`
    : `<button type="button" class="btn btn-ghost sm" data-action="live-agent-dismiss">${esc(t('common.close'))}</button>`}</div>
  </article>`;
}

function noteText(agent) {
  const name = agent.name;
  switch (agent.note_code) {
    case 'cli_not_found': return t('live.agent_note_cli_not_found', { name });
    case 'cli_too_old': return agent.id === 'pi' ? t('live.agent_note_pi_too_old') : t('live.agent_note_cli_too_old', { name });
    case 'not_connected': return '';
    case 'node_missing': return t('live.agent_note_node_missing');
    case 'node_too_old': return t('live.agent_note_node_too_old');
    case 'unsupported_platform': return t('live.agent_note_unsupported_platform');
    case 'ask_mode_unverified': return t('live.agent_note_ask_mode_unverified');
    case 'pi_no_model': return t('live.agent_note_pi_no_model');
    case 'pi_endpoint_missing': return t('live.agent_note_pi_endpoint_missing');
    case 'pi_context_small': return t('live.agent_note_pi_context_small');
    case 'pi_tools_unsupported': return t('live.agent_note_pi_tools_unsupported');
    default: return '';
  }
}

function canConnect(agent) {
  if (!agent.found || agent.ready) return false;
  if (agent.id === 'pi') return ['not_connected', 'pi_not_installed', 'cli_too_old'].includes(agent.note_code || '') && Number(agent.download_bytes) > 0;
  return !agent.note_code || ['not_connected', 'pi_not_installed'].includes(agent.note_code);
}

/** A version-sized download label: MB for the Claude bridge, KB for Codex's npm bundle, no fabricated 0 MB. */
function agentDownloadSize(bytes) {
  const n = Number(bytes);
  if (!Number.isFinite(n) || n <= 0) return '';
  if (n >= 1e9) return `${Math.round(n / 1e9 * 10) / 10} GB`;
  if (n >= 1e6) return `${Math.round(n / 1e6)} MB`;
  if (n >= 1e3) return `${Math.round(n / 1e3)} KB`;
  return `${n} B`;
}

/** The short line saying what Connect does: install one named bridge or component, or check a native CLI. */
function connectLine(agent) {
  if (Number(agent.download_bytes) > 0) {
    const whatKey = `live.agent_what_${agent.id}`;
    const what = hasKey(whatKey) ? t(whatKey) : t('live.agent_what_bridge', { name: agent.name });
    return t('live.agent_connect_installs', { what });
  }
  return t('live.agent_connect_checks', { name: agent.name });
}

/** Status word and version: a found CLI is Installed with its version, not 'Not connected'. */
export function agentStatusText(agent) {
  if (agent.ready) return t('live.agent_connected');
  if (agent.found && agent.connected) return t('live.agent_not_ready');
  if (agent.found) return t('live.agent_installed');
  return t('live.agent_not_found');
}

function agentRowHtml(agent, progress) {
  const busy = progress?.state === 'running';
  // Installed but unable to run now (Pi without a model): the note says what is missing.
  const status = agentStatusText(agent);
  const note = noteText(agent);
  let action = '';
  if (busy) {
    const step = progress.step === 'unpack' ? t('live.agent_step_unpack') : progress.step === 'verify' ? t('live.agent_step_verify') : t('live.agent_step_download');
    action = `<div class="live-download-row"><span class="t-meta">${esc(step)}</span><span class="t-meta" data-agent-pct></span>
      <div class="bar" data-p="0" role="progressbar" aria-label="${esc(step)}" aria-valuemin="0" aria-valuemax="100"><i></i></div></div>
      ${progress.step !== 'verify' && progress.task_id ? `<div class="chips"><button type="button" class="btn btn-ghost sm" data-action="live-agent-cancel" data-id="${esc(agent.id)}">${esc(t('common.cancel'))}</button></div>` : ''}`;
  } else if (canConnect(agent)) {
    const bytes = Number(agent.download_bytes) || 0;
    const size = bytes > 0 ? agentDownloadSize(bytes) : '';
    const connectLabel = size ? t('live.agent_connect_size', { size }) : t('live.agent_connect');
    action = `<p class="t-meta live-agent-connect-note">${esc(connectLine(agent))}</p>
      <div class="chips"><button type="button" class="btn btn-outline sm" data-action="live-agent-connect" data-id="${esc(agent.id)}">${esc(connectLabel)}</button></div>`;
  }
  const failed = progress?.state === 'error' ? `<p class="t-meta live-agent-failed" role="alert">${esc(msgText(parseCoded(progress.error) || progress.error) || t('live.agent_connect_failed_plain'))}</p>` : '';
  return `<header>${ico('terminal', true)}<span class="t-item">${esc(agent.name)}</span><span class="chip sm">${esc(status)}</span>${agent.version ? `<span class="t-meta">${esc(String(agent.version))}</span>` : ''}</header>
    ${note ? `<p class="t-meta">${esc(note)}</p>` : ''}${failed}${action}`;
}

export function agentSettingsHtml() {
  return `<section class="live-sheet-section" id="live-agents-section" aria-labelledby="live-agents-t">
    <div class="live-label-row"><h3 class="t-item" id="live-agents-t">${esc(t('live.agent_section'))}</h3>${infoButton([
      { icon: 'send', text: t('live.agent_info_hand') },
      { icon: 'mic', text: t('live.agent_info_voice') },
    ])}</div>
    <div class="field">
      <div class="live-agent-access-row"><label class="switch"><input type="checkbox" id="live-agent-access" data-live-agent-access aria-describedby="live-agent-access-note"><span class="track"></span><span>${esc(t('live.agent_access'))}</span></label></div>
      <p class="t-meta" id="live-agent-access-note">${esc(t('live.agent_access_note'))}</p>
    </div>
    <div class="field">
      <span class="t-meta">${esc(t('live.agent_folder'))}</span>
      <p class="live-agent-path" id="live-agent-folder"></p>
      <div class="chips">
        <button type="button" class="btn btn-outline sm" data-action="live-agent-pick">${esc(t('live.agent_folder_pick'))}</button>
        <button type="button" class="btn btn-ghost sm" data-action="live-agent-clear" hidden>${esc(t('live.agent_folder_clear'))}</button>
      </div>
    </div>
    <ul class="live-agents" id="live-agents"></ul>
    <p class="t-meta live-log-state" id="live-agents-empty" hidden>${esc(t('live.agent_empty'))}</p>
  </section>`;
}

/** Updates the settings list row by row; a progress tick only moves the bar, so focus stays put. */
export function paintAgentSettings(root, snapshot, connecting) {
  const section = $('#live-agents-section', root);
  if (!section) return;
  // A backend without the bridge answers nothing: the section stays away.
  section.hidden = !snapshot;
  if (!snapshot) return;
  const access = $('#live-agent-access', section);
  if (access && access !== document.activeElement?.closest?.('#live-agent-access')) access.checked = snapshot.access === 'full';
  const folder = $('#live-agent-folder', section);
  const folderText = snapshot.folder || t('live.agent_folder_none');
  if (folder.textContent !== folderText) folder.textContent = folderText;
  $('[data-action=live-agent-clear]', section).hidden = !snapshot.folder;
  const list = $('#live-agents', section);
  // Agents that are neither on this PC nor offered would only be noise.
  const agents = (snapshot.agents || []).filter((a) => !['gemini', 'opencode'].includes(a.id) || a.ready);
  const empty = $('#live-agents-empty', section);
  if (empty) empty.hidden = agents.length > 0;
  for (const node of [...list.children]) if (!agents.some((a) => a.id === node.dataset.agent)) node.remove();
  for (const agent of agents) {
    let node = list.querySelector(`[data-agent="${CSS.escape(agent.id)}"]`);
    if (!node) {
      node = document.createElement('li');
      node.className = 'live-agent-row';
      node.dataset.agent = agent.id;
      list.append(node);
    }
    const progress = connecting[agent.id];
    const html = agentRowHtml(agent, progress);
    if (node.dataset.html !== html) {
      const action = node.contains(document.activeElement) ? document.activeElement.dataset.action : '';
      node.dataset.html = html;
      node.innerHTML = html;
      if (action) (node.querySelector(`[data-action="${action}"]`) || node.querySelector('button'))?.focus();
    }
    const bar = node.querySelector('.bar');
    if (bar) {
      const pct = Math.round(Math.max(0, Math.min(1, Number(progress?.pct) || 0)) * 100);
      bar.dataset.p = (pct / 100).toFixed(3);
      bar.setAttribute('aria-valuenow', String(pct));
      node.querySelector('[data-agent-pct]').textContent = `${pct}%`;
      applyVars(node);
    }
  }
}
