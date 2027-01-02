# Plinth Live (MiniCPM-o 5.5 local voice beta)

Live is a loopback-only, fully local voice/vision session built on `llama-omni-server` and
MiniCPM-o 5.5, shipping as a beta (the Live rail entry carries a small Beta / 测试版 badge). It needs
no cloud service or API key. Chat composer dictation uses the same shared local speech recognizer.

## Requirements

- **Windows x64** for the managed engine download; Linux x64 builds can still be developed against
  a local engine folder (`PLINTH_LIVE_ENGINE_DIR`) and model (`PLINTH_LIVE_MODEL_DIR`). There is no
  macOS build.
- **One NVIDIA Turing or newer GPU (GPU0)** for the tested CUDA hybrid bundle (v0.1.1): it carries
  kernels for sm_75 (RTX 20 / GTX 16), sm_80/sm_86 (Ampere, RTX 30 / A-series), sm_89 (Ada, RTX 40)
  and sm_120 (Blackwell, RTX 50). It was built and regression-tested on sm_89 (RTX 40); sm_120
  (RTX 50) was tested on an RTX 5080 Laptop on 2027-01-01; RTX 20/16 (Turing) and RTX 30 /
  A-series (Ampere) cards download and start with one short "Not tested on this card"
  (`untested_gpu`) warning. Other CUDA 13 targets not in this bundle (Hopper sm_90, Blackwell
  sm_100/110) would need their architectures added. The hybrid stack binds CUDA to GPU0 only
  (`CUDA_VISIBLE_DEVICES=0`) and reads its free memory with `nvidia-smi`; the pure llama.cpp path
  still picks one card only.
- **AMD, Intel and other NVIDIA cards: experimental Vulkan standalone bundle.** A second pinned
  bundle ships `llama-omni-server` alone (no PolyStrata) built with `-DGGML_VULKAN=ON` for Windows
  x64. It is offered for AMD Radeon, Intel GPUs and NVIDIA cards outside the CUDA bundle (pre-Turing
  Pascal/Volta/Maxwell, which CUDA 13 cannot target) with one short `Experimental Vulkan engine -
  tested only on RTX 40; speed and accuracy are not verified on this card` (`vulkan_experimental`)
  warning instead of a refusal. It selects one card with `GGML_VK_VISIBLE_DEVICES` (probed from
  `llama-omni-server --list-devices` by card name) and sets `OMNI_VOC_DEVICE=gpu` (without it the
  non-CUDA build runs the Token2Wav vocoder on the CPU). Dedicated VRAM, not Vulkan's reported heap
  (a 32 GB card reported 48.7 GB), sizes `--n-cpu-moe`: measured process peaks on an RTX 4080 SUPER
  were 14.0 GiB at n=30 (16 GB tier), 11.3 GiB at n=36 (12 GB needs n≈38), 9.6 GiB at n=40 (8 GB
  still needs Q8 towers and a smaller context), and 27.2 GiB for all layers on GPU (32 GB cards
  only). The planner scales its measured Q4_K_M estimate and per-layer `--n-cpu-moe` saving by the
  selected GGUF's size (larger Q5/Q6 tiers offload more), and Auto context defaults to the measured
  32,768 tokens; a longer manual context charges its F16 KV cache (~20 KiB/token) against the same
  VRAM budget and raises `--n-cpu-moe`. The fixed part of the estimate covers the F16 companion
  files (vision, audio, TTS projector, Token2Wav) plus 32k KV and runtime for every tier; only
  the LLM weights scale with the selected Q4/Q5/Q6 file. It was tested on an RTX 4080 SUPER
  (Vulkan on NVIDIA): voice, tools, TTS and screenshot comprehension worked; packed VPM image
  inputs were bit-identical to CUDA and the 66x2048 VPM embeddings had cosine 0.9987 with the same
  answer, at n=30 omni compute p50/p95 730/1140 ms versus CUDA 611/889 ms. **AMD and Intel are
  experimental and not tested end-to-end:** one diagnostic run on a Radeon 610M iGPU with the
  revised bundle reached `omni_init` HTTP 200 with the audio encoder and vision on Vulkan0 (no
  assertion), but that 16 GiB shared-RAM laptop ran out of RAM during the first session prefill
  before any spoken reply, tool or screenshot result. Speed, real-time behaviour, driver features
  and vision accuracy on AMD and Intel cards remain unproven.
