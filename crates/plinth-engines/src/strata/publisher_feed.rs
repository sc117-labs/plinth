//! Strata's publisher-signed update feed.
//!
//! Strata publishes `strata-feed.json` (and, on arm64 Linux, `strata-feed-linux-aarch64.json`) with a detached
//! `strata-feed.json.sig`. The signature is a small JSON object:
//!
//! ```json
//! {"alg":"ed25519","key_id":"5d1bc23abbeffd0d","value":"<base64 64-byte signature>"}
//! ```
//!
//! The signature is over the exact bytes of the feed file. Plinth embeds the publisher's public key(s) below and
//! verifies those raw bytes **before** parsing a single field of the feed. It never fetches a trust key at runtime.
//! A rotation is a new entry in [`PUBLISHER_KEYS`], shipped in a new Plinth build.
//!
//! The feed is the source of truth for the engine and Control packages of a Strata release. Files it lists by
//! exact name, byte size and SHA-256 are as trusted as Plinth's own signed engine manifest (and a pin). Like the
//! manifest, the highest accepted `sequence` is remembered per feed file so an older feed cannot replace a newer
//! one. Unlike the manifest, the feed is signed by the upstream publisher rather than by Plinth's own release key.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use base64::prelude::{Engine as _, BASE64_STANDARD};
use ring::signature::{UnparsedPublicKey, ED25519};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::library::Library;

/// The embedded publisher public keys: `(key_id lowercase hex, base64 32-byte Ed25519 public key)`.
///
/// Upstream's `terminal/strata_control/update_keys.json` at tag v0.2.47 publishes key
/// `5d1bc23abbeffd0d` with public key `KjnXZB0T1r3dmBNot8h+c4rTicRtllg1LH9fUlTw4ZY=`. Add a new entry when
/// upstream rotates keys; the old entries stay so older releases keep verifying.
pub const PUBLISHER_KEYS: &[(&str, &str)] = &[(
    "5d1bc23abbeffd0d",
    "KjnXZB0T1r3dmBNot8h+c4rTicRtllg1LH9fUlTw4ZY=",
)];

/// The feed's own identifier and channel that every accepted document must carry.
pub const FEED_ID: &str = "strata-updates";
pub const CHANNEL: &str = "stable";
pub const SCHEMA_VERSION: u32 = 1;

/// The main feed file; the arm64 Linux feed has its own sequence watermark.
pub const MAIN_FEED: &str = "strata-feed.json";
pub const LINUX_ARM64_FEED: &str = "strata-feed-linux-aarch64.json";

/// Compiled-in floor from the verified v0.2.47 feed (sequence 173). A fresh or corrupt watermark
/// cannot make Plinth accept an older feed.
pub const MIN_SEQUENCE: u64 = 173;

/// The cache file in `<library>/cache/engines/` holding the accepted sequence per feed file.
const TRUST_FILE: &str = "strata-feed-trust.json";

/// One file the feed lists: exact name, byte size and SHA-256.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedFile {
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

/// What can be wrong with a publisher feed source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// The signature does not verify with a key Plinth trusts, or names a key Plinth does not trust.
    /// **Stops the walk** — a source that presents a bad signature is never bypassed.
    Signature(String),
    /// The feed says it is older than one already accepted for this feed file.
    Replay { offered: u64, accepted: u64 },
    /// The feed says it is past its validity time. Blocks new installs; never blocks launching an
    /// already installed package that carries this feed and signature.
    Expired { at: String },
    /// The feed or its signature file is not the document it claims to be.
    Malformed(String),
    /// No source produced a valid feed (the collected reasons).
    Unreachable(Vec<String>),
}

impl Problem {
    /// Whether a fetch walk stops here rather than trying the next mirror.
    pub fn stops_the_walk(&self) -> bool {
        matches!(self, Problem::Signature(_))
    }

    pub fn sentence(&self) -> String {
        match self {
            Problem::Signature(detail) => format!(
                "The Strata publisher feed was not accepted: {detail}. Nothing was installed from it."
            ),
            Problem::Replay { offered, accepted } => format!(
                "A source offered Strata publisher feed #{offered}, but #{accepted} was already accepted for this feed file, so it was refused (an older feed must not replace a newer one)."
            ),
            Problem::Expired { at } => format!(
                "The Strata publisher feed expired on {at}, so new installs from it were refused (an installed engine still starts)."
            ),
            Problem::Malformed(detail) => format!(
                "The Strata publisher feed could not be used: {detail}."
            ),
            Problem::Unreachable(reasons) => {
                if reasons.is_empty() {
                    "The Strata publisher feed could not be fetched: no source was asked.".into()
                } else {
                    format!("The Strata publisher feed could not be used: {}.", reasons.join("; "))
                }
            }
        }
    }
}

