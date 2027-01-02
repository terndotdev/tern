//! Keeps the options the user last chose for each model on the servers too,
//! so a thread an agent starts there takes them, as one started here does.

use tern_connections::servers::ServerKey;
use tern_protocol::server::SettingsPatch;
use tern_protocol::shell::ModelSelection;
use tern_providers::model_options::RememberedOptions;

use super::{Run, Workspace};
use crate::state::Server;

impl Workspace {
    /// Sends the server at `key` the options that changed while it was not
    /// connected, or were chosen before it kept any. It runs once for each
    /// connection and not on every settings change, so two apps on one
    /// server do not keep putting back their own choices.
    pub(super) fn send_missing_options(&self, key: &ServerKey) {
        let Some(server) = self.servers().get(key) else {
            return;
        };
        let (Some(saved), Some(run)) = (saved(server), self.runs.of(server)) else {
            return;
        };
        send(run, self.state.model_options().missing_from(&saved));
    }

    /// Sends every server the options `selection` sets for its model, since
    /// the app remembers them for all of them.
    pub(super) fn send_model_options(&self, selection: &ModelSelection) {
        for (_, server) in self.servers().iter() {
            if saved(server).is_some()
                && let Some(run) = self.runs.of(server)
            {
                send(run, vec![selection.clone()]);
            }
        }
    }
}

/// What `server` keeps, or `None` when it sent no settings yet or does not
/// keep model options, as an older one.
fn saved(server: &Server) -> Option<RememberedOptions> {
    let options = server.config()?.settings.model_options_by_model.as_ref()?;
    Some(RememberedOptions::read(Some(options)))
}

fn send(run: &Run, selections: Vec<ModelSelection>) {
    if selections.is_empty() {
        return;
    }
    run.backend.update_settings(SettingsPatch {
        set_model_options: Some(selections),
        ..SettingsPatch::default()
    });
}

#[cfg(test)]
mod tests {
    use gpui_kit::TestAppContext;
    use serde_json::{Value, json};
    use tern_backend::{Backend, Event, Recorded};
    use tern_providers::models::OptionValue;

    use super::*;
    use crate::state::Input;
    use crate::workspace::{Target, test_support};

    const OTHER: &str = "ws://other.invalid";
    const OLD: &str = "ws://old.invalid";

    #[test]
    fn model_options_reach_every_server_that_keeps_them() {
        test_support::run_in_scratch(concat!(module_path!(), "::missing_in_scratch"));
    }

    fn selection(model: &str, effort: &str) -> ModelSelection {
        ModelSelection(json!({
            "instanceId": "codex", "model": model,
            "options": [{ "id": "effort", "value": effort }],
        }))
    }

    fn config(settings: Value) -> Event {
        Event::Config(
            serde_json::from_value(json!({
                "providers": [{
                    "instanceId": "codex", "driver": "codex", "enabled": true,
                    "installed": true, "status": "ready",
                    "models": [{
                        "slug": "fake-model", "name": "Fake",
                        "capabilities": { "optionDescriptors": [{
                            "id": "effort", "label": "Effort", "type": "select",
                            "options": [
                                { "id": "low", "label": "Low" },
                                { "id": "high", "label": "High" },
                            ],
                        }] },
                    }],
                }],
                "settings": settings,
            }))
            .unwrap(),
        )
    }

    fn sent(recorded: Vec<Recorded>) -> Vec<ModelSelection> {
        recorded
            .into_iter()
            .filter_map(|recorded| match recorded {
                Recorded::Settings(input) => input.patch.set_model_options,
                _ => None,
            })
            .flatten()
            .collect()
    }

    #[gpui_kit::test]
    #[ignore = "runs in the subprocess with a scratch home"]
    fn missing_in_scratch(cx: &mut TestAppContext) {
        let (workspace, cx) = test_support::open_window(cx);
        let mut add = |key: &str| {
            let (backend, recorded) = Backend::record_requests();
            cx.update(|_, cx| {
                workspace.update(cx, |this, cx| {
                    this.add_server(&ServerKey(key.into()), backend, Default::default(), cx);
                });
            });
            recorded
        };
        let mut other = add(OTHER);
        let mut old = add(OLD);
        cx.update(|_, cx| {
            workspace.update(cx, |this, cx| {
                let mut options = RememberedOptions::default();
                options.remember(&selection("fake-model", "low"));
                options.remember(&selection("same", "low"));
                this.take(Input::ModelOptions(options), cx);
                let kept = json!({ "modelOptionsByModel": { "codex": {
                    "same": [{ "id": "effort", "value": "low" }],
                    "theirs": [{ "id": "effort", "value": "high" }],
                } } });
                this.receive(&ServerKey(OTHER.into()), config(kept), cx);
                this.receive(&ServerKey(OLD.into()), config(json!({})), cx);
            });
        });
        assert_eq!(sent(other()), [selection("fake-model", "low")]);
        assert!(sent(old()).is_empty());

        // A choice in the picker goes to each of them, shown or not.
        cx.update(|_, cx| {
            workspace.update(cx, |this, cx| {
                let active = this.servers().active_key().unwrap().clone();
                this.receive(&active, config(json!({})), cx);
                this.select(Some(tern_protocol::ids::ThreadId("a".into())), cx);
                assert!(matches!(
                    this.settings_target_in(crate::state::Pane::Main),
                    Some(Target::Thread(_))
                ));
                this.set_option("effort", OptionValue::Choice("high".into()), cx);
            });
        });
        assert_eq!(sent(other()), [selection("fake-model", "high")]);
        assert!(sent(old()).is_empty());
    }
}
