#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::atomic::Ordering;
use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Body;
use chrono::{Duration as ChronoDuration, Utc};
use http::header::CONTENT_TYPE;
use http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use tokio::sync::Mutex;
use tower::ServiceExt;
use vsm_core::adapter::VendorRegistry;
use vsm_core::domain::{
    MonitorEventKind, NewPriceHistoryEntry, NewStockEvent, NotificationChannelType, PromoScopeType,
    RenderedAlert, RouteType, StockStatus, TargetFilterQuery,
};
use vsm_core::error::CoreError;
use vsm_core::events::MonitorEvent;
use vsm_core::notifiers::NotifierRegistry;
use vsm_core::traits::NotificationStrategy;
use vsm_core::{InMemoryWriteBehindStore, WriteBehindStore};
use vsm_server::build_router_with_state;
use vsm_server::config::ServerConfig;
use vsm_server::repo::seed::seed_cstserver_catalog;

use common::{build_test_app_state, with_loopback_connect_info, CountingRepositoryStore};

#[derive(Default)]
struct MockSmtpNotifier {
    sent: Mutex<Vec<(serde_json::Value, RenderedAlert)>>,
}

#[async_trait]
impl NotificationStrategy for MockSmtpNotifier {
    fn channel_type(&self) -> NotificationChannelType {
        NotificationChannelType::Smtp
    }

    async fn send(
        &self,
        channel_config_json: &serde_json::Value,
        alert: &RenderedAlert,
    ) -> Result<(), CoreError> {
        self.sent
            .lock()
            .await
            .push((channel_config_json.clone(), alert.clone()));
        Ok(())
    }
}

