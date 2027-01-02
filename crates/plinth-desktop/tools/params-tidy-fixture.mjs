// Catalog and launch-file fixtures for the Parameters screen evidence (tools/shoot-params-tidy.mjs) and its tests.
// They mirror the shape `GET /params/catalog` answers (crates/plinth-engines/src/params.rs) for every engine, including
// the unsupported entries the real backend still returns (the screen must not draw them). No backend, engine or model
// file is involved.

const ALL = ['llama_cpp', 'strata', 'polystrata', 'basalt', 'basalt_ada', 'ninfer', 'kvmem'];
const TUNING_SUPPORTED = {
  llama_cpp: ['cache_type', 'flash_attn', 'batch', 'threads', 'parallel', 'projector_on_cpu', 'drafting', 'devices', 'yarn_target'],
  strata_native: ['cache_type', 'vram_reserve_mib', 'devices'],
  strata_gguf: ['cache_type', 'vram_reserve_mib', 'ram_keep_gib', 'pool_workers', 'prefill', 'conversation_cache_mib', 'devices', 'mmap_experts', 'vision_gpu', 'vision_max_tokens'],
  polystrata: ['cache_type', 'threads', 'vram_reserve_mib', 'conversation_cache_mib', 'drafting', 'devices'],
  kvmem: ['cache_type', 'vram_reserve_mib', 'prefill', 'devices'],
  basalt: ['cache_type', 'devices', 'parallel', 'resident_experts', 'resident_budget_gib', 'checkpoint_pool_mib', 'fit_max_tokens', 'spec'],
  ninfer: [
    'parallel', 'prefill', 'drafting', 'devices',
    'ninfer_kv_dtype', 'ninfer_kv_capacity', 'ninfer_host_kv_mib', 'ninfer_host_cache_mib',
    'ninfer_kv_headroom_mib', 'ninfer_cuda_graphs', 'ninfer_cuda_graph_allowance_mib',
    'ninfer_disk_kv_path', 'ninfer_disk_kv_gib', 'ninfer_disk_kv_restore',
    'ninfer_kv_ring', 'ninfer_kv_ring_window', 'ninfer_kv_ring_retrieve',
    'ninfer_default_max_tokens', 'ninfer_reasoning_effort', 'ninfer_thinking_budget',
    'ninfer_temperature', 'ninfer_top_p', 'ninfer_top_k', 'ninfer_presence_penalty',
    'ninfer_min_p', 'ninfer_greedy', 'ninfer_structured_output',
    'ninfer_vision', 'ninfer_vision_residency', 'ninfer_vision_max_merged', 'ninfer_media_cache_mib',
    'ninfer_context_cache_policy', 'ninfer_max_shared_prefixes', 'ninfer_derive_session_keys',
    'ninfer_auto_long_anchors', 'ninfer_long_anchor_spacing',
    'ninfer_draft_tokens', 'ninfer_mtp_attention_window',
  ],
};
const KV_OPTIONS = {
  llama_cpp: ['f32', 'f16', 'bf16', 'f8_e4m3', 'q8_0', 'q4_0', 'q4_1', 'iq4_nl', 'q5_0', 'q5_1'],
  strata: ['f16', 'q8_0', 'q4_0'],
  polystrata: ['f16', 'q8_0', 'q4_0', 'nvfp4'],
  basalt: ['nvfp4'],
  basalt_ada: ['nvfp4'],
  kvmem: ['f16', 'q8_0'],
};

const spec = (key, kind, group, label, why, extra = {}) => ({
  key, kind, group, label, description: why, unit: 'none', default: null, options: [], requires_restart: true,
  engines: ALL, formats: ['gguf', 'strata', 'basalt', 'ninfer'], advanced: false, supported: true, why_not: null, notes: [], ...extra,
});

