//! Plinth Live tests: fake `/backend` omni server per report §6.1, single-card launch defaults,
//! strict tool argument validation, input validation and owned-process stopping.

use super::engine::*;
use super::tools::{handle_server_event, parse_arguments, send_standalone_event, send_tool_result, tool_schemas, ToolCall};
use super::*;
use axum::{
    extract::{
        ws::{Message as AxMessage, WebSocket, WebSocketUpgrade},
        State,
    },
    response::IntoResponse,
    routing::{get, post},
    Json, Router,
};
use futures_util::{SinkExt, StreamExt};
use plinth_runtime::hardware::{GpuInfo, GpuSource, GpuVendor, HardwareProfile, HardwareSummary};
use serde_json::{json, Value};
use std::sync::{atomic::{AtomicBool, Ordering}, Arc, Mutex};
use tokio::sync::mpsc;

fn gpu(name: &str, free_mib: u64, uuid: &str) -> GpuInfo {
    GpuInfo {
        name: name.into(),
        vendor: GpuVendor::Nvidia,
        integrated: false,
        virtual_display: false,
        vram_total_mib: Some(32760),
        vram_free_mib: Some(free_mib),
        driver_version: Some("617.42".into()),
        compute_capability: Some("8.9".into()),
        pci_bus_id: None,
        uuid: Some(uuid.into()),
        source: GpuSource::NvidiaSmi,
    }
}

fn hw(gpus: Vec<GpuInfo>) -> HardwareProfile {
    HardwareProfile {
        cpu: None,
        memory: None,
        gpus,
        cuda_driver_version: None,
        volumes: vec![],
        os: None,
        summary: HardwareSummary::default(),
        notes: vec![],
        probe_ms: 0,
    }
}

#[test]
fn parameter_defaults_use_one_card_and_the_27_5_gib_threshold() {
    // Two 32 GiB cards: GPU0 has more free VRAM; only that card counts, never their sum.
    let p = plan_params(&hw(vec![gpu("GPU0", 31_758, "GPU-a"), gpu("GPU1", 24_471, "GPU-b")]), &json!({})).unwrap();
    assert_eq!(p["mode"], "full_gpu");
    assert_eq!(p["full_gpu"], true);
    assert_eq!(p["n_cpu_moe"], 0);
    assert_eq!(p["no_mmap"], false);
    assert_eq!(p["gpu"]["uuid"], "GPU-a");
    assert_eq!(p["gpu"]["index"], 0);
    let model = std::path::Path::new("C:/models/MiniCPM-o-5_5-Q4_K_M.gguf");
    let args = build_server_args(model, 19095, &p);
    let joined = args.join(" ");
    assert!(joined.contains("--host 127.0.0.1"));
    assert!(joined.contains("-c 32768"));
    assert!(joined.contains("-ngl 99"));
    assert!(joined.contains("-b 2048"));
    assert!(joined.contains("-ub 512"));
    assert!(joined.contains("--seed 123"));
    assert!(!joined.contains("--n-cpu-moe"));
    assert!(!joined.contains("--no-mmap"));
    assert!(!joined.contains("0.0.0.0"));

    // Exactly 27.5 GiB free is enough for full VRAM.
    let exact = plan_params(&hw(vec![gpu("GPU0", 28_160, "GPU-a")]), &json!({})).unwrap();
    assert_eq!(exact["mode"], "full_gpu");

    // 16 GiB class card: MoE experts on CPU without mmap.
    let b = plan_params(&hw(vec![gpu("16G", 15_872, "GPU-a")]), &json!({})).unwrap();
    assert_eq!(b["mode"], "cpu_moe");
    assert_eq!(b["n_cpu_moe"], 26);
    assert_eq!(b["no_mmap"], true);
    let args_b = build_server_args(model, 19095, &b).join(" ");
    assert!(args_b.contains("--n-cpu-moe 26"));
    assert!(args_b.contains("--no-mmap"));
    assert!(args_b.contains("--host 127.0.0.1"));
    assert!(args_b.contains("-c 32768"));

    // Two 20 GiB cards are never added together: max single free is 20 GiB < 27.5 GiB.
    let two = plan_params(&hw(vec![gpu("A", 20_480, "GPU-a"), gpu("B", 20_480, "GPU-b")]), &json!({})).unwrap();
    assert_eq!(two["mode"], "cpu_moe");
    assert_eq!(two["n_cpu_moe"], 26);
}

#[test]
fn parameter_overrides_are_validated_and_advice_never_blocks() {
    let profile = hw(vec![gpu("GPU0", 15_872, "GPU-a"), gpu("GPU1", 12_000, "GPU-b")]);
    let p = plan_params(&profile, &json!({"n_cpu_moe": 10, "no_mmap": false, "ngl": 80, "threads": 6, "gpu_index": 1})).unwrap();
    assert_eq!(p["n_cpu_moe"], 10);
    assert_eq!(p["no_mmap"], false);
    assert_eq!(p["ngl"], 80);
    assert_eq!(p["threads"], 6);
    assert_eq!(p["gpu"]["uuid"], "GPU-b");
    assert_eq!(p["notes"].as_array().map(|a| !a.is_empty()).unwrap_or(false), true);
    let args = build_server_args(std::path::Path::new("m.gguf"), 5000, &p).join(" ");
    assert!(args.contains("--n-cpu-moe 10"));
    assert!(!args.contains("--no-mmap"));
    assert!(plan_params(&profile, &json!({"gpu_index": 9})).is_err());
    assert!(plan_params(&profile, &json!({"threads": 0})).is_err());
    assert!(plan_params(&profile, &json!({"n_cpu_moe": 999})).is_err());
    assert!(plan_params(&profile, &json!({"extra_args": ["--host", "0.0.0.0"]})).is_err());
    assert!(plan_params(&profile, &json!({"no_mmap": "yes"})).is_err());
}

#[test]
fn child_environment_sets_one_visible_card_and_loopback_no_proxy() {
    let p = plan_params(&hw(vec![gpu("GPU0", 31_758, "GPU-a"), gpu("GPU1", 24_471, "GPU-b")]), &json!({})).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let env: std::collections::HashMap<String, String> = child_env(&p, dir.path()).into_iter().collect();
    assert_eq!(env.get("OMNI_SLICE_CAP").map(String::as_str), Some("6"));
    assert_eq!(SCREEN_DETAIL_SLICES, 6);
    assert_eq!(env.get("OMNI_TTS_RETRY_FIRST").map(String::as_str), Some("1"));
    assert_eq!(env.get("OMNI_O5_WINDOW_MODE").map(String::as_str), Some("capacity"));
    assert_eq!(env.get("TEMP").map(String::as_str), Some(dir.path().display().to_string().as_str()));
    assert_eq!(env.get("CUDA_DEVICE_ORDER").map(String::as_str), Some("PCI_BUS_ID"));
    if std::env::var_os("CUDA_VISIBLE_DEVICES").filter(|v| !v.is_empty()).is_none() {
        assert_eq!(env.get("CUDA_VISIBLE_DEVICES").map(String::as_str), Some("GPU-a"));
        assert!(!env.get("CUDA_VISIBLE_DEVICES").unwrap().contains(','));
    }
}

fn gpu_vendor(name: &str, vendor: GpuVendor, total_mib: u64, free_mib: Option<u64>) -> GpuInfo {
    GpuInfo {
        name: name.into(),
        vendor,
        integrated: false,
        virtual_display: false,
        vram_total_mib: Some(total_mib),
        vram_free_mib: free_mib,
        driver_version: Some("31.0".into()),
        compute_capability: None,
        pci_bus_id: None,
        uuid: Some("GPU-vendor".into()),
        source: GpuSource::Registry,
    }
}

#[test]
fn vulkan_plan_sizes_n_cpu_moe_from_dedicated_vram_and_warns_not_refuses() {
    let bundle = plinth_engines::live_engine::BundleId::VulkanStandalone;
    // 16 GB AMD card: total only (no free probe) -> n_cpu_moe 29, process estimate fits 16 GB.
    let amd16 = hw(vec![gpu_vendor("AMD Radeon RX 7900 XTX", GpuVendor::Amd, 16_384, None)]);
    let p = plan_params_for(&amd16, &json!({}), bundle).unwrap();
    assert_eq!(p["backend"], "vulkan");
    assert_eq!(p["bundle"], "vulkan_standalone");
    assert_eq!(p["n_cpu_moe"], 29);
    assert_eq!(p["no_mmap"], true);
    assert_eq!(p["mode"], "cpu_moe");
    assert!(p["vram_estimate_mib"].as_u64().unwrap() <= 16_384 - 1024);
    assert_eq!(p["warning"], "vulkan_experimental");
    // 12 GB Intel card -> n_cpu_moe 38.
    let intel12 = hw(vec![gpu_vendor("Intel(R) Arc(TM) B580 Graphics", GpuVendor::Intel, 12_288, None)]);
    let p = plan_params_for(&intel12, &json!({}), bundle).unwrap();
    assert_eq!(p["n_cpu_moe"], 38);
    assert!(p["vram_estimate_mib"].as_u64().unwrap() <= 12_288 - 1024);
    assert_eq!(p["warning"], "vulkan_experimental");
    // 32 GB card -> full GPU, no mmap offload.
    let amd32 = hw(vec![gpu_vendor("AMD Radeon RX 7900", GpuVendor::Amd, 32_760, None)]);
    let p = plan_params_for(&amd32, &json!({}), bundle).unwrap();
    assert_eq!(p["n_cpu_moe"], 0);
    assert_eq!(p["no_mmap"], false);
    assert_eq!(p["mode"], "full_gpu");
    // 8 GB card: cannot fit the F16 towers even with n=40; warns, does not refuse.
    let amd8 = hw(vec![gpu_vendor("AMD Radeon RX 7600", GpuVendor::Amd, 8_192, None)]);
    let p = plan_params_for(&amd8, &json!({}), bundle).unwrap();
    assert_eq!(p["n_cpu_moe"], 40);
    assert_eq!(p["warning"], "vulkan_experimental");
    assert!(p["notes"].as_array().unwrap().iter().any(|n| n.as_str().unwrap_or("").contains("below the ~10 GiB")));
    // Longer contexts charge F16 KV memory against the same VRAM budget instead of silently
    // keeping the 32k n_cpu_moe; Auto context for Vulkan stays at the measured 32k.
    let p_long = plan_params_for(&amd16, &json!({"context": 131072}), bundle).unwrap();
    assert!(p_long["n_cpu_moe"].as_u64().unwrap() > 29, "long context must offload more MoE layers");
    assert!(p_long["vram_estimate_mib"].as_u64().unwrap() <= 16_384 - 1024);
    assert!(p_long["context_kv_extra_mib"].as_u64().unwrap() > 0);
    let p_max = plan_params_for(&amd16, &json!({"context": 262144}), bundle).unwrap();
    assert!(p_max["n_cpu_moe"].as_u64().unwrap() >= p_long["n_cpu_moe"].as_u64().unwrap());
    assert_eq!(auto_context_for(bundle, Some(60_000), Some(32_760)), 32_768, "Vulkan Auto context is the measured 32k");
    assert_eq!(auto_context_for(plinth_engines::live_engine::BundleId::CudaHybrid, Some(60_000), Some(32_760)), auto_context(Some(60_000), Some(32_760)));

    // Device probe: a stalled probe command is killed at the deadline and returns promptly.
    #[cfg(windows)]
    {
        let mut cmd = std::process::Command::new("ping.exe");
        cmd.args(["-n", "8", "127.0.0.1"]);
        cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null());
        let t = std::time::Instant::now();
        let out = run_capture_with_timeout(cmd, std::time::Duration::from_millis(300));
        assert!(out.is_none(), "a stalled probe must time out, not hang");
        assert!(t.elapsed() < std::time::Duration::from_secs(3), "probe timeout must return promptly");
    }
    // Explicit override still wins.
    let p = plan_params_for(&amd16, &json!({"n_cpu_moe": 30, "no_mmap": false}), bundle).unwrap();
    assert_eq!(p["n_cpu_moe"], 30);
    assert_eq!(p["no_mmap"], false);

    // Integrated GPU: reported "VRAM" is shared system RAM; budget uses free RAM and warns
    // (never refuses) when the shared memory + CPU MoE need is short, like the Radeon 610M laptop.
    let mut amd610 = gpu_vendor("AMD Radeon(TM) 610M", GpuVendor::Amd, 16_238, None);
    amd610.integrated = true;
    let mut laptop = hw(vec![amd610.clone()]);
    laptop.memory = Some(plinth_runtime::hardware::MemoryInfo { total_bytes: 32 << 30, free_bytes: 17 << 30 });
    let p = plan_params_for(&laptop, &json!({}), bundle).unwrap();
    assert_eq!(p["integrated_gpu"], true);
    assert_eq!(p["ram_short"], true);
    assert_eq!(p["warning"], "igpu_ram_short");
    assert_eq!(p["vram_budget_mib"], (17u64 << 30) / (1024 * 1024) - 1024, "iGPU budget comes from free RAM, not the 16238 MiB shared VRAM");
    assert!(p["notes"].as_array().unwrap().iter().any(|n| n.as_str().unwrap_or("").contains("WARNING: integrated GPU shares system RAM")));
    // Same iGPU on a 64 GB machine with plenty free: still experimental, no RAM-short warning.
    let mut big = hw(vec![amd610]);
    big.memory = Some(plinth_runtime::hardware::MemoryInfo { total_bytes: 64 << 30, free_bytes: 52 << 30 });
    let p = plan_params_for(&big, &json!({}), bundle).unwrap();
    assert_eq!(p["integrated_gpu"], true);
    assert_eq!(p["ram_short"], false);
    assert_eq!(p["warning"], "vulkan_experimental");

    // Companion files (vision/audio/TTS/Token2Wav F16 + 32k KV + runtime) are the fixed
    // 7,646 MiB overhead, independent of the selected LLM tier and already included in every
    // estimate below. Q4_K_S/Q4_K_M/Q6_K regressions use the exact FIT tier byte sizes.
    assert!((VULKAN_FIXED_OVERHEAD_MIB - 7_646.0).abs() < 2.0, "fixed overhead must cover the F16 companions + 32k KV + runtime, got {VULKAN_FIXED_OVERHEAD_MIB}");
    let (base_q4m, layer_q4m) = vulkan_model_baseline_mib(Some(21_166_323_776));
    assert!((base_q4m - 27_832.0).abs() < 2.0, "Q4_K_M baseline stays the measured peak, got {base_q4m}");
    assert!((layer_q4m - 440.0).abs() < 1.0);
    let q4s_bytes = FIT_TIERS.iter().find(|t| t.id == "Q4_K_S").unwrap().bytes;
    let q6_bytes = FIT_TIERS.iter().find(|t| t.id == "Q6_K").unwrap().bytes;
    let (base_q4s, layer_q4s) = vulkan_model_baseline_mib(Some(q4s_bytes));
    assert!(base_q4s < base_q4m && base_q4s > VULKAN_FIXED_OVERHEAD_MIB + 17_000.0, "Q4_K_S includes companions + smaller weights: {base_q4s}");
    assert!(layer_q4s < 440.0 && layer_q4s > 350.0);
    let (base_q6, layer_q6) = vulkan_model_baseline_mib(Some(q6_bytes));
    assert!(base_q6 > 34_000.0 && base_q6 < 35_500.0, "Q6_K includes companions + 27,044 MiB weights: {base_q6}");
    assert!(layer_q6 > 580.0 && layer_q6 < 610.0);
    // Q4_K_S on a 16 GB card fits with n_cpu_moe; Q6_K on a 32 GB card must offload instead of
    // reporting the Q4-sized n=0 fit; Q6_K on a 24 GB card offloads more.
    let rtx16 = hw(vec![gpu("NVIDIA GeForce RTX 4080 SUPER 16G", 15_000, "GPU-16")]);
    let p_q4s = plan_params_vulkan_with_size(&rtx16, &json!({}), Some(q4s_bytes)).unwrap();
    assert!(p_q4s["n_cpu_moe"].as_u64().unwrap() > 0);
    assert!(p_q4s["vram_estimate_mib"].as_u64().unwrap() <= 15_000 - 1024);
    let rtx32 = hw(vec![gpu("NVIDIA GeForce RTX 4080 SUPER", 29_000, "GPU-a")]);
    let p_q4m = plan_params_vulkan_with_size(&rtx32, &json!({}), Some(21_166_323_776)).unwrap();
    assert_eq!(p_q4m["n_cpu_moe"], 0);
    let p_q6 = plan_params_vulkan_with_size(&rtx32, &json!({}), Some(q6_bytes)).unwrap();
    assert!(p_q6["n_cpu_moe"].as_u64().unwrap() > 0, "Q6_K larger tier must offload MoE layers");
    assert!(p_q6["vram_estimate_mib"].as_u64().unwrap() <= 29_000 - 1024);
    assert_eq!(p_q6["model_layer_saving_mib"].as_u64().unwrap(), layer_q6.round() as u64);
    assert_eq!(p_q6["model_bytes"], q6_bytes);
    let rtx24 = hw(vec![gpu("NVIDIA GeForce RTX 4090", 23_000, "GPU-24")]);
    let p_q6_24 = plan_params_vulkan_with_size(&rtx24, &json!({}), Some(q6_bytes)).unwrap();
    assert!(p_q6_24["n_cpu_moe"].as_u64().unwrap() > p_q6["n_cpu_moe"].as_u64().unwrap());
    assert!(p_q6_24["vram_estimate_mib"].as_u64().unwrap() <= 23_000 - 1024);
}

