//! A link to a page that is open in a browser tab brings that tab back, one that
//! asks for a tab of its own gets it in the same thread, and an agent reaches the
//! windows a page opens. The tabs here are over fake web views, since a test
//! window holds no real one.

use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use tern_core::panel::{PanelTab, owners::Owner};
use tern_preview::address::Target;
use tern_preview::host::{HostEvent, HostEvents, Navigation};
use tern_preview::opening::NewWindow;
use tern_preview::testing::{Calls, FakeWebView};
use tern_preview_view::host::{Host, Opened};
use tern_preview_view::panel::PreviewPanel;
use tern_protocol::ids::ThreadId;
use tern_protocol::preview_automation::{Address, Operation, Readiness, Status};

use crate::workspace::Workspace;
use crate::workspace::preview_agents::Asked;
use crate::workspace::test_support::{self, open_window};

mod agents;

const FIRST: &str = "https://example.com/pull/1";
const SECOND: &str = "https://example.com/pull/2";

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

fn web(url: &str) -> Target {
    Target::Web(url.into())
}

/// A browser tab over a fake web view.
struct FakeTab {
    tab: PanelTab,
    calls: Calls,
    events: HostEvents,
}

impl FakeTab {
    /// Has the page at `url` come in the tab, as from a link in it.
    fn arrive(&self, url: &str, cx: &mut VisualTestContext) {
        for (loading, committed) in [(true, true), (false, false)] {
            let navigation = Navigation {
                url: Some(url.into()),
                loading,
                ..Navigation::default()
            };
            self.events.send(HostEvent::Navigation(navigation)).unwrap();
            if committed {
                self.events.send(HostEvent::Committed).unwrap();
            }
        }
        cx.run_until_parked();
    }

    /// The loads it took since it was last asked.
    fn loads(&self) -> Vec<String> {
        let calls = std::mem::take(&mut *self.calls.borrow_mut());
        calls
            .into_iter()
            .filter_map(|call| call.strip_prefix("load ").map(str::to_owned))
            .collect()
    }
}

/// Opens `url` in a new browser tab in front of the panel's others.
fn open_tab(workspace: &Entity<Workspace>, url: &str, cx: &mut VisualTestContext) -> FakeTab {
    let (view, calls) = FakeWebView::new();
    let (events, receiver) = tokio::sync::mpsc::unbounded_channel();
    events.send(HostEvent::Ready).unwrap();
    let tab = cx.update(|window, cx| {
        let panel =
            cx.new(|cx| PreviewPanel::with_view(Box::new(view), None, receiver, window, cx));
        panel.update(cx, |panel, cx| panel.open(web(url), window, cx));
        workspace.update(cx, |this, cx| {
            this.next_preview += 1;
            let tab = PanelTab::Preview(this.next_preview);
            let events = cx.subscribe_in(&panel, window, Workspace::preview_event);
            let id = this.next_preview;
            this.views_mut().previews.push((id, panel.clone(), events));
            this.show_preview(tab.clone(), window, cx);
            tab
        })
    });
    let opened = FakeTab { tab, calls, events };
    opened.arrive(url, cx);
    opened.loads();
    opened
}

/// A window on the thread `a`, with the first page open behind the second.
fn open_tabs(
    cx: &mut TestAppContext,
) -> (Entity<Workspace>, FakeTab, FakeTab, &mut VisualTestContext) {
    let (workspace, cx) = open_window(cx);
    workspace.update(cx, |this, cx| this.select(Some(ThreadId("a".into())), cx));
    let first = open_tab(&workspace, FIRST, cx);
    let second = open_tab(&workspace, SECOND, cx);
    (workspace, first, second, cx)
}

fn click(workspace: &Entity<Workspace>, target: Target, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| this.open_in_preview(target, window, cx));
    });
    cx.run_until_parked();
}

fn is_front(workspace: &Entity<Workspace>, tab: &FakeTab, cx: &mut VisualTestContext) -> bool {
    workspace.read_with(cx, |this, _| this.panel().tabs().is_active(&tab.tab))
}

