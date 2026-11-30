//! Authentik OIDC RS256 JWKS JWT validator with discovery caching,
//! singleflight key-rotation refresh, `spawn_blocking` RSA verification,
//! and strict `AdminRolePolicy` enforcement (zero non-admin access).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use http::header::AUTHORIZATION;
use http::HeaderMap;
use jsonwebtoken::jwk::{AlgorithmParameters, JwkSet, KeyAlgorithm, PublicKeyUse};
use jsonwebtoken::{Algorithm, DecodingKey, Validation};
use serde::Deserialize;
use tokio::sync::{Mutex, RwLock};
use url::Url;
use vsm_core::domain::{UpsertUserCmd, UserRecord};
use vsm_core::error::CoreError;
use vsm_core::traits::UserRepository;
use vsm_core::WriteBehindStore;

use crate::config::ServerConfig;

use super::{AdminRolePolicy, ADMIN_USER_ROLE, USER_CACHE_TTL_SECS};

const OIDC_HTTP_TIMEOUT_SECS: u64 = 10;
const JWKS_CACHE_TTL_SECS: u64 = 300;
const DEFAULT_JWKS_REFRESH_COOLDOWN_SECS: u64 = 15;
const JWT_LEEWAY_SECS: u64 = 60;
const OIDC_WELL_KNOWN_SUFFIX: &str = "/.well-known/openid-configuration";
const BEARER_PREFIX: &str = "Bearer ";

#[derive(Debug, Deserialize)]
struct OidcDiscoveryDoc {
    jwks_uri: String,
}

#[derive(Debug, Deserialize)]
struct OidcClaims {
    sub: String,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    email_verified: Option<bool>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    preferred_username: Option<String>,
    #[serde(default)]
    groups: Vec<String>,
    #[serde(default)]
    is_superuser: Option<bool>,
}

/// Verified OIDC administrator identity extracted from RS256 JWT claims.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedOidcIdentity {
    pub oidc_sub: String,
    pub email: Option<String>,
    pub display_name: Option<String>,
    pub role: String,
}

struct CachedJwks {
    keys_by_kid: HashMap<String, DecodingKey>,
    single_fallback_key: Option<DecodingKey>,
    fetched_at: Instant,
    generation: u64,
}

impl CachedJwks {
    fn lookup(&self, kid: Option<&str>) -> Option<DecodingKey> {
        match kid.map(str::trim).filter(|k| !k.is_empty()) {
            Some(k) => self.keys_by_kid.get(k).cloned(),
            None => self.single_fallback_key.clone(),
        }
    }
}

/// Validates OIDC Bearer JWTs using `RS256`, cached JWKS keys, and `AdminRolePolicy`.
pub struct OidcValidator {
    config: Arc<ServerConfig>,
    policy: AdminRolePolicy,
    http: reqwest::Client,
    cache: RwLock<Option<CachedJwks>>,
    refresh_lock: Mutex<()>,
    last_unmatched_refresh_at: Mutex<Option<Instant>>,
    refresh_cooldown: Duration,
}

impl OidcValidator {
    /// Creates a new `OidcValidator`.
    #[must_use]
    pub fn new(config: Arc<ServerConfig>, http: reqwest::Client) -> Self {
        let policy = AdminRolePolicy::from_config(&config);
        Self {
            config,
            policy,
            http,
            cache: RwLock::new(None),
            refresh_lock: Mutex::new(()),
            last_unmatched_refresh_at: Mutex::new(None),
            refresh_cooldown: Duration::from_secs(DEFAULT_JWKS_REFRESH_COOLDOWN_SECS),
        }
    }

    /// Overrides the minimum cooldown between unmatched-`kid` JWKS refreshes.
    #[must_use]
    pub const fn with_refresh_cooldown(mut self, cooldown: Duration) -> Self {
        self.refresh_cooldown = cooldown;
        self
    }

