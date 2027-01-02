// Plinth Live interface proof: the real ui/ in Edge with the demo backend shapes (no app, engine or model).
//   node tools/proof-live-beta.mjs <outDir> [browser channel, default msedge]
// Screenshots the Live page, its cards, the conversation record and chat composer voice input in both languages,
// light and dark, wide/narrow/short windows, and fails on console errors, CSP blocks and requested outside URLs.
import assert from 'node:assert/strict';
import { mkdirSync } from 'node:fs';
import { resolve } from 'node:path';
import { openUi } from './ui-in-edge.mjs';

const out = resolve(process.argv[2] || 'tmp/live-beta');
const channel = process.argv[3] || 'msedge';
mkdirSync(out, { recursive: true });

function seed(cfg) {
  const HOUR = 3600000;
  const baseInvoke = window.__TAURI__.core.invoke.bind(window.__TAURI__.core);
  const listen = window.__TAURI__.event.listen.bind(window.__TAURI__.event);
  const now = Date.now();
  const tiers = [
    { id: 'Q4_K_S', file: 'MiniCPM-o-5_5-FIT-Q4_K_S.gguf', bytes: 18391250208, exact: true, default: true, low_memory: false, fits: true, min_vram_gb: 8, recommended_vram_gb: 16, vram_hint: 'recommended', small_card_ram_gb: null, ram_hint_ok: null },
    { id: 'Q3_K_M', file: 'MiniCPM-o-5_5-FIT-Q3_K_M.gguf', bytes: 15503491360, exact: true, default: false, low_memory: true, fits: true, min_vram_gb: 8, recommended_vram_gb: 12, vram_hint: 'recommended', small_card_ram_gb: null, ram_hint_ok: null },
    { id: 'Q4_K_M', file: 'MiniCPM-o-5_5-FIT-Q4_K_M.gguf', bytes: 21134325024, exact: true, default: false, low_memory: false, fits: true, min_vram_gb: 10, recommended_vram_gb: 16, vram_hint: 'recommended', small_card_ram_gb: null, ram_hint_ok: null },
    { id: 'Q5_K_M', file: 'MiniCPM-o-5_5-FIT-Q5_K_M.gguf', bytes: 24567000000, exact: false, default: false, low_memory: false, fits: true, min_vram_gb: 10, recommended_vram_gb: 24, vram_hint: 'minimum', small_card_ram_gb: null, ram_hint_ok: null },
    { id: 'Q6_K', file: 'MiniCPM-o-5_5-FIT-Q6_K.gguf', bytes: 28355000000, exact: false, default: false, low_memory: false, fits: true, min_vram_gb: 12, recommended_vram_gb: 24, vram_hint: 'below_minimum', small_card_ram_gb: null, ram_hint_ok: null },
  ];
  function makeStatus(mode) {
    const engineMissing = mode === 'no-engine' || mode.startsWith('setup-');
    const installed = !engineMissing;
    const modelInstalled = mode === 'ready' || mode === 'downloading' || mode === 'pi-error';
    const piInstalled = !engineMissing && mode !== 'pi-error';
    const engineKind = window.__mockLive.engineKind || 'hybrid';
    const hybrid = engineKind === 'hybrid';
    const component = installed
      ? { installed: true, supported: true, state: 'installed', kind: engineKind, hybrid, poly_exe: hybrid ? 'F:\\Plinth\\live-engine\\bin\\strata-poly.exe' : null, bin_dir: 'F:\\Plinth\\live-engine\\bin', pinned_version: 'o5.5-93d02467', version: 'o5.5-93d02467', exe: 'F:\\Plinth\\live-engine\\bin\\llama-omni-server.exe', dir: 'F:\\Plinth\\live-engine', source: 'settings', platform: 'windows-x64', license: null, download_bytes: 0, asset: null, dev_dir_env: 'PLINTH_LIVE_ENGINE_DIR' }
      : { installed: false, supported: true, state: 'not_installed', kind: 'llama_cpp', hybrid: false, poly_exe: null, bin_dir: null, pinned_version: 'o5.5-93d02467', version: null, exe: null, dir: null, source: 'none', platform: 'windows-x64', license: null, download_bytes: 0, asset: null, dev_dir_env: 'PLINTH_LIVE_ENGINE_DIR' };
    const model = modelInstalled
      ? { installed: true, source: 'library', dir: 'F:\\Plinth\\models\\SC117\\MiniCPM-o-5_5-FIT-GGUF\\main', file: 'MiniCPM-o-5_5-FIT-Q4_K_S.gguf', model_file: 'F:\\Plinth\\models\\SC117\\MiniCPM-o-5_5-FIT-GGUF\\main\\MiniCPM-o-5_5-FIT-Q4_K_S.gguf', kind: 'fit', missing: [] }
      : { installed: false, source: 'none', dir: null, file: null, model_file: null, kind: null, missing: ['MiniCPM-o-5_5-FIT-Q4_K_S.gguf', 'FIT-Q4-Min.gguf', 'MiniCPM-o-5_5-Q4_K_M.gguf'] };
    const setupTier = window.__mockLive.tier || 'Q4_K_S';
    const setupTask = mode === 'setup-running'
      ? { task_id: 'live-setup-mock', state: 'running', tier: setupTier, step: 'engine', step_index: 2, step_total: 5, steps: ['prepare', 'engine', 'model', 'pi', 'configure'], pct: 0.42, step_pct: 0.6, bytes_done: 330000000, bytes_total: 784531297, rate_bps: 48200000, error: null, pi_failed: false, pi_error: null, updated_ms: now }
      : mode === 'setup-failed'
        ? { task_id: 'live-setup-mock', state: 'failed', step: 'engine', step_index: 2, step_total: 5, pct: 0.1, updated_ms: now, error: { code: 'live_setup_engine_failed', params: {}, detail: 'connection reset by peer' } }
        : mode === 'setup-nospace'
          ? { task_id: 'live-setup-mock', state: 'failed', step: 'prepare', step_index: 1, step_total: 1, pct: 0, updated_ms: now, error: { code: 'live_setup_no_space', params: { needed: '20.6 GB', free: '12.0 GB' } } }
          : mode === 'setup-cancelled'
            ? { task_id: 'live-setup-mock', state: 'cancelled', tier: 'Q3_K_M', step: 'model', step_index: 3, step_total: 5, pct: 0.4, updated_ms: now }
            : mode === 'pi-error'
              ? { task_id: 'live-setup-mock', state: 'done', step: 'configure', step_index: 5, step_total: 5, pct: 1, updated_ms: now, pi_failed: true, pi_error: { code: 'live_setup_pi_failed', params: {} } }
              : null;
    const engineNeeded = !installed;
    const modelNeeded = !modelInstalled;
    const piNeeded = !piInstalled;
    const piError = mode === 'pi-error' ? { code: 'live_setup_pi_failed', params: {} } : null;
    const setup = {
      needed: engineNeeded || modelNeeded || piNeeded,
      ready: installed && modelInstalled,
      engine: { needed: engineNeeded, installed, supported: true, reason: null, bytes: engineNeeded ? 784531297 : 0 },
      model: { needed: modelNeeded, installed: modelInstalled, bytes: modelNeeded ? 18391250208 : 0, exact: true, approx: false, tier: 'Q4_K_S', main_present: false },
      pi: { needed: piNeeded, installed: piInstalled, supported: true, reused: piInstalled ? 'component' : null, bytes: piNeeded ? 62104500 : 0, error: piError },
      voice: { needed: false, id: 'default', bytes: 0 },
      total_bytes: (engineNeeded ? 784531297 : 0) + (modelNeeded ? 18391250208 : 0) + (piNeeded ? 62104500 : 0),
      task: setupTask,
    };
    const downloading = mode === 'model-download'
      ? [{ repo: 'SC117/MiniCPM-o-5_5-FIT-GGUF', task_id: 'live-model-fit', status: 'running', bytes_done: 7724325000, bytes_total: 18391250208, rate_bps: 48200000, updated_ms: now }]
      : mode === 'model-download-error'
        ? [{ repo: 'SC117/MiniCPM-o-5_5-FIT-GGUF', task_id: 'live-model-fit', status: 'failed', bytes_done: 1100000000, bytes_total: 18391250208, error: 'Network error: connection reset by peer', updated_ms: now }]
        : [];
    return {
      engine: { component, kind: installed ? engineKind : 'llama_cpp', running: !!window.__mockLive.engineRunning, port: 0, pid: 0, poly_pid: null, poly_port: null, params: null, model: '' },
      model,
      model_tiers: tiers,
      voices: {
        selected: window.__mockLive.voice || 'default', default: 'default', repo: 'SC117/Plinth-Live-Voices',
        items: [
          { id: 'default', builtin: true, installed: true, bytes: 0 },
          { id: 'qingling', builtin: false, installed: false, bytes: 230032140 },
          { id: 'xiyin', builtin: false, installed: false, bytes: 302549260 },
          { id: 'lively_girl', builtin: false, installed: false, bytes: 232821260 },
          { id: 'warm_female', builtin: false, installed: false, bytes: 243977740 },
          { id: 'cool_female', builtin: false, installed: false, bytes: 280236300 },
          { id: 'calm_male', builtin: false, installed: false, bytes: 202140940 },
          { id: 'bright_male', builtin: false, installed: false, bytes: 193773580 },
          { id: 'neutral', builtin: false, installed: false, bytes: 266290700 },
        ],
      },
      session: window.__mockLive.session || null,
      defaults: {
        mode: installed ? (hybrid ? 'hybrid' : 'full_gpu') : 'full_gpu', full_gpu: true, n_cpu_moe: 26, no_mmap: false, ngl: 99, threads: 8,
        context: 65536, context_auto: true, context_choices: [16384, 32768, 65536, 131072, 262144],
        context_headroom_mib: 3980, context_cost: { fixed_mib: 63, bytes_per_token: 10714 },
        max_vram_mib: 8192, ram_experts_mib: 4096,
        gpu: { index: 0, name: 'NVIDIA GeForce RTX 5080', free_gib: 15.5, total_gib: 16 }, notes: [],
      },
      confirm_generation: 0,
      downloads: downloading,
      setup,
      cua: window.__mockLive.cua ? { supported: true, state: window.__mockLive.cua } : { supported: false, state: null },
      privacy: { loopback_only: true, audio_saved: false, frames_saved: false, logs_media: false },
    };
  }
  const history = [
    { id: 'conv-gpu', title: 'Check my graphics card and pick a model', updated_ms: now - 2 * HOUR, count: 9 },
    { id: 'conv-trip', title: 'Plan a quiet weekend near the coast', updated_ms: now - 26 * HOUR, count: 14 },
    { id: 'conv-empty', title: '', updated_ms: now - 50 * HOUR, count: 1 },
  ];
  const entries = [
    { kind: 'user', text: 'What graphics card is in this PC?', at_ms: now - 2 * HOUR + 1000 },
    { kind: 'tool', tool: 'get_hardware', text: JSON.stringify({ summary: 'NVIDIA GeForce RTX 5080 · 16 GB VRAM · 15.5 GB free · 64 GB RAM' }), at_ms: now - 2 * HOUR + 2000 },
    { kind: 'assistant', text: 'Your card is an NVIDIA GeForce RTX 5080 with 16 GB of video memory and 15.5 GB free.', at_ms: now - 2 * HOUR + 3000 },
    { kind: 'tool', tool: 'list_local_models', text: JSON.stringify({ results: [
      { name: 'Qwen3.5-9B', size_gb: 5.4 }, { name: 'Qwen3.5-27B', size_gb: 15.8 }, { name: 'Qwen2.5-Coder-14B', size_gb: 8.9 },
      { name: 'Gemma-3-12B', size_gb: 7.3 }, { name: 'MiniCPM-o 5.5', size_gb: 18.4 }, { name: 'Llama-3.3-70B', size_gb: 39.6 },
      { name: 'Mistral-Small-24B', size_gb: 14.1 },
    ] }), at_ms: now - 2 * HOUR + 4000 },
    { kind: 'confirm', status: 'confirmed', code: 'confirm_download', params: { name: 'MiniCPM-o 5.5', gb: '18.4' }, at_ms: now - 2 * HOUR + 5000 },
    { kind: 'tool', tool: 'download_model', text: JSON.stringify({ status: 'already_downloaded', model: 'MiniCPM-o 5.5', say: 'MiniCPM-o 5.5' }), at_ms: now - 2 * HOUR + 6000 },
    { kind: 'confirm', status: 'declined', code: 'confirm_stop', params: { target: 'pilot' }, at_ms: now - 2 * HOUR + 7000 },
    { kind: 'deploy', code: 'deploy_running', params: { name: 'Qwen3.5-9B', port: 18080, seconds: 24 }, at_ms: now - 2 * HOUR + 8000 },
    { kind: 'assistant', text: 'MiniCPM-o 5.5 is ready. Press Start to begin a local call.', at_ms: now - 2 * HOUR + 9000 },
  ];
  const agents = [
    { id: 'claude', name: 'Claude Code', found: true, connected: true, version: '2.1.14', note: null, note_code: null, ready: true, download_bytes: null },
    { id: 'codex', name: 'Codex', found: true, connected: false, version: '0.166.0', note: null, note_code: 'not_connected', ready: false, download_bytes: 483000 },
    { id: 'pi', name: 'Pi', found: true, connected: false, version: '1.12.0', note: null, note_code: 'not_connected', ready: false, download_bytes: 65000000 },
    { id: 'kiro', name: 'Kiro', found: false, connected: false, version: null, note: 'Kiro was not found on this PC.', note_code: 'cli_not_found', ready: false, download_bytes: null },
    { id: 'gemini', name: 'Gemini CLI', found: false, connected: false, version: null, note: null, note_code: 'cli_not_found', ready: false, download_bytes: null },
    { id: 'opencode', name: 'OpenCode', found: false, connected: false, version: null, note: null, note_code: 'cli_not_found', ready: false, download_bytes: null },
  ];
  window.__mockLive = {
    mode: cfg.status || 'ready',
    historyMode: cfg.history || 'populated',
    agentsMode: cfg.agents || 'populated',
    asrMode: cfg.asr || 'ready',
    convError: !!cfg.convError,
    engineKind: cfg.engineKind || 'hybrid',
    nextFolder: 'F:\\Plinth\\hybrid-engine',
    lastStartReq: null,
    tier: '',
    lastSetupReq: null,
    lastCancel: null,
    folders: [],
    engineRunning: false,
    session: null,
    running: null,
    asrSeq: 0,
    lastAsrId: null,
    lastAsrText: '今天下午三点提醒我给妈妈打电话',
    cua: cfg.cua || null,
  };
  const msg = (code, params = {}) => JSON.stringify({ code, params });
  function emit(name, payload) {
    const fn = window.events[name];
    if (fn) fn(structuredClone(payload));
  }
  window.emitMock = emit;
  const handlers = {
    live_status: () => makeStatus(window.__mockLive.mode),
    live_start: async (req) => {
      window.__mockLive.lastStartReq = req;
      window.__mockLive.engineRunning = true;
      window.__mockLive.mode = 'ready';
      const started = { type: 'live.started', input_mode: 'omni', port: 19095, pid: 4242, kind: 'hybrid', model: 'F:\\Plinth\\models\\SC117\\MiniCPM-o-5_5-FIT-GGUF\\main\\MiniCPM-o-5_5-FIT-Q4_K_S.gguf', params: { preset: 'balanced', context_length: 65536, offload: 'fully on the GPU' }, generation: 1, conversation_id: 'conv-gpu' };
      emit('live://event', started);
      emit('live://event', { type: 'live.status', state: 'starting_engine' });
      emit('live://event', { type: 'live.status', state: 'initializing' });
      emit('live://event', { type: 'live.status', state: 'connecting' });
      setTimeout(() => emit('live://event', { type: 'session.created' }), 20);
      return makeStatus(window.__mockLive.mode);
    },
    live_stop: () => {
      window.__mockLive.engineRunning = false;
      window.__mockLive.session = null;
      window.__mockLive.mode = 'ready';
      emit('live://event', { type: 'live.stopped' });
      return makeStatus(window.__mockLive.mode);
    },
    live_append_audio: () => ({ ok: true }),
    live_send_text: () => ({ ok: true }),
    live_set_typing: () => ({ ok: true }),
    live_barge_in: () => ({ ok: true, expired: [] }),
    live_confirm: (req) => {
      emit('live://event', { type: 'live.confirm.resolved', id: req.id, status: req.allow ? 'confirmed' : 'declined', reason: 'clicked' });
      return { ok: true };
    },
    live_cua_set_enabled: (req) => {
      const cur = window.__mockLive.cua || { enabled: false, state: 'off', target: null, task: null, paused: false, esc_down: false, pending_card: null, confirm_ready: false, quiet_ms: 650, action_log: [] };
      const next = { ...cur, enabled: !!req.enabled, state: req.enabled ? (cur.target ? 'running' : 'idle') : 'off', target: req.enabled ? cur.target : null, task: null, pending_card: null, confirm_ready: false };
      window.__mockLive.cua = next;
      emit('live://event', { type: 'live.cua.status', supported: true, status: next });
      return { supported: true, state: next };
    },
    live_cua_windows: () => ({ windows: [{ hwnd: 10, pid: 4242, title: 'Pilot bench.', process: 'fixture.exe' }, { hwnd: 20, pid: 4243, title: 'Notes', process: 'notepad.exe' }] }),
    live_cua_choose_target: (req) => {
      if (!req?.confirmed) throw msg('live_cua_unconfirmed_target');
      const target = { hwnd: req.hwnd, pid: req.hwnd === 20 ? 4243 : 4242, title: req.hwnd === 20 ? 'Notes' : 'Pilot bench.', process_name: req.hwnd === 20 ? 'notepad.exe' : 'fixture.exe' };
      const next = { ...(window.__mockLive.cua || { enabled: true, paused: false, esc_down: false, pending_card: null, confirm_ready: false, quiet_ms: 650, action_log: [], task: null }), enabled: true, target, state: 'idle' };
      window.__mockLive.cua = next;
      emit('live://event', { type: 'live.cua.status', supported: true, status: next });
      return target;
    },
    live_cua_clear_target: () => {
      const next = { ...(window.__mockLive.cua || { enabled: true, quiet_ms: 650, action_log: [] }), target: null, task: null, pending_card: null, confirm_ready: false, state: 'idle' };
      window.__mockLive.cua = next;
      emit('live://event', { type: 'live.cua.status', supported: true, status: next });
      return { supported: true, state: next };
    },
    live_cua_stop: () => {
      const next = { ...(window.__mockLive.cua || { enabled: true, quiet_ms: 650, action_log: [] }), task: null, pending_card: null, confirm_ready: false, state: window.__mockLive.cua?.target ? 'idle' : 'off' };
      window.__mockLive.cua = next;
      emit('live://event', { type: 'live.cua.status', supported: true, status: next });
      return { supported: true, state: next };
    },
    live_history_list: () => {
      if (window.__mockLive.historyMode === 'error') throw msg('live_history_invalid_data');
      if (window.__mockLive.historyMode === 'empty') return [];
      if (window.__mockLive.historyMode === 'slow') return new Promise((resolve) => setTimeout(() => resolve(history), 1400));
      return history;
    },
    live_history_get: (req) => {
      if (window.__mockLive.convError) throw msg('live_history_invalid_data');
      if (window.__mockLive.historyMode === 'error') throw msg('live_history_invalid_data');
      if (req.id === 'conv-empty') return { id: req.id, title: '', entries: [], updated_ms: now - 50 * HOUR };
      return { id: req.id, title: history.find((c) => c.id === req.id)?.title || '', entries, updated_ms: now - 2 * HOUR };
    },
    live_history_delete: (req) => ({ ok: true, id: req.id }),
    live_agents: () => ({
      folder: 'F:\\Projects\\site',
      access: 'ask',
      agents: window.__mockLive.agentsMode === 'empty' ? [] : agents.map((a) => ({ ...a })),
      pending: window.__mockLive.pending ? [window.__mockLive.pending] : [],
      run: window.__mockLive.running || null,
    }),
    live_agent_connect: (req) => ({ task_id: `agent-task-${req.id}`, status: 'started' }),
    live_agent_folder: (req) => ({ folder: req.path, access: 'ask', agents, pending: [] }),
    live_agent_access: (req) => ({ folder: 'F:\\Projects\\site', access: req.mode, agents, pending: [] }),
    live_agent_stop: () => ({ ok: true, stopped: true }),
    live_model_download: (req) => {
      const id = 'live-model-fit';
      setTimeout(() => {
        emit('task://progress', { task_id: id, kind: 'live_model', step: 'download', state: 'running', pct: 0.42, bytes_done: 7724325000, bytes_total: 18391250208, rate_bps: 48200000 });
      }, 20);
      return { status: 'started', task_id: id, repo: 'SC117/MiniCPM-o-5_5-FIT-GGUF', bytes_total: 18391250208 };
    },
    live_set_paths: (req) => {
      if (req?.engine_dir) window.__mockLive.engineKind = /hybrid|strata/i.test(req.engine_dir) ? 'hybrid' : 'llama_cpp';
      return makeStatus(window.__mockLive.mode);
    },
    live_setup_start: (req) => {
      window.__mockLive.lastSetupReq = req;
      window.__mockLive.tier = req?.tier || window.__mockLive.tier || 'Q4_K_S';
      window.__mockLive.mode = 'setup-running';
      const id = 'live-setup-mock';
      const tier = window.__mockLive.tier;
      setTimeout(() => emit('task://progress', { task_id: id, kind: 'live_setup', tier, state: 'running', step: 'engine', step_index: 2, step_total: 5, pct: 0.42, step_pct: 0.6, bytes_done: 330000000, bytes_total: 784531297, rate_bps: 48200000, error: null, pi_failed: false, pi_error: null, ts_ms: Date.now() }), 20);
      return { status: 'started', task_id: id, setup: { task_id: id, tier, state: 'running', step: 'prepare', step_index: 1, step_total: 1, pct: 0, updated_ms: Date.now() } };
    },
    live_setup_status: () => null,
    download_cancel: (req) => {
      window.__mockLive.lastCancel = req.task_id;
      if (window.__mockLive.mode === 'setup-running') window.__mockLive.mode = 'setup-cancelled';
      emit('task://progress', { task_id: req.task_id, kind: 'live_setup', tier: window.__mockLive.tier || 'Q4_K_S', state: 'cancelled', step: 'model', step_index: 3, step_total: 5, pct: 0.4, step_pct: 0.2, bytes_done: 0, bytes_total: 0, rate_bps: 0, error: null, pi_failed: false, pi_error: null, ts_ms: Date.now() });
      return { ok: true };
    },
    library_root_add: (req) => { window.__mockLive.folders.push(['add', req.path]); return { library_roots: [req.path] }; },
    library_root_activate: (req) => { window.__mockLive.folders.push(['activate', req.path, req.mode]); return { settings: { library_root: req.path }, move: null }; },

    pick_folder: () => window.__mockLive.nextFolder || 'F:\\Plinth\\live-engine',
    asr_status: () => ({ ready: true, languages: ['zh', 'en'], packs: ['mock'], total_bytes: 128000000 }),
    asr_dictation_start: (req) => {
      const id = `asr-mock-${++window.__mockLive.asrSeq}`;
      window.__mockLive.lastAsrId = id;
      if (window.__mockLive.asrMode === 'download') {
        setTimeout(() => emit('asr://prep', { id, state: 'downloading', done_bytes: 48000000, total_bytes: 128000000 }), 10);
        return { id, ready: false, lang: req.lang || 'zh', total_bytes: 128000000, prep: { state: 'downloading', done_bytes: 0, total_bytes: 128000000 } };
      }
      if (window.__mockLive.asrMode === 'error') throw msg('asr_failed', { detail: 'speech packs could not be downloaded' });
      return { id, ready: true, lang: req.lang || 'zh', total_bytes: 128000000, prep: { state: 'ready', done_bytes: 128000000, total_bytes: 128000000 } };
    },
    asr_dictation_audio: (req) => {
      const text = window.__mockLive.lastAsrText;
      const partial = text.slice(0, Math.min(text.length, 8));
      emit('asr://partial', { id: req.id, text: partial });
      return { ok: true };
    },
    asr_dictation_stop: () => ({ id: window.__mockLive.lastAsrId, text: window.__mockLive.lastAsrText }),
    asr_dictation_cancel: () => ({ ok: true }),
  };
  window.__TAURI__.core.invoke = async (cmd, args) => {
    if (Object.hasOwn(handlers, cmd)) return handlers[cmd](args?.req || {});
    return baseInvoke(cmd, args);
  };
  if (cfg.fakeMic) {
    const track = { label: 'Built-in microphone', stop() {}, addEventListener() {} };
    const stream = { getTracks: () => [track], getAudioTracks: () => [track] };
    Object.defineProperty(navigator, 'mediaDevices', {
      configurable: true,
      value: { getUserMedia: async () => stream, getDisplayMedia: async () => stream, enumerateDevices: async () => [{ kind: 'audioinput', deviceId: 'mock-mic', label: 'Built-in microphone' }] },
    });
    window.AudioContext = class {
      constructor() { this.sampleRate = 16000; this.state = 'running'; this.destination = {}; }
      createMediaStreamSource() { return { connect() {}, disconnect() {} }; }
      createScriptProcessor() { return { connect() {}, disconnect() {}, onaudioprocess: null }; }
      createGain() { return { gain: { value: 0 }, connect() {}, disconnect() {} }; }
      createAnalyser() { return { fftSize: 0, getFloatTimeDomainData() {} }; }
      createBuffer() { return { copyToChannel() {} }; }
      createBufferSource() { return { connect() {}, disconnect() {}, start() {}, stop() {} }; }
      resume() { return Promise.resolve(); }
      close() { return Promise.resolve(); }
    };
  }
  // Keep the backend's own listener registry; it is what we emit through.
  void listen;
}

