use gpui_kit::{Context, TestAppContext};
use serde_json::json;
use tern_backend::{Backend, Event, RecordedConversation};
use tern_core::panel::PanelTab;
use tern_l10n::Locale;
use tern_protocol::command::Command;
use tern_protocol::ids::ThreadId;
use tern_protocol::shell::{ShellStreamItem, ThreadLocation};

use crate::prefs::{self, Language};
use crate::state::TabChange;
use crate::workspace::test_support::{self, SERVER, open_window};
use crate::workspace::{Pane, ServerKey, Target, Workspace};

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

fn id(id: &str) -> ThreadId {
    ThreadId(id.into())
}

fn subagent(child: &str) -> PanelTab {
    PanelTab::Subagent(id(child))
}

fn beside(this: &Workspace, cx: &Context<Workspace>) -> Option<ThreadId> {
    this.stage
        .conversations
        .beside
        .read(cx)
        .open_thread()
        .cloned()
}

#[test]
fn a_subagent_opens_beside_its_thread_and_goes_with_it() {
    run("subagent_tab_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn subagent_tab_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            this.select(Some(id("a")), cx);
            this.open_subagent_tab(id("one"), cx);
            this.open_subagent_tab(id("two"), cx);
            // The main view keeps the thread.
            assert_eq!(this.state.selected(), Some(&id("a")));
            assert_eq!(
                this.panel().tabs().tabs(),
                [subagent("one"), subagent("two")]
            );
            assert_eq!(beside(this, cx), Some(id("two")));

            // Selecting one again shows the tab it has.
            this.open_subagent_tab(id("one"), cx);
            assert_eq!(this.panel().tabs().tabs().len(), 2);
            assert!(this.panel().tabs().is_active(&subagent("one")));
            assert_eq!(beside(this, cx), Some(id("one")));

            // Another thread shows none of them.
            this.select(Some(id("b")), cx);
            assert!(this.panel().tabs().is_empty());
            assert_eq!(beside(this, cx), None);

            // They come back with their thread, as it left them.
            this.select(Some(id("a")), cx);
            assert_eq!(
                this.panel().tabs().tabs(),
                [subagent("one"), subagent("two")]
            );
            assert!(this.panel().tabs().is_active(&subagent("one")));
            assert_eq!(beside(this, cx), Some(id("one")));

            // Closing the one that shows moves the conversation to the next.
            this.let_go(&subagent("one"), cx);
            assert_eq!(beside(this, cx), Some(id("two")));
            this.let_go(&subagent("two"), cx);
            assert_eq!(beside(this, cx), None);
        });
    });
}

#[test]
fn a_subagent_tab_s_controls_change_the_subagent() {
    run("controls_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn controls_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            let server = ServerKey(SERVER.into());
            let (backend, mut sent) = Backend::record_dispatches();
            this.answer_by(backend);
            let model = |slug: &str| json!({ "slug": slug, "name": slug });
            let config = json!({ "providers": [{
                "instanceId": "codex", "displayName": "Codex", "driver": "codex",
                "enabled": true, "installed": true, "status": "ready",
                "models": [model("fake-model"), model("other-model")]
            }] });
            this.receive(
                &server,
                Event::Config(serde_json::from_value(config).unwrap()),
                cx,
            );
            let mut child = test_support::thread("one");
            child.lineage = serde_json::from_value(
                json!({ "parentThreadId": "a", "relationshipToParent": "subagent" }),
            )
            .unwrap();
            this.change_shell(|shell| shell.threads.push(child), cx);
            this.select(Some(id("a")), cx);
            // Nothing beside the thread, nothing to change there.
            assert_eq!(this.settings_target_in(Pane::Beside), None);

            this.open_subagent_tab(id("one"), cx);
            assert_eq!(
                this.settings_target_in(Pane::Beside),
                Some(Target::Thread(id("one")))
            );
            // The main view's still change the thread.
            assert_eq!(
                this.settings_target_in(Pane::Main),
                Some(Target::Thread(id("a")))
            );
            let other = this
                .state
                .models()
                .iter()
                .find(|choice| choice.slug == "other-model")
                .cloned();
            this.pick_model_choice_in(Pane::Beside, &other.unwrap(), cx);
            let Some(Command::ThreadModelSet { thread_id, .. }) = sent().pop() else {
                panic!("the subagent's model is set");
            };
            assert_eq!(thread_id, id("one"));

            // A side chat keeps what it forked with.
            this.let_go(&subagent("one"), cx);
            this.open_side_chat("a", "one", cx);
            assert_eq!(beside(this, cx), Some(id("one")));
            assert_eq!(this.settings_target_in(Pane::Beside), None);
        });
    });
}

