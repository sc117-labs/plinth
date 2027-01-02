// 运行管理 (Instances, 0.1.9): the instance definitions the desktop host keeps under `<library>/instances`, one row
// each — alias, the engine build it runs, its model, its state and the port it serves — with start, stop, restart and
// the run folder's own log. The list is read when the page opens and again after every operation: the answer is the
// state after the operation, never a promise. Creating and removing definitions is the next slice (the CLI writes them
// today, `plinth instance create`), so this page never fakes a form for it.
import { $, esc, ico, toast, bad, applyVars, hint, gatewayBase, ENGINE_NAME, ENGINE_BADGE, ENGINE_ICON, infoButton, infoLine, tabBar, errorBlock, openDlg, closeDlg, go, redrawKeepFocus } from '../util.js';
import { S, loadInstances, loadInstanceLogs, instancesScopeToken, refresh, invalidateInstancesScope } from '../store.js';
import { sameLibrary } from '../libroot.js';
import { api } from '../api.js';
import { t, raw, th, msgText } from '../i18n.js';
import { foldMore, PRESET_NAME } from '../hub.js';
import { parseExtraArgs, formatExtraArgs } from '../extraargs.js';
import { gatewayErrorHtml } from './logs.js';

const el = () => $('[data-view=instances]');
/** The launch-settings dialog: one alias open at a time, its unsaved edits, and the last applied
 *  change so "Undo" can put every previous explicit value back through the same update command. */
const L = { alias: '', open: false, busy: false, error: null, notice: '', undo: null, draft: {}, scope: null, seq: 0 };
// The native `close` event does not bubble, so listen in the capture phase. Esc / backdrop close clears the
// dialog state too: a background list refresh never redraws a closed dialog and a pending save cannot write
// into the next dialog opened for another instance.
document.addEventListener?.('close', (e) => {
  if (e.target?.id === 'dlg-instance-launch') {
    L.seq += 1;
    L.open = false; L.alias = ''; L.draft = {}; L.undo = null; L.notice = ''; L.error = null;
  }
}, true);

/** One colour, one glyph and one word per runner state (`RunnerState` in plinth-engines). `unknown` is a `<alias>.json`
 *  that cannot be used: the store lists it in place instead of hiding it (§1.5). */
const STATE = {
  running: ['sage', 'start', 'instances.state_running'],
  starting: ['sand', 'clock', 'instances.state_starting'],
  stopping: ['sand', 'clock', 'instances.state_stopping'],
  failed: ['rose', 'warning', 'instances.state_failed'],
  stopped: ['mist', 'stop', 'instances.state_stopped'],
  unknown: ['rose', 'error', 'instances.state_unknown'],
};
const stateOf = (row) => (STATE[row.state] ? row.state : 'unknown');
/** A record that published its port: the only state in which the alias is reachable over `/v1`. */
const serving = (row) => row.state === 'running' && !!row.published;
const changing = (row) => row.state === 'starting' || row.state === 'stopping';
/** A record that follows the engine's active build at every start (`EngineRef::follow_active`). It is written with
 *  the all-null build triple, so it is a valid selection, not a missing one (§1.2). */
const followsActive = (row) => row.definition?.engine?.follow_active === true;
/** A valid definition with no engine build selected yet (§1.2: `version`/`backend`/`build_dir` are null together and
 *  `follow_active` is not set; mirrors `EngineRef::no_build_note()`). */
const noBuild = (row) => !!row.definition && !row.definition.engine?.build_dir && !followsActive(row);

/** What an operation may be run on. `aria-disabled` keeps the button focusable, so pressing it says why (main.js). */
const canStart = (row) => !!row.definition && !noBuild(row) && ['stopped', 'failed'].includes(stateOf(row));
const canStop = (row) => !!row.definition && ['running', 'starting'].includes(stateOf(row));
const canRestart = (row) => !!row.definition && !noBuild(row) && !changing(row);
/** A build pin can only change while the instance holds no live process (the registry refuses otherwise). */
const canChangeBuild = (row) => !S.instances.busy && ['stopped', 'failed'].includes(stateOf(row));
/** A launch setting can only change while the instance holds no live process. */
const canEditLaunch = (row) => !L.busy && ['stopped', 'failed'].includes(stateOf(row));

/** What each launch field is called in the current language (unknown tuning keys keep their own name). */
function fieldLabel(key) {
  const fixed = {
    preset: 'params.preset', context: 'params.context', devices: 'params.devices',
    gpu_layers: 'params.gpu_layers', n_cpu_moe: 'params.cpu_moe', cache_type: 'params.cache_type',
    flash_attn: 'params.flash_attn', batch_size: 'params.batch', threads: 'params.threads',
    embedding: 'params.embedding', mtp: 'instances.field_mtp', extra_args: 'params.extra_args',
  };
  if (fixed[key]) return t(fixed[key]);
  if (key.startsWith('tuning.')) {
    const k = key.slice('tuning.'.length);
    const tuning = {
      parallel: 'params.parallel', prefill: 'params.prefill', resident_experts: 'params.resident_experts',
      resident_budget_gib: 'params.resident_budget', checkpoint_pool_mib: 'params.field.checkpoint_pool_mib',
      fit_max_tokens: 'params.field.fit_max_tokens', spec: 'params.field.spec', projector_on_cpu: 'params.projector_on_cpu',
      drafting: 'params.field.drafting', yarn_target: 'params.field.yarn', conversation_cache_mib: 'params.conversation_cache',
      mmap_experts: 'params.mmap_experts', vision_gpu: 'params.vision_device', vision_max_tokens: 'params.vision_max_tokens',
    };
    return tuning[k] ? t(tuning[k]) : k;
  }
  return key;
}

/** One launch value as a short readable piece of text. `null` is "not set" (the engine's own default). */
function fieldValueText(key, value) {
  if (value === null || value === undefined) return t('instances.launch_not_set');
  if (typeof value === 'boolean') return t(value ? 'instances.launch_on' : 'instances.launch_off');
  if (Array.isArray(value)) return value.length ? value.join(' ') : t('instances.launch_none');
  if (key === 'preset') return PRESET_NAME[value] || String(value);
  if (key === 'devices') return savedDevice(String(value)) || String(value);
  return String(value);
}

/** The model-default half of a row override chip, saying explicitly when the model has no default. */
function modelDefaultChipText(key, value) {
  if (value === null || value === undefined) return t('instances.launch_chip_model_unset');
  return t('instances.launch_chip_model', { value: fieldValueText(key, value) });
}

/** The source line of the model default value (where on the model page it came from). */
function modelSourceText(row) {
  const profile = row.launch_defaults?.profile;
  if (!profile) return t('instances.launch_source_default');
  if (profile === 'params-file') return t('instances.launch_source_file');
  return `${t('instances.launch_source_profile')} · ${profile}`;
}

