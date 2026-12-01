//! Redis DB 5 Write-Behind buffer and in-memory L1 fallback store (`vsm:v1:wb:*`).

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use redis::aio::ConnectionManager;
use redis::{AsyncCommands, SetExpiry, SetOptions};
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::domain::{
    FlushStatusRecord, MonitorGroup, MonitorTarget, NewAuditLogEntry, NewPriceHistoryEntry,
    NewStockEvent, TargetFilterQuery, UserRecord, WriteBehindBatch,
};
use crate::error::CoreError;
use crate::traits::WriteBehindStore;

use super::redis::{normalize_key_prefix, RedisGroupCache};

pub const WB_HOT_TTL_SECS: i64 = 86_400;
pub const WB_DIRTY_QUEUE_TTL_SECS: i64 = 7_200;
pub const WB_USER_DEFAULT_TTL_SECS: u64 = 600;
pub const WB_QUEUE_MAX_LEN: usize = 2_000;
const WB_QUEUE_LTRIM_START: isize = -2_000;

/// Canonical `vsm:v1:wb:*` Redis key names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteBehindKeys {
    pub prefix: String,
    pub groups: String,
    pub targets: String,
    pub dirty_groups: String,
    pub dirty_targets: String,
    pub stock_events: String,
    pub price_history: String,
    pub audit_logs: String,
    pub flush_last: String,
}

impl WriteBehindKeys {
    #[must_use]
    pub fn new(key_prefix: &str) -> Self {
        let prefix = normalize_key_prefix(key_prefix);
        Self {
            groups: format!("{prefix}wb:groups"),
            targets: format!("{prefix}wb:targets"),
            dirty_groups: format!("{prefix}wb:dirty_groups"),
            dirty_targets: format!("{prefix}wb:dirty_targets"),
            stock_events: format!("{prefix}wb:q:stock_events"),
            price_history: format!("{prefix}wb:q:price_history"),
            audit_logs: format!("{prefix}wb:q:audit_logs"),
            flush_last: format!("{prefix}wb:flush:last"),
            prefix,
        }
    }

    #[must_use]
    pub fn user_key(&self, oidc_sub: &str) -> String {
        format!("{}wb:user:{oidc_sub}", self.prefix)
    }
}

#[derive(Default)]
struct InMemoryWbState {
    groups: HashMap<Uuid, MonitorGroup>,
    targets: HashMap<Uuid, MonitorTarget>,
    dirty_groups: HashSet<Uuid>,
    dirty_targets: HashSet<Uuid>,
    stock_events: VecDeque<NewStockEvent>,
    price_history: VecDeque<NewPriceHistoryEntry>,
    audit_logs: VecDeque<NewAuditLogEntry>,
    users: HashMap<String, (UserRecord, Instant)>,
    flush_status: Option<FlushStatusRecord>,
}

/// In-process Write-Behind buffer used in tests and as transparent Redis outage fallback.
#[derive(Default)]
pub struct InMemoryWriteBehindStore {
    state: Mutex<InMemoryWbState>,
}

impl InMemoryWriteBehindStore {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn clear_pending_after_redis_pop(&self) {
        let mut guard = self.state.lock().await;
        guard.dirty_groups.clear();
        guard.dirty_targets.clear();
        guard.stock_events.clear();
        guard.price_history.clear();
        guard.audit_logs.clear();
    }

    pub(crate) async fn get_target_snapshot(&self, target_id: Uuid) -> Option<MonitorTarget> {
        let guard = self.state.lock().await;
        guard.targets.get(&target_id).cloned()
    }

    pub(crate) async fn seed_l1_groups_if_missing(&self, groups: &[MonitorGroup]) {
        if groups.is_empty() {
            return;
        }
        let mut guard = self.state.lock().await;
        for group in groups {
            guard
                .groups
                .entry(group.id)
                .or_insert_with(|| group.clone());
        }
    }

    pub(crate) async fn seed_l1_targets_if_missing(&self, targets: &[MonitorTarget]) {
        if targets.is_empty() {
            return;
        }
        let mut guard = self.state.lock().await;
        for target in targets {
            guard
                .targets
                .entry(target.id)
                .or_insert_with(|| target.clone());
        }
    }
}

fn push_bounded<T>(queue: &mut VecDeque<T>, items: &[T])
where
    T: Clone,
{
    for item in items {
        queue.push_back(item.clone());
    }
    while queue.len() > WB_QUEUE_MAX_LEN {
        let _ = queue.pop_front();
    }
}

