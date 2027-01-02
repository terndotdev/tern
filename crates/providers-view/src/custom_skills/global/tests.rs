use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use gpui_kit::component::Root;
use gpui_kit::{
    App, AppContext as _, Context, Empty, Entity, Subscription, TestAppContext, VisualTestContext,
};
use serde_json::json;
use tern_core::RpcError;
use tern_protocol::global_skills::{GlobalSkillInput, GlobalSkillText, GlobalSkills};
use tern_protocol::skills::CustomSkill;
use tern_providers::testing;
use tokio::sync::oneshot;

use super::super::{Answer as SavedAnswer, Host, SkillsView};
use super::text::text;
use super::{AgentSkills, Answer, Call, Found, TextAnswer};
use crate::content::Content;
use crate::host::{AccountServer, ProvidersState};

/// A call the server got, and what answers it.
type Asked = (Call, oneshot::Sender<Result<GlobalSkills, RpcError>>);

/// A server that answers when the test says.
#[derive(Default)]
pub(super) struct Fake {
    pub(super) asked: RefCell<Vec<Asked>>,
    pub(super) file: String,
}

impl Host for Fake {
    fn skills(&self, _: &App) -> Option<BTreeMap<String, CustomSkill>> {
        Some(BTreeMap::new())
    }

    fn supported(&self, _: &App) -> bool {
        true
    }

    fn connected(&self, _: &App) -> bool {
        true
    }

    fn server(&self, _: &App) -> Option<String> {
        None
    }

    fn send(
        &self,
        _: &str,
        _: BTreeMap<String, Option<CustomSkill>>,
        _: &App,
    ) -> Option<SavedAnswer> {
        None
    }

    fn manages_global_skills(&self, _: &App) -> bool {
        true
    }

    fn global_skills(&self, call: Call, _: &App) -> Option<Answer> {
        let (reply, answer) = oneshot::channel();
        self.asked.borrow_mut().push((call, reply));
        Some(answer)
    }

    fn global_skill(&self, _: GlobalSkillInput, _: &App) -> Option<TextAnswer> {
        let (reply, answer) = oneshot::channel();
        let _ = reply.send(Ok(GlobalSkillText {
            contents: self.file.clone(),
            revision: "1".into(),
        }));
        Some(answer)
    }

    fn observe(&self, _: &mut Context<SkillsView>) -> Vec<Subscription> {
        Vec::new()
    }
}

impl Fake {
    /// Answers the oldest call left with the skills `names`, and says what it
    /// asked.
    pub(super) fn answer(&self, names: &[&str], cx: &mut VisualTestContext) -> Call {
        let (call, reply) = self.asked.borrow_mut().remove(0);
        let _ = reply.send(Ok(skills(names)));
        cx.run_until_parked();
        call
    }

    pub(super) fn refuse(&self, reason: &str, cx: &mut VisualTestContext) {
        let (_, reply) = self.asked.borrow_mut().remove(0);
        let error = json!({"_tag": "GlobalSkillsError", "reason": reason, "detail": "No."});
        let _ = reply.send(Err(RpcError::Failed(error)));
        cx.run_until_parked();
    }
}

fn skills(names: &[&str]) -> GlobalSkills {
    let skills: Vec<_> = names
        .iter()
        .map(|name| json!({"name": name, "access": "edit"}))
        .collect();
    serde_json::from_value(json!({"folders": [
        {"path": "/home/me/.codex/skills", "access": "edit", "skills": skills},
    ]}))
    .unwrap()
}

/// Shows the server at `origin`, whose Codex lists the skills `names`.
pub(super) fn connect(content: &Entity<Content>, origin: &str, names: &[&str], cx: &mut App) {
    let mut providers = testing::providers();
    providers.retain(|provider| provider.instance_id == "codex");
    providers[0].skills = names
        .iter()
        .map(|name| serde_json::from_value(json!({"name": name, "enabled": true})).unwrap())
        .collect();
    let state = ProvidersState {
        origin: origin.into(),
        connected: true,
        providers: Some(providers),
        ..Default::default()
    };
    content.update(cx, |content, cx| content.show_providers(Some(state), cx));
}

