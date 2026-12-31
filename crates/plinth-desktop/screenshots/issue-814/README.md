# Issue #814: installed release tag and base engine build on Engine updates

Screenshots and checks for the Engines page's **Engine updates** card after a PolyStrata update, against the UI's in-Edge
stand-in backend (`tools/ui-in-edge.mjs`); no app build, network, engine or library is used. Fixtures mirror #806:
PolyStrata is installed from `v0.2.20-poly.19` with base engine build `0.1.66+3232ad0b (cuda13)` and keeps the older
build for rollback; Strata shows the same two release/build version lines.

- `engines-814-zh-CN-light.png`, `engines-814-zh-CN-light-page.png`
- `engines-814-en-light.png`, `engines-814-en-light-page.png`
- `engines-814-zh-CN-dark.png`, `engines-814-zh-CN-dark-page.png`
- `engines-814-proof.txt`: checks from the run (18 passed)

Regenerate:

```sh
node crates/plinth-desktop/tools/shoot-engupd-814.mjs
```

`installed_release` comes from the build's own `plinth-build-manifest.json` or `plinth-update.json` when recorded;
`installed_release_recorded: false` marks a tag inferred only from the current pinned package (for old builds without
either record), and the card then shows the labelled base engine build alone. Strata has the same release-tag vs base
build split and uses the same rows; Basalt and llama.cpp already show one comparable build line.