#[derive(Debug, Clone)]
struct Key {
    id: String,
    public: Vec<u8>,
}

fn parse_keys(keys: &[(&str, &str)]) -> Vec<Key> {
    keys.iter()
        .filter_map(|(id, public)| {
            let bytes = BASE64_STANDARD.decode(public.trim()).ok()?;
            (bytes.len() == 32 && !id.trim().is_empty()).then(|| Key {
                id: id.trim().to_ascii_lowercase(),
                public: bytes,
            })
        })
        .collect()
}

/// Parsed feed contents, before sequence/expiry policy is applied.
#[derive(Debug, Clone)]
struct ParsedFeed {
    files: BTreeMap<String, FeedFile>,
    sequence: u64,
    generated_at: Option<String>,
    expires_at: Option<String>,
    expires_secs: Option<i64>,
}

/// A publisher feed whose signature verified with an embedded key and whose fields were validated.
///
/// Fields are private so installation-side code can only consume a value produced by [`Trust`],
/// [`TrustedPublisherFeed::verify_stored`] or their explicit test-key counterparts.
#[derive(Debug, Clone)]
pub struct TrustedPublisherFeed {
    files: BTreeMap<String, FeedFile>,
    sequence: u64,
    generated_at: Option<String>,
    expires_at: Option<String>,
    expires_secs: Option<i64>,
    raw: Vec<u8>,
    signature: String,
    via: Option<String>,
    notes: Vec<String>,
}

impl TrustedPublisherFeed {
    /// The exact bytes the signature covers, kept with an installed package so reopen can verify it offline.
    pub fn raw(&self) -> &[u8] {
        &self.raw
    }

    /// The exact detached `.sig` JSON text.
    pub fn signature(&self) -> &str {
        &self.signature
    }

    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    pub fn generated_at(&self) -> Option<&str> {
        self.generated_at.as_deref()
    }

    pub fn expires_at(&self) -> Option<&str> {
        self.expires_at.as_deref()
    }

    pub fn via(&self) -> Option<&str> {
        self.via.as_deref()
    }

    pub fn notes(&self) -> &[String] {
        &self.notes
    }

    pub(crate) fn with_source(mut self, via: String, notes: Vec<String>) -> Self {
        self.via = Some(via);
        self.notes = notes;
        self
    }

    /// The exact file entry the feed lists, if any.
    pub fn asset(&self, name: &str) -> Option<&FeedFile> {
        self.files.get(name)
    }

    /// Every file the feed lists, sorted by name.
    pub fn files(&self) -> impl Iterator<Item = &FeedFile> {
        self.files.values()
    }

    pub fn file_count(&self) -> usize {
        self.files.len()
    }

    /// Whether the feed lists exactly this file name, byte size and SHA-256.
    pub fn matches(&self, name: &str, size: u64, sha256: &str) -> bool {
        self.files
            .get(name)
            .is_some_and(|f| f.size == size && f.sha256.eq_ignore_ascii_case(sha256))
    }

    /// Whether the feed lists an exact entry for an installed/offered package's source archive.
    pub fn matches_asset(&self, asset: &crate::strata::packages::Asset) -> bool {
        self.matches(&asset.source.name, asset.source.size, &asset.source.sha256)
    }

    /// Freshness check for a feed authorizing a *new* installation (not a reopen).
    ///
    /// Re-reads the persisted per-feed watermark under a library-wide lock, applies the compiled-in
    /// minimum sequence, and checks `expires_at` against the current clock. Reopening an installed
    /// package deliberately does not call this.
    pub fn check_new_install(
        &self,
        feed_file: &str,
        library: &Library,
    ) -> Result<(), Problem> {
        self.check_new_install_at(feed_file, library, now_secs())
    }

    /// [`Self::check_new_install`] with an injected clock for tests.
    pub fn check_new_install_at(
        &self,
        feed_file: &str,
        library: &Library,
        now: i64,
    ) -> Result<(), Problem> {
        let cache = library.root().join("cache").join("engines").join(TRUST_FILE);
        let _lock = open_cache_lock(&cache)?;
        let state = read_state_file(&cache);
        let accepted = state
            .feeds
            .get(feed_file)
            .copied()
            .unwrap_or(0)
            .max(MIN_SEQUENCE);
        if self.sequence < accepted {
            return Err(Problem::Replay {
                offered: self.sequence,
                accepted,
            });
        }
        if let (Some(at), Some(secs)) = (&self.expires_at, self.expires_secs) {
            if secs < now {
                return Err(Problem::Expired { at: at.clone() });
            }
        }
        Ok(())
    }

