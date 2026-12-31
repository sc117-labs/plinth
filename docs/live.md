# Plinth Live (MiniCPM-o 5.5 local voice beta)

Live is a loopback-only, fully local voice/vision session built on `llama-omni-server` and
MiniCPM-o 5.5, shipping as a beta (the Live rail entry carries a small Beta / 测试版 badge). It needs
no cloud service or API key. Chat composer dictation uses the same shared local speech recognizer.

## Requirements

- **Windows x64 or Linux x64** (`platform` is `windows-x64` / `linux-x64`; there is no macOS build).
- **One NVIDIA GPU (GPU0)**: the hybrid stack binds CUDA to GPU0 only (`CUDA_VISIBLE_DEVICES=0`) and
  reads its free memory with `nvidia-smi`. The pure llama.cpp path still picks one card only.
- **Video memory and RAM**: the FIT tier benchmarks start at **8 GB VRAM** (Q3_K_M, Q4_K_S) and
  recommend **16 GB** (Q4_K_S); low tiers on a small card also expect about **16 GB of free system
  RAM**. The hybrid launcher subtracts 5471 MiB towers + 900 MiB PolyStrata + 512 MiB safety from
  GPU0 free memory and requires a raw budget of at least 2400 MiB, so GPU0 needs at least ~9.1 GiB
  free at start (a 16 GB card is the practical target). System RAM is never counted for the
  context KV cache.

## Development engine and model

The release component download is intentionally left for the follow-up; the component status /
install command pair mirrors the Pi component interface. During development point Plinth at a local
build and model in either of two ways:

- Environment: `PLINTH_LIVE_ENGINE_DIR` (folder containing `build/bin/llama-omni-server.exe`, or a
  flat folder with the executable) and `PLINTH_LIVE_MODEL_DIR` (folder containing
  `MiniCPM-o-5_5-Q4_K_M.gguf` plus `audio/`, `vision/`, `tts/` and `token2wav-gguf/`).
- The Live page's engine/model path fields (saved in the desktop preferences; `live_set_paths`).

The model downloader (`download_model` tool / Live model download plan) uses the existing
Hugging Face / ModelScope downloader from Plinth's settings. It writes the published layout into
`<library>/models/openbmb/MiniCPM-o-5_5-gguf/<revision>/` unchanged, including the fixed
`token2wav-gguf/` folder name.

## Hybrid engine (PolyStrata + llama-omni-server)

When the configured engine folder contains both `llama-omni-server` and `strata-poly` (flat, under
`bin/`, or in the development workspace layout `engine/llama.cpp-omni/build_hybrid/bin` +
`engine/PolyStrata/engine/build_hybrid`), Live starts the hybrid stack directly from Rust with no
Python dependency. If `strata-poly` is absent from the engine folder, the pure llama.cpp path is
unchanged (single `llama-omni-server` child, same argv, env and health checks).

- Layout follows `LAUNCH_CONTRACT.md`. Model probing prefers the public FIT file
  `MiniCPM-o-5_5-FIT-Q4_K_S.gguf` (from `SC117/MiniCPM-o-5_5-FIT-GGUF`) or its legacy name
  `FIT-Q4-Min.gguf` in the configured model folder (settings or `PLINTH_LIVE_MODEL_DIR`), then
  `<root>/models/` and `<root>/models_fit/` (either FIT name) before the active library, and only
  then library/engine official `MiniCPM-o-5_5-Q4_K_M.gguf`; a library official file never
  overrides FIT. Both FIT names are accepted anywhere a FIT file is probed or selected. A model
  path that points directly at a specific `.gguf` file is authoritative (custom filenames are
  accepted without the FIT/official main-name check), while sibling tower folders still must
  include `token2wav-gguf/`. The Live settings sheet offers a one-click FIT download for every tier
  in the picker (default Q4_K_S, sizes shown, Q8_0 companions preferred when the repository
  publishes the full set); the engine component download itself is still development-only.
