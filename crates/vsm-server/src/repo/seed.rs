//! Idempotent catalog seeder for CSTServer's 7 Cloud Server groups and 29 plans.

use vsm_core::constants::{
    DEFAULT_POLL_INTERVAL_SECS, DEFAULT_PRICE_COOLDOWN_SECS, DEFAULT_RESTOCK_COOLDOWN_SECS,
};
use vsm_core::domain::{RouteType, UpsertGroupCmd, UpsertTargetCmd};
use vsm_core::error::CoreError;
use vsm_core::traits::{GroupRepository, TargetRepository};

pub const CSTSERVER_VENDOR_SLUG: &str = "cstserver";
pub const CSTSERVER_STORE_URL: &str = "https://cstserver.com/store.php?c=cloud";

/// Summary returned after running [`seed_cstserver_catalog`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeedSummary {
    pub groups_seeded: usize,
    pub targets_seeded: usize,
}

struct GroupSeedSpec {
    external_gid: &'static str,
    name: &'static str,
    icon_url: &'static str,
    region_code: &'static str,
    china_optimized: bool,
    route_types: &'static [RouteType],
    plans: &'static [PlanSeedSpec],
}

struct PlanSeedSpec {
    external_pid: &'static str,
    name: &'static str,
    specs: &'static [&'static str],
}