/// Maps normalized datacenter/country codes into Chinese search keywords so API `?q=`
/// matches user queries such as `"香港"`, `"洛杉矶"`, `"日本"`, `"德国"`.
#[must_use]
pub fn region_zh_keywords(region_code: &str) -> &'static str {
    let normalized = region_code.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "us-lax" => "美国 洛杉矶",
        "us-sjc" => "美国 圣何塞",
        "us-sea" => "美国 西雅图",
        "us-nyc" | "us-ewr" => "美国 纽约",
        "us-dal" | "us-dfw" => "美国 达拉斯",
        "us-chi" | "us-ord" => "美国 芝加哥",
        "us-mia" => "美国 迈阿密",
        "us-fmt" => "美国 弗里蒙特",
        "us-ash" | "us-iad" => "美国 阿什本",
        "us-atl" => "美国 亚特兰大",
        "hk-hkg" | "hk" => "中国香港 香港",
        "jp-tyo" | "jp-nrt" => "日本 东京",
        "jp-osa" | "jp-kix" => "日本 大阪",
        "de-fra" => "德国 法兰克福",
        "sg-sin" | "sg" => "新加坡",
        "tw-tpe" | "tw" => "中国台湾 台北",
        "kr-sel" | "kr-icn" => "韩国 首尔",
        "gb-lon" | "uk-lon" => "英国 伦敦",
        "nl-ams" => "荷兰 阿姆斯特丹",
        "fr-par" => "法国 巴黎",
        "ca-yyz" => "加拿大 多伦多",
        "ca-yvr" => "加拿大 温哥华",
        "au-syd" => "澳大利亚 悉尼",
        _ => match normalized.split('-').next().unwrap_or("") {
            "us" => "美国",
            "hk" => "中国香港 香港",
            "jp" => "日本",
            "de" => "德国",
            "sg" => "新加坡",
            "tw" => "中国台湾",
            "kr" => "韩国",
            "gb" | "uk" => "英国",
            "nl" => "荷兰",
            "fr" => "法国",
            "ca" => "加拿大",
            "au" => "澳大利亚",
            _ => "",
        },
    }
}

/// Evaluates whether `group` matches an optional `?q=` search keyword.
#[must_use]
pub fn group_matches_q(group: &MonitorGroup, q: &str) -> bool {
    let needle = q.trim().to_lowercase();
    if needle.is_empty() {
        return true;
    }
    group.name.to_lowercase().contains(&needle)
        || group.vendor_slug.to_lowercase().contains(&needle)
        || group.external_gid.to_lowercase().contains(&needle)
        || group.region_code.to_lowercase().contains(&needle)
        || region_zh_keywords(&group.region_code).contains(&needle)
}

pub(crate) fn target_matches_filter(target: &MonitorTarget, filter: &TargetFilterQuery) -> bool {
    let vendor_slug = filter
        .vendor_slug
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let region_code = filter
        .region_code
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let tag = filter
        .tag
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    vendor_slug.is_none_or(|v| target.vendor_slug == v)
        && filter.group_id.is_none_or(|g| target.group_id == g)
        && region_code.is_none_or(|r| target.region_code.eq_ignore_ascii_case(r))
        && filter
            .route_type
            .is_none_or(|rt| target.route_types.contains(&rt))
        && filter
            .china_optimized
            .is_none_or(|co| target.china_optimized == co)
        && filter
            .stock_status
            .is_none_or(|ss| target.stock_status == ss)
        && tag.is_none_or(|t| target.custom_tags.iter().any(|c| c == t))
        && filter.q.as_ref().is_none_or(|q| {
            let needle = q.trim().to_lowercase();
            needle.is_empty()
                || target.name.to_lowercase().contains(&needle)
                || target.vendor_slug.to_lowercase().contains(&needle)
                || target.region_code.to_lowercase().contains(&needle)
                || region_zh_keywords(&target.region_code).contains(&needle)
                || target.external_gid.to_lowercase().contains(&needle)
                || target.external_pid.to_lowercase().contains(&needle)
                || target
                    .specs
                    .iter()
                    .any(|spec| spec.to_lowercase().contains(&needle))
                || target
                    .custom_tags
                    .iter()
                    .any(|t| t.to_lowercase().contains(&needle))
        })
}

#[async_trait]
impl WriteBehindStore for InMemoryWriteBehindStore {
    async fn record_probe_write_behind(
        &self,
        group: &MonitorGroup,
        targets: &[MonitorTarget],
        stock_events: &[NewStockEvent],
        price_history: &[NewPriceHistoryEntry],
        audit_logs: &[NewAuditLogEntry],
    ) -> Result<(), CoreError> {
        let mut guard = self.state.lock().await;
        guard.groups.insert(group.id, group.clone());
        guard.dirty_groups.insert(group.id);
        for target in targets {
            let mut merged = target.clone();
            if let Some(existing) = guard.targets.get(&target.id) {
                merged
                    .apply_user_editable_fields(existing, existing.updated_at >= target.updated_at);
            }
            guard.targets.insert(merged.id, merged);
            guard.dirty_targets.insert(target.id);
        }
        push_bounded(&mut guard.stock_events, stock_events);
        push_bounded(&mut guard.price_history, price_history);
        push_bounded(&mut guard.audit_logs, audit_logs);
        Ok(())
    }

    async fn upsert_group_hot(&self, group: &MonitorGroup) -> Result<(), CoreError> {
        let mut guard = self.state.lock().await;
        guard.groups.insert(group.id, group.clone());
        guard.dirty_groups.insert(group.id);
        Ok(())
    }

    async fn upsert_target_hot(&self, target: &MonitorTarget) -> Result<(), CoreError> {
        let mut guard = self.state.lock().await;
        guard.targets.insert(target.id, target.clone());
        guard.dirty_targets.insert(target.id);
        Ok(())
    }

