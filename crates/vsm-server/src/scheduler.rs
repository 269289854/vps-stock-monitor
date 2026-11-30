//! Staggered concurrency-bounded group polling scheduler, 10-minute Redis Write-Behind
//! PostgreSQL batch flush loop, 6-hour catalog discovery loop, and audit event observer.

use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use futures::stream::{FuturesUnordered, StreamExt};
use tokio::sync::{watch, Notify, Semaphore};
use tokio::task::JoinHandle;
use uuid::Uuid;
use vsm_core::adapter::VendorRegistry;
use vsm_core::constants::DEFAULT_POLL_INTERVAL_SECS;
use vsm_core::domain::{GroupProbeOutcome, MonitorEventKind, MonitorGroup, UpsertGroupCmd};
use vsm_core::error::CoreError;
use vsm_core::events::{MonitorEvent, MonitorEventBus};
use vsm_core::pipeline::GroupProbePipeline;
use vsm_core::traits::{GroupRepository, PollingStrategy};
use vsm_core::WriteBehindStore;

use crate::config::ServerConfig;
use crate::flusher::PgWriteBehindFlusher;
use crate::state::{DiscoveryTriggerSummary, ProbeTriggerSummary, SchedulerTrigger};

const POLLER_GROUP_CACHE_REFRESH_SECS: u64 = 30;

/// Abstraction over `GroupProbePipeline::execute` enabling isolated scheduler tests.
#[async_trait]
pub trait GroupProber: Send + Sync {
    async fn probe_group(
        &self,
        vendor_slug: &str,
        external_gid: &str,
    ) -> Result<GroupProbeOutcome, CoreError>;
}

/// Production [`GroupProber`] delegating directly to `vsm_core::pipeline::GroupProbePipeline`.
pub struct PipelineGroupProber {
    pipeline: Arc<GroupProbePipeline>,
}

impl PipelineGroupProber {
    #[must_use]
    pub fn new(pipeline: Arc<GroupProbePipeline>) -> Self {
        Self { pipeline }
    }
}

#[async_trait]
impl GroupProber for PipelineGroupProber {
    async fn probe_group(
        &self,
        vendor_slug: &str,
        external_gid: &str,
    ) -> Result<GroupProbeOutcome, CoreError> {
        self.pipeline.execute(vendor_slug, external_gid).await
    }
}

type InflightProbeResult = Option<Result<GroupProbeOutcome, CoreError>>;
type InflightProbeMap = StdMutex<HashMap<Uuid, watch::Receiver<InflightProbeResult>>>;

/// Coordinates staggered group probes, manual probe/discovery triggers, and
/// Write-Behind hot-state syncing.
pub struct SchedulerController {
    config: Arc<ServerConfig>,
    groups_repo: Arc<dyn GroupRepository>,
    write_behind: Arc<dyn WriteBehindStore>,
    registry: Arc<VendorRegistry>,
    prober: Arc<dyn GroupProber>,
    polling: Arc<dyn PollingStrategy>,
    event_bus: MonitorEventBus,
    probe_gate: Arc<Semaphore>,
    groups_refresh_notify: Arc<Notify>,
    inflight_single: Arc<InflightProbeMap>,
}

impl SchedulerController {
    /// Constructs a new `SchedulerController`.
    #[must_use]
    pub fn new(
        config: Arc<ServerConfig>,
        groups_repo: Arc<dyn GroupRepository>,
        write_behind: Arc<dyn WriteBehindStore>,
        registry: Arc<VendorRegistry>,
        prober: Arc<dyn GroupProber>,
        polling: Arc<dyn PollingStrategy>,
        event_bus: MonitorEventBus,
    ) -> Self {
        let concurrency = polling.group_concurrency().max(1);
        Self {
            config,
            groups_repo,
            write_behind,
            registry,
            prober,
            polling,
            event_bus,
            probe_gate: Arc::new(Semaphore::new(concurrency)),
            groups_refresh_notify: Arc::new(Notify::new()),
            inflight_single: Arc::new(StdMutex::new(HashMap::new())),
        }
    }

    async fn load_groups_prefer_hot(&self) -> Result<Vec<MonitorGroup>, CoreError> {
        let hot = self.write_behind.list_groups_hot().await?;
        if !hot.is_empty() {
            return Ok(hot);
        }
        self.groups_repo.list_groups(None).await
    }

