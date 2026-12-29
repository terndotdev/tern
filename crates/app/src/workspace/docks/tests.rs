//! The size the right panel keeps beside each thread and page, with its edge
//! dragged and double-clicked in a drawn window.

use gpui_kit::{
    Entity, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Pixels, Point, TestAppContext,
    VisualTestContext, point, px, size,
};
use jiff::Timestamp;
use tern_backend::{Backend, Event, WorkflowEvent};
use tern_connections::servers::ServerKey;
use tern_panel_view::docks::Host as _;
use tern_panel_view::placement::sizes::{Beside, SizedBy};
use tern_panel_view::placement::{Dock, PanelLayouts, Surface};
use tern_protocol::ids::{ProjectId, ThreadId, WorkflowRunId};
use tern_protocol::shell::{ShellStreamItem, ThreadLocation};
use tern_scheduled::testing::workflow_run;

use crate::prefs;
use crate::workspace::listings::ListingKind;
use crate::workspace::test_support::{
    self, SERVER, fake_server, open_window, receive_workflows, thread,
};
use crate::workspace::{Links, Workspace, install_listings};

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

/// Draws the window until what it draws no longer changes.
fn draw(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
    }
}

/// Opens the thread `id`, with something in its panel.
fn show(workspace: &Entity<Workspace>, id: &str, cx: &mut VisualTestContext) {
    workspace.update(cx, |this, cx| {
        this.select(Some(ThreadId(id.into())), cx);
        this.open_changes(None, cx);
    });
    draw(cx);
}

/// Opens the new thread of the project, with something in its panel.
fn show_new_thread(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    workspace.update(cx, |this, cx| {
        this.new_thread(ProjectId("project".into()), cx);
        this.open_changes(None, cx);
    });
    draw(cx);
}

/// How wide the panel was last drawn.
fn width(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Pixels {
    let drawn = workspace.read_with(cx, |this, _| this.docks.tools_right_and_width());
    drawn.unwrap().1
}

/// Where the edge of the panel is.
fn edge(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Point<Pixels> {
    let drawn = workspace.read_with(cx, |this, _| this.docks.tools_right_and_width());
    let (right, width) = drawn.unwrap();
    point(right - width, px(400.))
}

fn move_to(cx: &mut VisualTestContext, to: Point<Pixels>) {
    cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::default());
}

/// Presses the edge and drags it `by` to the left, without letting go.
fn drag(workspace: &Entity<Workspace>, by: Pixels, cx: &mut VisualTestContext) -> Point<Pixels> {
    let from = edge(workspace, cx);
    let to = point(from.x - by, from.y);
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    move_to(cx, point(from.x - by / 2., from.y));
    move_to(cx, to);
    draw(cx);
    to
}

fn release(cx: &mut VisualTestContext, at: Point<Pixels>) {
    cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
    draw(cx);
}

/// Drags the edge `by` to the left.
fn widen(workspace: &Entity<Workspace>, by: Pixels, cx: &mut VisualTestContext) {
    let to = drag(workspace, by, cx);
    release(cx, to);
}

fn double_click_edge(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    let position = edge(workspace, cx);
    for click_count in [1, 2] {
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position,
            modifiers: Modifiers::default(),
            click_count,
            first_mouse: false,
        });
        cx.simulate_event(MouseUpEvent {
            button: MouseButton::Left,
            position,
            modifiers: Modifiers::default(),
            click_count,
        });
    }
    draw(cx);
}

/// The width kept beside the thread `id` of `server`.
fn kept(prefs: &prefs::Prefs, server: &str, id: &str) -> f32 {
    let beside = Beside::Thread {
        server: server.into(),
        thread: ThreadId(id.into()),
        opened_from: None,
    };
    let there = (prefs.panel_sizes).layouts(prefs.panels, &SizedBy::new(beside, None));
    there.tools.extent(Dock::Right)
}

/// A window wide enough for the widest panel, on a server with the threads
/// `a` and `b`.
fn open_wide(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
    let (workspace, cx) = open_window(cx);
    cx.simulate_resize(size(px(2400.), px(900.)));
    cx.update(|_, cx| {
        cx.set_global(Links(workspace.downgrade()));
        install_listings(cx);
    });
    (workspace, cx)
}

