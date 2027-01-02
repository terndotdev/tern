//! The settings about a server's workflows: the switch that turns them on, in
//! the Labs section, and in a section of their own that is there while they are
//! on, how many agents work at once and how far those that publish something go
//! without a person. They are the server's settings, so they stay unknown until
//! the server sends them, and show a change once the server confirms it.

use std::rc::Rc;

use gpui_kit::component::switch::Switch;
use gpui_kit::component::*;
use gpui_kit::*;
use tern_protocol::server::{
    ConfirmPublishing, DEFAULT_WORKFLOW_AGENT_LIMIT, ServerSettings, SettingsPatch,
    WORKFLOW_AGENT_LIMITS, WorkflowAutonomyPatch,
};
use tern_scheduled::workflows::Failure;
use tern_ui::Sends;
use tern_ui::look;
use tern_ui::number_setting::NumberSetting;

use super::text::{Text, t};

/// What changes the server's settings.
pub type Save = Sends<SettingsPatch>;

/// What changes them on the server it was made for, and answers once they show
/// the change, or why that server did not make it.
pub type Ask = Rc<dyn Fn(SettingsPatch, &mut App) -> Task<Result<(), Failure>>>;

/// The server's settings as they are, for their rows.
pub struct Settings<'a> {
    /// What names the server among those tern follows.
    pub server: &'a str,
    /// Its settings, once it sent them.
    pub shown: Option<&'a ServerSettings>,
    pub save: Save,
    pub ask: Ask,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkflowItem {
    Enabled,
    AgentLimit,
    AgentsStart,
    TriggersStart,
    ConfirmPublishing,
}

/// Why a change that was asked with [`Ask`] was not made, in a sentence.
pub fn not_saved(failure: &Failure, cx: &App) -> SharedString {
    t(cx).not_saved(failure).into()
}

/// The title of the workflows' own section, and what it holds.
pub fn section(cx: &App) -> [&'static str; 2] {
    let t = t(cx);
    [t.title, t.setting_section_help]
}

impl WorkflowItem {
    /// What their own section has, in its order.
    pub const SECTION: [Self; 4] = [
        Self::AgentLimit,
        Self::AgentsStart,
        Self::TriggersStart,
        Self::ConfirmPublishing,
    ];

    /// A label, what the setting does, and words it is also found by.
    pub fn texts(self, cx: &App) -> [&'static str; 3] {
        let t = t(cx);
        match self {
            Self::Enabled => [t.title, t.setting_help, t.palette_keywords],
            Self::AgentLimit => t.setting_agent_limit,
            Self::AgentsStart => t.setting_agents_start,
            Self::TriggersStart => t.setting_triggers_start,
            Self::ConfirmPublishing => t.setting_confirm,
        }
    }

    /// Whether the server that sent `settings` has this one.
    fn known_to(self, settings: &ServerSettings) -> bool {
        match self {
            Self::Enabled => true,
            Self::AgentLimit => settings.workflow_agent_limit.is_some(),
            Self::AgentsStart | Self::TriggersStart | Self::ConfirmPublishing => {
                settings.workflow_autonomy.is_some()
            }
        }
    }
}

