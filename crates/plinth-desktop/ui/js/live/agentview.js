// What the agent bridge puts on the Live screen: the two click cards, the run panel and the settings list.
// Everything an agent writes (title, detail, plan, reply, error) is untrusted and only ever escaped text.
import { $, esc, ico, applyVars } from '../util.js';
import { t, raw, msgText, parseCoded, getLang } from '../i18n.js';

export const TERMINAL = ['done', 'failed', 'stopped'];

/** The fixed activity sentences of the bridge (Chinese only), so other languages can say the same. */
const LINES = [
  ['\u6b63\u5728\u4fee\u6539\u6587\u4ef6', 'live.agent_line_edit'],
  ['\u6b63\u5728\u8fd0\u884c\u547d\u4ee4', 'live.agent_line_execute'],
  ['\u6b63\u5728\u67e5\u770b\u6587\u4ef6', 'live.agent_line_read'],
  ['\u6b63\u5728\u67e5\u7f51\u7edc\u8d44\u6599', 'live.agent_line_fetch'],
  ['\u4efb\u52a1\u5df2\u53d1\u9001\uff0c\u5b83\u6b63\u5728\u5904\u7406', 'live.agent_line_sent'],
  ['\u4efb\u52a1\u5df2\u53d1\u9001\uff0cPi \u6b63\u5728\u5904\u7406', 'live.agent_line_sent'],
  ['\u6b63\u5728\u5904\u7406', 'live.agent_line_working'],
  ['\u7ee7\u7eed\u5904\u7406', 'live.agent_line_working'],
  ['\u5b83\u7684\u6743\u9650\u6a21\u5f0f\u88ab\u6539\u52a8', 'live.agent_line_mode_reset'],
  ['\u6b63\u5728\u8054\u7cfb ', 'live.agent_line_connecting'],
  ['\u6b63\u5728\u505c\u6b62', 'live.agent_line_stopping'],
];

function lineText(run) {
  const line = String(run.line || '');
  if (!line || TERMINAL.includes(run.state)) return '';
  if (getLang() === 'zh-CN') return line;
  const found = LINES.find(([zh]) => line.startsWith(zh));
  return found ? t(found[1]) : '';
}

export function stateText(state) {
  if (state === 'running') return t('live.agent_state_running');
  if (state === 'waiting') return t('live.agent_state_waiting');
  if (state === 'done') return t('live.agent_state_done');
  if (state === 'failed') return t('live.agent_state_failed');
  if (state === 'stopped') return t('live.agent_state_stopped');
  return String(state || '');
}

