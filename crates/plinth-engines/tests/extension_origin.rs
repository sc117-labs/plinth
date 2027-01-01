//! Isolated synthetic regression tests for an opt-in browser-extension origin gate.
//!
//! Everything here uses ephemeral loopback listeners, an in-process synthetic engine and
//! synthetic values. No real settings profile, credential store, model engine, user data,
//! external network or GPU is touched.

use std::net::IpAddr;
use std::time::Instant;

use axum::http::{HeaderMap, HeaderName, HeaderValue};
use plinth_engines::gateway::security::{decide_extension, Auth, Decision, FailureLimiter, RouteClass};
use plinth_engines::gateway::{ActiveBackend, Gateway, GatewayConfig, SecurityConfig};
use plinth_runtime::settings::Settings;
use serde_json::{json, Value};

const KEY: &str = "test-access-key-0123456789abcdef";
const MKEY: &str = "test-management-key-0123456789abcdef";
const CHROME_A: &str = "chrome-extension://abcdefghijklmnopabcdefghijklmnop";
const CHROME_B: &str = "chrome-extension://ponmlkjihgfedcbaponmlkjihgfedcba";
const MOZ_A: &str = "moz-extension://01234567-89ab-cdef-0123-456789abcdef";
const MOZ_B: &str = "moz-extension://01234567-89ab-cdef-0123-456789abcdee";

fn client() -> reqwest::Client {
    reqwest::Client::builder().no_proxy().build().unwrap()
}

/// One exact extension origin plus its independent inference access key. `remote` stays false
/// here: the extension gate must require the key on its own, without inheriting LAN mode.
fn configured(origin: &str) -> SecurityConfig {
    SecurityConfig { extension_origin: Some(origin.into()), extension_inference_key: Some(KEY.into()), ..Default::default() }
}

/// A tiny in-process backend, not a model engine: it only proves which routes were reached.
async fn synthetic_engine() -> (u16, tokio::task::JoinHandle<()>) {
    let app = axum::Router::new()
        .route(
            "/v1/models",
            axum::routing::get(|| async {
                ([( "content-type", "application/json" )], json!({"object": "list", "data": [{"id": "m"}]}).to_string())
            }),
        )
        .route(
            "/v1/chat/completions",
            axum::routing::post(|body: String| async move {
                let (status, payload) = if body.contains("force403") {
                    (axum::http::StatusCode::FORBIDDEN, json!({"error": "upstream denied"}))
                } else {
                    (
                        axum::http::StatusCode::OK,
                        json!({"id": "chatcmpl-synthetic", "choices": [{"message": {"role": "assistant", "content": "ok"}}]}),
                    )
                };
                (status, [("content-type", "application/json")], payload.to_string())
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (port, task)
}

async fn gateway(security: SecurityConfig) -> (Gateway, String, u16, tokio::task::JoinHandle<()>) {
    let (engine_port, engine) = synthetic_engine().await;
    let gw = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), security, ..Default::default() }).await.unwrap();
    gw.set_backend(Some(ActiveBackend { port: engine_port, alias: "m".into(), native_messages: false, engine: None }));
    let port = gw.addr().port();
    (gw, format!("http://127.0.0.1:{port}"), port, engine)
}

fn chat_body() -> Value {
    json!({"model": "m", "messages": [{"role": "user", "content": "hi"}]})
}

fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
    let mut map = HeaderMap::new();
    for (k, v) in pairs {
        map.insert(HeaderName::from_bytes(k.as_bytes()).unwrap(), HeaderValue::from_str(v).unwrap());
    }
    map
}

async fn stop(gw: Gateway, engine: tokio::task::JoinHandle<()>) {
    gw.shutdown().await;
    engine.abort();
}

async fn assert_safe_extension_error(r: reqwest::Response, status: u16, origin: &str) {
    assert_eq!(r.status(), status);
    assert_eq!(r.headers()["access-control-allow-origin"], origin, "exact configured origin only");
    let vary = r.headers().get("vary").and_then(|v| v.to_str().ok()).unwrap_or("").to_ascii_lowercase();
    assert!(vary.split(',').any(|part| part.trim() == "origin"), "Vary must name Origin: {vary}");
    assert_eq!(r.headers()["cache-control"], "no-store", "auth/route errors must not be cached");
    if status == 401 {
        assert!(r.headers().contains_key("www-authenticate"));
        assert!(!r.headers().contains_key("access-control-allow-credentials"));
    }
    if status == 429 {
        assert!(r.headers().contains_key("retry-after"));
    }
    let text = r.text().await.unwrap();
    assert!(!text.contains(KEY) && !text.contains(MKEY) && !text.contains(origin), "no credential or origin diagnostic in body: {text}");
    assert!(!text.contains("extension_loopback_only") && !text.contains("extension_route_not_allowed"), "no internal reason leaked: {text}");
}