/**
 * What each refusal says, and what the person can do about it (docs/instances-v1.md §4.6). The command answers with the
 * same coded error the `/plinth/v1/instances` route does, so the sentence is `msg.<code>` — the row here only adds the
 * next step and its button. A code the list does not name still reads (`REFUSAL.generic`), and a failure with no code at
 * all (a build without the commands, a host that was never built) reads as `instances.unavailable`.
 */
const scopeAttributes = () => `data-scope="${instancesScopeToken()}" data-library="${esc(S.instances.library || S.settings?.library_root || '')}" data-library-generation="${esc(S.instances.libraryGeneration || 0)}"`;
const REFUSAL = {
  instance_alias_conflict: { next: 'instances.next_alias_conflict', action: 'ins-reload', label: 'instances.reload', icon: 'refresh' },
  instance_running: { next: 'instances.next_running', action: 'ins-stop', label: 'common.stop', icon: 'stop' },
  instance_unknown: { next: 'instances.next_unknown', action: 'ins-reload', label: 'instances.reload', icon: 'refresh' },
  instance_unreadable: { next: 'instances.next_unreadable', action: 'ins-reload', label: 'instances.reload', icon: 'refresh' },
  instance_model_mismatch: { next: 'instances.next_model_mismatch', action: 'ins-reload', label: 'instances.reload', icon: 'refresh' },
  instance_invalid: { next: 'instances.next_invalid', action: 'choose-engine', label: 'instances.go_engines', icon: 'cpu' },
  instance_engine_unavailable: { next: 'instances.next_engine_unavailable', action: 'open-workspace', label: 'act.go_workspace', icon: 'start' },
  instance_failed: { next: 'instances.next_failed', action: 'ins-logs', label: 'common.logs', icon: 'logs' },
  instance_port_unowned: { next: 'instances.next_port_unowned', action: 'ins-start', label: 'common.start', icon: 'start' },
  generic: { next: 'instances.next_generic', action: 'ins-reload', label: 'instances.reload', icon: 'refresh' },
  unavailable: { next: 'instances.next_unavailable', action: 'ins-reload', label: 'instances.reload', icon: 'refresh' },
};

/**
 * One refusal, worded: what happened (`msg.<code>` in the current language) and the next step with its button. A coded
 * error is never printed as an object, and the `{alias}` of the record it names rides on the button that acts on it.
 */
function refusalBlock(e) {
  const code = e?.code || '';
  const r = REFUSAL[code] || (code ? REFUSAL.generic : REFUSAL.unavailable);
  // `msgText` answers with the code itself when no catalog words it: a code nobody translated reads as the page's own
  // "cannot be read here" sentence rather than as an identifier the person cannot act on.
  const said = code ? msgText(e) : '';
  const what = said && said !== code ? said : t('instances.unavailable');
  const params = e?.params || {};
  const alias = params.alias || '';
  const button = r.action
    ? `<button class="btn btn-outline sm" data-action="${r.action}"${alias ? ` data-alias="${esc(alias)}"` : ''} ${scopeAttributes()}>${ico(r.icon, true)}${esc(t(r.label))}</button>`
    : '';
  return `<div class="err-block ins-err" role="alert" data-code="${esc(code)}">${ico('error')}<div class="grow">
    <p class="t-item">${esc(what)}</p>
    <p class="t-meta">${esc(t(r.next, params))}</p>
    ${button ? `<div class="chips">${button}</div>` : ''}
  </div></div>`;
}

/** The "no build selected" record: a valid definition that has nothing to start yet, and the way to fix it. */
const noBuildBlock = () => `<div class="notice caution ins-nobuild" role="status">${ico('warning')}<div class="grow">
  <p class="t-item">${esc(t('instances.err_no_build'))}</p>
  <p class="t-meta">${esc(t('instances.next_no_build'))}</p>
  <div class="chips"><button class="btn btn-outline sm" data-action="choose-engine">${ico('cpu', true)}${esc(t('instances.go_engines'))}</button></div>
</div></div>`;

/** The address one instance serves on: the gateway's own loopback port, per alias. */
const urlOf = (row) => (row.port ? `http://127.0.0.1:${row.port}/v1` : '');

/** The engine and its version, as `engine.json` names the build the record selected. A follow-active record has no
 *  version in the file (the all-null triple): it says so and never invents the active build's version here. */
function engineLine(row) {
  const e = row.definition?.engine;
  const id = row.engine || e?.id || '';
  if (!id) return '';
  const name = ENGINE_NAME[id] || id;
  if (followsActive(row)) return `${name} · ${t('instances.engine_follows_active')}`;
  return `${name}${e?.version ? ` ${e.version}` : ''}${e?.backend ? ` · ${e.backend}` : ''}`;
}

// The stored selection belongs to the definition. It is not a measurement of the live runner.
function savedDevice(value) {
  if (typeof value !== 'string') return '';
  const choice = value.trim().toLowerCase();
  if (['', 'auto', 'all'].includes(choice)) return t('instances.saved_device_auto');
  if (['cpu', 'none'].includes(choice)) return 'CPU';
  const cards = choice.split(',').map((part) => part.trim());
  return cards.every((part) => /^\+?\d+$/.test(part)) ? `GPU ${cards.join(', ')}` : '';
}

