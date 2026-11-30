//! Core error types and canonical API error codes.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Canonical API error codes serialized as `SCREAMING_SNAKE_CASE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    InvalidInput,
    Unauthorized,
    Forbidden,
    NotFound,
    Conflict,
    SsrfBlocked,
    CryptoError,
    UpstreamTimeout,
    UpstreamError,
    DatabaseError,
    InternalError,
}

impl ErrorCode {
    /// Returns the canonical `SCREAMING_SNAKE_CASE` string representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidInput => "INVALID_INPUT",
            Self::Unauthorized => "UNAUTHORIZED",
            Self::Forbidden => "FORBIDDEN",
            Self::NotFound => "NOT_FOUND",
            Self::Conflict => "CONFLICT",
            Self::SsrfBlocked => "SSRF_BLOCKED",
            Self::CryptoError => "CRYPTO_ERROR",
            Self::UpstreamTimeout => "UPSTREAM_TIMEOUT",
            Self::UpstreamError => "UPSTREAM_ERROR",
            Self::DatabaseError => "DATABASE_ERROR",
            Self::InternalError => "INTERNAL_ERROR",
        }
    }

    /// Returns all canonical `ErrorCode` variants in declaration order.
    #[must_use]
    pub const fn all() -> &'static [Self] {
        &[
            Self::InvalidInput,
            Self::Unauthorized,
            Self::Forbidden,
            Self::NotFound,
            Self::Conflict,
            Self::SsrfBlocked,
            Self::CryptoError,
            Self::UpstreamTimeout,
            Self::UpstreamError,
            Self::DatabaseError,
            Self::InternalError,
        ]
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ErrorCode {
    type Err = CoreError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let normalized = raw.trim().to_ascii_uppercase();
        Self::all()
            .iter()
            .copied()
            .find(|code| code.as_str() == normalized)
            .ok_or_else(|| CoreError::InvalidEnumValue {
                enum_name: "ErrorCode",
                value: raw.to_owned(),
            })
    }
}

/// Core domain and infrastructure errors mapped deterministically to `ErrorCode`.
#[derive(Debug, Clone, Error)]
pub enum CoreError {
    #[error("invalid value '{value}' for enum {enum_name}")]
    InvalidEnumValue {
        enum_name: &'static str,
        value: String,
    },

    #[error("invalid configuration: {0}")]
    InvalidConfig(String),

    #[error("invalid input: {0}")]
    InvalidInput(String),

    #[error("unauthorized: {0}")]
    Unauthorized(String),

    #[error("forbidden: {0}")]
    Forbidden(String),

    #[error("not found: {0}")]
    NotFound(String),

    #[error("conflict: {0}")]
    Conflict(String),

    #[error("SSRF or unsafe URL blocked: {0}")]
    SsrfBlocked(String),

    #[error("cryptographic error: {0}")]
    Crypto(String),

    #[error("upstream timeout: {0}")]
    UpstreamTimeout(String),

    #[error("upstream error: {0}")]
    Upstream(String),

    #[error("database error: {0}")]
    Database(String),

    #[error("internal error: {0}")]
    Internal(String),
}

impl CoreError {
    /// Maps this error variant to its canonical `ErrorCode`.
    #[must_use]
    pub const fn error_code(&self) -> ErrorCode {
        match self {
            Self::InvalidEnumValue { .. } | Self::InvalidConfig(_) | Self::InvalidInput(_) => {
                ErrorCode::InvalidInput
            }
            Self::Unauthorized(_) => ErrorCode::Unauthorized,
            Self::Forbidden(_) => ErrorCode::Forbidden,
            Self::NotFound(_) => ErrorCode::NotFound,
            Self::Conflict(_) => ErrorCode::Conflict,
            Self::SsrfBlocked(_) => ErrorCode::SsrfBlocked,
            Self::Crypto(_) => ErrorCode::CryptoError,
            Self::UpstreamTimeout(_) => ErrorCode::UpstreamTimeout,
            Self::Upstream(_) => ErrorCode::UpstreamError,
            Self::Database(_) => ErrorCode::DatabaseError,
            Self::Internal(_) => ErrorCode::InternalError,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_code_roundtrip_and_mapping() {
        assert_eq!(ErrorCode::all().len(), 11);
        for code in ErrorCode::all() {
            let parsed = code.as_str().parse::<ErrorCode>().unwrap();
            assert_eq!(parsed, *code);
            let lowercase_parsed = code
                .as_str()
                .to_ascii_lowercase()
                .parse::<ErrorCode>()
                .unwrap();
            assert_eq!(lowercase_parsed, *code);
        }

        assert_eq!(
            CoreError::SsrfBlocked("js".to_owned()).error_code(),
            ErrorCode::SsrfBlocked
        );
        assert_eq!(
            CoreError::UpstreamTimeout("t".to_owned()).error_code(),
            ErrorCode::UpstreamTimeout
        );
    }
}