    /// Authenticates an incoming HTTP request using `Authorization: Bearer <jwt>`,
    /// enforcing strict admin-only access (`401` unauthenticated, `403` non-admin) and
    /// caching resolved `UserRecord` entries in `WriteBehindStore` (`600s` TTL).
    pub async fn authenticate(
        &self,
        users: &dyn UserRepository,
        write_behind: &dyn WriteBehindStore,
        headers: &HeaderMap,
    ) -> Result<UserRecord, CoreError> {
        let token = extract_bearer_token(headers)?;
        let identity = self.verify_token(token).await?;

        if let Ok(Some(cached)) = write_behind.get_cached_user(&identity.oidc_sub).await {
            if cached.email == identity.email
                && cached.display_name == identity.display_name
                && cached.role == identity.role
            {
                return Ok(cached);
            }
        }

        let user = users
            .upsert_user(UpsertUserCmd {
                oidc_sub: identity.oidc_sub,
                email: identity.email,
                display_name: identity.display_name,
                role: identity.role,
            })
            .await?;

        if let Err(err) = write_behind
            .set_cached_user(&user, Duration::from_secs(USER_CACHE_TTL_SECS))
            .await
        {
            tracing::warn!(error = %err, "failed to cache OIDC UserRecord in WriteBehindStore");
        }

        Ok(user)
    }

    /// Verifies an OIDC JWT strictly with `Algorithm::RS256` inside `spawn_blocking`,
    /// then enforces `AdminRolePolicy`.
    pub async fn verify_token(&self, token: &str) -> Result<VerifiedOidcIdentity, CoreError> {
        let issuer = self.config.oidc_issuer_url.as_deref().ok_or_else(|| {
            CoreError::InvalidConfig("OIDC issuer URL is not configured".to_owned())
        })?;
        let audience = self.config.effective_oidc_audience().ok_or_else(|| {
            CoreError::InvalidConfig("OIDC audience/client_id is not configured".to_owned())
        })?;

        if token.split('.').count() == 5 {
            return Err(CoreError::Unauthorized(
                "encrypted JWT (JWE) is not supported; disable Encryption Key on the OIDC provider and keep only RS256 Signing Key".to_owned(),
            ));
        }

        let header = jsonwebtoken::decode_header(token)
            .map_err(|_| CoreError::Unauthorized("malformed JWT header".to_owned()))?;
        if header.alg != Algorithm::RS256 {
            return Err(CoreError::Unauthorized(
                "unsupported JWT signing algorithm".to_owned(),
            ));
        }

        let decoding_key = self.resolve_decoding_key(header.kid.as_deref()).await?;

        let base_issuer = issuer.trim().trim_end_matches('/');
        let issuer_with_slash = format!("{base_issuer}/");

        let mut validation = Validation::new(Algorithm::RS256);
        validation.leeway = JWT_LEEWAY_SECS;
        validation.validate_exp = true;
        validation.validate_nbf = true;
        validation.set_audience(&[audience]);
        validation.set_issuer(&[base_issuer, issuer_with_slash.as_str()]);
        validation.set_required_spec_claims(&["exp", "sub", "iss", "aud"]);

        let token_owned = token.to_owned();
        let token_data = tokio::task::spawn_blocking(move || {
            jsonwebtoken::decode::<OidcClaims>(&token_owned, &decoding_key, &validation)
        })
        .await
        .map_err(|err| CoreError::Internal(format!("JWT verification task failed: {err}")))?
        .map_err(|err| CoreError::Unauthorized(format!("invalid OIDC token: {err}")))?;

        let claims = token_data.claims;
        let sub = claims.sub.trim();
        if sub.is_empty() {
            return Err(CoreError::Unauthorized(
                "OIDC token missing non-empty sub claim".to_owned(),
            ));
        }

        let email = claims
            .email
            .map(|e| e.trim().to_owned())
            .filter(|e| !e.is_empty());
        let display_name = claims
            .name
            .or(claims.preferred_username)
            .map(|n| n.trim().to_owned())
            .filter(|n| !n.is_empty());

        if !self.policy.is_admin(
            sub,
            email.as_deref(),
            claims.email_verified,
            &claims.groups,
            claims.is_superuser,
        ) {
            return Err(CoreError::Forbidden(
                "administrator role is required".to_owned(),
            ));
        }

        Ok(VerifiedOidcIdentity {
            oidc_sub: sub.to_owned(),
            email,
            display_name,
            role: ADMIN_USER_ROLE.to_owned(),
        })
    }

