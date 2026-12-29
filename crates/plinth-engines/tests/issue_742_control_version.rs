//! Issue #742 regression: Strata Control bundles from 0.1.95 on carry root `VERSION` + `COMMIT` instead of
//! `BUNDLE.json` (0.1.94 and older). The updater must accept both formats, read the Control version from either,
//! preserve old builds/rollback and still enforce size, SHA-256, `min_runtime` and the start-up checks.
//!
//! Everything here is synthetic: packages are built in memory, the "engine" is `examples/fake_engine.rs`, and the
//! release feed is served from a local loopback server. Nothing leaves the machine.
use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;

use plinth_engines::active;
use plinth_engines::adapter::NoProgress;
use plinth_engines::control;
use plinth_engines::download::{DownloadRequest, Downloader};
use plinth_engines::engine_build::{self, BuildMeta};
use plinth_engines::library::Library;
use plinth_engines::strata::StrataAdapter;
use plinth_engines::update::github::GithubClient;
use plinth_engines::update::other::start_up_test;
use plinth_engines::update::{ChecksumTrust, UpdateOptions, UpdateOutcome, Updater};
use plinth_engines::*;
use sha2::{Digest, Sha256};

fn sha256(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn write_file(path: &Path, bytes: &[u8]) {
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p).unwrap();
    }
    std::fs::write(path, bytes).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755));
    }
}

fn example(name: &str) -> PathBuf {
    let me = std::env::current_exe().unwrap();
    for a in me.ancestors().skip(1) {
        let p = a.join("examples").join(name);
        if p.is_file() {
            return p;
        }
    }
    panic!("{name} was not found above {}: run `cargo test -p plinth-engines` (it builds the examples)", me.display());
}

fn fake_engine() -> Vec<u8> {
    std::fs::read(example(&exe_name("fake_engine"))).unwrap()
}

fn make_tar_gz(entries: &[(String, Vec<u8>)]) -> Vec<u8> {
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut b = tar::Builder::new(gz);
    for (path, data) in entries {
        let mut h = tar::Header::new_gnu();
        h.set_size(data.len() as u64);
        h.set_mode(0o755);
        h.set_cksum();
        b.append_data(&mut h, path.as_str(), data.as_slice()).unwrap();
    }
    let gz = b.into_inner().unwrap();
    gz.finish().unwrap()
}

fn make_zip(entries: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, data) in entries {
        w.start_file(name.as_str(), zip::write::SimpleFileOptions::default()).unwrap();
        w.write_all(data).unwrap();
    }
    w.finish().unwrap().into_inner()
}

type Folder = BTreeMap<String, Vec<u8>>;

fn package(mut manifest: serde_json::Value, files: &[(&str, Vec<u8>)]) -> (Vec<u8>, Folder) {
    let entries: Vec<(String, Vec<u8>)> = files.iter().map(|(path, bytes)| ((*path).to_string(), bytes.clone())).collect();
    let listed: Vec<serde_json::Value> = entries.iter().map(|(p, b)| serde_json::json!({"path": p, "sha256": sha256(b), "bytes": b.len() as u64})).collect();
    manifest["files"] = serde_json::Value::Array(listed);
    let manifest_bytes = serde_json::to_vec_pretty(&manifest).unwrap();
    let mut tar_entries: Vec<(String, Vec<u8>)> = entries.clone();
    tar_entries.push(("engine-component.json".into(), manifest_bytes.clone()));
    let archive = make_tar_gz(&tar_entries);
    let mut folder: Folder = entries.into_iter().collect();
    folder.insert("engine-component.json".into(), manifest_bytes);
    (archive, folder)
}

fn host_platform() -> &'static str {
    if cfg!(windows) { "windows-x86_64" } else { "linux-x86_64" }
}

fn exe_name(stem: &str) -> String {
    if cfg!(windows) { format!("{stem}.exe") } else { stem.to_string() }
}

fn control_python_rel() -> String {
    if cfg!(windows) { "python/python.exe".into() } else { "python/bin/python".into() }
}

fn engine_archive_name(version: &str) -> String {
    format!("strata-q4-lite-{version}-{}-hip-rx9070.tar.gz", host_platform())
}

fn control_archive_name(version: &str) -> String {
    if cfg!(windows) {
        format!("strata-control-{version}-windows-x86_64.zip")
    } else {
        format!("strata-control-{version}-linux-x86_64.tar.gz")
    }
}

