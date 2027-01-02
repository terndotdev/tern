//! What becomes of a thread's terminals in the window as their output comes,
//! as they end, and as the user goes elsewhere and back.

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    Context, ElementId, Entity, Focusable as _, Modifiers, MouseButton, MouseUpEvent,
    PlatformInput, TestAppContext, VisualTestContext, point, px, size,
};
use serde_json::json;
use tern_backend::{Backend, ConnectionStatus, Event};
use tern_connections::servers::ServerKey;
use tern_core::Shell;
use tern_core::panel::PanelTab;
use tern_panel_view::placement::PanelMode;
use tern_protocol::ids::ThreadId;
use tern_protocol::terminal::{AttachEvent, MetadataEvent, SessionStatus, TerminalSummary};
use tern_terminal::server::TerminalEvent;
use tern_terminal_view::TerminalView;
use tern_terminal_view::terminal_view::{TerminalCopy, TerminalSelectAll};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::oneshot;

use crate::prefs;
use crate::state::{Refocus, TerminalAct, TerminalAsk};
use crate::workspace::events::Incoming;
use crate::workspace::test_support::{self, SERVER, follow_channel, open_window, open_window_with};
use crate::workspace::{Window, Workspace};

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

fn id(id: &str) -> ThreadId {
    ThreadId(id.into())
}

fn terminal(id: &str) -> PanelTab {
    PanelTab::Terminal(id.into())
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.run_until_parked();
}

/// What the user does by the controls of a terminal alone.
impl Workspace {
    fn select_terminal(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let select = TerminalAct::Select(id.into());
        self.ask_of_terminals(TerminalAsk::Act(select), window, cx);
    }

    fn move_terminal_to_panel(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let ask = TerminalAsk::Act(super::to_panel(Some(id.into())));
        self.ask_of_terminals(ask, window, cx);
    }

    fn move_terminal_to_drawer(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let ask = TerminalAsk::Act(TerminalAct::ToDrawer(id.into()));
        self.ask_of_terminals(ask, window, cx);
    }
}

/// Does `act` as the user would, and draws what comes of it.
fn act(
    workspace: &Entity<Workspace>,
    cx: &mut VisualTestContext,
    act: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>),
) {
    cx.update(|window, cx| workspace.update(cx, |this, cx| act(this, window, cx)));
    draw(cx);
}

/// The terminals that have a view, which follows its shell once it is drawn, in
/// the order of their threads and names.
fn views(this: &Workspace) -> Vec<(String, String)> {
    let views = this.state.open().terminals.into_iter().map(|id| {
        assert!(this.stage.terminals.view(id).is_some());
        let (thread, name) = this.state.terminal(id).unwrap().key;
        (thread.0.clone(), name.clone())
    });
    let mut views: Vec<_> = views.collect();
    views.sort();
    views
}

