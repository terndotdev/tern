//! The size the right panel keeps beside each thread and page, with its edge
//! dragged and double-clicked in a drawn window.

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    App, AppContext as _, Entity, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Pixels,
    Point, Subscription, TestAppContext, VisualTestContext, Window, point, px, size,
};
use jiff::Timestamp;
use tern_backend::{Backend, Event, WorkflowEvent};
use tern_connections::servers::ServerKey;
use tern_core::panel::PanelTab;
use tern_panel_view::docks::Host as _;
use tern_panel_view::placement::sizes::{Beside, SizedBy, TabKind};
use tern_panel_view::placement::{Dock, PanelLayouts, PanelMode, Surface};
use tern_preview::testing::FakeWebView;
use tern_preview_view::panel::PreviewPanel;
use tern_protocol::ids::{ProjectId, ThreadId, WorkflowRunId};
use tern_protocol::project::ReadFileResult;
use tern_protocol::shell::{ShellStreamItem, ThreadLocation};
use tern_scheduled::testing::workflow_run;

use crate::prefs;
use crate::state::{Input, TabChange};
use crate::workspace::listings::ListingKind;
use crate::workspace::test_support::{
    self, FOLDER, SERVER, answer, open_window, receive_workflows, thread,
};
use crate::workspace::{Links, Workspace, install_listings};

mod release;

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

/// Opens a browser tab in the panel, over a fake web view.
fn open_browser(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> PanelTab {
    let tab = cx.update(|window, cx| {
        let (view, _) = FakeWebView::new();
        let (_, events) = tokio::sync::mpsc::unbounded_channel();
        let view = Box::new(view);
        let panel = cx.new(|cx| PreviewPanel::with_view(view, None, events, window, cx));
        workspace.update(cx, |this, cx| {
            this.next_preview += 1;
            let id = this.next_preview;
            let kept = (id, panel, Subscription::new(|| {}));
            this.views_mut().previews.push(kept);
            let tab = PanelTab::Preview(id);
            this.change_tabs_here(TabChange::Open(tab.clone()), cx);
            cx.notify();
            tab
        })
    });
    draw(cx);
    tab
}

/// Opens the file `name`, in a Files tab with `tree` and else in a tab of its
/// own.
fn open_file(
    workspace: &Entity<Workspace>,
    name: &str,
    tree: bool,
    cx: &mut VisualTestContext,
) -> PanelTab {
    let path = format!("{FOLDER}/{name}");
    let tab = cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            if tree {
                this.open_files_tab(window, cx);
                let tab = this.views_mut().files_tabs.last_mut().unwrap();
                tab.pending = Some((path.clone(), name.to_owned()));
            }
            this.read_for_panel(FOLDER.into(), path.clone(), None);
            let read = Event::FileRead {
                cwd: FOLDER.into(),
                path,
                line: None,
                result: Ok(ReadFileResult {
                    relative_path: name.into(),
                    contents: "text".into(),
                    truncated: false,
                    read_only: false,
                }),
            };
            this.receive(&ServerKey(SERVER.into()), read, cx);
            this.panel().tabs().active().unwrap().clone()
        })
    });
    draw(cx);
    tab
}

/// Goes to `tab`, which is open in the panel.
fn go_to(workspace: &Entity<Workspace>, tab: &PanelTab, cx: &mut VisualTestContext) {
    workspace.update(cx, |this, cx| {
        assert!(this.panel().tabs().contains(tab));
        this.change_tabs_here(TabChange::Activate(tab.clone()), cx);
        cx.notify();
    });
    draw(cx);
}