function rowHtml(row) {
  const st = stateOf(row), [colour, icon, key] = STATE[st];
  const d = row.definition;
  const busy = !!S.instances.busy;
  const off = (ok) => (ok && !busy ? '' : ' aria-disabled="true"');
  const badge = (c, i, text) => `<span class="badge ${c} plain">${ico(i, true)}${esc(text)}</span>`;
  const engine = engineLine(row);
  const device = savedDevice(d?.launch?.devices);
  const model = d?.model?.name || row.model_alias || d?.model?.library_id || '';
  const modelAlias = row.model_alias && d?.model?.name ? `<span class="t-meta ins-model-alias">${esc(t('instances.model_alias', { model_alias: row.model_alias }))}</span>` : '';
  // Only a real stopped definition that can be started gets this hint; failed rows keep their own
  // failure line and a record without a selected build keeps its no-build guidance.
  const stoppedHint = st === 'stopped' && canStart(row) ? `<span class="t-meta ins-stopped-hint">${esc(t('instances.stopped_hint'))}</span>` : '';
  const url = serving(row) ? urlOf(row) : '';
  // A stopped instance shows the last line its engine said on the way out; a running one shows what it serves.
  const exit = row.last_exit?.line ? `<span class="t-meta ins-exit">${esc(t('instances.last_exit', { line: row.last_exit.line }))}</span>` : '';
  const launchPid = st === 'running' && Number.isSafeInteger(row.pid) && row.pid > 0 ? row.pid : null;
  const processId = launchPid === null ? '' : `<span class="t-meta ins-pid">${esc(t('instances.process_id', { pid: launchPid }))}</span>`;
  // A pinned build that is not the active one says so with its version; switching is an explicit button.
  const bs = row.build_state || {};
  const pinChip = bs.behind ? `<span class="badge sand plain ins-pin" data-role="pinned-build">${ico('pin', true)}${esc(t('instances.pinned_build', { version: bs.configured_version || bs.configured || '' }))}</span>` : '';
  const fields = row.launch_fields || [];
  const overrides = row.launch_overrides || [];
  const overrideChips = overrides.map((fieldKey) => {
    const f = fields.find((x) => x.key === fieldKey) || { key: fieldKey, effective: null, model: null };
    const key = hasExtraOverride(f) ? 'instances.launch_chip_extra' : 'instances.launch_chip';
    return `<span class="chip sand ins-launch-chip" data-field="${esc(fieldKey)}">${ico('edit', true)}${esc(t(key, { field: fieldLabel(fieldKey), value: fieldValueText(fieldKey, f.effective), model: modelDefaultChipText(fieldKey, f.model) }))}</span>`;
  }).join('');
  const activeVersion = bs.active_version || bs.active || '';
  const switchBuild = bs.behind && bs.active_build_dir
    ? `<button class="btn btn-outline sm" type="button" data-action="ins-use-build" data-alias="${esc(row.alias)}" data-build-dir="${esc(bs.active_build_dir)}" data-version="${esc(activeVersion)}" ${scopeAttributes()}${canChangeBuild(row) ? '' : ` aria-disabled="true" title="${esc(t('instances.stop_to_change_build'))}"`}>${ico('refresh', true)}${esc(t('instances.switch_to_build', { version: activeVersion }))}</button>`
    : '';
  const launchChips = overrideChips
    ? `<div class="ins-launch-row"><span class="chips ins-launch-chips">${overrideChips}</span></div>`
    : '';
  const launchActions = `<button class="btn btn-ghost sm" type="button" data-action="ins-launch" data-alias="${esc(row.alias)}" ${scopeAttributes()}${off(!!d)}>${ico('tuning', true)}${esc(t('instances.launch_settings'))}</button>${switchBuild}`;
  return `<div class="row ins-row" data-alias="${esc(row.alias)}" data-state="${st}">
    <span class="thumb th-${ENGINE_BADGE[d?.engine?.id] || 'mist'}">${ico(ENGINE_ICON[d?.engine?.id] || 'terminal')}</span>
    <span class="grow">
      <span class="t-item ins-title"><span class="ins-alias">${esc(row.alias)}</span>${badge(colour, icon, t(key))}${row.port && serving(row) ? badge('mist', 'api', t('instances.port', { port: row.port })) : ''}${pinChip}</span>
      ${engine || model ? `<span class="t-meta ins-what">${esc([engine, model].filter(Boolean).join(' · '))}</span>` : ''}
      ${stoppedHint}
      ${url ? `<span class="t-meta mono ins-serves">${esc(t('instances.serves', { url }))}</span>` : exit}
      ${noBuild(row) ? noBuildBlock() : ''}
      ${row.error ? refusalBlock({ code: 'instance_unreadable', params: { detail: row.error } }) : ''}
      ${launchChips}
      ${modelAlias || device || processId ? foldMore(`ins-${row.alias}`, `${modelAlias}${device ? `<span class="t-meta ins-what">${esc(t('instances.saved_device', { device }))}</span>` : ''}${processId}`) : ''}
    </span>
    <span class="ins-act">
      <span class="chips ins-act-main">
        <button class="btn btn-outline sm" type="button" data-action="ins-start" data-alias="${esc(row.alias)}" ${scopeAttributes()}${off(canStart(row))}>${ico('start', true)}${esc(t('common.start'))}</button>
        <button class="btn btn-outline sm" type="button" data-action="ins-stop" data-alias="${esc(row.alias)}" ${scopeAttributes()}${off(canStop(row))}>${ico('stop', true)}${esc(t('common.stop'))}</button>
        <button class="btn btn-outline sm" type="button" data-action="ins-restart" data-alias="${esc(row.alias)}" ${scopeAttributes()}${off(canRestart(row))}>${ico('restart', true)}${esc(t('instances.restart'))}</button>
        <button class="btn btn-ghost sm" type="button" data-action="ins-logs" data-alias="${esc(row.alias)}" ${scopeAttributes()}${off(!!d)}>${ico('logs', true)}${esc(t('common.logs'))}</button>
      </span>
      ${d ? `<span class="chips ins-act-launch">${launchActions}</span>` : ''}
    </span>
  </div>`;
}

function listHtml() {
  const i = S.instances;
  if (!i.loaded) return `<p class="t-meta">${t('common.reading')}</p>`;
  // A failed read must not show earlier rows/actions as if they were still the current library's answer: the refusal
  // above is the whole answer (an empty library is not shown beside it either).
  if (i.error) return '';
  if (!i.rows.length) return `<div class="empty" id="ins-empty"><p class="t-item">${t('instances.empty_title')}</p><p class="t-meta">${t('instances.empty_note')}</p>
    <div class="chips"><button class="btn btn-ghost sm" type="button" data-action="copy" data-copy="plinth instance list" data-done="${esc(t('common.copied'))}">${ico('copy', true)}${esc(t('instances.copy_cli'))}</button></div></div>`;
  const migrated = i.migration?.created
    ? `<p class="t-meta ins-migrated">${esc(th('instances.migrated', { alias: raw(esc(i.migration.alias || 'default')), backup: raw(esc(i.migration.backup_dir || t('common.none'))) }))}</p>`
    : '';
  return `<div class="ins-list">${i.rows.map(rowHtml).join('')}</div>${migrated}`;
}

/** The gateway's per-instance path as the hint spells it: the shape (`/i/<alias>/v1`), not one alias — the i18n
 *  catalogs carry `{alias}` for it because plain text there may not hold a tag-like `<alias>`. */
const ALIAS_PATH = '<alias>';

/** The header card: the address the gateway serves. With the host's routing on, every alias that answers on it; with it
 *  off (this release's default), what that one address actually serves and where the instances are reached instead —
 *  the line is never drawn as a route to these aliases. */
