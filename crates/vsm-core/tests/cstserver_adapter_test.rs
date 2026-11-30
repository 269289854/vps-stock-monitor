mod common;

use std::collections::HashSet;
use std::time::Duration;

use wiremock::matchers::{body_string_contains, header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

use vsm_core::adapter::cstserver::{
    build_http_client, parse_price_cents_and_currency, CstServerAdapter, CstServerConfig,
};
use vsm_core::adapter::VendorRegistry;
use vsm_core::domain::{RouteType, StockStatus};
use vsm_core::error::CoreError;
use vsm_core::traits::VendorAdapter;

use common::{cstserver_group_fragment, CSTSERVER_CATALOG_HTML};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[tokio::test]
async fn cstserver_discover_and_parse_all_7_groups_and_29_plans() -> TestResult {
    let server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/store.php"))
        .and(query_param("c", "cloud"))
        .respond_with(ResponseTemplate::new(200).set_body_string(CSTSERVER_CATALOG_HTML))
        .mount(&server)
        .await;

    for gid in ["25", "19", "26", "33", "13", "30", "14"] {
        let body = cstserver_group_fragment(gid).ok_or("missing group fixture")?;
        Mock::given(method("POST"))
            .and(path("/store.php"))
            .and(query_param("action", "products"))
            .and(header("X-Requested-With", "XMLHttpRequest"))
            .and(body_string_contains(format!("gid={gid}")))
            .respond_with(ResponseTemplate::new(200).set_body_string(body))
            .mount(&server)
            .await;
    }

    let client = build_http_client(Duration::from_secs(5))?;
    let config = CstServerConfig {
        base_url: server.uri(),
        catalog_path: "/store.php?c=cloud".to_owned(),
        products_path: "/store.php?action=products".to_owned(),
        ..CstServerConfig::default()
    };
    let registry = VendorRegistry::with_cstserver(client, config);
    let adapter = registry.resolve("cstserver")?;

    let groups = adapter.discover_groups().await?;
    assert_eq!(groups.len(), 7);

    let g33 = groups
        .iter()
        .find(|g| g.external_gid == "33")
        .ok_or("group 33 missing")?;
    assert!(!g33.name.contains('\u{FF08}'));
    assert_eq!(g33.inferred_region, "us-lax");
    assert!(g33.inferred_china_optimized);
    assert!(g33
        .inferred_route_types
        .contains(&RouteType::ChinaPremiumCn2));
    assert!(g33.inferred_route_types.contains(&RouteType::Cn2Gia));
    assert_eq!(
        g33.icon_url.as_deref(),
        Some(
            format!(
                "{}/templates/cstserver/assets/img/productus.svg",
                server.uri()
            )
            .as_str()
        )
    );

    let mut total_plans = 0usize;
    let mut oos_pids = HashSet::new();
    let mut in_stock_count = 0usize;

    for group in &groups {
        let raw = adapter.fetch_group_raw(&group.external_gid).await?;
        assert_eq!(raw.status_code, 200);
        assert_eq!(raw.sha256_hex.len(), 64);

        let raw_again = adapter.fetch_group_raw(&group.external_gid).await?;
        assert_eq!(raw.sha256_hex, raw_again.sha256_hex);

        let html = std::str::from_utf8(&raw.bytes)?;
        let parsed = adapter.parse_group(&group.external_gid, html)?;
        for plan in parsed {
            total_plans += 1;
            assert!(plan
                .order_url
                .contains(&format!("pid={}", plan.external_pid)));
            assert!(plan.order_url.starts_with(&server.uri()));
            assert_eq!(plan.specs.len(), 6);
            assert_eq!(plan.billing_cycle, "monthly");
            match plan.stock_status {
                StockStatus::OutOfStock => {
                    oos_pids.insert(plan.external_pid);
                }
                StockStatus::InStock => {
                    in_stock_count += 1;
                }
                StockStatus::Unknown => {
                    return Err("parsed product should never be Unknown".into());
                }
            }
        }
    }

    assert_eq!(total_plans, 29);
    assert_eq!(in_stock_count, 24);
    assert_eq!(
        oos_pids,
        HashSet::from([
            "292".to_owned(),
            "291".to_owned(),
            "309".to_owned(),
            "356".to_owned(),
            "154".to_owned(),
        ])
    );

    Ok(())
}

#[tokio::test]
async fn cstserver_parse_guards_reject_empty_and_full_html_and_ignore_nested_availability(
) -> TestResult {
    let client = build_http_client(Duration::from_secs(5))?;
    let adapter = CstServerAdapter::new(client, CstServerConfig::default());

    assert!(matches!(
        adapter.parse_group("33", "   "),
        Err(CoreError::Upstream(_))
    ));
    assert!(matches!(
        adapter.parse_group("33", "<!DOCTYPE html><html><body>Storefront</body></html>"),
        Err(CoreError::Upstream(_))
    ));

    let fragment = r##"<li class="server-card" id="356">
      <div class="product">
        <div class="cpu">CVM EPYC LACN2 X2<div class="availability">3 Available</div></div>
        <div class="element-container"><div class="cpu-benchmark element"><strong>2 Cpu</strong></div></div>
        <div class="price-container">
          <div class="price"><span><b>$ 7.98  USD</b> Monthly</span></div>
          <a class="btn btn-warning btn-disabled" href="#">Out of Stock</a>
        </div>
      </div>
    </li>"##;
    let parsed = adapter.parse_group("33", fragment)?;
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0].name, "CVM EPYC LACN2 X2");
    assert_eq!(parsed[0].price_amount_cents, 798);
    assert_eq!(parsed[0].price_currency, "USD");
    assert_eq!(parsed[0].stock_status, StockStatus::OutOfStock);
    assert_eq!(
        parsed[0].order_url,
        "https://cstserver.com/cart.php?a=add&pid=356&mode=console"
    );

    // Regression: leading-dot fractional prices like "$.50 USD" must parse as 50 cents ($0.50),
    // not 5000 cents ($50.00).
    assert_eq!(
        parse_price_cents_and_currency("$.50 USD")?,
        (50, "USD".to_owned())
    );
    assert_eq!(
        parse_price_cents_and_currency("$.5 USD")?,
        (50, "USD".to_owned())
    );

    Ok(())
}