- Each child gets its own Job Object / process group (Windows kill-on-close Job Objects; Unix process
  groups explicitly terminated with `terminate()` on stop and Drop, including descendants), and
  both always bind `127.0.0.1` only. A start reserves its generation before stopping the old engine
  and any async hardware/free-memory probe; every later stage checks that generation and exits
  cancelled instead of creating an engine or session after Stop/tray-hide/leave.
  Before spawning, Rust reads **GPU0 free VRAM** (`nvidia-smi --id=0 ... memory.free`) and computes
  `max_vram = clamp(free - 5471 - 900 - 512, 2400, cap)` (cap default 16384 MiB). If the raw budget
  is below 2400 MiB, start is refused with a readable error and no child is spawned. A manual
  `max_vram_mib` skips reading free VRAM and is recorded as `source=cli`; the budget is logged.
  Only GPU0 is used (`CUDA_VISIBLE_DEVICES=0` + `CUDA_DEVICE_ORDER=PCI_BUS_ID`), never GPU1 or
  other cards, so the card `nvidia-smi --id=0` measured is the card CUDA runs on.
- PolyStrata starts first with `--serve --kv q8_0 --max-vram-mib <budget> --max-context 32768 --threads 8
  --ram-experts-mib 4096` and `STRATA_HYBRID_PORT`. `q8_0` KV was measured at 10,714 B/token (256K context
  kept recall and tool calls; p95 434 ms vs 428 ms for fp16). Readiness waits for `listening on` in its
  merged log (120 s), never by probing the single-client TCP port. Then llama-omni-server starts
  with `-ngl 0 -c 32768 -b 2048 -ub 512 -t 8 --seed 123`, `PLINTH_POLY=1`,
  `PLINTH_POLY_PORT` and the documented OMNI/LLAMA env defaults; health is polled (60 s), then
  `omni_init` must answer `{"success":true}` (300 s) before `WS /backend` opens. When not overridden,
  both loopback ports are picked as free ephemeral ports at start time (no fixed 19095/19096). Every
  wait stage polls both children, checks generation under the engine lock after `omni_init`, and
  cancels/cleans both on exit or on a stop during startup. Both children are placed in the shared
  engine slot under the engine lock immediately after spawning (PolyStrata before the first
  readiness wait, server before health/init), so Stop and app exit can find and kill them from the
  first wait onward on Linux too.
- Child stdout/stderr logs are kept under `<profile>/live-logs/launcher_<stamp>_<gen>_poly.log`
  and `..._server.log` (failure messages include the log path/tail and these logs survive cleanup);
  only the most recent 8 launch runs are kept, older pairs are pruned on start. Per-session
  temp/output stays private and is removed on stop.
- Supervision polls both children every 250 ms: if either exits, Rust stops the session, expires
  pending confirmation cards, kills the other child (server first, then PolyStrata, up to 6 s each),
  closes the Job Object and emits `live.failed` with code `live_engine_exited` and a readable
  detail. Stop, minimize-to-tray and app exit all take the same stop path and end both processes.
  Stop first stops the session and emits `live.stopped` immediately (so microphone/camera/screen
  capture closes at once on tray hide), then waits for both children while holding the engine slot.
- The Live status and page show which engine is in use (hybrid or llama.cpp) and which model file is
  selected (`MiniCPM-o-5_5-FIT-Q4_K_S.gguf` / legacy `FIT-Q4-Min.gguf` vs official `Q4_K_M`); `live.started` carries `kind` and `model`.

## Context sizing and model-tier hints

- Auto context is sized from GPU VRAM only (system RAM is never counted; the KV cache lives in video memory) and is
  capped by the measured q8_0 ceilings: 8 GB→32K, 12 GB→64K, 16 GB→128K, 24 GB and more→256K. Manual lengths stay
  free: they only show a warning, never a refusal.
- Model-tier hints come from the simulated five-tier benchmark (minimum / recommended VRAM): Q3_K_M 8/12 GB,
  Q4_K_S 8/16 GB, Q4_K_M 10/16 GB, Q5_K_M 10/24 GB, Q6_K 12/24 GB. Low tiers on a small card also show that they
  need about 16 GB of free system RAM. Hints only: every tier can still be downloaded.

## Engine launch