    async fn patch_target_user_fields_hot(
        &self,
        updated_from_pg: &MonitorTarget,
    ) -> Result<MonitorTarget, CoreError> {
        let mut guard = self.state.lock().await;
        let merged = match guard.targets.get(&updated_from_pg.id) {
            Some(existing) => {
                let mut hot = existing.clone();
                hot.apply_user_editable_fields(updated_from_pg, true);
                hot.updated_at = updated_from_pg.updated_at;
                hot
            }
            None => updated_from_pg.clone(),
        };
        guard.targets.insert(merged.id, merged.clone());
        guard.dirty_targets.insert(merged.id);
        Ok(merged)
    }

    async fn push_stock_events(&self, events: &[NewStockEvent]) -> Result<(), CoreError> {
        if events.is_empty() {
            return Ok(());
        }
        let mut guard = self.state.lock().await;
        push_bounded(&mut guard.stock_events, events);
        Ok(())
    }

    async fn push_price_history(&self, entries: &[NewPriceHistoryEntry]) -> Result<(), CoreError> {
        if entries.is_empty() {
            return Ok(());
        }
        let mut guard = self.state.lock().await;
        push_bounded(&mut guard.price_history, entries);
        Ok(())
    }

    async fn push_audit_logs(&self, logs: &[NewAuditLogEntry]) -> Result<(), CoreError> {
        if logs.is_empty() {
            return Ok(());
        }
        let mut guard = self.state.lock().await;
        push_bounded(&mut guard.audit_logs, logs);
        Ok(())
    }

    async fn list_groups_hot(&self) -> Result<Vec<MonitorGroup>, CoreError> {
        let guard = self.state.lock().await;
        let mut groups: Vec<MonitorGroup> = guard.groups.values().cloned().collect();
        groups.sort_by(|a, b| a.external_gid.cmp(&b.external_gid));
        Ok(groups)
    }

    async fn list_targets_hot(
        &self,
        filter: &TargetFilterQuery,
    ) -> Result<Vec<MonitorTarget>, CoreError> {
        let guard = self.state.lock().await;
        let mut targets: Vec<MonitorTarget> = guard
            .targets
            .values()
            .filter(|t| target_matches_filter(t, filter))
            .cloned()
            .collect();
        targets.sort_by(|a, b| a.external_pid.cmp(&b.external_pid));
        Ok(targets)
    }

    async fn get_pending_stock_events(
        &self,
        target_id: Uuid,
    ) -> Result<Vec<NewStockEvent>, CoreError> {
        let guard = self.state.lock().await;
        Ok(guard
            .stock_events
            .iter()
            .filter(|e| e.target_id == target_id)
            .cloned()
            .collect())
    }

    async fn get_pending_price_history(
        &self,
        target_id: Uuid,
    ) -> Result<Vec<NewPriceHistoryEntry>, CoreError> {
        let guard = self.state.lock().await;
        Ok(guard
            .price_history
            .iter()
            .filter(|e| e.target_id == target_id)
            .cloned()
            .collect())
    }

    async fn get_cached_user(&self, oidc_sub: &str) -> Result<Option<UserRecord>, CoreError> {
        let mut guard = self.state.lock().await;
        let now = Instant::now();
        if let Some((user, expires_at)) = guard.users.get(oidc_sub) {
            if *expires_at > now {
                return Ok(Some(user.clone()));
            }
            guard.users.remove(oidc_sub);
        }
        Ok(None)
    }

    async fn set_cached_user(&self, user: &UserRecord, ttl: Duration) -> Result<(), CoreError> {
        let ttl_secs = if ttl.is_zero() {
            WB_USER_DEFAULT_TTL_SECS
        } else {
            ttl.as_secs().max(1)
        };
        let mut guard = self.state.lock().await;
        guard.users.insert(
            user.oidc_sub.clone(),
            (user.clone(), Instant::now() + Duration::from_secs(ttl_secs)),
        );
        Ok(())
    }

    async fn pop_flush_batch(&self) -> Result<WriteBehindBatch, CoreError> {
        let mut guard = self.state.lock().await;
        let dirty_group_ids: Vec<Uuid> = guard.dirty_groups.drain().collect();
        let groups: Vec<MonitorGroup> = dirty_group_ids
            .into_iter()
            .filter_map(|id| guard.groups.get(&id).cloned())
            .collect();

        let dirty_target_ids: Vec<Uuid> = guard.dirty_targets.drain().collect();
        let targets: Vec<MonitorTarget> = dirty_target_ids
            .into_iter()
            .filter_map(|id| guard.targets.get(&id).cloned())
            .collect();

        let stock_events: Vec<NewStockEvent> = guard.stock_events.drain(..).collect();
        let price_history: Vec<NewPriceHistoryEntry> = guard.price_history.drain(..).collect();
        let audit_logs: Vec<NewAuditLogEntry> = guard.audit_logs.drain(..).collect();

        Ok(WriteBehindBatch {
            groups,
            targets,
            stock_events,
            price_history,
            audit_logs,
        })
    }

