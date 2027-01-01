# Web search settings dialog (real window)

Generated from the built app with `node crates/plinth-desktop/tools/shoot-web-search.mjs <output directory>` after
`cargo build -p plinth-desktop --features custom-protocol`. The real Tauri window and real Rust commands ran with an
isolated `PLINTH_DATA_DIR`, a throw-away library folder and an isolated credential prefix; no key was saved and the
owner's profile, library and credentials were not touched.

| file | language | theme | selection |
|---|---|---|---|
| web-search-dialog-zh-CN-auto-light.png | zh-CN | light | 自动（浏览器）, the default, no key field |
| web-search-dialog-zh-CN-light.png | zh-CN | light | Brave Search selected, one key field and its key link |
| web-search-dialog-zh-CN-dark.png | zh-CN | dark | Brave Search selected |
| web-search-dialog-en-auto-light.png | en | light | Auto (browser), the default, no key field |
| web-search-dialog-en-light.png | en | light | Brave Search selected |
| web-search-dialog-en-dark.png | en | dark | Brave Search selected |