- Argv always fixes `--host 127.0.0.1` and `-c 32768`; the port is an ephemeral loopback port.
- The default parameters consider **one** card only: the single NVIDIA card with the most free
  VRAM. If it has at least 27.5 GiB free, all layers go to the GPU (`-ngl 99`); otherwise the
  default is `--n-cpu-moe 26 --no-mmap`. The estimate and notes are advice only and never block a
  start. The page can change `n_cpu_moe`, `no_mmap`, `ngl`, `threads` and the card (`gpu_index`).
- The engine child runs inside a kill-on-close Windows Job Object (and is also killed on Drop) so
  app quit, a test failure, a panic or the parent process dying cannot leave it behind. Stop only
  stops the child this app started.
- `POST /v1/stream/omni_init` must return `{"success":true}` before Rust opens `WS /backend`.
- The engine's `TEMP`/`TMP` and `output_dir` are a private per-session folder removed on stop;
  audio chunks and frames are never logged and never written by the desktop bridge.
- Start validates inputs/model first, reserves its cancel generation, then stops the old owned engine
  before reading free VRAM (so a session error that left the engine holding VRAM cannot cause a false
  "not enough VRAM" start error); a stop during the probe cancels the start without spawning anything.
- The pure llama.cpp path checks the generation and spawns/registers its child under the same engine
  lock, killing a child that turns stale while spawning; an expired start never leaves a child behind.
- Closing the window to the tray stops Live first (`live::stop`), so the page receives `live.stopped`,
  closes microphone/camera/screen capture and the owned engine releases its VRAM. A stop during
  startup cancels the start atomically: a stale start never stores a session or emits `live.started`.
- A server session close or failed context renewal keeps the engine stoppable: the page tracks
  `engineHeld` from status/events, keeps the stop button enabled whenever an owned engine may still
  hold VRAM. Leaving the Live page keeps the call running in the top-bar pill; only End, hiding the
  window to the tray, or closing the app calls `live_stop`.
- `deploy_model` confirmation cards note the model that will be stopped before the target starts;
  `search_models` is the one network call (model-generated query sent to HF/ModelScope), which the
  page says explicitly.

## Session bridge

CSP keeps the webview away from the engine socket. Rust owns the WebSocket and exposes only
loopback IPC commands: `live_status`, `live_start`, `live_stop`, `live_append_audio`,
`live_send_text`, `live_set_typing`, `live_barge_in`, `live_confirm`, `live_set_paths`,
`live_component_status` and `live_component_install`.

- **Typing mode:** when there is no microphone or permission is denied, the call starts in typing mode instead of
  failing and shows why the mic is off. The text box (Enter or the framed Send button) also works while the mic is on.
  In typing mode Rust sends the typed turn as a `standalone_event` ("用户用键盘输入：…") plus one silent 16 kHz unit,
  then only on-demand units: bounded silent nudges when the model ignores a typed turn, continuation after `slot_eos`,
  and one unit after a tool result. Idle silence sends no GPU work. Sending while the model speaks barges in first.
  Replies are spoken and shown as subtitles, the typed text is recorded as the user, and camera/screen frames ride
  the typed unit; typed "yes"/"好的" counts as the newest confirmation card's answer. The first-audio figure measures
  from the typed send to the first reply audio.
- **Conversation record:** tool results are rendered as short readable summaries (for model lists: up to five names and
  sizes) with the full JSON behind a framed Raw data button, expandable in place; the record retains structured JSON up
  to 64,000 characters.

- Audio sent by the page is 16 kHz mono little-endian float32, one base64 unit per second
  (`live_append_audio`, optional JPEG/PNG frame in `omni` mode).
- Server events arrive on `live://event`; 24 kHz float32 audio chunks are decoded in memory after
  padding missing base64 `=` (URL-safe characters accepted) and scheduled in a Web Audio queue.
  Backend events stay buffered until `live.started` has been emitted and the session installed, so a
  fast `session.created` can never overtake `live.started` and reset the page to "connecting".
- A barge-in clears the playback queue immediately, expires every pending confirmation card and
  answers their pending tool calls as cancelled.
- o5.5 FC has no sliding window: `session.closed reason=context_full` (roughly every 10–15 minutes)
  closes the old `/backend` session on the same engine. The backend automatically opens a fresh
  session with a short recap segment (recent user utterances from local captions + recent answers +
  recent tool calls + ongoing downloads / running model / Pilot state), expires old confirmation cards,
  keeps capture and the engine alive, and emits `live.context_renewing` / `live.context_renewed` so the page
  shows a notice instead of an error.
