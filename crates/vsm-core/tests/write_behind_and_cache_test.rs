mod common;

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use uuid::Uuid;

use vsm_core::cache::redis::RedisGroupCache;
use vsm_core::cache::{
    InMemoryWriteBehindStore, RedisWriteBehindStore, TieredGroupCache, WriteBehindKeys,
    WB_QUEUE_MAX_LEN,
};
use vsm_core::domain::{
    FlushStatusRecord, MonitorGroup, NewAuditLogEntry, NewPriceHistoryEntry, NewStockEvent,
    RouteType, StockStatus, TargetFilterQuery, UserRecord,
};
use vsm_core::traits::{GroupCache, WriteBehindStore};

use common::sample_target;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn sample_group() -> MonitorGroup {
    let now = Utc::now();
    MonitorGroup {
        id: Uuid::new_v4(),
        vendor_slug: "cstserver".to_owned(),
        external_gid: "33".to_owned(),
        name: "Los Angeles Cloud Server (China Premium CN2)".to_owned(),
        icon_url: None,
        region_code: "us-lax".to_owned(),
        china_optimized: true,
        route_types: vec![RouteType::ChinaPremiumCn2, RouteType::Cn2Gia],
        enabled: true,
        poll_interval_secs: 60,
        last_hash: None,
        last_probed_at: None,
        last_checkpoint_at: None,
        consecutive_failures: 0,
        last_error: None,
        created_at: now,
        updated_at: now,
    }
}

#[tokio::test]
async fn tiered_cache_enforces_vsm_v1_prefix_positive_ttl_and_singleflight_expiry() -> TestResult {
    let cache = TieredGroupCache::new("custom:", None);
    assert_eq!(cache.key_prefix(), "vsm:v1:custom:");
    assert_eq!(
        cache.format_key("vsm:v1:cooldown:restock:1"),
        "vsm:v1:cooldown:restock:1"
    );
    assert_eq!(
        cache.format_key("cooldown:restock:1"),
        "vsm:v1:custom:cooldown:restock:1"
    );
    assert_eq!(RedisGroupCache::positive_ex_secs(Duration::ZERO), 1);

    cache
        .set_group_hash("cstserver", "33", "abcd", Duration::from_secs(1))
        .await?;
    assert_eq!(
        cache.get_group_hash("cstserver", "33").await?.as_deref(),
        Some("abcd")
    );

    assert!(
        cache
            .acquire_singleflight_lock("singleflight:cstserver:33", Duration::from_secs(1))
            .await?
    );
    assert!(
        !cache
            .acquire_singleflight_lock("singleflight:cstserver:33", Duration::from_secs(1))
            .await?
    );

    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert_eq!(cache.get_group_hash("cstserver", "33").await?, None);
    assert!(
        cache
            .acquire_singleflight_lock("singleflight:cstserver:33", Duration::from_secs(1))
            .await?
    );
    cache
        .release_singleflight_lock("singleflight:cstserver:33")
        .await?;

    Ok(())
}

