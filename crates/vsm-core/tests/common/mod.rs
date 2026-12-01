#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use tokio::sync::Mutex;
use uuid::Uuid;

use vsm_core::domain::{
    AggregatedPromo, AuditLogEntry, CreatePromoCmd, GroupHeartbeatUpdate, MonitorGroup,
    MonitorTarget, NewAuditLogEntry, NewPriceHistoryEntry, NewStockEvent, NotificationChannelType,
    NotificationSettingsRecord, PriceHistoryEntry, PromoCode, PromoScopeType, RouteType,
    StockEvent, StockStatus, TargetFilterQuery, UpdatePromoCmd, UpdateTargetCmd, UpsertGroupCmd,
    UpsertTargetCmd, UpsertUserCmd, UserRecord,
};
use vsm_core::error::CoreError;
use vsm_core::traits::{
    AuditLogRepository, GroupRepository, PriceHistoryRepository, PromoRepository,
    SettingsRepository, StockEventRepository, TargetRepository, UserRepository,
};
use vsm_core::url_guard::validate_http_url;

pub fn sample_target(
    group_id: Uuid,
    stock_status: StockStatus,
    price_cents: Option<i64>,
) -> MonitorTarget {
    let now = Utc::now();
    MonitorTarget {
        id: Uuid::new_v4(),
        group_id,
        vendor_slug: "cstserver".to_owned(),
        external_gid: "33".to_owned(),
        external_pid: "356".to_owned(),
        name: "CVM EPYC LACN2 X2".to_owned(),
        specs: vec![
            "2 Cpu".to_owned(),
            "2GB DDR4 RAM".to_owned(),
            "50GB SSD".to_owned(),
            "1024GB Traffic".to_owned(),
            "1 IPs".to_owned(),
            "10Gbps DDoS Protection".to_owned(),
        ],
        enabled: true,
        region_code: "us-lax".to_owned(),
        china_optimized: true,
        route_types: vec![RouteType::ChinaPremiumCn2, RouteType::Cn2Gia],
        custom_tags: vec!["epyc".to_owned()],
        stock_status,
        last_stock_changed_at: None,
        restock_alert_enabled: false,
        restock_cooldown_secs: 1800,
        last_restock_alert_at: None,
        last_fault_alert_at: None,
        consecutive_failures: 0,
        price_amount_cents: price_cents,
        price_currency: "USD".to_owned(),
        billing_cycle: "monthly".to_owned(),
        price_display: price_cents
            .map(|c| format!("$ {}.{:02}  USD", c / 100, c % 100))
            .unwrap_or_default(),
        previous_price_amount_cents: None,
        lowest_price_amount_cents: price_cents,
        highest_price_amount_cents: price_cents,
        price_alert_enabled: false,
        target_price_cents: None,
        price_cooldown_secs: 1800,
        last_price_alert_at: None,
        order_url: "https://cstserver.com/cart.php?a=add&pid=356&mode=console".to_owned(),
        custom_order_url: None,
        store_url: "https://cstserver.com/store.php?c=cloud".to_owned(),
        last_seen_at: Some(now),
        created_at: now,
        updated_at: now,
    }
}

#[derive(Default)]
pub struct InMemoryGroupRepo {
    pub items: Arc<Mutex<Vec<MonitorGroup>>>,
}

#[async_trait]
impl GroupRepository for InMemoryGroupRepo {
    async fn list_groups(&self, vendor_slug: Option<&str>) -> Result<Vec<MonitorGroup>, CoreError> {
        let guard = self.items.lock().await;
        Ok(guard
            .iter()
            .filter(|g| vendor_slug.is_none_or(|slug| g.vendor_slug == slug))
            .cloned()
            .collect())
    }

    async fn get_group_by_id(&self, id: Uuid) -> Result<Option<MonitorGroup>, CoreError> {
        let guard = self.items.lock().await;
        Ok(guard.iter().find(|g| g.id == id).cloned())
    }

    async fn get_group_by_vendor_gid(
        &self,
        vendor_slug: &str,
        external_gid: &str,
    ) -> Result<Option<MonitorGroup>, CoreError> {
        let guard = self.items.lock().await;
        Ok(guard
            .iter()
            .find(|g| g.vendor_slug == vendor_slug && g.external_gid == external_gid)
            .cloned())
    }

