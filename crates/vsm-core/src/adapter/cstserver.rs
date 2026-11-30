//! CSTServer vendor adapter implementing catalog discovery, HTTP/2 batch group
//! fetching, and 29-plan WHMCS fragment parsing.

use std::collections::HashSet;
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use reqwest::header::{ACCEPT_ENCODING, LOCATION};
use reqwest::redirect::Policy;
use scraper::{CaseSensitivity, ElementRef, Html, Node, Selector};
use sha2::{Digest, Sha256};
use url::Url;

use crate::domain::{DiscoveredGroup, ParsedProduct, RawFetchPayload, RouteType, StockStatus};
use crate::error::CoreError;
use crate::traits::VendorAdapter;
use crate::url_guard::validate_http_url;

const AJAX_HEADER_NAME: &str = "X-Requested-With";
const AJAX_HEADER_VALUE: &str = "XMLHttpRequest";
const ACCEPT_ENCODING_VALUE: &str = "br, gzip";
const USER_AGENT_VALUE: &str = "vps-stock-monitor/0.1";

/// Configuration for `CstServerAdapter`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CstServerConfig {
    pub base_url: String,
    pub public_base_url: Option<String>,
    pub catalog_path: String,
    pub products_path: String,
}

impl Default for CstServerConfig {
    fn default() -> Self {
        Self {
            base_url: "https://cstserver.com".to_owned(),
            public_base_url: None,
            catalog_path: "/store.php?c=cloud".to_owned(),
            products_path: "/store.php?action=products".to_owned(),
        }
    }
}

/// Builds a shared `reqwest::Client` tuned for HTTP/2 Keep-Alive, automatic
/// `br`/`gzip` decompression, and strict SSRF-safe redirect blocking.
///
/// Intentionally does **not** force `http2_prior_knowledge()` so both TLS ALPN
/// `h2` upstreams and HTTP/1.1 mock servers in tests work seamlessly.
pub fn build_http_client(timeout: Duration) -> Result<reqwest::Client, CoreError> {
    build_http_client_with_proxy(timeout, None)
}

/// Builds a shared `reqwest::Client` tuned for HTTP/2 Keep-Alive, automatic
/// `br`/`gzip` decompression, strict SSRF-safe redirect blocking, and an optional outbound proxy.
pub fn build_http_client_with_proxy(
    timeout: Duration,
    proxy_url: Option<&str>,
) -> Result<reqwest::Client, CoreError> {
    let mut builder = reqwest::Client::builder()
        .timeout(timeout)
        .tcp_keepalive(Duration::from_secs(30))
        .http2_keep_alive_interval(Some(Duration::from_secs(30)))
        .http2_keep_alive_timeout(Duration::from_secs(10))
        .http2_keep_alive_while_idle(true)
        .pool_max_idle_per_host(2)
        .redirect(Policy::none())
        .user_agent(USER_AGENT_VALUE);

    if let Some(raw_proxy) = proxy_url.map(str::trim).filter(|s| !s.is_empty()) {
        let proxy = reqwest::Proxy::all(raw_proxy).map_err(|err| {
            CoreError::InvalidConfig(format!("invalid OUTBOUND_PROXY_URL '{raw_proxy}': {err}"))
        })?;
        builder = builder.proxy(proxy);
    }

    builder
        .build()
        .map_err(|err| CoreError::Internal(format!("failed to build HTTP client: {err}")))
}

/// CSTServer adapter using batch `POST /store.php?action=products` polling.
#[derive(Debug, Clone)]
pub struct CstServerAdapter {
    http: reqwest::Client,
    config: CstServerConfig,
}

impl CstServerAdapter {
    /// Constructs a new `CstServerAdapter`.
    #[must_use]
    pub fn new(http: reqwest::Client, config: CstServerConfig) -> Self {
        Self { http, config }
    }

    /// Returns the underlying HTTP client reference.
    #[must_use]
    pub fn http_client(&self) -> &reqwest::Client {
        &self.http
    }

