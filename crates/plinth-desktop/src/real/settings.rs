//! Settings: the runtime crate owns `settings.json`; desktop-only preferences (theme, tutorial progress, current
//! model, saved parameter sets) live next to it in `desktop-ui.json`.

use super::{
    errors::{err, from_runtime},
    state::App,
    storage,
};
use plinth_core::msg::Code;
use serde_json::{json, Map, Value};
use std::{path::PathBuf, sync::Arc};

/// Where settings live: the folder the command line uses too (`plinth_runtime::settings::data_dir`): `PLINTH_DATA_DIR` for a
/// throw-away profile, otherwise `%APPDATA%\Plinth`.
pub fn data_dir() -> PathBuf {
    plinth_runtime::settings::data_dir().unwrap_or_else(|_| PathBuf::from(".").join("Plinth"))
}

pub fn ui_defaults() -> Value {
    json!({
        "theme": "system", "ui_language": "system", "onboarding": { "done": false, "step": 0, "choices": {} },
        // updates and feedback (release plan items 4, 6 and 7)
        // The repository, update address and client id are empty here: empty falls back to the build configuration (crate::release).
        "update_mode": "auto", "update_endpoint": "", "update_package_base": "",
        // Ordered user mirrors, before the GitHub release asset and the signed Pages copy. An entry is a manifest URL or
        // `{ "label", "manifest", "package_base" }`; the package base is the explicit `<base>/<official url>` mirror shape.
        "update_sources": [],
        "feedback_repo": "", "hf_discussion_repo": super::feedback::DEFAULT_HF_REPO,
        "github_client_id": "", "github_api_base": "https://api.github.com", "github_login_base": "https://github.com",
        // everyday behaviour
        "close_to_tray": true, "auto_load_last": false, "notifications": true, "hf_update_check": true,
        // Pi Agent: full access is never the default for a new conversation unless the person opted in; the warning
        // acknowledgement remembers that the one-time explanation was already confirmed.
        "pi_full_default": false, "pi_full_ack": false,
    })
}

pub fn load_ui(path: &std::path::Path) -> Value {
    match std::fs::read(path) {
        Ok(bytes) => load_ui_from_bytes(&bytes),
        Err(_) => load_ui_from_bytes(&[]),
    }
}

/// The preference object for bytes read from disk (defaults overlaid with the saved object).
pub(crate) fn load_ui_from_bytes(bytes: &[u8]) -> Value {
    let mut base = ui_defaults();
    if !bytes.is_empty() {
        if let Ok(Value::Object(saved)) = serde_json::from_slice::<Value>(bytes) {
            for (k, v) in saved {
                base[k] = v;
            }
        }
    }
    // Basalt has no switch any more. A file written by an older build still loads; the old key is dropped and ignored.
    if let Value::Object(m) = &mut base {
        m.remove("experimental_basalt");
    }
    base
}

fn merge(a: &mut Value, b: &Value) {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            for (k, v) in y {
                merge(x.entry(k.clone()).or_insert(Value::Null), v);
            }
        }
        (a, b) => *a = b.clone(),
    }
}

/// Apply one settings patch to the desktop preferences. Every key keeps the recursive merge (tutorial
/// progress and lists are written in parts), except `current_model`: it names one selection, so a new
/// object replaces the old one instead of inheriting the fields this selection does not name. Without
/// that, choosing `main` after a pinned commit kept the commit's `revision` (and its network pin and
/// source), and the next start restored the wrong model. Null or an empty object clears the selection.
fn apply_ui_patch(ui: &mut Value, patch: &Map<String, Value>) {
    let Value::Object(base) = ui else {
        merge(ui, &Value::Object(patch.clone()));
        return;
    };
    for (k, v) in patch {
        if k == "current_model" {
            if matches!(v, Value::Object(m) if !m.is_empty()) {
                base.insert(k.clone(), v.clone());
            } else {
                base.remove(k);
            }
        } else {
            merge(base.entry(k.clone()).or_insert(Value::Null), v);
        }
    }
}

/// The parameter set the old tuning surface saved for one file (`settings.presets`), as the Studio's Start
/// passes it. `Value::Null` when the person never saved one, so a start with no save keeps Plinth's own
/// defaults for this PC and engine. The lookup is exact: the selection's own repository and file, never
/// another file of the same row, another version's folder or another model.
pub fn preset_for(ui: &Value, repo: &str, file: &str) -> Value {
    if repo.is_empty() || file.is_empty() {
        return Value::Null;
    }
    ui.get("presets")
        .and_then(|p| p.get(repo))
        .and_then(|p| p.get(file))
        .cloned()
        .unwrap_or(Value::Null)
}

/// [`preset_for`] from this app's desktop preferences: the same map the Studio's Start reads, so a set saved
/// before download is the one the Prepare page's own start uses too.
pub fn saved_preset(app: &App, repo: &str, file: &str) -> Value {
    let ui = app.ui.lock().unwrap();
    preset_for(&ui, repo, file)
}

/// Everything the UI reads, in one object.
pub async fn get(app: &Arc<App>) -> Value {
    let s = app.settings();
    let explicit = s.active_library.is_some();
    let root = app.library_root().await;
    let mut out = match app.ui.lock().unwrap().clone() {
        Value::Object(m) => m,
        _ => Map::new(),
    };
    // The effective root, as an absolute resolved folder: the storage card shows the path the person will find in
    // Explorer, not the spelling it happens to be stored under (#126). The stored spelling stays in settings.json and in
    // `library_roots`.
    out.insert("library_root".into(), json!(plinth_runtime::library::resolved_display(&root).to_string_lossy()));
    out.insert("library_root_chosen".into(), json!(explicit));
    out.insert("library_roots".into(), json!(s.library_roots.iter().map(|p| p.to_string_lossy().to_string()).collect::<Vec<_>>()));
    // The storage card (issue #125): every known root with its free space, the move running now, and whether
    // PLINTH_DATA_DIR is what decides the settings folder.
    out.insert("library_roots_info".into(), storage::roots_view(&s, &root));
    out.insert("library_move".into(), storage::move_status());
    out.insert("data_dir_env".into(), json!(std::env::var_os("PLINTH_DATA_DIR").is_some()));
    out.insert("endpoints".into(), json!(s.endpoints));
    // The engine mirrors (0.1.8 network UX): the list the installer and the update check really use, so the settings
    // screen can show and reorder it instead of leaving it to a hand-edited settings.json (audit U2).
    out.insert("github_mirrors".into(), json!(s.github_mirrors));
    // Where the order above came from: the build's defaults, a suggestion the person applied, or a hand edit.
    out.insert("network_source".into(), json!(s.network_source.as_str()));
    // The download source order and the ModelScope bases (issue #80): the plan the downloader will
    // walk, named base by base, so the settings screen and the prepare page show the same order the
    // download will try. `modelscope_token_set` is a flag only — the value never leaves the store.
    out.insert("modelscope_endpoints".into(), json!(s.modelscope_endpoints));
    out.insert("smart_source".into(), json!(s.smart_source));
    out.insert("source_order".into(), json!(s.source_order.as_str()));
    out.insert("source_plan".into(), json!(s.source_plan().iter().map(|e| json!({ "kind": e.kind.as_str(), "endpoint": e.endpoint })).collect::<Vec<_>>()));
    out.insert("modelscope_token_set".into(), json!(s.modelscope_token.is_some()));
    // Explicit external inference service registrations: protocol, canonical base and derived list address. These
    // are metadata only (never local instances, never contacted or given a key), so returning them reveals nothing.
    out.insert("external_services".into(), json!(s.external_service_descriptions()));
    out.insert("chat".into(), json!(s.chat));
    // The unified API's own settings: reading them back is what keeps the "no thinking by default" switch checked after
    // a save (issue #211). No secret lives here, so the whole object is safe to return.
    out.insert("api".into(), json!(s.api));
    out.insert("downloads".into(), json!(s.downloads));
    out.insert("proxy".into(), json!(s.proxy.clone().unwrap_or_default()));
    // The GitHub token's status only: whether one is saved, which source is active and whether this system can
    // save one. The value never leaves the credential store and is never part of this answer.
    out.insert("github_token".into(), json!(plinth_runtime::github_token::status()));
    out.insert("token_set".into(), json!(s.hf_token.is_some()));
    out.insert("gateway_port".into(), json!(s.gateway_port));
    out.insert("language".into(), json!(s.language));
    out.insert("ui_language_effective".into(), json!(crate::i18n::lang()));
    out.insert("telemetry".into(), json!(false));
    out.insert("autostart".into(), json!(super::lifecycle::autostart_get()));
    out.insert("version".into(), json!(env!("CARGO_PKG_VERSION")));
    out.insert("speed_limit_supported".into(), json!(false));
    out.insert("max_new_bytes".into(), json!(super::guard::max_new_bytes()));
    // Windows' application control policy (issue #172): whether this PC's Smart App Control would refuse the unsigned engine
    // binaries, so the prepare page and the engine card can say so before a start is attempted. Read once per process; a
    // probe that cannot tell reports `unknown` and the UI then says nothing.
    let app_control = plinth_engines::appcontrol::smart_app_control();
    out.insert("app_control".into(), json!({ "state": app_control.as_str(), "blocks_unsigned": app_control.blocks_unsigned() }));
    // The engine and conversion numbers a person can raise: 0 is Plinth's own default.
    out.insert("conversion_working_set_mib".into(), json!(s.conversion_working_set_mib));
    out.insert("conversion_private_mib".into(), json!(s.conversion_private_mib));
    out.insert("engine_ready_timeout_secs".into(), json!(s.engine_ready_timeout_secs));
    out.insert("data_dir".into(), json!(app.store.path().parent().map(|p| p.to_string_lossy().to_string()).unwrap_or_default()));
    Value::Object(out)
}

/// Takes the language from the setting and words the tray again.
pub fn apply_language(app: &App, h: &tauri::AppHandle) {
    let setting = app.ui.lock().unwrap().get("ui_language").and_then(|v| v.as_str()).unwrap_or("system").to_string();
    crate::i18n::set_from_setting(&setting);
    crate::refresh_tray_menu(h);
    app.emit_instance(h);
}

