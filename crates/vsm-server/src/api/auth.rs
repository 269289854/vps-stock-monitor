//! Authentication configuration and current-user endpoints.

use axum::extract::State;
use axum::Json;
use serde::Serialize;
use vsm_core::domain::{AuthMode, UserRecord};

use crate::auth::AuthenticatedAdmin;
use crate::state::AppState;

/// Public authentication configuration payload returned by `GET /api/v1/auth/config`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthConfigResponse {
    pub auth_mode: AuthMode,
    pub issuer_url: Option<String>,
    pub client_id: Option<String>,
    pub scopes: Vec<&'static str>,
}

/// `GET /api/v1/auth/config` — public OIDC/dev-bypass bootstrap metadata.
pub async fn get_auth_config(State(state): State<AppState>) -> Json<AuthConfigResponse> {
    let (issuer_url, client_id) = if state.config.auth_mode == AuthMode::Oidc {
        (
            state.config.oidc_issuer_url.clone(),
            state.config.oidc_client_id.clone(),
        )
    } else {
        (None, None)
    };

    Json(AuthConfigResponse {
        auth_mode: state.config.auth_mode,
        issuer_url,
        client_id,
        scopes: vec!["openid", "profile", "email"],
    })
}

/// `GET /api/v1/auth/me` — returns the authenticated administrator user record.
pub async fn get_me(AuthenticatedAdmin(user): AuthenticatedAdmin) -> Json<UserRecord> {
    Json(user)
}
