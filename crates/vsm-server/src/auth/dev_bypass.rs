//! Loopback-only local development authentication (`AuthMode::DevBypass`).
//!
//! Strictly inspects TCP `ConnectInfo<SocketAddr>` and ignores forwarded headers.

use std::net::SocketAddr;
use std::time::Duration;

use vsm_core::domain::{UpsertUserCmd, UserRecord};
use vsm_core::error::CoreError;
use vsm_core::traits::UserRepository;
use vsm_core::WriteBehindStore;

use super::{
    ADMIN_USER_ROLE, DEV_BYPASS_DISPLAY_NAME, DEV_BYPASS_EMAIL, DEV_BYPASS_OIDC_SUB,
    USER_CACHE_TTL_SECS,
};

/// Validates that `peer_addr` is present and loopback (`127.0.0.1` / `::1`),
/// then returns the cached or upserted deterministic local administrator user.
pub async fn authenticate_dev_bypass(
    users: &dyn UserRepository,
    write_behind: Option<&dyn WriteBehindStore>,
    peer_addr: Option<SocketAddr>,
) -> Result<UserRecord, CoreError> {
    match peer_addr {
        Some(addr) if addr.ip().is_loopback() => {}
        Some(_) => {
            return Err(CoreError::Forbidden(
                "dev_bypass authentication is restricted to loopback connections".to_owned(),
            ));
        }
        None => {
            return Err(CoreError::Unauthorized(
                "missing peer socket address for dev_bypass authentication".to_owned(),
            ));
        }
    }

    if let Some(wb) = write_behind {
        if let Ok(Some(cached)) = wb.get_cached_user(DEV_BYPASS_OIDC_SUB).await {
            if cached.role == ADMIN_USER_ROLE {
                return Ok(cached);
            }
        }
    }

    let user = users
        .upsert_user(UpsertUserCmd {
            oidc_sub: DEV_BYPASS_OIDC_SUB.to_owned(),
            email: Some(DEV_BYPASS_EMAIL.to_owned()),
            display_name: Some(DEV_BYPASS_DISPLAY_NAME.to_owned()),
            role: ADMIN_USER_ROLE.to_owned(),
        })
        .await?;

    if let Some(wb) = write_behind {
        let _ = wb
            .set_cached_user(&user, Duration::from_secs(USER_CACHE_TTL_SECS))
            .await;
    }

    Ok(user)
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
    use std::sync::Arc;

    use axum::body::Body;
    use axum::extract::{ConnectInfo, FromRef};
    use axum::routing::get;
    use axum::Router;
    use http::{Request, StatusCode};
    use tower::ServiceExt;
    use vsm_core::InMemoryWriteBehindStore;

    use super::*;
    use crate::auth::{AuthenticatedAdmin, HybridAuthService};
    use crate::config::ServerConfig;
    use crate::repo::in_memory::InMemoryRepositoryStore;

    #[derive(Clone)]
    struct AuthOnlyState {
        auth: Arc<HybridAuthService>,
    }

    impl FromRef<AuthOnlyState> for Arc<HybridAuthService> {
        fn from_ref(state: &AuthOnlyState) -> Self {
            Arc::clone(&state.auth)
        }
    }

    #[tokio::test]
    async fn loopback_ipv4_and_ipv6_succeed_and_missing_or_remote_peer_fail_closed() {
        let store = InMemoryRepositoryStore::new();
        let wb = InMemoryWriteBehindStore::new();

        let v4_ok = authenticate_dev_bypass(
            &store,
            Some(&wb),
            Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 51234)),
        )
        .await
        .unwrap();
        assert_eq!(v4_ok.oidc_sub, DEV_BYPASS_OIDC_SUB);
        assert_eq!(v4_ok.role, ADMIN_USER_ROLE);

        let v6_ok = authenticate_dev_bypass(
            &store,
            Some(&wb),
            Some(SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), 51235)),
        )
        .await
        .unwrap();
        assert_eq!(v6_ok.oidc_sub, DEV_BYPASS_OIDC_SUB);

        let remote_err = authenticate_dev_bypass(
            &store,
            Some(&wb),
            Some(SocketAddr::new(
                IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5)),
                8080,
            )),
        )
        .await
        .unwrap_err();
        assert!(matches!(remote_err, CoreError::Forbidden(_)));

        let missing_err = authenticate_dev_bypass(&store, Some(&wb), None)
            .await
            .unwrap_err();
        assert!(matches!(missing_err, CoreError::Unauthorized(_)));
    }

    #[tokio::test]
    async fn extractor_ignores_spoofed_forwarded_headers_and_fails_closed_without_connect_info() {
        async fn protected(AuthenticatedAdmin(user): AuthenticatedAdmin) -> String {
            user.oidc_sub
        }

        let config = Arc::new(ServerConfig::default());
        let store = Arc::new(InMemoryRepositoryStore::new());
        let wb = Arc::new(InMemoryWriteBehindStore::new());
        let auth = Arc::new(HybridAuthService::new(
            config,
            store,
            wb,
            reqwest::Client::new(),
        ));
        let app = Router::new()
            .route("/protected", get(protected))
            .with_state(AuthOnlyState { auth });

        let mut ok_req = Request::builder()
            .uri("/protected")
            .body(Body::empty())
            .unwrap();
        ok_req.extensions_mut().insert(ConnectInfo(SocketAddr::new(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            40001,
        )));
        let ok_resp = app.clone().oneshot(ok_req).await.unwrap();
        assert_eq!(ok_resp.status(), StatusCode::OK);

        let mut spoofed_req = Request::builder()
            .uri("/protected")
            .header("x-forwarded-for", "127.0.0.1")
            .header("forwarded", "for=127.0.0.1")
            .header("x-real-ip", "127.0.0.1")
            .header("host", "127.0.0.1:8080")
            .body(Body::empty())
            .unwrap();
        spoofed_req
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::new(
                IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5)),
                40002,
            )));
        let spoofed_resp = app.clone().oneshot(spoofed_req).await.unwrap();
        assert_eq!(spoofed_resp.status(), StatusCode::FORBIDDEN);

        let missing_req = Request::builder()
            .uri("/protected")
            .body(Body::empty())
            .unwrap();
        let missing_resp = app.oneshot(missing_req).await.unwrap();
        assert_eq!(missing_resp.status(), StatusCode::UNAUTHORIZED);
    }
}