    /// Probes a single group bounded by the configured `POLL_CONCURRENCY` semaphore,
    /// coalescing concurrent in-process calls for the same group via `watch::channel`
    /// so waiters receive the leader's exact outcome/error without lost wakeups.
    pub async fn probe_single_group(
        &self,
        group: &MonitorGroup,
    ) -> Result<GroupProbeOutcome, CoreError> {
        enum ProbeSlot {
            Wait(watch::Receiver<InflightProbeResult>),
            Lead(watch::Sender<InflightProbeResult>),
        }

        let slot = {
            let mut guard = self
                .inflight_single
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(existing) = guard.get(&group.id) {
                ProbeSlot::Wait(existing.clone())
            } else {
                let (tx, rx) = watch::channel(None);
                guard.insert(group.id, rx);
                ProbeSlot::Lead(tx)
            }
        };

        let leader_tx = match slot {
            ProbeSlot::Wait(mut rx) => loop {
                {
                    let borrowed = rx.borrow_and_update();
                    if let Some(res) = borrowed.as_ref() {
                        return res.clone();
                    }
                }
                if rx.changed().await.is_err() {
                    if let Some(res) = rx.borrow_and_update().as_ref() {
                        return res.clone();
                    }
                    return Err(CoreError::Internal(
                        "inflight group probe ended without result".to_owned(),
                    ));
                }
            },
            ProbeSlot::Lead(tx) => tx,
        };

        struct InflightProbeCleanup<'a> {
            map: &'a InflightProbeMap,
            group_id: Uuid,
            tx: Option<watch::Sender<InflightProbeResult>>,
        }

        impl InflightProbeCleanup<'_> {
            fn complete(
                mut self,
                res: Result<GroupProbeOutcome, CoreError>,
            ) -> Result<GroupProbeOutcome, CoreError> {
                {
                    let mut guard = self
                        .map
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    guard.remove(&self.group_id);
                }
                if let Some(tx) = self.tx.take() {
                    let _ = tx.send(Some(res.clone()));
                }
                res
            }
        }

        impl Drop for InflightProbeCleanup<'_> {
            fn drop(&mut self) {
                if let Some(tx) = self.tx.take() {
                    {
                        let mut guard = self
                            .map
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        guard.remove(&self.group_id);
                    }
                    let _ = tx.send(Some(Err(CoreError::Internal(
                        "inflight group probe cancelled before completion".to_owned(),
                    ))));
                }
            }
        }

        let cleanup = InflightProbeCleanup {
            map: &self.inflight_single,
            group_id: group.id,
            tx: Some(leader_tx),
        };

        let res = match self.probe_gate.acquire().await {
            Ok(_permit) => {
                self.prober
                    .probe_group(&group.vendor_slug, &group.external_gid)
                    .await
            }
            Err(_) => Err(CoreError::Internal("probe semaphore closed".to_owned())),
        };

        cleanup.complete(res)
    }

    /// Probes all enabled groups concurrently, capped at `polling.group_concurrency()`.
    pub async fn probe_all_enabled_staggered(&self) -> Result<ProbeTriggerSummary, CoreError> {
        let groups: Vec<MonitorGroup> = self
            .load_groups_prefer_hot()
            .await?
            .into_iter()
            .filter(|g| g.enabled)
            .collect();

        let mut summary = ProbeTriggerSummary::default();
        let mut tasks = FuturesUnordered::new();

        for group in groups {
            let prober = Arc::clone(&self.prober);
            let gate = Arc::clone(&self.probe_gate);
            tasks.push(async move {
                let permit = gate
                    .acquire_owned()
                    .await
                    .map_err(|_| CoreError::Internal("probe semaphore closed".to_owned()))?;
                let res = prober
                    .probe_group(&group.vendor_slug, &group.external_gid)
                    .await;
                drop(permit);
                res
            });
        }

        while let Some(res) = tasks.next().await {
            summary.probed_groups += 1;
            match res {
                Ok(GroupProbeOutcome::Unchanged) => summary.unchanged_groups += 1,
                Ok(GroupProbeOutcome::Updated { .. }) => summary.updated_groups += 1,
                Ok(GroupProbeOutcome::Failed { .. }) | Err(_) => summary.failed_groups += 1,
            }
        }

        Ok(summary)
    }

    /// Runs `discover_groups()` across all registered vendors, upserting into PG and Redis hot state
    /// while preserving live hot probe & user-configured fields on existing groups.
    pub async fn run_discovery_once(&self) -> Result<DiscoveryTriggerSummary, CoreError> {
        let slugs = self.registry.list_slugs();
        let poll_interval_secs = i32::try_from(self.config.poll_interval_secs)
            .unwrap_or(DEFAULT_POLL_INTERVAL_SECS as i32);
        let mut vendors_scanned = 0usize;
        let mut groups_discovered = 0usize;

        for slug in slugs {
            let Some(adapter) = self.registry.get(&slug) else {
                continue;
            };
            vendors_scanned += 1;
            let discovered = adapter.discover_groups().await?;
            let hot_groups: HashMap<Uuid, MonitorGroup> = self
                .write_behind
                .list_groups_hot()
                .await?
                .into_iter()
                .map(|g| (g.id, g))
                .collect();
            for item in discovered {
                let pg_group = self
                    .groups_repo
                    .upsert_group(UpsertGroupCmd {
                        vendor_slug: slug.clone(),
                        external_gid: item.external_gid,
                        name: item.name,
                        icon_url: item.icon_url,
                        region_code: item.inferred_region,
                        china_optimized: item.inferred_china_optimized,
                        route_types: item.inferred_route_types,
                        poll_interval_secs,
                    })
                    .await?;
                let merged_group = match hot_groups.get(&pg_group.id) {
                    Some(existing_hot) => {
                        let mut merged = existing_hot.clone();
                        merged.name = pg_group.name;
                        merged.icon_url = pg_group.icon_url;
                        merged.updated_at = pg_group.updated_at;
                        merged
                    }
                    None => pg_group,
                };
                if let Err(err) = self.write_behind.upsert_group_hot(&merged_group).await {
                    tracing::warn!(
                        group_id = %merged_group.id,
                        error = %err,
                        "failed to sync discovered group into WriteBehindStore"
                    );
                }
                groups_discovered += 1;
            }

            let _ = self.event_bus.publish(MonitorEvent {
                kind: MonitorEventKind::GroupSynced,
                vendor_slug: slug,
                group_id: None,
                target_id: None,
                payload: serde_json::json!({
                    "groupsDiscovered": groups_discovered,
                }),
                occurred_at: Utc::now(),
            });
        }

        self.groups_refresh_notify.notify_one();

        Ok(DiscoveryTriggerSummary {
            vendors_scanned,
            groups_discovered,
        })
    }
}