    /// Returns the adapter configuration.
    #[must_use]
    pub fn config(&self) -> &CstServerConfig {
        &self.config
    }

    fn validated_base_url(&self) -> Result<Url, CoreError> {
        let valid = validate_http_url(&self.config.base_url)?;
        Url::parse(&valid)
            .map_err(|err| CoreError::InvalidConfig(format!("invalid base_url: {err}")))
    }

    fn validated_public_base_url(&self) -> Result<Url, CoreError> {
        let raw = self
            .config
            .public_base_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.config.base_url);
        let valid = validate_http_url(raw)?;
        Url::parse(&valid)
            .map_err(|err| CoreError::InvalidConfig(format!("invalid public_base_url: {err}")))
    }

    fn resolve_same_origin_url(&self, path_or_rel: &str) -> Result<(Url, String), CoreError> {
        let base = self.validated_base_url()?;
        let trimmed = path_or_rel.trim();
        if trimmed.is_empty() {
            return Err(CoreError::InvalidConfig(
                "adapter endpoint path cannot be empty".to_owned(),
            ));
        }
        let joined = base
            .join(trimmed)
            .map_err(|err| CoreError::InvalidConfig(format!("invalid endpoint path: {err}")))?;
        let validated = validate_http_url(joined.as_str())?;
        let parsed = Url::parse(&validated)
            .map_err(|err| CoreError::InvalidConfig(format!("invalid endpoint URL: {err}")))?;
        ensure_same_origin(&base, &parsed)?;
        Ok((base, validated))
    }

    fn build_order_url(&self, external_pid: &str) -> Result<String, CoreError> {
        if !is_valid_external_pid(external_pid) {
            return Err(CoreError::Upstream(format!(
                "invalid external_pid '{external_pid}' in order_url construction"
            )));
        }
        let base = self.validated_public_base_url()?;
        let rel = format!("/cart.php?a=add&pid={external_pid}&mode=console");
        let joined = base
            .join(&rel)
            .map_err(|err| CoreError::Upstream(format!("failed to construct order_url: {err}")))?;
        validate_http_url(joined.as_str())
    }

    fn build_store_url(&self) -> Result<String, CoreError> {
        let base = self.validated_public_base_url()?;
        let trimmed = self.config.catalog_path.trim();
        if trimmed.is_empty() {
            return Err(CoreError::InvalidConfig(
                "adapter endpoint path cannot be empty".to_owned(),
            ));
        }
        let joined = base
            .join(trimmed)
            .map_err(|err| CoreError::InvalidConfig(format!("invalid catalog_path: {err}")))?;
        let validated = validate_http_url(joined.as_str())?;
        let parsed = Url::parse(&validated)
            .map_err(|err| CoreError::InvalidConfig(format!("invalid store URL: {err}")))?;
        ensure_same_origin(&base, &parsed)?;
        Ok(validated)
    }
}

