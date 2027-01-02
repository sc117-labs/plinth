//! One-click update of PolyStrata and Basalt against a local fake GitHub and a stand-in engine (`examples/fake_engine.rs`, built by
//! `cargo test`): sources and trust, the start-up test, rollback, going back to a build that is already there, and every way an
//! update has to leave the old build alone. (Strata's source is covered by unit tests in `update/other.rs`; the real update of
//! all three engines is proved by hand against github.com.) Nothing leaves the machine.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use plinth_engines::adapter::{NoProgress, Progress, ProgressEvent};
use plinth_engines::engine_build;
use plinth_engines::instances::{EngineRef, LaunchParams, ModelRef};
use plinth_engines::update::github::GithubClient;
use plinth_engines::update::other::{read_record, CompatStatus};
use plinth_engines::update::{ChecksumTrust, UpdateOptions, UpdateOutcome, UpdateSupport, Updater};
use plinth_core::msg::Code;
use plinth_engines::*;
use plinth_hub::gguf::builder::{GgufBuilder, V};
use sha2::{Digest, Sha256};

// ---- the fake server ---------------------------------------------------------------------------

#[derive(Default)]
struct St {
    /// repo -> (tag, files)
    releases: HashMap<String, (String, Vec<(String, Vec<u8>)>)>,
    omit_digest: bool,
    corrupt: bool,
    dl_hits: usize,
}

struct Fake {
    base: String,
    st: Arc<Mutex<St>>,
}

fn sha(b: &[u8]) -> String {
    hex::encode(Sha256::digest(b))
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

fn zip_of(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut buf = Vec::new();
    {
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
        let o = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for (n, b) in files {
            w.start_file(*n, o).unwrap();
            w.write_all(b).unwrap();
        }
        w.finish().unwrap();
    }
    buf
}

fn engine_exe() -> Vec<u8> {
    std::fs::read(example("fake_engine.exe")).unwrap()
}

fn poly_zip(label: &str, src: &str) -> (String, Vec<u8>) {
    let platform = if cfg!(target_os = "linux") { "linux-x64" } else { "windows-x64" };
    let build = format!(
        r#"{{"source": "release", "version": "0.1.66", "platform": "{platform}", "cuda": "13.0", "src": "{src}", "polystrata": "{label}"}}"#
    );
    (
        format!("strata-poly-windows-x64-{src}.zip"),
        zip_of(&[("strata-poly.exe", engine_exe()), ("strata-vision.exe", engine_exe()), ("BUILD.json", build.into_bytes()), ("version.txt", label.as_bytes().to_vec())]),
    )
}

const POLY_FIXTURE_CONTROL_COMMIT: &str = "2b4f42c548a8bd87aaaaaaaaaaaaaaaaaaaaaaaa";

fn poly_hip_zip(_label: &str, src: &str) -> (String, Vec<u8>) {
    let build = format!(
        r#"{{"source":"release-hip","backend":"hip","platform":"windows-x64","family":"rdna3","version":"0.1.66","src":"{src}","vision":"none","lib_dirs":["rocm/bin"],"rocm":"10.2.0a20260930","portable":true}}"#
    );
    (
        format!("strata-poly-windows-x64-hip-rdna3-{src}.zip"),
        zip_of(&[("strata-poly.exe", engine_exe()), ("strata-vision.exe", engine_exe()), ("BUILD.json", build.into_bytes())]),
    )
}

fn poly_control_fixture() -> (String, Vec<u8>) {
    let root = format!("PolyStrata-{POLY_FIXTURE_CONTROL_COMMIT}/terminal");
    (
        format!("polystrata-control-{POLY_FIXTURE_CONTROL_COMMIT}.zip"),
        zip_of(&[
            (&format!("{root}/serve/server.py"), b"# serves strata-poly pair\n".to_vec()),
            (&format!("{root}/tools/strata_tokenizer.py"), b"# tokenizer llama4\n".to_vec()),
        ]),
    )
}

fn basalt_zip(tag: &str, format_version: u32) -> (String, Vec<u8>) {
    let top = format!("basalt-{tag}-windows-x64");
    let f = |n: &str| format!("{top}/{n}");
    (
        format!("{top}.zip"),
        zip_of(&[
            (&f("bin/basalt.exe"), engine_exe()),
            (&f("bin/version.txt"), tag.as_bytes().to_vec()),
            (&f("serve/__init__.py"), b"".to_vec()),
            (&f("tools/model_file.py"), format!("MAGIC = b\"BASALTMF\"\nVERSION = {format_version}\n").into_bytes()),
            (&f("requirements.txt"), b"pypdf==7.0.1\n".to_vec()),
        ]),
    )
}

/// A v0.8-style release: the server verifies `uv.lock` at the build root, so the package carries it and pyproject.toml.
fn basalt_lock_zip(tag: &str, format_version: u32, lock: &str) -> (String, Vec<u8>) {
    let top = format!("basalt-{tag}-windows-x64");
    let f = |n: &str| format!("{top}/{n}");
    (
        format!("{top}.zip"),
        zip_of(&[
            (&f("bin/basalt.exe"), engine_exe()),
            (&f("bin/version.txt"), tag.as_bytes().to_vec()),
            (&f("serve/__init__.py"), b"".to_vec()),
            (&f("tools/model_file.py"), format!("MAGIC = b\"BASALTMF\"\nVERSION = {format_version}\n").into_bytes()),
            (&f("pyproject.toml"), b"[project]\nname = \"basalt\"\n".to_vec()),
            (&f("uv.lock"), lock.as_bytes().to_vec()),
        ]),
    )
}

/// The converter source of a stand-in release whose `convert.py --help` is valid for a real Python.
fn converter_zip_for_python(tag: &str) -> (String, Vec<u8>) {
    let top = format!("basalt-{tag}");
    let mut files: Vec<(String, Vec<u8>)> = plinth_engines::basalt::CONVERTER_FILES
        .iter()
        .map(|f| {
            let body = if *f == "convert.py" { "print('--gguf --out --no-vision --compat-bf16 --mmproj --verify')\n".to_string() } else { format!("# {tag} {f}\n") };
            (format!("{top}/tools/convert/{f}"), body.into_bytes())
        })
        .collect();
    files.push((format!("{top}/data/draft-vocab/qwen4-mtp.txt"), b"0\n1\n".to_vec()));
    let refs: Vec<(&str, Vec<u8>)> = files.iter().map(|(n, b)| (n.as_str(), b.clone())).collect();
    (format!("basalt-{tag}-source.zip"), zip_of(&refs))
}

fn test_python() -> Option<PathBuf> {
    let candidates = std::env::var("PLINTH_TEST_PYTHON").ok().into_iter().chain(["python".to_string(), "python3".to_string(), "py".to_string()]);
    plinth_runtime::dialogs::no_system_error_dialogs();
    candidates
        .into_iter()
        .find(|c| std::process::Command::new(c).arg("--version").output().is_ok_and(|o| o.status.success()))
        .map(PathBuf::from)
}

const LOCK_DEPS: [(&str, &str); 9] = [
    ("jinja2", "3.1.6"),
    ("markupsafe", "3.0.3"),
    ("numpy", "2.5.3"),
    ("pillow", "12.3.0"),
    ("pypdf", "7.0.1"),
    ("psutil", "7.2.2"),
    ("pyyaml", "6.0.3"),
    ("regex", "2026.9.10"),
    ("tqdm", "4.70.1"),
];

fn lock_text_for(deps: &[(&str, &str)]) -> String {
    let names = deps.iter().map(|(n, _)| format!("{{ name = \"{n}\" }}")).collect::<Vec<_>>().join(", ");
    let mut lock = format!("version = 1\n\n[[package]]\nname = \"basalt\"\nversion = \"0\"\nsource = {{ virtual = \".\" }}\ndependencies = [{names}]\n");
    for (n, v) in deps {
        lock.push_str(&format!("\n[[package]]\nname = \"{n}\"\nversion = \"{v}\"\n"));
    }
    lock
}

fn make_venv(py: &Path, dir: &Path) -> Option<(PathBuf, PathBuf)> {
    plinth_runtime::dialogs::no_system_error_dialogs();
    let ok = std::process::Command::new(py).args(["-m", "venv", "--without-pip"]).arg(dir).output().is_ok_and(|o| o.status.success());
    if !ok {
        return None;
    }
    if cfg!(windows) {
        Some((dir.join("Scripts").join("python.exe"), dir.join("Lib").join("site-packages")))
    } else {
        let site = std::fs::read_dir(dir.join("lib")).ok()?.flatten().map(|e| e.path().join("site-packages")).find(|p| p.is_dir())?;
        Some((dir.join("bin").join("python"), site))
    }
}

fn install_dist_info(site: &Path, deps: &[(&str, &str)]) {
    std::fs::create_dir_all(site).unwrap();
    for (name, version) in deps {
        let d = site.join(format!("{name}-{version}.dist-info"));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("METADATA"), format!("Metadata-Version: 2.1\nName: {name}\nVersion: {version}\n")).unwrap();
    }
}

/// A snapshot of a folder's files and directories (relative path, kind, size, SHA-256), to show that a failed or
/// cancelled update left the shared Python, old build and manifest-covered files untouched.
fn snapshot_tree(dir: &Path) -> Vec<(String, &'static str, u64, String)> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, &'static str, u64, String)>) {
        let mut entries: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let p = e.path();
            let rel = p.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
            if p.is_dir() {
                out.push((rel, "dir", 0, String::new()));
                walk(base, &p, out);
            } else if p.is_file() {
                let bytes = std::fs::read(&p).unwrap();
                out.push((rel, "file", bytes.len() as u64, sha(&bytes)));
            }
        }
    }
    let mut out = Vec::new();
    if dir.is_dir() {
        walk(dir, dir, &mut out);
    }
    out
}

const CONV_REPO: &str = "stand-in/basalt-converter";

/// The converter source of a stand-in Basalt release: `tools/convert` with every file the pack identity is made from, and the
/// draft vocabulary. `marker` is in every file, so the converter of one release is told from another's.
fn converter_zip(tag: &str, marker: &str, leave_out: Option<&str>) -> (String, Vec<u8>) {
    let top = format!("basalt-{tag}");
    let mut files: Vec<(String, Vec<u8>)> = plinth_engines::basalt::CONVERTER_FILES
        .iter()
        .filter(|f| Some(**f) != leave_out)
        .map(|f| (format!("{top}/tools/convert/{f}"), format!("# {marker} {f}\n").into_bytes()))
        .collect();
    files.push((format!("{top}/data/draft-vocab/qwen4-mtp.txt"), b"0\n1\n".to_vec()));
    let refs: Vec<(&str, Vec<u8>)> = files.iter().map(|(n, b)| (n.as_str(), b.clone())).collect();
    (format!("basalt-{tag}-source.zip"), zip_of(&refs))
}

fn leak(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

fn release_json(base: &str, st: &St, repo: &str, tag_asked: Option<&str>) -> Option<String> {
    let (tag, files) = st.releases.get(repo)?;
    if tag_asked.is_some_and(|t| t != tag) {
        return None;
    }
    let assets: Vec<_> = files
        .iter()
        .map(|(n, b)| serde_json::json!({ "name": n, "size": b.len(), "digest": if st.omit_digest { serde_json::Value::Null } else { format!("sha256:{}", sha(b)).into() }, "browser_download_url": format!("{base}/dl/{repo}/{n}") }))
        .collect();
    Some(serde_json::json!({ "tag_name": tag, "name": tag, "html_url": format!("https://github.com/{repo}/releases/tag/{tag}"), "published_at": "2026-12-05T00:00:00Z", "prerelease": false, "body": "notes", "assets": assets }).to_string())
}

fn start_fake() -> Fake {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let st = Arc::new(Mutex::new(St::default()));
    let (st2, base2) = (st.clone(), base.clone());
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { return };
            let (st, base) = (st2.clone(), base2.clone());
            std::thread::spawn(move || {
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut first = String::new();
                r.read_line(&mut first).unwrap();
                let mut range = None;
                loop {
                    let mut h = String::new();
                    if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                        break;
                    }
                    if let Some(v) = h.to_ascii_lowercase().strip_prefix("range:") {
                        range = v.trim().strip_prefix("bytes=").and_then(|v| v.split_once('-'))
                            .and_then(|(a,b)| Some((a.parse::<usize>().ok()?, b.parse::<usize>().ok())));
                    }
                }
                let path = first.split_whitespace().nth(1).unwrap_or("/").to_string();
                let mut st = st.lock().unwrap();
                let (code, body): (&str, Vec<u8>) = if let Some(rest) = path.strip_prefix("/dl/") {
                    if first.starts_with("GET") {
                        st.dl_hits += 1;
                    }
                    let (repo, name) = rest.rsplit_once('/').map(|(a, b)| (a.to_string(), b.to_string())).unwrap_or_default();
                    match st.releases.get(&repo).and_then(|(_, f)| f.iter().find(|(n, _)| *n == name)) {
                        Some((_, b)) => {
                            let mut b = b.clone();
                            if st.corrupt {
                                let m = b.len() / 2;
                                b[m] ^= 0xFF;
                            }
                            ("200 OK", b)
                        }
                        None => ("404 Not Found", vec![]),
                    }
                } else if let Some(rest) = path.strip_prefix("/repos/") {
                    let (repo, tail) = rest.split_once("/releases/").unwrap_or((rest, ""));
                    let tag = tail.strip_prefix("tags/");
                    match release_json(&base, &st, repo, tag) {
                        Some(j) => ("200 OK", j.into_bytes()),
                        None => ("404 Not Found", br#"{"message":"Not Found"}"#.to_vec()),
                    }
                } else {
                    ("404 Not Found", vec![])
                };
                if let Some((start,end)) = range.filter(|_| code == "200 OK" && !body.is_empty()) {
                    let end = end.unwrap_or(body.len()-1).min(body.len()-1);
                    if start <= end {
                        let _ = write!(s, "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{end}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len(), end+1-start);
                        let _ = s.write_all(&body[start..=end]);
                        return;
                    }
                }
                let _ = write!(s, "HTTP/1.1 {code}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = s.write_all(&body);
            });
        }
    });
    Fake { base, st }
}

impl Fake {
    fn publish(&self, repo: &str, tag: &str, files: Vec<(String, Vec<u8>)>) {
        self.st.lock().unwrap().releases.insert(repo.into(), (tag.into(), files));
    }
    fn dl_hits(&self) -> usize {
        self.st.lock().unwrap().dl_hits
    }
    fn updater(&self, lib: &Library) -> Updater {
        let gh = GithubClient::new(lib, &[], None).unwrap().with_bases(&self.base, &self.base).with_token(None);
        let u = Updater::new(lib.clone(), &[], None).unwrap().with_github(gh);
        let st = self.st.lock().unwrap();
        if let Some((tag, files)) = st.releases.get(POLY) {
            if let Some((name, bytes)) = files.iter().find(|(n, _)| n.starts_with("polystrata-control-")) {
                let asset = plinth_engines::assets::Asset {
                    name: leak(name.clone()),
                    url: leak(format!("{}/dl/{POLY}/{name}", self.base)),
                    size: bytes.len() as u64,
                    sha256: leak(sha(bytes)),
                };
                return u.with_poly_control_pin(tag, asset);
            }
        }
        u
    }
    /// The updater with the converter pin of the stand-in Basalt release `tag`: the pinned converter source is `zip` (served by
    /// this fake), or is not served at all when `zip` is `None`.
    fn updater_with_converter_zip(&self, lib: &Library, tag: &str, zip: Option<(String, Vec<u8>)>) -> Updater {
        let (name, bytes) = zip.clone().unwrap_or_else(|| converter_zip(tag, tag, None));
        let asset = plinth_engines::assets::Asset { name: leak(name.clone()), url: leak(format!("{}/dl/{CONV_REPO}/{name}", self.base)), size: bytes.len() as u64, sha256: leak(sha(&bytes)) };
        if zip.is_some() {
            self.publish(CONV_REPO, "src", vec![(name, bytes)]);
        }
        self.updater(lib).with_basalt_converter_pin(tag, asset)
    }
    /// The updater for a stand-in Basalt release `tag` whose converter is complete and served.
    fn updater_with_converter(&self, lib: &Library, tag: &str) -> Updater {
        self.updater_with_converter_zip(lib, tag, Some(converter_zip(tag, tag, None)))
    }
}

// ---- builds that are already installed -----------------------------------------------------------

fn write_engine_json(dir: &Path, engine: &str, version: &str, server_exe: &str, bin_dir: &str, components: serde_json::Value) {
    write_engine_json_mode(dir, engine, version, "downloaded", server_exe, bin_dir, components)
}

fn write_engine_json_mode(dir: &Path, engine: &str, version: &str, mode: &str, server_exe: &str, bin_dir: &str, components: serde_json::Value) {
    write_engine_json_at(dir, engine, version, mode, server_exe, bin_dir, components, "2026-01-01T00:00:00.000Z", None)
}

fn write_engine_json_at(dir: &Path, engine: &str, version: &str, mode: &str, server_exe: &str, bin_dir: &str, components: serde_json::Value, created_at: &str, manifest: Option<bool>) {
    let mut j = serde_json::json!({ "engine": engine, "version": version, "backend": "cuda13", "commit": null, "mode": mode, "server_exe": server_exe, "bin_dir": bin_dir,
        "components": components, "imported_from": null, "created_at": created_at });
    // `None` is a record from before the field existed; a trusted install or update writes `true`, a hand import `false`
    if let Some(m) = manifest {
        j["manifest"] = serde_json::json!(m);
    }
    std::fs::write(dir.join("engine.json"), j.to_string()).unwrap();
}

/// The PolyStrata control folder a real 0.1.9 install writes: the source under the old folder name, the pinned assets in
/// its own `component.json`, and the `terminal` tree 0.1.9 records as the build's `control_dir`. Returns the component
/// folder and the terminal tree.
fn poly_control_019(lib: &Library, folder: &str) -> (PathBuf, PathBuf) {
    let root = lib.root().join("components").join(folder);
    let terminal = root.join("PolyStrata-461eeedf").join("terminal");
    std::fs::create_dir_all(terminal.join("serve")).unwrap();
    std::fs::create_dir_all(terminal.join("tools")).unwrap();
    std::fs::write(terminal.join("serve").join("server.py"), "# serves strata-poly\n").unwrap();
    std::fs::write(terminal.join("tools").join("strata_tokenizer.py"), "# tokenizer\n").unwrap();
    poly_receipt(&root, &[plinth_engines::assets::POLY_CONTROL]);
    (root, terminal)
}

