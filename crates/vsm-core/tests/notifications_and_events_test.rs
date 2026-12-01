mod common;

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::{watch, Mutex};
use uuid::Uuid;
use wiremock::matchers::{body_string_contains, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

use vsm_core::adapter::cstserver::{build_http_client, CstServerConfig};
use vsm_core::adapter::VendorRegistry;
use vsm_core::cache::{InMemoryWriteBehindStore, TieredGroupCache};
use vsm_core::constants::CRYPTO_KEY_BYTE_LEN;
use vsm_core::crypto::EnvelopeCipher;
use vsm_core::domain::{
    AggregatedPromo, CreatePromoCmd, MonitorEventKind, NotificationChannelType, PromoDiscountType,
    PromoScopeType, RouteType, StockStatus, TargetFilterQuery, UpsertGroupCmd,
};
use vsm_core::events::{
    run_observer_loop, AlertDispatchObserver, AuditObserver, MonitorEvent, MonitorEventBus,
    SsePushObserver, StockChangedPayload,
};
use vsm_core::notifiers::smtp::{
    validate_resolved_ips, HostResolver, SmtpNotificationStrategy, SmtpTlsMode,
};
use vsm_core::notifiers::{render_alert, AlertContext, NotifierRegistry};
use vsm_core::pipeline::{GroupProbePipeline, PipelineConfig};
use vsm_core::traits::{
    AuditLogRepository, GroupCache, GroupRepository, NotificationStrategy, PromoRepository,
    SettingsRepository, TargetRepository, WriteBehindStore,
};

use common::{
    cstserver_group_fragment, sample_target, InMemoryAuditLogRepo, InMemoryGroupRepo,
    InMemoryPriceHistoryRepo, InMemoryPromoRepo, InMemorySettingsRepo, InMemoryStockEventRepo,
    InMemoryTargetRepo,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug, Default)]
struct CapturedSmtp {
    mail_from: Option<String>,
    rcpt_to: Vec<String>,
    data: String,
}

async fn spawn_mock_smtp_server() -> Result<(u16, Arc<Mutex<CapturedSmtp>>), std::io::Error> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let captured = Arc::new(Mutex::new(CapturedSmtp::default()));
    let captured_clone = Arc::clone(&captured);

    tokio::spawn(async move {
        let Ok((stream, _)) = listener.accept().await else {
            return;
        };
        let (read_half, mut write_half) = stream.into_split();
        let mut reader = BufReader::new(read_half);
        if write_half
            .write_all(b"220 localhost ESMTP test\r\n")
            .await
            .is_err()
        {
            return;
        }

        let mut line = String::new();
        loop {
            line.clear();
            let Ok(n) = reader.read_line(&mut line).await else {
                break;
            };
            if n == 0 {
                break;
            }
            let trimmed = line.trim_end_matches(['\r', '\n']);
            let upper = trimmed.to_ascii_uppercase();
            if upper.starts_with("EHLO") || upper.starts_with("HELO") {
                let _ = write_half
                    .write_all(b"250-localhost\r\n250 AUTH PLAIN LOGIN\r\n")
                    .await;
            } else if upper.starts_with("AUTH") {
                let _ = write_half
                    .write_all(b"235 2.7.0 Authentication successful\r\n")
                    .await;
            } else if upper.starts_with("MAIL FROM:") {
                captured_clone.lock().await.mail_from = Some(trimmed.to_owned());
                let _ = write_half.write_all(b"250 2.1.0 OK\r\n").await;
            } else if upper.starts_with("RCPT TO:") {
                captured_clone.lock().await.rcpt_to.push(trimmed.to_owned());
                let _ = write_half.write_all(b"250 2.1.5 OK\r\n").await;
            } else if upper == "DATA" {
                let _ = write_half
                    .write_all(b"354 End data with <CR><LF>.<CR><LF>\r\n")
                    .await;
                let mut body = String::new();
                loop {
                    let mut data_line = String::new();
                    let Ok(bytes) = reader.read_line(&mut data_line).await else {
                        break;
                    };
                    if bytes == 0 || data_line.trim_end_matches(['\r', '\n']) == "." {
                        break;
                    }
                    body.push_str(&data_line);
                }
                captured_clone.lock().await.data = body;
                let _ = write_half.write_all(b"250 2.0.0 OK queued\r\n").await;
            } else if upper == "QUIT" {
                let _ = write_half.write_all(b"221 2.0.0 Bye\r\n").await;
                break;
            } else {
                let _ = write_half.write_all(b"250 OK\r\n").await;
            }
        }
    });

    Ok((port, captured))
}

