//! What the controls of a composer show of the thread, or of the new one, that it sends to:
//! the model it runs on with the picker of another, its modes, and why its provider cannot
//! run.

use tern_protocol::shell::ModelSelection;
use tern_providers_interface::modes::{self, PLAN_INTERACTION_MODE, RuntimeMode};
use tern_providers_interface::provider_status::{self, Notice};

use crate::model_picker::ModelPickerState;
use crate::models::Models;

/// How much the agent may do alone in a thread or a new one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Runtime {
    /// The id of the mode it is in.
    pub current: String,
    /// The modes its provider supports.
    pub offered: Vec<RuntimeMode>,
}

/// Whether the server can be asked to check its providers again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refresh {
    Ready,
    /// A check is under way.
    Checking,
    /// No server to ask.
    Disconnected,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Controls {
    /// The model control, whose picker has the runtime mode too.
    pub model: ModelPickerState,
    /// Whether it plans before it works. `None` where its provider has no such mode.
    pub plans: Option<bool>,
    /// Above the composer, while the provider cannot run.
    pub notice: Option<(Notice, Refresh)>,
}

impl Controls {
    /// The provider instance that the model is of.
    pub fn instance(&self) -> Option<&str> {
        provider_status::instance_of(self.model.selection.as_ref()?)
    }
}

impl Models {
    /// What the controls show of a thread with `settings`, which are its model, its runtime
    /// mode and its interaction mode, as far as they are known. `is_new` says that its
    /// first message starts it.
    pub fn controls(
        &self,
        settings: Option<&(ModelSelection, String, String)>,
        is_new: bool,
        refresh: Refresh,
    ) -> Controls {
        let selection = settings.map(|(selection, _, _)| selection);
        let choice = selection.and_then(|selection| self.choice(selection));
        let runtime = settings.map(|(_, current, _)| Runtime {
            current: current.clone(),
            offered: modes::runtime_modes(
                choice.and_then(|choice| choice.runtime_modes.as_deref()),
            ),
        });
        let plans = settings.filter(|_| choice.is_some_and(|choice| choice.plan_mode));
        let notice = provider_status::notice(self.providers(), selection, is_new);
        Controls {
            model: ModelPickerState {
                runtime,
                ..self.picker(selection.cloned())
            },
            plans: plans.map(|(_, _, interaction)| interaction == PLAN_INTERACTION_MODE),
            notice: notice.map(|notice| (notice, refresh)),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tern_protocol::server::ServerConfig;

    use super::*;

    fn models() -> Models {
        let provider = |id: &str, status: &str| {
            json!({
                "instanceId": id, "driver": "codex", "enabled": true, "installed": true,
                "status": status, "showInteractionModeToggle": id == "plans",
                "supportedRuntimeModes": ["approval-required", "full-access"],
                "models": [{ "slug": "model", "name": "Model" }],
            })
        };
        let config = json!({
            "providers": [provider("plans", "ready"), provider("plain", "ready"),
                          provider("broken", "error")],
        });
        let config: ServerConfig = serde_json::from_value(config).unwrap();
        Models::of(&config)
    }

    fn settings(instance: &str, interaction: &str) -> (ModelSelection, String, String) {
        (
            ModelSelection(json!({ "instanceId": instance, "model": "model" })),
            "full-access".into(),
            interaction.into(),
        )
    }

    #[test]
    fn the_controls_offer_what_the_provider_of_the_thread_has() {
        let models = models();
        let of = |instance: &str, interaction: &str| {
            let settings = settings(instance, interaction);
            models.controls(Some(&settings), false, Refresh::Ready)
        };
        assert_eq!(of("plans", "plan").plans, Some(true));
        assert_eq!(of("plans", "default").plans, Some(false));
        assert_eq!(of("plain", "plan").plans, None);
        let offered = |controls: &Controls| {
            let runtime = controls.model.runtime.clone().unwrap();
            assert_eq!(runtime.current, "full-access");
            runtime.offered.len()
        };
        assert_eq!(offered(&of("plain", "default")), 2);
        // Its model is not offered, so nothing says which modes that leaves out.
        let broken = of("broken", "default");
        assert_eq!(offered(&broken), modes::RUNTIME_MODES.len());
        let (notice, _) = broken.notice.unwrap();
        assert_eq!(notice.instance_id.as_deref(), Some("broken"));
        assert_eq!(of("plain", "default").notice, None);
    }

    #[test]
    fn a_thread_that_is_not_known_yet_has_a_model_control_that_names_none() {
        let controls = models().controls(None, false, Refresh::Checking);
        assert_eq!(controls.model.selection, None);
        assert_eq!(controls.model.runtime, None);
        assert_eq!((controls.plans, controls.notice), (None, None));
        assert_eq!(controls.model.models.len(), 2);
    }
}