async fn raw_duplicate_origin_status(port: u16, origin: &str, key: &str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let req = format!(
        "GET /v1/models HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: {origin}\r\nOrigin: {origin}\r\nAuthorization: Bearer {key}\r\nConnection: close\r\n\r\n"
    );
    s.write_all(req.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).await.unwrap();
    String::from_utf8_lossy(&buf).into_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn default_denies_extension_origins_and_leaves_existing_clients_alone() {
    let (gw, base, _port, engine) = gateway(SecurityConfig::default()).await;
    let c = client();

    for origin in [CHROME_A, MOZ_A, CHROME_B] {
        let r = c.get(format!("{base}/v1/models")).header("origin", origin).send().await.unwrap();
        assert_eq!(r.status(), 403, "default must deny {origin}");
        assert!(!r.headers().contains_key("access-control-allow-origin"), "no CORS grant for a refused origin");
        let r = c
            .request(reqwest::Method::OPTIONS, format!("{base}/v1/models"))
            .header("origin", origin)
            .header("access-control-request-method", "GET")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 403, "default must deny preflight from {origin}");
        assert!(!r.headers().contains_key("access-control-allow-origin"));
    }

    // Existing local web pages, foreign web pages and clients without Origin keep their rules.
    let r = c.get(format!("{base}/v1/models")).header("origin", "http://localhost:5173").send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["access-control-allow-origin"], "http://localhost:5173");
    let r = c.get(format!("{base}/v1/models")).header("origin", "http://evil.example").send().await.unwrap();
    assert_eq!(r.status(), 403);
    let r = c.get(format!("{base}/v1/models")).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert!(!r.headers().contains_key("access-control-allow-origin"));
    let r = c.post(format!("{base}/v1/chat/completions")).json(&chat_body()).send().await.unwrap();
    assert_eq!(r.status(), 200);

    stop(gw, engine).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn extension_requests_need_an_independent_access_key_and_preflight_is_credential_free() {
    // Configured origin but no access key: preflight is allowed (no credentials), real requests are 401.
    let sec = SecurityConfig { extension_origin: Some(CHROME_A.into()), ..Default::default() };
    let (gw, base, _port, engine) = gateway(sec).await;
    let c = client();
    let r = c
        .request(reqwest::Method::OPTIONS, format!("{base}/v1/chat/completions"))
        .header("origin", CHROME_A)
        .header("access-control-request-method", "POST")
        .header("access-control-request-headers", "authorization, content-type")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 204);
    assert_eq!(r.headers()["access-control-allow-origin"], CHROME_A);
    assert_eq!(c.get(format!("{base}/v1/models")).header("origin", CHROME_A).send().await.unwrap().status(), 401);
    assert_eq!(c.post(format!("{base}/v1/chat/completions")).header("origin", CHROME_A).json(&chat_body()).send().await.unwrap().status(), 401);
    stop(gw, engine).await;

    // With only the explicit access key (no LAN mode): the configured origin works.
    let (gw, base, _port, engine) = gateway(configured(CHROME_A)).await;
    assert_eq!(c.get(format!("{base}/v1/models")).header("origin", CHROME_A).send().await.unwrap().status(), 401);
    assert_eq!(c.get(format!("{base}/v1/models")).header("origin", CHROME_A).bearer_auth(KEY).send().await.unwrap().status(), 200);
    assert_eq!(c.post(format!("{base}/v1/chat/completions")).header("origin", CHROME_A).bearer_auth(KEY).json(&chat_body()).send().await.unwrap().status(), 200);
    // Non-extension clients on this same gateway keep the local no-key behavior.
    assert_eq!(c.get(format!("{base}/v1/models")).send().await.unwrap().status(), 200);
    stop(gw, engine).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn one_configured_chrome_edge_origin_is_exact_and_limited_to_models_and_chat() {
    let (gw, base, _port, engine) = gateway(configured(CHROME_A)).await;
    let c = client();

    let r = c.get(format!("{base}/v1/models")).header("origin", CHROME_A).bearer_auth(KEY).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["access-control-allow-origin"], CHROME_A);
    assert!(r.headers()["vary"].to_str().unwrap().eq_ignore_ascii_case("origin"));
    let r = c.post(format!("{base}/v1/chat/completions")).header("origin", CHROME_A).bearer_auth(KEY).json(&chat_body()).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["access-control-allow-origin"], CHROME_A);

    // A different extension id, Firefox, malformed or non-canonical origins are refused even with the key.
    for origin in [
        CHROME_B,
        MOZ_A,
        "chrome-extension://ABCDEFGHIJKLMNOPABCDEFGHIJKLMNOP",
        "chrome-extension://abcdefghijklmnopabcdefghijklmnop/",
        "chrome-extension://abcdefghijklmnopabcdefghijklmnop:1",
        "moz-extension://01234567-89ab-cdef-0123-456789abcdef",
        "null",
    ] {
        assert_eq!(
            c.get(format!("{base}/v1/models")).header("origin", origin).bearer_auth(KEY).send().await.unwrap().status(),
            403,
            "a different or non-canonical origin must not use the grant: {origin}"
        );
    }

    // Only the model list and chat completions are reachable for this origin.
    let mut denied: Vec<(reqwest::Method, &str, Option<Value>)> = vec![
        (reqwest::Method::GET, "/health", None),
        (reqwest::Method::GET, "/plinth/status", None),
        (reqwest::Method::GET, "/plinth/v1/status", None),
        (reqwest::Method::GET, "/plinth/v1/admin/session", None),
        (reqwest::Method::GET, "/admin", None),
        (reqwest::Method::GET, "/chat", None),
        (reqwest::Method::GET, "/i/m/v1/models", None),
        (reqwest::Method::GET, "/v1/models/", None),
        (reqwest::Method::GET, "/v1/chat/completions", None),
        (reqwest::Method::POST, "/v1/models", Some(chat_body())),
        (reqwest::Method::POST, "/v1/completions", Some(chat_body())),
        (reqwest::Method::POST, "/v1/embeddings", Some(json!({"model": "m", "input": "hi"}))),
        (reqwest::Method::POST, "/v1/messages", Some(chat_body())),
        (reqwest::Method::POST, "/v1/responses", Some(chat_body())),
        (reqwest::Method::POST, "/v1/rerank", Some(chat_body())),
        (reqwest::Method::POST, "/v1/audio/speech", Some(chat_body())),
        (reqwest::Method::POST, "/v1/chat/completions?x=1", Some(chat_body())),
    ];
    for (method, path, body) in denied.drain(..) {
        let mut rq = c.request(method.clone(), format!("{base}{path}")).header("origin", CHROME_A).bearer_auth(KEY);
        if let Some(b) = body {
            rq = rq.json(&b);
        }
        let r = rq.send().await.unwrap();
        assert_eq!(r.status(), 403, "{method} {path} must be outside the extension grant");
    }

    // The internal chat marker cannot redirect an extension request into the built-in chat handler.
    let r = c
        .post(format!("{base}/v1/chat/completions"))
        .header("origin", CHROME_A)
        .header("x-plinth-chat", "not-a-chat-session")
        .bearer_auth(KEY)
        .json(&chat_body())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200, "extension origin uses ordinary inference, not the tab-only chat capability");

    // Non-extension requests are unchanged on this same configured gateway.
    let r = c.get(format!("{base}/v1/models")).header("origin", "http://localhost:5173").send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["access-control-allow-origin"], "http://localhost:5173");
    assert_eq!(c.get(format!("{base}/v1/models")).send().await.unwrap().status(), 200);
    assert_eq!(c.get(format!("{base}/health")).send().await.unwrap().status(), 200);

    stop(gw, engine).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn firefox_origin_is_supported_and_invalid_config_is_rejected() {
    let (gw, base, _port, engine) = gateway(configured(MOZ_A)).await;
    let c = client();
    let r = c.get(format!("{base}/v1/models")).header("origin", MOZ_A).bearer_auth(KEY).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["access-control-allow-origin"], MOZ_A);
    let r = c.post(format!("{base}/v1/chat/completions")).header("origin", MOZ_A).bearer_auth(KEY).json(&chat_body()).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(c.get(format!("{base}/v1/models")).header("origin", MOZ_B).bearer_auth(KEY).send().await.unwrap().status(), 403);
    stop(gw, engine).await;

    for bad in [
        "chrome-extension://ABCDEFGHIJKLMNOPABCDEFGHIJKLMNOP",
        "chrome-extension://abcdefghijklmnopabcdefghijklmno",
        "chrome-extension://abcdefghijklmnopabcdefghijklmnopq",
        "chrome-extension://abcdefghijklmnopabcdefghijklmnoq",
        "chrome-extension://abcdefghijklmnopabcdefghijklmnop/",
        "chrome-extension://abcdefghijklmnopabcdefghijklmnop:80",
        "moz-extension://01234567-89ab-cdef-0123-456789abcde",
        "moz-extension://01234567-89AB-CDEF-0123-456789ABCDEF",
        "moz-extension://not-a-uuid",
        "chrome-extension://*",
        "moz-extension://*",
        "chrome-extension://abcdefghijklmnopabcdefghijklmnop,chrome-extension://ponmlkjihgfedcbaponmlkjihgfedcba",
        "https://abcdefghijklmnopabcdefghijklmnop",
        "safari-web-extension://01234567-89ab-cdef-0123-456789abcdef",
    ] {
        let sec = SecurityConfig { extension_origin: Some(bad.into()), ..Default::default() };
        assert!(sec.validate().is_err(), "invalid extension origin must not validate: {bad}");
    }
    let bad = SecurityConfig { extension_origin: Some("chrome-extension://bad".into()), ..Default::default() };
    assert!(Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), security: bad, ..Default::default() }).await.is_err());

    // The existing settings section feeds the gateway config without a new storage channel.
    let mut s = Settings::default();
    s.api.extension_origin = Some(CHROME_A.into());
    s.validate().unwrap();
    let cfg = GatewayConfig::from_settings(&s).unwrap();
    assert_eq!(cfg.security.extension_origin.as_deref(), Some(CHROME_A));
    // The secret/inference access key still comes from the existing remote settings.
    let mut with_key = s.clone();
    with_key.enable_remote(None).unwrap();
    let cfg = GatewayConfig::from_settings(&with_key).unwrap();
    assert_eq!(cfg.security.extension_origin.as_deref(), Some(CHROME_A));
    assert!(cfg.security.access_key.is_some());
    assert!(cfg.security.extension_inference_key.is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn preflight_limits_methods_and_headers_but_real_requests_still_need_the_access_key() {
    let mut sec = SecurityConfig::remote_with_key(KEY);
    sec.extension_origin = Some(CHROME_A.into());
    sec.extension_inference_key = Some(KEY.into());
    let (gw, base, _port, engine) = gateway(sec).await;
    let c = client();

    // Allowed preflight: no credentials, exact origin echoed, method/header allowlists only.
    let r = c
        .request(reqwest::Method::OPTIONS, format!("{base}/v1/chat/completions"))
        .header("origin", CHROME_A)
        .header("access-control-request-method", "POST")
        .header("access-control-request-headers", "authorization, content-type")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 204);
    assert_eq!(r.headers()["access-control-allow-origin"], CHROME_A);
    assert!(!r.headers().contains_key("access-control-allow-credentials"));
    assert_eq!(r.headers()["access-control-allow-methods"], "POST, OPTIONS");
    assert_eq!(r.headers()["access-control-allow-headers"], "authorization, content-type, x-api-key");

    let r = c
        .request(reqwest::Method::OPTIONS, format!("{base}/v1/models"))
        .header("origin", CHROME_A)
        .header("access-control-request-method", "GET")
        .header("access-control-request-headers", "x-api-key")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 204);
    assert_eq!(r.headers()["access-control-allow-origin"], CHROME_A);
    assert_eq!(r.headers()["access-control-allow-methods"], "GET, OPTIONS");
    assert_eq!(r.headers()["access-control-allow-headers"], "authorization, content-type, x-api-key");
    assert_eq!(r.headers()["access-control-max-age"], "600");
    assert!(!r.headers().contains_key("cache-control"), "preflight uses Max-Age, not the no-store error cache rule");

    // Mismatched method, missing method, wrong path, management path and foreign origin are refused.
    let cases: &[(&str, Option<&str>, Option<&str>, &str)] = &[
        ("/v1/chat/completions", Some("GET"), None, CHROME_A),
        ("/v1/chat/completions", None, None, CHROME_A),
        ("/v1/models", Some("POST"), None, CHROME_A),
        ("/v1/embeddings", Some("POST"), None, CHROME_A),
        ("/v1/completions", Some("POST"), None, CHROME_A),
        ("/plinth/v1/status", Some("GET"), None, CHROME_A),
        ("/v1/models", Some("GET"), None, CHROME_B),
        ("/v1/chat/completions", Some("POST"), Some("authorization, x-plinth-chat"), CHROME_A),
        ("/v1/chat/completions", Some("POST"), Some("x-custom"), CHROME_A),
        ("/v1/models", Some("GET"), Some("authorization, anthropic-version"), CHROME_A),
    ];
    for (path, method, req_headers, origin) in cases {
        let mut rq = c
            .request(reqwest::Method::OPTIONS, format!("{base}{path}"))
            .header("origin", *origin);
        if let Some(m) = method {
            rq = rq.header("access-control-request-method", *m);
        }
        if let Some(h) = req_headers {
            rq = rq.header("access-control-request-headers", *h);
        }
        let r = rq.send().await.unwrap();
        assert_eq!(r.status(), 403, "OPTIONS {path} with {method:?}/{req_headers:?} from {origin}");
        assert!(!r.headers().contains_key("access-control-allow-origin"));
    }

    // The preflight does not authorize the real request: remote key mode still demands the access key.
    assert_eq!(c.get(format!("{base}/v1/models")).header("origin", CHROME_A).send().await.unwrap().status(), 401);
    assert_eq!(c.post(format!("{base}/v1/chat/completions")).header("origin", CHROME_A).json(&chat_body()).send().await.unwrap().status(), 401);
    assert_eq!(
        c.post(format!("{base}/v1/chat/completions")).header("origin", CHROME_A).bearer_auth("wrong-key-0123456789abcdef").json(&chat_body()).send().await.unwrap().status(),
        401
    );
    assert_eq!(c.get(format!("{base}/v1/models")).header("origin", CHROME_A).bearer_auth(MKEY).send().await.unwrap().status(), 401);
    let r = c.post(format!("{base}/v1/chat/completions")).header("origin", CHROME_A).bearer_auth(KEY).json(&chat_body()).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["access-control-allow-origin"], CHROME_A);

    stop(gw, engine).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn no_key_lan_exemption_management_and_local_proof_never_relax_extension_access() {
    // Key mode with loopback exemption on: normal loopback requests are exempt, extension requests are not.
    let mut exempt = SecurityConfig { loopback_exempt: true, management_key: Some(MKEY.into()), management_remote: true, extension_origin: Some(CHROME_A.into()), extension_inference_key: Some(KEY.into()), ..SecurityConfig::remote_with_key(KEY) };
    exempt.auth_failures_per_minute = 1000;
    let (gw, base, _port, engine) = gateway(exempt).await;
    let c = client();
    assert_eq!(c.get(format!("{base}/v1/models")).send().await.unwrap().status(), 200, "existing loopback exemption unchanged for no-Origin local clients");
    assert_eq!(c.get(format!("{base}/v1/models")).header("origin", CHROME_A).send().await.unwrap().status(), 401);
    assert_eq!(c.get(format!("{base}/v1/models")).header("origin", CHROME_A).bearer_auth(MKEY).send().await.unwrap().status(), 401);
    assert_eq!(
        c.get(format!("{base}/v1/models")).header("origin", CHROME_A).header("x-plinth-local-proof", "not-a-proof").send().await.unwrap().status(),
        401,
        "the local management proof does not short-circuit extension authentication"
    );
    assert_eq!(c.get(format!("{base}/v1/models")).header("origin", CHROME_A).bearer_auth(KEY).send().await.unwrap().status(), 200);
    // Management route is outside the extension grant even with the management key.
    assert_eq!(c.get(format!("{base}/plinth/v1/status")).header("origin", CHROME_A).bearer_auth(MKEY).send().await.unwrap().status(), 403);
    stop(gw, engine).await;

    // No-key LAN mode with an access key present: extension still needs that key.
    let mut no_key_lan = SecurityConfig { remote: true, lan_require_key: false, access_key: Some(KEY.into()), extension_origin: Some(CHROME_A.into()), extension_inference_key: Some(KEY.into()), ..Default::default() };
    no_key_lan.auth_failures_per_minute = 1000;
    let (gw, base, _port, engine) = gateway(no_key_lan).await;
    assert_eq!(c.get(format!("{base}/v1/models")).send().await.unwrap().status(), 200, "existing loopback no-key behavior unchanged");
    assert_eq!(c.get(format!("{base}/v1/models")).header("origin", CHROME_A).send().await.unwrap().status(), 401);
    assert_eq!(c.get(format!("{base}/v1/models")).header("origin", CHROME_A).bearer_auth("wrong-key-0123456789abcdef").send().await.unwrap().status(), 401);
    assert_eq!(c.get(format!("{base}/v1/models")).header("origin", CHROME_A).bearer_auth(KEY).send().await.unwrap().status(), 200);
    stop(gw, engine).await;

    // No-key LAN mode with no access key: extension access is impossible, not silently open.
    let mut none = SecurityConfig { remote: true, lan_require_key: false, extension_origin: Some(CHROME_A.into()), ..Default::default() };
    none.auth_failures_per_minute = 1000;
    let (gw, base, _port, engine) = gateway(none).await;
    assert_eq!(c.get(format!("{base}/v1/models")).header("origin", CHROME_A).send().await.unwrap().status(), 401);
    stop(gw, engine).await;
}

