//! What the server of a request hears of it: which tab was used, why nothing was
//! done, and which tabs there are. Each request is answered once, whatever becomes of
//! its tab, its thread and its server meanwhile.

use std::rc::Rc;
use std::time::Duration;

use serde_json::{Value, json};
use tern_backend::{Backend, RecordedCall};
use tern_connections::servers::ServerKey;
use tern_core::RpcError;
use tern_preview::opening::NewWindow;
use tern_preview_view::host::{Host, Opened};
use tern_protocol::attachments::CREATE_ASSET_URL;
use tern_protocol::preview_automation::{
    Address, REPORT, RESPOND, Readiness, ReportInput, Request, RequestItem, RespondInput,
};

use super::*;
use crate::state::{Input, TabChange};
use crate::workspace::events::Incoming;
use crate::workspace::test_support::{SERVER, thread};

const OTHER: &str = "wss://other.invalid";
/// More than any request here takes, in milliseconds.
const PATIENCE: u64 = 60_000;

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.run_until_parked();
}

/// Lets what looks at a page again and again look once more.
fn wait(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
}

fn id(id: &str) -> ThreadId {
    ThreadId(id.into())
}

fn key(origin: &str) -> ServerKey {
    ServerKey(origin.into())
}

/// The end of a server that the window reports to and answers.
pub(super) struct Server {
    origin: &'static str,
    calls: Box<dyn FnMut() -> Vec<RecordedCall>>,
    kept: Vec<RecordedCall>,
}

impl Server {
    fn new(origin: &'static str, calls: impl FnMut() -> Vec<RecordedCall> + 'static) -> Self {
        Self {
            origin,
            calls: Box::new(calls),
            kept: Vec::new(),
        }
    }

    /// What it was sent by `method` since the test last looked for that.
    fn sent(&mut self, method: &str) -> Vec<RecordedCall> {
        self.kept.extend((self.calls)());
        let (sent, kept) = std::mem::take(&mut self.kept)
            .into_iter()
            .partition(|call| call.method == method);
        self.kept = kept;
        sent
    }

    /// The one file it was asked where it serves it.
    #[track_caller]
    fn asked_file(&mut self) -> RecordedCall {
        let mut sent = self.sent(CREATE_ASSET_URL);
        assert_eq!(sent.len(), 1);
        sent.remove(0)
    }

    fn reports(&mut self, cx: &mut VisualTestContext) -> Vec<ReportInput> {
        draw(cx);
        let sent = self.sent(REPORT).into_iter();
        sent.map(|call| serde_json::from_value(call.input).unwrap())
            .collect()
    }

    #[track_caller]
    fn report(&mut self, cx: &mut VisualTestContext) -> ReportInput {
        let mut reports = self.reports(cx);
        assert_eq!(reports.len(), 1, "{reports:?}");
        reports.remove(0)
    }

    /// Its agent of `thread` asks for `operation` on `tab`.
    pub(super) fn asks(
        &self,
        workspace: &Entity<Workspace>,
        named: (&str, &str, Option<&str>),
        operation: Operation,
        cx: &mut VisualTestContext,
    ) {
        self.sends(workspace, request(named, operation), cx);
    }

    fn sends(&self, workspace: &Entity<Workspace>, item: RequestItem, cx: &mut VisualTestContext) {
        workspace.update(cx, |this, cx| {
            let server = this.id_of(&key(self.origin));
            let came = cx.background_executor().now();
            this.take_in(server, Incoming::PreviewRequest { item, came }, cx);
        });
        cx.run_until_parked();
    }

    /// The answers it got since the test last looked, each with its request.
    fn answers(&mut self) -> Vec<(String, Result<Value, String>)> {
        let sent = self.sent(RESPOND).into_iter();
        sent.map(|call| {
            let answer: RespondInput = serde_json::from_value(call.input).unwrap();
            let outcome = match (answer.result, answer.error) {
                (Some(result), None) => Ok(result),
                (None, Some(error)) => Err(error),
                both => panic!("an answer is one or the other, not {both:?}"),
            };
            (answer.request_id, outcome)
        })
        .collect()
    }

