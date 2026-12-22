//! Only an explicit, standalone removal may sign out and delete a profile.
//! The settings mutation requires providers:manage, as does provider.auth.logout.

use serde::Deserialize;
use serde_json::Value;

use super::{Providers, SetupError, instance_id};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    patch: serde_json::Map<String, Value>,
    provider_instance_mutation: Removal,
}

#[derive(Deserialize)]
#[serde(tag = "operation", deny_unknown_fields)]
enum Removal {
    #[serde(rename = "removeManagedGoogle")]
    Google {
        #[serde(rename = "instanceId")]
        instance_id: Value,
        expected: Value,
    },
}

// Decode the original payload so duplicate fields cannot change the target.
// The ordinary settings decoder rejects this operation if this check fails.
pub(in crate::own) fn google_removal(input: &str) -> Option<(String, Value)> {
    if !input.contains("removeManagedGoogle") {
        return None;
    }
    let request: Request = serde_json::from_str(input).ok()?;
    let Removal::Google {
        instance_id: raw,
        expected,
    } = request.provider_instance_mutation;
    let id = instance_id(&raw)?;
    (request.patch.is_empty() && raw == id && id != "antigravity" && expected.is_object())
        .then_some((id, expected))
}

impl Providers {
    pub(in crate::own) async fn remove_google(
        &self,
        id: String,
        expected: Value,
    ) -> Result<Value, Value> {
        let failed =
            || SetupError::new(&id, "remove", "The provider is unavailable. Try again.").to_value();
        let auth = self.started().ok_or_else(failed)?.auth.clone();
        // Finish a started sign-out even if the requesting socket goes away.
        let target = id.clone();
        tokio::spawn(async move { auth.remove_google(&target, expected).await })
            .await
            .map_err(|_| failed())?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_explicit_standalone_removal_targets_an_added_instance() {
        let raw = r#"{"patch":{},"providerInstanceMutation":{"operation":"removeManagedGoogle","instanceId":"antigravity_work","expected":{}}}"#;
        assert!(google_removal(raw).is_some());
        for bad in [
            raw.replace("_work", ""),
            raw.replace("_work", "/bad"),
            raw.replace("removeManagedGoogle", "remove"),
            raw.replace("\"patch\":{}", "\"patch\":{\"x\":true}"),
            raw.replace(
                "\"instanceId\":",
                "\"instanceId\":\"other\",\"instanceId\":",
            ),
        ] {
            assert!(google_removal(&bad).is_none());
        }
    }
}
