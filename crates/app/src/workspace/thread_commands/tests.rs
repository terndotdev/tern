//! A page or the settings over a thread leave it alone, whether its commands
//! come from a shortcut, a menu or the palette, and give it back as they close.

use gpui_kit::component::WindowExt as _;
use gpui_kit::{
    Action, Context, Entity, KeyDownEvent, Keystroke, OwnedMenuItem, PlatformInput, TestAppContext,
    VisualTestContext, Window, px, size,
};
use tern_backend::{Backend, Event};
use tern_connections::servers::ServerKey;
use tern_core::Shell;
use tern_core::panel::{PanelTab, ToolTab};
use tern_protocol::command::Command;
use tern_protocol::ids::{ThreadId, WorkflowRunId};
use tern_protocol::shell::WorkflowOrigin;
use tern_search_view::{ToggleCommandPalette, ToggleFilePicker};
use tern_shortcuts_view::keybindings::Overrides;
use tern_terminal_view::{
    CloseTerminal, NewTerminal, NextTerminal, PreviousTerminal, ToggleTerminal,
};

use crate::keymap::{self, primary_key};
use crate::state::ListingKind;
use crate::workspace::app_menu;
use crate::workspace::test_support::{self, SERVER, open_window, turn_workflows};
use crate::workspace::{Links, Workspace, install_listings};
// Not a glob: gpui's own `test` would stand in for the standard one.
use crate::{
    CopyPullRequestNumber, FloatScreen, RegenerateTitle, StashChanges, SteerQueued,
    ToggleBranchPicker, ToggleChanges, ToggleDevices, ToggleDocker, ToggleModePicker,
    ToggleModelPicker, TogglePin, ToggleProjectSearch, TogglePullRequest, ToggleSettle,
    ToggleSourceControl, ToggleThreadPanel, ToggleWorkspacePicker, UsePreviousWorktree,
};

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

type Act = fn(&mut Workspace, &mut Window, &mut Context<Workspace>);

/// What covers the thread on screen, and how each opens and closes.
const COVERS: [(&str, Act, Act); 5] = [
    ("archive", Workspace::open_archive, Workspace::close_archive),
    (
        "workflows",
        Workspace::open_workflows,
        Workspace::close_workflows,
    ),
    (
        "pull requests",
        |this, window, cx| this.open_listing(ListingKind::Pulls, window, cx),
        Workspace::close_listing,
    ),
    (
        "issues",
        |this, window, cx| this.open_listing(ListingKind::Issues, window, cx),
        Workspace::close_listing,
    ),
    (
        "settings",
        Workspace::open_settings,
        Workspace::close_settings,
    ),
];

/// The commands that work on the thread on screen or on what is beside it.
fn thread_commands() -> Vec<Box<dyn Action>> {
    vec![
        Box::new(TogglePin),
        Box::new(ToggleSettle),
        Box::new(RegenerateTitle),
        Box::new(SteerQueued),
        Box::new(StashChanges),
        Box::new(CopyPullRequestNumber),
        Box::new(ToggleModelPicker),
        Box::new(ToggleModePicker),
        Box::new(ToggleWorkspacePicker),
        Box::new(ToggleBranchPicker),
        Box::new(UsePreviousWorktree),
        Box::new(ToggleFilePicker),
        Box::new(ToggleChanges),
        Box::new(ToggleProjectSearch),
        Box::new(TogglePullRequest),
        Box::new(ToggleSourceControl),
        Box::new(ToggleDocker),
        Box::new(ToggleDevices),
        #[cfg(target_os = "macos")]
        Box::new(tern_devices_view::mac_app_panel::ToggleMacApp),
        Box::new(FloatScreen),
        Box::new(ToggleThreadPanel),
        Box::new(ToggleTerminal),
        Box::new(NewTerminal),
        Box::new(CloseTerminal),
        Box::new(NextTerminal),
        Box::new(PreviousTerminal),
    ]
}

fn is_for_thread(action: &dyn Action) -> bool {
    thread_commands()
        .iter()
        .any(|command| command.partial_eq(action))
}