    async fn upsert_group(&self, cmd: UpsertGroupCmd) -> Result<MonitorGroup, CoreError> {
        let mut guard = self.items.lock().await;
        let now = Utc::now();
        if let Some(existing) = guard
            .iter_mut()
            .find(|g| g.vendor_slug == cmd.vendor_slug && g.external_gid == cmd.external_gid)
        {
            existing.name = cmd.name;
            existing.icon_url = cmd.icon_url;
            existing.region_code = cmd.region_code;
            existing.china_optimized = cmd.china_optimized;
            existing.route_types = cmd.route_types;
            existing.poll_interval_secs = cmd.poll_interval_secs;
            existing.updated_at = now;
            return Ok(existing.clone());
        }
        let created = MonitorGroup {
            id: Uuid::new_v4(),
            vendor_slug: cmd.vendor_slug,
            external_gid: cmd.external_gid,
            name: cmd.name,
            icon_url: cmd.icon_url,
            region_code: cmd.region_code,
            china_optimized: cmd.china_optimized,
            route_types: cmd.route_types,
            enabled: true,
            poll_interval_secs: cmd.poll_interval_secs,
            last_hash: None,
            last_probed_at: None,
            last_checkpoint_at: None,
            consecutive_failures: 0,
            last_error: None,
            created_at: now,
            updated_at: now,
        };
        guard.push(created.clone());
        Ok(created)
    }

    async fn update_group_probe_state(
        &self,
        group_id: Uuid,
        last_hash: Option<&str>,
        last_probed_at: DateTime<Utc>,
        consecutive_failures: i32,
        last_error: Option<&str>,
    ) -> Result<(), CoreError> {
        let mut guard = self.items.lock().await;
        let group = guard
            .iter_mut()
            .find(|g| g.id == group_id)
            .ok_or_else(|| CoreError::NotFound(format!("group {group_id} not found")))?;
        group.last_hash = last_hash.map(str::to_owned);
        group.last_probed_at = Some(last_probed_at);
        group.consecutive_failures = consecutive_failures;
        group.last_error = last_error.map(str::to_owned);
        group.updated_at = last_probed_at;
        Ok(())
    }

    async fn batch_checkpoint_heartbeats(
        &self,
        updates: &[GroupHeartbeatUpdate],
    ) -> Result<u64, CoreError> {
        let mut guard = self.items.lock().await;
        let mut count = 0u64;
        for upd in updates {
            if let Some(group) = guard.iter_mut().find(|g| g.id == upd.group_id) {
                group.last_probed_at = Some(upd.last_probed_at);
                group.last_checkpoint_at = Some(upd.last_checkpoint_at);
                count = count.saturating_add(1);
            }
        }
        Ok(count)
    }
}

#[derive(Default)]
pub struct InMemoryTargetRepo {
    pub items: Arc<Mutex<Vec<MonitorTarget>>>,
}

#[async_trait]
impl TargetRepository for InMemoryTargetRepo {
    async fn list_targets(
        &self,
        filter: &TargetFilterQuery,
    ) -> Result<Vec<MonitorTarget>, CoreError> {
        let guard = self.items.lock().await;
        Ok(guard
            .iter()
            .filter(|t| {
                filter
                    .vendor_slug
                    .as_ref()
                    .is_none_or(|v| &t.vendor_slug == v)
            })
            .filter(|t| filter.group_id.is_none_or(|g| t.group_id == g))
            .filter(|t| {
                filter
                    .region_code
                    .as_ref()
                    .is_none_or(|r| &t.region_code == r)
            })
            .filter(|t| {
                filter
                    .route_type
                    .is_none_or(|rt| t.route_types.contains(&rt))
            })
            .filter(|t| {
                filter
                    .china_optimized
                    .is_none_or(|co| t.china_optimized == co)
            })
            .filter(|t| filter.stock_status.is_none_or(|ss| t.stock_status == ss))
            .filter(|t| {
                filter
                    .tag
                    .as_ref()
                    .is_none_or(|tag| t.custom_tags.contains(tag))
            })
            .filter(|t| {
                filter.q.as_ref().is_none_or(|q| {
                    t.name
                        .to_ascii_lowercase()
                        .contains(&q.to_ascii_lowercase())
                })
            })
            .cloned()
            .collect())
    }