#[tokio::test]
async fn write_behind_store_keys_ltrim_cap_dedup_user_cache_and_warmup() -> TestResult {
    let keys = WriteBehindKeys::new("");
    assert_eq!(keys.groups, "vsm:v1:wb:groups");
    assert_eq!(keys.targets, "vsm:v1:wb:targets");
    assert_eq!(keys.dirty_groups, "vsm:v1:wb:dirty_groups");
    assert_eq!(keys.dirty_targets, "vsm:v1:wb:dirty_targets");
    assert_eq!(keys.stock_events, "vsm:v1:wb:q:stock_events");
    assert_eq!(keys.price_history, "vsm:v1:wb:q:price_history");
    assert_eq!(keys.audit_logs, "vsm:v1:wb:q:audit_logs");
    assert_eq!(keys.flush_last, "vsm:v1:wb:flush:last");
    assert_eq!(keys.user_key("sub-123"), "vsm:v1:wb:user:sub-123");

    let store = InMemoryWriteBehindStore::new();
    let group = sample_group();
    let target = sample_target(group.id, StockStatus::InStock, Some(798));

    // Warmup populates empty store without marking dirty, and second warmup returns false.
    assert!(
        store
            .warmup_if_empty(std::slice::from_ref(&group), std::slice::from_ref(&target))
            .await?
    );
    assert!(
        !store
            .warmup_if_empty(std::slice::from_ref(&group), std::slice::from_ref(&target))
            .await?
    );
    assert!(store.pop_flush_batch().await?.is_empty());

    // Push > 2000 audit logs and verify LTRIM 2000 cap keeps only newest 2000.
    let mut bulk_logs = Vec::with_capacity(WB_QUEUE_MAX_LEN + 10);
    for idx in 0..(WB_QUEUE_MAX_LEN + 10) {
        bulk_logs.push(NewAuditLogEntry {
            event_type: "probe_synced".to_owned(),
            channel_type: None,
            vendor_slug: Some("cstserver".to_owned()),
            group_id: Some(group.id),
            target_id: Some(target.id),
            actor_sub: None,
            recipient_summary: None,
            status: "ok".to_owned(),
            message: Some(format!("msg-{idx}")),
            metadata: serde_json::json!({ "idx": idx }),
        });
    }
    store.push_audit_logs(&bulk_logs).await?;

    // Multiple hot writes to same group/target deduplicate in dirty sets.
    let stock_ev = NewStockEvent {
        target_id: target.id,
        from_status: StockStatus::OutOfStock,
        to_status: StockStatus::InStock,
        reason: Some("restocked".to_owned()),
        recorded_at: Utc::now(),
    };
    let price_entry = NewPriceHistoryEntry {
        target_id: target.id,
        price_amount_cents: 798,
        price_currency: "USD".to_owned(),
        billing_cycle: "monthly".to_owned(),
        price_display: "$ 7.98  USD".to_owned(),
        recorded_at: Utc::now(),
    };
    store
        .record_probe_write_behind(
            &group,
            std::slice::from_ref(&target),
            std::slice::from_ref(&stock_ev),
            std::slice::from_ref(&price_entry),
            &[],
        )
        .await?;
    store
        .record_probe_write_behind(&group, std::slice::from_ref(&target), &[], &[], &[])
        .await?;

    assert_eq!(store.get_pending_stock_events(target.id).await?.len(), 1);
    assert_eq!(store.get_pending_price_history(target.id).await?.len(), 1);

    let filtered = store
        .list_targets_hot(&TargetFilterQuery {
            region_code: Some("us-lax".to_owned()),
            china_optimized: Some(true),
            route_type: Some(RouteType::Cn2Gia),
            ..TargetFilterQuery::default()
        })
        .await?;
    assert_eq!(filtered.len(), 1);

    let batch = store.pop_flush_batch().await?;
    assert_eq!(batch.groups.len(), 1);
    assert_eq!(batch.targets.len(), 1);
    assert_eq!(batch.stock_events.len(), 1);
    assert_eq!(batch.price_history.len(), 1);
    assert_eq!(batch.audit_logs.len(), WB_QUEUE_MAX_LEN);
    assert_eq!(batch.audit_logs[0].message.as_deref(), Some("msg-10"));

    // User cache + flush status roundtrip.
    let user = UserRecord {
        id: Uuid::new_v4(),
        oidc_sub: "admin-sub-1".to_owned(),
        email: Some("admin@example.com".to_owned()),
        display_name: Some("Admin".to_owned()),
        role: "admin".to_owned(),
        created_at: Utc::now(),
        last_login_at: Some(Utc::now()),
    };
    store.set_cached_user(&user, Duration::ZERO).await?;
    assert_eq!(
        store.get_cached_user("admin-sub-1").await?.as_ref(),
        Some(&user)
    );

    let status = FlushStatusRecord {
        last_flush_at: Some(Utc::now()),
        last_flush_status: "ok".to_owned(),
        groups_flushed: 1,
        targets_flushed: 1,
        events_flushed: 1,
        price_history_flushed: 1,
        audit_logs_flushed: 2000,
        error_message: None,
    };
    store.set_flush_status(&status).await?;
    assert_eq!(store.get_flush_status().await?.as_ref(), Some(&status));

    Ok(())
}

