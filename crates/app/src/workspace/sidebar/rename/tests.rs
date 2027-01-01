//! The rename shortcut with the focus in the sidebar, and everywhere else,
//! where the key belongs to what has the focus.

use gpui_kit::component::WindowExt as _;
use gpui_kit::{
    Entity, EntityInputHandler as _, Focusable as _, KeyDownEvent, KeyUpEvent, Keystroke,
    TestAppContext, VisualTestContext,
};
use tern_backend::{Backend, Recorded};
use tern_connections::servers::{ServerKey, ServerProject};
use tern_protocol::command::Command;
use tern_protocol::ids::ThreadId;
use tern_scheduled::workflows::Command as WorkflowCommand;

use crate::keymap::{self, PRIMARY_IS_CONTROL, RENAME_KEY};
use crate::prefs;
use crate::workspace::Workspace;
use crate::workspace::test_support::{
    self, SERVER, open_window, receive_workflows, turn_workflows,
};

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

/// A window with tern's shortcuts bound, and the new titles its server is
/// asked for, by thread.
fn open(
    cx: &mut TestAppContext,
) -> (
    Entity<Workspace>,
    impl FnMut() -> Vec<(String, String)>,
    &mut VisualTestContext,
) {
    let (workspace, cx) = open_window(cx);
    let (backend, mut requests) = Backend::record_requests();
    cx.update(|window, cx| {
        window.activate_window();
        keymap::apply(cx);
        workspace.update(cx, |this, _| {
            this.answer_by(backend);
        });
    });
    draw(cx);
    let renames = move || {
        requests()
            .into_iter()
            .filter_map(|request| match request {
                Recorded::Dispatch(Command::ThreadRename {
                    thread_id, title, ..
                }) => Some((thread_id.0, title)),
                _ => None,
            })
            .collect()
    };
    (workspace, renames, cx)
}

fn click(row: &'static str, modifiers: gpui_kit::Modifiers, cx: &mut VisualTestContext) {
    let bounds = cx.debug_bounds(row);
    let row = bounds.unwrap_or_else(|| panic!("{row} is not on screen"));
    cx.simulate_click(row.center(), modifiers);
    draw(cx);
}

fn hold(key: &'static str, is_held: bool, cx: &mut VisualTestContext) {
    cx.simulate_event(KeyDownEvent {
        keystroke: Keystroke::parse(key).unwrap(),
        is_held,
        prefer_character_input: false,
    });
    draw(cx);
}

fn release(key: &'static str, cx: &mut VisualTestContext) {
    cx.simulate_event(KeyUpEvent {
        keystroke: Keystroke::parse(key).unwrap(),
    });
    draw(cx);
}

fn press(key: &'static str, cx: &mut VisualTestContext) {
    hold(key, false, cx);
    release(key, cx);
}

fn asks(cx: &mut VisualTestContext) -> bool {
    cx.update(|window, cx| window.has_active_dialog(cx))
}

fn sidebar_has_focus(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    cx.update(|window, cx| {
        workspace
            .read(cx)
            .stage
            .chrome
            .sidebar
            .focus
            .is_focused(window)
    })
}

fn focus_sidebar(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        let focus = workspace.read(cx).stage.chrome.sidebar.focus.clone();
        window.focus(&focus, cx);
    });
    draw(cx);
}

