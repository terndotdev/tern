//! Which pages show as others open and as the window goes elsewhere, and where the keys go.

use gpui_kit::component::WindowExt as _;
use gpui_kit::{
    Context, Entity, FocusHandle, Focusable as _, TestAppContext, VisualTestContext, Window, point,
    px,
};
use serde_json::json;
use tern_backend::{Backend, Event};
use tern_connections::servers::{ServerKey, ServerProject, ServerThread};
use tern_connections_view::host::Host as _;
use tern_core::Shell;
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::shell::{GET_ARCHIVED_SHELL, ShellStreamItem, ThreadLocation};
use tern_protocol::thread_links::ThreadLink;
use tern_search_view::palette::Ask;
use tern_sidebar_view::footer::Page;

use crate::keymap;
use crate::state::{Layer, ListingKind, PageChange};
use crate::workspace::dialogs::delete_dialog;
use crate::workspace::test_support::{self, SERVER, open_window, snapshot, thread};
use crate::workspace::{Links, Workspace, install_listings, install_usage};
use crate::{OpenIssues, OpenPullRequests};

mod sections;

const OTHER: &str = "wss://other.invalid";

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

/// A page that can show over the conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Over {
    Archive,
    Pulls,
    Issues,
    Workflows,
    Settings,
    Usage,
}

use Over::{Archive, Issues, Pulls, Settings, Usage, Workflows};

/// The lowest first. The first four have the conversation's place, one at a time.
const EACH: [Over; 6] = [Archive, Pulls, Issues, Workflows, Settings, Usage];

impl Over {
    fn is_in_place(self) -> bool {
        !matches!(self, Settings | Usage)
    }

    fn lies_over(self, other: Self) -> bool {
        match self {
            Archive | Pulls | Issues | Workflows => false,
            Settings => other.is_in_place(),
            Usage => other != Usage,
        }
    }

    /// Opens it as its button and its shortcut do, which close it where it shows.
    fn toggle(self, this: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
        match self {
            Archive => this.open_page(Page::Archive, window, cx),
            Pulls => this.open_page(Page::PullRequests, window, cx),
            Issues => this.open_page(Page::Issues, window, cx),
            Workflows => this.toggle_workflows(window, cx),
            Settings => this.open_page(Page::Settings, window, cx),
            Usage => this.open_page(Page::Usage, window, cx),
        }
    }

    fn layer(self) -> Layer {
        match self {
            Archive => Layer::Archive,
            Pulls => Layer::Listing(ListingKind::Pulls),
            Issues => Layer::Listing(ListingKind::Issues),
            Workflows => Layer::Workflows,
            Settings => Layer::Settings,
            Usage => Layer::Usage,
        }
    }
}

/// Where the keys go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Keys {
    Composer,
    /// To the window itself, where the shortcuts work.
    Window,
    On(Over),
    Search,
    /// Nowhere, and no shortcut works.
    Lost,
}

fn server(origin: &str) -> ServerKey {
    ServerKey(origin.into())
}

fn id(id: &str) -> ThreadId {
    ThreadId(id.into())
}

fn draw(cx: &mut VisualTestContext) {
    for _ in 0..2 {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
    cx.run_until_parked();
}

struct Desk<'a> {
    workspace: Entity<Workspace>,
    composer: FocusHandle,
    cx: &'a mut VisualTestContext,
}

impl<'a> Desk<'a> {
    /// A window on the first of two servers.
    fn new(cx: &'a mut TestAppContext) -> Self {
        let (workspace, cx) = open_window(cx);
        let composer = cx.update(|window, cx| {
            keymap::apply(cx);
            cx.set_global(Links(workspace.downgrade()));
            install_listings(cx);
            install_usage(cx);
            window.activate_window();
            workspace.update(cx, |this, cx| {
                let (backend, _) = Backend::record_requests();
                this.add_server(&server(OTHER), backend, Shell::default(), cx);
                let view = this.stage.conversations.main.clone();
                view.update(cx, |view, cx| view.focus_composer(window, cx));
            });
            window.focused(cx).unwrap()
        });
        Self {
            workspace,
            composer,
            cx,
        }
    }