/// The `component.json` an install writes: the pinned assets, exactly as the installer records them.
fn poly_receipt(root: &Path, assets: &[plinth_engines::assets::Asset]) {
    let receipt = serde_json::json!({
        "component": "polystrata-control-df2c3ff3",
        "assets": assets.iter().map(|a| serde_json::json!({"name": a.name, "size": a.size, "sha256": a.sha256})).collect::<Vec<_>>(),
        "installed_at": "2026-01-01T00:00:00Z",
    });
    std::fs::write(root.join("component.json"), serde_json::to_vec_pretty(&receipt).unwrap()).unwrap();
}

fn old_461_control() -> plinth_engines::assets::Asset {
    plinth_engines::assets::Asset {
        name: "polystrata-control-461eeedf3863208539302fe731624cfc2dbfd16e.zip".into(),
        url: "https://codeload.github.com/simplexai-labs/PolyStrata/zip/461eeedf3863208539302fe731624cfc2dbfd16e".into(),
        size: 58_791_425,
        sha256: "832538d8f8a5716c7d7e37bcc245e351c135cce98b5b186f78bede6712a12d52".into(),
    }
}

fn fixture_control_generation_components(lib: &Library) -> Vec<PathBuf> {
    let prefix = format!("polystrata-control-{}-g", &POLY_FIXTURE_CONTROL_COMMIT[..8]);
    let mut out: Vec<PathBuf> = std::fs::read_dir(lib.root().join("components"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
        .map(|e| e.path())
        .collect();
    out.sort();
    out
}

/// Every update publishes its new Control into a private generation folder, never into the shared canonical name.
fn assert_fixture_control_generation(lib: &Library, ctl: &Path) {
    let shown = ctl.to_string_lossy().replace('\\', "/");
    let rel = ctl.strip_prefix(lib.root()).unwrap().to_string_lossy().replace('\\', "/");
    assert!(rel.starts_with(&format!("components/polystrata-control-{}-g", &POLY_FIXTURE_CONTROL_COMMIT[..8])), "a private Control generation is recorded: {shown}");
    assert!(rel.ends_with(&format!("/PolyStrata-{}/terminal", POLY_FIXTURE_CONTROL_COMMIT)), "{shown}");
    assert!(ctl.join("serve").join("server.py").is_file() && ctl.join("tools").join("strata_tokenizer.py").is_file(), "{shown}");
    assert!(!lib.root().join("components").join("polystrata-control-2b4f42c5").exists(), "the canonical Control name is not created by an update");
}

fn tree_files(root: &Path) -> Vec<(String, Vec<u8>)> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        let mut es: Vec<_> = rd.flatten().collect();
        es.sort_by_key(|e| e.file_name());
        for e in es {
            let p = e.path();
            if p.is_dir() {
                walk(base, &p, out);
            } else if p.is_file() {
                out.push((p.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/"), std::fs::read(&p).unwrap()));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out
}

/// The real 0.1.9 record: Python from the Strata bundle and the control `terminal` tree inside the old component folder.
fn install_old_poly(lib: &Library) {
    let d = lib.build_dir(EngineId::Polystrata, "0.1.66-cuda13");
    std::fs::create_dir_all(&d).unwrap();
    for n in ["strata-poly.exe", "strata-vision.exe"] {
        std::fs::write(d.join(n), engine_exe()).unwrap();
    }
    std::fs::write(d.join("version.txt"), "poly.10").unwrap();
    for n in ["cudart64_13.dll", "cublas64_13.dll", "cublasLt64_13.dll"] {
        std::fs::write(d.join(n), format!("old {n}")).unwrap();
    }
    let (_, terminal) = poly_control_019(lib, "polystrata-control-df2c3ff3");
    let python = lib.root().join("components").join("strata-control-0.1.77").join("python").join("python.exe");
    std::fs::create_dir_all(python.parent().unwrap()).unwrap();
    std::fs::write(&python, engine_exe()).unwrap();
    let rel = |p: &Path| p.strip_prefix(lib.root()).unwrap().to_string_lossy().replace('\\', "/");
    write_engine_json(&d, "polystrata", "0.1.66", "strata-poly.exe", "", serde_json::json!({
        "control_dir": format!("lib:{}", rel(&terminal)),
        "python": format!("lib:{}", rel(&python)),
    }));
}

/// The same build with its `control_dir` pointing somewhere else (a pinned folder under the new name, or an imported
/// folder outside `components/`), for the cases that are not the shipped 0.1.9 layout.
fn install_old_poly_with_control_dir(lib: &Library, control_dir: &Path) {
    install_old_poly(lib);
    let d = lib.build_dir(EngineId::Polystrata, "0.1.66-cuda13");
    let rel = |p: &Path| p.strip_prefix(lib.root()).map(|r| format!("lib:{}", r.to_string_lossy().replace('\\', "/"))).unwrap_or_else(|_| p.to_string_lossy().replace('\\', "/"));
    let python = lib.root().join("components").join("strata-control-0.1.77").join("python").join("python.exe");
    write_engine_json(&d, "polystrata", "0.1.66", "strata-poly.exe", "", serde_json::json!({
        "control_dir": rel(control_dir),
        "python": rel(&python),
    }));
}

fn install_old_basalt(lib: &Library) {
    let d = lib.build_dir(EngineId::Basalt, "v0.6.2-cuda13");
    std::fs::create_dir_all(d.join("src").join("bin")).unwrap();
    std::fs::create_dir_all(d.join("src").join("tools")).unwrap();
    std::fs::create_dir_all(d.join("runtime")).unwrap();
    std::fs::create_dir_all(d.join("converter")).unwrap();
    std::fs::write(d.join("src").join("bin").join("basalt.exe"), engine_exe()).unwrap();
    std::fs::write(d.join("src").join("bin").join("version.txt"), "v0.6.2").unwrap();
    std::fs::write(d.join("src").join("tools").join("model_file.py"), "VERSION = 2\n").unwrap();
    std::fs::write(d.join("runtime").join("cudart64_13.dll"), "cuda").unwrap();
    std::fs::write(d.join("converter").join("convert.py"), "# converter").unwrap();
    write_engine_json(&d, "basalt", "v0.6.2", "src/bin/basalt.exe", "src/bin", serde_json::json!({ "runtime_dir": "root:runtime", "converter_dir": "root:converter", "python": example("fake_engine.exe").to_string_lossy() }));
}

/// A model that is exactly the verified file set, by size (the files hold nothing; nothing reads them here).
///
/// `None` when this machine has no room for stand-ins of the pinned sizes: the two parts are 36.2 GB together, so a volume
/// with less scratch than that fails the `set_len` instead of skipping. The caller says so and passes, as `basalt`'s own
/// `pinned_model` does.
fn pinned_model(lib: &Library, dir: &Path) -> Option<ModelFiles> {
    let mut shards: Vec<PathBuf> = Vec::new();
    for (i, p) in plinth_engines::qwen4::GGUF_SHARDS.iter().enumerate() {
        let f = dir.join(format!("pinned-{i}.gguf"));
        let file = std::fs::File::create(&f).unwrap();
        if let Err(e) = file.set_len(p.size) {
            if e.kind() == std::io::ErrorKind::StorageFull {
                eprintln!("no room for a {} byte stand-in ({e}): skipped, this test needs about 37 GB of scratch", p.size);
                return None;
            }
            panic!("{}: {e}", f.display());
        }
        shards.push(f);
    }
    // the published hashes as a download records them for these versions of the files, so the content counts as shown
    for (f, p) in shards.iter().zip(plinth_engines::qwen4::GGUF_SHARDS.iter()) {
        plinth_engines::model_digest::record(lib, f, p.sha256, plinth_engines::model_digest::Origin::Download).unwrap();
    }
    Some(ModelFiles { name: "m".into(), shards, total_bytes: 0, facts: Default::default(), companions: vec![] })
}

fn setup() -> (tempfile::TempDir, Library, Fake) {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    install_old_poly(&lib);
    install_old_basalt(&lib);
    (t, lib, start_fake())
}

fn tiny_gguf_bytes(arch: &str) -> Vec<u8> {
    GgufBuilder::new()
        .kv("general.architecture", V::Str(arch.into()))
        .kv(&format!("{arch}.block_count"), V::U32(40))
        .tensor("blk.0.attn_q.weight", &[32, 32], 0)
        .build(0)
}

/// A model file in the library, with an architecture header the manager and the update report read.
fn library_model(lib: &Library, name: &str, arch: &str) -> PathBuf {
    let path = lib.root().join("models").join("owner").join("repo").join("main").join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, tiny_gguf_bytes(arch)).unwrap();
    path
}

fn model_of(path: PathBuf, arch: &str) -> ModelFiles {
    ModelFiles {
        name: path.file_name().unwrap().to_string_lossy().into_owned(),
        shards: vec![path],
        total_bytes: 4,
        facts: plinth_engines::gguf::GgufFacts { architecture: Some(arch.into()), block_count: Some(40), ..Default::default() },
        companions: vec![],
    }
}

fn blackwell() -> HardwareFacts {
    HardwareFacts {
        gpus: vec![GpuFacts {
            name: "RTX 5070 Ti".into(),
            vendor: GpuVendor::Nvidia,
            vram_total_mib: 16_303,
            vram_free_mib: None,
            compute_capability: Some((12, 0)),
            driver_version: Some("621.40".into()),
            uuid: None,
        }],
        ram_total_bytes: 32 << 30,
        ram_free_bytes: None,
    }
}

fn update_basalt_to(fake: &Fake, lib: &Library, tag: &str) -> plinth_engines::update::UpdateReport {
    fake.publish(BASALT, tag, vec![basalt_zip(tag, 2)]);
    let u = fake.updater_with_converter(lib, tag);
    let rep = u.update(EngineId::Basalt, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{tag}: {}", rep.message);
    rep
}

/// A minimal version 2 `.basalt` container whose `meta` section names `architecture`.
fn native_pack_with_arch(arch: &str) -> Vec<u8> {
    let meta = serde_json::json!({ "gguf_kv": { "general.architecture": arch } }).to_string().into_bytes();
    let offset = 64u64 + 128;
    let total = offset + meta.len() as u64;
    let mut b = vec![0u8; total as usize];
    b[..8].copy_from_slice(b"BASALTMF");
    b[8..12].copy_from_slice(&2u32.to_le_bytes());
    b[12..16].copy_from_slice(&1u32.to_le_bytes());
    b[16..24].copy_from_slice(&total.to_le_bytes());
    b[64..68].copy_from_slice(b"meta");
    b[128..136].copy_from_slice(&offset.to_le_bytes());
    b[136..144].copy_from_slice(&(meta.len() as u64).to_le_bytes());
    b[192..].copy_from_slice(&meta);
    b
}

fn install_self_built_basalt(lib: &Library, version: &str) {
    let d = lib.build_dir(EngineId::Basalt, &format!("{version}-cuda13"));
    std::fs::create_dir_all(d.join("bin")).unwrap();
    std::fs::create_dir_all(d.join("serve")).unwrap();
    std::fs::create_dir_all(d.join("tools")).unwrap();
    std::fs::create_dir_all(d.join("runtime")).unwrap();
    std::fs::create_dir_all(d.join("converter")).unwrap();
    std::fs::write(d.join("bin").join("basalt.exe"), engine_exe()).unwrap();
    std::fs::write(d.join("bin").join("version.txt"), version).unwrap();
    std::fs::write(d.join("serve").join("__init__.py"), "").unwrap();
    std::fs::write(d.join("tools").join("model_file.py"), "VERSION = 2\n").unwrap();
    std::fs::write(d.join("runtime").join("cudart64_13.dll"), "cuda").unwrap();
    std::fs::write(d.join("converter").join("convert.py"), "# converter").unwrap();
    write_engine_json_mode(&d, "basalt", version, "hardlinked", "bin/basalt.exe", "bin", serde_json::json!({
        "runtime_dir": "root:runtime",
        "converter_dir": "root:converter",
        "python": example("fake_engine.exe").to_string_lossy(),
    }));
}

fn active(lib: &Library, engine: EngineId) -> String {
    engine_build::installed_builds(lib, engine)[0].build.version.clone()
}

fn dirs(lib: &Library, engine: EngineId) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(lib.engines_dir(engine)).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n != "active.json").collect();
    v.sort();
    v
}

const POLY: &str = "simplexai-labs/PolyStrata";
const BASALT: &str = "jesdga95/basalt";

const BASALT_ADA: &str = "KurrynDev13/Basalt-Ada";

/// A stand-in community Basalt-Ada release zip: the bundled converter, the `.basalt` layout and the
/// same container declarations as the real archive, with the fake engine as bin/basalt.exe.
fn ada_zip(tag: &str) -> (String, Vec<u8>) {
    let top = format!("basalt-{tag}-windows-x64");
    let f = |n: &str| format!("{top}/{n}");
    let mut files: Vec<(String, Vec<u8>)> = vec![
        (f("bin/basalt.exe"), engine_exe()),
        (f("serve/__init__.py"), b"".to_vec()),
        (f("tools/model_file.py"), b"MAGIC = b\"BASALTMF\"\nVERSION = 3\nLEGACY_VERSION = 2\n".to_vec()),
        (f("data/draft-vocab/qwen4-mtp.txt"), b"0\n1\n".to_vec()),
        (f("data/profiles/qwen4exp-40x256.prof"), b"profile".to_vec()),
        (f("pyproject.toml"), b"[project]\nname = \"basalt\"\n".to_vec()),
    ];
    for file in plinth_engines::basalt::CONVERTER_FILES {
        let body = format!("# {tag} {file}\n");
        files.push((f(&format!("tools/convert/{file}")), body.into_bytes()));
    }
    for file in ["gguf_reader.py", "ggufq.py", "tokenizer.py"] {
        files.push((f(&format!("tools/{file}")), format!("# {tag} {file}\n").into_bytes()));
    }
    let refs: Vec<(&str, Vec<u8>)> = files.iter().map(|(n, b)| (n.as_str(), b.clone())).collect();
    (format!("{top}.zip"), zip_of(&refs))
}

fn install_old_ada(lib: &Library) {
    let d = lib.build_dir(EngineId::BasaltAda, "v0.11.0-ada.1-cuda13");
    std::fs::create_dir_all(d.join("bin")).unwrap();
    std::fs::create_dir_all(d.join("serve")).unwrap();
    std::fs::create_dir_all(d.join("tools")).unwrap();
    std::fs::create_dir_all(d.join("runtime")).unwrap();
    std::fs::create_dir_all(d.join("converter")).unwrap();
    std::fs::write(d.join("bin").join("basalt.exe"), engine_exe()).unwrap();
    std::fs::write(d.join("bin").join("version.txt"), "v0.11.0").unwrap();
    std::fs::write(d.join("serve").join("__init__.py"), "").unwrap();
    std::fs::write(
        d.join("tools").join("model_file.py"),
        "MAGIC = b\"BASALTMF\"\nVERSION = 3\nLEGACY_VERSION = 2\n",
    )
    .unwrap();
    std::fs::write(d.join("runtime").join("cudart64_13.dll"), "cuda").unwrap();
    for f in plinth_engines::basalt::CONVERTER_FILES {
        let p = d.join("converter").join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, format!("# v0.11.0-ada.1 {f}\n")).unwrap();
    }
    std::fs::write(
        d.join("converter")
            .join(plinth_engines::basalt::mtp::DRAFT_VOCAB_TXT),
        "0\n1\n",
    )
    .unwrap();
    std::fs::write(d.join("pyproject.toml"), "[project]\nname = \"basalt\"\n").unwrap();
    write_engine_json_mode(
        &d,
        "basalt_ada",
        "v0.11.0-ada.1",
        "hardlinked",
        "bin/basalt.exe",
        "bin",
        serde_json::json!({
            "runtime_dir": "root:runtime",
            "converter_dir": "root:converter",
            "python": example("fake_engine.exe").to_string_lossy(),
        }),
    );
}

fn publish_poly(fake: &Fake, tag: &str, src: &str) {
    fake.publish(POLY, tag, vec![poly_zip(tag, src), poly_control_fixture()]);
}

// ---- PolyStrata ---------------------------------------------------------------------------------

#[test]
fn polystrata_checks_updates_tests_the_new_build_and_goes_back_and_forth() {
    let (_t, lib, fake) = setup();
    publish_poly(&fake, "v0.2.20-poly.13", "2b4f42c548a8bd87");
    let u = fake.updater(&lib);

    let i = u.check(EngineId::Polystrata, true);
    assert_eq!(i.support, UpdateSupport::Automatic);
    assert!(i.update_available, "{i:?}");
    assert_eq!(i.latest_version.as_deref(), Some("v0.2.20-poly.13"));
    assert_eq!(i.checksum_trust, Some(ChecksumTrust::GithubOfficial));
    assert!(i.sha256_published && i.other_gpus.is_some());
    assert_eq!(fake.dl_hits(), 0, "a check downloads nothing");

    let rep = u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}: {:?}", rep.message, rep.failed_step);
    assert_eq!(rep.from.as_deref(), Some("0.1.66"));
    assert_eq!(rep.to.as_deref(), Some("0.1.66+2b4f42c5"));
    assert_eq!(rep.checksum_trust, Some(ChecksumTrust::GithubOfficial));
    assert!(rep.smoke.as_ref().unwrap().passed);
    assert!(rep.message.contains("v0.2.20-poly.13"), "{}", rep.message);
    assert_eq!(active(&lib, EngineId::Polystrata), "0.1.66+2b4f42c5");
    assert_eq!(dirs(&lib, EngineId::Polystrata), ["0.1.66+2b4f42c5-cuda13", "0.1.66-cuda13"]);
    // the CUDA libraries are the old build's, linked; the old build is untouched; the update is on record
    let new = lib.build_dir(EngineId::Polystrata, "0.1.66+2b4f42c5-cuda13");
    assert_eq!(std::fs::read_to_string(new.join("cudart64_13.dll")).unwrap(), "old cudart64_13.dll");
    assert!(lib.build_dir(EngineId::Polystrata, "0.1.66-cuda13").join("strata-poly.exe").is_file());
    assert_eq!(read_record(&new).unwrap().release_tag, "v0.2.20-poly.13");
    // the tokenizer files of PolyStrata are small and made again by themselves
    assert_eq!(rep.derived.as_ref().unwrap().status, CompatStatus::NothingPrepared);

    // nothing newer now
    let again = u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(again.outcome, UpdateOutcome::AlreadyLatest);
    assert!(!u.check(EngineId::Polystrata, true).update_available);

    // back, and forward again without a download
    let hits = fake.dl_hits();
    let back = u.rollback(EngineId::Polystrata, false).unwrap();
    assert_eq!((back.from.as_str(), back.to.as_str()), ("0.1.66+2b4f42c5", "0.1.66"));
    assert_eq!(active(&lib, EngineId::Polystrata), "0.1.66");
    assert!(u.check(EngineId::Polystrata, true).update_available);
    let fwd = u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(fwd.outcome, UpdateOutcome::SwitchedToExisting, "{}", fwd.message);
    assert_eq!(fake.dl_hits(), hits);
    assert_eq!(active(&lib, EngineId::Polystrata), "0.1.66+2b4f42c5");
}

#[test]
fn a_new_build_that_fails_its_start_up_test_is_not_used_and_leaves_no_folder() {
    let (_t, lib, fake) = setup();
    publish_poly(&fake, "v0.2.20-poly.13", "2b4f42c548a8bd87");
    let u = fake.updater(&lib);
    let rep = u.update(EngineId::Polystrata, &UpdateOptions { test_fail_smoke: true, ..Default::default() }, &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Failed);
    assert_eq!(rep.failed_step.as_deref(), Some("smoke_test"));
    assert!(!rep.smoke.as_ref().unwrap().passed);
    assert_eq!(rep.active_version.as_deref(), Some("0.1.66"));
    assert_eq!(active(&lib, EngineId::Polystrata), "0.1.66");
    assert_eq!(dirs(&lib, EngineId::Polystrata), ["0.1.66-cuda13"], "no half-made build is left (a leftover `.installing` folder would be listed)");
    assert!(fixture_control_generation_components(&lib).is_empty(), "the fresh private Control generation of the failed update is removed too");
    assert!(!lib.root().join("components").join("polystrata-control-2b4f42c5").exists());
    // with no previous build there is nothing to roll back to
    assert!(u.rollback(EngineId::Polystrata, false).is_err());
}

#[test]
fn a_package_without_a_published_checksum_or_with_damaged_bytes_is_never_installed() {
    let (_t, lib, fake) = setup();
    publish_poly(&fake, "v0.2.20-poly.13", "2b4f42c548a8bd87");
    let u = fake.updater(&lib);
    fake.st.lock().unwrap().omit_digest = true;
    let rep = u.update(EngineId::Polystrata, &UpdateOptions { force_refresh: true, ..Default::default() }, &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Failed, "{}", rep.message);
    assert_eq!(fake.dl_hits(), 0, "nothing is downloaded without a checksum to check it against");
    assert!(rep.message.contains("still active"), "{}", rep.message);
    {
        let mut st = fake.st.lock().unwrap();
        st.omit_digest = false;
        st.corrupt = true;
    }
    let rep = u.update(EngineId::Polystrata, &UpdateOptions { force_refresh: true, ..Default::default() }, &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Failed, "{}", rep.message);
    assert!(matches!(rep.failed_step.as_deref(), Some("download") | Some("verify")), "{:?}", rep.failed_step);
    assert_eq!(active(&lib, EngineId::Polystrata), "0.1.66");
    assert_eq!(dirs(&lib, EngineId::Polystrata), ["0.1.66-cuda13"]);
    assert!(fixture_control_generation_components(&lib).is_empty(), "a damaged download never publishes a Control component");
    assert!(!lib.root().join("components").join("polystrata-control-2b4f42c5").exists());
}

#[test]
fn a_running_engine_is_not_updated_and_a_big_download_is_refused() {
    let (_t, lib, fake) = setup();
    publish_poly(&fake, "v0.2.20-poly.13", "2b4f42c548a8bd87");
    let u = fake.updater(&lib);
    let e = u.update(EngineId::Polystrata, &UpdateOptions { engine_running: true, ..Default::default() }, &NoProgress).unwrap_err();
    assert!(matches!(e, Error::AlreadyRunning { .. }), "{e}");
    let e = u.update(EngineId::Polystrata, &UpdateOptions { max_download_bytes: 1000, ..Default::default() }, &NoProgress).unwrap_err();
    assert!(e.to_string().contains("above the"), "{e}");
    assert_eq!(fake.dl_hits(), 0);
}

// ---- PolyStrata: the control source the update records -------------------------------------------

/// A real 0.1.9 install updates to the new verified pair and keeps its legacy `df2c3ff3` folder byte-for-byte; the new
/// build points at the new Control component and the old build keeps its old folder for rollback.
#[test]
fn a_real_019_install_updates_to_the_new_pair_and_keeps_its_legacy_control_folder() {
    let (_t, lib, fake) = setup();
    let legacy = lib.root().join("components").join("polystrata-control-df2c3ff3");
    let old_terminal = legacy.join("PolyStrata-461eeedf").join("terminal");
    let before = tree_files(&legacy);
    publish_poly(&fake, "v0.2.20-poly.13", "2b4f42c548a8bd87");
    let u = fake.updater(&lib);
    let rep = u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}: {:?}", rep.message, rep.failed_step);
    let build = engine_build::installed_from(&lib.build_dir(EngineId::Polystrata, "0.1.66+2b4f42c5-cuda13")).expect("the new build");
    let ctl = build.components.get("control_dir").expect("the update records a control folder");
    assert_fixture_control_generation(&lib, ctl);
    assert!(ctl.join("serve").join("server.py").is_file() && ctl.join("tools").join("strata_tokenizer.py").is_file(), "a start can read the server and the tools from it");
    assert_eq!(tree_files(&legacy), before, "the legacy folder is not moved, deleted or rewritten");
    let old = engine_build::installed_from(&lib.build_dir(EngineId::Polystrata, "0.1.66-cuda13")).expect("the old build");
    assert_eq!(old.components.get("control_dir"), Some(&old_terminal), "the old build still points at its own Control");
    assert!(!lib.root().join("components").join("polystrata-control-461eeedf").exists(), "the old name is not created");
}