    /// The one answer it got, which is to `request`.
    #[track_caller]
    fn answer(&mut self, request: &str) -> Result<Value, String> {
        let mut answers = self.answers();
        assert_eq!(answers.len(), 1, "{answers:?}");
        let (answered, outcome) = answers.remove(0);
        assert_eq!(answered, request);
        outcome
    }

    /// The tab that its agent of `thread` works in when it names none.
    #[track_caller]
    fn tab_of(
        &mut self,
        workspace: &Entity<Workspace>,
        thread: &str,
        cx: &mut VisualTestContext,
    ) -> Value {
        self.asks(workspace, ("which", thread, None), Operation::Status, cx);
        self.answer("which").unwrap()["tabId"].clone()
    }
}

fn request(
    (request, thread, tab): (&str, &str, Option<&str>),
    operation: Operation,
) -> RequestItem {
    RequestItem::Request(Request {
        request_id: request.into(),
        thread_id: id(thread),
        tab_id: tab.map(str::to_owned),
        operation,
        timeout_ms: PATIENCE,
    })
}

fn navigate(url: &str) -> Operation {
    Operation::Navigate {
        address: Address::Url { url: url.into() },
        readiness: Readiness::Load,
    }
}

/// To go on in the tab the agent has, or to open one.
fn open(address: Option<&str>, show: bool) -> Operation {
    Operation::Open {
        address: address.map(|url| Address::Url { url: url.into() }),
        show,
        reuse: true,
    }
}

fn snapshot() -> Operation {
    Operation::Snapshot {
        picture: tern_protocol::preview_automation::Picture::None,
    }
}