function baseSpecs(native) {
  const strataFormats = native ? ['strata'] : ['gguf'];
  const llama = ['llama_cpp'];
  const basalt = ['basalt', 'basalt_ada'];
  return [
    spec('context', 'number', 'basics', 'params.context', 'params.context_why', { formats: ['gguf', 'strata', 'basalt', 'ninfer'] }),
    spec('engine', 'enum', 'basics', 'params.engine', 'params.engine_why', { options: ['llama_cpp', 'ninfer', 'strata', 'polystrata', 'basalt', 'basalt_ada', 'kvmem'] }),
    spec('preset', 'enum', 'basics', 'params.preset', 'params.preset_why', { options: ['balanced', 'long_context', 'low_vram'] }),
    spec('alias', 'text', 'basics', 'params.alias', 'params.alias_why', { advanced: true }),
    spec('gpu_layers', 'number', 'memory', 'params.gpu_layers', 'params.gpu_layers_why', { unit: 'layers', engines: llama, formats: ['gguf', 'strata', 'basalt'] }),
    spec('n_cpu_moe', 'number', 'memory', 'params.cpu_moe', 'params.cpu_moe_why', { unit: 'layers', engines: llama, formats: ['gguf', 'strata', 'basalt'] }),
    spec('tuning.vram_reserve_mib', 'number', 'memory', 'params.vram_reserve', 'params.vram_reserve_why', { unit: 'MiB', engines: ['strata', 'polystrata', 'llama_cpp', 'kvmem'], formats: ['gguf', 'strata'], advanced: true }),
    spec('tuning.ram_keep_gib', 'number', 'memory', 'params.ram_keep', 'params.ram_keep_why', { unit: 'GiB', engines: ['strata'], formats: strataFormats, advanced: true }),
    spec('tuning.cache_type', 'enum', 'speed', 'params.cache_type', 'params.cache_type_why', { engines: ['llama_cpp', 'strata', 'polystrata', 'basalt', 'basalt_ada', 'kvmem'], formats: ['gguf', 'strata', 'basalt'], options: ['f16', 'q8_0', 'q4_0'] }),
    spec('tuning.resident_experts', 'bool', 'memory', 'params.resident_experts', 'params.resident_experts_why', { engines: basalt, formats: ['basalt'] }),
    spec('tuning.resident_budget_gib', 'number', 'memory', 'params.resident_budget', 'params.resident_budget_why', { unit: 'GiB', engines: basalt, formats: ['basalt'], advanced: true }),
    spec('tuning.spec', 'number', 'speed', 'params.spec', 'params.spec_why', { unit: 'tokens', engines: basalt, formats: ['basalt'], advanced: true }),
    spec('tuning.yarn_target', 'number', 'speed', 'params.yarn_target', 'params.yarn_target_why', { unit: 'tokens', engines: ['llama_cpp'], formats: ['gguf'], advanced: true }),
    spec('tuning.flash_attn', 'bool', 'speed', 'params.flash_attn', 'params.flash_attn_why', { engines: llama, formats: ['gguf', 'strata', 'basalt'] }),
    spec('tuning.batch', 'enum', 'speed', 'params.batch', 'params.batch_why', { unit: 'tokens', engines: llama, formats: ['gguf', 'strata', 'basalt'], options: ['128', '256', '512', '1024', '2048'] }),
    spec('tuning.threads', 'number', 'speed', 'params.threads', 'params.threads_why', { unit: 'threads', engines: ['llama_cpp', 'strata', 'polystrata'], formats: ['gguf', 'strata'] }),
    spec('tuning.parallel', 'number', 'speed', 'params.parallel', 'params.parallel_why', { unit: 'requests', engines: ['llama_cpp', 'basalt', 'basalt_ada', 'ninfer'], formats: ['gguf', 'strata', 'basalt', 'ninfer'], advanced: true }),
    spec('tuning.drafting', 'enum', 'speed', 'params.drafting', 'params.drafting_why', { engines: ['llama_cpp', 'polystrata', 'ninfer'], formats: ['gguf', 'strata', 'ninfer'], options: ['auto', 'mtp', 'off'] }),
    spec('tuning.devices', 'cards', 'speed', 'params.devices', 'params.devices_why', { formats: ['gguf', 'strata', 'basalt', 'ninfer'] }),
    spec('tuning.projector_on_cpu', 'bool', 'advanced', 'params.projector_on_cpu', 'params.projector_on_cpu_why', { engines: llama, formats: ['gguf', 'strata', 'basalt'] }),
    spec('tuning.conversation_cache_mib', 'number', 'advanced', 'params.conversation_cache', 'params.conversation_cache_why', { unit: 'MiB', engines: ['strata', 'polystrata'], formats: ['gguf', 'strata'], options: ['auto'] }),
    spec('tuning.checkpoint_pool_mib', 'number', 'advanced', 'params.checkpoint_pool', 'params.checkpoint_pool_why', { unit: 'MiB', engines: basalt, formats: ['basalt'], advanced: true }),
    spec('tuning.fit_max_tokens', 'bool', 'advanced', 'params.fit_max_tokens', 'params.fit_max_tokens_why', { engines: basalt, formats: ['basalt'], advanced: true }),
    spec('tuning.mmap_experts', 'bool', 'memory', 'params.mmap_experts', 'params.mmap_experts_why', { engines: ['strata'], formats: ['gguf'] }),
    spec('tuning.vision_gpu', 'bool', 'advanced', 'params.vision_device', 'params.vision_device_why', { engines: ['strata'], formats: ['gguf'] }),
    spec('tuning.vision_max_tokens', 'number', 'advanced', 'params.vision_tokens', 'params.vision_tokens_why', { unit: 'tokens', engines: ['strata'], formats: ['gguf'] }),
    spec('tuning.pool_workers', 'number', 'advanced', 'params.pool_workers', 'params.pool_workers_why', { unit: 'workers', engines: ['strata'], formats: strataFormats }),
    spec('tuning.prefill', 'number', 'advanced', 'params.prefill', 'params.prefill_why', { unit: 'tokens', engines: ['strata', 'ninfer', 'kvmem'], formats: ['gguf', 'strata', 'ninfer'] }),
    spec('extra_args', 'raw', 'advanced', 'params.extra_args', 'params.extra_args_why', { formats: ['gguf', 'strata', 'basalt', 'ninfer'] }),
    spec('embedding', 'bool', 'advanced', 'params.embedding', 'params.embedding_why', { engines: llama, formats: ['gguf', 'strata', 'basalt'] }),
  ];
}