#[async_trait]
impl VendorAdapter for CstServerAdapter {
    fn vendor_slug(&self) -> &'static str {
        "cstserver"
    }

    async fn discover_groups(&self) -> Result<Vec<DiscoveredGroup>, CoreError> {
        let (base_url, catalog_url) = self.resolve_same_origin_url(&self.config.catalog_path)?;
        let response = self
            .http
            .get(&catalog_url)
            .header(ACCEPT_ENCODING, ACCEPT_ENCODING_VALUE)
            .send()
            .await
            .map_err(|err| map_reqwest_error("catalog discovery", err))?;

        check_response_ssrf_and_status(&base_url, &response, "catalog discovery")?;

        let body = response
            .text()
            .await
            .map_err(|err| map_reqwest_error("catalog discovery body", err))?;

        parse_catalog_groups(&base_url, &body)
    }

    async fn fetch_group_raw(&self, external_gid: &str) -> Result<RawFetchPayload, CoreError> {
        let gid = external_gid.trim();
        if gid.is_empty() || gid.chars().any(char::is_control) {
            return Err(CoreError::InvalidInput(
                "external_gid must be non-empty and free of control characters".to_owned(),
            ));
        }

        let (base_url, products_url) = self.resolve_same_origin_url(&self.config.products_path)?;
        let response = self
            .http
            .post(&products_url)
            .header(AJAX_HEADER_NAME, AJAX_HEADER_VALUE)
            .header(ACCEPT_ENCODING, ACCEPT_ENCODING_VALUE)
            .form(&[("gid", gid)])
            .send()
            .await
            .map_err(|err| map_reqwest_error(&format!("group '{gid}' fetch"), err))?;

        check_response_ssrf_and_status(&base_url, &response, &format!("group '{gid}'"))?;

        let status_code = response.status().as_u16();
        let bytes = response
            .bytes()
            .await
            .map_err(|err| map_reqwest_error(&format!("group '{gid}' body"), err))?;

        let text = std::str::from_utf8(&bytes).map_err(|err| {
            CoreError::Upstream(format!(
                "upstream response for group '{gid}' is not valid UTF-8: {err}"
            ))
        })?;
        let sha256_hex = hex::encode(Sha256::digest(text.as_bytes()));

        Ok(RawFetchPayload {
            bytes,
            sha256_hex,
            fetched_at: Utc::now(),
            status_code,
        })
    }

    fn parse_group(
        &self,
        external_gid: &str,
        html_fragment: &str,
    ) -> Result<Vec<ParsedProduct>, CoreError> {
        let gid = external_gid.trim();
        let trimmed = html_fragment.trim();
        if trimmed.is_empty() {
            return Err(CoreError::Upstream(format!(
                "empty response body for group '{gid}'"
            )));
        }

        let lower_prefix: String = trimmed
            .chars()
            .take(512)
            .collect::<String>()
            .to_ascii_lowercase();
        if lower_prefix.contains("<!doctype") || lower_prefix.contains("<html") {
            return Err(CoreError::Upstream(format!(
                "unexpected full HTML document in group '{gid}' response"
            )));
        }

        let document = Html::parse_fragment(trimmed);
        let card_sel = parse_selector("li.server-card")?;
        let cpu_sel = parse_selector(".product .cpu")?;
        let availability_sel = parse_selector(".availability")?;
        let spec_sel = parse_selector(".element-container .cpu-benchmark.element strong")?;
        let price_b_sel = parse_selector(".price-container .price span b")?;
        let price_span_sel = parse_selector(".price-container .price span")?;
        let btn_sel = parse_selector(".price-container a.btn")?;

        let store_url = self.build_store_url()?;
        let mut products = Vec::new();
        let mut seen_pids = HashSet::new();

        for card in document.select(&card_sel) {
            let btn_el = card.select(&btn_sel).next();
            let raw_pid = card
                .value()
                .attr("data-pid")
                .map(str::trim)
                .filter(|pid| !pid.is_empty())
                .map(str::to_owned)
                .or_else(|| {
                    card.value()
                        .attr("id")
                        .map(str::trim)
                        .filter(|id| !id.is_empty())
                        .map(|id| id.strip_prefix("product-").unwrap_or(id).trim())
                        .filter(|pid| !pid.is_empty())
                        .map(str::to_owned)
                })
                .or_else(|| {
                    btn_el
                        .and_then(|btn| btn.value().attr("href"))
                        .and_then(extract_pid_from_href)
                })
                .ok_or_else(|| {
                    CoreError::Upstream(format!("server-card missing product id in group '{gid}'"))
                })?;

            if !is_valid_external_pid(&raw_pid) {
                return Err(CoreError::Upstream(format!(
                    "server-card has invalid product id '{raw_pid}' in group '{gid}'"
                )));
            }

            if !seen_pids.insert(raw_pid.clone()) {
                continue;
            }

            let cpu_el = card.select(&cpu_sel).next().ok_or_else(|| {
                CoreError::Upstream(format!(
                    "server-card '{raw_pid}' missing .product .cpu in group '{gid}'"
                ))
            })?;

            let availability_text = cpu_el
                .select(&availability_sel)
                .next()
                .map(|el| collapse_whitespace(&normalize_fullwidth(&el.text().collect::<String>())))
                .unwrap_or_default();

            let mut raw_name = String::new();
            collect_text_excluding(cpu_el, Some("availability"), None, &mut raw_name);
            let name = collapse_whitespace(&normalize_fullwidth(&raw_name));
            if name.is_empty() {
                return Err(CoreError::Upstream(format!(
                    "server-card '{raw_pid}' has empty product name in group '{gid}'"
                )));
            }

            let specs: Vec<String> = card
                .select(&spec_sel)
                .map(|el| collapse_whitespace(&normalize_fullwidth(&el.text().collect::<String>())))
                .filter(|item| !item.is_empty())
                .collect();

            let price_b_el = card.select(&price_b_sel).next().ok_or_else(|| {
                CoreError::Upstream(format!(
                    "server-card '{raw_pid}' missing price element in group '{gid}'"
                ))
            })?;
            let price_display =
                collapse_whitespace(&normalize_fullwidth(&price_b_el.text().collect::<String>()));
            let (price_amount_cents, price_currency) =
                parse_price_cents_and_currency(&price_display)?;

            let billing_cycle = card
                .select(&price_span_sel)
                .next()
                .map(|span_el| {
                    let mut raw_cycle = String::new();
                    collect_text_excluding(span_el, None, Some("b"), &mut raw_cycle);
                    normalize_billing_cycle(&normalize_fullwidth(&raw_cycle))
                })
                .unwrap_or_else(|| "monthly".to_owned());

            let btn = btn_el.ok_or_else(|| {
                CoreError::Upstream(format!(
                    "server-card '{raw_pid}' missing action button in group '{gid}'"
                ))
            })?;
            let stock_status = classify_stock_status(btn, &availability_text, &raw_pid, gid)?;

            let order_url = self.build_order_url(&raw_pid)?;

            products.push(ParsedProduct {
                external_pid: raw_pid,
                name,
                specs,
                stock_status,
                price_amount_cents,
                price_currency,
                billing_cycle,
                price_display,
                order_url,
                store_url: store_url.clone(),
            });
        }

        if products.is_empty() {
            return Err(CoreError::Upstream(format!(
                "no server-card elements found in group '{gid}'"
            )));
        }

        Ok(products)
    }
}

