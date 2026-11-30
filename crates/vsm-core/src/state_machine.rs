//! Pure-function stock and price state transition engine.

use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::constants::FAULT_ALERT_CONSECUTIVE_FAILURES;
use crate::domain::{
    MonitorTarget, NewPriceHistoryEntry, NewStockEvent, ParsedProduct, StockStatus,
};

/// Side-effect actions emitted by `StateTransitionEngine`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransitionAction {
    AppendPriceHistory(NewPriceHistoryEntry),
    AppendStockEvent(NewStockEvent),
    EmitRestockAlert {
        target_id: Uuid,
    },
    EmitRestockCooldownSuppressed {
        target_id: Uuid,
        cooldown_secs: i32,
    },
    EmitPriceDropAlert {
        target_id: Uuid,
        previous_cents: i64,
        current_cents: i64,
    },
    EmitFaultAlert {
        target_id: Uuid,
        consecutive_failures: i32,
        error: String,
    },
    EmitRecovery {
        target_id: Uuid,
    },
}

/// Converged target state and emitted side-effect actions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransitionOutput {
    pub next_target: MonitorTarget,
    pub actions: Vec<TransitionAction>,
}

/// Pure state transition evaluator for stock edges, price drops, and fault counters.
pub struct StateTransitionEngine;

impl StateTransitionEngine {
    /// Evaluates a fresh `ParsedProduct` observation against `prev`.
    #[must_use]
    pub fn evaluate(
        prev: &MonitorTarget,
        observed: &ParsedProduct,
        now: DateTime<Utc>,
    ) -> TransitionOutput {
        Self::evaluate_with_fault_threshold(prev, observed, now, FAULT_ALERT_CONSECUTIVE_FAILURES)
    }

    /// Evaluates a fresh `ParsedProduct` observation against `prev` with an explicit fault threshold.
    #[must_use]
    pub fn evaluate_with_fault_threshold(
        prev: &MonitorTarget,
        observed: &ParsedProduct,
        now: DateTime<Utc>,
        fault_alert_threshold: i32,
    ) -> TransitionOutput {
        let mut next = prev.clone();
        next.last_seen_at = Some(now);
        next.updated_at = now;
        next.consecutive_failures = 0;

        // Sync upstream catalog metadata while preserving admin-edited tags/routes/overrides.
        next.name = observed.name.clone();
        next.specs = observed.specs.clone();
        next.order_url = observed.order_url.clone();
        next.store_url = observed.store_url.clone();

        let mut actions = Vec::new();
        let threshold = fault_alert_threshold.max(1);

        if prev.consecutive_failures >= threshold {
            actions.push(TransitionAction::EmitRecovery { target_id: prev.id });
        }

        if prev.stock_status != observed.stock_status {
            actions.push(TransitionAction::AppendStockEvent(NewStockEvent {
                target_id: prev.id,
                from_status: prev.stock_status,
                to_status: observed.stock_status,
                reason: Some("observed state transition".to_owned()),
                recorded_at: now,
            }));
            next.stock_status = observed.stock_status;
            next.last_stock_changed_at = Some(now);

            if prev.stock_status == StockStatus::OutOfStock
                && observed.stock_status == StockStatus::InStock
                && prev.restock_alert_enabled
            {
                let cooldown_secs = i64::from(prev.restock_cooldown_secs.max(0));
                let cooldown_elapsed = prev
                    .last_restock_alert_at
                    .is_none_or(|at| (now - at).num_seconds() >= cooldown_secs);
                if cooldown_elapsed {
                    actions.push(TransitionAction::EmitRestockAlert { target_id: prev.id });
                    next.last_restock_alert_at = Some(now);
                } else {
                    actions.push(TransitionAction::EmitRestockCooldownSuppressed {
                        target_id: prev.id,
                        cooldown_secs: prev.restock_cooldown_secs.max(0),
                    });
                }
            }
        }

        let obs = observed.price_amount_cents;
        next.lowest_price_amount_cents = Some(
            prev.lowest_price_amount_cents
                .map_or(obs, |low| low.min(obs)),
        );
        next.highest_price_amount_cents = Some(
            prev.highest_price_amount_cents
                .map_or(obs, |high| high.max(obs)),
        );

        if prev.price_amount_cents != Some(obs) {
            actions.push(TransitionAction::AppendPriceHistory(NewPriceHistoryEntry {
                target_id: prev.id,
                price_amount_cents: obs,
                price_currency: observed.price_currency.clone(),
                billing_cycle: observed.billing_cycle.clone(),
                price_display: observed.price_display.clone(),
                recorded_at: now,
            }));
            next.previous_price_amount_cents = prev.price_amount_cents;
            next.price_amount_cents = Some(obs);
            next.price_currency = observed.price_currency.clone();
            next.billing_cycle = observed.billing_cycle.clone();
            next.price_display = observed.price_display.clone();
        }

        if prev.stock_status != StockStatus::Unknown && prev.price_alert_enabled {
            if let Some(prev_cents) = prev.price_amount_cents {
                let price_dropped = obs < prev_cents;
                let hit_target = prev.target_price_cents.is_some_and(|target| {
                    obs <= target && (prev_cents > target || prev.last_price_alert_at.is_none())
                });
                if price_dropped || hit_target {
                    let cooldown_secs = i64::from(prev.price_cooldown_secs.max(0));
                    let cooldown_elapsed = prev
                        .last_price_alert_at
                        .is_none_or(|at| (now - at).num_seconds() >= cooldown_secs);
                    if cooldown_elapsed {
                        actions.push(TransitionAction::EmitPriceDropAlert {
                            target_id: prev.id,
                            previous_cents: prev_cents,
                            current_cents: obs,
                        });
                        next.last_price_alert_at = Some(now);
                    }
                }
            }
        }

        TransitionOutput {
            next_target: next,
            actions,
        }
    }

    /// Evaluates a group probe failure against `prev`.
    /// Emits `EmitFaultAlert` once when crossing `FAULT_ALERT_CONSECUTIVE_FAILURES` (`5`).
    #[must_use]
    pub fn evaluate_failure(
        prev: &MonitorTarget,
        err_msg: &str,
        now: DateTime<Utc>,
    ) -> TransitionOutput {
        Self::evaluate_failure_with_threshold(prev, err_msg, now, FAULT_ALERT_CONSECUTIVE_FAILURES)
    }

    /// Evaluates a group probe failure against `prev` with an explicit consecutive failure threshold.
    #[must_use]
    pub fn evaluate_failure_with_threshold(
        prev: &MonitorTarget,
        err_msg: &str,
        now: DateTime<Utc>,
        fault_alert_threshold: i32,
    ) -> TransitionOutput {
        let mut next = prev.clone();
        next.consecutive_failures = prev.consecutive_failures.saturating_add(1);
        next.updated_at = now;

        let mut actions = Vec::new();
        let threshold = fault_alert_threshold.max(1);
        if prev.consecutive_failures < threshold && next.consecutive_failures >= threshold {
            actions.push(TransitionAction::EmitFaultAlert {
                target_id: prev.id,
                consecutive_failures: next.consecutive_failures,
                error: err_msg.to_owned(),
            });
            next.last_fault_alert_at = Some(now);
        }

        TransitionOutput {
            next_target: next,
            actions,
        }
    }
}