    /// Re-verify a stored feed and its signature with the keys embedded in Plinth.
    ///
    /// This is the register/reopen/recheck path. Expiry and the live anti-replay watermark are
    /// deliberately not applied here: a validly signed feed kept with an installed package still proves
    /// what the package is when Plinth is offline, when the feed has expired, or when a newer feed no
    /// longer lists that version. The signature itself is always checked again.
    pub fn verify_stored(bytes: &[u8], signature: &str) -> Result<Self, Problem> {
        Self::verify_stored_with_keys(bytes, signature, PUBLISHER_KEYS)
    }

    /// [`Self::verify_stored`] with an explicit key list (tests use a committed test key).
    pub fn verify_stored_with_keys(
        bytes: &[u8],
        signature: &str,
        keys: &[(&str, &str)],
    ) -> Result<Self, Problem> {
        let parsed = verify_and_parse_with_keys(bytes, signature, keys)?;
        Ok(Self::from_parsed(bytes, signature, parsed))
    }

    fn from_parsed(bytes: &[u8], signature: &str, parsed: ParsedFeed) -> Self {
        Self {
            files: parsed.files,
            sequence: parsed.sequence,
            generated_at: parsed.generated_at,
            expires_at: parsed.expires_at,
            expires_secs: parsed.expires_secs,
            raw: bytes.to_vec(),
            signature: signature.to_string(),
            via: None,
            notes: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct State {
    /// Highest accepted sequence per feed file name (`strata-feed.json`, `strata-feed-linux-aarch64.json`, ...).
    #[serde(default)]
    feeds: BTreeMap<String, u64>,
    #[serde(default)]
    accepted_at: Option<String>,
}

/// The trusted key set and per-feed-file replay watermark, optionally persisted in the library.
pub struct Trust {
    keys: Vec<Key>,
    state: State,
    cache: Option<PathBuf>,
}

impl std::fmt::Debug for Trust {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("publisher_feed::Trust")
            .field("keys", &self.key_ids())
            .field("feeds", &self.state.feeds)
            .field("cache", &self.cache)
            .finish()
    }
}

impl Trust {
    /// The embedded keys with the library's persisted per-feed sequence watermark.
    pub fn in_library(lib: &Library) -> Self {
        Self::with_pinned(&lib.root().join("cache").join("engines"))
    }

    /// [`Trust::in_library`] for a cache folder given directly.
    pub fn with_pinned(cache_dir: &Path) -> Self {
        let mut t = Self::with_keys(PUBLISHER_KEYS);
        t.cache = Some(cache_dir.join(TRUST_FILE));
        t.load();
        t
    }

    /// An in-memory trust set for tests or a caller that pins keys another way.
    pub fn with_keys(keys: &[(&str, &str)]) -> Self {
        Self {
            keys: parse_keys(keys),
            state: State::default(),
            cache: None,
        }
    }


    pub fn key_ids(&self) -> Vec<String> {
        self.keys.iter().map(|k| k.id.clone()).collect()
    }

    pub fn highest(&self, feed_file: &str) -> u64 {
        self.state.feeds.get(feed_file).copied().unwrap_or(0)
    }

    fn load(&mut self) {
        let Some(path) = &self.cache else { return };
        self.state = read_state_file(path);
    }

    fn save(&self) {
        let Some(path) = &self.cache else { return };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = path.with_extension("json.tmp");
        if let Ok(bytes) = serde_json::to_vec_pretty(&self.state) {
            if std::fs::write(&tmp, bytes).is_ok() {
                let _ = std::fs::rename(&tmp, path);
            }
        }
    }

    /// Accept a freshly fetched feed for a new install/update.
    ///
    /// Checks the raw bytes' signature first, then the document identity, the per-feed-file sequence
    /// watermark and expiry. A signature failure stops the caller's walk; replay or expiry is refused
    /// without changing the watermark. Accepted sequences are persisted when a cache is configured.
    pub fn accept(
        &mut self,
        feed_file: &str,
        bytes: &[u8],
        signature: &str,
    ) -> Result<TrustedPublisherFeed, Problem> {
        self.accept_at(feed_file, bytes, signature, now_secs())
    }

    /// [`Trust::accept`] with an injected clock for exact expiry boundary tests.
    pub fn accept_at(
        &mut self,
        feed_file: &str,
        bytes: &[u8],
        signature: &str,
        now: i64,
    ) -> Result<TrustedPublisherFeed, Problem> {
        let parsed = verify_and_parse(bytes, signature, &self.keys)?;
        // Re-read the persisted state under a library-wide lock so two updater instances sharing a
        // library cannot regress the watermark; the lock is held through the monotonic update+save.
        let _lock = match &self.cache {
            Some(cache) => Some(open_cache_lock(cache)?),
            None => None,
        };
        let mut state = match &self.cache {
            Some(cache) => read_state_file(cache),
            None => self.state.clone(),
        };
        let accepted = state
            .feeds
            .get(feed_file)
            .copied()
            .unwrap_or(0)
            .max(MIN_SEQUENCE);
        if parsed.sequence < accepted {
            return Err(Problem::Replay {
                offered: parsed.sequence,
                accepted,
            });
        }
        if let (Some(at), Some(secs)) = (&parsed.expires_at, parsed.expires_secs) {
            if secs < now {
                return Err(Problem::Expired { at: at.clone() });
            }
        }
        let previous = state.feeds.insert(feed_file.to_string(), parsed.sequence);
        if previous != Some(parsed.sequence) {
            state.accepted_at = Some(crate::library::utc_iso(std::time::SystemTime::now()));
        }
        self.state = state;
        if previous != Some(parsed.sequence) {
            self.save();
        }
        Ok(TrustedPublisherFeed::from_parsed(bytes, signature, parsed))
    }
}

fn read_state_file(path: &Path) -> State {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<State>(&bytes).ok())
        .unwrap_or_default()
}

fn open_cache_lock(cache_file: &Path) -> Result<std::fs::File, Problem> {
    let lock_path = cache_file.with_extension("lock");
    if let Some(dir) = lock_path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| {
            Problem::Malformed(format!("the feed trust lock folder cannot be created: {e}"))
        })?;
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
        .map_err(|e| Problem::Malformed(format!("the feed trust lock cannot be opened: {e}")))?;
    fs4::FileExt::lock(&file)
        .map_err(|e| Problem::Malformed(format!("the feed trust lock cannot be taken: {e}")))?;
    Ok(file)
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Verifies the detached signature over the exact raw feed bytes, then parses and validates the feed.
fn verify_and_parse(
    bytes: &[u8],
    signature: &str,
    keys: &[Key],
) -> Result<ParsedFeed, Problem> {
    verify_signature(bytes, signature, keys)?;
    parse_feed(bytes)
}

fn verify_and_parse_with_keys(
    bytes: &[u8],
    signature: &str,
    keys: &[(&str, &str)],
) -> Result<ParsedFeed, Problem> {
    verify_and_parse(bytes, signature, &parse_keys(keys))
}

fn verify_signature(bytes: &[u8], signature: &str, keys: &[Key]) -> Result<(), Problem> {
    #[derive(Deserialize)]
    struct SignatureDoc {
        alg: String,
        key_id: String,
        value: String,
    }
    let doc: SignatureDoc = serde_json::from_str(signature)
        .map_err(|e| Problem::Malformed(format!("the signature file could not be read: {e}")))?;
    if doc.alg != "ed25519" {
        return Err(Problem::Malformed(format!(
            "the signature uses algorithm {:?}, not ed25519",
            doc.alg
        )));
    }
    let wanted = doc.key_id.trim().to_ascii_lowercase();
    let Some(key) = keys.iter().find(|k| k.id == wanted) else {
        return Err(Problem::Signature(format!(
            "it is signed by key {}, which Plinth does not trust",
            doc.key_id
        )));
    };
    let sig = BASE64_STANDARD
        .decode(doc.value.trim())
        .map_err(|e| Problem::Malformed(format!("the signature value is not base64: {e}")))?;
    if sig.len() != 64 {
        return Err(Problem::Malformed(format!(
            "the signature is {} bytes, not 64",
            sig.len()
        )));
    }
    UnparsedPublicKey::new(&ED25519, &key.public)
        .verify(bytes, &sig)
        .map_err(|_| Problem::Signature("the signature does not match these bytes".into()))
}

fn parse_feed(bytes: &[u8]) -> Result<ParsedFeed, Problem> {
    let root: Value = serde_json::from_slice(bytes)
        .map_err(|e| Problem::Malformed(format!("the feed could not be read: {e}")))?;
    let obj = root
        .as_object()
        .ok_or_else(|| Problem::Malformed("the feed is not a JSON object".into()))?;
    let schema = obj
        .get("schema_version")
        .and_then(Value::as_u64)
        .ok_or_else(|| Problem::Malformed("the feed has no schema_version".into()))?;
    if schema != SCHEMA_VERSION as u64 {
        return Err(Problem::Malformed(format!(
            "the feed uses format {schema}, which this Plinth does not read"
        )));
    }
    let feed_id = obj
        .get("feed")
        .and_then(Value::as_str)
        .ok_or_else(|| Problem::Malformed("the feed has no feed name".into()))?;
    if feed_id != FEED_ID {
        return Err(Problem::Malformed(format!(
            "the document is feed {feed_id:?}, not {FEED_ID:?}"
        )));
    }
    let channel = obj
        .get("channel")
        .and_then(Value::as_str)
        .ok_or_else(|| Problem::Malformed("the feed has no channel".into()))?;
    if channel != CHANNEL {
        return Err(Problem::Malformed(format!(
            "the document is channel {channel:?}, not {CHANNEL:?}"
        )));
    }
    let sequence = obj
        .get("sequence")
        .and_then(Value::as_u64)
        .filter(|n| *n > 0)
        .ok_or_else(|| Problem::Malformed("the feed has no positive sequence".into()))?;
    let generated_at = match obj.get("generated_at") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => return Err(Problem::Malformed("generated_at is not a string".into())),
    };
    let (expires_at, expires_secs) = match obj.get("expires_at") {
        None | Some(Value::Null) => (None, None),
        Some(Value::String(s)) => {
            let secs = crate::build_manifest::parse_rfc3339_utc(s).ok_or_else(|| {
                Problem::Malformed(format!("expires_at {s:?} is not an RFC 3339 time"))
            })?;
            (Some(s.clone()), Some(secs))
        }
        Some(_) => {
            return Err(Problem::Malformed(
                "expires_at is not an RFC 3339 time or null".into(),
            ))
        }
    };

