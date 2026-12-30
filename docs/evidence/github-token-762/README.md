# Optional GitHub token for engine updates (issue #762)

Screenshots from the demo backend, Chinese and English, with fake values only:

- `settings-github-token-empty-zh-CN.png`, `settings-github-token-empty-en.png`: the unsaved field, source line, helper hint, create-token link and test button.
- `settings-github-token-saved-zh-CN.png`, `settings-github-token-saved-en.png`: a saved token (masked), Replace/Remove/Test, and the `/rate_limit` result showing remaining requests, limit, reset time and source.
- `settings-engine-rate-limit-zh-CN.png`, `settings-engine-rate-limit-en.png`: the engine update card's rate-limit notice with its reset time and the add-token entry.

Reproduce:

```sh
cd crates/plinth-desktop
cargo build -p plinth-desktop --features "custom-protocol mock-backend"
node tools/shoot-github-token.mjs ../../../docs/evidence/github-token-762
```

The real-backend proof (isolated Windows Credential Manager target, fake tokens only, no network request)
is `crates/plinth-desktop/tools/proof-github-token.mjs`:

```sh
cargo build -p plinth-desktop --features custom-protocol
node tools/proof-github-token.mjs
```

It covers saving, replacing and removing a token through the page, `settings_get` never returning the value,
the credential living only at `<isolated prefix>/secret/github_token` (separate from the Star sign-in target),
no token in written files, the log or the diagnostics zip, the saved token winning over `GITHUB_TOKEN`/`GH_TOKEN`,
and removing it returning the source to the environment variable. 22 checks passed.
