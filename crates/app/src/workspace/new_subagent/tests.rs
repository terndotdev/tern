use gpui_kit::{Context, TestAppContext};
use serde_json::json;
use tern_backend::{Backend, Event};
use tern_composer::dispatch::FollowUp;
use tern_composer::drafts::Draft;
use tern_core::panel::PanelTab;
use tern_core::panel::launcher::{Surface, Unavailable};
use tern_protocol::command::{
    Command, CreatedBy, started_subagent_message, started_subagent_thread,
};
use tern_protocol::ids::ThreadId;
use tern_protocol::shell::{ShellStreamItem, ThreadLocation, ThreadShell};

use crate::state::{DraftPlace, Input, SendAsk, TalkChange};
use crate::workspace::test_support::{self, SERVER, open_window};
use crate::workspace::{Pane, ServerKey, Target, Workspace};

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

fn id(id: &str) -> ThreadId {
    ThreadId(id.into())
}

/// Gives the window's server a provider with two models, and records what
/// it is sent.
fn with_models(
    this: &mut Workspace,
    cx: &mut Context<Workspace>,
) -> impl FnMut() -> Vec<Command> + use<> {
    let server = ServerKey(SERVER.into());
    let (backend, sent) = Backend::record_dispatches();
    this.answer_by(backend);
    let model = |slug: &str| json!({ "slug": slug, "name": slug });
    let config = json!({ "providers": [{
        "instanceId": "codex", "displayName": "Codex", "driver": "codex",
        "enabled": true, "installed": true, "status": "ready",
        "models": [model("fake-model"), model("other-model")]
    }, {
        "instanceId": "claude", "displayName": "Claude", "driver": "claudeAgent",
        "enabled": true, "installed": true, "status": "ready",
        "models": [model("claude-model")]
    }] });
    this.receive(
        &server,
        Event::Config(serde_json::from_value(config).unwrap()),
        cx,
    );
    sent
}

/// Has the composer beside `a` start a subagent of it, and gives the command that does.
fn start(
    this: &mut Workspace,
    sent: &mut impl FnMut() -> Vec<Command>,
    cx: &mut Context<Workspace>,
) -> Command {
    let pane = Pane::Beside;
    let ask = SendAsk {
        place: DraftPlace::NewSubagent(id("a")),
        question: None,
        editing: None,
        held: Draft {
            text: "Check the tests".into(),
            attachments: Vec::new(),
        },
        composed: None,
        follow_up: FollowUp::Steer,
        alternate: false,
        time: jiff::Timestamp::now(),
    };
    let ask = Box::new(ask);
    this.take(Input::Talk(TalkChange::Send { pane, ask }), cx);
    let mut sent = sent();
    assert_eq!(sent.len(), 1);
    sent.remove(0)
}

/// The thread whose new subagent the composer beside starts.
fn starts_from(this: &Workspace) -> Option<DraftPlace> {
    this.state.talk(Pane::Beside).place
}

/// `child` as the shell lists it, a subagent of `parent`.
fn subagent(child: &ThreadId, parent: &str) -> ThreadShell {
    let mut row = test_support::thread(&child.0);
    row.lineage = serde_json::from_value(
        json!({ "parentThreadId": parent, "relationshipToParent": "subagent" }),
    )
    .unwrap();
    row
}

/// Lists `child`, a subagent of `parent`, as the shell would.
fn list(this: &mut Workspace, child: &ThreadId, parent: &str, cx: &mut Context<Workspace>) {
    let row = subagent(child, parent);
    this.change_shell(|shell| shell.threads.push(row), cx);
}

fn subagent_offer(this: &Workspace, cx: &Context<Workspace>) -> Option<Option<Unavailable>> {
    this.launcher_offers(cx)
        .into_iter()
        .find(|offer| offer.surface == Surface::Subagent)
        .map(|offer| offer.unavailable)
}