#[test]
fn the_key_renames_the_selected_thread() {
    run("renames_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn renames_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut renames, cx) = open(cx);
    click("sidebar-thread-b", Default::default(), cx);
    assert!(sidebar_has_focus(&workspace, cx));

    // The old title is selected, so typing replaces it.
    press(RENAME_KEY, cx);
    assert!(asks(cx));
    cx.simulate_input("New title");
    hold("enter", false, cx);
    assert!(!asks(cx));
    assert_eq!(renames(), [("b".to_owned(), "New title".to_owned())]);
    assert!(sidebar_has_focus(&workspace, cx));
    // The key that saved is still down: it does not ask again.
    hold("enter", true, cx);
    release("enter", cx);
    assert!(!asks(cx));

    // Escape keeps the title, and the next press asks again.
    for _ in 0..2 {
        press(RENAME_KEY, cx);
        assert!(asks(cx));
        cx.simulate_input("Not kept");
        press("escape", cx);
        assert!(!asks(cx));
        assert!(sidebar_has_focus(&workspace, cx));
    }
    assert!(renames().is_empty());
}

#[test]
fn a_held_key_asks_once_and_saves_nothing() {
    run("held_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn held_in_scratch(cx: &mut TestAppContext) {
    let (_, mut renames, cx) = open(cx);
    click("sidebar-thread-a", Default::default(), cx);
    // Return opens the dialog on macOS and saves in it.
    hold(RENAME_KEY, false, cx);
    for _ in 0..3 {
        hold(RENAME_KEY, true, cx);
        assert!(asks(cx));
    }
    release(RENAME_KEY, cx);
    cx.simulate_input("New title");
    press("enter", cx);
    assert!(!asks(cx));
    assert_eq!(renames(), [("a".to_owned(), "New title".to_owned())]);
}

#[test]
fn a_field_a_button_and_a_page_keep_the_key() {
    run("elsewhere_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn elsewhere_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut renames, cx) = open(cx);
    click("sidebar-thread-a", Default::default(), cx);

    // The sidebar's search and the composer, with text typed and with a
    // syllable an input method still composes.
    let search = workspace.read_with(cx, |this, _| this.stage.chrome.sidebar.search.clone());
    let composer = workspace.read_with(cx, |this, _| this.stage.conversations.main.clone());
    for composing in [false, true] {
        cx.update(|window, cx| search.focus_handle(cx).focus(window, cx));
        draw(cx);
        search.update_in(cx, |field, window, cx| {
            field.set_value("", window, cx);
            if composing {
                field.replace_and_mark_text_in_range(None, "a", Some(1..1), window, cx);
            }
        });
        for key in [RENAME_KEY, "enter"] {
            press(key, cx);
            assert!(!asks(cx), "{key} in the search, composing: {composing}");
        }
        search.update_in(cx, |field, window, cx| field.set_value("", window, cx));

        composer.update_in(cx, |view, window, cx| view.focus_composer(window, cx));
        draw(cx);
        if composing {
            cx.update(|window, cx| {
                let Some(gpui_kit::component::input::AnyInputState::Textarea(field)) =
                    window.focused_input(cx)
                else {
                    panic!("the composer has the focus");
                };
                field.update(cx, |field, cx| {
                    field.replace_and_mark_text_in_range(None, "한", Some(1..1), window, cx)
                });
            });
        }
        for key in [RENAME_KEY, "enter"] {
            press(key, cx);
            assert!(!asks(cx), "{key} in the composer, composing: {composing}");
        }
    }

    // A button of the sidebar the Tab key went to takes Return itself.
    focus_sidebar(&workspace, cx);
    cx.update(|window, cx| {
        window.focus_next(cx);
        window.focus_next(cx);
    });
    draw(cx);
    assert!(cx.update(|window, cx| {
        let this = workspace.read(cx);
        this.stage.chrome.sidebar.focus.contains_focused(window, cx)
            && !this.stage.chrome.sidebar.focus.is_focused(window)
            && !search.focus_handle(cx).is_focused(window)
    }));
    hold(RENAME_KEY, false, cx);
    assert!(!asks(cx));

    // The archive, in place of the conversation.
    cx.update(|window, cx| workspace.update(cx, |this, cx| this.open_archive(window, cx)));
    draw(cx);
    for key in [RENAME_KEY, "enter"] {
        press(key, cx);
        assert!(!asks(cx), "{key} in the archive");
    }
    cx.update(|window, cx| workspace.update(cx, |this, cx| this.close_archive(window, cx)));

    // A dialog over the sidebar.
    focus_sidebar(&workspace, cx);
    cx.update(|window, cx| {
        let project = workspace.read(cx).shell().projects[0].clone();
        super::rename_project_dialog(
            ServerProject::new(ServerKey(SERVER.into()), project.id),
            project.title.into(),
            workspace.downgrade(),
            window,
            cx,
        );
    });
    draw(cx);
    press(RENAME_KEY, cx);
    cx.simulate_input("Typed");
    press("enter", cx);
    assert!(renames().is_empty());
}

#[test]
fn the_key_needs_one_thread_the_list_shows() {
    run("one_shown_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn one_shown_in_scratch(cx: &mut TestAppContext) {
    let (workspace, _, cx) = open(cx);
    // Nothing is selected.
    focus_sidebar(&workspace, cx);
    press(RENAME_KEY, cx);
    assert!(!asks(cx));

    // Where another key renames, Return does not.
    click("sidebar-thread-a", Default::default(), cx);
    if PRIMARY_IS_CONTROL {
        press("enter", cx);
        assert!(!asks(cx));
    }

    // Several threads are picked.
    let toggle = Keystroke::parse(keymap::primary_key!("a"))
        .unwrap()
        .modifiers;
    click("sidebar-thread-b", toggle, cx);
    press(RENAME_KEY, cx);
    assert!(!asks(cx));
    press("enter", cx);
    assert!(workspace.read_with(cx, |this, _| this.state.picked().len() == 2));
    // One of them is left, which is not the one on screen.
    click("sidebar-thread-a", toggle, cx);
    let opened = |cx: &mut VisualTestContext| {
        workspace.read_with(cx, |this, _| this.state.selected().cloned().unwrap().0)
    };
    assert_eq!(opened(cx), "a");
    if PRIMARY_IS_CONTROL {
        let search = workspace.read_with(cx, |this, _| this.stage.chrome.sidebar.search.clone());
        cx.update(|window, cx| search.focus_handle(cx).focus(window, cx));
        draw(cx);
        press("enter", cx);
        assert_eq!(opened(cx), "a");
        focus_sidebar(&workspace, cx);
        hold("enter", true, cx);
        release("enter", cx);
        press("shift-enter", cx);
        assert_eq!(opened(cx), "a");
        press("enter", cx);
        assert_eq!(opened(cx), "b");
        assert!(workspace.read_with(cx, |this, _| this.state.picked().is_empty()));
        assert!(sidebar_has_focus(&workspace, cx));
        assert!(!asks(cx));
    }
    press(RENAME_KEY, cx);
    assert!(asks(cx));
    press("escape", cx);
    click("sidebar-thread-a", Default::default(), cx);

    // Its group is folded, and open again.
    let group = workspace.read_with(cx, |this, cx| {
        let project = &this.shell().projects[0];
        tern_sidebar::groups::group_key(project, &prefs::get(cx).sidebar)
    });
    for folded in [true, false] {
        cx.update(|_, cx| prefs::toggle_group(&group, cx));
        draw(cx);
        press(RENAME_KEY, cx);
        assert_eq!(asks(cx), !folded);
        press("escape", cx);
    }

    // It was archived or deleted meanwhile.
    workspace.update(cx, |this, cx| {
        let gone = ThreadId("a".into());
        this.change_shell(|shell| shell.threads.retain(|row| row.id != gone), cx);
        cx.notify();
    });
    draw(cx);
    press(RENAME_KEY, cx);
    assert!(!asks(cx));
}

#[test]
fn the_contexts_are_the_sidebars_and_the_pages() {
    let contexts = [
        crate::workspace::find::SIDEBAR_CONTEXT,
        tern_scheduled_view::workflows::CONTEXT,
    ];
    assert_eq!(super::RENAME_CONTEXT, contexts.join(" || "));
}

#[test]
fn the_key_renames_the_open_run() {
    run("run_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn run_in_scratch(cx: &mut TestAppContext) {
    let (workspace, _, cx) = open(cx);
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            receive_workflows(this, &ServerKey(SERVER.into()), cx);
        });
        turn_workflows(true, &workspace, cx);
    });
    draw(cx);
    click("sidebar-tab-workflows", Default::default(), cx);
    // No run is open, so there is nothing for it.
    focus_sidebar(&workspace, cx);
    press(RENAME_KEY, cx);
    assert!(!asks(cx));

    let title = |cx: &mut VisualTestContext| {
        workspace.read_with(cx, |this, _| {
            let sent = this.state.workflows().unwrap().commands();
            sent.iter().find_map(|sent| match sent.command() {
                WorkflowCommand::Rename(input) => Some(input.title.clone()),
                _ => None,
            })
        })
    };
    // The run's row in the page's list has the focus once it is opened, and the
    // sidebar on request.
    for (name, in_sidebar) in [("Queues", false), ("Caches", true)] {
        click("workflow-run-run-2", Default::default(), cx);
        if in_sidebar {
            focus_sidebar(&workspace, cx);
        }
        press(RENAME_KEY, cx);
        assert!(asks(cx), "{name}");
        cx.simulate_input(name);
        hold("enter", false, cx);
        assert!(!asks(cx));
        assert_eq!(title(cx).as_deref(), Some(name));
        // The key that saved is still down: it does not ask again.
        hold("enter", true, cx);
        release("enter", cx);
        assert!(!asks(cx));
    }

    // What else is in the page's list keeps the key.
    click("workflow-fold-ended", Default::default(), cx);
    press(RENAME_KEY, cx);
    assert!(!asks(cx));
}