const NINFER_SPECS = [
  spec('tuning.ninfer_vision', 'bool', 'basics', 'params.ninfer_vision', 'params.ninfer_vision_why', { engines: ['ninfer'], formats: ['ninfer'], advanced: true }),
  spec('tuning.ninfer_kv_dtype', 'enum', 'memory', 'params.ninfer_kv_dtype', 'params.ninfer_kv_dtype_why', { engines: ['ninfer'], formats: ['ninfer'], options: ['bf16', 'int8', 'fp8', 'rk8v4', 'rk4v4', 'rk4v4-e8', 'rk2v4-e8', 'nvfp4', 'k8v4'] }),
  spec('tuning.ninfer_kv_capacity', 'number', 'memory', 'params.ninfer_kv_capacity', 'params.ninfer_kv_capacity_why', { unit: 'tokens', engines: ['ninfer'], formats: ['ninfer'] }),
  spec('tuning.ninfer_host_kv_mib', 'number', 'memory', 'params.ninfer_host_kv_mib', 'params.ninfer_host_kv_mib_why', { unit: 'MiB', engines: ['ninfer'], formats: ['ninfer'] }),
  spec('tuning.ninfer_host_cache_mib', 'number', 'memory', 'params.ninfer_host_cache_mib', 'params.ninfer_host_cache_mib_why', { unit: 'MiB', engines: ['ninfer'], formats: ['ninfer'], advanced: true }),
  spec('tuning.ninfer_kv_headroom_mib', 'number', 'memory', 'params.ninfer_kv_headroom_mib', 'params.ninfer_kv_headroom_mib_why', { unit: 'MiB', engines: ['ninfer'], formats: ['ninfer'], advanced: true }),
  spec('tuning.ninfer_cuda_graphs', 'bool', 'speed', 'params.ninfer_cuda_graphs', 'params.ninfer_cuda_graphs_why', { engines: ['ninfer'], formats: ['ninfer'], advanced: true }),
  spec('tuning.ninfer_cuda_graph_allowance_mib', 'number', 'speed', 'params.ninfer_cuda_graph_allowance_mib', 'params.ninfer_cuda_graph_allowance_mib_why', { unit: 'MiB', engines: ['ninfer'], formats: ['ninfer'], advanced: true }),
  spec('tuning.ninfer_disk_kv_path', 'path', 'memory', 'params.ninfer_disk_kv_path', 'params.ninfer_disk_kv_path_why', { engines: ['ninfer'], formats: ['ninfer'], advanced: true }),
  spec('tuning.ninfer_disk_kv_gib', 'number', 'memory', 'params.ninfer_disk_kv_gib', 'params.ninfer_disk_kv_gib_why', { unit: 'GiB', engines: ['ninfer'], formats: ['ninfer'], advanced: true }),
  spec('tuning.ninfer_disk_kv_restore', 'bool', 'memory', 'params.ninfer_disk_kv_restore', 'params.ninfer_disk_kv_restore_why', { engines: ['ninfer'], formats: ['ninfer'], advanced: true }),
  spec('tuning.ninfer_kv_ring', 'bool', 'memory', 'params.ninfer_kv_ring', 'params.ninfer_kv_ring_why', { engines: ['ninfer'], formats: ['ninfer'] }),
  spec('tuning.ninfer_kv_ring_window', 'number', 'memory', 'params.ninfer_kv_ring_window', 'params.ninfer_kv_ring_window_why', { unit: 'tokens', engines: ['ninfer'], formats: ['ninfer'] }),
  spec('tuning.ninfer_kv_ring_retrieve', 'number', 'memory', 'params.ninfer_kv_ring_retrieve', 'params.ninfer_kv_ring_retrieve_why', { unit: 'tokens', engines: ['ninfer'], formats: ['ninfer'] }),
  spec('tuning.ninfer_default_max_tokens', 'number', 'speed', 'params.ninfer_default_max_tokens', 'params.ninfer_default_max_tokens_why', { unit: 'tokens', engines: ['ninfer'], formats: ['ninfer'] }),
  spec('tuning.ninfer_reasoning_effort', 'enum', 'speed', 'params.ninfer_reasoning_effort', 'params.ninfer_reasoning_effort_why', { engines: ['ninfer'], formats: ['ninfer'], options: ['none', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max'] }),
  spec('tuning.ninfer_thinking_budget', 'number', 'advanced', 'params.ninfer_thinking_budget', 'params.ninfer_thinking_budget_why', { unit: 'tokens', engines: ['ninfer'], formats: ['ninfer'], advanced: true }),
  spec('tuning.ninfer_temperature', 'number', 'speed', 'params.ninfer_temperature', 'params.ninfer_temperature_why', { engines: ['ninfer'], formats: ['ninfer'], advanced: true }),
  spec('tuning.ninfer_top_p', 'number', 'speed', 'params.ninfer_top_p', 'params.ninfer_top_p_why', { engines: ['ninfer'], formats: ['ninfer'], advanced: true }),
  spec('tuning.ninfer_top_k', 'number', 'speed', 'params.ninfer_top_k', 'params.ninfer_top_k_why', { engines: ['ninfer'], formats: ['ninfer'], advanced: true }),
  spec('tuning.ninfer_presence_penalty', 'number', 'advanced', 'params.ninfer_presence_penalty', 'params.ninfer_presence_penalty_why', { engines: ['ninfer'], formats: ['ninfer'], advanced: true }),
  spec('tuning.ninfer_min_p', 'number', 'advanced', 'params.ninfer_min_p', 'params.ninfer_min_p_why', { engines: ['ninfer'], formats: ['ninfer'], advanced: true }),
  spec('tuning.ninfer_greedy', 'bool', 'advanced', 'params.ninfer_greedy', 'params.ninfer_greedy_why', { engines: ['ninfer'], formats: ['ninfer'], advanced: true }),
  spec('tuning.ninfer_structured_output', 'bool', 'advanced', 'params.ninfer_structured_output', 'params.ninfer_structured_output_why', { engines: ['ninfer'], formats: ['ninfer'], advanced: true }),
  spec('tuning.ninfer_vision_residency', 'enum', 'advanced', 'params.ninfer_vision_residency', 'params.ninfer_vision_residency_why', { engines: ['ninfer'], formats: ['ninfer'], advanced: true, options: ['resident', 'overlay', 'cpu'] }),
  spec('tuning.ninfer_vision_max_merged', 'number', 'advanced', 'params.ninfer_vision_max_merged', 'params.ninfer_vision_max_merged_why', { unit: 'tokens', engines: ['ninfer'], formats: ['ninfer'], advanced: true }),
  spec('tuning.ninfer_media_cache_mib', 'number', 'advanced', 'params.ninfer_media_cache_mib', 'params.ninfer_media_cache_mib_why', { unit: 'MiB', engines: ['ninfer'], formats: ['ninfer'], advanced: true }),
  spec('tuning.ninfer_context_cache_policy', 'enum', 'advanced', 'params.ninfer_context_cache_policy', 'params.ninfer_context_cache_policy_why', { engines: ['ninfer'], formats: ['ninfer'], advanced: true, options: ['default', 'rolling'] }),
  spec('tuning.ninfer_max_shared_prefixes', 'number', 'advanced', 'params.ninfer_max_shared_prefixes', 'params.ninfer_max_shared_prefixes_why', { engines: ['ninfer'], formats: ['ninfer'], advanced: true }),
  spec('tuning.ninfer_derive_session_keys', 'bool', 'advanced', 'params.ninfer_derive_session_keys', 'params.ninfer_derive_session_keys_why', { engines: ['ninfer'], formats: ['ninfer'], advanced: true }),
  spec('tuning.ninfer_auto_long_anchors', 'bool', 'advanced', 'params.ninfer_auto_long_anchors', 'params.ninfer_auto_long_anchors_why', { engines: ['ninfer'], formats: ['ninfer'], advanced: true }),
  spec('tuning.ninfer_long_anchor_spacing', 'number', 'advanced', 'params.ninfer_long_anchor_spacing', 'params.ninfer_long_anchor_spacing_why', { unit: 'tokens', engines: ['ninfer'], formats: ['ninfer'], advanced: true }),
  spec('tuning.ninfer_draft_tokens', 'number', 'advanced', 'params.ninfer_draft_tokens', 'params.ninfer_draft_tokens_why', { engines: ['ninfer'], formats: ['ninfer'], advanced: true }),
  spec('tuning.ninfer_mtp_attention_window', 'number', 'advanced', 'params.ninfer_mtp_attention_window', 'params.ninfer_mtp_attention_window_why', { unit: 'tokens', engines: ['ninfer'], formats: ['ninfer'], advanced: true }),
];

// Flags the probe answered for the fixture NInfer build. Some optional flags are left out on purpose so the catalog
// carries the real backend's `supported: false` rows as well as the supported ones.
export const NINFER_FLAGS = new Set([
  '--max-context', '--kv-capacity', '--kv-dtype', '--host-kv-mib', '--host-cache-mib', '--kv-headroom-mib',
  '--no-cuda-graph', '--cuda-graph-allowance-mib', '--vision', '--vision-residency', '--min-p', '--greedy',
  '--structured-output', '--prefill-chunk', '--max-concurrency', '--spec', '--default-max-tokens',
  '--default-reasoning-effort', '--temperature', '--top-p', '--top-k', '--presence-penalty',
  '--context-cache-policy', '--max-shared-prefixes', '--derive-session-keys', '--auto-long-anchors',
  '--long-anchor-spacing', '--draft-tokens', '--mtp-attention-window', '--default-thinking-budget',
]);
const NINFER_FLAG_OF = {
  'tuning.prefill': '--prefill-chunk', 'tuning.parallel': '--max-concurrency', 'tuning.drafting': '--spec',
  'tuning.ninfer_kv_dtype': '--kv-dtype', 'tuning.ninfer_kv_capacity': '--kv-capacity',
  'tuning.ninfer_host_kv_mib': '--host-kv-mib', 'tuning.ninfer_host_cache_mib': '--host-cache-mib',
  'tuning.ninfer_kv_headroom_mib': '--kv-headroom-mib', 'tuning.ninfer_cuda_graphs': '--no-cuda-graph',
  'tuning.ninfer_cuda_graph_allowance_mib': '--cuda-graph-allowance-mib',
  'tuning.ninfer_disk_kv_path': '--disk-kv-path', 'tuning.ninfer_disk_kv_gib': '--disk-kv-gib',
  'tuning.ninfer_disk_kv_restore': '--disk-kv-restore', 'tuning.ninfer_default_max_tokens': '--default-max-tokens',
  'tuning.ninfer_reasoning_effort': '--default-reasoning-effort', 'tuning.ninfer_thinking_budget': '--default-thinking-budget',
  'tuning.ninfer_temperature': '--temperature', 'tuning.ninfer_top_p': '--top-p', 'tuning.ninfer_top_k': '--top-k',
  'tuning.ninfer_presence_penalty': '--presence-penalty', 'tuning.ninfer_min_p': '--min-p',
  'tuning.ninfer_greedy': '--greedy', 'tuning.ninfer_structured_output': '--structured-output',
  'tuning.ninfer_vision': '--vision', 'tuning.ninfer_vision_residency': '--vision-residency',
  'tuning.ninfer_vision_max_merged': '--vision-max-merged', 'tuning.ninfer_media_cache_mib': '--media-cache-mib',
  'tuning.ninfer_context_cache_policy': '--context-cache-policy', 'tuning.ninfer_max_shared_prefixes': '--max-shared-prefixes',
  'tuning.ninfer_derive_session_keys': '--derive-session-keys', 'tuning.ninfer_auto_long_anchors': '--auto-long-anchors',
  'tuning.ninfer_long_anchor_spacing': '--long-anchor-spacing', 'tuning.ninfer_draft_tokens': '--draft-tokens',
  'tuning.ninfer_mtp_attention_window': '--mtp-attention-window',
};

/** The catalog `GET /params/catalog?engine=...` answers for `engine`, mirroring params.rs `catalog_with`. */
export function buildCatalog(engine, { native = false, notes = true } = {}) {
  const T = engine === 'strata' ? (native ? TUNING_SUPPORTED.strata_native : TUNING_SUPPORTED.strata_gguf)
    : engine === 'basalt' || engine === 'basalt_ada' ? TUNING_SUPPORTED.basalt
      : TUNING_SUPPORTED[engine] || [];
  const specs = baseSpecs(native);
  if (engine === 'ninfer') specs.push(...NINFER_SPECS);
  for (const p of specs) {
    if (p.key === 'tuning.cache_type') {
      p.options = KV_OPTIONS[engine] || ['f16', 'q8_0', 'q4_0'];
      if (notes && (engine === 'basalt' || engine === 'basalt_ada')) {
        p.notes = [
          { key: 'params.kv_note.basalt_control', text: 'Basalt takes the conversation cache precision as the kv key of the model entry in the config Plinth generates.' },
          { key: 'params.kv_note.requested_not_reported', text: 'What Plinth writes is the requested value; a running Basalt does not report it over HTTP.' },
        ];
      }
    }
    if (engine === 'basalt' || engine === 'basalt_ada') {
      if (p.key === 'tuning.parallel') p.description = 'params.parallel_why_basalt';
    }
    if (engine === 'ninfer') {
      if (p.key === 'tuning.parallel') p.description = 'params.parallel_why_ninfer';
      if (p.key === 'tuning.prefill') p.description = 'params.prefill_why_ninfer';
      if (p.key === 'tuning.drafting') p.description = 'params.drafting_why_ninfer';
    }
    const tuningField = p.key.startsWith('tuning.') ? p.key.slice(7) : null;
    const engineOk = p.engines.includes(engine) && (!tuningField || T.includes(tuningField));
    const format = engine === 'strata' ? (native ? 'strata' : 'gguf')
      : engine === 'basalt' || engine === 'basalt_ada' ? 'basalt'
        : engine === 'ninfer' ? 'ninfer' : 'gguf';
    const formatOk = p.formats.includes(format);
    p.supported = engineOk && formatOk;
    p.why_not = !engineOk ? 'engine_has_no_option' : !formatOk ? 'format_only' : '';
    if (!p.supported) p.default = null;
    if (engine === 'ninfer' && p.supported) {
      const flag = NINFER_FLAG_OF[p.key];
      if (flag && !NINFER_FLAGS.has(flag)) {
        p.supported = false;
        p.why_not = 'engine_has_no_option';
        p.default = null;
      }
    }
  }
  return specs;
}

export const ENGINE_ROWS = {
  llama_cpp: {
    repo: 'Qwen/Qwen3-8B-GGUF', file: 'Qwen3-8B-Q4_K_M.gguf', name: 'Qwen3 8B', engine: 'llama_cpp', label: 'llama.cpp',
    launch: {
      schemaVersion: 1, model: 'Qwen/Qwen3-8B-GGUF/main/Qwen3-8B-Q4_K_M.gguf', engine: 'llama_cpp', preset: 'balanced', context: 8192,
      gpu_layers: 28, tuning: { cache_type: 'q8_0', flash_attn: true, batch: 512, threads: 8, parallel: 1, drafting: 'auto', devices: [0], yarn_target: 65536 }, extra_args: ['--temp', '0.7'],
    },
  },
  strata: {
    repo: 'SC117/Qwen4-35B-A3B-Strata', file: 'Qwen4-35B-A3B-Q4_K_M.gguf', name: 'Qwen4 35B A3B', engine: 'strata', label: 'Strata',
    launch: {
      schemaVersion: 1, model: 'SC117/Qwen4-35B-A3B-Strata/main/Qwen4-35B-A3B-Q4_K_M.gguf', engine: 'strata', preset: 'balanced', context: 16384,
      tuning: { cache_type: 'q8_0', vram_reserve_mib: 1024, ram_keep_gib: 8, pool_workers: 4, prefill: 1024, conversation_cache_mib: 2048, devices: [0], mmap_experts: true, vision_gpu: false, vision_max_tokens: 300 },
    },
  },
  polystrata: {
    repo: 'SC117/Qwen4-35B-A3B-PolyStrata', file: 'Qwen4-35B-A3B-Q4_K_M.gguf', name: 'Qwen4 35B A3B', engine: 'polystrata', label: 'PolyStrata',
    launch: {
      schemaVersion: 1, model: 'SC117/Qwen4-35B-A3B-PolyStrata/main/Qwen4-35B-A3B-Q4_K_M.gguf', engine: 'polystrata', preset: 'balanced', context: 16384,
      tuning: { cache_type: 'q8_0', threads: 8, vram_reserve_mib: 1024, conversation_cache_mib: 'auto', drafting: 'auto', devices: [0] },
    },
  },
  basalt: {
    repo: 'SC117/Qwen4-35B-A3B-Basalt', file: 'Qwen4-35B-A3B-abliterated.basalt', name: 'Qwen4 35B A3B', engine: 'basalt', label: 'Basalt',
    launch: {
      schemaVersion: 1, model: 'SC117/Qwen4-35B-A3B-Basalt/main/Qwen4-35B-A3B-abliterated.basalt', engine: 'basalt', preset: 'balanced', context: 2048,
      tuning: { cache_type: 'nvfp4', devices: [0], parallel: 1, resident_experts: true, resident_budget_gib: 16, checkpoint_pool_mib: 512, fit_max_tokens: true, spec: 2 },
    },
  },
  basalt_ada: {
    repo: 'SC117/Qwen4-35B-A3B-BasaltAda', file: 'Qwen4-35B-A3B-abliterated.basalt', name: 'Qwen4 35B A3B', engine: 'basalt_ada', label: 'Basalt-Ada',
    launch: {
      schemaVersion: 1, model: 'SC117/Qwen4-35B-A3B-BasaltAda/main/Qwen4-35B-A3B-abliterated.basalt', engine: 'basalt_ada', preset: 'balanced', context: 2048,
      tuning: { cache_type: 'nvfp4', devices: [0], parallel: 1, resident_experts: true, resident_budget_gib: 16, checkpoint_pool_mib: 512, fit_max_tokens: true, spec: 2 },
    },
  },
  ninfer: {
    repo: 'SC117/Qwen4-35B-A3B-NInfer', file: 'Qwen4-35B-A3B.ninfer', name: 'Qwen4 35B A3B', engine: 'ninfer', label: 'NInfer',
    launch: {
      schemaVersion: 1, model: 'SC117/Qwen4-35B-A3B-NInfer/main/Qwen4-35B-A3B.ninfer', engine: 'ninfer', preset: 'balanced', context: 16384,
      tuning: { parallel: 2, prefill: 1024, drafting: 'auto', devices: [0], ninfer_kv_dtype: 'k8v4', ninfer_kv_capacity: 'auto', ninfer_host_kv_mib: 3072, ninfer_vision: true },
    },
  },
  kvmem: {
    repo: 'SC117/Qwen4-35B-A3B-KVMem', file: 'Qwen4-35B-A3B-Q4_K_M.gguf', name: 'Qwen4 35B A3B', engine: 'kvmem', label: 'KVMem',
    launch: {
      schemaVersion: 1, model: 'SC117/Qwen4-35B-A3B-KVMem/main/Qwen4-35B-A3B-Q4_K_M.gguf', engine: 'kvmem', preset: 'balanced', context: 65536,
      tuning: { cache_type: 'q8_0', vram_reserve_mib: 1024, prefill: 1024, devices: [0] },
    },
  },
};

export function scenario(engine) {
  const s = ENGINE_ROWS[engine];
  const id = `${s.repo}/main/${s.file}`;
  return {
    engine, id, repo: s.repo, file: s.file, launch: { ...s.launch, model: id },
    row: {
      id: `${s.repo}@main`, repo: s.repo, name: s.name, revision: 'main', source: 'download', path: `models/${s.repo}`, size_gb: 20,
      files: [{ id, name: s.file, size_gb: 20, kind: 'model', hash_state: 'ok' }],
    },
    card: {
      repo: s.repo, name: s.name, engines: [engine === 'basalt_ada' ? 'basalt_ada' : engine], recommended: 0,
      files: [{ name: s.file, size_gb: 20, kind: 'model', quant: 'Q4_K_M', verdict: { ctx: 32768, gpu_layers: 99, cpu_moe: false } }],
    },
  };
}

export const ENGINES = ['llama_cpp', 'strata', 'polystrata', 'basalt', 'basalt_ada', 'ninfer', 'kvmem'];
