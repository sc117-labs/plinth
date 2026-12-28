//! A cloud service behind HTTPS. The server and its certificate live in the memory of the test: a new key each time, trusted only by
//! the client of that one server, and neither a file nor the certificates of the system are touched.

use super::*;
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use std::io::{Read, Write};

enum Name {
    /// `127.0.0.1`
    Ip,
    /// `localhost`
    Localhost,
}

/// A certificate for one name that signs itself. Only its envelope is fixed; the key is new.
fn identity(name: Name) -> (reqwest::Certificate, Arc<rustls::ServerConfig>) {
    fn sequence(bytes: &[u8]) -> Vec<u8> {
        let n = u8::try_from(bytes.len()).unwrap();
        let mut out = vec![0x30];
        if n >= 128 {
            out.push(0x81);
        }
        out.push(n);
        out.extend_from_slice(bytes);
        out
    }
    plinth_runtime::download::remote::init_tls();
    let provider = rustls::crypto::CryptoProvider::get_default().unwrap().clone();
    // RFC 8410: the Ed25519 PKCS#8 header, then a seed of 32 bytes
    let mut pkcs8 = vec![0x30, 46, 2, 1, 0, 0x30, 5, 6, 3, 43, 101, 112, 4, 34, 4, 32];
    let start = pkcs8.len();
    pkcs8.resize(start + 32, 0);
    provider.secure_random.fill(&mut pkcs8[start..]).unwrap();
    let key = PrivatePkcs8KeyDer::from(pkcs8);
    let signing = rustls::crypto::ring::sign::any_eddsa_type(&key).unwrap();
    let algorithm = b"\x30\x05\x06\x03\x2b\x65\x70";
    let issuer = b"\x30\x0c\x31\x0a\x30\x08\x06\x03\x55\x04\x03\x0c\x01T";
    let validity = b"\x30\x20\x17\x0d200101000000Z\x18\x0f21000101000000Z";
    // X.509 v3, serial 1, one subjectAltName
    let mut body = vec![0xa0, 3, 2, 1, 2, 2, 1, 1];
    for part in [&algorithm[..], issuer, validity, issuer, signing.public_key().unwrap().as_ref()] {
        body.extend_from_slice(part);
    }
    let (tag, value): (u8, &[u8]) = match name {
        Name::Ip => (0x87, &[127, 0, 0, 1]),
        Name::Localhost => (0x82, b"localhost"),
    };
    let n = value.len() as u8;
    body.extend([0xa3, n + 15, 0x30, n + 13, 0x30, n + 11, 6, 3, 85, 29, 17, 4, n + 4, 0x30, n + 2, tag, n]);
    body.extend_from_slice(value);
    let mut signed = sequence(&body);
    let signature = signing.choose_scheme(&[rustls::SignatureScheme::ED25519]).unwrap().sign(&signed).unwrap();
    signed.extend_from_slice(algorithm);
    signed.extend([3, 65, 0]);
    signed.extend(signature);
    let der = sequence(&signed);
    let ca = reqwest::Certificate::from_der(&der).unwrap();
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![CertificateDer::from(der)], key.into())
        .unwrap();
    (ca, Arc::new(config))
}

/// A service that gives every request the same answer, or drops every connection before a word of TLS. It notes what it read.
struct Secure {
    port: u16,
    seen: Arc<Mutex<Vec<String>>>,
    connections: Arc<std::sync::atomic::AtomicUsize>,
}

impl Secure {
    fn new(config: Option<Arc<rustls::ServerConfig>>, answer: String) -> Secure {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let s = Secure { port: listener.local_addr().unwrap().port(), seen: Arc::default(), connections: Arc::default() };
        let (seen, connections) = (s.seen.clone(), s.connections.clone());
        std::thread::spawn(move || {
            for tcp in listener.incoming() {
                let tcp = tcp.unwrap();
                connections.fetch_add(1, SeqCst);
                let Some(config) = &config else { continue };
                let mut tls = rustls::StreamOwned::new(rustls::ServerConnection::new(config.clone()).unwrap(), tcp);
                let mut request = Vec::new();
                let whole = |bytes: &[u8]| {
                    let end = bytes.windows(4).position(|w| w == b"\r\n\r\n")? + 4;
                    let head = String::from_utf8_lossy(&bytes[..end]).to_ascii_lowercase();
                    let size = head.lines().find_map(|l| l.strip_prefix("content-length:")?.trim().parse::<usize>().ok()).unwrap_or(0);
                    (bytes.len() >= end + size).then_some(())
                };
                while whole(&request).is_none() {
                    let mut part = [0; 65536];
                    match tls.read(&mut part) {
                        Ok(n) if n > 0 => request.extend_from_slice(&part[..n]),
                        _ => break,
                    }
                }
                if whole(&request).is_some() {
                    seen.lock().unwrap().push(String::from_utf8(request).unwrap());
                    let _ = tls.write_all(answer.as_bytes()).and_then(|()| tls.flush());
                    tls.conn.send_close_notify();
                    let _ = tls.flush();
                }
            }
        });
        s
    }