fn count(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> usize {
    workspace.read_with(cx, |this, _| {
        assert_eq!(
            this.panel().tabs().tabs().len(),
            this.views().unwrap().previews.len()
        );
        this.views().unwrap().previews.len()
    })
}

/// The open tab a click on a link to `url` would bring back.
fn found(workspace: &Entity<Workspace>, url: &str, cx: &mut VisualTestContext) -> Option<PanelTab> {
    let target = web(url);
    workspace.read_with(cx, |this, cx| {
        let open = this.preview_with(this.panel().slot(), |panel| panel.reopens(&target), cx);
        open.map(|(tab, _)| tab)
    })
}

/// Has the server say it serves the file at `path` at `url`, for a link in
/// the thread `a`.
fn serve(workspace: &Entity<Workspace>, path: &str, url: &str, cx: &mut VisualTestContext) {
    let owner = Owner::Thread(ThreadId("a".into()));
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.open_served_in_preview(
                owner,
                path,
                url.into(),
                (
                    this.backend().unwrap().clone(),
                    tern_protocol::attachments::CreateAssetUrlInput::workspace_file("a", path),
                ),
                window,
                cx,
            )
        });
    });
    cx.run_until_parked();
}

#[test]
fn a_link_to_an_open_page_brings_its_tab_back() {
    run("back_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn back_in_scratch(cx: &mut TestAppContext) {
    let (workspace, first, second, cx) = open_tabs(cx);
    assert!(is_front(&workspace, &second, cx));

    click(&workspace, web(FIRST), cx);
    assert!(is_front(&workspace, &first, cx));
    // Again, with the tab in front already.
    click(&workspace, web(FIRST), cx);
    assert!(is_front(&workspace, &first, cx));

    // With the panel put away.
    cx.update(|window, cx| workspace.update(cx, |this, cx| this.toggle_right_panel(window, cx)));
    assert!(!is_front(&workspace, &first, cx));
    click(&workspace, web(FIRST), cx);
    assert!(is_front(&workspace, &first, cx));

    assert_eq!(count(&workspace, cx), 2);
    assert_eq!(first.loads(), Vec::<String>::new());

    // Another place in the page, which the tab goes to.
    let place = format!("{SECOND}#files");
    click(&workspace, web(&place), cx);
    assert!(is_front(&workspace, &second, cx));
    assert_eq!(count(&workspace, cx), 2);
    assert_eq!(second.loads(), [place]);
}

#[test]
fn a_tab_the_user_took_elsewhere_is_left_alone() {
    run("elsewhere_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn elsewhere_in_scratch(cx: &mut TestAppContext) {
    let (workspace, first, second, cx) = open_tabs(cx);
    let third = "https://example.com/pull/3";
    first.arrive(third, cx);
    assert_eq!(found(&workspace, FIRST, cx), None);
    assert_eq!(found(&workspace, third, cx), Some(first.tab.clone()));
    assert_eq!(found(&workspace, SECOND, cx), Some(second.tab.clone()));

    // Another thread's panel has none of these tabs.
    workspace.update(cx, |this, cx| this.select(Some(ThreadId("b".into())), cx));
    assert_eq!(found(&workspace, SECOND, cx), None);
}

#[test]
fn of_two_tabs_on_a_page_the_one_in_front_stays() {
    run("two_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn two_in_scratch(cx: &mut TestAppContext) {
    let (workspace, first, second, cx) = open_tabs(cx);
    second.arrive(FIRST, cx);
    assert_eq!(found(&workspace, FIRST, cx), Some(second.tab.clone()));

    // One already at the place a link leads to needs no load.
    let place = format!("{FIRST}#files");
    first.arrive(&place, cx);
    assert_eq!(found(&workspace, &place, cx), Some(first.tab.clone()));
}

#[test]
fn a_file_the_server_serves_is_found_by_its_path() {
    run("served_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn served_in_scratch(cx: &mut TestAppContext) {
    let (workspace, first, second, cx) = open_tabs(cx);
    let path = "/project/report.html";
    // The server signs another address each time.
    let signed = |time: u32| format!("http://server.invalid/api/assets/{time}/report.html");
    let served = |workspace: &Entity<Workspace>, path: &str, cx: &mut VisualTestContext| {
        workspace.read_with(cx, |this, cx| {
            let open =
                this.preview_with(this.panel().slot(), |panel| panel.reopens_served(path), cx);
            open.map(|(tab, _)| tab)
        })
    };
    workspace.update(cx, |this, cx| {
        let panel = this.preview(this.panel().slot(), &first.tab).unwrap();
        panel.update(cx, |panel, _| panel.set_served(path, &signed(1), None));
    });
    first.arrive(&signed(1), cx);

    serve(&workspace, path, &signed(2), cx);
    assert!(is_front(&workspace, &first, cx));
    assert_eq!(first.loads(), [signed(2)]);
    first.arrive(&signed(2), cx);
    assert_eq!(served(&workspace, "/project/other.html", cx), None);

    // The user left the thread before the server answered: its tab waits in
    // its own panel.
    click(&workspace, web(SECOND), cx);
    workspace.update(cx, |this, cx| this.select(Some(ThreadId("b".into())), cx));
    serve(&workspace, path, &signed(3), cx);
    assert_eq!(first.loads(), [signed(3)]);
    assert_eq!(count(&workspace, cx), 0);
    workspace.update(cx, |this, cx| this.select(Some(ThreadId("a".into())), cx));
    assert!(is_front(&workspace, &first, cx));
    assert_eq!(count(&workspace, cx), 2);
    assert_eq!(second.loads(), Vec::<String>::new());

    // A tab the user took from the file to another page has it no more.
    first.arrive(&signed(3), cx);
    first.arrive(FIRST, cx);
    assert_eq!(served(&workspace, path, cx), None);
}

#[test]
fn a_link_that_asks_for_a_tab_gets_it_in_its_own_thread() {
    run("beside_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn beside_in_scratch(cx: &mut TestAppContext) {
    let (workspace, first, second, cx) = open_tabs(cx);
    let ask = |tab: &FakeTab, background, cx: &mut VisualTestContext| {
        let url = "https://example.com/pull/3".into();
        let asked = HostEvent::NewTab { url, background };
        tab.events.send(asked).unwrap();
        cx.run_until_parked();
    };
    ask(&second, true, cx);
    assert_eq!(count(&workspace, cx), 3);
    assert!(is_front(&workspace, &second, cx));

    // The page that asks is behind another tab, as one an agent works in.
    ask(&first, false, cx);
    assert_eq!(count(&workspace, cx), 4);
    assert!(is_front(&workspace, &second, cx));

    ask(&second, false, cx);
    assert_eq!(count(&workspace, cx), 5);
    assert!(!is_front(&workspace, &second, cx));
    // Neither page went anywhere itself.
    assert!(first.loads().is_empty() && second.loads().is_empty());

    // The user is on another thread by now, which gets nothing.
    workspace.update(cx, |this, cx| this.select(Some(ThreadId("b".into())), cx));
    ask(&second, false, cx);
    assert_eq!(count(&workspace, cx), 0);
    workspace.update(cx, |this, cx| this.select(Some(ThreadId("a".into())), cx));
    assert_eq!(count(&workspace, cx), 6);

    // A deliberate menu choice changes subsequent agent opens in this
    // thread. A link from another profile still follows its own opener.
    use tern_preview::profiles::Profile;
    let selected = cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            let opener = this.preview(this.panel().slot(), &second.tab).unwrap();
            this.open_beside(&opener, None, false, Some(Profile::Incognito), window, cx);
            this.next_preview
        })
    });
    let latest = |cx: &mut VisualTestContext| {
        workspace.read_with(cx, |this, cx| {
            this.views()
                .unwrap()
                .previews
                .last()
                .unwrap()
                .1
                .read(cx)
                .profile()
        })
    };
    assert_eq!(latest(cx), Profile::Incognito);
    ask(&first, true, cx);
    assert_eq!(latest(cx), Profile::Original);
    let new_agent_tab = |cx: &mut VisualTestContext| {
        ask_as_agent(
            &workspace,
            None,
            Operation::Open {
                address: None,
                show: false,
                reuse: false,
            },
            cx,
        )
        .unwrap();
        latest(cx)
    };
    assert_eq!(new_agent_tab(cx), Profile::Incognito);
    workspace.update(cx, |this, cx| {
        this.close_panel_tab(&PanelTab::Preview(selected), cx)
    });
    assert_eq!(new_agent_tab(cx), Profile::Original);
}

/// Does `operation` on the page `tab` names, as an agent of the thread `a`, and
/// answers why it could not.
fn ask_as_agent(
    workspace: &Entity<Workspace>,
    tab: Option<&str>,
    operation: Operation,
    cx: &mut VisualTestContext,
) -> Result<(), String> {
    let asked = Asked {
        thread: &ThreadId("a".into()),
        tab,
        served: None,
        deadline: Instant::now() + Duration::from_secs(1),
    };
    let started = cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.start_preview_request(asked, operation, window, cx)
        })
    });
    cx.run_until_parked();
    started.map(drop)
}