- **Video memory and RAM**: the FIT tier benchmarks start at **8 GB VRAM** (Q3_K_M, Q4_K_S) and
  recommend **16 GB** (Q4_K_S). An 8 GB card runs the low tiers (Q3_K_M, Q4_K_S) with about **16 GB
  of free system RAM**, so a 16 GB machine is not enough; **32 GB installed** is recommended for
  8 GB cards. The hybrid launcher subtracts the tower reserve (3942 MiB for Q8_0 companions, 5471 MiB
  for F16) + 900 MiB PolyStrata + 512 MiB safety and requires at least 2400 MiB raw budget, so GPU0
  needs about 7.6 GiB free with Q8 companions (a 16 GB card is the practical target). System RAM is
  never counted for the context KV cache.

## Engine and model download

The Live page downloads the engine release `v0.1.1` of `sc117-labs/plinth-live-engine` into
`<library>/components/live-engine/0.1.1/windows-x64/` for the tested CUDA bundle, or the draft
Vulkan bundle `plinth-live-engine-windows-x64-vulkan.zip` (`v0.1.2`) into
`<library>/components/live-engine/0.1.2/windows-x64-vulkan/` for AMD/Intel/other NVIDIA cards with
the experimental warning, and the model from
`SC117/MiniCPM-o-5_5-FIT-GGUF` at the pinned commit `f0e75ebe7854ab8b4bb1455212127e2c04110512`.
Each engine asset is pinned by exact URL, size and SHA-256 (`bddcac68...` for CUDA v0.1.1,
`1096ed36...` for Vulkan v0.1.2); every model file is checked
against the SHA-256 published at that pinned commit (no unverified download). Both downloads use
the existing mirror settings (GitHub mirrors for the engine; Hugging Face / hf-mirror / ModelScope
endpoints and source order for the model), show progress, support cancel while keeping the partial
download for a later resume, and check free disk space (with the downloader reserve) before
starting. The model tier is chosen from GPU VRAM when the person has not picked one (small cards:
`Q3_K_M`, 16 GB: `Q4_K_S`, 24 GB+: `Q5_K_M`). Unsupported OS/hardware (anything other than Windows
x64 or a real NVIDIA/AMD/Intel GPU) shows one short reason instead of a download; supported cards
show one short warning instead of being refused: `untested_gpu` for NVIDIA Turing/Ampere cards
(RTX 20/16 and RTX 30 / A-series; RTX 40 sm_89 and RTX 50 sm_120 are tested), and
`vulkan_experimental` for AMD, Intel and pre-Turing NVIDIA cards. Both can still download and
start. An integrated GPU (e.g. Radeon 610M) reports shared system RAM as VRAM: the Vulkan planner
budgets it against free system RAM instead and shows the `igpu_ram_short` warning when the ~28 GiB
the 35B MoE model needs is not available, without refusing the start.

After a current pinned engine bundle is installed and verified, Plinth also removes the files its
installer wrote for a superseded engine version under `<library>/components/live-engine/<version>/`
(for example the old v0.1.0 folder left by 0.2.8), then removes directories left empty; any extra
file the user put there stays with its folder. It runs at startup and after install, never touches
the current v0.1.1/v0.1.2 folders, a user-chosen engine folder, models or voices, or a folder in
use by a running engine; a removal failure is ignored and never blocks Live.

During development a local build/model can still be used in either of two ways (the dev folder wins
over the managed component/model):

- Environment: `PLINTH_LIVE_ENGINE_DIR` (folder containing `build/bin/llama-omni-server.exe`, or a
  flat folder with the executable) and `PLINTH_LIVE_MODEL_DIR` (folder containing the FIT/official
  model plus `audio/`, `vision/`, `tts/` and `token2wav-gguf/`).