    let mut files: BTreeMap<String, FeedFile> = BTreeMap::new();
    for section in ["engine", "shape_engines", "dsv41", "drafters", "control"] {
        let Some(group) = obj.get(section) else {
            continue;
        };
        let group_obj = group
            .as_object()
            .ok_or_else(|| Problem::Malformed(format!("feed section {section} is not an object")))?;
        let Some(packages) = group_obj.get("packages") else {
            continue;
        };
        let packages = packages
            .as_array()
            .ok_or_else(|| Problem::Malformed(format!("feed section {section} packages is not a list")))?;
        for row in packages {
            let row = row.as_object().ok_or_else(|| {
                Problem::Malformed(format!("a package in feed section {section} is not an object"))
            })?;
            let url = row
                .get("url")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| Problem::Malformed(format!("a package in {section} has no URL")))?;
            let leaf = url.rsplit(['/', '\\']).next().unwrap_or("").trim();
            let name = match row.get("name") {
                Some(Value::String(s)) if !s.trim().is_empty() => s.trim().to_string(),
                Some(Value::Null) | None => leaf.to_string(),
                Some(_) => {
                    return Err(Problem::Malformed(format!(
                        "a package in {section} has an invalid name"
                    )))
                }
            };
            if name.is_empty()
                || name != leaf
                || name.contains(['/', '\\'])
                || matches!(name.as_str(), "." | "..")
            {
                return Err(Problem::Malformed(format!(
                    "{name:?} is not the file name of its URL in feed section {section}"
                )));
            }
            let size = row
                .get("size")
                .and_then(Value::as_u64)
                .filter(|n| *n > 0)
                .ok_or_else(|| Problem::Malformed(format!("{name} has no positive size")))?;
            let sha = row
                .get("sha256")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| plinth_core::hash::is_valid_sha256(s))
                .ok_or_else(|| Problem::Malformed(format!("{name} has an invalid SHA-256")))?;
            let entry = FeedFile {
                name: name.clone(),
                size,
                sha256: sha,
            };
            match files.get(&name) {
                Some(old) if old.size != entry.size || old.sha256 != entry.sha256 => {
                    return Err(Problem::Malformed(format!(
                        "{name} is listed twice with different checksums, so neither can be trusted"
                    )));
                }
                Some(_) => {}
                None => {
                    files.insert(name, entry);
                }
            }
        }
    }
    Ok(ParsedFeed {
        files,
        sequence,
        generated_at,
        expires_at,
        expires_secs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Vec<u8> {
        let p = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join("strata-publisher-feed")
            .join(name);
        std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
    }

    fn fixture_text(name: &str) -> String {
        String::from_utf8(fixture(name)).unwrap()
    }

    /// Test key committed only in the test fixtures; it is never in [`PUBLISHER_KEYS`].
    const TEST_KEY_ID: &str = "0a1b2c3d4e5f6071";
    const TEST_KEY: &str = "DDmAuLRBQjq1HMn5wH1xg5C5qnMhh1utSyMWP9bhrBU=";

    fn test_trust() -> Trust {
        Trust::with_keys(&[(TEST_KEY_ID, TEST_KEY)])
    }

    #[test]
    fn the_real_v047_feed_and_signature_verify_with_the_embedded_key() {
        let feed = fixture("strata-feed.json");
        let sig = fixture_text("strata-feed.json.sig");
        let doc = TrustedPublisherFeed::verify_stored(&feed, &sig).unwrap();
        assert_eq!(doc.sequence(), 173);
        assert_eq!(doc.generated_at(), Some("2026-12-30T13:40:46Z"));
        assert_eq!(doc.expires_at(), None);
        let control = doc
            .asset("strata-control-0.1.99-windows-x86_64.zip")
            .expect("control package");
        assert_eq!(control.size, 64_452_145);
        assert_eq!(
            control.sha256,
            "0be0d8b392bb18b8820d10653b5b49cdcf0bc151e351bbe18a0c18911bb6f79d"
        );
        let engine = doc
            .asset("strata-q4-lite-0.1.99-windows-x86_64-cuda-cuda13.tar.gz")
            .expect("engine package");
        assert_eq!(engine.size, 702_076_075);
        assert!(doc.file_count() > 100);
    }

    #[test]
    fn the_production_key_is_not_the_fixture_key() {
        let production = Trust::with_keys(PUBLISHER_KEYS);
        assert_eq!(production.key_ids(), vec!["5d1bc23abbeffd0d".to_string()]);
        let test = test_trust();
        assert!(!production.key_ids().iter().any(|id| test.key_ids().contains(id)));
    }

    #[test]
    fn one_altered_byte_in_the_raw_feed_is_refused_before_parsing() {
        let feed = fixture("strata-feed.json");
        let sig = fixture_text("strata-feed.json.sig");
        let mut changed = feed.clone();
        let i = changed.len() / 2;
        changed[i] ^= 1;
        let e = TrustedPublisherFeed::verify_stored(&changed, &sig).unwrap_err();
        assert!(matches!(e, Problem::Signature(_)), "{e:?}");
        assert!(e.stops_the_walk());
        assert!(e.sentence().contains("signature does not match"), "{}", e.sentence());
    }

    #[test]
    fn an_unknown_key_id_is_refused_and_stops_the_walk() {
        let feed = fixture("strata-feed.json");
        let mut sig: Value = serde_json::from_str(&fixture_text("strata-feed.json.sig")).unwrap();
        sig["key_id"] = Value::String("ffffffffffffffff".into());
        let e = TrustedPublisherFeed::verify_stored(&feed, &sig.to_string()).unwrap_err();
        assert!(matches!(e, Problem::Signature(_)), "{e:?}");
        assert!(e.stops_the_walk());
        assert!(e.sentence().contains("does not trust"), "{}", e.sentence());

        // A valid signature by the test key is refused when only the production key is trusted.
        let other_feed = fixture("test-feed-seq-171.json");
        let other_sig = fixture_text("test-feed-seq-171.json.sig");
        let e = TrustedPublisherFeed::verify_stored(&other_feed, &other_sig).unwrap_err();
        assert!(matches!(e, Problem::Signature(_)), "{e:?}");
    }

    #[test]
    fn a_lower_sequence_for_the_same_feed_file_is_refused_while_another_feed_file_is_independent() {
        let mut t = test_trust();
        let newer = t
            .accept("strata-feed.json", &fixture("test-feed-seq-174.json"), &fixture_text("test-feed-seq-174.json.sig"))
            .unwrap();
        assert_eq!(newer.sequence(), 174);
        assert_eq!(t.highest("strata-feed.json"), 174);

        let e = t
            .accept("strata-feed.json", &fixture("test-feed-seq-171.json"), &fixture_text("test-feed-seq-171.json.sig"))
            .unwrap_err();
        assert_eq!(e, Problem::Replay { offered: 171, accepted: 174 });
        assert!(!e.stops_the_walk());
        assert!(e.sentence().contains("#171") && e.sentence().contains("#174"), "{}", e.sentence());

        // The same sequence is allowed (a refresh of the current feed).
        t.accept("strata-feed.json", &fixture("test-feed-seq-174.json"), &fixture_text("test-feed-seq-174.json.sig"))
            .unwrap();
        // Another feed file has its own watermark.
        let other = t
            .accept("strata-feed-linux-aarch64.json", &fixture("test-feed-seq-174.json"), &fixture_text("test-feed-seq-174.json.sig"))
            .unwrap();
        assert_eq!(other.sequence(), 174);
        assert_eq!(t.highest("strata-feed.json"), 174);
    }

    #[test]
    fn the_compiled_minimum_sequence_refuses_older_feeds_even_with_fresh_or_corrupt_watermarks() {
        let mut fresh = test_trust();
        let e = fresh
            .accept("strata-feed.json", &fixture("test-feed-seq-171.json"), &fixture_text("test-feed-seq-171.json.sig"))
            .unwrap_err();
        assert_eq!(e, Problem::Replay { offered: 171, accepted: MIN_SEQUENCE });
        assert_eq!(MIN_SEQUENCE, 173, "the v0.2.47 feed sequence");

        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache").join("engines");
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(cache.join(TRUST_FILE), b"{ this is not json").unwrap();
        let mut t = Trust::with_pinned(&cache);
        t.keys = test_trust().keys;
        let e = t
            .accept("strata-feed.json", &fixture("test-feed-seq-171.json"), &fixture_text("test-feed-seq-171.json.sig"))
            .unwrap_err();
        assert_eq!(e, Problem::Replay { offered: 171, accepted: MIN_SEQUENCE });
        t.accept("strata-feed.json", &fixture("test-feed-seq-174.json"), &fixture_text("test-feed-seq-174.json.sig"))
            .unwrap();
        assert_eq!(t.highest("strata-feed.json"), 174);
    }

    #[test]
    fn two_trust_instances_sharing_a_library_cannot_lower_the_persisted_watermark() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache").join("engines");
        let mut older = Trust::with_pinned(&cache);
        older.keys = test_trust().keys;
        let mut newer = Trust::with_pinned(&cache);
        newer.keys = test_trust().keys;
        // Both start with the same (fresh) watermark. The newer instance advances first...
        newer
            .accept("strata-feed.json", &fixture("test-feed-seq-174.json"), &fixture_text("test-feed-seq-174.json.sig"))
            .unwrap();
        // ...then the older instance must re-read the persisted value under the lock and refuse 171.
        let e = older
            .accept("strata-feed.json", &fixture("test-feed-seq-171.json"), &fixture_text("test-feed-seq-171.json.sig"))
            .unwrap_err();
        assert_eq!(e, Problem::Replay { offered: 171, accepted: 174 });
        let state: serde_json::Value = serde_json::from_slice(&std::fs::read(cache.join(TRUST_FILE)).unwrap()).unwrap();
        assert_eq!(state["feeds"]["strata-feed.json"], 174);
    }

    #[test]
    fn install_freshness_checks_expiry_and_the_persisted_watermark() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::new(dir.path());
        let expired = TrustedPublisherFeed::verify_stored_with_keys(
            &fixture("test-feed-expired.json"),
            &fixture_text("test-feed-expired.json.sig"),
            &[(TEST_KEY_ID, TEST_KEY)],
        )
        .unwrap();
        assert!(matches!(
            expired.check_new_install("strata-feed.json", &lib),
            Err(Problem::Expired { .. })
        ));

        let mut t = Trust::with_pinned(&dir.path().join("cache").join("engines"));
        t.keys = test_trust().keys;
        t.accept("strata-feed.json", &fixture("test-feed-seq-174.json"), &fixture_text("test-feed-seq-174.json.sig"))
            .unwrap();
        let old = TrustedPublisherFeed::verify_stored_with_keys(
            &fixture("test-feed-seq-174.json"),
            &fixture_text("test-feed-seq-174.json.sig"),
            &[(TEST_KEY_ID, TEST_KEY)],
        )
        .unwrap();
        assert!(old.check_new_install("strata-feed.json", &lib).is_ok());
        let rejected = TrustedPublisherFeed::verify_stored_with_keys(
            &fixture("test-feed-seq-171.json"),
            &fixture_text("test-feed-seq-171.json.sig"),
            &[(TEST_KEY_ID, TEST_KEY)],
        )
        .unwrap();
        assert_eq!(
            rejected.check_new_install("strata-feed.json", &lib),
            Err(Problem::Replay { offered: 171, accepted: 174 })
        );
    }

    #[test]
    fn sequence_watermark_persists_in_the_library_per_feed_file() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::new(dir.path());
        {
            let mut t = Trust::in_library(&lib);
            t.keys = test_trust().keys;
            t.accept("strata-feed.json", &fixture("test-feed-seq-174.json"), &fixture_text("test-feed-seq-174.json.sig"))
                .unwrap();
        }
        let mut t = Trust::with_pinned(&dir.path().join("cache").join("engines"));
        t.keys = test_trust().keys;
        assert_eq!(t.highest("strata-feed.json"), 174);
        let e = t
            .accept("strata-feed.json", &fixture("test-feed-seq-171.json"), &fixture_text("test-feed-seq-171.json.sig"))
            .unwrap_err();
        assert_eq!(e, Problem::Replay { offered: 171, accepted: 174 });
    }

    #[test]
    fn an_expired_feed_blocks_new_installs_but_still_verifies_as_a_stored_install_proof() {
        let bytes = fixture("test-feed-expired.json");
        let sig = fixture_text("test-feed-expired.json.sig");
        let mut t = test_trust();
        let e = t
            .accept("strata-feed.json", &bytes, &sig)
            .unwrap_err();
        assert!(matches!(&e, Problem::Expired { at } if at == "2020-01-01T00:00:00Z"), "{e:?}");
        assert!(e.sentence().contains("expired on 2020-01-01"), "{}", e.sentence());
        assert_eq!(t.highest("strata-feed.json"), 0, "an expired feed does not move the watermark");

        // Re-verifying the stored feed for launch ignores expiry, but still checks the signature.
        let stored = TrustedPublisherFeed::verify_stored_with_keys(&bytes, &sig, &[(TEST_KEY_ID, TEST_KEY)])
            .expect("stored expired feed still verifies");
        assert_eq!(stored.expires_at(), Some("2020-01-01T00:00:00Z"));
        assert!(stored.asset("strata-control-0.1.99-windows-x86_64.zip").is_some());
        let mut changed = bytes.clone();
        let i = changed.len() / 2;
        changed[i] ^= 1;
        assert!(matches!(
            TrustedPublisherFeed::verify_stored_with_keys(&changed, &sig, &[(TEST_KEY_ID, TEST_KEY)]),
            Err(Problem::Signature(_))
        ));
    }

    #[test]
    fn feed_identity_channel_schema_and_duplicate_checksums_are_strict() {
        let good: Value = serde_json::from_slice(&fixture("strata-feed.json")).unwrap();
        let mut v = good.clone();
        v["feed"] = Value::String("other".into());
        assert!(matches!(parse_feed(&serde_json::to_vec(&v).unwrap()), Err(Problem::Malformed(_))));
        let mut v = good.clone();
        v["channel"] = Value::String("beta".into());
        assert!(matches!(parse_feed(&serde_json::to_vec(&v).unwrap()), Err(Problem::Malformed(_))));
        let mut v = good.clone();
        v["schema_version"] = Value::from(2);
        assert!(matches!(parse_feed(&serde_json::to_vec(&v).unwrap()), Err(Problem::Malformed(_))));
        let mut v = good.clone();
        v["sequence"] = Value::from(0);
        assert!(matches!(parse_feed(&serde_json::to_vec(&v).unwrap()), Err(Problem::Malformed(_))));
        let mut v = good.clone();
        v["expires_at"] = Value::String("not-a-time".into());
        assert!(matches!(parse_feed(&serde_json::to_vec(&v).unwrap()), Err(Problem::Malformed(_))));
        let mut v = good.clone();
        let mut row = v["control"]["packages"][0].clone();
        row["sha256"] = Value::String("aa".repeat(32));
        row["size"] = Value::from(5);
        v["engine"]["packages"].as_array_mut().unwrap().push(row);
        let name = v["control"]["packages"][0]["url"].as_str().unwrap().to_string();
        let mut dup = v["control"]["packages"][0].clone();
        dup["sha256"] = Value::String("bb".repeat(32));
        v["control"]["packages"].as_array_mut().unwrap().push(dup);
        let _ = name;
        assert!(matches!(parse_feed(&serde_json::to_vec(&v).unwrap()), Err(Problem::Malformed(_))));
    }
}