#[test]
fn each_thread_and_page_comes_back_to_its_own_width() {
    run("widths_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn widths_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_wide(cx);
    show(&workspace, "a", cx);
    assert_eq!(width(&workspace, cx), px(360.));
    widen(&workspace, px(300.), cx);
    assert_eq!(width(&workspace, cx), px(660.));

    show(&workspace, "b", cx);
    assert_eq!(width(&workspace, cx), px(360.));
    widen(&workspace, px(100.), cx);

    // A page has a width of its own over either thread.
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            receive_workflows(this, &ServerKey(SERVER.into()), cx);
            this.open_workflow_run(WorkflowRunId("run-1".into()), window, cx);
            let run = WorkflowEvent::Run(Box::new(workflow_run(Timestamp::now())));
            this.receive(&ServerKey(SERVER.into()), Event::Workflows(run), cx);
        });
    });
    draw(cx);
    assert!(cx.debug_bounds("workflow-inspector").is_some());
    assert_eq!(width(&workspace, cx), px(360.));
    widen(&workspace, px(400.), cx);
    assert_eq!(width(&workspace, cx), px(760.));
    for (kind, by) in [(ListingKind::Pulls, 40.), (ListingKind::Issues, 60.)] {
        cx.update(|window, cx| {
            workspace.update(cx, |this, cx| {
                this.open_listing(kind, window, cx);
                this.listing_panel_open = true;
            });
        });
        draw(cx);
        assert_eq!(width(&workspace, cx), px(360.), "{kind:?}");
        widen(&workspace, px(by), cx);
        assert_eq!(width(&workspace, cx), px(360. + by), "{kind:?}");
    }

    show(&workspace, "a", cx);
    assert_eq!(width(&workspace, cx), px(660.));
    show(&workspace, "b", cx);
    assert_eq!(width(&workspace, cx), px(460.));
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.open_workflow_run(WorkflowRunId("run-1".into()), window, cx);
            let run = WorkflowEvent::Run(Box::new(workflow_run(Timestamp::now())));
            this.receive(&ServerKey(SERVER.into()), Event::Workflows(run), cx);
        });
    });
    draw(cx);
    assert_eq!(width(&workspace, cx), px(760.));

    // The next launch reads them from the settings file.
    let saved = prefs::load();
    assert_eq!(saved, cx.update(|_, cx| prefs::get(cx)));
    assert_eq!(kept(&saved, SERVER, "a"), 660.);
    assert_eq!(kept(&saved, SERVER, "b"), 460.);
    assert_eq!(saved.panels.tools.extent(Dock::Right), 360.);
}

