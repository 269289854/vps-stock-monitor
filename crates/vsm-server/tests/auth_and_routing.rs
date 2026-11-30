#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::Ordering;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::ConnectInfo;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use chrono::Utc;
use http::header::AUTHORIZATION;
use http::{Request, StatusCode};
use http_body_util::BodyExt;
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use rsa::pkcs8::{EncodePrivateKey, LineEnding};
use rsa::traits::PublicKeyParts;
use rsa::RsaPrivateKey;
use serde::Serialize;
use tempfile::TempDir;
use tower::ServiceExt;
use vsm_core::constants::{CRYPTO_KEY_BYTE_LEN, HEADER_REQUEST_ID, HEALTH_STATUS_OK, SERVICE_NAME};
use vsm_core::domain::AuthMode;
use vsm_core::notifiers::NotifierRegistry;
use vsm_core::{FlushStatusRecord, InMemoryWriteBehindStore, WriteBehindStore};
use vsm_server::build_router_with_state;
use vsm_server::config::ServerConfig;

use common::{build_test_app_state, with_loopback_connect_info, CountingRepositoryStore};

#[derive(Clone, Serialize)]
struct TestClaims {
    sub: String,
    iss: String,
    aud: String,
    exp: usize,
    nbf: usize,
    email: Option<String>,
    name: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    groups: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    is_superuser: Option<bool>,
}

fn build_rsa_keypair_and_jwk(kid: &str) -> (EncodingKey, serde_json::Value) {
    let mut rng = rand::thread_rng();
    let private_key = RsaPrivateKey::new(&mut rng, 2048).unwrap();
    let public_key = private_key.to_public_key();
    let pem = private_key.to_pkcs8_pem(LineEnding::LF).unwrap();
    let encoding_key = EncodingKey::from_rsa_pem(pem.as_bytes()).unwrap();
    let n = URL_SAFE_NO_PAD.encode(public_key.n().to_bytes_be());
    let e = URL_SAFE_NO_PAD.encode(public_key.e().to_bytes_be());
    let jwk = serde_json::json!({
        "kty": "RSA",
        "use": "sig",
        "alg": "RS256",
        "kid": kid,
        "n": n,
        "e": e,
    });
    (encoding_key, jwk)
}

