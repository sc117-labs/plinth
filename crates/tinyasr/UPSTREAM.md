# TinyASR upstream pin

Source copied from https://github.com/dkaraush/tinyasr at commit
`c2e03f26442ab2e4b9e14c3919a85eede2f86d84` (Apache-2.0, see `LICENSE`). The only change is removing the
`[profile.release]` table from `Cargo.toml`, which Cargo ignores in a workspace member; the workspace root
controls release settings. The language packs are not bundled: they are downloaded on first use with pinned
SHA-256 in `crates/plinth-asr/src/packs.rs` from Hugging Face `TelegramMessenger/TinyASR` at revision
`0b8ad96c026b90e3d47e20fa2b3d7b0c87a68239`.
