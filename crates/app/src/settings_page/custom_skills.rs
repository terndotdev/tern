//! The Skills settings section, which `tern-providers-view` draws, over the
//! active server's settings as the workspace keeps them.

use std::collections::BTreeMap;
use std::rc::Rc;

use gpui_kit::{App, AppContext as _, Context, Entity, Subscription};
use tern_protocol::global_skills::{
    CREATE_GLOBAL_SKILL, DELETE_GLOBAL_SKILL, GlobalSkillInput, LIST_GLOBAL_SKILLS,
    READ_GLOBAL_SKILL, UPDATE_GLOBAL_SKILL,
};
use tern_protocol::server::{ServerConfig, SettingsPatch};
use tern_protocol::skills::CustomSkill;
use tern_providers_view::content::Content;
use tern_providers_view::custom_skills::{
    Answer, GlobalAnswer, GlobalCall, GlobalTextAnswer, Host, SkillsView,
};

use super::given::{Given, Way};

pub(super) use tern_providers_view::custom_skills::text;

/// The section on the active server.
pub(super) fn view(
    given: &Entity<Given>,
    content: &Entity<Content>,
    cx: &mut App,
) -> Entity<SkillsView> {
    let way = Rc::new(Way(given.clone()));
    cx.new(|cx| SkillsView::new(way, content.clone(), cx))
}

impl Host for Way {
    fn skills(&self, cx: &App) -> Option<BTreeMap<String, CustomSkill>> {
        Some(self.given(cx).settings()?.custom_skills.clone())
    }

    fn supported(&self, cx: &App) -> bool {
        let config = self.given(cx).config();
        config.is_some_and(ServerConfig::supports_custom_skills)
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
        patch: BTreeMap<String, Option<CustomSkill>>,
        cx: &App,
    ) -> Option<Answer> {
        let patch = SettingsPatch {
            custom_skills: Some(patch),
            ..SettingsPatch::default()
        };
        self.send_settings(server, patch, cx)
    }

    fn manages_global_skills(&self, cx: &App) -> bool {
        let config = self.given(cx).config();
        config.is_some_and(ServerConfig::supports_global_skills)
    }

    fn global_skills(&self, call: GlobalCall, cx: &App) -> Option<GlobalAnswer> {
        let (_, backend) = self.given(cx).on_screen()?;
        Some(match call {
            GlobalCall::List(input) => backend.call(LIST_GLOBAL_SKILLS, input),
            GlobalCall::Create(input) => backend.call(CREATE_GLOBAL_SKILL, input),
            GlobalCall::Update(input) => backend.call(UPDATE_GLOBAL_SKILL, input),
            GlobalCall::Delete(input) => backend.call(DELETE_GLOBAL_SKILL, input),
        })
    }

    fn global_skill(&self, skill: GlobalSkillInput, cx: &App) -> Option<GlobalTextAnswer> {
        let (_, backend) = self.given(cx).on_screen()?;
        Some(backend.call(READ_GLOBAL_SKILL, skill))
    }

    fn observe(&self, cx: &mut Context<SkillsView>) -> Vec<Subscription> {
        vec![self.draws(cx)]
    }
}