async function open(lang, theme, size, fixture = {}) {
  const u = await openUi({
    channel,
    viewport: { width: size[0], height: size[1] },
    hash: '#/live',
    seed,
    seedArg: fixture,
    args: ['--disable-gpu'],
  });
  await u.lang(lang);
  await u.theme(theme);
  await u.page.waitForTimeout(250);
  return u;
}

const shots = [];
const findings = [];
function measure(sel) {
  const root = document.querySelector('dialog[open]') || document.querySelector(sel);
  if (!root) return [];
  const found = [];
  const add = (kind, el, detail) => found.push({ kind, at: el.tagName.toLowerCase() + (el.id ? `#${el.id}` : '') + [...el.classList].slice(0, 2).map((c) => `.${c}`).join('') + (el.dataset?.action ? `[${el.dataset.action}]` : '') + ` "${(el.getAttribute('aria-label') || el.textContent || '').replace(/\s+/g, ' ').trim().slice(0, 24)}"`, detail });
  const visible = (el) => {
    if (!el.checkVisibility({ opacityProperty: true, visibilityProperty: true })) return false;
    const r = el.getBoundingClientRect();
    return r.width > 1 && r.height > 1 && r.right > 0 && r.left < innerWidth && r.bottom > 0 && r.top < innerHeight;
  };
  const rect = (el) => el.getBoundingClientRect();
  const all = [...root.querySelectorAll('*')].filter(visible);
  const drawn = (el) => (el.matches('input[type=radio], input[type=checkbox]') ? el.closest('label') || el.labels?.[0] || el : el);
  const CLICK = 'button, a[href], summary, input:not([type=hidden]), select, textarea, [role=button], [role=tab]';
  const clickables = [...new Set(all.filter((e) => e.matches(CLICK)).map(drawn))];
  const inText = (el) => el.matches('a[href], button.link') && el.parentElement.matches('p, li, span, td') && el.parentElement.textContent.trim().length > el.textContent.trim().length + 4;
  for (const el of clickables) {
    const r = rect(el);
    if (inText(el)) continue;
    if (r.height < 31.5 || r.width < 31.5) add('target<32', el, `${Math.round(r.width)}x${Math.round(r.height)}`);
  }
  const painted = (c) => c && c !== 'transparent' && !/rgba?\(.*[,/] ?0\)$/.test(c);
  const framed = (el) => {
    const s = getComputedStyle(el);
    if (painted(s.backgroundColor) || s.backgroundImage !== 'none' || s.boxShadow !== 'none') return true;
    return ['Top', 'Bottom'].every((side) => parseFloat(s[`border${side}Width`]) > 0 && s[`border${side}Style`] !== 'none' && painted(s[`border${side}Color`]));
  };
  const EXEMPT = 'input, select, textarea, .rail-item, label.switch, .switch, .live-dock-btn, .live-orb, .chat-mode-opt, .assistant-pick';
  for (const el of clickables) {
    if (el.matches(EXEMPT) || inText(el)) continue;
    if (framed(el) || (rect(el).width > 200 && el.parentElement && framed(el.parentElement))) continue;
    add('bare-clickable', el, '');
  }
  const CONTROL = '.btn, .icon-btn, .seg, .input, select, .chip.tier, button.hint, summary.btn';
  const controls = all.filter((e) => e.matches(CONTROL) && !e.parentElement.closest(CONTROL) && !e.matches('textarea'));
  const seen = new Set();
  for (const a of controls) {
    let p = a.parentElement;
    while (p && p !== root && p !== document.body) { const s = getComputedStyle(p); if ((/flex|grid/.test(s.display) || p.children.length > 1) && controls.some((c) => c !== a && p.contains(c))) break; p = p.parentElement; }
    const row = p && p !== root && p !== document.body ? p : null;
    if (!row) continue;
    for (const b of controls) {
      if (a === b || !row.contains(b) || seen.has(`${controls.indexOf(b)}-${controls.indexOf(a)}`)) continue;
      const x = rect(a), y = rect(b);
      const overlap = Math.min(x.bottom, y.bottom) - Math.max(x.top, y.top);
      const gap = Math.max(x.left, y.left) - Math.min(x.right, y.right);
      if (overlap < Math.min(x.height, y.height) * 0.6 || gap < -1 || gap > 160) continue;
      seen.add(`${controls.indexOf(a)}-${controls.indexOf(b)}`);
      const dh = Math.abs(x.height - y.height), dc = Math.abs(x.top + x.height / 2 - y.top - y.height / 2);
      if (dh > 1.5 || dc > 1.5) add('row-misaligned', a, `${Math.round(x.height)} vs ${Math.round(y.height)}px, centre off ${dc.toFixed(1)}: ${b.tagName.toLowerCase()}${b.id ? '#' + b.id : ''}`);
    }
  }
  for (const el of all) {
    const s = getComputedStyle(el);
    const own = [...el.childNodes].some((n) => n.nodeType === 3 && n.textContent.trim());
    if (own && s.overflowX !== 'visible' && s.textOverflow !== 'ellipsis' && s.overflowX !== 'auto' && s.overflowX !== 'scroll' && el.scrollWidth > el.clientWidth + 1) add('clipped-x', el, `${el.scrollWidth}>${el.clientWidth}`);
    if (own && s.overflowY === 'hidden' && el.scrollHeight > el.clientHeight + 2 && el.clientHeight > 0) add('clipped-y', el, `height ${el.scrollHeight}>${el.clientHeight}`);
  }
  if (document.documentElement.scrollWidth > innerWidth) add('page-scrolls-sideways', document.body, `${document.documentElement.scrollWidth}`);
  return found;
}

