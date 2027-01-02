// The only bridge to Rust. Command and event names follow docs/adr/0002-release-architecture.md.
// Every command takes one `req` object (or nothing), so wrappers pass { req }.
import { parseCoded, t } from './i18n.js';
import { errParts } from './util.js';
const T = window.__TAURI__;
export const inTauri = !!T?.core;

/**
 * A failed command. The backend sends a JSON string { code, params, cause? } (or, for an error the UI shows as a block,
 * { code, params, next:[{key, action}] }); `message` is worded in the current language each time it is read.
 */
export class ApiError extends Error {
  constructor(raw) {
    super();
    this.raw = raw;
    const c = parseCoded(raw);
    if (c) { this.code = c.code; this.params = c.params || {}; this.cause = c.cause || null; this.next = c.next || []; }
  }
  get message() {
    if (!this.code) return String(this.raw);
    const p = errParts(this);
    return p.why ? p.what.replace(/[。.]$/, '') + t('sep.sentence') + p.why : p.what;
  }
  /** The { code, params, cause, next } of the failure, for errorBlock and the issue prefill. */
  get coded() { return this.code ? { code: this.code, params: this.params, cause: this.cause, next: this.next } : null; }
}

async function call(cmd, req) {
  try {
    return await T.core.invoke(cmd, req === undefined ? {} : { req });
  } catch (e) {
    throw new ApiError(typeof e === 'string' ? e : e?.message || String(e));
  }
}

export const listen = (event, fn) => T.event.listen(event, (e) => fn(e.payload));

// A save or a removal is told twice, before and after, with the same `op`: who began it is known by that. The second event has what the
// backend has saved as `profile` (null after a removal), or `failed`: then the write may have taken effect all the same.
export const byokChanges = new EventTarget();
async function mutateByok(cmd, req) {
  const op = {}, tell = (more) => byokChanges.dispatchEvent(Object.assign(new Event('change'), { op }, more));
  tell({ begins: true });
  try {
    const profile = await call(cmd, req);
    tell({ profile: profile ?? null });
    return profile;
  } catch (e) { tell({ failed: true }); throw e; }
}