#[tokio::test]
async fn targets_filtering_camel_and_snake_patch_xss_and_history_merge_work() {
    let (spy, counters) = CountingRepositoryStore::new();
    let repos = spy.into_repositories();
    let summary = seed_cstserver_catalog(repos.groups.as_ref(), repos.targets.as_ref())
        .await
        .unwrap();
    assert_eq!(summary.groups_seeded, 7);
    assert_eq!(summary.targets_seeded, 29);

    let seeded_groups = repos.groups.list_groups(None).await.unwrap();
    let mut seeded_targets = repos
        .targets
        .list_targets(&TargetFilterQuery::default())
        .await
        .unwrap();

    // Mark pid=356 (CVM EPYC LACN2 X2) as OutOfStock and pid=357 as InStock in hot state
    let target_356_id = seeded_targets
        .iter()
        .find(|t| t.external_pid == "356")
        .unwrap()
        .id;
    let gid_33 = seeded_groups
        .iter()
        .find(|g| g.external_gid == "33")
        .unwrap()
        .id;

    for target in &mut seeded_targets {
        if target.external_pid == "356" {
            target.stock_status = StockStatus::OutOfStock;
            target.price_amount_cents = Some(798);
            target.lowest_price_amount_cents = Some(798);
            target.custom_tags = vec!["priority".to_owned()];
        } else if target.external_pid == "357" {
            target.stock_status = StockStatus::InStock;
            target.price_amount_cents = Some(1598);
        }
    }

    let wb = Arc::new(InMemoryWriteBehindStore::new());
    wb.warmup_if_empty(&seeded_groups, &seeded_targets)
        .await
        .unwrap();

    // Add 1 flushed PG history row + 1 pending Redis Write-Behind row (plus a duplicate of PG row)
    let t1 = Utc::now() - ChronoDuration::minutes(15);
    let t2 = Utc::now() - ChronoDuration::minutes(1);
    repos
        .price_history
        .append_price_history(NewPriceHistoryEntry {
            target_id: target_356_id,
            price_amount_cents: 898,
            price_currency: "USD".to_owned(),
            billing_cycle: "monthly".to_owned(),
            price_display: "$8.98 USD".to_owned(),
            recorded_at: t1,
        })
        .await
        .unwrap();
    repos
        .stock_events
        .append_stock_event(NewStockEvent {
            target_id: target_356_id,
            from_status: StockStatus::Unknown,
            to_status: StockStatus::OutOfStock,
            reason: Some("initial baseline".to_owned()),
            recorded_at: t1,
        })
        .await
        .unwrap();

    // Unflushed Redis buffer contains duplicate t1 + fresh t2
    wb.push_price_history(&[
        NewPriceHistoryEntry {
            target_id: target_356_id,
            price_amount_cents: 898,
            price_currency: "USD".to_owned(),
            billing_cycle: "monthly".to_owned(),
            price_display: "$8.98 USD".to_owned(),
            recorded_at: t1,
        },
        NewPriceHistoryEntry {
            target_id: target_356_id,
            price_amount_cents: 798,
            price_currency: "USD".to_owned(),
            billing_cycle: "monthly".to_owned(),
            price_display: "$7.98 USD".to_owned(),
            recorded_at: t2,
        },
    ])
    .await
    .unwrap();
    wb.push_stock_events(&[NewStockEvent {
        target_id: target_356_id,
        from_status: StockStatus::OutOfStock,
        to_status: StockStatus::InStock,
        reason: Some("restocked".to_owned()),
        recorded_at: t2,
    }])
    .await
    .unwrap();

    let state = build_test_app_state(
        ServerConfig::default(),
        repos,
        Arc::clone(&wb) as Arc<dyn WriteBehindStore>,
        None,
        NotifierRegistry::new(),
        VendorRegistry::new(),
        None,
    );
    // Pre-warm promo cache so GET /targets uses 0 PG queries
    state
        .promo_cache
        .refresh(state.repos.promos.as_ref())
        .await
        .unwrap();
    let app = build_router_with_state(state);

    let reads_before_dashboard = counters.target_reads.load(Ordering::Relaxed);
    let group_reads_before = counters.group_reads.load(Ordering::Relaxed);

    // 1. GET /api/v1/groups reads hot state (0 PG queries)
    let groups_resp = app
        .clone()
        .oneshot(with_loopback_connect_info(
            Request::builder()
                .uri("/api/v1/groups")
                .body(Body::empty())
                .unwrap(),
        ))
        .await
        .unwrap();
    assert_eq!(groups_resp.status(), StatusCode::OK);
    let groups_json: Vec<serde_json::Value> =
        serde_json::from_slice(&groups_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(groups_json.len(), 7);
    assert_eq!(
        counters.group_reads.load(Ordering::Relaxed),
        group_reads_before
    );

    // 2. GET /api/v1/targets accepts BOTH camelCase and snake_case filters (0 PG queries)
    let camel_resp = app
        .clone()
        .oneshot(with_loopback_connect_info(
            Request::builder()
                .uri(format!(
                    "/api/v1/targets?vendorSlug=cstserver&groupId={gid_33}&regionCode=us-lax&routeType=cn2_gia&chinaOptimized=true&stockStatus=out_of_stock&tag=priority&q=LACN2"
                ))
                .body(Body::empty())
                .unwrap(),
        ))
        .await
        .unwrap();
    assert_eq!(camel_resp.status(), StatusCode::OK);
    let camel_json: Vec<serde_json::Value> =
        serde_json::from_slice(&camel_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(camel_json.len(), 1);
    assert_eq!(camel_json[0]["externalPid"], "356");
    assert_eq!(camel_json[0]["isAllTimeLow"], true);

    let snake_resp = app
        .clone()
        .oneshot(with_loopback_connect_info(
            Request::builder()
                .uri(format!(
                    "/api/v1/targets?vendor_slug=cstserver&group_id={gid_33}&region_code=us-lax&route_type=cn2_gia&china_optimized=true&stock_status=out_of_stock"
                ))
                .body(Body::empty())
                .unwrap(),
        ))
        .await
        .unwrap();
    assert_eq!(snake_resp.status(), StatusCode::OK);
    let snake_json: Vec<serde_json::Value> =
        serde_json::from_slice(&snake_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(snake_json.len(), 1);
    assert_eq!(snake_json[0]["externalPid"], "356");
    assert_eq!(
        counters.target_reads.load(Ordering::Relaxed),
        reads_before_dashboard
    );

    // 3. PATCH /api/v1/targets/{id} rejects XSS URL with 422 SSRF_BLOCKED
    let xss_resp = app
        .clone()
        .oneshot(with_loopback_connect_info(
            Request::builder()
                .method(Method::PATCH)
                .uri(format!("/api/v1/targets/{target_356_id}"))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "customOrderUrl": "javascript:alert(1)"
                    })
                    .to_string(),
                ))
                .unwrap(),
        ))
        .await
        .unwrap();
    assert_eq!(xss_resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let xss_json: serde_json::Value =
        serde_json::from_slice(&xss_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(xss_json["code"], "SSRF_BLOCKED");

    // 4. Valid PATCH updates PG AND syncs Redis hot state immediately
    let patch_resp = app
        .clone()
        .oneshot(with_loopback_connect_info(
            Request::builder()
                .method(Method::PATCH)
                .uri(format!("/api/v1/targets/{target_356_id}"))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "customOrderUrl": "https://example.com/cart?pid=356",
                        "routeTypes": [RouteType::Cn2Gia, RouteType::As9929],
                        "targetPriceCents": 750
                    })
                    .to_string(),
                ))
                .unwrap(),
        ))
        .await
        .unwrap();
    assert_eq!(patch_resp.status(), StatusCode::OK);
    let patched_json: serde_json::Value =
        serde_json::from_slice(&patch_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(
        patched_json["customOrderUrl"],
        "https://example.com/cart?pid=356"
    );
    assert_eq!(patched_json["targetPriceCents"], 750);

    // Confirm GET /targets immediately shows the patched value from hot state
    let after_patch = app
        .clone()
        .oneshot(with_loopback_connect_info(
            Request::builder()
                .uri("/api/v1/targets?q=LACN2%20X2")
                .body(Body::empty())
                .unwrap(),
        ))
        .await
        .unwrap();
    let after_json: Vec<serde_json::Value> =
        serde_json::from_slice(&after_patch.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(
        after_json[0]["customOrderUrl"],
        "https://example.com/cart?pid=356"
    );

    // 5. Merged /history, /events, and /price-history show PG + unflushed Redis (deduplicated & DESC)
    let hist_resp = app
        .clone()
        .oneshot(with_loopback_connect_info(
            Request::builder()
                .uri(format!("/api/v1/targets/{target_356_id}/history"))
                .body(Body::empty())
                .unwrap(),
        ))
        .await
        .unwrap();
    assert_eq!(hist_resp.status(), StatusCode::OK);
    let hist_json: serde_json::Value =
        serde_json::from_slice(&hist_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(hist_json["priceHistory"].as_array().unwrap().len(), 2);
    assert_eq!(hist_json["priceHistory"][0]["priceAmountCents"], 798);
    assert_eq!(hist_json["priceHistory"][1]["priceAmountCents"], 898);
    assert_eq!(hist_json["stockEvents"].as_array().unwrap().len(), 2);
    assert_eq!(hist_json["stockEvents"][0]["toStatus"], "in_stock");

    let ev_resp = app
        .clone()
        .oneshot(with_loopback_connect_info(
            Request::builder()
                .uri(format!("/api/v1/targets/{target_356_id}/events"))
                .body(Body::empty())
                .unwrap(),
        ))
        .await
        .unwrap();
    assert_eq!(ev_resp.status(), StatusCode::OK);
    let ev_json: Vec<serde_json::Value> =
        serde_json::from_slice(&ev_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(ev_json.len(), 2);
    assert_eq!(ev_json[0]["toStatus"], "in_stock");

    let ph_resp = app
        .oneshot(with_loopback_connect_info(
            Request::builder()
                .uri(format!("/api/v1/targets/{target_356_id}/price-history"))
                .body(Body::empty())
                .unwrap(),
        ))
        .await
        .unwrap();
    assert_eq!(ph_resp.status(), StatusCode::OK);
    let ph_json: Vec<serde_json::Value> =
        serde_json::from_slice(&ph_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(ph_json.len(), 2);
    assert_eq!(ph_json[0]["priceAmountCents"], 798);
}

#[tokio::test]
async fn three_tier_promos_smtp_encryption_and_sse_stream_work() {
    let (spy, _) = CountingRepositoryStore::new();
    let repos = spy.into_repositories();
    seed_cstserver_catalog(repos.groups.as_ref(), repos.targets.as_ref())
        .await
        .unwrap();
    let groups = repos.groups.list_groups(None).await.unwrap();
    let targets = repos
        .targets
        .list_targets(&TargetFilterQuery::default())
        .await
        .unwrap();
    let group_33 = groups.iter().find(|g| g.external_gid == "33").unwrap();
    let target_356 = targets.iter().find(|t| t.external_pid == "356").unwrap();

    let wb = Arc::new(InMemoryWriteBehindStore::new());
    wb.warmup_if_empty(&groups, &targets).await.unwrap();

    let mock_smtp = Arc::new(MockSmtpNotifier::default());
    let mut notifiers = NotifierRegistry::new();
    notifiers.register(Arc::clone(&mock_smtp) as Arc<dyn NotificationStrategy>);

    let state = build_test_app_state(
        ServerConfig::default(),
        repos,
        wb,
        None,
        notifiers,
        VendorRegistry::new(),
        None,
    );
    let event_bus = state.event_bus.clone();
    let app = build_router_with_state(state);

    // 1. Create 3-tier promos (vendor, group, target) + expired promo + reject invalid scope
    let invalid_promo = app
        .clone()
        .oneshot(with_loopback_connect_info(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/promos")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "scopeType": PromoScopeType::Vendor,
                        "vendorSlug": "cstserver",
                        "groupId": group_33.id,
                        "code": "BAD",
                        "discountLabel": "10% OFF",
                        "enabled": true
                    })
                    .to_string(),
                ))
                .unwrap(),
        ))
        .await
        .unwrap();
    assert_eq!(invalid_promo.status(), StatusCode::BAD_REQUEST);

    for payload in [
        serde_json::json!({
            "scopeType": PromoScopeType::Vendor,
            "vendorSlug": "cstserver",
            "code": "VENDOR10",
            "discountLabel": "10% OFF",
            "enabled": true
        }),
        serde_json::json!({
            "scopeType": PromoScopeType::Group,
            "groupId": group_33.id,
            "code": "CN2GROUP20",
            "discountLabel": "20% OFF",
            "enabled": true
        }),
        serde_json::json!({
            "scopeType": PromoScopeType::Target,
            "targetId": target_356.id,
            "code": "EXPIRED99",
            "discountLabel": "99% OFF",
            "expiresAt": (Utc::now() - ChronoDuration::hours(1)).to_rfc3339(),
            "enabled": true
        }),
        serde_json::json!({
            "scopeType": PromoScopeType::Target,
            "targetId": target_356.id,
            "code": "LACN2SAVE",
            "discountLabel": "$1 OFF",
            "enabled": true
        }),
    ] {
        let resp = app
            .clone()
            .oneshot(with_loopback_connect_info(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/promos")
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(payload.to_string()))
                    .unwrap(),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::CREATED);
    }

    let targets_resp = app
        .clone()
        .oneshot(with_loopback_connect_info(
            Request::builder()
                .uri("/api/v1/targets?q=LACN2%20X2")
                .body(Body::empty())
                .unwrap(),
        ))
        .await
        .unwrap();
    let targets_json: Vec<serde_json::Value> =
        serde_json::from_slice(&targets_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    let promos = targets_json[0]["activePromos"].as_array().unwrap();
    assert_eq!(promos.len(), 3);
    assert_eq!(promos[0]["code"], "LACN2SAVE");
    assert_eq!(promos[1]["code"], "CN2GROUP20");
    assert_eq!(promos[2]["code"], "VENDOR10");

    // 2. PUT /api/v1/settings/smtp -> 163 fallback (from=username, port=465 useTls=true, useStarttls=false)
    let smtp_put = app
        .clone()
        .oneshot(with_loopback_connect_info(
            Request::builder()
                .method(Method::PUT)
                .uri("/api/v1/settings/smtp")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "enabled": true,
                        "host": "smtp.example.com",
                        "port": 465,
                        "username": "notifier-account@example.com",
                        "password": "dummy_smtp_auth_code",
                        "to": ["recipient@example.com"]
                    })
                    .to_string(),
                ))
                .unwrap(),
        ))
        .await
        .unwrap();
    assert_eq!(smtp_put.status(), StatusCode::OK);
    let smtp_put_bytes = smtp_put.into_body().collect().await.unwrap().to_bytes();
    let smtp_put_str = String::from_utf8(smtp_put_bytes.to_vec()).unwrap();
    assert!(!smtp_put_str.contains("dummy_smtp_auth_code"));
    let smtp_view: serde_json::Value = serde_json::from_str(&smtp_put_str).unwrap();
    assert_eq!(smtp_view["hasPassword"], true);
    assert_eq!(smtp_view["from"], "notifier-account@example.com");
    assert_eq!(smtp_view["useTls"], true);
    assert_eq!(smtp_view["useStarttls"], false);

    // PUT without password preserves stored password
    let smtp_put_keep = app
        .clone()
        .oneshot(with_loopback_connect_info(
            Request::builder()
                .method(Method::PUT)
                .uri("/api/v1/settings/smtp")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "enabled": true,
                        "host": "smtp.example.com",
                        "port": 465,
                        "username": "notifier-account@example.com",
                        "to": ["recipient@example.com"]
                    })
                    .to_string(),
                ))
                .unwrap(),
        ))
        .await
        .unwrap();
    assert_eq!(smtp_put_keep.status(), StatusCode::OK);

    // POST /api/v1/settings/smtp/test sends using preserved password & records audit log
    let smtp_test = app
        .clone()
        .oneshot(with_loopback_connect_info(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/settings/smtp/test")
                .body(Body::empty())
                .unwrap(),
        ))
        .await
        .unwrap();
    assert_eq!(smtp_test.status(), StatusCode::OK);
    {
        let sent = mock_smtp.sent.lock().await;
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0["password"], "dummy_smtp_auth_code");
    }

    let alerts_resp = app
        .clone()
        .oneshot(with_loopback_connect_info(
            Request::builder()
                .uri("/api/v1/alerts")
                .body(Body::empty())
                .unwrap(),
        ))
        .await
        .unwrap();
    let alerts_json: Vec<serde_json::Value> =
        serde_json::from_slice(&alerts_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(alerts_json.len(), 1);
    assert_eq!(alerts_json[0]["eventType"], "smtp_test");
    assert_eq!(alerts_json[0]["status"], "sent");

    // 3. SSE /api/v1/events/stream delivers live MonitorEvent frames
    let sse_resp = app
        .oneshot(with_loopback_connect_info(
            Request::builder()
                .uri("/api/v1/events/stream")
                .body(Body::empty())
                .unwrap(),
        ))
        .await
        .unwrap();
    assert_eq!(sse_resp.status(), StatusCode::OK);

    let _ = event_bus.publish(MonitorEvent {
        kind: MonitorEventKind::StockChanged,
        vendor_slug: "cstserver".to_owned(),
        group_id: Some(group_33.id),
        target_id: Some(target_356.id),
        payload: serde_json::json!({ "toStatus": "in_stock" }),
        occurred_at: Utc::now(),
    });

    let mut body = sse_resp.into_body();
    let frame = tokio::time::timeout(std::time::Duration::from_secs(2), body.frame())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let data = frame.into_data().unwrap();
    let text = String::from_utf8(data.to_vec()).unwrap();
    assert!(text.contains("event: stock_changed"));
    assert!(text.contains("cstserver"));
}