#[test]
fn the_composer_beside_the_thread_follows_the_language() {
    run("language_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn language_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    cx.update(|_, cx| prefs::set_language(Language::English, cx));
    for tab in [
        PanelTab::SideChat(id("side")),
        subagent("one"),
        PanelTab::NewSubagent,
    ] {
        cx.update(|_, cx| {
            workspace.update(cx, |this, cx| {
                this.select(Some(id("a")), cx);
                if let PanelTab::SideChat(side) = &tab {
                    let row = test_support::thread(side.as_str());
                    this.change_shell(|shell| shell.threads.push(row), cx);
                    this.open_side_chat("a", side.as_str(), cx);
                } else {
                    this.change_tabs_here(TabChange::Open(tab.clone()), cx);
                }
            })
        });
        for (language, locale) in [
            (Language::Korean, Locale::Korean),
            (Language::English, Locale::English),
        ] {
            cx.update(|_, cx| prefs::set_language(language, cx));
            let expected = tern_composer_view::text::text(locale).composer_placeholder;
            workspace.read_with(cx, |this, cx| {
                assert_eq!(this.state.beside_tab().as_ref(), Some(&tab));
                for view in [
                    &this.stage.conversations.main,
                    &this.stage.conversations.beside,
                ] {
                    let shown = view.read(cx).shown_placeholder(cx);
                    assert_eq!(shown, expected, "{tab:?} in {locale:?}");
                }
            });
        }
    }
}

#[test]
fn a_subagent_tab_shows_the_logo_of_its_provider() {
    run("tab_logo_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn tab_logo_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            let server = ServerKey(SERVER.into());
            let config = json!({ "providers": [{
                "instanceId": "codex", "displayName": "Codex", "driver": "codex",
                "enabled": true, "installed": true, "status": "ready",
                "models": [{ "slug": "fake-model", "name": "fake-model" }]
            }] });
            this.receive(
                &server,
                Event::Config(serde_json::from_value(config).unwrap()),
                cx,
            );
            let child = |id: &str, instance: &str| {
                let mut child = test_support::thread(id);
                child.lineage = serde_json::from_value(
                    json!({ "parentThreadId": "a", "relationshipToParent": "subagent" }),
                )
                .unwrap();
                child.model_selection =
                    serde_json::from_value(json!({ "instanceId": instance, "model": "m" }))
                        .unwrap();
                child
            };
            let children = [child("one", "codex"), child("two", "gone")];
            this.change_shell(|shell| shell.threads.extend(children), cx);
            this.select(Some(id("a")), cx);
            // The provider that runs it, as its row in the Agents section shows.
            assert_eq!(
                this.tab_driver(&subagent("one"), cx).as_deref(),
                Some("codex")
            );
            // One whose provider is not known keeps the tab's own icon.
            assert_eq!(this.tab_driver(&subagent("two"), cx), None);
            assert_eq!(this.tab_driver(&PanelTab::SideChat(id("one")), cx), None);
        });
    });
}

#[test]
fn what_shows_beside_a_thread_is_followed_each_time_it_changes() {
    run("followed_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn followed_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let (backend, mut asked) = Backend::record_conversations();
    workspace.update(cx, |this, cx| {
        this.answer_by(backend);
        this.select(Some(id("a")), cx);
    });
    let mut besides = || {
        let asked = asked().into_iter();
        let besides = asked.filter_map(|asked| match asked {
            RecordedConversation::OpenSide(thread) => Some(thread.map(|thread| thread.0)),
            _ => None,
        });
        besides.collect::<Vec<_>>()
    };
    let some = |id: &str| Some(id.to_owned());
    assert_eq!(besides(), []);
    // Each that shows is followed, also one that the same update passes through.
    workspace.update(cx, |this, cx| {
        this.open_subagent_tab(id("one"), cx);
        this.open_subagent_tab(id("two"), cx);
    });
    cx.run_until_parked();
    assert_eq!(besides(), [some("one"), some("two")]);

    // Behind another tab it goes on, and going back to it asks for nothing.
    workspace.update(cx, |this, cx| this.open_changes(None, cx));
    cx.run_until_parked();
    workspace.update(cx, |this, cx| {
        assert_eq!(beside(this, cx), Some(id("two")));
        this.change_tabs_here(TabChange::Turned(subagent("two")), cx);
    });
    cx.run_until_parked();
    assert_eq!(besides(), []);

    // It is another stream once the window comes back to the thread in one update.
    workspace.update(cx, |this, cx| {
        this.select(Some(id("b")), cx);
        this.select(Some(id("a")), cx);
        assert_eq!(beside(this, cx), Some(id("two")));
    });
    cx.run_until_parked();
    assert_eq!(besides(), [None, some("two")]);

    // A tab that closes gives way to the next one, and the last to none.
    workspace.update(cx, |this, cx| {
        this.close_panel_tab(&subagent("two"), cx);
        this.close_panel_tab(&subagent("one"), cx);
    });
    cx.run_until_parked();
    assert_eq!(besides(), [some("one"), None]);
}

#[test]
fn the_conversation_beside_has_its_folder_before_what_comes_next() {
    run("folder_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn folder_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    workspace.update(cx, |this, cx| {
        this.select(Some(id("a")), cx);
        this.open_subagent_tab(id("one"), cx);
        let folder = |this: &Workspace, cx: &Context<Workspace>| {
            let beside = this.stage.conversations.beside.read(cx);
            let folder = beside.conversation().read(cx).folder();
            folder.map(|folder| folder.to_string())
        };
        assert_eq!(folder(this, cx).as_deref(), Some(test_support::FOLDER));
        // An item of the thread can come in the same batch as its row, before anything draws.
        let mut row = test_support::thread("one");
        row.worktree_path = Some("/worktree".into());
        let listed = ShellStreamItem::ThreadUpdated {
            sequence: this.shell().sequence + 1,
            location: ThreadLocation::Active,
            thread: Box::new(row),
        };
        this.receive(&ServerKey(SERVER.into()), Event::Shell(listed), cx);
        assert_eq!(folder(this, cx).as_deref(), Some("/worktree"));
    });
}