function actionText(action) {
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
  if (card.kind === 'agent_task') {
    return `<header>${badge}<h2 class="t-card-title">${esc(t('live.agent_task_title', { name }))}</h2></header>
      <p class="t-meta live-agent-path">${esc(t('live.agent_folder_in', { folder: card.folder || '' }))}</p>
      ${card.cloud
        ? `<p class="live-agent-cloud">${esc(t('live.agent_cloud', { name }))}</p>`
        : `<p class="live-agent-cloud">${esc(t('live.agent_local', { name }))}</p>`}
      <div class="field">
        <label for="live-task-${id}">${esc(t('live.agent_task_label'))}</label>
        <textarea class="input live-agent-task" id="live-task-${id}" rows="3" maxlength="2000" data-agent-draft="${id}">${esc(draft ?? card.task ?? '')}</textarea>
      </div>
      <p class="t-meta">${esc(t('live.agent_speak_or_click'))}</p>
      <div class="live-confirm-actions">
        <button type="button" class="btn btn-ghost sm" data-action="live-confirm-decline" data-id="${id}">${esc(t('common.cancel'))}</button>
        <button type="button" class="btn btn-primary sm" data-action="live-agent-send" data-id="${id}">${esc(t('live.agent_send'))}</button>
      </div>`;
  }
  return `<header>${badge}<h2 class="t-card-title">${esc(t('live.agent_perm_title', { name, action: actionText(card.action) }))}</h2></header>
    <p class="t-item live-agent-plain">${esc(card.title || '')}</p>
    <pre class="live-agent-detail mono" tabindex="0" aria-label="${esc(t('live.agent_detail'))}">${esc(String(card.detail || '').slice(0, 4000))}</pre>
    <p class="t-meta">${esc(t(!card.can_allow ? 'live.agent_perm_only_reject' : card.agent?.id === 'pi' ? 'live.agent_perm_note_pi' : 'live.agent_perm_note'))}</p>
    ${card.can_allow ? `<p class="t-meta">${esc(t('live.agent_perm_speak'))}</p>` : ''}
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
    node.tabIndex = -1;
    node.innerHTML = cardHtml(card, drafts.get(card.id));
    box.append(node);
    fresh ||= node;
  }
  return fresh;
}

export function elapsedText(run, now = Date.now()) {
  if (!run?.started_ms || TERMINAL.includes(run.state)) return '';
  const s = Math.max(0, Math.floor((now - run.started_ms) / 1000));
  return s < 60 ? t('live.agent_elapsed_s', { s: raw(String(s)) }) : t('live.agent_elapsed_m', { m: raw(String(Math.floor(s / 60))), s: raw(String(s % 60)) });
}

function planMark(status) {
  if (status === 'completed') return [t('live.agent_plan_done'), '\u2713'];
  if (status === 'in_progress') return [t('live.agent_plan_now'), '\u25cf'];
  return [t('live.agent_plan_todo'), '\u25cb'];
}

/** The panel of the running or just finished task. The elapsed time is filled in by the caller. */
export function runHtml(run) {
  if (!run) return '';
  const name = run.agent?.name || '';
  const live = !TERMINAL.includes(run.state);
  const line = lineText(run);
  const plan = Array.isArray(run.plan) && run.plan.length
    ? `<ul class="live-agent-plan">${run.plan.map((item) => {
      const [label, mark] = planMark(item.status);
      return `<li data-status="${esc(item.status)}"><span role="img" aria-label="${esc(label)}">${mark}</span><span>${esc(item.text)}</span></li>`;
    }).join('')}</ul>` : '';
  const reply = !live && run.reply
    ? `<div class="live-agent-reply-box"><p class="t-meta">${esc(t('live.agent_reply', { name }))}</p><div class="live-agent-reply" tabindex="0">${esc(run.reply)}</div></div>` : '';
  const error = run.state === 'failed'
    ? `<p class="t-meta">${esc(t('live.agent_failed_next'))}</p>${run.error ? `<details><summary>${esc(t('live.agent_error_detail'))}</summary><p class="t-meta live-agent-plain">${esc(run.error)}</p></details>` : ''}` : '';
  return `<article class="card live-agent-run" data-state="${esc(run.state)}" data-run="${esc(run.run_id)}">
    <header><span class="t-item">${esc(name)}</span><span class="chip sm">${esc(stateText(run.state))}</span>${run.access === 'full' ? `<span class="chip sm">${esc(t('live.agent_run_full'))}</span>` : ''}<span class="t-meta" data-agent-elapsed></span></header>
    <p class="t-meta live-agent-path">${esc(t('live.agent_folder_in', { folder: run.folder || '' }))}</p>
    ${run.access_fallback ? `<p class="t-meta">${esc(t('live.agent_line_no_full'))}</p>` : ''}${line ? `<p class="live-agent-line">${esc(line)}</p>` : ''}${plan}${reply}${error}
    <div class="live-confirm-actions">${live
    ? `<button type="button" class="btn btn-outline sm" data-action="live-agent-stop">${ico('stop', true)}<span>${esc(t('live.agent_stop'))}</span></button>`
    : `<button type="button" class="btn btn-ghost sm" data-action="live-agent-dismiss">${esc(t('common.close'))}</button>`}</div>
  </article>`;
}

function noteText(agent) {
  const name = agent.name;
  switch (agent.note_code) {
    case 'cli_not_found': return t('live.agent_note_cli_not_found', { name });
    case 'cli_too_old': return t('live.agent_note_cli_too_old', { name });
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
  return agent.found && !agent.ready && (!agent.note_code || ['not_connected', 'pi_not_installed'].includes(agent.note_code));
}

function agentRowHtml(agent, progress) {
  const busy = progress?.state === 'running';
  // Installed but unable to run now (Pi without a model): the note says what is missing.
  const status = agent.ready ? t('live.agent_connected') : agent.found && agent.connected ? t('live.agent_not_ready') : agent.found ? t('live.agent_not_connected') : t('live.agent_not_found');
  const note = noteText(agent);
  let action = '';
  if (busy) {
    const step = progress.step === 'unpack' ? t('live.agent_step_unpack') : progress.step === 'verify' ? t('live.agent_step_verify') : t('live.agent_step_download');
    action = `<div class="live-download-row"><span class="t-meta">${esc(step)}</span><span class="t-meta" data-agent-pct></span>
      <div class="bar" data-p="0" role="progressbar" aria-label="${esc(step)}" aria-valuemin="0" aria-valuemax="100"><i></i></div></div>
      ${progress.step !== 'verify' && progress.task_id ? `<div class="chips"><button type="button" class="btn btn-ghost sm" data-action="live-agent-cancel" data-id="${esc(agent.id)}">${esc(t('common.cancel'))}</button></div>` : ''}`;
  } else if (canConnect(agent)) {
    const size = agent.id === 'claude' ? t('live.agent_claude_size') : agent.id === 'pi' ? t('live.agent_pi_size') : '';
    action = `${size ? `<p class="t-meta">${esc(size)}</p>` : ''}
      <div class="chips"><button type="button" class="btn btn-outline sm" data-action="live-agent-connect" data-id="${esc(agent.id)}">${esc(t('live.agent_connect'))}</button></div>`;
  }
  const failed = progress?.state === 'error' ? `<p class="t-meta live-agent-failed" role="alert">${esc(msgText(parseCoded(progress.error) || progress.error) || t('live.agent_connect_failed_plain'))}</p>` : '';
  return `<header><span class="t-item">${esc(agent.name)}</span><span class="chip sm">${esc(status)}</span>${agent.version ? `<span class="t-meta">${esc(String(agent.version))}</span>` : ''}</header>
    ${note ? `<p class="t-meta">${esc(note)}</p>` : ''}${failed}${action}`;
}

export function agentSettingsHtml() {
  return `<section class="live-sheet-section" id="live-agents-section" aria-labelledby="live-agents-t">
    <h3 class="t-item" id="live-agents-t">${esc(t('live.agent_section'))}</h3>
    <p class="t-meta">${esc(t('live.agent_section_note'))}</p>
    <div class="field">
      <label class="switch"><input type="checkbox" id="live-agent-access" data-live-agent-access aria-describedby="live-agent-access-note"><span class="track"></span><span>${esc(t('live.agent_access'))}</span></label>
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