async function shot(u, name, sel = '[data-view=live]') {
  await u.page.waitForTimeout(180);
  const file = resolve(out, `${name}.png`);
  await u.page.screenshot({ path: file });
  shots.push(file);
  const list = await u.page.evaluate(measure, sel);
  if (list.length) { findings.push({ name, list }); console.log(`AUDIT ${name}: ${list.length}`); for (const f of list) console.log(`  ${f.kind} ${f.at} ${f.detail}`); }
}

const emit = (page, ev) => page.evaluate((ev) => window.emitMock('live://event', ev), ev);

const L = [
  { lang: 'en', theme: 'light' },
  { lang: 'zh-CN', theme: 'dark' },
];

/* ---------- 1. idle page, all languages/themes and window sizes ---------- */
for (const { lang, theme } of L) {
  for (const [sizeName, size] of [['wide', [1280, 900]], ['narrow', [720, 900]], ['short', [1280, 400]]]) {
    const u = await open(lang, theme, size, { status: 'ready' });
    if (sizeName === 'wide') {
      // the rail badge is visible at rest; static hardware requirements are not text on the page
      const facts = await u.page.evaluate(() => ({
        badge: document.querySelector('.rail-item[data-nav="live"] .rail-beta')?.textContent?.trim() || '',
        req: document.querySelector('.live-req-line')?.textContent?.trim() || '',
        title: document.querySelector('.live-title')?.innerText || '',
      }));
      assert.ok(facts.badge, 'Live rail entry has a beta badge');
      assert.equal(facts.req, '', 'no requirements line on the Live page');
      assert.doesNotMatch(facts.title, /Windows x64|NVIDIA|Vulkan|VRAM|显存|内存/, 'no static hardware requirements under the title');
      console.log('idle facts', lang, JSON.stringify(facts));
    }
    await shot(u, `01-idle-${sizeName}-${lang}-${theme}`);
    u.done();
    await u.browser.close();
  }
}

