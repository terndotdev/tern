//! The settings about a server's workflows: the switch that turns them on, in
//! the Labs section, and how far those that publish something go without a
//! person, in a section of their own that is there while they are on. They are
//! the server's settings, so they stay unknown until the server sends them, and
//! show a change once the server confirms it.

use gpui_kit::component::switch::Switch;
use gpui_kit::component::*;
use gpui_kit::*;
use tern_protocol::server::{
    ConfirmPublishing, ServerSettings, SettingsPatch, WorkflowAutonomyPatch,
};
use tern_ui::look;

use super::text::{Text, t};

/// What changes the server's settings.
pub type Save = fn(SettingsPatch, &mut App);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkflowItem {
    Enabled,
    AgentsStart,
    TriggersStart,
    ConfirmPublishing,
}

/// The title of the workflows' own section, and what it holds.
pub fn section(cx: &App) -> [&'static str; 2] {
    let t = t(cx);
    [t.title, t.setting_section_help]
}

impl WorkflowItem {
    /// What their own section has, in its order.
    pub const AUTONOMY: [Self; 3] = [
        Self::AgentsStart,
        Self::TriggersStart,
        Self::ConfirmPublishing,
    ];

    /// A label, what the setting does, and words it is also found by.
    pub fn texts(self, cx: &App) -> [&'static str; 3] {
        let t = t(cx);
        match self {
            Self::Enabled => [t.title, t.setting_help, t.palette_keywords],
            Self::AgentsStart => t.setting_agents_start,
            Self::TriggersStart => t.setting_triggers_start,
            Self::ConfirmPublishing => t.setting_confirm,
        }
    }
}

/// The row of `item` over the server's `settings`, which `save` changes.
pub fn row(
    item: WorkflowItem,
    settings: Option<&ServerSettings>,
    save: Save,
    cx: &App,
) -> AnyElement {
    let text = t(cx);
    let [label, help, _] = item.texts(cx);
    let autonomy = settings.map(|settings| settings.workflow_autonomy);
    let help = match (item, autonomy) {
        (_, None) => text.setting_unknown,
        (WorkflowItem::Enabled, _) | (_, Some(Some(_))) => help,
        (_, Some(None)) => text.setting_unsupported,
    };
    let autonomy = autonomy.flatten();
    let control = match item {
        WorkflowItem::Enabled => {
            let on = settings.map(|settings| settings.workflows_enabled);
            let change = |on| SettingsPatch {
                workflows_enabled: Some(on),
                ..SettingsPatch::default()
            };
            switch("workflows-enabled", label, on, change, save)
        }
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
    change: impl Fn(bool) -> SettingsPatch + 'static,
    save: Save,
) -> AnyElement {
    Switch::new(id)
        .accessibility_label(label)
        .checked(on == Some(true))
        .disabled(on.is_none())
        .on_change(move |on, _, cx| save(change(*on), cx))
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
        save(allowing(change), cx)
    })
}