#[test]
fn extension_decision_is_loopback_only_and_never_uses_exemption_lan_or_management_auth() {
    let lim = FailureLimiter::default();
    let now = Instant::now();
    let loopback: IpAddr = "127.0.0.1".parse().unwrap();
    let lan: IpAddr = "192.168.1.50".parse().unwrap();
    let bearer = format!("Bearer {KEY}");
    let mgmt = format!("Bearer {MKEY}");

    // Default local mode has no key: a configured extension still needs the explicit access key.
    let local = SecurityConfig { extension_origin: Some(CHROME_A.into()), ..Default::default() };
    assert_eq!(decide_extension(&local, &lim, loopback, RouteClass::Inference, &headers(&[]), now, false), Decision::Unauthorized);
    assert!(matches!(decide_extension(&local, &lim, lan, RouteClass::Inference, &headers(&[("authorization", bearer.as_str())]), now, false), Decision::Forbidden(_)));
    // The normal inference/access key alone is not the extension credential unless it was explicitly
    // loaded into extension_inference_key for the selected origin.
    let access_only = SecurityConfig { extension_origin: Some(CHROME_A.into()), access_key: Some(KEY.into()), ..Default::default() };
    assert_eq!(decide_extension(&access_only, &lim, loopback, RouteClass::Inference, &headers(&[("authorization", bearer.as_str())]), now, false), Decision::Unauthorized);
    let local_keyed = SecurityConfig { extension_origin: Some(CHROME_A.into()), extension_inference_key: Some(KEY.into()), ..Default::default() };
    assert_eq!(decide_extension(&local_keyed, &lim, loopback, RouteClass::Inference, &headers(&[("authorization", bearer.as_str())]), now, false), Decision::Allow(Auth::Key));
    assert_eq!(decide_extension(&local_keyed, &lim, loopback, RouteClass::Inference, &headers(&[("x-api-key", KEY)]), now, false), Decision::Allow(Auth::Key));
    assert_eq!(decide_extension(&local_keyed, &lim, loopback, RouteClass::Inference, &headers(&[]), now, false), Decision::Unauthorized);

    // Key mode: never loopback_exempt; only the extension inference key, not the management key, session or local proof.
    let keyed = SecurityConfig { extension_origin: Some(CHROME_A.into()), management_key: Some(MKEY.into()), management_remote: true, extension_inference_key: Some(KEY.into()), ..SecurityConfig::remote_with_key(KEY) };
    assert_eq!(decide_extension(&keyed, &lim, loopback, RouteClass::Inference, &headers(&[]), now, false), Decision::Unauthorized);
    assert_eq!(decide_extension(&keyed, &lim, loopback, RouteClass::Inference, &headers(&[("authorization", bearer.as_str())]), now, false), Decision::Allow(Auth::Key));
    assert_eq!(decide_extension(&keyed, &lim, loopback, RouteClass::Inference, &headers(&[("authorization", mgmt.as_str())]), now, false), Decision::Unauthorized);
    assert_eq!(decide_extension(&keyed, &lim, loopback, RouteClass::Inference, &headers(&[]), now, true), Decision::Unauthorized, "an admin session is not an extension credential");
    assert_eq!(decide_extension(&keyed, &lim, loopback, RouteClass::Inference, &headers(&[("x-plinth-local-proof", "x")]), now, false), Decision::Unauthorized);
    assert!(matches!(decide_extension(&keyed, &lim, loopback, RouteClass::Management, &headers(&[("authorization", bearer.as_str())]), now, false), Decision::Forbidden(_)));

    let mut exempt = keyed.clone();
    exempt.loopback_exempt = true;
    assert_eq!(decide_extension(&exempt, &lim, loopback, RouteClass::Inference, &headers(&[]), now, false), Decision::Unauthorized);
    assert_eq!(decide_extension(&exempt, &lim, loopback, RouteClass::Inference, &headers(&[("authorization", bearer.as_str())]), now, false), Decision::Allow(Auth::Key));

    // No-key LAN mode does not relax an extension request in any direction.
    let no_key_lan = SecurityConfig { remote: true, lan_require_key: false, access_key: Some(KEY.into()), extension_origin: Some(CHROME_A.into()), extension_inference_key: Some(KEY.into()), ..Default::default() };
    assert_eq!(decide_extension(&no_key_lan, &lim, loopback, RouteClass::Inference, &headers(&[]), now, false), Decision::Unauthorized);
    assert_eq!(decide_extension(&no_key_lan, &lim, loopback, RouteClass::Inference, &headers(&[("authorization", bearer.as_str())]), now, false), Decision::Allow(Auth::Key));
    assert!(matches!(decide_extension(&no_key_lan, &lim, lan, RouteClass::Inference, &headers(&[("authorization", bearer.as_str())]), now, false), Decision::Forbidden(_)));

    let no_key_no_key = SecurityConfig { remote: true, lan_require_key: false, extension_origin: Some(CHROME_A.into()), ..Default::default() };
    assert_eq!(decide_extension(&no_key_no_key, &lim, loopback, RouteClass::Inference, &headers(&[]), now, false), Decision::Unauthorized);
}

