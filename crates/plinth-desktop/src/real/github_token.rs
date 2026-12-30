//! GitHub token for engine updates: save, test and remove.
//!
//! The token itself lives only in the credential store through `plinth_runtime::github_token`; the page only
//! ever receives the status (`saved`, `source`, `can_save`, `token_page`) and the numbers of `/rate_limit`.
//! No command here returns, logs or includes the token in an error.

use super::{errors::err, state::App};
use plinth_core::msg::Code;
use serde::Deserialize;
use serde_json::{json, Value};
use tauri::State;

type A<'a> = State<'a, std::sync::Arc<App>>;
type R<T> = Result<T, String>;

#[derive(Deserialize)]
pub struct SaveReq {
    #[serde(default)]
    pub token: String,
}

fn status_json() -> Value {
    serde_json::to_value(plinth_runtime::github_token::status()).unwrap_or(Value::Null)
}

fn storage_error(e: &plinth_runtime::Error) -> String {
    err(Code::GithubTokenStorageFailed, &[("detail", json!(e.to_string()))])
}

#[tauri::command]
pub fn github_token_save(req: SaveReq) -> R<Value> {
    if plinth_runtime::github_token::validate(&req.token).is_err() {
        return Err(err(Code::GithubTokenInvalid, &[]));
    }
    if !plinth_runtime::github_token::can_save() {
        return Err(err(Code::GithubTokenSaveUnsupported, &[]));
    }
    match plinth_runtime::github_token::save(&req.token) {
        Ok(()) => {
            // The value stays out of logs, errors and diagnostics, including the odd-shaped fake in tests.
            super::diag::track_secret(&req.token);
            Ok(status_json())
        }
        Err(e) => Err(storage_error(&e)),
    }
}

#[tauri::command]
pub fn github_token_remove() -> R<Value> {
    plinth_runtime::github_token::remove().map_err(|e| storage_error(&e))?;
    Ok(status_json())
}

/// Ask `GET /rate_limit` with the active source (saved token, environment token or anonymous). On a 401 the
/// report says `token_invalid` and carries the anonymous quota the request fell back to; a failed connection
/// answers `ok: false` with `status: 0`, never a token or a raw URL.
#[tauri::command]
pub async fn github_token_test(app: A<'_>) -> R<Value> {
    let resolved = plinth_runtime::github_token::resolve();
    if let Some(t) = resolved.token() {
        super::diag::track_secret(t);
    }
    let status = plinth_runtime::github_token::status();
    let root = app.library_root().await;
    let proxy = app.settings().proxy.clone();
    let report = tokio::task::spawn_blocking(move || -> Result<plinth_engines::update::RateLimitInfo, String> {
        let lib = plinth_engines::Library::new(&root);
        let gh = plinth_engines::update::GithubClient::new(&lib, &[], proxy.as_deref()).map_err(|e| e.to_string())?;
        gh.rate_limit().map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| err(Code::InternalError, &[("detail", json!(e.to_string()))]))?;
    let ok = report.is_ok();
    let mut out = match report {
        Ok(info) => serde_json::to_value(info).unwrap_or(Value::Null),
        Err(_) => json!({ "status": 0, "token_invalid": false, "anonymous_fallback": false, "limit": null, "remaining": null, "reset_at": null }),
    };
    if let Value::Object(map) = &mut out {
        map.insert("ok".into(), json!(ok));
        map.insert("source".into(), json!(status.source));
        map.insert("saved".into(), json!(status.saved));
        map.insert("can_save".into(), json!(status.can_save));
        map.insert("token_page".into(), json!(status.token_page));
    }
    Ok(out)
}
