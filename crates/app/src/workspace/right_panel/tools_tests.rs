//! What the tools in the panel go by: the folder that is searched, the pull request of the
//! thread, and the devices of the server.

use gpui_kit::{Context, Entity, TestAppContext, VisualTestContext, Window};
use serde_json::json;
use tern_backend::{Backend, Event, RecordedCall};
use tern_connections::servers::ServerKey;
use tern_core::Shell;
use tern_core::panel::launcher::Surface;
use tern_core::panel::owners::Owner;
use tern_core::panel::{PanelTab, ToolTab};
use tern_devices_view::device_list::DeviceListEvent;
use tern_protocol::device::DEVICE_LIST;
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::pull_request::{PULL_REQUESTS_CHECKS, ThreadPullRequestLink};
use tern_protocol::shell::ThreadShell;

use crate::workspace::Workspace;
use crate::workspace::test_support::{
    self, FOLDER, SERVER, device, devices, open_window, tell_devices, thread,
};

const OTHER: &str = "wss://other.invalid";
const SEARCH: PanelTab = PanelTab::Tool(ToolTab::Search);
const PULL_REQUEST: PanelTab = PanelTab::Tool(ToolTab::PullRequest);

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

fn id(id: &str) -> ThreadId {
    ThreadId(id.into())
}

fn server(origin: &str) -> ServerKey {
    ServerKey(origin.into())
}

/// The pull request `number` as the server read it at `updated`.
fn pull_request(number: u64, updated: &str) -> ThreadPullRequestLink {
    serde_json::from_value(json!({
        "host": "github.com", "repository": "owner/repo", "number": number,
        "url": format!("https://github.com/owner/repo/pull/{number}"),
        "source": "manual", "linkedAt": "2026-12-01T12:00:00Z",
        "snapshot": {
            "state": "open", "title": "Title", "headBranch": "topic", "baseBranch": "main",
            "isDraft": false, "updatedAt": updated
        }
    }))
    .unwrap()
}

/// A thread in a worktree of its own, with a pull request.
fn in_worktree(name: &str, number: u64) -> ThreadShell {
    ThreadShell {
        worktree_path: Some(format!("/worktrees/{name}")),
        pull_requests: vec![pull_request(number, "2026-12-01T12:00:00Z")],
        ..thread(name)
    }
}

/// A window on the thread `a`, and what its server is asked.
struct Tools<'a> {
    workspace: Entity<Workspace>,
    calls: Box<dyn FnMut() -> Vec<RecordedCall>>,
    cx: &'a mut VisualTestContext,
}

impl<'a> Tools<'a> {
    fn open(cx: &'a mut TestAppContext) -> Self {
        let (workspace, cx) = open_window(cx);
        let (backend, calls) = Backend::record_calls();
        workspace.update(cx, |this, cx| {
            this.answer_by(backend);
            this.change_shell(
                |shell| shell.threads = vec![in_worktree("a", 1), in_worktree("b", 2)],
                cx,
            );
            this.select(Some(id("a")), cx);
        });
        Self {
            workspace,
            calls: Box::new(calls),
            cx,
        }
    }

    fn act(&mut self, act: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>)) {
        self.cx.update(|window, cx| {
            self.workspace.update(cx, |this, cx| act(this, window, cx));
        });
        self.cx.run_until_parked();
        self.cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    /// Opens the tabs of the search and of the pull request.
    fn open_both(&mut self) {
        self.act(|this, window, cx| {
            this.toggle_project_search(window, cx);
            this.open_pull_request(window, cx);
        });
    }

    /// The folder that the search of the panel on screen looks in.
    fn folder(&mut self) -> Option<String> {
        self.workspace.read_with(self.cx, |this, cx| {
            let search = this.search_panel().expect("its tab is open");
            search.read(cx).folder().map(str::to_owned)
        })
    }

    /// The pull requests whose checks were asked for since the last time.
    fn checked(&mut self) -> Vec<u64> {
        let calls = (self.calls)().into_iter();
        let checks = calls.filter(|call| call.method == PULL_REQUESTS_CHECKS);
        checks
            .map(|call| call.input["number"].as_u64().unwrap())
            .collect()
    }
}