#[test]
fn smtp_config_redacts_username_and_password_and_selects_163_tls_defaults() -> TestResult {
    let raw = serde_json::json!({
        "host": "smtp.example.com",
        "port": 465,
        "username": "alerts@example.com",
        "password": "test-smtp-auth-code",
        "from": "",
        "recipients": "ops@example.org, admin@example.com"
    });
    let cfg = SmtpNotificationStrategy::parse_config(&raw)?;
    SmtpNotificationStrategy::validate_config(&cfg)?;

    assert_eq!(cfg.effective_from(), "alerts@example.com");
    assert_eq!(cfg.tls_mode(), SmtpTlsMode::ImplicitTls);
    assert_eq!(cfg.to, vec!["ops@example.org", "admin@example.com"]);

    let debug = format!("{cfg:?}");
    assert!(!debug.contains("alerts@example.com"));
    assert!(!debug.contains("test-smtp-auth-code"));
    assert!(debug.contains("****"));

    let mut cfg_587 = cfg;
    cfg_587.port = 587;
    assert_eq!(cfg_587.tls_mode(), SmtpTlsMode::StartTls);

    Ok(())
}

#[test]
fn alert_renderer_escapes_xss_validates_urls_and_includes_promos() -> TestResult {
    let mut target = sample_target(Uuid::new_v4(), StockStatus::InStock, Some(798));
    target.name = "CVM <script>alert(1)</script>".to_owned();
    target.custom_order_url = Some("javascript:alert(1)".to_owned());

    let promos = vec![AggregatedPromo {
        id: Uuid::new_v4(),
        scope_type: PromoScopeType::Vendor,
        code: "CST2026<B>".to_owned(),
        discount_label: "8折".to_owned(),
        discount_type: Some(PromoDiscountType::Rate),
        discount_value: Some(8000),
        notes: Some("Recurring".to_owned()),
        expires_at: None,
    }];

    let rendered = render_alert(&AlertContext::Restock {
        target: &target,
        promos: &promos,
    });

    assert!(rendered
        .html_body
        .contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
    assert!(!rendered.html_body.contains("<script>"));
    assert!(!rendered.html_body.contains("javascript:alert(1)"));
    assert!(rendered.html_body.contains("CST2026&lt;B&gt;"));
    assert!(rendered.text_body.contains("CST2026<B>"));
    assert!(rendered.text_body.contains("折后参考价 $6.38"));
    assert!(rendered.html_body.contains("折后参考价 $6.38"));
    assert!(!rendered.html_body.contains("立即下单"));

    // Valid order_url passes through and renders CTA button.
    target.custom_order_url = None;
    let safe_rendered = render_alert(&AlertContext::Restock {
        target: &target,
        promos: &promos,
    });
    assert!(safe_rendered.html_body.contains("立即下单"));
    assert!(safe_rendered
        .html_body
        .contains("https://cstserver.com/cart.php?a=add&amp;pid=356&amp;mode=console"));

    Ok(())
}

#[tokio::test]
async fn smtp_strategy_delivers_mime_over_loopback_tcp_with_from_fallback() -> TestResult {
    let (port, captured) = spawn_mock_smtp_server().await?;

    let target = sample_target(Uuid::new_v4(), StockStatus::InStock, Some(798));
    let rendered = render_alert(&AlertContext::Restock {
        target: &target,
        promos: &[],
    });

    let cfg_json = serde_json::json!({
        "host": "127.0.0.1",
        "port": port,
        "username": "sender@example.com",
        "password": "test-smtp-password",
        "from": "",
        "to": ["recipient@example.org"],
        "allowInsecurePlain": true
    });

    let strategy = SmtpNotificationStrategy::new(Duration::from_secs(5)).with_allow_localhost(true);
    strategy.send(&cfg_json, &rendered).await?;

    let recorded = captured.lock().await;
    let mail_from = recorded
        .mail_from
        .as_deref()
        .ok_or("mock SMTP missing MAIL FROM")?;
    assert!(mail_from.contains("sender@example.com"));
    assert_eq!(recorded.rcpt_to.len(), 1);
    assert!(recorded.rcpt_to[0].contains("recipient@example.org"));
    assert!(recorded.data.contains("multipart/alternative"));
    assert!(recorded.data.contains("CVM EPYC LACN2 X2"));

    Ok(())
}

#[tokio::test]
async fn event_bus_dispatch_observer_respects_cooldown_and_writes_audit_log() -> TestResult {
    let (port, captured) = spawn_mock_smtp_server().await?;

    let cache = Arc::new(TieredGroupCache::new("vsm:v1:", None));
    let targets = Arc::new(InMemoryTargetRepo::default());
    let promos = Arc::new(InMemoryPromoRepo::default());
    let settings = Arc::new(InMemorySettingsRepo::default());
    let audit_logs = Arc::new(InMemoryAuditLogRepo::default());
    let cipher = Arc::new(EnvelopeCipher::from_bytes([0x55u8; CRYPTO_KEY_BYTE_LEN]));

    let mut target = sample_target(Uuid::new_v4(), StockStatus::InStock, Some(798));
    target.restock_cooldown_secs = 1800;
    targets.save_target_state(&target).await?;

    let _ = promos
        .create_promo(CreatePromoCmd {
            scope_type: PromoScopeType::Vendor,
            vendor_slug: Some("cstserver".to_owned()),
            group_id: None,
            target_id: None,
            code: "VIP25OFF".to_owned(),
            discount_label: "25% OFF".to_owned(),
            discount_type: None,
            discount_value: None,
            notes: Some("Monthly recurring".to_owned()),
            expires_at: None,
            enabled: true,
        })
        .await?;

    let smtp_json = serde_json::json!({
        "host": "127.0.0.1",
        "port": port,
        "username": "monitor@example.com",
        "password": "test-smtp-password",
        "from": "monitor@example.com",
        "to": ["admin@example.org"],
        "allowInsecurePlain": true
    });
    let encrypted = cipher.encrypt(&smtp_json.to_string())?;
    let _ = settings
        .upsert_notification_setting(
            NotificationChannelType::Smtp,
            true,
            &encrypted,
            "127.0.0.1",
            None,
        )
        .await?;

    let mut registry = NotifierRegistry::new();
    registry.register(Arc::new(
        SmtpNotificationStrategy::new(Duration::from_secs(5)).with_allow_localhost(true),
    ));

    let observer = AlertDispatchObserver::new(
        cache,
        targets,
        promos,
        settings,
        audit_logs.clone(),
        Arc::new(registry),
        cipher,
    );

    let event = MonitorEvent::stock_changed(
        "cstserver",
        target.group_id,
        &StockChangedPayload {
            target_id: target.id,
            target_name: target.name.clone(),
            from_status: StockStatus::OutOfStock,
            to_status: StockStatus::InStock,
            should_alert: true,
            cooldown_secs: 1800,
        },
        Utc::now(),
    );

    // First handle dispatches email & writes audit log; second within cooldown skips.
    assert!(observer.handle_event(&event).await?);
    assert!(!observer.handle_event(&event).await?);

    let logs = audit_logs.list_audit_logs(10).await?;
    assert_eq!(logs.len(), 1);
    assert_eq!(logs[0].status, "sent");
    assert_eq!(logs[0].event_type, "alert_restock");

    let recorded = captured.lock().await;
    assert!(recorded.data.contains("VIP25OFF"));

    // Verify SsePushObserver formatting.
    let frame = SsePushObserver::format_event(&event)?;
    assert_eq!(frame.event, "stock_changed");
    assert!(frame.data.contains(&target.id.to_string()));

    // Verify AuditObserver + lagged loop survival.
    let bus = MonitorEventBus::new(16);
    let rx = bus.subscribe();
    let (tx_shutdown, rx_shutdown) = watch::channel(false);
    let audit_obs = Arc::new(AuditObserver::new(audit_logs.clone()));
    let handle = tokio::spawn(run_observer_loop(audit_obs, rx, rx_shutdown));

    // Overflow capacity (16) to force RecvError::Lagged, then send one more event.
    for i in 0..25 {
        let ev = MonitorEvent::stock_changed(
            "cstserver",
            target.group_id,
            &StockChangedPayload {
                target_id: target.id,
                target_name: format!("Plan {i}"),
                from_status: StockStatus::OutOfStock,
                to_status: StockStatus::InStock,
                should_alert: false,
                cooldown_secs: 1800,
            },
            Utc::now(),
        );
        let _ = bus.publish(ev);
    }

    tokio::time::sleep(Duration::from_millis(40)).await;
    let _ = tx_shutdown.send(true);
    let _ = handle.await;

    let all_logs = audit_logs.list_audit_logs(50).await?;
    assert!(all_logs.len() > 1);

    Ok(())
}

async fn spawn_multi_mock_smtp_server(
) -> Result<(u16, Arc<Mutex<Vec<CapturedSmtp>>>), std::io::Error> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let captured = Arc::new(Mutex::new(Vec::new()));
    let captured_clone = Arc::clone(&captured);

    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let messages = Arc::clone(&captured_clone);
            tokio::spawn(async move {
                let (read_half, mut write_half) = stream.into_split();
                let mut reader = BufReader::new(read_half);
                if write_half
                    .write_all(b"220 localhost ESMTP test\r\n")
                    .await
                    .is_err()
                {
                    return;
                }

                let mut current = CapturedSmtp::default();
                let mut line = String::new();
                loop {
                    line.clear();
                    let Ok(n) = reader.read_line(&mut line).await else {
                        break;
                    };
                    if n == 0 {
                        break;
                    }
                    let trimmed = line.trim_end_matches(['\r', '\n']);
                    let upper = trimmed.to_ascii_uppercase();
                    if upper.starts_with("EHLO") || upper.starts_with("HELO") {
                        let _ = write_half
                            .write_all(b"250-localhost\r\n250 AUTH PLAIN LOGIN\r\n")
                            .await;
                    } else if upper.starts_with("AUTH") {
                        let _ = write_half
                            .write_all(b"235 2.7.0 Authentication successful\r\n")
                            .await;
                    } else if upper.starts_with("MAIL FROM:") {
                        current.mail_from = Some(trimmed.to_owned());
                        let _ = write_half.write_all(b"250 2.1.0 OK\r\n").await;
                    } else if upper.starts_with("RCPT TO:") {
                        current.rcpt_to.push(trimmed.to_owned());
                        let _ = write_half.write_all(b"250 2.1.5 OK\r\n").await;
                    } else if upper == "DATA" {
                        let _ = write_half
                            .write_all(b"354 End data with <CR><LF>.<CR><LF>\r\n")
                            .await;
                        let mut body = String::new();
                        loop {
                            let mut data_line = String::new();
                            let Ok(bytes) = reader.read_line(&mut data_line).await else {
                                break;
                            };
                            if bytes == 0 || data_line.trim_end_matches(['\r', '\n']) == "." {
                                break;
                            }
                            body.push_str(&data_line);
                        }
                        current.data = body;
                        messages.lock().await.push(std::mem::take(&mut current));
                        let _ = write_half.write_all(b"250 2.0.0 OK queued\r\n").await;
                    } else if upper == "QUIT" {
                        let _ = write_half.write_all(b"221 2.0.0 Bye\r\n").await;
                        break;
                    } else {
                        let _ = write_half.write_all(b"250 OK\r\n").await;
                    }
                }
            });
        }
    });

    Ok((port, captured))
}

