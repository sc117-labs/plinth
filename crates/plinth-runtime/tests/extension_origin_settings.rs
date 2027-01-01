//! Synthetic, isolated regression tests for the browser-extension origin setting.
//! Only tempfile stores are used; the real settings folder and credential store are never opened.

use plinth_runtime::settings::{Settings, SettingsStore};

const CHROME_A: &str = "chrome-extension://abcdefghijklmnopabcdefghijklmnop";
const CHROME_B: &str = "chrome-extension://ponmlkjihgfedcbaponmlkjihgfedcba";
const FIREFOX_A: &str = "moz-extension://01234567-89ab-cdef-0123-456789abcdef";

#[test]
fn default_and_old_settings_deny_extension_origins() {
    let old: Settings = serde_json::from_str(r#"{"schema":1,"api":{"thinking_off_by_default":false}}"#).unwrap();
    assert_eq!(old.api.extension_origin, None);
    assert_eq!(Settings::default().api.extension_origin, None);
}

#[test]
fn one_exact_canonical_extension_origin_round_trips_in_the_existing_api_section() {
    let dir = tempfile::tempdir().unwrap();
    let store = SettingsStore::at(dir.path().join("settings.json"));

    let mut chrome = Settings::default();
    chrome.api.extension_origin = Some(CHROME_A.to_string());
    chrome.validate().unwrap();
    assert_eq!(chrome.api.extension_origin.as_deref(), Some(CHROME_A));
    assert!(!chrome.remote.enabled && !chrome.lan.enabled && chrome.remote.access_key.is_none());
    store.save(&chrome).unwrap();
    assert_eq!(store.load().unwrap().api.extension_origin.as_deref(), Some(CHROME_A));

    // Edge/Chromium share the chrome-extension scheme; Firefox uses the moz-extension UUID origin.
    let mut firefox = Settings::default();
    firefox.api.extension_origin = Some(FIREFOX_A.to_string());
    firefox.validate().unwrap();
    store.save(&firefox).unwrap();
    assert_eq!(store.load().unwrap().api.extension_origin.as_deref(), Some(FIREFOX_A));

    // Clearing the selection, including a whitespace-only field, is the default deny again.
    let mut cleared = firefox.clone();
    cleared.api.extension_origin = Some("  ".to_string());
    cleared.validate().unwrap();
    assert_eq!(cleared.api.extension_origin, None);
    store.save(&cleared).unwrap();
    assert_eq!(store.load().unwrap().api.extension_origin, None);
}

#[test]
fn only_canonical_chrome_edge_and_firefox_origins_are_accepted() {
    for bad in [
        // Chrome/Edge: exactly 32 chars from a-p, lower-case.
        "chrome-extension://ABCDEFGHIJKLMNOPABCDEFGHIJKLMNOP",
        "chrome-extension://abcdefghijklmnopabcdefghijklmno",
        "chrome-extension://abcdefghijklmnopabcdefghijklmnopq",
        "chrome-extension://abcdefghijklmnopabcdefghijklmnoq",
        "chrome-extension://abcdefghijklmnopabcdefghijklmnop/",
        "chrome-extension://abcdefghijklmnopabcdefghijklmnop:80",
        "chrome-extension://user@abcdefghijklmnopabcdefghijklmnop",
        "chrome-extension://*",
        "chrome-extension://abcdefghijklmnopabcdefghijklmnop,*",
        "chrome-extension://abcdefghijklmnopabcdefghijklmnop,chrome-extension://ponmlkjihgfedcbaponmlkjihgfedcba",
        // Firefox: one canonical lower-case UUID host, nothing else.
        "moz-extension://01234567-89ab-cdef-0123-456789abcde",
        "moz-extension://01234567-89AB-CDEF-0123-456789ABCDEF",
        "moz-extension://not-a-uuid",
        "moz-extension://01234567-89ab-cdef-0123-456789abcdef/",
        "moz-extension://01234567-89ab-cdef-0123-456789abcdef:1",
        "moz-extension://*",
        "moz-extension://01234567-89ab-cdef-0123-456789abcdef,01234567-89ab-cdef-0123-456789abcdee",
        // Other schemes, including web pages that merely look like extensions.
        "https://abcdefghijklmnopabcdefghijklmnop",
        "http://abcdefghijklmnopabcdefghijklmnop",
        "safari-web-extension://01234567-89ab-cdef-0123-456789abcdef",
        "file:///tmp/extension",
    ] {
        let mut s = Settings::default();
        s.api.extension_origin = Some(bad.to_string());
        assert!(s.validate().is_err(), "must be refused: {bad}");
    }
    for good in [CHROME_A, CHROME_B, FIREFOX_A] {
        let mut s = Settings::default();
        s.api.extension_origin = Some(good.to_string());
        s.validate().unwrap_or_else(|e| panic!("must be accepted {good}: {e}"));
        assert_eq!(s.api.extension_origin.as_deref(), Some(good));
    }
}
