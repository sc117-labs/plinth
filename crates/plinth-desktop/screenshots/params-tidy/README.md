# Parameters screen tidy: before and after (every engine, both languages, narrow window, two long GPUs)

Evidence for the Parameters screen cleanup (`crates/plinth-desktop/ui/js/screens/params.js`). Made without an app
build, backend, engine, model file or user data: the real UI modules and stylesheets run in headless Edge against the
stub of `crates/plinth-desktop/tools/ui-in-edge.mjs` and the catalog/launch-file fixtures of
`crates/plinth-desktop/tools/params-tidy-fixture.mjs` (the shape `GET /params/catalog` answers, including the
unsupported entries the real backend still returns).

Regenerate (from `crates/plinth-desktop`; `PLINTH_PLAYWRIGHT_FROM` points at a `package.json` beside `playwright-core`):

```sh
PLINTH_PLAYWRIGHT_FROM=/path/to/package.json node tools/shoot-params-tidy.mjs screenshots/params-tidy/after --check
```

`before/` shows the page before the change (main at 79630606): every engine's unsupported controls were drawn disabled
with "this engine has no option for it", Basalt's cache precision carried the long explanation paragraphs, the GPU
checkbox labels split the already narrow column into two sub-columns, labels repeated their units, and the right-hand
"When changes apply" card only repeated itself when stopped.
`after/` shows the same fixtures after the change: only the options each engine takes are drawn, each option has a short
name and at most one short line, the rest of the details are in the existing info popover (context ceiling/default,
Basalt cache precision, context extension, launch command/vision preview), long lists are grouped under the existing
sections with the less common options folded under More options, repeated units are gone, the graphics-card rows use
the full column width, and the "When changes apply" card appears only while a model is running or another model holds
the engine.

| engine | language / theme | window | before | after |
|---|---|---|---|---|
| llama.cpp | zh-CN dark | 1280x900 | `before/llama_cpp-zh-dark.png` | `after/llama_cpp-zh-dark.png` |
| Strata (GGUF) | zh-CN dark | 1280x900 | `before/strata-zh-dark.png` | `after/strata-zh-dark.png` |
| PolyStrata | zh-CN dark | 1280x900 | `before/polystrata-zh-dark.png` | `after/polystrata-zh-dark.png` |
| Basalt | zh-CN dark | 1280x900 | `before/basalt-zh-dark.png` | `after/basalt-zh-dark.png` |
| Basalt-Ada | zh-CN dark | 1280x900 | `before/basalt_ada-zh-dark.png` | `after/basalt_ada-zh-dark.png` |
| NInfer | zh-CN dark | 1280x900 | `before/ninfer-zh-dark.png` | `after/ninfer-zh-dark.png` |
| KVMem | zh-CN dark | 1280x900 | `before/kvmem-zh-dark.png` | `after/kvmem-zh-dark.png` |
| llama.cpp | en light | 1280x900 | `before/llama_cpp-en-light.png` | `after/llama_cpp-en-light.png` |
| llama.cpp | zh-CN dark | 720x400 | `before/llama_cpp-720x400-zh-dark.png` | `after/llama_cpp-720x400-zh-dark.png` |
| Basalt, two long real GPU names | zh-CN dark | 1280x900 | n/a (after-only stress check) | `after/basalt-gpus-two-cards-zh-dark.png` |

`after/proof.txt` holds the checks from `--check` (131 passed): every engine shows only supported options, no unsupported
reason or note paragraphs, at most one short line under each option, aligned controls in a row, one label row height,
no horizontal overflow, layout audits clean, the self-repeating apply card absent while stopped, keyboard reaches every
visible control in order at 720x400 through real Tab presses, the save bar stays in the window, Basalt's cache details
sit in the info popover, and every engine's two-card GPU list with `NVIDIA GeForce RTX 5080 Laptop GPU` and
`NVIDIA GeForce RTX 4070 Laptop GPU` uses one column at the full column width with names wrapped in two lines and no
clipping.

What the screenshots do not cover: a real desktop build was not compiled and no real engine or model was started; the
fixture backend serves the UI-in-Edge stub only. The Node tests (`tools/test-params-tidy.mjs`, plus the existing
Parameters tests and `tools/test-*.mjs` in CI) cover saving kept values for unsupported options, the apply card absent
while stopped, repeated units, and the rendered HTML.
