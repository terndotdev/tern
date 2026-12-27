//! How far a workflow that publishes something goes without a person (`workflowAutonomy`).
//!
//! What a person allows here reaches others, so it is not read from the settings file. The server
//! follows that file as it changes on disk, whoever changed it, and an agent that edits files
//! could allow itself what only the user may. The choice is kept beside the secrets instead, where
//! only a change over a connection that may make it puts one (`settings_patch` in
//! `tern-server-auth`). The key in the settings file means nothing, also in one from a backup.
//!
//! Whatever cannot be read allows nothing.

use std::path::Path;

use serde_json::{Value, json};
use tern_protocol::server::{WorkflowAutonomy, WorkflowAutonomyPatch};

use crate::secrets;
use crate::settings_secrets::Change;

pub const SETTING: &str = "workflowAutonomy";
const NAME: &str = "workflow-autonomy";
const FIELDS: [&str; 3] = ["agentsStart", "triggersStart", "confirmPublishing"];

/// What the user allows, as `settings` have it.
pub fn of(settings: &Value) -> WorkflowAutonomy {
    serde_json::from_value(settings[SETTING].clone()).unwrap_or_default()
}

/// What the user allowed last.
pub(super) fn kept(secrets_dir: &Path) -> WorkflowAutonomy {
    let kept = match secrets::get(secrets_dir, NAME) {
        Ok(Some(kept)) => serde_json::from_slice(&kept).map_err(|error| error.to_string()),
        Ok(None) => return WorkflowAutonomy::default(),
        Err(error) => Err(error.to_string()),
    };
    kept.unwrap_or_else(|error| {
        tracing::warn!(
            error,
            "cannot read how far workflows go by themselves, so a person starts and confirms what \
             publishes something"
        );
        WorkflowAutonomy::default()
    })
}

/// `current` with what `patch` changes of it.
pub(super) fn changed(
    current: WorkflowAutonomy,
    patch: &Value,
) -> Result<WorkflowAutonomy, String> {
    let fields = patch
        .as_object()
        .ok_or_else(|| format!("{SETTING} must be an object"))?;
    if let Some(field) = fields.keys().find(|key| !FIELDS.contains(&key.as_str())) {
        return Err(format!("tern-server does not know {SETTING}.{field}"));
    }
    if let Some((field, _)) = fields.iter().find(|(_, value)| value.is_null()) {
        return Err(format!("{SETTING}.{field} must have a value"));
    }
    let patch: WorkflowAutonomyPatch =
        serde_json::from_value(patch.clone()).map_err(|error| format!("{SETTING}: {error}"))?;
    Ok(WorkflowAutonomy {
        agents_start: patch.agents_start.unwrap_or(current.agents_start),
        triggers_start: patch.triggers_start.unwrap_or(current.triggers_start),
        confirm_publishing: patch
            .confirm_publishing
            .unwrap_or(current.confirm_publishing),
    })
}

