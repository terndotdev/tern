//! The Hooks settings section, which `tern-providers-view` draws, over the
//! active server's settings as the workspace keeps them.

use std::collections::BTreeMap;
use std::rc::Rc;

use gpui_kit::{App, AppContext as _, Context, Entity, Subscription};
use tern_protocol::hooks::CustomHook;
use tern_protocol::server::{ServerConfig, SettingsPatch};
use tern_providers_view::content::Content;
use tern_providers_view::custom_hooks::{Answer, HooksView, Host};

use super::given::{Given, Way};

pub(super) use tern_providers_view::custom_hooks::text;

/// The section on the active server.
pub(super) fn view(
    given: &Entity<Given>,
    content: &Entity<Content>,
    cx: &mut App,
) -> Entity<HooksView> {
    let way = Rc::new(Way(given.clone()));
    cx.new(|cx| HooksView::new(way, content.clone(), cx))
}

impl Host for Way {
    fn hooks(&self, cx: &App) -> Option<BTreeMap<String, CustomHook>> {
        Some(self.given(cx).settings()?.custom_hooks.clone())
    }

    fn supported(&self, cx: &App) -> bool {
        let config = self.given(cx).config();
        config.is_some_and(ServerConfig::supports_custom_hooks)
    }

    fn connected(&self, cx: &App) -> bool {
        self.given(cx).on_screen().is_some()
    }

    fn server(&self, cx: &App) -> Option<String> {
        self.on_screen(cx)
    }

    fn send(
        &self,
        server: &str,
        patch: BTreeMap<String, Option<CustomHook>>,
        cx: &App,
    ) -> Option<Answer> {
        let patch = SettingsPatch {
            custom_hooks: Some(patch),
            ..SettingsPatch::default()
        };
        self.send_settings(server, patch, cx)
    }

    fn observe(&self, cx: &mut Context<HooksView>) -> Vec<Subscription> {
        vec![self.draws(cx)]
    }
}