    async fn list_targets_in_group(&self, group_id: Uuid) -> Result<Vec<MonitorTarget>, CoreError> {
        let guard = self.items.lock().await;
        Ok(guard
            .iter()
            .filter(|t| t.group_id == group_id)
            .cloned()
            .collect())
    }

    async fn get_target_by_id(&self, id: Uuid) -> Result<Option<MonitorTarget>, CoreError> {
        let guard = self.items.lock().await;
        Ok(guard.iter().find(|t| t.id == id).cloned())
    }

    async fn upsert_target(&self, cmd: UpsertTargetCmd) -> Result<MonitorTarget, CoreError> {
        let mut guard = self.items.lock().await;
        let now = Utc::now();
        if let Some(existing) = guard
            .iter_mut()
            .find(|t| t.vendor_slug == cmd.vendor_slug && t.external_pid == cmd.external_pid)
        {
            existing.name = cmd.name;
            existing.specs = cmd.specs;
            existing.order_url = cmd.order_url;
            existing.store_url = cmd.store_url;
            existing.updated_at = now;
            return Ok(existing.clone());
        }
        let created = MonitorTarget {
            id: Uuid::new_v4(),
            group_id: cmd.group_id,
            vendor_slug: cmd.vendor_slug,
            external_gid: cmd.external_gid,
            external_pid: cmd.external_pid,
            name: cmd.name,
            specs: cmd.specs,
            enabled: true,
            region_code: cmd.region_code,
            china_optimized: cmd.china_optimized,
            route_types: cmd.route_types,
            custom_tags: Vec::new(),
            stock_status: StockStatus::Unknown,
            last_stock_changed_at: None,
            restock_alert_enabled: false,
            restock_cooldown_secs: cmd.restock_cooldown_secs.unwrap_or(1800).max(0),
            last_restock_alert_at: None,
            last_fault_alert_at: None,
            consecutive_failures: 0,
            price_amount_cents: None,
            price_currency: "USD".to_owned(),
            billing_cycle: "monthly".to_owned(),
            price_display: String::new(),
            previous_price_amount_cents: None,
            lowest_price_amount_cents: None,
            highest_price_amount_cents: None,
            price_alert_enabled: false,
            target_price_cents: None,
            price_cooldown_secs: cmd.price_cooldown_secs.unwrap_or(1800).max(0),
            last_price_alert_at: None,
            order_url: cmd.order_url,
            custom_order_url: None,
            store_url: cmd.store_url,
            last_seen_at: None,
            created_at: now,
            updated_at: now,
        };
        guard.push(created.clone());
        Ok(created)
    }

    async fn save_target_state(&self, target: &MonitorTarget) -> Result<(), CoreError> {
        let mut guard = self.items.lock().await;
        if let Some(slot) = guard.iter_mut().find(|t| t.id == target.id) {
            *slot = target.clone();
            return Ok(());
        }
        guard.push(target.clone());
        Ok(())
    }

    async fn update_target_user_fields(
        &self,
        id: Uuid,
        cmd: UpdateTargetCmd,
    ) -> Result<MonitorTarget, CoreError> {
        let mut guard = self.items.lock().await;
        let target = guard
            .iter_mut()
            .find(|t| t.id == id)
            .ok_or_else(|| CoreError::NotFound(format!("target {id} not found")))?;
        if let Some(region) = cmd.region_code {
            target.region_code = region;
        }
        if let Some(china_opt) = cmd.china_optimized {
            target.china_optimized = china_opt;
        }
        if let Some(routes) = cmd.route_types {
            target.route_types = routes;
        }
        if let Some(tags) = cmd.custom_tags {
            target.custom_tags = tags;
        }
        if let Some(enabled) = cmd.price_alert_enabled {
            target.price_alert_enabled = enabled;
        }
        if let Some(target_price) = cmd.target_price_cents {
            target.target_price_cents = target_price;
        }
        if let Some(custom_url) = cmd.custom_order_url {
            target.custom_order_url = match custom_url {
                Some(raw) if !raw.trim().is_empty() => Some(validate_http_url(&raw)?),
                _ => None,
            };
        }
        if let Some(enabled) = cmd.enabled {
            target.enabled = enabled;
        }
        target.updated_at = Utc::now();
        Ok(target.clone())
    }
}