#[test]
fn an_agent_reaches_the_window_its_tab_opened() {
    run("window_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn window_in_scratch(cx: &mut TestAppContext) {
    let (workspace, first, _second, cx) = open_tabs(cx);
    let thread = ThreadId("a".into());
    let status = |cx: &mut VisualTestContext| -> Status {
        workspace.read_with(cx, |this, cx| {
            let worked = this.agents_tab(&thread, None, cx).unwrap();
            this.preview_status(&thread, worked, cx)
        })
    };
    let (view, calls) = FakeWebView::new();
    let (events, receiver) = tokio::sync::mpsc::unbounded_channel();
    events.send(HostEvent::Ready).unwrap();
    let opened = Opened::new(receiver, true, |_, _| Some(Host::over(Box::new(view))));
    let window = NewWindow::new((None, None), opened);
    let opened = HostEvent::Opened(Rc::new(window));
    first.events.send(opened).unwrap();
    cx.run_until_parked();

    // The window comes after the tab whose page opened it.
    let tabs = status(cx).tabs;
    let openers: Vec<_> = tabs.iter().map(|tab| tab.opened_by.as_ref()).collect();
    assert_eq!(openers, [None, Some(&tabs[0].tab_id), None]);
    let (tab, window) = (tabs[0].tab_id.as_str(), tabs[1].tab_id.as_str());

    // Its page is waited for, so it goes nowhere else.
    let navigate = Operation::Navigate {
        address: Address::Url { url: SECOND.into() },
        readiness: Readiness::None,
    };
    // A script could lead it elsewhere too, or type a password.
    let evaluate = Operation::Evaluate {
        expression: "location.href = '/'".into(),
        await_promise: true,
    };
    for refused in [navigate, evaluate] {
        assert!(ask_as_agent(&workspace, Some(window), refused, cx).is_err());
    }
    let look = |cx: &mut VisualTestContext| {
        let snapshot = Operation::Snapshot {
            picture: tern_protocol::preview_automation::Picture::None,
        };
        ask_as_agent(&workspace, Some(window), snapshot, cx)
    };
    assert_eq!(look(cx), Ok(()));
    assert_eq!(status(cx).tab_id.as_deref(), Some(window));

    // The agent goes on in the tab once the window is gone.
    let closed = ask_as_agent(&workspace, Some(window), Operation::Close, cx);
    assert_eq!(closed, Ok(()));
    assert_eq!(Rc::strong_count(&calls), 1, "its web view is gone");
    assert_eq!(status(cx).tab_id.as_deref(), Some(tab));
    assert!(look(cx).is_err());
}