/// The 461eeedf component from Plinth 0.2.9 is kept byte-for-byte, the update installs the new pair without asking for
/// `--only`, and rollback to the old build still works with its old Control folder.
#[test]
fn a_461eeedf_install_updates_to_the_new_pair_and_keeps_the_old_control_for_rollback() {
    let (_t, lib, fake) = setup();
    std::fs::remove_dir_all(lib.root().join("components").join("polystrata-control-df2c3ff3")).unwrap();
    let old = lib.root().join("components").join("polystrata-control-461eeedf");
    let old_terminal = old.join("PolyStrata-461eeedf").join("terminal");
    std::fs::create_dir_all(old_terminal.join("serve")).unwrap();
    std::fs::create_dir_all(old_terminal.join("tools")).unwrap();
    std::fs::write(old_terminal.join("serve").join("server.py"), "# serves strata-poly old\n").unwrap();
    std::fs::write(old_terminal.join("tools").join("strata_tokenizer.py"), "# old tokenizer\n").unwrap();
    let old_receipt = serde_json::json!({"component": "polystrata-control-461eeedf", "assets": [{"name": old_461_control().name, "size": old_461_control().size, "sha256": old_461_control().sha256}], "installed_at": "2026-01-01T00:00:00Z"});
    std::fs::write(old.join("component.json"), serde_json::to_vec_pretty(&old_receipt).unwrap()).unwrap();
    install_old_poly_with_control_dir(&lib, &old_terminal);
    let before = tree_files(&old);
    publish_poly(&fake, "v0.2.20-poly.13", "2b4f42c548a8bd87");
    let u = fake.updater(&lib);
    let rep = u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}: {:?}", rep.message, rep.failed_step);
    let build = engine_build::installed_from(&lib.build_dir(EngineId::Polystrata, "0.1.66+2b4f42c5-cuda13")).expect("the new build");
    let ctl = build.components.get("control_dir").expect("the new build gets the new pair's Control");
    assert_fixture_control_generation(&lib, ctl);
    assert_eq!(tree_files(&old), before, "the old 461eeedf component is untouched");
    assert_eq!(active(&lib, EngineId::Polystrata), "0.1.66+2b4f42c5");
    let back = u.rollback(EngineId::Polystrata, false).unwrap();
    assert_eq!(back.to, "0.1.66");
    assert_eq!(active(&lib, EngineId::Polystrata), "0.1.66");
    let old_build = engine_build::installed_from(&lib.build_dir(EngineId::Polystrata, "0.1.66-cuda13")).expect("the old build after rollback");
    assert_eq!(old_build.components.get("control_dir"), Some(&old_terminal), "rollback still runs with the old Control folder");
    assert_eq!(tree_files(&old), before);
}

/// A library whose old PolyStrata Control already sits under the 461eeedf component name keeps that folder as it is
/// when the update installs the new pair's Control component.
#[test]
fn a_pinned_old_control_under_its_name_is_left_as_it_is() {
    let (_t, lib, fake) = setup();
    let (root, terminal) = poly_control_019(&lib, "polystrata-control-461eeedf");
    std::fs::remove_dir_all(lib.root().join("components").join("polystrata-control-df2c3ff3")).unwrap();
    install_old_poly_with_control_dir(&lib, &terminal);
    let before = tree_files(&root);
    publish_poly(&fake, "v0.2.20-poly.13", "2b4f42c548a8bd87");
    let u = fake.updater(&lib);
    let rep = u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}: {:?}", rep.message, rep.failed_step);
    let build = engine_build::installed_from(&lib.build_dir(EngineId::Polystrata, "0.1.66+2b4f42c5-cuda13")).expect("the new build");
    let ctl = build.components.get("control_dir").expect("the new pair's Control, not the old pair's folder");
    assert_fixture_control_generation(&lib, ctl);
    assert_eq!(tree_files(&root), before, "the old folder is not moved or rewritten");
}

/// The old Control folder is missing: the update still installs the new verified pair from its own target, keeps the old
/// build active until the switch, and needs no manual `--only polystrata-control`.
#[test]
fn a_missing_old_control_source_does_not_stop_the_update() {
    let (_t, lib, fake) = setup();
    std::fs::remove_dir_all(lib.root().join("components").join("polystrata-control-df2c3ff3")).unwrap();
    publish_poly(&fake, "v0.2.20-poly.13", "2b4f42c548a8bd87");
    let u = fake.updater(&lib);
    let rep = u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}: {:?}", rep.message, rep.failed_step);
    assert!(!rep.message.contains("--only"), "no manual step is required: {}", rep.message);
    let build = engine_build::installed_from(&lib.build_dir(EngineId::Polystrata, "0.1.66+2b4f42c5-cuda13")).expect("the new build");
    let ctl = build.components.get("control_dir").expect("the new pair's Control");
    assert_fixture_control_generation(&lib, ctl);
    assert!(ctl.join("serve").join("server.py").is_file());
    assert_eq!(active(&lib, EngineId::Polystrata), "0.1.66+2b4f42c5");
}

/// A damaged or mismatched old Control folder never gets paired with the new engine: the update installs the new pair's
/// own Control beside it and leaves the old folder untouched.
#[test]
fn a_damaged_or_mismatched_old_control_folder_is_not_paired_and_is_left_alone() {
    for case in ["damaged receipt", "another source", "no terminal tree"] {
        let (_t, lib, fake) = setup();
        let legacy = lib.root().join("components").join("polystrata-control-df2c3ff3");
        match case {
            "damaged receipt" => std::fs::write(legacy.join("component.json"), b"{ not json").unwrap(),
            "another source" => {
                let old = serde_json::json!({
                    "component": "polystrata-control-df2c3ff3",
                    "assets": [{
                        "name": "polystrata-control-df2c3ff3002cd8af4c914c7fe4ee21379a5210d3.zip",
                        "size": 56_898_792u64,
                        "sha256": "7fb0e6456423e7871c3d1b37f581f9f66f1d7898579db35cc043151408ebf750",
                    }],
                    "installed_at": "2026-01-01T00:00:00Z",
                });
                std::fs::write(legacy.join("component.json"), serde_json::to_vec_pretty(&old).unwrap()).unwrap();
            }
            _ => std::fs::remove_dir_all(legacy.join("PolyStrata-461eeedf")).unwrap(),
        }
        let before = tree_files(&legacy);
        publish_poly(&fake, "v0.2.20-poly.13", "2b4f42c548a8bd87");
        let u = fake.updater(&lib);
        let rep = u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
        assert_eq!(rep.outcome, UpdateOutcome::Updated, "{case}: {}: {:?}", rep.message, rep.failed_step);
        let build = engine_build::installed_from(&lib.build_dir(EngineId::Polystrata, "0.1.66+2b4f42c5-cuda13")).expect("the new build");
        let ctl = build.components.get("control_dir").expect("the new pair's Control");
        assert_fixture_control_generation(&lib, ctl);
        assert_eq!(tree_files(&legacy), before, "{case}: the old folder is left as it is");
        assert_eq!(active(&lib, EngineId::Polystrata), "0.1.66+2b4f42c5", "{case}");
    }
}

/// A control folder the person imported from outside `components/` is theirs and stays untouched; the update installs
/// the release's verified Control pair for the new build instead of pairing the new engine with their old folder.
#[test]
fn an_imported_control_folder_is_kept_as_the_persons_own() {
    let (_t, lib, fake) = setup();
    let own = lib.root().join("person").join("polystrata-control");
    let terminal = own.join("PolyStrata-461eeedf").join("terminal");
    std::fs::create_dir_all(terminal.join("serve")).unwrap();
    std::fs::create_dir_all(terminal.join("tools")).unwrap();
    std::fs::write(terminal.join("serve").join("server.py"), "# serves strata-poly\n").unwrap();
    std::fs::write(terminal.join("tools").join("strata_tokenizer.py"), "# tokenizer\n").unwrap();
    poly_receipt(&own, &[old_461_control()]);
    let before = tree_files(&own);
    install_old_poly_with_control_dir(&lib, &terminal);
    publish_poly(&fake, "v0.2.20-poly.13", "2b4f42c548a8bd87");
    let u = fake.updater(&lib);
    let rep = u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}: {:?}", rep.message, rep.failed_step);
    let build = engine_build::installed_from(&lib.build_dir(EngineId::Polystrata, "0.1.66+2b4f42c5-cuda13")).expect("the new build");
    let ctl = build.components.get("control_dir").expect("the new verified pair, not the old external folder");
    assert_fixture_control_generation(&lib, ctl);
    assert_eq!(tree_files(&own), before, "the person's folder is byte-for-byte untouched");
    assert!(!lib.root().join("components").join("polystrata-control-461eeedf").exists(), "the old 461eeedf name is not created");
}

/// A build already in the library is reused only when its recorded Control component is the receipt-proven component of
/// this release's pair AND every extracted file still matches the receipt's size/SHA-256 record. A truncated tokenizer
/// with an intact receipt must not be reused: the update replaces it with a fresh verified Control generation, never
/// touching the damaged folder another build may still point at.
#[test]
fn a_damaged_tokenizer_with_an_intact_receipt_is_not_reused_and_gets_a_fresh_verified_control() {
    let (_t, lib, fake) = setup();
    publish_poly(&fake, "v0.2.20-poly.13", "2b4f42c548a8bd87");
    let u = fake.updater(&lib);
    let rep = u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}: {:?}", rep.message, rep.failed_step);
    let first = engine_build::installed_from(&lib.build_dir(EngineId::Polystrata, "0.1.66+2b4f42c5-cuda13")).expect("the first build");
    let first_ctl = first.components.get("control_dir").expect("the first control tree");
    assert_fixture_control_generation(&lib, first_ctl);
    let first_component = first_ctl.parent().unwrap().parent().unwrap().to_path_buf();
    let tokenizer = first_ctl.join("tools").join("strata_tokenizer.py");
    let full = std::fs::read(&tokenizer).unwrap();
    // Truncate the tokenizer while leaving component.json untouched: the old directory check alone would accept it.
    std::fs::write(&tokenizer, &full[..full.len() / 3]).unwrap();
    let before = tree_files(&first_component);
    assert_ne!(std::fs::read(&tokenizer).unwrap(), full);
    u.rollback(EngineId::Polystrata, false).unwrap();
    let rep = u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}: {:?}", rep.message, rep.failed_step);
    let build = engine_build::installed_from(&lib.build_dir(EngineId::Polystrata, "0.1.66+2b4f42c5-cuda13")).expect("the reinstalled build");
    let ctl = build.components.get("control_dir").expect("the fresh control tree");
    assert_fixture_control_generation(&lib, ctl);
    assert_ne!(ctl.parent().unwrap().parent().unwrap(), first_component, "a new generation is used, not the damaged one");
    assert_eq!(std::fs::read(ctl.join("tools").join("strata_tokenizer.py")).unwrap(), full, "the reinstalled tokenizer is the verified archive's file");
    assert_eq!(tree_files(&first_component), before, "the damaged generation is never overwritten or deleted");
    assert_eq!(active(&lib, EngineId::Polystrata), "0.1.66+2b4f42c5");
}

/// A failed update removes only the private Control generation it published itself; a different generation referenced
/// by another build in the library is never deleted.
#[test]
fn a_failed_update_removes_only_its_own_private_control_generation() {
    let (_t, lib, fake) = setup();
    publish_poly(&fake, "v0.2.20-poly.13", "2b4f42c548a8bd87");
    let u = fake.updater(&lib);
    let rep = u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}: {:?}", rep.message, rep.failed_step);
    let first = engine_build::installed_from(&lib.build_dir(EngineId::Polystrata, "0.1.66+2b4f42c5-cuda13")).expect("the first build");
    let first_ctl = first.components.get("control_dir").expect("the first control tree");
    let first_component = first_ctl.parent().unwrap().parent().unwrap().to_path_buf();
    // Make the existing generation unusable so the next update has to publish its own private generation.
    std::fs::write(first_ctl.join("tools").join("strata_tokenizer.py"), b"truncated").unwrap();
    let before = tree_files(&first_component);
    u.rollback(EngineId::Polystrata, false).unwrap();
    let rep = u.update(EngineId::Polystrata, &UpdateOptions { test_fail_smoke: true, ..Default::default() }, &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Failed, "{}: {:?}", rep.message, rep.failed_step);
    assert_eq!(rep.failed_step.as_deref(), Some("smoke_test"));
    let gens = fixture_control_generation_components(&lib);
    assert_eq!(gens, vec![first_component.clone()], "only the pre-existing generation remains; the failed update removed its own");
    assert_eq!(tree_files(&first_component), before, "the other build's generation is never deleted or modified");
    assert_eq!(active(&lib, EngineId::Polystrata), "0.1.66");
    assert!(!lib.root().join("components").join("polystrata-control-2b4f42c5").exists(), "no shared canonical Control folder is created");
}