- The Live page's engine/model path fields (saved in the desktop preferences; `live_set_paths`).

The official-model downloader (`download_model` tool) still uses the existing Hugging Face /
ModelScope downloader from Plinth's settings and writes
`<library>/models/openbmb/MiniCPM-o-5_5-gguf/<revision>/` unchanged, including the fixed
`token2wav-gguf/` folder name.

### Optional abliterated model

The Live settings model section shows a small framed choice between the original model (the
default; `live_model_variant` absent or `original`) and the optional abliterated release
`SC117/MiniCPM-o-5_5-abliterated-FIT-GGUF` (preference value `abliterated`). The choice is
remembered in the desktop preferences, applies from the next call, and switching never deletes a
downloaded model. It uses the same five tiers (`Q4_K_S` default, `Q3_K_M`, `Q4_K_M`, `Q5_K_M`,
`Q6_K`), the same VRAM-based default tier and the same memory hints. Each abliterated model file is
pinned by exact size and SHA-256 (from the release `SHA256SUMS.txt`); the repository listing is
checked for the same size and, when it publishes one, the same SHA-256, and the shared downloader
still verifies every byte against that pin. The companions (audio, vision, TTS, token2wav and the
`Q8_0` set) are byte-identical to the original FIT release: they come from
`SC117/MiniCPM-o-5_5-FIT-GGUF` at its pinned commit, are reused when already present in either
model folder (original or abliterated), and are linked into the selected model folder instead of
being fetched twice. A complete local copy of the selected variant in the model folder is
recognised without downloading, and a folder holding only the other variant does not satisfy it;
the main file of the other variant is never used in its place. A tier that is not on Hugging Face
yet fails before anything is written with the short `live_model_tier_unavailable` message.

### One-click setup on the Live page