#[tokio::test]
async fn health_performs_zero_pg_queries_and_exposes_flush_metadata() {
    let (spy, counters) = CountingRepositoryStore::new();
    let wb = Arc::new(InMemoryWriteBehindStore::new());
    let flush_at = Utc::now();
    wb.set_flush_status(&FlushStatusRecord {
        last_flush_at: Some(flush_at),
        last_flush_status: "ok".to_owned(),
        groups_flushed: 2,
        targets_flushed: 5,
        events_flushed: 3,
        price_history_flushed: 4,
        audit_logs_flushed: 1,
        error_message: None,
    })
    .await
    .unwrap();

    let state = build_test_app_state(
        ServerConfig::default(),
        spy.into_repositories(),
        wb,
        None,
        NotifierRegistry::new(),
        vsm_core::adapter::VendorRegistry::new(),
        None,
    );
    let app = build_router_with_state(state);

    let resp = app
        .oneshot(
            Request::builder()
                .uri("/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(json["status"], HEALTH_STATUS_OK);
    assert_eq!(json["service"], SERVICE_NAME);
    assert_eq!(json["lastFlushStatus"], "ok");
    assert_eq!(json["groupsFlushed"], 2);
    assert_eq!(json["targetsFlushed"], 5);
    assert_eq!(json["eventsFlushed"], 3);
    assert_eq!(json["priceHistoryFlushed"], 4);
    assert_eq!(json["auditLogsFlushed"], 1);
    assert!(json["lastFlushAt"].as_str().is_some());

    // Zero PG queries on /health
    assert_eq!(counters.group_reads.load(Ordering::Relaxed), 0);
    assert_eq!(counters.target_reads.load(Ordering::Relaxed), 0);
    assert_eq!(counters.user_upserts.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn oidc_strict_admin_only_401_403_and_600s_user_cache_work() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    let (key, jwk) = build_rsa_keypair_and_jwk("kid-1");
    let jwks_uri = format!("{}/jwks.json", server.uri());

    Mock::given(method("GET"))
        .and(path("/issuer/.well-known/openid-configuration"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "issuer": format!("{}/issuer", server.uri()),
            "jwks_uri": jwks_uri,
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/jwks.json"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "keys": [jwk]
        })))
        .expect(1)
        .mount(&server)
        .await;

    let issuer = format!("{}/issuer", server.uri());
    let config = ServerConfig {
        auth_mode: AuthMode::Oidc,
        master_key_b64: Some(STANDARD.encode([0x11u8; CRYPTO_KEY_BYTE_LEN])),
        oidc_issuer_url: Some(issuer.clone()),
        oidc_client_id: Some("vsm-web".to_owned()),
        oidc_audience: Some("vsm-web".to_owned()),
        admin_oidc_groups: vec!["authentik admins".to_owned()],
        admin_emails: vec!["admin@example.com".to_owned()],
        admin_oidc_subs: vec!["sub-admin-direct".to_owned()],
        ..ServerConfig::default()
    };

    let (spy, counters) = CountingRepositoryStore::new();
    let wb = Arc::new(InMemoryWriteBehindStore::new());
    let state = build_test_app_state(
        config,
        spy.into_repositories(),
        wb,
        None,
        NotifierRegistry::new(),
        vsm_core::adapter::VendorRegistry::new(),
        None,
    );
    let app = build_router_with_state(state);

    // 1. Public /api/v1/auth/config succeeds without token
    let cfg_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/auth/config")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cfg_resp.status(), StatusCode::OK);
    let cfg_json: serde_json::Value =
        serde_json::from_slice(&cfg_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(cfg_json["authMode"], "oidc");
    assert_eq!(cfg_json["clientId"], "vsm-web");

    // 2. Protected routes return 401 without Authorization header
    for uri in [
        "/api/v1/auth/me",
        "/api/v1/groups",
        "/api/v1/targets",
        "/api/v1/promos",
        "/api/v1/settings/smtp",
        "/api/v1/alerts",
    ] {
        let resp = app
            .clone()
            .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::UNAUTHORIZED,
            "expected 401 on {uri}"
        );
    }

    let now = usize::try_from(Utc::now().timestamp()).unwrap();
    let mut header = Header::new(Algorithm::RS256);
    header.kid = Some("kid-1".to_owned());

    // 3. Authenticated non-admin gets 403 Forbidden
    let non_admin_jwt = jsonwebtoken::encode(
        &header,
        &TestClaims {
            sub: "regular-member".to_owned(),
            iss: issuer.clone(),
            aud: "vsm-web".to_owned(),
            exp: now + 600,
            nbf: now - 10,
            email: Some("user@example.com".to_owned()),
            name: Some("Member".to_owned()),
            groups: vec!["users".to_owned()],
            is_superuser: Some(false),
        },
        &key,
    )
    .unwrap();
    let member_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/targets")
                .header(AUTHORIZATION, format!("Bearer {non_admin_jwt}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(member_resp.status(), StatusCode::FORBIDDEN);

    // 4. Valid admin JWT succeeds AND second call hits 600s UserRecord cache (user_upserts stays 1)
    let admin_jwt = jsonwebtoken::encode(
        &header,
        &TestClaims {
            sub: "admin-cached".to_owned(),
            iss: issuer,
            aud: "vsm-web".to_owned(),
            exp: now + 600,
            nbf: now - 10,
            email: Some("ADMIN@EXAMPLE.COM".to_owned()),
            name: Some("Boss".to_owned()),
            groups: Vec::new(),
            is_superuser: None,
        },
        &key,
    )
    .unwrap();

    for _ in 0..3 {
        let ok_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/auth/me")
                    .header(AUTHORIZATION, format!("Bearer {admin_jwt}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ok_resp.status(), StatusCode::OK);
    }
    assert_eq!(counters.user_upserts.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn dev_bypass_loopback_vs_spoofed_headers_and_spa_fallback_vs_api_404() {
    let temp = TempDir::new().unwrap();
    std::fs::write(
        temp.path().join("index.html"),
        "<!doctype html><html><body>vsm-spa</body></html>",
    )
    .unwrap();

    let config = ServerConfig {
        static_dir: Some(temp.path().to_path_buf()),
        ..ServerConfig::default()
    };
    let (spy, _) = CountingRepositoryStore::new();
    let wb = Arc::new(InMemoryWriteBehindStore::new());
    let state = build_test_app_state(
        config,
        spy.into_repositories(),
        wb,
        None,
        NotifierRegistry::new(),
        vsm_core::adapter::VendorRegistry::new(),
        None,
    );
    let app = build_router_with_state(state);

    // IPv4 loopback succeeds
    let req_v4 = with_loopback_connect_info(
        Request::builder()
            .uri("/api/v1/auth/me")
            .body(Body::empty())
            .unwrap(),
    );
    assert_eq!(
        app.clone().oneshot(req_v4).await.unwrap().status(),
        StatusCode::OK
    );

    // IPv6 loopback succeeds
    let mut req_v6 = Request::builder()
        .uri("/api/v1/auth/me")
        .body(Body::empty())
        .unwrap();
    req_v6.extensions_mut().insert(ConnectInfo(SocketAddr::new(
        IpAddr::V6(Ipv6Addr::LOCALHOST),
        41235,
    )));
    assert_eq!(
        app.clone().oneshot(req_v6).await.unwrap().status(),
        StatusCode::OK
    );

    // Remote peer with spoofed forwarded headers MUST return 403
    let mut req_remote = Request::builder()
        .uri("/api/v1/auth/me")
        .header("x-forwarded-for", "127.0.0.1")
        .header("x-real-ip", "127.0.0.1")
        .header("forwarded", "for=127.0.0.1")
        .body(Body::empty())
        .unwrap();
    req_remote
        .extensions_mut()
        .insert(ConnectInfo(SocketAddr::new(
            IpAddr::V4(Ipv4Addr::new(203, 0, 113, 10)),
            41236,
        )));
    assert_eq!(
        app.clone().oneshot(req_remote).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );

    // Unmatched /api/* returns JSON 404 with ErrorEnvelope + x-request-id
    let api_404 = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/nonexistent")
                .header(HEADER_REQUEST_ID, "req-404-check")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(api_404.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        api_404
            .headers()
            .get(HEADER_REQUEST_ID)
            .and_then(|v| v.to_str().ok()),
        Some("req-404-check")
    );
    let err_json: serde_json::Value =
        serde_json::from_slice(&api_404.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(err_json["code"], "NOT_FOUND");
    assert_eq!(err_json["requestId"], "req-404-check");

    // Non-API route falls back to SPA index.html
    let spa_resp = app
        .oneshot(
            Request::builder()
                .uri("/dashboard")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(spa_resp.status(), StatusCode::OK);
    let body = String::from_utf8(
        spa_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(body.contains("vsm-spa"));
}

#[tokio::test]
async fn g7_static_dir_assets_404_no_redirect_and_dotted_spa_route_returns_index_html() {
    let temp = TempDir::new().unwrap();
    std::fs::write(
        temp.path().join("index.html"),
        "<!doctype html><html><body>vsm-spa-g7</body></html>",
    )
    .unwrap();
    std::fs::create_dir_all(temp.path().join("assets")).unwrap();
    std::fs::write(temp.path().join("assets/app.js"), "console.log('ok');").unwrap();

    let config = ServerConfig {
        static_dir: Some(temp.path().to_path_buf()),
        ..ServerConfig::default()
    };
    let (spy, _) = CountingRepositoryStore::new();
    let wb = Arc::new(InMemoryWriteBehindStore::new());
    let state = build_test_app_state(
        config,
        spy.into_repositories(),
        wb,
        None,
        NotifierRegistry::new(),
        vsm_core::adapter::VendorRegistry::new(),
        None,
    );
    let app = build_router_with_state(state);

    // 1. /assets and /assets/ return 404 JSON ErrorEnvelope directly (never 307 redirect)
    for uri in ["/assets", "/assets/", "/assets/missing.js", "/missing.css"] {
        let resp = app
            .clone()
            .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::NOT_FOUND,
            "expected 404 for {uri}"
        );
        let err_json: serde_json::Value =
            serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
        assert_eq!(err_json["code"], "NOT_FOUND");
    }

    // 2. Dotted SPA routes (like /targets/v1.0) return 200 index.html
    let spa_dotted = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/targets/v1.0")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(spa_dotted.status(), StatusCode::OK);
    let dotted_body = String::from_utf8(
        spa_dotted
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(dotted_body.contains("vsm-spa-g7"));

    // 3. Existing static asset under /assets/ serves normally
    let asset_ok = app
        .oneshot(
            Request::builder()
                .uri("/assets/app.js")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(asset_ok.status(), StatusCode::OK);
}
