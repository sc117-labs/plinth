//! Issue #854: a PolyStrata update target is the engine plus the Control source of the same verified release pair.
//! The old `461eeedf` pin and engine-only target must not come back.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use plinth_engines::assets;
use plinth_engines::install::Component;
use plinth_engines::platform::HostPlatform;
use plinth_engines::update::github::GithubClient;
use plinth_engines::update::{ChecksumTrust, Updater};
use plinth_engines::{Backend, EngineId, Library};

fn serve_latest(tag: &str, asset_name: &str, size: u64, sha: &str) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen2 = seen.clone();
    let body = serde_json::json!({
        "tag_name": tag, "name": tag,
        "html_url": format!("https://github.com/simplexai-labs/PolyStrata/releases/tag/{tag}"),
        "published_at": "2027-01-01T12:51:03Z", "body": "release", "prerelease": false,
        "assets": [{
            "name": asset_name, "size": size, "digest": format!("sha256:{sha}"),
            "browser_download_url": format!("https://github.com/simplexai-labs/PolyStrata/releases/download/{tag}/{asset_name}"),
        }],
    })
    .to_string();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request = String::new();
            let mut line = String::new();
            loop {
                line.clear();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    break;
                }
                request.push_str(&line);
                if line == "\r\n" || line == "\n" {
                    break;
                }
            }
            let path = request.split_whitespace().nth(1).unwrap_or("").to_string();
            seen2.lock().unwrap().push(path.clone());
            let (status, out) = if path.ends_with("/repos/simplexai-labs/PolyStrata/releases/latest") {
                ("200 OK", body.clone())
            } else {
                ("404 Not Found", String::new())
            };
            let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{out}", out.len());
        }
    });
    (format!("http://{addr}"), seen)
}

#[test]
fn issue_854_control_pin_and_component_id_are_not_the_old_461eeedf() {
    assert_ne!(assets::POLY_CONTROL_COMMIT, "461eeedf3863208539302fe731624cfc2dbfd16e", "the Control pin moved off 461eeedf");
    assert_ne!(Component::PolyControl.id(), "polystrata-control-461eeedf", "the old component id cannot keep the old folder");
    assert!(assets::POLY_CONTROL.name.contains(assets::POLY_CONTROL_COMMIT));
    assert_ne!(
        assets::POLY_CONTROL.sha256,
        "832538d8f8a5716c7d7e37bcc245e351c135cce98b5b186f78bede6712a12d52",
        "the pinned Control archive is the new source zip, not the old one"
    );
    assert!(assets::POLY_CONTROL.size > 0 && assets::POLY_CONTROL.url.contains(assets::POLY_CONTROL_COMMIT));
}

#[test]
fn issue_854_update_target_includes_the_release_paired_control() {
    let tag = "v0.2.20-poly.20";
    let pkg = assets::poly_package_for(Backend::Cuda13, HostPlatform::host()).unwrap();
    let (base, seen) = serve_latest(tag, pkg.asset.name, pkg.asset.size, pkg.asset.sha256);
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path());
    let gh = GithubClient::new(&lib, &[], None).unwrap().with_bases(&base, &base).with_token(None);
    let u = Updater::new(lib, &[], None).unwrap().with_github(gh);
    let target = u.resolve_target(EngineId::Polystrata, None, true).unwrap();
    assert_eq!(target.release_tag, tag);
    assert_eq!(target.backend, Backend::Cuda13);
    let ctl = target.files.iter().find(|f| f.name.starts_with("polystrata-control-")).expect("the update target must include the release pair's Control source");
    assert_eq!(ctl.name, assets::POLY_CONTROL.name);
    assert_eq!(ctl.sha256.as_deref(), Some(assets::POLY_CONTROL.sha256));
    assert_eq!((ctl.size, ctl.trust), (assets::POLY_CONTROL.size, ChecksumTrust::Pinned));
    assert!(seen.lock().unwrap().iter().any(|p| p.ends_with("/releases/latest")));
}