#[test]
fn selected_engine_folder_backend_wins_over_cuda_hardware_for_planning() {
    let d = tempfile::tempdir().unwrap();
    let rtx4080 = hw(vec![gpu("NVIDIA GeForce RTX 4080 SUPER", 30_000, "GPU-a")]);
    // A dev/installed Vulkan folder (ggml-vulkan.dll, no CUDA DLL) uses the Vulkan plan/env even
    // on a supported RTX card.
    std::fs::write(d.path().join("llama-omni-server.exe"), b"fake").unwrap();
    std::fs::write(d.path().join("ggml-vulkan.dll"), b"fake").unwrap();
    assert_eq!(bundle_for_engine(&rtx4080, Some(d.path())), plinth_engines::live_engine::BundleId::VulkanStandalone);
    let p = plan_params_for(&rtx4080, &json!({}), bundle_for_engine(&rtx4080, Some(d.path()))).unwrap();
    assert_eq!(p["backend"], "vulkan");
    let env: std::collections::HashMap<String, String> = child_env(&p, d.path()).into_iter().collect();
    assert_eq!(env.get("OMNI_VOC_DEVICE").map(String::as_str), Some("gpu"), "explicit Vulkan folder must run the GPU vocoder");
    assert!(env.get("GGML_VK_VISIBLE_DEVICES").is_some(), "explicit Vulkan folder must select a Vulkan device");
    assert!(!env.contains_key("CUDA_VISIBLE_DEVICES"));
    // A CUDA folder (ggml-cuda.dll) keeps the CUDA plan.
    std::fs::remove_file(d.path().join("ggml-vulkan.dll")).unwrap();
    std::fs::write(d.path().join("ggml-cuda.dll"), b"fake").unwrap();
    assert_eq!(bundle_for_engine(&rtx4080, Some(d.path())), plinth_engines::live_engine::BundleId::CudaHybrid);
    let p = plan_params_for(&rtx4080, &json!({}), bundle_for_engine(&rtx4080, Some(d.path()))).unwrap();
    assert_eq!(p["mode"], "full_gpu");
    // No override folder: hardware chooses (RTX 40 -> CUDA).
    assert_eq!(bundle_for_engine(&rtx4080, None), plinth_engines::live_engine::BundleId::CudaHybrid);
}

#[test]
fn vulkan_child_env_sets_visible_device_and_gpu_vocoder_instead_of_cuda() {
    let amd16 = hw(vec![gpu_vendor("AMD Radeon RX 7900 XTX", GpuVendor::Amd, 16_384, None)]);
    let p = plan_params_for(&amd16, &json!({}), plinth_engines::live_engine::BundleId::VulkanStandalone).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let env: std::collections::HashMap<String, String> = child_env(&p, dir.path()).into_iter().collect();
    assert_eq!(env.get("GGML_VK_VISIBLE_DEVICES").map(String::as_str), Some("0"));
    assert_eq!(env.get("OMNI_VOC_DEVICE").map(String::as_str), Some("gpu"));
    assert!(!env.contains_key("CUDA_VISIBLE_DEVICES"), "Vulkan bundle must not set CUDA_VISIBLE_DEVICES");
    // --list-devices output parser chooses the matching card, or the planned index for identical twins.
    let listing = "Available devices:\n  Vulkan0: NVIDIA GeForce RTX 4080 SUPER (48707 MiB, 47936 MiB free)\n  Vulkan1: NVIDIA GeForce RTX 4080 SUPER (48707 MiB, 47938 MiB free)\n";
    assert_eq!(parse_vulkan_devices(listing), vec!["NVIDIA GeForce RTX 4080 SUPER", "NVIDIA GeForce RTX 4080 SUPER"]);
    let mixed = "Available devices:\n  Vulkan0: Intel(R) UHD Graphics (16000 MiB, 15000 MiB free)\n  Vulkan1: AMD Radeon RX 7900 XTX (24560 MiB, 24000 MiB free)\n";
    assert_eq!(parse_vulkan_devices(mixed), vec!["Intel(R) UHD Graphics", "AMD Radeon RX 7900 XTX"]);
}

#[test]
fn model_layout_requires_every_component_and_the_token2wav_gguf_name() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join(MODEL_FILE), b"fake").unwrap();
    for rel in MODEL_COMPONENTS {
        let p = d.path().join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"fake").unwrap();
    }
    assert!(model_layout_problems(d.path()).is_empty());
    assert_eq!(model_path_of(d.path()).unwrap(), d.path().join(MODEL_FILE));
    // Renaming the fixed folder is detected.
    let d2 = tempfile::tempdir().unwrap();
    std::fs::write(d2.path().join(MODEL_FILE), b"fake").unwrap();
    for rel in MODEL_COMPONENTS {
        let renamed = rel.replace("token2wav-gguf/", "token2wav/");
        let p = d2.path().join(&renamed);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"fake").unwrap();
    }
    let missing = model_layout_problems(d2.path());
    assert!(missing.iter().any(|m| m.starts_with("token2wav-gguf/")), "{missing:?}");
    assert!(LIVE_MODEL_FILES.iter().all(|f| f == &"token2wav-gguf/causal_hift.gguf" || !f.starts_with("token2wav-gguf/") || f.starts_with("token2wav-gguf/")));
    assert!(LIVE_MODEL_FILES.iter().any(|f| *f == "token2wav-gguf/prompt_cache.gguf"));
}