/// Has the server at [`SERVER`] change its rows by an event of its own.
fn rows(this: &mut Workspace, change: impl FnOnce(&mut Shell), cx: &mut Context<Workspace>) {
    let mut shell = this.shell().clone();
    change(&mut shell);
    let rows = Event::Shell(test_support::snapshot(shell));
    this.receive(&server(SERVER), rows, cx);
}

#[test]
fn the_search_and_the_pull_request_follow_the_thread_on_screen() {
    run("thread_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn thread_in_scratch(cx: &mut TestAppContext) {
    let mut window = Tools::open(cx);
    window.open_both();
    assert_eq!(window.folder().as_deref(), Some("/worktrees/a"));
    assert_eq!(window.checked(), [1]);

    // Each thread has tabs of its own, which go on where they were.
    window.act(|this, _, cx| this.select(Some(id("b")), cx));
    window.open_both();
    assert_eq!(window.folder().as_deref(), Some("/worktrees/b"));
    assert_eq!(window.checked(), [2]);
    window.act(|this, _, cx| this.select(Some(id("a")), cx));
    assert_eq!(window.folder().as_deref(), Some("/worktrees/a"));
    assert!(window.checked().is_empty());

    // A new thread is searched for in the folder of its project.
    window.act(|this, window, cx| {
        this.new_thread(ProjectId("project".into()), cx);
        this.toggle_project_search(window, cx);
    });
    assert_eq!(window.folder().as_deref(), Some(FOLDER));
}

#[test]
fn the_search_and_the_pull_request_follow_what_the_server_says_of_the_thread() {
    run("rows_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn rows_in_scratch(cx: &mut TestAppContext) {
    let mut window = Tools::open(cx);
    window.open_both();
    window.checked();

    window.act(|this, _, cx| {
        rows(
            this,
            |shell| shell.threads[0].worktree_path = Some("/worktrees/moved".into()),
            cx,
        );
    });
    assert_eq!(window.folder().as_deref(), Some("/worktrees/moved"));
    assert!(window.checked().is_empty());

    // The checks are read again as the server read the pull request again, and not for
    // another thread's.
    let read = |thread: usize, updated: &'static str| {
        move |this: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>| {
            let change = |shell: &mut Shell| {
                let number = shell.threads[thread].pull_requests[0].number;
                shell.threads[thread].pull_requests = vec![pull_request(number, updated)];
            };
            rows(this, change, cx);
        }
    };
    window.act(read(0, "2026-12-02T12:00:00Z"));
    assert_eq!(window.checked(), [1]);
    window.act(read(1, "2026-12-02T12:00:00Z"));
    assert!(window.checked().is_empty());

    // What changes and changes back within one update leaves both as they were.
    window.act(|this, _, cx| {
        rows(this, |shell| shell.threads[0].worktree_path = None, cx);
        let back = |shell: &mut Shell| {
            shell.threads[0].worktree_path = Some("/worktrees/moved".into());
        };
        rows(this, back, cx);
        this.select(Some(id("b")), cx);
        this.select(Some(id("a")), cx);
    });
    assert_eq!(window.folder().as_deref(), Some("/worktrees/moved"));
    assert!(window.checked().is_empty());

    window.act(|this, _, cx| rows(this, |shell| shell.threads[0].worktree_path = None, cx));
    assert_eq!(window.folder().as_deref(), Some(FOLDER));
}

#[test]
fn a_tool_that_closes_and_opens_again_within_one_update_goes_by_the_same() {
    run("again_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn again_in_scratch(cx: &mut TestAppContext) {
    let mut window = Tools::open(cx);
    window.open_both();
    window.checked();
    window.act(|this, window, cx| {
        this.close_panel_tab(&SEARCH, cx);
        this.close_panel_tab(&PULL_REQUEST, cx);
        this.toggle_project_search(window, cx);
        this.open_pull_request(window, cx);
    });
    assert_eq!(window.folder().as_deref(), Some("/worktrees/a"));
    assert_eq!(window.checked(), [1]);
}

#[test]
fn a_tool_opened_in_the_panel_of_another_thread_goes_by_that_once_it_shows() {
    run("put_away_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn put_away_in_scratch(cx: &mut TestAppContext) {
    let mut window = Tools::open(cx);
    window.act(|this, window, cx| {
        this.on_panel_of(Owner::Thread(id("b")), cx, |this, slot, cx| {
            this.place_project_search(slot, window, cx);
            this.place_pull_request(slot, window, cx);
        });
    });
    assert!(window.checked().is_empty());
    window.act(|this, _, cx| this.select(Some(id("b")), cx));
    assert_eq!(window.folder().as_deref(), Some("/worktrees/b"));
    assert_eq!(window.checked(), [2]);
}

#[test]
fn the_list_of_devices_goes_by_the_server_and_the_thread_on_screen() {
    run("devices_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn devices_in_scratch(cx: &mut TestAppContext) {
    let mut window = Tools::open(cx);
    tell_devices(&window.workspace, devices(&[], &["phone"]), window.cx);
    let show = |this: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>| {
        this.open_surface(Surface::Tool(ToolTab::Device), window, cx);
    };
    // The list asks the server as its tab opens, so it has both by then.
    window.act(show);
    let lists = |calls: Vec<RecordedCall>| {
        let lists = calls.iter().filter(|call| call.method == DEVICE_LIST);
        lists.count()
    };
    assert_eq!(lists((window.calls)()), 1);

    // A device that is open on the thread shows, which needs no answer of the server. The
    // list knows that by what the server said last and by the thread.
    let picks = |window: &mut Tools<'_>, name: &str| {
        let list = window.workspace.read_with(window.cx, |this, _| {
            let (list, _) = this.views().unwrap().devices.as_ref().unwrap();
            list.clone()
        });
        let picked = std::rc::Rc::new(std::cell::RefCell::new(None));
        let heard = picked.clone();
        let _hears = window.cx.update(|_, cx| {
            cx.subscribe(&list, move |_, event: &DeviceListEvent, _| {
                if let DeviceListEvent::Shown(thread, device) = event {
                    *heard.borrow_mut() = Some((thread.clone(), device.clone()));
                }
            })
        });
        let card = format!("open-{name}");
        let at = window.cx.update(|window, _| {
            use gpui_kit::test::TestWindowExt as _;
            window.find(card).bounds().center()
        });
        window.cx.simulate_click(at, Default::default());
        window.cx.run_until_parked();
        picked.take()
    };
    tell_devices(
        &window.workspace,
        devices(&[("b", "phone")], &["tablet"]),
        window.cx,
    );
    window.act(|this, window, cx| {
        this.select(Some(id("b")), cx);
        show(this, window, cx);
        // It shows the tab of the device that is open there, with the list beside it.
        this.add_device(window, cx);
    });
    assert_eq!(
        picks(&mut window, "local-phone"),
        Some((id("b"), device("phone")))
    );
}

#[test]
fn the_tools_on_another_server_ask_that_one() {
    run("server_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn server_in_scratch(cx: &mut TestAppContext) {
    let mut window = Tools::open(cx);
    window.open_both();
    window.checked();
    let (elsewhere, mut asked_elsewhere) = Backend::record_calls();
    window.act(|this, window, cx| {
        let shell = this.shell().clone();
        this.add_server(&server(OTHER), elsewhere, shell, cx);
        this.switch_to(&server(OTHER), cx);
        this.select(Some(id("a")), cx);
        this.toggle_project_search(window, cx);
        this.open_pull_request(window, cx);
    });
    assert_eq!(window.folder().as_deref(), Some("/worktrees/a"));
    let asked = asked_elsewhere().into_iter();
    let checks = asked.filter(|call| call.method == PULL_REQUESTS_CHECKS);
    assert_eq!(checks.count(), 1);
    assert!(window.checked().is_empty());

    // The server that was left had its panels closed.
    window.act(|this, _, cx| {
        this.switch_to(&server(SERVER), cx);
        this.select(Some(id("a")), cx);
        assert!(!this.panel().tabs().contains(&SEARCH));
    });
}