/// How wide the panel was last drawn.
fn width(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Pixels {
    let drawn = workspace.read_with(cx, |this, _| {
        this.stage.chrome.docks.tools_right_and_width()
    });
    drawn.unwrap().1
}

/// Where the edge of the panel is.
fn edge(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Point<Pixels> {
    let drawn = workspace.read_with(cx, |this, _| {
        this.stage.chrome.docks.tools_right_and_width()
    });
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
    double_click(cx, position);
}

fn double_click(cx: &mut VisualTestContext, position: Point<Pixels>) {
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

/// The width kept beside the thread `id` of `server`, with `tab` showing.
fn kept(prefs: &prefs::Prefs, server: &str, id: &str, tab: Option<TabKind>) -> f32 {
    let beside = Beside::Thread {
        server: server.into(),
        thread: ThreadId(id.into()),
        opened_from: None,
    };
    let there = (prefs.panel_sizes).layouts(prefs.panels, &SizedBy::new(beside, tab));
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
    let changes = Some(TabKind::Changes);
    assert_eq!(kept(&saved, SERVER, "a", changes), 660.);
    assert_eq!(kept(&saved, SERVER, "b", changes), 460.);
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
        workspace.update(cx, |this, cx| {
            this.starts_as(id, cx);
            this.change_shell(|shell| shell.threads.push(thread(id)), cx);
        });
    }
    show(&workspace, "c", cx);
    assert_eq!(width(&workspace, cx), px(600.));
    show_new_thread(&workspace, cx);
    assert_eq!(width(&workspace, cx), px(360.));

    // One that an agent opened a file in before the user came to it.
    widen(&workspace, px(80.), cx);
    workspace.update(cx, |this, cx| {
        this.starts_as("e", cx);
        this.change_shell(|shell| shell.threads.push(thread("e")), cx);
        this.select(Some(ThreadId("a".into())), cx);
        let started = tern_core::panel::owners::Owner::Thread(ThreadId("e".into()));
        this.on_panel_of(started, cx, |this, slot, cx| this.place_changes(slot, cx));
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
            this.add_server(&other, backend, shell, cx);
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
                ["a", "b", "child"].map(|id| kept(&prefs, SERVER, id, None))
            };
            assert_eq!(widths(cx), [360., 500., 500.]);
            assert_eq!(kept(&prefs::get(cx), OTHER, "a", None), 500.);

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

#[test]
fn each_kind_of_tab_comes_back_to_its_own_width() {
    run("kinds_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn kinds_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_wide(cx);
    show(&workspace, "b", cx);
    show(&workspace, "a", cx);
    let file = open_file(&workspace, "one.rs", false, cx);
    let browser = open_browser(&workspace, cx);
    assert_eq!(width(&workspace, cx), px(360.));
    widen(&workspace, px(500.), cx);
    assert_eq!(width(&workspace, cx), px(860.));

    go_to(&workspace, &file, cx);
    assert_eq!(width(&workspace, cx), px(360.));
    widen(&workspace, px(100.), cx);
    assert_eq!(width(&workspace, cx), px(460.));
    // Another file does not move the edge, in a tab with a tree or without.
    for tree in [false, true] {
        open_file(&workspace, &format!("{tree}.rs"), tree, cx);
        assert_eq!(width(&workspace, cx), px(460.));
    }
    go_to(&workspace, &browser, cx);
    assert_eq!(width(&workspace, cx), px(860.));

    // Another thread's tabs of both kinds were never resized.
    show(&workspace, "b", cx);
    open_browser(&workspace, cx);
    assert_eq!(width(&workspace, cx), px(360.));
    open_file(&workspace, "one.rs", false, cx);
    assert_eq!(width(&workspace, cx), px(360.));

    // The next launch reads them from the settings file.
    let saved = prefs::load();
    assert_eq!(saved, cx.update(|_, cx| prefs::get(cx)));

    workspace.update(cx, |this, cx| {
        this.select(Some(ThreadId("a".into())), cx);
    });
    draw(cx);
    assert_eq!(width(&workspace, cx), px(860.));
    double_click_edge(&workspace, cx);
    assert_eq!(width(&workspace, cx), px(360.));
    go_to(&workspace, &file, cx);
    assert_eq!(width(&workspace, cx), px(460.));

    // With nothing open to pick from the tools, it is as wide as the thread's.
    workspace.update(cx, |this, cx| {
        for tab in this.panel().tabs().tabs().to_vec() {
            this.change_tabs_here(TabChange::Close(tab), cx);
        }
        this.change_tabs_here(TabChange::Toggle, cx);
        cx.notify();
    });
    draw(cx);
    assert_eq!(width(&workspace, cx), px(360.));
}

#[test]
fn a_maximized_panel_stays_so_from_tab_to_tab() {
    run("maximized_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn maximized_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_wide(cx);
    show(&workspace, "a", cx);
    let browser = open_browser(&workspace, cx);
    widen(&workspace, px(500.), cx);
    let file = open_file(&workspace, "one.rs", false, cx);
    let set_mode = |mode, cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            prefs::update_panels(|panels| panels.set_mode(Surface::Tools, mode), cx);
            workspace.update(cx, |_, cx| cx.notify());
        });
        draw(cx);
    };
    set_mode(PanelMode::Maximized, cx);
    let whole = width(&workspace, cx);
    assert!(whole > px(1200.));
    for tab in [&browser, &file] {
        go_to(&workspace, tab, cx);
        assert_eq!(width(&workspace, cx), whole);
    }
    set_mode(PanelMode::Expanded, cx);
    assert_eq!(width(&workspace, cx), px(360.));
    go_to(&workspace, &browser, cx);
    assert_eq!(width(&workspace, cx), px(860.));
}

#[test]
fn a_drag_goes_on_from_file_to_file_and_ends_with_another_kind_of_tab() {
    run("outlasted_tab_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn outlasted_tab_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_wide(cx);
    show(&workspace, "a", cx);
    let browser = open_browser(&workspace, cx);
    let one = open_file(&workspace, "one.rs", false, cx);
    let two = open_file(&workspace, "two.rs", false, cx);
    // Such as by a shortcut, with the button still down.
    let at = drag(&workspace, px(300.), cx);
    go_to(&workspace, &browser, cx);
    assert_eq!(width(&workspace, cx), px(360.));
    let further = point(at.x - px(50.), at.y);
    move_to(cx, further);
    draw(cx);
    assert_eq!(width(&workspace, cx), px(360.));
    release(cx, further);
    assert!(cx.update(|_, cx| prefs::get(cx).panel_sizes.is_empty()));

    go_to(&workspace, &two, cx);
    assert_eq!(width(&workspace, cx), px(360.));
    let at = drag(&workspace, px(300.), cx);
    go_to(&workspace, &one, cx);
    assert_eq!(width(&workspace, cx), px(660.));
    release(cx, at);
    assert_eq!(width(&workspace, cx), px(660.));
    go_to(&workspace, &browser, cx);
    assert_eq!(width(&workspace, cx), px(360.));
}

/// The tree was drawn by how wide the panel was in the last frame, so going to
/// a file from a wide browser tab showed the tree over most of the file first.
#[test]
fn the_tree_beside_a_file_fits_in_the_width_of_its_own_tab_at_once() {
    run("tree_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn tree_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_wide(cx);
    show(&workspace, "a", cx);
    let browser = open_browser(&workspace, cx);
    widen(&workspace, px(500.), cx);
    let files = open_file(&workspace, "one.rs", true, cx);
    // The first button of the tree, which is at the right of the panel.
    let from_the_right = |window: &Window, cx: &App| {
        let (right, _) = workspace
            .read(cx)
            .stage
            .chrome
            .docks
            .tools_right_and_width()
            .unwrap();
        right - window.find("files-refresh").bounds().left()
    };
    let settled = cx.update(|window, cx| from_the_right(window, cx));
    assert!(settled < px(160.), "the tree at its narrowest");

    go_to(&workspace, &browser, cx);
    let first = cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.change_tabs_here(TabChange::Activate(files.clone()), cx);
            cx.notify();
        });
        // What this frame finds out draws the next one, past this update.
        window.draw(cx).clear(cx);
        from_the_right(window, cx)
    });
    assert_eq!(first, settled);
}

/// The pinned card went by how wide the conversation was in the last frame, so
/// a wide browser tab squeezed the conversation beside the card first.
#[test]
fn the_pinned_card_goes_at_once_with_a_tab_that_leaves_it_no_room() {
    run("pinned_card_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn pinned_card_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_wide(cx);
    cx.simulate_resize(size(px(1600.), px(900.)));
    show(&workspace, "a", cx);
    let browser = open_browser(&workspace, cx);
    widen(&workspace, px(400.), cx);
    let file = open_file(&workspace, "one.rs", false, cx);
    workspace.update(cx, |this, cx| {
        prefs::set_thread_panel_pinned(true, cx);
        this.take(Input::ThreadPanel { open: true }, cx);
    });
    draw(cx);
    let card_room = |cx: &App| {
        workspace
            .read(cx)
            .stage
            .conversations
            .main
            .read(cx)
            .card_room
    };
    let with_card = cx.update(|_, cx| card_room(cx));
    assert!(with_card > px(0.));
    for (tab, room) in [(&browser, px(0.)), (&file, with_card)] {
        let first = cx.update(|window, cx| {
            workspace.update(cx, |this, cx| {
                this.change_tabs_here(TabChange::Activate(tab.clone()), cx);
                cx.notify();
            });
            // What this frame finds out draws the next one, past this update.
            window.draw(cx).clear(cx);
            card_room(cx)
        });
        assert_eq!(first, room);
        draw(cx);
        assert_eq!(cx.update(|_, cx| card_room(cx)), room);
    }
}

#[test]
fn a_drag_on_the_drawers_edge_stays_at_the_pointer_as_the_panel_changes_size() {
    run("drawer_drag_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn drawer_drag_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_wide(cx);
    show(&workspace, "a", cx);
    let browser = open_browser(&workspace, cx);
    widen(&workspace, px(500.), cx);
    open_file(&workspace, "one.rs", false, cx);
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| this.toggle_terminal(window, cx));
        let right = |panels: &mut PanelLayouts| panels.move_to(Surface::Terminal, Dock::Right);
        prefs::update_panels(right, cx);
    });
    draw(cx);
    let drawer = |cx: &mut VisualTestContext| {
        let panels = cx.update(|_, cx| prefs::get(cx).panels);
        px(panels.terminal.extent(Dock::Right))
    };
    // The drawer is left of the panel.
    let from = edge(&workspace, cx) - point(drawer(cx), px(0.));
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    move_to(cx, from - point(px(50.), px(0.)));
    draw(cx);
    go_to(&workspace, &browser, cx);
    let to = edge(&workspace, cx) - point(px(600.), px(0.));
    move_to(cx, to);
    draw(cx);
    release(cx, to);
    assert_eq!(drawer(cx), px(600.));
}