#[derive(Default)]
pub struct InMemoryPriceHistoryRepo {
    pub items: Arc<Mutex<Vec<PriceHistoryEntry>>>,
}

#[async_trait]
impl PriceHistoryRepository for InMemoryPriceHistoryRepo {
    async fn append_price_history(
        &self,
        entry: NewPriceHistoryEntry,
    ) -> Result<PriceHistoryEntry, CoreError> {
        let mut guard = self.items.lock().await;
        let id = i64::try_from(guard.len() + 1).unwrap_or(1);
        let row = PriceHistoryEntry {
            id,
            target_id: entry.target_id,
            price_amount_cents: entry.price_amount_cents,
            price_currency: entry.price_currency,
            billing_cycle: entry.billing_cycle,
            price_display: entry.price_display,
            recorded_at: entry.recorded_at,
        };
        guard.push(row.clone());
        Ok(row)
    }

    async fn list_price_history(
        &self,
        target_id: Uuid,
        limit: usize,
    ) -> Result<Vec<PriceHistoryEntry>, CoreError> {
        let guard = self.items.lock().await;
        Ok(guard
            .iter()
            .filter(|e| e.target_id == target_id)
            .rev()
            .take(limit)
            .cloned()
            .collect())
    }
}

#[derive(Default)]
pub struct InMemoryStockEventRepo {
    pub items: Arc<Mutex<Vec<StockEvent>>>,
}

#[async_trait]
impl StockEventRepository for InMemoryStockEventRepo {
    async fn append_stock_event(&self, event: NewStockEvent) -> Result<StockEvent, CoreError> {
        let mut guard = self.items.lock().await;
        let id = i64::try_from(guard.len() + 1).unwrap_or(1);
        let row = StockEvent {
            id,
            target_id: event.target_id,
            from_status: event.from_status,
            to_status: event.to_status,
            reason: event.reason,
            recorded_at: event.recorded_at,
        };
        guard.push(row.clone());
        Ok(row)
    }

    async fn list_stock_events(
        &self,
        target_id: Uuid,
        limit: usize,
    ) -> Result<Vec<StockEvent>, CoreError> {
        let guard = self.items.lock().await;
        Ok(guard
            .iter()
            .filter(|e| e.target_id == target_id)
            .rev()
            .take(limit)
            .cloned()
            .collect())
    }
}

#[derive(Default)]
pub struct InMemoryPromoRepo {
    pub items: Arc<Mutex<Vec<PromoCode>>>,
}

#[async_trait]
impl PromoRepository for InMemoryPromoRepo {
    async fn list_promos(&self) -> Result<Vec<PromoCode>, CoreError> {
        let guard = self.items.lock().await;
        Ok(guard.clone())
    }

    async fn list_active_promos_for_target(
        &self,
        vendor_slug: &str,
        group_id: Uuid,
        target_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<Vec<AggregatedPromo>, CoreError> {
        let guard = self.items.lock().await;
        Ok(guard
            .iter()
            .filter(|p| p.is_active_at(now))
            .filter(|p| match p.scope_type {
                PromoScopeType::Vendor => p.vendor_slug.as_deref() == Some(vendor_slug),
                PromoScopeType::Group => p.group_id == Some(group_id),
                PromoScopeType::Target => p.target_id == Some(target_id),
            })
            .map(AggregatedPromo::from)
            .collect())
    }

    async fn create_promo(&self, cmd: CreatePromoCmd) -> Result<PromoCode, CoreError> {
        let mut guard = self.items.lock().await;
        let now = Utc::now();
        let promo = PromoCode {
            id: Uuid::new_v4(),
            scope_type: cmd.scope_type,
            vendor_slug: cmd.vendor_slug,
            group_id: cmd.group_id,
            target_id: cmd.target_id,
            code: cmd.code,
            discount_label: cmd.discount_label,
            discount_type: cmd.discount_type,
            discount_value: cmd.discount_value,
            notes: cmd.notes,
            expires_at: cmd.expires_at,
            enabled: cmd.enabled,
            created_at: now,
            updated_at: now,
        };
        guard.push(promo.clone());
        Ok(promo)
    }

    async fn update_promo(&self, id: Uuid, cmd: UpdatePromoCmd) -> Result<PromoCode, CoreError> {
        let mut guard = self.items.lock().await;
        let promo = guard
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or_else(|| CoreError::NotFound(format!("promo {id} not found")))?;
        if let Some(code) = cmd.code {
            promo.code = code;
        }
        if let Some(discount_label) = cmd.discount_label {
            promo.discount_label = discount_label;
        }
        if let Some(discount_type) = cmd.discount_type {
            promo.discount_type = discount_type;
        }
        if let Some(discount_value) = cmd.discount_value {
            promo.discount_value = discount_value;
        }
        if let Some(notes) = cmd.notes {
            promo.notes = notes;
        }
        if let Some(expires_at) = cmd.expires_at {
            promo.expires_at = expires_at;
        }
        if let Some(enabled) = cmd.enabled {
            promo.enabled = enabled;
        }
        promo.updated_at = Utc::now();
        Ok(promo.clone())
    }

    async fn delete_promo(&self, id: Uuid) -> Result<(), CoreError> {
        let mut guard = self.items.lock().await;
        guard.retain(|p| p.id != id);
        Ok(())
    }
}

#[derive(Default)]
pub struct InMemorySettingsRepo {
    pub items: Arc<Mutex<HashMap<NotificationChannelType, NotificationSettingsRecord>>>,
}

#[async_trait]
impl SettingsRepository for InMemorySettingsRepo {
    async fn get_notification_setting(
        &self,
        channel_type: NotificationChannelType,
    ) -> Result<Option<NotificationSettingsRecord>, CoreError> {
        let guard = self.items.lock().await;
        Ok(guard.get(&channel_type).cloned())
    }