#[tokio::test]
async fn write_behind_pipeline_and_observer_dispatch_hot_restock_and_price_drop_without_burning_cooldown(
) -> TestResult {
    let server = MockServer::start().await;
    let fragment_initial = cstserver_group_fragment("33").ok_or("missing gid 33 fixture")?;
    let fragment_restocked_cheaper = fragment_initial
        .replace(
            r##"<a class="btn btn-warning btn-disabled" target="_blank" href="#">Out of Stock</a>"##,
            r##"<a class="btn btn-success" target="_blank" href="cart.php?a=add&pid=356&mode=console">Order now</a>"##,
        )
        .replace("$ 7.98  USD", "$ 5.98  USD");
    let fragment_further_drop = fragment_restocked_cheaper.replace("$ 15.98  USD", "$ 12.98  USD");

    Mock::given(method("POST"))
        .and(path("/store.php"))
        .and(query_param("action", "products"))
        .and(body_string_contains("gid=33"))
        .respond_with(ResponseTemplate::new(200).set_body_string(fragment_initial))
        .up_to_n_times(1)
        .mount(&server)
        .await;

    let (smtp_port, captured_emails) = spawn_multi_mock_smtp_server().await?;

    let client = build_http_client(Duration::from_secs(5))?;
    let registry = Arc::new(VendorRegistry::with_cstserver(
        client,
        CstServerConfig {
            base_url: server.uri(),
            ..CstServerConfig::default()
        },
    ));

    let cache = Arc::new(TieredGroupCache::new("vsm:v1:", None));
    let write_behind = Arc::new(InMemoryWriteBehindStore::new());
    let group_repo = Arc::new(InMemoryGroupRepo::default());
    // Intentionally keep PG TargetRepository completely empty to simulate pre-flush v1.2 state.
    let target_repo = Arc::new(InMemoryTargetRepo::default());
    let price_repo = Arc::new(InMemoryPriceHistoryRepo::default());
    let stock_repo = Arc::new(InMemoryStockEventRepo::default());
    let promo_repo = Arc::new(InMemoryPromoRepo::default());
    let settings_repo = Arc::new(InMemorySettingsRepo::default());
    let audit_repo = Arc::new(InMemoryAuditLogRepo::default());
    let cipher = Arc::new(EnvelopeCipher::from_bytes([0x66u8; CRYPTO_KEY_BYTE_LEN]));
    let event_bus = Arc::new(MonitorEventBus::new(64));

    let _ = group_repo
        .upsert_group(UpsertGroupCmd {
            vendor_slug: "cstserver".to_owned(),
            external_gid: "33".to_owned(),
            name: "Los Angeles Cloud Server (China Premium CN2)".to_owned(),
            icon_url: None,
            region_code: "us-lax".to_owned(),
            china_optimized: true,
            route_types: vec![RouteType::ChinaPremiumCn2, RouteType::Cn2Gia],
            poll_interval_secs: 60,
        })
        .await?;

    let _ = promo_repo
        .create_promo(CreatePromoCmd {
            scope_type: PromoScopeType::Vendor,
            vendor_slug: Some("cstserver".to_owned()),
            group_id: None,
            target_id: None,
            code: "HOTWB15".to_owned(),
            discount_label: "15% OFF".to_owned(),
            discount_type: None,
            discount_value: None,
            notes: None,
            expires_at: None,
            enabled: true,
        })
        .await?;

    let mut notifier_registry = NotifierRegistry::new();
    notifier_registry.register(Arc::new(
        SmtpNotificationStrategy::new(Duration::from_secs(5)).with_allow_localhost(true),
    ));

    let observer = Arc::new(
        AlertDispatchObserver::new(
            Arc::clone(&cache) as Arc<dyn GroupCache>,
            Arc::clone(&target_repo) as Arc<dyn TargetRepository>,
            Arc::clone(&promo_repo) as Arc<dyn PromoRepository>,
            Arc::clone(&settings_repo) as Arc<dyn SettingsRepository>,
            Arc::clone(&audit_repo) as Arc<dyn AuditLogRepository>,
            Arc::new(notifier_registry),
            Arc::clone(&cipher),
        )
        .with_write_behind(Arc::clone(&write_behind) as Arc<dyn WriteBehindStore>),
    );

    let pipeline = GroupProbePipeline::new(
        registry,
        Arc::clone(&cache) as Arc<dyn GroupCache>,
        group_repo,
        Arc::clone(&target_repo) as Arc<dyn TargetRepository>,
        price_repo,
        stock_repo,
        promo_repo,
        Arc::clone(&event_bus),
    )
    .with_write_behind(Arc::clone(&write_behind) as Arc<dyn WriteBehindStore>)
    .with_config(PipelineConfig {
        max_retries: 0,
        retry_base_delay: Duration::from_millis(1),
        circuit_failure_threshold: 3,
        circuit_open_duration: Duration::from_secs(10),
        ..PipelineConfig::default()
    });

    let mut rx = event_bus.subscribe();

    // 1. Cold start probe: buffers initial targets in WriteBehindStore; PG target_repo remains empty.
    let _ = pipeline.execute("cstserver", "33").await?;
    while rx.try_recv().is_ok() {}
    assert!(target_repo
        .list_targets(&TargetFilterQuery::default())
        .await?
        .is_empty());

    // Opt in pid 356 (restock + price alerts) and pid 357 (price alert) after cold-start creation.
    let mut hot_356_opt_in = write_behind
        .list_targets_hot(&TargetFilterQuery::default())
        .await?
        .into_iter()
        .find(|t| t.external_pid == "356")
        .ok_or("missing hot pid 356 for opt-in")?;
    hot_356_opt_in.restock_alert_enabled = true;
    hot_356_opt_in.price_alert_enabled = true;
    write_behind
        .patch_target_user_fields_hot(&hot_356_opt_in)
        .await?;

    let mut hot_357_opt_in = write_behind
        .list_targets_hot(&TargetFilterQuery::default())
        .await?
        .into_iter()
        .find(|t| t.external_pid == "357")
        .ok_or("missing hot pid 357 for opt-in")?;
    hot_357_opt_in.price_alert_enabled = true;
    write_behind
        .patch_target_user_fields_hot(&hot_357_opt_in)
        .await?;

    // 2. Second probe: pid 356 restocks AND drops from $7.98 to $5.98.
    Mock::given(method("POST"))
        .and(path("/store.php"))
        .and(query_param("action", "products"))
        .and(body_string_contains("gid=33"))
        .respond_with(ResponseTemplate::new(200).set_body_string(fragment_restocked_cheaper))
        .up_to_n_times(1)
        .mount(&server)
        .await;

    let _ = pipeline.execute("cstserver", "33").await?;
    let mut stock_event = None;
    let mut price_event = None;
    while let Ok(ev) = rx.try_recv() {
        if ev.kind == MonitorEventKind::StockChanged {
            stock_event = Some(ev);
        } else if ev.kind == MonitorEventKind::PriceChanged {
            price_event = Some(ev);
        }
    }
    let stock_ev = stock_event.ok_or("expected StockChanged event")?;
    let price_ev = price_event.ok_or("expected PriceChanged event")?;

    // 3. Missing SMTP settings must return Ok(false) WITHOUT burning cooldown!
    assert!(!observer.handle_event(&stock_ev).await?);

    // 4. Disabled SMTP settings must also return Ok(false) WITHOUT burning cooldown!
    let smtp_json = serde_json::json!({
        "host": "127.0.0.1",
        "port": smtp_port,
        "username": "monitor@example.com",
        "password": "test-smtp-password",
        "from": "monitor@example.com",
        "to": ["admin@example.org"],
        "allowInsecurePlain": true
    });
    let encrypted = cipher.encrypt(&smtp_json.to_string())?;
    let _ = settings_repo
        .upsert_notification_setting(
            NotificationChannelType::Smtp,
            false,
            &encrypted,
            "127.0.0.1",
            None,
        )
        .await?;
    assert!(!observer.handle_event(&price_ev).await?);

    // 5. Enable SMTP settings: even with PG TargetRepository still empty (and even if PG has a stale row),
    // AlertDispatchObserver resolves hot target state from WriteBehindStore and dispatches both alerts!
    let _ = settings_repo
        .upsert_notification_setting(
            NotificationChannelType::Smtp,
            true,
            &encrypted,
            "127.0.0.1",
            None,
        )
        .await?;

    // Also plant a stale PG row for pid 356 to confirm WriteBehindStore takes precedence over PG.
    let hot_356 = write_behind
        .list_targets_hot(&TargetFilterQuery::default())
        .await?
        .into_iter()
        .find(|t| t.external_pid == "356")
        .ok_or("missing hot pid 356")?;
    let mut stale_pg = hot_356.clone();
    stale_pg.price_amount_cents = None;
    stale_pg.price_display = String::new();
    stale_pg.specs = vec!["STALE_PG_SPEC".to_owned()];
    target_repo.save_target_state(&stale_pg).await?;

    assert!(observer.handle_event(&stock_ev).await?);
    assert!(observer.handle_event(&price_ev).await?);

    // 6. Also verify live MonitorEventBus -> run_observer_loop path on pid 357 ($15.98 -> $12.98),
    // which has never been inserted into PG TargetRepository at all.
    let loop_observer = Arc::new(
        AlertDispatchObserver::new(
            Arc::clone(&cache) as Arc<dyn GroupCache>,
            Arc::clone(&target_repo) as Arc<dyn TargetRepository>,
            Arc::new(InMemoryPromoRepo::default()),
            Arc::clone(&settings_repo) as Arc<dyn SettingsRepository>,
            Arc::clone(&audit_repo) as Arc<dyn AuditLogRepository>,
            observer_registry_for_test(Duration::from_secs(5)),
            Arc::clone(&cipher),
        )
        .with_write_behind(Arc::clone(&write_behind) as Arc<dyn WriteBehindStore>),
    );
    let (tx_shutdown, rx_shutdown) = watch::channel(false);
    let loop_rx = event_bus.subscribe();
    let loop_handle = tokio::spawn(run_observer_loop(loop_observer, loop_rx, rx_shutdown));

    Mock::given(method("POST"))
        .and(path("/store.php"))
        .and(query_param("action", "products"))
        .and(body_string_contains("gid=33"))
        .respond_with(ResponseTemplate::new(200).set_body_string(fragment_further_drop))
        .mount(&server)
        .await;
    let _ = pipeline.execute("cstserver", "33").await?;
    tokio::time::sleep(Duration::from_millis(150)).await;
    let _ = tx_shutdown.send(true);
    let _ = loop_handle.await;

    let emails = captured_emails.lock().await;
    assert_eq!(emails.len(), 3);

    let normalized_email = |raw: &str| raw.replace("=\r\n", "").replace("=\n", "");
    let email0 = normalized_email(&emails[0].data);
    let email1 = normalized_email(&emails[1].data);
    let email2 = normalized_email(&emails[2].data);

    // Email 0: restock alert with hot WriteBehind price ($ 5.98 USD) and specs (2GB DDR4 RAM).
    assert!(email0.contains("CVM EPYC LACN2 X2"));
    assert!(email0.contains("$ 5.98 USD"));
    assert!(email0.contains("2GB DDR4 RAM"));
    assert!(email0.contains("HOTWB15"));
    assert!(!email0.contains("STALE_PG_SPEC"));

    // Email 1: price-drop alert ($7.98 -> $5.98) with hot specs & promo.
    assert!(email1.contains("$7.98 USD"));
    assert!(email1.contains("$5.98 USD"));
    assert!(email1.contains("2GB DDR4 RAM"));
    assert!(email1.contains("HOTWB15"));
    assert!(!email1.contains("STALE_PG_SPEC"));

    // Email 2: live MonitorEventBus observer loop price-drop for pid 357 ($15.98 -> $12.98).
    assert!(email2.contains("CVM EPYC LACN2 X4"));
    assert!(email2.contains("$15.98 USD"));
    assert!(email2.contains("$12.98 USD"));
    assert!(email2.contains("4GB DDR4 RAM"));

    Ok(())
}

