//! The Skills settings section, which `tern-providers-view` draws, over the
//! active server's settings as the workspace keeps them.

use std::collections::BTreeMap;
use std::rc::Rc;

use gpui_kit::{App, AppContext as _, Context, Entity, Subscription};
use tern_protocol::server::{SettingsPatch, UPDATE_SETTINGS, UpdateSettingsInput};
use tern_protocol::skills::CustomSkill;
use tern_providers_view::custom_skills::{Answer, Host, SkillsView};

use crate::workspace::{self, ServerSettingsShown, source_control_backend};

pub(super) use tern_providers_view::custom_skills::text;

/// The section on the active server.
pub(super) fn view(cx: &mut App) -> Entity<SkillsView> {
    cx.new(|cx| SkillsView::new(Rc::new(WorkspaceHost), cx))
}

/// The section's way to the workspace's active server.
struct WorkspaceHost;

impl Host for WorkspaceHost {
    fn skills(&self, cx: &App) -> Option<BTreeMap<String, CustomSkill>> {
        cx.try_global::<ServerSettingsShown>()?
            .0
            .as_ref()
            .map(|settings| settings.custom_skills.clone())
    }

    fn supported(&self, cx: &App) -> bool {
        workspace::new_thread_settings(cx)
            .is_some_and(|(_, config, _)| config.supports_custom_skills())
    }

    fn connected(&self, cx: &App) -> bool {
        source_control_backend(cx).is_some()
    }

    fn send(&self, patch: BTreeMap<String, Option<CustomSkill>>, cx: &App) -> Option<Answer> {
        let (_, backend) = source_control_backend(cx)?;
        let input = UpdateSettingsInput::patch(SettingsPatch {
            custom_skills: Some(patch),
            ..SettingsPatch::default()
        });
        Some(backend.call(UPDATE_SETTINGS, input))
    }

    fn observe(&self, cx: &mut Context<SkillsView>) -> Vec<Subscription> {
        vec![cx.observe_global::<ServerSettingsShown>(|_, cx| cx.notify())]
    }
}