    async fn upsert_notification_setting(
        &self,
        channel_type: NotificationChannelType,
        enabled: bool,
        config_encrypted: &str,
        config_hint: &str,
        updated_by: Option<Uuid>,
    ) -> Result<NotificationSettingsRecord, CoreError> {
        let mut guard = self.items.lock().await;
        let record = NotificationSettingsRecord {
            id: guard.get(&channel_type).map_or_else(Uuid::new_v4, |r| r.id),
            channel_type,
            enabled,
            config_encrypted: config_encrypted.to_owned(),
            config_hint: config_hint.to_owned(),
            updated_by,
            updated_at: Utc::now(),
        };
        guard.insert(channel_type, record.clone());
        Ok(record)
    }
}

#[derive(Default)]
pub struct InMemoryAuditLogRepo {
    pub items: Arc<Mutex<Vec<AuditLogEntry>>>,
}

#[async_trait]
impl AuditLogRepository for InMemoryAuditLogRepo {
    async fn append_audit_log(&self, entry: NewAuditLogEntry) -> Result<AuditLogEntry, CoreError> {
        let mut guard = self.items.lock().await;
        let row = AuditLogEntry {
            id: Uuid::new_v4(),
            event_type: entry.event_type,
            channel_type: entry.channel_type,
            vendor_slug: entry.vendor_slug,
            group_id: entry.group_id,
            target_id: entry.target_id,
            actor_sub: entry.actor_sub,
            recipient_summary: entry.recipient_summary,
            status: entry.status,
            message: entry.message,
            metadata: entry.metadata,
            created_at: Utc::now(),
        };
        guard.push(row.clone());
        Ok(row)
    }

    async fn list_audit_logs(&self, limit: usize) -> Result<Vec<AuditLogEntry>, CoreError> {
        let guard = self.items.lock().await;
        Ok(guard.iter().rev().take(limit).cloned().collect())
    }
}

#[derive(Default)]
pub struct InMemoryUserRepo {
    pub items: Arc<Mutex<Vec<UserRecord>>>,
}

#[async_trait]
impl UserRepository for InMemoryUserRepo {
    async fn upsert_user(&self, cmd: UpsertUserCmd) -> Result<UserRecord, CoreError> {
        let mut guard = self.items.lock().await;
        let now = Utc::now();
        if let Some(existing) = guard.iter_mut().find(|u| u.oidc_sub == cmd.oidc_sub) {
            existing.email = cmd.email;
            existing.display_name = cmd.display_name;
            existing.role = cmd.role;
            existing.last_login_at = Some(now);
            return Ok(existing.clone());
        }
        let user = UserRecord {
            id: Uuid::new_v4(),
            oidc_sub: cmd.oidc_sub,
            email: cmd.email,
            display_name: cmd.display_name,
            role: cmd.role,
            created_at: now,
            last_login_at: Some(now),
        };
        guard.push(user.clone());
        Ok(user)
    }

