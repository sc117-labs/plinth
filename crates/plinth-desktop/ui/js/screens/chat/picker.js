// The panel behind the name of the model: what runs, what is on this PC, and the cloud service. One press chooses; nothing is sent
// by it, and nothing asks again. targets.js knows what the choices mean.
import { $, esc, ico, fmtGb, errParts } from '../../util.js';
import { S, running } from '../../store.js';
import { t, th, ta } from '../../i18n.js';
import { loadInfo } from '../../hub.js';
import { composing } from '../../compose.js';
import { parseHtml, morph } from './view.js';
import * as targets from './targets.js';
import { openBeside } from './side.js';

/** With more models than this on the PC there is a field to look for one. */
const MANY = 8;
/** So many of the models a service lists are drawn; a few letters bring out the rest. */
const LISTED = 100;
const P = { open: false, find: '', model: '' };
const box = () => $('#chat-models');
document.addEventListener('toggle', (e) => { if (e.target?.id === 'chat-models') P.open = e.newState === 'open'; }, true);

const group = (id, title, body) => `<section aria-labelledby="chat-models-${id}"><h2 id="chat-models-${id}">${title}</h2>${body}</section>`;
/** One choice. `does` says what a press does when that is more than choosing. */
const row = ({ action, data = '', on = false, name, sub = '', does = '', icon = '', off = false }) => `<button type="button" class="chat-model${on ? ' on' : ''}" data-action="${action}" ${data} aria-pressed="${on}"${off ? ' disabled' : ''}>`
  + `<span class="chat-model-name" title="${esc(name)}">${esc(name)}</span>${on ? ico('check', true) : ''}${sub || does ? `<span class="chat-model-line"><span class="chat-model-sub">${sub}</span>` : ''}${does ? `<span class="chat-model-do">${icon ? ico(icon, true) : ''}<span>${does}</span></span>` : ''}${sub || does ? '</span>' : ''}</button>`;

/** The model that a start would stop: the one that runs, or the one that is being started and cannot be interrupted. */
const stopped = () => (running() ? S.instance.name : targets.launch.now?.name || (S.instance?.state === 'starting' ? S.instance.name || S.instance.repo : ''));
/** What a press on a model of this PC does, in the words of every button that starts one. */
export const startLabel = (name) => (stopped() ? th('chats.start_and_stop', { model: name, running: stopped() }) : th('chats.start_model', { model: name }));

/** How far the start is, in the words of the Studio; empty while nothing is known. */
export const startProgress = () => (S.mon.model?.state === 'loading' ? loadInfo(S.mon.model).text : '');

