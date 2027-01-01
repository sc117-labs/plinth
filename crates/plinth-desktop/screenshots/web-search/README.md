# Web search settings dialog (real window)

Generated from the built app with `node crates/plinth-desktop/tools/shoot-web-search.mjs <output directory>` after
`cargo build -p plinth-desktop --features custom-protocol`. The real Tauri window and real Rust commands ran with an
isolated `PLINTH_DATA_DIR`, a throw-away library folder and an isolated credential prefix; no key was saved and the
owner's profile, library and credentials were not touched.

Every state is captured in zh-CN and en, light and dark:

| selection | files |
|---|---|
| 自动（浏览器） / Auto (browser), the default, no key field | `web-search-dialog-{zh-CN,en}-auto-{light,dark}.png` |
| Brave Search selected, one key field and its key link | `web-search-dialog-{zh-CN,en}-brave-{light,dark}.png` |
| AnySearch selected, optional key field with the anonymous placeholder | `web-search-dialog-{zh-CN,en}-anysearch-{light,dark}.png` |