function apiCard() {
  const i = S.instances;
  const g = S.gateway;
  // Only a listening gateway has an address. `address` alone is not enough: while a start failed, the port belongs to
  // whatever program holds it, and neither the page nor a copy button may hand that address out as Plinth's API.
  const base = gatewayBase(g);
  const failure = g?.error
    ? `<div class="notice">${ico('warning')}<span>${gatewayErrorHtml(g.error)}</span></div>`
    : '';
  const address = base
    ? `<span class="keybox mono">${esc(base)}</span><button class="btn btn-ghost sm" type="button" data-action="copy" data-copy="${esc(base)}" data-done="${esc(t('common.copied'))}">${ico('copy', true)}${esc(t('common.copy_address'))}</button>`
    : `<span class="keybox mono" data-none="true">${esc(t('instances.api_no_gateway'))}</span>`;
  // `/v1` answers for the instances only while the host handed its registry to the gateway (the host's switch, off in
  // this release). The page says which of the two it is instead of implying the aliases are already reachable: with the
  // switch off, the alias names, the aliases' chips and the "one gateway answers for every instance" sentence are not
  // drawn beside the unified address (they would read as routing to these aliases), and the way to reach an instance
  // now — its own port — is said in one plain sentence with a hint, and no button.
  const route = i.routing
    ? `<div class="ins-kv"><p class="t-meta">${t('instances.api_aliases')}</p>${aliasList(i.rows)}</div>
    <p class="t-meta ins-routing" data-routing="on" data-routing-source="${esc(i.routingSource || 'desktop')}">${esc(t('instances.routing_on'))}</p>
    <p class="t-meta">${t('instances.api_note')}</p>`
    : `<div class="ins-routing" data-routing="off" data-routing-source="${esc(i.routingSource || 'desktop')}">
      ${base ? `<p class="t-meta ins-api-note">${esc(t('instances.api_note_off'))}</p>` : ''}
      <div class="title-info"><p class="t-meta">${esc(t('instances.routing_off'))}</p>${infoButton(t('instances.routing_off'), infoLine('info', esc(t('instances.routing_off_hint', { alias: ALIAS_PATH }))))}</div>
    </div>`;
  return `<section class="card ins-api" aria-labelledby="h-insapi">
    <header><div class="title-info"><h2 class="t-card" id="h-insapi">${t('instances.api_title')}</h2>${hint('api')}</div></header>
    ${i.refused ? refusalBlock(i.refused) : ''}
    <div class="key-row">${address}</div>
    ${failure}
    ${route}
  </section>`;
}

/** Every alias that answers on the unified address, as identifiers (an alias keeps the case it was written with). */
function aliasList(rows) {
  return rows.length
    ? `<span class="chips ins-aliases">${rows.map((r) => `<span class="ins-alias-chip mono" data-alias="${esc(r.alias)}">${esc(r.alias)}</span>`).join('')}</span>`
    : `<span class="t-meta">${t('instances.api_no_aliases')}</span>`;
}

/** The log panel of one alias: the tail of its run folder's own log, where that folder is, and the
 *  two visible entries a running or failed instance needs: the full log and the diagnostics bundle. */
function logsCard() {
  const l = S.instances.logs;
  if (!l) return '';
  const body = l.error
    ? refusalBlock(l.error)
    : l.loading
      ? `<p class="t-meta">${t('common.reading')}</p>`
      : `<div class="ins-run"><p class="t-meta">${t('instances.run_dir')}</p>${l.run_dir ? `<div class="key-row"><span class="keybox mono">${esc(l.run_dir)}</span><button class="btn btn-ghost sm" type="button" data-action="ins-reveal" data-path="${esc(l.run_dir)}" ${scopeAttributes()}>${ico('folder', true)}${esc(t('common.show_in_folder'))}</button></div>` : `<p class="t-meta">${t('instances.no_run_dir')}</p>`}</div>
        ${l.tail ? `<pre class="code ins-log" tabindex="0">${esc(l.tail)}</pre>` : `<p class="t-meta">${t('instances.logs_empty')}</p>`}`;
  return `<section class="card span-all ins-logs" id="ins-logs" aria-labelledby="h-inslogs">
    <header><h2 class="t-card" id="h-inslogs" tabindex="-1">${esc(t('instances.logs_title', { alias: l.alias }))}</h2>
      <span class="chips ins-log-actions">
        <button class="btn btn-outline sm" type="button" data-action="ins-logs-full" data-alias="${esc(l.alias)}" ${scopeAttributes()}${l.loading ? ' aria-disabled="true"' : ''}>${ico('logs', true)}${esc(t('instances.full_log'))}</button>
        <button class="btn btn-outline sm" type="button" data-action="diag-export"${l.run_dir ? ` data-run-dir="${esc(l.run_dir)}"` : ''} data-instance-alias="${esc(l.alias)}">${ico('save', true)}${esc(t('common.export_diagnostics_bundle'))}</button>
        <button class="btn btn-ghost sm" type="button" data-action="ins-logs-close" ${scopeAttributes()}>${ico('close', true)}${esc(t('common.close'))}</button>
      </span></header>
    <p class="t-meta">${esc(t('instances.logs_note'))}</p>
    ${body}
  </section>`;
}

/* ---------- launch settings: provenance, edit, use model default, undo ---------- */

function launchRow() {
  return S.instances.rows.find((r) => r.alias === L.alias) || null;
}

/** The existing explicit value of one field, as the update command takes it. */
function launchCurrentValue(field) {
  return field.instance === undefined ? null : field.instance;
}
/** Whether the saved structured value differs from the model default (older fixtures may omit the flag). */
const savedOverridden = (field) => (field.saved_overridden === undefined ? !!field.overridden : !!field.saved_overridden);
/** Whether a person's own extra argument decides this field (the launcher lets that value win). */
const hasExtraOverride = (field) => field.extra_override !== null && field.extra_override !== undefined;

/** Parses one draft input back to its JSON value. Only the field it belongs to is validated here;
 *  the backend validates the whole record again before anything is written. */
function parseDraftValue(field, raw) {
  const label = fieldLabel(field.key);
  if (field.kind === 'number') {
    const text = String(raw ?? '').trim();
    if (!text) return { ok: true, value: null };
    const n = Number(text);
    if (!Number.isFinite(n) || !Number.isInteger(n) || n < 0) return { ok: false, error: t('instances.launch_bad_number', { field: label }) };
    return { ok: true, value: n };
  }
  if (field.kind === 'tri_bool') return { ok: true, value: String(raw) === 'true' ? true : String(raw) === 'false' ? false : null };
  if (field.kind === 'bool') return { ok: true, value: String(raw) === 'true' };
  if (field.kind === 'args') {
    const parsed = parseExtraArgs(raw ?? '');
    if (parsed.error) return { ok: false, error: t(parsed.error, parsed) };
    return { ok: true, value: parsed.args };
  }
  if (field.kind === 'preset') return { ok: true, value: String(raw || 'balanced') };
  if (field.kind === 'devices') {
    const text = String(raw ?? '').trim();
    return { ok: true, value: text || 'auto' };
  }
  if (field.kind === 'cache') {
    const text = String(raw ?? '').trim();
    return { ok: true, value: text || null };
  }
  return { ok: true, value: raw };
}

