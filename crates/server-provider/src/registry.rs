//! Which adapter runs each provider instance: an instance reaches the adapter of its driver.
//! `tern-server` composes the rows, one for each driver tern runs; an instance of any other
//! driver reaches an adapter whose every operation says tern does not run it ([`Unsupported`]).

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::Value;

use crate::adapter::{Answer, ProviderAdapter, SessionRuntime};
use crate::error::AdapterError;

/// The instance-to-adapter registry.
#[derive(Default)]
pub struct Registry {
    rows: HashMap<String, Arc<dyn ProviderAdapter>>,
}

impl Registry {
    /// A registry with no rows.
    pub fn new() -> Self {
        Self::default()
    }

    /// Routes the driver's instances to `adapter`.
    pub fn route(mut self, driver: &str, adapter: Arc<dyn ProviderAdapter>) -> Self {
        self.rows.insert(driver.to_owned(), adapter);
        self
    }

    /// Whether an adapter runs the instances of `driver`.
    pub fn runs(&self, driver: &str) -> bool {
        self.rows.contains_key(driver)
    }

    /// The adapter of an instance of `driver`; for a driver tern does not run, or an instance
    /// whose driver is not known, one that refuses everything.
    pub fn adapter(&self, driver: Option<&str>) -> Arc<dyn ProviderAdapter> {
        match driver.and_then(|driver| self.rows.get(driver)) {
            Some(adapter) => adapter.clone(),
            None => Arc::new(Unsupported(driver.map(str::to_owned))),
        }
    }
}

/// The adapter of a driver tern does not run, such as one upstream has and tern dropped: every
/// operation fails with that.
pub struct Unsupported(Option<String>);

/// [`Unsupported`]'s [`ProviderAdapter::name`].
pub const UNSUPPORTED: &str = "unsupported";

impl Unsupported {
    /// What every operation fails with.
    pub fn error(&self) -> AdapterError {
        AdapterError::Unavailable(unsupported(self.0.as_deref()))
    }
}

/// What a person reads when a thread's provider is one tern does not run: `driver`, or an
/// instance the settings give no driver.
pub fn unsupported(driver: Option<&str>) -> String {
    match driver {
        Some(driver) => format!(
            "tern does not run the {driver} provider. Choose another provider for this thread."
        ),
        None => {
            "The settings do not say which provider runs this thread's instance. Choose another provider for this thread.".to_owned()
        }
    }
}

impl ProviderAdapter for Unsupported {
    fn name(&self) -> &'static str {
        UNSUPPORTED
    }

    fn capabilities(&self, _: &str) -> Answer {
        let error = self.error();
        Box::pin(async { Err(error) })
    }

    fn plan_selection_transition(&self, _: &str, _: Value) -> Answer {
        let error = self.error();
        Box::pin(async { Err(error) })
    }

    fn open_session(&self, _: &str, _: Value) -> Answer<Arc<dyn SessionRuntime>> {
        let error = self.error();
        Box::pin(async { Err(error) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Named(&'static str);

    impl ProviderAdapter for Named {
        fn name(&self) -> &'static str {
            self.0
        }
        fn capabilities(&self, _: &str) -> Answer {
            Box::pin(async { Ok(Value::Null) })
        }
        fn plan_selection_transition(&self, _: &str, _: Value) -> Answer {
            Box::pin(async { Ok(Value::Null) })
        }
        fn open_session(&self, _: &str, _: Value) -> Answer<Arc<dyn SessionRuntime>> {
            Box::pin(async { Err(AdapterError::Closed) })
        }
    }

    #[tokio::test]
    async fn a_driver_without_a_row_is_refused_with_its_name() {
        let registry = Registry::new().route("codex", Arc::new(Named("codex")));
        assert_eq!(registry.adapter(Some("codex")).name(), "codex");
        assert!(registry.runs("codex"));
        assert!(!registry.runs("cursor"));
        let cursor = registry.adapter(Some("cursor"));
        assert_eq!(cursor.name(), UNSUPPORTED);
        let Err(error) = cursor.open_session("cursor", Value::Null).await else {
            panic!("a dropped driver's session opened");
        };
        assert_eq!(
            error.to_string(),
            "tern does not run the cursor provider. Choose another provider for this thread."
        );
        assert!(registry.adapter(None).capabilities("x").await.is_err());
    }
}