/* ---------- 2. missing setup, settings sheet, advanced, agents ---------- */
{
  const u = await open('en', 'light', [1280, 900], { status: 'missing', history: 'empty' });
  await shot(u, '02-missing-en-light');
  await u.page.click('[data-action="live-open-settings"]');
  await u.page.waitForTimeout(250);
  assert.equal(await u.page.locator('#live-tier-hint').count(), 0, 'model row has no static VRAM/RAM hints');
  await shot(u, '03-settings-en-light');
  await u.page.click('[data-action="live-advanced"]');
  await u.page.waitForTimeout(200);
  await shot(u, '04-settings-advanced-en-light');
  await u.page.keyboard.press('Escape');
  u.done();
  await u.browser.close();
}
{
  const u = await open('zh-CN', 'dark', [720, 400], { status: 'missing', history: 'empty' });
  await u.page.click('[data-action="live-open-settings"]');
  await u.page.waitForTimeout(250);
  await shot(u, '03-settings-zh-dark-narrow');
  await u.page.keyboard.press('Escape');
  u.done();
  await u.browser.close();
}

/* ---------- 3. conversation record: full, raw expanded, empty, error ---------- */
{
  const u = await open('en', 'light', [1280, 900], { status: 'ready' });
  await u.page.click('[data-action="live-open-log"]');
  await u.page.waitForTimeout(250);
  await shot(u, '05-log-history-en-light');
  await u.page.click('[data-action="live-view-conv"]');
  await u.page.waitForSelector('.live-conv-entries');
  await u.page.waitForTimeout(150);
  await shot(u, '06-log-conv-entries-en-light');
  const raw = u.page.locator('.live-raw-btn').first();
  await raw.click();
  await u.page.waitForTimeout(150);
  await shot(u, '07-log-raw-open-en-light');
  await u.page.keyboard.press('Escape');
  u.done();
  await u.browser.close();
}
for (const mode of ['empty', 'error']) {
  const u = await open('zh-CN', 'dark', [1280, 900], { status: 'ready', history: mode });
  await u.page.click('[data-action="live-open-log"]');
  await u.page.waitForTimeout(300);
  await shot(u, `08-log-${mode}-zh-dark`);
  await u.page.keyboard.press('Escape');
  u.done();
  await u.browser.close();
}