/// The skills of the Codex on the server "one", which has listed `names`.
pub(super) fn open<'a>(
    app: &Rc<Fake>,
    names: &[&str],
    cx: &'a mut TestAppContext,
) -> (
    Entity<AgentSkills>,
    Entity<Content>,
    &'a mut VisualTestContext,
) {
    let content = cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
        let content = cx.new(|_| Content::default());
        connect(&content, "one", names, cx);
        content
    });
    let (_, cx) = cx.add_window_view(|window, cx| Root::new(cx.new(|_| Empty), window, cx));
    let opened = cx.update(|_, cx| {
        let server = AccountServer::new(content.read(cx).providers().unwrap(), Some("codex"));
        let (app, content) = (app.clone(), content.clone());
        cx.new(|cx| AgentSkills::new(app, content, "codex".into(), server, cx))
    });
    assert!(matches!(app.answer(names, cx), Call::List(_)));
    (opened, content, cx)
}

fn names(skills: &Entity<AgentSkills>, cx: &VisualTestContext) -> Vec<String> {
    skills.read_with(cx, |skills, _| match &skills.found {
        Found::Shown(shown) => shown.folders[0]
            .skills
            .iter()
            .map(|skill| skill.name.clone())
            .collect(),
        Found::Loading | Found::Failed(_) => panic!("no list"),
    })
}

#[gpui_kit::test]
fn a_list_asked_for_before_a_change_does_not_undo_what_it_shows(cx: &mut TestAppContext) {
    let app = Rc::new(Fake::default());
    let (skills, content, cx) = open(&app, &["review", "deploy"], cx);
    // The agent's row lists others now, so the folders are read again.
    cx.update(|_, cx| connect(&content, "one", &["review"], cx));
    let skill = GlobalSkillInput {
        instance_id: "codex".into(),
        folder: "/home/me/.codex/skills".into(),
        name: "deploy".into(),
    };
    skills.update(cx, |skills, cx| skills.delete(skill.clone(), cx));
    // The deletion comes back first.
    let (list, reply) = app.asked.borrow_mut().remove(0);
    assert!(matches!(list, Call::List(_)));
    assert_eq!(app.answer(&["review"], cx), Call::Delete(skill));
    let _ = reply.send(Ok(self::skills(&["review", "deploy"])));
    cx.run_until_parked();
    assert_eq!(names(&skills, cx), ["review"]);
}

#[gpui_kit::test]
fn a_refused_deletion_says_why_and_reads_the_folders_again(cx: &mut TestAppContext) {
    let app = Rc::new(Fake::default());
    let (skills, _, cx) = open(&app, &["review"], cx);
    skills.update(cx, |skills, cx| {
        skills.delete(skills.input("/home/me/.codex/skills", "review"), cx)
    });
    app.refuse("missing", cx);
    assert!(matches!(app.answer(&[], cx), Call::List(_)));
    assert!(names(&skills, cx).is_empty());
    skills.read_with(cx, |skills, cx| {
        assert_eq!(skills.error.as_deref(), Some(text(cx).missing));
        assert!(skills.deleting.is_empty());
    });
}

#[gpui_kit::test]
fn an_agents_skills_close_when_another_server_shows(cx: &mut TestAppContext) {
    let app = Rc::new(Fake::default());
    let (_, content, cx) = open(&app, &[], cx);
    let view = cx.update(|_, cx| cx.new(|cx| SkillsView::new(app.clone(), content.clone(), cx)));
    view.update(cx, |view, cx| view.toggle("codex", cx));
    cx.update(|_, cx| connect(&content, "one", &["review"], cx));
    assert!(view.read_with(cx, |view, _| view.open.contains_key("codex")));
    // The other server's Codex goes by the same name.
    cx.update(|_, cx| connect(&content, "two", &["review"], cx));
    assert!(view.read_with(cx, |view, _| view.open.is_empty()));
}