/// An existing canonical Control component (for example from a fresh install) is read-only for an update: a failed
/// update never removes or changes it.
#[test]
fn a_failed_update_never_removes_an_existing_canonical_control_component() {
    let (_t, lib, fake) = setup();
    let canonical = lib.root().join("components").join("polystrata-control-2b4f42c5");
    let rel_root = format!("PolyStrata-{POLY_FIXTURE_CONTROL_COMMIT}/terminal");
    let server = b"# serves strata-poly pair\n";
    let tokenizer = b"# tokenizer llama4\n";
    for (sub, bytes) in [("serve/server.py", &server[..]), ("tools/strata_tokenizer.py", &tokenizer[..])] {
        let p = canonical.join(&rel_root).join(sub);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, bytes).unwrap();
    }
    let (ctl_name, ctl_bytes) = poly_control_fixture();
    let files = serde_json::json!([
        {"path": format!("{rel_root}/serve/server.py"), "size": server.len(), "sha256": sha(server)},
        {"path": format!("{rel_root}/tools/strata_tokenizer.py"), "size": tokenizer.len(), "sha256": sha(tokenizer)},
    ]);
    let receipt = serde_json::json!({
        "component": "polystrata-control-2b4f42c5",
        "assets": [{"name": ctl_name, "size": ctl_bytes.len(), "sha256": sha(&ctl_bytes)}],
        "installed_at": "2026-01-01T00:00:00Z",
        "files": files,
    });
    std::fs::write(canonical.join("component.json"), serde_json::to_vec_pretty(&receipt).unwrap()).unwrap();
    let before = tree_files(&canonical);
    publish_poly(&fake, "v0.2.20-poly.13", "2b4f42c548a8bd87");
    let u = fake.updater(&lib);
    let rep = u.update(EngineId::Polystrata, &UpdateOptions { test_fail_smoke: true, ..Default::default() }, &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Failed, "{}: {:?}", rep.message, rep.failed_step);
    assert_eq!(rep.failed_step.as_deref(), Some("smoke_test"));
    assert_eq!(tree_files(&canonical), before, "the canonical Control component is reused read-only and survives the failed update");
    assert!(fixture_control_generation_components(&lib).is_empty(), "no private generation is left by the failed update");
    assert_eq!(active(&lib, EngineId::Polystrata), "0.1.66");
}

fn install_old_461_control(lib: &Library) -> (PathBuf, PathBuf, Vec<(String, Vec<u8>)>) {
    let old = lib.root().join("components").join("polystrata-control-461eeedf");
    let old_terminal = old.join("PolyStrata-461eeedf").join("terminal");
    std::fs::create_dir_all(old_terminal.join("serve")).unwrap();
    std::fs::create_dir_all(old_terminal.join("tools")).unwrap();
    std::fs::write(old_terminal.join("serve").join("server.py"), "# serves strata-poly old\n").unwrap();
    std::fs::write(old_terminal.join("tools").join("strata_tokenizer.py"), "# old tokenizer\n").unwrap();
    let old_receipt = serde_json::json!({"component": "polystrata-control-461eeedf", "assets": [{"name": old_461_control().name, "size": old_461_control().size, "sha256": old_461_control().sha256}], "installed_at": "2026-01-01T00:00:00Z"});
    std::fs::write(old.join("component.json"), serde_json::to_vec_pretty(&old_receipt).unwrap()).unwrap();
    let before = tree_files(&old);
    (old, old_terminal, before)
}

fn assert_control_bound_to_fixture_pair(lib: &Library, ctl: &Path) {
    assert_fixture_control_generation(lib, ctl);
    let comp = ctl.parent().unwrap().parent().unwrap();
    let receipt: serde_json::Value = serde_json::from_slice(&std::fs::read(comp.join("component.json")).unwrap()).unwrap();
    let (name, bytes) = poly_control_fixture();
    assert_eq!(receipt["assets"], serde_json::json!([{"name": name, "size": bytes.len(), "sha256": sha(&bytes)}]), "the repaired control receipt names the release's pinned Control archive");
    assert!(receipt.get("files").and_then(|f| f.as_array()).is_some_and(|f| !f.is_empty()), "the repaired control receipt records file digests");
    assert_eq!(std::fs::read(ctl.join("tools").join("strata_tokenizer.py")).unwrap(), b"# tokenizer llama4\n");
}

struct SameReleaseCudaState {
    u: Updater,
    build_dir: PathBuf,
    old: PathBuf,
    old_terminal: PathBuf,
    old_before: Vec<(String, Vec<u8>)>,
    first_gens: Vec<(PathBuf, Vec<(String, Vec<u8>)>)>,
    engine_files: Vec<(String, Vec<u8>)>,
}

fn prepare_same_release_cuda(lib: &Library, fake: &Fake) -> SameReleaseCudaState {
    publish_poly(fake, "v0.2.20-poly.13", "2b4f42c548a8bd87");
    let u = fake.updater(lib);
    let first = u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(first.outcome, UpdateOutcome::Updated, "{}: {:?}", first.message, first.failed_step);
    let build_dir = lib.build_dir(EngineId::Polystrata, "0.1.66+2b4f42c5-cuda13");
    let paired = engine_build::installed_from(&build_dir).unwrap();
    let manifest = plinth_engines::build_manifest::verify(&build_dir).unwrap();
    let engine_asset = manifest.upstream.assets.iter().find(|a| !a.name.starts_with("polystrata-control-")).unwrap().clone();
    let trust = manifest.upstream.trust;
    let first_gens: Vec<(PathBuf, Vec<(String, Vec<u8>)>)> = fixture_control_generation_components(lib).into_iter().map(|p| { let t = tree_files(&p); (p, t) }).collect();
    let engine_files: Vec<(String, Vec<u8>)> = tree_files(&build_dir).into_iter().filter(|(p, _)| p == "strata-poly.exe" || p == "strata-vision.exe" || p.ends_with(".dll") || p == "version.txt").collect();
    let (old, old_terminal, old_before) = install_old_461_control(lib);
    // Make this same-release build reference the old 461eeedf Control and rewrite its manifest the way the old updater
    // did (engine archive recorded, Control not yet part of the pair).
    let ej = build_dir.join("engine.json");
    let mut record: serde_json::Value = serde_json::from_slice(&std::fs::read(&ej).unwrap()).unwrap();
    let rel = old_terminal.strip_prefix(&lib.root()).unwrap().to_string_lossy().replace('\\', "/");
    record["components"]["control_dir"] = serde_json::json!(format!("lib:{rel}"));
    std::fs::write(&ej, serde_json::to_vec_pretty(&record).unwrap()).unwrap();
    plinth_engines::build_manifest::write(
        &build_dir,
        EngineId::Polystrata,
        &paired.build.version,
        plinth_engines::build_manifest::Upstream::new("simplexai-labs/PolyStrata", "v0.2.20-poly.13", vec![engine_asset], trust),
    )
    .unwrap();
    let current = engine_build::installed_from(&build_dir).unwrap();
    assert_eq!(current.components.get("control_dir"), Some(&old_terminal), "the fixture is the old 461eeedf state");
    SameReleaseCudaState { u, build_dir, old, old_terminal, old_before, first_gens, engine_files }
}

/// Exact issue #854 state: the engine is already on the target release (manifest/update record says poly.13) but its
/// Control folder is the old 461eeedf source. Check must offer the paired Control repair, update must perform it in place
/// without replacing the engine folder or deleting old builds/Control, and the next check/update must be AlreadyLatest.
#[test]
fn a_same_release_cuda_build_with_old_461eeedf_control_is_repaired_instead_of_already_latest() {
    let (_t, lib, fake) = setup();
    let SameReleaseCudaState { u, build_dir, old, old_terminal, old_before, first_gens, engine_files } = prepare_same_release_cuda(&lib, &fake);

    let check = u.check(EngineId::Polystrata, true);
    assert!(check.update_available, "the same-release old-Control state is offered a repair: {check:?}");
    assert!(check.control_repair, "the check marks it as a Control repair: {check:?}");
    let rep = u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}: {:?}", rep.message, rep.failed_step);
    assert!(rep.in_place_repair, "the report names the in-place Control repair contract");
    assert_eq!(rep.from.as_deref(), Some("0.1.66+2b4f42c5"));
    assert_eq!(rep.to.as_deref(), Some("0.1.66+2b4f42c5"), "`to` is the same build version, not the release tag");
    assert_eq!(rep.active_version.as_deref(), Some("0.1.66+2b4f42c5"));
    assert!(rep.smoke.as_ref().is_some_and(|s| s.passed));
    assert_eq!(active(&lib, EngineId::Polystrata), "0.1.66+2b4f42c5");
    let repaired = engine_build::installed_from(&build_dir).unwrap();
    let new_ctl = repaired.components.get("control_dir").expect("the repaired build records the new Control tree");
    assert_ne!(new_ctl, &old_terminal);
    assert_control_bound_to_fixture_pair(&lib, new_ctl);
    assert_eq!(tree_files(&old), old_before, "the old 461eeedf Control folder is untouched and kept");
    for (p, tree) in &first_gens {
        assert_eq!(tree_files(p), *tree, "the earlier private generation is kept untouched");
    }
    for (name, bytes) in &engine_files {
        assert_eq!(&std::fs::read(build_dir.join(name)).unwrap(), bytes, "the engine folder is not replaced");
    }
    let rewritten = plinth_engines::build_manifest::verify(&build_dir).unwrap();
    assert!(rewritten.upstream.assets.iter().any(|a| a.name.starts_with("polystrata-control-")), "the manifest records the paired Control archive");
    assert!(lib.build_dir(EngineId::Polystrata, "0.1.66-cuda13").join("strata-poly.exe").is_file(), "the previous build is kept");
    let check = u.check(EngineId::Polystrata, true);
    assert!(!check.update_available && !check.control_repair, "the repaired build is up to date: {check:?}");
    let again = u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(again.outcome, UpdateOutcome::AlreadyLatest, "{}", again.message);
    let back = u.rollback(EngineId::Polystrata, false).unwrap();
    assert_eq!(back.to, "0.1.66", "rollback to the previous build still works");
    assert_eq!(tree_files(&old), old_before);
}

/// Issue #863: a non-active pinned build resolves its own recorded Control component. A same-release Control repair
/// updates only the active target build's records (engine.json, manifest, receipt generation); the non-active pinned
/// build and its Control tree stay byte-for-byte untouched. Switching to the pinned build (rollback to the previous
/// build) uses its old Control, while updating again reuses the repaired same-release build and its verified Control
/// without downloading again. This records the chosen semantics: Control repair is per active build, never a rewrite
/// of another release's or another build's pairing.
#[test]
fn a_non_active_pinned_build_keeps_its_own_control_across_same_release_repair_and_rollback() {
    let (_t, lib, fake) = setup();
    let SameReleaseCudaState { u, build_dir, old, old_terminal, old_before, .. } = prepare_same_release_cuda(&lib, &fake);
    let old_build_dir = lib.build_dir(EngineId::Polystrata, "0.1.66-cuda13");
    let build_records = |dir: &Path| -> Vec<(String, Vec<u8>)> {
        tree_files(dir).into_iter().filter(|(rel, _)| rel == "engine.json" || rel == plinth_engines::build_manifest::MANIFEST_FILE).collect()
    };
    let old_build_before = build_records(&old_build_dir);
    let old_build_control = engine_build::installed_from(&old_build_dir).unwrap().components.get("control_dir").cloned().expect("the old build's recorded Control");
    let old_build_control_root = old_build_control.parent().unwrap().parent().unwrap().to_path_buf();
    let old_build_control_before = tree_files(&old_build_control_root);
    let pinned = plinth_engines::instances::Instance::new(
        "pinned-old",
        None,
        EngineRef::new(EngineId::Polystrata, "0.1.66", Backend::Cuda13, None),
        ModelRef { sha256: None, library_id: "owner/repo/main/model.gguf".into(), name: "model.gguf".into(), size_bytes: 1, shards: 1 },
        LaunchParams::default(),
    );
    let before = pinned.engine_selection(&lib);
    assert!(before.problem.is_none(), "{:?}", before.problem);
    let before_build = before.installed.expect("the pinned old build is installed");
    assert_eq!(before_build.root, old_build_dir);
    assert_eq!(before_build.components.get("control_dir"), Some(&old_build_control), "a pinned build resolves its own recorded Control");

    let check = u.check(EngineId::Polystrata, true);
    assert!(check.update_available && check.control_repair, "the active same-release build is offered the Control repair: {check:?}");
    let rep = u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}: {:?}", rep.message, rep.failed_step);
    assert!(rep.in_place_repair);
    let repaired_build = engine_build::installed_from(&build_dir).unwrap();
    let repaired_ctl = repaired_build.components.get("control_dir").expect("the active build records the repaired Control");
    assert_ne!(repaired_ctl, &old_terminal);
    assert_control_bound_to_fixture_pair(&lib, repaired_ctl);
    assert_eq!(build_records(&old_build_dir), old_build_before, "the non-active pinned build's engine.json/manifest records are not rewritten");
    assert_eq!(tree_files(&old), old_before, "the old 461eeedf Control folder is not rewritten or removed");
    assert_eq!(tree_files(&old_build_control_root), old_build_control_before, "the non-active build's own Control folder is not rewritten or removed");
    let after = pinned.engine_selection(&lib);
    assert!(after.problem.is_none(), "{:?}", after.problem);
    let after_build = after.installed.expect("the pinned old build still resolves after the repair");
    assert_eq!(after_build.components.get("control_dir"), Some(&old_build_control), "the pinned non-active build still resolves its old Control");
    assert_eq!(active(&lib, EngineId::Polystrata), "0.1.66+2b4f42c5", "the active build remains the repaired one");

    let back = u.rollback(EngineId::Polystrata, false).unwrap();
    assert_eq!(back.to, "0.1.66");
    assert_eq!(active(&lib, EngineId::Polystrata), "0.1.66", "rolling back selects the previous build");
    let rolled = engine_build::installed_from(&old_build_dir).unwrap();
    assert_eq!(rolled.components.get("control_dir"), Some(&old_build_control.clone()), "the rolled-back build gets its own old Control");
    assert_eq!(build_records(&old_build_dir), old_build_before, "rollback does not rewrite the previous build's engine.json/manifest records");
    assert_eq!(tree_files(&old_build_control_root), old_build_control_before, "rollback leaves the old build's Control tree alone");
    assert_eq!(tree_files(&old), old_before, "rollback leaves the other old Control tree alone");

    let hits_before = fake.dl_hits();
    let again = u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(again.outcome, UpdateOutcome::SwitchedToExisting, "{}: {:?}", again.message, again.failed_step);
    assert!(again.message.contains("already in the library"), "{}", again.message);
    assert_eq!(fake.dl_hits(), hits_before, "the repaired same-release build is reused without downloading it again");
    assert_eq!(active(&lib, EngineId::Polystrata), "0.1.66+2b4f42c5");
    let reused = engine_build::installed_from(&build_dir).unwrap();
    assert_eq!(reused.components.get("control_dir"), Some(repaired_ctl), "updating again keeps the repaired verified Control, not the old one");
    assert_control_bound_to_fixture_pair(&lib, repaired_ctl);
    assert_eq!(build_records(&old_build_dir), old_build_before);
    assert_eq!(tree_files(&old_build_control_root), old_build_control_before);
    assert_eq!(tree_files(&old), old_before);
    let pinned_again = pinned.engine_selection(&lib).installed.expect("the pinned build stays resolvable");
    assert_eq!(pinned_again.components.get("control_dir"), Some(&old_build_control));
}

/// A missing old Control in the exact same-release state enters the repair too; a failed repair (smoke test) leaves the
/// build records, the missing old Control state and every other Control generation untouched (only its own fresh
/// private generation is removed), and a retry can still repair.
#[test]
fn a_failed_same_release_control_repair_cleans_only_its_own_generation_and_keeps_the_records() {
    let (_t, lib, fake) = setup();
    let SameReleaseCudaState { u, build_dir, old, old_terminal, first_gens, .. } = prepare_same_release_cuda(&lib, &fake);
    std::fs::remove_dir_all(&old).unwrap();
    assert!(!old.exists());
    let engine_json_before = std::fs::read(build_dir.join("engine.json")).unwrap();
    let manifest_before = std::fs::read(build_dir.join(plinth_engines::build_manifest::MANIFEST_FILE)).unwrap();
    let first_gen_paths: Vec<PathBuf> = first_gens.iter().map(|(p, _)| p.clone()).collect();
    let check = u.check(EngineId::Polystrata, true);
    assert!(check.update_available && check.control_repair, "a missing same-release Control enters repair: {check:?}");
    let rep = u.update(EngineId::Polystrata, &UpdateOptions { test_fail_smoke: true, ..Default::default() }, &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Failed, "{}: {:?}", rep.message, rep.failed_step);
    assert_eq!(rep.failed_step.as_deref(), Some("smoke_test"));
    assert_eq!(active(&lib, EngineId::Polystrata), "0.1.66+2b4f42c5");
    let build = engine_build::installed_from(&build_dir).unwrap();
    assert_eq!(build.components.get("control_dir"), Some(&old_terminal), "the failed repair leaves the old Control reference alone");
    assert_eq!(std::fs::read(build_dir.join("engine.json")).unwrap(), engine_json_before);
    assert_eq!(std::fs::read(build_dir.join(plinth_engines::build_manifest::MANIFEST_FILE)).unwrap(), manifest_before);
    assert_eq!(fixture_control_generation_components(&lib), first_gen_paths, "only the failed repair's own new generation is removed");
    for (p, tree) in &first_gens {
        assert_eq!(tree_files(p), *tree, "other Control generations stay untouched");
    }
    let check = u.check(EngineId::Polystrata, true);
    assert!(check.update_available && check.control_repair, "the failed repair is still offered on retry: {check:?}");
    let rep = u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "retry repairs: {}: {:?}", rep.message, rep.failed_step);
    let build = engine_build::installed_from(&build_dir).unwrap();
    let new_ctl = build.components.get("control_dir").expect("the repaired Control tree");
    assert_ne!(new_ctl, &old_terminal);
    assert_control_bound_to_fixture_pair(&lib, new_ctl);
}

