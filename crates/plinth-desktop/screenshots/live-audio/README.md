# Live audio devices and echo guard — screenshots

- `01`–`15`: Edge (the WebView2 engine) running the real `ui/` against a stand-in backend and fake
  MediaDevices/Web Audio (`node tools/proof-live-audio.mjs screenshots/live-audio`). Covers the idle
  panel in en/light and zh-CN/dark, the narrow 720x400 window in idle and in-call (en and zh:
  `05`, `11`, `13`, `14`), speakers + built-in microphone without a real leak showing no dot or
  status row (and headset/headphones likewise unmarked), in-call switching, device loss fallback and
  restoration, two endpoints sharing one name
  (`12-idle-duplicate-names-en-light.png`), and the other Live popovers/sheets at 720x400
  (`15-popover-sheet-narrow-en-light.png`). Narrow shots show the whole inset focus ring on the
  focused control.
- `window-*`: the built desktop app in its real WebView2 window with an isolated profile
  (`update_mode=remind`, no pending update) and fake media devices, after first probing the real
  WebView2 audio capabilities (`AudioContext.setSinkId`, getUserMedia echoCancellation settings);
  see `node tools/proof-live-audio-window.mjs screenshots/live-audio`. Includes native window
  resizes to the 720x400 client-area minimum in-call and idle, en and zh
  (`window-incall-narrow-*`, `window-idle-narrow-*`), where the in-call overflow keeps its
  always-visible scrollbar and the inset focus ring is whole.
- Real speaker echo was not produced on the author machine because it has no active
  microphone/speaker pair (only an unused SPDIF render endpoint is active); software echo
  cancellation and detection are covered with synthetic delayed/echoed audio in
  `node --test tools/test-live-audio.mjs`. Run the laptop steps in the pull request description to
  check real acoustic leakage.
