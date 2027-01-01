# Browser extension access card (#651 / #789)

Real screenshots of the Settings → Network → Browser extension access card in the built desktop app with an
isolated throw-away profile (`PLINTH_DATA_DIR`, `update_mode: remind`, no staged update), after saving a real
unpacked extension origin and write-only key through the card.

| Screenshot | Language / theme |
|---|---|
| `zh-CN-dark.png` | 简体中文, dark |
| `zh-CN-light.png` | 简体中文, light |
| `en-light.png` | English, light |

## Run the acceptance proof

The proof loads two real unpacked MV3 test extensions into Chromium with an isolated browser profile, finds
the extension IDs through `chrome://extensions` following the hint on the card, saves/revokes the origin and
key through the real card, and checks preflight, `GET /v1/models`, `POST /v1/chat/completions` (against a fake
OpenAI-compatible engine in the proof process), missing/wrong key, the second unlisted extension, a management
route, and revoke on isolated desktop and CLI Plinth gateways. It never uses the installed Plinth, its data or
the owner's browser profile.

```sh
cargo build -p plinth-desktop --features custom-protocol
cargo build -p plinth-cli
PLINTH_PLAYWRIGHT_FROM=<playwright-core/package.json> PLINTH_BROWSER=<Chromium or Edge executable> \
  node crates/plinth-desktop/tools/proof-extension-origin.mjs
```

Recorded run: Chromium 143.0.7499.4 (Playwright bundled `chromium-1200`), 30/30 checks passed (including the offline/occupied-port card state).