    async fn get_user_by_id(&self, id: Uuid) -> Result<Option<UserRecord>, CoreError> {
        let guard = self.items.lock().await;
        Ok(guard.iter().find(|u| u.id == id).cloned())
    }

    async fn get_user_by_sub(&self, oidc_sub: &str) -> Result<Option<UserRecord>, CoreError> {
        let guard = self.items.lock().await;
        Ok(guard.iter().find(|u| u.oidc_sub == oidc_sub).cloned())
    }
}

pub const CSTSERVER_CATALOG_HTML: &str = r#"<!DOCTYPE html>
<html>
<head><link href="/templates/cstserver/assets/css/site.css?2026-11-30 14:40:08" rel="stylesheet"></head>
<body>
<script>var csrfToken = '0123456789abcdef0123456789abcdef01234567';</script>
<section class="datacenter-plan-box-section">
  <div class="row">
    <div class="col-md-4"><a class="product-group" onclick="getProducts('25')"><div class="left"><img src="/templates/cstserver/assets/img/productus.svg"></div><div class="right">Los Angeles Cloud Server（China Optimized VIP）（Limit flow)</div></a></div>
    <div class="col-md-4"><a class="product-group" onclick="getProducts('19')"><div class="left"><img src="/templates/cstserver/assets/img/producthk.svg"></div><div class="right">Hong Kong Cloud Server（China Premium）（Limit flow)</div></a></div>
    <div class="col-md-4"><a class="product-group" onclick="getProducts('26')"><div class="left"><img src="/templates/cstserver/assets/img/productjp.svg"></div><div class="right">Japan Cloud Server（China Premium）（Limit flow)</div></a></div>
    <div class="col-md-4"><a class="product-group" onclick="getProducts('33')"><div class="left"><img src="/templates/cstserver/assets/img/productus.svg"></div><div class="right">Los Angeles Cloud Server（China Premium CN2）（Limit flow)</div></a></div>
    <div class="col-md-4"><a class="product-group" onclick="getProducts('13')"><div class="left"><img src="/templates/cstserver/assets/img/producthk.svg"></div><div class="right">Hong Kong Cloud Server（China Premium）</div></a></div>
    <div class="col-md-4"><a class="product-group" onclick="getProducts('30')"><div class="left"><img src="/templates/cstserver/assets/img/productde.svg"></div><div class="right">Frankfurt Cloud Server（China Premium CN2）（Limit flow)</div></a></div>
    <div class="col-md-4"><a class="product-group" onclick="getProducts('14')"><div class="left"><img src="/templates/cstserver/assets/img/productus.svg"></div><div class="right">Los Angeles Cloud Server（China Optimized VIP）</div></a></div>
  </div>
</section>
</body>
</html>"#;

fn render_card(
    pid: &str,
    name: &str,
    specs: [&str; 6],
    price: &str,
    in_stock: bool,
    avail_badge: &str,
) -> String {
    let btn = if in_stock {
        format!(
            r#"<a class="btn btn-success" target="_blank" href="cart.php?a=add&pid={pid}&mode=console">Order now</a>"#
        )
    } else {
        r##"<a class="btn btn-warning btn-disabled" target="_blank" href="#">Out of Stock</a>"##
            .to_owned()
    };
    format!(
        r#"<li class="server-card" id="{pid}">
  <div class="cpu-icon"><img src="templates/cstserver/assets/img/cloud.svg"></div>
  <div class="product">
    <div class="row">
      <div class="col-md-9">
        <div class="row"><div class="col-md-12"><div><div class="cpu">{name}<div class="availability">{avail_badge}</div></div></div></div></div>
        <div class="row">
          <div class="element-container"><div class="cpu-benchmark element"><strong>{}</strong></div></div>
          <div class="element-container"><div class="cpu-benchmark element"><strong>{}</strong></div></div>
          <div class="element-container"><div class="cpu-benchmark element"><strong>{}</strong></div></div>
          <div class="element-container"><div class="cpu-benchmark element"><strong>{}</strong></div></div>
          <div class="element-container"><div class="cpu-benchmark element"><strong>{}</strong></div></div>
          <div class="element-container"><div class="cpu-benchmark element"><strong>{}</strong></div></div>
        </div>
      </div>
      <div class="col-md-3">
        <div class="price-container">
          <div class="price"><span><b>{price}</b> Monthly</span></div>
          {btn}
        </div>
      </div>
    </div>
  </div>
</li>"#,
        specs[0], specs[1], specs[2], specs[3], specs[4], specs[5]
    )
}

