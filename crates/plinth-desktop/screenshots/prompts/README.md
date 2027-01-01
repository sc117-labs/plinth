# Live and Pi Agent prompts

Real-window screenshots of the prompt picker and editor dialog in the built desktop app (`cargo build -p plinth-desktop --features custom-protocol`). Each language used a throw-away profile and library, a throw-away credential prefix, `update_mode=remind`, no pending update, and `PLINTH_CHECK_DELAY_SECS=99999`; the owner's profile, library and credentials were not touched.

## States

| File prefix | What it shows |
| --- | --- |
| `prompt-live-picker-*` | Live side panel (Settings sheet) with the Prompt section: one framed selector + pencil, no standing explanation text |
| `prompt-live-default-dialog-*` | The view-only Plinth default prompt with Name and Prompt read-only, Copy as new prompt and Close (no Save or Delete) |
| `prompt-pi-picker-*` | Chat page in Pi Agent mode with the Prompt selector and pencil beside the mode controls |
| `prompt-pi-edit-dialog-*` | A selected custom prompt opened from the Pi picker, with Delete, Cancel and Save |

Each state is captured in Chinese (`zh-CN`) and English (`en`), in light and dark themes: 16 PNGs, 1280×800.

The picker and dialog labels follow the UI language. Custom prompt names and text are user content (the screenshots use "Sea Captain"/"海盗船长"). The built-in default prompt text shown in both UI languages is the model instruction (Chinese, matching the existing Live prompt), while the fixed safety/tool rules are appended in code and never exposed in the editor.

## Regenerating

From `crates/plinth-desktop`:

```sh
PLINTH_PLAYWRIGHT_FROM=<path to package.json next to node_modules/playwright-core> \
  node tools/shoot-prompts.mjs screenshots/prompts
```

The script also asserts the real interactions: default view-only + Copy, creating/renaming/deleting a custom prompt (shared with the Chat assistants file), selection saved per mode, over-limit shows only the short `Up to 4000 characters` / `最多 4000 个字符` message and disables Save, deleting a selected prompt falls back to the Plinth default in both modes, and no page errors. 68 checks passed for the two languages.