#[tokio::test]
async fn cstserver_blocks_cross_origin_redirects_and_formats_http_errors() -> TestResult {
    let server = MockServer::start().await;

    Mock::given(method("POST"))
        .and(path("/store.php"))
        .and(query_param("action", "products"))
        .and(body_string_contains("gid=99"))
        .respond_with(
            ResponseTemplate::new(302).insert_header("Location", "https://evil.example/steal"),
        )
        .mount(&server)
        .await;

    Mock::given(method("POST"))
        .and(path("/store.php"))
        .and(query_param("action", "products"))
        .and(body_string_contains("gid=429"))
        .respond_with(ResponseTemplate::new(429))
        .mount(&server)
        .await;

    let client = build_http_client(Duration::from_secs(5))?;
    let adapter = CstServerAdapter::new(
        client,
        CstServerConfig {
            base_url: server.uri(),
            ..CstServerConfig::default()
        },
    );

    assert!(matches!(
        adapter.fetch_group_raw("99").await,
        Err(CoreError::SsrfBlocked(_))
    ));

    let err_429 = adapter
        .fetch_group_raw("429")
        .await
        .err()
        .ok_or("expected 429 error")?;
    assert!(err_429.to_string().contains("upstream HTTP 429"));

    Ok(())
}

#[test]
fn cstserver_normalizes_fullwidth_digits_currency_product_prefix_and_public_base_url() -> TestResult
{
    let client = build_http_client(Duration::from_secs(5))?;
    let adapter = CstServerAdapter::new(
        client,
        CstServerConfig {
            base_url: "http://127.0.0.1:18080".to_owned(),
            public_base_url: Some("https://cstserver.com".to_owned()),
            ..CstServerConfig::default()
        },
    );

    let fragment = r##"<ul class="server-list">
      <li class="server-card" id="product-159">
        <div class="product">
          <div class="cpu">１Ｈ　ＵＳ　ＫＶＭ<span class="availability">In Stock</span></div>
        </div>
        <div class="specs">
          <div class="element-container"><div class="cpu-benchmark element"><strong>２核 ４Ｇ</strong></div></div>
        </div>
        <div class="price-container">
          <div class="price"><span><b>＄９．９９ USD</b></span><small class="cycle">monthly</small></div>
          <a class="btn btn-success" href="cart.php?a=add&pid=159">Order Now</a>
        </div>
      </li>
    </ul>"##;

    let parsed = adapter.parse_group("14", fragment)?;
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0].external_pid, "159");
    assert_eq!(parsed[0].name, "1H US KVM");
    assert_eq!(parsed[0].specs, vec!["2核 4G"]);
    assert_eq!(parsed[0].price_amount_cents, 999);
    assert_eq!(parsed[0].price_currency, "USD");
    assert_eq!(
        parsed[0].order_url,
        "https://cstserver.com/cart.php?a=add&pid=159&mode=console"
    );
    assert_eq!(
        parsed[0].store_url,
        "https://cstserver.com/store.php?c=cloud"
    );

    Ok(())
}