fn focused(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<(String, Refocus)> {
    cx.update(|window, cx| workspace.read(cx).focused_terminal(window, cx))
}

/// Whether the conversation's composer has the keys, which this leaves as they are.
fn composer_has_focus(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    cx.update(|window, cx| {
        let has = window.focused(cx);
        let conversation = workspace.read(cx).stage.conversations.main.clone();
        conversation.update(cx, |view, cx| view.focus_composer(window, cx));
        let composer = window.focused(cx);
        match &has {
            Some(has) => window.focus(has, cx),
            None => window.blur(cx),
        }
        has.is_some() && has == composer
    })
}

/// How the drawer shows on the next launch.
fn kept_mode(cx: &mut VisualTestContext) -> PanelMode {
    cx.update(|_, cx| prefs::get(cx).panels.terminal.mode)
}

fn view(
    workspace: &Entity<Workspace>,
    id: &str,
    cx: &mut VisualTestContext,
) -> Entity<TerminalView> {
    let view = workspace.read_with(cx, |this, _| this.terminal_view(id));
    view.unwrap_or_else(|| panic!("{id} has a view"))
}

/// All that the terminal shows and keeps to scroll back to, by its own Copy.
fn text(view: &Entity<TerminalView>, cx: &mut VisualTestContext) -> String {
    cx.update(|window, cx| view.read(cx).focus_handle(cx).focus(window, cx));
    draw(cx);
    cx.dispatch_action(TerminalSelectAll);
    cx.dispatch_action(TerminalCopy);
    let copied = cx.update(|_, cx| cx.read_from_clipboard());
    copied.and_then(|item| item.text()).unwrap_or_default()
}

fn send(to: &UnboundedSender<Incoming>, event: TerminalEvent) {
    assert!(to.send(Incoming::Terminal(event)).is_ok());
}

fn attach(thread: &str, terminal: &str, event: AttachEvent) -> TerminalEvent {
    TerminalEvent::Attach {
        thread: id(thread),
        terminal: terminal.into(),
        event,
        read: None,
    }
}

fn snapshot(thread: &str, terminal: &str, history: &str) -> TerminalEvent {
    let mut snapshot = tern_terminal::testing::snapshot(id(thread), terminal);
    snapshot.history = history.into();
    attach(thread, terminal, AttachEvent::Snapshot { snapshot })
}

fn exited(thread: &str, terminal: &str) -> TerminalEvent {
    attach(thread, terminal, AttachEvent::Exited { exit_code: None })
}

/// Sends a piece of output, and gives what tells the backend to read on.
fn output(
    to: &UnboundedSender<Incoming>,
    thread: &str,
    terminal: &str,
    data: &str,
) -> oneshot::Receiver<()> {
    let (read, taken) = oneshot::channel();
    let event = TerminalEvent::Attach {
        thread: id(thread),
        terminal: terminal.into(),
        event: AttachEvent::Output { data: data.into() },
        read: Some(read),
    };
    send(to, event);
    taken
}

fn is_taken(taken: &mut oneshot::Receiver<()>) -> bool {
    matches!(taken.try_recv(), Err(oneshot::error::TryRecvError::Closed))
}

/// The server's list with these terminals, each as its thread and its name.
fn listed(terminals: &[(&str, &str)]) -> TerminalEvent {
    let terminals = terminals
        .iter()
        .map(|(thread, terminal)| TerminalSummary {
            thread_id: id(thread),
            terminal_id: (*terminal).into(),
            status: SessionStatus::Running,
            has_running_subprocess: false,
            label: String::new(),
        })
        .collect();
    TerminalEvent::Metadata(MetadataEvent::Snapshot { terminals })
}

fn removed(thread: &str, terminal: &str) -> TerminalEvent {
    TerminalEvent::Metadata(MetadataEvent::Remove {
        thread_id: id(thread),
        terminal_id: terminal.into(),
    })
}

/// A window on the thread `a`, and the end its server sends to.
fn on_a_thread(
    cx: &mut TestAppContext,
) -> (
    Entity<Workspace>,
    UnboundedSender<Incoming>,
    &mut VisualTestContext,
) {
    let (workspace, cx) = open_window(cx);
    let to = follow_channel(&workspace, cx);
    cx.update(|window, cx| {
        window.activate_window();
        tern_terminal_view::terminal_view::init(cx);
    });
    act(&workspace, cx, |this, _, cx| this.select(Some(id("a")), cx));
    (workspace, to, cx)
}

#[test]
fn output_is_whole_wherever_the_terminal_and_the_user_go() {
    run("output_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn output_in_scratch(cx: &mut TestAppContext) {
    let (workspace, to, cx) = on_a_thread(cx);
    act(&workspace, cx, |this, window, cx| {
        this.toggle_terminal(window, cx);
    });
    let first = view(&workspace, "term-1", cx);
    send(&to, snapshot("a", "term-1", ""));

    let mut read = Vec::new();
    let mut print = |line: &str, cx: &mut VisualTestContext| {
        // Two pieces that come in one batch.
        for piece in [line, "\r\n"] {
            read.push(output(&to, "a", "term-1", piece));
        }
        cx.run_until_parked();
    };
    print("in the drawer", cx);
    act(&workspace, cx, |this, window, cx| {
        this.move_terminal_to_panel("term-1", window, cx);
    });
    print("in the panel", cx);
    act(&workspace, cx, |this, _, cx| this.select(Some(id("b")), cx));
    print("beside another thread", cx);
    let other = ServerKey("wss://other.invalid".into());
    act(&workspace, cx, |this, _, cx| {
        this.add_server(&other, Backend::unconnected(), Shell::default(), cx);
        this.switch_to(&other, cx);
    });
    print("beside another server", cx);
    act(&workspace, cx, |this, _, cx| {
        this.switch_to(&ServerKey(SERVER.into()), cx);
        this.select(Some(id("a")), cx);
    });
    print("back again", cx);
    act(&workspace, cx, |this, window, cx| {
        this.move_terminal_to_drawer("term-1", window, cx);
    });
    print("in the drawer again", cx);

    assert!(read.iter_mut().all(is_taken));
    assert_eq!(view(&workspace, "term-1", cx), first);
    let lines = [
        "in the drawer",
        "in the panel",
        "beside another thread",
        "beside another server",
        "back again",
        "in the drawer again",
    ];
    assert_eq!(text(&first, cx).trim_end(), lines.join("\n"));

    // The next connection sends all of it again.
    for status in [
        ConnectionStatus::Disconnected("lost".into()),
        ConnectionStatus::Connected,
    ] {
        let status = Incoming::Backend(Box::new(Event::Status(status)));
        assert!(to.send(status).is_ok());
    }
    send(&to, listed(&[("a", "term-1")]));
    let history = lines.join("\r\n") + "\r\n";
    send(&to, snapshot("a", "term-1", &history));
    let mut after = output(&to, "a", "term-1", "after the connection was lost");
    draw(cx);
    assert!(is_taken(&mut after));
    assert_eq!(view(&workspace, "term-1", cx), first);
    let all = [&lines[..], &["after the connection was lost"]].concat();
    assert_eq!(text(&first, cx).trim_end(), all.join("\n"));
}

#[test]
fn a_terminal_keeps_the_lines_that_were_set_when_it_was_opened() {
    run("lines_in_scratch");
}

/// The settings of a server come apart from its terminals, before or after them.
#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn lines_in_scratch(cx: &mut TestAppContext) {
    let (workspace, to, cx) = on_a_thread(cx);
    let set = |lines: u32, cx: &mut VisualTestContext| {
        let config = json!({ "providers": [], "settings": { "terminalScrollbackLines": lines } });
        let config = Event::Config(serde_json::from_value(config).unwrap());
        assert!(to.send(Incoming::Backend(Box::new(config))).is_ok());
        draw(cx);
    };
    let history: String = (1..=12_000).map(|line| format!("{line}\r\n")).collect();
    let show = |terminal: &str, cx: &mut VisualTestContext| {
        send(&to, snapshot("a", terminal, &history));
        draw(cx);
    };
    let first_line = |terminal: &str, cx: &mut VisualTestContext| -> u32 {
        let text = text(&view(&workspace, terminal, cx), cx);
        text.lines().next().unwrap().parse().unwrap()
    };

    // The one of the last launch is there before the settings, and loses nothing until then.
    act(&workspace, cx, |this, window, cx| {
        this.toggle_terminal(window, cx);
    });
    show("term-1", cx);
    assert_eq!(first_line("term-1", cx), 1);
    set(2_000, cx);
    let kept = first_line("term-1", cx);
    assert!((9_900..=10_001).contains(&kept), "{kept}");

    // Another number is for the next terminal, also after the connection was lost.
    set(1_000, cx);
    act(&workspace, cx, |this, window, cx| {
        this.new_terminal(window, cx);
    });
    show("term-2", cx);
    let fewer = first_line("term-2", cx);
    assert!((10_900..=11_001).contains(&fewer), "{fewer}");
    act(&workspace, cx, |this, window, cx| {
        this.step_terminal(-1, window, cx);
    });
    show("term-1", cx);
    assert_eq!(first_line("term-1", cx), kept);
}

#[test]
fn only_a_terminal_that_shows_is_followed() {
    run("followed_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn followed_in_scratch(cx: &mut TestAppContext) {
    let (workspace, to, cx) = on_a_thread(cx);
    let seen = |cx: &mut VisualTestContext| workspace.read_with(cx, |this, _| views(this));
    let named = |names: &[(&str, &str)]| -> Vec<(String, String)> {
        let names = names.iter();
        names
            .map(|(thread, terminal)| ((*thread).into(), (*terminal).into()))
            .collect()
    };
    send(
        &to,
        listed(&[("a", "term-1"), ("a", "term-2"), ("b", "term-1")]),
    );
    draw(cx);
    assert_eq!(seen(cx), []);
    // Its output reaches nobody, and does not hold the backend.
    let mut unseen = output(&to, "b", "term-1", "unseen");
    draw(cx);
    assert!(is_taken(&mut unseen));

    act(&workspace, cx, |this, window, cx| {
        this.toggle_terminal(window, cx);
    });
    assert_eq!(seen(cx), named(&[("a", "term-1")]));
    // Those of the thread the user goes to wait until its drawer opens.
    act(&workspace, cx, |this, _, cx| this.select(Some(id("b")), cx));
    assert_eq!(seen(cx), named(&[("a", "term-1")]));
    act(&workspace, cx, |this, window, cx| {
        this.toggle_terminal(window, cx);
    });
    act(&workspace, cx, |this, _, cx| this.select(Some(id("a")), cx));
    act(&workspace, cx, |this, window, cx| {
        this.step_terminal(1, window, cx);
    });
    let all = named(&[("a", "term-1"), ("a", "term-2"), ("b", "term-1")]);
    assert_eq!(seen(cx), all);
}

#[test]
fn a_terminal_stays_as_its_thread_moves_to_another_folder() {
    run("folder_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn folder_in_scratch(cx: &mut TestAppContext) {
    let (workspace, _to, cx) = on_a_thread(cx);
    act(&workspace, cx, |this, window, cx| {
        this.toggle_terminal(window, cx);
    });
    let started = view(&workspace, "term-1", cx);
    act(&workspace, cx, |this, _, cx| {
        let work_in = |shell: &mut Shell| shell.threads[0].worktree_path = Some("/other".into());
        this.change_shell(work_in, cx);
    });
    assert_eq!(view(&workspace, "term-1", cx), started);
}

#[test]
fn a_terminal_that_ended_elsewhere_goes_with_its_tab() {
    run("elsewhere_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn elsewhere_in_scratch(cx: &mut TestAppContext) {
    let (workspace, to, cx) = on_a_thread(cx);
    act(&workspace, cx, |this, window, cx| {
        this.open_terminal_in_panel(window, cx);
        this.new_terminal(window, cx);
        this.new_terminal(window, cx);
    });
    let before = view(&workspace, "term-3", cx);
    send(&to, snapshot("a", "term-3", "before"));
    assert_eq!(
        focused(&workspace, cx),
        Some(("term-3".into(), Refocus::Drawer))
    );
    send(&to, removed("a", "term-3"));
    draw(cx);
    workspace.read_with(cx, |this, _| {
        assert_eq!(this.terminals().unwrap().active(&id("a")), Some("term-2"));
        assert!(this.drawer_is_open());
    });
    // The user did not end it, so the keys do not go to the one beside it.
    assert_eq!(focused(&workspace, cx), None);
    assert!(!composer_has_focus(&workspace, cx));

    // Another by its name starts empty, and nothing of the one before comes back.
    act(&workspace, cx, |this, window, cx| {
        this.new_terminal(window, cx);
    });
    let after = view(&workspace, "term-3", cx);
    assert_ne!(after, before);
    send(&to, snapshot("a", "term-3", "after"));
    draw(cx);
    assert_eq!(text(&after, cx).trim_end(), "after");

    // The last of the drawer closes it, and that is not kept for the next launch.
    for terminal in ["term-2", "term-3"] {
        send(&to, removed("a", terminal));
    }
    draw(cx);
    assert!(!workspace.read_with(cx, |this, _| this.drawer_is_open()));
    assert_eq!(kept_mode(cx), PanelMode::Expanded);
    send(&to, removed("a", "term-1"));
    draw(cx);
    workspace.read_with(cx, |this, _| {
        assert!(this.panel().tabs().is_empty() && !this.panel().tabs().is_shown());
        assert_eq!(views(this), []);
    });
}

#[test]
fn the_keys_go_to_what_takes_an_ended_terminals_place() {
    run("exited_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn exited_in_scratch(cx: &mut TestAppContext) {
    let (workspace, to, cx) = on_a_thread(cx);
    act(&workspace, cx, |this, window, cx| {
        this.toggle_terminal(window, cx);
        this.new_terminal(window, cx);
        this.new_terminal(window, cx);
    });
    let drawer = |id: &str| Some((id.to_owned(), Refocus::Drawer));
    let panel = |id: &str| Some((id.to_owned(), Refocus::Panel));
    assert_eq!(focused(&workspace, cx), drawer("term-3"));
    // One that does not show leaves the keys where they are.
    send(&to, exited("a", "term-1"));
    draw(cx);
    assert_eq!(focused(&workspace, cx), drawer("term-3"));
    send(&to, exited("a", "term-3"));
    draw(cx);
    assert_eq!(focused(&workspace, cx), drawer("term-2"));

    // Behind the settings, they wait until the drawer shows again.
    act(&workspace, cx, |this, window, cx| {
        this.new_terminal(window, cx);
        this.open_settings(window, cx);
    });
    send(&to, exited("a", "term-1"));
    draw(cx);
    assert_eq!(focused(&workspace, cx), None);
    act(&workspace, cx, |this, window, cx| {
        this.close_settings(window, cx);
    });
    assert_eq!(focused(&workspace, cx), drawer("term-2"));

    // The last closes the drawer, now and for the next launch.
    assert_eq!(kept_mode(cx), PanelMode::Expanded);
    send(&to, exited("a", "term-2"));
    draw(cx);
    assert!(!workspace.read_with(cx, |this, _| this.drawer_is_open()));
    assert_eq!(kept_mode(cx), PanelMode::Collapsed);
    assert!(composer_has_focus(&workspace, cx));

    act(&workspace, cx, |this, window, cx| {
        this.open_terminal_in_panel(window, cx);
        this.open_terminal_in_panel(window, cx);
    });
    assert_eq!(focused(&workspace, cx), panel("term-2"));
    send(&to, exited("a", "term-2"));
    draw(cx);
    assert_eq!(focused(&workspace, cx), panel("term-1"));
    send(&to, exited("a", "term-1"));
    draw(cx);
    assert!(composer_has_focus(&workspace, cx));
    assert!(!workspace.read_with(cx, |this, _| this.panel().tabs().is_shown()));
}

#[test]
fn a_terminal_that_ends_beside_another_thread_leaves_the_drawer_on_screen() {
    run("beside_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn beside_in_scratch(cx: &mut TestAppContext) {
    let (workspace, to, cx) = on_a_thread(cx);
    act(&workspace, cx, |this, window, cx| {
        this.toggle_terminal(window, cx);
    });
    act(&workspace, cx, |this, window, cx| {
        this.select(Some(id("b")), cx);
        this.toggle_terminal(window, cx);
    });
    send(&to, exited("a", "term-1"));
    draw(cx);
    assert_eq!(
        focused(&workspace, cx),
        Some(("term-1".into(), Refocus::Drawer))
    );
    assert_eq!(kept_mode(cx), PanelMode::Expanded);
    workspace.read_with(cx, |this, _| {
        assert!(this.drawer_is_open());
        assert_eq!(views(this), [("b".to_owned(), "term-1".to_owned())]);
    });
}

#[test]
fn the_keys_follow_a_terminal_as_it_opens_moves_and_closes() {
    run("keys_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn keys_in_scratch(cx: &mut TestAppContext) {
    let (workspace, _to, cx) = on_a_thread(cx);
    type Act = fn(&mut Workspace, &mut Window, &mut Context<Workspace>);
    /// What the user does, and which terminal has the keys after it, if one has.
    type Step = (&'static str, Act, Option<(&'static str, Refocus)>);
    let steps: [Step; 14] = [
        (
            "the drawer opens",
            Workspace::toggle_terminal,
            Some(("term-1", Refocus::Drawer)),
        ),
        ("it goes away", Workspace::toggle_terminal, None),
        (
            "it comes back",
            Workspace::toggle_terminal,
            Some(("term-1", Refocus::Drawer)),
        ),
        (
            "another starts",
            Workspace::new_terminal,
            Some(("term-2", Refocus::Drawer)),
        ),
        (
            "the next one",
            |this, window, cx| this.step_terminal(1, window, cx),
            Some(("term-1", Refocus::Drawer)),
        ),
        (
            "a tab is chosen",
            |this, window, cx| this.select_terminal("term-2", window, cx),
            Some(("term-2", Refocus::Drawer)),
        ),
        (
            "to the panel",
            |this, window, cx| this.move_terminal_to_panel("term-2", window, cx),
            Some(("term-2", Refocus::Panel)),
        ),
        (
            "another beside it",
            Workspace::new_terminal_here,
            Some(("term-3", Refocus::Panel)),
        ),
        (
            "the one before",
            |this, window, cx| this.step_terminal(-1, window, cx),
            Some(("term-2", Refocus::Panel)),
        ),
        (
            "back to the drawer",
            |this, window, cx| this.move_terminal_to_drawer("term-2", window, cx),
            Some(("term-2", Refocus::Drawer)),
        ),
        (
            "it closes",
            Workspace::close_active_terminal,
            Some(("term-1", Refocus::Drawer)),
        ),
        (
            "a command runs in it",
            |this, window, cx| this.run_in_terminal("ls", window, cx),
            Some(("term-1", Refocus::Drawer)),
        ),
        (
            "the last moves away",
            |this, window, cx| this.move_terminal_to_panel("term-1", window, cx),
            Some(("term-1", Refocus::Panel)),
        ),
        (
            "its tab closes",
            |this, _, cx| this.close_panel_tab(&terminal("term-1"), cx),
            Some(("term-3", Refocus::Panel)),
        ),
    ];
    for (name, step, expected) in steps {
        act(&workspace, cx, step);
        let expected = expected.map(|(id, place)| (id.to_owned(), place));
        assert_eq!(focused(&workspace, cx), expected, "{name}");
        assert_eq!(
            composer_has_focus(&workspace, cx),
            expected.is_none(),
            "{name}"
        );
        // The next launch has the drawer as it was opened or closed last.
        let open = workspace.read_with(cx, |this, _| this.drawer_is_open());
        assert_eq!(kept_mode(cx) != PanelMode::Collapsed, open, "{name}");
    }
}

/// Clicks `right` pixels beside the middle of what is drawn as `id`, and gives
/// which terminal has the keys then, before another frame is drawn.
fn click(
    (id, right): (ElementId, f32),
    workspace: &Entity<Workspace>,
    cx: &mut VisualTestContext,
) -> Option<(String, Refocus)> {
    let at = cx.update(|window, _| window.find(id).bounds().center());
    let position = at + point(px(right), px(0.));
    // A tab shows its close button under the pointer.
    cx.simulate_mouse_move(position, None, Modifiers::default());
    draw(cx);
    // The first press on the panel comes again once it has the text's selection
    // (`text_selection`), so the release waits for it as a person's does.
    cx.simulate_mouse_down(position, MouseButton::Left, Modifiers::default());
    let after = Rc::new(RefCell::new(None));
    let (seen, workspace) = (after.clone(), workspace.clone());
    cx.update(|window, cx| {
        let up = MouseUpEvent {
            button: MouseButton::Left,
            position,
            modifiers: Modifiers::default(),
            click_count: 1,
        };
        window.dispatch_event(PlatformInput::MouseUp(up), cx);
        // It comes after what the click sent, and before the frame that follows.
        window.defer(cx, move |window, cx| {
            let keys = workspace.read(cx).focused_terminal(window, cx);
            *seen.borrow_mut() = Some(keys);
        });
    });
    let keys = after.take();
    draw(cx);
    keys.expect("the click is taken")
}

#[test]
fn a_click_on_a_control_gives_the_keys_before_the_next_frame() {
    run("click_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn click_in_scratch(cx: &mut TestAppContext) {
    let (workspace, _to, cx) = on_a_thread(cx);
    cx.simulate_resize(size(px(1400.), px(900.)));
    act(&workspace, cx, Workspace::toggle_terminal);
    let button = |id: &'static str| (id.into(), 0.);
    let close = |tab: usize| (("close-terminal", tab).into(), 0.);
    // A tab's name is right of its close button.
    let tab = |tab: usize| (("close-terminal", tab).into(), 30.);
    let drawer = |id| Some((id, Refocus::Drawer));
    let panel = |id| Some((id, Refocus::Panel));
    /// What is clicked, and which terminal has the keys after it, if one has.
    type Step = ((ElementId, f32), Option<(&'static str, Refocus)>);
    let steps: [Step; 10] = [
        (button("new-terminal"), drawer("term-2")),
        (tab(0), drawer("term-1")),
        (button("move-terminal-to-panel"), panel("term-1")),
        (button("new-panel-terminal"), panel("term-3")),
        (button("move-terminal-to-drawer"), drawer("term-3")),
        (close(1), drawer("term-2")),
        (button("hide-terminal"), None),
        // The panel is left with the first.
        (button("move-terminal-to-drawer"), drawer("term-1")),
        (close(0), drawer("term-2")),
        (close(0), None),
    ];
    for (control, expected) in steps {
        let name = format!("{control:?}");
        let expected = expected.map(|(id, place)| (id.to_owned(), place));
        assert_eq!(click(control, &workspace, cx), expected, "{name}");
        assert_eq!(focused(&workspace, cx), expected, "{name}, a frame later");
        assert_eq!(
            composer_has_focus(&workspace, cx),
            expected.is_none(),
            "{name}"
        );
    }
}

#[test]
fn the_drawer_left_open_opens_once_a_terminal_is_there_for_it() {
    run("launch_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn launch_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window_with(cx, |prefs| {
        prefs.panels.terminal.mode = PanelMode::Expanded;
    });
    let to = follow_channel(&workspace, cx);
    let is_open = |cx: &mut VisualTestContext| {
        draw(cx);
        workspace.read_with(cx, |this, _| this.drawer_is_open())
    };
    act(&workspace, cx, |this, _, cx| this.select(Some(id("a")), cx));
    assert!(!is_open(cx));
    // Behind the settings it stays closed, and those of another thread open none.
    act(&workspace, cx, |this, window, cx| {
        this.open_settings(window, cx);
    });
    send(&to, listed(&[("b", "term-1")]));
    assert!(!is_open(cx));
    send(&to, listed(&[("a", "term-1"), ("b", "term-1")]));
    assert!(!is_open(cx));
    act(&workspace, cx, |this, window, cx| {
        this.close_settings(window, cx);
    });
    assert!(is_open(cx));
    // The user did not ask for it, so the keys stay where they are.
    assert_eq!(focused(&workspace, cx), None);
    // It is once for the window.
    act(&workspace, cx, |this, _, cx| this.select(Some(id("b")), cx));
    assert!(!is_open(cx));
    act(&workspace, cx, |this, _, cx| this.select(Some(id("a")), cx));
    act(&workspace, cx, |this, window, cx| {
        this.toggle_terminal(window, cx);
    });
    assert!(!is_open(cx));
}

#[test]
fn a_drawer_the_user_opened_first_stands_in_for_the_one_left_open() {
    run("first_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn first_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window_with(cx, |prefs| {
        prefs.panels.terminal.mode = PanelMode::Maximized;
    });
    let to = follow_channel(&workspace, cx);
    act(&workspace, cx, |this, window, cx| {
        this.select(Some(id("a")), cx);
        this.toggle_terminal(window, cx);
    });
    assert_eq!(kept_mode(cx), PanelMode::Maximized);
    send(&to, listed(&[("b", "term-1")]));
    act(&workspace, cx, |this, _, cx| this.select(Some(id("b")), cx));
    assert!(!workspace.read_with(cx, |this, _| this.drawer_is_open()));
}

#[test]
fn a_panel_open_with_nothing_in_it_stays_as_terminals_come_and_go_elsewhere() {
    run("launcher_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn launcher_in_scratch(cx: &mut TestAppContext) {
    let (workspace, to, cx) = on_a_thread(cx);
    let shown = |cx: &mut VisualTestContext| {
        workspace.read_with(cx, |this, _| this.panel().tabs().is_shown())
    };
    act(&workspace, cx, Workspace::toggle_right_panel);
    send(&to, listed(&[("a", "term-1")]));
    draw(cx);
    assert!(shown(cx));
    act(&workspace, cx, |this, window, cx| {
        this.open_terminal_in_panel(window, cx);
    });
    assert!(shown(cx));
    act(&workspace, cx, |this, _, cx| {
        this.close_panel_tab(&terminal("term-2"), cx);
    });
    assert!(!shown(cx));
}