function runningHtml(v) {
  const target = targets.targetOf(v), i = S.instance;
  if (running()) return row({ action: 'chat-pick-running', on: !v.want && target?.kind === 'local' && targets.fits(target), name: i.name, sub: esc(i.file || '') });
  const starting = targets.launch.now?.name || (i?.state === 'starting' ? i.name || i.repo : '');
  if (!starting) return `<p class="t-meta">${t('chats.none_running')}</p>`;
  return `<p class="t-meta"><span role="status">${th('chats.starting', { model: starting })}</span> ${esc(startProgress())}</p>`;
}
function downloadedHtml(v) {
  const words = P.find.trim().toLowerCase(), all = targets.downloaded().filter((m) => !targets.isRunning(m));
  const list = all.filter((m) => !words || `${m.name} ${m.quant} ${m.file.name} ${m.row.repo}`.toLowerCase().includes(words));
  if (!all.length) return `<p class="t-meta">${S.libraryIndexing ? t('chats.reading_library') : t('chats.none_downloaded')}</p><button type="button" class="btn btn-outline sm" data-action="goto" data-to="models/find">${ico('discover', true)}<span>${t('chats.get_model')}</span></button>`;
  if (!list.length) return `<p class="t-meta" role="status">${t('chats.no_model_match')}</p>`;
  return list.map((m) => {
    const waits = v.want?.key === m.key;
    const does = waits ? (targets.launch.next?.key === m.key ? t('chats.starts_next') : t('chats.starting_short')) : stopped() ? th('chats.start_stop_short', { running: stopped() }) : t('chats.start_short');
    return row({ action: 'chat-start', data: `data-key="${esc(m.key)}"`, on: waits, name: m.name, sub: [esc(m.quant), fmtGb(m.size)].filter(Boolean).join(' · '), does, icon: waits ? '' : 'start' });
  }).join('');
}
function serviceHtml(v) {
  const { service } = targets, target = targets.targetOf(v), here = target?.kind === 'service' && targets.fits(target) && !v.want;
  if (service.state === 'unsupported') return `<p class="t-meta">${t('chats.cloud_windows_only')}</p>`;
  if (service.state === 'unknown') return `<p class="t-meta">${t('chats.reading_service')}</p>`;
  const edit = (label, icon) => `<button type="button" class="btn btn-ghost sm" data-action="chat-service-edit">${ico(icon, true)}<span>${label}</span></button>`;
  if (service.state === 'none') return `<p class="t-meta">${t('chats.cloud_none')}</p>${edit(t('chats.add_service'), 'plus')}`;
  if (service.state === 'failed') return `<p class="t-meta">${t('msg.chat_service_unreadable.what')}</p>${edit(t('chats.edit_service'), 'edit')}`;
  const model = here ? target.model : service.model;
  const words = P.model.trim().toLowerCase(), all = service.models || [];
  const list = all.filter((id) => id !== model && (!words || id.toLowerCase().includes(words)));
  const found = !service.models ? '' : !all.length ? `<p class="t-meta" role="status">${t('chats.cloud_no_models')}</p>`
    : `<div class="chat-model-list" role="group" aria-label="${ta('chats.cloud_models')}">${list.slice(0, LISTED).map((id) => row({ action: 'chat-pick-service', data: `data-model="${esc(id)}"`, name: id })).join('') || `<p class="t-meta" role="status">${t('chats.no_model_match')}</p>`}${list.length > LISTED ? `<p class="t-meta">${t('chats.more_models', { count: list.length - LISTED })}</p>` : ''}</div>`;
  const name = ta(service.models?.length ? 'chats.find_or_type_model' : 'chats.other_model_name');
  const failed = service.listError ? errParts(service.listError) : null;
  return `${row({ action: 'chat-pick-service', data: `data-model="${esc(model)}"`, on: here, name: model, sub: `<bdi>${esc(service.host)}</bdi>${service.open ? ` · ${t('chats.not_encrypted')}` : ''}` })}
    <div class="chat-model-other"><input class="input" id="chat-model-name" data-keep autocomplete="off" spellcheck="false" maxlength="200" placeholder="${name}" aria-label="${name}">
      <button type="button" class="btn btn-outline sm" data-action="chat-model-use">${t('chats.use_model')}</button></div>
    <div class="chips"><button type="button" class="btn btn-ghost sm" data-action="chat-models-list"${service.listing ? ' disabled' : ''}>${ico('refresh', true)}<span>${service.listing ? t('chats.listing_models') : t('chats.list_models')}</span></button>${edit(t('chats.edit_service'), 'edit')}</div>
    ${failed ? `<p class="t-meta" role="alert">${esc(failed.what)}. ${esc(failed.why)}</p>` : ''}${found}`;
}
function html(v) {
  const many = targets.downloaded().length > MANY;
  return `<div>${many ? `<div class="chat-search"><span class="si">${ico('search', true)}</span><input class="input" type="search" id="chat-model-find" data-keep autocomplete="off" spellcheck="false" placeholder="${ta('chats.find_model')}" aria-label="${ta('chats.find_model')}"></div>` : ''}
    ${group('running', t('chats.models_running'), runningHtml(v))}${group('downloaded', t('chats.models_downloaded'), downloadedHtml(v))}${group('cloud', t('chats.models_cloud'), serviceHtml(v))}</div>`;
}

export function openPicker(b) {
  Object.assign(P, { open: true, find: '', model: '' });
  openBeside(box(), b, html(S.chat));
}
// a press that leads to another page leaves nothing open behind it
document.addEventListener('click', (e) => { if (e.target?.closest?.('#chat-models [data-action="goto"]')) closePicker(); });
export function closePicker() { try { box()?.hidePopover?.(); } catch { /* it was closed */ } }
/** The panel follows what happens while it is open. What is typed in it, and the focus, stay. */
export function drawPicker() {
  const b = box();
  if (P.open && b?.firstElementChild) morph(b.firstElementChild, parseHtml(html(S.chat)).firstElementChild);
}

export const actions = {
  'chat-models'(b) { openPicker(b); },
  'chat-pick-running'() { closePicker(); return targets.pickRunning(S.chat); },
  'chat-pick-service'(b) { closePicker(); return targets.pickService(S.chat, b.dataset.model); },
  'chat-model-use'() { useTyped(); },
  'chat-start'(b) {
    const m = targets.downloaded().find((x) => x.key === b.dataset.key);
    closePicker();
    if (m) targets.start(S.chat, m);
  },
  'chat-models-list'() { return targets.listModels(S.chat); },
};
function useTyped() {
  const name = $('#chat-model-name')?.value.trim();
  if (!name) { $('#chat-model-name')?.focus(); return; }
  closePicker();
  void targets.pickService(S.chat, name);
}
export function onInput(e) {
  if (e.target?.id === 'chat-model-find') { P.find = e.target.value; drawPicker(); }
  if (e.target?.id === 'chat-model-name') { P.model = e.target.value; if (targets.service.models) drawPicker(); }
}
export function onKey(e) {
  if (!e.target?.closest?.('#chat-models') || composing(e)) return;
  if (e.key === 'Enter' && e.target.id === 'chat-model-name') { e.preventDefault(); useTyped(); return; }
  const by = { ArrowDown: 1, ArrowUp: -1 }[e.key];
  if (!by) return;
  const all = [...box().querySelectorAll('button, input')].filter((n) => !n.disabled), next = all[all.indexOf(e.target) + by];
  e.preventDefault();
  next?.focus();
}
