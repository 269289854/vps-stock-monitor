# Adding a New Vendor Adapter

`vps-stock-monitor` isolates vendor-specific scraping and catalog discovery behind the `VendorAdapter` trait (`crates/vsm-core/src/traits.rs`) and registers implementations in `VendorRegistry` (`crates/vsm-core/src/adapter/mod.rs`).

## Step-by-Step Checklist

### 1. Implement `VendorAdapter`
Create `crates/vsm-core/src/adapter/<vendor>.rs` and expose it in `crates/vsm-core/src/adapter/mod.rs`.

Implement all four trait methods:
- `vendor_slug(&self) -> &'static str`: Unique lowercase slug (for example, `"example_vendor"`).
- `discover_groups(&self) -> Result<Vec<DiscoveredGroup>, CoreError>`: Fetch the vendor's catalog page and return normalized groups with inferred `region_code`, `china_optimized`, and `Vec<RouteType>`. Do **not** skip catalog discovery with SHA-256 caching if the HTML embeds CSRF tokens or asset timestamps.
- `fetch_group_raw(&self, external_gid: &str) -> Result<RawFetchPayload, CoreError>`: Fetch the group's product list payload using batch group requests (never per-plan polling) and compute `sha256_hex` over the **decompressed UTF-8 bytes** so CDN encoding shifts (`br` vs `gzip`) do not break cache hits.
- `parse_group(&self, external_gid: &str, html_fragment: &str) -> Result<Vec<ParsedProduct>, CoreError>`: Parse plans into `ParsedProduct` structs.

### 2. Enforce SSRF and XSS Guards
- Never accept arbitrary URLs from user input or the frontend. Build request URLs strictly from static vendor `base_url` + fixed endpoints.
- Configure the HTTP client with `Policy::none()` (see `adapter::cstserver::build_http_client`) and verify response origin matches `base_url` so cross-host redirects are blocked with `CoreError::SsrfBlocked`.
- Validate every `order_url`, `store_url`, and `icon_url` with `crate::url_guard::validate_http_url(...)` so only `http://` and `https://` URLs without embedded credentials are stored.

### 3. Add Upstream Guards and Exact Integer-Cents Math
- Reject empty response bodies and unexpected full HTML documents (`<!DOCTYPE` / `<html`) inside fragment endpoints with `CoreError::Upstream(...)`.
- Format HTTP status errors as `"upstream HTTP <code> ..."` so `RetryBackoffDecorator` retries `429` and `5xx` while failing fast on non-retryable `4xx` responses.
- Parse prices using exact checked integer-cent arithmetic (`i64`), never `f64`.
- Pre-generate `order_url` even when a plan is `OutOfStock` so restock alerts include a ready-to-click checkout link.

### 4. Register in `VendorRegistry`
Add a convenience constructor or register your `Arc<dyn VendorAdapter>` into `VendorRegistry::register(...)` in `crates/vsm-core/src/adapter/mod.rs` and wire it into `vsm-server` startup.

### 5. Respect Workspace Clippy and Zero-Secret Rules
- Never use `.unwrap()`, `.expect()`, or `panic!()` in non-test code (`unwrap_used`, `expect_used`, `panic` are denied workspace-wide).
- Use only RFC 2606 domains (`example.com`, `example.org`) and `test-` placeholder secrets in fixtures and tests.

### 6. Verify with Tests and Gates
Write `wiremock` and fixture tests in `crates/vsm-core/tests/` covering `discover_groups`, `fetch_group_raw`, `parse_group` (both `InStock` and `OutOfStock`), and error guards, then run:

```bash
python scripts/check_secrets.py
cargo fmt --all -- --check
cargo clippy -p vsm-core --all-targets -- -D warnings
cargo test -p vsm-core
```