- Local user captions (shared `plinth-asr` recognizer, Silero VAD over the same one-second units): the backend cuts
  an utterance after a short silence, streams partial text to the page as `live.transcript` (`role: "user"`,
  `final: false`) and appends the final full-context transcript as a `user` entry for subtitles and the rollover
  recap (`final: true`). Units sent while the page's Web Audio playback is active, or while `response.spoken.delta`
  audio is still estimated to be audible, are never fed to the caption worker: the model's own TTS voice is never
  transcribed as the user. Audio stays in memory; nothing new is written to disk. The pinned TinyASR packs download
  on first use through the configured Hugging Face endpoints (hf-mirror first), with hotwords from app data
  (Plinth, library model names, engine and tool names) at score 1.3.

## Tools and confirmations

The model tools are `get_hardware`, `list_local_models`, `search_models`, `list_engines`,
`download_model`, `deploy_model`, `stop_engine` and `answer_confirm` (for spoken answers); when the
coding-agent bridge is ready, `agent_task`, `agent_status`, `agent_stop` and the agent permission
tools are added. Argument objects are validated as untrusted input (known keys only, bounded
strings, no control characters).

- Read-only tools run immediately.
- `download_model`, `deploy_model` and `stop_engine` only present an on-screen card. A card is
  answered by a click or by voice: the model calls `answer_confirm{allow}` only after user speech
  arrived after that card appeared, and the answer is accepted only for the newest open card (one
  answer cannot approve a later card; barge-in does not remove a card). Typed "yes"/"好的" counts
  as the newest card's answer too. Duplicate download calls reuse the active task/pending card.
  Long work returns a short tool result and reports completion with `input.standalone_event`.
- A confirmed `deploy_model` card stops the Pilot and ends the current call, then starts the chosen
  local model with the planned preset and context (`pilot_stops: true`); a spoken yes is accepted
  as that confirmation. Calling `deploy_model` again replaces an earlier deploy card. The old
  `start_engine` flow was removed; `deploy_model` is the only model-start path, and nothing else
  (other running instances or engines) is ever unloaded automatically. The deploy card shows the
  VRAM fit estimate and notes when it will replace the currently running model.
- A confirmed `stop_engine` card stops the named model or Pilot; if the running model's identity no
  longer matches the shown card, the card expires without stopping anything.

## Verification

- `cargo test -p plinth-desktop --lib real::live::tests` — fake `/backend` server tests (init
  before WS, session.init, audio events with missing padding, tool_result/standalone_event,
  typing-mode event + silent unit + bounded nudges, q8 context ceilings and tier hints,
  strict args, single-card defaults, owned-process stop, barge-in expiry) plus hybrid tests with
  fake PolyStrata/omni processes (compiled from `tools/fake-live-hybrid-engine.rs` by `rustc`) covering
  budget formula, layout/model choice, startup order, readiness, failures, mutual kill, full
  start/WS/stop and pure-llama.cpp fallback when `strata-poly` is absent.
- `node --test crates/plinth-desktop/tools/test-live.mjs` (and the full `tools/test-*.mjs` suite).
- `node tools/proof-live-beta.mjs <outDir>` (from `crates/plinth-desktop`, with the demo backend and
  `tools/ui-in-edge.mjs`) renders the Live page, cards, conversation record and chat voice input in
  Edge for layout/text/state screenshots and checks.
- Real-engine ignored tests (require `PLINTH_LIVE_ENGINE_DIR` and `PLINTH_LIVE_MODEL_DIR`; with the
  hybrid engine folder set the first runs FIT/PolyStrata end-to-end):
  `live_e2e_real_engine_voice_asks_hardware_tool_and_speaks_answer` and
  `live_e2e_real_engine_voice_asks_start_model_confirmation_then_starts`. They print per-unit
  `response.unit.metrics` wall-clock p50/p95 for measurement.

Not verified in this pilot: real microphone / echo / camera hardware, real 16G consumer card
(sm_120 build), release engine-component packaging, and LAN/remote access (out of scope).