    async fn resolve_decoding_key(&self, kid: Option<&str>) -> Result<DecodingKey, CoreError> {
        let ttl = Duration::from_secs(JWKS_CACHE_TTL_SECS);
        let mut seen_generation: Option<u64> = None;

        {
            let guard = self.cache.read().await;
            if let Some(cached) = guard.as_ref() {
                seen_generation = Some(cached.generation);
                if cached.fetched_at.elapsed() < ttl {
                    if let Some(key) = cached.lookup(kid) {
                        return Ok(key);
                    }
                }
            }
        }

        let _refresh_guard = self.refresh_lock.lock().await;

        let current_generation = {
            let guard = self.cache.read().await;
            if let Some(cached) = guard.as_ref() {
                if Some(cached.generation) != seen_generation && cached.fetched_at.elapsed() < ttl {
                    if let Some(key) = cached.lookup(kid) {
                        return Ok(key);
                    }
                }
                cached.generation
            } else {
                0
            }
        };

        {
            let miss_guard = self.last_unmatched_refresh_at.lock().await;
            if let Some(last_miss) = *miss_guard {
                if last_miss.elapsed() < self.refresh_cooldown {
                    return Err(CoreError::Unauthorized(
                        "matching signing key not found in OIDC JWKS".to_owned(),
                    ));
                }
            }
        }

        let refreshed = self
            .fetch_jwks(current_generation.saturating_add(1))
            .await?;
        let resolved = refreshed.lookup(kid);
        {
            let mut write_guard = self.cache.write().await;
            *write_guard = Some(refreshed);
        }

        match resolved {
            Some(key) => Ok(key),
            None => {
                let mut miss_guard = self.last_unmatched_refresh_at.lock().await;
                *miss_guard = Some(Instant::now());
                Err(CoreError::Unauthorized(
                    "matching signing key not found in OIDC JWKS".to_owned(),
                ))
            }
        }
    }

    async fn fetch_jwks(&self, generation: u64) -> Result<CachedJwks, CoreError> {
        let issuer = self.config.oidc_issuer_url.as_deref().ok_or_else(|| {
            CoreError::InvalidConfig("OIDC issuer URL is not configured".to_owned())
        })?;
        let discovery_url = format!(
            "{}{OIDC_WELL_KNOWN_SUFFIX}",
            issuer.trim().trim_end_matches('/')
        );
        let timeout = Duration::from_secs(OIDC_HTTP_TIMEOUT_SECS);

        let discovery_resp = self
            .http
            .get(&discovery_url)
            .timeout(timeout)
            .send()
            .await
            .map_err(|err| {
                if err.is_timeout() {
                    CoreError::UpstreamTimeout("OIDC discovery request timed out".to_owned())
                } else {
                    CoreError::Upstream(format!("OIDC discovery request failed: {err}"))
                }
            })?;

        if !discovery_resp.status().is_success() {
            return Err(CoreError::Upstream(format!(
                "OIDC discovery returned HTTP {}",
                discovery_resp.status().as_u16()
            )));
        }

        let discovery: OidcDiscoveryDoc = discovery_resp.json().await.map_err(|err| {
            CoreError::Upstream(format!("invalid OIDC discovery JSON response: {err}"))
        })?;

        let jwks_url = Url::parse(discovery.jwks_uri.trim()).map_err(|err| {
            CoreError::Upstream(format!("invalid jwks_uri in OIDC discovery: {err}"))
        })?;
        if jwks_url.scheme() != "http" && jwks_url.scheme() != "https" {
            return Err(CoreError::Upstream(
                "OIDC jwks_uri must use http or https scheme".to_owned(),
            ));
        }

        let jwks_resp = self
            .http
            .get(jwks_url)
            .timeout(timeout)
            .send()
            .await
            .map_err(|err| {
                if err.is_timeout() {
                    CoreError::UpstreamTimeout("OIDC JWKS request timed out".to_owned())
                } else {
                    CoreError::Upstream(format!("OIDC JWKS request failed: {err}"))
                }
            })?;

        if !jwks_resp.status().is_success() {
            return Err(CoreError::Upstream(format!(
                "OIDC JWKS endpoint returned HTTP {}",
                jwks_resp.status().as_u16()
            )));
        }

        let jwks: JwkSet = jwks_resp
            .json()
            .await
            .map_err(|err| CoreError::Upstream(format!("invalid OIDC JWKS JSON: {err}")))?;

        let mut keys_by_kid = HashMap::new();
        let mut all_rsa_keys = Vec::new();

        for jwk in &jwks.keys {
            if !matches!(jwk.algorithm, AlgorithmParameters::RSA(_)) {
                continue;
            }
            if let Some(ref key_use) = jwk.common.public_key_use {
                if *key_use != PublicKeyUse::Signature {
                    continue;
                }
            }
            if let Some(alg) = jwk.common.key_algorithm {
                if alg != KeyAlgorithm::RS256 {
                    continue;
                }
            }
            if let Ok(decoding_key) = DecodingKey::from_jwk(jwk) {
                all_rsa_keys.push(decoding_key.clone());
                if let Some(kid) = jwk
                    .common
                    .key_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|k| !k.is_empty())
                {
                    keys_by_kid.insert(kid.to_owned(), decoding_key);
                }
            }
        }