export const api = {
  hardware: () => call('hardware_profile'),
  search: (query, sort = 'trending') => call('hub_search', { query, sort }),
  // One search page: { cards, next, has_more }. `cursor` is the opaque `next` of the page before.
  searchPage: (query, sort = 'trending', cursor = null) => call('hub_search_page', { query, sort, ...(cursor ? { cursor } : {}) }),
  probe: (repo, revision, source = null, file = null, library_id = null) => call('hub_probe', { repo, revision, source, file, ...(library_id ? { library_id } : {}) }),
  compat: (repo, file) => call('hub_compat', { repo, file }),
  starters: (vram_gb) => call('catalog_starters', { vram_gb: vram_gb ?? null }),
  library: () => call('library_list'),
  lastGood: (req) => call('last_good_config', req),
  importFolder: (path, confirm = false, only = [], replace = false, shared_bindings = []) => call('library_import_folder', { path, confirm, only, replace, ...(shared_bindings && shared_bindings.length ? { shared_bindings } : {}) }),
  pickFolder: () => call('pick_folder'),
  pickPleFile: () => call('pick_ple_file'),
  setModelSettings: (model, settings) => call('model_settings_set', { model, ...settings }),
  removePlan: (id, delete_source = false) => call('library_remove_plan', { id, delete_source }),
  removeModel: (id, delete_source = false, sources = []) => call('library_remove', { id, delete_source, sources }),
  downloadStart: (repo, file, engine, library_root, confirm = false, source = null, revision = null, smart_source_commit, download_projector = false, library_id = null, build = null) => call('download_start', { ...(smart_source_commit ? { smart_source_commit } : {}), ...(download_projector ? { download_projector: true } : {}), ...(library_id ? { library_id } : {}), ...(build ? { build } : {}), repo, file, engine, library_root, confirm, ...(revision ? { revision } : {}), ...(source ? { source } : {}) }),
  downloadPause: (task_id, paused) => call('download_pause', { task_id, paused }),
  downloadCancel: (task_id) => call('download_cancel', { task_id }),
  // The prepare / download runs still going (issue #130): a reloaded page binds to one again instead of losing it.
  taskActive: () => call('task_active'),
  retryPlan: (task_id) => call('download_retry_plan', { task_id }),
  clearDownloadHistory: () => call('download_history_clear'),
  engines: () => call('engine_list'),
  engineScanList: () => call('engine_scan_list'),
  engineScanAdd: (path) => call('engine_scan_add', { path }),
  engineScanRemove: (path) => call('engine_scan_remove', { path }),
  enginePreviewDescription: (description, format) => call('engine_preview_description', { description, format }),
  engineUseFound: (engine, root, pick_sample = false, health_only = false, exe = null) => call('engine_use_found', { engine, root, pick_sample, health_only, exe }),
  engineInstall: (engine, confirm = false) => call('engine_install', { engine, confirm }),
  engineInstallPlan: (engine) => call('engine_install_plan', { engine }),
  // The explicit official-folder check of a Basalt release folder (issue #281 follow-up 2). `engineOfficialOffer` fetches
  // nothing; `engineOfficialVerify` runs only with the confirmation block the offer answered, and the run reports on
  // `official://state`.
  engineOfficialOffer: (engine, root, release = '', pkg = '') => call('engine_official_offer', { engine, root, release: release || null, package: pkg || null }),
  engineOfficialVerify: (engine, root, release, pkg, confirmed) => call('engine_official_verify', { engine, root, release: release || null, package: pkg || null, confirmed }),
  engineOfficialCancel: (task_id) => call('engine_official_cancel', { task_id }),
  pickOfficialPackage: () => call('pick_official_package'),
  engineUpdatesCheck: (refresh = false) => call('engine_updates_check', { refresh }),
  engineUpdateStatus: () => call('engine_update_status'),
  engineUpdatePrepare: (engine) => call('engine_update_prepare', { engine }),
  engineUpdateRun: (engine, confirmed_generation = null, pick_sample = false) => call('engine_update_run', { engine, confirmed_generation, pick_sample }),
  engineUpdateCancel: () => call('engine_update_cancel'),
  engineRollback: (engine, confirmed_generation = null) => call('engine_rollback', { engine, confirmed_generation }),
  plan: (repo, file, engine, library_root, revision, source = null, smart_source_commit, library_id = null, build = null) => call('prepare_plan', { ...(smart_source_commit ? { smart_source_commit } : {}), ...(build ? { build } : {}), repo, file, engine, library_root, revision, ...(source ? { source } : {}), ...(library_id ? { library_id } : {}) }),
  run: (plan_id, mode = 'prepare_and_start', confirm = false) => call('prepare_run', { plan_id, mode, confirm }),
  basaltPack: (plan_id, confirm = false) => call('basalt_pack_run', { plan_id, confirm }),
  // MTP updates of a GGUF shard (item 112): cheap status, the one-time hash job, the plan, the upgrade and "Not now"
  mtpStatus: (paths) => call('mtp_status', { paths }),
  mtpCheck: (path) => call('mtp_check', { path }),
  mtpPlan: (path, in_place = false) => call('mtp_plan', { path, in_place }),
  mtpUpgrade: (path, mode, confirmed) => call('mtp_upgrade', { path, mode, confirmed }),
  mtpCancel: (task_id) => call('mtp_cancel', { task_id }),
  mtpNotNow: (digest, hide = true) => call('mtp_not_now', { digest, hide }),
  start: (repo, file, engine, preset, profile, revision, library_id = null, build = null) => call('instance_start', { repo, file, engine, preset: preset ?? null, profile: profile ?? null, revision, ...(library_id ? { library_id } : {}), ...(build ? { build } : {}) }),
  // Switch while a model runs (issue #163): the backend stops the engine, loads the chosen file and answers with the
  // start's own coded error; progress arrives as instance://state events.
  switchTo: (repo, file, engine, preset, profile, revision, library_id = null, build = null) => call('instance_switch', { repo, file, engine, preset: preset ?? null, profile: profile ?? null, revision, ...(library_id ? { library_id } : {}), ...(build ? { build } : {}) }),
  stop: () => call('instance_stop'),
  retryStop: (retry) => call('instance_retry_stop', retry),
  status: () => call('instance_status'),
  gateway: () => call('gateway_status'),
  // Plinth Live (MiniCPM-o 5.5 local pilot): loopback engine and IPC-only session bridge. No URL or port crosses IPC.
  liveStatus: () => call('live_status'),
  liveStart: (input_mode, params = {}, extra = {}) => call('live_start', { input_mode, params, ...extra }),
  liveHistoryList: () => call('live_history_list'),
  liveHistoryGet: (id) => call('live_history_get', { id }),
  liveHistoryDelete: (id) => call('live_history_delete', { id }),
  liveStop: () => call('live_stop'),
  liveStopChoice: (keep_tasks) => call('live_stop_choice', { keep_tasks: !!keep_tasks }),
  liveTaskLine: (id, text) => call('live_task_line', { id: id || null, text }),
  liveAppendAudio: (audio_base64, video_frame = null, model_speaking = false, headphones = false, shown_token = null, voice_quiet = false, video_mode = 'none') => call('live_append_audio', { audio_base64, ...(video_frame ? { video_frame, ...(video_mode !== 'none' ? { video_mode } : {}) } : {}), ...(model_speaking ? { model_speaking: true } : {}), ...(headphones ? { headphones: true } : {}), ...(shown_token != null ? { shown_token } : {}), ...(voice_quiet ? { voice_quiet: true } : {}) }),
  liveSendText: (text, video_frame = null, typing = false, shown_token = null, video_mode = 'none') => call('live_send_text', { text, typing, ...(video_frame ? { video_frame, ...(video_mode !== 'none' ? { video_mode } : {}) } : {}), ...(shown_token != null ? { shown_token } : {}) }),
  liveSetTyping: (typing) => call('live_set_typing', { typing }),
  liveBargeIn: () => call('live_barge_in'),
  liveConfirm: (id, allow, offline_pilot = false, text = null) => call('live_confirm', { id, allow, offline_pilot, ...(text == null ? {} : { text }) }),
  liveConfirmShown: (id = null, shown_token = null) => call('live_confirm_shown', { id: id || null, ...(shown_token != null ? { shown_token } : {}) }),
  liveAgents: () => call('live_agents'),
  liveAgentConnect: (id) => call('live_agent_connect', { id }),
  liveAgentFolder: (path) => call('live_agent_folder', { path }),
  liveAgentStop: (id = null) => call('live_agent_stop', id ? { id } : undefined),
  liveAgentAccess: (mode) => call('live_agent_access', { mode }),
  liveAgentDraft: (id, text) => call('live_agent_draft', { id, text }),
  liveSetModelVariant: (variant) => call('live_set_model_variant', { variant }),
  liveModelDownload: (tier) => call('live_model_download', tier ? { tier } : undefined),
  liveSetVoice: (id) => call('live_set_voice', { id }),
  liveVoiceDownload: (id) => call('live_voice_download', { id }),
  liveSetPaths: (engine_dir, model_dir) => call('live_set_paths', { engine_dir, model_dir }),
  liveComponentStatus: () => call('live_component_status'),
  liveComponentInstall: () => call('live_component_install'),
  liveSetupStart: (tier) => call('live_setup_start', tier ? { tier } : undefined),
  liveSetupStatus: () => call('live_setup_status'),
  // The optional desktop pet: a separate transparent window that mirrors the Live avatar and sends commands back.
  petStatus: () => call('pet_status'),
  petSetVisible: (visible) => call('pet_set_visible', { visible }),
  petToggle: () => call('pet_toggle'),
  petSetAvatar: (avatar) => call('pet_set_avatar', { avatar }),
  petSetCaptions: (captions) => call('pet_set_captions', { captions }),
  petCaptionsState: () => call('pet_captions_state'),
  petSetCaptionHoles: (rects) => call('pet_set_caption_holes', { rects }),
  petSetSize: (size) => call('pet_set_size', { size }),
  petPublish: (snapshot) => call('pet_publish', { snapshot }),
  petReady: () => call('pet_ready'),
  petCommand: (action) => call('pet_command', { action }),
  petDrag: () => call('pet_drag'),
  petShowMain: (card = null) => call('pet_show_main', card ? { card } : undefined),
  petMenu: () => call('pet_menu'),
  audioHosts: () => call('audio_hosts_status'),
  audioHostStart: (req) => call('audio_host_start', req),
  audioHostStop: (req) => call('audio_host_stop', req),
  catalogRefresh: () => call('catalog_refresh'),
  byok: () => call('byok_get'),
  saveByok: (req) => mutateByok('byok_save', req),
  deleteByok: (keyRef) => mutateByok('byok_delete', { keyRef }),
  settings: () => call('settings_get'),
  setSettings: (patch) => call('settings_set', { patch }),
  // Settings → Network: the optional GitHub token for engine updates (saved only in Windows Credential Manager).
  githubTokenSave: (token) => call('github_token_save', { token }),
  githubTokenRemove: () => call('github_token_remove'),
  githubTokenTest: () => call('github_token_test'),
  // The network check (0.1.8): probes every model/engine/update source and answers the rows and a suggested order.
  // `{ timeout_ms, groups }`: the first-run check asks for a short timeout, Settings for a longer one.
  networkDiagnose: (req = {}) => call('network_diagnose', req),
  // Settings → Storage (issue #125): the known library roots, what a move would take, and the move itself
  libraryRootAdd: (path) => call('library_root_add', { path }),
  libraryRootForget: (path) => call('library_root_forget', { path }),
  libraryRootKeep: () => call('library_root_keep'),
  libraryRootAutomatic: () => call('library_root_automatic'),
  libraryRootPlan: (path) => call('library_root_plan', { path }),
  libraryRootActivate: (path, mode) => call('library_root_activate', { path, mode }),
  libraryMoveCancel: () => call('library_move_cancel'),
  libraryMoveStatus: () => call('library_move_status'),
  logs: (n = 200) => call('logs_tail', { n }),
  // The 0.1.9 instance definitions (docs/instances-v1.md §4.6): the ones under `<library>/instances`, their live state,
  // the run folder's log, and one alias' lifecycle. The plural prefix belongs to the definitions — `start`/`stop` above
  // are still the 0.1.7 workspace's single instance, whose command names this release must not move.
  instancesList: () => call('instances_list'),
  instanceNew: (req) => call('instance_new', req),
  instanceLogs: (alias, lines = 0) => call('instance_logs', { alias, lines }),
  // Lifecycle actions carry the listed library identity when the host supplies one; an older host ignores the extra
  // fields and the store's scope guard still rejects stale buttons before they reach IPC.
  instancesStart: (alias, library, libraryGeneration) => call('instances_start', { alias, ...(library ? { library } : {}), ...(libraryGeneration ? { library_generation: libraryGeneration } : {}) }),
  instancesStop: (alias, library, libraryGeneration) => call('instances_stop', { alias, ...(library ? { library } : {}), ...(libraryGeneration ? { library_generation: libraryGeneration } : {}) }),
  instancesRestart: (alias, library, libraryGeneration) => call('instances_restart', { alias, ...(library ? { library } : {}), ...(libraryGeneration ? { library_generation: libraryGeneration } : {}) }),
  instanceSetEngine: (alias, buildDir = null, followActive = false) => call('instance_set_engine', { alias, build_dir: buildDir ?? null, follow_active: !!followActive }),
  instanceLaunchUpdate: (alias, changes) => call('instance_launch_update', { alias, changes }),
  runLogs: (lines = 0, runDir = null) => call('run_logs', { lines, ...(runDir ? { run_dir: runDir } : {}) }),
  // What the composer may attach (issue #239): whether the running model can see, from the same facts the library card shows.
  chatCapabilities: () => call('chat_capabilities'),
  chatCancel: (id) => call('chat_cancel', { id }),
  // The saved conversations (README.md). The page names ids, versions, new words and files, and nothing else.
  chatsStatus: (retry = false) => call('chats_status', retry ? { retry } : {}),
  chatsCreate: (req) => call('chats_create', req),
  chatsList: (after, limit) => call('chats_list', { ...(after ? { after } : {}), limit }),
  chatsSearch: (query, after, limit) => call('chats_search', { query, ...(after ? { after } : {}), limit }),
  chatsGet: (id) => call('chats_get', { id }),
  chatsFile: (id, hash) => call('chats_file', { id, hash }),
  chatsReadOffice: (reading, name, data) => call('chats_read_office', { reading, name, data }),
  chatsStopReading: (reading) => call('chats_stop_reading', { reading }),
  chatsRename: (id, title) => call('chats_rename', { id, title }),
  chatsPin: (id, pinned) => call('chats_pin', { id, pinned }),
  chatsSetTarget: (id, target) => call('chats_set_target', { id, target }),
  chatsSetSettings: (id, settings) => call('chats_set_settings', { id, settings }),
  chatsAssistants: () => call('chats_assistants', {}),
  chatsSaveAssistants: (all) => call('chats_save_assistants', all),
  promptsGet: () => call('prompts_get', {}),
  promptsSelect: (mode, id) => call('prompts_select', { mode, id }),
  promptsSave: (req) => call('prompts_save', req),
  promptsDelete: (id) => call('prompts_delete', { id }),
  chatsCover: (image) => call('chats_cover', { image }),
  chatsDelete: (id) => call('chats_delete', { id }),
  chatsUndoDelete: (id) => call('chats_undo_delete', { id }),
  chatsSelect: (id, message) => call('chats_select', { id, message }),
  chatsSend: (req) => call('chats_send', req),
  chatsEdit: (req) => call('chats_edit', req),
  chatsRegenerate: (req) => call('chats_regenerate', req),
  chatsContinue: (req) => call('chats_continue', req),
  chatsDeleteMessage: (id, message) => call('chats_delete_message', { id, message }),
  chatsUndoDeleteMessage: (id, deletion) => call('chats_undo_delete_message', { id, deletion }),
  chatsFork: (id, message, title) => call('chats_fork', { id, message, title }),
  chatsModels: (key_ref) => call('chats_models', { key_ref }),
  chatsExport: (id, format) => call('chats_export', { id, format }),
  chatsImport: () => call('chats_import', {}),
  chatsCompact: (req) => call('chats_compact', req),
  chatsToolsGet: () => call('chats_tools_get', {}),
  chatsToolsSaveSearch: (req) => call('chats_tools_save_search', req),
  chatsToolsSaveMcp: (req) => call('chats_tools_save_mcp', req),
  chatsMcpTools: (server) => call('chats_mcp_tools', { server }),
  chatsSetTools: (req) => call('chats_set_tools', req),
  chatsToolDecide: (req) => call('chats_tool_decide', req),
  chatsToolForget: (req) => call('chats_tool_forget', req),
  chatsUndoPiChanges: (req) => call('chats_undo_pi_changes', req),
  // Local speech recognition for the chat composer: start waits for the pinned models on first use; audio chunks
  // are 16 kHz mono float32; partial text arrives on asr://partial; stop returns the final second-pass text.
  asrDictationStart: (lang) => call('asr_dictation_start', { lang }),
  asrDictationAudio: (id, data) => call('asr_dictation_audio', { id, data }),
  asrDictationStop: (id) => call('asr_dictation_stop', { id }),
  asrDictationCancel: (id) => call('asr_dictation_cancel', { id }),
  asrStatus: () => call('asr_status'),
  // The optional Pi Agent component: status, install (task progress on task://progress, cancel via download_cancel) and uninstall.
  piComponentStatus: () => call('pi_component_status'),
  piComponentInstall: () => call('pi_component_install'),
  piComponentUninstall: () => call('pi_component_uninstall'),
  // updates, housekeeping, feedback
  updateStatus: () => call('update_status'),
  updateCheck: (manual = true) => call('update_check', { manual }),
  updateDownload: (install) => call('update_download', { install }),
  // Linux packages (0.1.7): an AppImage replaces itself, a .deb is only downloaded. Absent in the demo backend.
  linuxUpdateStatus: () => call('linux_update_status'),
  linuxUpdateCheck: () => call('linux_update_check'),
  linuxUpdateDownload: () => call('linux_update_download'),
  linuxUpdateRelaunch: () => call('linux_update_relaunch'),
  linuxUpdateOpenFolder: () => call('linux_update_open_folder'),
  diagnostics: (engineLog = false) => call('diagnostics_export', { engine_log: !!engineLog }),
  diagnosticsPreview: (engineLog = false, opts = {}) => call('diagnostics_export', { engine_log: !!engineLog, preview: true, ...(opts.run_dir ? { run_dir: opts.run_dir } : {}), ...(opts.instance ? { instance: opts.instance } : {}) }),
  diagnosticsConfirm: (engineLog = false, previewId, opts = {}) => call('diagnostics_export', { engine_log: !!engineLog, preview_id: previewId, ...(opts.run_dir ? { run_dir: opts.run_dir } : {}), ...(opts.instance ? { instance: opts.instance } : {}) }),
  reveal: (path) => call('reveal_path', { path }),
  cacheScan: () => call('cache_scan'),
  cacheClean: (confirm) => call('cache_clean', { confirm }),
  hfCheck: () => call('hf_updates_check'),
  hfDismiss: (repo) => call('hf_updates_dismiss', { repo }),
  feedbackInfo: () => call('feedback_info'),
  aboutInfo: () => call('about_info'),
  cliInfo: () => call('cli_info'),
  cliSetPath: (on) => call('cli_set_path', { on }),
  openUrl: (url) => call('open_url', { url }),
  issuePrefill: (what, why, step, coded, opts = {}) => call('issue_prefill', { what, why, step, ...opts, ...(coded?.code ? { code: coded.code, params: coded.params || {} } : {}) }),
  /** `opts.preview_id` names the preview the user saw; without it nothing opens. `opts.include_logs` false leaves the log lines out. */
  issueOpen: (what, why, step, coded, opts = {}) => call('issue_open', { what, why, step, ...opts, ...(coded?.code ? { code: coded.code, params: coded.params || {} } : {}) }),
  star: (mode = 'auto') => call('github_star', { mode }),
  signinStart: (star = false) => call('github_signin_start', { star }),
  signinCancel: () => call('github_signin_cancel'),
  signout: () => call('github_signout'),
  legacyNotice: () => call('legacy_notice'),
  legacyImport: (paths) => call('legacy_import', { paths }),
  legacyDismiss: () => call('legacy_dismiss'),
  // performance monitor and remote access
  metricsSnapshot: () => call('metrics_snapshot'),
  metricsHistory: (range, model) => call('metrics_history', { range, model: model || null }),
  metricsExport: (range, model) => call('metrics_export_csv', { range, model: model || null }),
  remoteStatus: () => call('remote_status'),
  remoteKeys: () => call('remote_keys'),
  remoteEnable: (confirm) => call('remote_enable', { confirm }),
  remoteDisable: () => call('remote_disable'),
  remoteManagement: (enabled, confirm) => call('remote_management', { enabled, confirm }),
  /** The "require a key" switch of the LAN mode; turning it off needs confirm (whoever can reach it then needs no key). */
  remoteLanKey: (enabled, confirm) => call('remote_lan_key', { enabled, confirm }),
  /** A LAN access key of the person's own (0.1.9); `confirm` is required, the old key stops working at once. */
  remoteSetAccessKey: (key, confirm) => call('remote_set_access_key', { key, confirm }),
  remoteSetManagementKey: (key, confirm) => call('remote_set_management_key', { key, confirm }),
  remoteRegenerate: (which, confirm) => call('remote_regenerate', { which, confirm }),
  firewallCheck: () => call('firewall_check'),
  firewallOpen: (confirm) => call('firewall_open', { confirm }),
  // llama.cpp hub features (saved profiles, auto-load, speed test, vision, resource check): the gateway's management API,
  // through an allow-list in Rust. Answers { status, body }; hub.js turns a refusal into an Error with a plain sentence.
  hub: (method, path, body, query) => call('hub_call', { method, path, query: query || '', body: body ?? null }),
};