function launchInputHtml(field, row) {
  const editable = !!field.editable && canEditLaunch(row);
  if (!editable) {
    return `<span class="mono ins-launch-value" data-il-value="${esc(field.key)}">${esc(fieldValueText(field.key, field.effective))}</span>`;
  }
  const key = field.key;
  const id = `il-${key.replace(/[^a-z0-9_-]/gi, '-')}`;
  const hasDraft = Object.prototype.hasOwnProperty.call(L.draft, key);
  const current = hasDraft ? L.draft[key] : null;
  const value = field.instance;
  if (field.kind === 'preset') {
    const v = hasDraft ? current : (value ?? 'balanced');
    return `<select class="input" id="${id}" data-il-field="${esc(key)}">${['balanced', 'long_context', 'low_vram'].map((k) => `<option value="${k}"${v === k ? ' selected' : ''}>${esc(PRESET_NAME[k] || k)}</option>`).join('')}</select>`;
  }
  if (field.kind === 'tri_bool') {
    const v = hasDraft ? current : (value === null || value === undefined ? '' : String(value));
    return `<select class="input" id="${id}" data-il-field="${esc(key)}"><option value=""${v === '' ? ' selected' : ''}>${esc(t('instances.launch_auto'))}</option><option value="true"${v === 'true' ? ' selected' : ''}>${esc(t('instances.launch_on'))}</option><option value="false"${v === 'false' ? ' selected' : ''}>${esc(t('instances.launch_off'))}</option></select>`;
  }
  if (field.kind === 'bool') {
    const v = hasDraft ? current : String(!!value);
    return `<select class="input" id="${id}" data-il-field="${esc(key)}"><option value="true"${v === 'true' ? ' selected' : ''}>${esc(t('instances.launch_on'))}</option><option value="false"${v === 'false' ? ' selected' : ''}>${esc(t('instances.launch_off'))}</option></select>`;
  }
  if (field.kind === 'args') {
    const v = hasDraft ? current : formatExtraArgs(value || []);
    return `<input class="input mono" id="${id}" data-il-field="${esc(key)}" value="${esc(v)}" placeholder="${esc(t('params.extra_args_why'))}" autocomplete="off" spellcheck="false">`;
  }
  if (field.kind === 'number') {
    const v = hasDraft ? current : (value == null ? '' : String(value));
    return `<input class="input mono" id="${id}" data-il-field="${esc(key)}" type="number" inputmode="numeric" min="0" value="${esc(v)}" placeholder="${esc(t('instances.launch_not_set'))}" autocomplete="off">`;
  }
  const v = hasDraft ? current : (value == null ? '' : String(value));
  const placeholder = field.kind === 'cache' || field.kind === 'devices' ? t('instances.launch_auto') : t('instances.launch_not_set');
  return `<input class="input mono" id="${id}" data-il-field="${esc(key)}" value="${esc(v)}" placeholder="${esc(placeholder)}" autocomplete="off" spellcheck="false">`;
}

function launchDialogHtml(row) {
  const fields = row.launch_fields || [];
  const editable = canEditLaunch(row);
  const overridable = fields.filter((f) => savedOverridden(f) && row.launch_defaults);
  const rows = fields.map((f) => {
    const canReset = !!row.launch_defaults && savedOverridden(f) && editable;
    const chip = `${savedOverridden(f) ? `<span class="badge sand plain ins-launch-override">${ico('edit', true)}${esc(t('instances.launch_override'))}</span>` : ''}${hasExtraOverride(f) ? `<span class="badge sand plain ins-launch-extra-override">${ico('warning', true)}${esc(t('instances.launch_extra_override'))}</span>` : ''}`;
    const extra = hasExtraOverride(f) ? `<span class="chip sand ins-launch-extra">${ico('warning', true)}${esc(t('instances.launch_extra_effective', { value: fieldValueText(f.key, f.effective) }))}</span>` : '';
    const reset = savedOverridden(f) && row.launch_defaults
      ? `<span class="ins-launch-line-actions"><button class="btn btn-outline sm" type="button" data-action="il-use-default" data-field="${esc(f.key)}"${canReset ? '' : ' aria-disabled="true"'}>${ico('reset', true)}${esc(t('instances.launch_use_default'))}</button></span>`
      : '';
    return `<div class="ins-launch-line${f.overridden ? ' is-override' : ''}" data-field="${esc(f.key)}" data-saved-override="${savedOverridden(f) ? 'true' : 'false'}">
      <span class="ins-launch-name"><span class="t-item">${esc(fieldLabel(f.key))}</span>${chip}</span>
      <span class="t-meta mono ins-launch-model" data-role="model-value" data-col="${esc(t('instances.launch_model_default'))}">${esc(fieldValueText(f.key, f.model))}</span>
      <span class="ins-launch-use" data-col="${esc(t('instances.launch_will_use'))}">${extra}${launchInputHtml(f, row)}</span>
      ${reset}
    </div>`;
  }).join('');
  const notices = [];
  if (!editable && !L.busy) notices.push(`<div class="notice ins-launch-stopped" role="status">${ico('info')}<span>${esc(t('instances.launch_stop_first'))}</span></div>`);
  if (row.launch_defaults_error) notices.push(`<div class="notice caution" role="alert">${ico('warning')}<span>${esc(t('instances.launch_model_error', { error: row.launch_defaults_error }))}</span></div>`);
  if (L.error) notices.push(`<div class="notice caution" role="alert">${ico('error')}<span>${esc(L.error)}</span></div>`);
  if (L.notice) notices.push(`<div class="notice ok-note ins-launch-undo" role="status">${ico('success')}<span class="grow">${esc(L.notice)}</span>${L.undo ? `<button class="btn btn-outline sm" type="button" data-action="il-undo"${L.busy ? ' aria-disabled="true"' : ''}>${ico('reset', true)}${esc(t('instances.launch_undo'))}</button>` : ''}</div>`);
  const canAll = editable && !!row.launch_defaults && overridable.length > 0;
  const hasDraft = Object.keys(L.draft).length > 0;
  const info = infoButton(t('instances.launch_settings'),
    `${infoLine('info', esc(t('instances.launch_intro')))}${infoLine('info', `<span data-role="model-source">${esc(t('instances.launch_source', { source: modelSourceText(row) }))}</span>`)}`);
  return `<div class="in ins-launch-dialog">
    <header class="dm-head"><div class="grow"><div class="title-info"><h2 class="t-section" id="il-t">${esc(t('instances.launch_title', { alias: row.alias }))}</h2>${info}</div></div></header>
    ${notices.join('')}
    <div class="ins-launch-table" role="group" aria-label="${esc(t('instances.launch_settings'))}">
      <div class="ins-launch-head t-meta"><span></span><span>${esc(t('instances.launch_model_default'))}</span><span>${esc(t('instances.launch_will_use'))}</span><span></span></div>
      ${rows}
    </div>
    <div class="foot">
      <button class="btn btn-ghost" type="button" data-action="il-close">${esc(t('common.close'))}</button>
      <button class="btn btn-outline" type="button" data-action="il-use-all"${canAll && !L.busy ? '' : ' aria-disabled="true"'}>${ico('reset', true)}${esc(t('instances.launch_use_all'))}</button>
      <button class="btn btn-primary" type="button" data-action="il-save"${editable && hasDraft && !L.busy ? '' : ' aria-disabled="true"'}>${ico('save', true)}${esc(t('instances.launch_save'))}</button>
    </div>
  </div>`;
}