        if keys_by_kid.is_empty() && all_rsa_keys.is_empty() {
            return Err(CoreError::Upstream(
                "OIDC JWKS contained no usable RS256 public keys".to_owned(),
            ));
        }

        let single_fallback_key = if all_rsa_keys.len() == 1 {
            all_rsa_keys.into_iter().next()
        } else {
            None
        };

        Ok(CachedJwks {
            keys_by_kid,
            single_fallback_key,
            fetched_at: Instant::now(),
            generation,
        })
    }
}

/// Extracts a non-empty Bearer token from `Authorization`.
pub fn extract_bearer_token(headers: &HeaderMap) -> Result<&str, CoreError> {
    let raw = headers
        .get(AUTHORIZATION)
        .ok_or_else(|| CoreError::Unauthorized("missing authorization header".to_owned()))?
        .to_str()
        .map_err(|_| CoreError::Unauthorized("invalid authorization header encoding".to_owned()))?
        .trim();

    let prefix_len = BEARER_PREFIX.len();
    let token = raw
        .get(..prefix_len)
        .filter(|prefix| prefix.eq_ignore_ascii_case(BEARER_PREFIX))
        .and_then(|_| raw.get(prefix_len..))
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .ok_or_else(|| {
            CoreError::Unauthorized("authorization header must use Bearer <token>".to_owned())
        })?;

    Ok(token)
}

#[cfg(test)]
mod tests {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine as _;
    use chrono::Utc;
    use http::HeaderValue;
    use jsonwebtoken::{EncodingKey, Header};
    use rsa::pkcs8::{EncodePrivateKey, LineEnding};
    use rsa::traits::PublicKeyParts;
    use rsa::RsaPrivateKey;
    use serde::Serialize;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;
    use crate::repo::in_memory::InMemoryRepositoryStore;
    use vsm_core::InMemoryWriteBehindStore;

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