    fn act<R>(
        &mut self,
        act: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) -> R,
    ) -> R {
        let workspace = self.workspace.clone();
        let result = self
            .cx
            .update(|window, cx| workspace.update(cx, |this, cx| act(this, window, cx)));
        draw(self.cx);
        result
    }

    /// Goes to the thread `a` with no page over it and the keys on its composer, then
    /// opens `pages` one after another.
    fn begin(&mut self, pages: &[Over]) {
        let composer = self.composer.clone();
        self.act(|this, window, cx| {
            this.close_usage(window, cx);
            this.close_settings(window, cx);
            this.select(Some(id("a")), cx);
            composer.focus(window, cx);
        });
        assert_eq!(self.shows(), (vec![], Keys::Composer));
        for page in pages {
            self.toggle(*page);
        }
    }

    fn toggle(&mut self, page: Over) {
        self.act(|this, window, cx| page.toggle(this, window, cx));
    }

    fn escape(&mut self) {
        self.cx.simulate_keystrokes("escape");
        draw(self.cx);
    }

    /// The pages that are open, the lowest first, and where the keys go.
    fn shows(&mut self) -> (Vec<Over>, Keys) {
        let (workspace, composer) = (self.workspace.clone(), self.composer.clone());
        self.cx.update(|window, cx| {
            let this = workspace.read(cx);
            let layers: Vec<_> = this.state.layers().collect();
            let page_of = |layer| EACH.into_iter().find(|page| page.layer() == layer).unwrap();
            let open = layers.iter().map(|(layer, _)| page_of(*layer)).collect();
            let on = this
                .stage
                .pages
                .focused(window, cx)
                .and_then(|keys| keys.on);
            let on_page = layers.iter().find(|(_, id)| Some(*id) == on);
            let on_page = on_page.map(|(layer, _)| page_of(*layer));
            let keys = if let Some(page) = on_page {
                Keys::On(page)
            } else if composer.is_focused(window) {
                Keys::Composer
            } else if this
                .stage
                .chrome
                .sidebar
                .search
                .focus_handle(cx)
                .is_focused(window)
            {
                Keys::Search
            } else if this.stage.chrome.focus_handle.is_focused(window) {
                Keys::Window
            } else {
                Keys::Lost
            };
            (open, keys)
        })
    }
}

/// What shows once `second` opened after `first`, and after each Escape from then on.
/// Without a place the keys go to nothing that is seen.
fn after_both(first: Over, second: Over) -> Vec<(Vec<Over>, Option<Keys>)> {
    let on = |open: &[Over], page| (open.to_vec(), Some(Keys::On(page)));
    let back = (vec![], Some(Keys::Composer));
    if first == second && second != Settings {
        // Its button closes it.
        return vec![back];
    }
    if second.lies_over(first) {
        return vec![on(&[first, second], second), on(&[first], first), back];
    }
    match first {
        // The settings are open already. The others have the conversation's place.
        Settings if second != Settings && second != Workflows => {
            let covered = (vec![second, Settings], None);
            vec![covered.clone(), covered]
        }
        // It takes the place of the first, or the usage makes way for it.
        _ => vec![on(&[second], second), back],
    }
}

#[test]
fn escape_goes_back_through_the_pages_that_opened() {
    run("escape_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn escape_in_scratch(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    for first in EACH {
        desk.begin(&[first]);
        assert_eq!(desk.shows(), (vec![first], Keys::On(first)));
        desk.escape();
        assert_eq!(desk.shows(), (vec![], Keys::Composer), "{first:?}");
        for second in EACH {
            desk.begin(&[first, second]);
            for (escapes, shows) in after_both(first, second).into_iter().enumerate() {
                if escapes > 0 {
                    desk.escape();
                }
                let (open, keys) = desk.shows();
                let case = format!("{first:?}, {second:?}, {escapes}");
                assert_eq!(open, shows.0, "{case}");
                match shows.1 {
                    Some(expected) => assert_eq!(keys, expected, "{case}"),
                    None => assert_ne!(keys, Keys::On(first), "{case}"),
                }
            }
        }
    }
}

type Way = fn(&mut Workspace, &mut Window, &mut Context<Workspace>);

/// How the user opens a page while the usage is on screen. The shortcuts, the menu bar and the
/// palette send the same actions.
const OPENS: [(&str, Way, Over); 10] = [
    (
        "the button of the pull requests",
        |this, window, cx| this.open_page(Page::PullRequests, window, cx),
        Pulls,
    ),
    (
        "the button of the issues",
        |this, window, cx| this.open_page(Page::Issues, window, cx),
        Issues,
    ),
    (
        "the button of the settings",
        |this, window, cx| this.open_page(Page::Settings, window, cx),
        Settings,
    ),
    (
        "the action for the pull requests",
        |_, window, cx| window.dispatch_action(Box::new(OpenPullRequests), cx),
        Pulls,
    ),
    (
        "the action for the issues",
        |_, window, cx| window.dispatch_action(Box::new(OpenIssues), cx),
        Issues,
    ),
    (
        "the menu bar's settings",
        |this, window, cx| this.open_settings(window, cx),
        Settings,
    ),
    (
        "the Claude accounts",
        |this, window, cx| this.open_claude_accounts(window, cx),
        Settings,
    ),
    (
        "where Node is",
        |this, window, cx| this.open_node_setting(window, cx),
        Settings,
    ),
    (
        "the scheduled tasks",
        |this, window, cx| this.open_scheduled_tasks(false, window, cx),
        Settings,
    ),
    (
        "the defaults of a project",
        |this, window, cx| {
            let project = ServerProject::new(server(SERVER), ProjectId("project".into()));
            this.open_project_thread_defaults(project, window, cx);
        },
        Settings,
    ),
];