/// A Crash/interruption between the two journaled build-record writes of a PolyStrata Control repair leaves a
/// recoverable journal: the next reader finishes the prepared records and the next check sees the pair current.
#[test]
fn a_poly_control_repair_interrupted_between_records_recovers_and_is_idempotent() {
    for interrupt_before in ["engine.json", "plinth-build-manifest.json"] {
        let (_t, lib, fake) = setup();
        let SameReleaseCudaState { u, build_dir, old, old_terminal, old_before, .. } = prepare_same_release_cuda(&lib, &fake);
        let opts = if interrupt_before == "engine.json" {
            UpdateOptions { test_interrupt_repair_before_engine_json: true, ..Default::default() }
        } else {
            UpdateOptions { test_interrupt_repair_before_manifest: true, ..Default::default() }
        };
        let rep = u.update(EngineId::Polystrata, &opts, &NoProgress).unwrap();
        assert_eq!(rep.outcome, UpdateOutcome::Failed, "{interrupt_before}: {}: {:?}", rep.message, rep.failed_step);
        assert_eq!(rep.failed_step.as_deref(), Some("switch"), "{interrupt_before}: {}: {:?}", rep.message, rep.failed_step);
        assert!(std::fs::read_dir(lib.engines_dir(EngineId::Polystrata)).unwrap().flatten().any(|e| e.file_name().to_string_lossy().starts_with(".plinth-build-record-journal-")), "{interrupt_before}: the interrupted repair left its journal");
        let recovered = engine_build::installed_from(&build_dir).unwrap_or_else(|| panic!("{interrupt_before}: the next read recovers the build"));
        let new_ctl = recovered.components.get("control_dir").expect("the recovered build uses the repaired Control");
        assert_ne!(new_ctl, &old_terminal);
        assert_control_bound_to_fixture_pair(&lib, new_ctl);
        let manifest = plinth_engines::build_manifest::verify(&build_dir).expect("the recovered manifest verifies");
        assert!(manifest.upstream.assets.iter().any(|a| a.name.starts_with("polystrata-control-")));
        assert_eq!(tree_files(&old), old_before, "{interrupt_before}: old Control untouched");
        let check = u.check(EngineId::Polystrata, true);
        assert!(!check.update_available && !check.control_repair, "{interrupt_before}: recovered pair is current: {check:?}");
        let again = u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
        assert_eq!(again.outcome, UpdateOutcome::AlreadyLatest, "{interrupt_before}: {}", again.message);
    }
}

/// Same repair path for a Windows HIP build already on the poly.19 target release with old 461eeedf Control.
#[test]
fn a_same_release_hip_build_with_old_461eeedf_control_is_repaired_instead_of_already_latest() {
    if !cfg!(windows) {
        return;
    }
    let (_t, lib, fake) = setup();
    let tag = "v0.2.20-poly.13";
    let src = "2b4f42c548a8bd87";
    let (hip_name, hip_bytes) = poly_hip_zip(tag, src);
    fake.publish(POLY, tag, vec![(hip_name.clone(), hip_bytes.clone()), poly_control_fixture()]);
    let (old, old_terminal, old_before) = install_old_461_control(&lib);
    let build_dir = lib.build_dir(EngineId::Polystrata, "0.1.66+2b4f42c5-hip_rdna3");
    std::fs::create_dir_all(&build_dir).unwrap();
    for n in ["strata-poly.exe", "strata-vision.exe"] {
        std::fs::write(build_dir.join(n), engine_exe()).unwrap();
    }
    std::fs::write(
        build_dir.join("BUILD.json"),
        format!(r#"{{"source":"release-hip","backend":"hip","platform":"windows-x64","family":"rdna3","version":"0.1.66","src":"{src}","vision":"none","lib_dirs":["rocm/bin"],"rocm":"10.2.0a20260930","portable":true}}"#),
    )
    .unwrap();
    let python = lib.root().join("components").join("strata-control-0.1.77").join("python").join("python.exe");
    let rel = |p: &Path| p.strip_prefix(lib.root()).unwrap().to_string_lossy().replace('\\', "/");
    std::fs::write(
        build_dir.join("engine.json"),
        serde_json::json!({
            "engine": "polystrata", "version": "0.1.66+2b4f42c5", "backend": "hip_rdna3", "commit": null, "mode": "downloaded",
            "server_exe": "strata-poly.exe", "bin_dir": "", "imported_from": null, "created_at": "2026-01-01T00:00:00.000Z", "manifest": true,
            "components": {"python": format!("lib:{}", rel(&python)), "control_dir": format!("lib:{}", rel(&old_terminal))}
        })
        .to_string(),
    )
    .unwrap();
    let asset = plinth_engines::build_manifest::UpstreamAsset { name: hip_name, size: hip_bytes.len() as u64, sha256: sha(&hip_bytes) };
    plinth_engines::build_manifest::write(
        &build_dir,
        EngineId::Polystrata,
        "0.1.66+2b4f42c5",
        plinth_engines::build_manifest::Upstream::new("simplexai-labs/PolyStrata", tag, vec![asset], ChecksumTrust::GithubOfficial),
    )
    .unwrap();
    plinth_engines::active::write(&lib, EngineId::Polystrata, "0.1.66+2b4f42c5-hip_rdna3", Some("0.1.66-cuda13"), "test").unwrap();
    let current = engine_build::installed_from(&build_dir).unwrap();
    assert_eq!(current.build.backend, Backend::HipRdna3);
    assert_eq!(current.components.get("control_dir"), Some(&old_terminal));
    let u = fake.updater(&lib);
    let check = u.check(EngineId::Polystrata, true);
    assert!(check.update_available && check.control_repair, "a same-release HIP old-Control build is offered repair: {check:?}");
    let rep = u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}: {:?}", rep.message, rep.failed_step);
    assert!(rep.in_place_repair);
    assert_eq!(rep.from.as_deref(), Some("0.1.66+2b4f42c5"));
    assert_eq!(rep.to.as_deref(), Some("0.1.66+2b4f42c5"));
    assert!(rep.smoke.as_ref().is_some_and(|s| s.passed));
    assert_eq!(active(&lib, EngineId::Polystrata), "0.1.66+2b4f42c5");
    let repaired = engine_build::installed_from(&build_dir).unwrap();
    let new_ctl = repaired.components.get("control_dir").expect("the repaired HIP build records the new Control tree");
    assert_ne!(new_ctl, &old_terminal);
    assert_control_bound_to_fixture_pair(&lib, new_ctl);
    assert_eq!(tree_files(&old), old_before, "the old 461eeedf Control folder is untouched and kept");
    assert!(lib.build_dir(EngineId::Polystrata, "0.1.66-cuda13").join("strata-poly.exe").is_file());
    let check = u.check(EngineId::Polystrata, true);
    assert!(!check.update_available && !check.control_repair, "the repaired HIP build is up to date: {check:?}");
    let again = u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(again.outcome, UpdateOutcome::AlreadyLatest, "{}", again.message);
}

/// A normal Windows HIP update from an older build accepts the real poly.19 HIP BUILD.json shape without a `polystrata`
/// field; the old `f34b91e1` code rejected every real HIP package here.
#[test]
fn a_hip_polystrata_update_accepts_real_hip_build_json_without_polystrata() {
    if !cfg!(windows) {
        return;
    }
    let (_t, lib, fake) = setup();
    let tag = "v0.2.20-poly.13";
    let src = "2b4f42c548a8bd87";
    let (hip_name, hip_bytes) = poly_hip_zip(tag, src);
    fake.publish(POLY, tag, vec![(hip_name, hip_bytes), poly_control_fixture()]);
    let (old_control, old_terminal, old_before) = install_old_461_control(&lib);
    let old_dir = lib.build_dir(EngineId::Polystrata, "0.1.65-hip_rdna3");
    std::fs::create_dir_all(&old_dir).unwrap();
    for n in ["strata-poly.exe", "strata-vision.exe"] {
        std::fs::write(old_dir.join(n), engine_exe()).unwrap();
    }
    let python = lib.root().join("components").join("strata-control-0.1.77").join("python").join("python.exe");
    let rel = |p: &Path| p.strip_prefix(lib.root()).unwrap().to_string_lossy().replace('\\', "/");
    std::fs::write(
        old_dir.join("engine.json"),
        serde_json::json!({
            "engine": "polystrata", "version": "0.1.65", "backend": "hip_rdna3", "commit": null, "mode": "downloaded",
            "server_exe": "strata-poly.exe", "bin_dir": "", "imported_from": null, "created_at": "2026-01-01T00:00:00.000Z",
            "components": {"python": format!("lib:{}", rel(&python)), "control_dir": format!("lib:{}", rel(&old_terminal))}
        })
        .to_string(),
    )
    .unwrap();
    plinth_engines::active::write(&lib, EngineId::Polystrata, "0.1.65-hip_rdna3", Some("0.1.66-cuda13"), "test").unwrap();
    let u = fake.updater(&lib);
    let rep = u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "a real poly.19 HIP BUILD.json without polystrata must update: {}: {:?}", rep.message, rep.failed_step);
    assert_eq!(active(&lib, EngineId::Polystrata), "0.1.66+2b4f42c5");
    let new_dir = lib.build_dir(EngineId::Polystrata, "0.1.66+2b4f42c5-hip_rdna3");
    let build = engine_build::installed_from(&new_dir).expect("the updated HIP build");
    assert_eq!(build.build.backend, Backend::HipRdna3);
    let ctl = build.components.get("control_dir").expect("paired HIP Control");
    assert_control_bound_to_fixture_pair(&lib, ctl);
    assert_eq!(tree_files(&old_control), old_before, "old Control untouched");
    assert!(old_dir.join("strata-poly.exe").is_file(), "old build kept");
}

// ---- Basalt ---------------------------------------------------------------------------------------

#[test]
fn basalt_updates_to_a_release_that_reads_the_same_pack_format_and_keeps_its_converter_and_runtime() {
    let (_t, lib, fake) = setup();
    fake.publish(BASALT, "v0.7.2", vec![basalt_zip("v0.7.2", 2)]);
    let u = fake.updater_with_converter(&lib, "v0.7.2");
    let i = u.check(EngineId::Basalt, true);
    assert!(i.update_available && i.support == UpdateSupport::Automatic, "{i:?}");
    assert_eq!(i.derived.as_ref().unwrap().status, CompatStatus::NothingPrepared, "no pack was converted in this library");

    let rep = u.update(EngineId::Basalt, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}", rep.message);
    assert_eq!(active(&lib, EngineId::Basalt), "v0.7.2");
    let b = &engine_build::installed_builds(&lib, EngineId::Basalt)[0];
    assert!(b.server_exe.ends_with("bin/basalt.exe") || b.server_exe.ends_with("bin\\basalt.exe"), "{:?}", b.server_exe);
    // the top folder of the archive is gone; converter and runtime are the old build's files, linked
    assert!(b.root.join("serve").join("__init__.py").is_file());
    // the converter is the new release's own, inside the new build (the old build's is never carried over)
    assert_eq!(b.components["converter_dir"], b.root.join("converter"));
    assert_eq!(std::fs::read_to_string(b.components["converter_dir"].join("convert.py")).unwrap(), "# v0.7.2 convert.py\n");
    assert_eq!(std::fs::read_to_string(b.components["runtime_dir"].join("cudart64_13.dll")).unwrap(), "cuda");
    assert!(b.components["python"].is_file());
    assert_eq!(plinth_engines::basalt::build_format_version(b), Some(2));
    assert_eq!(dirs(&lib, EngineId::Basalt), ["v0.6.2-cuda13", "v0.7.2-cuda13"]);
    // both builds read the format of the pack
    assert_eq!(plinth_engines::basalt::build_format_version(&engine_build::installed_builds(&lib, EngineId::Basalt)[1]), Some(2));
    assert_eq!(u.rollback(EngineId::Basalt, false).unwrap().to, "v0.6.2");
}

/// A converted pack stamped for the old Basalt build, with a header that says format 2 like the new releases do.
fn stamp_pack_made_by_old_basalt(lib: &Library) {
    let old = &engine_build::installed_builds(lib, EngineId::Basalt)[0];
    for f in plinth_engines::basalt::CONVERTER_FILES {
        let p = old.components["converter_dir"].join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, format!("# {f}")).unwrap();
    }
    let ad = plinth_engines::basalt::BasaltAdapter::new(lib.clone());
    let (dir, _) = ad.pack_status(old).unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    let pack = dir.join(plinth_engines::basalt::PACK_NAME);
    let mut head = b"BASALTMF".to_vec();
    head.extend_from_slice(&2u32.to_le_bytes());
    head.extend_from_slice(&[0u8; 52]);
    std::fs::write(&pack, head).unwrap();
    plinth_core::fingerprint::write_stamp(&dir, &ad.pack_inputs(old).unwrap(), &[pack]).unwrap();
    assert!(ad.pack_status(old).unwrap().1.usable());
}

#[test]
fn a_converted_pack_made_by_the_old_basalt_needs_conversion_for_the_new_release_although_both_write_format_2() {
    let (_t, lib, fake) = setup();
    stamp_pack_made_by_old_basalt(&lib);
    fake.publish(BASALT, "v0.7.2", vec![basalt_zip("v0.7.2", 2)]);
    let u = fake.updater_with_converter(&lib, "v0.7.2");
    let d = u.check(EngineId::Basalt, true).derived.expect("the pack is looked at");
    assert_eq!(d.status, CompatStatus::NeedsConversionRequant, "{}", d.detail);
    assert_eq!(d.conversion_bytes, Some(47_300_000_000));
    assert!(d.detail.contains("made by Basalt v0.6.2") && d.detail.contains("never does that by itself"), "{}", d.detail);
    // the update goes through, says the same, converts nothing, and the model stays on the build its pack belongs to
    let rep = u.update(EngineId::Basalt, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}", rep.message);
    assert_eq!(rep.derived.as_ref().unwrap().status, CompatStatus::NeedsConversionRequant);
    let ad = plinth_engines::basalt::BasaltAdapter::new(lib.clone());
    let builds = engine_build::installed_builds(&lib, EngineId::Basalt);
    assert_eq!(builds[0].build.version, "v0.7.2");
    assert!(!ad.pack_status(&builds[0]).unwrap().1.usable());
    assert!(ad.pack_status(&builds[1]).unwrap().1.usable(), "the old pack still belongs to the old build");
    let Some(model) = pinned_model(&lib, _t.path()) else { return };
    assert_eq!(ad.pick_build_for(&LaunchOptions::default(), &model).unwrap().0.build.version, "v0.6.2");
}
#[test]
fn a_release_whose_name_and_size_disagree_with_the_pinned_one_is_refused() {
    let (_t, lib, fake) = setup();
    // the name Plinth has pinned (v0.7.1), other bytes
    fake.publish(BASALT, "v0.7.1", vec![basalt_zip("v0.7.1", 2)]);
    let u = fake.updater(&lib);
    let rep = u.update(EngineId::Basalt, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Failed, "{}", rep.message);
    assert!(rep.message.contains("pinned"), "{}", rep.message);
    assert_eq!(fake.dl_hits(), 0);
    assert_eq!(active(&lib, EngineId::Basalt), "v0.6.2");
    assert_eq!(dirs(&lib, EngineId::Basalt), ["v0.6.2-cuda13"]);
}

#[test]
fn a_release_without_the_executable_does_not_install() {
    let (_t, lib, fake) = setup();
    let (name, _) = basalt_zip("v0.7.2", 2);
    fake.publish(BASALT, "v0.7.2", vec![(name, zip_of(&[("basalt-v0.7.2-windows-x64/serve/__init__.py", vec![])]))]);
    let rep = fake.updater_with_converter(&lib, "v0.7.2").update(EngineId::Basalt, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Failed, "{}", rep.message);
    assert_eq!(rep.failed_step.as_deref(), Some("unpack"));
    assert_eq!(dirs(&lib, EngineId::Basalt), ["v0.6.2-cuda13"]);
}

#[test]
fn a_basalt_update_brings_the_converter_of_its_own_release_and_prepare_is_not_refused_for_it() {
    let (_t, lib, fake) = setup();
    fake.publish(BASALT, "v0.7.2", vec![basalt_zip("v0.7.2", 2)]);
    let u = fake.updater_with_converter(&lib, "v0.7.2");
    let rep = u.update(EngineId::Basalt, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}", rep.message);
    let builds = engine_build::installed_builds(&lib, EngineId::Basalt);
    let (new, old) = (&builds[0], &builds[1]);
    assert_eq!((new.build.version.as_str(), old.build.version.as_str()), ("v0.7.2", "v0.6.2"));
    // every file the pack identity is made from is the new release's; the old build keeps its own converter
    for f in plinth_engines::basalt::CONVERTER_FILES {
        assert_eq!(std::fs::read_to_string(new.root.join("converter").join(f)).unwrap(), format!("# v0.7.2 {f}\n"), "{f}");
    }
    assert_eq!(std::fs::read_to_string(old.root.join("converter").join("convert.py")).unwrap(), "# converter");
    // the pack inputs of the new build can be made (a converter that a build refuses would fail here), and they differ from the old build's
    let ad = plinth_engines::basalt::BasaltAdapter::new(lib.clone());
    ad.pack_inputs(new).expect("the new build's converter is accepted");
    // the converter is recorded in the install manifest, which the folder matches
    let m = plinth_engines::build_manifest::verify(&new.root).expect("the new build is as its manifest says");
    assert!(m.upstream.assets.iter().any(|a| a.name == "basalt-v0.7.2-source.zip"), "{:?}", m.upstream.assets);
    // nothing was converted by the update
    assert!(!ad.pack_status(new).unwrap().1.usable());
    assert_eq!(rep.derived.as_ref().unwrap().status, CompatStatus::NothingPrepared);
}

#[test]
fn a_basalt_update_whose_converter_cannot_be_fetched_or_is_incomplete_does_not_switch() {
    // not served at all
    let (_t, lib, fake) = setup();
    fake.publish(BASALT, "v0.7.2", vec![basalt_zip("v0.7.2", 2)]);
    let u = fake.updater_with_converter_zip(&lib, "v0.7.2", None);
    let rep = u.update(EngineId::Basalt, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Failed, "{}", rep.message);
    assert_eq!(active(&lib, EngineId::Basalt), "v0.6.2");
    assert_eq!(dirs(&lib, EngineId::Basalt), ["v0.6.2-cuda13"], "no half-made build is left");
    assert_eq!(std::fs::read_to_string(lib.build_dir(EngineId::Basalt, "v0.6.2-cuda13").join("converter").join("convert.py")).unwrap(), "# converter");

    // served, but a file of the pack identity is missing from it: the old build's file is not used in its place
    let (_t, lib, fake) = setup();
    fake.publish(BASALT, "v0.7.2", vec![basalt_zip("v0.7.2", 2)]);
    let u = fake.updater_with_converter_zip(&lib, "v0.7.2", Some(converter_zip("v0.7.2", "v0.7.2", Some("hc8.py"))));
    let rep = u.update(EngineId::Basalt, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Failed, "{}", rep.message);
    assert_eq!(rep.failed_step.as_deref(), Some("unpack"));
    assert_eq!(active(&lib, EngineId::Basalt), "v0.6.2");
    assert_eq!(dirs(&lib, EngineId::Basalt), ["v0.6.2-cuda13"]);
}