pub fn cstserver_group_fragment(gid: &str) -> Option<String> {
    let cards: Vec<String> = match gid {
        "25" => vec![
            render_card(
                "292",
                "CVM EX LAX1",
                [
                    "1 Cpu",
                    "1GB DDR4 RAM",
                    "30GB SSD",
                    "500GB Traffic",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
                "$ 5.48  USD",
                false,
                "",
            ),
            render_card(
                "276",
                "CVM EX LAX2",
                [
                    "2 Cpu",
                    "2GB DDR4 RAM",
                    "50GB SSD",
                    "1024GB Traffic",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
                "$ 6.73  USD",
                true,
                "",
            ),
            render_card(
                "277",
                "CVM EX LAX4",
                [
                    "2 Cpu",
                    "4GB DDR4 RAM",
                    "70GB SSD",
                    "1536GB Traffic",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
                "$ 13.48  USD",
                true,
                "",
            ),
            render_card(
                "278",
                "CVM EX LAX8",
                [
                    "4 Cpu",
                    "8GB DDR4 RAM",
                    "90GB SSD",
                    "2048GB Traffic",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
                "$ 26.98  USD",
                true,
                "",
            ),
        ],
        "19" => vec![
            render_card(
                "223",
                "CVM EX HKX2",
                [
                    "2 Cpu",
                    "2GB DDR4 RAM",
                    "50GB SSD",
                    "1024GB Traffic",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
                "$ 6.73  USD",
                true,
                "",
            ),
            render_card(
                "291",
                "CVM EX HKX1",
                [
                    "1 Cpu",
                    "1GB DDR4 RAM",
                    "30GB SSD",
                    "500GB Traffic",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
                "$ 5.48  USD",
                false,
                "",
            ),
            render_card(
                "224",
                "CVM EX HKX4",
                [
                    "2 Cpu",
                    "4GB DDR4 RAM",
                    "70GB SSD",
                    "2048GB Traffic",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
                "$ 13.48  USD",
                true,
                "",
            ),
            render_card(
                "225",
                "CVM EX HKX8",
                [
                    "4 Cpu",
                    "8GB DDR4 RAM",
                    "90GB SSD",
                    "3072GB Traffic",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
                "$ 26.98  USD",
                true,
                "",
            ),
        ],
        "26" => vec![
            render_card(
                "309",
                "CVM EX JPX1",
                [
                    "1 Cpu",
                    "1GB DDR4 RAM",
                    "30GB SSD",
                    "500GB Traffic",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
                "$ 5.48  USD",
                false,
                "",
            ),
            render_card(
                "310",
                "CVM EX JPX2",
                [
                    "2 Cpu",
                    "2GB DDR4 RAM",
                    "50GB SSD",
                    "1024GB Traffic",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
                "$ 6.73  USD",
                true,
                "",
            ),
            render_card(
                "311",
                "CVM EX JPX4",
                [
                    "2 Cpu",
                    "4GB DDR4 RAM",
                    "70GB SSD",
                    "2048GB Traffic",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
                "$ 13.48  USD",
                true,
                "",
            ),
            render_card(
                "312",
                "CVM EX JPX8",
                [
                    "4 Cpu",
                    "8GB DDR4 RAM",
                    "90GB SSD",
                    "3072GB Traffic",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
                "$ 26.98  USD",
                true,
                "",
            ),
        ],
        "33" => vec![
            render_card(
                "356",
                "CVM EPYC LACN2 X2",
                [
                    "2 Cpu",
                    "2GB DDR4 RAM",
                    "50GB SSD",
                    "1024GB Traffic",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
                "$ 7.98  USD",
                false,
                "",
            ),
            render_card(
                "357",
                "CVM EPYC LACN2 X4",
                [
                    "2 Cpu",
                    "4GB DDR4 RAM",
                    "70GB SSD",
                    "1536GB Traffic",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
                "$ 15.98  USD",
                true,
                "",
            ),
            render_card(
                "358",
                "CVM EPYC LACN2 X8",
                [
                    "4 Cpu",
                    "8GB DDR4 RAM",
                    "90GB SSD",
                    "2048GB Traffic",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
                "$ 31.98  USD",
                true,
                "",
            ),
        ],
        "13" => vec![
            render_card(
                "154",
                "1H HK KVM CLOUD",
                [
                    "1 Cpu",
                    "1GB DDR4 RAM",
                    "40G+10GB SSD",
                    "5M / Unlimited",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
                "$ 4.98  USD",
                false,
                "",
            ),
            render_card(
                "155",
                "2H HK KVM CLOUD",
                [
                    "2 Cpu",
                    "2GB DDR4 RAM",
                    "40G+20GB SSD",
                    "10M / Unlimited",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
                "$ 6.98  USD",
                true,
                "",
            ),
            render_card(
                "156",
                "4H HK KVM CLOUD",
                [
                    "4 Cpu",
                    "4GB DDR4 RAM",
                    "40G+40GB SSD",
                    "15M / Unlimited",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
                "$ 12.98  USD",
                true,
                "",
            ),
            render_card(
                "157",
                "6H HK KVM CLOUD",
                [
                    "6 Cpu",
                    "6GB DDR4 RAM",
                    "40G+60GB SSD",
                    "20M / Unlimited",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
                "$ 19.98  USD",
                true,
                "",
            ),
            render_card(
                "158",
                "8H HK KVM CLOUD",
                [
                    "8 Cpu",
                    "8GB DDR4 RAM",
                    "40G+80GB SSD",
                    "25M / Unlimited",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
                "$ 29.98  USD",
                true,
                "",
            ),
        ],
        "30" => vec![
            render_card(
                "336",
                "CVM EX DEX1",
                [
                    "1 Cpu",
                    "1GB DDR4 RAM",
                    "30GB SSD",
                    "500GB Traffic",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
                "$ 5.48  USD",
                true,
                "",
            ),
            render_card(
                "337",
                "CVM EX DEX2",
                [
                    "2 Cpu",
                    "2GB DDR4 RAM",
                    "50GB SSD",
                    "1024GB Traffic",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
                "$ 6.73  USD",
                true,
                "",
            ),
            render_card(
                "338",
                "CVM EX DEX4",
                [
                    "2 Cpu",
                    "4GB DDR4 RAM",
                    "70GB SSD",
                    "1536GB Traffic",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
                "$ 13.48  USD",
                true,
                "",
            ),
            render_card(
                "339",
                "CVM EX DEX8",
                [
                    "4 Cpu",
                    "8GB DDR4 RAM",
                    "90GB SSD",
                    "2048GB Traffic",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
                "$ 26.98  USD",
                true,
                "",
            ),
        ],
        "14" => vec![
            render_card(
                "159",
                "1H US KVM CLOUD",
                [
                    "1 Cpu",
                    "1GB DDR4 RAM",
                    "40G+10GB SSD",
                    "10M / Unlimited",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
                "$ 4.98  USD",
                true,
                "",
            ),
            render_card(
                "160",
                "2H US KVM CLOUD",
                [
                    "2 Cpu",
                    "2GB DDR4 RAM",
                    "40G+20GB SSD",
                    "20M / Unlimited",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
                "$ 6.98  USD",
                true,
                "",
            ),
            render_card(
                "161",
                "4H US KVM CLOUD",
                [
                    "4 Cpu",
                    "4GB DDR4 RAM",
                    "40G+40GB SSD",
                    "30M / Unlimited",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
                "$ 12.98  USD",
                true,
                "",
            ),
            render_card(
                "162",
                "6H US KVM CLOUD",
                [
                    "6 Cpu",
                    "6GB DDR4 RAM",
                    "40G+60GB SSD",
                    "40M / Unlimited",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
                "$ 19.98  USD",
                true,
                "",
            ),
            render_card(
                "163",
                "8H US KVM CLOUD",
                [
                    "8 Cpu",
                    "8GB DDR4 RAM",
                    "40G+80GB SSD",
                    "50M / Unlimited",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
                "$ 29.98  USD",
                true,
                "",
            ),
        ],
        _ => return None,
    };
    Some(cards.join("\n"))
}
