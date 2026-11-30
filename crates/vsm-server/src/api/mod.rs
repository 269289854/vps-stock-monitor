//! HTTP REST, SSE, and SPA router tree.

pub mod alerts;
pub mod auth;
pub mod error;
pub mod events;
pub mod promos;
pub mod settings;
pub mod targets;

use std::path::PathBuf;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, patch, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use http::{Method, StatusCode};
use serde::Serialize;
use tower::ServiceExt;
use tower_http::services::{ServeDir, ServeFile};
use vsm_core::constants::{API_PREFIX, HEALTH_STATUS_OK, ROUTE_HEALTH, SERVICE_NAME};
use vsm_core::error::CoreError;
use vsm_core::FlushStatusRecord;

use crate::auth::AuthenticatedAdmin;
use crate::state::AppState;

use self::error::{ApiError, RequestId};

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct HealthResponse {
    status: &'static str,
    service: &'static str,
    redis: &'static str,
    last_flush_at: Option<DateTime<Utc>>,
    last_flush_status: String,
    groups_flushed: usize,
    targets_flushed: usize,
    events_flushed: usize,
    price_history_flushed: usize,
    audit_logs_flushed: usize,
    error_message: Option<String>,
}

/// `GET /health` — process + Redis DB 5 health check (**0 PostgreSQL queries**) returning
/// the most recent Write-Behind PG batch flush metadata (`vsm:v1:wb:flush:last`).
async fn health_handler(State(state): State<AppState>) -> Json<HealthResponse> {
    let (redis_status, flush_opt) = match &state.redis_cache {
        Some(redis) => match redis.get_string("wb:flush:last").await {
            Ok(Some(raw)) => ("ok", serde_json::from_str::<FlushStatusRecord>(&raw).ok()),
            Ok(None) => (
                "ok",
                state.write_behind.get_flush_status().await.ok().flatten(),
            ),
            Err(err) => {
                tracing::warn!(error = %err, "Redis health check degraded; using L1 flush status");
                (
                    "degraded",
                    state.write_behind.get_flush_status().await.ok().flatten(),
                )
            }
        },
        None => (
            "l1_only",
            state.write_behind.get_flush_status().await.ok().flatten(),
        ),
    };

    let flush = flush_opt.unwrap_or_else(|| FlushStatusRecord {
        last_flush_at: None,
        last_flush_status: "never".to_owned(),
        ..FlushStatusRecord::default()
    });

    Json(HealthResponse {
        status: HEALTH_STATUS_OK,
        service: SERVICE_NAME,
        redis: redis_status,
        last_flush_at: flush.last_flush_at,
        last_flush_status: flush.last_flush_status,
        groups_flushed: flush.groups_flushed,
        targets_flushed: flush.targets_flushed,
        events_flushed: flush.events_flushed,
        price_history_flushed: flush.price_history_flushed,
        audit_logs_flushed: flush.audit_logs_flushed,
        error_message: flush.error_message,
    })
}

/// `POST /api/v1/admin/flush-now` — immediately flushes pending Redis Write-Behind batches
/// to PostgreSQL (or discards on PG failure per Fire-and-Drop).
async fn admin_flush_now(
    State(state): State<AppState>,
    AuthenticatedAdmin(_admin): AuthenticatedAdmin,
    req_id: RequestId,
) -> Result<Json<FlushStatusRecord>, ApiError> {
    let status = state
        .flusher
        .flush_now()
        .await
        .map_err(|err| ApiError::new(&req_id.0, err))?;
    Ok(Json(status))
}

async fn api_not_found(req_id: RequestId) -> ApiError {
    ApiError::new(
        req_id.0,
        CoreError::NotFound("API endpoint not found".to_owned()),
    )
}

async fn api_method_not_allowed(req_id: RequestId) -> ApiError {
    ApiError::method_not_allowed(req_id.0, "Method not allowed")
}