    async fn get_flush_status(&self) -> Result<Option<FlushStatusRecord>, CoreError> {
        let guard = self.state.lock().await;
        Ok(guard.flush_status.clone())
    }

    async fn set_flush_status(&self, status: &FlushStatusRecord) -> Result<(), CoreError> {
        let mut guard = self.state.lock().await;
        guard.flush_status = Some(status.clone());
        Ok(())
    }

    async fn warmup_if_empty(
        &self,
        groups: &[MonitorGroup],
        targets: &[MonitorTarget],
    ) -> Result<bool, CoreError> {
        let mut guard = self.state.lock().await;
        let mut warmed = false;
        if guard.groups.is_empty() {
            for group in groups {
                guard.groups.insert(group.id, group.clone());
            }
            warmed = true;
        }
        if guard.targets.is_empty() {
            for target in targets {
                guard.targets.insert(target.id, target.clone());
            }
            warmed = true;
        }
        Ok(warmed)
    }
}

const POP_FLUSH_LUA: &str = r#"
local g_ids = redis.call('SMEMBERS', KEYS[3])
redis.call('DEL', KEYS[3])
local groups = {}
for _, id in ipairs(g_ids) do
    local raw = redis.call('HGET', KEYS[1], id)
    if raw then
        table.insert(groups, raw)
    end
end

local t_ids = redis.call('SMEMBERS', KEYS[4])
redis.call('DEL', KEYS[4])
local targets = {}
for _, id in ipairs(t_ids) do
    local raw = redis.call('HGET', KEYS[2], id)
    if raw then
        table.insert(targets, raw)
    end
end

local stock_events = redis.call('LRANGE', KEYS[5], 0, -1)
redis.call('DEL', KEYS[5])
local price_history = redis.call('LRANGE', KEYS[6], 0, -1)
redis.call('DEL', KEYS[6])
local audit_logs = redis.call('LRANGE', KEYS[7], 0, -1)
redis.call('DEL', KEYS[7])

return {groups, targets, stock_events, price_history, audit_logs}
"#;

/// Redis DB 5 Write-Behind buffer with automatic transparent L1 fallback on Redis outage.
pub struct RedisWriteBehindStore {
    manager: ConnectionManager,
    keys: WriteBehindKeys,
    l1: InMemoryWriteBehindStore,
    target_write_lock: Mutex<()>,
}

impl RedisWriteBehindStore {
    /// Constructs a `RedisWriteBehindStore` from an existing `ConnectionManager` and key prefix.
    #[must_use]
    pub fn new(manager: ConnectionManager, key_prefix: impl Into<String>) -> Self {
        let prefix = key_prefix.into();
        Self {
            manager,
            keys: WriteBehindKeys::new(&prefix),
            l1: InMemoryWriteBehindStore::new(),
            target_write_lock: Mutex::new(()),
        }
    }

    /// Constructs a `RedisWriteBehindStore` sharing an existing `RedisGroupCache` connection.
    #[must_use]
    pub fn from_redis_cache(cache: &RedisGroupCache) -> Self {
        Self::new(cache.connection_manager(), cache.key_prefix())
    }

    /// Connects directly to Redis DB 5 for Write-Behind operations.
    pub async fn connect(redis_url: &str, key_prefix: &str) -> Result<Self, CoreError> {
        let cache = RedisGroupCache::connect(redis_url, key_prefix).await?;
        Ok(Self::from_redis_cache(&cache))
    }

    /// Returns the resolved `vsm:v1:wb:*` key names.
    #[must_use]
    pub fn keys(&self) -> &WriteBehindKeys {
        &self.keys
    }

    async fn try_redis_record_probe(
        &self,
        group: &MonitorGroup,
        targets: &[MonitorTarget],
        stock_events: &[NewStockEvent],
        price_history: &[NewPriceHistoryEntry],
        audit_logs: &[NewAuditLogEntry],
    ) -> Result<(), CoreError> {
        let mut pipe = redis::pipe();
        let group_json = serde_json::to_string(group)
            .map_err(|err| CoreError::Internal(format!("serialize group failed: {err}")))?;
        let gid = group.id.to_string();
        pipe.hset(&self.keys.groups, &gid, group_json)
            .expire(&self.keys.groups, WB_HOT_TTL_SECS)
            .sadd(&self.keys.dirty_groups, &gid)
            .expire(&self.keys.dirty_groups, WB_DIRTY_QUEUE_TTL_SECS);

        if !targets.is_empty() {
            let mut target_pairs = Vec::with_capacity(targets.len());
            let mut target_ids = Vec::with_capacity(targets.len());
            for target in targets {
                let json = serde_json::to_string(target).map_err(|err| {
                    CoreError::Internal(format!("serialize target failed: {err}"))
                })?;
                let tid = target.id.to_string();
                target_pairs.push((tid.clone(), json));
                target_ids.push(tid);
            }
            pipe.hset_multiple(&self.keys.targets, &target_pairs)
                .expire(&self.keys.targets, WB_HOT_TTL_SECS)
                .sadd(&self.keys.dirty_targets, target_ids)
                .expire(&self.keys.dirty_targets, WB_DIRTY_QUEUE_TTL_SECS);
        }

        append_list_to_pipe(&mut pipe, &self.keys.stock_events, stock_events)?;
        append_list_to_pipe(&mut pipe, &self.keys.price_history, price_history)?;
        append_list_to_pipe(&mut pipe, &self.keys.audit_logs, audit_logs)?;

        let mut conn = self.manager.clone();
        pipe.query_async::<()>(&mut conn)
            .await
            .map_err(|err| CoreError::Upstream(format!("Redis WriteBehind record failed: {err}")))
    }