#[async_trait]
impl SchedulerTrigger for SchedulerController {
    async fn trigger_probe(
        &self,
        group_id: Option<Uuid>,
    ) -> Result<ProbeTriggerSummary, CoreError> {
        if let Some(id) = group_id {
            let group =
                match self
                    .write_behind
                    .list_groups_hot()
                    .await?
                    .into_iter()
                    .find(|g| g.id == id)
                {
                    Some(g) => g,
                    None => self.groups_repo.get_group_by_id(id).await?.ok_or_else(|| {
                        CoreError::NotFound(format!("monitor group {id} not found"))
                    })?,
                };
            let outcome = self.probe_single_group(&group).await;
            self.groups_refresh_notify.notify_one();
            let mut summary = ProbeTriggerSummary {
                probed_groups: 1,
                ..ProbeTriggerSummary::default()
            };
            match outcome {
                Ok(GroupProbeOutcome::Unchanged) => summary.unchanged_groups = 1,
                Ok(GroupProbeOutcome::Updated { .. }) => summary.updated_groups = 1,
                Ok(GroupProbeOutcome::Failed { .. }) | Err(_) => summary.failed_groups = 1,
            }
            return Ok(summary);
        }

        let summary = self.probe_all_enabled_staggered().await?;
        self.groups_refresh_notify.notify_one();
        Ok(summary)
    }

    async fn trigger_discovery(&self) -> Result<DiscoveryTriggerSummary, CoreError> {
        self.run_discovery_once().await
    }
}

/// Spawns the 3 cooperative scheduler background tasks:
/// 1. Staggered jittered group poller (`concurrency = POLL_CONCURRENCY = 2`)
/// 2. Periodic 10-minute Redis Write-Behind -> PG batch flusher (`PG_FLUSH_INTERVAL_SECS = 600`)
/// 3. Periodic 6-hour catalog discovery sync (`DISCOVERY_INTERVAL_SECS = 21600`)
#[must_use]
pub fn spawn_scheduler_tasks(
    controller: Arc<SchedulerController>,
    flusher: Arc<PgWriteBehindFlusher>,
    shutdown_rx: watch::Receiver<bool>,
) -> Vec<JoinHandle<()>> {
    vec![
        spawn_poller_loop(Arc::clone(&controller), shutdown_rx.clone()),
        spawn_pg_flush_loop(
            flusher,
            controller.config.pg_flush_interval_secs,
            shutdown_rx.clone(),
        ),
        spawn_discovery_loop(controller, shutdown_rx),
    ]
}