fn percent_decode_lossy(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push(((h << 4) | l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn has_unsafe_path_or_dotfile(raw_path: &str) -> bool {
    let once = percent_decode_lossy(raw_path);
    let twice = percent_decode_lossy(&once);
    for candidate in [raw_path, once.as_str(), twice.as_str()] {
        if candidate.contains('\0') || candidate.contains('\\') {
            return true;
        }
        for seg in candidate.split('/') {
            if seg == ".." || seg == "." || (!seg.is_empty() && seg.starts_with('.')) {
                return true;
            }
        }
    }
    false
}

const STATIC_ASSET_EXTENSIONS: &[&str] = &[
    "js", "mjs", "css", "map", "png", "jpg", "jpeg", "gif", "svg", "ico", "woff", "woff2", "ttf",
    "eot", "json", "txt", "webp", "wasm", "xml",
];

fn is_static_asset_request(path: &str) -> bool {
    if path == "/assets" || path.starts_with("/assets/") {
        return true;
    }
    let last_seg = path.rsplit('/').next().unwrap_or("");
    match last_seg.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => {
            let lower_ext = ext.to_ascii_lowercase();
            STATIC_ASSET_EXTENSIONS.contains(&lower_ext.as_str())
        }
        _ => false,
    }
}

async fn serve_spa_or_static(static_dir: PathBuf, req: Request) -> Response {
    let req_id = req
        .extensions()
        .get::<tower_http::request_id::RequestId>()
        .and_then(|ext| ext.header_value().to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| RequestId::from_headers(req.headers()).0);

    let method = req.method().clone();
    if method != Method::GET && method != Method::HEAD {
        return ApiError::method_not_allowed(req_id, "Method not allowed").into_response();
    }

    let raw_path = req.uri().path().to_owned();
    if has_unsafe_path_or_dotfile(&raw_path) {
        return ApiError::new(req_id, CoreError::NotFound("Resource not found".to_owned()))
            .into_response();
    }

    if raw_path == "/assets" || raw_path == "/assets/" {
        return ApiError::new(
            req_id,
            CoreError::NotFound("Static asset not found".to_owned()),
        )
        .into_response();
    }

    let asset_request = is_static_asset_request(&raw_path);
    let Ok(resp) = ServeDir::new(&static_dir).oneshot(req).await;
    if resp.status() != StatusCode::NOT_FOUND {
        return resp.map(Body::new);
    }

    if asset_request {
        return ApiError::new(
            req_id,
            CoreError::NotFound("Static asset not found".to_owned()),
        )
        .into_response();
    }

    let spa_index = static_dir.join("index.html");
    let fallback_req = match Request::builder()
        .method(method)
        .uri("/index.html")
        .body(Body::empty())
    {
        Ok(r) => r,
        Err(err) => {
            return ApiError::new(
                req_id,
                CoreError::Internal(format!("failed to build SPA fallback request: {err}")),
            )
            .into_response();
        }
    };
    match ServeFile::new(spa_index).oneshot(fallback_req).await {
        Ok(resp) => resp.map(Body::new),
        Err(err) => match err {},
    }
}

/// Mounts `/health`, all `/api/v1/**` REST/SSE routes, JSON 404 `/api/*` fallback,
/// JSON `405 Method Not Allowed` fallback, and optional `STATIC_DIR` SPA fallback onto an Axum `Router`.
pub fn router(state: AppState) -> Router {
    let static_dir = state.config.static_dir.clone();

    let api_v1 = Router::new()
        .route("/auth/config", get(auth::get_auth_config))
        .route("/auth/me", get(auth::get_me))
        .route("/groups", get(targets::list_groups))
        .route("/targets", get(targets::list_targets))
        .route("/targets/{id}", patch(targets::update_target))
        .route("/targets/{id}/history", get(targets::get_target_history))
        .route("/targets/{id}/events", get(targets::get_target_events))
        .route(
            "/targets/{id}/price-history",
            get(targets::get_target_price_history),
        )
        .route("/probes/trigger", post(targets::trigger_probe))
        .route("/discovery/trigger", post(targets::trigger_discovery))
        .route("/admin/flush-now", post(admin_flush_now))
        .route(
            "/promos",
            get(promos::list_promos).post(promos::create_promo),
        )
        .route(
            "/promos/{id}",
            patch(promos::update_promo).delete(promos::delete_promo),
        )
        .route(
            "/settings/smtp",
            get(settings::get_smtp_settings).put(settings::update_smtp_settings),
        )
        .route("/settings/smtp/test", post(settings::test_smtp_settings))
        .route("/alerts", get(alerts::list_alerts))
        .route("/events/stream", get(events::stream_events))
        .route("/", any(api_not_found))
        .fallback(api_not_found)
        .method_not_allowed_fallback(api_method_not_allowed);

    let api_root = Router::new()
        .route("/", any(api_not_found))
        .nest("/v1", api_v1)
        .fallback(api_not_found)
        .method_not_allowed_fallback(api_method_not_allowed);

    let api_v1_trailing = format!("{API_PREFIX}/");

    let base_router = Router::new()
        .route(ROUTE_HEALTH, get(health_handler))
        .route("/api/", any(api_not_found))
        .route(&api_v1_trailing, any(api_not_found))
        .nest("/api", api_root)
        .with_state(state)
        .method_not_allowed_fallback(api_method_not_allowed);

    match static_dir {
        Some(dir) => {
            base_router.fallback(move |req: Request| serve_spa_or_static(dir.clone(), req))
        }
        None => base_router,
    }
}