// The page opened under the usage, so nothing seemed to happen.
#[test]
fn every_way_to_open_a_page_has_the_usage_make_way() {
    run("opens_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn opens_in_scratch(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    for (name, opens, page) in OPENS {
        // Also where it is open under the usage, and its button would else close it.
        for pages in [&[Usage][..], &[page, Usage]] {
            desk.begin(pages);
            desk.act(opens);
            let case = format!("{name}, {pages:?}");
            assert_eq!(desk.shows(), (vec![page], Keys::On(page)), "{case}");
            // Escape can lead back within the settings first.
            desk.act(|this, window, cx| this.close_layer(page.layer(), window, cx));
            assert_eq!(desk.shows(), (vec![], Keys::Composer), "{case}");
        }
    }
}

#[test]
fn the_palette_opens_a_page_in_place_of_the_usage() {
    run("palette_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn palette_in_scratch(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    let commands = desk.cx.update(|_, cx| {
        let text = tern_listings_view::text::t(cx);
        [(text.open_pull_requests, Pulls), (text.open_issues, Issues)]
    });
    for (title, page) in commands {
        desk.begin(&[Usage]);
        desk.act(|this, window, cx| this.open_palette(window, cx));
        desk.cx.simulate_input(title);
        draw(desk.cx);
        desk.cx.simulate_keystrokes("enter");
        draw(desk.cx);
        assert_eq!(desk.shows(), (vec![page], Keys::On(page)));
        desk.escape();
        assert_eq!(desk.shows(), (vec![], Keys::Composer), "{page:?}");
    }
}

#[test]
fn the_button_of_a_listing_closes_it_unless_the_usage_alone_covers_it() {
    run("button_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn button_in_scratch(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    for page in [Pulls, Issues] {
        for (pages, left) in [
            (&[page][..], &[][..]),
            (&[page, Usage], &[page]),
            // It would not show, so nothing makes way for it.
            (&[page, Settings], &[Settings]),
            (&[page, Settings, Usage], &[Settings, Usage]),
        ] {
            desk.begin(pages);
            desk.toggle(page);
            assert_eq!(desk.shows().0, left, "{pages:?}");
        }
    }
}

/// How the window goes elsewhere on the server on screen, whether that leaves the
/// settings too, and whether it leaves the usage.
const WAYS: [(&str, Way, bool, bool); 7] = [
    (
        "a row",
        |this, _, cx| this.select(Some(id("b")), cx),
        false,
        false,
    ),
    (
        "a thread that opens by itself",
        |this, _, cx| this.receive(&server(SERVER), Event::Launched(id("b")), cx),
        false,
        false,
    ),
    (
        "a new thread",
        |this, _, cx| this.new_thread(ProjectId("project".into()), cx),
        false,
        false,
    ),
    (
        "the palette",
        |this, window, cx| {
            let (thread, query) = (id("b"), String::new());
            this.answer_palette(Ask::Thread { thread, query }, window, cx);
        },
        true,
        false,
    ),
    (
        "a link",
        |this, window, cx| {
            let link = ThreadLink {
                environment: None,
                thread: id("b"),
            };
            this.open_thread_link(link, window, cx);
        },
        true,
        false,
    ),
    (
        "a banner",
        |this, _, cx| assert!(this.open_notified(&format!("{SERVER}#b"), cx)),
        true,
        true,
    ),
    (
        "an alert",
        |this, window, cx| this.open_toast(&format!("{SERVER}#b"), window, cx),
        true,
        true,
    ),
];