/// A MiB setting from the UI: a number (or a number in a string), 0 or more; the range rules are in `Settings::validate`.
fn mib(v: &Value) -> Result<u32, String> {
    let n = match v {
        Value::Number(n) => n.as_u64(),
        Value::String(t) if t.trim().is_empty() => Some(0),
        Value::String(t) => t.trim().parse::<u64>().ok(),
        _ => None,
    }
    .ok_or_else(|| err(Code::SettingsBadFormat, &[]))?;
    u32::try_from(n).map_err(|_| err(Code::SettingsBadFormat, &[]))
}

/// Apply a patch. Runtime keys go to `settings.json`, the rest to the desktop file.
pub async fn set(app: &Arc<App>, patch: Value) -> Result<Value, String> {
    let Value::Object(map) = patch else { return Err(err(Code::SettingsBadFormat, &[])) };
    // The legacy patch path also changes the active root, without going
    // through Storage. Acquire in the same order as the storage commands.
    let _audio = if map.contains_key("library_root") {
        Some(super::audio_hosts::begin_audio_library_change(app).await
            .ok_or_else(|| err(Code::LibMoveBlockedRunning, &[]))?)
    } else {
        None
    };
    // From reading to publishing, so a change here cannot overwrite a remote-access change made at the same time.
    let _gate = app.settings_gate.lock().await;
    // A library change commits under the short switch guard so it cannot land between a start's
    // final approval check and the stop of the healthy current backend. Order: settings_gate -> library_switch.
    let _library_gate = if map.contains_key("library_root") { Some(app.library_switch.lock().await) } else { None };
    let mut s = app.settings();
    let before = s.clone();
    let mut ui_patch = Map::new();
    let mut net_changed = false;
    let mut library_changed = false;
    // A change to the order itself marks it as the person's own, unless this same patch also says where it came
    // from (the network check's "use the suggested order" sends `network_source: detected` in one patch).
    let mut source_changed = false;
    let mut source_given = false;
    for (k, v) in map {
        match k.as_str() {
            "library_root" => {
                let p = PathBuf::from(v.as_str().unwrap_or("").trim());
                if p.as_os_str().is_empty() {
                    return Err(err(Code::SettingsNoLocation, &[]));
                }
                // Creates the folder layout now so a bad location is reported here, not in the middle of a download.
                plinth_runtime::Library::open(&p).map_err(|e| from_runtime(&e).plain())?;
                s.active_library = Some(p);
                library_changed = true;
            }
            "endpoints" => {
                s.endpoints = match &v {
                    Value::Array(a) => a.iter().filter_map(|x| x.as_str().map(|t| t.trim().to_string())).filter(|t| !t.is_empty()).collect(),
                    Value::String(t) => t.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect(),
                    _ => return Err(err(Code::SettingsBadSources, &[])),
                };
                net_changed = true;
                source_changed = true;
            }
            // The engine mirrors, in the order they are tried (0.1.8, audit U2). Same shapes as the model endpoints;
            // an empty list is "no mirror", which `PLINTH_NO_MIRROR` also means. `Settings::validate` checks the
            // addresses, so a typo is refused here rather than at the first install.
            "github_mirrors" => {
                s.github_mirrors = match &v {
                    Value::Array(a) => a.iter().filter_map(|x| x.as_str().map(|t| t.trim().to_string())).filter(|t| !t.is_empty()).collect(),
                    Value::String(t) => t.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect(),
                    _ => return Err(err(Code::SettingsBadSources, &[])),
                };
                net_changed = true;
                source_changed = true;
            }
            // Where the order came from. Only the three words are accepted, so a typo cannot turn into "manual"
            // silently; an explicit word here is what keeps a recommended order from being relabelled as hand-typed.
            "network_source" => {
                let word = v.as_str().unwrap_or("").trim();
                let source = plinth_runtime::netdiag::NetworkSource::parse(word);
                if source.as_str() != word {
                    return Err(err(Code::SettingsBadFormat, &[]));
                }
                s.network_source = source;
                source_given = true;
            }
            // ModelScope bases (issue #80): same shapes as `endpoints`. An empty list is "no base
            // configured" — `validate`/`source_plan` stand the official base in when the chosen order
            // names ModelScope, so clearing the field does not silently change the order's meaning.
            "modelscope_endpoints" => {
                s.modelscope_endpoints = match &v {
                    Value::Array(a) => a.iter().filter_map(|x| x.as_str().map(|t| t.trim().to_string())).filter(|t| !t.is_empty()).collect(),
                    Value::String(t) => t.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect(),
                    _ => return Err(err(Code::SettingsBadSources, &[])),
                };
                net_changed = true;
                source_changed = true;
            }
            // Explicit external inference service addresses: protocol plus canonical API base only. Parsed strictly
            // (no extra key-like fields) and validated by Settings::validate; no network, probing or key handling.
            "external_services" => {
                s.external_services = serde_json::from_value::<Vec<plinth_runtime::settings::ExternalService>>(v.clone())
                    .map_err(|_| err(Code::SettingsInvalid, &[("detail", json!("external_services must be a list of {protocol, baseUrl} entries"))]))?;
            }
            "smart_source" => s.smart_source = v.as_bool().ok_or_else(|| err(Code::SettingsBadFormat, &[]))?,
            // Which sources a download may use, in which order (issue #80). Anything unrecognised is
            // refused here rather than stored: a typo must not quietly become "Hugging Face only" when
            // the person asked for ModelScope first.
            "source_order" => {
                let word = v.as_str().unwrap_or("").trim();
                let order = plinth_runtime::download::source::SourceOrder::parse(word);
                if order.as_str() != word {
                    return Err(err(Code::SettingsBadFormat, &[]));
                }
                s.source_order = order;
                net_changed = true;
                source_changed = true;
            }
            "proxy" => {
                s.proxy = v.as_str().map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
                net_changed = true;
            }
            // The chat's own settings: a reply length (empty = no limit from Plinth) and the thinking switch (empty = the model decides).
            "chat" => {
                s.chat = serde_json::from_value(v).map_err(|_| err(Code::SettingsBadFormat, &[]))?;
            }
            "pi_full_default" | "pi_full_ack" => {
                let on = v.as_bool().ok_or_else(|| err(Code::SettingsBadFormat, &[]))?;
                ui_patch.insert(k, json!(on));
            }
            // The unified API for outside clients: "an unasked request gets no thinking" (off by default)
            // and the one exact browser-extension origin (absent/null/empty clears it). Merge
            // so a patch for one api field does not wipe the other.
            "api" => {
                let Value::Object(m) = &v else { return Err(err(Code::SettingsBadFormat, &[])); };
                let mut api = s.api.clone();
                if let Some(t) = m.get("thinking_off_by_default") {
                    api.thinking_off_by_default = t.as_bool().ok_or_else(|| err(Code::SettingsBadFormat, &[]))?;
                }
                if let Some(o) = m.get("extension_origin") {
                    api.extension_origin = match o {
                        Value::Null => None,
                        Value::String(text) => {
                            let text = text.trim();
                            (!text.is_empty()).then(|| text.to_string())
                        }
                        _ => return Err(err(Code::SettingsBadFormat, &[])),
                    };
                }
                s.api = api;
            }
            // How much of the line the downloader uses. Empty fields keep the defaults (2 files, 4 range requests).
            "downloads" => {
                s.downloads = serde_json::from_value(v).map_err(|_| err(Code::SettingsBadFormat, &[]))?;
                net_changed = true;
            }
            "token" | "hf_token" => {
                s.hf_token = v.as_str().map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
                net_changed = true;
            }
            "modelscope_token" => {
                s.modelscope_token = v.as_str().map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
                net_changed = true;
            }
            "gateway_port" => {
                let n = v.as_u64().filter(|n| (1024..=65535).contains(n)).ok_or_else(|| err(Code::SettingsBadPort, &[]))?;
                s.gateway_port = n as u16;
            }
            // 0 is "Plinth's default"; a real value is checked where every settings file is checked (Settings::validate).
            "conversion_working_set_mib" => s.conversion_working_set_mib = mib(&v)?,
            "conversion_private_mib" => s.conversion_private_mib = mib(&v)?,
            "engine_ready_timeout_secs" => {
                let n = v.as_u64().unwrap_or(u64::MAX);
                if n != 0 && !(30..=86_400).contains(&n) {
                    return Err(err(Code::SettingsBadFormat, &[]));
                }
                s.engine_ready_timeout_secs = n as u32;
            }
            "language" => s.language = v.as_str().unwrap_or("zh-CN").to_string(),
            // The language of the interface: `system`, `zh-CN` or `en`. It applies at once, also to the tray menu.
            "ui_language" => {
                let l = v.as_str().unwrap_or("");
                if !matches!(l, "system" | "zh-CN" | "en") {
                    return Err(err(Code::SettingsBadLanguage, &[]));
                }
                ui_patch.insert(k, v);
            }
            "autostart" => super::lifecycle::autostart_set(v.as_bool().unwrap_or(false))?,
            // The engine a load starts with when the request or the model names none (the `/admin` page's engine picker
            // offers it). It is a preference, not a per-model binding: a model's own profile still decides.
            "default_engine" => {
                let id = v.as_str().unwrap_or("");
                if !plinth_engines::types::EngineId::ALL.iter().any(|e| e.as_str() == id) {
                    return Err(err(Code::SettingsBadFormat, &[]));
                }
                ui_patch.insert(k, v);
            }
            "update_mode" => {
                if !matches!(v.as_str(), Some("auto" | "remind")) {
                    return Err(err(Code::SettingsBadUpdateMode, &[]));
                }
                ui_patch.insert(k, v);
            }
            "update_endpoint" => {
                super::updater::validate_endpoint(v.as_str().unwrap_or(""))?;
                ui_patch.insert(k, json!(v.as_str().unwrap_or("").trim()));
            }
            // The ordered mirrors (a URL or `{ manifest, package_base, label }`). Parsed and validated here, then stored
            // canonically so a hand-edited settings file and the UI agree on the shape.
            "update_sources" => {
                let sources = plinth_core::appupdate::trust::sources_from_json(&v).map_err(|_| err(Code::SettingsBadSources, &[]))?;
                for s in &sources {
                    if !super::urlcheck::https_or_loopback_http(&s.manifest_url) {
                        return Err(err(Code::SettingsBadSources, &[]));
                    }
                }
                let stored: Vec<Value> = sources
                    .iter()
                    .map(|s| json!({ "label": s.label, "manifest": s.manifest_url, "package_base": s.package_base }))
                    .collect();
                ui_patch.insert(k, Value::Array(stored));
            }
            // One package mirror applied to whichever source served the manifest. The explicit `<base>/<official url>`
            // shape; empty means "download from the GitHub release asset".
            "update_package_base" => {
                let b = v.as_str().unwrap_or("").trim();
                if b.is_empty() {
                    ui_patch.insert(k, json!(""));
                } else {
                    let normalized = plinth_core::appupdate::trust::parse_package_base(b).map_err(|_| err(Code::SettingsBadSources, &[]))?;
                    ui_patch.insert(k, json!(normalized));
                }
            }
            // The sign-in token is sent to these addresses: https anywhere, plain http only to this machine (tests).
            "github_api_base" | "github_login_base" => {
                let u = v.as_str().unwrap_or("").trim().trim_end_matches('/').to_string();
                if !u.is_empty() && !super::feedback::url_allowed(&u) {
                    return Err(err(Code::SettingsBadGithubUrl, &[]));
                }
                ui_patch.insert(k, json!(u));
            }            "feedback_repo" | "hf_discussion_repo" => {
                let r = v.as_str().unwrap_or("").trim().to_string();
                if !r.is_empty() && !super::feedback::valid_repo(&r) {
                    return Err(err(Code::SettingsBadRepo, &[]));
                }
                ui_patch.insert(k, json!(r));
            }
            "version" | "speed_limit_supported" | "max_new_bytes" => {}
            // Read-only or derived: ignore silently so the UI can send back what it got.
            "token_set" | "modelscope_token_set" | "github_token" | "source_plan" | "library_root_chosen" | "library_roots" | "library_roots_info"
            | "library_move" | "telemetry" | "data_dir" | "data_dir_env" | "app_control" => {}
            _ => {
                ui_patch.insert(k, v);
            }
        }
    }
    if source_changed && !source_given {
        s.smart_source = false;
        // A reordered or retyped list is the person's own choice from here on; a later check may suggest something
        // else, but it is never applied over this.
        s.network_source = plinth_runtime::netdiag::NetworkSource::Manual;
    }
    s.validate().map_err(|e| from_runtime(&e).plain())?;
    super::diag::track_secrets(&s);
    // The commit is one synchronous block: the desktop file is written first, its previous bytes are kept
    // under the same lock, and only a runtime save that succeeds publishes either side. A patch can carry
    // both sides (`/admin` sends the library and the update mode in one POST), so an unwritable desktop
    // file must leave `settings.json` and memory exactly as they were.
    let extension_changed = s.api.extension_origin != before.api.extension_origin;
    let committed: Result<(), String> = {
        let ui_commit = if ui_patch.is_empty() {
            None
        } else {
            let g = app.ui.lock().unwrap();
            let mut next = g.clone();
            apply_ui_patch(&mut next, &ui_patch);
            let write = match app.write_ui_commit(&next) {
                Ok(write) => write,
                Err(e) => return Err(err(Code::SettingsNotSaved, &[("detail", json!(e.to_string()))])),
            };
            Some((g, write))
        };
        if let Err(e) = app.store.save(&s) {
            // The runtime half did not commit. Undo the desktop file only when there is one to undo; the
            // rollback checks the written identity under the file lock and merges with a concurrent CLI
            // write instead of blindly restoring stale bytes. If the undo fails too, say both things.
            if let Some((g, write)) = &ui_commit {
                if let Err(restore) = app.restore_ui_if_unchanged_with_memory(&write.before, Some(&write.written), &**g) {
                    return Err(err(
                        Code::SettingsNotSaved,
                        &[("detail", json!(format!("the settings were not saved ({e}); the previous desktop-ui.json could not be restored: {restore}")))],
                    ));
                }
            }
            return Err(from_runtime(&e).plain());
        }
        *app.settings.lock().unwrap() = s;
        if net_changed {
            app.drop_hub_client();
        }
        if let Some((mut g, write)) = ui_commit {
            *g = write.merged;
        }
        Ok(())
    };
    committed?;
    if extension_changed {
        let after = app.settings();
        super::remote::apply_extension_security(app, &before, &after).await?;
    }
    drop(_library_gate);
    if library_changed {
        let root = app.library_root().await;
        super::pi::refresh_pi_executable_for_library(app, &root).await;
    }
    Ok(get(app).await)
}