    async fn try_redis_push_list<T: serde::Serialize>(
        &self,
        key: &str,
        items: &[T],
    ) -> Result<(), CoreError> {
        if items.is_empty() {
            return Ok(());
        }
        let mut pipe = redis::pipe();
        append_list_to_pipe(&mut pipe, key, items)?;
        let mut conn = self.manager.clone();
        pipe.query_async::<()>(&mut conn).await.map_err(|err| {
            CoreError::Upstream(format!("Redis WriteBehind RPUSH '{key}' failed: {err}"))
        })
    }

    async fn try_redis_list_queue<T: serde::de::DeserializeOwned>(
        &self,
        key: &str,
    ) -> Result<Vec<T>, CoreError> {
        let mut conn = self.manager.clone();
        let raw_items: Vec<String> = conn
            .lrange(key, 0, -1)
            .await
            .map_err(|err| CoreError::Upstream(format!("Redis LRANGE '{key}' failed: {err}")))?;
        let mut out = Vec::with_capacity(raw_items.len());
        for raw in raw_items {
            if let Ok(parsed) = serde_json::from_str::<T>(&raw) {
                out.push(parsed);
            }
        }
        Ok(out)
    }

    async fn try_redis_pop_batch(&self) -> Result<WriteBehindBatch, CoreError> {
        type LuaPopTuple = (
            Vec<String>,
            Vec<String>,
            Vec<String>,
            Vec<String>,
            Vec<String>,
        );
        let mut conn = self.manager.clone();
        let (raw_groups, raw_targets, raw_stock, raw_price, raw_audit): LuaPopTuple =
            redis::cmd("EVAL")
                .arg(POP_FLUSH_LUA)
                .arg(7)
                .arg(&self.keys.groups)
                .arg(&self.keys.targets)
                .arg(&self.keys.dirty_groups)
                .arg(&self.keys.dirty_targets)
                .arg(&self.keys.stock_events)
                .arg(&self.keys.price_history)
                .arg(&self.keys.audit_logs)
                .query_async(&mut conn)
                .await
                .map_err(|err| {
                    CoreError::Upstream(format!(
                        "Redis WriteBehind EVAL pop_flush_batch failed: {err}"
                    ))
                })?;

        Ok(WriteBehindBatch {
            groups: decode_json_vec(&raw_groups),
            targets: decode_json_vec(&raw_targets),
            stock_events: decode_json_vec(&raw_stock),
            price_history: decode_json_vec(&raw_price),
            audit_logs: decode_json_vec(&raw_audit),
        })
    }

    async fn load_hot_targets_by_ids(&self, ids: &[Uuid]) -> HashMap<Uuid, MonitorTarget> {
        let mut found = HashMap::new();
        if ids.is_empty() {
            return found;
        }
        let fields: Vec<String> = ids.iter().map(ToString::to_string).collect();
        let mut conn = self.manager.clone();
        if let Ok(raws) = redis::cmd("HMGET")
            .arg(&self.keys.targets)
            .arg(&fields)
            .query_async::<Vec<Option<String>>>(&mut conn)
            .await
        {
            for raw in raws.into_iter().flatten() {
                if let Ok(target) = serde_json::from_str::<MonitorTarget>(&raw) {
                    found.insert(target.id, target);
                }
            }
        }
        for id in ids {
            if !found.contains_key(id) {
                if let Some(l1_target) = self.l1.get_target_snapshot(*id).await {
                    found.insert(*id, l1_target);
                }
            }
        }
        found
    }

    async fn write_target_hot_unlocked(&self, target: &MonitorTarget) -> Result<(), CoreError> {
        self.l1.upsert_target_hot(target).await?;
        let json = serde_json::to_string(target)
            .map_err(|err| CoreError::Internal(format!("serialize target failed: {err}")))?;
        let tid = target.id.to_string();
        let mut pipe = redis::pipe();
        pipe.hset(&self.keys.targets, &tid, json)
            .expire(&self.keys.targets, WB_HOT_TTL_SECS)
            .sadd(&self.keys.dirty_targets, &tid)
            .expire(&self.keys.dirty_targets, WB_DIRTY_QUEUE_TTL_SECS);
        let mut conn = self.manager.clone();
        if let Err(err) = pipe.query_async::<()>(&mut conn).await {
            tracing::warn!(error = %err, "Redis upsert_target_hot failed; degraded to L1");
        }
        Ok(())
    }
}