#[test]
fn going_from_tab_to_tab_keeps_the_readers_place() {
    run("place_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn place_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_wide(cx);
    cx.simulate_resize(size(px(1600.), px(900.)));
    show(&workspace, "a", cx);
    let browser = open_browser(&workspace, cx);
    widen(&workspace, px(400.), cx);
    let file = open_file(&workspace, "one.rs", false, cx);
    let scroller = workspace.update(cx, |this, cx| {
        let paragraph = "A paragraph that wraps in a narrow column. ".repeat(6) + "\n\n";
        answer(this, "a", &vec![paragraph.repeat(30); 5], cx);
        this.stage.conversations.main.read(cx).scroller().clone()
    });
    draw(cx);
    let column = |cx: &mut VisualTestContext| scroller.read_with(cx, |state, _| state.row_width());
    let wide = column(cx);

    // At the end, the newest row stays in view.
    for tab in [&browser, &file] {
        go_to(&workspace, tab, cx);
        assert_eq!(column(cx) < wide, tab == &browser);
        scroller.read_with(cx, |state, _| {
            assert!(state.is_following_tail());
            let last = state.item_bounds(state.item_count() - 1).unwrap();
            assert_eq!(last.bottom(), state.viewport().bottom());
        });
    }
    // In the middle of a long answer, the same part of it does.
    scroller.update(cx, |state, cx| {
        state.scroll_to_item(2, cx);
        state.scroll_by(px(700.), cx);
    });
    draw(cx);
    let place = |cx: &mut VisualTestContext| {
        scroller.read_with(cx, |state, _| {
            let top = state.logical_scroll_top();
            let height = state.item_bounds(top.item_ix).unwrap().size.height;
            (top.item_ix, top.offset_in_item / height)
        })
    };
    let (row, part) = place(cx);
    for tab in [&browser, &file, &browser, &file] {
        go_to(&workspace, tab, cx);
        let (now, there) = place(cx);
        assert_eq!(now, row);
        assert!((there - part).abs() < 0.01, "{there} from {part}");
        assert!(!scroller.read_with(cx, |state, _| state.is_following_tail()));
    }
}