#[test]
fn a_double_click_resets_only_the_thread_on_screen() {
    run("reset_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn reset_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_wide(cx);
    // The width with no thread on screen, which no thread starts from.
    let wide = |panels: &mut PanelLayouts| panels.resize(Surface::Tools, Dock::Right, 700.);
    cx.update(|_, cx| prefs::update_panels_sized_by(&SizedBy::default(), wide, cx));
    show(&workspace, "a", cx);
    assert_eq!(width(&workspace, cx), px(360.));
    widen(&workspace, px(540.), cx);
    show(&workspace, "b", cx);
    widen(&workspace, px(200.), cx);
    assert_eq!(width(&workspace, cx), px(560.));
    double_click_edge(&workspace, cx);
    assert_eq!(width(&workspace, cx), px(360.));

    show(&workspace, "a", cx);
    assert_eq!(width(&workspace, cx), px(900.));
    double_click_edge(&workspace, cx);
    assert_eq!(width(&workspace, cx), px(360.));
    show_new_thread(&workspace, cx);
    assert_eq!(width(&workspace, cx), px(360.));
}

#[test]
fn a_width_gives_way_to_a_narrow_window_and_comes_back() {
    run("clamped_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn clamped_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_wide(cx);
    show(&workspace, "a", cx);
    widen(&workspace, px(1500.), cx);
    assert_eq!(width(&workspace, cx), px(1200.), "the widest");
    show(&workspace, "b", cx);

    cx.simulate_resize(size(px(1200.), px(900.)));
    show(&workspace, "a", cx);
    let sidebar = cx.update(|window, cx| workspace.read(cx).sidebar_width(window, cx));
    // The conversation keeps its least width.
    assert_eq!(width(&workspace, cx), px(1200. - sidebar - 360.));
    show(&workspace, "b", cx);
    assert_eq!(width(&workspace, cx), px(360.));

    cx.simulate_resize(size(px(2400.), px(900.)));
    show(&workspace, "a", cx);
    assert_eq!(width(&workspace, cx), px(1200.));
}

#[test]
fn a_started_thread_keeps_the_width_of_the_new_thread() {
    run("started_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn started_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_wide(cx);
    show_new_thread(&workspace, cx);
    widen(&workspace, px(240.), cx);
    for id in ["c", "d"] {
        workspace.update(cx, |this, _| {
            this.panels
                .start(ProjectId("project".into()), ThreadId(id.into()));
            let server = this.servers.active_mut().unwrap();
            server.shell.threads.push(thread(id));
        });
    }
    show(&workspace, "c", cx);
    assert_eq!(width(&workspace, cx), px(600.));
    show_new_thread(&workspace, cx);
    assert_eq!(width(&workspace, cx), px(360.));

    // One that an agent opened a file in before the user came to it.
    widen(&workspace, px(80.), cx);
    workspace.update(cx, |this, cx| {
        this.panels
            .start(ProjectId("project".into()), ThreadId("e".into()));
        let server = this.servers.active_mut().unwrap();
        server.shell.threads.push(thread("e"));
        this.select(Some(ThreadId("a".into())), cx);
        let started = tern_core::panel::owners::Owner::Thread(ThreadId("e".into()));
        this.on_panel_of(started, cx, |this, cx| this.open_changes(None, cx));
    });
    show(&workspace, "e", cx);
    assert_eq!(width(&workspace, cx), px(440.));
}

#[test]
fn a_drag_that_outlasts_its_thread_resizes_no_other() {
    run("outlasted_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn outlasted_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_wide(cx);
    show(&workspace, "b", cx);
    show(&workspace, "a", cx);
    let at = drag(&workspace, px(300.), cx);
    assert_eq!(width(&workspace, cx), px(660.));
    // Such as by a shortcut, with the button still down.
    show(&workspace, "b", cx);
    assert_eq!(width(&workspace, cx), px(360.));
    let further = point(at.x - px(50.), at.y);
    move_to(cx, further);
    draw(cx);
    assert_eq!(width(&workspace, cx), px(360.));
    release(cx, further);
    assert_eq!(width(&workspace, cx), px(360.));
    assert!(cx.update(|_, cx| prefs::get(cx).panel_sizes.is_empty()));
    show(&workspace, "a", cx);
    assert_eq!(width(&workspace, cx), px(360.));
}

#[test]
fn a_size_goes_with_its_thread_or_project() {
    run("gone_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn gone_in_scratch(cx: &mut TestAppContext) {
    const OTHER: &str = "wss://other.invalid";
    let (workspace, cx) = open_window(cx);
    let (home, other) = (ServerKey(SERVER.into()), ServerKey(OTHER.into()));
    cx.update(|_, cx| {
        let resize = |this: &mut Workspace, cx: &mut gpui_kit::Context<Workspace>| {
            let wider = |panels: &mut PanelLayouts| {
                panels.resize(Surface::Tools, Dock::Right, 500.);
            };
            this.change_panel_layouts(wider, cx);
        };
        let removed = |sequence, id: &str| {
            Event::Shell(ShellStreamItem::ThreadRemoved {
                sequence,
                location: ThreadLocation::Active,
                thread_id: ThreadId(id.into()),
            })
        };
        let archived = |sequence, id: &str| {
            Event::Shell(ShellStreamItem::ThreadUpdated {
                sequence,
                location: ThreadLocation::Archive,
                thread: Box::new(thread(id)),
            })
        };
        workspace.update(cx, |this, cx| {
            let shell = this.shell().clone();
            let (backend, _) = Backend::record_requests();
            let server = fake_server(backend, shell, cx);
            this.servers.insert(other.clone(), server);
            for id in ["a", "b"] {
                this.select(Some(ThreadId(id.into())), cx);
                resize(this, cx);
            }
            // A subagent's thread, which the list leaves out.
            let child = ThreadId("child".into());
            this.select_unlisted(child, "Child".into(), Some(ThreadId("b".into())), cx);
            resize(this, cx);
            this.new_thread(ProjectId("project".into()), cx);
            resize(this, cx);
            this.switch_to(&other, cx);
            this.select(Some(ThreadId("a".into())), cx);
            resize(this, cx);

            // The server need not be the one on screen.
            this.receive(&home, removed(1, "a"), cx);
            let widths = |cx: &gpui_kit::App| {
                let prefs = prefs::get(cx);
                ["a", "b", "child"].map(|id| kept(&prefs, SERVER, id))
            };
            assert_eq!(widths(cx), [360., 500., 500.]);
            assert_eq!(kept(&prefs::get(cx), OTHER, "a"), 500.);

            this.receive(&home, archived(2, "b"), cx);
            assert_eq!(widths(cx), [360.; 3]);
            let project = ProjectId("project".into());
            let gone = Event::Shell(ShellStreamItem::ProjectRemoved {
                sequence: 3,
                project_id: project,
            });
            this.receive(&home, gone, cx);
            // The one on screen leaves with its thread.
            this.receive(&other, removed(1, "a"), cx);
            assert!(prefs::get(cx).panel_sizes.is_empty());
            assert!(prefs::load().panel_sizes.is_empty());
        });
    });
}
