// Pilot command mode controls on the Live page: short copy, framed controls in rows, one chosen
// window, a visible Stop button and a compact record of each action. No DOM or Tauri access here.
import { esc, ico } from '../util.js';
import { t, ta, msgText } from '../i18n.js';

export function cuaSupported(status) {
  return !!status?.cua?.supported;
}

export function cuaOf(status) {
  return status?.cua?.state || null;
}

export function cuaActive(cua) {
  return !!cua && (!!cua.task || !!cua.pending_card || !!cua.confirm_ready);
}

export function cuaStateKey(cua) {
  if (!cua?.enabled) return 'live.cua_off';
  if (cua.state === 'paused' || cua.paused) return 'live.cua_paused';
  if (cua.state === 'awaiting_confirmation') return 'live.cua_waiting';
  if (cua.state === 'confirming') return 'live.cua_confirming';
  if (cua.state === 'running') return 'live.cua_working';
  if (cua.target) return 'live.cua_ready';
  return 'live.cua_no_window';
}

export function cuaActionLabel(action) {
  return t(action === 'type' ? 'live.cua_action_type' : 'live.cua_action_click');
}

export function cuaActionStatus(status) {
  const key = {
    pending_confirmation: 'live.cua_st_pending',
    confirmed_waiting: 'live.cua_st_waiting',
    ok: 'live.cua_st_ok',
    declined: 'live.cua_st_declined',
    blocked: 'live.cua_st_blocked',
    error: 'live.cua_st_error',
    cancelled: 'live.cua_st_cancelled',
    expired: 'live.cua_st_expired',
  }[status];
  return key ? t(key) : String(status || '');
}

export function cuaRecordLine(rec) {
  const action = cuaActionLabel(rec?.action);
  const target = String(rec?.target_name || rec?.target_aid || '—');
  const reason = rec?.reason ? ' · ' + t('live.cua_reason_' + rec.reason) : '';
  return action + ' ' + target + reason + ' · ' + cuaActionStatus(rec?.status);
}

function shortTitle(title, max = 28) {
  const s = String(title || '').trim();
  if (!s) return '';
  return s.length > max ? s.slice(0, max - 1) + '…' : s;
}

export function cuaPanelHtml(cua) {
  const enabled = !!cua?.enabled;
  const active = cuaActive(cua);
  const targetTitle = shortTitle(cua?.target?.title || '');
  const targetLabel = targetTitle || t('live.cua_choose_window');
  const rows = Array.isArray(cua?.action_log) ? cua.action_log.slice(-8) : [];
  const log = rows.length
    ? rows.map((r) => '<p class="live-cua-entry">' + esc(cuaRecordLine(r)) + '</p>').join('')
    : '<p class="live-cua-entry is-empty">' + esc(t('live.cua_no_actions')) + '</p>';
  return '<div class="live-cua-panel" data-state="' + esc(cua?.state || 'off') + '">'
    + '<div class="live-cua-row">'
    + '<span class="live-cua-title">' + esc(t('live.cua_title')) + '</span>'
    + '<button type="button" class="live-setup-chip live-cua-toggle" data-action="live-cua-toggle" aria-pressed="' + (enabled ? 'true' : 'false') + '">' + esc(t(enabled ? 'live.cua_on' : 'live.cua_off')) + '</button>'
    + (enabled ? '<span class="live-cua-chip">' + esc(t(cuaStateKey(cua))) + '</span>' : '')
    + '</div>'
    + (enabled
      ? '<div class="live-cua-row live-cua-actions">'
        + '<button type="button" class="live-setup-chip live-cua-target" data-action="live-cua-choose" title="' + esc(cua?.target?.title || '') + '">' + ico('monitor', true) + '<span>' + esc(targetLabel) + '</span></button>'
        + '<button type="button" class="live-setup-chip live-cua-stop" data-action="live-cua-stop"' + (active ? '' : ' disabled') + '>' + ico('stop', true) + '<span>' + esc(t('live.cua_stop')) + '</span></button>'
        + '</div>'
        + '<div class="live-cua-log" role="log" aria-label="' + ta('live.cua_log') + '">' + log + '</div>'
      : '')
    + '</div>';
}

export function cuaPickerHtml(windows, picked, error) {
  let list = '';
  if (error) {
    list = '<p class="live-cua-pick-error" role="alert">' + ico('error', true) + '<span>' + esc(msgText(error)) + '</span></p>';
  } else if (windows == null) {
    list = '<p class="live-cua-empty">' + esc(t('live.cua_loading')) + '</p>';
  } else if (!windows.length) {
    list = '<p class="live-cua-empty">' + esc(t('live.cua_no_windows')) + '</p>';
  } else {
    list = windows.map((w) => {
      const selected = Number(picked) === Number(w.hwnd);
      const title = shortTitle(w.title || '', 48) || t('live.cua_untitled');
      return '<button type="button" class="live-cua-window" data-action="live-cua-pick-window" data-hwnd="' + esc(String(w.hwnd)) + '" aria-pressed="' + (selected ? 'true' : 'false') + '">'
        + '<span class="t-item">' + esc(title) + '</span><span class="t-meta">' + esc(String(w.process || '')) + '</span></button>';
    }).join('');
  }
  return list + '<div class="live-cua-pick-actions">'
    + '<button type="button" class="btn btn-ghost sm" data-action="live-cua-cancel">' + esc(t('live.cua_cancel')) + '</button>'
    + '<button type="button" class="btn btn-primary sm" id="live-cua-use" data-action="live-cua-use-window"' + (picked ? '' : ' disabled') + '>' + esc(t('live.cua_use_window')) + '</button>'
    + '</div>';
}

export function cuaConfirmCard(card) {
  const reason = ['send', 'delete', 'pay', 'overwrite'].includes(card?.reason) ? card.reason : 'overwrite';
  const action = cuaActionLabel(card?.action);
  return {
    title: t('live.cua_confirm_' + reason),
    body: t('live.cua_confirm_body', { action, target: String(card?.target || ''), window: String(card?.window || '') }),
    okLabel: t('live.cua_confirm_ok'),
  };
}