fn is_valid_external_pid(pid: &str) -> bool {
    !pid.is_empty()
        && pid
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn parse_selector(css: &str) -> Result<Selector, CoreError> {
    Selector::parse(css)
        .map_err(|err| CoreError::Internal(format!("invalid CSS selector '{css}': {err:?}")))
}

fn map_reqwest_error(context: &str, err: reqwest::Error) -> CoreError {
    if err.is_timeout() {
        CoreError::UpstreamTimeout(format!("{context} timed out: {err}"))
    } else {
        CoreError::Upstream(format!("{context} request failed: {err}"))
    }
}

fn ensure_same_origin(base: &Url, target: &Url) -> Result<(), CoreError> {
    if base.scheme() != target.scheme()
        || base.host_str() != target.host_str()
        || base.port_or_known_default() != target.port_or_known_default()
    {
        return Err(CoreError::SsrfBlocked(format!(
            "cross-origin URL blocked: expected {}://{:?}, got {}",
            base.scheme(),
            base.host_str(),
            target
        )));
    }
    Ok(())
}

fn check_response_ssrf_and_status(
    base_url: &Url,
    response: &reqwest::Response,
    context: &str,
) -> Result<(), CoreError> {
    ensure_same_origin(base_url, response.url())?;

    let status = response.status();
    if status.is_redirection() {
        if let Some(location) = response
            .headers()
            .get(LOCATION)
            .and_then(|v| v.to_str().ok())
        {
            if let Ok(resolved) = base_url.join(location) {
                ensure_same_origin(base_url, &resolved)?;
            } else {
                return Err(CoreError::SsrfBlocked(format!(
                    "invalid redirect location for {context}"
                )));
            }
        }
        return Err(CoreError::Upstream(format!(
            "upstream HTTP {} redirect for {context}",
            status.as_u16()
        )));
    }

    if !status.is_success() {
        return Err(CoreError::Upstream(format!(
            "upstream HTTP {} for {context}",
            status.as_u16()
        )));
    }

    Ok(())
}

fn parse_catalog_groups(base_url: &Url, html: &str) -> Result<Vec<DiscoveredGroup>, CoreError> {
    if html.trim().is_empty() {
        return Err(CoreError::Upstream(
            "empty response body for catalog discovery".to_owned(),
        ));
    }

    let document = Html::parse_document(html);
    let group_sel = parse_selector("a.product-group")?;
    let right_sel = parse_selector(".right")?;
    let img_sel = parse_selector(".left img")?;

    let mut groups = Vec::new();
    let mut seen_gids = HashSet::new();

    for anchor in document.select(&group_sel) {
        let Some(onclick) = anchor.value().attr("onclick") else {
            continue;
        };
        let Some(external_gid) = parse_get_products_gid(onclick) else {
            continue;
        };
        if !seen_gids.insert(external_gid.clone()) {
            continue;
        }

        let raw_name = anchor
            .select(&right_sel)
            .next()
            .map(|el| el.text().collect::<String>())
            .unwrap_or_default();
        let name = collapse_whitespace(&normalize_fullwidth(&raw_name));
        if name.is_empty() {
            continue;
        }

        let icon_src = anchor
            .select(&img_sel)
            .next()
            .and_then(|img| img.value().attr("src"))
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let icon_url = icon_src
            .and_then(|src| base_url.join(src).ok())
            .and_then(|url| validate_http_url(url.as_str()).ok());

        let (inferred_region, inferred_china_optimized, inferred_route_types) =
            infer_region_and_routes(&name, icon_src.unwrap_or_default());

        groups.push(DiscoveredGroup {
            external_gid,
            name,
            icon_url,
            inferred_region,
            inferred_china_optimized,
            inferred_route_types,
        });
    }

    if groups.is_empty() {
        return Err(CoreError::Upstream(
            "no product-group entries discovered from catalog".to_owned(),
        ));
    }

    Ok(groups)
}

fn parse_get_products_gid(onclick: &str) -> Option<String> {
    let trimmed = onclick.trim();
    let idx = trimmed.find("getProducts(")?;
    let after = &trimmed[idx + "getProducts(".len()..];
    let end = after.find(')')?;
    let inner = after[..end]
        .trim()
        .trim_matches(|c| c == '\'' || c == '"')
        .trim();
    if inner.is_empty() || !inner.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(inner.to_owned())
}

/// Normalizes fullwidth ASCII characters (`\u{FF01}`..`\u{FF5E}`), fullwidth yen (`\u{FFE5}`),
/// and ideographic spaces (`\u{3000}`) into ASCII equivalents.
#[must_use]
pub fn normalize_fullwidth(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\u{FF01}'..='\u{FF5E}' => {
                let mapped = char::from_u32((ch as u32) - 0xFEE0).unwrap_or(ch);
                out.push(mapped);
            }
            '\u{FFE5}' => out.push('¥'),
            '\u{3000}' => out.push(' '),
            other => out.push(other),
        }
    }
    out
}

