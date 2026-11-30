//! Axum HTTP/SSE server entrypoint for `vps-stock-monitor`.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::net::TcpListener;
use tokio::sync::watch;
use tracing_subscriber::EnvFilter;
use vsm_core::adapter::cstserver::{
    build_http_client_with_proxy, CstServerAdapter, CstServerConfig,
};
use vsm_core::adapter::VendorRegistry;
use vsm_core::cache::redis::RedisGroupCache;
use vsm_core::cache::TieredGroupCache;
use vsm_core::constants::{DEFAULT_HTTP_TIMEOUT_SECS, DEFAULT_POLL_INTERVAL_SECS};
use vsm_core::crypto::EnvelopeCipher;
use vsm_core::domain::{NotificationChannelType, TargetFilterQuery};
use vsm_core::error::CoreError;
use vsm_core::events::{run_observer_loop, AlertDispatchObserver, AuditObserver, MonitorEventBus};
use vsm_core::notifiers::smtp::SmtpNotificationStrategy;
use vsm_core::notifiers::{NotifierRegistry, TelegramNotifierStub, WebhookNotifierStub};
use vsm_core::pipeline::{GroupProbePipeline, PipelineConfig};
use vsm_core::polling::JitteredPollingStrategy;
use vsm_core::traits::GroupCache;
use vsm_core::{InMemoryWriteBehindStore, RedisWriteBehindStore, WriteBehindStore};

use vsm_server::auth::HybridAuthService;
use vsm_server::config::ServerConfig;
use vsm_server::flusher::{BatchFlushSink, PgWriteBehindFlusher};
use vsm_server::repo::in_memory::InMemoryRepositoryStore;
use vsm_server::repo::pg::{connect_pg_pool, run_migrations, PgRepositoryStore};
use vsm_server::repo::seed::seed_cstserver_catalog_with_options;
use vsm_server::repo::Repositories;
use vsm_server::scheduler::{
    spawn_scheduler_tasks, GroupProber, PipelineGroupProber, SchedulerController,
};
use vsm_server::state::{AppState, PromoHotCache, SchedulerTrigger};
use vsm_server::write_behind::ServerWriteBehindStore;
use vsm_server::{build_router_with_state, config::SmtpBootstrapConfig};

const SHUTDOWN_FLUSH_TIMEOUT_SECS: u64 = 3;

async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(err) = tokio::signal::ctrl_c().await {
            tracing::error!(error = %err, "failed to install Ctrl+C signal handler");
        }
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut sig) => {
                sig.recv().await;
            }
            Err(err) => {
                tracing::error!(error = %err, "failed to install SIGTERM signal handler");
                std::future::pending::<()>().await;
            }
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
}