#[tokio::test]
async fn tiered_cache_and_write_behind_degrade_transparently_on_redis_outage() -> TestResult {
    // Minimal RESP2 mock server: responds OK/PONG to initial handshake,
    // then returns -ERR simulated outage for all operational commands.
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();

    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let (read_half, mut write_half) = stream.into_split();
                let mut reader = BufReader::new(read_half);
                let mut line = String::new();
                loop {
                    line.clear();
                    let Ok(n) = reader.read_line(&mut line).await else {
                        break;
                    };
                    if n == 0 {
                        break;
                    }
                    if let Some(count_str) = line.strip_prefix('*') {
                        let Ok(count) = count_str.trim().parse::<usize>() else {
                            break;
                        };
                        let mut parts = Vec::with_capacity(count);
                        for _ in 0..count {
                            let mut len_line = String::new();
                            if reader.read_line(&mut len_line).await.unwrap_or(0) == 0 {
                                return;
                            }
                            let mut val_line = String::new();
                            if reader.read_line(&mut val_line).await.unwrap_or(0) == 0 {
                                return;
                            }
                            parts.push(val_line.trim_end_matches(['\r', '\n']).to_owned());
                        }
                        let cmd = parts
                            .first()
                            .map(|s| s.to_ascii_uppercase())
                            .unwrap_or_default();
                        let reply = match cmd.as_str() {
                            "PING" => b"+PONG\r\n".as_slice(),
                            "SELECT" | "CLIENT" | "AUTH" => b"+OK\r\n".as_slice(),
                            _ => b"-ERR simulated redis outage\r\n".as_slice(),
                        };
                        if write_half.write_all(reply).await.is_err() {
                            break;
                        }
                    }
                }
            });
        }
    });

    let redis_url = format!("redis://127.0.0.1:{port}/5");
    let redis_cache = Arc::new(RedisGroupCache::connect(&redis_url, "vsm:v1:").await?);
    let tiered = TieredGroupCache::new("vsm:v1:", Some(Arc::clone(&redis_cache)));

    // Redis returns -ERR, yet TieredGroupCache degrades to L1 without failing.
    tiered
        .set_group_hash("cstserver", "33", "deadbeef", Duration::from_secs(60))
        .await?;
    assert_eq!(
        tiered.get_group_hash("cstserver", "33").await?.as_deref(),
        Some("deadbeef")
    );
    assert!(
        tiered
            .try_acquire_cooldown("cooldown:restock:1", Duration::from_secs(60))
            .await?
    );
    assert!(
        !tiered
            .try_acquire_cooldown("cooldown:restock:1", Duration::from_secs(60))
            .await?
    );
    assert!(
        tiered
            .acquire_singleflight_lock("singleflight:cstserver:33", Duration::from_secs(10))
            .await?
    );
    tiered
        .release_singleflight_lock("singleflight:cstserver:33")
        .await?;

    // RedisWriteBehindStore also degrades transparently to L1.
    let wb = RedisWriteBehindStore::from_redis_cache(&redis_cache);
    let group = sample_group();
    let target = sample_target(group.id, StockStatus::InStock, Some(798));
    wb.record_probe_write_behind(&group, std::slice::from_ref(&target), &[], &[], &[])
        .await?;
    assert_eq!(wb.list_groups_hot().await?.len(), 1);
    assert_eq!(
        wb.list_targets_hot(&TargetFilterQuery::default())
            .await?
            .len(),
        1
    );
    let batch = wb.pop_flush_batch().await?;
    assert_eq!(batch.groups.len(), 1);
    assert_eq!(batch.targets.len(), 1);

    Ok(())
}