fn collapse_whitespace(input: &str) -> String {
    input.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn infer_region_and_routes(name: &str, icon_src: &str) -> (String, bool, Vec<RouteType>) {
    let lower_name = normalize_fullwidth(name).to_ascii_lowercase();
    let lower_icon = icon_src.to_ascii_lowercase();

    let region = if lower_icon.contains("productus")
        || lower_name.contains("los angeles")
        || lower_name.contains("lacn2")
        || lower_name.contains("lax")
    {
        "us-lax"
    } else if lower_icon.contains("producthk")
        || lower_name.contains("hong kong")
        || lower_name.contains("hk")
    {
        "hk-hkg"
    } else if lower_icon.contains("productjp")
        || lower_name.contains("japan")
        || lower_name.contains("tokyo")
        || lower_name.contains("jpx")
    {
        "jp-tyo"
    } else if lower_icon.contains("productde")
        || lower_name.contains("frankfurt")
        || lower_name.contains("germany")
        || lower_name.contains("dex")
    {
        "de-fra"
    } else if lower_icon.contains("productsg") || lower_name.contains("singapore") {
        "sg-sin"
    } else {
        "unknown"
    };

    let mut routes = Vec::new();
    let mut push_route = |route: RouteType| {
        if !routes.contains(&route) {
            routes.push(route);
        }
    };

    if lower_name.contains("china premium cn2") {
        push_route(RouteType::ChinaPremiumCn2);
        push_route(RouteType::Cn2Gia);
    } else if lower_name.contains("china optimized vip") {
        push_route(RouteType::ChinaOptimizedVip);
    } else if lower_name.contains("china premium") {
        push_route(RouteType::ChinaPremium);
    }

    if lower_name.contains("cn2 gia") || lower_name.contains("cn2_gia") {
        push_route(RouteType::Cn2Gia);
    }
    if lower_name.contains("cn2 gt") || lower_name.contains("cn2_gt") {
        push_route(RouteType::Cn2Gt);
    }
    if lower_name.contains("as9929") || lower_name.contains("9929") {
        push_route(RouteType::As9929);
    }
    if lower_name.contains("cmin2") {
        push_route(RouteType::Cmin2);
    }
    if lower_name.contains("cmi") && !lower_name.contains("cmin2") {
        push_route(RouteType::Cmi);
    }
    if lower_name.contains("softbank") {
        push_route(RouteType::Softbank);
    }
    if lower_name.contains("iij") {
        push_route(RouteType::Iij);
    }
    if lower_name.contains("bgp") {
        push_route(RouteType::BgpDirect);
    }
    if lower_name.contains("residential") {
        push_route(RouteType::Residential);
    }

    if routes.is_empty() {
        routes.push(RouteType::Standard);
    }

    let china_optimized = routes.iter().any(|route| {
        !matches!(
            route,
            RouteType::Standard | RouteType::Residential | RouteType::BgpDirect
        )
    });

    (region.to_owned(), china_optimized, routes)
}

fn collect_text_excluding(
    el: ElementRef<'_>,
    skip_class: Option<&str>,
    skip_tag: Option<&str>,
    out: &mut String,
) {
    for child in el.children() {
        match child.value() {
            Node::Text(text) => {
                if !out.is_empty() && !out.ends_with(char::is_whitespace) {
                    out.push(' ');
                }
                out.push_str(text);
            }
            Node::Element(child_el) => {
                if let Some(cls) = skip_class {
                    if child_el.has_class(cls, CaseSensitivity::AsciiCaseInsensitive) {
                        continue;
                    }
                }
                if let Some(tag) = skip_tag {
                    if child_el.name().eq_ignore_ascii_case(tag) {
                        continue;
                    }
                }
                if let Some(nested) = ElementRef::wrap(child) {
                    collect_text_excluding(nested, skip_class, skip_tag, out);
                }
            }
            _ => {}
        }
    }
}

fn extract_pid_from_href(href: &str) -> Option<String> {
    let (_, query) = href.split_once('?')?;
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k.eq_ignore_ascii_case("pid") {
                let trimmed = v.trim();
                if !trimmed.is_empty() && trimmed.bytes().all(|b| b.is_ascii_digit()) {
                    return Some(trimmed.to_owned());
                }
            }
        }
    }
    None
}