#[test]
fn a_basalt_release_without_a_pinned_converter_is_not_offered() {
    let (_t, lib, fake) = setup();
    fake.publish(BASALT, "v0.7.2", vec![basalt_zip("v0.7.2", 2)]);
    let u = fake.updater(&lib); // no pin for v0.7.2
    let rep = u.update(EngineId::Basalt, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Failed, "{}", rep.message);
    assert!(rep.message.contains("converter"), "{}", rep.message);
    assert_eq!(fake.dl_hits(), 0);
    assert_eq!(active(&lib, EngineId::Basalt), "v0.6.2");
}

/// Issue #618: v0.8.0's `basalt serve` checks its interpreter against the release's `uv.lock`. A shared Strata-style
/// Python that has every pinned package except pypdf must stop the update with its own environment-not-ready message
/// (not a download/verify failure), keep the old build active, the rollback pointer, the shared Python and the
/// downloaded build untouched, and leave no staging folder. A failed repair attempt changes nothing; once the version's
/// isolated environment is repaired (simulated `uv sync --locked`), the same update switches safely and rolls back.
#[test]
fn a_v080_basalt_update_checks_the_servers_python_against_uv_lock() {
    let Some(py) = test_python() else {
        eprintln!("no Python here: the v0.8.0 lock-file update regression is skipped");
        return;
    };
    let venv = tempfile::tempdir().unwrap();
    let shared_dir = venv.path().join("strata-control-python");
    let Some((shared_python, shared_site)) = make_venv(&py, &shared_dir) else {
        eprintln!("python -m venv is not available: the v0.8.0 lock-file update regression is skipped");
        return;
    };
    let shared_deps: Vec<(&str, &str)> = LOCK_DEPS.iter().copied().filter(|(n, _)| *n != "pypdf").collect();
    install_dist_info(&shared_site, &shared_deps);
    let (_t, lib, fake) = setup();
    let old = lib.build_dir(EngineId::Basalt, "v0.6.2-cuda13");
    write_engine_json(&old, "basalt", "v0.6.2", "src/bin/basalt.exe", "src/bin", serde_json::json!({
        "runtime_dir": "root:runtime", "converter_dir": "root:converter", "python": shared_python.to_string_lossy()
    }));
    plinth_engines::active::write(&lib, EngineId::Basalt, "v0.6.2-cuda13", Some("v0.5.0-cuda13"), "test").unwrap();
    let active_path = lib.engines_dir(EngineId::Basalt).join("active.json");
    let active_before = std::fs::read(&active_path).unwrap();
    let old_before = snapshot_tree(&old);
    let shared_before = snapshot_tree(&shared_dir);

    let lock = lock_text_for(&LOCK_DEPS);
    fake.publish(BASALT, "v0.8.0", vec![basalt_lock_zip("v0.8.0", 2, &lock)]);
    // A damaged download is still a download/verify failure, never an environment recovery instruction.
    fake.st.lock().unwrap().corrupt = true;
    let u = fake.updater_with_converter_zip(&lib, "v0.8.0", Some(converter_zip_for_python("v0.8.0")));
    let rep = u.update(EngineId::Basalt, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Failed, "{}: {:?}", rep.message, rep.failed_step);
    assert_eq!(rep.result.code, Code::UpdateDownloadDamaged, "{}", rep.message);
    assert!(!rep.message.contains("uv sync --locked") && !rep.message.contains("isolated Python"), "{}", rep.message);
    assert_eq!(active(&lib, EngineId::Basalt), "v0.6.2");
    assert_eq!(dirs(&lib, EngineId::Basalt), ["v0.6.2-cuda13"], "no half-made build is left behind");
    assert_eq!(std::fs::read(&active_path).unwrap(), active_before, "a failed download does not change the active/rollback pointer");
    assert_eq!(snapshot_tree(&old), old_before, "the old build is untouched by a failed download");
    assert_eq!(snapshot_tree(&shared_dir), shared_before, "the shared Python is untouched by a failed download");
    fake.st.lock().unwrap().corrupt = false;

    // Missing pypdf in the shared Strata-style Python: distinct environment code and short recovery in the
    // version-specific isolated folder outside the build and its manifest.
    let recovery = lib.root().join("venvs").join("basalt").join("v0.8.0-cuda13");
    let u = fake.updater_with_converter_zip(&lib, "v0.8.0", Some(converter_zip_for_python("v0.8.0")));
    let rep = u.update(EngineId::Basalt, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Failed, "{}: {:?}", rep.message, rep.failed_step);
    assert_eq!(rep.result.code, Code::BasaltUpdateEnvNotReady, "{}", rep.message);
    assert_eq!(rep.result.params.get("version").and_then(|v| v.as_str()), Some("v0.8.0"), "{:?}", rep.result.params);
    assert_eq!(rep.result.params.get("kind").and_then(|v| v.as_str()), Some("packages"), "{:?}", rep.result.params);
    assert_eq!(rep.result.params.get("detail").and_then(|v| v.as_str()), Some("pypdf"), "{:?}", rep.result.params);
    assert_eq!(rep.result.params.get("folder").and_then(|v| v.as_str()), Some(recovery.to_string_lossy().as_ref()), "{:?}", rep.result.params);
    assert!(
        rep.message.contains("uv sync --locked")
            && rep.message.contains(&recovery.to_string_lossy().to_string())
            && rep.message.contains("Update again")
            && rep.message.contains("still active and unchanged"),
        "{}",
        rep.message
    );
    assert!(rep.message.chars().count() < 700, "the recovery stays short ({} chars): {}", rep.message.chars().count(), rep.message);
    assert!(
        !rep.message.contains("verify-official")
            && !rep.message.contains("staging folder")
            && !rep.message.contains("downloads folder")
            && !rep.message.contains("--yes")
            && !rep.message.contains("manifest"),
        "the update failure no longer mixes in developer-facing import/staging internals: {}",
        rep.message
    );
    assert_eq!(active(&lib, EngineId::Basalt), "v0.6.2");
    assert_eq!(dirs(&lib, EngineId::Basalt), ["v0.6.2-cuda13"], "no half-made build is left behind");
    assert_eq!(std::fs::read(&active_path).unwrap(), active_before, "the active/rollback pointer is unchanged");
    assert_eq!(snapshot_tree(&old), old_before, "the old build is unchanged");
    assert_eq!(snapshot_tree(&shared_dir), shared_before, "the shared Python is unchanged by the failed update");
    assert!(!recovery.join(".venv").exists(), "Plinth does not install or modify an environment itself");
    assert_eq!(std::fs::read_to_string(recovery.join("uv.lock")).unwrap(), lock);
    assert_eq!(std::fs::read(recovery.join("pyproject.toml")).unwrap(), b"[project]\nname = \"basalt\"\n");
    assert!(lib.root().join("downloads").join("basalt-v0.8.0-windows-x64.zip").is_file(), "the verified package stays in downloads");

    // Simulated failed sync: a partially synced .venv exists in the isolated folder (eight packages, still no pypdf).
    // A retry fails the same way, leaves the half-repaired environment byte-for-byte intact, and still switches nothing.
    let Some((_rec_python, rec_site)) = make_venv(&py, &recovery.join(".venv")) else {
        eprintln!("python -m venv is not available: the failed/successful sync simulation is skipped");
        return;
    };
    install_dist_info(&rec_site, &shared_deps);
    let recovery_before = snapshot_tree(&recovery);
    let u = fake.updater_with_converter_zip(&lib, "v0.8.0", Some(converter_zip_for_python("v0.8.0")));
    let rep = u.update(EngineId::Basalt, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Failed, "{}: {:?}", rep.message, rep.failed_step);
    assert_eq!(rep.result.code, Code::BasaltUpdateEnvNotReady, "{}", rep.message);
    assert_eq!(rep.result.params.get("detail").and_then(|v| v.as_str()), Some("pypdf"), "{:?}", rep.result.params);
    assert_eq!(snapshot_tree(&recovery), recovery_before, "a failed retry does not touch the existing isolated environment");
    assert_eq!(active(&lib, EngineId::Basalt), "v0.6.2");
    assert_eq!(dirs(&lib, EngineId::Basalt), ["v0.6.2-cuda13"], "a failed retry leaves no staging folder");
    assert_eq!(std::fs::read(&active_path).unwrap(), active_before, "a failed retry leaves the active/rollback pointer unchanged");
    assert_eq!(snapshot_tree(&old), old_before, "a failed retry leaves the old build unchanged");
    assert_eq!(snapshot_tree(&shared_dir), shared_before, "a failed retry leaves the shared Python unchanged");

    // Simulated successful `uv sync --locked`: the isolated version environment now satisfies uv.lock. The same update
    // switches without putting anything into the downloaded build folder; rollback still goes back and forward.
    install_dist_info(&rec_site, &LOCK_DEPS);
    let u = fake.updater_with_converter_zip(&lib, "v0.8.0", Some(converter_zip_for_python("v0.8.0")));
    let rep = u.update(EngineId::Basalt, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}: {:?}", rep.message, rep.failed_step);
    assert_eq!(active(&lib, EngineId::Basalt), "v0.8.0");
    assert_eq!(dirs(&lib, EngineId::Basalt), ["v0.6.2-cuda13", "v0.8.0-cuda13"]);
    let new_root = lib.build_dir(EngineId::Basalt, "v0.8.0-cuda13");
    assert!(plinth_engines::build_manifest::verify(&new_root).is_ok(), "the downloaded build still matches its manifest");
    assert!(!new_root.join(".venv").exists(), "the downloaded build folder has no .venv added");
    assert_eq!(snapshot_tree(&old), old_before, "the old build is unchanged after the update");
    assert_eq!(snapshot_tree(&shared_dir), shared_before, "the shared Python is unchanged after the update");
    let smoke = rep.smoke.as_ref().expect("the start-up test ran");
    assert!(smoke.steps.iter().any(|s| s.name == "converter" && s.ok), "{:?}", smoke.steps);
    assert!(smoke.steps.iter().any(|s| s.name == "serve_python" && s.ok && s.detail.contains("9 packages")), "{:?}", smoke.steps);
    assert_eq!(u.rollback(EngineId::Basalt, false).unwrap().to, "v0.6.2");
    assert_eq!(active(&lib, EngineId::Basalt), "v0.6.2");
    assert!(plinth_engines::build_manifest::verify(&new_root).is_ok(), "the repaired build still matches its manifest after rollback");
    assert_eq!(u.rollback(EngineId::Basalt, false).unwrap().to, "v0.8.0");
    assert_eq!(active(&lib, EngineId::Basalt), "v0.8.0");
    assert_eq!(snapshot_tree(&shared_dir), shared_before, "the whole chain leaves the shared Python unchanged");
}

/// Issue #618 focused regression: the reported shared Strata Python missing pypdf must produce a short, distinct
/// environment-not-ready message with the correct version-specific folder, not the former long import/staging fallback.
#[test]
fn issue_618_basalt_update_env_not_ready_is_distinct_and_concise() {
    let Some(py) = test_python() else {
        eprintln!("no Python here: the issue #618 regression is skipped");
        return;
    };
    let venv = tempfile::tempdir().unwrap();
    let shared_dir = venv.path().join("strata-control-0.1.77-python");
    let Some((shared_python, shared_site)) = make_venv(&py, &shared_dir) else {
        eprintln!("python -m venv is not available: the issue #618 regression is skipped");
        return;
    };
    let shared_deps: Vec<(&str, &str)> = LOCK_DEPS.iter().copied().filter(|(n, _)| *n != "pypdf").collect();
    install_dist_info(&shared_site, &shared_deps);
    let (_t, lib, fake) = setup();
    let old = lib.build_dir(EngineId::Basalt, "v0.6.2-cuda13");
    write_engine_json(&old, "basalt", "v0.6.2", "src/bin/basalt.exe", "src/bin", serde_json::json!({
        "runtime_dir": "root:runtime", "converter_dir": "root:converter", "python": shared_python.to_string_lossy()
    }));
    plinth_engines::active::write(&lib, EngineId::Basalt, "v0.6.2-cuda13", Some("v0.5.0-cuda13"), "test").unwrap();
    let active_path = lib.engines_dir(EngineId::Basalt).join("active.json");
    let active_before = std::fs::read(&active_path).unwrap();
    let old_before = snapshot_tree(&old);
    let shared_before = snapshot_tree(&shared_dir);
    let lock = lock_text_for(&LOCK_DEPS);
    fake.publish(BASALT, "v0.8.0", vec![basalt_lock_zip("v0.8.0", 2, &lock)]);
    let u = fake.updater_with_converter_zip(&lib, "v0.8.0", Some(converter_zip_for_python("v0.8.0")));
    let rep = u.update(EngineId::Basalt, &UpdateOptions::default(), &NoProgress).unwrap();
    let recovery = lib.root().join("venvs").join("basalt").join("v0.8.0-cuda13");
    assert_eq!(rep.outcome, UpdateOutcome::Failed, "{}: {:?}", rep.message, rep.failed_step);
    assert_eq!(rep.result.code, Code::BasaltUpdateEnvNotReady, "{}", rep.message);
    assert_eq!(rep.result.params.get("version").and_then(|v| v.as_str()), Some("v0.8.0"), "{:?}", rep.result.params);
    assert_eq!(rep.result.params.get("kind").and_then(|v| v.as_str()), Some("packages"), "{:?}", rep.result.params);
    assert_eq!(rep.result.params.get("detail").and_then(|v| v.as_str()), Some("pypdf"), "{:?}", rep.result.params);
    assert_eq!(rep.result.params.get("folder").and_then(|v| v.as_str()), Some(recovery.to_string_lossy().as_ref()), "{:?}", rep.result.params);
    assert!(rep.message.contains("uv sync --locked") && rep.message.contains(&recovery.to_string_lossy().to_string()), "{}", rep.message);
    assert!(rep.message.contains("Update again") && rep.message.contains("still active and unchanged"), "{}", rep.message);
    assert!(rep.message.chars().count() < 700, "{} chars: {}", rep.message.chars().count(), rep.message);
    assert!(!rep.message.contains("verify-official") && !rep.message.contains("staging folder") && !rep.message.contains("downloads folder") && !rep.message.contains("--yes"), "{}", rep.message);
    assert_eq!(active(&lib, EngineId::Basalt), "v0.6.2");
    assert_eq!(dirs(&lib, EngineId::Basalt), ["v0.6.2-cuda13"], "no half-made build is left behind");
    assert_eq!(std::fs::read(&active_path).unwrap(), active_before, "the active/rollback pointer is unchanged");
    assert_eq!(snapshot_tree(&old), old_before, "the old build is unchanged");
    assert_eq!(snapshot_tree(&shared_dir), shared_before, "the shared Strata-style Python is unchanged");
    assert_eq!(std::fs::read_to_string(recovery.join("uv.lock")).unwrap(), lock);
    assert_eq!(std::fs::read(recovery.join("pyproject.toml")).unwrap(), b"[project]\nname = \"basalt\"\n");
    assert!(!recovery.join(".venv").exists());
    assert!(lib.root().join("downloads").join("basalt-v0.8.0-windows-x64.zip").is_file());
}