/// The language is set before the tray and the first notification are worded.
pub fn apply_language_at_start(app: &App) {
    let setting = app.ui.lock().unwrap().get("ui_language").and_then(|v| v.as_str()).unwrap_or("system").to_string();
    crate::i18n::set_from_setting(&setting);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The saved parameter set of one file is read by its own repo and file only: the Studio's Start and the
    /// Prepare page's start read the same map, and neither borrows another file's or another model's numbers.
    #[test]
    fn a_saved_preset_is_read_by_its_own_repo_and_file_only() {
        let ui = json!({
            "presets": {
                "acme/twin": {
                    "model-Q4_K_M.gguf": { "ctx": 6144, "ngl": 99 },
                    "other.gguf": { "ctx": 2048 },
                },
                "acme/other": { "model-Q4_K_M.gguf": { "ctx": 9216 } },
            }
        });
        assert_eq!(preset_for(&ui, "acme/twin", "model-Q4_K_M.gguf")["ctx"], json!(6144));
        assert_eq!(preset_for(&ui, "acme/twin", "other.gguf")["ctx"], json!(2048));
        // the same file name in another repository is another model's set
        assert_eq!(preset_for(&ui, "acme/other", "model-Q4_K_M.gguf")["ctx"], json!(9216));
        assert_eq!(preset_for(&ui, "acme/twin", "model-Q4_K_S.gguf"), Value::Null);
        assert_eq!(preset_for(&ui, "acme/third", "model-Q4_K_M.gguf"), Value::Null);
        assert_eq!(preset_for(&ui, "", "model-Q4_K_M.gguf"), Value::Null);
        assert_eq!(preset_for(&ui, "acme/twin", ""), Value::Null);
        // a file written by an older build with no presets at all is no save, not a panic
        assert_eq!(preset_for(&json!({}), "acme/twin", "model-Q4_K_M.gguf"), Value::Null);
        assert_eq!(preset_for(&Value::Null, "acme/twin", "model-Q4_K_M.gguf"), Value::Null);
    }

    #[test]
    fn an_old_settings_file_with_the_basalt_switch_still_loads_and_the_key_is_ignored() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("desktop-ui.json");
        std::fs::write(&p, r#"{"theme":"dark","experimental_basalt":true,"hf_update_check":false}"#).unwrap();
        let ui = load_ui(&p);
        assert_eq!(ui["theme"], "dark");
        assert_eq!(ui["hf_update_check"], false);
        assert!(ui.get("experimental_basalt").is_none(), "the switch key is dropped, not read: {ui}");
        // a file that does not hold a key still gets the default
        assert_eq!(ui["close_to_tray"], true);
        // and a settings file of the runtime crate (settings.json) ignores the key on its own: `Settings` has no such field
        // and serde's default is to ignore unknown keys, so an old file keeps loading. The desktop file is where it lived.
    }

    #[tokio::test]
    async fn smart_source_opt_in_preserves_order_and_manual_edits_turn_it_off() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let app = Arc::new(App::for_test(d.path()));
        app.settings.lock().unwrap().active_library = Some(d.path().join("lib"));
        let before = get(&app).await;
        assert_eq!(before["smart_source"], false);
        assert!(set(&app, json!({ "smart_source": "true" })).await.is_err());
        let saved = set(&app, json!({ "smart_source": true })).await.unwrap();
        assert_eq!(saved["smart_source"], true);
        for key in ["source_plan", "source_order", "network_source", "proxy"] {
            assert_eq!(saved[key], before[key]);
        }
        let edited = set(&app, json!({ "endpoints": ["https://example.org"] })).await.unwrap();
        assert_eq!(edited["smart_source"], false);
        assert_eq!(edited["network_source"], "manual");
    }

    #[tokio::test]
    async fn api_extension_origin_patches_merge_with_thinking_and_clear_to_none() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let app = Arc::new(App::for_test(d.path()));
        app.settings.lock().unwrap().active_library = Some(d.path().join("lib"));
        const ORIGIN: &str = "chrome-extension://abcdefghijklmnopabcdefghijklmnop";

        let saved = set(&app, json!({ "api": { "extension_origin": ORIGIN } })).await.unwrap();
        assert_eq!(saved["api"]["extension_origin"], ORIGIN);
        // A later patch for the other api field must not wipe the extension origin.
        let saved = set(&app, json!({ "api": { "thinking_off_by_default": true } })).await.unwrap();
        assert_eq!(saved["api"]["extension_origin"], ORIGIN);
        assert_eq!(saved["api"]["thinking_off_by_default"], true);
        assert_eq!(app.store.load().unwrap().api.extension_origin.as_deref(), Some(ORIGIN));

        // Clearing with null removes it from the answer and the store (default deny again).
        let saved = set(&app, json!({ "api": { "extension_origin": null } })).await.unwrap();
        assert!(saved["api"].get("extension_origin").is_none());
        assert_eq!(app.store.load().unwrap().api.extension_origin, None);

        // An invalid origin is refused and leaves the stored selection unset.
        assert!(set(&app, json!({ "api": { "extension_origin": "chrome-extension://bad" } })).await.is_err());
        assert_eq!(app.settings().api.extension_origin, None);
    }

    /// Issue #211: `set` stores `api` and answers with `get`, so `get` must return it. Without it the "no thinking by default"
    /// checkbox re-rendered unchecked after every save even though settings.json held `true`.
    #[tokio::test]
    async fn saving_the_api_thinking_switch_returns_it_and_a_later_read_keeps_it() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let app = Arc::new(App::for_test(d.path()));
        // Answer the library question from the setting, so `get` does not probe this machine's hardware.
        app.settings.lock().unwrap().active_library = Some(d.path().join("lib"));

        let saved = set(&app, json!({ "api": { "thinking_off_by_default": true } })).await.expect("the switch saves");
        assert_eq!(saved["api"]["thinking_off_by_default"], true, "the save's own answer carries the switch: {saved}");

        let read = get(&app).await;
        assert_eq!(read["api"]["thinking_off_by_default"], true, "a following read carries it too: {read}");

        // And the answer comes from what was written, not from a patched reply: the stored settings agree.
        let stored = app.store.load().expect("the saved file loads");
        assert!(stored.api.thinking_off_by_default);
    }

    /// The tutorial's record is additive (0.1.9): a later patch adds the flags it owns and never drops the model
    /// choice an earlier step saved. The UI sends only the patch, so this is the merge `settings::set` has to do.
    #[tokio::test]
    async fn tutorial_progress_is_additive_and_keeps_the_chosen_model() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let app = Arc::new(App::for_test(d.path()));
        app.settings.lock().unwrap().active_library = Some(d.path().join("lib"));

        // A first run picked a model and stopped on the second screen.
        set(&app, json!({ "onboarding": { "choices": { "model": { "repo": "local/A", "file": "a.gguf" } }, "step": 1 } }))
            .await
            .expect("the first patch saves");
        let first = get(&app).await;
        assert_eq!(first["onboarding"]["choices"]["model"]["repo"], "local/A");

        // The new guide writes only its cursor and leaves legacy choices and progress intact.
        set(&app, json!({ "onboarding": { "skipped": true, "guide": "library" } }))
            .await
            .expect("the later patch saves");
        let later = get(&app).await;
        assert_eq!(later["onboarding"]["skipped"], true);
        assert_eq!(later["onboarding"]["step"], 1);
        assert_eq!(later["onboarding"]["guide"], "library");
        assert_eq!(later["onboarding"]["choices"]["model"]["file"], "a.gguf", "the choice survives the later patch: {later}");
    }

    fn stored_ui(app: &App) -> Value {
        let text = std::fs::read_to_string(&app.ui_path).expect("the desktop file was written");
        serde_json::from_str(&text).expect("desktop-ui.json is an object")
    }

    /// The current model is one selection, not a bag of preferences. A new selection (here `main`,
    /// with no revision) must replace the object, so identity fields of the previous pinned row
    /// (`revision`, the network pin, the source) cannot survive the merge.
    #[tokio::test]
    async fn a_main_selection_after_a_pinned_revision_replaces_the_whole_current_model() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let app = Arc::new(App::for_test(d.path()));
        app.settings.lock().unwrap().active_library = Some(d.path().join("lib"));
        const C1: &str = "0123456789abcdef0123456789abcdef01234567";
        const M: &str = "1111111111111111111111111111111111111111";

        set(&app, json!({ "current_model": {
            "repo": "acme/twin", "file": "model-Q4_K_M.gguf", "engine": "llama_cpp",
            "revision": C1, "smart_source_commit": M, "source": "huggingface",
        } })).await.expect("the pinned selection saves");

        let saved = set(&app, json!({ "current_model": {
            "repo": "acme/twin", "file": "model-Q4_K_M.gguf", "engine": "llama_cpp",
        } })).await.expect("the main selection saves");
        let expected = json!({ "repo": "acme/twin", "file": "model-Q4_K_M.gguf", "engine": "llama_cpp" });
        assert_eq!(saved["current_model"], expected, "the answer must not keep the pinned revision: {saved}");
        let stored = stored_ui(&app);
        assert_eq!(stored["current_model"], expected, "desktop-ui.json must not keep the pinned revision: {stored}");
    }

    /// A selection can name another revision of the same repository or another repository. Each one
    /// replaces the previous object, and the two stores (the answer and the file) agree every time.
    #[tokio::test]
    async fn switching_repositories_and_revisions_replaces_the_current_model_each_time() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let app = Arc::new(App::for_test(d.path()));
        app.settings.lock().unwrap().active_library = Some(d.path().join("lib"));
        const C1: &str = "0123456789abcdef0123456789abcdef01234567";
        const C2: &str = "2222222222222222222222222222222222222222";

        for (label, selection) in [
            ("twin pinned", json!({ "repo": "acme/twin", "file": "model-Q4_K_M.gguf", "engine": "llama_cpp", "revision": C1 })),
            ("twin main", json!({ "repo": "acme/twin", "file": "model-Q4_K_M.gguf", "engine": "llama_cpp" })),
            ("other main", json!({ "repo": "acme/other", "file": "other-Q4_K_M.gguf", "engine": "llama_cpp" })),
            ("other pinned", json!({ "repo": "acme/other", "file": "other-Q4_K_M.gguf", "engine": "llama_cpp", "revision": C2 })),
            ("twin pinned again", json!({ "repo": "acme/twin", "file": "model-Q4_K_M.gguf", "engine": "llama_cpp", "revision": C1 })),
            ("twin main again", json!({ "repo": "acme/twin", "file": "model-Q4_K_M.gguf", "engine": "llama_cpp" })),
        ] {
            let saved = set(&app, json!({ "current_model": selection.clone() })).await.expect("the selection saves");
            assert_eq!(saved["current_model"], selection, "{label}: the answer has exactly the new selection: {saved}");
            let stored = stored_ui(&app);
            assert_eq!(stored["current_model"], selection, "{label}: desktop-ui.json has exactly the new selection: {stored}");
        }
    }

    /// An unrelated patch still merges partially (theme and tutorial progress) and never rewrites the model.
    #[tokio::test]
    async fn an_unrelated_patch_keeps_the_current_model_and_partially_merges_other_settings() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let app = Arc::new(App::for_test(d.path()));
        app.settings.lock().unwrap().active_library = Some(d.path().join("lib"));
        const C1: &str = "0123456789abcdef0123456789abcdef01234567";
        let model = json!({ "repo": "acme/twin", "file": "model-Q4_K_M.gguf", "engine": "llama_cpp", "revision": C1 });

        set(&app, json!({ "current_model": model.clone() })).await.expect("the pinned selection saves");
        set(&app, json!({ "theme": "dark" })).await.expect("the theme saves");
        let after_theme = get(&app).await;
        assert_eq!(after_theme["theme"], "dark");
        assert_eq!(after_theme["current_model"], model, "a theme patch must not drop the revision: {after_theme}");

        // The tutorial's partial patch keeps its earlier cursor and choice, and still leaves the model alone.
        set(&app, json!({ "onboarding": { "step": 2, "choices": { "model": { "repo": "local/A", "file": "a.gguf" } } } })).await.expect("the tutorial patch saves");
        set(&app, json!({ "onboarding": { "guide": "library" } })).await.expect("the later tutorial patch saves");
        let after_tutorial = get(&app).await;
        assert_eq!(after_tutorial["onboarding"]["step"], 2);
        assert_eq!(after_tutorial["onboarding"]["guide"], "library");
        assert_eq!(after_tutorial["onboarding"]["choices"]["model"]["repo"], "local/A");
        assert_eq!(after_tutorial["current_model"], model, "a tutorial patch must not change the selection: {after_tutorial}");
    }

    /// Clearing the selection is a removal, not a stale object with some fields left behind.
    #[tokio::test]
    async fn clearing_the_current_model_removes_it_from_the_answer_and_the_file() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let app = Arc::new(App::for_test(d.path()));
        app.settings.lock().unwrap().active_library = Some(d.path().join("lib"));

        set(&app, json!({ "current_model": { "repo": "acme/twin", "file": "model-Q4_K_M.gguf", "engine": "llama_cpp", "revision": "0123456789abcdef0123456789abcdef01234567" } }))
            .await.expect("the pinned selection saves");
        for cleared in [Value::Null, json!({})] {
            let saved = set(&app, json!({ "current_model": cleared.clone() })).await.expect("clearing saves");
            assert!(saved.get("current_model").is_none(), "the answer has no current_model after clearing with {cleared}: {saved}");
            let stored = stored_ui(&app);
            assert!(stored.get("current_model").is_none(), "desktop-ui.json has no current_model after clearing with {cleared}: {stored}");
        }
    }

    /// A failed desktop-file write must not publish the new selection in memory or on disk: the
    /// previous one is what a following read and the next start see.
    #[tokio::test]
    async fn a_failed_ui_save_keeps_the_previous_current_model_and_answers_settings_not_saved() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let mut app = App::for_test(d.path());
        app.settings.lock().unwrap().active_library = Some(d.path().join("lib"));
        let pinned = json!({ "repo": "acme/twin", "file": "model-Q4_K_M.gguf", "engine": "llama_cpp", "revision": "0123456789abcdef0123456789abcdef01234567" });
        app.ui.lock().unwrap()["current_model"] = pinned.clone();
        // The desktop file's parent is a plain file, so create_dir_all and the temp write both fail.
        let blocked = d.path().join("not-a-folder");
        std::fs::write(&blocked, "blocking file").unwrap();
        app.ui_path = blocked.join("desktop-ui.json");
        let app = Arc::new(app);

        let refused = set(&app, json!({ "current_model": { "repo": "acme/twin", "file": "model-Q4_K_M.gguf", "engine": "llama_cpp" } }))
            .await.expect_err("the unsavable selection is refused");
        assert!(refused.contains("settings_not_saved"), "the UI gets the settings_not_saved code: {refused}");
        assert_eq!(app.ui.lock().unwrap().get("current_model"), Some(&pinned), "the old selection is still in memory");
        assert!(!blocked.join("desktop-ui.json.tmp").exists());
    }

    /// The `/admin` form sends runtime and desktop keys in one patch. A desktop file that cannot be
    /// written must leave the runtime half untouched too: the library location and the download source
    /// order stay in `settings.json` and in memory, and the previous desktop file keeps its bytes (#345).
    #[tokio::test]
    async fn a_mixed_patch_with_an_unwritable_desktop_file_saves_neither_side() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let old_lib = d.path().join("lib-a");
        let new_lib = d.path().join("lib-b");
        std::fs::create_dir_all(&old_lib).unwrap();
        let old_ui = r#"{"theme":"light","update_mode":"remind","update_endpoint":""}"#;
        std::fs::write(d.path().join("desktop-ui.json"), old_ui).unwrap();
        let mut app = App::for_test(d.path());
        app.settings.lock().unwrap().active_library = Some(old_lib.clone());
        let s = app.settings();
        app.store.save(&s).expect("the old runtime settings are saved");
        let runtime_before = std::fs::read(d.path().join("settings.json")).unwrap();
        let ui_before = std::fs::read(d.path().join("desktop-ui.json")).unwrap();
        // The desktop file's parent is a plain file, so create_dir_all and the temp write both fail.
        let blocked = d.path().join("not-a-folder");
        std::fs::write(&blocked, "blocking file").unwrap();
        app.ui_path = blocked.join("desktop-ui.json");
        let app = Arc::new(app);

        let refused = set(&app, json!({
            "library_root": new_lib.to_string_lossy(),
            "source_order": "modelscope_first",
            "update_mode": "auto",
            "update_endpoint": "",
        }))
        .await
        .expect_err("a mixed patch whose desktop half cannot be written is refused");
        assert!(refused.contains("settings_not_saved"), "the UI gets the settings_not_saved code: {refused}");
        assert_eq!(std::fs::read(d.path().join("settings.json")).unwrap(), runtime_before, "settings.json is byte-for-byte unchanged");
        assert_eq!(app.settings().active_library, Some(old_lib), "the library location is still the old one in memory");
        assert_eq!(app.settings().source_order.as_str(), "huggingface_only", "the download source order is still the old one in memory");
        assert_eq!(std::fs::read(d.path().join("desktop-ui.json")).unwrap(), ui_before, "the previous desktop file keeps its bytes");
        assert_eq!(app.ui.lock().unwrap()["update_mode"], "remind", "the desktop preferences are still the old ones in memory");
    }

    /// The older desktop file these mixed-patch tests start from: a pinned selection and an update
    /// mode that the patch below replaces.
    const OLD_UI: &str = r#"{"theme":"light","update_mode":"remind","update_endpoint":"","current_model":{"repo":"acme/twin","file":"model-Q4_K_M.gguf","engine":"llama_cpp","revision":"0123456789abcdef0123456789abcdef01234567"}}"#;

    /// A mixed patch saves on both sides, and a start that reads the profile again sees the same values.
    #[tokio::test]
    async fn a_mixed_patch_saves_both_files_and_the_next_start_reads_the_same_values() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let old_lib = d.path().join("lib-a");
        let new_lib = d.path().join("lib-b");
        std::fs::create_dir_all(&old_lib).unwrap();
        std::fs::write(d.path().join("desktop-ui.json"), OLD_UI).unwrap();
        let app = Arc::new(App::for_test(d.path()));
        app.settings.lock().unwrap().active_library = Some(old_lib.clone());
        let s = app.settings();
        app.store.save(&s).expect("the old runtime settings are saved");
        let saved = set(&app, json!({
            "library_root": new_lib.to_string_lossy(),
            "source_order": "modelscope_first",
            "update_mode": "auto",
            "update_endpoint": "https://updates.invalid/latest.json",
            "current_model": { "repo": "acme/twin", "file": "model-Q4_K_M.gguf", "engine": "llama_cpp" },
        }))
        .await
        .expect("a patch with both kinds saves");
        assert_eq!(saved["source_order"], "modelscope_first");
        assert_eq!(saved["update_mode"], "auto");
        assert!(saved["current_model"].get("revision").is_none(), "the mixed patch still replaces the whole selection: {saved}");
        assert_eq!(app.settings().active_library, Some(new_lib.clone()));
        assert_eq!(app.settings().source_order.as_str(), "modelscope_first");
        let stored = stored_ui(&app);
        assert_eq!(stored["update_mode"], "auto");
        assert_eq!(stored["update_endpoint"], "https://updates.invalid/latest.json");
        assert!(stored["current_model"].get("revision").is_none(), "desktop-ui.json too: {stored}");
        let again = App::for_test(d.path());
        assert_eq!(again.settings().active_library, Some(new_lib));
        assert_eq!(again.settings().source_order.as_str(), "modelscope_first");
        let again_ui = again.ui.lock().unwrap().clone();
        assert_eq!(again_ui["update_mode"], "auto");
        assert_eq!(again_ui["update_endpoint"], "https://updates.invalid/latest.json");
        assert!(again_ui["current_model"].get("revision").is_none(), "the next start reads the same selection: {again_ui}");
    }

    /// A runtime save that fails after the desktop file was written (here another process changed
    /// settings.json) puts the previous desktop file back, byte for byte, and leaves the other
    /// process's runtime file alone.
    #[tokio::test]
    async fn a_failed_runtime_save_restores_the_previous_desktop_file() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let old_lib = d.path().join("lib-a");
        let new_lib = d.path().join("lib-b");
        std::fs::create_dir_all(&old_lib).unwrap();
        std::fs::write(d.path().join("desktop-ui.json"), OLD_UI).unwrap();
        std::fs::write(d.path().join("settings.json"), b"{\"gateway_port\":17870}").unwrap();
        let app = Arc::new(App::for_test(d.path()));
        app.settings.lock().unwrap().active_library = Some(old_lib.clone());
        // Another process rewrites settings.json after this app read it; saving must refuse that race.
        let concurrent = b"{\"gateway_port\":17871}";
        std::fs::write(d.path().join("settings.json"), concurrent).unwrap();

        let refused = set(&app, json!({
            "library_root": new_lib.to_string_lossy(),
            "source_order": "modelscope_first",
            "update_mode": "auto",
            "update_endpoint": "",
        }))
        .await
        .expect_err("a runtime save raced by another process is refused");
        assert!(!refused.contains("settings_not_saved"), "the undo succeeded, so the runtime error is reported: {refused}");
        assert_eq!(std::fs::read(d.path().join("settings.json")).unwrap(), concurrent.to_vec(), "the other process's settings file is untouched");
        assert_eq!(std::fs::read(d.path().join("desktop-ui.json")).unwrap(), OLD_UI.as_bytes().to_vec(), "the desktop file is back to its previous bytes");
        assert_eq!(app.settings().active_library, Some(old_lib), "the library location is still the old one in memory");
        assert_eq!(app.ui.lock().unwrap()["update_mode"], "remind", "the desktop preferences are still the old ones in memory");
    }

    /// The same failure when there was no desktop file: the new file the write created is removed,
    /// so a restart cannot find a preference this save did not complete.
    #[tokio::test]
    async fn a_failed_runtime_save_leaves_no_desktop_file_that_was_not_there() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let app = Arc::new(App::for_test(d.path()));
        app.settings.lock().unwrap().active_library = Some(d.path().join("lib-a"));
        // This app read no settings file; another process creates one before the save.
        let concurrent = b"{\"gateway_port\":17871}";
        std::fs::write(d.path().join("settings.json"), concurrent).unwrap();

        let refused = set(&app, json!({ "library_root": d.path().join("lib-b").to_string_lossy(), "update_mode": "remind" }))
            .await
            .expect_err("a runtime save raced by another process is refused");
        assert!(!refused.contains("settings_not_saved"), "the undo succeeded: {refused}");
        assert!(!d.path().join("desktop-ui.json").exists(), "the file this save created is gone again");
        assert!(!d.path().join("desktop-ui.json.tmp").exists(), "no unpublished temp file is left either");
        assert_eq!(std::fs::read(d.path().join("settings.json")).unwrap(), concurrent.to_vec(), "the other process's settings file is untouched");
        assert_eq!(app.ui.lock().unwrap()["update_mode"], "auto", "the default stays in memory");
    }

    /// A failed save leaves no runtime values; once the desktop path is writable the same patch
    /// saves both sides, and the reopened profile reads what was answered.
    #[tokio::test]
    async fn a_retry_after_an_unwritable_desktop_file_saves_both_sides() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let old_lib = d.path().join("lib-a");
        let new_lib = d.path().join("lib-b");
        std::fs::create_dir_all(&old_lib).unwrap();
        let app = Arc::new(App::for_test(d.path()));
        app.settings.lock().unwrap().active_library = Some(old_lib.clone());
        // A folder where the desktop file belongs: reading it fails, and so would the rename.
        let ui_file = d.path().join("desktop-ui.json");
        std::fs::create_dir_all(&ui_file).unwrap();
        let patch = json!({
            "library_root": new_lib.to_string_lossy(),
            "source_order": "modelscope_first",
            "update_mode": "remind",
            "update_endpoint": "",
        });
        let refused = set(&app, patch.clone()).await.expect_err("the desktop file cannot be written");
        assert!(refused.contains("settings_not_saved"), "{refused}");
        assert_eq!(app.settings().active_library, Some(old_lib.clone()));
        assert_eq!(app.settings().source_order.as_str(), "huggingface_only");
        assert!(!d.path().join("settings.json").exists(), "the failed save does not write the runtime half");
        std::fs::remove_dir(&ui_file).unwrap();
        let saved = set(&app, patch).await.expect("the same patch saves once the path is writable");
        assert_eq!(saved["source_order"], "modelscope_first");
        assert_eq!(saved["update_mode"], "remind");
        assert_eq!(app.settings().active_library, Some(new_lib.clone()));
        let stored = stored_ui(&app);
        assert_eq!(stored["update_mode"], "remind");
        let again = App::for_test(d.path());
        assert_eq!(again.settings().active_library, Some(new_lib));
        assert_eq!(again.settings().source_order.as_str(), "modelscope_first");
        assert_eq!(again.ui.lock().unwrap()["update_mode"], "remind");
    }

    /// A patch with runtime keys only writes only the runtime file; an unwritable desktop path must
    /// not get in the way, and the desktop memory must stay untouched.
    #[tokio::test]
    async fn a_runtime_only_patch_does_not_touch_the_desktop_path() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let old_lib = d.path().join("lib-a");
        std::fs::create_dir_all(&old_lib).unwrap();
        let mut app = App::for_test(d.path());
        app.settings.lock().unwrap().active_library = Some(old_lib);
        let s = app.settings();
        app.store.save(&s).expect("the old runtime settings are saved");
        let blocked = d.path().join("not-a-folder");
        std::fs::write(&blocked, "blocking file").unwrap();
        app.ui_path = blocked.join("desktop-ui.json");
        let app = Arc::new(app);

        let saved = set(&app, json!({ "source_order": "modelscope_first" })).await.expect("a runtime-only patch saves");
        assert_eq!(saved["source_order"], "modelscope_first");
        assert_eq!(app.settings().source_order.as_str(), "modelscope_first");
        assert!(!blocked.join("desktop-ui.json").exists(), "the desktop path is never touched");
        assert_eq!(app.ui.lock().unwrap()["update_mode"], "auto", "the desktop memory is untouched");
    }

    /// When even the undo of the desktop file fails, the save must say both things: the settings did
    /// not save and the previous desktop file could not be restored.
    #[tokio::test]
    async fn a_failed_desktop_restore_is_reported_with_the_runtime_failure() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let old_lib = d.path().join("lib-a");
        let new_lib = d.path().join("lib-b");
        std::fs::create_dir_all(&old_lib).unwrap();
        std::fs::write(d.path().join("desktop-ui.json"), OLD_UI).unwrap();
        std::fs::write(d.path().join("settings.json"), b"{\"gateway_port\":17870}").unwrap();
        let app = Arc::new(App::for_test(d.path()));
        app.settings.lock().unwrap().active_library = Some(old_lib);
        let concurrent = b"{\"gateway_port\":17871}";
        std::fs::write(d.path().join("settings.json"), concurrent).unwrap();
        crate::real::state::RESTORE_UI_FAILS.with(|f| f.set(true));

        let refused = set(&app, json!({
            "library_root": new_lib.to_string_lossy(),
            "source_order": "modelscope_first",
            "update_mode": "auto",
        }))
        .await
        .expect_err("a runtime save raced by another process is refused");
        assert!(refused.contains("settings_not_saved"), "a failed undo is a settings_not_saved refusal: {refused}");
        assert!(refused.contains("could not be restored"), "the failed undo is named: {refused}");
        assert_eq!(std::fs::read(d.path().join("settings.json")).unwrap(), concurrent.to_vec(), "the runtime file is still the other process's");
        let stored: Value = serde_json::from_slice(&std::fs::read(d.path().join("desktop-ui.json")).unwrap()).unwrap();
        assert_eq!(stored["update_mode"], "auto", "the desktop file kept the value the failed undo could not remove: {stored}");
        assert_eq!(app.ui.lock().unwrap()["update_mode"], "remind", "memory did not publish the uncommitted value");
    }

    /// A file written by an older build (its `main` choice stored `revision: "main"`, and no engine)
    /// still loads; selecting the pinned commit and then main replaces the object, not merges it.
    #[tokio::test]
    async fn an_old_desktop_file_with_a_main_revision_loads_and_the_next_selection_replaces_it() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("desktop-ui.json"), r#"{"theme":"light","current_model":{"repo":"acme/twin","revision":"main","file":"model-Q4_K_M.gguf"}}"#).unwrap();
        let app = Arc::new(App::for_test(d.path()));
        app.settings.lock().unwrap().active_library = Some(d.path().join("lib"));
        let loaded = get(&app).await;
        assert_eq!(loaded["current_model"]["repo"], "acme/twin");
        assert_eq!(loaded["current_model"]["revision"], "main", "the old spelling loads as it was written: {loaded}");

        const C1: &str = "0123456789abcdef0123456789abcdef01234567";
        set(&app, json!({ "current_model": { "repo": "acme/twin", "file": "model-Q4_K_M.gguf", "engine": "llama_cpp", "revision": C1 } }))
            .await.expect("the pinned selection saves");
        let saved = set(&app, json!({ "current_model": { "repo": "acme/twin", "file": "model-Q4_K_M.gguf", "engine": "llama_cpp" } }))
            .await.expect("the main selection saves");
        assert!(saved["current_model"].get("revision").is_none(), "the old main revision cannot describe the new main choice: {saved}");
        let stored = stored_ui(&app);
        assert!(stored["current_model"].get("revision").is_none(), "desktop-ui.json too: {stored}");
    }

    /// External inference service registration is explicit metadata in settings.json: canonical descriptions come
    /// back, duplicate protocol/address pairs collapse, unknown/key-like fields and malformed addresses are refused
    /// without echo, and no local instance, route, request or credential is created.
    #[tokio::test]
    async fn external_services_registration_is_canonical_metadata_only() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let app = Arc::new(App::for_test(d.path()));
        app.settings.lock().unwrap().active_library = Some(d.path().join("lib"));
        let before = get(&app).await;
        assert_eq!(before["external_services"], json!([]));

        let saved = set(&app, json!({ "external_services": [
            { "protocol": "openai", "baseUrl": "http://127.0.0.1:9///" },
            { "protocol": "ollama", "baseUrl": "https://api.example.invalid//tenant//api///" },
            { "protocol": "openai", "baseUrl": "https://api.example.invalid/tenant/v1///" },
            { "protocol": "openai", "baseUrl": "http://127.0.0.1:9/v1/" },
            { "protocol": "ollama", "baseUrl": "https://api.example.invalid//tenant//api/" },
            { "protocol": "openai", "baseUrl": "https://api.example.invalid/tenant/v1//" }
        ] })).await.expect("external services save without contacting them");
        assert_eq!(saved["external_services"], json!([
            { "protocol": "openai", "baseUrl": "http://127.0.0.1:9/v1", "modelsUrl": "http://127.0.0.1:9/v1/models" },
            { "protocol": "ollama", "baseUrl": "https://api.example.invalid//tenant//api", "modelsUrl": "https://api.example.invalid//tenant//api/tags" },
            { "protocol": "openai", "baseUrl": "https://api.example.invalid/tenant/v1", "modelsUrl": "https://api.example.invalid/tenant/v1/models" }
        ]));
        let stored = app.store.load().expect("settings reload");
        assert_eq!(stored.external_services, vec![
            plinth_runtime::settings::ExternalService { protocol: "openai".into(), base_url: "http://127.0.0.1:9/v1".into() },
            plinth_runtime::settings::ExternalService { protocol: "ollama".into(), base_url: "https://api.example.invalid//tenant//api".into() },
            plinth_runtime::settings::ExternalService { protocol: "openai".into(), base_url: "https://api.example.invalid/tenant/v1".into() },
        ]);
        assert_eq!(json!(stored.external_service_descriptions()), saved["external_services"], "list output matches after reload");
        let on_disk: Value = serde_json::from_slice(&std::fs::read(d.path().join("settings.json")).unwrap()).unwrap();
        assert_eq!(on_disk["external_services"], json!([
            { "protocol": "openai", "baseUrl": "http://127.0.0.1:9/v1" },
            { "protocol": "ollama", "baseUrl": "https://api.example.invalid//tenant//api" },
            { "protocol": "openai", "baseUrl": "https://api.example.invalid/tenant/v1" }
        ]));
        assert!(!d.path().join("lib").join("instances").exists(), "no local instance was created");

        let synthetic = "synthetic-service-key-534";
        for bad in [
            json!([{ "protocol": "auto", "baseUrl": "https://api.example.invalid" }]),
            json!([{ "protocol": "openai", "baseUrl": "https://api.example.invalid/?key=x" }]),
            json!([{ "protocol": "openai", "baseUrl": "https://user:pass@api.example.invalid/v1" }]),
            json!([{ "protocol": "openai", "baseUrl": "https://api.example.invalid/a/../v1" }]),
            json!([{ "protocol": "openai", "baseUrl": "https://api.example.invalid/v1", "apiKey": synthetic }]),
        ] {
            let refused = set(&app, json!({ "external_services": bad })).await.expect_err("bad registration is refused");
            assert!(!refused.contains(synthetic), "a key-like field's value is never echoed: {refused}");
            assert_eq!(get(&app).await["external_services"], saved["external_services"], "a refused patch keeps the earlier registrations");
        }
    }

    /// A CLI write to desktop-ui.json (engine scan list or clearing a removed model) happens while
    /// the desktop app is open. The desktop's next preference save must keep that external change
    /// instead of overwriting the file with its older in-memory snapshot.
    #[tokio::test]
    async fn a_cli_desktop_ui_change_survives_a_desktop_save() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let app = Arc::new(App::for_test(d.path()));
        app.settings.lock().unwrap().active_library = Some(d.path().join("lib"));
        let model = json!({ "repo": "local/A", "file": "a.gguf", "engine": "llama_cpp" });
        set(&app, json!({ "current_model": model })).await.expect("selection saves");
        let scan = d.path().join("engines-added-by-cli");
        std::fs::create_dir_all(&scan).unwrap();
        let (dirs, added) = plinth_runtime::settings::add_engine_scan_dir(d.path(), &scan).unwrap();
        assert!(added && dirs == vec![scan.clone()]);

        let saved = set(&app, json!({ "theme": "dark" })).await.expect("theme saves");
        assert_eq!(saved["theme"], "dark");
        assert_eq!(saved["engine_scan"], json!([scan.display().to_string()]), "the CLI's engine folder survives: {saved}");
        assert_eq!(saved["current_model"], model);

        let cleared = plinth_runtime::settings::clear_model_references(d.path(), "local/A").unwrap();
        assert!(!cleared.is_empty());
        let saved = set(&app, json!({ "update_mode": "remind" })).await.expect("update mode saves");
        assert!(saved.get("current_model").is_none(), "the CLI removal clearing survives: {saved}");
        assert_eq!(saved["engine_scan"], json!([scan.display().to_string()]));
        let stored = stored_ui(&app);
        assert!(stored.get("current_model").is_none(), "{stored}");
        assert_eq!(stored["engine_scan"], json!([scan.display().to_string()]));
    }
    /// Regression for issue #804: the desktop started on a fresh profile before desktop-ui.json
    /// existed (no baseline). A CLI writes `engine_scan` and another field not yet in memory; the
    /// desktop's first save must merge with the file on disk instead of overwriting it whole.
    #[tokio::test]
    async fn a_fresh_profile_first_save_keeps_cli_written_desktop_fields() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        // The app starts before desktop-ui.json exists: its baseline is None and memory holds defaults.
        let app = Arc::new(App::for_test(d.path()));
        app.settings.lock().unwrap().active_library = Some(d.path().join("lib"));
        let scan = d.path().join("engines-added-by-cli");
        std::fs::create_dir_all(&scan).unwrap();
        std::fs::write(d.path().join("desktop-ui.json"), br#"{"disk_only":{"kept":true},"theme":"light"}"#).unwrap();
        let (dirs, added) = plinth_runtime::settings::add_engine_scan_dir(d.path(), &scan).unwrap();
        assert!(added && dirs == vec![scan.clone()]);

        let saved = set(&app, json!({ "theme": "dark" })).await.expect("the desktop's first save succeeds");
        assert_eq!(saved["theme"], "dark");
        assert_eq!(saved["engine_scan"], json!([scan.display().to_string()]), "the CLI's engine folder survives the first save: {saved}");
        assert_eq!(saved["disk_only"]["kept"], true, "a disk field not in memory survives too: {saved}");
        let stored = stored_ui(&app);
        assert_eq!(stored["theme"], "dark");
        assert_eq!(stored["engine_scan"], json!([scan.display().to_string()]), "{stored}");
        assert_eq!(stored["disk_only"]["kept"], true, "{stored}");
    }

    /// Regression for issue #804: after the desktop wrote desktop-ui.json, a CLI adds `engine_scan`.
    /// When the failed save's rollback runs, it must not blindly restore stale bytes and erase the
    /// CLI's write: current disk content is checked against what this save wrote and the local
    /// change is backed out of the current file while keeping the concurrent CLI change.
    #[tokio::test]
    async fn a_failed_save_rollback_keeps_a_concurrent_cli_desktop_ui_write() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("desktop-ui.json"), OLD_UI).unwrap();
        let app = Arc::new(App::for_test(d.path()));
        app.settings.lock().unwrap().active_library = Some(d.path().join("lib"));
        let before = std::fs::read(d.path().join("desktop-ui.json")).ok();
        let mut next = app.ui.lock().unwrap().clone();
        next["theme"] = json!("dark");
        let _written = app.write_ui(&next).expect("the desktop preference write succeeds");

        // A CLI process legally writes another field after the desktop write, before the runtime
        // save fails and its rollback runs.
        let scan = d.path().join("engines-added-by-cli");
        std::fs::create_dir_all(&scan).unwrap();
        let (dirs, added) = plinth_runtime::settings::add_engine_scan_dir(d.path(), &scan).unwrap();
        assert!(added && dirs == vec![scan.clone()]);

        app.restore_ui(&before).expect("the failed save's rollback succeeds");
        let stored = stored_ui(&app);
        assert_eq!(stored["theme"], "light", "the failed local theme change is backed out: {stored}");
        assert_eq!(stored["engine_scan"], json!([scan.display().to_string()]), "the concurrent CLI write is preserved: {stored}");
        assert_eq!(stored["update_mode"], "remind", "the other desktop fields stay as they were: {stored}");
        assert_eq!(stored["current_model"]["repo"], "acme/twin", "{stored}");
    }

    /// End-to-end regression for issue #804: the runtime save fails after the desktop file was
    /// written, and a CLI writes `engine_scan` while the desktop is between the desktop commit and
    /// the runtime failure. The rollback must keep the CLI write and revert only the failed local
    /// preference, and memory must still hold the old preference.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_failed_save_end_to_end_keeps_a_cli_write_during_rollback() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("desktop-ui.json"), OLD_UI).unwrap();
        let app = Arc::new(App::for_test(d.path()));
        app.settings.lock().unwrap().active_library = Some(d.path().join("lib"));
        // Another process changes settings.json after this app loaded it, so the runtime save will fail.
        std::fs::write(d.path().join("settings.json"), br#"{"gateway_port":17871}"#).unwrap();
        // Hold the runtime profile lock so the spawned save pauses after writing desktop-ui.json,
        // giving the CLI its legal interleaving before the runtime half fails and rollback runs.
        let lock_path = d.path().join("settings.json.lock");
        let lock_file = std::fs::OpenOptions::new().create(true).read(true).write(true).open(&lock_path).unwrap();
        lock_file.try_lock().expect("hold the runtime profile lock");
        let app2 = app.clone();
        let task = tokio::spawn(async move { set(&app2, json!({ "update_mode": "auto" })).await });
        let ui_path = d.path().join("desktop-ui.json");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let wrote = std::fs::read(&ui_path)
                .ok()
                .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                .is_some_and(|v| v["update_mode"] == "auto");
            if wrote {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "the desktop half did not write while the runtime lock was held");
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let scan = d.path().join("engines-added-by-cli");
        std::fs::create_dir_all(&scan).unwrap();
        let (dirs, added) = plinth_runtime::settings::add_engine_scan_dir(d.path(), &scan).unwrap();
        assert!(added && dirs == vec![scan.clone()]);
        drop(lock_file);

        let refused = task.await.expect("the save task does not panic").expect_err("the runtime save fails");
        assert!(!refused.contains("settings_not_saved"), "the conditional rollback succeeded: {refused}");
        let stored = stored_ui(&app);
        assert_eq!(stored["update_mode"], "remind", "the failed local preference is rolled back: {stored}");
        assert_eq!(stored["engine_scan"], json!([scan.display().to_string()]), "the CLI write survives the rollback: {stored}");
        assert_eq!(app.ui.lock().unwrap()["update_mode"], "remind", "the failed value is not published in memory");
        // A following best-effort save from memory must still merge with the disk file and keep
        // the concurrent CLI field instead of treating the stale in-memory snapshot as the baseline.
        app.ui.lock().unwrap()["theme"] = json!("dark");
        app.save_ui();
        let next = stored_ui(&app);
        assert_eq!(next["theme"], "dark", "the following save writes its local change: {next}");
        assert_eq!(next["engine_scan"], json!([scan.display().to_string()]), "the following save keeps the CLI folder: {next}");
        assert_eq!(next["update_mode"], "remind", "the failed value is still not published: {next}");
    }

    /// End-to-end rollback for the same additive list edited by this save and extended by a
    /// concurrent CLI write: rollback removes this save's addition and keeps the CLI's later one.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_failed_save_rollback_removes_local_list_additions_but_keeps_later_cli_ones() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("A");
        let b = d.path().join("B");
        let c = d.path().join("C");
        for path in [&a, &b, &c] {
            std::fs::create_dir_all(path).unwrap();
        }
        std::fs::write(
            d.path().join("desktop-ui.json"),
            json!({ "theme": "light", "engine_scan": [a.display().to_string()] }).to_string(),
        )
        .unwrap();
        let app = Arc::new(App::for_test(d.path()));
        app.settings.lock().unwrap().active_library = Some(d.path().join("lib"));
        std::fs::write(d.path().join("settings.json"), br#"{"gateway_port":17871}"#).unwrap();
        let lock_path = d.path().join("settings.json.lock");
        let lock_file = std::fs::OpenOptions::new().create(true).read(true).write(true).open(&lock_path).unwrap();
        lock_file.try_lock().expect("hold the runtime profile lock");
        let app2 = app.clone();
        let patch = json!({ "engine_scan": [a.display().to_string(), b.display().to_string()] });
        let task = tokio::spawn(async move { set(&app2, patch).await });
        let ui_path = d.path().join("desktop-ui.json");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let wrote = std::fs::read(&ui_path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                .is_some_and(|v| v["engine_scan"].as_array().is_some_and(|list| list.len() == 2));
            if wrote {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "the desktop list edit did not reach disk");
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let (dirs, added) = plinth_runtime::settings::add_engine_scan_dir(d.path(), &c).unwrap();
        assert!(added && dirs.len() == 3);
        drop(lock_file);

        let refused = task.await.expect("the save task does not panic").expect_err("the runtime save fails");
        assert!(!refused.contains("settings_not_saved"), "the rollback succeeded: {refused}");
        let stored = stored_ui(&app);
        let expected = json!([a.display().to_string(), c.display().to_string()]);
        assert_eq!(stored["engine_scan"], expected, "the save's added folder is removed and the later CLI folder kept: {stored}");
        assert_eq!(stored["theme"], "light");
        assert_eq!(stored["update_mode"], "auto", "the default update mode stays in memory/file");
        app.save_ui();
        assert_eq!(stored_ui(&app)["engine_scan"], expected, "a following save still keeps the CLI folder");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_failed_save_rollback_keeps_cli_addition_when_engine_scan_was_absent_before_save() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let b = d.path().join("B");
        let c = d.path().join("C");
        for path in [&b, &c] {
            std::fs::create_dir_all(path).unwrap();
        }
        std::fs::write(d.path().join("desktop-ui.json"), br#"{"theme":"light"}"#).unwrap();
        let app = Arc::new(App::for_test(d.path()));
        app.settings.lock().unwrap().active_library = Some(d.path().join("lib"));
        std::fs::write(d.path().join("settings.json"), br#"{"gateway_port":17871}"#).unwrap();
        let lock_path = d.path().join("settings.json.lock");
        let lock_file = std::fs::OpenOptions::new().create(true).read(true).write(true).open(&lock_path).unwrap();
        lock_file.try_lock().expect("hold the runtime profile lock");
        let app2 = app.clone();
        let patch = json!({ "engine_scan": [b.display().to_string()] });
        let task = tokio::spawn(async move { set(&app2, patch).await });
        let ui_path = d.path().join("desktop-ui.json");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let wrote = std::fs::read(&ui_path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                .is_some_and(|v| v["engine_scan"].as_array().is_some_and(|list| list.len() == 1));
            if wrote {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "the desktop list edit did not reach disk");
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let (dirs, added) = plinth_runtime::settings::add_engine_scan_dir(d.path(), &c).unwrap();
        assert!(added && dirs.len() == 2);
        drop(lock_file);

        let refused = task.await.expect("the save task does not panic").expect_err("the runtime save fails");
        assert!(!refused.contains("settings_not_saved"), "the rollback succeeded: {refused}");
        let stored = stored_ui(&app);
        assert_eq!(stored["engine_scan"], json!([c.display().to_string()]), "the failed addition is gone and the CLI folder stays: {stored}");
        app.save_ui();
        assert_eq!(stored_ui(&app)["engine_scan"], json!([c.display().to_string()]), "a following save still keeps the CLI folder");
    }

    /// Fresh profile, both a CLI and the desktop add `engine_scan` before the first desktop save:
    /// the two added lists are unioned instead of one overwriting the other.
    #[tokio::test]
    async fn a_fresh_profile_first_save_unites_both_engine_scan_lists() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let app = Arc::new(App::for_test(d.path()));
        app.settings.lock().unwrap().active_library = Some(d.path().join("lib"));
        let cli_scan = d.path().join("engines-added-by-cli");
        let desktop_scan = d.path().join("engines-added-by-desktop");
        std::fs::create_dir_all(&cli_scan).unwrap();
        std::fs::create_dir_all(&desktop_scan).unwrap();
        std::fs::write(d.path().join("desktop-ui.json"), br#"{"theme":"light"}"#).unwrap();
        plinth_runtime::settings::add_engine_scan_dir(d.path(), &cli_scan).unwrap();
        app.ui.lock().unwrap()["engine_scan"] = json!([desktop_scan.display().to_string()]);

        let saved = set(&app, json!({ "theme": "dark" })).await.expect("the desktop's first save succeeds");
        let scan = saved["engine_scan"].as_array().expect("engine_scan array");
        assert!(scan.contains(&json!(cli_scan.display().to_string())), "CLI folder kept: {saved}");
        assert!(scan.contains(&json!(desktop_scan.display().to_string())), "desktop folder kept: {saved}");
        let stored = stored_ui(&app);
        assert!(stored["engine_scan"].as_array().unwrap().contains(&json!(cli_scan.display().to_string())), "{stored}");
        assert!(stored["engine_scan"].as_array().unwrap().contains(&json!(desktop_scan.display().to_string())), "{stored}");
    }

    /// #817: an ordinary save must not silently overwrite an existing corrupt desktop-ui.json.
    /// The failed write is reported as settings_not_saved, both the corrupt bytes and the runtime
    /// half stay untouched, and memory is not changed.
    #[tokio::test]
    async fn an_ordinary_save_refuses_to_overwrite_a_corrupt_desktop_ui_file() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        for corrupt in [b"{ not json".as_slice(), b"[1,2]".as_slice(), b"\"text\"".as_slice(), b"".as_slice()] {
            let d = tempfile::tempdir().unwrap();
            std::fs::write(d.path().join("desktop-ui.json"), corrupt).unwrap();
            let app = Arc::new(App::for_test(d.path()));
            app.settings.lock().unwrap().active_library = Some(d.path().join("lib"));
            let before_ui = app.ui.lock().unwrap().clone();
            let refused = set(&app, json!({ "theme": "dark", "source_order": "modelscope_first" }))
                .await
                .expect_err("a corrupt desktop-ui.json is not overwritten");
            assert!(refused.contains("settings_not_saved"), "the refusal is reported as settings_not_saved: {refused}");
            assert_eq!(std::fs::read(d.path().join("desktop-ui.json")).unwrap(), corrupt.to_vec(), "the corrupt bytes are preserved exactly");
            assert!(!d.path().join("settings.json").exists(), "the runtime half is not committed either");
            assert_eq!(app.settings().source_order.as_str(), "huggingface_only", "runtime memory is unchanged");
            assert_eq!(*app.ui.lock().unwrap(), before_ui, "desktop memory is unchanged");
            assert!(!d.path().join("desktop-ui.json.tmp").exists());
        }
        // A fresh process whose baseline is None (no file at startup) also refuses a corrupt file
        // that another writer created before its first save.
        let d = tempfile::tempdir().unwrap();
        let app = Arc::new(App::for_test(d.path()));
        app.settings.lock().unwrap().active_library = Some(d.path().join("lib"));
        std::fs::write(d.path().join("desktop-ui.json"), b"{ not json").unwrap();
        let refused = set(&app, json!({ "theme": "dark" })).await.expect_err("corrupt file is refused even without a baseline");
        assert!(refused.contains("settings_not_saved"), "{refused}");
        assert_eq!(std::fs::read(d.path().join("desktop-ui.json")).unwrap(), b"{ not json");
    }

    /// #817: rollback also refuses to replace a current file that became corrupt, preserving its
    /// bytes and reporting the failure instead of overwriting it.
    #[tokio::test]
    async fn a_failed_save_rollback_leaves_a_corrupt_desktop_ui_file_unchanged() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("desktop-ui.json"), OLD_UI).unwrap();
        let app = Arc::new(App::for_test(d.path()));
        app.settings.lock().unwrap().active_library = Some(d.path().join("lib"));
        let before = std::fs::read(d.path().join("desktop-ui.json")).ok();
        let mut next = app.ui.lock().unwrap().clone();
        next["theme"] = json!("dark");
        let write = app.write_ui_commit(&next).expect("the desktop save writes");
        std::fs::write(d.path().join("desktop-ui.json"), b"{ broken after the save").unwrap();
        let err = app.restore_ui_if_unchanged(&before, Some(&write.written)).expect_err("corrupt current file is not overwritten during rollback");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData, "{err}");
        assert_eq!(std::fs::read(d.path().join("desktop-ui.json")).unwrap(), b"{ broken after the save");
        assert_eq!(app.ui.lock().unwrap()["theme"], "light");
    }

    /// #817: `clear_model_references` running after this save wrote `desktop-ui.json` but before
    /// the failed save's rollback removes the same keys. Rollback must keep the concurrent
    /// deletion instead of restoring the pre-save selections.
    #[tokio::test]
    async fn a_failed_save_rollback_keeps_a_concurrent_clear_model_references_deletion() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let initial = json!({
            "theme": "light",
            "current_model": { "repo": "local/OLD", "file": "old.gguf", "engine": "llama_cpp" },
            "onboarding": { "choices": { "model": { "repo": "local/OLD" } } }
        });
        std::fs::write(d.path().join("desktop-ui.json"), serde_json::to_vec_pretty(&initial).unwrap()).unwrap();
        let app = Arc::new(App::for_test(d.path()));
        app.settings.lock().unwrap().active_library = Some(d.path().join("lib"));
        let before = std::fs::read(d.path().join("desktop-ui.json")).ok();
        let mut next = app.ui.lock().unwrap().clone();
        next["current_model"] = json!({ "repo": "local/A", "file": "a.gguf", "engine": "llama_cpp" });
        next["onboarding"]["choices"]["model"] = json!({ "repo": "local/A" });
        let write = app.write_ui_commit(&next).expect("the desktop save writes the new selection");

        // The CLI removes the model after the desktop write and before the failed save rolls back.
        let cleared = plinth_runtime::settings::clear_model_references(d.path(), "local/A").unwrap();
        assert_eq!(cleared, ["current_model", "onboarding.choices.model"]);
        app.restore_ui_if_unchanged(&before, Some(&write.written)).expect("the rollback succeeds");

        let stored = stored_ui(&app);
        assert!(stored.get("current_model").is_none(), "the concurrent deletion of current_model is preserved: {stored}");
        assert!(stored["onboarding"]["choices"].get("model").is_none(), "the concurrent nested deletion is preserved: {stored}");
        assert_eq!(stored["theme"], "light");
        // A following save from memory must not resurrect keys the CLI removed.
        app.save_ui();
        let after = stored_ui(&app);
        assert!(after.get("current_model").is_none(), "{after}");
        assert!(after["onboarding"]["choices"].get("model").is_none(), "{after}");
    }

    /// #817: rollback of a failed save whose local change touched the same scalar and object keys
    /// as a concurrent writer keeps the concurrent changes (external wins same-key conflicts and
    /// still merges non-conflicting object fields).
    #[tokio::test]
    async fn a_failed_save_rollback_keeps_concurrent_same_key_scalar_and_object_changes() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let initial = json!({
            "theme": "light",
            "current_model": { "repo": "acme/old", "file": "old.gguf", "engine": "llama_cpp" }
        });
        std::fs::write(d.path().join("desktop-ui.json"), serde_json::to_vec_pretty(&initial).unwrap()).unwrap();
        let app = Arc::new(App::for_test(d.path()));
        app.settings.lock().unwrap().active_library = Some(d.path().join("lib"));
        let before = std::fs::read(d.path().join("desktop-ui.json")).ok();
        let mut next = app.ui.lock().unwrap().clone();
        next["theme"] = json!("dark");
        next["current_model"]["repo"] = json!("acme/written");
        next["current_model"]["file"] = json!("written.gguf");
        let write = app.write_ui_commit(&next).expect("the desktop save writes");

        let mut concurrent = next.clone();
        concurrent["theme"] = json!("system");
        concurrent["current_model"]["repo"] = json!("acme/concurrent");
        std::fs::write(d.path().join("desktop-ui.json"), serde_json::to_vec_pretty(&concurrent).unwrap()).unwrap();
        app.restore_ui_if_unchanged(&before, Some(&write.written)).expect("the rollback succeeds");

        let stored = stored_ui(&app);
        assert_eq!(stored["theme"], "system", "the concurrent scalar change is preserved: {stored}");
        assert_eq!(stored["current_model"]["repo"], "acme/concurrent", "the concurrent object leaf is preserved: {stored}");
        assert_eq!(stored["current_model"]["file"], "old.gguf", "the failed local leaf change is rolled back: {stored}");
        assert_eq!(stored["current_model"]["engine"], "llama_cpp");
    }

    /// #817: object arrays are treated as atomic leaves. A concurrent change to `update_sources`
    /// during rollback is kept instead of being reverted to the pre-save local list.
    #[tokio::test]
    async fn a_failed_save_rollback_keeps_a_concurrent_object_array_change() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let initial_sources = json!([{ "label": "before", "manifest": "https://updates.invalid/before.json", "package_base": "" }]);
        let written_sources = json!([
            { "label": "before", "manifest": "https://updates.invalid/before.json", "package_base": "" },
            { "label": "failed", "manifest": "https://updates.invalid/failed.json", "package_base": "" }
        ]);
        let concurrent_sources = json!([
            { "label": "concurrent", "manifest": "https://updates.invalid/concurrent.json", "package_base": "" }
        ]);
        let initial = json!({ "theme": "light", "update_sources": initial_sources });
        std::fs::write(d.path().join("desktop-ui.json"), serde_json::to_vec_pretty(&initial).unwrap()).unwrap();
        let app = Arc::new(App::for_test(d.path()));
        app.settings.lock().unwrap().active_library = Some(d.path().join("lib"));
        let before = std::fs::read(d.path().join("desktop-ui.json")).ok();
        let mut next = app.ui.lock().unwrap().clone();
        next["update_sources"] = written_sources;
        let write = app.write_ui_commit(&next).expect("the desktop save writes");

        let mut concurrent = next.clone();
        concurrent["update_sources"] = concurrent_sources.clone();
        std::fs::write(d.path().join("desktop-ui.json"), serde_json::to_vec_pretty(&concurrent).unwrap()).unwrap();
        app.restore_ui_if_unchanged(&before, Some(&write.written)).expect("the rollback succeeds");

        let stored = stored_ui(&app);
        assert_eq!(stored["update_sources"], concurrent_sources, "the concurrent object array is preserved: {stored}");
        assert_eq!(stored["theme"], "light");
    }

}