#[test]
fn what_the_window_goes_to_takes_the_place_of_a_page() {
    run("ways_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn ways_in_scratch(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    for (name, way, leaves_settings, leaves_usage) in WAYS {
        let stays = |page: &Over| match page {
            Archive | Pulls | Issues | Workflows => false,
            Settings => !leaves_settings,
            Usage => !leaves_usage,
        };
        for pages in [
            &[Archive][..],
            &[Pulls],
            &[Issues],
            &[Workflows],
            &[Settings],
            &[Usage],
            &[Workflows, Settings],
            &[Issues, Usage],
            &[Archive, Settings, Usage],
        ] {
            desk.begin(pages);
            desk.act(way);
            let open: Vec<_> = pages.iter().copied().filter(stays).collect();
            let (opened, keys) = desk.shows();
            assert_eq!(opened, open, "{name}, {pages:?}");
            assert_ne!(keys, Keys::Lost, "{name}, {pages:?}");
            if name == "a link" && !open.is_empty() {
                // It takes the keys from what stays over the thread that it opens.
                assert_eq!(keys, Keys::Window, "{name}, {pages:?}");
                continue;
            }
            for closed in 1..=open.len() {
                desk.escape();
                let (left, keys) = desk.shows();
                let case = format!("{name}, {pages:?}, {closed}");
                assert_eq!(left, open[..open.len() - closed], "{case}");
                assert_ne!(keys, Keys::Lost, "{case}");
            }
        }
    }
}