/* ---------- 4. active call: listening, typing, captions, tools, stats, loading, error ---------- */
{
  const u = await open('en', 'light', [1280, 900], { status: 'ready' });
  await u.page.click('#live-start-btn');
  await u.page.waitForFunction(() => window.__plinth && document.querySelector('#live-stage')?.dataset.active === 'true' && document.querySelector('#live-badge')?.hidden === false);
  await u.page.waitForTimeout(250);
  await shot(u, '09-active-typing-en-light');
  await emit(u.page, { type: 'live.transcript', role: 'user', text: 'What models do I have?', final: false });
  await emit(u.page, { type: 'response.spoken.delta', steps: [{ kind: 'text', text: 'You have five local models; the smallest is Qwen3.5-9B.' }] });
  await emit(u.page, { type: 'response.spoken.delta', audio: '' });
  await u.page.waitForTimeout(150);
  await shot(u, '10-active-reply-en-light');
  await emit(u.page, { type: 'response.spoken.end', reason: 'turn_eos', full_text: 'You have five local models; the smallest is Qwen3.5-9B.' });
  await emit(u.page, { type: 'response.unit.metrics', prefill_submit_ms: 120, generate_ms: 280, wall_clock_ms: 400 });
  await emit(u.page, { type: 'response.tool_call.done', tool_call_id: 'tool-1', call: { name: 'get_hardware', arguments: { detail: 'gpu' } } });
  await emit(u.page, { type: 'live.tool.result', tool_call_id: 'tool-1', name: 'get_hardware', ok: true, summary: { summary: 'NVIDIA GeForce RTX 5080, 16 GB VRAM, 15.5 GB free' } });
  await emit(u.page, { type: 'live.transcript', role: 'user', text: 'What models do I have, and which one fits on my card?', final: true });
  await u.page.waitForTimeout(150);
  await shot(u, '11-active-tools-en-light');
  await u.page.click('[data-action="live-open-log"]');
  await u.page.waitForTimeout(250);
  await shot(u, '12-active-log-en-light');
  u.done();
  await u.browser.close();
}
{
  const u = await open('zh-CN', 'dark', [720, 400], { status: 'ready' });
  await u.page.click('#live-start-btn');
  await u.page.waitForFunction(() => document.querySelector('#live-stage')?.dataset.active === 'true');
  await emit(u.page, { type: 'live.transcript', role: 'user', text: '帮我看看这张显卡能跑什么模型', final: false });
  await u.page.waitForTimeout(200);
  await shot(u, '13-active-narrow-short-zh-dark');
  u.done();
  await u.browser.close();
}
{
  // loading stages
  const u = await open('en', 'dark', [1280, 900], { status: 'ready' });
  await emit(u.page, { type: 'live.started', input_mode: 'omni', port: 19095, pid: 4242, kind: 'hybrid', model: 'F:\\Plinth\\models\\MiniCPM-o-5_5-FIT-Q4_K_S.gguf', params: {}, generation: 1 });
  await emit(u.page, { type: 'live.status', state: 'starting_engine' });
  await u.page.waitForTimeout(200);
  await shot(u, '14-loading-starting-engine-en-dark');
  await emit(u.page, { type: 'live.status', state: 'initializing' });
  await u.page.waitForTimeout(150);
  await shot(u, '15-loading-initializing-en-dark');
  await emit(u.page, { type: 'live.failed', code: 'live_start_failed', detail: 'GPU free 1800 MiB too low for hybrid stack: raw budget 0 MiB < min 2400 MiB (tower reserve 5471 + poly extra 900 + safety 512)' });
  await u.page.waitForTimeout(200);
  await shot(u, '16-error-start-en-dark');
  u.done();
  await u.browser.close();
}

/* ---------- 5. confirm and deploy cards ---------- */
{
  const u = await open('en', 'light', [1280, 900], { status: 'ready' });
  await emit(u.page, { type: 'live.started', input_mode: 'omni', port: 19095, pid: 4242, kind: 'hybrid', model: 'F:\\Plinth\\models\\MiniCPM-o-5_5-FIT-Q4_K_S.gguf', params: {}, generation: 1 });
  await emit(u.page, { type: 'session.created' });
  await u.page.waitForTimeout(150);
  const cards = {
    download: { id: 'confirm-1', kind: 'download_model', tool: 'download_model', model: { name: 'MiniCPM-o 5.5', repo: 'SC117/MiniCPM-o-5_5-FIT-GGUF', file: 'MiniCPM-o-5_5-FIT-Q4_K_S.gguf', bytes: 18391250208, live_model: true }, bytes: 18391250208, breakdown: { total_bytes: 18391250208, model_bytes: 18391250208, projector_bytes: 0, engine_bytes: 0 }, target_path: 'F:\\Plinth\\models\\openbmb\\MiniCPM-o-5_5-gguf\\main', free_bytes: 42000000000 },
    deploy: { id: 'confirm-2', kind: 'deploy', tool: 'deploy_model', model: { name: 'Qwen3.5-9B', file: 'qwen3.5-9b-q4.gguf', engine: 'llama_cpp' }, params: { context_length: 65536, preset: 'balanced', offload: 'fully on the GPU' }, fit: { fits: true, need_vram_bytes: 7200000000, free_vram_bytes: 16000000000 }, pilot_stops: true, running_model: { name: 'Qwen3.5-4B', file: 'qwen3.5-4b-q4.gguf' } },
    stop: { id: 'confirm-3', kind: 'stop_engine', tool: 'stop_engine', target: 'pilot', model: { name: 'MiniCPM-o 5.5 (Pilot)', file: 'plinth_live' } },
    start: { id: 'confirm-4', kind: 'start_engine', tool: 'start_engine', model: { display: 'Qwen3.5-9B', name: 'Qwen3.5-9B', file: 'qwen3.5-9b-q4.gguf', engine: 'llama_cpp' }, fit: { fits: false, code: 'not_enough_vram', need_vram_bytes: 14800000000, free_vram_bytes: 9000000000 }, pilot_running: true, can_offline_pilot: true, vram_conflict: true },
  };
  let n = 0;
  for (const [key, card] of Object.entries(cards)) {
    await emit(u.page, { type: 'live.confirm.request', card });
    await u.page.waitForSelector(`[data-confirm-id="${card.id}"]`);
    await u.page.waitForTimeout(150);
    await shot(u, `17-card-${key}-en-light`);
    await emit(u.page, { type: 'live.confirm.resolved', id: card.id, status: 'declined', reason: 'clicked' });
    await u.page.waitForTimeout(80);
    n += 1;
  }
  void n;
  u.done();
  await u.browser.close();
}
{
  const u = await open('zh-CN', 'dark', [720, 400], { status: 'ready' });
  await emit(u.page, { type: 'live.started', input_mode: 'omni', port: 19095, pid: 4242, kind: 'hybrid', model: 'F:\\Plinth\\models\\MiniCPM-o-5_5-FIT-Q4_K_S.gguf', params: {}, generation: 1 });
  await emit(u.page, { type: 'session.created' });
  const card = { id: 'confirm-zh', kind: 'deploy', tool: 'deploy_model', model: { name: 'Qwen3.5-9B', file: 'qwen3.5-9b-q4.gguf', engine: 'llama_cpp' }, params: { context_length: 65536, preset: 'balanced', offload: 'fully on the GPU' }, fit: { fits: false, need_vram_bytes: 14800000000, free_vram_bytes: 9000000000 }, pilot_stops: true, running_model: { name: 'Qwen3.5-4B', file: 'qwen3.5-4b-q4.gguf' } };
  await emit(u.page, { type: 'live.confirm.request', card });
  await u.page.waitForSelector('[data-confirm-id="confirm-zh"]');
  await shot(u, '18-card-deploy-zh-dark-narrow-short');
  u.done();
  await u.browser.close();
}

