//! The optional GitHub token for the engine updater.
//!
//! * On Windows it lives in the operating system's credential store (`plinth_runtime::secrets`) under its own
//!   target `<prefix>/secret/github_token`, separate from the Star sign-in's `Plinth/github` entry. Nothing in
//!   `settings.json`, the chat database or the logs holds it, and the page can only ask whether one is saved.
//! * A saved token wins over `GITHUB_TOKEN`, which wins over `GH_TOKEN`; removing the saved token falls back to
//!   the environment and then to an anonymous request.
//! * Linux has no secure credential store yet, so this version does not offer saving there: the environment is
//!   used exactly as before and the settings page says why. The plain file store of the Unix `CredentialStore`
//!   is deliberately never consulted for this token.

use std::fmt;

use serde::Serialize;

use crate::error::{Error, Result};
use crate::secrets::SecretStore;

/// The entry name in the credential store, under its own target (`<prefix>/secret/github_token`).
pub const SECRET_NAME: &str = crate::secrets::GITHUB_TOKEN;
/// Where a fine-grained token with no permissions can be created.
pub const TOKEN_PAGE_URL: &str = "https://github.com/settings/personal-access-tokens/new";
/// The environment variables read, in priority order, when no saved token is present.
pub const ENV_VARS: [&str; 2] = ["GITHUB_TOKEN", "GH_TOKEN"];
/// Longest token accepted: a bound on a pasted blob, well above any real GitHub token.
pub const MAX_TOKEN_LEN: usize = 512;

/// Where the token used for a request came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenSource {
    /// The token saved in the Windows Credential Manager.
    Saved,
    /// `GITHUB_TOKEN` or `GH_TOKEN` from the environment.
    Env,
    /// No token: the request is anonymous.
    Anonymous,
}

impl TokenSource {
    pub fn as_str(self) -> &'static str {
        match self {
            TokenSource::Saved => "saved",
            TokenSource::Env => "env",
            TokenSource::Anonymous => "anonymous",
        }
    }
}

/// The token and where it came from. `Debug` never shows the value.
#[derive(Clone)]
pub struct ResolvedToken {
    source: TokenSource,
    token: Option<String>,
}

impl ResolvedToken {
    pub fn source(&self) -> TokenSource {
        self.source
    }
    /// The value, for the HTTP header only. Do not log or show it.
    pub fn token(&self) -> Option<&str> {
        self.token.as_deref()
    }
}

impl fmt::Debug for ResolvedToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResolvedToken").field("source", &self.source).field("token", &self.token.as_ref().map(|_| "<hidden>")).finish()
    }
}

/// What the settings page may see: no token value, ever.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Status {
    pub saved: bool,
    pub source: TokenSource,
    pub can_save: bool,
    pub token_page: &'static str,
}

/// Whether this system has the secure store this version saves into. Only Windows does.
pub fn can_save() -> bool {
    cfg!(windows)
}

/// Check and normalise a token a person typed. The error names the rule only and never repeats the value.
///
/// A token is one line of printable ASCII without spaces: it is sent as an HTTP bearer header, so anything else
/// would be mangled or could not be sent at all. The prefix is not checked: GitHub has several token shapes and
/// tests use fake values that must not look like a real secret.
pub fn validate(typed: &str) -> std::result::Result<String, &'static str> {
    let t = typed.trim();
    if t.is_empty() {
        return Err("the GitHub token is empty");
    }
    if t.len() > MAX_TOKEN_LEN {
        return Err("the GitHub token is too long");
    }
    if !t.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        return Err("the GitHub token must be one line of printable ASCII characters without spaces");
    }
    Ok(t.to_string())
}

/// The store this process uses for the token. A throw-away profile (`PLINTH_DATA_DIR` set and `PLINTH_CRED_TARGET`
/// not, as the tests and proofs do) uses the `Plinth-fixture` prefix like the local management token, so it never
/// touches the real `Plinth/secret/github_token` entry.
#[cfg(windows)]
fn user_store() -> crate::secrets::CredentialStore {
    crate::local_token::user_store()
}

fn resolve_from_saved(saved: Option<String>, lookup: impl Fn(&str) -> Option<String>) -> ResolvedToken {
    if let Some(t) = saved.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
        return ResolvedToken { source: TokenSource::Saved, token: Some(t) };
    }
    for key in ENV_VARS {
        if let Some(t) = lookup(key).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
            return ResolvedToken { source: TokenSource::Env, token: Some(t) };
        }
    }
    ResolvedToken { source: TokenSource::Anonymous, token: None }
}