fn observer_registry_for_test(timeout: Duration) -> Arc<NotifierRegistry> {
    let mut registry = NotifierRegistry::new();
    registry.register(Arc::new(
        SmtpNotificationStrategy::new(timeout).with_allow_localhost(true),
    ));
    Arc::new(registry)
}

#[test]
fn smtp_ssrf_guard_blocks_metadata_private_and_loopback_unless_explicitly_allowed() -> TestResult {
    let base_raw = serde_json::json!({
        "host": "smtp.example.com",
        "port": 465,
        "username": "alerts@example.com",
        "password": "test-smtp-auth-code",
        "from": "",
        "to": ["ops@example.org"]
    });
    let mut cfg = SmtpNotificationStrategy::parse_config(&base_raw)?;

    for blocked in [
        "169.254.169.254",
        "169.254.10.20",
        "10.0.0.5",
        "172.16.0.1",
        "192.168.1.10",
        "100.64.0.1",
        "metadata.google.internal",
        "[::ffff:169.254.169.254]",
        "[fe80::1]",
        "[fc00::1]",
    ] {
        cfg.host = blocked.to_owned();
        assert!(
            matches!(
                SmtpNotificationStrategy::validate_config(&cfg),
                Err(vsm_core::error::CoreError::SsrfBlocked(_))
            ),
            "expected SsrfBlocked for {blocked}"
        );
        assert!(
            matches!(
                SmtpNotificationStrategy::validate_config_with_options(&cfg, true),
                Err(vsm_core::error::CoreError::SsrfBlocked(_))
            ),
            "expected SsrfBlocked for {blocked} even when allow_localhost=true"
        );
    }

    for loopback in ["127.0.0.1", "localhost", "::1", "[::1]", "[::127.0.0.1]"] {
        cfg.host = loopback.to_owned();
        assert!(matches!(
            SmtpNotificationStrategy::validate_config(&cfg),
            Err(vsm_core::error::CoreError::SsrfBlocked(_))
        ));
        assert!(SmtpNotificationStrategy::validate_config_with_options(&cfg, true).is_ok());
    }

    Ok(())
}