/// Parses formatted price strings like `"$ 7.98  USD"` into exact integer cents
/// and currency code without ever using floating-point arithmetic.
pub fn parse_price_cents_and_currency(raw: &str) -> Result<(i64, String), CoreError> {
    let normalized = normalize_fullwidth(raw);
    let trimmed = normalized.trim();
    if trimmed.is_empty() {
        return Err(CoreError::Upstream("price string is empty".to_owned()));
    }

    let currency = detect_currency(trimmed);
    let mut numeric = String::new();
    let mut saw_digit = false;
    for ch in trimmed.chars() {
        if ch.is_ascii_digit() || ch == '.' || ch == ',' {
            if ch.is_ascii_digit() {
                saw_digit = true;
            }
            numeric.push(ch);
        } else if ch == '-' && !saw_digit {
            return Err(CoreError::Upstream(format!(
                "negative price is invalid: '{trimmed}'"
            )));
        }
    }

    if !saw_digit {
        return Err(CoreError::Upstream(format!(
            "price missing numeric digits: '{trimmed}'"
        )));
    }

    let cleaned = numeric.replace(',', "");
    let cleaned = cleaned.trim_end_matches('.');
    let cents = if let Some((whole_str, frac_str)) = cleaned.split_once('.') {
        if frac_str.contains('.') {
            return Err(CoreError::Upstream(format!(
                "malformed decimal price '{trimmed}'"
            )));
        }
        let whole: i64 = if whole_str.is_empty() {
            0
        } else {
            whole_str.parse::<i64>().map_err(|err| {
                CoreError::Upstream(format!("invalid whole price in '{trimmed}': {err}"))
            })?
        };

        let frac_cents: i64 = match frac_str.len() {
            0 => 0,
            1 => {
                let digit = frac_str.parse::<i64>().map_err(|err| {
                    CoreError::Upstream(format!("invalid fractional price in '{trimmed}': {err}"))
                })?;
                digit * 10
            }
            2 => frac_str.parse::<i64>().map_err(|err| {
                CoreError::Upstream(format!("invalid fractional price in '{trimmed}': {err}"))
            })?,
            _ => {
                let (first_two, rest) = frac_str.split_at(2);
                if rest.bytes().any(|b| b != b'0') {
                    return Err(CoreError::Upstream(format!(
                        "sub-cent fractional precision unsupported in '{trimmed}'"
                    )));
                }
                first_two.parse::<i64>().map_err(|err| {
                    CoreError::Upstream(format!("invalid fractional price in '{trimmed}': {err}"))
                })?
            }
        };

        whole
            .checked_mul(100)
            .and_then(|v| v.checked_add(frac_cents))
            .ok_or_else(|| CoreError::Upstream(format!("price overflow in '{trimmed}'")))?
    } else {
        let whole = cleaned
            .parse::<i64>()
            .map_err(|err| CoreError::Upstream(format!("invalid price in '{trimmed}': {err}")))?;
        whole
            .checked_mul(100)
            .ok_or_else(|| CoreError::Upstream(format!("price overflow in '{trimmed}'")))?
    };

    Ok((cents, currency))
}