/// The token for this process: saved first, then `GITHUB_TOKEN`, then `GH_TOKEN`, else anonymous.
pub fn resolve() -> ResolvedToken {
    resolve_from_saved(saved().ok().flatten(), |k| std::env::var(k).ok())
}

/// The same precedence over a given store and environment lookup (tests, which must not touch a real profile).
pub fn resolve_with(store: Option<&dyn SecretStore>, lookup: impl Fn(&str) -> Option<String>) -> ResolvedToken {
    resolve_from_saved(store.and_then(|s| s.get(SECRET_NAME).ok().flatten()), lookup)
}

/// The saved token, `Ok(None)` when there is none. On Linux this is always `Ok(None)`: the file store is not a
/// secure credential store and this version does not save the GitHub token there.
pub fn saved() -> Result<Option<String>> {
    #[cfg(windows)]
    {
        let v = user_store().get(SECRET_NAME)?;
        Ok(v.filter(|t| !t.trim().is_empty()))
    }
    #[cfg(not(windows))]
    {
        Ok(None)
    }
}

/// Save a token. Only Windows has a secure store; elsewhere this is refused with the explanation the UI shows.
pub fn save(typed: &str) -> Result<()> {
    #[cfg(windows)]
    {
        save_in(&user_store(), typed)
    }
    #[cfg(not(windows))]
    {
        let _ = typed;
        Err(Error::Unsupported(
            "saving a GitHub token is not available on this system because there is no secure credential store; set GITHUB_TOKEN or GH_TOKEN in the environment instead".into(),
        ))
    }
}

fn save_in(store: &dyn SecretStore, typed: &str) -> Result<()> {
    let token = validate(typed).map_err(|m| Error::Settings(m.to_string()))?;
    store.set(SECRET_NAME, &token)?;
    match store.get(SECRET_NAME)? {
        Some(back) if back == token => Ok(()),
        _ => Err(Error::Settings("the GitHub token was saved but could not be read back from the credential store".into())),
    }
}

fn remove_in(store: &dyn SecretStore) -> Result<()> {
    store.delete(SECRET_NAME)
}

/// Remove the saved token, if any. The environment token becomes active again.
pub fn remove() -> Result<()> {
    #[cfg(windows)]
    {
        remove_in(&user_store())
    }
    #[cfg(not(windows))]
    {
        Ok(())
    }
}