/// A window on the thread `a` with tern's shortcuts and menus, and what its
/// server is asked.
fn open(
    cx: &mut TestAppContext,
) -> (
    Entity<Workspace>,
    impl FnMut() -> Vec<Command>,
    &mut VisualTestContext,
) {
    let (workspace, cx) = open_window(cx);
    cx.simulate_resize(size(px(1400.), px(900.)));
    let (backend, sent) = Backend::record_dispatches();
    cx.update(|window, cx| {
        window.activate_window();
        cx.set_global(Links(workspace.downgrade()));
        install_listings(cx);
        keymap::apply(cx);
        crate::set_menus(cx);
        turn_workflows(true, &workspace, cx);
        workspace.update(cx, |this, cx| {
            this.answer_by(backend);
            this.select(Some(ThreadId("a".into())), cx);
            this.stage.chrome.focus_handle.focus(window, cx);
        });
    });
    draw(cx);
    (workspace, sent, cx)
}

fn act(act: Act, workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    cx.update(|window, cx| workspace.update(cx, |this, cx| act(this, window, cx)));
    draw(cx);
}

/// Whether anything hears `action`, which macOS goes by for its menu item.
fn works(action: &dyn Action, cx: &mut VisualTestContext) -> bool {
    cx.update(|window, cx| window.is_action_available(action, cx))
}