#[tokio::test(flavor = "multi_thread")]
async fn host_must_still_be_local_for_extension_requests() {
    let mut sec = SecurityConfig { loopback_exempt: true, extension_origin: Some(CHROME_A.into()), extension_inference_key: Some(KEY.into()), ..SecurityConfig::remote_with_key(KEY) };
    sec.auth_failures_per_minute = 1000;
    let (gw, base, port, engine) = gateway(sec).await;
    let c = client();
    let url = format!("{base}/v1/models");
    let mut bad = reqwest::header::HeaderMap::new();
    bad.insert("host", reqwest::header::HeaderValue::from_static("evil.example"));
    bad.insert("origin", reqwest::header::HeaderValue::from_static(CHROME_A));
    let r = c.get(&url).headers(bad).bearer_auth(KEY).send().await.unwrap();
    assert_eq!(r.status(), 403, "foreign Host is refused for extension requests even with loopback_exempt on");
    let mut lan_host = reqwest::header::HeaderMap::new();
    lan_host.insert("host", reqwest::header::HeaderValue::from_str(&format!("192.168.1.50:{port}")).unwrap());
    lan_host.insert("origin", reqwest::header::HeaderValue::from_static(CHROME_A));
    let r = c.get(&url).headers(lan_host).bearer_auth(KEY).send().await.unwrap();
    assert_eq!(r.status(), 403, "extension access stays on the loopback Host, not a LAN name");
    assert_eq!(c.get(&url).header("origin", CHROME_A).bearer_auth(KEY).send().await.unwrap().status(), 200);
    stop(gw, engine).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_or_changing_the_origin_invalidates_access_immediately() {
    let (gw, base, _port, engine) = gateway(configured(CHROME_A)).await;
    let c = client();
    assert_eq!(c.get(format!("{base}/v1/models")).header("origin", CHROME_A).bearer_auth(KEY).send().await.unwrap().status(), 200);

    // Delete the selection: the next real request and preflight from the old origin are refused at once.
    gw.set_security(SecurityConfig { extension_inference_key: Some(KEY.into()), ..Default::default() }).unwrap();
    assert_eq!(c.get(format!("{base}/v1/models")).header("origin", CHROME_A).bearer_auth(KEY).send().await.unwrap().status(), 403);
    let r = c.request(reqwest::Method::OPTIONS, format!("{base}/v1/models")).header("origin", CHROME_A).header("access-control-request-method", "GET").send().await.unwrap();
    assert_eq!(r.status(), 403);

    // Replace it with a different exact origin: old one stops, new one starts, with no overlap.
    gw.set_security(configured(MOZ_A)).unwrap();
    assert_eq!(c.get(format!("{base}/v1/models")).header("origin", CHROME_A).bearer_auth(KEY).send().await.unwrap().status(), 403);
    assert_eq!(c.get(format!("{base}/v1/models")).header("origin", MOZ_A).bearer_auth(KEY).send().await.unwrap().status(), 200);

    // An invalid replacement is rejected and leaves the live config as it was.
    let bad = SecurityConfig { extension_origin: Some("chrome-extension://bad".into()), extension_inference_key: Some(KEY.into()), ..Default::default() };
    assert!(gw.set_security(bad).is_err());
    assert_eq!(c.get(format!("{base}/v1/models")).header("origin", MOZ_A).bearer_auth(KEY).send().await.unwrap().status(), 200);
    stop(gw, engine).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn validated_extension_errors_are_readable_but_untrusted_sources_get_no_grant() {
    // 401 and 429 for the exact configured origin on an allowed loopback inference route are
    // readable by the browser extension, carry no-store, and keep fixed generic bodies.
    let mut sec = configured(CHROME_A);
    sec.auth_failures_per_minute = 2;
    let (gw, base, _port, engine) = gateway(sec).await;
    let c = client();
    let r = c.get(format!("{base}/v1/models")).header("origin", CHROME_A).send().await.unwrap();
    assert_safe_extension_error(r, 401, CHROME_A).await;
    let r = c
        .post(format!("{base}/v1/chat/completions"))
        .header("origin", CHROME_A)
        .bearer_auth("wrong-key-0123456789abcdef")
        .json(&chat_body())
        .send()
        .await
        .unwrap();
    assert_safe_extension_error(r, 401, CHROME_A).await;
    let r = c.get(format!("{base}/v1/models")).header("origin", CHROME_A).bearer_auth(KEY).send().await.unwrap();
    assert_safe_extension_error(r, 429, CHROME_A).await;
    stop(gw, engine).await;

    let (gw, base, port, engine) = gateway(configured(CHROME_A)).await;
    // Success and preflight do not use the error no-store rule.
    let r = c.get(format!("{base}/v1/models")).header("origin", CHROME_A).bearer_auth(KEY).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["access-control-allow-origin"], CHROME_A);
    assert_ne!(r.headers().get("cache-control").and_then(|v| v.to_str().ok()), Some("no-store"), "success keeps streaming cache semantics, not the error no-store rule");

    // A 403 that passes the origin/host/loopback/route checks (an upstream refusal here) is
    // also readable, with the exact origin, Vary and no-store.
    let force403 = json!({"model": "m", "messages": [{"role": "user", "content": "force403"}]});
    let r = c
        .post(format!("{base}/v1/chat/completions"))
        .header("origin", CHROME_A)
        .bearer_auth(KEY)
        .json(&force403)
        .send()
        .await
        .unwrap();
    assert_safe_extension_error(r, 403, CHROME_A).await;

    // Untrusted origins, management paths, foreign Host and duplicate Origin headers get no grant.
    let no_grant = |r: &reqwest::Response, why: &str| {
        assert_eq!(r.status(), 403, "{why}");
        assert!(!r.headers().contains_key("access-control-allow-origin"), "{why}: no ACAO");
        assert!(!r.headers().contains_key("cache-control"), "{why}: no shared cache rule");
    };
    let r = c.get(format!("{base}/v1/models")).header("origin", CHROME_B).bearer_auth(KEY).send().await.unwrap();
    no_grant(&r, "another extension origin");
    let r = c.get(format!("{base}/plinth/v1/status")).header("origin", CHROME_A).bearer_auth(KEY).send().await.unwrap();
    no_grant(&r, "management path");
    let mut bad_host = reqwest::header::HeaderMap::new();
    bad_host.insert("host", reqwest::header::HeaderValue::from_static("evil.example"));
    bad_host.insert("origin", reqwest::header::HeaderValue::from_static(CHROME_A));
    let r = c.get(format!("{base}/v1/models")).headers(bad_host).bearer_auth(KEY).send().await.unwrap();
    no_grant(&r, "foreign Host");

    let raw = raw_duplicate_origin_status(port, CHROME_A, KEY).await;
    assert!(raw.starts_with("HTTP/1.1 403"), "duplicate Origin must be 403: {raw}");
    let head = raw.split("\r\n\r\n").next().unwrap_or("").to_ascii_lowercase();
    assert!(!head.contains("access-control-allow-origin"), "duplicate Origin gets no ACAO: {head}");
    assert!(!raw.contains(KEY) && !raw.contains("extension_inference_key"), "no credential/diagnostic leak");
    stop(gw, engine).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn old_remote_settings_with_lan_off_keep_local_admin_behavior_and_load_only_the_extension_key() {
    let mut old = Settings::default();
    old.enable_remote(Some(IpAddr::from([127, 0, 0, 1]))).unwrap();
    old.remote.loopback_exempt = true;
    old.remote.management_remote = true;
    old.remote.management_key = Some(MKEY.into());
    old.validate().unwrap();
    let old_access = old.remote.access_key.clone().expect("remote access key");
    // Turn LAN off with an old remote configuration still retaining its keys and exemption.
    old.enable_lan(false, false).unwrap();
    old.api.extension_origin = Some(CHROME_A.into());
    old.validate().unwrap();
    assert!(!old.remote.enabled && old.remote.loopback_exempt && old.remote.management_key.is_some());

    let sec = SecurityConfig::from_settings(&old).unwrap();
    assert!(!sec.remote && !sec.loopback_exempt && !sec.management_remote, "LAN/remote switches stay local");
    assert!(sec.access_key.is_none() && sec.management_key.is_none(), "old remote credentials are not exposed to normal local/admin auth");
    assert_eq!(sec.extension_origin.as_deref(), Some(CHROME_A));
    assert_eq!(sec.extension_inference_key.as_deref(), Some(old_access.as_str()), "only the selected extension gate receives the saved inference key");

    let mut cfg = GatewayConfig::from_settings(&old).unwrap();
    cfg.listen = "127.0.0.1:0".parse().unwrap();
    let gw_old = Gateway::start(cfg).await.unwrap();
    let gw_base = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), ..Default::default() }).await.unwrap();
    let old_base = format!("http://{}", gw_old.addr());
    let base_base = format!("http://{}", gw_base.addr());
    let c = client();

    // `/admin` session/login/write behavior must match a plain local gateway exactly.
    let old_session: Value = c.get(format!("{old_base}/plinth/v1/admin/session")).send().await.unwrap().json().await.unwrap();
    let base_session: Value = c.get(format!("{base_base}/plinth/v1/admin/session")).send().await.unwrap().json().await.unwrap();
    assert_eq!(old_session, base_session, "old saved keys/exemption must not change /admin session");
    assert_eq!(old_session["login_available"], false);
    assert_eq!(old_session["management_key_set"], false);
    assert_eq!(old_session["management_remote"], false);
    assert_eq!(old_session["read_without_session"], true);
    let login = json!({"key": old_access});
    for base in [&old_base, &base_base] {
        let r = c.post(format!("{base}/plinth/v1/admin/login")).header("origin", base).json(&login).send().await.unwrap();
        assert_eq!(r.status(), 503, "no key exists for /admin login on a local gateway: {base}");
        let r = c
            .post(format!("{base}/plinth/v1/net"))
            .header("origin", base)
            .json(&json!({"enabled": false}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 503, "local /admin write still needs the local proof, not loopback_exempt: {base}");
        assert_eq!(c.get(format!("{base}/admin")).send().await.unwrap().status(), 200);
        assert_eq!(c.get(format!("{base}/v1/models")).send().await.unwrap().status(), 200);
    }
    // Only the configured extension uses the retained inference key; ordinary local/admin does not.
    assert_eq!(c.get(format!("{old_base}/v1/models")).header("origin", CHROME_A).bearer_auth(&old_access).send().await.unwrap().status(), 200);
    assert_eq!(c.get(format!("{base_base}/v1/models")).header("origin", CHROME_A).bearer_auth(&old_access).send().await.unwrap().status(), 403);

    gw_old.shutdown().await;
    gw_base.shutdown().await;
}