fn append_list_to_pipe<T: serde::Serialize>(
    pipe: &mut redis::Pipeline,
    key: &str,
    items: &[T],
) -> Result<(), CoreError> {
    if items.is_empty() {
        return Ok(());
    }
    let mut encoded = Vec::with_capacity(items.len());
    for item in items {
        encoded.push(
            serde_json::to_string(item).map_err(|err| {
                CoreError::Internal(format!("serialize queue item failed: {err}"))
            })?,
        );
    }
    pipe.rpush(key, encoded)
        .ltrim(key, WB_QUEUE_LTRIM_START, -1)
        .expire(key, WB_DIRTY_QUEUE_TTL_SECS);
    Ok(())
}

fn decode_json_vec<T: serde::de::DeserializeOwned>(raws: &[String]) -> Vec<T> {
    let mut out = Vec::with_capacity(raws.len());
    for raw in raws {
        match serde_json::from_str::<T>(raw) {
            Ok(val) => out.push(val),
            Err(err) => {
                tracing::warn!(error = %err, "skipping malformed JSON entry in Redis WriteBehind");
            }
        }
    }
    out
}

#[async_trait]
impl WriteBehindStore for RedisWriteBehindStore {
    async fn record_probe_write_behind(
        &self,
        group: &MonitorGroup,
        targets: &[MonitorTarget],
        stock_events: &[NewStockEvent],
        price_history: &[NewPriceHistoryEntry],
        audit_logs: &[NewAuditLogEntry],
    ) -> Result<(), CoreError> {
        let _target_guard = self.target_write_lock.lock().await;
        let ids: Vec<Uuid> = targets.iter().map(|t| t.id).collect();
        let existing_map = self.load_hot_targets_by_ids(&ids).await;
        let merged_targets: Vec<MonitorTarget> = targets
            .iter()
            .map(|target| {
                let mut merged = target.clone();
                if let Some(existing) = existing_map.get(&target.id) {
                    merged.apply_user_editable_fields(
                        existing,
                        existing.updated_at >= target.updated_at,
                    );
                }
                merged
            })
            .collect();

        self.l1
            .record_probe_write_behind(
                group,
                &merged_targets,
                stock_events,
                price_history,
                audit_logs,
            )
            .await?;

        if let Err(err) = self
            .try_redis_record_probe(
                group,
                &merged_targets,
                stock_events,
                price_history,
                audit_logs,
            )
            .await
        {
            tracing::warn!(error = %err, "Redis WriteBehind record failed; degraded to L1");
        }
        Ok(())
    }

    async fn upsert_group_hot(&self, group: &MonitorGroup) -> Result<(), CoreError> {
        self.l1.upsert_group_hot(group).await?;
        let json = serde_json::to_string(group)
            .map_err(|err| CoreError::Internal(format!("serialize group failed: {err}")))?;
        let gid = group.id.to_string();
        let mut pipe = redis::pipe();
        pipe.hset(&self.keys.groups, &gid, json)
            .expire(&self.keys.groups, WB_HOT_TTL_SECS)
            .sadd(&self.keys.dirty_groups, &gid)
            .expire(&self.keys.dirty_groups, WB_DIRTY_QUEUE_TTL_SECS);
        let mut conn = self.manager.clone();
        if let Err(err) = pipe.query_async::<()>(&mut conn).await {
            tracing::warn!(error = %err, "Redis upsert_group_hot failed; degraded to L1");
        }
        Ok(())
    }

    async fn upsert_target_hot(&self, target: &MonitorTarget) -> Result<(), CoreError> {
        let _target_guard = self.target_write_lock.lock().await;
        self.write_target_hot_unlocked(target).await
    }

    async fn patch_target_user_fields_hot(
        &self,
        updated_from_pg: &MonitorTarget,
    ) -> Result<MonitorTarget, CoreError> {
        let _target_guard = self.target_write_lock.lock().await;
        let existing_map = self.load_hot_targets_by_ids(&[updated_from_pg.id]).await;
        let merged = match existing_map.get(&updated_from_pg.id) {
            Some(existing) => {
                let mut hot = existing.clone();
                hot.apply_user_editable_fields(updated_from_pg, true);
                hot.updated_at = updated_from_pg.updated_at;
                hot
            }
            None => updated_from_pg.clone(),
        };
        self.write_target_hot_unlocked(&merged).await?;
        Ok(merged)
    }

    async fn push_stock_events(&self, events: &[NewStockEvent]) -> Result<(), CoreError> {
        self.l1.push_stock_events(events).await?;
        if let Err(err) = self
            .try_redis_push_list(&self.keys.stock_events, events)
            .await
        {
            tracing::warn!(error = %err, "Redis push_stock_events failed; degraded to L1");
        }
        Ok(())
    }

    async fn push_price_history(&self, entries: &[NewPriceHistoryEntry]) -> Result<(), CoreError> {
        self.l1.push_price_history(entries).await?;
        if let Err(err) = self
            .try_redis_push_list(&self.keys.price_history, entries)
            .await
        {
            tracing::warn!(error = %err, "Redis push_price_history failed; degraded to L1");
        }
        Ok(())
    }

    async fn push_audit_logs(&self, logs: &[NewAuditLogEntry]) -> Result<(), CoreError> {
        self.l1.push_audit_logs(logs).await?;
        if let Err(err) = self.try_redis_push_list(&self.keys.audit_logs, logs).await {
            tracing::warn!(error = %err, "Redis push_audit_logs failed; degraded to L1");
        }
        Ok(())
    }

