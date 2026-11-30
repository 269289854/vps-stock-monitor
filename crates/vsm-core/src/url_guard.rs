//! Strict HTTP/HTTPS URL validator preventing XSS and unsafe schemes.

use url::Url;

use crate::error::CoreError;

/// Validates that `raw` is a syntactically valid `http://` or `https://` URL
/// without control characters, embedded credentials, or an empty host.
pub fn validate_http_url(raw: &str) -> Result<String, CoreError> {
    if raw.chars().any(char::is_control) {
        return Err(CoreError::InvalidInput(
            "URL must not contain control characters".to_owned(),
        ));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CoreError::InvalidInput("URL cannot be empty".to_owned()));
    }

    let parsed = Url::parse(trimmed)
        .map_err(|err| CoreError::InvalidInput(format!("invalid URL: {err}")))?;

    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Err(CoreError::SsrfBlocked(format!(
            "URL scheme '{}' is not allowed",
            parsed.scheme()
        )));
    }

    let after_scheme = if trimmed
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("http://"))
    {
        trimmed.get(7..)
    } else if trimmed
        .get(..8)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("https://"))
    {
        trimmed.get(8..)
    } else {
        None
    };

    let Some(rest) = after_scheme else {
        return Err(CoreError::InvalidInput(
            "HTTP/HTTPS URL must include an explicit '://' authority separator".to_owned(),
        ));
    };

    let authority_end = rest.find(['/', '\\', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() {
        return Err(CoreError::InvalidInput(
            "URL must contain a non-empty host".to_owned(),
        ));
    }

    if !parsed.username().is_empty() || parsed.password().is_some() || authority.contains('@') {
        return Err(CoreError::SsrfBlocked(
            "embedded URL credentials are not allowed".to_owned(),
        ));
    }

    match parsed.host_str() {
        Some(host) if !host.trim().is_empty() => Ok(parsed.into()),
        _ => Err(CoreError::InvalidInput(
            "URL must contain a non-empty host".to_owned(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_valid_http_and_https_urls() {
        let order = "  https://cstserver.com/cart.php?a=add&pid=356&mode=console  ";
        assert_eq!(
            validate_http_url(order).unwrap(),
            "https://cstserver.com/cart.php?a=add&pid=356&mode=console"
        );
        assert_eq!(
            validate_http_url("http://example.com/path").unwrap(),
            "http://example.com/path"
        );
        assert_eq!(
            validate_http_url("http://[::1]:8080/health").unwrap(),
            "http://[::1]:8080/health"
        );
        assert_eq!(
            validate_http_url("HTTPS://CSTSERVER.COM/store.php").unwrap(),
            "https://cstserver.com/store.php"
        );
        assert_eq!(
            validate_http_url("https://example.com/@profile").unwrap(),
            "https://example.com/@profile"
        );
    }

    #[test]
    fn rejects_xss_and_unsafe_schemes() {
        for bad in [
            "javascript:alert(1)",
            "JAVASCRIPT:alert(1)",
            "data:text/html,<script>alert(1)</script>",
            "vbscript:msgbox(1)",
            "file:///etc/passwd",
            "ftp://example.com/file",
            "https://user:pass@example.com/cart",
            "https://user@example.com/cart",
            "https://:pass@example.com/cart",
            "https://@example.com/cart",
        ] {
            assert!(
                matches!(validate_http_url(bad), Err(CoreError::SsrfBlocked(_))),
                "expected SsrfBlocked for {bad}"
            );
        }
    }

    #[test]
    fn rejects_empty_control_chars_missing_host_and_relative_paths() {
        for bad in [
            "",
            "   ",
            "https://",
            "http://",
            "https:///path",
            "http:///path",
            "http:example.com/cart",
            "https:example.com/cart",
            "https://\\path",
            "/cart.php?pid=1",
            "//evil.example/path",
            "https://a.com/\n",
        ] {
            assert!(
                matches!(validate_http_url(bad), Err(CoreError::InvalidInput(_))),
                "expected InvalidInput for {bad}"
            );
        }
    }
}