function drawLaunchDialog() {
  if (!L.open) return;
  const dlg = document.getElementById('dlg-instance-launch');
  if (!dlg) return;
  const row = launchRow();
  if (!row) {
    dlg.innerHTML = `<div class="in"><h2 class="t-section">${esc(t('instances.launch_title', { alias: L.alias }))}</h2><p class="t-item">${esc(t('instances.unavailable'))}</p><div class="foot"><button class="btn btn-ghost" type="button" data-action="il-close">${esc(t('common.close'))}</button></div></div>`;
    return;
  }
  // A background list read can arrive while the person is already typing: keep focus and selection in
  // the same field id, and keep the draft value already shown.
  redrawKeepFocus(dlg, () => {
    dlg.innerHTML = launchDialogHtml(row);
    applyVars(dlg);
  });
}

function syncLaunchDraft() {
  const row = launchRow();
  const btn = document.querySelector('#dlg-instance-launch [data-action="il-save"]');
  if (!row || !btn) return;
  const ok = canEditLaunch(row) && Object.keys(L.draft).length > 0;
  if (ok) btn.removeAttribute('aria-disabled'); else btn.setAttribute('aria-disabled', 'true');
}

/** Applies an explicit change list to this instance through the shared update command. `undo` is the
 *  exact reverse change list kept for the Undo button; a reset never touches fields not named here. */
async function applyLaunchChanges(changes, undoChanges, notice, opts = {}) {
  if (L.busy || !L.open || L.scope !== instancesScopeToken()) return;
  const row = launchRow();
  if (!row) return;
  if (!changes.length) { toast(t('instances.launch_no_change'), 'info'); return; }
  // Bind this continuation to the exact dialog that started it: closing A and opening B while A's
  // save is pending must not put A's Undo values or draft clearing into B's dialog.
  const alias = row.alias;
  const seq = L.seq;
  const scope = instancesScopeToken();
  const sameDialog = () => L.open && L.alias === alias && L.seq === seq && L.scope === scope && scope === instancesScopeToken();
  L.busy = true; L.error = null;
  drawLaunchDialog();
  try {
    await api.instanceLaunchUpdate(alias, changes);
    if (scope !== instancesScopeToken()) return;
    if (sameDialog()) {
      if (opts.clearUndo) L.undo = null;
      else if (undoChanges && undoChanges.length) L.undo = { alias, changes: undoChanges };
      // Only the fields this write changed lose their draft; an unsaved edit to another field stays.
      for (const change of changes) delete L.draft[change.field];
      L.notice = notice || '';
      L.busy = false;
    }
    await loadInstances();
    if (sameDialog()) drawLaunchDialog();
  } catch (e) {
    if (scope !== instancesScopeToken()) return;
    if (sameDialog()) {
      L.error = e?.message || t('instances.unavailable');
      L.busy = false;
      bad(null, L.error);
      drawLaunchDialog();
    } else {
      bad(null, e?.message || t('instances.unavailable'));
    }
  } finally {
    if (sameDialog()) {
      L.busy = false;
      drawLaunchDialog();
    }
  }
}

/** Reads the draft inputs and saves only fields that really changed. */
async function saveLaunchDraft() {
  const row = launchRow();
  if (!row || L.busy || !canEditLaunch(row)) return;
  const fields = row.launch_fields || [];
  const changes = [];
  const undoChanges = [];
  for (const [key, raw] of Object.entries(L.draft)) {
    const field = fields.find((f) => f.key === key);
    if (!field || !field.editable) continue;
    const parsed = parseDraftValue(field, raw);
    if (!parsed.ok) { L.error = parsed.error; drawLaunchDialog(); return; }
    const before = launchCurrentValue(field);
    if (JSON.stringify(before) === JSON.stringify(parsed.value)) continue;
    changes.push({ field: key, value: parsed.value });
    undoChanges.push({ field: key, value: before });
  }
  if (!changes.length) { toast(t('instances.launch_no_change'), 'info'); return; }
  await applyLaunchChanges(changes, undoChanges, t('instances.launch_saved_changes', { count: changes.length }));
}


export function render() {
  el().innerHTML = `
    <div class="page-head">
      <div><h1 class="t-display" id="h-instances" tabindex="-1">${t('common.studio')}</h1>
        <p class="t-meta">${t('instances.intro')}</p></div>
    </div>
    ${tabBar('workspace')}
    <div class="stack instances-page">
      ${apiCard()}
      <section class="card" aria-labelledby="h-inslist">
        <header><h2 class="t-card" id="h-inslist">${t('instances.list_title')}</h2><button class="btn btn-primary sm" type="button" data-action="ins-new">${ico('plus', true)}${t('instances.new_setup')}</button></header>
        ${S.instances.opError ? refusalBlock(S.instances.opError) : ''}
        ${S.instances.error ? refusalBlock(S.instances.error) : ''}
        ${S.instances.busy ? `<p class="t-meta ins-busy" role="status">${esc(t('instances.busy', { alias: S.instances.busy.alias }))}</p>` : ''}
        ${listHtml()}
      </section>
      ${logsCard()}
    </div>`;
  // The launch dialog lives outside the list so a background list refresh can redraw it in place.
  const dlg = document.getElementById('dlg-instance-launch');
  if (dlg && L.open) drawLaunchDialog();
  applyVars(el());
  // The list is read when the page opens, not on boot: a build whose host is not up yet still shows its shell.
  if (!S.instances.loaded && !S.instances.reading) load();
}

function load() {
  // loadInstances owns the loading flag so a superseded read cannot clear a newer one.
  loadInstances()
    .catch(() => { /* loadInstances keeps the failure in S.instances.error; the page words it */ });
}

/** Anything else that changed: the definitions, their logs, or the gateway address the header shows. */
export function update(what) {
  if (what === 'instances' || what === 'refresh' || what === 'instlogs' || what === 'gateway') render();
}

/** What the toast says when an operation settled, and the glyph it carries. */
const DONE = { start: 'instances.started', stop: 'instances.stopped', restart: 'instances.restarted' };
const CALLS = {
  start: (a, lib, gen) => api.instancesStart(a, lib, gen),
  stop: (a, lib, gen) => api.instancesStop(a, lib, gen),
  restart: (a, lib, gen) => api.instancesRestart(a, lib, gen),
};