#[tokio::test]
async fn g2_hot_filter_matches_specs_and_case_insensitive_region_and_g5_rewarms_empty_hot_store() {
    let (spy, counters) = CountingRepositoryStore::new();
    let repos = spy.into_repositories();
    seed_cstserver_catalog(repos.groups.as_ref(), repos.targets.as_ref())
        .await
        .unwrap();

    // Start with an EMPTY WriteBehindStore (simulating post-86400s Redis TTL expiry + cold L1)
    let wb = Arc::new(InMemoryWriteBehindStore::new());
    let state = build_test_app_state(
        ServerConfig::default(),
        repos,
        Arc::clone(&wb) as Arc<dyn WriteBehindStore>,
        None,
        NotifierRegistry::new(),
        VendorRegistry::new(),
        None,
    );
    state
        .promo_cache
        .refresh(state.repos.promos.as_ref())
        .await
        .unwrap();
    let app = build_router_with_state(state);

    // G5: GET /api/v1/groups and /api/v1/targets re-warm from PG when hot state is empty
    let groups_resp = app
        .clone()
        .oneshot(with_loopback_connect_info(
            Request::builder()
                .uri("/api/v1/groups")
                .body(Body::empty())
                .unwrap(),
        ))
        .await
        .unwrap();
    assert_eq!(groups_resp.status(), StatusCode::OK);
    let groups_json: Vec<serde_json::Value> =
        serde_json::from_slice(&groups_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(groups_json.len(), 7);
    assert_eq!(wb.list_groups_hot().await.unwrap().len(), 7);
    assert_eq!(
        wb.list_targets_hot(&TargetFilterQuery::default())
            .await
            .unwrap()
            .len(),
        29
    );

    // Subsequent GET /api/v1/targets uses re-warmed hot store (0 PG reads)
    let reads_before = counters.target_reads.load(Ordering::Relaxed);

    // G2: q=DDR4 matches specs in WriteBehindStore
    let ddr4_resp = app
        .clone()
        .oneshot(with_loopback_connect_info(
            Request::builder()
                .uri("/api/v1/targets?q=DDR4")
                .body(Body::empty())
                .unwrap(),
        ))
        .await
        .unwrap();
    assert_eq!(ddr4_resp.status(), StatusCode::OK);
    let ddr4_json: Vec<serde_json::Value> =
        serde_json::from_slice(&ddr4_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(ddr4_json.len(), 29);

    // G2: regionCode=US-LAX (case-insensitive) matches 12 US-LAX targets in WriteBehindStore
    let lax_resp = app
        .clone()
        .oneshot(with_loopback_connect_info(
            Request::builder()
                .uri("/api/v1/targets?regionCode=US-LAX")
                .body(Body::empty())
                .unwrap(),
        ))
        .await
        .unwrap();
    assert_eq!(lax_resp.status(), StatusCode::OK);
    let lax_json: Vec<serde_json::Value> =
        serde_json::from_slice(&lax_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(lax_json.len(), 12);

    // G2: snake_case region_code=HK-HKG matches 9 HK-HKG targets
    let hk_resp = app
        .clone()
        .oneshot(with_loopback_connect_info(
            Request::builder()
                .uri("/api/v1/targets?region_code=HK-HKG")
                .body(Body::empty())
                .unwrap(),
        ))
        .await
        .unwrap();
    assert_eq!(hk_resp.status(), StatusCode::OK);
    let hk_json: Vec<serde_json::Value> =
        serde_json::from_slice(&hk_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(hk_json.len(), 9);

    assert_eq!(counters.target_reads.load(Ordering::Relaxed), reads_before);
}

#[tokio::test]
async fn promo_numeric_discounts_and_target_group_pagination_search_work() {
    let (spy, _counters) = CountingRepositoryStore::new();
    let repos = spy.into_repositories();
    seed_cstserver_catalog(repos.groups.as_ref(), repos.targets.as_ref())
        .await
        .unwrap();

    let seeded_groups = repos.groups.list_groups(None).await.unwrap();
    let seeded_targets = repos
        .targets
        .list_targets(&TargetFilterQuery::default())
        .await
        .unwrap();
    let wb = Arc::new(InMemoryWriteBehindStore::new());
    wb.warmup_if_empty(&seeded_groups, &seeded_targets)
        .await
        .unwrap();

    let state = build_test_app_state(
        ServerConfig::default(),
        repos,
        wb,
        None,
        NotifierRegistry::new(),
        VendorRegistry::new(),
        None,
    );
    let app = build_router_with_state(state);

    // 1. Target pagination + Chinese region search (?q=洛杉矶&offset=0&limit=5)
    let page1_resp = app
        .clone()
        .oneshot(with_loopback_connect_info(
            Request::builder()
                .uri("/api/v1/targets?q=%E6%B4%9B%E6%9D%89%E7%9F%B6&offset=0&limit=5")
                .body(Body::empty())
                .unwrap(),
        ))
        .await
        .unwrap();
    assert_eq!(page1_resp.status(), StatusCode::OK);
    assert_eq!(page1_resp.headers().get("x-total-count").unwrap(), "12");
    let page1: Vec<serde_json::Value> =
        serde_json::from_slice(&page1_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(page1.len(), 5);

    // Group pagination + keyword search (?q=香港&offset=0&limit=1)
    let grp_resp = app
        .clone()
        .oneshot(with_loopback_connect_info(
            Request::builder()
                .uri("/api/v1/groups?q=%E9%A6%99%E6%B8%AF&offset=0&limit=1")
                .body(Body::empty())
                .unwrap(),
        ))
        .await
        .unwrap();
    assert_eq!(grp_resp.status(), StatusCode::OK);
    assert_eq!(grp_resp.headers().get("x-total-count").unwrap(), "2");
    let grp_page: Vec<serde_json::Value> =
        serde_json::from_slice(&grp_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(grp_page.len(), 1);

    // 2. Create rate promo with blank discountLabel -> server auto-fills "4折"
    let create_rate = app
        .clone()
        .oneshot(with_loopback_connect_info(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/promos")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "scopeType": PromoScopeType::Vendor,
                        "vendorSlug": "cstserver",
                        "code": "CSTOU4",
                        "discountLabel": "",
                        "discountType": "rate",
                        "discountValue": 4000,
                        "enabled": true
                    })
                    .to_string(),
                ))
                .unwrap(),
        ))
        .await
        .unwrap();
    assert_eq!(create_rate.status(), StatusCode::CREATED);
    let created_rate: serde_json::Value =
        serde_json::from_slice(&create_rate.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(created_rate["discountLabel"], "4折");
    assert_eq!(created_rate["discountType"], "rate");
    assert_eq!(created_rate["discountValue"], 4000);
    let promo_id = created_rate["id"].as_str().unwrap();

    // GET /api/v1/targets exposes numeric discountType/discountValue inside activePromos
    let targets_with_promo = app
        .clone()
        .oneshot(with_loopback_connect_info(
            Request::builder()
                .uri("/api/v1/targets?limit=1")
                .body(Body::empty())
                .unwrap(),
        ))
        .await
        .unwrap();
    let targets_json: Vec<serde_json::Value> = serde_json::from_slice(
        &targets_with_promo
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes(),
    )
    .unwrap();
    assert_eq!(targets_json[0]["activePromos"][0]["discountType"], "rate");
    assert_eq!(targets_json[0]["activePromos"][0]["discountValue"], 4000);

    // 3. PATCH to fixed_amount then clear back to null
    let patch_fixed = app
        .clone()
        .oneshot(with_loopback_connect_info(
            Request::builder()
                .method(Method::PATCH)
                .uri(format!("/api/v1/promos/{promo_id}"))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "discountLabel": "",
                        "discountType": "fixed_amount",
                        "discountValue": 200
                    })
                    .to_string(),
                ))
                .unwrap(),
        ))
        .await
        .unwrap();
    assert_eq!(patch_fixed.status(), StatusCode::OK);
    let patched_json: serde_json::Value =
        serde_json::from_slice(&patch_fixed.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(patched_json["discountLabel"], "立减 $2.00");
    assert_eq!(patched_json["discountType"], "fixed_amount");
    assert_eq!(patched_json["discountValue"], 200);

    // Out-of-range rate returns 400 INVALID_INPUT
    let bad_resp = app
        .oneshot(with_loopback_connect_info(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/promos")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "scopeType": PromoScopeType::Vendor,
                        "vendorSlug": "cstserver",
                        "code": "BADRATE",
                        "discountLabel": "",
                        "discountType": "rate",
                        "discountValue": 10000,
                        "enabled": true
                    })
                    .to_string(),
                ))
                .unwrap(),
        ))
        .await
        .unwrap();
    assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);
}