/// A user can cancel while the start-up test is running. No matter where the cancel lands, the update must not switch:
/// staging is removed, the old build and active/rollback pointer stay as they were, and the isolated environment is untouched.
#[test]
fn a_basalt_update_cancelled_during_the_startup_check_does_not_switch() {
    struct CancelDuringSmoke {
        cancelled: std::sync::atomic::AtomicBool,
    }
    impl Progress for CancelDuringSmoke {
        fn event(&self, ev: ProgressEvent) {
            if ev.task == "update: smoke_test" {
                self.cancelled.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
        fn cancelled(&self) -> bool {
            self.cancelled.load(std::sync::atomic::Ordering::SeqCst)
        }
    }
    impl Default for CancelDuringSmoke {
        fn default() -> Self {
            Self { cancelled: std::sync::atomic::AtomicBool::new(false) }
        }
    }
    let Some(py) = test_python() else {
        eprintln!("no Python here: the cancelled Basalt update regression is skipped");
        return;
    };
    let venv = tempfile::tempdir().unwrap();
    let shared_dir = venv.path().join("shared-strata-python");
    let Some((shared_python, _shared_site)) = make_venv(&py, &shared_dir) else {
        eprintln!("python -m venv is not available: the cancelled Basalt update regression is skipped");
        return;
    };
    let (_t, lib, fake) = setup();
    let old = lib.build_dir(EngineId::Basalt, "v0.6.2-cuda13");
    write_engine_json(&old, "basalt", "v0.6.2", "src/bin/basalt.exe", "src/bin", serde_json::json!({
        "runtime_dir": "root:runtime", "converter_dir": "root:converter", "python": shared_python.to_string_lossy()
    }));
    plinth_engines::active::write(&lib, EngineId::Basalt, "v0.6.2-cuda13", Some("v0.5.0-cuda13"), "test").unwrap();
    let active_path = lib.engines_dir(EngineId::Basalt).join("active.json");
    let active_before = std::fs::read(&active_path).unwrap();
    let recovery = lib.root().join("venvs").join("basalt").join("v0.8.0-cuda13");
    let Some((_rec_python, rec_site)) = make_venv(&py, &recovery.join(".venv")) else {
        eprintln!("python -m venv is not available: the cancelled Basalt update regression is skipped");
        return;
    };
    install_dist_info(&rec_site, &LOCK_DEPS);
    let old_before = snapshot_tree(&old);
    let shared_before = snapshot_tree(&shared_dir);
    let recovery_before = snapshot_tree(&recovery);
    let lock = lock_text_for(&LOCK_DEPS);
    fake.publish(BASALT, "v0.8.0", vec![basalt_lock_zip("v0.8.0", 2, &lock)]);
    let u = fake.updater_with_converter_zip(&lib, "v0.8.0", Some(converter_zip_for_python("v0.8.0")));
    let progress = CancelDuringSmoke::default();
    let err = u.update(EngineId::Basalt, &UpdateOptions::default(), &progress).unwrap_err();
    assert!(matches!(err, Error::Cancelled), "{err}");
    assert_eq!(active(&lib, EngineId::Basalt), "v0.6.2");
    assert_eq!(dirs(&lib, EngineId::Basalt), ["v0.6.2-cuda13"], "the cancelled staging folder is removed and nothing was switched");
    assert_eq!(std::fs::read(&active_path).unwrap(), active_before, "the active/rollback pointer is unchanged");
    assert_eq!(snapshot_tree(&old), old_before, "the old build is unchanged");
    assert_eq!(snapshot_tree(&shared_dir), shared_before, "the shared Python is unchanged");
    assert_eq!(snapshot_tree(&recovery), recovery_before, "the ready isolated environment is unchanged");
    assert!(!lib.build_dir(EngineId::Basalt, "v0.8.0-cuda13").exists());
}

// ---- a build in the library is reused only when it is what the trusted install wrote ----------------

const POLY_NEW_DIR: &str = "0.1.66+2b4f42c5-cuda13";

/// PolyStrata updated, then gone back: the new build is in the library, not active. Returns its folder.
fn poly_updated_and_back(lib: &Library, fake: &Fake) -> (Updater, PathBuf) {
    publish_poly(fake, "v0.2.20-poly.13", "2b4f42c548a8bd87");
    let u = fake.updater(lib);
    let rep = u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}", rep.message);
    let new = lib.build_dir(EngineId::Polystrata, POLY_NEW_DIR);
    assert!(plinth_engines::build_manifest::verify(&new).is_ok(), "the trusted install wrote a manifest the folder matches");
    u.rollback(EngineId::Polystrata, false).unwrap();
    assert_eq!(active(lib, EngineId::Polystrata), "0.1.66");
    (u, new)
}

#[test]
fn a_build_that_is_not_as_its_manifest_says_is_not_reused_and_the_release_is_installed_again() {
    type Tamper = fn(&Path);
    let tampers: [(&str, Tamper); 5] = [
        ("a file changed", |d| std::fs::write(d.join("strata-vision.exe"), b"not the engine").unwrap()),
        ("a file added", |d| std::fs::write(d.join("extra.dll"), b"x").unwrap()),
        ("a file removed", |d| std::fs::remove_file(d.join("version.txt")).unwrap()),
        ("the manifest missing", |d| std::fs::remove_file(d.join(plinth_engines::build_manifest::MANIFEST_FILE)).unwrap()),
        ("the manifest not JSON", |d| std::fs::write(d.join(plinth_engines::build_manifest::MANIFEST_FILE), b"{not json").unwrap()),
    ];
    for (what, tamper) in tampers {
        let (_t, lib, fake) = setup();
        let (u, new) = poly_updated_and_back(&lib, &fake);
        tamper(&new);
        assert!(plinth_engines::build_manifest::verify(&new).is_err(), "{what}");
        let hits = fake.dl_hits();
        let rep = u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
        assert_eq!(rep.outcome, UpdateOutcome::Updated, "{what}: {}", rep.message);
        assert!(fake.dl_hits() > hits, "{what}: the release is downloaded and checked again");
        assert!(rep.downloaded_bytes > 0 || fake.dl_hits() > hits, "{what}");
        // the folder is the verified one again, and the folder that was put aside is gone
        assert!(plinth_engines::build_manifest::verify(&new).is_ok(), "{what}");
        assert!(!new.join("extra.dll").exists(), "{what}");
        assert_eq!(std::fs::read_to_string(new.join("version.txt")).unwrap(), "v0.2.20-poly.13", "{what}");
        assert_eq!(dirs(&lib, EngineId::Polystrata), [POLY_NEW_DIR, "0.1.66-cuda13"], "{what}");
        assert_eq!(active(&lib, EngineId::Polystrata), "0.1.66+2b4f42c5", "{what}");
    }
}

#[test]
fn a_build_that_is_as_its_manifest_says_is_reused_without_a_download() {
    let (_t, lib, fake) = setup();
    let (u, _new) = poly_updated_and_back(&lib, &fake);
    let hits = fake.dl_hits();
    let rep = u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::SwitchedToExisting, "{}", rep.message);
    assert_eq!(fake.dl_hits(), hits);
    assert_eq!(active(&lib, EngineId::Polystrata), "0.1.66+2b4f42c5");
}

#[test]
fn a_build_that_was_put_in_the_library_by_hand_is_never_the_update_even_with_the_same_version() {
    for mode in ["hardlinked", "referenced"] {
        let (_t, lib, fake) = setup();
        // a hand-made folder with the name and version the update would install, no manifest and no update record
        let by_hand = lib.build_dir(EngineId::Basalt, "v0.7.2-cuda13");
        let old = lib.build_dir(EngineId::Basalt, "v0.6.2-cuda13");
        std::fs::create_dir_all(by_hand.join("src").join("bin")).unwrap();
        std::fs::write(by_hand.join("src").join("bin").join("basalt.exe"), engine_exe()).unwrap();
        std::fs::write(by_hand.join("MINE.txt"), "mine").unwrap();
        write_engine_json_mode(&by_hand, "basalt", "v0.7.2", mode, "src/bin/basalt.exe", "src/bin", serde_json::json!({}));
        plinth_engines::active::write(&lib, EngineId::Basalt, "v0.6.2-cuda13", None, "test").unwrap();
        assert!(old.is_dir());
        fake.publish(BASALT, "v0.7.2", vec![basalt_zip("v0.7.2", 2)]);
        let u = fake.updater_with_converter(&lib, "v0.7.2");
        let rep = u.update(EngineId::Basalt, &UpdateOptions::default(), &NoProgress).unwrap();
        assert_eq!(rep.outcome, UpdateOutcome::Failed, "{mode}: {}", rep.message);
        assert!(rep.message.contains("by hand"), "{mode}: {}", rep.message);
        assert_eq!(fake.dl_hits(), 0, "{mode}: nothing is downloaded for a target that cannot be used");
        // neither used nor touched
        assert_eq!(active(&lib, EngineId::Basalt), "v0.6.2", "{mode}");
        assert_eq!(std::fs::read_to_string(by_hand.join("MINE.txt")).unwrap(), "mine", "{mode}");
        assert!(!by_hand.join(plinth_engines::build_manifest::MANIFEST_FILE).exists(), "{mode}");
        assert_eq!(dirs(&lib, EngineId::Basalt), ["v0.6.2-cuda13", "v0.7.2-cuda13"], "{mode}");
    }
}

#[test]
fn basalt_011_to_012_keeps_qwen35moe_on_the_old_build_and_rollback_restores_it() {
    let (t, lib, fake) = setup();
    update_basalt_to(&fake, &lib, "v0.11.0");
    assert_eq!(active(&lib, EngineId::Basalt), "v0.11.0");

    let qwen_path = library_model(&lib, "qwen35moe.gguf", "qwen35moe");
    let qwen = model_of(qwen_path, "qwen35moe");
    fake.publish(BASALT, "v0.12.0", vec![basalt_zip("v0.12.0", 2)]);
    let u = fake.updater_with_converter(&lib, "v0.12.0");
    let check = u.check(EngineId::Basalt, true);
    assert!(check.update_available, "{check:?}");
    let d = check.derived.expect("the Qwen3.6 model is reported before the update");
    assert_eq!(d.status, CompatStatus::CannotRun, "{}", d.detail);
    assert_eq!(d.reason.as_deref(), Some("qwen35moe"));
    assert!(d.detail.contains("qwen35moe") && d.detail.contains("-DBASALT_MODELS=qwen35moe") && d.detail.contains("v0.11.0"), "{}", d.detail);

    let rep = u.update(EngineId::Basalt, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}", rep.message);
    assert_eq!(active(&lib, EngineId::Basalt), "v0.12.0");
    let after = rep.derived.as_ref().expect("the update reports the model result");
    assert_eq!(after.status, CompatStatus::CannotRun);
    assert_eq!(after.reason.as_deref(), Some("qwen35moe"));
    let builds = engine_build::installed_builds(&lib, EngineId::Basalt);
    assert_eq!(builds[0].build.version, "v0.12.0");
    assert!(engine_build::is_official_release_build(&builds[0].root));
    assert!(!plinth_engines::basalt::official_release_without_qwen35moe(&builds[1]), "the older build still runs qwen35moe");

    let ad = plinth_engines::basalt::BasaltAdapter::new(lib.clone());
    let hw = blackwell();
    // The model stays on v0.11.0 and says why; the other model uses v0.12.0.
    let (chosen, why) = ad.pick_build_for(&LaunchOptions::default(), &qwen).unwrap();
    assert_eq!(chosen.build.version, "v0.11.0");
    let why = why.expect("the reason for keeping the old build is shown");
    assert!(why.contains("v0.12.0") && why.contains("qwen35moe") && why.contains("-DBASALT_MODELS=qwen35moe"), "{why}");
    let probe = ad.probe_model(&qwen, &hw);
    assert_ne!(probe.level, SupportLevel::Unsupported, "{:?}", probe.reasons);
    assert!(probe.warnings.iter().any(|w| w.contains("keeps using Basalt v0.11.0") && w.contains("-DBASALT_MODELS=qwen35moe")), "{:?}", probe.warnings);
    // An explicit choice of the official v0.12.0 build is refused with the same explanation.
    let mut explicit = LaunchOptions::default();
    explicit.build = Some(builds[0].build.clone());
    let err = ad.pick_build_for(&explicit, &qwen).unwrap_err().to_string();
    assert!(err.contains("v0.12.0") && err.contains("qwen35moe") && err.contains("-DBASALT_MODELS=qwen35moe"), "{err}");

    let other_path = t.path().join("qwen4.gguf");
    std::fs::write(&other_path, tiny_gguf_bytes("qwen4exp")).unwrap();
    let other = model_of(other_path, "qwen4exp");
    let (chosen, why) = ad.pick_build_for(&LaunchOptions::default(), &other).unwrap();
    assert_eq!(chosen.build.version, "v0.12.0");
    assert!(why.is_none(), "{why:?}");
    let other_probe = ad.probe_model(&other, &hw);
    assert_ne!(other_probe.level, SupportLevel::Unsupported, "{:?}", other_probe.reasons);
    assert!(!other_probe.warnings.iter().any(|w| w.contains("qwen35moe")), "{:?}", other_probe.warnings);

    let back = u.rollback(EngineId::Basalt, false).unwrap();
    assert_eq!(back.to, "v0.11.0");
    assert_eq!(active(&lib, EngineId::Basalt), "v0.11.0");
}

#[test]
fn basalt_011_to_012_for_other_models_reports_no_qwen35moe_refusal() {
    let (_t, lib, fake) = setup();
    update_basalt_to(&fake, &lib, "v0.11.0");
    // A model of another architecture in the library must not be mistaken for qwen35moe.
    let other_path = library_model(&lib, "qwen4.gguf", "qwen4exp");
    let other = model_of(other_path, "qwen4exp");
    fake.publish(BASALT, "v0.12.0", vec![basalt_zip("v0.12.0", 2)]);
    let u = fake.updater_with_converter(&lib, "v0.12.0");
    let check = u.check(EngineId::Basalt, true);
    let d = check.derived.as_ref().expect("the derived report is present");
    assert_ne!(d.status, CompatStatus::CannotRun, "{}", d.detail);
    assert!(d.reason.is_none());
    assert!(!d.detail.contains("qwen35moe"), "{}", d.detail);
    let rep = u.update(EngineId::Basalt, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}", rep.message);
    assert_eq!(active(&lib, EngineId::Basalt), "v0.12.0");
    let ad = plinth_engines::basalt::BasaltAdapter::new(lib.clone());
    let probe = ad.probe_model(&other, &blackwell());
    assert_ne!(probe.level, SupportLevel::Unsupported, "{:?}", probe.reasons);
    let (chosen, why) = ad.pick_build_for(&LaunchOptions::default(), &other).unwrap();
    assert_eq!(chosen.build.version, "v0.12.0");
    assert!(why.is_none(), "{why:?}");
}

#[test]
fn a_self_built_basalt_012_with_qwen35moe_is_not_blocked_while_an_official_release_is() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib-self"));
    install_self_built_basalt(&lib, "v0.12.0");
    let qwen_path = library_model(&lib, "qwen35moe.gguf", "qwen35moe");
    let qwen = model_of(qwen_path, "qwen35moe");
    let ad = plinth_engines::basalt::BasaltAdapter::new(lib.clone());
    let hw = blackwell();
    let probe = ad.probe_model(&qwen, &hw);
    assert_ne!(probe.level, SupportLevel::Unsupported, "self-built builds are not blocked: {:?}", probe.reasons);
    assert!(!probe.warnings.iter().any(|w| w.contains("no longer include")), "{:?}", probe.warnings);
    let (chosen, why) = ad.pick_build_for(&LaunchOptions::default(), &qwen).unwrap();
    assert_eq!(chosen.build.version, "v0.12.0");
    assert!(why.is_none(), "{why:?}");

    let pack_path = t.path().join("native.basalt");
    let pack_bytes = native_pack_with_arch("qwen35moe");
    std::fs::write(&pack_path, &pack_bytes).unwrap();
    let native = ModelFiles {
        name: "native.basalt".into(),
        shards: vec![pack_path],
        total_bytes: pack_bytes.len() as u64,
        facts: plinth_engines::gguf::GgufFacts { architecture: Some("qwen35moe".into()), ..Default::default() },
        companions: vec![],
    };
    let plan = ad.plan(&native, &LaunchOptions::default()).expect("a self-built qwen35moe build plans a native pack");
    assert_eq!(plan.build.build.version, "v0.12.0");

    // The same version from an official release archive is refused with the explanation.
    let official = Library::new(t.path().join("lib-official"));
    install_self_built_basalt(&official, "v0.12.0");
    let build = &engine_build::installed_builds(&official, EngineId::Basalt)[0];
    engine_build::mark_official_release(&build.root).unwrap();
    let official_ad = plinth_engines::basalt::BasaltAdapter::new(official.clone());
    let refused = official_ad.probe_model(&qwen, &hw);
    assert_eq!(refused.level, SupportLevel::Unsupported);
    assert!(refused.reasons[0].contains("qwen35moe") && refused.reasons[0].contains("-DBASALT_MODELS=qwen35moe"), "{:?}", refused.reasons);
    let err = official_ad.pick_build_for(&LaunchOptions::default(), &qwen).unwrap_err().to_string();
    assert!(err.contains("qwen35moe") && err.contains("-DBASALT_MODELS=qwen35moe"), "{err}");
    let err = official_ad.plan(&native, &LaunchOptions::default()).unwrap_err().to_string();
    assert!(err.contains("qwen35moe") && err.contains("-DBASALT_MODELS=qwen35moe"), "{err}");
    let other_path = t.path().join("other.gguf");
    std::fs::write(&other_path, tiny_gguf_bytes("qwen4exp")).unwrap();
    let other = model_of(other_path, "qwen4exp");
    let other_probe = official_ad.probe_model(&other, &hw);
    assert_ne!(other_probe.level, SupportLevel::Unsupported, "other models stay offered: {:?}", other_probe.reasons);
}

// ---- rollback: which earlier builds may be started again ---------------------------------------

/// The refusal of a rollback as its code, the build it is about and the reason. `active_now` is the build that has to stay active.
fn rollback_refusal(u: &Updater, lib: &Library, active_now: &str, what: &str) -> (plinth_core::msg::Code, String, String) {
    match u.rollback(EngineId::Polystrata, false) {
        Err(plinth_engines::Error::Refused { code, message, params }) => {
            assert_eq!(active(lib, EngineId::Polystrata), active_now, "{what}: nothing was switched");
            (code, params["build"].as_str().unwrap_or("").to_string(), format!("{message} | {}", params["why"].as_str().unwrap_or("")))
        }
        other => panic!("{what}: the rollback must be refused with a code, got {other:?}"),
    }
}

#[test]
fn a_rollback_refuses_an_earlier_build_that_has_a_manifest_it_cannot_use() {
    use plinth_core::msg::Code;
    type Tamper = fn(&Path);
    let tampers: [(&str, Tamper, &str); 4] = [
        ("not JSON", |d| std::fs::write(d.join(plinth_engines::build_manifest::MANIFEST_FILE), b"{not json").unwrap(), "not valid JSON"),
        (
            "another schema",
            |d| {
                let p = d.join(plinth_engines::build_manifest::MANIFEST_FILE);
                let mut v: serde_json::Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
                v["schema"] = serde_json::json!(2);
                std::fs::write(&p, serde_json::to_vec(&v).unwrap()).unwrap();
            },
            "schema 2",
        ),
        ("a file changed", |d| std::fs::write(d.join("strata-vision.exe"), b"not the engine").unwrap(), "strata-vision.exe was changed"),
        (
            "a manifest of another build",
            |d| {
                let p = d.join(plinth_engines::build_manifest::MANIFEST_FILE);
                let mut v: serde_json::Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
                v["version"] = serde_json::json!("v9.9.9");
                std::fs::write(&p, serde_json::to_vec(&v).unwrap()).unwrap();
            },
            "its manifest is for version v9.9.9",
        ),
    ];
    for (what, tamper, why) in tampers {
        let (_t, lib, fake) = setup();
        let (u, new) = poly_updated_and_back(&lib, &fake);
        let record = engine_build::install_record(&new).expect("the update wrote an install record");
        assert_eq!(record.manifest, Some(true), "{what}: the update's record says it wrote the manifest");
        tamper(&new);
        let (code, build, text) = rollback_refusal(&u, &lib, "0.1.66", what);
        assert_eq!(code, Code::RollbackBuildUntrusted, "{what}");
        assert_eq!(build, "0.1.66+2b4f42c5", "{what}");
        assert!(text.contains(why), "{what}: {text}");
        assert!(text.contains("not what Plinth installed"), "{what}: {text}");
    }
}

#[test]
fn a_rollback_refuses_a_missing_manifest_on_a_record_that_says_one_was_written() {
    use plinth_core::msg::Code;
    let (_t, lib, fake) = setup();
    let (u, new) = poly_updated_and_back(&lib, &fake);
    let record = engine_build::install_record(&new).expect("the update wrote an install record");
    assert_eq!(record.manifest, Some(true), "every update writes the field that says the manifest was written");
    std::fs::remove_file(new.join(plinth_engines::build_manifest::MANIFEST_FILE)).unwrap();
    let (code, build, text) = rollback_refusal(&u, &lib, "0.1.66", "missing manifest");
    assert_eq!(code, Code::RollbackBuildUntrusted, "{text}");
    assert_eq!(build, "0.1.66+2b4f42c5");
    assert!(text.contains("its install record says an install manifest was written, and the folder has none"), "{text}");
}