async fn bootstrap_smtp_if_missing(
    repos: &Repositories,
    cipher: Arc<EnvelopeCipher>,
    smtp: &SmtpBootstrapConfig,
    allow_localhost: bool,
    ssrf_allowlist_hosts: &[String],
) -> Result<(), CoreError> {
    if repos
        .settings
        .get_notification_setting(NotificationChannelType::Smtp)
        .await?
        .is_some()
    {
        return Ok(());
    }

    let channel_cfg = smtp.to_channel_config();
    if let Err(err) = SmtpNotificationStrategy::validate_config_with_allowlist(
        &channel_cfg,
        allow_localhost,
        ssrf_allowlist_hosts,
    ) {
        tracing::warn!(error = %err, "skipping invalid SMTP env bootstrap configuration");
        return Ok(());
    }

    let hint = format!(
        "{}:{} -> {}",
        channel_cfg.host,
        channel_cfg.port,
        channel_cfg.to.join(", ")
    );
    let encrypted = tokio::task::spawn_blocking(move || -> Result<String, CoreError> {
        let json = serde_json::to_string(&channel_cfg)
            .map_err(|err| CoreError::Crypto(format!("failed to serialize SMTP config: {err}")))?;
        cipher.encrypt(&json)
    })
    .await
    .map_err(|err| CoreError::Internal(format!("SMTP bootstrap encrypt task failed: {err}")))??;

    repos
        .settings
        .upsert_notification_setting(NotificationChannelType::Smtp, true, &encrypted, &hint, None)
        .await?;
    tracing::info!(hint = %hint, "bootstrapped initial SMTP settings from environment");
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .init();

    let config = Arc::new(ServerConfig::from_env()?);
    config.validate()?;
    let worker_threads = config.tokio_worker_threads.max(1);

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(worker_threads)
        .enable_all()
        .build()?;

    runtime.block_on(async move {
        let cipher = Arc::new(config.build_cipher_or_dev_fallback()?);
        let http = build_http_client_with_proxy(
            Duration::from_secs(DEFAULT_HTTP_TIMEOUT_SECS),
            config.outbound_proxy_url.as_deref(),
        )?;

        let (repos, flush_sink): (Repositories, Option<Arc<dyn BatchFlushSink>>) =
            match config.database_url.as_deref() {
                Some(db_url) => {
                    let pool = connect_pg_pool(db_url, config.pg_max_connections).await?;
                    run_migrations(&pool).await?;
                    let pg_store = PgRepositoryStore::new(pool);
                    let sink: Arc<dyn BatchFlushSink> = Arc::new(pg_store.clone());
                    (pg_store.into_repositories(), Some(sink))
                }
                None => {
                    tracing::warn!("DATABASE_URL not set; running with in-memory repositories");
                    (InMemoryRepositoryStore::new().into_repositories(), None)
                }
            };

        let seed_poll_interval_secs = i32::try_from(config.poll_interval_secs.max(1))
            .unwrap_or(DEFAULT_POLL_INTERVAL_SECS as i32);
        let seed_summary = seed_cstserver_catalog_with_options(
            repos.groups.as_ref(),
            repos.targets.as_ref(),
            seed_poll_interval_secs,
            config.restock_cooldown_secs,
            config.price_cooldown_secs,
        )
        .await?;
        tracing::info!(
            groups = seed_summary.groups_seeded,
            targets = seed_summary.targets_seeded,
            "CSTServer catalog seed verified"
        );

        if let Some(ref smtp) = config.smtp_bootstrap {
            bootstrap_smtp_if_missing(
                &repos,
                Arc::clone(&cipher),
                smtp,
                config.smtp_allow_localhost,
                &config.ssrf_allowlist_hosts,
            )
            .await?;
        }

        let redis_cache: Option<Arc<RedisGroupCache>> = match config.redis_url.as_deref() {
            Some(redis_url) => {
                match RedisGroupCache::connect(redis_url, &config.redis_key_prefix).await {
                    Ok(client) => Some(Arc::new(client)),
                    Err(err) => {
                        tracing::warn!(error = %err, "Redis connection failed; degrading to L1 cache & L1 Write-Behind");
                        None
                    }
                }
            }
            None => None,
        };

        let cache: Arc<dyn GroupCache> = Arc::new(TieredGroupCache::new(
            &config.redis_key_prefix,
            redis_cache.clone(),
        ));
        let raw_write_behind: Arc<dyn WriteBehindStore> = match &redis_cache {
            Some(redis) => Arc::new(RedisWriteBehindStore::from_redis_cache(redis)),
            None => Arc::new(InMemoryWriteBehindStore::new()),
        };
        let server_write_behind = Arc::new(ServerWriteBehindStore::new(raw_write_behind));
        let write_behind: Arc<dyn WriteBehindStore> =
            Arc::clone(&server_write_behind) as Arc<dyn WriteBehindStore>;

        // Cold-start warmup from PG into Redis/L1 hot state if empty
        let seeded_groups = repos.groups.list_groups(None).await?;
        let seeded_targets = repos
            .targets
            .list_targets(&TargetFilterQuery::default())
            .await?;
        let warmed = write_behind
            .warmup_if_empty(&seeded_groups, &seeded_targets)
            .await?;
        tracing::info!(
            warmed = warmed,
            groups = seeded_groups.len(),
            targets = seeded_targets.len(),
            "WriteBehindStore hot-state warmup completed"
        );

        let promo_cache = Arc::new(PromoHotCache::new(redis_cache.clone()));
        promo_cache.refresh(repos.promos.as_ref()).await?;

        let mut registry = VendorRegistry::new();
        registry.register(Arc::new(CstServerAdapter::new(
            http.clone(),
            CstServerConfig {
                base_url: config.cstserver_base_url.clone(),
                public_base_url: Some(config.cstserver_public_base_url.clone()),
                ..CstServerConfig::default()
            },
        )));
        let registry = Arc::new(registry);

        let mut notifiers = NotifierRegistry::new();
        notifiers.register(Arc::new(
            SmtpNotificationStrategy::default()
                .with_allow_localhost(config.smtp_allow_localhost)
                .with_ssrf_allowlist_hosts(config.ssrf_allowlist_hosts.clone()),
        ));
        notifiers.register(Arc::new(TelegramNotifierStub));
        notifiers.register(Arc::new(WebhookNotifierStub));
        let notifiers = Arc::new(notifiers);

        let polling: Arc<dyn vsm_core::traits::PollingStrategy> =
            Arc::new(JitteredPollingStrategy::new(
                Duration::from_secs(config.poll_interval_secs),
                Duration::from_secs(config.poll_jitter_secs),
                config.poll_concurrency,
            ));
        let event_bus = MonitorEventBus::default();

        let pipeline = Arc::new(
            GroupProbePipeline::new(
                Arc::clone(&registry),
                Arc::clone(&cache),
                Arc::clone(&repos.groups),
                Arc::clone(&repos.targets),
                Arc::clone(&repos.price_history),
                Arc::clone(&repos.stock_events),
                Arc::clone(&repos.promos),
                Arc::new(event_bus.clone()),
            )
            .with_write_behind(Arc::clone(&write_behind))
            .with_config(PipelineConfig {
                max_retries: config.pipeline_max_retries,
                circuit_failure_threshold: config.pipeline_circuit_failure_threshold,
                circuit_open_duration: Duration::from_secs(config.pipeline_circuit_open_secs),
                fault_alert_threshold: config.fault_alert_threshold,
                default_restock_cooldown_secs: config.restock_cooldown_secs,
                default_price_cooldown_secs: config.price_cooldown_secs,
                ..PipelineConfig::default()
            }),
        );
        let prober: Arc<dyn GroupProber> = Arc::new(PipelineGroupProber::new(pipeline));

        let flusher = Arc::new(PgWriteBehindFlusher::new(
            Arc::clone(&write_behind),
            flush_sink,
        ));
        let scheduler_ctrl = Arc::new(SchedulerController::new(
            Arc::clone(&config),
            Arc::clone(&repos.groups),
            Arc::clone(&write_behind),
            Arc::clone(&registry),
            prober,
            Arc::clone(&polling),
            event_bus.clone(),
        ));
        let scheduler_trigger: Arc<dyn SchedulerTrigger> = Arc::clone(&scheduler_ctrl) as _;

        let auth = Arc::new(HybridAuthService::new(
            Arc::clone(&config),
            Arc::clone(&repos.users),
            Arc::clone(&write_behind),
            http.clone(),
        ));

        let state = AppState {
            config: Arc::clone(&config),
            repos: repos.clone(),
            cipher: Arc::clone(&cipher),
            cache: Arc::clone(&cache),
            redis_cache,
            write_behind: Arc::clone(&write_behind),
            server_write_behind,
            flusher: Arc::clone(&flusher),
            promo_cache,
            registry,
            notifiers: Arc::clone(&notifiers),
            polling,
            event_bus: event_bus.clone(),
            auth,
            http,
            scheduler: scheduler_trigger,
        };

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let mut bg_handles =
            spawn_scheduler_tasks(scheduler_ctrl, Arc::clone(&flusher), shutdown_rx.clone());

        let alert_observer = Arc::new(
            AlertDispatchObserver::new(
                cache,
                Arc::clone(&repos.targets),
                Arc::clone(&repos.promos),
                Arc::clone(&repos.settings),
                Arc::clone(&repos.audit_logs),
                notifiers,
                cipher,
            )
            .with_write_behind(Arc::clone(&write_behind))
            .with_fault_alert_threshold(config.fault_alert_threshold),
        );
        let audit_observer = Arc::new(
            AuditObserver::new(Arc::clone(&repos.audit_logs)).with_write_behind(write_behind),
        );
        bg_handles.push(tokio::spawn(run_observer_loop(
            alert_observer,
            event_bus.subscribe(),
            shutdown_rx.clone(),
        )));
        bg_handles.push(tokio::spawn(run_observer_loop(
            audit_observer,
            event_bus.subscribe(),
            shutdown_rx,
        )));

        let router = build_router_with_state(state);
        let listener = TcpListener::bind(&config.server_bind_addr).await?;
        tracing::info!(
            bind_addr = %config.server_bind_addr,
            worker_threads = worker_threads,
            pg_max_connections = config.pg_max_connections,
            pg_flush_interval_secs = config.pg_flush_interval_secs,
            "vsm-server listening"
        );

        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(shutdown_signal())
        .await?;

        let _ = shutdown_tx.send(true);
        for handle in bg_handles {
            let _ = handle.await;
        }

        // Best-effort flush on SIGTERM/Ctrl+C with strict 3s upper bound
        match tokio::time::timeout(
            Duration::from_secs(SHUTDOWN_FLUSH_TIMEOUT_SECS),
            flusher.flush_now(),
        )
        .await
        {
            Ok(Ok(summary)) => {
                tracing::info!(
                    status = %summary.last_flush_status,
                    groups = summary.groups_flushed,
                    targets = summary.targets_flushed,
                    "shutdown write-behind flush completed"
                );
            }
            Ok(Err(err)) => {
                tracing::warn!(error = %err, "shutdown write-behind flush failed");
            }
            Err(_) => {
                tracing::warn!("shutdown write-behind flush timed out after 3s");
            }
        }

        Ok::<(), Box<dyn std::error::Error>>(())
    })
}