/* ---------- 6. agent cards, run panels, settings agents ---------- */
{
  const u = await open('en', 'light', [1280, 900], { status: 'ready' });
  await emit(u.page, { type: 'live.started', input_mode: 'omni', port: 19095, pid: 4242, kind: 'hybrid', model: 'F:\\Plinth\\models\\MiniCPM-o-5_5-FIT-Q4_K_S.gguf', params: {}, generation: 1 });
  await emit(u.page, { type: 'session.created' });
  const taskCard = { id: 'agent-task-1', kind: 'agent_task', tool: 'agent_task', requires_click: true, agent: { id: 'claude', name: 'Claude Code' }, task: 'Update the README live section and check that every link still works.', folder: 'F:\\Projects\\site', cloud: true };
  await emit(u.page, { type: 'live.confirm.request', card: taskCard });
  await u.page.waitForSelector('[data-confirm-id="agent-task-1"]');
  await shot(u, '19-agent-task-card-en-light');
  await emit(u.page, { type: 'live.confirm.resolved', id: 'agent-task-1', status: 'confirmed', reason: 'clicked' });
  await u.page.waitForTimeout(80);
  const perm = { id: 'agent-perm-1', kind: 'agent_permission', requires_click: true, agent: { id: 'claude', name: 'Claude Code' }, title: 'Write live.css', action: 'edit', detail: '*** Update File: ui/css/live.css\n@@\n-.live-orb { width: 9rem; }\n+.live-orb { width: 10rem; }', run_id: 'run-1', can_allow: true, timeout_s: 120 };
  await emit(u.page, { type: 'live.confirm.request', card: perm });
  await u.page.waitForSelector('[data-confirm-id="agent-perm-1"]');
  await shot(u, '20-agent-permission-card-en-light');
  await emit(u.page, { type: 'live.confirm.resolved', id: 'agent-perm-1', status: 'confirmed', reason: 'clicked' });
  await emit(u.page, { type: 'live.agent.status', agent: { id: 'claude', name: 'Claude Code' }, run_id: 'run-1', state: 'running', folder: 'F:\\Projects\\site', started_ms: Date.now() - 43000, access: 'ask', line_code: 'edit', line: '正在修改文件', plan: [{ text: 'Read the current README', status: 'completed' }, { text: 'Update the Live section', status: 'in_progress' }, { text: 'Check the links', status: 'todo' }] });
  await u.page.waitForTimeout(180);
  await shot(u, '21-agent-run-running-en-light');
  await emit(u.page, { type: 'live.agent.status', agent: { id: 'claude', name: 'Claude Code' }, run_id: 'run-1', state: 'done', folder: 'F:\\Projects\\site', started_ms: Date.now() - 55000, access: 'ask', plan: [{ text: 'Read the current README', status: 'completed' }, { text: 'Update the Live section', status: 'completed' }, { text: 'Check the links', status: 'completed' }], reply: 'Updated the Live section in README.md and README.zh-CN.md and checked all the links; none are broken.' });
  await u.page.waitForTimeout(180);
  await shot(u, '22-agent-run-done-en-light');
  await emit(u.page, { type: 'live.agent.status', agent: { id: 'claude', name: 'Claude Code' }, run_id: 'run-2', state: 'failed', folder: 'F:\\Projects\\site', started_ms: Date.now() - 5000, access: 'full', error: 'the agent process ended unexpectedly: exit status 1' });
  await u.page.waitForTimeout(180);
  await shot(u, '23-agent-run-failed-en-light');
  await u.page.click('[data-action="live-open-settings"]');
  await u.page.waitForTimeout(250);
  await shot(u, '24-settings-agents-en-light');
  u.done();
  await u.browser.close();
}
{
  const u = await open('zh-CN', 'dark', [720, 400], { status: 'ready' });
  await emit(u.page, { type: 'live.started', input_mode: 'omni', port: 19095, pid: 4242, kind: 'hybrid', model: 'F:\\Plinth\\models\\MiniCPM-o-5_5-FIT-Q4_K_S.gguf', params: {}, generation: 1 });
  await emit(u.page, { type: 'session.created' });
  await emit(u.page, { type: 'live.agent.status', agent: { id: 'claude', name: 'Claude Code' }, run_id: 'run-zh', state: 'running', folder: 'F:\\Projects\\site', started_ms: Date.now() - 12000, access: 'ask', line_code: 'edit', line: '正在修改文件' });
  const taskCard = { id: 'agent-task-zh', kind: 'agent_task', tool: 'agent_task', requires_click: true, agent: { id: 'pi', name: 'Pi' }, task: '整理下载文件夹，把重复的安装包移到回收站。', folder: 'F:\\Projects\\site', cloud: false };
  await emit(u.page, { type: 'live.confirm.request', card: taskCard });
  await u.page.waitForSelector('[data-confirm-id="agent-task-zh"]');
  await shot(u, '25-agent-task-card-zh-dark-narrow-short');
  u.done();
  await u.browser.close();
}

/* ---------- 7. more Live states: history loading/error, downloads, empty agents, notices, audio mode, errors ---------- */
{
  const u = await open('zh-CN', 'light', [480, 760], { status: 'ready' });
  await shot(u, '29-idle-480-zh-light');
  u.done();
  await u.browser.close();
}
{
  const u = await open('en', 'light', [1280, 900], { status: 'ready', history: 'slow' });
  await u.page.click('[data-action="live-open-log"]');
  await u.page.waitForTimeout(80);
  await shot(u, '30-log-loading-en-light');
  await u.page.waitForSelector('.live-conv');
  await shot(u, '31-log-loaded-en-light');
  u.done();
  await u.browser.close();
}
{
  const u = await open('zh-CN', 'dark', [1280, 900], { status: 'ready', history: 'slow', convError: true });
  await u.page.evaluate(() => { window.__mockLive.historyMode = 'populated'; });
  await u.page.click('[data-action="live-open-log"]');
  await u.page.waitForSelector('.live-conv');
  await u.page.click('[data-action="live-view-conv"]');
  await u.page.waitForSelector('.live-log-error');
  await shot(u, '32-log-conv-error-zh-dark');
  u.done();
  await u.browser.close();
}
{
  for (const mode of ['model-download', 'model-download-error']) {
    const u = await open('en', mode.endsWith('error') ? 'dark' : 'light', [1280, 900], { status: mode, history: 'empty' });
    await u.page.click('[data-action="live-open-settings"]');
    await u.page.waitForSelector('#live-status');
    await shot(u, `33-settings-${mode}-${mode.endsWith('error') ? 'en-dark' : 'en-light'}`);
    await u.page.keyboard.press('Escape');
    u.done();
    await u.browser.close();
  }
}
{
  const u = await open('en', 'light', [1280, 900], { status: 'ready', history: 'empty', agents: 'empty' });
  await u.page.click('[data-action="live-open-settings"]');
  await u.page.waitForSelector('#live-status');
  await shot(u, '34-settings-agents-empty-en-light');
  await u.page.keyboard.press('Escape');
  u.done();
  await u.browser.close();
}
{
  const u = await open('en', 'dark', [1280, 900], { status: 'ready', history: 'empty' });
  await emit(u.page, { type: 'live.started', input_mode: 'omni', port: 19095, pid: 4242, kind: 'hybrid', model: 'F:\\Plinth\\models\\MiniCPM-o-5_5-FIT-Q4_K_S.gguf', params: {}, generation: 1 });
  await emit(u.page, { type: 'session.created' });
  await u.page.waitForTimeout(120);
  await emit(u.page, { type: 'live.context_renewing' });
  await u.page.waitForTimeout(120);
  await shot(u, '35-context-renewing-en-dark');
  await emit(u.page, { type: 'live.context_renewed', summary: 'Talked about graphics cards and downloaded MiniCPM-o 5.5.' });
  await u.page.waitForTimeout(120);
  await shot(u, '36-context-renewed-en-dark');
  u.done();
  await u.browser.close();
}
{
  const u = await open('en', 'light', [1280, 900], { status: 'ready', history: 'empty', fakeMic: true });
  await u.page.click('#live-start-btn');
  await u.page.waitForFunction(() => document.querySelector('#live-stage')?.dataset.active === 'true' && document.querySelector('#live-badge')?.hidden === false);
  await u.page.waitForTimeout(200);
  await emit(u.page, { type: 'live.transcript', role: 'user', text: 'What models do I have?', final: true });
  await emit(u.page, { type: 'response.spoken.delta', steps: [{ kind: 'text', text: 'You have five local models; the smallest is Qwen3.5-9B.' }] });
  await u.page.waitForTimeout(150);
  await shot(u, '37-active-audio-en-light');
  await u.page.click('#live-mic-btn');
  await u.page.waitForTimeout(120);
  await shot(u, '38-active-muted-en-light');
  await u.page.click('#live-mic-btn');
  await u.page.click('[data-action="live-open-log"]');
  await u.page.waitForTimeout(250);
  await shot(u, '39-active-audio-log-empty-history-en-light');
  u.done();
  await u.browser.close();
}
{
  const u = await open('zh-CN', 'dark', [720, 400], { status: 'ready', history: 'empty', fakeMic: true });
  await u.page.click('#live-start-btn');
  await u.page.waitForFunction(() => document.querySelector('#live-stage')?.dataset.active === 'true');
  await emit(u.page, { type: 'live.transcript', role: 'user', text: '帮我看看这张显卡能跑什么模型', final: false });
  await u.page.waitForTimeout(200);
  await shot(u, '40-active-audio-zh-dark-narrow-short-en', '[data-view=live]');
  u.done();
  await u.browser.close();
}
{
  const u = await open('zh-CN', 'dark', [1280, 900], { status: 'ready', history: 'empty' });
  await emit(u.page, { type: 'live.started', input_mode: 'omni', port: 19095, pid: 4242, kind: 'hybrid', model: 'F:\\Plinth\\models\\MiniCPM-o-5_5-FIT-Q4_K_S.gguf', params: {}, generation: 1 });
  await emit(u.page, { type: 'live.failed', code: 'live_hybrid_vram_too_low', detail: 'GPU free 1800 MiB too low for hybrid stack: raw budget 0 MiB < min 2400 MiB (tower reserve 5471 + poly extra 900 + safety 512)' });
  await u.page.waitForTimeout(180);
  await shot(u, '41-error-vram-zh-dark');
  u.done();
  await u.browser.close();
}