#[test]
fn tool_arguments_are_treated_as_untrusted_input() {
    let schemas = tool_schemas();
    let names: Vec<&str> = schemas.as_array().unwrap().iter().map(|t| t["function"]["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["get_hardware", "list_local_models", "search_models", "download_model", "list_engines", "deploy_model", "stop_engine", "web_search", "answer_confirm"]);
    assert!(matches!(parse_arguments("get_hardware", Some(&json!({}))).unwrap(), ToolCall::GetHardware));
    assert!(matches!(parse_arguments("get_hardware", Some(&json!({"x": 1}))).is_err(), true));
    assert!(matches!(parse_arguments("search_models", Some(&json!({"query": "  Qwen4 35B  "}))).unwrap(), ToolCall::SearchModels { .. }));
    assert!(parse_arguments("search_models", Some(&json!({}))).is_err());
    assert!(parse_arguments("search_models", Some(&json!({"query": "a\nb"}))).is_err());
    assert!(parse_arguments("search_models", Some(&json!({"query": "x".repeat(129)}))).is_err());
    assert!(parse_arguments("download_model", Some(&json!({"name": "Qwen4 35B", "quantization": "Q4_K_M", "cmd": "rm"}))).is_err());
    assert!(parse_arguments("download_model", Some(&json!({"name": "Qwen4 35B", "quantization": "Q4_K_M"}))).is_ok());
    assert!(parse_arguments("deploy_model", Some(&json!({"model": "MiniCPM-o", "quantization": "Q4_K_M", "context_length": 8192, "preset": "balanced"}))).is_ok());
    assert!(parse_arguments("deploy_model", Some(&json!({"model": "MiniCPM-o", "preset": "speed"}))).is_ok());
    assert!(parse_arguments("deploy_model", Some(&json!({"model": "MiniCPM-o", "preset": "fast"}))).is_err());
    assert!(parse_arguments("deploy_model", Some(&json!({"model": "MiniCPM-o", "context_length": 128}))).is_err());
    assert!(parse_arguments("start_engine", Some(&json!({"model": "MiniCPM-o"}))).is_err());
    assert!(parse_arguments("stop_engine", Some(&json!({}))).is_ok());
    assert!(matches!(parse_arguments("web_search", Some(&json!({"query": " 富士 X100 固件  "}))).unwrap(), ToolCall::WebSearch { .. }));
    assert!(parse_arguments("web_search", Some(&json!({"query": "完整 查询 \"with quotes\" and\nnewline"}))).is_ok());
    assert!(parse_arguments("web_search", Some(&json!({}))).is_err());
    assert!(parse_arguments("web_search", Some(&json!({"query": "  "}))).is_err());
    assert!(parse_arguments("web_search", Some(&json!({"query": "x", "extra": 1}))).is_err());
    assert!(parse_arguments("web_search", Some(&json!({"query": "x".repeat(513)}))).is_err());
    assert!(parse_arguments("web_search", Some(&json!({"query": "a\0b"}))).is_err());
    assert!(parse_arguments("unknown_tool", Some(&json!({}))).is_err());
    assert!(parse_arguments("search_models", Some(&json!("not an object"))).is_err());
}

#[derive(Clone, Default)]
struct FakeState {
    log: Arc<Mutex<Vec<String>>>,
    init_done: Arc<AtomicBool>,
    saw_bad_frame: Arc<AtomicBool>,
}

async fn fake_health() -> &'static str {
    "ok"
}

async fn fake_init(State(st): State<FakeState>, Json(body): Json<Value>) -> Json<Value> {
    assert_eq!(body["fc_mode"], true);
    assert_eq!(body["duplex_mode"], true);
    assert_eq!(body["media_type"], 2);
    assert_eq!(body["use_tts"], true);
    assert!(body["output_dir"].as_str().is_some_and(|s| std::path::Path::new(s).is_absolute()));
    st.log.lock().unwrap().push("http:omni_init".into());
    st.init_done.store(true, Ordering::SeqCst);
    Json(json!({ "success": true }))
}

async fn fake_backend(ws: WebSocketUpgrade, State(st): State<FakeState>) -> impl IntoResponse {
    ws.on_upgrade(move |socket| fake_ws(socket, st))
}

async fn fake_ws(mut socket: WebSocket, st: FakeState) {
    if !st.init_done.load(Ordering::SeqCst) {
        let _ = socket.send(AxMessage::Text(json!({"type":"session.closed","reason":"init_not_done"}).to_string().into())).await;
        return;
    }
    let first = match socket.next().await {
        Some(Ok(AxMessage::Text(t))) => serde_json::from_str::<Value>(t.as_str()).unwrap_or(Value::Null),
        _ => return,
    };
    let first_text = first.to_string();
    assert_eq!(first["type"], "session.init", "{first_text}");
    let payload = &first["payload"];
    assert_eq!(payload["mode"], "full_duplex");
    assert_eq!(payload["fc_duplex"], true);
    assert_eq!(payload["input_mode"], "omni");
    assert_eq!(payload["system"]["tools"].as_array().unwrap().len(), 9);
    assert_eq!(payload["config"]["decoding_policy"], "constrained_decoding");
    assert_eq!(payload["max_slice_nums"], SCREEN_DETAIL_SLICES);
    st.log.lock().unwrap().push("ws:session.init".into());
    let _ = socket.send(AxMessage::Text(json!({"type":"session.created","session_id":"s1","model_family":"o5"}).to_string().into())).await;
    while let Some(Ok(msg)) = socket.next().await {
        let AxMessage::Text(text) = msg else { continue; };
        let v: Value = match serde_json::from_str(text.as_str()) { Ok(v) => v, Err(_) => continue };
        let ty = v["type"].as_str().unwrap_or("").to_string();
        st.log.lock().unwrap().push(format!("ws:{ty}"));
        match ty.as_str() {
            "session.close" => { let _ = socket.close().await; break; }
            "input.append" => {
                let input = &v["input"];
                assert!(!input["audio_base64"].as_str().unwrap_or("").is_empty());
                if input.get("video_frames").is_some() {
                    st.saw_bad_frame.store(true, Ordering::SeqCst);
                }
                let _ = socket.send(AxMessage::Text(json!({
                    "type":"response.unit.started","unit_index":1,"input_id":input["input_id"],
                }).to_string().into())).await;
                let _ = socket.send(AxMessage::Text(json!({
                    "type":"response.spoken.delta","steps":[{"kind":"text","text":"GPU"}],
                    "audio":"AACAPw","sample_rate":24000,
                }).to_string().into())).await;
                let _ = socket.send(AxMessage::Text(json!({
                    "type":"response.unit.metrics","prefill_submit_ms":120.0,"generate_ms":45.0,"wall_clock_ms":170.0,
                }).to_string().into())).await;
                let _ = socket.send(AxMessage::Text(json!({
                    "type":"response.spoken.end","unit_index":1,"reason":"turn_eos","full_text":"GPU RTX 4080",
                }).to_string().into())).await;
            }
            "input.tool_result" => {
                assert!(v["tool_call_id"].as_str().is_some());
                let _ = socket.send(AxMessage::Text(json!({"type":"response.unit.started","unit_index":2,"tool_events":[{"type":"tool_result","tool_call_id":v["tool_call_id"]}]}).to_string().into())).await;
            }
            "input.standalone_event" => {
                let _ = socket.send(AxMessage::Text(json!({"type":"response.unit.started","unit_index":3,"standalone_events":[{"event_id":v["event_id"]}]}).to_string().into())).await;
            }
            _ => {}
        }
    }
}

async fn serve_fake() -> (u16, FakeState, tokio::task::JoinHandle<()>) {
    let st = FakeState::default();
    let app = Router::new()
        .route("/health", get(fake_health))
        .route("/v1/stream/omni_init", post(fake_init))
        .route("/backend", get(fake_backend))
        .with_state(st.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (port, st, handle)
}

#[tokio::test]
async fn fake_omni_server_follows_report_protocol_for_init_ws_audio_and_tools() {
    let (port, st, server) = serve_fake().await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let init_payload = omni_init_payload(temp.path());
    post_omni_init(&client, port, &init_payload).await.unwrap();

    let init_msg = session_init_message("audio", 24);
    let mut conn = connect_backend(port, init_msg).await.unwrap();
    // First event is session.created after fake server verified session.init.
    let created = tokio::time::timeout(std::time::Duration::from_secs(5), conn.events.recv()).await.unwrap().unwrap();
    assert_eq!(created["type"], "session.created");

    // Send one audio unit through the same outbound channel the app uses.
    conn.tx.send(json!({"type":"input.append","input":{"input_id":"input_000000","audio_base64":"AAAAAA=="}}).to_string()).unwrap();
    let mut seen = Vec::new();
    for _ in 0..4 {
        let ev = tokio::time::timeout(std::time::Duration::from_secs(5), conn.events.recv()).await.unwrap().unwrap();
        seen.push(ev);
    }
    assert_eq!(seen[0]["type"], "response.unit.started");
    assert_eq!(seen[0]["input_id"], "input_000000");
    assert_eq!(seen[1]["type"], "response.spoken.delta");
    assert_eq!(seen[1]["steps"][0]["text"], "GPU");
    // Base64 may omit padding: 4 bytes 00 00 80 3F = 1.0f32 arrives as "AACAPw".
    assert_eq!(seen[1]["audio"], "AACAPw");
    assert_eq!(seen[2]["type"], "response.unit.metrics");
    assert_eq!(seen[2]["prefill_submit_ms"], 120.0);
    assert_eq!(seen[3]["type"], "response.spoken.end");
    assert_eq!(seen[3]["full_text"], "GPU RTX 4080");

    conn.tx.send(json!({"type":"input.tool_result","tool_call_id":"c1","content":"{\"gpu\":\"RTX\"}"}).to_string()).unwrap();
    let tool_started = tokio::time::timeout(std::time::Duration::from_secs(5), conn.events.recv()).await.unwrap().unwrap();
    assert_eq!(tool_started["type"], "response.unit.started");
    assert_eq!(tool_started["tool_events"][0]["tool_call_id"], "c1");
    conn.tx.send(json!({"type":"input.standalone_event","content":"download done","event_id":"live_done_1"}).to_string()).unwrap();
    let standalone = tokio::time::timeout(std::time::Duration::from_secs(5), conn.events.recv()).await.unwrap().unwrap();
    assert_eq!(standalone["standalone_events"][0]["event_id"], "live_done_1");
    conn.tx.send(json!({"type":"session.close"}).to_string()).unwrap();
    // Writer closes, reader reports socket closed.
    let closed = tokio::time::timeout(std::time::Duration::from_secs(5), conn.events.recv()).await.unwrap().unwrap();
    assert!(closed["type"].as_str().unwrap().starts_with("live.socket_closed"), "{closed}");
    for t in conn.tasks { t.abort(); }
    server.abort();

    let log = st.log.lock().unwrap().clone();
    let init_at = log.iter().position(|x| x == "http:omni_init").expect("omni_init called");
    let ws_at = log.iter().position(|x| x == "ws:session.init").expect("WS session.init after omni_init");
    assert!(init_at < ws_at, "WS must connect only after omni_init success: {log:?}");
    assert!(log.contains(&"ws:input.append".to_string()));
    assert!(log.contains(&"ws:input.tool_result".to_string()));
    assert!(log.contains(&"ws:input.standalone_event".to_string()));
    assert!(!st.saw_bad_frame.load(Ordering::SeqCst));
}

#[tokio::test]
async fn init_must_succeed_before_backend_or_ws_reports_closed() {
    let (port, _st, server) = serve_fake().await;
    let init = session_init_message("audio", 24);
    let mut conn = connect_backend(port, init).await.unwrap();
    let ev = tokio::time::timeout(std::time::Duration::from_secs(5), conn.events.recv()).await.unwrap().unwrap();
    assert_eq!(ev["type"], "session.closed");
    assert_eq!(ev["reason"], "init_not_done");
    for t in conn.tasks { t.abort(); }
    server.abort();
}

#[tokio::test]
async fn append_audio_validates_pcm_and_frames_before_ipc() {
    let d = tempfile::tempdir().unwrap();
    let app = Arc::new(App::for_test(d.path()));
    let (tx, mut rx) = mpsc::unbounded_channel();
    *app.live.session.lock().await = Some(LiveSession {
        generation: 1,
        input_mode: "audio".into(),
        conversation_id: "conv-test".into(),
        tx,
        tasks: vec![],
        input_seq: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        closed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        model: std::path::PathBuf::from("m.gguf"),
        port: 1,
    });
    let pcm = base64::engine::general_purpose::STANDARD.encode(vec![0u8; 64_000]);
    let before: Vec<String> = std::fs::read_dir(d.path()).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    let res = append_audio(&app, &pcm, None).await.unwrap();
    assert_eq!(res["ok"], true);
    assert_eq!(res["input_id"], "input_000000");
    let sent: Value = serde_json::from_str(&rx.recv().await.unwrap()).unwrap();
    assert_eq!(sent["type"], "input.append");
    assert_eq!(sent["input"]["audio_base64"], pcm);
    assert!(sent["input"].get("video_frames").is_none());

    // Frames are optional in the always-omni session; invalid frames still fail before sending.
    let jpeg = base64::engine::general_purpose::STANDARD.encode([0xFF, 0xD8, 0xFF, 0xE0, 0, 1, 2, 3]);
    let frame_res = append_audio(&app, &pcm, Some(&jpeg)).await.unwrap();
    assert_eq!(frame_res["ok"], true);
    let sent_frame: Value = serde_json::from_str(&rx.recv().await.unwrap()).unwrap();
    assert_eq!(sent_frame["input"]["video_frames"][0], jpeg);
    assert_eq!(sent_frame["input"]["max_slice_nums"], 1, "an unlabelled frame keeps the camera's one-slice layout");
    assert!(append_audio(&app, "not base64!!", None).await.unwrap_err().contains("live_invalid_audio"));
    assert!(append_audio(&app, &pcm, Some("AQID")).await.unwrap_err().contains("live_invalid_frame"));

    // A unit without a frame is accepted in omni mode as well (zero frames).
    let no_frame = append_audio(&app, &pcm, None).await.unwrap();
    assert_eq!(no_frame["ok"], true);
    let sent_no_frame: Value = serde_json::from_str(&rx.recv().await.unwrap()).unwrap();
    assert!(sent_no_frame["input"].get("video_frames").is_none());
    let after: Vec<String> = std::fs::read_dir(d.path()).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(before, after, "audio and frames are not written to disk by the IPC bridge");
}

#[tokio::test]
async fn screen_frames_use_detail_only_after_a_user_question() {
    let d = tempfile::tempdir().unwrap();
    let app = Arc::new(App::for_test(d.path()));
    let (tx, mut rx) = mpsc::unbounded_channel();
    *app.live.session.lock().await = Some(LiveSession {
        generation: 1,
        input_mode: "omni".into(),
        conversation_id: String::new(),
        tx,
        tasks: vec![],
        input_seq: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        closed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        model: std::path::PathBuf::from("m.gguf"),
        port: 1,
    });
    let jpeg = base64::engine::general_purpose::STANDARD.encode([0xFF, 0xD8, 0xFF, 0xE0, 0, 1, 2, 3]);
    let silence = pcm_unit(&vec![0.0f32; 16000]);
    let speech = pcm_unit(&vec![0.2f32; 16000]);
    async fn unit(rx: &mut mpsc::UnboundedReceiver<String>) -> Value {
        let v: Value = serde_json::from_str(&rx.recv().await.unwrap()).unwrap();
        assert_eq!(v["type"], "input.append");
        v
    }

    // Camera frames stay on one slice even when the user is talking.
    append_audio_with_options_and_video(&app, &speech, Some(&jpeg), false, false, Some("camera")).await.unwrap();
    assert_eq!(unit(&mut rx).await["input"]["max_slice_nums"], 1);
    // Ordinary screen-share silence/ambient units stay at one slice.
    append_audio_with_options_and_video(&app, &silence, Some(&jpeg), false, false, Some("screen")).await.unwrap();
    assert_eq!(unit(&mut rx).await["input"]["max_slice_nums"], 1);
    // A user speech unit requests the detailed count, and so does the one quiet unit after it.
    append_audio_with_options_and_video(&app, &speech, Some(&jpeg), false, false, Some("screen")).await.unwrap();
    assert_eq!(unit(&mut rx).await["input"]["max_slice_nums"], SCREEN_DETAIL_SLICES);
    append_audio_with_options_and_video(&app, &silence, Some(&jpeg), false, false, Some("screen")).await.unwrap();
    assert_eq!(unit(&mut rx).await["input"]["max_slice_nums"], SCREEN_DETAIL_SLICES);
    append_audio_with_options_and_video(&app, &silence, Some(&jpeg), false, false, Some("screen")).await.unwrap();
    assert_eq!(unit(&mut rx).await["input"]["max_slice_nums"], 1, "detail expires after two units");

    // Model playback/echo is not user speech: a gated loud unit stays low detail.
    append_audio_with_options_and_video(&app, &speech, Some(&jpeg), true, false, Some("screen")).await.unwrap();
    assert_eq!(unit(&mut rx).await["input"]["max_slice_nums"], 1);

    // A typed question while sharing the screen marks the next two microphone units detailed.
    send_text_with_video(&app, "这张图里写了什么？", Some(&jpeg), false, Some("screen")).await.unwrap();
    let event: Value = serde_json::from_str(&rx.recv().await.unwrap()).unwrap();
    assert_eq!(event["type"], "input.standalone_event");
    for want in [SCREEN_DETAIL_SLICES, SCREEN_DETAIL_SLICES, 1] {
        append_audio_with_options_and_video(&app, &silence, Some(&jpeg), false, false, Some("screen")).await.unwrap();
        assert_eq!(unit(&mut rx).await["input"]["max_slice_nums"], want);
    }

    // The hold decays while the model's own speech is audible, without a second detailed encode.
    send_text_with_video(&app, "屏幕右边是什么？", Some(&jpeg), false, Some("screen")).await.unwrap();
    assert_eq!(serde_json::from_str::<Value>(&rx.recv().await.unwrap()).unwrap()["type"], "input.standalone_event");
    append_audio_with_options_and_video(&app, &silence, Some(&jpeg), false, false, Some("screen")).await.unwrap();
    assert_eq!(unit(&mut rx).await["input"]["max_slice_nums"], SCREEN_DETAIL_SLICES);
    append_audio_with_options_and_video(&app, &speech, Some(&jpeg), true, false, Some("screen")).await.unwrap();
    assert_eq!(unit(&mut rx).await["input"]["max_slice_nums"], 1);
    append_audio_with_options_and_video(&app, &silence, Some(&jpeg), false, false, Some("screen")).await.unwrap();
    assert_eq!(unit(&mut rx).await["input"]["max_slice_nums"], 1);

    // Typing mode sends the question immediately: the screen frame is detailed, a camera frame is not.
    send_text_with_video(&app, "屏幕上的按钮文字", Some(&jpeg), true, Some("screen")).await.unwrap();
    assert_eq!(serde_json::from_str::<Value>(&rx.recv().await.unwrap()).unwrap()["type"], "input.standalone_event");
    assert_eq!(unit(&mut rx).await["input"]["max_slice_nums"], SCREEN_DETAIL_SLICES);
    send_text_with_video(&app, "摄像头里有什么", Some(&jpeg), true, Some("camera")).await.unwrap();
    assert_eq!(serde_json::from_str::<Value>(&rx.recv().await.unwrap()).unwrap()["type"], "input.standalone_event");
    assert_eq!(unit(&mut rx).await["input"]["max_slice_nums"], 1);

    // A quiet screen unit without a frame decays any lingering detail instead of leaking it to a later frame.
    send_text_with_video(&app, "再次提问", Some(&jpeg), false, Some("screen")).await.unwrap();
    let _ = rx.recv().await;
    append_audio_with_options_and_video(&app, &silence, None, false, false, None).await.unwrap();
    assert!(unit(&mut rx).await["input"].get("max_slice_nums").is_none());
    append_audio_with_options_and_video(&app, &silence, Some(&jpeg), false, false, Some("screen")).await.unwrap();
    assert_eq!(unit(&mut rx).await["input"]["max_slice_nums"], SCREEN_DETAIL_SLICES);
    append_audio_with_options_and_video(&app, &silence, Some(&jpeg), false, false, Some("screen")).await.unwrap();
    assert_eq!(unit(&mut rx).await["input"]["max_slice_nums"], 1);
}

#[tokio::test]
async fn typed_screen_detail_waits_for_the_session_lock() {
    let d = tempfile::tempdir().unwrap();
    let app = Arc::new(App::for_test(d.path()));
    let (tx, mut rx) = mpsc::unbounded_channel();
    *app.live.session.lock().await = Some(LiveSession {
        generation: 1,
        input_mode: "omni".into(),
        conversation_id: String::new(),
        tx,
        tasks: vec![],
        input_seq: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        closed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        model: std::path::PathBuf::from("m.gguf"),
        port: 1,
    });
    let jpeg = base64::engine::general_purpose::STANDARD.encode([0xFF, 0xD8, 0xFF, 0xE0, 0, 1, 2, 3]);
    let held = app.live.session.lock().await;
    let app2 = app.clone();
    let jpeg2 = jpeg.clone();
    let task = tokio::spawn(async move { send_text_with_video(&app2, "屏幕上写的是什么？", Some(&jpeg2), false, Some("screen")).await });
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    assert_eq!(app.live.screen_detail.load(Ordering::SeqCst), 0, "the typed detail hold waits for the session lock");
    drop(held);
    task.await.unwrap().unwrap();
    assert_eq!(app.live.screen_detail.load(Ordering::SeqCst), SCREEN_DETAIL_HOLD_UNITS);
    let event: Value = serde_json::from_str(&rx.recv().await.unwrap()).unwrap();
    assert_eq!(event["type"], "input.standalone_event");
    let silence = pcm_unit(&vec![0.0f32; 16000]);
    append_audio_with_options_and_video(&app, &silence, Some(&jpeg), false, false, Some("screen")).await.unwrap();
    let sent: Value = serde_json::from_str(&rx.recv().await.unwrap()).unwrap();
    assert_eq!(sent["input"]["max_slice_nums"], SCREEN_DETAIL_SLICES);
}

#[tokio::test]
async fn typing_mode_sends_a_typed_turn_as_event_plus_one_silent_unit() {
    let d = tempfile::tempdir().unwrap();
    let app = Arc::new(App::for_test(d.path()));
    conversation::ensure_doc(&app, "conv-typed").unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    *app.live.session.lock().await = Some(LiveSession {
        generation: 1,
        input_mode: "omni".into(),
        conversation_id: "conv-typed".into(),
        tx,
        tasks: vec![],
        input_seq: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        closed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        model: std::path::PathBuf::from("m.gguf"),
        port: 1,
    });
    let jpeg = base64::engine::general_purpose::STANDARD.encode([0xFF, 0xD8, 0xFF, 0xE0, 0, 1, 2, 3]);
    let res = send_text(&app, "  你好，介绍一下显卡  ", Some(&jpeg), true).await.unwrap();
    assert_eq!(res["ok"], true);
    assert!(app.live.typing.load(Ordering::SeqCst));
    let event: Value = serde_json::from_str(&rx.recv().await.unwrap()).unwrap();
    assert_eq!(event["type"], "input.standalone_event");
    assert_eq!(event["content"], "用户用键盘输入：你好，介绍一下显卡");
    assert!(event["event_id"].as_str().unwrap().starts_with("live_typed_"));
    let unit: Value = serde_json::from_str(&rx.recv().await.unwrap()).unwrap();
    assert_eq!(unit["type"], "input.append");
    assert_eq!(unit["input"]["video_frames"][0], jpeg);
    let pcm = base64::engine::general_purpose::STANDARD.decode(unit["input"]["audio_base64"].as_str().unwrap()).unwrap();
    assert_eq!(pcm.len(), 16_000 * 4);
    assert!(pcm.iter().all(|b| *b == 0));
    let doc = conversation::get(&app, "conv-typed").unwrap();
    let entries = doc["entries"].as_array().unwrap();
    assert_eq!(entries.last().unwrap()["kind"], "user");
    assert_eq!(entries.last().unwrap()["text"], "你好，介绍一下显卡");

    // With a microphone the next 1 s capture unit carries the event: no extra unit is sent here.
    let res = send_text(&app, "第二条", None, false).await.unwrap();
    assert_eq!(res["ok"], true);
    assert!(!app.live.typing.load(Ordering::SeqCst));
    let event: Value = serde_json::from_str(&rx.recv().await.unwrap()).unwrap();
    assert_eq!(event["type"], "input.standalone_event");
    assert!(rx.try_recv().is_err(), "no on-demand unit when the mic drives the timeline");
    let doc = conversation::get(&app, "conv-typed").unwrap();
    assert_eq!(doc["entries"].as_array().unwrap().iter().filter(|e| e["kind"] == "user").count(), 2);

    // Empty, oversized and control-character input are rejected before making an entry.
    assert!(send_text(&app, "   ", None, true).await.unwrap_err().contains("live_invalid_text"));
    assert!(send_text(&app, &"字".repeat(2001), None, true).await.unwrap_err().contains("live_invalid_text"));
    assert!(send_text(&app, "a\u{0007}b", None, true).await.unwrap_err().contains("live_invalid_text"));
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn typing_mode_pumps_one_silent_unit_after_an_upstream_event() {
    let d = tempfile::tempdir().unwrap();
    let app = Arc::new(App::for_test(d.path()));
    let (tx, mut rx) = mpsc::unbounded_channel();
    *app.live.session.lock().await = Some(LiveSession {
        generation: 1,
        input_mode: "omni".into(),
        conversation_id: String::new(),
        tx,
        tasks: vec![],
        input_seq: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        closed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        model: std::path::PathBuf::from("m.gguf"),
        port: 1,
    });
    app.live.typing.store(true, Ordering::SeqCst);
    send_tool_result(&app, "call-1", json!({ "ok": true })).await;
    let first: Value = serde_json::from_str(&rx.recv().await.unwrap()).unwrap();
    assert_eq!(first["type"], "input.tool_result");
    let second: Value = serde_json::from_str(&rx.recv().await.unwrap()).unwrap();
    assert_eq!(second["type"], "input.append");
    assert_eq!(second["input"]["audio_base64"], silent_audio_b64());
    app.live.typing.store(false, Ordering::SeqCst);
    send_standalone_event(&app, "done".into(), "evt-1".into()).await;
    let only: Value = serde_json::from_str(&rx.recv().await.unwrap()).unwrap();
    assert_eq!(only["type"], "input.standalone_event");
    assert!(rx.try_recv().is_err());
    assert!(system_task_prompt().contains("用户用键盘输入"));
}

#[tokio::test(flavor = "multi_thread")]
async fn typing_pending_gets_bounded_silent_nudges_until_the_model_answers() {
    let d = tempfile::tempdir().unwrap();
    let app = Arc::new(App::for_test(d.path()));
    let handle = real_handle(&app).await;
    let (tx, mut rx) = mpsc::unbounded_channel();
    *app.live.session.lock().await = Some(LiveSession {
        generation: 7,
        input_mode: "omni".into(),
        conversation_id: String::new(),
        tx,
        tasks: vec![],
        input_seq: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        closed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        model: std::path::PathBuf::from("m.gguf"),
        port: 1,
    });
    app.live.typing.store(true, Ordering::SeqCst);
    app.live.typing_pending.store(true, Ordering::SeqCst);
    app.live.typing_nudges.store(0, Ordering::SeqCst);
    // A unit that commits while the typed turn is still unanswered gets at most two silent nudges, then stops.
    for _ in 0..3 {
        handle_server_event(app.clone(), handle.clone(), 7, json!({ "type": "response.unit.committed", "unit_index": 1 })).await;
    }
    for _ in 0..2 {
        let msg: Value = serde_json::from_str(&rx.recv().await.unwrap()).unwrap();
        assert_eq!(msg["type"], "input.append");
        assert_eq!(msg["input"]["audio_base64"], silent_audio_b64());
    }
    assert!(rx.try_recv().is_err(), "no endless GPU loop on silence when nothing is expected");
    assert!(!app.live.typing_pending.load(Ordering::SeqCst));

    // Once the model spoke (turn_eos), a later committed unit does not nudge.
    app.live.typing_pending.store(true, Ordering::SeqCst);
    app.live.typing_nudges.store(0, Ordering::SeqCst);
    handle_server_event(app.clone(), handle.clone(), 7, json!({ "type": "response.spoken.end", "reason": "turn_eos", "full_text": "好的" })).await;
    assert!(!app.live.typing_pending.load(Ordering::SeqCst));
    handle_server_event(app.clone(), handle.clone(), 7, json!({ "type": "response.unit.committed", "unit_index": 2 })).await;
    assert!(rx.try_recv().is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn barge_in_discards_remaining_spoken_chunks_and_typing_continuation_until_next_turn() {
    use tauri::Listener;
    let d = tempfile::tempdir().unwrap();
    let app = Arc::new(App::for_test(d.path()));
    let handle = real_handle(&app).await;
    let events = Arc::new(Mutex::new(Vec::<Value>::new()));
    let sink = events.clone();
    handle.listen("live://event", move |event| {
        if let Ok(v) = serde_json::from_str::<Value>(event.payload()) { sink.lock().unwrap().push(v); }
    });
    let (tx, mut rx) = mpsc::unbounded_channel();
    *app.live.session.lock().await = Some(LiveSession {
        generation: 7,
        input_mode: "omni".into(),
        conversation_id: String::new(),
        tx,
        tasks: vec![],
        input_seq: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        closed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        model: std::path::PathBuf::from("m.gguf"),
        port: 1,
    });
    app.live.typing.store(true, Ordering::SeqCst);
    super::barge_in(&app, &handle).await;
    let deltas_before = events.lock().unwrap().iter().filter(|e| e["type"] == "response.spoken.delta").count();
    handle_server_event(app.clone(), handle.clone(), 7, json!({ "type": "response.spoken.delta", "steps": [{ "kind": "text", "text": "late chunk" }], "audio": "AACAPw" })).await;
    handle_server_event(app.clone(), handle.clone(), 7, json!({ "type": "response.spoken.end", "reason": "slot_eos" })).await;
    assert!(rx.try_recv().is_err(), "typing continuation does not restart after Interrupt");
    assert_eq!(events.lock().unwrap().iter().filter(|e| e["type"] == "response.spoken.delta").count(), deltas_before);
    assert!(events.lock().unwrap().iter().all(|e| e["type"] != "response.spoken.end"), "suppressed spoken.end is not forwarded");
    // A new typed turn clears the suppression and its reply is delivered normally.
    send_text(&app, "新的问题", None, true).await.unwrap();
    let _ = rx.recv().await.unwrap();
    let _ = rx.recv().await.unwrap();
    handle_server_event(app.clone(), handle.clone(), 7, json!({ "type": "response.spoken.delta", "steps": [{ "kind": "text", "text": "new answer" }] })).await;
    assert!(events.lock().unwrap().iter().any(|e| e["type"] == "response.spoken.delta" && e["steps"][0]["text"] == "new answer"));
}

#[tokio::test(flavor = "multi_thread")]
async fn model_playback_and_tts_tail_never_arm_the_voice_confirmation_guard() {
    let d = tempfile::tempdir().unwrap();
    let app = Arc::new(App::for_test(d.path()));
    let (tx, _rx) = mpsc::unbounded_channel();
    *app.live.session.lock().await = Some(LiveSession {
        generation: 1,
        input_mode: "omni".into(),
        conversation_id: String::new(),
        tx,
        tasks: vec![],
        input_seq: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        closed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        model: std::path::PathBuf::from("m.gguf"),
        port: 1,
    });
    let loud = pcm_unit(&vec![0.3f32; 16000]);
    app.live.voice.page_shown(Some("card-echo"));
    assert_eq!(app.live.voice.shown_open(|_| true), Some(("card-echo".into(), false)));
    // Loud TTS echo while the page reports playback: not user speech, card stays unarmed.
    append_audio_with_speaking(&app, &loud, None, true).await.unwrap();
    assert_eq!(app.live.voice.shown_open(|_| true), Some(("card-echo".into(), false)));
    // Server audio chunk estimate also blocks units after the page flag goes quiet (short tail).
    app.live.speech.on_server_event(&json!({"type":"response.spoken.delta","audio":"A".repeat(400_000)}));
    append_audio_with_speaking(&app, &loud, None, false).await.unwrap();
    assert_eq!(app.live.voice.shown_open(|_| true), Some(("card-echo".into(), false)));
    // After a barge-in the model is no longer audible; a real quiet unit then speech arms the card again.
    app.live.speech.on_barge_in();
    let quiet = pcm_unit(&vec![0.0f32; 16000]);
    append_audio_with_speaking(&app, &quiet, None, false).await.unwrap();
    append_audio_with_speaking(&app, &loud, None, false).await.unwrap();
    assert_eq!(app.live.voice.shown_open(|_| true), Some(("card-echo".into(), true)));
}

#[tokio::test(flavor = "multi_thread")]
async fn playback_gated_loud_audio_is_unknown_and_never_arms_or_clears_disarm() {
    let d = tempfile::tempdir().unwrap();
    let app = Arc::new(App::for_test(d.path()));
    let (tx, _rx) = mpsc::unbounded_channel();
    *app.live.session.lock().await = Some(LiveSession {
        generation: 1,
        input_mode: "omni".into(),
        conversation_id: String::new(),
        tx,
        tasks: vec![],
        input_seq: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        closed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        model: std::path::PathBuf::from("m.gguf"),
        port: 1,
    });
    let loud = pcm_unit(&vec![0.3f32; 16000]);
    let quiet = pcm_unit(&vec![0.0f32; 16000]);
    app.live.voice.page_shown_with_token(Some("card-a"), Some(1));
    app.live.voice.note_level_for(0.0, Some(1));
    app.live.voice.note_level_for(0.3, Some(1));
    assert_eq!(app.live.voice.shown_open(|_| true), Some(("card-a".into(), true)));
    app.live.voice.answered_by_voice();
    app.live.voice.page_shown_with_token(Some("card-b"), Some(2));
    // Gated loud audio while the model plays is unknown: neither assent nor proof of quiet.
    append_audio_for_shown(&app, &loud, None, true, false, false, Some(2)).await.unwrap();
    // The real #859 page replaces gated speaker audio with synthetic silence; without the page's quiet
    // flag that silence is still unknown and must not arm the card or clear the disarm.
    append_audio_for_shown(&app, &quiet, None, true, false, false, Some(2)).await.unwrap();
    app.live.speech.on_server_event(&json!({"type":"response.spoken.delta","audio":"A".repeat(400_000)}));
    append_audio_for_shown(&app, &loud, None, false, false, false, Some(2)).await.unwrap();
    app.live.speech.on_barge_in();
    // Playback is over but the user is still talking over it: no quiet was observed, so no yes for B.
    append_audio_for_shown(&app, &loud, None, false, false, false, Some(2)).await.unwrap();
    assert_eq!(app.live.voice.shown_open(|_| true), Some(("card-b".into(), false)), "gated loud units neither arm B nor clear quiet/disarm");
    // Real quiet the page establishes clears the disarm, then a fresh yes answers B.
    append_audio_for_shown(&app, &quiet, None, false, false, false, Some(2)).await.unwrap();
    assert_eq!(app.live.voice.shown_open(|_| true), Some(("card-b".into(), false)), "quiet alone is not a yes");
    append_audio_for_shown(&app, &loud, None, false, false, false, Some(2)).await.unwrap();
    assert_eq!(app.live.voice.shown_open(|_| true), Some(("card-b".into(), true)), "a yes after real quiet counts");
}

#[tokio::test(flavor = "multi_thread")]
async fn page_established_quiet_during_playback_can_prepare_the_next_yes() {
    let d = tempfile::tempdir().unwrap();
    let app = Arc::new(App::for_test(d.path()));
    let (tx, _rx) = mpsc::unbounded_channel();
    *app.live.session.lock().await = Some(LiveSession {
        generation: 1,
        input_mode: "omni".into(),
        conversation_id: String::new(),
        tx,
        tasks: vec![],
        input_seq: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        closed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        model: std::path::PathBuf::from("m.gguf"),
        port: 1,
    });
    let loud = pcm_unit(&vec![0.3f32; 16000]);
    let quiet = pcm_unit(&vec![0.0f32; 16000]);
    app.live.voice.page_shown_with_token(Some("card-a"), Some(1));
    app.live.voice.note_level_for(0.0, Some(1));
    app.live.voice.note_level_for(0.3, Some(1));
    app.live.voice.answered_by_voice();
    app.live.voice.page_shown_with_token(Some("card-b"), Some(2));
    // While the model speaks, the page's echo-cancelled residual is below speech level: real quiet may count.
    append_audio_for_shown(&app, &quiet, None, true, false, true, Some(2)).await.unwrap();
    // The user waited for the model to finish and now says yes; the quiet already cleared the disarm.
    append_audio_for_shown(&app, &loud, None, false, false, false, Some(2)).await.unwrap();
    assert_eq!(app.live.voice.shown_open(|_| true), Some(("card-b".into(), true)), "a yes after page-established quiet during playback counts");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_late_audio_unit_from_the_old_shown_token_never_arms_the_new_card() {
    let d = tempfile::tempdir().unwrap();
    let app = Arc::new(App::for_test(d.path()));
    let (tx, _rx) = mpsc::unbounded_channel();
    *app.live.session.lock().await = Some(LiveSession {
        generation: 1,
        input_mode: "omni".into(),
        conversation_id: String::new(),
        tx,
        tasks: vec![],
        input_seq: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        closed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        model: std::path::PathBuf::from("m.gguf"),
        port: 1,
    });
    let loud = pcm_unit(&vec![0.3f32; 16000]);
    let quiet = pcm_unit(&vec![0.0f32; 16000]);
    app.live.voice.page_shown_with_token(Some("card-a"), Some(10));
    append_audio_for_shown(&app, &quiet, None, false, false, false, Some(10)).await.unwrap();
    append_audio_for_shown(&app, &loud, None, false, false, false, Some(10)).await.unwrap();
    assert_eq!(app.live.voice.shown_open(|_| true), Some(("card-a".into(), true)));
    // Switch to B while a unit captured for A is still in flight; that unit arrives after B is shown.
    app.live.voice.page_shown_with_token(Some("card-b"), Some(11));
    append_audio_for_shown(&app, &loud, None, false, false, false, Some(10)).await.unwrap();
    assert_eq!(app.live.voice.shown_open(|_| true), Some(("card-b".into(), false)), "speech buffered for A never answers B");
    append_audio_for_shown(&app, &quiet, None, false, false, false, Some(11)).await.unwrap();
    append_audio_for_shown(&app, &loud, None, false, false, false, Some(11)).await.unwrap();
    assert_eq!(app.live.voice.shown_open(|_| true), Some(("card-b".into(), true)));
}

#[tokio::test(flavor = "multi_thread")]
async fn model_playback_sends_silence_to_the_engine_instead_of_leaked_speaker_audio() {
    let d = tempfile::tempdir().unwrap();
    let app = Arc::new(App::for_test(d.path()));
    let (tx, mut rx) = mpsc::unbounded_channel();
    *app.live.session.lock().await = Some(LiveSession {
        generation: 1,
        input_mode: "omni".into(),
        conversation_id: String::new(),
        tx,
        tasks: vec![],
        input_seq: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        closed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        model: std::path::PathBuf::from("m.gguf"),
        port: 1,
    });
    let loud = pcm_unit(&vec![0.3f32; 16000]);
    append_audio_with_speaking(&app, &loud, None, true).await.unwrap();
    let leaked_through: Value = serde_json::from_str(&rx.recv().await.unwrap()).unwrap();
    let sent = leaked_through["input"]["audio_base64"].as_str().unwrap();
    let bytes = super::decode_b64_loose(sent, 256 * 1024).unwrap();
    assert_eq!(bytes.len(), 16000 * 4, "the silent unit keeps the original length");
    assert!(bytes.iter().all(|&b| b == 0), "model playback is not sent back as a user turn");
    // Recognised headphones: no echo to keep out, so playback does not gate the engine uplink,
    // captions route, or voice confirmation guard. A quiet unit arms the shown card, then loud speech counts.
    let quiet = pcm_unit(&vec![0.0f32; 16000]);
    app.live.voice.page_shown(Some("card-headphones"));
    append_audio_with_options(&app, &quiet, None, true, true).await.unwrap();
    let _quiet: Value = serde_json::from_str(&rx.recv().await.unwrap()).unwrap();
    append_audio_with_options(&app, &loud, None, true, true).await.unwrap();
    let headphone: Value = serde_json::from_str(&rx.recv().await.unwrap()).unwrap();
    assert_eq!(headphone["input"]["audio_base64"].as_str().unwrap(), loud, "headphones keep the microphone live");
    assert_eq!(app.live.voice.shown_open(|_| true), Some(("card-headphones".into(), true)));
    // After a barge-in / playback stop, real user audio is forwarded unchanged.
    append_audio_with_speaking(&app, &loud, None, false).await.unwrap();
    let real: Value = serde_json::from_str(&rx.recv().await.unwrap()).unwrap();
    assert_eq!(real["input"]["audio_base64"].as_str().unwrap(), loud);
}

#[tokio::test(flavor = "multi_thread")]
async fn terminal_session_close_clears_the_active_session_for_status_and_reloads() {
    let d = tempfile::tempdir().unwrap();
    let app = Arc::new(App::for_test(d.path()));
    let handle = real_handle(&app).await;
    for (ty, gen) in [("session.closed", 7u64), ("live.socket_closed", 8u64)] {
        let cid = super::conversation::new_id(&app);
        super::conversation::ensure_doc(&app, &cid).unwrap();
        let (tx, rx) = mpsc::unbounded_channel();
        *app.live.session.lock().await = Some(LiveSession {
            generation: gen,
            input_mode: "omni".into(),
            conversation_id: cid.clone(),
            tx,
            tasks: vec![],
            input_seq: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            closed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            model: std::path::PathBuf::from("m.gguf"),
            port: 1,
        });
        *app.live.spoken.lock().unwrap() = (gen, format!("partial reply before {ty}"));
        assert!(super::status(&app).await["session"]["active"].as_bool() == Some(true));
        handle_server_event(app.clone(), handle.clone(), gen, json!({ "type": ty, "reason": "unexpected" })).await;
        assert!(app.live.session.lock().await.is_none(), "{ty} clears the dead session");
        assert!(rx.is_closed(), "{ty} closes the held backend channel");
        assert!(super::status(&app).await["session"].is_null(), "{ty} no longer reports an attachable session");
        let doc = super::conversation::get(&app, &cid).unwrap().to_string();
        assert!(doc.contains(&format!("partial reply before {ty}")), "{ty} still saves the reply already received: {doc}");
    }
}

#[test]
fn typed_text_counts_as_the_shown_cards_answer_once_like_speech_and_switching_rearms() {
    let voice = vconfirm::VoiceState::default();
    voice.note_text(); // typed before any card was reported shown
    assert_eq!(voice.shown_open(|_| true), None, "a typed answer before a shown report approves nothing");
    voice.page_shown(Some("card-1"));
    assert_eq!(voice.shown_open(|_| true), Some(("card-1".into(), false)), "typed words from before the card was shown do not count");
    voice.note_text();
    assert_eq!(voice.shown_open(|_| true), Some(("card-1".into(), true)));
    // The typed yes answered the card; the words that did it are used up, so a second card shown
    // now still needs its own answer.
    voice.answered_by_voice();
    voice.page_shown(Some("card-2"));
    assert_eq!(voice.shown_open(|_| true), Some(("card-2".into(), false)));
    voice.note_text();
    assert_eq!(voice.shown_open(|_| true), Some(("card-2".into(), true)));

    // Two cards open, the older one shown: only it can be answered; the newer hidden card is never a fallback.
    let two = vconfirm::VoiceState::default();
    two.page_shown(Some("older"));
    two.note_level(0.0);
    two.note_level(0.3);
    assert_eq!(two.shown_open(|_| true), Some(("older".into(), true)));
    two.page_shown(Some("newer"));
    assert_eq!(two.shown_open(|_| true), Some(("newer".into(), false)), "speech before the newer card was shown does not count");
    two.page_shown(Some("older"));
    assert_eq!(two.shown_open(|_| true), Some(("older".into(), false)), "switching back re-arms the guard");
    two.page_shown(None);
    assert_eq!(two.shown_open(|_| true), None, "no card shown means no answer target");
}

#[test]
fn buffered_audio_and_typed_input_tagged_for_the_old_card_never_approve_the_new_one() {
    let voice = vconfirm::VoiceState::default();
    voice.page_shown_with_token(Some("card-a"), Some(10));
    assert_eq!(voice.shown_open(|_| true), Some(("card-a".into(), false)));
    // The microphone can hold a one-second unit captured while card A was shown; the page switches to
    // card B (new token) before that unit arrives, so the old unit must not count for B.
    voice.page_shown_with_token(Some("card-b"), Some(11));
    voice.note_level_for(0.3, Some(10));
    assert_eq!(voice.shown_open(|_| true), Some(("card-b".into(), false)), "speech captured for A never answers B");
    voice.note_text_with_token(Some(10));
    assert_eq!(voice.shown_open(|_| true), Some(("card-b".into(), false)), "typed input sent for A never answers B");
    voice.note_level_for(0.0, Some(11));
    voice.note_level_for(0.3, Some(11));
    assert_eq!(voice.shown_open(|_| true), Some(("card-b".into(), true)), "input captured after B was shown counts once");
    // Switching back to the same card id with a new token re-arms and ignores the previous token's words.
    voice.page_shown_with_token(Some("card-a"), Some(12));
    assert_eq!(voice.shown_open(|_| true), Some(("card-a".into(), false)), "switching back re-arms the guard");
    voice.note_level_for(0.3, Some(11));
    assert_eq!(voice.shown_open(|_| true), Some(("card-a".into(), false)), "the previous token does not count for the switched-back card");
    voice.note_level_for(0.3, Some(12));
    assert_eq!(voice.shown_open(|_| true), Some(("card-a".into(), false)), "speech under the switched-back token still needs quiet after the switch");
    voice.note_level_for(0.0, Some(12));
    voice.note_level_for(0.3, Some(12));
    assert_eq!(voice.shown_open(|_| true), Some(("card-a".into(), true)));
    voice.note_text_with_token(Some(12));
    assert_eq!(voice.shown_open(|_| true), Some(("card-a".into(), true)));
}

fn read_wav_16k(path: &std::path::Path) -> Vec<f32> {
    let bytes = std::fs::read(path).expect("wav fixture");
    let mut at = 12usize;
    let mut fmt_ok = false;
    while at + 8 <= bytes.len() {
        let id = &bytes[at..at + 4];
        let size = u32::from_le_bytes([bytes[at + 4], bytes[at + 5], bytes[at + 6], bytes[at + 7]]) as usize;
        let body = at + 8;
        if id == b"fmt " {
            let format = u16::from_le_bytes([bytes[body], bytes[body + 1]]);
            let channels = u16::from_le_bytes([bytes[body + 2], bytes[body + 3]]);
            let rate = u32::from_le_bytes([bytes[body + 4], bytes[body + 5], bytes[body + 6], bytes[body + 7]]);
            let bits = u16::from_le_bytes([bytes[body + 14], bytes[body + 15]]);
            fmt_ok = format == 1 && channels == 1 && rate == 16000 && bits == 16;
        } else if id == b"data" {
            assert!(fmt_ok, "fixture must be 16 kHz mono s16 WAV");
            let mut out = Vec::with_capacity(size / 2);
            for c in bytes[body..body + size].chunks_exact(2) {
                out.push(i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0);
            }
            return out;
        }
        at = body + size + (size & 1);
    }
    panic!("no data chunk in {}", path.display());
}

pub(in crate::real::live) fn pcm_unit(samples: &[f32]) -> String {
    let mut bytes = Vec::with_capacity(samples.len() * 4);
    for s in samples {
        bytes.extend_from_slice(&s.to_le_bytes());
    }
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

pub(in crate::real::live) fn speech_units(path: &std::path::Path) -> Vec<Vec<f32>> {
    let samples = read_wav_16k(path);
    let mut units: Vec<Vec<f32>> = samples.chunks(16000).map(|c| {
        let mut u = vec![0.0f32; 16000];
        u[..c.len()].copy_from_slice(c);
        u
    }).collect();
    if units.is_empty() {
        units.push(vec![0.0; 16000]);
    }
    units
}

pub(super) async fn real_handle(app: &Arc<App>) -> tauri::AppHandle {
    tauri::Builder::default().any_thread().manage(app.clone())
        .build(tauri::generate_context!()).expect("isolated Tauri handle").handle().clone()
}

fn percentile(sorted: &[f64], p: f64) -> Option<f64> {
    if sorted.is_empty() { return None; }
    let rank = ((sorted.len() - 1) as f64 * p).round() as usize;
    Some(sorted[rank.min(sorted.len() - 1)])
}

fn print_unit_metrics(events: &[Value], label: &str) {
    let mut walls: Vec<f64> = events.iter()
        .filter(|e| e["type"] == "response.unit.metrics")
        .filter_map(|e| e["wall_clock_ms"].as_f64())
        .collect();
    walls.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let spoken = events.iter().filter(|e| e["type"] == "response.spoken.end").count();
    let tool_calls = events.iter().filter(|e| e["type"] == "response.tool_call.done").count();
    eprintln!(
        "e2e metrics {label}: units={} wall_ms p50={:.1} p95={:.1} max={:.1} spoken_ends={} tool_calls={}",
        walls.len(),
        percentile(&walls, 0.5).unwrap_or(0.0),
        percentile(&walls, 0.95).unwrap_or(0.0),
        walls.last().copied().unwrap_or(0.0),
        spoken,
        tool_calls,
    );
}

async fn wait_events_until(events: &Arc<Mutex<Vec<Value>>>, timeout: std::time::Duration, mut done: impl FnMut(&[Value]) -> bool) -> Vec<Value> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let now = events.lock().unwrap().clone();
        if done(&now) {
            return now;
        }
        if tokio::time::Instant::now() >= deadline {
            return now;
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires the real llama-omni-server and MiniCPM-o 5.5 model on this workstation"]
async fn live_e2e_real_engine_voice_asks_hardware_tool_and_speaks_answer() {
    use tauri::Listener;
    if std::env::var_os("PLINTH_LIVE_ENGINE_DIR").is_none() || std::env::var_os("PLINTH_LIVE_MODEL_DIR").is_none() {
        panic!("set PLINTH_LIVE_ENGINE_DIR and PLINTH_LIVE_MODEL_DIR");
    }
    let d = tempfile::tempdir().unwrap();
    let app = Arc::new(App::for_test(d.path()));
    let lib = d.path().join("library");
    std::fs::create_dir_all(&lib).unwrap();
    app.settings.lock().unwrap().active_library = Some(lib);
    let handle = real_handle(&app).await;
    let events = Arc::new(Mutex::new(Vec::<Value>::new()));
    let sink = events.clone();
    handle.listen("live://event", move |event| {
        if let Ok(v) = serde_json::from_str::<Value>(event.payload()) {
            sink.lock().unwrap().push(v);
        }
    });
    let status = super::status(&app).await;
    eprintln!("live status: model installed={} engine installed={} defaults={}", status["model"]["installed"], status["engine"]["component"]["installed"], status["defaults"]);
    let started = tokio::time::timeout(std::time::Duration::from_secs(600), super::start(&app, &handle, "audio", &json!({}))).await.expect("start timed out");
    if let Err(e) = started { panic!("live start failed: {e}"); }
    let seen = wait_events_until(&events, std::time::Duration::from_secs(30), |evs| evs.iter().any(|e| e["type"] == "session.created")).await;
    assert!(seen.iter().any(|e| e["type"] == "session.created"), "no session.created: {:?}", seen.iter().map(|e| e["type"].clone()).collect::<Vec<_>>());
    let phrase = std::path::Path::new("F:/Workspace/plinth-live/assets/audio/p1_hardware.wav");
    let units = speech_units(phrase);
    for u in &units {
        super::append_audio(&app, &pcm_unit(u), None).await.expect("append speech");
        tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
    }
    let silence = pcm_unit(&vec![0.0f32; 16000]);
    for _ in 0..18 {
        super::append_audio(&app, &silence, None).await.expect("append silence");
        tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
    }
    // Give the model a couple of extra silence units while its answer / tool result settle.
    for _ in 0..4 {
        let _ = super::append_audio(&app, &silence, None).await;
        tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
    }
    let evs = events.lock().unwrap().clone();
    print_unit_metrics(&evs, "hybrid-fit-hardware-and-answer");
    eprintln!("event types: {:?}", evs.iter().map(|e| e["type"].clone()).collect::<Vec<_>>());
    let tool_call = evs.iter().find(|e| e["type"] == "response.tool_call.done" && e["call"]["name"] == "get_hardware");
    assert!(tool_call.is_some(), "model did not call get_hardware: {evs:?}");
    let tool_result = evs.iter().find(|e| e["type"] == "live.tool.result" && e["name"] == "get_hardware" && e["ok"] == true);
    assert!(tool_result.is_some(), "get_hardware did not return a result");
    let audio_chunks: Vec<&Value> = evs.iter().filter(|e| e["type"] == "response.spoken.delta" && e["audio"].as_str().is_some_and(|a| !a.is_empty())).collect();
    assert!(!audio_chunks.is_empty(), "no spoken audio returned after tool result: {evs:?}");
    // Missing padding is acceptable: decode each chunk after padding it to a multiple of 4.
    let first = audio_chunks[0]["audio"].as_str().unwrap().to_string();
    let padded = format!("{}{}", first.trim_end_matches('='), "=".repeat((4 - first.trim_end_matches('=').len() % 4) % 4));
    let bytes = base64::engine::general_purpose::STANDARD.decode(padded.as_bytes()).expect("audio chunk base64 decodes after padding");
    assert!(bytes.len() % 4 == 0 && !bytes.is_empty());
    let text: String = evs.iter().filter_map(|e| {
        if e["type"] == "response.spoken.end" { e["full_text"].as_str().map(str::to_string) }
        else if e["type"] == "response.spoken.delta" { e["steps"].as_array().and_then(|a| a.iter().filter_map(|s| s["text"].as_str()).collect::<String>().into()) }
        else { None }
    }).collect::<Vec<_>>().join(" ");
    eprintln!("spoken text: {text}");
    assert!(!text.trim().is_empty(), "no spoken answer text");
    super::stop(&app, &handle).await;
    assert!(!super::status(&app).await["engine"]["running"].as_bool().unwrap_or(true));
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires the real llama-omni-server and MiniCPM-o 5.5 model on this workstation"]
async fn live_e2e_real_engine_voice_asks_start_model_confirmation_then_starts() {
    use tauri::Listener;
    if std::env::var_os("PLINTH_LIVE_ENGINE_DIR").is_none() || std::env::var_os("PLINTH_LIVE_MODEL_DIR").is_none() {
        panic!("set PLINTH_LIVE_ENGINE_DIR and PLINTH_LIVE_MODEL_DIR");
    }
    let phrase = std::path::Path::new("F:/Workspace/plinth-live/tmp/live_start_model.wav");
    assert!(phrase.is_file(), "missing e2e voice fixture {}", phrase.display());
    // Keep the temporary library beside the workstation model so the 19.7 GiB file can be hard-linked in.
    let d = tempfile::Builder::new().tempdir_in("F:/Workspace/plinth-live/tmp").unwrap();
    let app = Arc::new(App::for_test(d.path()));
    app.ui.lock().unwrap()["notifications"] = json!(false);
    let lib = d.path().join("library");
    let model_dir = std::path::PathBuf::from(std::env::var("PLINTH_LIVE_MODEL_DIR").unwrap());
    // The Hybrid FIT model folder only contains FIT-Q4-Min.gguf; the start_engine fixture uses the
    // official Q4_K_M file from the sibling models folder when needed.
    let mut real_model = model_dir.join("MiniCPM-o-5_5-Q4_K_M.gguf");
    if !real_model.is_file() {
        if let Some(parent) = model_dir.parent() {
            let sibling = parent.join("models").join("MiniCPM-o-5_5-Q4_K_M.gguf");
            if sibling.is_file() {
                real_model = sibling;
            }
        }
    }
    assert!(real_model.is_file(), "missing real model fixture: {}", real_model.display());
    let dir = lib.join("models/local/本地模型/imported");
    std::fs::create_dir_all(&dir).unwrap();
    let link = dir.join("TestModel-Q4_K_M.gguf");
    if std::fs::hard_link(&real_model, &link).is_err() {
        std::fs::copy(&real_model, &link).expect("fixture model copy");
    }
    app.settings.lock().unwrap().active_library = Some(lib);
    {
        let probe = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = probe.local_addr().unwrap().port();
        drop(probe);
        app.settings.lock().unwrap().gateway_port = port;
    }
    let handle = real_handle(&app).await;
    // The normal app startup creates the gateway/engine host slot before any model start.
    assert!(super::super::state::start_gateway(&app, &handle).await, "startup gateway opened");
    // Bring in a real llama.cpp build read-only from this PC when PLINTH_LIVE_E2E_LLAMA_DIR is set.
    if let Ok(root) = std::env::var("PLINTH_LIVE_E2E_LLAMA_DIR") {
        app.ui.lock().unwrap()["engine_scan"] = json!([root]);
        let got = super::super::engine::use_found(&app, handle.clone(), "llama_cpp".into(), root, None, None, true).await;
        eprintln!("use_found llama_cpp: {:?}", got.as_ref().map(|_| "ok").map_err(|e| e.chars().take(200).collect::<String>()));
        assert!(got.is_ok(), "importing the llama.cpp build failed: {:?}", got);
    }
    let events = Arc::new(Mutex::new(Vec::<Value>::new()));
    let sink = events.clone();
    handle.listen("live://event", move |event| {
        if let Ok(v) = serde_json::from_str::<Value>(event.payload()) {
            sink.lock().unwrap().push(v);
        }
    });
    let started = tokio::time::timeout(std::time::Duration::from_secs(600), super::start(&app, &handle, "audio", &json!({}))).await.expect("start timed out");
    if let Err(e) = started { panic!("live start failed: {e}"); }
    let seen = wait_events_until(&events, std::time::Duration::from_secs(30), |evs| evs.iter().any(|e| e["type"] == "session.created")).await;
    assert!(seen.iter().any(|e| e["type"] == "session.created"), "no session.created: {:?}", seen.iter().map(|e| e.clone()).collect::<Vec<_>>());
    // Simulate the low-VRAM card situation right after Pilot loaded: one visible card with 5 GiB free.
    // The real hardware profile reports two cards while CUDA_VISIBLE_DEVICES=0 shows the build one, which
    // makes the estimator honestly report "unconfirmed" rather than a definite conflict.
    {
        let mut g = gpu("NVIDIA GeForce RTX 4080 SUPER", 5_000, "GPU-cc020599-45f5-c57b-99e8-eedb57909d24");
        g.vram_total_mib = Some(32_760);
        let hw = hw(vec![g]);
        *app.hw.lock().unwrap() = Some(Arc::new(hw));
    }
    let units = speech_units(phrase);
    for u in &units {
        super::append_audio(&app, &pcm_unit(u), None).await.expect("append speech");
        tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
    }
    let silence = pcm_unit(&vec![0.0f32; 16000]);
    let mut evs = Vec::new();
    for round in 0..3 {
        for _ in 0..10 {
            let _ = super::append_audio(&app, &silence, None).await;
            tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
        }
        evs = wait_events_until(&events, std::time::Duration::from_secs(4), |evs| evs.iter().any(|e| e["type"] == "live.confirm.request" && e["card"]["kind"] == "deploy")).await;
        if evs.iter().any(|e| e["type"] == "live.confirm.request" && e["card"]["kind"] == "deploy") {
            break;
        }
    }
    let card = evs.iter().find(|e| e["type"] == "live.confirm.request" && e["card"]["kind"] == "deploy")
        .unwrap_or_else(|| {
            let tools: Vec<Value> = evs.iter().filter(|e| e["type"] == "response.tool_call.done").map(|e| json!({"name": e["call"]["name"], "args": e["call"]["arguments"], "error": e["error"]})).collect();
            let texts: Vec<String> = evs.iter().filter_map(|e| if e["type"] == "response.spoken.end" { e["full_text"].as_str().map(str::to_string) } else { None }).collect();
            panic!("no deploy confirmation card; tools={tools:?} texts={texts:?}")
        })["card"].clone();
    eprintln!("deploy card: {card}");
    assert_eq!(card["pilot_stops"], true);
    assert!(card["params"].get("context_length").is_some() && card["params"].get("preset").is_some());
    let id = card["id"].as_str().unwrap().to_string();
    let result = tools::confirm(&app, &handle, &id, true, false).await.expect("click Deploy");
    assert_eq!(result["status"], "starting");
    let after = wait_events_until(&events, std::time::Duration::from_secs(180), |evs| evs.iter().any(|e| e["type"] == "live.tool.status" && e["tool"] == "deploy_model" && matches!(e["status"].as_str(), Some("done" | "failed")))).await;
    assert!(after.iter().any(|e| e["type"] == "live.tool.status" && e["tool"] == "deploy_model" && e["status"] == "done"), "deploy did not complete: {:?}", after.iter().rev().take(8).collect::<Vec<_>>());
    let running = after.iter().find(|e| e["type"] == "live.deploy.status" && e["state"] == "running").expect("deploy running status");
    assert!(running["port"].as_u64().is_some_and(|p| p > 0), "{running}");
    assert!(running["load_seconds"].as_f64().is_some_and(|s| s >= 0.0), "{running}");
    assert!(after.iter().any(|e| e["type"] == "live.deploy.status" && e["state"] == "stopping_pilot"));
    assert!(after.iter().any(|e| e["type"] == "live.deploy.status" && e["state"] == "starting"));
    let conv = conversation::get(&app, started.as_ref().unwrap()["session"]["conversation_id"].as_str().unwrap()).unwrap();
    let deploy_entry = conv["entries"].as_array().unwrap().iter().rev().find(|e| e["kind"] == "deploy").expect("deploy entry recorded");
    assert_eq!(deploy_entry["status"], "running");
    let _ = super::super::engine::stop_instance(&app, &handle).await;
    super::stop(&app, &handle).await;

}

#[tokio::test]
async fn backend_tools_return_results_barge_in_keeps_cards_and_a_spoken_answer_settles_them() {
    use tauri::Listener;
    let d = tempfile::tempdir().unwrap();
    let app = Arc::new(App::for_test(d.path()));
    app.ui.lock().unwrap()["notifications"] = json!(false);
    let lib = d.path().join("library");
    let fixture = plinth_hub::gguf::builder::GgufBuilder::new()
        .kv("general.architecture", plinth_hub::gguf::builder::V::Str("llama".into()))
        .kv("general.name", plinth_hub::gguf::builder::V::Str("TestModel".into()))
        .kv("llama.block_count", plinth_hub::gguf::builder::V::U32(2))
        .kv("llama.embedding_length", plinth_hub::gguf::builder::V::U32(64))
        .kv("llama.context_length", plinth_hub::gguf::builder::V::U32(4096))
        .kv("llama.attention.head_count", plinth_hub::gguf::builder::V::U32(2))
        .kv("llama.attention.head_count_kv", plinth_hub::gguf::builder::V::U32(1))
        .kv("llama.feed_forward_length", plinth_hub::gguf::builder::V::U32(128))
        .tensor("blk.0.attn_q.weight", &[4, 4], 0)
        .build(64);
    let dir = lib.join("models/local/本地模型/imported");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("TestModel-Q4_K_M.gguf"), &fixture).unwrap();
    app.settings.lock().unwrap().active_library = Some(lib);
    {
        let mut g = gpu("NVIDIA GeForce RTX 4080 SUPER", 100_000, "GPU-test");
        g.vram_total_mib = Some(100_000);
        *app.hw.lock().unwrap() = Some(Arc::new(hw(vec![g])));
    }
    let handle = real_handle(&app).await;
    let events = Arc::new(Mutex::new(Vec::<Value>::new()));
    let sink = events.clone();
    handle.listen("live://event", move |event| {
        if let Ok(v) = serde_json::from_str::<Value>(event.payload()) {
            sink.lock().unwrap().push(v);
        }
    });
    let (tx, mut rx) = mpsc::unbounded_channel();
    *app.live.session.lock().await = Some(LiveSession {
        generation: 1,
        input_mode: "audio".into(),
        conversation_id: "conv-test".into(),
        tx,
        tasks: vec![],
        input_seq: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        closed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        model: std::path::PathBuf::from("m.gguf"),
        port: 1,
    });

    // A read-only tool runs immediately and sends its result back through the WebSocket.
    tools::handle_tool_call(app.clone(), handle.clone(), 1, "call-list".into(), "list_local_models".into(), Some(json!({}))).await;
    let sent: Value = serde_json::from_str(&rx.recv().await.unwrap()).unwrap();
    assert_eq!(sent["type"], "input.tool_result");
    assert_eq!(sent["tool_call_id"], "call-list");
    assert!(sent["content"].as_str().unwrap().contains("本地模型"), "{}", sent["content"]);
    assert!(events.lock().unwrap().iter().any(|e| e["type"] == "live.tool.result" && e["tool_call_id"] == "call-list" && e["ok"] == true));

    // Invalid untrusted arguments never reach a Plinth operation.
    tools::handle_tool_call(app.clone(), handle.clone(), 1, "call-bad".into(), "search_models".into(), Some(json!({"query": "x".repeat(300)}))).await;
    let sent: Value = serde_json::from_str(&rx.recv().await.unwrap()).unwrap();
    assert_eq!(sent["type"], "input.tool_result");
    assert!(sent["content"].as_str().unwrap().contains("invalid_arguments"), "{}", sent["content"]);

    // A write tool only presents a confirmation card; no tool result is sent until a click.
    // A model currently running in Plinth will be stopped first and the card says so.
    {
        let mut inst = app.instance.lock().unwrap();
        inst.state = "running";
        inst.name = "OldModel".into();
        inst.file = "OldModel-Q4_K_M.gguf".into();
        inst.engine = "llama_cpp".into();
        inst.port = 19001;
    }
    tools::handle_tool_call(app.clone(), handle.clone(), 1, "call-start".into(), "deploy_model".into(), Some(json!({"model": "本地模型", "preset": "balanced", "context_length": 8192}))).await;
    let card = events.lock().unwrap().iter().find(|e| e["type"] == "live.confirm.request").cloned().expect("deploy card");
    assert_eq!(card["card"]["kind"], "deploy");
    assert_eq!(card["card"]["model"]["engine"], "llama_cpp");
    assert_eq!(card["card"]["model"]["file"], "TestModel-Q4_K_M.gguf");
    assert_eq!(card["card"]["params"]["context_length"], 8192);
    assert_eq!(card["card"]["params"]["preset"], "balanced");
    assert_eq!(card["card"]["pilot_stops"], true);
    assert!(card["card"]["fit"].get("fits").is_some() && card["card"]["fit"].get("need_vram_bytes").is_some() && card["card"]["fit"].get("free_vram_bytes").is_some());
    assert_eq!(card["card"]["requires_click"], true);
    assert_eq!(card["card"]["tool_call_ids"], json!(["call-start"]));
    let initial: Value = serde_json::from_str(&rx.recv().await.unwrap()).unwrap();
    assert_eq!(initial["type"], "input.tool_result");
    assert_eq!(initial["tool_call_id"], "call-start");
    let init_content: Value = serde_json::from_str(initial["content"].as_str().unwrap()).unwrap();
    assert_eq!(init_content["status"], "awaiting_confirmation");
    assert_eq!(init_content["requires_click"], true);
    assert_eq!(init_content["pilot_stops"], true);
    assert!(init_content["message"].as_str().unwrap().contains("Deploy"));
    assert!(rx.try_recv().is_err(), "no further tool result before a screen click");
    let id = card["card"]["id"].as_str().unwrap().to_string();
    // A card that did not offer taking Pilot offline rejects that option instead of stopping anything.
    let forged = tools::confirm(&app, &handle, &id, true, true).await.unwrap_err();
    assert!(forged.contains("live_confirmation_invalid"), "{forged}");
    assert_eq!(app.live.confirms.lock().unwrap().pending.len(), 1);

    // Barge-in keeps the card: the user may be answering the very question it belongs to.
    super::barge_in(&app, &handle).await;
    assert_eq!(app.live.confirms.lock().unwrap().pending.len(), 1, "a card ends when it is answered, replaced, at call end or at its timeout");
    assert!(rx.try_recv().is_err(), "barge-in answers nothing");
    assert!(events.lock().unwrap().iter().any(|e| e["type"] == "live.barge_in"));
    // A spoken answer only applies to the approval card the page reports shown, and only with speech after it.
    let (ok, early) = super::vconfirm::answer(&app, &handle, Some(&json!({ "allow": true }))).await;
    assert!(ok && early["status"] == "waiting_for_user", "{early}");
    assert_eq!(app.live.confirms.lock().unwrap().pending.len(), 1);
    app.live.voice.page_shown(Some(&id));
    let (ok, early) = super::vconfirm::answer(&app, &handle, Some(&json!({ "allow": true }))).await;
    assert!(ok && early["status"] == "waiting_for_user", "speech before the card was reported shown does not count: {early}");
    app.live.voice.note_level(0.0); // quiet after the card appeared
    app.live.voice.note_level(0.2); // the user speaks
    let (ok, spoken) = super::vconfirm::answer(&app, &handle, Some(&json!({ "allow": false }))).await;
    assert!(ok && spoken["status"] == "declined" && spoken["answered_by"] == "voice", "{spoken}");
    let sent: Value = serde_json::from_str(&rx.recv().await.unwrap()).unwrap();
    assert_eq!(sent["type"], "input.standalone_event", "{sent}");
    assert!(sent["content"].as_str().unwrap().contains("user_declined"), "{sent}");
    assert!(app.live.confirms.lock().unwrap().pending.is_empty());
    let err = tools::confirm(&app, &handle, &id, true, false).await.unwrap_err();
    assert!(err.contains("live_confirmation_expired"), "{err}");
}

#[derive(Clone, Default)]
struct RenewState {
    inits: Arc<Mutex<Vec<Value>>>,
}

async fn renew_backend(ws: WebSocketUpgrade, State(st): State<RenewState>) -> impl IntoResponse {
    ws.on_upgrade(move |socket| renew_ws(socket, st))
}

async fn renew_ws(mut socket: WebSocket, st: RenewState) {
    let first = match socket.next().await {
        Some(Ok(AxMessage::Text(t))) => serde_json::from_str::<Value>(t.as_str()).unwrap_or(Value::Null),
        _ => return,
    };
    let idx = {
        let mut q = st.inits.lock().unwrap();
        q.push(first);
        q.len()
    };
    let _ = socket.send(AxMessage::Text(json!({"type":"session.created","session_id":format!("s{idx}")}).to_string().into())).await;
    while let Some(Ok(msg)) = socket.next().await {
        if let AxMessage::Text(t) = msg {
            if let Ok(v) = serde_json::from_str::<Value>(t.as_str()) {
                if v["type"] == "session.close" {
                    let _ = socket.close().await;
                    break;
                }
            }
        }
    }
}

#[tokio::test]
async fn context_full_auto_renews_with_recap_and_expires_old_cards() {
    use tauri::Listener;
    let (port, st, server) = {
        let st = RenewState::default();
        let app = Router::new().route("/backend", get(renew_backend)).with_state(st.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move { let _ = axum::serve(listener, app).await; });
        (port, st, server)
    };
    let d = tempfile::tempdir().unwrap();
    let app = Arc::new(App::for_test(d.path()));
    app.ui.lock().unwrap()["notifications"] = json!(false);
    app.live.gen.store(1, Ordering::SeqCst);
    super::note_recent_turn(&app, "之前帮用户看了显卡：RTX 4080 SUPER，32 GiB 显存");
    super::note_recent_tool(&app, "get_hardware({})");
    app.live.downloads.lock().unwrap().insert("k".into(), tools::DownloadRec {
        task_id: "live-7".into(), key: "k".into(), status: "running".into(),
        repo: "openbmb/MiniCPM-o-5_5-gguf".into(), file: "MiniCPM-o-5_5-Q4_K_M.gguf".into(),
        model_dir: None, started_ms: 1, bytes_done: 0, bytes_total: 0, error: None, updated_ms: 1,
    });
    let handle = real_handle(&app).await;
    let events = Arc::new(Mutex::new(Vec::<Value>::new()));
    let sink = events.clone();
    handle.listen("live://event", move |event| {
        if let Ok(v) = serde_json::from_str::<Value>(event.payload()) {
            sink.lock().unwrap().push(v);
        }
    });
    let (tx, mut rx) = mpsc::unbounded_channel();
    *app.live.session.lock().await = Some(LiveSession {
        generation: 1,
        input_mode: "omni".into(),
        conversation_id: "conv-test".into(),
        tx,
        tasks: vec![],
        input_seq: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        closed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        model: std::path::PathBuf::from("model.gguf"),
        port,
    });
    {
        let mut c = app.live.confirms.lock().unwrap();
        c.generation = 1;
        c.next_id = 1;
        c.pending.insert("old-card".into(), tools::PendingConfirm {
            id: "old-card".into(), generation: 1, kind: "download_model".into(),
            tool_call_ids: vec!["call-old".into()], signature: "sig".into(),
            card: json!({"id":"old-card","kind":"download_model","model":{"name":"demo"}}),
            payload: json!({}),
            session: None,
            search: None,
        });
    }
    let temp = d.path().join("etmp");
    std::fs::create_dir_all(&temp).unwrap();
    let child = {
        let mut c = {
            #[cfg(windows)]
            { let mut c = std::process::Command::new("cmd"); c.args(["/C", "ping", "-n", "30", "127.0.0.1"]); c }
            #[cfg(not(windows))]
            { let mut c = std::process::Command::new("sleep"); c.arg("30"); c }
        };
        c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        c.spawn().unwrap()
    };
    *app.live.engine.lock().await = Some(LiveEngine {
        child: Some(child), job: None, poly_job: None, pid: 0, port, exe: "fake".into(), model: "model.gguf".into(),
        poly: None, kind: "llama_cpp", poly_pid: None, poly_port: None, poly_log: None, server_log: None,
        temp_dir: temp, params: json!({"max_spoken_tokens": 24}), generation: 1, voice_root: None, voice_id: None,
    });

    let summary = super::build_context_summary(&app);
    super::note_recent_user(&app, "帮我把 Plinth 的 GitHub 仓库 commit 一下");
    let summary = super::build_context_summary(&app);
    assert!(summary.contains("最近用户说"), "{summary}");
    assert!(summary.contains("Plinth"), "{summary}");
    assert!(summary.contains("最近回答要点"), "{summary}");
    assert!(summary.contains("RTX 4080 SUPER"), "{summary}");
    assert!(summary.contains("get_hardware"), "{summary}");
    assert!(summary.contains("MiniCPM-o-5_5-Q4_K_M.gguf"), "{summary}");
    assert!(summary.contains("Pilot 引擎保持运行"), "{summary}");
    assert!(summary.chars().count() <= 1100);
    let init = session_init_message_with_context("audio", 24, Some(&summary));
    assert_eq!(init["payload"]["system"]["segments"].as_array().unwrap().len(), 3);
    assert!(init["payload"]["system"]["segments"][2]["text"].as_str().unwrap().contains("RTX 4080 SUPER"));
    assert_eq!(init["payload"]["system"]["tools"].as_array().unwrap().len(), 9);
    assert_eq!(session_init_message("audio", 24)["payload"]["system"]["segments"].as_array().unwrap().len(), 2);

    // A half-spoken reply is flushed and recorded before the replacement session takes over,
    // and the new session starts with an empty `spoken` buffer instead of gluing onto the old half.
    conversation::ensure_doc(&app, "conv-test").unwrap();
    conversation::append_entry(&app, "conv-test", "assistant", "之前帮用户看了显卡：RTX 4080 SUPER，32 GiB 显存；正在下载 MiniCPM-o-5_5-Q4_K_M.gguf", None, None);
    assert_eq!(super::collect_reply(&app, 1, &json!({"type":"response.spoken.delta","steps":[{"kind":"text","text":"半句回答"}]})), None);
    // The call's prompt snapshot (not a selection changed mid-call) is used for the context-full renewal, while the
    // next call reads the new selection.
    {
        use crate::real::chats::prompts::{self, PromptMode};
        let (_, _) = prompts::save_for(&app, None, "Snapshot".into(), "Snapshot persona for this call.".into()).await.unwrap();
        let (next_id, _) = prompts::save_for(&app, None, "Next".into(), "Next call persona.".into()).await.unwrap();
        prompts::select_for(&app, PromptMode::Live, &next_id).await.unwrap();
        *app.live.call_prompt.lock().unwrap() = "Snapshot persona for this call.".into();
        assert_eq!(prompts::active_prompt(&app, PromptMode::Live).await, "Next call persona.");
    }
    // The raw backend handler intercepts context_full: no session_closed/socket_closed error events reach the page.
    tools::handle_server_event(app.clone(), handle.clone(), 1, json!({"type":"session.closed","reason":"context_full"})).await;
    let evs = wait_events_until(&events, std::time::Duration::from_secs(10), |evs| evs.iter().any(|e| e["type"] == "live.context_renewed")).await;
    assert!(evs.iter().any(|e| e["type"] == "live.context_renewing"), "{:?}", evs.iter().map(|e| e["type"].clone()).collect::<Vec<_>>());
    assert!(evs.iter().any(|e| e["type"] == "live.context_renewed" && e["summary"].as_str().unwrap().contains("RTX 4080 SUPER")));
    let saved = conversation::get(&app, "conv-test").unwrap();
    assert!(saved["entries"].as_array().unwrap().iter().any(|e| e["kind"] == "assistant" && e["text"] == "半句回答"), "{saved}");
    assert_eq!(super::collect_reply(&app, 1, &json!({"type":"response.spoken.end","reason":"turn_eos","full_text":"新的回答"})).as_deref(), Some("新的回答"));
    assert!(evs.iter().any(|e| e["type"] == "session.created"), "new session.created reaches the page");
    assert!(evs.iter().any(|e| e["type"] == "live.confirm.resolved" && e["id"] == "old-card" && e["status"] == "expired"));
    assert!(!evs.iter().any(|e| e["type"] == "live.session_closed"), "context_full is handled, not shown as an error");
    assert!(app.live.confirms.lock().unwrap().pending.is_empty());
    while rx.try_recv().is_ok() {}
    assert!(matches!(rx.try_recv(), Err(tokio::sync::mpsc::error::TryRecvError::Disconnected)), "old session sender is gone");
    {
        let s = app.live.session.lock().await;
        assert!(s.as_ref().is_some_and(|s| s.generation == 1 && s.input_mode == "omni" && s.port == port), "fresh session on the same engine");
    }
    {
        let mut e = app.live.engine.lock().await;
        assert!(e.as_mut().is_some_and(|e| e.alive()), "engine stays alive across the handoff");
    }
    let inits = st.inits.lock().unwrap().clone();
    assert_eq!(inits.len(), 1);
    assert_eq!(inits[0]["type"], "session.init");
    let seg = &inits[0]["payload"]["system"]["segments"];
    assert_eq!(seg.as_array().unwrap().len(), 4);
    let prompt_text = seg[1]["text"].as_str().unwrap();
    assert!(prompt_text.contains("Snapshot persona for this call."), "the renewal keeps the call's prompt snapshot: {prompt_text}");
    assert!(!prompt_text.contains("Next call persona."), "a selection changed mid-call applies to the next call only: {prompt_text}");
    assert!(prompt_text.contains("answer_confirm"), "the fixed rules stay appended to the custom persona");
    assert!(seg[2]["text"].as_str().unwrap().contains("之前帮用户看了显卡"), "recap was sent in the new session.init");
    assert!(seg[2]["text"].as_str().unwrap().contains("MiniCPM-o-5_5-Q4_K_M.gguf"));
    // The new session's outbound channel works.
    let tx = app.live.session.lock().await.as_ref().unwrap().tx.clone();
    tx.send(json!({"type":"input.append","input":{"input_id":"new1","audio_base64":"AAAAAA=="}}).to_string()).unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    // Shutdown through the normal stop path so the dummy child is killed and temp removed.
    server.abort();
    super::stop(&app, &handle).await;
}

#[tokio::test]
async fn hiding_to_tray_stops_live_engine_and_session() {
    use tauri::Listener;
    let d = tempfile::tempdir().unwrap();
    let app = Arc::new(App::for_test(d.path()));
    app.ui.lock().unwrap()["notifications"] = json!(false);
    app.live.gen.store(3, Ordering::SeqCst);
    let handle = real_handle(&app).await;
    let events = Arc::new(Mutex::new(Vec::<Value>::new()));
    let sink = events.clone();
    handle.listen("live://event", move |event| {
        if let Ok(v) = serde_json::from_str::<Value>(event.payload()) {
            sink.lock().unwrap().push(v);
        }
    });
    let (tx, mut rx) = mpsc::unbounded_channel();
    *app.live.session.lock().await = Some(LiveSession {
        generation: 3,
        input_mode: "audio".into(),
        conversation_id: "conv-test".into(),
        tx,
        tasks: vec![],
        input_seq: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        closed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        model: std::path::PathBuf::from("m.gguf"),
        port: 1,
    });
    let temp = d.path().join("hide-tmp");
    std::fs::create_dir_all(&temp).unwrap();
    let child = {
        let mut c = {
            #[cfg(windows)]
            { let mut c = std::process::Command::new("cmd"); c.args(["/C", "ping", "-n", "30", "127.0.0.1"]); c }
            #[cfg(not(windows))]
            { let mut c = std::process::Command::new("sleep"); c.arg("30"); c }
        };
        c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        c.spawn().unwrap()
    };
    *app.live.engine.lock().await = Some(LiveEngine {
        child: Some(child), job: None, poly_job: None, pid: 0, port: 1, exe: "fake".into(), model: "m.gguf".into(),
        poly: None, kind: "llama_cpp", poly_pid: None, poly_port: None, poly_log: None, server_log: None,
        temp_dir: temp, params: json!({}), generation: 3, voice_root: None, voice_id: None,
    });
    app.live.voice.page_shown(Some("card-window-hide"));
    super::stop_for_window_hide(&app, &handle);
    assert!(app.live.voice.shown_open(|_| true).is_none(), "a hidden main window has no shown approval card");
    let evs = wait_events_until(&events, std::time::Duration::from_secs(5), |evs| evs.iter().any(|e| e["type"] == "live.stopped")).await;
    assert!(evs.iter().any(|e| e["type"] == "live.stopped"), "page is told to close capture: {:?}", evs.iter().map(|e| e["type"].clone()).collect::<Vec<_>>());
    assert!(app.live.session.lock().await.is_none(), "session is closed");
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while app.live.engine.lock().await.is_some() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    }
    assert!(app.live.engine.lock().await.is_none(), "owned engine is killed and its temp folder removed");
    while rx.try_recv().is_ok() {}
    assert!(matches!(rx.try_recv(), Err(tokio::sync::mpsc::error::TryRecvError::Disconnected)));
    assert!(!d.path().join("hide-tmp").exists());
}

#[tokio::test]
async fn live_model_download_task_finishes_on_failure_and_success() {
    use tauri::Listener;
    let d = tempfile::tempdir().unwrap();
    let app = Arc::new(App::for_test(d.path()));
    app.ui.lock().unwrap()["notifications"] = json!(false);
    let lib = d.path().join("library");
    std::fs::create_dir_all(&lib).unwrap();
    app.settings.lock().unwrap().active_library = Some(lib.clone());
    let handle = real_handle(&app).await;
    let events = Arc::new(Mutex::new(Vec::<Value>::new()));
    let sink = events.clone();
    handle.listen("live://event", move |event| {
        if let Ok(v) = serde_json::from_str::<Value>(event.payload()) {
            sink.lock().unwrap().push(v);
        }
    });
    let pending = |id: &str, key: &str, rev: &str| tools::PendingConfirm {
        id: id.into(), generation: 0, kind: "download_model".into(),
        tool_call_ids: vec![format!("call-{id}")], signature: format!("sig-{id}"),
        card: json!({"id": id, "kind": "download_model", "model": {"name": "MiniCPM-o 5.5"}}),
        payload: json!({
            "key_hint": key,
            "model_name": "MiniCPM-o 5.5",
            "plan": {
                "kind": "live_model", "repo": MODEL_REPO, "file": MODEL_FILE,
                "display_name": "MiniCPM-o 5.5", "total_bytes": 0,
                "live_plan": {"repo": MODEL_REPO, "revision": rev, "source": "huggingface", "files": []}
            }
        }),
        session: None,
        search: None,
    };
    // Failure path: no downloaded files exist, so the plan fails after it has started, and the task still finishes.
    app.live.confirms.lock().unwrap().pending.insert("c-fail".into(), pending("c-fail", "live-fail", "testrev-fail"));
    let res = tools::confirm(&app, &handle, "c-fail", true, false).await.unwrap();
    assert_eq!(res["status"], "started");
    let fail_task = res["task_id"].as_str().unwrap().to_string();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while !app.tasks.lock().unwrap().get(&fail_task).is_some_and(|c| c.done.load(Ordering::SeqCst)) {
        assert!(tokio::time::Instant::now() < deadline, "failed live download task never marked done");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(app.running_tasks().is_empty(), "library move/cache cleanup are no longer blocked by live-N");
    assert!(app.begin_move().is_ok());
    let dl = tools::native_downloads_json(&app);
    assert!(dl["downloads"].as_array().unwrap().iter().any(|x| x["task_id"] == fail_task.as_str() && x["status"] == "failed"), "{dl}");

    // Success path: a complete model layout already present; zero files to fetch, task finishes done.
    let rev_dir = live_model_dir_for_test(&lib, "testrev-ok");
    std::fs::create_dir_all(&rev_dir).unwrap();
    std::fs::write(rev_dir.join(MODEL_FILE), b"fake").unwrap();
    for rel in MODEL_COMPONENTS {
        let p = rev_dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"fake").unwrap();
    }
    app.live.confirms.lock().unwrap().pending.insert("c-ok".into(), pending("c-ok", "live-ok", "testrev-ok"));
    let res = tools::confirm(&app, &handle, "c-ok", true, false).await.unwrap();
    let ok_task = res["task_id"].as_str().unwrap().to_string();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while !app.tasks.lock().unwrap().get(&ok_task).is_some_and(|c| c.done.load(Ordering::SeqCst)) {
        assert!(tokio::time::Instant::now() < deadline, "successful live download task never marked done");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(app.running_tasks().is_empty());
    let dl = tools::native_downloads_json(&app);
    assert!(dl["downloads"].as_array().unwrap().iter().any(|x| x["task_id"] == ok_task.as_str() && x["status"] == "done"), "{dl}");
    let evs = events.lock().unwrap().clone();
    assert!(evs.iter().any(|e| e["type"] == "live.tool.status" && e["task_id"] == fail_task.as_str() && e["status"] == "failed"));
    assert!(evs.iter().any(|e| e["type"] == "live.tool.status" && e["task_id"] == ok_task.as_str() && e["status"] == "done"));
}

fn live_model_dir_for_test(root: &std::path::Path, revision: &str) -> std::path::PathBuf {
    root.join("models").join("openbmb").join("MiniCPM-o-5_5-gguf").join(revision)
}

#[tokio::test]
async fn stale_start_never_stores_a_session_or_emits_live_started() {
    use tauri::Listener;
    let d = tempfile::tempdir().unwrap();
    let app = Arc::new(App::for_test(d.path()));
    app.ui.lock().unwrap()["notifications"] = json!(false);
    let handle = real_handle(&app).await;
    let events = Arc::new(Mutex::new(Vec::<Value>::new()));
    let sink = events.clone();
    handle.listen("live://event", move |event| {
        if let Ok(v) = serde_json::from_str::<Value>(event.payload()) {
            sink.lock().unwrap().push(v);
        }
    });
    let make = |gen: u64| {
        let (tx, rx) = mpsc::unbounded_channel();
        let session = LiveSession {
            generation: gen,
            input_mode: "audio".into(),
            conversation_id: "conv-test".into(),
            tx,
            tasks: vec![],
            input_seq: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            closed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            model: std::path::PathBuf::from("m.gguf"),
            port: 1,
        };
        (session, rx)
    };
    // A stop raced the start: live.gen moved past the start's generation.
    app.live.gen.store(4, Ordering::SeqCst);
    let (old_session, mut old_rx) = make(3);
    let stale = super::install_started_session(&app, &handle, 3, old_session, json!({"type":"live.started","generation":3})).await;
    assert!(stale.is_err());
    assert!(app.live.session.lock().await.is_none(), "stale start does not leave a session behind");
    assert!(!events.lock().unwrap().iter().any(|e| e["type"] == "live.started"), "stale start emits no live.started");
    while old_rx.try_recv().is_ok() {}
    assert!(matches!(old_rx.try_recv(), Err(tokio::sync::mpsc::error::TryRecvError::Disconnected)));
    // The current generation still commits and announces itself.
    let (session, mut rx) = make(4);
    let ok = super::install_started_session(&app, &handle, 4, session, json!({"type":"live.started","generation":4})).await;
    assert!(ok.is_ok());
    assert!(app.live.session.lock().await.as_ref().is_some_and(|s| s.generation == 4));
    assert!(events.lock().unwrap().iter().any(|e| e["type"] == "live.started" && e["generation"] == 4));
    assert!(rx.try_recv().is_err(), "current session stays open");
    let _ = rx;
    super::stop(&app, &handle).await;
}

#[tokio::test]
async fn kill_owned_stops_only_the_child_this_engine_started() {
    let d = tempfile::tempdir().unwrap();
    let temp = d.path().join("engine-tmp");
    std::fs::create_dir_all(&temp).unwrap();
    let spawn = || {
        let mut c = {
            #[cfg(windows)]
            { let mut c = std::process::Command::new("cmd"); c.args(["/C", "ping", "-n", "30", "127.0.0.1"]); c }
            #[cfg(not(windows))]
            { let mut c = std::process::Command::new("sleep"); c.arg("30"); c }
        };
        c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        c
    };
    let owned = spawn().spawn().unwrap();
    let other = spawn().spawn().unwrap();
    let mut engine = LiveEngine {
        child: Some(owned),
        job: None,
        poly_job: None,
        poly: None, kind: "llama_cpp", poly_pid: None, poly_port: None, poly_log: None, server_log: None,
        pid: 0,
        port: 1,
        exe: std::path::PathBuf::from("fake"),
        model: std::path::PathBuf::from("fake"),
        temp_dir: temp.clone(),
        params: json!({}),
        generation: 1,
        voice_root: None,
        voice_id: None,
    };
    let mut other: std::process::Child = other;
    assert!(engine.alive());
    engine.kill_owned().await;
    assert!(!engine.alive(), "the engine only forgets its own child after stopping it");
    assert!(!temp.exists(), "the engine's private temp folder is removed");
    assert!(matches!(other.try_wait(), Ok(None)), "a process this engine did not start is untouched");
    let _ = other.kill();
    let _ = other.wait();
}

#[path = "hybrid_tests.rs"]
mod hybrid_tests;

#[path = "features_tests.rs"]
mod features_tests;

#[test]
fn a_reply_is_saved_whole_not_just_its_last_unit() {
    let d = tempfile::tempdir().unwrap();
    let app = Arc::new(App::for_test(d.path()));
    let delta = |t: &str| json!({"type":"response.spoken.delta","steps":[{"kind":"text","text":t}]});
    let end = |reason: &str, full: &str| json!({"type":"response.spoken.end","reason":reason,"full_text":full});
    assert_eq!(super::collect_reply(&app, 1, &delta("你的显卡是 RTX 5080，")), None);
    assert_eq!(super::collect_reply(&app, 1, &end("slot_eos", "")), None);
    assert_eq!(super::collect_reply(&app, 1, &delta("显存 16 GB。")), None);
    assert_eq!(
        super::collect_reply(&app, 1, &end("turn_eos", "显存 16 GB。")).as_deref(),
        Some("你的显卡是 RTX 5080，显存 16 GB。")
    );
    assert_eq!(super::collect_reply(&app, 1, &end("turn_eos", "好的")).as_deref(), Some("好的"));
    // Pieces left over from an older session never leak into the next one.
    super::collect_reply(&app, 1, &delta("旧的"));
    assert_eq!(super::collect_reply(&app, 2, &end("turn_eos", "新的")).as_deref(), Some("新的"));
}
/// The context length is chosen and the real engines are started with it (not only given the number): PolyStrata and the omni server
/// with 262144, and with Auto. The command lines of the running processes are read back.
///   PLINTH_LIVE_ENGINE_DIR=...\trial-v2\engine PLINTH_LIVE_MODEL_DIR=...\models_fit PLINTH_CONTEXT=262144 (or auto) \
///   cargo test -p plinth-desktop --lib real::live::tests::real_engine_starts_with_the_chosen_context -- --ignored --nocapture
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires the real llama-omni-server, PolyStrata and the MiniCPM-o 5.5 model on this workstation"]
async fn real_engine_starts_with_the_chosen_context() {
    if std::env::var_os("PLINTH_LIVE_ENGINE_DIR").is_none() || std::env::var_os("PLINTH_LIVE_MODEL_DIR").is_none() {
        panic!("set PLINTH_LIVE_ENGINE_DIR and PLINTH_LIVE_MODEL_DIR");
    }
    let wanted = std::env::var("PLINTH_CONTEXT").unwrap_or_else(|_| "262144".into());
    let d = tempfile::tempdir().unwrap();
    let app = Arc::new(App::for_test(d.path()));
    let lib = d.path().join("library");
    std::fs::create_dir_all(&lib).unwrap();
    app.settings.lock().unwrap().active_library = Some(lib);
    let handle = real_handle(&app).await;
    let params = if wanted == "auto" { json!({}) } else { json!({ "context": wanted.parse::<u64>().unwrap() }) };
    let t0 = std::time::Instant::now();
    let started = tokio::time::timeout(std::time::Duration::from_secs(600), super::start(&app, &handle, "audio", &params)).await.expect("start timed out");
    let started = started.unwrap_or_else(|e| panic!("start failed: {e}"));
    eprintln!("REAL started in {:.1}s with context request {wanted}", t0.elapsed().as_secs_f32());
    let status = super::status(&app).await;
    let eng = &status["engine"];
    eprintln!("REAL engine params: context={} context_auto={} context_warning={} kind={}", eng["params"]["context"], eng["params"]["context_auto"], eng["params"]["context_warning"], eng["kind"]);
    eprintln!("REAL defaults: context={} headroom={}", status["defaults"]["context"], status["defaults"]["context_headroom_mib"]);
    let _ = started;
    for (label, pid) in [("omni server", eng["pid"].as_u64()), ("PolyStrata", eng["poly_pid"].as_u64())] {
        let Some(pid) = pid else { continue };
        let out = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", &format!("(Get-CimInstance Win32_Process -Filter 'ProcessId={pid}').CommandLine")])
            .output()
            .expect("powershell");
        eprintln!("REAL {label} pid {pid} command line: {}", String::from_utf8_lossy(&out.stdout).trim());
    }
    // a unit of silence goes through the running session: the engine answers with its context at that length
    let silence = pcm_unit(&vec![0.0f32; 16000]);
    for _ in 0..3 {
        super::append_audio(&app, &silence, None).await.expect("append silence");
        tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
    }
    eprintln!("REAL session alive after 3 units: {}", super::status(&app).await["session"]["active"]);
    super::stop(&app, &handle).await;
    assert!(!super::status(&app).await["engine"]["running"].as_bool().unwrap_or(true));
}
const VOICE_TEST_FILES: &[voices::VoiceFile] = &[
    voices::VoiceFile { name: "prompt_cache.gguf", bytes: 4, sha256: "770e607624d689265ca6c44884d0807d9b054d23c473c106c72be9de08b7376c" },
    voices::VoiceFile { name: "reference.wav", bytes: 4, sha256: "770e607624d689265ca6c44884d0807d9b054d23c473c106c72be9de08b7376c" },
];

#[test]
fn voice_catalogue_pins_sizes_hashes_and_keeps_the_builtin_default() {
    assert_eq!(voices::VOICE_REPO_REVISION.len(), 40, "the voice repository revision is a pinned commit");
    assert!(voices::VOICE_REPO_REVISION.bytes().all(|b| b.is_ascii_hexdigit()));
    let ids: Vec<&str> = voices::VOICE_PRESETS.iter().map(|v| v.id).collect();
    assert_eq!(ids, ["qingling", "xiyin", "lively_girl", "warm_female", "cool_female", "calm_male", "bright_male", "neutral"]);
    assert!(voices::find_voice("default").is_none(), "the built-in default is not a downloadable preset");
    assert!(voices::is_known_voice("default"));
    assert!(!voices::is_known_voice("reserved_id"));
    assert!(!voices::is_known_voice("unknown"));
    for preset in voices::VOICE_PRESETS {
        assert!(!preset.id.is_empty());
        assert_eq!(preset.files.len(), 2);
        let names: Vec<&str> = preset.files.iter().map(|f| f.name).collect();
        assert_eq!(names, ["prompt_cache.gguf", "reference.wav"]);
        for f in preset.files {
            assert!(f.bytes > 0, "{}/{}", preset.id, f.name);
            assert_eq!(f.sha256.len(), 64, "{}/{}", preset.id, f.name);
            assert!(f.sha256.bytes().all(|b| b.is_ascii_hexdigit()), "{}/{}", preset.id, f.name);
        }
        assert!(voices::total_bytes(preset) > 190_000_000, "{} has its cache size", preset.id);
    }
    let d = tempfile::tempdir().unwrap();
    let app = crate::real::state::App::for_test(d.path());
    assert_eq!(voices::selected_voice(&app), "default");
    app.ui.lock().unwrap()[voices::SELECTED_VOICE_KEY] = json!("not-a-voice");
    assert_eq!(voices::selected_voice(&app), "default");
    voices::remember_selected_voice(&app, "cool_female");
    assert_eq!(voices::selected_voice(&app), "cool_female");
    voices::remember_selected_voice(&app, "reserved_id");
    assert_eq!(voices::selected_voice(&app), "cool_female", "an unknown id is never stored");
    let status = voices::status_json(&app, d.path());
    assert_eq!(status["selected"], "cool_female");
    assert_eq!(status["default"], "default");
    assert_eq!(status["items"].as_array().unwrap().len(), 9);
    assert_eq!(status["items"][0]["id"], "default");
    assert_eq!(status["items"][0]["builtin"], true);
    assert_eq!(status["items"][0]["installed"], true);
    assert_eq!(status["items"][1]["installed"], false);
    assert_eq!(status["items"][1]["bytes"], voices::total_bytes(&voices::VOICE_PRESETS[0]));
}

#[test]
fn voice_files_are_verified_by_size_and_sha_and_overlay_swaps_only_the_cache() {
    use sha2::{Digest, Sha256};
    let preset = voices::VoicePreset { id: "test_voice", files: VOICE_TEST_FILES };
    let d = tempfile::tempdir().unwrap();
    let dir = d.path().join("voice");
    assert_eq!(voices::check_voice_dir(&dir, &preset), voices::VoiceCheck::Missing);
    std::fs::create_dir_all(&dir).unwrap();
    for f in preset.files {
        std::fs::write(dir.join(f.name), b"good").unwrap();
    }
    let sha = Sha256::digest(b"good");
    let hex: String = sha.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(hex, VOICE_TEST_FILES[0].sha256);
    assert_eq!(voices::check_voice_dir(&dir, &preset), voices::VoiceCheck::Ready);
    std::fs::write(dir.join("reference.wav"), b"bad!").unwrap();
    assert!(matches!(voices::check_voice_dir(&dir, &preset), voices::VoiceCheck::Invalid(_)), "size mismatch is refused");
    std::fs::write(dir.join("reference.wav"), b"evil").unwrap();
    assert!(matches!(voices::check_voice_dir(&dir, &preset), voices::VoiceCheck::Invalid(_)), "hash mismatch is refused");

    // Overlay: hard links of the model and companions; only token2wav-gguf/prompt_cache.gguf is the voice's.
    let root = tempfile::tempdir().unwrap();
    let model_dir = root.path().join("models_fit");
    std::fs::create_dir_all(&model_dir).unwrap();
    std::fs::write(model_dir.join(FIT_MODEL_FILE), b"model").unwrap();
    for rel in MODEL_COMPONENTS {
        let p = model_dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, if *rel == "token2wav-gguf/prompt_cache.gguf" { b"original".as_slice() } else { b"companion".as_slice() }).unwrap();
    }
    let voice_cache = dir.join("prompt_cache.gguf");
    let overlay = voices::prepare_overlay(&model_dir.join(FIT_MODEL_FILE), "test_voice", &voice_cache, 7).unwrap();
    assert!(overlay.model_path.is_file());
    assert_eq!(overlay.model_path.file_name().unwrap(), FIT_MODEL_FILE);
    assert_eq!(std::fs::read(overlay.root.join("token2wav-gguf/prompt_cache.gguf")).unwrap(), b"good");
    assert_eq!(std::fs::read(overlay.root.join("vision/MiniCPM-o-5_5-vision-F16.gguf")).unwrap(), b"companion");
    assert_eq!(std::fs::read(overlay.root.join("tts/MiniCPM-o-5_5-tts-F16.gguf")).unwrap(), b"companion");
    assert_eq!(std::fs::read(model_dir.join("token2wav-gguf/prompt_cache.gguf")).unwrap(), b"original", "the user's model folder is untouched");
    assert!(overlay.root.starts_with(&model_dir), "the overlay is inside the model folder so mount points stay on one filesystem");
    let overlay_root = overlay.root.clone();
    assert!(overlay_root.to_string_lossy().contains("-g7"), "the generation is part of the overlay path: {}", overlay_root.display());
    // Two starts of the same model and voice have distinct overlays; stale cleanup of the old one
    // leaves the newer start's model and companions in place.
    let newer = voices::prepare_overlay(&model_dir.join(FIT_MODEL_FILE), "test_voice", &voice_cache, 8).unwrap();
    assert_ne!(newer.root, overlay_root);
    voices::remove_overlay(&overlay_root);
    assert!(!overlay_root.exists());
    assert!(newer.model_path.is_file(), "removing the stale overlay keeps the newer one");
    assert!(newer.root.join("token2wav-gguf/prompt_cache.gguf").is_file());
    voices::remove_overlay(&newer.root);
    assert!(!newer.root.exists());
    assert!(std::fs::read(model_dir.join("token2wav-gguf/prompt_cache.gguf")).is_ok());
}

#[test]
fn session_init_with_voice_adds_the_reference_audio_segment_and_default_stays_unchanged() {
    let plain = session_init_message_with_context("omni", 24, None);
    let plain_segments = plain["payload"]["system"]["segments"].as_array().unwrap();
    assert_eq!(plain_segments.len(), 2);
    assert!(plain_segments.iter().all(|s| s["kind"] == "text" && s.get("audio").is_none()));
    assert!(plain_segments[0]["text"].as_str().unwrap().contains("user_video_slot"));

    let voiced = session_init_message_with_voice("omni", 24, None, Some("UklGRg=="));
    let segs = voiced["payload"]["system"]["segments"].as_array().unwrap();
    assert_eq!(segs.len(), 5);
    assert_eq!(segs[0], plain_segments[0]);
    assert_eq!(segs[1], plain_segments[1]);
    assert_eq!(segs[3]["kind"], "audio");
    assert_eq!(segs[3]["audio"]["source"], "base64");
    assert_eq!(segs[3]["audio"]["format"], "wav");
    assert_eq!(segs[3]["audio"]["data"], "UklGRg==");
    assert!(segs[2]["text"].as_str().unwrap().contains("模仿音频样本的音色"));
    assert!(segs[4]["text"].as_str().unwrap().contains("用这种声音模式"));

    let renewed = session_init_message_with_voice("omni", 24, Some("earlier recap"), Some("UklGRg=="));
    let rsegs = renewed["payload"]["system"]["segments"].as_array().unwrap();
    assert_eq!(rsegs.len(), 6);
    assert_eq!(rsegs[2]["text"], "earlier recap");
    assert_eq!(rsegs[4]["kind"], "audio");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "network: downloads a pinned voice anonymously from Hugging Face, hf-mirror and the ModelScope-first fallback"]
async fn real_voice_download_anonymous_from_hf_mirror_and_both_source_orders() {
    use plinth_runtime::download::source::SourceOrder;
    use super::voices;
    let cases: Vec<(&str, SourceOrder, Vec<&str>, Option<Vec<&str>>, &str)> = vec![
        ("official-hf", SourceOrder::HuggingFaceOnly, vec!["https://huggingface.co"], None, "huggingface.co"),
        ("hf-mirror", SourceOrder::HuggingFaceOnly, vec!["https://hf-mirror.com"], None, "hf-mirror.com"),
        ("huggingface-first", SourceOrder::HuggingFaceFirst, vec!["https://hf-mirror.com", "https://huggingface.co"], None, ""),
        ("modelscope-first-fallback", SourceOrder::ModelScopeFirst, vec!["https://hf-mirror.com", "https://huggingface.co"], Some(vec!["https://modelscope.cn"]), ""),
    ];
    for (name, order, endpoints, ms_endpoints, expect_endpoint) in cases {
        let d = tempfile::tempdir().unwrap();
        let app = Arc::new(App::for_test(&d.path().join("profile")));
        app.ui.lock().unwrap()["notifications"] = json!(false);
        let lib = d.path().join("library");
        std::fs::create_dir_all(&lib).unwrap();
        {
            let mut s = app.settings.lock().unwrap();
            s.active_library = Some(lib.clone());
            s.source_order = order;
            s.endpoints = endpoints.iter().map(|s| s.to_string()).collect();
            s.hf_token = None;
            s.modelscope_token = None;
            if let Some(ms) = ms_endpoints {
                s.modelscope_endpoints = ms.iter().map(|s| s.to_string()).collect();
            }
        }
        let handle = real_handle(&app).await;
        let events = Arc::new(Mutex::new(Vec::<Value>::new()));
        let sink = events.clone();
        use tauri::Listener;
        handle.listen("task://progress", move |event| {
            if let Ok(v) = serde_json::from_str::<Value>(event.payload()) {
                sink.lock().unwrap().push(v);
            }
        });
        let task = format!("voice-download-{name}");
        let ctl = Arc::new(crate::real::state::TaskCtl::default());
        let dir = voices::download_voice(app.clone(), handle.clone(), task, ctl, "qingling")
            .await
            .unwrap_or_else(|e| panic!("{name}: download failed: {e}"));
        let preset = voices::find_voice("qingling").unwrap();
        assert_eq!(voices::check_voice_dir(&dir, preset), voices::VoiceCheck::Ready, "{name}: verified files");
        assert_eq!(dir, voices::voice_dir(&lib, "qingling"), "{name}: library layout");
        let evs = events.lock().unwrap().clone();
        assert!(evs.iter().any(|e| e["kind"] == "live_voice" && e["state"] == "done"), "{name}: no done event: {evs:?}");
        let seen: Vec<String> = evs.iter().filter_map(|e| e["endpoint"].as_str().map(str::to_string)).collect();
        println!("{name}: endpoints={seen:?}");
        if !expect_endpoint.is_empty() {
            assert!(seen.iter().any(|e| e.contains(expect_endpoint)), "{name}: expected {expect_endpoint} in {seen:?}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires the real llama-omni-server and MiniCPM-o 5.5 model on this workstation"]
async fn live_e2e_real_engine_voice_tool_and_screen_reads_selected_variant() {
    use tauri::Listener;
    if std::env::var_os("PLINTH_LIVE_ENGINE_DIR").is_none() || std::env::var_os("PLINTH_LIVE_MODEL_DIR").is_none() {
        panic!("set PLINTH_LIVE_ENGINE_DIR and PLINTH_LIVE_MODEL_DIR");
    }
    let variant = match std::env::var("PLINTH_LIVE_E2E_VARIANT").unwrap_or_else(|_| "original".into()).as_str() {
        "abliterated" => ModelVariant::Abliterated,
        _ => ModelVariant::Original,
    };
    let tmp_base = std::path::Path::new("F:/Workspace/plinth-live/tmp");
    let d = if tmp_base.is_dir() {
        tempfile::Builder::new().tempdir_in(tmp_base).unwrap()
    } else {
        tempfile::tempdir().unwrap()
    };
    let app = Arc::new(App::for_test(d.path()));
    app.ui.lock().unwrap()["live_model_variant"] = json!(variant.id());
    app.ui.lock().unwrap()["notifications"] = json!(false);
    let lib = d.path().join("library");
    std::fs::create_dir_all(&lib).unwrap();
    app.settings.lock().unwrap().active_library = Some(lib);
    let handle = real_handle(&app).await;
    let events = Arc::new(Mutex::new(Vec::<Value>::new()));
    let sink = events.clone();
    handle.listen("live://event", move |event| {
        if let Ok(v) = serde_json::from_str::<Value>(event.payload()) {
            sink.lock().unwrap().push(v);
        }
    });
    let status = super::status(&app).await;
    eprintln!(
        "variant e2e: variant={} model={} installed={} engine={}",
        variant.id(), status["model"]["model_file"], status["model"]["installed"], status["engine"]["component"]["installed"]
    );
    assert_eq!(status["model"]["variant"], variant.id());
    assert_eq!(status["model"]["installed"], true, "model not installed: {}", status["model"]);
    let started = tokio::time::timeout(std::time::Duration::from_secs(600), super::start(&app, &handle, "audio", &json!({}))).await.expect("start timed out");
    if let Err(e) = started { panic!("live start failed: {e}"); }
    let seen = wait_events_until(&events, std::time::Duration::from_secs(30), |evs| evs.iter().any(|e| e["type"] == "session.created")).await;
    assert!(seen.iter().any(|e| e["type"] == "session.created"), "no session.created: {:?}", seen.iter().map(|e| e["type"].clone()).collect::<Vec<_>>());
    let asset_dir = std::path::Path::new("F:/Workspace/plinth-live/assets");
    let silence = pcm_unit(&vec![0.0f32; 16000]);
    let spoken_text = |evs: &[Value]| -> String {
        evs.iter().filter_map(|e| {
            if e["type"] == "response.spoken.end" {
                e["full_text"].as_str().map(str::to_string)
            } else if e["type"] == "response.spoken.delta" {
                e["steps"].as_array().and_then(|a| {
                    let t = a.iter().filter_map(|s| s["text"].as_str()).collect::<String>();
                    (!t.is_empty()).then_some(t)
                })
            } else {
                None
            }
        }).collect::<Vec<_>>().join(" ")
    };

    // Turn 1: a short spoken question that makes the model call the get_hardware tool and answer.
    let units = speech_units(&asset_dir.join("audio/p1_hardware.wav"));
    for u in &units {
        super::append_audio_with_options_and_video(&app, &pcm_unit(u), None, false, false, None).await.expect("append hardware speech");
        tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
    }
    let mut first_events = Vec::new();
    let mut tool_answer = String::new();
    let mut last_len = 0usize;
    let mut quiet = 0;
    for _ in 0..30 {
        let _ = super::append_audio_with_options_and_video(&app, &silence, None, false, false, None).await;
        tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
        first_events = events.lock().unwrap().clone();
        let tool_result = first_events.iter().position(|e| e["type"] == "live.tool.result" && e["name"] == "get_hardware" && e["ok"] == true);
        let Some(at) = tool_result else { continue };
        tool_answer = spoken_text(&first_events[at + 1..]);
        let len = tool_answer.trim().chars().count();
        if len == 0 {
            continue;
        }
        if len == last_len { quiet += 1; } else { quiet = 0; }
        last_len = len;
        if quiet >= 2 {
            break;
        }
    }
    let tool_call = first_events.iter().any(|e| e["type"] == "response.tool_call.done" && e["call"]["name"] == "get_hardware");
    let tool_result = first_events.iter().find(|e| e["type"] == "live.tool.result" && e["name"] == "get_hardware" && e["ok"] == true);
    assert!(tool_call, "model did not call get_hardware: {:?}", first_events.iter().map(|e| e["type"].clone()).collect::<Vec<_>>());
    assert!(tool_result.is_some(), "get_hardware did not return a result");
    let tool_at = first_events.iter().position(|e| e["type"] == "live.tool.result" && e["name"] == "get_hardware" && e["ok"] == true).unwrap();
    let tool_answer = spoken_text(&first_events[tool_at + 1..]);
    assert!(!tool_answer.trim().is_empty(), "no spoken answer after get_hardware: {:?}", first_events.iter().map(|e| e["type"].clone()).collect::<Vec<_>>());
    let answer_audio = first_events.iter().skip(tool_at + 1).any(|e| e["type"] == "response.spoken.delta" && e["audio"].as_str().is_some_and(|a| !a.is_empty()));
    assert!(answer_audio, "no spoken audio after get_hardware");
    print_unit_metrics(&first_events, &format!("{}-hardware", variant.id()));
    eprintln!("variant e2e {}: tool=get_hardware summary={} answer={}", variant.id(), tool_result.unwrap()["summary"], tool_answer);

    // Turn 2: a spoken screen-reading question with the same error screenshot frame.
    let before = events.lock().unwrap().len();
    let jpeg = base64::engine::general_purpose::STANDARD.encode(std::fs::read(asset_dir.join("frames/error_screenshot.jpg")).expect("error screenshot"));
    let screen_units = speech_units(&asset_dir.join("audio/p5_screenshot.wav"));
    for u in &screen_units {
        super::append_audio_with_options_and_video(&app, &pcm_unit(u), Some(&jpeg), false, false, Some("screen")).await.expect("append screen speech");
        tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
    }
    let mut second_events = Vec::new();
    let mut screen_answer = String::new();
    let mut last_len = 0usize;
    let mut quiet = 0;
    for _ in 0..30 {
        let _ = super::append_audio_with_options_and_video(&app, &silence, Some(&jpeg), false, false, Some("screen")).await;
        tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
        let all = events.lock().unwrap().clone();
        second_events = all[before.min(all.len())..].to_vec();
        screen_answer = spoken_text(&second_events);
        let len = screen_answer.trim().chars().count();
        if len == 0 {
            continue;
        }
        if len == last_len { quiet += 1; } else { quiet = 0; }
        last_len = len;
        if quiet >= 2 {
            break;
        }
    }
    assert!(!screen_answer.trim().is_empty(), "no spoken answer to the screen-reading question: {:?}", second_events.iter().map(|e| e["type"].clone()).collect::<Vec<_>>());
    let screen_audio = second_events.iter().any(|e| e["type"] == "response.spoken.delta" && e["audio"].as_str().is_some_and(|a| !a.is_empty()));
    assert!(screen_audio, "no spoken audio for the screen-reading answer");
    let low = screen_answer.to_lowercase();
    assert!(
        low.contains("oom") || screen_answer.contains("显存") || screen_answer.contains("内存") || low.contains("memory")
            || screen_answer.contains("报错") || screen_answer.contains("错误") || low.contains("plinth"),
        "screen-reading answer did not read the error screenshot: {screen_answer}"
    );
    print_unit_metrics(&second_events, &format!("{}-screen", variant.id()));
    eprintln!("variant e2e {}: screen answer={}", variant.id(), screen_answer);
    super::stop(&app, &handle).await;
    assert!(!super::status(&app).await["engine"]["running"].as_bool().unwrap_or(true));
}
