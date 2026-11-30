//! Vendor adapter registry and factory module.

pub mod cstserver;

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use crate::error::CoreError;
use crate::traits::VendorAdapter;

use self::cstserver::{CstServerAdapter, CstServerConfig};

/// Central registry mapping `vendor_slug` to registered `VendorAdapter` implementations.
#[derive(Default, Clone)]
pub struct VendorRegistry {
    adapters: HashMap<String, Arc<dyn VendorAdapter>>,
}

impl fmt::Debug for VendorRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VendorRegistry")
            .field("vendor_slugs", &self.list_slugs())
            .finish()
    }
}

impl VendorRegistry {
    /// Creates an empty `VendorRegistry`.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Factory constructor pre-registering `CstServerAdapter`.
    #[must_use]
    pub fn with_cstserver(http: reqwest::Client, config: CstServerConfig) -> Self {
        let mut registry = Self::new();
        registry.register(Arc::new(CstServerAdapter::new(http, config)));
        registry
    }

    /// Registers a vendor adapter under its `vendor_slug`.
    pub fn register(&mut self, adapter: Arc<dyn VendorAdapter>) {
        self.adapters
            .insert(adapter.vendor_slug().to_owned(), adapter);
    }

    /// Looks up an adapter by `vendor_slug`.
    #[must_use]
    pub fn get(&self, vendor_slug: &str) -> Option<Arc<dyn VendorAdapter>> {
        self.adapters.get(vendor_slug).cloned()
    }

    /// Resolves an adapter by `vendor_slug`, returning `CoreError::NotFound` if absent.
    pub fn resolve(&self, vendor_slug: &str) -> Result<Arc<dyn VendorAdapter>, CoreError> {
        self.get(vendor_slug).ok_or_else(|| {
            CoreError::NotFound(format!("no vendor adapter registered for '{vendor_slug}'"))
        })
    }

    /// Lists all registered vendor slugs in sorted order.
    #[must_use]
    pub fn list_slugs(&self) -> Vec<String> {
        let mut slugs: Vec<String> = self.adapters.keys().cloned().collect();
        slugs.sort();
        slugs
    }
}
