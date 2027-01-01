//! Host side of Pi's web search tool. The Pi extension never holds the search key or sends a search request itself:
//! it asks the host through the RPC bridge, the host confirms the call in the chat page, re-reads the conversation's
//! switch and the saved search service immediately before dispatch, and then uses the same search client, timeout and
//! result format as ordinary chat. Only the provider host ever appears in messages or logs, never the key or query.

use super::super::search;
use serde_json::{json, Value};

/// The title of the RPC input request the extension uses to ask the host to run an approved search.
pub(crate) const RUN_TITLE: &str = "plinth:web-search-run";

/// What the user allowed for one web_search call, remembered between the confirmation and the extension's run request.
#[derive(Clone)]
pub(super) struct ApprovedSearch {
    pub call_id: String,
    pub query: String,
    /// The call started from a remembered "allow in this conversation" grant rather than a fresh decision.
    pub via_grant: bool,
}

/// Checks a search request from the extension before it is shown or approved. Only the one query argument is accepted.
pub(super) fn prepare_request(input: &Value, enabled: bool, available: bool) -> Result<String, String> {
    search::prepare_request(input, enabled, available)
}

/// Re-reads the saved search settings right before a confirmed call is sent. The switch is checked by the caller.
/// Any change to the provider or the key means the confirmation no longer covers what would be sent. Errors carry a
/// message for the tool card and a log line with the host only.
pub(super) fn check_config(initial: Option<&search::Config>, fresh: Option<search::Config>) -> Result<search::Config, (String, String)> {
    search::check_config(initial, fresh)
}

/// Destination of a remembered permission for web search: the same local route key as ordinary chat (model alias and
/// file) plus the search provider host.
pub(super) fn destination(alias: &str, file: &str, host: &str) -> String {
    search::destination(alias, file, host)
}

/// The value returned to the extension for one executed (or refused) search call.
pub(super) fn response(text: &str, is_error: bool) -> Value {
    json!({ "text": text, "is_error": is_error, "details": {} })
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::super::search::Provider;

    #[test]
    fn request_needs_the_tool_enabled_a_service_and_a_non_empty_query() {
        let input = json!({ "query": "  富士 X100 固件  " });
        let query = prepare_request(&input, true, true).unwrap();
        assert_eq!(query, "  富士 X100 固件  ");
        assert!(prepare_request(&input, false, true).is_err());
        assert!(prepare_request(&input, true, false).is_err());
        assert!(prepare_request(&json!({}), true, true).is_err());
        assert!(prepare_request(&json!({ "query": "  " }), true, true).is_err());
        assert!(prepare_request(&json!({ "query": 7 }), true, true).is_err());
    }

    #[test]
    fn config_check_refuses_any_change_to_provider_or_key_without_echoing_the_key() {
        let old = search::Config { provider: Provider::Brave, key: "BSA-old-secret-key".into() };
        let same = check_config(Some(&old), Some(search::Config { provider: Provider::Brave, key: "BSA-old-secret-key".into() })).unwrap();
        assert_eq!(same.key, "BSA-old-secret-key");
        let key_changed = check_config(Some(&old), Some(search::Config { provider: Provider::Brave, key: "BSA-new-secret-key".into() })).err().expect("key change refused");
        assert!(key_changed.0.contains("密钥已更换"));
        assert!(!key_changed.0.contains("BSA-") && !key_changed.1.contains("BSA-"));
        let provider_changed = check_config(Some(&old), Some(search::Config { provider: Provider::Bocha, key: "bocha-key".into() })).err().expect("provider change refused");
        assert!(provider_changed.0.contains("api.search.brave.com") && provider_changed.0.contains("api.bocha.cn"));
        assert!(!provider_changed.0.contains("bocha-key"));
        let removed = check_config(Some(&old), None).err().expect("removed service refused");
        assert!(removed.0.contains("清除") || removed.0.contains("删除"));
        let missing = check_config(None, None).err().expect("missing service refused");
        assert!(missing.0.contains("没有配置"));
    }
}