/* ---------- 8. chat composer voice input: idle, preparing, recording, error, narrow ---------- */
{
  const u = await open('en', 'light', [1280, 900], { status: 'ready', asr: 'ready', fakeMic: true });
  await u.page.evaluate(() => { location.hash = '#/chat'; });
  await u.page.waitForSelector('#chat-mic');
  await u.page.waitForTimeout(300);
  await shot(u, '42-chat-voice-idle-en-light', '[data-view=chat]');
  await u.page.click('#chat-mic');
  await u.page.waitForFunction(() => document.querySelector('#chat-mic')?.getAttribute('aria-label') === 'Stop voice input');
  await u.page.evaluate(() => window.emitMock('asr://partial', { id: window.__mockLive.lastAsrId, text: 'Remind me to call' }));
  await u.page.waitForTimeout(150);
  await shot(u, '43-chat-voice-recording-en-light', '[data-view=chat]');
  await u.page.click('#chat-mic');
  await u.page.waitForFunction(() => document.querySelector('#chat-mic')?.getAttribute('aria-label') === 'Voice input' && document.querySelector('#chat-in')?.value.length > 0);
  await shot(u, '44-chat-voice-final-en-light', '[data-view=chat]');
  u.done();
  await u.browser.close();
}
{
  const u = await open('zh-CN', 'dark', [720, 400], { status: 'ready', asr: 'download' });
  await u.page.evaluate(() => { location.hash = '#/chat'; });
  await u.page.waitForSelector('#chat-mic');
  await u.page.waitForTimeout(200);
  await u.page.click('#chat-mic');
  await u.page.waitForTimeout(200);
  await shot(u, '45-chat-voice-downloading-zh-dark-narrow', '[data-view=chat]');
  u.done();
  await u.browser.close();
}
{
  const u = await open('zh-CN', 'dark', [720, 400], { status: 'ready', asr: 'error' });
  await u.page.evaluate(() => { location.hash = '#/chat'; });
  await u.page.waitForSelector('#chat-mic');
  await u.page.click('#chat-mic');
  await u.page.waitForSelector('#chat-voice-status');
  await u.page.waitForTimeout(150);
  await shot(u, '46-chat-voice-error-zh-dark-narrow', '[data-view=chat]');
  u.done();
  await u.browser.close();
}
{
  const u = await open('en', 'light', [1280, 900], { status: 'ready', asr: 'ready' });
  await u.page.evaluate(() => { location.hash = '#/chat'; });
  await u.page.waitForSelector('#chat-mic');
  await u.page.click('#chat-mic');
  await u.page.waitForSelector('#chat-voice-status');
  await u.page.waitForTimeout(150);
  await shot(u, '47-chat-voice-no-device-en-light', '[data-view=chat]');
  u.done();
  await u.browser.close();
}

/* ---------- 9. review threads: model tiers after ready, engine kind switch, info stays open ---------- */
{
  const u = await open('zh-CN', 'dark', [1280, 900], { status: 'ready' });
  await u.page.click('[data-action="live-open-settings"]');
  await u.page.waitForSelector('#live-status');
  assert.equal(await u.page.locator('#live-model-tier').count(), 1, 'tier picker stays available when a model is installed');
  assert(await u.page.locator('#live-status [data-action="live-model-download"]').isVisible(), 'download control stays available when a model is installed');
  await u.page.selectOption('#live-model-tier', 'Q3_K_M');
  await u.page.waitForTimeout(120);
  assert.match(await u.page.locator('#live-status [data-action="live-model-download"]').innerText(), /15\.5 GB|15,5 GB/);
  await shot(u, '48-settings-installed-other-tier-zh-dark');
  await u.page.keyboard.press('Escape');
  u.done();
  await u.browser.close();
}
{
  const u = await open('en', 'light', [1280, 900], { status: 'ready', engineKind: 'llama_cpp' });
  await u.page.click('[data-action="live-open-settings"]');
  await u.page.waitForSelector('#live-status');
  await u.page.click('[data-action="live-advanced"]');
  await u.page.waitForSelector('#live-p-ncmoe');
  assert.equal(await u.page.locator('#live-p-max-vram').count(), 0, 'llama.cpp form has no hybrid fields');
  await u.page.locator('[data-action="live-pick-engine"]').scrollIntoViewIfNeeded();
  await shot(u, '49-settings-plain-engine-before-pick-en-light');
  await u.page.evaluate(() => { window.__mockLive.nextFolder = 'F:\\Plinth\\hybrid-engine'; });
  await u.page.click('[data-action="live-pick-engine"]');
  await u.page.waitForSelector('#dlg-live-settings[open]');
  await u.page.click('[data-action="live-advanced"]');
  await u.page.waitForSelector('#live-p-max-vram');
  assert.equal(await u.page.locator('#live-p-ncmoe').count(), 0, 'hybrid form replaces the llama.cpp fields after the engine kind changes');
  await u.page.fill('#live-p-max-vram', '6144');
  await u.page.waitForTimeout(100);
  await shot(u, '50-settings-engine-kind-changed-en-light');
  await u.page.keyboard.press('Escape');
  await u.page.click('#live-start-btn');
  await u.page.waitForFunction(() => !!window.__mockLive.lastStartReq);
  const req = await u.page.evaluate(() => window.__mockLive.lastStartReq);
  assert.equal(req.params.max_vram_mib, 6144, 'collectParams reads the hybrid form that is on screen');
  u.done();
  await u.browser.close();
}
{
  const u = await open('en', 'light', [1280, 900], { status: 'ready' });
  await emit(u.page, { type: 'live.started', input_mode: 'omni', port: 19095, pid: 4242, kind: 'hybrid', model: 'F:\\Plinth\\models\\MiniCPM-o-5_5-FIT-Q4_K_S.gguf', params: {}, generation: 1 });
  await emit(u.page, { type: 'session.created' });
  const card = { id: 'confirm-info', kind: 'deploy', tool: 'deploy_model', model: { name: 'Qwen3.5-9B', file: 'qwen3.5-9b-q4.gguf', engine: 'llama_cpp' }, params: { context_length: 65536, preset: 'balanced', offload: 'fully on the GPU' }, fit: { fits: true, need_vram_bytes: 7200000000, free_vram_bytes: 16000000000 }, pilot_stops: true };
  await emit(u.page, { type: 'live.confirm.request', card });
  await u.page.waitForSelector('[data-confirm-id="confirm-info"]');
  await u.page.click('[data-confirm-id="confirm-info"] .live-info-btn');
  await u.page.waitForSelector('[data-confirm-id="confirm-info"] .live-info-card:not([hidden])');
  const before = await u.page.locator('[data-confirm-id="confirm-info"] .live-info-card').getAttribute('id');
  await emit(u.page, { type: 'live.confirm.request', card });
  await u.page.waitForTimeout(150);
  assert(await u.page.locator('[data-confirm-id="confirm-info"] .live-info-card').isVisible(), 'an open explanation survives an unchanged refresh');
  assert.equal(await u.page.locator('[data-confirm-id="confirm-info"] .live-info-card').getAttribute('id'), before, 'the explanation id is stable');
  await shot(u, '51-info-open-after-refresh-en-light');
  u.done();
  await u.browser.close();
}


/* ---------- 10. one-click setup: missing, running, cancelled, failed, disk short, Pi retry ---------- */
for (const { lang, theme } of L) {
  const u = await open(lang, theme, [1280, 900], { status: 'setup-missing', history: 'empty' });
  await shot(u, `52-setup-missing-${lang}-${theme}`);
  const primary = u.page.locator('[data-action="live-setup-start"]');
  assert.equal(await primary.count(), 1, 'one primary setup button');
  const line = await u.page.locator('.live-setup-line').innerText();
  assert.match(line, lang === 'zh-CN' ? /引擎 0\.8 GB/ : /Engine 0\.8 GB/);
  assert.match(line, lang === 'zh-CN' ? /模型 18\.4 GB/ : /Model 18\.4 GB/);
  assert.match(line, /Pi 62 MB/);
  assert.equal(await u.page.locator('.live-setup-chip').count(), 1, 'one small change chip');
  assert.equal(await u.page.locator('#live-start-btn').isVisible(), false, 'the start button stays out of the way until ready');
  assert.equal(await u.page.locator('.live-orb').isVisible(), true, 'the orb stays in the centred stage');
  assert.equal(await u.page.locator('#live-orb-module').getAttribute('data-state'), 'idle', 'missing setup keeps the orb in its idle state');
  assert.equal(await u.page.locator('#live-orb-module').getAttribute('data-progress'), '0');
  assert.match(await u.page.evaluate(() => getComputedStyle(document.querySelector('.live-orb-ripple')).animationName), /live-ripple/, 'soft ripples animate around the orb');
  u.done();
  await u.browser.close();
}
{
  const u = await open('zh-CN', 'dark', [720, 400], { status: 'setup-missing', history: 'empty' });
  await shot(u, '52-setup-missing-zh-dark-narrow-short');
  u.done();
  await u.browser.close();
}
{
  const u = await open('en', 'light', [1280, 900], { status: 'setup-missing', history: 'empty' });
  await u.page.click('.live-setup-chip');
  await u.page.waitForSelector('#dlg-live-settings[open]');
  assert(await u.page.locator('#live-model-tier').isVisible(), 'the change chip opens the drawer with the tier picker');
  await u.page.selectOption('#live-model-tier', 'Q3_K_M');
  await u.page.keyboard.press('Escape');
  await u.page.waitForTimeout(150);
  assert.match(await u.page.locator('.live-setup-line').innerText(), /Model 15\.5 GB/, 'tier change updates the size line');
  await shot(u, '53-setup-tier-changed-en-light');
  await u.page.click('[data-action="live-setup-start"]');
  await u.page.waitForSelector('.live-setup-panel[data-mode="running"]');
  await u.page.waitForTimeout(80);
  assert.equal(await u.page.evaluate(() => window.__mockLive.lastSetupReq.tier), 'Q3_K_M', 'the chosen tier is sent to the setup');
  assert.equal(await u.page.locator('#live-orb-module').getAttribute('data-state'), 'downloading', 'the same orb shows the downloading state');
  assert.equal(await u.page.locator('#live-orb-module').getAttribute('data-progress'), '42', 'the orb carries the download percent');
  const runText = await u.page.locator('.live-setup-panel').innerText();
  assert.match(runText, /Step 2 of 5/);
  assert.match(runText, /Downloading engine/);
  assert.match(runText, /42%/);
  assert.match(runText, /48 MB\/s/);
  await shot(u, '54-setup-running-en-light');
  await u.page.click('[data-action="live-setup-cancel"]');
  await u.page.waitForSelector('.live-setup-panel[data-mode="cancelled"]');
  assert.equal(await u.page.evaluate(() => window.__mockLive.lastCancel), 'live-setup-mock', 'cancel stops the backend task');
  assert.match(await u.page.locator('.live-setup-panel').innerText(), /Paused/);
  assert.match(await u.page.locator('.live-setup-panel').innerText(), /Resume/);
  assert.equal(await u.page.locator('#live-orb-module').getAttribute('data-paused'), 'true', 'paused keeps the orb progress ring paused');
  await shot(u, '55-setup-cancelled-en-light');
  await u.page.click('[data-action="live-setup-start"]');
  await u.page.waitForSelector('.live-setup-panel[data-mode="running"]');
  assert.equal(await u.page.evaluate(() => window.__mockLive.lastSetupReq.tier), 'Q3_K_M', 'resume keeps the chosen tier');
  u.done();
  await u.browser.close();
}