fn unified_q4_package(version: &str, min_runtime: Option<&str>, engine_bytes: Vec<u8>) -> (Vec<u8>, Folder) {
    let build = format!(r#"{{"version":"{version}","commit":"synthetic-{version}","backend":"hip","variant":"rx9070"}}"#);
    let strata = exe_name("strata");
    let vision = exe_name("strata-vision");
    let files: Vec<(&str, Vec<u8>)> = vec![
        (strata.as_str(), engine_bytes),
        (vision.as_str(), fake_engine()),
        ("version.txt", format!("{version}\n").into_bytes()),
        ("BUILD.json", build.into_bytes()),
    ];
    let mut manifest = serde_json::json!({
        "schema_version": 2, "id": "strata-q4-lite", "name": "strata-q4-lite", "version": version,
        "platform": host_platform(), "backend": "hip", "variant": "rx9070", "archs": ["gfx1200", "gfx1201"],
        "min_driver": {}, "build_id": format!("synthetic-{version}"), "min_runtime": min_runtime,
        "entrypoint": strata, "shape": "q4_lite", "features": ["strata_on_main"], "signature": null
    });
    if min_runtime.is_none() {
        manifest.as_object_mut().unwrap().remove("min_runtime");
    }
    package(manifest, &files)
}

/// How the synthetic Control archive names its version.
enum Meta {
    /// 0.1.94 and older: `BUNDLE.json` only.
    LegacyBundle,
    /// 0.1.95 and newer: root `VERSION` with a trailing newline plus `COMMIT`.
    Version,
    /// Root `VERSION` with exact bytes (empty/invalid/whitespace cases) plus `COMMIT`.
    RawVersion(Vec<u8>),
    /// No `BUNDLE.json` and no `VERSION`, only `COMMIT`.
    NoVersion,
}

fn make_profile(label: &str) -> Vec<u8> {
    format!("# synthetic make_profile {label}\n").into_bytes()
}

fn control_archive_with(version: &str, label: &str, meta: Meta) -> Vec<u8> {
    let py = control_python_rel();
    let mut entries: Vec<(String, Vec<u8>)> = vec![
        (py, fake_engine()),
        ("serve/server.py".into(), format!("# synthetic control {label}\n").into_bytes()),
        ("tools/qwen4_split_gguf.py".into(), format!("# qwen4 split {label}\n").into_bytes()),
        ("tools/iq_pack.py".into(), format!("# iq pack {label}\n").into_bytes()),
        ("tools/strata_tokenizer.py".into(), format!("# tokenizer {label}\n").into_bytes()),
        ("tools/make_profile.py".into(), make_profile(label)),
    ];
    match meta {
        Meta::LegacyBundle => {
            let bundle = serde_json::json!({"schema_version": 1, "component": "strata-control", "version": version}).to_string().into_bytes();
            entries.push(("BUNDLE.json".into(), bundle));
        }
        Meta::Version => {
            entries.push(("VERSION".into(), format!("{version}\n").into_bytes()));
            entries.push(("COMMIT".into(), b"0123456789abcdef0123456789abcdef01234567\n".to_vec()));
        }
        Meta::RawVersion(bytes) => {
            entries.push(("VERSION".into(), bytes));
            entries.push(("COMMIT".into(), b"0123456789abcdef0123456789abcdef01234567\n".to_vec()));
        }
        Meta::NoVersion => {
            entries.push(("COMMIT".into(), b"0123456789abcdef0123456789abcdef01234567\n".to_vec()));
        }
    }
    if cfg!(windows) {
        make_zip(&entries)
    } else {
        make_tar_gz(&entries)
    }
}

fn control_folder(dir: &Path, version: &str, label: &str, mp: &[u8]) {
    write_file(&dir.join(control_python_rel()), &fake_engine());
    write_file(&dir.join("serve/server.py"), format!("# synthetic control {label}\n").as_bytes());
    write_file(&dir.join("tools/qwen4_split_gguf.py"), format!("# qwen4 split {label}\n").as_bytes());
    write_file(&dir.join("tools/iq_pack.py"), format!("# iq pack {label}\n").as_bytes());
    write_file(&dir.join("tools/strata_tokenizer.py"), format!("# tokenizer {label}\n").as_bytes());
    write_file(&dir.join("tools/make_profile.py"), mp);
    let bundle = serde_json::json!({"schema_version": 1, "component": "strata-control", "version": version}).to_string().into_bytes();
    write_file(&dir.join("BUNDLE.json"), &bundle);
}

struct FixtureDownloader {
    files: HashMap<String, Vec<u8>>,
    requested: Mutex<Vec<String>>,
}

impl Downloader for FixtureDownloader {
    fn download(&self, req: &DownloadRequest, _sink: &dyn plinth_engines::adapter::Progress) -> Result<()> {
        let name = req.dest.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_string();
        self.requested.lock().unwrap().push(name.clone());
        let Some(bytes) = self.files.get(&name) else {
            return Err(Error::Unsupported(format!("fixture has no file named {name}")));
        };
        let actual = sha256(bytes);
        if bytes.len() as u64 != req.expected_size || actual != req.expected_sha256 {
            return Err(Error::HashMismatch { path: req.dest.clone(), expected: req.expected_sha256.clone(), actual });
        }
        write_file(&req.dest, bytes);
        Ok(())
    }
}

fn spawn_routes(listener: TcpListener, routes: HashMap<String, Vec<u8>>) {
    let routes = Arc::new(routes);
    thread::spawn(move || {
        for s in listener.incoming() {
            let Ok(mut s) = s else { return };
            let routes = routes.clone();
            thread::spawn(move || {
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut first = String::new();
                if r.read_line(&mut first).unwrap_or(0) == 0 {
                    return;
                }
                let mut line = String::new();
                loop {
                    line.clear();
                    if r.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                }
                let path = first.split_whitespace().nth(1).unwrap_or("/").to_string();
                let head = first.starts_with("HEAD ");
                if let Some(body) = routes.get(&path) {
                    let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    if !head {
                        let _ = s.write_all(body);
                    }
                } else {
                    let _ = write!(s, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                }
            });
        }
    });
}

struct ReleaseFixture {
    base: String,
    engine_name: String,
    control_name: String,
}

#[allow(clippy::too_many_arguments)]
fn publish_release(
    listener: TcpListener,
    tag: &str,
    engine_version: &str,
    engine: &[u8],
    control_version: &str,
    control: &[u8],
    feed_control_version: &str,
    min_runtime: Option<&str>,
    control_label: &str,
) -> (ReleaseFixture, HashMap<String, Vec<u8>>) {
    let base = format!("http://{}", listener.local_addr().unwrap());
    let url_of = |name: &str| format!("{base}/Niko1221/Strata/releases/download/{tag}/{name}");
    let engine_name = engine_archive_name(engine_version);
    let control_name = control_archive_name(control_version);
    let mp = make_profile(control_label);
    let engine_sha = sha256(engine);
    let control_sha = sha256(control);
    let mp_sha = sha256(&mp);
    let feed = serde_json::json!({
        "schema_version": 1,
        "sequence": 160,
        "control": { "version": feed_control_version, "packages": [
            { "platform": host_platform(), "url": control_name, "size": control.len(), "sha256": control_sha }
        ] },
        "shape_engines": { "packages": [
            { "shape": "q4_lite", "platform": host_platform(), "backend": "hip", "variant": "rx9070", "version": engine_version,
              "url": engine_name, "size": engine.len(), "sha256": engine_sha, "min_runtime": min_runtime }
        ] }
    });
    let feed_bytes = serde_json::to_vec(&feed).unwrap();
    let feed_sha = sha256(&feed_bytes);
    let release = serde_json::json!({
        "tag_name": tag,
        "name": format!("Strata {tag}"),
        "html_url": format!("https://github.com/Niko1221/Strata/releases/tag/{tag}"),
        "published_at": "2026-12-29T07:00:04Z",
        "body": "Synthetic Strata release for issue #742 regression tests.",
        "prerelease": false,
        "assets": [
            { "name": "strata-feed.json", "size": feed_bytes.len(), "digest": format!("sha256:{feed_sha}"), "browser_download_url": url_of("strata-feed.json") },
            { "name": engine_name, "size": engine.len(), "digest": format!("sha256:{engine_sha}"), "browser_download_url": url_of(&engine_name) },
            { "name": control_name, "size": control.len(), "digest": format!("sha256:{control_sha}"), "browser_download_url": url_of(&control_name) },
            { "name": "make_profile.py", "size": mp.len(), "digest": format!("sha256:{mp_sha}"), "browser_download_url": url_of("make_profile.py") }
        ]
    });
    let mut routes = HashMap::new();
    routes.insert("/repos/Niko1221/Strata/releases/latest".to_string(), serde_json::to_vec(&release).unwrap());
    routes.insert(format!("/Niko1221/Strata/releases/download/{tag}/strata-feed.json"), feed_bytes);
    spawn_routes(listener, routes);
    let mut files = HashMap::new();
    files.insert(engine_name.clone(), engine.to_vec());
    files.insert(control_name.clone(), control.to_vec());
    files.insert("make_profile.py".to_string(), mp);
    (ReleaseFixture { base, engine_name, control_name }, files)
}

fn updater_for(lib: &Library, base: &str, files: HashMap<String, Vec<u8>>) -> (Updater, Arc<FixtureDownloader>) {
    let dl = Arc::new(FixtureDownloader { files, requested: Mutex::new(Vec::new()) });
    let gh = GithubClient::new(lib, &[], None).unwrap().with_bases(base, base).with_token(None);
    let u = Updater::new(lib.clone(), &[], None).unwrap().with_github(gh).with_downloader(dl.clone());
    (u, dl)
}

fn snapshot_tree(root: &Path) -> BTreeMap<String, String> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, String>) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(base, &p, out);
            } else if let Ok(b) = std::fs::read(&p) {
                out.insert(p.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/"), sha256(&b));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

fn engine_files_snapshot(dir: &Path) -> BTreeMap<String, String> {
    snapshot_tree(dir)
        .into_iter()
        .filter(|(k, _)| !matches!(k.as_str(), "engine.json" | "plinth-build-manifest.json" | "plinth-caps.json" | "derived-identity.json"))
        .collect()
}

struct Existing {
    dir: PathBuf,
    old_ctl: PathBuf,
    dir_name: String,
}

/// An installed Plinth-managed Strata build pointing at an old-format Control folder (`BUNDLE.json`).
#[allow(clippy::too_many_arguments)]
fn write_existing_build(
    lib: &Library,
    root: &Path,
    version: &str,
    _min_runtime: Option<&str>,
    control_version: &str,
    old_release_tag: &str,
    engine: &[u8],
    folder: &Folder,
    trusted_manifest_assets: bool,
) -> Existing {
    let dir_name = format!("{version}-hip_rdna4");
    let dir = lib.build_dir(EngineId::Strata, &dir_name);
    for (rel, bytes) in folder {
        write_file(&dir.join(rel), bytes);
    }
    let old_mp = make_profile("old-control");
    let old_control = control_archive_with(control_version, "old-control", Meta::LegacyBundle);
    let ctl_rel = PathBuf::from("components").join(format!("strata-control-old-{control_version}"));
    let old_ctl = root.join(&ctl_rel);
    control_folder(&old_ctl, control_version, "old-control", &old_mp);
    write_file(&root.join("models/user-secret.gguf"), b"user data must survive every update and rollback\n");
    let meta = BuildMeta {
        build: BuildRef { engine: EngineId::Strata, version: version.into(), backend: Backend::HipRdna4 },
        commit: Some(format!("synthetic-{version}")),
        server_exe_rel: PathBuf::from(exe_name("strata")),
        linked_components: vec![("gguf_exe".into(), PathBuf::from(exe_name("strata")))],
        external_components: vec![],
        library_components: vec![
            ("python".into(), ctl_rel.join(control_python_rel())),
            ("control_dir".into(), ctl_rel.clone()),
            ("release_json".into(), ctl_rel.join("BUNDLE.json")),
        ],
        imported_from: PathBuf::new(),
    };
    engine_build::write_engine_json(&dir, &meta, InstallMode::Downloaded, true).unwrap();
    let assets = if trusted_manifest_assets {
        vec![
            build_manifest::UpstreamAsset { name: engine_archive_name(version), size: engine.len() as u64, sha256: sha256(engine) },
            build_manifest::UpstreamAsset { name: control_archive_name(control_version), size: old_control.len() as u64, sha256: sha256(&old_control) },
            build_manifest::UpstreamAsset { name: "make_profile.py".into(), size: old_mp.len() as u64, sha256: sha256(&old_mp) },
        ]
    } else {
        vec![]
    };
    build_manifest::write(
        &dir,
        EngineId::Strata,
        version,
        build_manifest::Upstream::new(
            "Niko1221/Strata",
            old_release_tag,
            assets,
            if trusted_manifest_assets { ChecksumTrust::GithubOfficial } else { ChecksumTrust::Pinned },
        ),
    )
    .unwrap();
    active::write(lib, EngineId::Strata, &dir_name, None, "synthetic install").unwrap();
    Existing { dir, old_ctl, dir_name }
}

#[test]
fn control_version_reads_legacy_bundle_and_new_version_file() {
    let t = tempfile::tempdir().unwrap();
    let old = t.path().join("legacy");
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join("BUNDLE.json"), br#"{"schema_version":1,"component":"strata-control","version":"0.1.94"}"#).unwrap();
    assert_eq!(control::control_version_from_release(&old.join("BUNDLE.json")).as_deref(), Some("0.1.94"));
    assert_eq!(control::release_versions(&old.join("BUNDLE.json")), Some(("0.1.94".into(), String::new())));

    let new = t.path().join("new");
    std::fs::create_dir_all(&new).unwrap();
    std::fs::write(new.join("VERSION"), " \r\n0.1.96\t\n").unwrap();
    std::fs::write(new.join("COMMIT"), "0123456789abcdef0123456789abcdef01234567\n").unwrap();
    assert_eq!(control::control_version_from_release(&new.join("VERSION")).as_deref(), Some("0.1.96"));
    assert_eq!(control::release_versions(&new.join("VERSION")), Some(("0.1.96".into(), String::new())));
    // old call sites pass `BUNDLE.json`; a missing BUNDLE.json falls back to the root VERSION beside it.
    assert_eq!(control::control_version_from_release(&new.join("BUNDLE.json")).as_deref(), Some("0.1.96"));
    assert_eq!(control::release_versions(&new.join("BUNDLE.json")), Some(("0.1.96".into(), String::new())));
    assert_eq!(control::find_release_json(&new), Some(new.join("VERSION")));

    // When both files exist the legacy BUNDLE.json is authoritative, as before (even when it is unreadable).
    let both = t.path().join("both");
    std::fs::create_dir_all(&both).unwrap();
    std::fs::write(both.join("BUNDLE.json"), br#"{"schema_version":1,"component":"strata-control","version":"0.1.94"}"#).unwrap();
    std::fs::write(both.join("VERSION"), "0.1.96\n").unwrap();
    assert_eq!(control::control_version_from_release(&both.join("BUNDLE.json")).as_deref(), Some("0.1.94"));
    assert_eq!(control::control_version_from_release(&both.join("VERSION")).as_deref(), Some("0.1.96"));
    assert_eq!(control::find_release_json(&both), Some(both.join("BUNDLE.json")));
    std::fs::write(both.join("BUNDLE.json"), b"{not json").unwrap();
    assert_eq!(control::control_version_from_release(&both.join("BUNDLE.json")), None, "an existing BUNDLE.json wins and is never replaced by VERSION");

    // A source checkout's docs/data/release.json keeps its product/control version pair unchanged.
    let src = t.path().join("checkout");
    std::fs::create_dir_all(src.join("docs/data")).unwrap();
    std::fs::write(src.join("docs/data/release.json"), br#"{"product_version":"0.1.99","control_version":"0.1.96"}"#).unwrap();
    assert_eq!(control::release_versions(&src.join("docs/data/release.json")), Some(("0.1.99".into(), "0.1.96".into())));
    assert_eq!(control::control_version_from_release(&src.join("docs/data/release.json")).as_deref(), Some("0.1.96"));

    // Empty, multi-token, non-version and non-UTF-8 VERSION files are never guessed into a version.
    let bad = t.path().join("bad");
    std::fs::create_dir_all(&bad).unwrap();
    for (i, bytes) in [
        b"".as_slice(),
        b" \r\n\t\n".as_slice(),
        b"not-a-version\n".as_slice(),
        b"0.1.96\n0.1.97\n".as_slice(),
        b"1abc2\n".as_slice(),
        b"1.2x\n".as_slice(),
        b"0.1.999999999999999999999999999999\n".as_slice(),
        &[0xff, 0xfe][..],
    ]
    .into_iter()
    .enumerate()
    {
        std::fs::write(bad.join("VERSION"), bytes).unwrap();
        assert_eq!(control::control_version_from_release(&bad.join("VERSION")), None, "case {i}");
        assert_eq!(control::release_versions(&bad.join("VERSION")), None, "case {i}");
    }
}

#[test]
fn new_format_control_updates_rolls_back_and_reuses_the_cached_component() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("lib");
    let lib = Library::new(root.clone());
    let (engine, folder) = unified_q4_package("0.1.93", Some("0.1.84"), fake_engine());
    let existing = write_existing_build(&lib, &root, "0.1.93", Some("0.1.84"), "0.1.93", "v0.2.42", &engine, &folder, false);
    let old_dir_before = snapshot_tree(&existing.dir);
    let old_ctl_before = snapshot_tree(&existing.old_ctl);
    let user_before = std::fs::read(root.join("models/user-secret.gguf")).unwrap();
    let old_release_json = engine_build::installed_from(&existing.dir).unwrap().components["release_json"].clone();
    assert_eq!(control::control_version_from_release(&old_release_json).as_deref(), Some("0.1.93"));

    let (new_engine, _) = unified_q4_package("0.1.94", Some("0.1.84"), fake_engine());
    let control = control_archive_with("0.1.96", "0184", Meta::Version);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let (fx, files) = publish_release(listener, "v0.2.44", "0.1.94", &new_engine, "0.1.96", &control, "0.1.96", Some("0.1.84"), "0184");
    let (u, dl) = updater_for(&lib, &fx.base, files);

    let r = u.update(EngineId::Strata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(r.outcome, UpdateOutcome::Updated, "{}", r.message);
    assert_eq!((r.from.as_deref(), r.to.as_deref(), r.active_version.as_deref()), (Some("0.1.93"), Some("0.1.94"), Some("0.1.94")));
    let new_dir = lib.build_dir(EngineId::Strata, "0.1.94-hip_rdna4");
    let new_build = engine_build::installed_from(&new_dir).expect("the updated build");
    let new_ctl = new_build.components["control_dir"].clone();
    assert!(new_ctl.join("VERSION").is_file(), "new format Control keeps VERSION");
    assert!(new_ctl.join("COMMIT").is_file(), "new format Control keeps COMMIT");
    assert!(!new_ctl.join("BUNDLE.json").exists(), "new format Control has no BUNDLE.json");
    assert_eq!(new_build.components["release_json"], new_ctl.join("VERSION"), "release_json names the file the version comes from");
    assert_eq!(control::control_version_from_release(&new_build.components["release_json"]).as_deref(), Some("0.1.96"));
    assert_eq!(StrataAdapter::control_version_of(&new_build).unwrap(), "strata-control 0.1.96");
    let smoke = start_up_test(&new_build, &t.path().join("smoke-new"));
    assert!(smoke.passed, "{:?}", smoke.failure);

    // Old build, old Control folder and user data are byte-for-byte untouched.
    assert_eq!(snapshot_tree(&existing.dir), old_dir_before, "old engine folder untouched");
    assert_eq!(snapshot_tree(&existing.old_ctl), old_ctl_before, "old Control folder untouched");
    assert_eq!(std::fs::read(root.join("models/user-secret.gguf")).unwrap(), user_before);
    assert_eq!(active::read(&lib, EngineId::Strata).unwrap().previous.as_deref(), Some(existing.dir_name.as_str()));

    // A new-format companion passes the cached-component check; check() offers no needless repair.
    let checked = u.check(EngineId::Strata, true);
    assert!(!checked.control_repair, "{checked:?}");
    assert!(!checked.update_available, "{checked:?}");

    // Rollback restores the old build with its legacy BUNDLE.json record intact and readable.
    let back = u.rollback(EngineId::Strata, false).unwrap();
    assert_eq!((back.from.as_str(), back.to.as_str()), ("0.1.94", "0.1.93"));
    let old_after = engine_build::installed_from(&existing.dir).unwrap();
    assert_eq!(old_after.components["release_json"], old_release_json);
    assert_eq!(control::control_version_from_release(&old_release_json).as_deref(), Some("0.1.93"));
    assert_eq!(snapshot_tree(&existing.old_ctl), old_ctl_before);

    // Forward again reuses the installed 0.1.94 build without downloading.
    let requests_before = dl.requested.lock().unwrap().len();
    let fwd = u.update(EngineId::Strata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(fwd.outcome, UpdateOutcome::SwitchedToExisting, "{}", fwd.message);
    assert_eq!(dl.requested.lock().unwrap().len(), requests_before, "reused build downloads nothing");

    // A newer engine release carrying the same new-format Control bytes reuses the content-addressed component.
    let (engine_195, _) = unified_q4_package("0.1.95", Some("0.1.96"), fake_engine());
    let listener2 = TcpListener::bind("127.0.0.1:0").unwrap();
    let (fx2, files2) = publish_release(listener2, "v0.2.45", "0.1.95", &engine_195, "0.1.96", &control, "0.1.96", Some("0.1.96"), "0184");
    let (u2, dl2) = updater_for(&lib, &fx2.base, files2);
    let r2 = u2
        .update(EngineId::Strata, &UpdateOptions { force_refresh: true, ..Default::default() }, &NoProgress)
        .unwrap();
    assert_eq!(r2.outcome, UpdateOutcome::Updated, "{}", r2.message);
    let newest = engine_build::installed_from(&lib.build_dir(EngineId::Strata, "0.1.95-hip_rdna4")).unwrap();
    assert_eq!(newest.components["control_dir"], new_ctl, "the verified 0.1.96 component was reused instead of extracted again");
    assert_eq!(newest.components["release_json"], new_ctl.join("VERSION"));
    assert!(dl2.requested.lock().unwrap().contains(&fx2.engine_name), "the newer engine was fetched");
}

#[test]
fn legacy_bundle_control_update_still_works_and_is_recorded_as_before() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("lib");
    let lib = Library::new(root.clone());
    let (engine, folder) = unified_q4_package("0.1.93", Some("0.1.84"), fake_engine());
    let existing = write_existing_build(&lib, &root, "0.1.93", Some("0.1.84"), "0.1.93", "v0.2.42", &engine, &folder, false);
    let old_ctl_before = snapshot_tree(&existing.old_ctl);

    let (new_engine, _) = unified_q4_package("0.1.94", Some("0.1.84"), fake_engine());
    let control = control_archive_with("0.1.94", "legacy", Meta::LegacyBundle);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let (fx, files) = publish_release(listener, "v0.2.44", "0.1.94", &new_engine, "0.1.94", &control, "0.1.94", Some("0.1.84"), "legacy");
    let (u, _) = updater_for(&lib, &fx.base, files);
    let r = u.update(EngineId::Strata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(r.outcome, UpdateOutcome::Updated, "{}", r.message);
    let new_build = engine_build::installed_from(&lib.build_dir(EngineId::Strata, "0.1.94-hip_rdna4")).unwrap();
    let new_ctl = new_build.components["control_dir"].clone();
    assert!(new_ctl.join("BUNDLE.json").is_file());
    assert!(!new_ctl.join("VERSION").exists());
    assert_eq!(new_build.components["release_json"], new_ctl.join("BUNDLE.json"));
    assert_eq!(control::control_version_from_release(&new_build.components["release_json"]).as_deref(), Some("0.1.94"));
    let checked = u.check(EngineId::Strata, true);
    assert!(!checked.control_repair, "{checked:?}");
    assert_eq!(snapshot_tree(&existing.old_ctl), old_ctl_before);
    let back = u.rollback(EngineId::Strata, false).unwrap();
    assert_eq!((back.from.as_str(), back.to.as_str()), ("0.1.94", "0.1.93"));
}

#[test]
fn missing_empty_or_invalid_version_control_is_refused_and_keeps_the_old_build() {
    let cases: [(&str, Meta, &str); 9] = [
        ("missing VERSION and BUNDLE", Meta::NoVersion, "BUNDLE.json or VERSION"),
        ("empty VERSION", Meta::RawVersion(Vec::new()), "VERSION"),
        ("whitespace-only VERSION", Meta::RawVersion(b" \r\n\t\n".to_vec()), "VERSION"),
        ("non-version text", Meta::RawVersion(b"not-a-version\n".to_vec()), "VERSION"),
        ("multiple tokens", Meta::RawVersion(b"0.1.96\n0.1.97\n".to_vec()), "VERSION"),
        ("non-version characters", Meta::RawVersion(b"1abc2\n".to_vec()), "VERSION"),
        ("non-version suffix", Meta::RawVersion(b"1.2x\n".to_vec()), "VERSION"),
        ("numeric overflow", Meta::RawVersion(b"0.1.999999999999999999999999999999\n".to_vec()), "VERSION"),
        ("non-UTF-8 VERSION", Meta::RawVersion(vec![0xff, 0xfe]), "VERSION"),
    ];
    for (case, meta, needle) in cases {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("lib");
        let lib = Library::new(root.clone());
        let (engine, folder) = unified_q4_package("0.1.93", Some("0.1.84"), fake_engine());
        let existing = write_existing_build(&lib, &root, "0.1.93", Some("0.1.84"), "0.1.93", "v0.2.42", &engine, &folder, false);
        let old_dir_before = snapshot_tree(&existing.dir);
        let old_ctl_before = snapshot_tree(&existing.old_ctl);
        let active_before = std::fs::read(lib.engines_dir(EngineId::Strata).join("active.json")).unwrap();
        let user_before = std::fs::read(root.join("models/user-secret.gguf")).unwrap();

        let (new_engine, _) = unified_q4_package("0.1.94", Some("0.1.84"), fake_engine());
        let control = control_archive_with("0.1.96", "invalid", meta);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let (fx, files) = publish_release(listener, "v0.2.44", "0.1.94", &new_engine, "0.1.96", &control, "0.1.96", Some("0.1.84"), "invalid");
        let (u, _) = updater_for(&lib, &fx.base, files);
        let report = u.update(EngineId::Strata, &UpdateOptions::default(), &NoProgress).unwrap();
        assert_eq!(report.outcome, UpdateOutcome::Failed, "{case}: {}", report.message);
        assert_eq!(report.failed_step.as_deref(), Some("unpack"), "{case}: {}", report.message);
        assert!(report.message.contains(needle), "{case}: expected {needle:?} in {}", report.message);
        assert_eq!(std::fs::read(lib.engines_dir(EngineId::Strata).join("active.json")).unwrap(), active_before, "{case}");
        assert_eq!(snapshot_tree(&existing.dir), old_dir_before, "{case}: old engine folder changed");
        assert_eq!(snapshot_tree(&existing.old_ctl), old_ctl_before, "{case}: old Control folder changed");
        assert_eq!(std::fs::read(root.join("models/user-secret.gguf")).unwrap(), user_before, "{case}");
        assert!(!lib.build_dir(EngineId::Strata, "0.1.94-hip_rdna4").exists(), "{case}: a failed update left a new build folder");
    }
}

#[test]
fn new_format_control_min_runtime_is_enforced_against_the_actual_version_file() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("lib");
    let lib = Library::new(root.clone());
    let (engine, folder) = unified_q4_package("0.1.93", Some("0.1.84"), fake_engine());
    let existing = write_existing_build(&lib, &root, "0.1.93", Some("0.1.84"), "0.1.93", "v0.2.42", &engine, &folder, false);
    let old_dir_before = snapshot_tree(&existing.dir);
    let old_ctl_before = snapshot_tree(&existing.old_ctl);
    let active_before = std::fs::read(lib.engines_dir(EngineId::Strata).join("active.json")).unwrap();

    // The feed claims Control 0.1.97 (so lookup passes), but the archive's VERSION says 0.1.96.
    let (new_engine, _) = unified_q4_package("0.1.94", Some("0.1.97"), fake_engine());
    let control = control_archive_with("0.1.96", "min-runtime", Meta::Version);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let (fx, files) = publish_release(listener, "v0.2.44", "0.1.94", &new_engine, "0.1.96", &control, "0.1.97", Some("0.1.97"), "min-runtime");
    let (u, _) = updater_for(&lib, &fx.base, files);
    let report = u.update(EngineId::Strata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(report.outcome, UpdateOutcome::Failed, "{}", report.message);
    assert_eq!(report.failed_step.as_deref(), Some("unpack"), "{}", report.message);
    assert!(report.message.contains("0.1.97") && report.message.contains("0.1.96"), "{}", report.message);
    assert_eq!(std::fs::read(lib.engines_dir(EngineId::Strata).join("active.json")).unwrap(), active_before);
    assert_eq!(snapshot_tree(&existing.dir), old_dir_before);
    assert_eq!(snapshot_tree(&existing.old_ctl), old_ctl_before);
    assert!(!lib.build_dir(EngineId::Strata, "0.1.94-hip_rdna4").exists());
}

#[test]
fn companion_repair_installs_new_format_control_and_records_it() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("lib");
    let lib = Library::new(root.clone());
    let version = "0.1.94";
    let engine = fake_engine();
    let (engine_archive, engine_folder) = unified_q4_package(version, Some("0.1.96"), engine.clone());
    let existing = write_existing_build(&lib, &root, version, Some("0.1.96"), "0.1.93", "v0.2.42", &engine_archive, &engine_folder, true);
    let engine_files_before = engine_files_snapshot(&existing.dir);
    let old_ctl_before = snapshot_tree(&existing.old_ctl);
    let active_before = std::fs::read(lib.engines_dir(EngineId::Strata).join("active.json")).unwrap();
    let user_before = std::fs::read(root.join("models/user-secret.gguf")).unwrap();

    let new_control = control_archive_with("0.1.96", "new-0196", Meta::Version);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let (fx, files) = publish_release(listener, "v0.2.44", version, &engine_archive, "0.1.96", &new_control, "0.1.96", Some("0.1.96"), "new-0196");
    let (u, dl) = updater_for(&lib, &fx.base, files);

    let before = u.check(EngineId::Strata, true);
    assert!(before.control_repair, "the old 0.1.93 companion must be offered a repair: {before:?}");
    assert!(before.update_available, "{before:?}");

    let r = u.update(EngineId::Strata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(r.outcome, UpdateOutcome::Updated, "{}", r.message);
    assert_eq!((r.from.as_deref(), r.to.as_deref(), r.active_version.as_deref()), (Some(version), Some(version), Some(version)));
    assert!(r.message.contains("Control 0.1.96"), "{}", r.message);
    let requested = dl.requested.lock().unwrap().clone();
    assert!(requested.contains(&fx.control_name), "{requested:?}");
    assert!(requested.contains(&"make_profile.py".to_string()), "{requested:?}");
    assert!(!requested.contains(&fx.engine_name), "repair kept the engine archive: {requested:?}");

    let repaired = engine_build::installed_from(&existing.dir).unwrap();
    let new_ctl = repaired.components["control_dir"].clone();
    assert_ne!(new_ctl, existing.old_ctl);
    assert!(new_ctl.join("VERSION").is_file());
    assert!(new_ctl.join("COMMIT").is_file());
    assert!(!new_ctl.join("BUNDLE.json").exists());
    assert_eq!(repaired.components["release_json"], new_ctl.join("VERSION"));
    assert_eq!(std::fs::read_to_string(new_ctl.join("VERSION")).unwrap().trim(), "0.1.96");
    assert_eq!(std::fs::read(new_ctl.join("tools/make_profile.py")).unwrap(), make_profile("new-0196"));
    assert_eq!(engine_files_snapshot(&existing.dir), engine_files_before, "engine package files untouched by repair");
    assert_eq!(snapshot_tree(&existing.old_ctl), old_ctl_before, "old Control folder kept");
    assert_eq!(std::fs::read(root.join("models/user-secret.gguf")).unwrap(), user_before);
    assert_eq!(std::fs::read(lib.engines_dir(EngineId::Strata).join("active.json")).unwrap(), active_before, "same-version repair keeps active.json");
    let manifest = build_manifest::verify(&existing.dir).expect("repaired build manifest verifies");
    assert_eq!(manifest.upstream.release_tag, "v0.2.44");
    let smoke = start_up_test(&repaired, &t.path().join("smoke-repaired"));
    assert!(smoke.passed, "{:?}", smoke.failure);

    let after = u.check(EngineId::Strata, true);
    assert!(!after.control_repair, "{after:?}");
    assert!(!after.update_available, "{after:?}");
    let requests_before = dl.requested.lock().unwrap().len();
    let again = u.update(EngineId::Strata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(again.outcome, UpdateOutcome::AlreadyLatest, "{}", again.message);
    assert_eq!(dl.requested.lock().unwrap().len(), requests_before, "repaired build is idempotent");
}