/// Has the calls to the server on screen come to the test.
pub(super) fn listen(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Server {
    let (backend, calls) = Backend::record_calls();
    workspace.update(cx, |this, _| this.answer_by(backend));
    Server::new(SERVER, calls)
}

/// A window on the thread `a`, with the first page open behind the second, whose server
/// is told of what the window does.
fn window(
    cx: &mut TestAppContext,
) -> (
    Entity<Workspace>,
    Server,
    [FakeTab; 2],
    &mut VisualTestContext,
) {
    let (workspace, first, second, cx) = open_tabs(cx);
    let server = listen(&workspace, cx);
    (workspace, server, [first, second], cx)
}

/// Has the window follow another server too, which has the thread `there`.
fn add_other(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Server {
    let (backend, calls) = Backend::record_calls();
    workspace.update(cx, |this, cx| {
        let shell = tern_core::Shell {
            threads: vec![thread("there")],
            synchronized: true,
            ..Default::default()
        };
        this.add_server(&key(OTHER), backend, shell, cx);
    });
    Server::new(OTHER, calls)
}

fn go(workspace: &Entity<Workspace>, origin: &str, cx: &mut VisualTestContext) {
    workspace.update(cx, |this, cx| this.switch_to(&key(origin), cx));
}

fn select(workspace: &Entity<Workspace>, thread: &str, cx: &mut VisualTestContext) {
    workspace.update(cx, |this, cx| this.select(Some(id(thread)), cx));
    draw(cx);
}

/// Has the page of `tab` open a window, over a web view that the calls are of.
fn open_popup(tab: &FakeTab) -> Calls {
    let (view, calls) = FakeWebView::new();
    let (events, receiver) = tokio::sync::mpsc::unbounded_channel();
    events.send(HostEvent::Ready).unwrap();
    let opened = Opened::new(receiver, true, |_, _| Some(Host::over(Box::new(view))));
    let window = NewWindow::new((None, None), opened);
    tab.events.send(HostEvent::Opened(Rc::new(window))).unwrap();
    calls
}

/// The tabs that a status says the thread has, in the order they opened.
fn tabs(status: &Value) -> Vec<Value> {
    let tabs = status["tabs"].as_array().unwrap().iter();
    tabs.map(|tab| tab["tabId"].clone()).collect()
}

/// The entity of a tab of the thread `a`, on screen or not.
fn entity(
    workspace: &Entity<Workspace>,
    tab: &PanelTab,
    cx: &mut VisualTestContext,
) -> gpui_kit::EntityId {
    workspace.read_with(cx, |this, _| {
        let panel = this.state.panel_of(&Owner::Thread(id("a"))).unwrap();
        this.preview(panel.slot(), tab).unwrap().entity_id()
    })
}

fn has_panel(workspace: &Entity<Workspace>, thread: &str, cx: &mut VisualTestContext) -> bool {
    let owner = Owner::Thread(id(thread));
    workspace.read_with(cx, |this, _| this.state.panel_of(&owner).is_some())
}

#[test]
fn an_agent_gets_the_tab_it_names_or_worked_in_or_the_one_in_front_or_the_newest() {
    run("agents::which_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn which_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut server, [first, second], cx) = window(cx);
    server.asks(&workspace, ("1", "a", None), Operation::Status, cx);
    let status = server.answer("1").unwrap();
    let [one, two]: [Value; 2] = tabs(&status).try_into().unwrap();
    // The one in front.
    assert_eq!(status["tabId"], two);
    click(&workspace, web(FIRST), cx);
    assert_eq!(server.tab_of(&workspace, "a", cx), one);

    // Without one in front, the one that opened last, wherever it is in the strip.
    workspace.update(cx, |this, cx| {
        this.place_changes(this.panel().slot(), cx);
        for tab in [&second.tab, &first.tab] {
            this.change_tabs_here(TabChange::Turned(tab.clone()), cx);
        }
        let changes = PanelTab::Tool(tern_core::panel::ToolTab::Changes);
        this.change_tabs_here(TabChange::Activate(changes), cx);
    });
    assert_eq!(server.tab_of(&workspace, "a", cx), two);

    // One that it names, in which it works from then on. To ask how a tab is uses none.
    server.asks(&workspace, ("2", "a", one.as_str()), Operation::Status, cx);
    assert_eq!(server.answer("2").unwrap()["tabId"], one);
    assert_eq!(server.tab_of(&workspace, "a", cx), two);
    let resize = Operation::Resize {
        viewport: Default::default(),
    };
    server.asks(&workspace, ("3", "a", one.as_str()), resize, cx);
    wait(cx);
    assert_eq!(server.answer("3").unwrap()["tabId"], one);
    click(&workspace, web(SECOND), cx);
    assert_eq!(server.tab_of(&workspace, "a", cx), one);

    // Once that closed it is the one in front again.
    server.asks(&workspace, ("4", "a", None), Operation::Close, cx);
    let left = server.answer("4").unwrap();
    assert_eq!((&left["tabId"], tabs(&left)), (&two, vec![two.clone()]));
    assert_eq!(Rc::strong_count(&first.calls), 1, "its page is gone");

    // And with none left, none.
    server.asks(&workspace, ("5", "a", None), Operation::Close, cx);
    let left = server.answer("5").unwrap();
    assert_eq!((&left["tabId"], tabs(&left)), (&Value::Null, Vec::new()));
}

#[test]
fn an_agent_that_can_use_no_tab_hears_why_once() {
    run("agents::refused_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn refused_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut server, _tabs, cx) = window(cx);
    let mut other = add_other(&workspace, cx);

    // A number of no tab, as one from before tern started again.
    let gone = Some("preview-1-1");
    server.asks(&workspace, ("1", "a", gone), snapshot(), cx);
    let why = server.answer("1").unwrap_err();
    assert!(why.contains("no browser tab preview-1-1"), "{why}");
    // The tabs of a thread are no other's.
    let of_a = server.tab_of(&workspace, "a", cx);
    server.asks(&workspace, ("2", "b", of_a.as_str()), Operation::Close, cx);
    assert!(server.answer("2").is_err());
    for operation in [snapshot(), navigate(FIRST), Operation::Close] {
        server.asks(&workspace, ("3", "b", None), operation, cx);
        assert!(server.answer("3").unwrap_err().contains("preview_open"));
    }
    // To ask how the tabs are opens none.
    server.asks(&workspace, ("4", "b", None), Operation::Status, cx);
    let status = server.answer("4").unwrap();
    assert_eq!(status["available"], true);
    assert!(tabs(&status).is_empty());
    assert!(!has_panel(&workspace, "b", cx));

    server.asks(&workspace, ("5", "gone", None), open(None, true), cx);
    let why = server.answer("5").unwrap_err();
    assert!(why.contains("does not list this thread"), "{why}");
    // Nothing opens for an address that will not.
    let ftp = open(Some("ftp://example.com"), true);
    server.asks(&workspace, ("6", "b", None), ftp, cx);
    assert!(server.answer("6").unwrap_err().contains("ftp:"));
    assert!(!has_panel(&workspace, "b", cx));

    // A server that is not on screen.
    for operation in [Operation::Status, open(None, true)] {
        other.asks(&workspace, ("7", "there", None), operation, cx);
        let why = other.answer("7").unwrap_err();
        assert!(why.contains("on another server now"), "{why}");
    }
    assert!(server.answers().is_empty());
}

#[test]
fn a_tab_an_agent_opens_leaves_the_user_where_they_are() {
    run("agents::off_screen_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn off_screen_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut server, [first, second], cx) = window(cx);
    let one = entity(&workspace, &first.tab, cx);
    let two = entity(&workspace, &second.tab, cx);
    select(&workspace, "b", cx);
    first.loads();

    server.asks(&workspace, ("1", "a", None), open(None, true), cx);
    let opened = server.answer("1").unwrap();
    assert_eq!(opened["url"], SECOND);
    assert_eq!(opened["visible"], false);
    let page = "https://example.com/pull/9";
    let named = tabs(&opened)[0].clone();
    server.asks(&workspace, ("2", "a", named.as_str()), navigate(page), cx);
    first.arrive(page, cx);
    wait(cx);
    assert_eq!(server.answer("2").unwrap()["url"], page);
    assert_eq!(first.loads(), [page]);

    // The user is still on their thread, with no panel there.
    workspace.read_with(cx, |this, _| {
        assert_eq!(this.state.selected(), Some(&id("b")));
        assert!(this.panel().tabs().is_empty() && !this.panel().tabs().is_shown());
    });
    // The tabs and their pages are the same ones once the user goes there.
    select(&workspace, "a", cx);
    assert!(is_front(&workspace, &second, cx));
    assert_eq!(entity(&workspace, &first.tab, cx), one);
    assert_eq!(entity(&workspace, &second.tab, cx), two);

    // One that is not to show stays behind, also on the thread on screen.
    server.asks(&workspace, ("3", "a", None), open(None, false), cx);
    assert_eq!(server.answer("3").unwrap()["tabId"], named);
    assert!(is_front(&workspace, &second, cx));
    server.asks(&workspace, ("4", "a", None), open(None, true), cx);
    assert_eq!(server.answer("4").unwrap()["tabId"], named);
    assert!(is_front(&workspace, &first, cx));
}

#[test]
fn a_request_is_answered_as_its_tab_closes_or_its_page_does_not_load() {
    run("agents::closed_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn closed_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut server, [first, second], cx) = window(cx);
    add_other(&workspace, cx);
    let page = "https://example.com/slow";
    let begin = |tab: &FakeTab, cx: &mut VisualTestContext| {
        let navigation = Navigation {
            url: Some(page.into()),
            loading: true,
            ..Navigation::default()
        };
        let began = HostEvent::Navigation(navigation);
        tab.events.send(began).unwrap();
        wait(cx);
    };

    // The page says that it cannot be reached.
    server.asks(&workspace, ("1", "a", None), navigate(page), cx);
    begin(&second, cx);
    assert!(server.answers().is_empty());
    let failed = HostEvent::Failed {
        url: page.into(),
        failure: tern_preview::failure::Failure::FileMissing,
    };
    second.events.send(failed).unwrap();
    wait(cx);
    let why = server.answer("1").unwrap_err();
    assert!(why.contains("did not load"), "{why}");

    // The user closes the tab.
    server.asks(&workspace, ("2", "a", None), navigate(page), cx);
    begin(&second, cx);
    workspace.update(cx, |this, cx| this.close_panel_tab(&second.tab, cx));
    wait(cx);
    let why = server.answer("2").unwrap_err();
    assert!(why.contains("closed before this finished"), "{why}");

    // The window goes to another server, whose tabs are others.
    server.asks(&workspace, ("3", "a", None), navigate(page), cx);
    begin(&first, cx);
    go(&workspace, OTHER, cx);
    wait(cx);
    assert!(server.answer("3").is_err());
    draw(cx);
    assert!(server.answers().is_empty());
}

#[test]
fn a_file_that_the_server_serves_too_late_opens_nowhere() {
    run("agents::served_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn served_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut server, [_first, second], cx) = window(cx);
    let mut other = add_other(&workspace, cx);
    let path = "/project/report.html";
    let url = "http://server.invalid/api/assets/1/report.html";

    server.asks(&workspace, ("1", "a", None), navigate(path), cx);
    let served = server.asked_file();
    // The answer to one says nothing to the other, whichever comes first.
    server.asks(&workspace, ("2", "a", None), navigate(path), cx);
    let refusal = json!({
        "_tag": "AssetWorkspaceAssetNotFoundError", "message": "No such file."
    });
    server.asked_file().answer(Err(RpcError::Failed(refusal)));
    cx.run_until_parked();
    assert_eq!(server.answer("2"), Err("No such file.".to_owned()));
    served.answer(Ok(json!(url)));
    cx.run_until_parked();
    second.arrive(url, cx);
    wait(cx);
    assert_eq!(server.answer("1").unwrap()["url"], url);
    assert_eq!(second.loads(), [url]);

    // The window left the server while that looked for the file.
    server.asks(&workspace, ("3", "a", None), navigate(path), cx);
    let served = server.asked_file();
    go(&workspace, OTHER, cx);
    served.answer(Ok(json!(url)));
    cx.run_until_parked();
    let why = server.answer("3").unwrap_err();
    assert!(why.contains("on another server now"), "{why}");
    assert!(other.answers().is_empty());

    // It does not say in time where the file is.
    go(&workspace, SERVER, cx);
    server.asks(&workspace, ("4", "a", None), open(Some(path), true), cx);
    let late = server.asked_file();
    cx.executor().advance_clock(Duration::from_millis(PATIENCE));
    cx.run_until_parked();
    let why = server.answer("4").unwrap_err();
    assert!(why.contains("did not say in time"), "{why}");
    late.answer(Ok(json!(url)));
    cx.run_until_parked();
    assert!(server.answers().is_empty());
    assert_eq!(server.tab_of(&workspace, "a", cx), Value::Null);
}

/// A dialog of the system keeps the window from taking anything in while it is open.
#[test]
fn requests_that_waited_for_the_window_are_done_in_turn_and_those_too_old_not_at_all() {
    run("agents::busy_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn busy_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut server, tabs_here, cx) = window(cx);
    let began = cx.executor().now();
    let late = Duration::from_millis(PATIENCE);
    cx.executor().advance_clock(late);
    let changes = PanelTab::Tool(tern_core::panel::ToolTab::Changes);
    let open_changes = || Operation::OpenPanel {
        panel: tern_protocol::preview_automation::PanelTarget::Changes,
    };
    // What came meanwhile is taken in at once, in the order it came.
    workspace.update(cx, |this, cx| {
        let from = this.id_of(&key(SERVER));
        let old = [Operation::Close, Operation::Status, open_changes()];
        let old = old.into_iter().map(|operation| ("old", operation, began));
        let now = cx.background_executor().now();
        let new = [
            ("1", Operation::Close, now),
            ("2", Operation::Status, now),
            ("3", Operation::Close, now),
            ("4", open_changes(), now),
            ("5", snapshot(), now),
        ];
        for (id, operation, came) in old.chain(new) {
            let item = request((id, "a", None), operation);
            this.take_in(from, Incoming::PreviewRequest { item, came }, cx);
        }
    });
    wait(cx);
    let (old, new): (Vec<_>, Vec<_>) = server
        .answers()
        .into_iter()
        .partition(|(request, _)| request == "old");
    assert_eq!(old.len(), 3);
    for (_, answer) in old {
        let why = answer.unwrap_err();
        assert!(why.contains("time for this was up"), "{why}");
    }
    let mut new: std::collections::BTreeMap<_, _> = new.into_iter().collect();
    let mut answer = |request: &str| new.remove(request).unwrap();
    for done in ["1", "2", "3", "4"] {
        assert!(answer(done).is_ok(), "{done}");
    }
    // Those before it closed all there was, in turn.
    assert!(answer("5").unwrap_err().contains("no browser tab open"));
    assert!(new.is_empty());
    for tab in tabs_here {
        assert_eq!(Rc::strong_count(&tab.calls), 1, "its page is gone");
    }
    workspace.read_with(cx, |this, _| {
        assert_eq!(this.panel().tabs().tabs(), [changes]);
    });
}

/// The tab opened over the new connection, and the answer went to the one before.
#[test]
fn a_request_from_before_its_server_was_paired_again_opens_nothing() {
    run("agents::paired_again_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn paired_again_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut server, _tabs, cx) = window(cx);
    let path = "/project/report.html";
    server.asks(&workspace, ("1", "a", None), open(Some(path), true), cx);
    let served = server.asked_file();

    let (backend, calls) = Backend::record_calls();
    workspace.update(cx, |this, cx| {
        let shell = this.shell().clone();
        this.take(Input::ServerLeft, cx);
        this.add_server(&key(SERVER), backend, shell, cx);
        this.switch_to(&key(SERVER), cx);
    });
    let mut again = Server::new(SERVER, calls);
    select(&workspace, "a", cx);
    served.answer(Ok(json!("http://server.invalid/api/assets/1/report.html")));
    cx.run_until_parked();
    let why = server.answer("1").unwrap_err();
    assert!(why.contains("Try again"), "{why}");
    assert!(again.answers().is_empty());
    assert_eq!(again.tab_of(&workspace, "a", cx), Value::Null);
}

#[test]
fn an_agent_reaches_the_window_its_tab_opened() {
    run("agents::popup_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn popup_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut server, [first, _second], cx) = window(cx);
    let calls = open_popup(&first);
    cx.run_until_parked();

    // The window comes after the tab whose page opened it.
    server.asks(&workspace, ("1", "a", None), Operation::Status, cx);
    let status = server.answer("1").unwrap();
    let [tab, window, _]: [Value; 3] = tabs(&status).try_into().unwrap();
    let openers = status["tabs"].as_array().unwrap().iter();
    let openers: Vec<_> = openers.map(|tab| tab.get("openedBy")).collect();
    assert_eq!(openers, [None, Some(&tab), None]);

    // Its page is waited for, so it goes nowhere else. A script could lead it elsewhere
    // too, or type a password.
    let evaluate = Operation::Evaluate {
        expression: "location.href = '/'".into(),
        await_promise: true,
    };
    for refused in [navigate(SECOND), evaluate] {
        server.asks(&workspace, ("2", "a", window.as_str()), refused, cx);
        let why = server.answer("2").unwrap_err();
        assert!(why.contains("A page opened this window"), "{why}");
    }
    // To read it is fine, and the agent goes on there. The fake page answers nothing.
    server.asks(&workspace, ("3", "a", window.as_str()), snapshot(), cx);
    let why = server.answer("3").unwrap_err();
    assert!(!why.contains("A page opened this window"), "{why}");
    assert_eq!(server.tab_of(&workspace, "a", cx), window);

    // It goes on in the tab once the window is gone.
    server.asks(
        &workspace,
        ("4", "a", window.as_str()),
        Operation::Close,
        cx,
    );
    let left = server.answer("4").unwrap();
    assert_eq!((&left["tabId"], tabs(&left).len()), (&tab, 2));
    assert_eq!(Rc::strong_count(&calls), 1, "its web view is gone");
    server.asks(&workspace, ("5", "a", window.as_str()), snapshot(), cx);
    assert!(server.answer("5").is_err());
}

#[test]
fn a_server_hears_of_its_tabs_as_they_change_and_of_none_once_the_window_left_it() {
    run("agents::report_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn report_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut server, [first, _second], cx) = window(cx);
    let mut other = add_other(&workspace, cx);
    server.reports(cx);
    server.asks(&workspace, ("1", "a", None), Operation::Status, cx);
    let both = tabs(&server.answer("1").unwrap());
    let told = |report: &ReportInput| -> (Option<ThreadId>, Vec<Value>) {
        assert!(report.tabs.iter().all(|tab| tab.thread_id == id("a")));
        let tabs = report.tabs.iter().map(|tab| json!(tab.tab_id));
        (report.thread_id.clone(), tabs.collect())
    };

    // Nothing changed, so nothing is told, until the server asks anew.
    assert!(server.reports(cx).is_empty());
    server.sends(&workspace, RequestItem::Ready, cx);
    assert_eq!(told(&server.report(cx)), (Some(id("a")), both.clone()));
    // Not by a server that is not on screen.
    other.sends(&workspace, RequestItem::Ready, cx);
    assert!(other.reports(cx).is_empty() && server.reports(cx).is_empty());

    select(&workspace, "b", cx);
    assert_eq!(told(&server.report(cx)), (Some(id("b")), both.clone()));

    // A page opens a window while its tab is off screen.
    open_popup(&first);
    let window = json!(format!("{}-window-1", both[0].as_str().unwrap()));
    let all = vec![both[0].clone(), window, both[1].clone()];
    let last = server.reports(cx).pop().unwrap();
    assert_eq!(told(&last), (Some(id("b")), all));

    // It goes with its tab.
    select(&workspace, "a", cx);
    server.reports(cx);
    workspace.update(cx, |this, cx| this.close_panel_tab(&first.tab, cx));
    let last = server.reports(cx).pop().unwrap();
    assert_eq!(told(&last), (Some(id("a")), vec![both[1].clone()]));

    // Left and back at once, the last it hears is what is true.
    go(&workspace, OTHER, cx);
    go(&workspace, SERVER, cx);
    let last = server.reports(cx).pop().unwrap();
    assert_eq!(told(&last), (None, Vec::new()));

    select(&workspace, "a", cx);
    server.reports(cx);
    other.reports(cx);
    go(&workspace, OTHER, cx);
    assert_eq!(server.reports(cx), [ReportInput::default()]);
    assert_eq!(other.report(cx).thread_id, None);
    // Once is enough.
    select(&workspace, "there", cx);
    assert!(server.reports(cx).is_empty());
    assert_eq!(other.report(cx).thread_id, Some(id("there")));

    // One that is removed hears nothing more.
    workspace.update(cx, |this, cx| this.drop_server(&key(OTHER), cx));
    assert_eq!(server.report(cx).thread_id, None);
    assert!(other.reports(cx).is_empty());
}