#[test]
fn cstserver_normalizes_fullwidth_oos_button_text_and_rejects_malformed_pid() -> TestResult {
    let client = build_http_client(Duration::from_secs(5))?;
    let adapter = CstServerAdapter::new(client, CstServerConfig::default());

    let fullwidth_oos_fragment = r##"<li class="server-card" data-pid="356">
      <div class="product"><div class="cpu">CVM EPYC LACN2 X2</div></div>
      <div class="price-container">
        <div class="price"><span><b>$ 7.98 USD</b> Monthly</span></div>
        <a class="btn btn-success" href="cart.php?a=add&pid=356">Ｏｕｔ　ｏｆ　Ｓｔｏｃｋ</a>
      </div>
    </li>"##;
    let parsed = adapter.parse_group("33", fullwidth_oos_fragment)?;
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0].stock_status, StockStatus::OutOfStock);

    for bad_pid in [
        "356&evil=1",
        "356?x=1",
        "356#frag",
        "356/../../x",
        "356 evil",
    ] {
        let injected_fragment = format!(
            r##"<li class="server-card" data-pid="{bad_pid}">
              <div class="product"><div class="cpu">Bad PID Plan</div></div>
              <div class="price-container">
                <div class="price"><span><b>$ 7.98 USD</b> Monthly</span></div>
                <a class="btn btn-success" href="cart.php?a=add&pid=356">Order Now</a>
              </div>
            </li>"##
        );
        assert!(
            matches!(
                adapter.parse_group("33", &injected_fragment),
                Err(CoreError::Upstream(_))
            ),
            "expected CoreError::Upstream for malformed data-pid='{bad_pid}'"
        );
    }

    Ok(())
}

#[tokio::test]
async fn build_http_client_with_socks5_and_socks5h_proxy_sends_socks5_greeting() -> TestResult {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use vsm_core::adapter::cstserver::build_http_client_with_proxy;

    for (scheme, target_url) in [
        ("socks5", "http://127.0.0.1:1/store.php"),
        ("socks5h", "http://example.invalid/store.php"),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;

        let accept_task = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await?;
            let mut buf = [0u8; 16];
            let n = stream.read(&mut buf).await?;
            // Reject auth cleanly so reqwest fails immediately after greeting without waiting timeout.
            let _ = stream.write_all(&[0x05, 0xFF]).await;
            Ok::<(usize, [u8; 16]), std::io::Error>((n, buf))
        });

        let proxy_url = format!("{scheme}://{addr}");
        let client = build_http_client_with_proxy(Duration::from_secs(3), Some(&proxy_url))?;
        let resp = client.get(target_url).send().await;
        assert!(
            resp.is_err(),
            "mock SOCKS5 listener rejects auth so send() should fail after handshake"
        );
        if let Err(err) = resp {
            let msg = format!("{err:?}");
            assert!(
                !msg.contains("unsupported scheme"),
                "unexpected unsupported scheme error for {scheme}: {msg}"
            );
        }

        let (n, buf) = tokio::time::timeout(Duration::from_secs(3), accept_task).await???;
        assert!(
            n >= 2,
            "expected SOCKS5 greeting bytes for {scheme}, got {n}"
        );
        assert_eq!(
            buf[0], 0x05,
            "expected SOCKS5 version byte 0x05 for {scheme}, got {:#04x}",
            buf[0]
        );
    }

    Ok(())
}
