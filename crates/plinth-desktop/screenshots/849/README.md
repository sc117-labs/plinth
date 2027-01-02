# Issue #849 usability screenshots

Real desktop app (`cargo build -p plinth-desktop --features custom-protocol`), Chinese UI, dark and light,
1280x900 and 720x400, captured by `node tools/proof-849.mjs` through WebView2. All screenshots come from one
throw-away data root (`<work>/tmp/proof-849/profile`) and a throw-away library with a fake 4 KiB model and fake
engine builds named `v0.7.1` and `v0.12.0`; no real model library, GPU, network or installed Plinth data is used.
The profile sets `update_mode: remind` (the current build's non-automatic mode), an empty update endpoint and no
staged update (`<profile>/updates` does not exist); `update_status` reported `pending: null`. No real Basalt run is
attempted; the running instance uses the fake llama.cpp loopback server.

Screenshots:

- `instances-zh-dark.png`, `instances-zh-light.png`: instance rows with the pinned-build chip `固定 v0.7.1`,
  the `启动设置` and `切换到 v0.12.0` actions in the same right-aligned action area as start/stop/restart/logs,
  launch-override chips naming the model default (`模型默认 32768` / `模型默认未设置`), and the `follower` row
  following the active build.
- `launch-dialog-zh-dark.png`, `launch-dialog-zh-light.png`: per-field model default vs effective value, override
  chip, `使用模型默认值` only on overridden rows, explanatory lines and model-default source in the title's info
  popover, a single `关闭` in the footer, `全部使用模型默认值`, `保存修改`.
- `launch-reset-undo-zh-dark.png`: after resetting one field, the other explicit setting is untouched and Undo is
  offered.
- `instances-720x400-zh-dark.png`, `instances-720x400-zh-light.png`: the same rows at the minimum window, with all
  row action buttons sharing the same left edge.
- `launch-dialog-720x400-zh-dark.png`, `launch-dialog-720x400-zh-light.png`: the stacked dialog at 720x400.
- `workspace-running-zh-dark.png`, `workspace-running-zh-light.png`: the running run bar with `完整日志` and
  `导出诊断包`.
- `workspace-full-log-zh-dark.png`: the full-log dialog reading the run folder through the shared log reader.
- `diagnostics-preview-zh-dark.png`, `diagnostics-preview-zh-light.png`: local diagnostics preview (nothing saved
  before confirmation; keys, tokens and user paths redacted).
- `failed-instance-logs-zh-dark.png`, `failed-instance-logs-zh-light.png`: a failed instance's log card with the
  same full-log and diagnostics entries.
- `workspace-*-720x400-zh-*.png`: the running run bar at 720x400.
- `proof.txt`: the 38 acceptance checks that passed.