    fn trusted(&self, ca: &reqwest::Certificate) {
        TRUSTED.lock().unwrap().insert(self.port, ca.clone());
    }

    fn requests(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }
}

fn stream(events: &[Value]) -> String {
    let body: String = events.iter().map(|e| format!("data: {e}\n\n")).collect();
    format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{body}data: [DONE]\n\n")
}

async fn one_turn(rig: &mut Rig, content: &str) -> (ConversationId, Value) {
    let (id, version) = rig.create(pick(None)).await;
    let t = rig.send(id, None, version, content).await;
    (id, rig.done(&t["request"]).await)
}

/// Every byte arrives as it was written, on both ways, and once.
#[tokio::test]
async fn a_long_message_arrives_whole_over_https_and_the_answer_is_saved_as_it_came() {
    let mut rig = rig();
    let (ca, config) = identity(Name::Ip);
    // what the diagnostics would blank out belongs to the user here
    let answer = "help@example.invalid C:\\Users\\Example\\notes.txt\r\nend\n";
    let server = Secure::new(Some(config), stream(&[json!({ "choices": [{ "delta": { "content": answer }, "finish_reason": "stop" }] })]));
    server.trusted(&ca);
    rig.use_service(format!("https://127.0.0.1:{}/team/甲/v1/", server.port));
    let question = format!("  first\r\n\n\"quoted\"\\n\rlone\n{}the end  \n", "中文😼".repeat(12_000));
    let (id, done) = one_turn(&mut rig, &question).await;
    assert_eq!((&done["status"], &done["error"]), (&json!("done"), &Value::Null));
    assert_eq!(rig.thread(id).await[1]["content"], answer);
    let requests = server.requests();
    let (head, body) = requests[0].split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("POST /team/%E7%94%B2/v1/chat/completions HTTP/1.1") && head.contains(&format!("Bearer {KEY}")), "{head}");
    assert_eq!(serde_json::from_str::<Value>(body).unwrap()["messages"], json!([{ "role": "user", "content": question }]));
    assert_eq!((requests.len(), server.connections.load(SeqCst)), (1, 1));
    cloud::models(&None, &service(format!("https://127.0.0.1:{}", server.port))).await.unwrap_err();
    assert!(server.requests()[1].starts_with("GET /v1/models "));
}

/// The key and the conversation leave only after the certificate was checked.
#[tokio::test]
async fn nothing_goes_to_a_service_whose_certificate_does_not_hold() {
    let mut rig = rig();
    let (_, config) = identity(Name::Ip);
    let (other, _) = identity(Name::Ip);
    let stranger = Secure::new(Some(config), stream(&[]));
    // the client trusts somebody, but not this one
    stranger.trusted(&other);
    let (ca, config) = identity(Name::Localhost);
    let named = Secure::new(Some(config), stream(&[json!({ "choices": [{ "delta": {}, "finish_reason": "stop" }] })]));
    named.trusted(&ca);
    let silent = Secure::new(None, String::new());
    silent.trusted(&ca);
    for (server, want) in [(&stranger, "chat_service_unreachable"), (&named, "chat_service_cert_name"), (&silent, "chat_service_unreachable")] {
        rig.use_service(format!("https://127.0.0.1:{}", server.port));
        let (id, done) = one_turn(&mut rig, "private").await;
        assert_eq!((&done["error"]["code"], &done["sent"], &done["status"]), (&json!(want), &json!(false), &json!("failed")));
        assert!(server.requests().is_empty());
        assert_eq!(server.connections.load(SeqCst), 1, "it is not tried again");
        assert_eq!(rig.thread(id).await[0]["content"], "private", "the question stays");
        let e = cmds::models(&rig.app, "ref-1").await.unwrap_err();
        assert_eq!(e.code.as_str(), want);
        assert!(server.requests().is_empty());
    }
    // the same service under the name its certificate is for
    rig.use_service(format!("https://localhost:{}", named.port));
    assert_eq!(one_turn(&mut rig, "private").await.1["status"], "done");
    assert_eq!(named.requests().len(), 1);
}