    async fn mount_oidc_server(server: &MockServer, jwk: serde_json::Value, expect_count: u64) {
        let jwks_uri = format!("{}/jwks.json", server.uri());
        Mock::given(method("GET"))
            .and(path("/issuer/.well-known/openid-configuration"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "issuer": format!("{}/issuer", server.uri()),
                "jwks_uri": jwks_uri,
            })))
            .expect(expect_count)
            .mount(server)
            .await;

        Mock::given(method("GET"))
            .and(path("/jwks.json"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "keys": [jwk]
            })))
            .expect(expect_count)
            .mount(server)
            .await;
    }

    fn test_oidc_config(issuer: String) -> Arc<ServerConfig> {
        Arc::new(ServerConfig {
            auth_mode: vsm_core::domain::AuthMode::Oidc,
            oidc_issuer_url: Some(issuer),
            oidc_client_id: Some("vsm-web".to_owned()),
            oidc_audience: Some("vsm-web".to_owned()),
            admin_oidc_groups: vec!["authentik admins".to_owned(), "admin".to_owned()],
            admin_emails: vec!["boss@example.com".to_owned()],
            admin_oidc_subs: vec!["explicit-admin-sub".to_owned()],
            ..ServerConfig::default()
        })
    }

    #[tokio::test]
    async fn oidc_enforces_rs256_caching_jwe_reject_and_strict_admin_policy() {
        let server = MockServer::start().await;
        let (encoding_key, jwk) = build_rsa_keypair_and_jwk("key-1");
        mount_oidc_server(&server, jwk, 1).await;

        let issuer = format!("{}/issuer", server.uri());
        let validator =
            OidcValidator::new(test_oidc_config(issuer.clone()), reqwest::Client::new());
        let users = InMemoryRepositoryStore::new();
        let wb = InMemoryWriteBehindStore::new();

        let now = usize::try_from(Utc::now().timestamp()).unwrap();
        let mut header = Header::new(Algorithm::RS256);
        header.kid = Some("key-1".to_owned());

        // 1. Valid admin via case-insensitive group + trailing slash issuer normalization
        let admin_group_claims = TestClaims {
            sub: "admin-1".to_owned(),
            iss: format!("{issuer}/"),
            aud: "vsm-web".to_owned(),
            exp: now + 600,
            nbf: now - 10,
            email: Some("admin@example.com".to_owned()),
            name: Some("Admin User".to_owned()),
            groups: vec!["Authentik Admins".to_owned()],
            is_superuser: None,
        };
        let jwt = jsonwebtoken::encode(&header, &admin_group_claims, &encoding_key).unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(
            AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer {jwt}")).unwrap(),
        );
        let user = validator.authenticate(&users, &wb, &headers).await.unwrap();
        assert_eq!(user.role, "admin");
        assert_eq!(user.oidc_sub, "admin-1");
        assert!(wb.get_cached_user("admin-1").await.unwrap().is_some());

        // 2. Cached JWKS hit for is_superuser=true (wiremock expect(1) ensures no extra HTTP fetch)
        let super_claims = TestClaims {
            sub: "super-1".to_owned(),
            groups: Vec::new(),
            is_superuser: Some(true),
            ..admin_group_claims.clone()
        };
        let jwt_super = jsonwebtoken::encode(&header, &super_claims, &encoding_key).unwrap();
        assert_eq!(
            validator.verify_token(&jwt_super).await.unwrap().role,
            "admin"
        );

        // 3. Admin via email (lowercased) & via explicit sub
        let email_claims = TestClaims {
            sub: "email-admin".to_owned(),
            email: Some("BOSS@EXAMPLE.COM".to_owned()),
            groups: Vec::new(),
            is_superuser: None,
            ..admin_group_claims.clone()
        };
        let jwt_email = jsonwebtoken::encode(&header, &email_claims, &encoding_key).unwrap();
        assert_eq!(
            validator.verify_token(&jwt_email).await.unwrap().role,
            "admin"
        );

        let sub_claims = TestClaims {
            sub: "explicit-admin-sub".to_owned(),
            email: None,
            groups: Vec::new(),
            is_superuser: None,
            ..admin_group_claims.clone()
        };
        let jwt_sub = jsonwebtoken::encode(&header, &sub_claims, &encoding_key).unwrap();
        assert_eq!(
            validator.verify_token(&jwt_sub).await.unwrap().role,
            "admin"
        );

        // 4. Authenticated non-admin MUST receive 403 Forbidden (no "member" access)
        let member_claims = TestClaims {
            sub: "regular-user".to_owned(),
            email: Some("member@example.com".to_owned()),
            groups: vec!["users".to_owned()],
            is_superuser: Some(false),
            ..admin_group_claims.clone()
        };
        let jwt_member = jsonwebtoken::encode(&header, &member_claims, &encoding_key).unwrap();
        assert!(matches!(
            validator.verify_token(&jwt_member).await,
            Err(CoreError::Forbidden(_))
        ));

        // 5. Expired, wrong audience, alg=none, and 5-segment JWE MUST return 401
        let expired = TestClaims {
            exp: now.saturating_sub(300),
            nbf: now.saturating_sub(600),
            ..admin_group_claims.clone()
        };
        let jwt_expired = jsonwebtoken::encode(&header, &expired, &encoding_key).unwrap();
        assert!(matches!(
            validator.verify_token(&jwt_expired).await,
            Err(CoreError::Unauthorized(_))
        ));

        let wrong_aud = TestClaims {
            aud: "other-app".to_owned(),
            ..admin_group_claims.clone()
        };
        let jwt_wrong_aud = jsonwebtoken::encode(&header, &wrong_aud, &encoding_key).unwrap();
        assert!(matches!(
            validator.verify_token(&jwt_wrong_aud).await,
            Err(CoreError::Unauthorized(_))
        ));

        let alg_none_header = URL_SAFE_NO_PAD.encode(r#"{"alg":"none","typ":"JWT"}"#);
        let alg_none_payload =
            URL_SAFE_NO_PAD.encode(serde_json::to_vec(&admin_group_claims).unwrap());
        let alg_none_jwt = format!("{alg_none_header}.{alg_none_payload}.");
        assert!(matches!(
            validator.verify_token(&alg_none_jwt).await,
            Err(CoreError::Unauthorized(_))
        ));

        let jwe_err = validator
            .verify_token("eyJhbGciOiJSU0EtT0FFUC0yNTYifQ.enc_key.iv.ciphertext.tag")
            .await
            .unwrap_err();
        assert!(matches!(jwe_err, CoreError::Unauthorized(_)));
        assert!(jwe_err.to_string().contains("JWE"));
    }

    #[tokio::test]
    async fn oidc_refreshes_jwks_on_kid_rotation() {
        let server = MockServer::start().await;
        let (key1, jwk1) = build_rsa_keypair_and_jwk("kid-old");
        let (key2, jwk2) = build_rsa_keypair_and_jwk("kid-rotated");

        let jwks_uri = format!("{}/jwks.json", server.uri());
        Mock::given(method("GET"))
            .and(path("/issuer/.well-known/openid-configuration"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "issuer": format!("{}/issuer", server.uri()),
                "jwks_uri": jwks_uri,
            })))
            .mount(&server)
            .await;

        Mock::given(method("GET"))
            .and(path("/jwks.json"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "keys": [jwk1]
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;

        Mock::given(method("GET"))
            .and(path("/jwks.json"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "keys": [jwk2]
            })))
            .mount(&server)
            .await;

        let issuer = format!("{}/issuer", server.uri());
        let validator =
            OidcValidator::new(test_oidc_config(issuer.clone()), reqwest::Client::new());
        let now = usize::try_from(Utc::now().timestamp()).unwrap();
        let claims = TestClaims {
            sub: "explicit-admin-sub".to_owned(),
            iss: issuer,
            aud: "vsm-web".to_owned(),
            exp: now + 600,
            nbf: now - 10,
            email: None,
            name: None,
            groups: Vec::new(),
            is_superuser: None,
        };

        let mut h1 = Header::new(Algorithm::RS256);
        h1.kid = Some("kid-old".to_owned());
        let jwt1 = jsonwebtoken::encode(&h1, &claims, &key1).unwrap();
        assert_eq!(
            validator.verify_token(&jwt1).await.unwrap().oidc_sub,
            "explicit-admin-sub"
        );

        let mut h2 = Header::new(Algorithm::RS256);
        h2.kid = Some("kid-rotated".to_owned());
        let jwt2 = jsonwebtoken::encode(&h2, &claims, &key2).unwrap();
        assert_eq!(
            validator.verify_token(&jwt2).await.unwrap().oidc_sub,
            "explicit-admin-sub"
        );
    }

    #[tokio::test]
    async fn oidc_unknown_kid_refresh_cooldown_prevents_jwks_amplification_and_allows_post_cooldown_rotation(
    ) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use wiremock::{Request, Respond};

        struct CountingJwksResponder {
            hits: Arc<AtomicUsize>,
            jwk_primary: serde_json::Value,
            jwk_rotated: serde_json::Value,
            serve_rotated: Arc<std::sync::atomic::AtomicBool>,
        }

        impl Respond for CountingJwksResponder {
            fn respond(&self, _req: &Request) -> ResponseTemplate {
                self.hits.fetch_add(1, Ordering::SeqCst);
                let jwk = if self.serve_rotated.load(Ordering::SeqCst) {
                    self.jwk_rotated.clone()
                } else {
                    self.jwk_primary.clone()
                };
                ResponseTemplate::new(200).set_body_json(serde_json::json!({ "keys": [jwk] }))
            }
        }

        let server = MockServer::start().await;
        let (_key1, jwk1) = build_rsa_keypair_and_jwk("kid-primary");
        let (key2, jwk2) = build_rsa_keypair_and_jwk("kid-rotated");
        let jwks_hits = Arc::new(AtomicUsize::new(0));
        let serve_rotated = Arc::new(std::sync::atomic::AtomicBool::new(false));

        let jwks_uri = format!("{}/jwks.json", server.uri());
        Mock::given(method("GET"))
            .and(path("/issuer/.well-known/openid-configuration"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "issuer": format!("{}/issuer", server.uri()),
                "jwks_uri": jwks_uri,
            })))
            .mount(&server)
            .await;

        Mock::given(method("GET"))
            .and(path("/jwks.json"))
            .respond_with(CountingJwksResponder {
                hits: Arc::clone(&jwks_hits),
                jwk_primary: jwk1,
                jwk_rotated: jwk2,
                serve_rotated: Arc::clone(&serve_rotated),
            })
            .mount(&server)
            .await;

        let issuer = format!("{}/issuer", server.uri());
        let validator =
            OidcValidator::new(test_oidc_config(issuer.clone()), reqwest::Client::new())
                .with_refresh_cooldown(Duration::from_millis(80));
        let now = usize::try_from(Utc::now().timestamp()).unwrap();
        let claims = TestClaims {
            sub: "explicit-admin-sub".to_owned(),
            iss: issuer,
            aud: "vsm-web".to_owned(),
            exp: now + 600,
            nbf: now - 10,
            email: None,
            name: None,
            groups: Vec::new(),
            is_superuser: None,
        };

        // 5 distinct unknown-kid tokens within cooldown must trigger ONLY 1 JWKS fetch!
        for idx in 0..5 {
            let mut hdr = Header::new(Algorithm::RS256);
            hdr.kid = Some(format!("bogus-kid-{idx}"));
            let jwt = jsonwebtoken::encode(&hdr, &claims, &key2).unwrap();
            assert!(matches!(
                validator.verify_token(&jwt).await,
                Err(CoreError::Unauthorized(_))
            ));
        }
        assert_eq!(jwks_hits.load(Ordering::SeqCst), 1);

        // Wait past cooldown, rotate key, and verify rotated key succeeds with 1 more fetch
        tokio::time::sleep(Duration::from_millis(100)).await;
        serve_rotated.store(true, Ordering::SeqCst);
        let mut rotated_hdr = Header::new(Algorithm::RS256);
        rotated_hdr.kid = Some("kid-rotated".to_owned());
        let jwt_rotated = jsonwebtoken::encode(&rotated_hdr, &claims, &key2).unwrap();
        assert_eq!(
            validator.verify_token(&jwt_rotated).await.unwrap().oidc_sub,
            "explicit-admin-sub"
        );
        assert_eq!(jwks_hits.load(Ordering::SeqCst), 2);
    }
}