/// What the commands change in the window.
fn state(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> String {
    let asks = cx.update(|window, cx| window.has_active_dialog(cx));
    workspace.read_with(cx, |this, cx| {
        format!(
            "{:?}",
            (
                this.state.selected(),
                this.panel().tabs().tabs(),
                this.panel().tabs().is_shown(),
                this.drawer_is_open(),
                this.state.thread_panel_open(),
                (
                    this.state.open_picker(),
                    this.stage.pickers.model.read(cx).is_open(),
                ),
                asks,
            )
        )
    })
}

#[test]
fn the_threads_commands_rest_while_it_is_covered() {
    run("rest_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn rest_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut sent, cx) = open(cx);
    let commands = thread_commands();
    let keys = [
        primary_key!("shift-p"),
        primary_key!("shift-s"),
        primary_key!("shift-enter"),
        primary_key!("shift-m"),
        primary_key!("shift-a"),
        primary_key!("p"),
        primary_key!("d"),
        primary_key!("shift-f"),
        primary_key!("j", "ctrl-shift-j"),
        primary_key!("shift-b"),
    ];
    sent();
    let before = state(&workspace, cx);
    for (name, open, close) in COVERS {
        act(open, &workspace, cx);
        for command in &commands {
            assert!(!works(command.as_ref(), cx), "{command:?} over {name}");
            cx.update(|window, cx| window.dispatch_action(command.boxed_clone(), cx));
        }
        for key in keys {
            cx.simulate_keystrokes(key);
        }
        draw(cx);
        assert_eq!(state(&workspace, cx), before, "{name}");
        assert!(sent().is_empty(), "{name}");

        act(close, &workspace, cx);
        for command in &commands {
            assert!(works(command.as_ref(), cx), "{command:?} after {name}");
        }
        cx.simulate_keystrokes(primary_key!("shift-p"));
        let asked = sent();
        let [pin @ Command::ThreadPin { .. }] = asked.as_slice() else {
            panic!("{asked:?} after {name}");
        };
        // While it waits for the answer, the next one would not go.
        workspace.update(cx, |this, cx| {
            let taken = Event::CommandTaken(pin.id().clone(), 1);
            this.receive(&ServerKey(SERVER.into()), taken, cx);
        });
        cx.simulate_keystrokes(primary_key!("shift-b"));
        assert_ne!(state(&workspace, cx), before, "after {name}");
        cx.simulate_keystrokes(primary_key!("shift-b"));
        assert_eq!(state(&workspace, cx), before, "after {name}");
    }
}

/// A command the menus or the palette have, by its name there.
type Offered = (String, Box<dyn Action>);

/// The commands of the menus that can be used, as tern draws them, and those
/// of the palette.
fn offered(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> [Vec<Offered>; 2] {
    cx.update(|_, cx| {
        let this = workspace.read(cx);
        let mut menus = Vec::new();
        for menu in 0..cx.get_menus().unwrap().len() {
            let page = app_menu::page(&[menu], this.covers_thread(), cx).unwrap();
            for item in page.items {
                if let OwnedMenuItem::Action {
                    name,
                    action,
                    disabled: false,
                    ..
                } = item
                {
                    menus.push((name, action));
                }
            }
        }
        let palette = this.palette_commands(cx).into_iter();
        let palette = palette.map(|command| (command.label.to_string(), command.action));
        [menus, palette.collect()]
    })
}

#[test]
fn the_menus_and_the_palette_offer_only_what_works() {
    run("offered_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn offered_in_scratch(cx: &mut TestAppContext) {
    let (workspace, _, cx) = open(cx);
    let names = |offered: &[Offered]| -> Vec<String> {
        offered.iter().map(|(name, _)| name.clone()).collect()
    };
    let before = offered(&workspace, cx);
    // What is not the thread's stays, in its order, and is heard as before.
    let others = before.each_ref().map(|offered| {
        let others = offered.iter();
        let others = others.filter(|(_, action)| !is_for_thread(action.as_ref()));
        let others: Vec<_> = others
            .map(|(name, action)| (name.clone(), works(action.as_ref(), cx)))
            .collect();
        assert!(others.len() < offered.len());
        others
    });
    for (name, open, close) in COVERS {
        act(open, &workspace, cx);
        let now = offered(&workspace, cx).map(|offered| {
            let offered = offered.into_iter();
            let offered = offered.map(|(name, action)| (name, works(action.as_ref(), cx)));
            offered.collect::<Vec<_>>()
        });
        assert_eq!(now, others, "over {name}");
        act(close, &workspace, cx);
        let after = offered(&workspace, cx);
        for (before, after) in before.iter().zip(&after) {
            assert_eq!(names(before), names(after), "after {name}");
        }
    }
}

/// Presses the shortcut that opens files, with the palette open, and says
/// whether the palette made way for the file picker.
fn goes_to_file(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    cx.dispatch_action(ToggleCommandPalette);
    draw(cx);
    cx.simulate_keystrokes(primary_key!("p"));
    draw(cx);
    let picks = workspace.read_with(cx, |this, _| {
        let files = this.stage.modals.files.as_ref();
        files.is_some_and(|files| files.picker.upgrade().is_some())
    });
    assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
    cx.update(|window, cx| window.close_all_dialogs(cx));
    draw(cx);
    picks
}

#[test]
fn the_palette_goes_to_a_file_only_where_it_offers_that() {
    run("file_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn file_in_scratch(cx: &mut TestAppContext) {
    let (workspace, _, cx) = open(cx);
    for (name, open, close) in COVERS {
        act(open, &workspace, cx);
        assert!(!goes_to_file(&workspace, cx), "{name}");
        act(close, &workspace, cx);
        assert!(goes_to_file(&workspace, cx), "after {name}");
    }
}

#[test]
fn a_resting_shortcut_types_nothing() {
    run("types_in_scratch");
}

/// The text of the field with focus.
fn text(cx: &mut VisualTestContext) -> String {
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(String::new()));
    cx.simulate_keystrokes(primary_key!("a"));
    cx.simulate_keystrokes(primary_key!("c"));
    cx.read_from_clipboard()
        .and_then(|item| item.text())
        .unwrap_or_default()
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn types_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut sent, cx) = open(cx);
    cx.update(|_, cx| {
        let keys = serde_json::json!({"thread.settle": "alt-s"});
        keymap::set(Overrides::read(Some(&keys), keymap::commands()), cx);
    });
    sent();
    // The archive has no field.
    for (name, open, close) in COVERS.into_iter().skip(1) {
        act(open, &workspace, cx);
        cx.simulate_keystrokes(primary_key!("f"));
        draw(cx);
        // What Option-S types on a Mac, and what a key with no command does.
        cx.simulate_keystrokes("a alt-s->ß b alt-l->¬");
        assert_eq!(text(cx), "ab¬", "{name}");
        assert!(sent().is_empty(), "{name}");
        // Windows prefers what AltGr types over a shortcut in a field.
        let typed = cx.update(|window, cx| {
            let event = PlatformInput::KeyDown(KeyDownEvent {
                keystroke: Keystroke::parse("alt-s->ß").unwrap(),
                is_held: false,
                prefer_character_input: true,
            });
            window.dispatch_event(event, cx).propagate
        });
        assert!(typed, "{name}");
        act(close, &workspace, cx);
    }
}

#[test]
fn the_panel_beside_a_page_keeps_its_own_keys() {
    run("beside_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn beside_in_scratch(cx: &mut TestAppContext) {
    let (workspace, _, cx) = open(cx);
    act(
        |this, window, cx| {
            this.toggle_changes(cx);
            this.open_terminal_in_panel(window, cx);
        },
        &workspace,
        cx,
    );
    let tabs = |cx: &mut VisualTestContext| {
        workspace.read_with(cx, |this, _| {
            assert!(!this.drawer_is_open());
            let tabs = this.panel().tabs().tabs().iter();
            tabs.filter(|tab| matches!(tab, PanelTab::Terminal(_)))
                .count()
        })
    };
    let changes = PanelTab::Tool(ToolTab::Changes);
    let new = primary_key!("t", "ctrl-shift-t");
    let close = primary_key!("w", "ctrl-shift-w");
    for (_, open, close_page) in &COVERS[2..4] {
        act(*open, &workspace, cx);
        // The panel's button in the top bar shows it, and puts it away.
        for shows in [true, false, true] {
            act(Workspace::toggle_right_panel, &workspace, cx);
            let shown = workspace.read_with(cx, |this, _| this.listing_panel_shown());
            assert_eq!(shown, shows);
        }
        // Whether or not the keys are in it, what opens tools rests.
        cx.simulate_keystrokes(primary_key!("d"));
        cx.simulate_keystrokes(primary_key!("j", "ctrl-shift-j"));
        draw(cx);
        assert_eq!(tabs(cx), 1);
        cx.update(|window, cx| {
            workspace.update(cx, |this, cx| {
                let Some(PanelTab::Terminal(id)) = this.panel().tabs().active().cloned() else {
                    panic!("the terminal shows");
                };
                this.show_panel_terminal(&id, window, cx);
            });
        });
        draw(cx);
        cx.simulate_keystrokes(primary_key!("d"));
        cx.simulate_keystrokes(primary_key!("j", "ctrl-shift-j"));
        draw(cx);
        assert_eq!(tabs(cx), 1);
        workspace.read_with(cx, |this, _| {
            assert!(!this.panel().tabs().is_active(&changes))
        });

        cx.simulate_keystrokes(new);
        draw(cx);
        assert_eq!(tabs(cx), 2);
        let at = |cx: &mut VisualTestContext| {
            workspace.read_with(cx, |this, _| this.panel().tabs().active().cloned())
        };
        let last = at(cx);
        cx.simulate_keystrokes("ctrl-tab");
        draw(cx);
        assert_ne!(at(cx), last);
        cx.simulate_keystrokes("ctrl-shift-tab");
        draw(cx);
        assert_eq!(at(cx), last);
        cx.simulate_keystrokes(close);
        draw(cx);
        assert_eq!(tabs(cx), 1);
        act(*close_page, &workspace, cx);
    }
}

#[test]
fn a_steps_thread_takes_its_commands() {
    run("step_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn step_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut sent, cx) = open(cx);
    act(
        |this, window, cx| {
            let origin = WorkflowOrigin {
                environment_id: "home".into(),
                run_id: WorkflowRunId("run-1".into()),
                workflow: "second-opinion".into(),
                step: "compare".into(),
            };
            let change = |shell: &mut Shell| {
                shell.threads[1].lineage.workflow_step = Some(true);
                shell.threads[1].workflow_run = Some(origin);
            };
            this.change_shell(change, cx);
            this.open_workflows(window, cx);
        },
        &workspace,
        cx,
    );
    act(
        |this, _, cx| {
            this.open_beside_workflows(|this, cx| this.select(Some(ThreadId("b".into())), cx), cx)
        },
        &workspace,
        cx,
    );
    // The thread has the page's place, beside the list of the workflows.
    assert!(workspace.read_with(cx, |this, _| this.state.lists_workflows()));
    sent();
    cx.simulate_keystrokes(primary_key!("shift-p"));
    let pins = |command: &Command| match command {
        Command::ThreadPin { thread_id, .. } => Some(thread_id.0.clone()),
        _ => None,
    };
    assert_eq!(
        sent().iter().filter_map(pins).collect::<Vec<_>>(),
        ["b".to_owned()]
    );
}