fn detect_currency(raw: &str) -> String {
    let upper = raw.to_ascii_uppercase();
    for code in ["USD", "EUR", "GBP", "CNY", "RMB", "HKD", "JPY", "SGD"] {
        if upper
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|tok| tok == code)
        {
            return if code == "RMB" {
                "CNY".to_owned()
            } else {
                code.to_owned()
            };
        }
    }
    if raw.contains('€') {
        "EUR".to_owned()
    } else if raw.contains('£') {
        "GBP".to_owned()
    } else if raw.contains('¥') {
        "CNY".to_owned()
    } else {
        "USD".to_owned()
    }
}

fn normalize_billing_cycle(raw: &str) -> String {
    let collapsed = collapse_whitespace(raw).to_ascii_lowercase();
    if collapsed.is_empty() {
        return "monthly".to_owned();
    }
    match collapsed.as_str() {
        "month" | "monthly" | "/mo" => "monthly".to_owned(),
        "quarter" | "quarterly" => "quarterly".to_owned(),
        "semi-annually" | "semiannually" | "semi_annually" => "semi_annually".to_owned(),
        "annual" | "annually" | "yearly" | "year" => "annually".to_owned(),
        "one time" | "one-time" | "onetime" | "one_time" => "one_time".to_owned(),
        other => other.to_owned(),
    }
}