#[test]
fn a_rollback_to_a_build_installed_before_manifests_existed_is_the_one_legacy_path() {
    let (_t, lib, fake) = setup();
    publish_poly(&fake, "v0.2.20-poly.13", "2b4f42c548a8bd87");
    let u = fake.updater(&lib);
    let rep = u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}", rep.message);
    let old = lib.build_dir(EngineId::Polystrata, "0.1.66-cuda13");
    assert!(!old.join(plinth_engines::build_manifest::MANIFEST_FILE).exists(), "the stand-in old build predates manifests");
    assert!(plinth_engines::build_manifest::installed_before_manifests(&old).is_ok(), "an old record without the field is the legacy path");
    let back = u.rollback(EngineId::Polystrata, false).unwrap();
    assert_eq!(back.to, "0.1.66");
    // the new build it left behind has a manifest, and a rollback to it would be checked against it
    let new = lib.build_dir(EngineId::Polystrata, POLY_NEW_DIR);
    assert!(plinth_engines::build_manifest::verify(&new).is_ok());
    std::fs::write(new.join("strata-vision.exe"), b"tampered").unwrap();
    let (code, build, text) = rollback_refusal(&u, &lib, "0.1.66", "round trip");
    assert_eq!((code, build.as_str()), (plinth_core::msg::Code::RollbackBuildUntrusted, "0.1.66+2b4f42c5"), "{text}");
    assert!(text.contains("strata-vision.exe was changed"), "{text}");
}

/// An update with the stand-in PolyStrata release, after which a rollback goes to the old build; its install record is then
/// rewritten to `created_at` in the shape a build from before the manifest field has (no `manifest`).
fn poly_update_then_rewrite_old_record(lib: &Library, fake: &Fake, created_at: &str) -> Updater {
    publish_poly(fake, "v0.2.20-poly.13", "2b4f42c548a8bd87");
    let u = fake.updater(lib);
    let rep = u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}", rep.message);
    let old = lib.build_dir(EngineId::Polystrata, "0.1.66-cuda13");
    write_engine_json_at(&old, "polystrata", "0.1.66", "downloaded", "strata-poly.exe", "", serde_json::json!({}), created_at, None);
    u
}

#[test]
fn a_rollback_refuses_an_install_record_without_a_valid_rfc3339_time() {
    use plinth_core::msg::Code;
    for bad in ["", " ", "not a time", "2026-12-07", "2026-12-07T05:15"] {
        let (_t, lib, fake) = setup();
        let u = poly_update_then_rewrite_old_record(&lib, &fake, bad);
        let (code, build, text) = rollback_refusal(&u, &lib, "0.1.66+2b4f42c5", bad);
        assert_eq!(code, Code::RollbackBuildUntrusted, "{bad:?}");
        assert_eq!(build, "0.1.66", "{bad:?}");
        assert!(text.contains("the install record time is not a valid RFC 3339 time"), "{bad:?}: {text}");
    }
}

#[test]
fn a_rollback_compares_the_install_time_and_refuses_a_record_from_after_the_manifest_feature() {
    use plinth_core::msg::Code;
    // one minute before the commit that added manifests is an old install; so is the same moment written with its own offset
    for before in ["2026-12-07T05:14:49Z", "2026-12-07T13:14:49+08:00", "2026-12-07T05:14:49.500Z"] {
        let (_t, lib, fake) = setup();
        let u = poly_update_then_rewrite_old_record(&lib, &fake, before);
        assert_eq!(u.rollback(EngineId::Polystrata, false).unwrap().to, "0.1.66", "{before}");
    }
    // the moment the feature landed and after it: refused
    for after in [plinth_engines::build_manifest::MANIFEST_SINCE, "2026-12-07T05:15:50Z", "2026-12-07T13:15:49+08:00"] {
        let (_t, lib, fake) = setup();
        let u = poly_update_then_rewrite_old_record(&lib, &fake, after);
        let (code, build, text) = rollback_refusal(&u, &lib, "0.1.66+2b4f42c5", after);
        assert_eq!((code, build.as_str()), (Code::RollbackBuildUntrusted, "0.1.66"), "{after}: {text}");
        assert!(text.contains("is not before the manifest feature"), "{after}: {text}");
    }
}

#[test]
fn a_rollback_refuses_a_record_that_says_a_manifest_was_written_whatever_its_time() {
    use plinth_core::msg::Code;
    // the field is decided first: an old, valid time does not make a record that claims a manifest an old install
    let (_t, lib, fake) = setup();
    publish_poly(&fake, "v0.2.20-poly.13", "2b4f42c548a8bd87");
    let u = fake.updater(&lib);
    u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
    let old = lib.build_dir(EngineId::Polystrata, "0.1.66-cuda13");
    write_engine_json_at(&old, "polystrata", "0.1.66", "downloaded", "strata-poly.exe", "", serde_json::json!({}), "2026-01-01T00:00:00.000Z", Some(true));
    let (code, build, text) = rollback_refusal(&u, &lib, "0.1.66+2b4f42c5", "field without manifest");
    assert_eq!((code, build.as_str()), (Code::RollbackBuildUntrusted, "0.1.66"), "{text}");
    assert!(text.contains("its install record says an install manifest was written, and the folder has none"), "{text}");
}

#[test]
fn consecutive_basalt_releases_require_no_client_pins() {
    let (_tmp, lib, fake) = setup();
    for tag in ["v1.8.4", "v1.9.0", "v1.9.1"] {
        let marker = if tag == "v1.9.1" { "incompatible" } else { tag };
        fake.publish(BASALT, tag, vec![basalt_zip(tag, 2), converter_zip(tag, marker, None)]);
        let u = fake.updater(&lib);
        assert!(u.check(EngineId::Basalt, true).update_available);
        let r = u.update(EngineId::Basalt, &UpdateOptions::default(), &NoProgress).unwrap();
        if marker == tag {
            assert_eq!(r.outcome, UpdateOutcome::Updated, "{}", r.message);
            assert_eq!(active(&lib, EngineId::Basalt), tag);
        } else {
            assert_eq!(r.outcome, UpdateOutcome::Failed);
            assert_eq!(active(&lib, EngineId::Basalt), "v1.9.0");
        }
    }
}

#[test]
fn consecutive_polystrata_releases_compare_release_not_internal_version() {
    let (_tmp, lib, fake) = setup();
    for (tag, src) in [("v0.3.22-poly.20","9abcdef012345678"), ("v0.3.22-poly.21","8abcdef012345678")] {
        publish_poly(&fake, tag, src);
        // Each stand-in release gets its own paired-Control test pin; production releases are pinned in assets.rs.
        let u = fake.updater(&lib);
        assert!(u.check(EngineId::Polystrata, true).update_available);
        let r = u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
        assert_eq!(r.outcome, UpdateOutcome::Updated, "{}", r.message);
        assert!(!u.check(EngineId::Polystrata, false).update_available);
    }
}

#[test]
fn basalt_ada_checks_its_own_repository_and_updates_in_its_own_folder() {
    let (_t, lib, fake) = setup();
    install_old_ada(&lib);
    let before_official = dirs(&lib, EngineId::Basalt);
    fake.publish(BASALT_ADA, "v0.12.0-ada.2", vec![ada_zip("v0.12.0-ada.2")]);
    let u = fake.updater(&lib);
    let i = u.check(EngineId::BasaltAda, true);
    assert!(i.update_available, "{i:?}");
    assert_eq!(i.latest_version.as_deref(), Some("v0.12.0-ada.2"));
    assert_eq!(i.installed_version.as_deref(), Some("v0.11.0-ada.1"));
    assert_eq!(i.checksum_trust, Some(ChecksumTrust::GithubOfficial), "the Ada archive checksum must come from the GitHub API");
    assert!(i.sha256_published && i.other_gpus.is_some());
    assert_eq!(fake.dl_hits(), 0, "a check downloads nothing");
    let official = u.check(EngineId::Basalt, true);
    assert!(!official.update_available && official.problem.is_some(), "{official:?}");

    let rep = u.update(EngineId::BasaltAda, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}: {:?}", rep.message, rep.failed_step);
    assert_eq!(active(&lib, EngineId::BasaltAda), "v0.12.0-ada.2");
    assert_eq!(dirs(&lib, EngineId::Basalt), before_official, "official Basalt folder is untouched");
    assert!(!lib.engines_dir(EngineId::Basalt).join("v0.12.0-ada.2-cuda13").exists(), "the Ada package never lands in engines/basalt");
    assert_eq!(dirs(&lib, EngineId::BasaltAda), ["v0.11.0-ada.1-cuda13", "v0.12.0-ada.2-cuda13"]);
    let b = engine_build::installed_builds(&lib, EngineId::BasaltAda)[0].clone();
    assert_eq!(b.build.engine, EngineId::BasaltAda);
    assert_eq!(b.components["converter_dir"], b.root.join("converter"));
    assert!(b.root.join("converter").join("convert.py").is_file());
    assert!(b.root.join("converter").join(plinth_engines::basalt::mtp::DRAFT_VOCAB_TXT).is_file());
    assert_eq!(std::fs::read_to_string(b.components["runtime_dir"].join("cudart64_13.dll")).unwrap(), "cuda");
    let manifest = match plinth_engines::build_manifest::read(&b.root) { plinth_engines::build_manifest::ManifestState::Present(m) => m, other => panic!("{other:?}") };
    assert_eq!(manifest.upstream.repo, BASALT_ADA);
    assert_eq!(manifest.upstream.trust, ChecksumTrust::GithubOfficial);
    assert_eq!(read_record(&b.root).unwrap().release_tag, "v0.12.0-ada.2");
    assert_eq!(u.rollback(EngineId::BasaltAda, false).unwrap().to, "v0.11.0-ada.1");
    assert_eq!(active(&lib, EngineId::BasaltAda), "v0.11.0-ada.1");
}

#[test]
fn a_basalt_ada_package_with_the_wrong_checksum_is_refused_and_nothing_is_switched() {
    let (_t, lib, fake) = setup();
    install_old_ada(&lib);
    let before_official = dirs(&lib, EngineId::Basalt);
    fake.publish(BASALT_ADA, "v0.12.0-ada.2", vec![ada_zip("v0.12.0-ada.2")]);
    fake.st.lock().unwrap().corrupt = true;
    let u = fake.updater(&lib);
    let rep = u.update(EngineId::BasaltAda, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Failed, "{}", rep.message);
    assert_eq!(rep.failed_step.as_deref(), Some("download"));
    assert!(rep.message.contains("checksum") || rep.message.contains("damaged"), "{}", rep.message);
    assert_eq!(active(&lib, EngineId::BasaltAda), "v0.11.0-ada.1");
    assert_eq!(dirs(&lib, EngineId::BasaltAda), ["v0.11.0-ada.1-cuda13"], "no switched build and no staging folder");
    assert!(!lib.downloads_dir().join("basalt-v0.12.0-ada.2-windows-x64.zip").exists(), "the damaged archive is removed");
    assert_eq!(dirs(&lib, EngineId::Basalt), before_official, "official Basalt is unchanged");
}

#[test]
fn a_basalt_ada_release_without_an_api_checksum_is_not_offered_or_downloaded() {
    let (_t, lib, fake) = setup();
    install_old_ada(&lib);
    fake.publish(BASALT_ADA, "v0.12.0-ada.2", vec![ada_zip("v0.12.0-ada.2")]);
    fake.st.lock().unwrap().omit_digest = true;
    let u = fake.updater(&lib);
    let i = u.check(EngineId::BasaltAda, true);
    assert!(!i.update_available);
    assert!(i.problem.as_deref().is_some_and(|p| p.contains("checksum") || p.contains("official API") || p.contains("GitHub")), "{i:?}");
    let rep = u.update(EngineId::BasaltAda, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Failed);
    assert_eq!(rep.failed_step.as_deref(), Some("lookup"));
    assert_eq!(fake.dl_hits(), 0, "no package is downloaded without the API checksum");
    assert_eq!(dirs(&lib, EngineId::BasaltAda), ["v0.11.0-ada.1-cuda13"]);
}

/// Opt-in, isolated live probe. Requires Python with converter dependencies and a working CUDA runtime on PATH.
/// No model or user library is opened. The previous build is the same disposable fixture as the offline tests.
#[test]
#[ignore = "downloads and executes upstream Basalt, requires PLINTH_PROBE_PYTHON"]
fn live_basalt_upgrade_and_rollback() {
    let (_tmp, lib, _fake) = setup();
    let old = lib.build_dir(EngineId::Basalt, "v0.6.2-cuda13");
    let python = std::env::var("PLINTH_PROBE_PYTHON").unwrap();
    write_engine_json(&old, "basalt", "v0.6.2", "src/bin/basalt.exe", "src/bin", serde_json::json!({
        "runtime_dir": "root:runtime", "converter_dir": "root:converter", "python": python
    }));
    std::fs::remove_file(old.join("runtime/cudart64_13.dll")).unwrap();
    let mut u = Updater::new(lib.clone(), &[], None).unwrap();
    if std::env::var_os("PLINTH_PROBE_USE_GH").is_some() {
        let output = std::process::Command::new("gh").args(["auth","token","--hostname","github.com"]).output().unwrap();
        assert!(output.status.success());
        let client = GithubClient::new(&lib, &[], None).unwrap().with_token(Some(String::from_utf8(output.stdout).unwrap().trim().into()));
        u = u.with_github(client);
    }
    let r = u.update(EngineId::Basalt, &UpdateOptions::default(), &NoProgress).unwrap();
    eprintln!("{} {:?}", r.message, r.smoke);
    assert_eq!(r.outcome, UpdateOutcome::Updated);
    let current = engine_build::installed_builds(&lib, EngineId::Basalt).remove(0);
    plinth_engines::build_manifest::verify(&current.root).unwrap();
    plinth_engines::basalt::BasaltAdapter::new(lib.clone()).pack_inputs(&current).unwrap();
    u.rollback(EngineId::Basalt, false).unwrap();
    assert_eq!(active(&lib, EngineId::Basalt), "v0.6.2");
}

#[test]
fn consecutive_strata_releases_check_the_feed_and_switch_only_after_startup() {
    let (_tmp, lib, fake) = setup();
    let old = lib.build_dir(EngineId::Strata, "0.1.77-cuda13");
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join("strata-q4-lite.exe"), engine_exe()).unwrap();
    write_engine_json(&old, "strata", "0.1.77", "strata-q4-lite.exe", "", serde_json::json!({}));
    let u = fake.updater(&lib);
    for version in ["0.3.90", "0.3.91"] {
        let exe = engine_exe();
        let names = ["strata.exe","strata-q4-lite.exe"];
        let receipt = serde_json::json!({"version":version,"backend":"cuda13","files":names.map(|path| serde_json::json!({"path":path,"bytes":exe.len(),"sha256":sha(&exe)}))});
        let mut archive = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(),flate2::Compression::fast()));
        for (name, bytes) in [(names[0],exe.clone()),(names[1],exe.clone()),("engine-component.json",receipt.to_string().into_bytes()),("version.txt",version.as_bytes().to_vec())] {
            let mut h = tar::Header::new_gnu();
            h.set_size(bytes.len() as u64);
            h.set_mode(0o755);
            h.set_cksum();
            archive.append_data(&mut h,name,&bytes[..]).unwrap();
        }
        let engine = archive.into_inner().unwrap().finish().unwrap();
        let control = zip_of(&[("python/python.exe",exe),("serve/server.py",vec![]),("tools/qwen4_split_gguf.py",vec![]),("tools/iq_pack.py",vec![]),("tools/strata_tokenizer.py",vec![]),("BUNDLE.json",b"{}".to_vec())]);
        let name = format!("strata-q4-lite-{version}-windows-x86_64-cuda-cuda13.tar.gz");
        let ctl = "strata-control-0.1.77-windows-x86_64.zip".to_string();
        let pkg = |n:&str, bytes:&[u8]| serde_json::json!({"shape":"q4_lite","platform":"windows-x86_64","url":n,"sha256":sha(bytes),"size":bytes.len(),"version":version});
        let feed = serde_json::json!({"shape_engines":{"packages":[pkg(&name,&engine)]},"control":{"packages":[pkg(&ctl,&control)]}});
        fake.publish("Niko1221/Strata", &format!("v{version}"), vec![(name,engine),(ctl,control),("strata-feed.json".into(),feed.to_string().into_bytes()),("make_profile.py".into(),format!("# {version}").into_bytes())]);
        let i = u.check(EngineId::Strata,true);
        assert!(i.update_available, "{i:?}");
        let r = u.update(EngineId::Strata, &UpdateOptions::default(), &NoProgress).unwrap();
        assert_eq!(r.outcome, UpdateOutcome::Updated, "{}", r.message);
        assert_eq!(active(&lib, EngineId::Strata),version);
        let build = &engine_build::installed_builds(&lib, EngineId::Strata)[0];
        assert_eq!(std::fs::read_to_string(build.components["control_dir"].join("tools/make_profile.py")).unwrap(), format!("# {version}"));
    }
    let builds = engine_build::installed_builds(&lib, EngineId::Strata);
    let prev = builds.iter().find(|b| b.build.version == "0.3.90").unwrap();
    assert_ne!(builds[0].components["control_dir"], prev.components["control_dir"]);
    let caps = prev.root.join("plinth-caps.json");
    let mut stale: serde_json::Value = serde_json::from_slice(&std::fs::read(&caps).unwrap()).unwrap();
    stale["key"]["exe_sha256"] = serde_json::json!("00".repeat(32));
    std::fs::write(&caps, stale.to_string()).unwrap();
    u.rollback(EngineId::Strata, false).unwrap();
    let restored = &engine_build::installed_builds(&lib, EngineId::Strata)[0];
    assert_eq!(restored.build.version, "0.3.90");
    assert_eq!(std::fs::read_to_string(restored.components["control_dir"].join("tools/make_profile.py")).unwrap(), "# 0.3.90");
    let record: serde_json::Value = serde_json::from_slice(&std::fs::read(caps).unwrap()).unwrap();
    assert_eq!(record["key"]["exe_sha256"], sha(&engine_exe()));
    let next_caps = builds[0].root.join("plinth-caps.json");
    std::fs::write(&next_caps, "{}").unwrap();
    let r = u.update(EngineId::Strata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(r.outcome, UpdateOutcome::SwitchedToExisting, "{}", r.message);
    let record: serde_json::Value = serde_json::from_slice(&std::fs::read(next_caps).unwrap()).unwrap();
    assert_eq!(record["key"]["exe_sha256"], sha(&engine_exe()));
}
