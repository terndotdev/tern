//! The settings request owns the entire removal. Keep authentication and
//! session admission closed until the signed-out profile has been retired.

use super::{AuthService, SetupError};
use crate::drivers::antigravity::AntigravityInstance;
use serde_json::Value;
use std::sync::Arc;

impl AuthService {
    pub async fn remove_google(&self, id: &str, expected: Value) -> Result<Value, Value> {
        let _changing = self.changes.lock().await;
        let changed = || {
            SetupError::new(
                id,
                "remove",
                "The Google account changed. Check its settings and try again.",
            )
            .to_value()
        };
        let (_, entry, instance) = self
            .registry
            .live()
            .into_iter()
            .find(|(key, _, _)| key == id)
            .ok_or_else(changed)?;
        let host = self.registry.host();
        if !instance
            .as_any()
            .downcast_ref::<AntigravityInstance>()
            .is_some_and(AntigravityInstance::managed)
            || !self
                .registry
                .configured_instances(&host.settings())
                .iter()
                .any(|(key, current)| key == id && current == &entry)
        {
            return Err(changed());
        }
        let flow = instance.auth().ok_or_else(changed)?;
        self.check_shared(&flow, "remove")
            .map_err(|e| e.to_value())?;
        let removal = flow.begin_removal().await.map_err(|e| e.to_value())?;
        let removal = &removal;
        let flow_ref = &flow;
        let sign_out = |signed_in| async move {
            let current = || {
                self.registry
                    .instance(id)
                    .is_some_and(|live| Arc::ptr_eq(&live, &instance))
            };
            if !current() {
                return Err(changed());
            }
            removal
                .sign_out(self.stop_sessions(flow_ref), signed_in)
                .await
                .map_err(|e| e.to_value())?;
            if !current() {
                return Err(changed());
            }
            Ok(())
        };
        let result = host
            .settings
            .remove_managed_google(id, expected, sign_out)
            .await;
        if result.is_ok() {
            flow.close();
        }
        result
    }
}
