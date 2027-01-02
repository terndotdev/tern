//! The Hooks settings section, which `tern-providers-view` draws, over the
//! active server's settings as the workspace keeps them.

use std::collections::BTreeMap;
use std::rc::Rc;

use gpui_kit::{App, AppContext as _, Context, Entity, Subscription};
use tern_protocol::hooks::CustomHook;
use tern_protocol::server::{SettingsPatch, UPDATE_SETTINGS, UpdateSettingsInput};
use tern_providers_view::content::Content;
use tern_providers_view::custom_hooks::{Answer, HooksView, Host};

use crate::workspace::{self, ServerSettingsShown, source_control_backend};

pub(super) use tern_providers_view::custom_hooks::text;

/// The section on the active server.
pub(super) fn view(content: &Entity<Content>, cx: &mut App) -> Entity<HooksView> {
    cx.new(|cx| HooksView::new(Rc::new(WorkspaceHost), content.clone(), cx))
}

/// The section's way to the workspace's active server.
struct WorkspaceHost;

impl Host for WorkspaceHost {
    fn hooks(&self, cx: &App) -> Option<BTreeMap<String, CustomHook>> {
        cx.try_global::<ServerSettingsShown>()?
            .0
            .as_ref()
            .map(|settings| settings.custom_hooks.clone())
    }

    fn supported(&self, cx: &App) -> bool {
        workspace::new_thread_settings(cx)
            .is_some_and(|(_, config, _)| config.supports_custom_hooks())
    }

    fn connected(&self, cx: &App) -> bool {
        source_control_backend(cx).is_some()
    }

    fn send(&self, patch: BTreeMap<String, Option<CustomHook>>, cx: &App) -> Option<Answer> {
        let (_, backend) = source_control_backend(cx)?;
        let input = UpdateSettingsInput::patch(SettingsPatch {
            custom_hooks: Some(patch),
            ..SettingsPatch::default()
        });
        Some(backend.call(UPDATE_SETTINGS, input))
    }

    fn observe(&self, cx: &mut Context<HooksView>) -> Vec<Subscription> {
        vec![cx.observe_global::<ServerSettingsShown>(|_, cx| cx.notify())]
    }
}