struct MockDnsResolver {
    ips: Vec<std::net::IpAddr>,
}

#[async_trait::async_trait]
impl HostResolver for MockDnsResolver {
    async fn resolve_host(
        &self,
        _host: &str,
        _port: u16,
    ) -> Result<Vec<std::net::IpAddr>, vsm_core::error::CoreError> {
        Ok(self.ips.clone())
    }
}

#[tokio::test]
async fn smtp_ssrf_guard_blocks_ipv4_compatible_zone_id_non_canonical_and_dns_rebinding(
) -> TestResult {
    let base_raw = serde_json::json!({
        "host": "smtp.example.com",
        "port": 465,
        "username": "alerts@example.com",
        "password": "test-smtp-auth-code",
        "from": "",
        "to": ["ops@example.org"]
    });
    let mut cfg = SmtpNotificationStrategy::parse_config(&base_raw)?;

    for always_blocked in [
        "[::169.254.169.254]",
        "[::ffff:169.254.169.254]",
        "[fe80::1%eth0]",
        "[::1%lo0]",
        "2852039166",
        "0x7f000001",
        "127.1",
        "127.0.1",
        "0177.0.0.1",
        "0.1.2.3",
        "100.100.100.200",
    ] {
        cfg.host = always_blocked.to_owned();
        assert!(
            matches!(
                SmtpNotificationStrategy::validate_config(&cfg),
                Err(vsm_core::error::CoreError::SsrfBlocked(_))
            ),
            "expected SsrfBlocked (allow_localhost=false) for {always_blocked}"
        );
        assert!(
            matches!(
                SmtpNotificationStrategy::validate_config_with_options(&cfg, true),
                Err(vsm_core::error::CoreError::SsrfBlocked(_))
            ),
            "expected SsrfBlocked (allow_localhost=true) for {always_blocked}"
        );
    }

    // Async DNS resolution SSRF checks inside SmtpNotificationStrategy::send()
    let target = sample_target(Uuid::new_v4(), StockStatus::InStock, Some(798));
    let rendered = render_alert(&AlertContext::Restock {
        target: &target,
        promos: &[],
    });

    let rebind_cfg = serde_json::json!({
        "host": "rebind.example.test",
        "port": 587,
        "username": "alerts@example.com",
        "password": "test-smtp-auth-code",
        "from": "alerts@example.com",
        "to": ["ops@example.org"],
        "allowInsecurePlain": true
    });

    // Hostname resolving to loopback must be blocked when allow_localhost=false
    let loopback_strategy = SmtpNotificationStrategy::new(Duration::from_secs(2)).with_resolver(
        Arc::new(MockDnsResolver {
            ips: vec![std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)],
        }),
    );
    assert!(matches!(
        loopback_strategy.send(&rebind_cfg, &rendered).await,
        Err(vsm_core::error::CoreError::SsrfBlocked(_))
    ));

    // Hostname resolving to IPv6 loopback must also be blocked when allow_localhost=false
    let v6_loopback_strategy = SmtpNotificationStrategy::new(Duration::from_secs(2)).with_resolver(
        Arc::new(MockDnsResolver {
            ips: vec![std::net::IpAddr::V6(std::net::Ipv6Addr::LOCALHOST)],
        }),
    );
    assert!(matches!(
        v6_loopback_strategy.send(&rebind_cfg, &rendered).await,
        Err(vsm_core::error::CoreError::SsrfBlocked(_))
    ));

    // Hostname resolving to cloud metadata must be blocked even when allow_localhost=true
    let metadata_strategy = SmtpNotificationStrategy::new(Duration::from_secs(2))
        .with_allow_localhost(true)
        .with_resolver(Arc::new(MockDnsResolver {
            ips: vec![std::net::IpAddr::V4(std::net::Ipv4Addr::new(
                169, 254, 169, 254,
            ))],
        }));
    assert!(matches!(
        metadata_strategy.send(&rebind_cfg, &rendered).await,
        Err(vsm_core::error::CoreError::SsrfBlocked(_))
    ));

    // SSRF_ALLOWLIST_HOSTS permits an explicit private relay IP, but still blocks metadata IPs
    let allowlist = vec!["internal-relay.example.test".to_owned()];
    assert!(validate_resolved_ips(
        "internal-relay.example.test",
        [std::net::IpAddr::V4(std::net::Ipv4Addr::new(10, 0, 10, 25))],
        false,
        &allowlist,
    )
    .is_ok());
    assert!(matches!(
        validate_resolved_ips(
            "internal-relay.example.test",
            [std::net::IpAddr::V4(std::net::Ipv4Addr::new(
                169, 254, 169, 254
            ))],
            false,
            &allowlist,
        ),
        Err(vsm_core::error::CoreError::SsrfBlocked(_))
    ));

    Ok(())
}