#[test]
fn a_subagent_the_user_starts_opens_beside_its_thread() {
    run("start_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn start_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            let mut sent = with_models(this, cx);
            this.select(Some(id("a")), cx);
            assert_eq!(subagent_offer(this, cx), Some(None));

            this.open_surface(Surface::Subagent, window, cx);
            assert_eq!(this.panel().tabs().tabs(), [PanelTab::NewSubagent]);
            assert_eq!(starts_from(this), Some(DraftPlace::NewSubagent(id("a"))));
            // Its composer picks what the subagent starts on, not the thread's.
            assert_eq!(
                this.settings_target_in(Pane::Beside),
                Some(Target::NewSubagent(id("a")))
            );
            // Its tab shows the logo of the provider it starts on.
            let driver = |this: &Workspace, cx: &Context<Workspace>| {
                this.tab_driver(&PanelTab::NewSubagent, cx)
            };
            assert_eq!(driver(this, cx).as_deref(), Some("codex"));
            let choice = |this: &Workspace, slug: &str| {
                this.state
                    .models()
                    .iter()
                    .find(|choice| choice.slug == slug)
                    .cloned()
                    .unwrap()
            };
            let claude = choice(this, "claude-model");
            this.pick_model_choice_in(Pane::Beside, &claude, cx);
            assert_eq!(driver(this, cx).as_deref(), Some("claudeAgent"));
            let other = choice(this, "other-model");
            this.pick_model_choice_in(Pane::Beside, &other, cx);
            assert!(sent().is_empty());
            let model = |this: &Workspace, target: Target| {
                let (model, _, _) = this.current_settings(&target).unwrap();
                model.0["model"].clone()
            };
            assert_eq!(model(this, Target::NewSubagent(id("a"))), "other-model");
            assert_eq!(model(this, Target::Thread(id("a"))), "fake-model");

            // Its first message starts it as a subagent of the thread.
            let started = start(this, &mut sent, cx);
            let command = started.id().clone();
            let Command::SubagentStart {
                parent_thread_id,
                model_selection,
                text,
                created_by,
                ..
            } = started
            else {
                panic!("the subagent is started");
            };
            assert_eq!(parent_thread_id, id("a"));
            assert_eq!(model_selection.0["model"], "other-model");
            assert_eq!(text, "Check the tests");
            assert_eq!(created_by, CreatedBy::User);

            // Its tab turns into the subagent's once the shell lists it, even
            // while another thread is on screen.
            this.select(Some(id("b")), cx);
            assert!(this.panel().tabs().is_empty());
            let child = started_subagent_thread(&command);
            list(this, &child, "a", cx);
            assert!(this.panel().tabs().is_empty());
            this.select(Some(id("a")), cx);
            assert_eq!(
                this.panel().tabs().tabs(),
                [PanelTab::Subagent(child.clone())]
            );
            assert_eq!(
                this.stage.conversations.beside.read(cx).open_thread(),
                Some(&child)
            );
            assert_eq!(
                this.settings_target_in(Pane::Beside),
                Some(Target::Thread(child.clone()))
            );

            // The next one starts from the new thread defaults again.
            this.open_surface(Surface::Subagent, window, cx);
            assert_eq!(model(this, Target::NewSubagent(id("a"))), "fake-model");
        });
    });
}

#[test]
fn a_subagent_starts_only_where_the_user_can_start_one() {
    run("refusals_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn refusals_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            let mut sent = with_models(this, cx);
            // A side chat starts none.
            let mut side = test_support::thread("side");
            side.lineage = serde_json::from_value(json!({
                "parentThreadId": "a", "relationshipToParent": "side_chat", "sideChat": true
            }))
            .unwrap();
            this.change_shell(|shell| shell.threads.push(side), cx);
            this.select(Some(id("side")), cx);
            assert_eq!(subagent_offer(this, cx), Some(Some(Unavailable::SideChat)));

            // One the server refuses waits for no tab.
            this.select(Some(id("a")), cx);
            this.open_surface(Surface::Subagent, window, cx);
            let command = start(this, &mut sent, cx).id().clone();
            let message = started_subagent_message(&command);
            this.take(Input::MessageRefused(message), cx);
            list(this, &started_subagent_thread(&command), "a", cx);
            assert_eq!(this.panel().tabs().tabs(), [PanelTab::NewSubagent]);

            // Closed, it lets go of the draft beside the thread.
            this.close_panel_tab(&PanelTab::NewSubagent, cx);
            assert_eq!(starts_from(this), None);
            assert_eq!(this.settings_target_in(Pane::Beside), None);
        });
    });
}

#[test]
fn a_subagent_takes_the_place_of_the_tab_it_was_started_from_alone() {
    run("own_tab_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn own_tab_in_scratch(cx: &mut TestAppContext) {
    type Leave = fn(&mut Workspace, &mut Context<Workspace>);
    let leaves: [(&str, Leave); 2] = [
        ("closed", |this, cx| {
            this.close_panel_tab(&PanelTab::NewSubagent, cx)
        }),
        ("another server", |this, cx| {
            let other = ServerKey("ws://other.invalid".into());
            this.add_server(&other, Backend::unconnected(), Default::default(), cx);
            this.switch_to(&other, cx);
            this.switch_to(&ServerKey(SERVER.into()), cx);
            this.select(Some(id("a")), cx);
        }),
    ];
    let (workspace, cx) = open_window(cx);
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            let mut sent = with_models(this, cx);
            this.select(Some(id("a")), cx);
            for (name, leave) in leaves {
                this.open_surface(Surface::Subagent, window, cx);
                let command = start(this, &mut sent, cx).id().clone();
                leave(this, cx);
                // The next one is about to start, on another model.
                this.open_surface(Surface::Subagent, window, cx);
                let models = this.state.models().iter();
                let other = models.clone().find(|choice| choice.slug == "other-model");
                let other = other.cloned().unwrap();
                this.pick_model_choice_in(Pane::Beside, &other, cx);
                let row = subagent(&started_subagent_thread(&command), "a");
                let sequence = this.shell().sequence + 1;
                let listed = ShellStreamItem::ThreadUpdated {
                    sequence,
                    location: ThreadLocation::Active,
                    thread: Box::new(row),
                };
                this.receive(&ServerKey(SERVER.into()), Event::Shell(listed), cx);
                assert_eq!(
                    this.panel().tabs().tabs(),
                    [PanelTab::NewSubagent],
                    "{name}"
                );
                let starts_on = this.current_settings(&Target::NewSubagent(id("a")));
                assert_eq!(starts_on.unwrap().0.0["model"], "other-model", "{name}");
                this.close_panel_tab(&PanelTab::NewSubagent, cx);
            }
        });
    });
}