fn spawn_poller_loop(
    controller: Arc<SchedulerController>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut next_due: HashMap<Uuid, tokio::time::Instant> = HashMap::new();
        let mut cached_groups: Vec<MonitorGroup> = Vec::new();
        let mut last_groups_refresh: Option<tokio::time::Instant> = None;
        let refresh_interval = Duration::from_secs(POLLER_GROUP_CACHE_REFRESH_SECS);
        type InflightProbeFuture = futures::future::BoxFuture<
            'static,
            (Uuid, i32, i32, Result<GroupProbeOutcome, CoreError>),
        >;
        let mut inflight: FuturesUnordered<InflightProbeFuture> = FuturesUnordered::new();
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
                _ = controller.groups_refresh_notify.notified() => {
                    last_groups_refresh = None;
                }
                Some((group_id, group_interval_secs, failures, result)) = inflight.next(), if !inflight.is_empty() => {
                    if let Err(err) = result {
                        tracing::warn!(group_id = %group_id, error = %err, "scheduled group probe failed");
                    }
                    let interval_i32: i32 = group_interval_secs;
                    let base = Duration::from_secs(
                        u64::try_from(interval_i32.max(1)).unwrap_or(DEFAULT_POLL_INTERVAL_SECS),
                    );
                    let delay = controller.polling.next_delay(base, failures);
                    next_due.insert(group_id, tokio::time::Instant::now() + delay);
                }
                _ = tick.tick() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                    let now = tokio::time::Instant::now();
                    let should_refresh = last_groups_refresh
                        .is_none_or(|t| now.saturating_duration_since(t) >= refresh_interval);
                    if should_refresh {
                        match controller.load_groups_prefer_hot().await {
                            Ok(list) => {
                                cached_groups = list;
                                last_groups_refresh = Some(now);
                            }
                            Err(err) => {
                                tracing::warn!(error = %err, "failed to load groups in poller loop");
                                if cached_groups.is_empty() {
                                    continue;
                                }
                            }
                        }
                    }
                    for (idx, group) in cached_groups.iter().filter(|g| g.enabled).enumerate() {
                        let due = *next_due.entry(group.id).or_insert_with(|| {
                            now + Duration::from_millis((idx as u64).saturating_mul(750))
                        });
                        if due > now {
                            continue;
                        }
                        if controller.probe_gate.available_permits() == 0 {
                            continue;
                        }
                        // Mark far future while in-flight so it is not double-scheduled
                        next_due.insert(group.id, now + Duration::from_secs(3600));
                        let ctrl = Arc::clone(&controller);
                        let group_owned = group.clone();
                        let gid = group_owned.id;
                        let interval_secs = group_owned.poll_interval_secs;
                        let failures = group_owned.consecutive_failures;
                        inflight.push(Box::pin(async move {
                            let res = ctrl.probe_single_group(&group_owned).await;
                            (gid, interval_secs, failures, res)
                        }));
                    }
                }
            }
        }
    })
}

fn spawn_pg_flush_loop(
    flusher: Arc<PgWriteBehindFlusher>,
    interval_secs: u64,
    mut shutdown_rx: watch::Receiver<bool>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let interval = Duration::from_secs(interval_secs.max(1));
        let start = tokio::time::Instant::now() + interval;
        let mut ticker = tokio::time::interval_at(start, interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
                _ = ticker.tick() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                    match flusher.flush_now().await {
                        Ok(status) => {
                            if status.last_flush_status != "empty" {
                                tracing::info!(
                                    status = %status.last_flush_status,
                                    groups = status.groups_flushed,
                                    targets = status.targets_flushed,
                                    events = status.events_flushed,
                                    price_history = status.price_history_flushed,
                                    audit_logs = status.audit_logs_flushed,
                                    "periodic write-behind PG flush finished"
                                );
                            }
                        }
                        Err(err) => {
                            tracing::warn!(error = %err, "periodic write-behind flush encountered Redis pop error");
                        }
                    }
                }
            }
        }
    })
}

fn spawn_discovery_loop(
    controller: Arc<SchedulerController>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let interval = Duration::from_secs(controller.config.discovery_interval_secs.max(1));
        let start = tokio::time::Instant::now() + interval;
        let mut ticker = tokio::time::interval_at(start, interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
                _ = ticker.tick() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                    if let Err(err) = controller.run_discovery_once().await {
                        tracing::warn!(error = %err, "scheduled catalog discovery failed");
                    }
                }
            }
        }
    })
}