const CSTSERVER_GROUPS: &[GroupSeedSpec] = &[
    GroupSeedSpec {
        external_gid: "25",
        name: "Los Angeles Cloud Server（China Optimized VIP）（Limit flow)",
        icon_url: "https://cstserver.com/templates/cstserver/assets/img/productus.svg",
        region_code: "us-lax",
        china_optimized: true,
        route_types: &[RouteType::ChinaOptimizedVip],
        plans: &[
            PlanSeedSpec {
                external_pid: "292",
                name: "CVM EX LAX1",
                specs: &[
                    "1 Cpu",
                    "1GB DDR4 RAM",
                    "30GB SSD",
                    "500GB Traffic",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
            },
            PlanSeedSpec {
                external_pid: "276",
                name: "CVM EX LAX2",
                specs: &[
                    "2 Cpu",
                    "2GB DDR4 RAM",
                    "50GB SSD",
                    "1024GB Traffic",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
            },
            PlanSeedSpec {
                external_pid: "277",
                name: "CVM EX LAX4",
                specs: &[
                    "2 Cpu",
                    "4GB DDR4 RAM",
                    "70GB SSD",
                    "1536GB Traffic",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
            },
            PlanSeedSpec {
                external_pid: "278",
                name: "CVM EX LAX8",
                specs: &[
                    "4 Cpu",
                    "8GB DDR4 RAM",
                    "90GB SSD",
                    "2048GB Traffic",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
            },
        ],
    },
    GroupSeedSpec {
        external_gid: "19",
        name: "Hong Kong Cloud Server（China Premium）（Limit flow)",
        icon_url: "https://cstserver.com/templates/cstserver/assets/img/producthk.svg",
        region_code: "hk-hkg",
        china_optimized: true,
        route_types: &[RouteType::ChinaPremium],
        plans: &[
            PlanSeedSpec {
                external_pid: "223",
                name: "CVM EX HKX2",
                specs: &[
                    "2 Cpu",
                    "2GB DDR4 RAM",
                    "50GB SSD",
                    "1024GB Traffic",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
            },
            PlanSeedSpec {
                external_pid: "291",
                name: "CVM EX HKX1",
                specs: &[
                    "1 Cpu",
                    "1GB DDR4 RAM",
                    "30GB SSD",
                    "500GB Traffic",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
            },
            PlanSeedSpec {
                external_pid: "224",
                name: "CVM EX HKX4",
                specs: &[
                    "2 Cpu",
                    "4GB DDR4 RAM",
                    "70GB SSD",
                    "2048GB Traffic",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
            },
            PlanSeedSpec {
                external_pid: "225",
                name: "CVM EX HKX8",
                specs: &[
                    "4 Cpu",
                    "8GB DDR4 RAM",
                    "90GB SSD",
                    "3072GB Traffic",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
            },
        ],
    },
    GroupSeedSpec {
        external_gid: "26",
        name: "Japan Cloud Server（China Premium）（Limit flow)",
        icon_url: "https://cstserver.com/templates/cstserver/assets/img/productjp.svg",
        region_code: "jp-tyo",
        china_optimized: true,
        route_types: &[RouteType::ChinaPremium],
        plans: &[
            PlanSeedSpec {
                external_pid: "309",
                name: "CVM EX JPX1",
                specs: &[
                    "1 Cpu",
                    "1GB DDR4 RAM",
                    "30GB SSD",
                    "500GB Traffic",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
            },
            PlanSeedSpec {
                external_pid: "310",
                name: "CVM EX JPX2",
                specs: &[
                    "2 Cpu",
                    "2GB DDR4 RAM",
                    "50GB SSD",
                    "1024GB Traffic",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
            },
            PlanSeedSpec {
                external_pid: "311",
                name: "CVM EX JPX4",
                specs: &[
                    "2 Cpu",
                    "4GB DDR4 RAM",
                    "70GB SSD",
                    "2048GB Traffic",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
            },
            PlanSeedSpec {
                external_pid: "312",
                name: "CVM EX JPX8",
                specs: &[
                    "4 Cpu",
                    "8GB DDR4 RAM",
                    "90GB SSD",
                    "3072GB Traffic",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
            },
        ],
    },
    GroupSeedSpec {
        external_gid: "33",
        name: "Los Angeles Cloud Server（China Premium CN2）（Limit flow)",
        icon_url: "https://cstserver.com/templates/cstserver/assets/img/productus.svg",
        region_code: "us-lax",
        china_optimized: true,
        route_types: &[RouteType::ChinaPremiumCn2, RouteType::Cn2Gia],
        plans: &[
            PlanSeedSpec {
                external_pid: "356",
                name: "CVM EPYC LACN2 X2",
                specs: &[
                    "2 Cpu",
                    "2GB DDR4 RAM",
                    "50GB SSD",
                    "1024GB Traffic",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
            },
            PlanSeedSpec {
                external_pid: "357",
                name: "CVM EPYC LACN2 X4",
                specs: &[
                    "2 Cpu",
                    "4GB DDR4 RAM",
                    "70GB SSD",
                    "1536GB Traffic",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
            },
            PlanSeedSpec {
                external_pid: "358",
                name: "CVM EPYC LACN2 X8",
                specs: &[
                    "4 Cpu",
                    "8GB DDR4 RAM",
                    "90GB SSD",
                    "2048GB Traffic",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
            },
        ],
    },
    GroupSeedSpec {
        external_gid: "13",
        name: "Hong Kong Cloud Server（China Premium）",
        icon_url: "https://cstserver.com/templates/cstserver/assets/img/producthk.svg",
        region_code: "hk-hkg",
        china_optimized: true,
        route_types: &[RouteType::ChinaPremium],
        plans: &[
            PlanSeedSpec {
                external_pid: "154",
                name: "1H HK KVM CLOUD",
                specs: &[
                    "1 Cpu",
                    "1GB DDR4 RAM",
                    "40G+10GB SSD",
                    "5M / Unlimited",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
            },
            PlanSeedSpec {
                external_pid: "155",
                name: "2H HK KVM CLOUD",
                specs: &[
                    "2 Cpu",
                    "2GB DDR4 RAM",
                    "40G+20GB SSD",
                    "10M / Unlimited",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
            },
            PlanSeedSpec {
                external_pid: "156",
                name: "4H HK KVM CLOUD",
                specs: &[
                    "4 Cpu",
                    "4GB DDR4 RAM",
                    "40G+40GB SSD",
                    "15M / Unlimited",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
            },
            PlanSeedSpec {
                external_pid: "157",
                name: "6H HK KVM CLOUD",
                specs: &[
                    "6 Cpu",
                    "6GB DDR4 RAM",
                    "40G+60GB SSD",
                    "20M / Unlimited",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
            },
            PlanSeedSpec {
                external_pid: "158",
                name: "8H HK KVM CLOUD",
                specs: &[
                    "8 Cpu",
                    "8GB DDR4 RAM",
                    "40G+80GB SSD",
                    "25M / Unlimited",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
            },
        ],
    },
    GroupSeedSpec {
        external_gid: "30",
        name: "Frankfurt Cloud Server（China Premium CN2）（Limit flow)",
        icon_url: "https://cstserver.com/templates/cstserver/assets/img/productde.svg",
        region_code: "de-fra",
        china_optimized: true,
        route_types: &[RouteType::ChinaPremiumCn2, RouteType::Cn2Gia],
        plans: &[
            PlanSeedSpec {
                external_pid: "336",
                name: "CVM EX DEX1",
                specs: &[
                    "1 Cpu",
                    "1GB DDR4 RAM",
                    "30GB SSD",
                    "500GB Traffic",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
            },
            PlanSeedSpec {
                external_pid: "337",
                name: "CVM EX DEX2",
                specs: &[
                    "2 Cpu",
                    "2GB DDR4 RAM",
                    "50GB SSD",
                    "1024GB Traffic",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
            },
            PlanSeedSpec {
                external_pid: "338",
                name: "CVM EX DEX4",
                specs: &[
                    "2 Cpu",
                    "4GB DDR4 RAM",
                    "70GB SSD",
                    "1536GB Traffic",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
            },
            PlanSeedSpec {
                external_pid: "339",
                name: "CVM EX DEX8",
                specs: &[
                    "4 Cpu",
                    "8GB DDR4 RAM",
                    "90GB SSD",
                    "2048GB Traffic",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
            },
        ],
    },
    GroupSeedSpec {
        external_gid: "14",
        name: "Los Angeles Cloud Server（China Optimized VIP）",
        icon_url: "https://cstserver.com/templates/cstserver/assets/img/productus.svg",
        region_code: "us-lax",
        china_optimized: true,
        route_types: &[RouteType::ChinaOptimizedVip],
        plans: &[
            PlanSeedSpec {
                external_pid: "159",
                name: "1H US KVM CLOUD",
                specs: &[
                    "1 Cpu",
                    "1GB DDR4 RAM",
                    "40G+10GB SSD",
                    "10M / Unlimited",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
            },
            PlanSeedSpec {
                external_pid: "160",
                name: "2H US KVM CLOUD",
                specs: &[
                    "2 Cpu",
                    "2GB DDR4 RAM",
                    "40G+20GB SSD",
                    "20M / Unlimited",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
            },
            PlanSeedSpec {
                external_pid: "161",
                name: "4H US KVM CLOUD",
                specs: &[
                    "4 Cpu",
                    "4GB DDR4 RAM",
                    "40G+40GB SSD",
                    "30M / Unlimited",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
            },
            PlanSeedSpec {
                external_pid: "162",
                name: "6H US KVM CLOUD",
                specs: &[
                    "6 Cpu",
                    "6GB DDR4 RAM",
                    "40G+60GB SSD",
                    "40M / Unlimited",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
            },
            PlanSeedSpec {
                external_pid: "163",
                name: "8H US KVM CLOUD",
                specs: &[
                    "8 Cpu",
                    "8GB DDR4 RAM",
                    "40G+80GB SSD",
                    "50M / Unlimited",
                    "1 IPs",
                    "10Gbps DDoS Protection",
                ],
            },
        ],
    },
];

/// Formats the canonical CSTServer cart add URL for a plan ID.
#[must_use]
pub fn cstserver_order_url(pid: &str) -> String {
    format!("https://cstserver.com/cart.php?a=add&pid={pid}&mode=console")
}

/// Idempotently seeds CSTServer's 7 Cloud Server groups and 29 plans while preserving
/// user-edited fields on subsequent restarts.
pub async fn seed_cstserver_catalog(
    groups_repo: &dyn GroupRepository,
    targets_repo: &dyn TargetRepository,
) -> Result<SeedSummary, CoreError> {
    let poll_interval_secs = i32::try_from(DEFAULT_POLL_INTERVAL_SECS).unwrap_or(60);
    seed_cstserver_catalog_with_options(
        groups_repo,
        targets_repo,
        poll_interval_secs,
        DEFAULT_RESTOCK_COOLDOWN_SECS,
        DEFAULT_PRICE_COOLDOWN_SECS,
    )
    .await
}

/// Idempotently seeds CSTServer's 7 Cloud Server groups and 29 plans with configured
/// default poll interval and alert cooldowns.
pub async fn seed_cstserver_catalog_with_options(
    groups_repo: &dyn GroupRepository,
    targets_repo: &dyn TargetRepository,
    poll_interval_secs: i32,
    restock_cooldown_secs: i32,
    price_cooldown_secs: i32,
) -> Result<SeedSummary, CoreError> {
    let poll_interval_secs = poll_interval_secs.max(1);
    let restock_cooldown_secs = restock_cooldown_secs.max(0);
    let price_cooldown_secs = price_cooldown_secs.max(0);
    let mut groups_seeded = 0usize;
    let mut targets_seeded = 0usize;

    for group_spec in CSTSERVER_GROUPS {
        let group = groups_repo
            .upsert_group(UpsertGroupCmd {
                vendor_slug: CSTSERVER_VENDOR_SLUG.to_owned(),
                external_gid: group_spec.external_gid.to_owned(),
                name: group_spec.name.to_owned(),
                icon_url: Some(group_spec.icon_url.to_owned()),
                region_code: group_spec.region_code.to_owned(),
                china_optimized: group_spec.china_optimized,
                route_types: group_spec.route_types.to_vec(),
                poll_interval_secs,
            })
            .await?;
        groups_seeded += 1;

        for plan in group_spec.plans {
            targets_repo
                .upsert_target(UpsertTargetCmd {
                    group_id: group.id,
                    vendor_slug: CSTSERVER_VENDOR_SLUG.to_owned(),
                    external_gid: group_spec.external_gid.to_owned(),
                    external_pid: plan.external_pid.to_owned(),
                    name: plan.name.to_owned(),
                    specs: plan.specs.iter().map(|s| (*s).to_owned()).collect(),
                    region_code: group_spec.region_code.to_owned(),
                    china_optimized: group_spec.china_optimized,
                    route_types: group_spec.route_types.to_vec(),
                    order_url: cstserver_order_url(plan.external_pid),
                    store_url: CSTSERVER_STORE_URL.to_owned(),
                    restock_cooldown_secs: Some(restock_cooldown_secs),
                    price_cooldown_secs: Some(price_cooldown_secs),
                })
                .await?;
            targets_seeded += 1;
        }
    }

    Ok(SeedSummary {
        groups_seeded,
        targets_seeded,
    })
}

#[cfg(test)]
mod tests {
    use vsm_core::domain::{TargetFilterQuery, UpdateTargetCmd};

    use super::*;
    use crate::repo::in_memory::InMemoryRepositoryStore;

    #[tokio::test]
    async fn seed_cstserver_catalog_is_idempotent_and_preserves_user_edits() {
        let store = InMemoryRepositoryStore::new();
        let first = seed_cstserver_catalog(&store, &store).await.unwrap();
        assert_eq!(first.groups_seeded, 7);
        assert_eq!(first.targets_seeded, 29);

        let all_groups = store.list_groups(Some("cstserver")).await.unwrap();
        assert_eq!(all_groups.len(), 7);
        let all_targets = store
            .list_targets(&TargetFilterQuery::default())
            .await
            .unwrap();
        assert_eq!(all_targets.len(), 29);

        let lacn2_x2 = all_targets
            .iter()
            .find(|t| t.external_pid == "356")
            .unwrap();
        assert_eq!(lacn2_x2.name, "CVM EPYC LACN2 X2");
        assert_eq!(lacn2_x2.external_gid, "33");
        assert_eq!(
            lacn2_x2.order_url,
            "https://cstserver.com/cart.php?a=add&pid=356&mode=console"
        );
        assert_eq!(lacn2_x2.store_url, CSTSERVER_STORE_URL);
        assert!(!lacn2_x2.restock_alert_enabled);
        assert!(!lacn2_x2.price_alert_enabled);

        // Simulate user edits on target 356
        store
            .update_target_user_fields(
                lacn2_x2.id,
                UpdateTargetCmd {
                    custom_tags: Some(vec!["priority".to_owned(), "cn2".to_owned()]),
                    restock_alert_enabled: Some(true),
                    price_alert_enabled: Some(true),
                    target_price_cents: Some(Some(699)),
                    custom_order_url: Some(Some("https://example.com/custom-cart".to_owned())),
                    ..UpdateTargetCmd::default()
                },
            )
            .await
            .unwrap();

        // Second seed run must not duplicate or overwrite user edits
        let second = seed_cstserver_catalog(&store, &store).await.unwrap();
        assert_eq!(second.groups_seeded, 7);
        assert_eq!(second.targets_seeded, 29);

        assert_eq!(store.list_groups(None).await.unwrap().len(), 7);
        assert_eq!(
            store
                .list_targets(&TargetFilterQuery::default())
                .await
                .unwrap()
                .len(),
            29
        );

        let reloaded = store.get_target_by_id(lacn2_x2.id).await.unwrap().unwrap();
        assert_eq!(reloaded.custom_tags, vec!["priority", "cn2"]);
        assert!(reloaded.restock_alert_enabled);
        assert!(reloaded.price_alert_enabled);
        assert_eq!(reloaded.target_price_cents, Some(699));
        assert_eq!(
            reloaded.custom_order_url.as_deref(),
            Some("https://example.com/custom-cart")
        );
    }
}
