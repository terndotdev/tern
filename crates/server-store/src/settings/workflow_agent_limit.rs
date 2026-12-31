//! How many agent steps of workflows work at once on the server (`workflowAgentLimit`), tern's own.
//!
//! It is an ordinary setting, kept in the settings file: more agents at once reach nobody else and
//! may do no more than before. A number that cannot be read, or that nobody may set, counts as the
//! default, so a damaged file does not stop workflows.

use serde_json::Value;
use tern_protocol::server::{DEFAULT_WORKFLOW_AGENT_LIMIT, WORKFLOW_AGENT_LIMITS};

pub const SETTING: &str = "workflowAgentLimit";

/// The limit as `settings` have it.
pub fn of(settings: &Value) -> u32 {
    read(&settings[SETTING]).unwrap_or(DEFAULT_WORKFLOW_AGENT_LIMIT)
}

/// The limit a client asks for, or why it cannot be that.
pub(super) fn checked(value: &Value) -> Result<u32, String> {
    read(value).ok_or_else(|| {
        let (least, most) = (WORKFLOW_AGENT_LIMITS.start(), WORKFLOW_AGENT_LIMITS.end());
        format!("{SETTING} must be a whole number from {least} to {most}")
    })
}

fn read(value: &Value) -> Option<u32> {
    let limit = u32::try_from(value.as_u64()?).ok()?;
    WORKFLOW_AGENT_LIMITS.contains(&limit).then_some(limit)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::super::Settings;
    use super::*;

    fn settings() -> (tempfile::TempDir, Arc<Settings>) {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::open(dir.path().join("settings.json"));
        (dir, settings)
    }

    #[tokio::test]
    async fn a_number_in_the_range_is_kept_and_any_other_is_refused_with_the_range() {
        let (_dir, settings) = settings();
        assert_eq!(of(&settings.current()), 2);
        for limit in [1, 20, 7] {
            let patch = json!({ "patch": { SETTING: limit } });
            assert_eq!(settings.update(&patch).await.unwrap()[SETTING], limit);
            assert_eq!(of(&Settings::open(settings.path()).current()), limit);
        }
        for refused in [json!(0), json!(21), json!(2.5), json!("3"), Value::Null] {
            let patch = json!({ "patch": { SETTING: refused, "workflowsEnabled": true } });
            let error = settings.update(&patch).await.unwrap_err();
            assert_eq!(
                error["cause"], "workflowAgentLimit must be a whole number from 1 to 20",
                "{refused}"
            );
            assert_eq!(of(&settings.current()), 7);
            assert_eq!(settings.current()["workflowsEnabled"], false);
        }
    }

    #[test]
    fn a_file_with_no_such_number_counts_as_the_default() {
        let (_dir, settings) = settings();
        for damaged in ["0", "21", "-1", "2.5", "\"many\"", "null", "{}"] {
            let file = format!(r#"{{ "{SETTING}": {damaged}, "workflowsEnabled": true }}"#);
            std::fs::write(settings.path(), file).unwrap();
            settings.reload();
            assert_eq!(settings.current()[SETTING], 2, "{damaged}");
            assert_eq!(settings.current()["workflowsEnabled"], true);
        }
    }
}