When anything Live needs is missing (engine, model, the selected preset voice or the Pi component
used by Live's own file/command tools), the Live page shows one primary **Set up Live** button,
one short size line of what will be fetched (`Engine 0.8 GB · Model 18.4 GB · Pi 62 MB`) and one
small chip that opens the settings drawer to change the model tier or folders. Nothing downloads
before that click.

`live_setup_start` runs one backend task (`kind: "live_setup"` on `task://progress`) that plans
from what this PC already has and fetches only what is missing: it reuses a healthy configured or
managed engine folder for this GPU, a complete local model (any FIT tier and either companion set)
or an incomplete model folder with verified existing main/companion files (size and SHA-256; an
existing F16 companion set stays F16 instead of downloading the Q8_0 set), an installed Pi
component or a compatible local `pi`, and already verified voice files. The model size in the
line and the actual download are the missing main file of the selected choice plus only the
companion files still missing (companions already present in either model folder are reused, not
downloaded again). The model plan is read
through the existing mirror/network settings and source order; the engine and Pi installers use the
configured GitHub mirrors and proxy. The engine model and Pi pins keep their SHA-256 checks. If the
active library drive cannot hold the downloads plus the shared 512 MiB reserve, the task refuses
before writing with `live_setup_no_space` and the page offers Choose folder (switch the active
library folder) as well as Retry.

All setup states share one centred stage around the large Live orb: missing shows the orb with
the primary button, change chip and size line under it; downloading keeps the same orb with a
progress ring, the step/percent headline, speed and step count, and Cancel; paused shows the same
ring paused with Resume; failed dims the orb and shows one short reason with Retry; ready keeps the
same centred orb above the start controls so nothing jumps between states. The orb breathes with
soft ripples in every state (animations stop under `prefers-reduced-motion`). The visual is one
replaceable module (`#live-orb-module` in `ui/js/live/orb.js`) carrying `data-state` (`idle`,
`downloading`, `failed`, `ready`, `in_call`), `data-progress` (0-100), `data-paused` and
`--live-orb-progress` (0-1); another visual can replace its contents without touching the stage
layout.

Cancel keeps the download archive/partial files and offers Resume, and the task keeps running when
the page is left and is restored from `live_status.setup.task`. An engine/model/voice/configure
failure ends in one short reason and Retry. A Pi failure is non-blocking: the setup finishes engine
and model, the call can start, and the ready page shows one small Retry Pi control. After
installing or reusing the pieces, `configure` clears a broken manual engine/model folder preference
when the managed/library copy is verified, remembers the selected model file, verifies the final
status and runs the existing superseded-engine cleanup.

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
  overrides FIT. When the abliterated choice is selected, the same places are probed for
  `MiniCPM-o-5_5-abliterated-FIT-<tier>.gguf` instead (and only the abliterated library folder or a
  local folder holding that file satisfies it). Both original FIT names and the abliterated FIT
  names are accepted in the right choice. A model path that points directly at a specific `.gguf`
  file is authoritative (custom filenames are accepted without the FIT/official main-name check),
  while sibling tower folders still must include `token2wav-gguf/`. The Live settings page offers
  the pinned FIT model download for the selected choice.
- Each child gets its own Job Object / process group (Windows kill-on-close Job Objects; Unix process
  groups explicitly terminated with `terminate()` on stop and Drop, including descendants), and
  both always bind `127.0.0.1` only. A start reserves its generation before stopping the old engine
  and any async hardware/free-memory probe; every later stage checks that generation and exits
  cancelled instead of creating an engine or session after Stop/tray-hide/leave.
  Before spawning, Rust reads **GPU0 free VRAM** (`nvidia-smi --id=0 ... memory.free`) and computes
  `max_vram = clamp(free - tower_reserve - 900 - 512, 2400, cap)` where the tower reserve is
  3942 MiB for Q8_0 companions or 5471 MiB for F16 (cap default 16384 MiB). If the raw budget
  is below 2400 MiB, start is refused with a readable error and no child is spawned. A manual
  `max_vram_mib` skips reading free VRAM and is recorded as `source=cli`; the budget is logged.
  Only one card is used (`CUDA_VISIBLE_DEVICES=0` by default, or an explicit non-empty process
  `CUDA_VISIBLE_DEVICES` override, plus `CUDA_DEVICE_ORDER=PCI_BUS_ID`), never a second card; the
  free-memory probe reads the same selected card.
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
  Q4_K_S 8/16 GB, Q4_K_M 10/16 GB, Q5_K_M 10/24 GB, Q6_K 12/24 GB. The default tier follows VRAM (Q3_K_M under
  16 GB, Q4_K_S for 16–23 GB, Q5_K_M for 24 GB and more); low tiers on a small card also show that they need
  about 16 GB of free system RAM on a small card (32 GB installed recommended). Hints only: every tier can still be downloaded.
- The auto VRAM budget's tower reserve is sized for the companions actually present: 5471 MiB for
  F16, 3942 MiB for the Q8_0 set with the lazy TTS patch (measured saving 1529 MiB), so an 8 GB card
  can pass the minimum budget with the Q8 companions.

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
- `deploy_model` confirmation cards note the model that will be stopped before the target starts.
  `search_models` queries the model hub (model-generated query sent to HF/ModelScope); `web_search`
  uses the same shared web search entry point, saved service settings and consent rules as Chat Pi
  mode (click or voice confirmation unless Full access is on, provider/key re-read after the card,
  short spoken answer, sources in the record panel). Without a saved API key the shared module's
  system-browser search handles the query; Live never refuses just because no key is set.

## Audio devices and echo guard

- The dock on the Live page (idle and in-call) has one framed **Audio** button (`#live-audio-btn`) that opens a
  small panel above the dock: microphone select with a live level bar, speaker/headphones select when the
  webview supports `AudioContext.setSinkId()`, and a one-line notice only when a saved device is missing.
  It replaces the old microphone-only select in the settings sheet.
- Choices are saved in `localStorage` (`plinth.live.audio`, v1, with id + label; the old `plinth.live.mic` key is
  still read and kept in step). Device ids that rotate are matched back by cleaned label. If the chosen
  device disappears, the call falls back to the system default, shows the short missing notice and keeps the
  saved choice; when the device returns it is selected again. A device change is handled through
  `devicechange`, track `ended` and fallback on `NotFoundError`/`OverconstrainedError`/`NotReadableError`.
- Switching microphone or speaker mid-call keeps the backend session, the one-second audio timeline and the
  playback queue: the capture graph swaps its `MediaStreamSource` onto the same processor/accumulator, and
  playback calls `setSinkId` on the live `AudioContext`. If no microphone remains the call stays up in
  typing mode and switches back when one appears.
- While the panel is open with no call, a temporary microphone probe (analyser only, nothing uploaded) drives
  the level bar and is closed when the panel or page closes; during a call the session capture level is used.
- **Echo:** capture asks `getUserMedia` for `channelCount: 1`, `echoCancellation: true`,
  `noiseSuppression: true`, `autoGainControl: true` and `deviceId: { exact }` for a chosen microphone, and
  keeps the real `getSettings()` values (`capture.micTrackSettings`, including `browserEchoCancellation`).
  Playback stays on Web Audio and calls `setSinkId` on the live `AudioContext`. WebView2/Edge does not
  reliably reference Web Audio playback in the browser canceller, so an in-page software echo guard
  (`ui/js/live/echo.js`) runs alongside it: playback PCM is timestamped against `getOutputTimestamp()`, a
  short NLMS filter with delay search linearly subtracts the correlated echo from the 16 kHz uplink, and an
  echo-dominant block whose raw correlation with the reference is high adapts even when the Geigel near-end
  threshold would otherwise freeze it (loud laptop speakers close to the microphone). The guard is bypassed
  only when the output is recognised as headphones.
- **Barge-in and uplink gate:** a loudness threshold alone never interrupts playback. The residual unit is
  split into 20 ms frames; a frame counts as speech only when it is above the speech level, has speech-band
  zero crossings and spectral tilt, a pitch-periodicity peak (80-400 Hz) and the sustained run (at least
  240 ms, pauses up to 140 ms) also has amplitude modulation. Residual blocks explained by the playback
  reference (`EchoGuard.recentEchoSpans`, correlation at or above 0.7) are skipped as echo, not the user,
  and never barge; earlier echo blocks never block a later clean phrase, and tail gating only counts spans
  overlapping the current unit. `ui/js/live/barge.js` owns this
  decision (`BargeGate`): it latches one barge per utterance, clears after 400 ms of silence (checked per
  frame too), and resets on mute. While the model is playing on speakers or unknown output, or an echo tail
  is still explained by the reference, the page holds the last gated units and sends a same-length silent
  unit to `live_append_audio`; when a real user barge is accepted it clears playback and the backend audible
  window first, joins the held speech from just before its onset (`collectSpeechAudio`) and feeds it to an
  `UplinkPacker`: complete one-second 16 kHz units are appended immediately and any partial remainder is
  carried into the following captured units instead of padding silence, so every append stays one second
  without splitting the utterance; mute, switching to headphones or a new model-speaking gate discards any
  pending remainder rather than splicing it into later or muted audio. A post-playback unit that still has
  reference-explained echo stays gated until a qualifying speech run can be recovered from its onset, so
  explained echo is never forwarded with a tiny voice burst. If playback ends naturally while a speech run
  is still building across a unit boundary, the qualifying run exposes its start so the gated onset is
  recovered and sent with the following half. Audio units carry their actual sample-boundary end time from
  `Pcm16kAccumulator` (not the later callback time), so echo spans, gate frames and retained history stay
  aligned. Rust also replaces
  the engine uplink with silence whenever the page reports `model_speaking`, so leaked speaker audio cannot
  become a model user turn even if it reaches the page. Recognised headphones (no speaker echo) bypass echo
  gating on the page and in Rust (`headphones: true` on `live_append_audio`): the microphone stays fully live
  in both directions while the model speaks, and barge detection only stops playback. A click or typed
  message still interrupts directly.
- The button shows one small dot and the panel status row only when residual audio is above speech level and
  still explained by the playback reference (real leakage that got past the guard); a device-name guess or
  handled echo stays unmarked. Headphones, headset microphones and unknown labels stay unmarked. Real speaker
  echo cannot be produced on a machine without an active speaker/microphone pair; the synthetic checks are in
  `tools/test-live-audio.mjs`.
- The optional desktop pet (`ui/js/pet-sync.js`, `src/pet.rs`) owns no audio and no call: the main window
  still captures and plays, and the pet only mirrors the Live snapshot and sends start/interrupt/mute/stop
  commands to the main window. Whether a minimized/hidden main window behaves the same on real hardware is
  not verified here.
- WebView2 (Edge 159) exposes `AudioContext.createMediaStreamDestination`, `HTMLMediaElement.setSinkId` and a
  loopback `RTCPeerConnection` (a local peer connection reaches `connected` with a live remote audio track),
  but routing playback through a media element or peer connection to feed the browser echo canceller was not
  adopted because acoustic cancellation cannot be verified without the laptop speaker/microphone loop.
  Playback stays on Web Audio; the software guard and uplink gate above are the local protections.

## Session bridge

CSP keeps the webview away from the engine socket. Rust owns the WebSocket and exposes only
loopback IPC commands: `live_status`, `live_start`, `live_stop`, `live_append_audio`,
`live_send_text`, `live_set_typing`, `live_barge_in`, `live_confirm`, `live_set_paths`,
`live_component_status`, `live_component_install`, `live_setup_start` and `live_setup_status`.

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

`get_hardware`, `list_local_models`, `search_models`, `list_engines`, `download_model`,
`deploy_model`, `stop_engine`, `web_search`, `work_task`, `task_add_line`, `agent_status`, `agent_stop`,
`answer_confirm`, plus `agent_task` only when an external coding agent (Claude Code, Codex, Kiro)
is connected. Argument objects are validated as untrusted input (known keys only, bounded strings,
no control characters).

- **Own work (`work_task`)**: the Live model does file and command work itself instead of handing
  the user off. It starts the existing Pi agent backend (the Chat page's Pi mode tools: read, ls,
  write, edit, shell) on the Live engine's own o5.5 model through `POST /v1/chat/completions` — one
  model instance, no second model loaded — in the Live working folder and access mode. `ask` keeps
  the Pi approval cards (click or voice `answer_confirm`; writes/edits, shell commands, reads outside
  the folder and web searches ask), `full` starts the Pi conversation in full access and allows
  those calls once without cards. Running task cards show elapsed time and a step count (distinct
  tool calls); the user can add a line to a running task by typing on its card or by voice
  (`task_add_line`): Pi receives it immediately through the documented `steer` RPC, an ACP agent gets
  it as the next prompt after the current turn, and a running `web_search` carries it with the result
  material without sending another request. Ending the Live call while tasks run asks **让它做完 /
  Let it finish** or **停掉 / Stop it**, with Stop focused as the default. Unanswered confirmation
  and approval cards at hang-up are always denied, never allowed. Stop cancels every running task
  (`work_task`, external coding agents, web searches); Let it finish keeps them running, denies any
  later approval request instead of showing a new card, and holds the Live engine only while a kept
  Pi task still needs it, with a visible Stop button on the card and in the top-bar pill. No late
  result from a stopped task is delivered or recorded. Pi is not listed in
  `agent_task`; asking for Pi or 派 (`match_agent` aliases 派 to Pi) routes to `work_task`. `agent_task`
  stays for Claude Code, Codex and Kiro only when the user explicitly names them; those external
  agent runs keep their existing survive-the-call behaviour.
- **Web search (`web_search`)**: shared with Chat Pi mode: one definition, saved provider/key,
  request validation, timeout and result format; asks first in `ask` access (card `kind: "web_search"`,
  answered by click or voice) and skips the card in `full` access; re-reads the service after the
  card so a provider or key change refuses the call before dispatch; cancels when the call ends.
  The record stores structured sources (title, URL, snippet) while the model gets a URL-free result
  with an instruction to answer briefly. A running search is a task card with elapsed time, steps,
  added lines and Stop; on hang-up it is kept or cancelled by the same choice as Pi tasks. No
  page-fetch tool exists in the chat page, so Live has none.

- Read-only tools run immediately. The engine/model download also has a one-click button in Live
  settings; the pinned engine release and model files are checked against their SHA-256 pins.
- `download_model`, `deploy_model`, `stop_engine`, `web_search`, agent tasks and agent/own-work
  approvals present an on-screen card. A card is answered by a click, by speech (the model calls
  `answer_confirm` only after speech that arrived after the card appeared and is not the model's own
  TTS echo), or by a typed yes/no in typing mode. Duplicate download calls reuse the active
  task/pending card. Long work returns a short tool result and reports completion with
  `input.standalone_event`.
- The deploy/start confirmation card shows the VRAM fit estimate and notes the model that will be
  stopped. Deploying a model ends the current voice call and can take the Pilot's engine offline;
  stopping the Pilot is either confirmed on the card or explicitly requested, and nothing else on
  the PC is unloaded automatically. The engine stays available for an active Pi task after the call
  ends until the last task finishes, and the visible Stop control remains available while it does.

## Verification

- `cargo test -p plinth-desktop --lib real::live::tests` — fake `/backend` server tests (init
  before WS, session.init, audio events with missing padding, tool_result/standalone_event,
  typing-mode event + silent unit + bounded nudges, q8 context ceilings and tier hints,
  strict args, single-card defaults, owned-process stop, barge-in expiry) plus hybrid tests with
  fake PolyStrata/omni processes (compiled from `tools/fake-live-hybrid-engine.rs` by `rustc`) covering
  budget formula, layout/model choice, startup order, readiness, failures, mutual kill, full
  start/WS/stop and pure-llama.cpp fallback when `strata-poly` is absent.
- `node --test crates/plinth-desktop/tools/test-live.mjs` (and the full `tools/test-*.mjs` suite);
  it includes `setup.rs` tests for step order, cancel/resume, reuse of verified existing files,
  free-space refusal and non-blocking Pi failure, plus UI tests for the one-click line, progress,
  cancel/resume, errors, both languages and catalogs.
- `node tools/proof-live-beta.mjs <outDir>` (from `crates/plinth-desktop`, with the demo backend and
  `tools/ui-in-edge.mjs`) renders the Live page, cards, conversation record, one-click setup states
  and chat voice input in Edge for layout/text/state screenshots and checks.
- `node tools/proof-live-setup-local.mjs <outDir>` (from `crates/plinth-desktop`, after
  `cargo build -p plinth-desktop --features custom-protocol`) drives the real installed UI in a
  WebView window against a local HTTP fake registry with tiny GGUF-model files: no request before
  the click, engine/local-Pi reuse, existing companion reuse, progress, leaving the page, cancel +
  Resumable Range and an unreachable-source error. It uses isolated data/library folders and no GPU.
- `node tools/proof-live-stage.mjs <outDir>` (from `crates/plinth-desktop`, same build) captures the
  real window stage at 1024x700, 1280x800, 1920x1080 and 720x400 narrow, in en light and zh-CN dark,
  for missing, downloading, paused, failed and ready; it asserts the orb is visible and centred for
  each state, the size line stays in view, and two frames one second apart differ (orb alive).
- Real-engine ignored tests (require `PLINTH_LIVE_ENGINE_DIR` and `PLINTH_LIVE_MODEL_DIR`; with the
  hybrid engine folder set the first runs FIT/PolyStrata end-to-end):
  `live_e2e_real_engine_voice_asks_hardware_tool_and_speaks_answer` and
  `live_e2e_real_engine_voice_asks_start_model_confirmation_then_starts`. They print per-unit
  `response.unit.metrics` wall-clock p50/p95 for measurement.

Not verified in this pilot: real microphone / echo / camera hardware, release engine-component
packaging, and LAN/remote access (out of scope).
