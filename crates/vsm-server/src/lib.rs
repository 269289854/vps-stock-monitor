//! `vsm-server` library crate exposing configuration, repositories, authentication,
//! Redis Write-Behind flusher, staggered scheduler, application state, and Axum router.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod api;
pub mod auth;
pub mod config;
pub mod flusher;
pub mod repo;
pub mod scheduler;
pub mod state;
pub mod write_behind;

use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::Router;
use http::header::{AUTHORIZATION, CONTENT_TYPE};
use http::{HeaderName, Method};
use tower_http::cors::{Any, CorsLayer};
use tower_http::request_id::{MakeRequestUuid, PropagateRequestIdLayer, SetRequestIdLayer};
use tower_http::trace::TraceLayer;
use vsm_core::adapter::VendorRegistry;
use vsm_core::cache::TieredGroupCache;
use vsm_core::constants::{DEFAULT_REDIS_KEY_PREFIX, HEADER_REQUEST_ID};
use vsm_core::events::MonitorEventBus;
use vsm_core::notifiers::NotifierRegistry;
use vsm_core::polling::JitteredPollingStrategy;
use vsm_core::{InMemoryWriteBehindStore, WriteBehindStore};

use crate::auth::HybridAuthService;
use crate::config::ServerConfig;
use crate::flusher::PgWriteBehindFlusher;
use crate::repo::in_memory::InMemoryRepositoryStore;
use crate::state::{AppState, PromoHotCache, UnavailableSchedulerTrigger};
use crate::write_behind::ServerWriteBehindStore;

/// Builds the Axum router with a default in-memory `AppState` (primarily for smoke checks).
pub fn build_router() -> Router {
    let config = Arc::new(ServerConfig::default());
    let repos = InMemoryRepositoryStore::new().into_repositories();
    let cipher = Arc::new(
        config
            .build_cipher_or_dev_fallback()
            .unwrap_or_else(|_| vsm_core::crypto::EnvelopeCipher::from_bytes([0u8; 32])),
    );
    let server_write_behind = Arc::new(ServerWriteBehindStore::new(Arc::new(
        InMemoryWriteBehindStore::new(),
    )));
    let write_behind: Arc<dyn WriteBehindStore> =
        Arc::clone(&server_write_behind) as Arc<dyn WriteBehindStore>;
    let flusher = Arc::new(PgWriteBehindFlusher::new(Arc::clone(&write_behind), None));
    let http = reqwest::Client::new();
    let auth = Arc::new(HybridAuthService::new(
        Arc::clone(&config),
        Arc::clone(&repos.users),
        Arc::clone(&write_behind),
        http.clone(),
    ));
    let state = AppState {
        config,
        repos,
        cipher,
        cache: Arc::new(TieredGroupCache::new(DEFAULT_REDIS_KEY_PREFIX, None)),
        redis_cache: None,
        write_behind,
        server_write_behind,
        flusher,
        promo_cache: Arc::new(PromoHotCache::new(None)),
        registry: Arc::new(VendorRegistry::new()),
        notifiers: Arc::new(NotifierRegistry::new()),
        polling: Arc::new(JitteredPollingStrategy::default()),
        event_bus: MonitorEventBus::default(),
        auth,
        http,
        scheduler: Arc::new(UnavailableSchedulerTrigger),
    };
    build_router_with_state(state)
}

async fn strip_blank_request_id(mut req: Request<Body>, next: Next) -> Response {
    let is_blank = req
        .headers()
        .get(HEADER_REQUEST_ID)
        .is_some_and(|val| val.to_str().map(str::trim).is_ok_and(str::is_empty));
    if is_blank {
        req.headers_mut().remove(HEADER_REQUEST_ID);
    }
    next.run(req).await
}

/// Builds the full Axum router with `AppState`, CORS, `x-request-id` propagation, and tracing.
pub fn build_router_with_state(state: AppState) -> Router {
    let request_id_header = HeaderName::from_static(HEADER_REQUEST_ID);
    let total_count_header = HeaderName::from_static("x-total-count");
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers([AUTHORIZATION, CONTENT_TYPE, request_id_header.clone()])
        .expose_headers([request_id_header.clone(), total_count_header]);

    api::router(state)
        .layer(PropagateRequestIdLayer::new(request_id_header.clone()))
        .layer(TraceLayer::new_for_http())
        .layer(SetRequestIdLayer::new(request_id_header, MakeRequestUuid))
        .layer(middleware::from_fn(strip_blank_request_id))
        .layer(cors)
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use http::{Request, StatusCode};
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    use vsm_core::constants::{HEALTH_STATUS_OK, ROUTE_HEALTH, SERVICE_NAME};

    use super::*;

    #[tokio::test]
    async fn health_endpoint_returns_ok_and_request_id() {
        let app = build_router();
        let response = app
            .oneshot(
                Request::builder()
                    .uri(ROUTE_HEALTH)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        assert!(response.headers().contains_key(HEADER_REQUEST_ID));

        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(json["status"], HEALTH_STATUS_OK);
        assert_eq!(json["service"], SERVICE_NAME);
        assert_eq!(json["redis"], "l1_only");
    }
}