    async fn list_groups_hot(&self) -> Result<Vec<MonitorGroup>, CoreError> {
        let mut conn = self.manager.clone();
        match conn.hvals::<_, Vec<String>>(&self.keys.groups).await {
            Ok(raws) => {
                if raws.is_empty() {
                    let l1_groups = self.l1.list_groups_hot().await?;
                    if !l1_groups.is_empty() {
                        return Ok(l1_groups);
                    }
                    return Ok(Vec::new());
                }
                let mut groups: Vec<MonitorGroup> = decode_json_vec(&raws);
                groups.sort_by(|a, b| a.external_gid.cmp(&b.external_gid));
                Ok(groups)
            }
            Err(err) => {
                tracing::warn!(error = %err, "Redis list_groups_hot failed; falling back to L1");
                self.l1.list_groups_hot().await
            }
        }
    }

    async fn list_targets_hot(
        &self,
        filter: &TargetFilterQuery,
    ) -> Result<Vec<MonitorTarget>, CoreError> {
        let mut conn = self.manager.clone();
        match conn.hvals::<_, Vec<String>>(&self.keys.targets).await {
            Ok(raws) => {
                if raws.is_empty() {
                    return self.l1.list_targets_hot(filter).await;
                }
                let mut targets: Vec<MonitorTarget> = decode_json_vec::<MonitorTarget>(&raws)
                    .into_iter()
                    .filter(|t| target_matches_filter(t, filter))
                    .collect();
                targets.sort_by(|a, b| a.external_pid.cmp(&b.external_pid));
                Ok(targets)
            }
            Err(err) => {
                tracing::warn!(error = %err, "Redis list_targets_hot failed; falling back to L1");
                self.l1.list_targets_hot(filter).await
            }
        }
    }

    async fn get_pending_stock_events(
        &self,
        target_id: Uuid,
    ) -> Result<Vec<NewStockEvent>, CoreError> {
        match self
            .try_redis_list_queue::<NewStockEvent>(&self.keys.stock_events)
            .await
        {
            Ok(items) => Ok(items
                .into_iter()
                .filter(|e| e.target_id == target_id)
                .collect()),
            Err(err) => {
                tracing::warn!(error = %err, "Redis get_pending_stock_events failed; falling back to L1");
                self.l1.get_pending_stock_events(target_id).await
            }
        }
    }

    async fn get_pending_price_history(
        &self,
        target_id: Uuid,
    ) -> Result<Vec<NewPriceHistoryEntry>, CoreError> {
        match self
            .try_redis_list_queue::<NewPriceHistoryEntry>(&self.keys.price_history)
            .await
        {
            Ok(items) => Ok(items
                .into_iter()
                .filter(|e| e.target_id == target_id)
                .collect()),
            Err(err) => {
                tracing::warn!(error = %err, "Redis get_pending_price_history failed; falling back to L1");
                self.l1.get_pending_price_history(target_id).await
            }
        }
    }

    async fn get_cached_user(&self, oidc_sub: &str) -> Result<Option<UserRecord>, CoreError> {
        let key = self.keys.user_key(oidc_sub);
        let mut conn = self.manager.clone();
        match conn.get::<_, Option<String>>(&key).await {
            Ok(Some(raw)) => match serde_json::from_str::<UserRecord>(&raw) {
                Ok(user) => Ok(Some(user)),
                Err(err) => {
                    tracing::warn!(error = %err, key = %key, "corrupt cached user JSON in Redis");
                    Ok(None)
                }
            },
            Ok(None) => Ok(None),
            Err(err) => {
                tracing::warn!(error = %err, key = %key, "Redis get_cached_user failed; falling back to L1");
                self.l1.get_cached_user(oidc_sub).await
            }
        }
    }

    async fn set_cached_user(&self, user: &UserRecord, ttl: Duration) -> Result<(), CoreError> {
        self.l1.set_cached_user(user, ttl).await?;
        let ttl_secs = if ttl.is_zero() {
            WB_USER_DEFAULT_TTL_SECS
        } else {
            ttl.as_secs().max(1)
        };
        let key = self.keys.user_key(&user.oidc_sub);
        let json = serde_json::to_string(user)
            .map_err(|err| CoreError::Internal(format!("serialize user failed: {err}")))?;
        let opts = SetOptions::default().with_expiration(SetExpiry::EX(ttl_secs));
        let mut conn = self.manager.clone();
        if let Err(err) = conn.set_options::<_, _, ()>(&key, json, opts).await {
            tracing::warn!(error = %err, key = %key, "Redis set_cached_user failed; degraded to L1");
        }
        Ok(())
    }

    async fn pop_flush_batch(&self) -> Result<WriteBehindBatch, CoreError> {
        match self.try_redis_pop_batch().await {
            Ok(batch) => {
                self.l1.clear_pending_after_redis_pop().await;
                Ok(batch)
            }
            Err(err) => {
                tracing::warn!(error = %err, "Redis pop_flush_batch failed; draining L1 fallback");
                self.l1.pop_flush_batch().await
            }
        }
    }