/** One lifecycle operation, then the list read again: the row shows the state the backend reports, not the request. */
async function operate(btn, kind) {
  if (S.instances.busy || !CALLS[kind]) return;
  const alias = btn?.dataset.alias;
  if (!alias) return;
  const renderedScope = btn?.dataset?.scope;
  const scope = instancesScopeToken();
  const sameScope = () => scope === instancesScopeToken() && renderedScope === String(scope);
  const library = btn?.dataset?.library || '';
  const renderedGeneration = btn?.dataset?.libraryGeneration;
  const generation = renderedGeneration !== undefined && renderedGeneration !== '' ? Number(renderedGeneration) : null;
  const rowCurrent = () => {
    if (!S.instances.loaded || S.instances.error || !S.instances.rows.some((r) => r.alias === alias)) return false;
    const listed = S.instances.library || '';
    if (library && (!listed || !sameLibrary(library, listed))) return false;
    const currentGeneration = Number(S.instances.libraryGeneration || 0);
    if (generation !== null && Number.isFinite(generation)) {
      if (currentGeneration && generation !== currentGeneration) return false;
      const settingsGeneration = Number(S.settings?.library_generation || 0);
      if (settingsGeneration && generation !== settingsGeneration) return false;
    }
    return true;
  };
  const reload = async () => {
    await refresh(['settings']).catch(() => {});
    await loadInstances().catch(() => {});
    render();
  };
  if (!sameScope() || !rowCurrent()) {
    // A button from an earlier library/generation (or a row that is no longer current) is never dispatched; only
    // reconcile the page with the backend. Not awaited, so a click on a stale DOM node always settles.
    void reload();
    return;
  }
  S.instances.busy = { alias, op: kind };
  S.instances.opError = null;
  render();
  try {
    // Re-check immediately before the actual dispatch: an action held across an async confirmation or a library switch
    // must not reach a new library's same-alias instance.
    if (!sameScope() || !rowCurrent()) { void reload(); return; }
    await CALLS[kind](alias, library || undefined, generation || undefined);
    if (scope !== instancesScopeToken()) return;
    toast(t(DONE[kind], { alias }), kind === 'stop' ? 'stop' : 'start');
    await loadInstances();
  } catch (e) {
    if (e?.code === 'instance_scope_changed') {
      if (scope !== instancesScopeToken()) return await reload();
      invalidateInstancesScope();
      return await reload();
    }
    if (scope !== instancesScopeToken()) return;
    // The refusal stays on the page (with its next step) until the person acts again; the list is re-read anyway, so
    // the row shows the state the operation left behind.
    S.instances.opError = e.coded || { code: null };
    bad(null, e.coded ? e.message : t('instances.unavailable'));
    await loadInstances();
  } finally {
    if (scope === instancesScopeToken()) {
      S.instances.busy = null;
      render();
    }
  }
}

/* ---------- new model setup ---------- */
/** Model files a setup can name: one per model (the first part of a split one), never a companion. The library's
 *  own role (`file_kind` in real/library.rs) tells a model from a projector, draft layer or PLE table. */
const modelFiles = () => S.library.flatMap((l) => (l.files || [])
  .filter((f) => (f.kind || 'model') === 'model' && !/-(?!00001-)\d{5}-of-\d{5}\./.test(f.name))
  .map((f) => ({ id: f.id, label: `${l.name} · ${f.name}`, engine: l.engine })));

function setupDialog() {
  const models = modelFiles();
  const engines = S.engines.filter((e) => e.installed);
  const head = `<h2 class="t-section" id="h-setup">${t('instances.new_setup')}</h2>`;
  const cancel = `<button class="btn btn-ghost" type="button" data-action="dlg-close" data-dlg="dlg-setup">${t('common.cancel')}</button>`;
  if (!models.length || !engines.length) {
    const [text, action, label] = models.length ? ['instances.err_no_build', 'choose-engine', 'instances.go_engines'] : ['instances.setup_no_model', 'choose-file', 'common.choose_a_model'];
    return `<div class="in">${head}<p class="t-item">${t(text)}</p><div class="foot">${cancel}<button class="btn btn-primary" type="button" data-action="ins-setup-go" data-to="${action}">${t(label)}</button></div></div>`;
  }
  const option = (value, label, chosen) => `<option value="${esc(value)}"${chosen ? ' selected' : ''}>${esc(label)}</option>`;
  return `<div class="in">${head}
    <div class="field"><label for="setup-model">${t('instances.setup_model')}</label><select class="input" id="setup-model">${models.map((m) => option(m.id, m.label)).join('')}</select></div>
    <div class="field"><label for="setup-engine">${t('common.engine')}</label><select class="input" id="setup-engine">${engines.map((e) => option(e.id, ENGINE_NAME[e.id] || e.name, e.id === models[0].engine)).join('')}</select></div>
    <div class="field"><label for="setup-name">${t('instances.setup_name')}</label><input class="input" id="setup-name" autocomplete="off" spellcheck="false" placeholder="coder"></div>
    <details><summary>${t('tuning.engine_options')}</summary><div class="field"><label for="setup-context">${t('instances.setup_context')}</label><input class="input mono" id="setup-context" type="number" min="1" inputmode="numeric"></div></details>
    <div id="setup-error"></div>
    <div class="foot">${cancel}<button class="btn btn-primary" type="button" data-action="ins-save">${t('instances.setup_create')}</button></div>
  </div>`;
}

async function saveSetup(button) {
  const dlg = document.getElementById('dlg-setup');
  const value = (id) => dlg.querySelector(`#${id}`)?.value.trim() || '';
  const name = value('setup-name');
  if (!name) { dlg.querySelector('#setup-name').focus(); return; }
  button.disabled = true;
  try {
    // The backend builds the record by the command line's rules and its refusal is shown as it says it.
    await api.instanceNew({ name, model: value('setup-model'), engine: value('setup-engine'), context: Number(value('setup-context')) || null });
  } catch (e) {
    button.disabled = false;
    dlg.querySelector('#setup-error').innerHTML = errorBlock(e);
    return;
  }
  closeDlg(dlg);
  toast(t('instances.setup_done', { alias: name }), 'success');
  await loadInstances().catch(() => {});
}

/** Keeps the dialog's draft in step with its inputs; only changed keys are sent on Save. */
function captureLaunchDraft(e) {
  const target = e?.target;
  const box = target?.closest?.('[data-il-field]');
  if (!box || !L.open || !target.closest?.('#dlg-instance-launch')) return;
  L.draft[box.dataset.ilField] = box.value;
  syncLaunchDraft();
}
export function onInput(e) { captureLaunchDraft(e); }
export function onChange(e) { captureLaunchDraft(e); }