/// The row of `item` over the server's `settings`.
pub fn row(item: WorkflowItem, settings: Settings, cx: &App) -> AnyElement {
    let text = t(cx);
    let [label, help, _] = item.texts(cx);
    let Settings {
        server,
        shown: settings,
        save,
        ask,
    } = settings;
    let autonomy = settings.and_then(|settings| settings.workflow_autonomy);
    let limit = settings.and_then(|settings| settings.workflow_agent_limit);
    let help = match settings {
        None => text.setting_unknown,
        Some(settings) if !item.known_to(settings) => text.setting_unsupported,
        Some(_) => help,
    };
    let control = match item {
        WorkflowItem::Enabled => {
            let on = settings.map(|settings| settings.workflows_enabled);
            let change = |on| SettingsPatch {
                workflows_enabled: Some(on),
                ..SettingsPatch::default()
            };
            switch("workflows-enabled", label, on, change, save)
        }
        WorkflowItem::AgentLimit => match limit {
            limit @ Some(_) => {
                let save = move |limit, cx: &mut App| {
                    let change = SettingsPatch {
                        workflow_agent_limit: limit,
                        ..SettingsPatch::default()
                    };
                    let answer = ask(change, cx);
                    cx.spawn(async move |_| {
                        let saved = answer.await;
                        saved.map_err(|failure| text.not_saved(&failure).into())
                    })
                };
                let row = NumberSetting {
                    id: SharedString::from(format!("workflows-agent-limit-{server}")).into(),
                    label,
                    help,
                    value: limit,
                    range: WORKFLOW_AGENT_LIMITS,
                    default: DEFAULT_WORKFLOW_AGENT_LIMIT,
                    step: 1,
                    unit: None,
                    can_be_off: false,
                    save: Rc::new(save),
                };
                return row.into_any_element();
            }
            None => Empty.into_any_element(),
        },
        WorkflowItem::AgentsStart => {
            let on = autonomy.map(|autonomy| autonomy.agents_start);
            let change = |on| WorkflowAutonomyPatch {
                agents_start: Some(on),
                ..WorkflowAutonomyPatch::default()
            };
            let change = move |on| allowing(change(on));
            switch("workflows-agents-start", label, on, change, save)
        }
        WorkflowItem::TriggersStart => {
            let on = autonomy.map(|autonomy| autonomy.triggers_start);
            let change = |on| WorkflowAutonomyPatch {
                triggers_start: Some(on),
                ..WorkflowAutonomyPatch::default()
            };
            let change = move |on| allowing(change(on));
            switch("workflows-triggers-start", label, on, change, save)
        }
        WorkflowItem::ConfirmPublishing => match autonomy {
            Some(autonomy) => confirm(autonomy.confirm_publishing, text, save),
            None => Empty.into_any_element(),
        },
    };
    look::setting_row(label, Some(look::with_code(help, cx)), control, cx)
}

fn allowing(change: WorkflowAutonomyPatch) -> SettingsPatch {
    SettingsPatch {
        workflow_autonomy: Some(change),
        ..SettingsPatch::default()
    }
}

/// A switch that is `on`, or cannot be used while nobody knows.
fn switch(
    id: &'static str,
    label: &'static str,
    on: Option<bool>,
    change: impl Fn(bool) -> SettingsPatch + Send + Sync + 'static,
    save: Save,
) -> AnyElement {
    let save = save.with(change);
    Switch::new(id)
        .accessibility_label(label)
        .checked(on == Some(true))
        .disabled(on.is_none())
        .on_change(move |on, _, cx| save.send(*on, cx))
        .into_any_element()
}

fn confirm(current: ConfirmPublishing, text: &Text, save: Save) -> AnyElement {
    let options = [
        ConfirmPublishing::Always,
        ConfirmPublishing::ExceptDrafts,
        ConfirmPublishing::Never,
    ];
    let options = options.map(|confirm| (confirm, (text.confirms)(confirm).into()));
    let id = "workflows-confirm-publishing";
    look::picker(id, options.to_vec(), current, move |confirm, cx| {
        let change = WorkflowAutonomyPatch {
            confirm_publishing: Some(confirm),
            ..WorkflowAutonomyPatch::default()
        };
        save.send(allowing(change), cx)
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tern_protocol::server::ServerSettings;

    use super::WorkflowItem;

    #[test]
    fn a_setting_is_offered_only_by_a_server_that_has_it() {
        let known = |settings| {
            let settings: ServerSettings = serde_json::from_value(settings).unwrap();
            WorkflowItem::SECTION.map(|item| item.known_to(&settings))
        };
        // The oldest has none of them, and the publishing ones came before the limit.
        assert_eq!(known(json!({})), [false; 4]);
        let publishing = json!({ "workflowAutonomy": {} });
        assert_eq!(known(publishing), [false, true, true, true]);
        let limit = json!({ "workflowAutonomy": {}, "workflowAgentLimit": 2 });
        assert_eq!(known(limit), [true; 4]);
    }
}
