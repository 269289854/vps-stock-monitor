//! Core domain models, error types, URL/SSRF guard, repository & strategy traits,
//! and extensible monitoring engine modules for `vps-stock-monitor`.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod adapter;
pub mod cache;
pub mod constants;
pub mod crypto;
pub mod decorators;
pub mod domain;
pub mod error;
pub mod events;
pub mod notifiers;
pub mod pipeline;
pub mod polling;
pub mod state_machine;
pub mod traits;
pub mod url_guard;

pub use cache::{InMemoryWriteBehindStore, RedisWriteBehindStore};
pub use domain::{FlushStatusRecord, TargetFilter, TargetFilterQuery, WriteBehindBatch};
pub use traits::WriteBehindStore;
