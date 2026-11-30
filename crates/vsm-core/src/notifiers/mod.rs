//! Notification strategy registry, alert renderer, and channel extension slots.

pub mod render;
pub mod smtp;

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;

use crate::domain::{NotificationChannelType, RenderedAlert};
use crate::error::CoreError;
use crate::traits::NotificationStrategy;

pub use render::{escape_html, format_cents, render_alert, AlertContext};

/// Registry mapping `NotificationChannelType` to strategy implementations.
#[derive(Default)]
pub struct NotifierRegistry {
    strategies: HashMap<NotificationChannelType, Arc<dyn NotificationStrategy>>,
}

impl NotifierRegistry {
    /// Creates an empty `NotifierRegistry`.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a notification strategy under its `channel_type`.
    pub fn register(&mut self, strategy: Arc<dyn NotificationStrategy>) {
        self.strategies.insert(strategy.channel_type(), strategy);
    }

    /// Looks up a strategy by channel type.
    #[must_use]
    pub fn get(
        &self,
        channel_type: NotificationChannelType,
    ) -> Option<Arc<dyn NotificationStrategy>> {
        self.strategies.get(&channel_type).cloned()
    }

    /// Dispatches an alert using the strategy registered for `channel_type`.
    pub async fn send(
        &self,
        channel_type: NotificationChannelType,
        channel_config_json: &serde_json::Value,
        alert: &RenderedAlert,
    ) -> Result<(), CoreError> {
        let strategy = self.get(channel_type).ok_or_else(|| {
            CoreError::NotFound(format!(
                "no notification strategy registered for channel '{channel_type}'"
            ))
        })?;
        strategy.send(channel_config_json, alert).await
    }
}

/// Extension slot for future Telegram Bot notifications.
#[derive(Debug, Default, Clone, Copy)]
pub struct TelegramNotifierStub;

#[async_trait]
impl NotificationStrategy for TelegramNotifierStub {
    fn channel_type(&self) -> NotificationChannelType {
        NotificationChannelType::Telegram
    }

    async fn send(
        &self,
        _channel_config_json: &serde_json::Value,
        _alert: &RenderedAlert,
    ) -> Result<(), CoreError> {
        Err(CoreError::InvalidConfig(
            "Telegram notification strategy is not yet implemented".to_owned(),
        ))
    }
}

/// Extension slot for future generic Webhook notifications.
#[derive(Debug, Default, Clone, Copy)]
pub struct WebhookNotifierStub;

#[async_trait]
impl NotificationStrategy for WebhookNotifierStub {
    fn channel_type(&self) -> NotificationChannelType {
        NotificationChannelType::Webhook
    }

    async fn send(
        &self,
        _channel_config_json: &serde_json::Value,
        _alert: &RenderedAlert,
    ) -> Result<(), CoreError> {
        Err(CoreError::InvalidConfig(
            "Webhook notification strategy is not yet implemented".to_owned(),
        ))
    }
}
