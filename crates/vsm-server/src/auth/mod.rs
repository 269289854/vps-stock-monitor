//! Strict administrator-only authentication & authorization service.
//!
//! Supports `AuthMode::Oidc` (Authentik RS256 JWKS + `AdminRolePolicy`) and
//! `AuthMode::DevBypass` (TCP loopback `ConnectInfo<SocketAddr>` only), caching
//! resolved `UserRecord` entries in `WriteBehindStore` (`600s` TTL) to avoid
//! per-request PostgreSQL `UPSERT users` writes.

pub mod dev_bypass;
pub mod oidc;

use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::{ConnectInfo, FromRef, FromRequestParts};
use http::request::Parts;
use http::HeaderMap;
use vsm_core::domain::{AuthMode, UserRecord};
use vsm_core::error::CoreError;
use vsm_core::traits::UserRepository;
use vsm_core::WriteBehindStore;

use crate::api::error::{ApiError, RequestId};
use crate::config::ServerConfig;

use self::dev_bypass::authenticate_dev_bypass;
use self::oidc::OidcValidator;

pub const ADMIN_USER_ROLE: &str = "admin";
pub const DEV_BYPASS_OIDC_SUB: &str = "dev-bypass-local";
pub const DEV_BYPASS_EMAIL: &str = "dev-admin@localhost";
pub const DEV_BYPASS_DISPLAY_NAME: &str = "Local Dev Admin";
pub const USER_CACHE_TTL_SECS: u64 = 600;

/// Strict admin-only authorization policy matching `is_superuser`,
/// `ADMIN_OIDC_GROUPS` (case-insensitive), `ADMIN_EMAILS` (lowercased),
/// or `ADMIN_OIDC_SUBS`.
#[derive(Debug, Clone)]
pub struct AdminRolePolicy {
    admin_oidc_groups: Vec<String>,
    admin_emails: Vec<String>,
    admin_oidc_subs: Vec<String>,
}

impl AdminRolePolicy {
    /// Builds an `AdminRolePolicy` from `ServerConfig`.
    #[must_use]
    pub fn from_config(config: &ServerConfig) -> Self {
        Self {
            admin_oidc_groups: config
                .admin_oidc_groups
                .iter()
                .map(|g| g.trim().to_ascii_lowercase())
                .filter(|g| !g.is_empty())
                .collect(),
            admin_emails: config
                .admin_emails
                .iter()
                .map(|e| e.trim().to_ascii_lowercase())
                .filter(|e| !e.is_empty())
                .collect(),
            admin_oidc_subs: config
                .admin_oidc_subs
                .iter()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect(),
        }
    }

    /// Returns `true` iff the authenticated identity satisfies at least one admin predicate.
    #[must_use]
    pub fn is_admin(
        &self,
        sub: &str,
        email: Option<&str>,
        email_verified: Option<bool>,
        groups: &[String],
        is_superuser: Option<bool>,
    ) -> bool {
        if is_superuser == Some(true) {
            return true;
        }
        let sub_trimmed = sub.trim();
        if !sub_trimmed.is_empty() && self.admin_oidc_subs.iter().any(|s| s == sub_trimmed) {
            return true;
        }
        if email_verified != Some(false) {
            if let Some(lower_email) = email
                .map(|e| e.trim().to_ascii_lowercase())
                .filter(|e| !e.is_empty())
            {
                if self.admin_emails.iter().any(|e| e == &lower_email) {
                    return true;
                }
            }
        }
        groups.iter().any(|group| {
            let normalized = group.trim().to_ascii_lowercase();
            !normalized.is_empty() && self.admin_oidc_groups.iter().any(|g| g == &normalized)
        })
    }
}

/// Hybrid authentication service dispatching `AuthMode::Oidc` vs `AuthMode::DevBypass`.
pub struct HybridAuthService {
    config: Arc<ServerConfig>,
    users: Arc<dyn UserRepository>,
    write_behind: Arc<dyn WriteBehindStore>,
    oidc: OidcValidator,
}

impl HybridAuthService {
    /// Constructs a new `HybridAuthService`.
    #[must_use]
    pub fn new(
        config: Arc<ServerConfig>,
        users: Arc<dyn UserRepository>,
        write_behind: Arc<dyn WriteBehindStore>,
        http: reqwest::Client,
    ) -> Self {
        let oidc = OidcValidator::new(Arc::clone(&config), http);
        Self {
            config,
            users,
            write_behind,
            oidc,
        }
    }

    /// Authenticates and authorizes an administrator for an incoming request.
    pub async fn authenticate(
        &self,
        headers: &HeaderMap,
        peer_addr: Option<SocketAddr>,
    ) -> Result<UserRecord, CoreError> {
        match self.config.auth_mode {
            AuthMode::Oidc => {
                self.oidc
                    .authenticate(self.users.as_ref(), self.write_behind.as_ref(), headers)
                    .await
            }
            AuthMode::DevBypass => {
                authenticate_dev_bypass(
                    self.users.as_ref(),
                    Some(self.write_behind.as_ref()),
                    peer_addr,
                )
                .await
            }
        }
    }
}

/// Axum extractor enforcing strict administrator access (`401` unauthenticated, `403` non-admin).
#[derive(Debug, Clone)]
pub struct AuthenticatedAdmin(pub UserRecord);

impl<S> FromRequestParts<S> for AuthenticatedAdmin
where
    S: Send + Sync,
    Arc<HybridAuthService>: FromRef<S>,
{
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let RequestId(request_id) = RequestId::from_request_parts(parts, state)
            .await
            .unwrap_or_else(|err| match err {});
        let auth = Arc::<HybridAuthService>::from_ref(state);
        let peer_addr = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|info| info.0);

        let user = auth
            .authenticate(&parts.headers, peer_addr)
            .await
            .map_err(|err| ApiError::new(&request_id, err))?;

        if user.role != ADMIN_USER_ROLE {
            return Err(ApiError::new(
                &request_id,
                CoreError::Forbidden("administrator role is required".to_owned()),
            ));
        }

        Ok(Self(user))
    }
}
