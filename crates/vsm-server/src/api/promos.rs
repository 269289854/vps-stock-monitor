//! Three-tier promo code CRUD endpoints (`/api/v1/promos`), writing directly
//! to PostgreSQL and syncing the Redis/L1 hot promo cache.

use axum::extract::{Path, State};
use axum::Json;
use http::StatusCode;
use vsm_core::domain::{CreatePromoCmd, PromoCode, UpdatePromoCmd};

use crate::api::error::{parse_uuid, ApiError, ApiJson, RequestId};
use crate::auth::AuthenticatedAdmin;
use crate::state::AppState;

/// `GET /api/v1/promos` — lists all configured promo codes across all 3 scopes.
pub async fn list_promos(
    State(state): State<AppState>,
    AuthenticatedAdmin(_admin): AuthenticatedAdmin,
    req_id: RequestId,
) -> Result<Json<Vec<PromoCode>>, ApiError> {
    let promos = state
        .promo_cache
        .get_or_load(state.repos.promos.as_ref())
        .await
        .map_err(|err| ApiError::new(&req_id.0, err))?;
    Ok(Json(promos))
}

/// `POST /api/v1/promos` — creates a new vendor, group, or target promo code.
pub async fn create_promo(
    State(state): State<AppState>,
    AuthenticatedAdmin(_admin): AuthenticatedAdmin,
    req_id: RequestId,
    ApiJson(cmd): ApiJson<CreatePromoCmd>,
) -> Result<(StatusCode, Json<PromoCode>), ApiError> {
    let created = state
        .repos
        .promos
        .create_promo(cmd)
        .await
        .map_err(|err| ApiError::new(&req_id.0, err))?;
    if let Err(err) = state.promo_cache.refresh(state.repos.promos.as_ref()).await {
        tracing::warn!(error = %err, "failed to refresh PromoHotCache after create");
    }
    Ok((StatusCode::CREATED, Json(created)))
}

/// `PATCH /api/v1/promos/{id}` — updates an existing promo code.
pub async fn update_promo(
    State(state): State<AppState>,
    AuthenticatedAdmin(_admin): AuthenticatedAdmin,
    req_id: RequestId,
    Path(raw_id): Path<String>,
    ApiJson(cmd): ApiJson<UpdatePromoCmd>,
) -> Result<Json<PromoCode>, ApiError> {
    let id = parse_uuid(&raw_id, "id").map_err(|err| ApiError::new(&req_id.0, err))?;
    let updated = state
        .repos
        .promos
        .update_promo(id, cmd)
        .await
        .map_err(|err| ApiError::new(&req_id.0, err))?;
    if let Err(err) = state.promo_cache.refresh(state.repos.promos.as_ref()).await {
        tracing::warn!(error = %err, "failed to refresh PromoHotCache after update");
    }
    Ok(Json(updated))
}

/// `DELETE /api/v1/promos/{id}` — deletes an existing promo code.
pub async fn delete_promo(
    State(state): State<AppState>,
    AuthenticatedAdmin(_admin): AuthenticatedAdmin,
    req_id: RequestId,
    Path(raw_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let id = parse_uuid(&raw_id, "id").map_err(|err| ApiError::new(&req_id.0, err))?;
    state
        .repos
        .promos
        .delete_promo(id)
        .await
        .map_err(|err| ApiError::new(&req_id.0, err))?;
    if let Err(err) = state.promo_cache.refresh(state.repos.promos.as_ref()).await {
        tracing::warn!(error = %err, "failed to refresh PromoHotCache after delete");
    }
    Ok(StatusCode::NO_CONTENT)
}
