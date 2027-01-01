// Preset voices for Plinth Live: a framed settings control with the built-in default, the pinned
// preset voices (downloaded on demand) and one short line saying a change restarts the engine.
import { esc, ico } from '../util.js';
import { t, ta, raw } from '../i18n.js';
import { infoButton } from './info.js';

const FALLBACK = [{ id: 'default', builtin: true, installed: true, bytes: 0 }];

/** Display name of a voice from the catalogs (`live.voice_<id>`). */
export function voiceLabel(id) {
  return t(`live.voice_${id}`);
}

function sizeText(bytes) {
  const n = Number(bytes);
  if (!Number.isFinite(n) || n <= 0) return '—';
  if (n >= 1e9) return `${(n / 1e9).toFixed(2)} GB`;
  if (n >= 1e6) return `${Math.round(n / 1e6)} MB`;
  return `${Math.round(n / 1e3)} KB`;
}

function voiceItems(status) {
  const items = status?.voices?.items;
  return Array.isArray(items) && items.length ? items : FALLBACK;
}

/** The selected voice item; the built-in default when the snapshot is missing. */
export function selectedVoiceItem(status) {
  const items = voiceItems(status);
  const id = status?.voices?.selected || status?.voices?.default || 'default';
  return items.find((x) => x.id === id) || items[0];
}

/** Whether the selected voice's pinned files are present (always true for the built-in default). */
export function voiceReady(status) {
  const item = selectedVoiceItem(status);
  return !item || !!item.builtin || !!item.installed;
}

/** The framed voice panel: picker, the one restart line, and download/ready state for the chosen voice. */
export function voiceSectionHtml(status, dl, busy = false) {
  const items = voiceItems(status);
  const selected = status?.voices?.selected || status?.voices?.default || 'default';
  const item = items.find((x) => x.id === selected) || items[0];
  const options = items
    .map((x) => `<option value="${esc(x.id)}"${x.id === selected ? ' selected' : ''}>${esc(voiceLabel(x.id))}</option>`)
    .join('');
  const info = infoButton([
    { icon: 'lock', text: t('live.voice_info_local') },
    { icon: 'download', text: t('live.voice_info_pin') },
    { icon: 'refresh', text: t('live.voice_restart') },
  ], 'live.voice_info');
  let state = '';
  if (item && !item.builtin) {
    const mine = dl && (!dl.voice_id || dl.voice_id === item.id) ? dl : null;
    if (mine?.state === 'error') {
      const detail = mine.error ? String(mine.error) : '';
      state = `<div class="live-row-line" role="alert">${ico('warning', true)}<span>${esc(t('live.voice_download_failed'))}</span>${detail ? infoButton([{ icon: 'terminal', text: detail.slice(0, 300) }], 'live.voice_download_raw') : ''}</div>
        <div class="live-row-actions"><button type="button" class="btn btn-outline sm" data-action="live-voice-download">${ico('refresh', true)}<span>${esc(t('live.voice_retry'))}</span></button></div>`;
    } else if (mine?.state === 'running') {
      const pct = Math.max(0, Math.min(100, Math.round((Number(mine.pct) || 0) * 100)));
      const rate = Number(mine.rate_bps) > 0 ? ` · ${sizeText(mine.rate_bps)}/s` : '';
      const done = `${sizeText(mine.bytes_done)} / ${sizeText(mine.bytes_total)}`;
      state = `<div class="live-download-row">
          <span class="t-meta">${esc(t('live.voice_downloading'))} · ${esc(done)}${esc(rate)}</span>
          <span class="t-meta">${pct}%</span>
          <div class="bar" data-p="${(pct / 100).toFixed(3)}" role="progressbar" aria-label="${ta('live.voice_downloading')}" aria-valuenow="${pct}" aria-valuemin="0" aria-valuemax="100"><i></i></div>
        </div>
        <div class="live-row-actions"><button type="button" class="btn btn-outline sm" data-action="live-voice-cancel" data-id="${esc(mine.task_id || '')}">${ico('close', true)}<span>${esc(t('common.cancel'))}</span></button></div>`;
    } else if (item.installed) {
      state = `<div class="live-row-line">${ico('success', true)}<span>${esc(t('live.voice_ready'))} · ${esc(sizeText(item.bytes))}</span></div>`;
    } else {
      state = `<div class="live-row-actions"><button type="button" class="btn btn-primary sm" data-action="live-voice-download">${ico('download', true)}<span>${esc(t('live.voice_download_size', { size: raw(sizeText(item.bytes)) }))}</span></button></div>`;
    }
  }
  return `<div class="live-voice-panel">
    <select class="input" id="live-voice" aria-label="${ta('live.voice_title')}"${busy ? ' disabled' : ''}>${options}</select>
    <div class="live-row-line">${ico('refresh', true)}<span>${esc(t('live.voice_restart'))}</span>${info}</div>
    ${state}
  </div>`;
}