/// The change that keeps `autonomy`, which is made with the settings file's or not at all.
pub(super) fn keeping(autonomy: WorkflowAutonomy) -> Change {
    let name = NAME.to_owned();
    match autonomy == WorkflowAutonomy::default() {
        true => Change::Remove { name },
        false => Change::Write {
            name,
            value: json!(autonomy).to_string(),
        },
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::super::Settings;
    use super::*;

    const STRICT: &str =
        r#"{"agentsStart":false,"triggersStart":false,"confirmPublishing":"always"}"#;

    fn settings() -> (tempfile::TempDir, Arc<Settings>) {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::open(dir.path().join("userdata/settings.json"));
        (dir, settings)
    }

    fn strict() -> Value {
        serde_json::from_str(STRICT).unwrap()
    }

    async fn change(settings: &Settings, patch: Value) -> Result<Value, Value> {
        let patch = json!({ "patch": { SETTING: patch } });
        Ok(settings.update(&patch).await?[SETTING].clone())
    }

    #[tokio::test]
    async fn each_part_changes_on_its_own_and_outlives_a_restart() {
        let (_dir, settings) = settings();
        assert_eq!(settings.current()[SETTING], strict());
        let mut updates = settings.subscribe();
        for (patch, field, value) in [
            (json!({ "agentsStart": true }), "agentsStart", json!(true)),
            (
                json!({ "confirmPublishing": "exceptDrafts" }),
                "confirmPublishing",
                json!("exceptDrafts"),
            ),
            (
                json!({ "triggersStart": true }),
                "triggersStart",
                json!(true),
            ),
        ] {
            let before = settings.current()[SETTING].clone();
            let mut expected = before;
            expected[field] = value;
            assert_eq!(change(&settings, patch).await.unwrap(), expected);
            assert_eq!(updates.recv().await.unwrap()[SETTING], expected);
            let reopened = Settings::open(settings.path()).current();
            assert_eq!(reopened[SETTING], expected);
            // Nor does a backup of the file take it to another computer.
            let file = std::fs::read_to_string(settings.path()).unwrap();
            assert!(!file.contains(SETTING), "{file}");
        }
        // Another setting leaves it as it is, and going back to the defaults leaves nothing behind.
        let other = json!({ "patch": { "workflowsEnabled": true } });
        let after = settings.update(&other).await.unwrap();
        assert_eq!(after[SETTING]["agentsStart"], true);
        assert_eq!(change(&settings, strict()).await.unwrap(), strict());
        let secrets = settings.path().with_file_name("secrets");
        assert_eq!(std::fs::read_dir(secrets).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn nothing_that_writes_the_settings_file_allows_anything() {
        let (_dir, settings) = settings();
        let folder = settings.path().parent().unwrap();
        std::fs::create_dir_all(folder).unwrap();
        let all = json!({
            "agentsStart": true, "triggersStart": true, "confirmPublishing": "never",
        });
        let file = json!({ SETTING: all, "promptSuggestionsEnabled": true });
        std::fs::write(settings.path(), file.to_string()).unwrap();
        settings.reload();
        assert_eq!(settings.current()["promptSuggestionsEnabled"], true);
        assert_eq!(settings.current()[SETTING], strict());
        assert_eq!(Settings::open(settings.path()).current()[SETTING], strict());
        // Nor does it come along with what a person changes.
        let one = json!({ "agentsStart": true });
        let after = change(&settings, one).await.unwrap();
        let mut expected = strict();
        expected["agentsStart"] = json!(true);
        assert_eq!(after, expected);
    }

    #[tokio::test]
    async fn what_is_no_choice_is_refused_and_what_cannot_be_read_allows_nothing() {
        let (_dir, settings) = settings();
        change(&settings, json!({ "agentsStart": true }))
            .await
            .unwrap();
        for bad in [
            json!(true),
            json!({ "agentsStart": "yes" }),
            json!({ "agentsStart": null }),
            json!({ "confirmPublishing": "sometimes" }),
            json!({ "everything": true }),
        ] {
            let patch = json!({ "patch": { SETTING: bad, "promptSuggestionsEnabled": true } });
            let refused = settings.update(&patch).await.unwrap_err();
            assert_eq!(refused["operation"], "normalize", "{bad}");
            assert_eq!(settings.current()["promptSuggestionsEnabled"], false);
            assert_eq!(settings.current()[SETTING]["agentsStart"], true);
        }
        let secrets = settings.path().with_file_name("secrets");
        for damaged in [
            "{",
            r#"{"agentsStart":true,"confirmPublishing":"sometimes"}"#,
        ] {
            secrets::set(&secrets, NAME, damaged.as_bytes()).unwrap();
            assert_eq!(kept(&secrets), WorkflowAutonomy::default());
            assert_eq!(Settings::open(settings.path()).current()[SETTING], strict());
        }
    }
}