export const actions = {
  'ins-new'() {
    const dlg = document.getElementById('dlg-setup');
    dlg.innerHTML = setupDialog();
    openDlg(dlg);
  },
  'ins-save'(b) { return saveSetup(b); },
  'ins-setup-go'(b) {
    closeDlg(document.getElementById('dlg-setup'));
    go(b.dataset.to === 'choose-engine' ? 'engines' : modelFiles().length ? 'models/downloaded' : 'models/find');
  },
  // The page is its own reader: nothing else refreshes the definitions, so every operation ends by reading them again.
  async 'ins-reload'() { S.instances.opError = null; await loadInstances(); render(); },
  'ins-start'(b) { return operate(b, 'start'); },
  'ins-stop'(b) { return operate(b, 'stop'); },
  'ins-restart'(b) { return operate(b, 'restart'); },
  async 'ins-launch'(b) {
    const alias = b?.dataset.alias;
    if (!alias) return;
    const scope = instancesScopeToken();
    if (b?.dataset?.scope !== String(scope)) return;
    const row = S.instances.rows.find((r) => r.alias === alias);
    if (!row || !row.definition) return;
    L.seq += 1;
    const seq = L.seq;
    L.alias = alias; L.open = true; L.scope = scope;
    L.busy = false; L.error = null; L.notice = ''; L.undo = null; L.draft = {};
    const dlg = document.getElementById('dlg-instance-launch');
    drawLaunchDialog();
    openDlg(dlg);
    // The model page may have saved new defaults while this page stayed open: read them before deciding.
    loadInstances()
      .then(() => { if (L.open && L.alias === alias && L.seq === seq && L.scope === scope && scope === instancesScopeToken()) drawLaunchDialog(); })
      .catch(() => { /* keep the row we already have; the dialog words a missing model default itself */ });
  },
  'il-close'() {
    L.seq += 1;
    L.open = false; L.alias = ''; L.draft = {}; L.undo = null; L.notice = ''; L.error = null;
    closeDlg(document.getElementById('dlg-instance-launch'));
  },
  async 'il-use-default'(b) {
    const fieldKey = b?.dataset.field;
    const row = launchRow();
    if (!fieldKey || !row || L.busy || L.scope !== instancesScopeToken()) return;
    const field = (row.launch_fields || []).find((f) => f.key === fieldKey);
    if (!field || !row.launch_defaults || !field.overridden || !canEditLaunch(row)) return;
    const value = field.model === undefined ? null : field.model;
    const before = launchCurrentValue(field);
    const note = hasExtraOverride(field)
      ? t('instances.launch_reset_extra_still', { value: fieldValueText(fieldKey, field.extra_override) })
      : t('instances.launch_reset_one', { field: fieldLabel(fieldKey) });
    await applyLaunchChanges([{ field: fieldKey, value }], [{ field: fieldKey, value: before }], note);
  },
  async 'il-use-all'() {
    const row = launchRow();
    if (!row || L.busy || L.scope !== instancesScopeToken() || !row.launch_defaults || !canEditLaunch(row)) return;
    const allFields = row.launch_fields || [];
    const fields = allFields.filter((f) => savedOverridden(f));
    const changes = [];
    const undoChanges = [];
    for (const f of fields) {
      const value = f.model === undefined ? null : f.model;
      changes.push({ field: f.key, value });
      undoChanges.push({ field: f.key, value: launchCurrentValue(f) });
    }
    if (!changes.length) { toast(t('instances.launch_no_change'), 'info'); return; }
    const note = allFields.some(hasExtraOverride)
      ? t('instances.launch_reset_all_extra')
      : t('instances.launch_reset_all', { count: changes.length });
    await applyLaunchChanges(changes, undoChanges, note);
  },
  async 'il-undo'() {
    const undo = L.undo;
    if (L.busy || !undo || L.scope !== instancesScopeToken() || (undo.alias && undo.alias !== L.alias)) return;
    // The undo record stays until the write succeeds, so a refused Undo (for example the instance
    // started elsewhere) can be retried after stopping it.
    await applyLaunchChanges(undo.changes, null, t('instances.launch_undo_done'), { clearUndo: true });
  },
  async 'il-save'() { return saveLaunchDraft(); },
  async 'ins-use-build'(b) {
    const alias = b?.dataset.alias, buildDir = b?.dataset.buildDir, version = b?.dataset.version;
    if (!alias || !buildDir) return;
    const scope = instancesScopeToken();
    if (b?.dataset?.scope !== String(scope)) return;
    const row = S.instances.rows.find((r) => r.alias === alias);
    if (!row || !row.definition || S.instances.busy || !canChangeBuild(row)) return;
    S.instances.busy = { alias, op: 'build' };
    S.instances.opError = null;
    render();
    try {
      await api.instanceSetEngine(alias, buildDir, false);
      if (scope !== instancesScopeToken()) return;
      toast(t('instances.build_switched', { version: version || buildDir }), 'success');
      await loadInstances();
    } catch (e) {
      if (scope !== instancesScopeToken()) return;
      S.instances.opError = e.coded || { code: null };
      bad(null, e.coded ? e.message : t('instances.unavailable'));
      await loadInstances();
    } finally {
      if (scope === instancesScopeToken()) {
        S.instances.busy = null;
        render();
        if (L.open) drawLaunchDialog();
      }
    }
  },
  async 'ins-logs-full'(b) {
    const alias = b?.dataset.alias;
    const l = S.instances.logs;
    if (!alias || !l || l.alias !== alias) return;
    const scope = instancesScopeToken();
    if (b?.dataset?.scope !== String(scope)) return;
    S.instances.logs = { ...l, loading: true };
    render();
    await loadInstanceLogs(alias, 10000);
    if (scope !== instancesScopeToken()) return;
    render();
  },
  async 'ins-logs'(b) {
    const alias = b?.dataset.alias;
    if (!alias) return;
    const scope = instancesScopeToken();
    const renderedScope = b?.dataset?.scope;
    if (renderedScope !== String(scope)) return;
    S.instances.logs = { alias, loading: true, tail: '', run_dir: null, error: null };
    render();
    await loadInstanceLogs(alias);
    if (scope !== instancesScopeToken()) return;
    render();
    document.getElementById('h-inslogs')?.focus({ preventScroll: true });
    // the log card sits below the list; without this a click on Logs shows nothing in a short window
    document.getElementById('ins-logs')?.scrollIntoView?.({ block: 'nearest' });
  },
  'ins-logs-close'(b) {
    const scope = instancesScopeToken();
    const renderedScope = b?.dataset?.scope;
    if (renderedScope !== String(scope)) return;
    S.instances.logs = null;
    render();
  },
  async 'ins-reveal'(b) {
    const scope = instancesScopeToken();
    const renderedScope = b?.dataset?.scope;
    if (renderedScope !== String(scope)) return;
    try { await api.reveal(b.dataset.path); } catch (e) { bad(b, e.coded ? e.message : t('instances.unavailable')); }
  },
};