#[tokio::test]
async fn optional_live_redis_write_behind_if_configured() -> TestResult {
    let Ok(redis_url) = std::env::var("VSM_TEST_REDIS_URL") else {
        return Ok(());
    };
    let prefix = format!("vsm:v1:test_{}:", Uuid::new_v4().simple());
    let wb = RedisWriteBehindStore::connect(&redis_url, &prefix).await?;
    let group = sample_group();
    let target = sample_target(group.id, StockStatus::InStock, Some(798));

    wb.record_probe_write_behind(&group, &[target], &[], &[], &[])
        .await?;
    let batch = wb.pop_flush_batch().await?;
    assert_eq!(batch.groups.len(), 1);
    assert_eq!(batch.targets.len(), 1);

    Ok(())
}

#[tokio::test]
async fn tiered_cache_try_acquire_cooldown_does_not_poison_l1_when_l2_returns_false() -> TestResult
{
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let set_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let set_calls_srv = Arc::clone(&set_calls);

    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let calls = Arc::clone(&set_calls_srv);
            tokio::spawn(async move {
                let (read_half, mut write_half) = stream.into_split();
                let mut reader = BufReader::new(read_half);
                let mut line = String::new();
                loop {
                    line.clear();
                    let Ok(n) = reader.read_line(&mut line).await else {
                        break;
                    };
                    if n == 0 {
                        break;
                    }
                    if let Some(count_str) = line.strip_prefix('*') {
                        let Ok(count) = count_str.trim().parse::<usize>() else {
                            break;
                        };
                        let mut parts = Vec::with_capacity(count);
                        for _ in 0..count {
                            let mut len_line = String::new();
                            if reader.read_line(&mut len_line).await.unwrap_or(0) == 0 {
                                return;
                            }
                            let mut val_line = String::new();
                            if reader.read_line(&mut val_line).await.unwrap_or(0) == 0 {
                                return;
                            }
                            parts.push(val_line.trim_end_matches(['\r', '\n']).to_owned());
                        }
                        let cmd = parts
                            .first()
                            .map(|s| s.to_ascii_uppercase())
                            .unwrap_or_default();
                        let reply = match cmd.as_str() {
                            "PING" => b"+PONG\r\n".as_slice(),
                            "SELECT" | "CLIENT" | "AUTH" => b"+OK\r\n".as_slice(),
                            "SET" => {
                                // First SET returns nil (Ok(false): key held by peer),
                                // second SET returns +OK (Ok(true): peer key expired).
                                let idx = calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                                if idx == 0 {
                                    b"$-1\r\n".as_slice()
                                } else {
                                    b"+OK\r\n".as_slice()
                                }
                            }
                            _ => b"+OK\r\n".as_slice(),
                        };
                        if write_half.write_all(reply).await.is_err() {
                            break;
                        }
                    }
                }
            });
        }
    });

    let redis_url = format!("redis://127.0.0.1:{port}/5");
    let redis_cache = Arc::new(RedisGroupCache::connect(&redis_url, "vsm:v1:").await?);
    let tiered = TieredGroupCache::new("vsm:v1:", Some(redis_cache));

    // L2 returned Ok(false): must return false and NOT insert a 1800s L1 cooldown.
    assert!(
        !tiered
            .try_acquire_cooldown("cooldown:restock:99", Duration::from_secs(1800))
            .await?
    );
    // Subsequent call reaches L2 again (rather than being blocked in L1) and succeeds.
    assert!(
        tiered
            .try_acquire_cooldown("cooldown:restock:99", Duration::from_secs(1800))
            .await?
    );
    // Once acquired (Ok(true)), L1 blocks immediate duplicate locally without calling L2 again.
    assert!(
        !tiered
            .try_acquire_cooldown("cooldown:restock:99", Duration::from_secs(1800))
            .await?
    );
    assert_eq!(set_calls.load(std::sync::atomic::Ordering::SeqCst), 2);

    Ok(())
}