{
  // A reloaded page restores the task snapshot from live_status and Resume sends its remembered tier.
  const u = await open('en', 'light', [1280, 900], { status: 'setup-cancelled', history: 'empty' });
  await u.page.click('[data-action="live-setup-start"]');
  await u.page.waitForSelector('.live-setup-panel[data-mode="running"]');
  assert.equal(await u.page.evaluate(() => window.__mockLive.lastSetupReq.tier), 'Q3_K_M', 'Resume after reload sends the tier saved with the task');
  u.done();
  await u.browser.close();
}
for (const mode of ['setup-failed', 'setup-nospace']) {
  const u = await open('en', mode === 'setup-nospace' ? 'dark' : 'light', [1280, 900], { status: mode, history: 'empty' });
  const text = await u.page.locator('.live-setup-panel').innerText();
  if (mode === 'setup-failed') {
    assert.match(text, /The engine did not finish downloading/);
    assert.doesNotMatch(text, /connection reset/);
    assert.equal(await u.page.locator('[data-action="live-setup-choose-folder"]').count(), 0);
    assert.equal(await u.page.locator('#live-orb-module').getAttribute('data-state'), 'failed', 'failed shows a dimmed orb');
    assert.ok(Number(await u.page.evaluate(() => getComputedStyle(document.querySelector('#live-orb-module')).opacity)) < 1, 'the failed orb is dimmed');
  } else {
    assert.match(text, /Not enough disk space/);
    assert.match(text, /20\.6 GB/);
    assert.equal(await u.page.locator('[data-action="live-setup-choose-folder"]').count(), 1);
  }
  assert.equal(await u.page.locator('[data-action="live-setup-start"]').count(), 1, 'retry button');
  await shot(u, `56-${mode}-en-light`);
  u.done();
  await u.browser.close();
}
{
  const u = await open('zh-CN', 'dark', [720, 400], { status: 'setup-nospace', history: 'empty' });
  await shot(u, '56-setup-nospace-zh-dark-narrow-short');
  await u.page.click('[data-action="live-setup-choose-folder"]');
  await u.page.waitForSelector('.live-setup-panel[data-mode="running"]');
  const folders = await u.page.evaluate(() => window.__mockLive.folders);
  assert.deepEqual(folders[0], ['add', 'F:\\Plinth\\hybrid-engine']);
  assert.deepEqual(folders[1], ['activate', 'F:\\Plinth\\hybrid-engine', 'path']);
  assert.equal(await u.page.evaluate(() => window.__plinth.S.settings.library_root), 'F:\\Plinth\\hybrid-engine', 'the shared settings store follows the new library folder');
  assert.ok(await u.page.evaluate(() => !!window.__mockLive.lastSetupReq), 'choosing a folder retries setup there');
  await shot(u, '57-setup-choose-folder-running-zh-dark');
  u.done();
  await u.browser.close();
}
for (const { lang, theme } of L) {
  const u = await open(lang, theme, [1280, 900], { status: 'pi-error', history: 'empty' });
  assert.equal(await u.page.locator('.live-orb').isVisible(), true, 'the orb stays available when only Pi failed');
  assert.equal(await u.page.locator('#live-orb-module').getAttribute('data-state'), 'ready', 'a ready stage keeps the orb in its ready state');
  const note = await u.page.locator('.live-setup-pi').innerText();
  assert.match(note, lang === 'zh-CN' ? /Pi 没有安装完成/ : /Pi did not finish/);
  assert.equal(await u.page.locator('[data-action="live-setup-pi-retry"]').count(), 1);
  await shot(u, `58-pi-retry-${lang}-${theme}`);
  await u.page.click('[data-action="live-setup-pi-retry"]');
  await u.page.waitForSelector('.live-setup-panel[data-mode="running"]');
  assert.ok(await u.page.evaluate(() => !!window.__mockLive.lastSetupReq), 'the Pi retry starts setup');
  u.done();
  await u.browser.close();
}

/* ---------- 11. Pilot command mode: compact controls, picker and deny-default confirmation ---------- */
{
  const log = [
    { seq: 1, ts_ms: 1, action: 'click', target_role: 'button', target_name: 'Refresh', target_aid: 'Refresh', status: 'ok', reason: null, outcome: null, pattern: 'Invoke', text_chars: null, dispatched: true },
    { seq: 2, ts_ms: 2, action: 'type', target_role: 'edit', target_name: 'Name', target_aid: 'Name', status: 'pending_confirmation', reason: 'overwrite', outcome: null, pattern: null, text_chars: 5, dispatched: false },
  ];
  const cua = {
    enabled: true, state: 'running', target: { hwnd: 10, pid: 4242, title: 'Pilot bench.', process_name: 'fixture.exe' },
    task: { id: 1, generation: 1, transcript: 'Click Refresh', source: 'typed', started_ms: 1 },
    paused: false, esc_down: false, pending_card: null, confirm_ready: false, quiet_ms: 650, action_log: log,
  };
  const u = await open('en', 'light', [1280, 900], { status: 'ready', history: 'empty', cua });
  await shot(u, '59-cua-running-en-light');
  await u.page.click('[data-action="live-cua-choose"]');
  await u.page.waitForSelector('#dlg-live-cua[open]');
  await u.page.waitForSelector('.live-cua-window');
  await u.page.click('.live-cua-window[data-hwnd="10"]');
  await u.page.waitForSelector('#live-cua-use:not([disabled])');
  await shot(u, '60-cua-picker-en-light');
  await u.page.click('#live-cua-use');
  await u.page.waitForTimeout(220);
  assert.equal(await u.page.evaluate(() => window.__mockLive.cua.target.hwnd), 10, 'Use window confirms the chosen window');
  await emit(u.page, { type: 'live.confirm.request', card: { id: 'cua-1', kind: 'cua_action', action: 'click', reason: 'send', target: 'Send', window: 'Pilot bench.', default: 'deny' } });
  await u.page.waitForSelector('[data-confirm-id="cua-1"]');
  assert.equal(await u.page.evaluate(() => document.activeElement?.dataset?.action), 'live-confirm-decline', 'a CUA confirmation card defaults to deny focus');
  await shot(u, '61-cua-confirm-en-light');
  await u.page.click('[data-confirm-id="cua-1"] [data-action="live-confirm-decline"]');
  await u.page.waitForTimeout(160);
  u.done();
  await u.browser.close();
}
{
  const cua = {
    enabled: true, state: 'paused', target: { hwnd: 10, pid: 4242, title: 'Pilot bench.', process_name: 'fixture.exe' },
    task: { id: 1, generation: 1, transcript: 'Type Name', source: 'typed', started_ms: 1 },
    paused: true, esc_down: false, pending_card: null, confirm_ready: false, quiet_ms: 650,
    action_log: [{ seq: 1, ts_ms: 1, action: 'type', target_role: 'edit', target_name: 'Name', target_aid: 'Name', status: 'ok', reason: null, outcome: null, pattern: 'Value', text_chars: 4, dispatched: true }],
  };
  const u = await open('zh-CN', 'dark', [720, 900], { status: 'ready', history: 'empty', cua });
  const text = await u.page.locator('.live-cua-panel').innerText();
  assert.match(text, /电脑操作/);
  assert.match(text, /已暂停/);
  assert.match(text, /停止/);
  assert.match(text, /输入 Name · 完成/);
  assert.equal(await u.page.locator('.live-cua-log').getAttribute('aria-label'), '最近操作');
  await shot(u, '62-cua-paused-zh-dark-narrow');
  u.done();
  await u.browser.close();
}

console.log(`\n${shots.length} screenshots in ${out}`);
if (findings.length) {
  
console.log(`${findings.length} screenshots had geometry findings`);
  process.exitCode = 1;
}