// The thread was selected already, so nothing but the page changes.
#[test]
fn a_page_makes_way_for_the_thread_under_it() {
    run("same_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn same_in_scratch(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.begin(&[]);
    // The panel changed as the window went to the thread, and does not from here on.
    desk.act(|this, _, _| this.stage.panels.changed = false);
    for page in EACH {
        for over in [Settings, Usage] {
            if !over.lies_over(page) {
                continue;
            }
            desk.begin(&[page, over]);
            desk.act(|this, _, cx| this.select(Some(id("a")), cx));
            let is_in_place = page.is_in_place();
            let open = if is_in_place {
                vec![over]
            } else {
                vec![page, over]
            };
            let case = format!("{page:?}, {over:?}");
            assert_eq!(desk.shows(), (open, Keys::On(over)), "{case}");
            desk.escape();
            if is_in_place {
                // Not to the page that went from under it.
                assert_eq!(desk.shows(), (vec![], Keys::Composer), "{case}");
            } else {
                assert_eq!(desk.shows(), (vec![page], Keys::On(page)), "{case}");
            }
        }
    }
    // One that nothing is over gives them back as it goes, if it had them.
    for page in EACH.into_iter().filter(|page| page.is_in_place()) {
        desk.begin(&[page]);
        desk.act(|this, _, cx| this.select(Some(id("a")), cx));
        assert_eq!(desk.shows(), (vec![], Keys::Composer), "{page:?}");
        desk.begin(&[page]);
        desk.act(|this, window, cx| {
            this.stage
                .chrome
                .sidebar
                .search
                .focus_handle(cx)
                .focus(window, cx);
            this.select(Some(id("a")), cx);
        });
        assert_eq!(desk.shows(), (vec![], Keys::Search), "{page:?}");
    }
}

#[test]
fn another_server_closes_what_was_of_the_one_before() {
    run("servers_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn servers_in_scratch(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    let open = |desk: &mut Desk| desk.shows().0;
    for page in EACH {
        desk.begin(&[page]);
        desk.act(|this, _, cx| this.switch_to(&server(OTHER), cx));
        let is_servers = matches!(page, Archive | Pulls | Issues);
        let stays = if is_servers { vec![] } else { vec![page] };
        assert_eq!(open(&mut desk), stays, "{page:?} goes to another");
        desk.act(|this, _, cx| this.switch_to(&server(SERVER), cx));
        assert_eq!(open(&mut desk), stays, "{page:?} comes back");

        // One that is not on screen has nothing on the page.
        desk.begin(&[page]);
        let add = |desk: &mut Desk, origin: &str, shell: Shell| {
            desk.act(|this, _, cx| {
                let (backend, _) = Backend::record_requests();
                this.add_server(&server(origin), backend, shell, cx);
            });
        };
        desk.act(|this, _, cx| this.drop_server(&server(OTHER), cx));
        assert_eq!(open(&mut desk), [page], "{page:?} without the other");

        // The page of workflows goes with the last, as the connect form shows there.
        let shell = desk.act(|this, _, _| this.shell().clone());
        desk.act(|this, _, cx| this.drop_server(&server(SERVER), cx));
        let stays = match page {
            Archive | Pulls | Issues | Workflows => vec![],
            Settings | Usage => vec![page],
        };
        assert_eq!(open(&mut desk), stays, "{page:?} without a server");
        add(&mut desk, SERVER, shell);
        add(&mut desk, OTHER, Shell::default());
    }
}

#[test]
fn the_archive_that_is_open_is_read_again_with_each_change_of_the_rows() {
    run("archive_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn archive_in_scratch(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    let (backend, mut calls) = Backend::record_calls();
    desk.act(|this, _, _| this.answer_by(backend));
    let mut reads = || {
        let calls = calls().into_iter();
        calls
            .filter(|call| call.method == GET_ARCHIVED_SHELL)
            .count()
    };
    let changed = |sequence: u64, title: &str| {
        let mut row = thread("b");
        row.title = title.into();
        Event::Shell(ShellStreamItem::ThreadUpdated {
            sequence,
            location: ThreadLocation::Active,
            thread: Box::new(row),
        })
    };
    let receive = |desk: &mut Desk, event| {
        desk.act(|this, _, cx| this.receive(&server(SERVER), event, cx));
    };
    receive(&mut desk, changed(1, "one"));
    assert_eq!(reads(), 0, "it is closed");
    desk.begin(&[Archive]);
    assert_eq!(reads(), 1);
    receive(&mut desk, changed(2, "two"));
    assert_eq!(reads(), 1);
    // Also under the settings, and for each change of one update.
    desk.toggle(Settings);
    desk.act(|this, _, cx| {
        for (sequence, title) in [(3, "three"), (4, "four")] {
            this.receive(&server(SERVER), changed(sequence, title), cx);
        }
    });
    assert_eq!(reads(), 2);
    // That the list is whole changes nothing in it, nor do another server's rows.
    receive(&mut desk, Event::Shell(ShellStreamItem::Synchronized));
    let rows = snapshot(Shell {
        threads: vec![thread("a")],
        ..Shell::default()
    });
    desk.act(|this, _, cx| this.receive(&server(OTHER), Event::Shell(rows), cx));
    assert_eq!(reads(), 0);
    desk.begin(&[]);
    receive(&mut desk, changed(5, "five"));
    assert_eq!(reads(), 0);
}

#[test]
fn an_answer_that_comes_late_changes_nothing_in_the_archive() {
    run("late_archive_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn late_archive_in_scratch(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    let (backend, mut calls) = Backend::record_calls();
    desk.act(|this, _, _| this.answer_by(backend));
    let archived = |name: &str| {
        json!({ "threads": [{
            "id": name, "projectId": "project", "title": name,
            "modelSelection": { "instanceId": "codex", "model": "fake-model" },
            "runtimeMode": "full-access", "interactionMode": "default",
            "lineage": { "relationshipToParent": null }, "status": "idle",
            "createdAt": "2026-12-01T12:00:00Z", "updatedAt": "2026-12-01T12:00:00Z",
            "archivedAt": "2026-12-01T12:00:00Z",
        }] })
    };
    let shows = |desk: &mut Desk| {
        ["archived-first", "archived-second"].map(|row| desk.cx.debug_bounds(row).is_some())
    };
    desk.begin(&[Archive]);
    let first = calls().pop().unwrap();
    desk.act(|this, _, cx| this.change_pages(PageChange::ReadArchive, cx));
    let second = calls().pop().unwrap();
    first.answer(Ok(archived("first")));
    draw(desk.cx);
    assert_eq!(shows(&mut desk), [false; 2], "it was asked again since");
    second.answer(Ok(archived("second")));
    draw(desk.cx);
    assert_eq!(shows(&mut desk), [false, true]);
}

#[test]
fn escape_closes_what_opened_over_a_page_before_the_page() {
    run("dialog_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn dialog_in_scratch(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    for page in EACH {
        desk.begin(&[page]);
        let workspace = desk.workspace.downgrade();
        desk.cx.update(|window, cx| {
            let thread = ServerThread::new(server(SERVER), id("b"));
            delete_dialog(thread, "b".into(), workspace, window, cx);
        });
        draw(desk.cx);
        let asks = |desk: &mut Desk| desk.cx.update(|window, cx| window.has_active_dialog(cx));
        assert!(asks(&mut desk));
        desk.escape();
        assert!(!asks(&mut desk));
        assert_eq!(desk.shows(), (vec![page], Keys::On(page)));
        desk.escape();
        assert_eq!(desk.shows(), (vec![], Keys::Composer), "{page:?}");
    }
    for page in [Pulls, Issues] {
        desk.begin(&[page]);
        desk.act(|this, window, cx| {
            let link = "https://github.com/owner/name".to_owned();
            this.open_link_menu(&link, point(px(9.), px(9.)), window, cx);
        });
        let menu = |desk: &mut Desk| desk.act(|this, _, _| this.stage.pages.link_menu.is_some());
        assert!(menu(&mut desk));
        desk.escape();
        assert!(!menu(&mut desk));
        assert_eq!(desk.shows().0, [page]);
    }
}