#[test]
fn rediss_tls_url_preserves_db_index_0_and_5_without_hardcoding() -> TestResult {
    let client_db0 = redis::Client::open("rediss://:change_me@redis.example.com:6380/0")?;
    let info0 = client_db0.get_connection_info();
    assert_eq!(info0.redis.db, 0);
    assert_eq!(info0.redis.password.as_deref(), Some("change_me"));
    match &info0.addr {
        redis::ConnectionAddr::TcpTls {
            host,
            port,
            insecure,
            ..
        } => {
            assert_eq!(host, "redis.example.com");
            assert_eq!(*port, 6380);
            assert!(!insecure);
        }
        other => return Err(format!("expected ConnectionAddr::TcpTls, got {other:?}").into()),
    }

    let client_db5 = redis::Client::open("rediss://:change_me@redis.example.com:6380/5")?;
    let info5 = client_db5.get_connection_info();
    assert_eq!(info5.redis.db, 5);
    assert!(matches!(
        info5.addr,
        redis::ConnectionAddr::TcpTls {
            port: 6380,
            insecure: false,
            ..
        }
    ));

    Ok(())
}

#[tokio::test]
async fn redis_write_behind_warmup_populates_l1_when_redis_has_keys_handles_partial_and_falls_back_on_ttl_expiry(
) -> TestResult {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio::sync::Mutex;

    #[derive(Default)]
    struct MockRedisHashState {
        hashes: HashMap<String, HashMap<String, String>>,
    }

    let state = Arc::new(Mutex::new(MockRedisHashState::default()));
    let force_err = Arc::new(AtomicBool::new(false));
    let group = sample_group();
    let target = sample_target(group.id, StockStatus::InStock, Some(798));

    // Pre-populate Redis groups hash ONLY (simulating partial state: g_len=1, t_len=0)
    {
        let mut g_redis = group.clone();
        g_redis.last_hash = Some("from-redis-hot".to_owned());
        let mut guard = state.lock().await;
        let mut g_map = HashMap::new();
        g_map.insert(g_redis.id.to_string(), serde_json::to_string(&g_redis)?);
        guard.hashes.insert("vsm:v1:wb:groups".to_owned(), g_map);
    }

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let srv_state = Arc::clone(&state);
    let srv_err = Arc::clone(&force_err);

    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let st = Arc::clone(&srv_state);
            let err_flag = Arc::clone(&srv_err);
            tokio::spawn(async move {
                let (read_half, mut write_half) = stream.into_split();
                let mut reader = BufReader::new(read_half);
                let mut line = String::new();
                loop {
                    line.clear();
                    let Ok(n) = reader.read_line(&mut line).await else {
                        break;
                    };
                    if n == 0 {
                        break;
                    }
                    if let Some(count_str) = line.strip_prefix('*') {
                        let Ok(count) = count_str.trim().parse::<usize>() else {
                            break;
                        };
                        let mut parts = Vec::with_capacity(count);
                        for _ in 0..count {
                            let mut len_line = String::new();
                            if reader.read_line(&mut len_line).await.unwrap_or(0) == 0 {
                                return;
                            }
                            let len: usize =
                                len_line.trim().trim_start_matches('$').parse().unwrap_or(0);
                            let mut buf = vec![0u8; len + 2];
                            if tokio::io::AsyncReadExt::read_exact(&mut reader, &mut buf)
                                .await
                                .is_err()
                            {
                                return;
                            }
                            parts.push(String::from_utf8_lossy(&buf[..len]).into_owned());
                        }
                        let cmd = parts
                            .first()
                            .map(|s| s.to_ascii_uppercase())
                            .unwrap_or_default();

                        let reply: Vec<u8> = match cmd.as_str() {
                            "PING" => b"+PONG\r\n".to_vec(),
                            "SELECT" | "CLIENT" | "AUTH" => b"+OK\r\n".to_vec(),
                            _ if err_flag.load(Ordering::SeqCst) => {
                                b"-ERR simulated redis outage\r\n".to_vec()
                            }
                            "HLEN" => {
                                let key = parts.get(1).cloned().unwrap_or_default();
                                let guard = st.lock().await;
                                let len = guard.hashes.get(&key).map_or(0, HashMap::len);
                                format!(":{len}\r\n").into_bytes()
                            }
                            "HVALS" => {
                                let key = parts.get(1).cloned().unwrap_or_default();
                                let guard = st.lock().await;
                                let vals: Vec<String> = guard
                                    .hashes
                                    .get(&key)
                                    .map(|m| m.values().cloned().collect())
                                    .unwrap_or_default();
                                let mut out = format!("*{}\r\n", vals.len()).into_bytes();
                                for v in vals {
                                    out.extend_from_slice(
                                        format!("${}\r\n{v}\r\n", v.len()).as_bytes(),
                                    );
                                }
                                out
                            }
                            "HSET" | "HMSET" => {
                                let key = parts.get(1).cloned().unwrap_or_default();
                                let mut guard = st.lock().await;
                                let map = guard.hashes.entry(key).or_default();
                                let mut added = 0usize;
                                let mut idx = 2usize;
                                while idx + 1 < parts.len() {
                                    if map
                                        .insert(parts[idx].clone(), parts[idx + 1].clone())
                                        .is_none()
                                    {
                                        added += 1;
                                    }
                                    idx += 2;
                                }
                                if cmd == "HMSET" {
                                    b"+OK\r\n".to_vec()
                                } else {
                                    format!(":{added}\r\n").into_bytes()
                                }
                            }
                            "EXPIRE" => b":1\r\n".to_vec(),
                            _ => b"+OK\r\n".to_vec(),
                        };

                        if write_half.write_all(&reply).await.is_err() {
                            break;
                        }
                    }
                }
            });
        }
    });

    let redis_url = format!("redis://127.0.0.1:{port}/5");
    let wb = RedisWriteBehindStore::connect(&redis_url, "vsm:v1:").await?;

    // 1. Partial warmup (g_len=1, t_len=0) MUST return Ok(true), write targets to Redis,
    //    and populate L1 for BOTH groups (preferring fresher Redis hot group) and targets!
    assert!(
        wb.warmup_if_empty(std::slice::from_ref(&group), std::slice::from_ref(&target))
            .await?
    );
    {
        let guard = state.lock().await;
        assert_eq!(
            guard
                .hashes
                .get("vsm:v1:wb:targets")
                .map_or(0, HashMap::len),
            1
        );
    }

    // 2. Second warmup when BOTH Redis maps already have keys returns Ok(false),
    //    and a fresh store calling warmup_if_empty when Redis already has keys MUST still populate L1!
    let wb_fresh = RedisWriteBehindStore::connect(&redis_url, "vsm:v1:").await?;
    assert!(
        !wb_fresh
            .warmup_if_empty(std::slice::from_ref(&group), std::slice::from_ref(&target))
            .await?
    );

    // Simulate Redis outage -> wb_fresh MUST serve warmed L1 records (including Redis hot group)
    force_err.store(true, Ordering::SeqCst);
    let outage_groups = wb_fresh.list_groups_hot().await?;
    assert_eq!(outage_groups.len(), 1);
    assert_eq!(
        outage_groups[0].last_hash.as_deref(),
        Some("from-redis-hot")
    );
    let outage_targets = wb_fresh
        .list_targets_hot(&TargetFilterQuery::default())
        .await?;
    assert_eq!(outage_targets.len(), 1);

    // 3. Simulate 86400s Redis TTL expiry (Redis online, HVALS returns empty) -> falls back to L1!
    force_err.store(false, Ordering::SeqCst);
    state.lock().await.hashes.clear();
    assert_eq!(wb_fresh.list_groups_hot().await?.len(), 1);
    assert_eq!(
        wb_fresh
            .list_targets_hot(&TargetFilterQuery::default())
            .await?
            .len(),
        1
    );

    Ok(())
}