fn classify_stock_status(
    btn: ElementRef<'_>,
    availability_text: &str,
    pid: &str,
    gid: &str,
) -> Result<StockStatus, CoreError> {
    let el = btn.value();
    let has_disabled = el.has_class("btn-disabled", CaseSensitivity::AsciiCaseInsensitive);
    let has_warning = el.has_class("btn-warning", CaseSensitivity::AsciiCaseInsensitive);
    let has_success = el.has_class("btn-success", CaseSensitivity::AsciiCaseInsensitive);
    let href = el.attr("href").map(str::trim).unwrap_or("");
    let btn_text = collapse_whitespace(&normalize_fullwidth(&btn.text().collect::<String>()))
        .to_ascii_lowercase();
    let avail_lower = availability_text.to_ascii_lowercase();

    let oos_markers = [
        "out of stock",
        "unavailable",
        "sold out",
        "0 available",
        "缺货",
        "售罄",
        "无货",
    ];

    if has_disabled
        || has_warning
        || href.is_empty()
        || href == "#"
        || oos_markers.iter().any(|m| btn_text.contains(m))
        || oos_markers.iter().any(|m| avail_lower.contains(m))
    {
        return Ok(StockStatus::OutOfStock);
    }

    if has_success
        || href.contains("cart.php?a=add")
        || btn_text.contains("order now")
        || btn_text.contains("buy now")
        || btn_text.contains("立即购买")
    {
        return Ok(StockStatus::InStock);
    }

    Err(CoreError::Upstream(format!(
        "unable to determine stock status for server-card '{pid}' in group '{gid}'"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_price_cents_handles_spaces_commas_and_rejects_bad_inputs() {
        assert_eq!(
            parse_price_cents_and_currency("$ 7.98  USD").unwrap(),
            (798, "USD".to_owned())
        );
        assert_eq!(
            parse_price_cents_and_currency("$1,234.50 USD").unwrap(),
            (123_450, "USD".to_owned())
        );
        assert_eq!(
            parse_price_cents_and_currency("$5").unwrap(),
            (500, "USD".to_owned())
        );
        assert_eq!(
            parse_price_cents_and_currency("€ 12.3 EUR").unwrap(),
            (1230, "EUR".to_owned())
        );
        assert_eq!(
            parse_price_cents_and_currency("$.50 USD").unwrap(),
            (50, "USD".to_owned())
        );
        assert_eq!(
            parse_price_cents_and_currency("$.5 USD").unwrap(),
            (50, "USD".to_owned())
        );
        assert_eq!(
            parse_price_cents_and_currency("$5.").unwrap(),
            (500, "USD".to_owned())
        );
        assert!(parse_price_cents_and_currency("$-1.00 USD").is_err());
        assert!(parse_price_cents_and_currency("$..50 USD").is_err());
        assert!(parse_price_cents_and_currency("$1.999 USD").is_err());
        assert!(parse_price_cents_and_currency("USD").is_err());
    }

    #[test]
    fn normalize_fullwidth_and_route_inference_work() {
        let normalized =
            normalize_fullwidth("Los Angeles Cloud Server（China Premium CN2）（Limit flow)");
        assert_eq!(
            normalized,
            "Los Angeles Cloud Server(China Premium CN2)(Limit flow)"
        );
        let (region, china_opt, routes) = infer_region_and_routes(&normalized, "productus.svg");
        assert_eq!(region, "us-lax");
        assert!(china_opt);
        assert_eq!(routes, vec![RouteType::ChinaPremiumCn2, RouteType::Cn2Gia]);
    }
}
