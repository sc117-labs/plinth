// Shared Live mock backend for proof-avatar.mjs: the demo fixtures from proof-live-beta plus a
// holdSession flag so the call-start (connecting) state can be screenshotted before listening.
export function avatarProofSeed(cfg) {
  const HOUR = 3600000;
  const baseInvoke = window.__TAURI__.core.invoke.bind(window.__TAURI__.core);
  const listen = window.__TAURI__.event.listen.bind(window.__TAURI__.event);
  const now = Date.now();
  const makeTiers = (variant) => [
    { id: 'Q4_K_S', file: `${variant === 'abliterated' ? 'MiniCPM-o-5_5-abliterated-FIT' : 'MiniCPM-o-5_5-FIT'}-Q4_K_S.gguf`, bytes: 18391250208, exact: true, default: true, low_memory: false, fits: true, min_vram_gb: 8, recommended_vram_gb: 16, vram_hint: 'recommended', small_card_ram_gb: null, ram_hint_ok: null },
    { id: 'Q3_K_M', file: `${variant === 'abliterated' ? 'MiniCPM-o-5_5-abliterated-FIT' : 'MiniCPM-o-5_5-FIT'}-Q3_K_M.gguf`, bytes: 15503491360, exact: true, default: false, low_memory: true, fits: true, min_vram_gb: 8, recommended_vram_gb: 12, vram_hint: 'recommended', small_card_ram_gb: null, ram_hint_ok: null },
    { id: 'Q4_K_M', file: `${variant === 'abliterated' ? 'MiniCPM-o-5_5-abliterated-FIT' : 'MiniCPM-o-5_5-FIT'}-Q4_K_M.gguf`, bytes: 21134325024, exact: true, default: false, low_memory: false, fits: true, min_vram_gb: 10, recommended_vram_gb: 16, vram_hint: 'recommended', small_card_ram_gb: null, ram_hint_ok: null },
    { id: 'Q5_K_M', file: `${variant === 'abliterated' ? 'MiniCPM-o-5_5-abliterated-FIT' : 'MiniCPM-o-5_5-FIT'}-Q5_K_M.gguf`, bytes: variant === 'abliterated' ? 24563168544 : 24563168576, exact: true, default: false, low_memory: false, fits: true, min_vram_gb: 10, recommended_vram_gb: 24, vram_hint: 'recommended', small_card_ram_gb: null, ram_hint_ok: null },
    { id: 'Q6_K', file: `${variant === 'abliterated' ? 'MiniCPM-o-5_5-abliterated-FIT' : 'MiniCPM-o-5_5-FIT'}-Q6_K.gguf`, bytes: variant === 'abliterated' ? 28358161056 : 28358161088, exact: true, default: false, low_memory: false, fits: true, min_vram_gb: 12, recommended_vram_gb: 24, vram_hint: 'recommended', small_card_ram_gb: null, ram_hint_ok: null },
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
    const variant = window.__mockLive.variant === 'abliterated' ? 'abliterated' : 'original';
    const tiers = makeTiers(variant);
    const mainFile = variant === 'abliterated' ? 'MiniCPM-o-5_5-abliterated-FIT-Q4_K_S.gguf' : 'MiniCPM-o-5_5-FIT-Q4_K_S.gguf';
    const modelDir = variant === 'abliterated' ? 'F:\\Plinth\\models\\SC117\\MiniCPM-o-5_5-abliterated-FIT-GGUF\\main' : 'F:\\Plinth\\models\\SC117\\MiniCPM-o-5_5-FIT-GGUF\\main';
    const model = modelInstalled
      ? { installed: true, source: 'library', dir: modelDir, file: mainFile, model_file: `${modelDir}\\${mainFile}`, kind: 'fit', variant, missing: [] }
      : { installed: false, source: 'none', dir: null, file: null, model_file: null, kind: null, variant, missing: variant === 'abliterated' ? [mainFile] : ['MiniCPM-o-5_5-FIT-Q4_K_S.gguf', 'FIT-Q4-Min.gguf', 'MiniCPM-o-5_5-Q4_K_M.gguf'] };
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
    const setupModel = mode === 'model-missing'
      ? { needed: modelNeeded, installed: modelInstalled, bytes: 18391250208, main_bytes: 18391250208, companions_bytes: 0, exact: true, approx: false, tier: 'Q4_K_S', variant, main_present: false }
      : { needed: modelNeeded, installed: modelInstalled, bytes: modelNeeded ? 18391250208 : 0, exact: true, approx: false, tier: 'Q4_K_S', variant, main_present: false };
    const setup = {
      needed: engineNeeded || modelNeeded || piNeeded,
      ready: installed && modelInstalled,
      engine: { needed: engineNeeded, installed, supported: true, reason: null, bytes: engineNeeded ? 784531297 : 0 },
      model: setupModel,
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
      model_variant: variant,
      model_variants: [{ id: 'original', repo: 'SC117/MiniCPM-o-5_5-FIT-GGUF', default_file: 'MiniCPM-o-5_5-FIT-Q4_K_S.gguf' }, { id: 'abliterated', repo: 'SC117/MiniCPM-o-5_5-abliterated-FIT-GGUF', default_file: 'MiniCPM-o-5_5-abliterated-FIT-Q4_K_S.gguf' }],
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
    variant: cfg.variant === 'abliterated' ? 'abliterated' : 'original',
    lastSetupReq: null,
    lastCancel: null,
    folders: [],
    engineRunning: false,
    session: null,
    holdSession: false,
    releaseSession: null,
    running: null,
    asrSeq: 0,
    lastAsrId: null,
    lastAsrText: '今天下午三点提醒我给妈妈打电话',
    promptsState: {
      max: 4000,
      defaults: {
        live: { id: 'plinth:live', prompt: 'You are the Plinth Live pilot: a warm, direct voice assistant running on this PC.' },
        pi: { id: 'plinth:pi', prompt: 'You are the Plinth coding assistant.' },
      },
      custom: [],
      selected: { live: 'plinth:live', pi: 'plinth:pi' },
    },
  };
  const promptSnapshot = () => structuredClone(window.__mockLive.promptsState);
  const msg = (code, params = {}) => JSON.stringify({ code, params });
  function emit(name, payload) {
    if (window.__proofEmit) { window.__proofEmit(name, payload); return; }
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
      if (window.__mockLive.holdSession) {
        window.__mockLive.releaseSession = () => {
          window.__mockLive.holdSession = false;
          emit('live://event', { type: 'session.created' });
        };
      } else {
        setTimeout(() => emit('live://event', { type: 'session.created' }), 20);
      }
      return makeStatus(window.__mockLive.mode);
    },
    prompts_get: () => promptSnapshot(),
    prompts_select: (req) => {
      const D = window.__mockLive.promptsState;
      const mode = req.mode === 'pi' ? 'pi' : 'live';
      if (req.id === D.defaults[mode].id || D.custom.some((c) => c.id === req.id)) D.selected[mode] = req.id;
      return promptSnapshot();
    },
    prompts_save: (req) => {
      const D = window.__mockLive.promptsState;
      const name = String(req?.name || '').trim();
      const prompt = String(req?.prompt || '');
      const existing = req?.id ? D.custom.find((c) => c.id === req.id) : null;
      let id = existing?.id || '';
      if (existing) { existing.name = name; existing.prompt = prompt; }
      else { id = `custom-${D.custom.length + 1}`; D.custom.push({ id, name, prompt }); }
      return { ...promptSnapshot(), saved_id: id };
    },
    prompts_delete: (req) => {
      const D = window.__mockLive.promptsState;
      D.custom = D.custom.filter((c) => c.id !== req?.id);
      for (const mode of ['live', 'pi']) if (D.selected[mode] === req?.id) D.selected[mode] = D.defaults[mode].id;
      return promptSnapshot();
    },
    live_stop: () => {
      window.__mockLive.engineRunning = false;
      window.__mockLive.session = null;
      window.__mockLive.mode = 'ready';
      emit('live://event', { type: 'live.stopped' });
      return makeStatus(window.__mockLive.mode);
    },
    live_stop_choice: (req) => {
      window.__mockLive.engineRunning = !!req.keep_tasks;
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
    live_confirm_shown: (req) => {
      const id = req && req.id || null;
      if (window.__mockLive) {
        if (!Array.isArray(window.__mockLive.shownReports)) window.__mockLive.shownReports = [];
        window.__mockLive.shownReports.push(id);
      }
      return { ok: true, shown: id };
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
    live_set_model_variant: (req) => {
      window.__mockLive.variant = req?.variant === 'abliterated' ? 'abliterated' : 'original';
      return makeStatus(window.__mockLive.mode);
    },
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