    async fn get_flush_status(&self) -> Result<Option<FlushStatusRecord>, CoreError> {
        let mut conn = self.manager.clone();
        match conn.get::<_, Option<String>>(&self.keys.flush_last).await {
            Ok(Some(raw)) => match serde_json::from_str::<FlushStatusRecord>(&raw) {
                Ok(status) => Ok(Some(status)),
                Err(err) => {
                    tracing::warn!(error = %err, "corrupt flush status JSON in Redis");
                    Ok(None)
                }
            },
            Ok(None) => Ok(None),
            Err(err) => {
                tracing::warn!(error = %err, "Redis get_flush_status failed; falling back to L1");
                self.l1.get_flush_status().await
            }
        }
    }

    async fn set_flush_status(&self, status: &FlushStatusRecord) -> Result<(), CoreError> {
        self.l1.set_flush_status(status).await?;
        let json = serde_json::to_string(status)
            .map_err(|err| CoreError::Internal(format!("serialize flush status failed: {err}")))?;
        let ttl_secs = u64::try_from(WB_HOT_TTL_SECS).unwrap_or(86_400);
        let opts = SetOptions::default().with_expiration(SetExpiry::EX(ttl_secs));
        let mut conn = self.manager.clone();
        if let Err(err) = conn
            .set_options::<_, _, ()>(&self.keys.flush_last, json, opts)
            .await
        {
            tracing::warn!(error = %err, "Redis set_flush_status failed; degraded to L1");
        }
        Ok(())
    }

    async fn warmup_if_empty(
        &self,
        groups: &[MonitorGroup],
        targets: &[MonitorTarget],
    ) -> Result<bool, CoreError> {
        let mut conn = self.manager.clone();
        let g_len: Result<usize, _> = conn.hlen(&self.keys.groups).await;
        let t_len: Result<usize, _> = conn.hlen(&self.keys.targets).await;

        let mut warmed_any = false;
        let mut pipe = redis::pipe();
        let mut has_redis_writes = false;

        match g_len {
            Ok(0) => {
                self.l1.seed_l1_groups_if_missing(groups).await;
                if !groups.is_empty() {
                    let mut pairs = Vec::with_capacity(groups.len());
                    for g in groups {
                        let json = serde_json::to_string(g).map_err(|err| {
                            CoreError::Internal(format!("serialize group failed: {err}"))
                        })?;
                        pairs.push((g.id.to_string(), json));
                    }
                    pipe.hset_multiple(&self.keys.groups, &pairs)
                        .expire(&self.keys.groups, WB_HOT_TTL_SECS);
                    has_redis_writes = true;
                }
                warmed_any = true;
            }
            Ok(_) => {
                let l1_source = match conn.hvals::<_, Vec<String>>(&self.keys.groups).await {
                    Ok(raws) if !raws.is_empty() => {
                        let decoded = decode_json_vec::<MonitorGroup>(&raws);
                        if decoded.is_empty() {
                            groups.to_vec()
                        } else {
                            decoded
                        }
                    }
                    _ => groups.to_vec(),
                };
                self.l1.seed_l1_groups_if_missing(&l1_source).await;
            }
            Err(err) => {
                tracing::warn!(error = %err, "Redis warmup_if_empty groups HLEN failed; populating L1");
                self.l1.seed_l1_groups_if_missing(groups).await;
                if !groups.is_empty() {
                    warmed_any = true;
                }
            }
        }

        match t_len {
            Ok(0) => {
                self.l1.seed_l1_targets_if_missing(targets).await;
                if !targets.is_empty() {
                    let mut pairs = Vec::with_capacity(targets.len());
                    for t in targets {
                        let json = serde_json::to_string(t).map_err(|err| {
                            CoreError::Internal(format!("serialize target failed: {err}"))
                        })?;
                        pairs.push((t.id.to_string(), json));
                    }
                    pipe.hset_multiple(&self.keys.targets, &pairs)
                        .expire(&self.keys.targets, WB_HOT_TTL_SECS);
                    has_redis_writes = true;
                }
                warmed_any = true;
            }
            Ok(_) => {
                let l1_source = match conn.hvals::<_, Vec<String>>(&self.keys.targets).await {
                    Ok(raws) if !raws.is_empty() => {
                        let decoded = decode_json_vec::<MonitorTarget>(&raws);
                        if decoded.is_empty() {
                            targets.to_vec()
                        } else {
                            decoded
                        }
                    }
                    _ => targets.to_vec(),
                };
                self.l1.seed_l1_targets_if_missing(&l1_source).await;
            }
            Err(err) => {
                tracing::warn!(error = %err, "Redis warmup_if_empty targets HLEN failed; populating L1");
                self.l1.seed_l1_targets_if_missing(targets).await;
                if !targets.is_empty() {
                    warmed_any = true;
                }
            }
        }

        if has_redis_writes {
            if let Err(err) = pipe.query_async::<()>(&mut conn).await {
                tracing::warn!(error = %err, "Redis warmup_if_empty write failed; L1 warmed");
            }
        }

        Ok(warmed_any)
    }
}