/// The status the settings page may read: no token value and no path into the store.
pub fn status() -> Status {
    let saved_value = saved().ok().flatten();
    let saved = saved_value.is_some();
    let source = resolve_from_saved(saved_value, |k| std::env::var(k).ok()).source;
    Status { saved, source, can_save: can_save(), token_page: TOKEN_PAGE_URL }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::{CredentialStore, MemorySecrets};

    const FAKE_SAVED: &str = "github_pat_FAKE_saved_0123456789abcdef";
    const FAKE_ENV1: &str = "github_pat_FAKE_env1_0123456789abcdef";
    const FAKE_ENV2: &str = "github_pat_FAKE_env2_0123456789abcdef";

    fn env(github: Option<&str>, gh: Option<&str>) -> impl Fn(&str) -> Option<String> {
        let (g, h) = (github.map(str::to_string), gh.map(str::to_string));
        move |k| match k {
            "GITHUB_TOKEN" => g.clone(),
            "GH_TOKEN" => h.clone(),
            _ => None,
        }
    }

    #[test]
    fn saved_wins_over_the_environment_and_removing_falls_back_to_it() {
        let mem = MemorySecrets::default();
        // anonymous when nothing is set at all
        let a = resolve_with(None, env(None, None));
        assert_eq!(a.source(), TokenSource::Anonymous);
        assert!(a.token().is_none());
        // GITHUB_TOKEN wins over GH_TOKEN
        let e = resolve_with(None, env(Some(FAKE_ENV1), Some(FAKE_ENV2)));
        assert_eq!((e.source(), e.token()), (TokenSource::Env, Some(FAKE_ENV1)));
        let e = resolve_with(None, env(Some("  "), Some(FAKE_ENV2)));
        assert_eq!((e.source(), e.token()), (TokenSource::Env, Some(FAKE_ENV2)));
        // a saved token wins over both environment variables, trimmed
        save_in(&mem, &format!("  {FAKE_SAVED}  ")).unwrap();
        let s = resolve_with(Some(&mem), env(Some(FAKE_ENV1), Some(FAKE_ENV2)));
        assert_eq!((s.source(), s.token()), (TokenSource::Saved, Some(FAKE_SAVED)));
        // never printed by Debug
        for r in [&a, &e, &s] {
            let d = format!("{r:?}");
            assert!(d.contains("<hidden>") || !d.contains("github_pat_"));
            assert!(!d.contains(FAKE_SAVED) && !d.contains(FAKE_ENV1) && !d.contains(FAKE_ENV2));
        }
        // removing the saved token returns to GITHUB_TOKEN / GH_TOKEN
        remove_in(&mem).unwrap();
        let after = resolve_with(Some(&mem), env(Some(FAKE_ENV1), Some(FAKE_ENV2)));
        assert_eq!((after.source(), after.token()), (TokenSource::Env, Some(FAKE_ENV1)));
        remove_in(&mem).unwrap();
        let after = resolve_with(Some(&mem), env(None, Some(FAKE_ENV2)));
        assert_eq!((after.source(), after.token()), (TokenSource::Env, Some(FAKE_ENV2)));
        let after = resolve_with(Some(&mem), env(None, None));
        assert_eq!(after.source(), TokenSource::Anonymous);
    }

    #[test]
    fn invalid_values_are_refused_without_repeating_them_and_nothing_is_stored() {
        let mem = MemorySecrets::default();
        for bad in ["", "   ", "github_pat_FAKE with space", "github_pat_FAKE\nnewline", "github_pat_FAKE\u{7f}", &"x".repeat(MAX_TOKEN_LEN + 1)] {
            let err = save_in(&mem, bad).unwrap_err().to_string();
            assert!(!err.contains("github_pat_FAKE"), "{err}");
            assert!(mem.get(SECRET_NAME).unwrap().is_none(), "nothing stored for {bad:?}");
        }
        // the validation message never contains the rejected value
        let err = validate("github_pat_FAKE_secret value").unwrap_err();
        assert!(!err.contains("github_pat_FAKE_secret"));
    }

    #[test]
    fn status_carries_no_token_and_names_the_source() {
        let st = Status { saved: true, source: TokenSource::Saved, can_save: cfg!(windows), token_page: TOKEN_PAGE_URL };
        let json = serde_json::to_string(&st).unwrap();
        assert!(!json.contains("github_pat_"));
        assert!(json.contains("\"source\":\"saved\""));
        assert!(json.contains(TOKEN_PAGE_URL));
        let anonymous = serde_json::to_value(TokenSource::Anonymous).unwrap();
        assert_eq!(anonymous, "anonymous");
        let env = serde_json::to_value(TokenSource::Env).unwrap();
        assert_eq!(env, "env");
    }

    #[test]
    fn the_target_is_its_own_and_not_the_star_sign_in_entry() {
        let store = CredentialStore::new("Plinth");
        assert_eq!(store.target(SECRET_NAME), "Plinth/secret/github_token");
        assert_ne!(store.target(SECRET_NAME), "Plinth/github");
        assert_ne!(store.target(SECRET_NAME), store.target(crate::secrets::HF_TOKEN));
    }

    #[cfg(not(windows))]
    #[test]
    fn linux_offers_no_saving_and_never_reads_the_file_store() {
        assert!(!can_save());
        assert_eq!(saved().unwrap(), None);
        let err = save(FAKE_SAVED).unwrap_err().to_string();
        assert!(err.contains("not available") && err.contains("GITHUB_TOKEN"), "{err}");
        assert!(!err.contains(FAKE_SAVED));
        remove().unwrap();
        let st = status();
        assert!(!st.saved && !st.can_save);
    }

    /// The real Credential Manager under a throw-away prefix that is deleted even if an assertion fails.
    #[cfg(all(test, windows))]
    #[test]
    fn the_real_credential_manager_roundtrip_stays_in_its_own_isolated_target() {
        struct Cleanup(String);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                crate::secrets::os_delete(&self.0);
            }
        }
        let prefix = format!("Plinth-test-github-token-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
        let store = CredentialStore::new(prefix.clone());
        let target = store.target(SECRET_NAME);
        assert_eq!(target, format!("{prefix}/secret/github_token"));
        assert_ne!(target, "Plinth/github");
        let _cleanup = Cleanup(target.clone());
        assert_eq!(store.get(SECRET_NAME).unwrap(), None);
        save_in(&store, &format!("  {FAKE_SAVED}  ")).unwrap();
        assert_eq!(store.get(SECRET_NAME).unwrap().as_deref(), Some(FAKE_SAVED));
        assert_eq!(crate::secrets::os_read(&target).unwrap().as_deref(), Some(FAKE_SAVED));
        let replacement = "github_pat_FAKE_replacement_9876543210";
        save_in(&store, replacement).unwrap();
        assert_eq!(store.get(SECRET_NAME).unwrap().as_deref(), Some(replacement));
        remove_in(&store).unwrap();
        assert_eq!(store.get(SECRET_NAME).unwrap(), None);
        assert_eq!(crate::secrets::os_read(&target).unwrap(), None);
    }
}
