// Runs in the page before the app: a populated stand-in for the Rust backend (several models, a running one,
// running instances, downloads, long chats, request history, errors). cfg: { scene, lang }
(function (cfg) {
  const now = Date.now(), MIN = 60000, H = 60 * MIN, D = 24 * H, G = 1e9, MiB = 1048576;
  const empty = cfg.scene === 'empty';
  const coded = (code, params = {}) => ({ code, params });
  const hw = {
    source: 'real', probe_ms: 412, os: 'Windows 11', cpu: { name: 'Intel Core i7-14700K', cores: 20, threads: 28 }, ram: { total_gb: 64, free_gb: 41.2 },
    gpus: [{ name: 'NVIDIA GeForce RTX 5070 Ti', vendor: 'nvidia', vram_gb: 16, driver: '581.15', cuda_cc: '12.0' }],
    volumes: [
      { mount: 'C:\\', drive: 'C:', library: 'C:\\Plinth', library_free_gb: 112.4, total_gb: 1000, free_gb: 112.4, media: 'nvme', system: true },
      { mount: 'D:\\', drive: 'D:', library: 'D:\\Plinth', library_free_gb: 624.8, total_gb: 2000, free_gb: 624.8, media: 'nvme', system: false },
    ],
  };
  const file = (repo, name, size, kind = 'model') => ({ id: `${repo}/main/${name}`, name, size_gb: size, hash_state: 'ok', kind });
  const entry = (repo, name, files, age, source = 'download') => ({
    id: `${repo}`, repo, name, source, path: `D:\\Plinth\\models\\${repo.replace('/', '\\')}`,
    files: files.map(([n, s, k]) => file(repo, n, s, k)), size_gb: files.reduce((a, f) => a + f[1], 0), added_ms: now - age,
  });
  const library = empty ? [] : [
    entry('Qwen/Qwen2.5-7B-Instruct-GGUF', 'Qwen2.5-7B-Instruct', [['Qwen2.5-7B-Instruct-Q4_K_M.gguf', 4.68], ['Qwen2.5-7B-Instruct-Q8_0.gguf', 8.1]], 2 * D),
    entry('unsloth/gemma-3-4b-it-GGUF', 'gemma-3-4b-it', [['gemma-3-4b-it-Q4_K_M.gguf', 2.37], ['mmproj-gemma-3-4b-it-f16.gguf', 0.85, 'mmproj']], 5 * D),
    entry('SC117/Qwen4-35B-A3B-abliterated', 'Qwen4-35B-A3B-abliterated', [['Qwen4-35B-A3B-abliterated-q4-lite-00001-of-00003.gguf', 15.4]], 9 * D),
    entry('ggml-org/gpt-oss-20b-GGUF', 'gpt-oss-20b', [['gpt-oss-20b-MXFP4.gguf', 11.1]], 12 * D),
    entry('local/My-Merged-Roleplay-13B-v3-imatrix', 'My-Merged-Roleplay-13B-v3-imatrix', [['My-Merged-Roleplay-13B-v3.imatrix-Q5_K_M.gguf', 9.23]], 30 * D, 'import'),
  ];
  const running = empty || cfg.scene === 'stopped' ? { state: 'stopped', repo: '', name: '', file: '', engine: '', port: 0, pid: 0, vram_mb: 0, ram_mb: 0, ctx: 0, started_ms: 0, tok_s_hint: 0, message: null }
    : { state: cfg.scene === 'error' ? 'error' : 'running', repo: 'Qwen/Qwen2.5-7B-Instruct-GGUF', name: 'Qwen2.5-7B-Instruct', file: 'Qwen2.5-7B-Instruct-Q4_K_M.gguf', library_id: 'Qwen/Qwen2.5-7B-Instruct-GGUF/main/Qwen2.5-7B-Instruct-Q4_K_M.gguf', alias: 'qwen2.5-7b-instruct', engine: 'llama_cpp', port: 17871, pid: 18244, vram_mb: 6900, ram_mb: 1500, ctx: 32768, started_ms: now - 47 * MIN, tok_s_hint: 61, message: cfg.scene === 'error' ? coded('engine_exited', { code: 1, line: 'cudaMalloc failed: out of memory' }) : null };

  const settings = {
    library_roots: ['D:\\Plinth', 'E:\\AI\\Plinth-old'], library_root: 'D:\\Plinth', library_root_chosen: true,
    library_roots_info: [
      { path: 'D:\\Plinth', resolved: 'D:\\Plinth', active: true, exists: true, free_bytes: 624.8 * G, total_bytes: 2000 * G },
      { path: 'E:\\AI\\Plinth-old', resolved: 'E:\\AI\\Plinth-old', active: false, exists: false, free_bytes: null, total_bytes: null },
    ],
    data_dir: 'C:\\Users\\alex\\AppData\\Roaming\\Plinth', data_dir_env: false,
    endpoints: ['https://hf-mirror.com', 'https://huggingface.co'], modelscope_endpoints: [], external_services: [], github_mirrors: ['https://gh-proxy.com'],
    source_order: 'huggingface_only', network_source: 'default', source_plan: [{ kind: 'huggingface', endpoint: 'https://hf-mirror.com' }, { kind: 'huggingface', endpoint: 'https://huggingface.co' }],
    proxy: '', github_token: { saved: false, source: 'anonymous', can_save: true, token_page: 'https://github.com/settings/personal-access-tokens/new' },
    token_set: false, modelscope_token_set: false, gateway_port: 17870, version: '0.1.12', update_mode: 'auto', update_endpoint: 'https://plinth.sc117.org/latest.json',
    language: 'zh-CN', ui_language: cfg.lang || 'zh-CN', theme: 'light', telemetry: false, onboarding: { done: true, step: 8, choices: {} }, chat: {}, api: { thinking_off_by_default: false }, presets: {},
    current_model: empty ? null : { repo: 'Qwen/Qwen2.5-7B-Instruct-GGUF', file: 'Qwen2.5-7B-Instruct-Q4_K_M.gguf', engine: 'llama_cpp' },
    hf_updates: empty ? [] : [{ repo: 'unsloth/gemma-3-4b-it-GGUF', name: 'gemma-3-4b-it', changed: ['gemma-3-4b-it-Q4_K_M.gguf'] }],
    downloads: {},
  };

  /* ---------- catalog ---------- */
  const verdict = (level, reason, vram, ram, engine = 'llama_cpp') => ({ level, reason, vram_gb: vram, ram_gb: ram, disk_gb: vram, ctx: 32768, engine, engine_note: coded('verdict_engine_estimated', { tag: 'b12971' }), verified: false, estimate: true, gpu_layers: null, total_layers: 32, cpu_moe: false, ram_tight: false });
  const card = (repo, params_b, arch, task, downloads, likes, level = 'smooth') => {
    const name = repo.split('/')[1].replace(/-GGUF$/, '');
    const files = ['Q8_0', 'Q6_K', 'Q4_K_M', 'Q3_K_M'].map((q, i) => {
      const size = Math.round(params_b * [1.06, 0.82, 0.61, 0.49][i] * 100) / 100;
      const v = size + 1.5 < 15 ? verdict('smooth', coded('verdict_full_gpu'), size + 1.5, 1.5) : size < 40 ? verdict('slow', coded('verdict_partial', { gpu_layers: 18, total_layers: 32 }), 15, size - 12) : verdict('insufficient', coded('verdict_not_fit', { vram: size * G, ram: size * G, have_vram: 16 * G, have_ram: 41 * G }), size, size);
      return { name: `${name}-${q}.gguf`, quant: q, size_gb: size, split: 1, recommended: false, verdict: v };
    });
    let best = files.findIndex((f) => f.verdict.level === 'smooth'); if (best < 0) best = files.length - 1;
    files[best].recommended = true;
    return { repo, name, author: repo.split('/')[0], params_b, arch, task, summary: coded('demo_summary', { id: 'qwen25_7b' }), downloads, likes, verified: false, engines: ['llama_cpp'], files, recommended: best, verdict: files[best].verdict, moe: false };
  };
  const cards = [
    card('Qwen/Qwen2.5-7B-Instruct-GGUF', 7.62, 'qwen2', 'text', 3410000, 402),
    card('bartowski/Llama-3.2-3B-Instruct-GGUF', 3.21, 'llama', 'text', 2960000, 214),
    card('Qwen/Qwen2.5-0.5B-Instruct-GGUF', 0.49, 'qwen2', 'text', 1840000, 96),
    card('unsloth/gemma-3-4b-it-GGUF', 3.88, 'gemma3', 'text_vision', 1120000, 188),
    card('bartowski/Qwen2.5-Coder-14B-Instruct-GGUF', 14.77, 'qwen2', 'text', 920000, 151),
    card('bartowski/Mistral-Small-3.2-24B-Instruct-2506-GGUF', 23.6, 'mistral3', 'text', 640000, 118),
    card('bartowski/Llama-3.3-70B-Instruct-GGUF', 70.6, 'llama', 'text', 780000, 190),
    card('unsloth/Qwen3-30B-A3B-GGUF', 30.5, 'qwen3moe', 'text', 870000, 260),
  ];
  const cardFor = (repo) => cards.find((c) => c.repo === repo) || null;

  /* ---------- engines ---------- */
  const installedBuild = (version, backend, role) => ({ version, backend, value: `${version}-${backend}`, role });
  const engines = [
    { id: 'llama_cpp', name: 'llama.cpp', role: 'general', note: coded('engine_note_llama'), build: 'llama.cpp b12971 (CUDA 13)', builds: [installedBuild('b12971', 'cuda13', 'active'), installedBuild('b12820', 'cuda12', 'previous')], active_state: 'ok', previous_state: 'ok', linked: false, size_mb: 0, needs_convert: false, installed: true, found: [{ engine: 'llama_cpp', name: 'llama.cpp', version: 'b12500', backend: 'CUDA 12', root: 'E:\\tools\\llama.cpp-b12500-bin-win-cuda', exe: 'E:\\tools\\llama.cpp-b12500-bin-win-cuda\\llama-server.exe', origin: 'folder', size_bytes: 1.4 * G, commit: null, linked: false, recognition: null, missing: [], usable: true }], warning: null, support: { level: 'works', reasons: [] } },
    ...[['strata', 'Strata', 'engine_note_strata', false, 380], ['polystrata', 'PolyStrata', 'engine_note_polystrata', true, 0], ['basalt', 'Basalt', 'engine_note_basalt', false, 220]].map(([id, name, note, installed, mb]) => ({
      id, name, role: 'specialist', note: coded(note), build: installed ? 'PolyStrata 0.7.1 · CUDA 13' : '', builds: installed ? [installedBuild('0.7.1', 'cuda13', 'active')] : [], active_state: installed ? 'ok' : 'absent', previous_state: 'absent', size_mb: mb, needs_convert: id !== 'polystrata', installed,
      ram: { need_gb: 24, free_gb: 41.2 }, ram_note: null, support: { level: 'works', reasons: [] },
      install_parts: installed ? [] : [{ name: 'engine', label: `${name} engine`, bytes: mb * MiB, present: false }, { name: 'cuda', label: 'CUDA runtime', bytes: 640 * MiB, present: false }], install_note: null, native_pack: { known: false }, found: [],
    })),
  ];

  /* ---------- downloads ---------- */
  const planOf = (repo, f, size) => ({ id: 'plan-1', repo, name: repo.split('/')[1].replace(/-GGUF$/, ''), file: f, engine: 'llama_cpp', library_root: 'D:\\Plinth', library_root_resolved: 'D:\\Plinth', downloads: [{ name: f, size_gb: size, reuse: false }], download_gb: size });
  const tasks = empty ? [] : [
    { task_id: 'task-11', kind: 'prepare', mode: 'download_only', plan: planOf('bartowski/Mistral-Small-3.2-24B-Instruct-2506-GGUF', 'Mistral-Small-3.2-24B-Instruct-2506-Q4_K_M.gguf', 14.4), repo: 'bartowski/Mistral-Small-3.2-24B-Instruct-2506-GGUF', engine: 'llama_cpp', library_root: 'D:\\Plinth', library_root_resolved: 'D:\\Plinth', started_ms: now - 6 * MIN, paused: false, can_pause: true, can_cancel: true, steps: { check: { state: 'done' }, download: { state: 'running', pct: 0.43, bytes_done: 6.19 * G, bytes_total: 14.4 * G, rate_bps: 38 * MiB, ts_ms: now, file: 'Mistral-Small-3.2-24B-Instruct-2506-Q4_K_M.gguf', endpoint: 'https://hf-mirror.com' } } },
    { task_id: 'task-12', kind: 'prepare', mode: 'download_only', plan: planOf('bartowski/Llama-3.2-3B-Instruct-GGUF', 'Llama-3.2-3B-Instruct-Q4_K_M.gguf', 1.96), repo: 'bartowski/Llama-3.2-3B-Instruct-GGUF', engine: 'llama_cpp', library_root: 'D:\\Plinth', library_root_resolved: 'D:\\Plinth', started_ms: now - 30 * MIN, paused: true, can_resume: true, can_cancel: true, steps: { check: { state: 'done' }, download: { state: 'paused', pct: 0.71, bytes_done: 1.39 * G, bytes_total: 1.96 * G } } },
  ];
  const rec = (id, repo, f, outcome, age, total, extra = {}) => ({ id, repo, file: f, engine: 'llama_cpp', name: repo.split('/')[1].replace(/-GGUF$/, ''), mode: 'download_only', outcome, ended_ms: now - age, started_ms: now - age - 9 * MIN, bytes_done: outcome === 'done' ? total : total * 0.3, bytes_total: total, pct: outcome === 'done' ? 1 : 0.3, library_root: 'D:\\Plinth', library_root_resolved: 'D:\\Plinth', ...extra });
  const history = empty ? [] : [
    rec('h1', 'Qwen/Qwen2.5-7B-Instruct-GGUF', 'Qwen2.5-7B-Instruct-Q4_K_M.gguf', 'done', 2 * D, 4.68 * G),
    rec('h2', 'bartowski/Llama-3.3-70B-Instruct-GGUF', 'Llama-3.3-70B-Instruct-Q4_K_M.gguf', 'failed', 3 * D, 42.5 * G, { error: { code: 'download_all_sources_failed', params: { detail: 'hf-mirror.com: HTTP 503; huggingface.co: connection timed out' }, step: 'download' } }),
    rec('h3', 'unsloth/gemma-3-4b-it-GGUF', 'gemma-3-4b-it-Q4_K_M.gguf', 'cancelled', 6 * D, 2.37 * G),
  ];

  /* ---------- instances ---------- */
  const def = (alias, engine, version, model, devices) => ({ schema: 1, alias, model_alias: 'main', created_at: '2026-12-11T00:00:00Z', updated_at: '2026-12-11T00:00:00Z', engine: { id: engine, version: version || null, backend: version ? 'cuda13' : null, commit: null, build_dir: version ? `engines/${engine}/${version}-cuda13` : null }, model: { sha256: null, library_id: `owner/repo/main/${model}`, name: model, size_bytes: 18 * G, shards: 1 }, launch: { devices } });
  const inst = (alias, engine, version, model, state, port, more = {}) => ({ alias, model_alias: 'main', state, published: state === 'running', port, pid: port ? 4321 : null, started_at: '2026-12-11T00:00:00Z', engine, model, run_dir: `runs/${alias}/2026-12-11T00-00-00`, queue: { in_flight: state === 'running' ? 1 : 0, queued: 0, waiters: 0, refused_total: 0, cancelled_total: 0 }, last_exit: null, note: null, error: null, definition: def(alias, engine, version, model, 'auto'), ...more });
  const instances = empty ? [] : [
    inst('coder', 'polystrata', '0.7.1', 'Qwen4-35B-A3B-Q4_K_XL.gguf', 'running', 17880),
    inst('writer', 'llama_cpp', 'b12971', 'Qwen2.5-7B-Instruct-Q4_K_M.gguf', 'failed', null, { last_exit: { line: 'llama_init_from_gpu: failed to allocate 12.4 GB of device memory', code: 1 } }),
    inst('translator', 'llama_cpp', 'b12971', 'gemma-3-4b-it-Q4_K_M.gguf', 'stopped', null),
    inst('draft', 'llama_cpp', '', 'gpt-oss-20b-MXFP4.gguf', 'stopped', null, { model_alias: null, note: 'no build is installed for this instance yet' }),
  ];

  /* ---------- monitor ---------- */
  const N = 180, ts = [...Array(N)].map((_, i) => now - (N - i) * 5000);
  const wave = (base, amp, k) => ts.map((_, i) => Math.round(base + amp * Math.sin(i / k) + (amp / 3) * Math.sin(i / 3.1)));
  const series = { ts, vram_mib: wave(9200, 500, 17), ram_mib: wave(23000, 900, 29), gpu_util: wave(62, 30, 9), temp_c: wave(64, 5, 21), power_w: wave(212, 60, 13) };
  const model = empty || cfg.scene === 'stopped' ? { state: 'idle' } : { state: 'generating', alias: 'qwen2.5-7b-instruct', engine: 'llama_cpp', state_since_ms: now - 12000, requests_in_flight: 1, requests_total: 184, ctx_used: 5820, ctx_max: 32768, ctx_source: 'slots', engine_speed: { decode_tps: 61.4, prefill_tps: 820 }, avg_speed: { decode_tps: 58.2, prefill_tps: 760 } };
  const request = (i) => ({ ts_ms: now - i * 7 * MIN - MIN, model: i % 3 ? 'qwen2.5-7b-instruct' : 'gemma-3-4b-it', result: i === 4 ? 'error' : i === 7 ? 'cancelled' : 'ok', source: i % 4 ? 'app' : 'api', remote: i % 5 === 0, prompt_tokens: 300 + (i * 347) % 4200, completion_tokens: 80 + (i * 193) % 900, ttft_ms: 180 + (i * 71) % 700, decode_tps: 48 + (i * 13) % 21, prefill_tps: 600 + (i * 47) % 300, duration_ms: 1500 + (i * 977) % 9000, total_ms: 1500 + (i * 977) % 9000, status: i === 4 ? 500 : 200, error: i === 4 ? 'the request exceeds the available context size' : null });
  const recent = empty ? [] : [...Array(20)].map((_, i) => request(19 - i));
  const sample = { ts_ms: now, source: 'nvml', gpus: [{ index: 0, name: 'NVIDIA GeForce RTX 5070 Ti', source: 'nvml', vram_used_mib: 9410, vram_total_mib: 16303, gpu_util_percent: 78, temperature_c: 66, power_w: 241, power_limit_w: 300 }], ram: { used_bytes: 23.4 * 1024 * MiB, total_bytes: 64 * 1024 * MiB }, model };
  const metricsHistory = (range) => {
    const bucket = range === '1h' ? MIN : range === '30d' ? D : H, n = range === '1h' ? 60 : range === '24h' ? 24 : range === '7d' ? 168 : 30;
    const reqs = empty ? [] : [...Array(40)].map((_, i) => request(i));
    return { available: true, range, from_ms: now - n * bucket, to_ms: now, bucket: range === '1h' ? 'minute' : range === '30d' ? 'day' : 'hour', bucket_ms: bucket, tz_offset_minutes: 480, models: ['gemma-3-4b-it', 'qwen2.5-7b-instruct'], summary: { requests: reqs.length, errors: 1, cancelled: 1, remote: 8, prompt_tokens: 91240, completion_tokens: 22815, avg_decode_tps: 57.4, avg_prefill_tps: 742, avg_ttft_ms: 412 }, series: [...Array(n)].map((_, i) => ({ ts_ms: now - (n - i) * bucket, requests: (i * 7) % 11, errors: i % 13 === 0 ? 1 : 0, prompt_tokens: (i * 911) % 6000, completion_tokens: (i * 419) % 2200, decode_tps: 50 + (i % 9), ttft_ms: 300 + (i % 7) * 40 })), requests: reqs, truncated: false };
  };
  const logs = empty ? [] : [...Array(60)].map((_, i) => ({ ts_ms: now - (60 - i) * 9000, level: i % 23 === 0 ? 'error' : i % 11 === 0 ? 'warn' : 'info', source: ['engine', 'gateway', 'download', 'app'][i % 4], text: i % 23 === 0 ? 'llama_init_from_gpu: failed to allocate 12.4 GB of device memory' : i % 11 === 0 ? 'hf-mirror.com answered HTTP 503, trying the next source' : ['slot update_slots: id 0 | task 41 | prompt done, n_tokens = 5820', 'POST /v1/chat/completions 200 in 4132 ms', 'Mistral-Small-3.2-24B-Instruct-2506-Q4_K_M.gguf 43% 38.0 MiB/s', 'Settings saved'][i % 4] }));

  const remote = { enabled: false, management_remote: false, listen: '127.0.0.1', port: 17870, bound: '127.0.0.1:17870', live_remote: false, listening: true, remote_refused: false, survives_restart: false, host_up: true, has_access_key: false, has_management_key: false, addresses: [], urls: [], loopback_url: 'http://127.0.0.1:17870/v1', lan: { enabled: false, require_key: false }, admin_urls: [], admin_url: 'http://127.0.0.1:17870/admin', clients: [] };

  const answers = {
    hardware_profile: () => hw,
    settings_get: () => settings,
    settings_set: (r) => Object.assign(settings, r.patch),
    instance_status: () => ({ instance: window.model, launch_spec: window.model.state === 'stopped' ? null : 'llama-server.exe -m Qwen2.5-7B-Instruct-Q4_K_M.gguf -c 32768 -ngl 99 --host 127.0.0.1 --port 17871' }),
    gateway_status: () => ({ listening: true, address: '127.0.0.1:17870', base_url: 'http://127.0.0.1:17870/v1', error: null, requests: empty ? 0 : 184, active_model: window.model.state === 'running' ? window.model.alias : null }),
    library_list: () => library,
    engine_list: () => engines,
    engine_scan_list: () => ({ folders: empty ? [] : ['E:\\tools'], env: [] }),
    engine_updates_check: () => ({ checked_ms: now - H, engines: empty ? [] : [{ engine: 'llama_cpp', current: 'b12971', latest: 'b13040', available: true, checked_ms: now - H, size_bytes: 420 * MiB, notes_url: 'https://github.com/ggml-org/llama.cpp/releases' }] }),
    engine_update_status: () => ({ busy: false, progress: null, last: null }),
    task_active: () => ({ tasks, partials: [], history, library_root: 'D:\\Plinth', library_root_resolved: 'D:\\Plinth' }),
    instances_list: () => ({ instances, rows: instances, library: 'D:\\Plinth', routing: !empty, routing_source: 'desktop', refused: null, migration: null }),
    instance_logs: (r) => ({ alias: r.alias, path: `D:\\Plinth\\runs\\${r.alias}\\engine.log`, lines: logs.slice(-12).map((l) => l.text), text: logs.slice(-12).map((l) => l.text).join('\n') }),
    metrics_snapshot: () => (empty ? { available: false } : { available: true, sample, series, model, recent_requests: recent, status: { interval_ms: 1000 } }),
    metrics_history: (r) => metricsHistory(r.range),
    logs_tail: () => logs,
    remote_status: () => remote,
    remote_keys: () => ({ access_key: null, management_key: null }),
    hub_call: (r) => {
      if (r.path === '/models') return { status: 200, body: { object: 'list', data: library.map((l) => ({ id: `${l.repo}/main/${l.files[0].name}`, name: l.name, api_name: l.name.toLowerCase(), vision: /gemma/.test(l.name), mmproj: /gemma/.test(l.name) ? l.files[1].name : null, auto_load: 'deny', profiles: [], default_profile: null, loaded: window.model.state === 'running' && window.model.file === l.files[0].name, repo: l.repo, files: l.files })) } };
      if (r.path === '/models/params') return { status: 200, body: { model: 'x', path: 'D:\\Plinth\\params\\x.launch.json', exists: false, file: null, fingerprint: null } };
      if (r.path === '/params/catalog') return { status: 200, body: { schemaVersion: 1, engine: 'llama_cpp', native: false, owned_flags: ['--port', '--host', '-m'], params: [] } };
      if (r.path === '/models/fit') return { status: 200, body: { fits: true, estimated: true, need_vram_bytes: 8 * G, need_ram_bytes: 2 * G, offload: 'All on the GPU' } };
      return { status: 404, body: { error: { code: 'hub_route_not_allowed', params: {}, message: 'no' } } };
    },
    hub_search: () => cards,
    hub_search_page: () => ({ cards: cards.slice(0, 6), next: 'n', has_more: true }),
    hub_probe: (r) => { const c = cardFor(r.repo) || cards[0]; return { repo: c.repo, revision: 'main', endpoint: 'hf-mirror.com', took_ms: 640, files: c.files.map((f) => ({ name: f.name, size_bytes: f.size_gb * G, lfs_sha256_prefix: '9f2c41d07a1be3c5' })), arch: c.arch, layers: 28, kv_heads: 4, head_dim: 128, ctx_train: 32768, experts: null, chat_template: true, header_bytes_read: 2 * MiB, weights_downloaded_bytes: 0, supported: true, support_source: coded('probe_support_source', { tag: 'b12971', count: 120 }) }; },
    hub_compat: (r) => (cardFor(r.repo) || cards[0]).verdict,
    catalog_starters: () => ({ tier: 'high', tier_vram_gb: 16, detected_vram_gb: 16, picks: [{ role: 'try', card: cards[2] }, { role: 'daily', card: cards[0] }, { role: 'strongest', card: cards[4] }] }),
    prepare_plan: (r) => { const c = cardFor(r.repo) || cards[0]; const f = c.files.find((x) => x.name === r.file) || c.files[c.recommended]; const have = library.some((l) => l.repo === r.repo && l.files.some((x) => x.name === f.name)); const dl = have ? 0 : f.size_gb; return { id: 'plan-7', repo: c.repo, name: c.name, file: f.name, quant: f.quant, engine: r.engine || 'llama_cpp', engine_name: 'llama.cpp', library_root: 'D:\\Plinth', downloads: [{ name: f.name, size_gb: f.size_gb, reuse: have }], download_gb: dl, reuse_gb: have ? f.size_gb : 0, disk_needed_gb: dl, source_order: 'huggingface_only', source_plan: settings.source_plan, free_gb: 624.8, ok: true, problems: [], needs_convert: false, verdict: f.verdict, engine_install: { needed: false, label: 'llama.cpp b12971 (CUDA 13)', size_mb: 0 }, steps: [{ key: 'check', label_key: 'prepare.step.check', detail: coded('plan_step_check') }, { key: 'download', label_key: 'prepare.step.download', detail: have ? coded('plan_step_dl_reuse') : coded('plan_step_download', { size: dl * G }) }, { key: 'convert', label_key: 'prepare.step.convert', detail: coded('plan_step_no_convert') }, { key: 'launch', label_key: 'prepare.step.launch', detail: coded('plan_step_launch') }] }; },
    last_good_config: () => null,
    mtp_status: () => ({ items: [] }),
    chat_capabilities: () => ({ model: window.model.name, vision: true, tools: { supported: true, why: 'chat_template' } }),
    update_status: () => ({ state: empty ? 'idle' : 'available', current: '0.1.12', version: '0.1.13', notes: '- Faster model switching\n- Fixes for resumed downloads', checked_ms: now - H, mode: 'auto', size_bytes: 24 * MiB }),
    linux_update_status: () => null,
    legacy_notice: () => ({ show: false }),
    audio_hosts_status: () => ({ hosts: [], asr: null, tts: null }),
    about_info: () => ({ version: '0.1.12', publisher: 'SC117', license: 'Apache-2.0', notices: 'Third party notices\n\nllama.cpp (MIT)\n'.repeat(20), notices_path: 'C:\\Program Files\\Plinth\\licenses\\THIRD-PARTY-NOTICES.txt' }),
    cli_info: () => ({ supported: true, installed: true, on_path: false, dir: 'C:\\Users\\alex\\AppData\\Local\\Plinth\\bin', path: 'C:\\Users\\alex\\AppData\\Local\\Plinth\\bin\\plinth.exe' }),
    feedback_info: () => ({ repo: 'https://github.com/Scorp1o117/plinth', issues: 'https://github.com/Scorp1o117/plinth/issues', can_sign_in: true, signed_in: false, starred: false, login: null, links: { repo: 'https://github.com/Scorp1o117/plinth' } }),
    issue_prefill: () => ({ preview_id: 'p1', title: 'Bug: the model does not start', body: '**What happened**\nThe model does not start.\n\n**Version** 0.1.12\n**GPU** RTX 5070 Ti\n\n```\nllama_init_from_gpu: failed to allocate\n```', url: 'https://github.com/x', length: 320, log_lines_included: 20, log_lines_total: 200, attach_diagnostics: false }),
    cache_scan: () => ({ total_bytes: 8.4 * G, items: [], groups: [] }),
    network_diagnose: () => ({ report: { rows: [], order: [] }, network_source: 'default', source: 'real' }),
    engine_install_plan: () => ({ engine: 'strata', confirm: { required: true, title: '', download_bytes: 1020 * MiB, disk_bytes: 2 * G, free_bytes: 624 * G, reasons: [] }, download_bytes: 1020 * MiB }),
    library_remove_plan: (r) => { const l = library.find((x) => r.id.startsWith(x.id)) || library[0]; const b = l.size_gb * G; return { id: r.id, manifest_id: l.repo, model_dir: l.path, library_files: l.files.map((f) => ({ path: `${l.path}\\${f.name}`, size: f.size_gb * G, link_count: 1 })), library_bytes: b, blobs: [], blob_bytes: 0, source_folder: null, sources: [], source_bytes: 0, shared_sources: [], frees_now_bytes: b, frees_after_empty_bytes: b, blocked: null }; },
    open_url: () => null,
  };

  window.model = running;
  window.__missing = new Set();
  const inner = window.__TAURI__.core.invoke;
  const fake = window.fake;
  fake.instance = () => window.model;
  if (!empty) {
    fake.piInstalled = true;
    const zh = (cfg.lang || 'zh-CN').startsWith('zh');
    const target = { kind: 'local', model: running.library_id || 'Qwen/Qwen2.5-7B-Instruct-GGUF/main/Qwen2.5-7B-Instruct-Q4_K_M.gguf', instance_alias: 'qwen2.5-7b-instruct' };
    const usage = { usage: { ttft_ms: 312, total_tokens: 1284, completion_tokens: 486, prompt_tokens: 798, prefill_tps: 812.4, decode_tps: 61.3, tokens: 486, tok_s: 61.3, elapsed_ms: 8240, reading_requests: null, reading_ms: null }, model: 'Qwen2.5-7B-Instruct', finish_reason: 'stop' };
    const long = zh
      ? '可以。下面是一个按周排好的计划：\n\n## 第一周：打基础\n- 每天 30 分钟，先把**发音**和常用问候语练熟\n- 记 80 个高频词，用例句记忆\n\n## 第二周：能开口\n1. 点餐、问路、购物三个场景\n2. 每个场景录音一次，回放对比\n\n| 时间 | 内容 | 时长 |\n|---|---|---|\n| 早上 | 单词复习 | 10 分钟 |\n| 晚上 | 情景对话 | 20 分钟 |\n\n```python\nfrom datetime import date, timedelta\nfor day in range(14):\n    print(date.today() + timedelta(days=day), "review", day % 3)\n```\n\n需要我把它改成只有周末学习的版本吗'
      : 'Sure. Here is a two week plan:\n\n## Week one: foundations\n- 30 minutes a day on **pronunciation** and greetings\n- Learn 80 frequent words through example sentences\n\n## Week two: speaking\n1. Ordering food, asking the way, shopping\n2. Record each scene once and compare\n\n| When | What | Time |\n|---|---|---|\n| Morning | Vocabulary review | 10 min |\n| Evening | Role play | 20 min |\n\n```python\nfrom datetime import date, timedelta\nfor day in range(14):\n    print(date.today() + timedelta(days=day), "review", day % 3)\n```\n\nShall I make a weekends-only version?';
    const q = zh ? ['帮我做一个两周的日语入门计划', '把第二周的内容再细化一下，我每天大概只有二十分钟，而且通勤路上没法出声练习'] : ['Make me a two week beginner plan for Japanese', 'Detail week two. I only have about twenty minutes a day and cannot speak aloud on my commute'];
    const titles = zh ? ['两周日语入门计划', '周报润色', '解释一下什么是量化', '旅行清单：京都五日', '给房东的邮件怎么写比较客气又不失立场'] : ['Two week Japanese plan', 'Polish my weekly report', 'What is quantization', 'Packing list: five days in Kyoto', 'A polite but firm email to my landlord about the deposit'];
    titles.slice(1).forEach((t, i) => fake.seed({ title: t, target, updated_at: now - (i + 1) * D * 2, pinned: i === 0, turns: [[t, long.slice(0, 120), usage]] }));
    fake.seed({ title: titles[0], target, updated_at: now - 3 * MIN, turns: [[q[0], long, usage], [q[1], long, usage]] });
    fake.seed({ title: zh ? 'Pi：整理下载文件夹' : 'Pi: tidy the downloads folder', target, updated_at: now - 5 * H, settings: { mode: 'pi', pi_workspace: 'D:\\Projects\\notes' }, turns: [[zh ? '看看这个文件夹里有什么，帮我分类' : 'Look at this folder and sort it', zh ? '我先列出文件，再给出分类建议：文档 12 个，图片 34 个，安装包 5 个' : 'I listed the files first. 12 documents, 34 images, 5 installers', usage]] });
  }
  window.__TAURI__.core.invoke = async (cmd, args) => {
    if (cmd === 'byok_get') return null;
    if (fake.handles(cmd)) return fake.handle(cmd, args?.req);
    if (cmd in answers) return structuredClone(await answers[cmd](args?.req || {}));
    window.__missing.add(cmd);
    if (/list|tail|history/.test(cmd)) return [];
    return {};
  };
})
