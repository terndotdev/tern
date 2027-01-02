//! When the window reads the Git status of the thread on screen, which answers
//! it takes, and how a Git action goes from the click to its report.

use std::time::Duration;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    Context, Entity, Modifiers, MouseButton, MouseUpEvent, PlatformInput, TestAppContext,
    VisualTestContext, Window, px, size,
};
use serde_json::json;
use tern_backend::{Backend, ConnectionStatus, Event, RecordedCall, RecordedGit};
use tern_connections::servers::ServerKey;
use tern_core::Shell;
use tern_core::panel::{PanelTab, ToolTab};
use tern_git::git_actions::{Reason, Summary};
use tern_git::status_reads::Reread;
use tern_protocol::git::{ActionProgressEvent, RunStackedActionInput, StackedAction};
use tern_protocol::ids::ThreadId;
use tern_protocol::shell::{ShellStreamItem, ThreadLocation, ThreadShell};
use tern_protocol::vcs::{VCS_REFRESH_STATUS, VcsStatus};
use tern_sidebar::hover_card::Checkout;

use crate::prefs;
use crate::state::{Ask, GitAsk, Input};
use crate::workspace::Workspace;
use crate::workspace::test_support::{self, FOLDER, SERVER, open_window_with, snapshot, thread};

const WORKTREE: &str = "/worktree";

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

fn id(id: &str) -> ThreadId {
    ThreadId(id.into())
}

/// A repository on `branch`, with a commit to push.
fn on(branch: &str) -> VcsStatus {
    VcsStatus {
        is_repo: true,
        has_primary_remote: true,
        has_upstream: true,
        ref_name: Some(branch.into()),
        ahead_count: 1,
        ..VcsStatus::default()
    }
}

/// [`on`], as the server sends it.
fn sent_on(branch: &str) -> serde_json::Value {
    json!({
        "isRepo": true, "hasPrimaryRemote": true, "isDefaultRef": false, "refName": branch,
        "hasWorkingTreeChanges": false, "hasUpstream": true, "aheadCount": 1, "behindCount": 0,
    })
}

/// A thread whose last run ended at `ended`.
fn ended(id: &str, ended: &str) -> ThreadShell {
    let mut row = thread(id);
    row.latest_run_completed_at = Some(ended.into());
    row
}

/// A read of a folder's whole status that waits for its answer.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Read {
    request: u64,
    folder: String,
}

/// The window with what its server is asked about Git.
struct Scene<'a> {
    workspace: Entity<Workspace>,
    recorded: Box<dyn FnMut() -> Vec<RecordedGit>>,
    /// The reads of a folder's branch alone since they were last taken.
    branch_reads: Vec<Read>,
    actions: Vec<RunStackedActionInput>,
    checks: Vec<RecordedCall>,
    cx: &'a mut VisualTestContext,
}

/// Opens the thread `a`, whose folder is being read.
fn desk(cx: &mut TestAppContext) -> (Scene<'_>, Read) {
    desk_with(cx, |_| {})
}

/// [`desk`] with the preferences as `kept` leaves them.
fn desk_with(cx: &mut TestAppContext, kept: impl FnOnce(&mut prefs::Prefs)) -> (Scene<'_>, Read) {
    let (workspace, cx) = open_window_with(cx, kept);
    let (backend, recorded) = Backend::record_git();
    let mut desk = Scene {
        workspace,
        recorded: Box::new(recorded),
        branch_reads: Vec::new(),
        actions: Vec::new(),
        checks: Vec::new(),
        cx,
    };
    desk.update(|this, window, _| {
        this.answer_by(backend);
        window.activate_window();
    });
    desk.reads();
    desk.update(|this, _, cx| this.select(Some(id("a")), cx));
    let read = desk.read_once(FOLDER);
    (desk, read)
}

/// [`desk`] once the folder's status is there.
fn settled_desk(cx: &mut TestAppContext) -> Scene<'_> {
    let (mut desk, read) = desk(cx);
    desk.answer(&read, Ok(on("feature")));
    desk
}

impl Scene<'_> {
    /// Does `update` as the user or the server would, and draws what comes of it.
    fn update<R>(
        &mut self,
        update: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) -> R,
    ) -> R {
        let workspace = self.workspace.clone();
        let done = self
            .cx
            .update(|window, cx| workspace.update(cx, |this, cx| update(this, window, cx)));
        self.draw();
        done
    }

    fn draw(&mut self) {
        self.cx.run_until_parked();
        self.cx.update(|window, cx| window.draw(cx).clear(cx));
        self.cx.run_until_parked();
    }

    fn read<R>(&mut self, read: impl FnOnce(&Workspace) -> R) -> R {
        self.workspace.read_with(self.cx, |this, _| read(this))
    }

    /// The reads of a folder's whole status that went since the last time.
    fn reads(&mut self) -> Vec<Read> {
        let mut reads = Vec::new();
        for asked in (self.recorded)() {
            match asked {
                RecordedGit::Status {
                    request,
                    cwd: folder,
                    local_only,
                } => {
                    let read = Read { request, folder };
                    match local_only {
                        true => self.branch_reads.push(read),
                        false => reads.push(read),
                    }
                }
                RecordedGit::Action(input) => self.actions.push(input),
                RecordedGit::Call(call) if call.method == VCS_REFRESH_STATUS => {
                    self.checks.push(call);
                }
                RecordedGit::Call(_)
                | RecordedGit::SwitchRef { .. }
                | RecordedGit::CreateRef { .. }
                | RecordedGit::FindRefs(..) => {}
            }
        }
        reads
    }

    /// The one read that went since the last time.
    #[track_caller]
    fn read_once(&mut self, folder: &str) -> Read {
        let reads = self.reads();
        let [read] = &reads[..] else {
            panic!("one read, not {reads:?}");
        };
        assert_eq!(read.folder, folder);
        read.clone()
    }

    #[track_caller]
    fn reads_nothing(&mut self) {
        assert_eq!(self.reads(), []);
    }

    fn receive(&mut self, event: Event) {
        self.update(|this, _, cx| this.receive(&ServerKey(SERVER.into()), event, cx));
    }

    fn answer(&mut self, read: &Read, result: Result<VcsStatus, String>) {
        self.answer_as(read, false, result);
    }

    fn answer_as(&mut self, read: &Read, local_only: bool, result: Result<VcsStatus, String>) {
        let Read { request, folder } = read.clone();
        self.receive(Event::GitStatus {
            request,
            cwd: folder,
            local_only,
            result,
        });
    }

    /// Has the server send these rows.
    fn rows(&mut self, rows: Vec<ThreadShell>) {
        for row in rows {
            let sequence = self.read(|this| this.shell().sequence) + 1;
            self.receive(Event::Shell(ShellStreamItem::ThreadUpdated {
                sequence,
                location: ThreadLocation::Active,
                thread: Box::new(row),
            }));
        }
    }

    fn connection(&mut self, status: ConnectionStatus) {
        self.receive(Event::Status(status));
    }

    /// Has the connection come back, with the rows there were.
    fn reconnect(&mut self) {
        let rows: Shell = self.read(|this| this.shell().clone());
        for status in [ConnectionStatus::Connecting, ConnectionStatus::Connected] {
            self.connection(status);
        }
        self.receive(Event::Shell(snapshot(rows)));
        self.receive(Event::Shell(ShellStreamItem::Synchronized));
    }

    fn failure(&mut self) -> Option<String> {
        self.read(|this| Some(this.state.failure()?.reason.clone()))
    }

    /// The branch of the status shown, and why no action starts from it.
    fn shown(&mut self) -> (Option<String>, Option<Reason>) {
        self.read(|this| {
            let shown = this.git_status().map(|status| status.ref_name.clone());
            (shown.flatten(), this.state.git_unsettled(FOLDER))
        })
    }

    /// Asks to push, as the menu of the thread panel does.
    fn push(&mut self) {
        let (kind, label) = (StackedAction::Push, "Push");
        self.update(|this, _, cx| {
            let ask = Ask::Git(GitAsk::Run { kind, label });
            this.take(Input::At(this.state.place(), ask), cx);
        });
    }

    /// Clicks on a row of the thread panel, and does `then` before what the click
    /// sent arrives.
    fn click(
        &mut self,
        row: &'static str,
        then: impl FnOnce(&mut Workspace, &mut Context<Workspace>),
    ) {
        let position = self.cx.debug_bounds(row).unwrap().center();
        let modifiers = Modifiers::default();
        let button = MouseButton::Left;
        self.cx.simulate_mouse_down(position, button, modifiers);
        let up = PlatformInput::MouseUp(MouseUpEvent {
            button,
            position,
            modifiers,
            click_count: 1,
        });
        let workspace = self.workspace.clone();
        self.cx.update(|window, cx| {
            window.dispatch_event(up, cx);
            workspace.update(cx, then);
        });
        self.draw();
    }

    /// The looks at the branch that went before an action since the last time.
    #[track_caller]
    fn check(&mut self) -> RecordedCall {
        let reads = self.reads();
        assert_eq!(reads, []);
        assert_eq!(self.checks.len(), 1);
        self.checks.remove(0)
    }

    fn answer_check(&mut self, check: RecordedCall, branch: &str) {
        check.answer(Ok(sent_on(branch)));
        self.draw();
    }

    /// Clicks on the action that pushes, whose branch is still there, and gives the
    /// id it runs under.
    #[track_caller]
    fn start_push(&mut self) -> String {
        self.push();
        let check = self.check();
        self.answer_check(check, "feature");
        self.reads_nothing();
        assert_eq!(self.actions.len(), 1);
        self.actions.remove(0).action_id
    }

    fn finish(&mut self, action: &str) {
        self.receive(Event::GitProgress(finished(action)));
    }

    fn is_running(&mut self) -> bool {
        self.read(|this| this.state.git_runs().is_running())
    }

    /// What the last action did, while the thread panel says it.
    fn report(&mut self) -> Option<Summary> {
        self.read(|this| this.state.git_runs().report(FOLDER).cloned())
    }
}

/// The last step of an action that pushed.
fn finished(action: &str) -> ActionProgressEvent {
    let step = json!({
        "kind": "action_finished", "actionId": action, "result": {
            "branch": { "status": "skipped_not_requested" },
            "commit": { "status": "skipped_not_requested" },
            "push": { "status": "pushed", "upstreamBranch": "origin/feature" },
            "pr": { "status": "skipped_not_requested" },
        }
    });
    serde_json::from_value(step).unwrap()
}

#[test]
fn the_status_is_read_for_a_folder_and_each_end_of_a_run_there() {
    run("runs_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn runs_in_scratch(cx: &mut TestAppContext) {
    let mut desk = settled_desk(cx);
    let mut renamed = thread("a");
    renamed.title = "Another title".into();
    desk.rows(vec![renamed, thread("b")]);
    desk.reads_nothing();
    // What is known stays while it is read again, but nothing starts from it.
    desk.rows(vec![ended("a", "2026-12-01T12:10:00Z")]);
    let read = desk.read_once(FOLDER);
    let feature = || Some("feature".to_owned());
    assert_eq!(desk.shown(), (feature(), Some(Reason::NoStatus)));
    desk.answer(&read, Ok(on("feature")));
    assert_eq!(desk.shown(), (feature(), None));
    desk.rows(vec![ended("a", "2026-12-01T12:10:00Z")]);
    desk.reads_nothing();

    // Another thread there whose run ended at another time may have changed it.
    desk.update(|this, _, cx| this.select(Some(id("b")), cx));
    let read = desk.read_once(FOLDER);
    desk.answer(&read, Ok(on("feature")));
    desk.rows(vec![thread("a")]);
    desk.update(|this, _, cx| this.select(Some(id("a")), cx));
    desk.reads_nothing();
    assert_eq!(desk.shown(), (feature(), None));

    // Another folder has none of what this one shows.
    let mut away = thread("b");
    away.worktree_path = Some(WORKTREE.into());
    desk.rows(vec![away]);
    desk.update(|this, _, cx| this.select(Some(id("b")), cx));
    desk.read_once(WORKTREE);
    assert_eq!(desk.shown().0, None);
    desk.update(|this, _, cx| this.select(None, cx));
    desk.reads_nothing();
}

#[test]
fn the_same_folder_is_read_again_as_the_window_and_the_panel_come_forward() {
    run("on_purpose_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn on_purpose_in_scratch(cx: &mut TestAppContext) {
    let mut desk = settled_desk(cx);
    for _ in 0..2 {
        desk.cx.deactivate_window();
        desk.draw();
        desk.reads_nothing();
        desk.update(|_, window, _| window.activate_window());
        let read = desk.read_once(FOLDER);
        desk.answer(&read, Ok(on("feature")));

        desk.update(|this, _, cx| this.toggle_thread_panel(cx));
        let read = desk.read_once(FOLDER);
        desk.answer(&read, Ok(on("feature")));
        desk.update(|this, _, cx| this.toggle_thread_panel(cx));
        desk.reads_nothing();
    }
    // What is asked goes out also where nothing is drawn for it.
    desk.update(|this, _, cx| this.take_quietly(Input::Activated(true), cx));
    desk.read_once(FOLDER);
}

#[test]
fn a_branch_that_is_not_the_statuss_has_that_read_again() {
    run("disagrees_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn disagrees_in_scratch(cx: &mut TestAppContext) {
    let mut desk = settled_desk(cx);
    desk.branch_reads.clear();
    desk.update(|this, _, cx| this.read_sidebar_branches(Reread::Always, cx));
    desk.reads_nothing();
    let read = desk.branch_reads.remove(0);
    assert_eq!((&*read.folder, desk.branch_reads.len()), (FOLDER, 0));
    desk.answer_as(&read, true, Ok(on("another")));
    // The rows show it at once, and the old status no more.
    desk.read(|this| {
        let thread = this.selected_thread().expect("one is open");
        assert_eq!(this.state.checkout(thread), Checkout::Branch("another"));
    });
    assert_eq!(desk.shown(), (None, Some(Reason::NoStatus)));
    let read = desk.read_once(FOLDER);
    desk.answer(&read, Ok(on("another")));
    assert_eq!(desk.shown(), (Some("another".into()), None));
    desk.reads_nothing();
}

#[test]
fn only_the_last_read_answers_and_a_lost_connection_ends_all() {
    run("answers_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn answers_in_scratch(cx: &mut TestAppContext) {
    let (mut desk, first) = desk(cx);
    desk.rows(vec![ended("a", "2026-12-01T12:10:00Z")]);
    let second = desk.read_once(FOLDER);
    desk.answer(&first, Ok(on("first")));
    assert_eq!(desk.shown(), (None, Some(Reason::NoStatus)));
    desk.answer(&second, Ok(on("second")));
    assert_eq!(desk.shown(), (Some("second".into()), None));
    desk.reads_nothing();

    // Each connection reads once, and nothing answers for the one before.
    let mut before = second;
    for _ in 0..3 {
        desk.connection(ConnectionStatus::Disconnected("lost".into()));
        assert_eq!(desk.shown(), (None, Some(Reason::NoStatus)));
        desk.reconnect();
        let read = desk.read_once(FOLDER);
        desk.answer(&before, Ok(on("before")));
        assert_eq!(desk.shown(), (None, Some(Reason::NoStatus)));
        before = read;
    }
    desk.answer(&before, Ok(on("after")));
    assert_eq!(desk.shown(), (Some("after".into()), None));
    desk.reads_nothing();
}

#[test]
fn a_click_waits_for_the_status_and_reads_one_that_failed_again() {
    run("unsettled_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn unsettled_in_scratch(cx: &mut TestAppContext) {
    let mut desk = settled_desk(cx);
    desk.rows(vec![ended("a", "2026-12-01T12:10:00Z")]);
    let read = desk.read_once(FOLDER);
    desk.push();
    desk.reads_nothing();
    let notice = desk.read(|this| this.state.notice().cloned());
    assert_eq!(notice, Some("Reading the repository.".into()));
    desk.answer(&read, Err("gone".into()));
    assert_eq!(desk.shown().1, Some(Reason::ReadFailed));
    desk.reads_nothing();
    desk.push();
    desk.read_once(FOLDER);
    assert!(desk.checks.is_empty() && desk.actions.is_empty());
}

#[test]
fn an_action_runs_on_the_branch_it_was_asked_for_and_says_how_it_went() {
    run("action_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn action_in_scratch(cx: &mut TestAppContext) {
    let mut desk = settled_desk(cx);
    let action = desk.start_push();
    assert!(desk.is_running());
    // Neither another thread nor a connection that drops ends it.
    desk.update(|this, _, cx| this.select(Some(id("b")), cx));
    desk.connection(ConnectionStatus::Disconnected("lost".into()));
    desk.reconnect();
    let read = desk.read_once(FOLDER);
    desk.answer(&read, Ok(on("feature")));
    assert!(desk.is_running());
    desk.finish("another");
    assert!(desk.is_running());
    desk.reads_nothing();

    desk.finish(&action);
    let read = desk.read_once(FOLDER);
    desk.answer(&read, Ok(on("feature")));
    let pushed = desk.report().and_then(|report| report.pushed_to);
    assert_eq!(pushed.as_deref(), Some("origin/feature"));
    // The end of its stream adds nothing.
    desk.receive(Event::GitActionEnded {
        action_id: action,
        error: None,
    });
    desk.reads_nothing();
    let nearly = Duration::from_millis(9_900);
    desk.cx.executor().advance_clock(nearly);
    desk.draw();
    assert!(desk.report().is_some());
    desk.cx.executor().advance_clock(Duration::from_millis(200));
    desk.draw();
    assert_eq!(desk.report(), None);
    desk.reads_nothing();

    // One the server refused says why, and has the status read too.
    let action_id = desk.start_push();
    let error = Some("no such remote".into());
    desk.receive(Event::GitActionEnded { action_id, error });
    assert!(desk.failure().unwrap().contains("no such remote"));
    assert!(!desk.is_running());
    desk.read_once(FOLDER);
}

#[test]
fn an_action_whose_branch_or_thread_changed_does_not_run() {
    run("changed_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn changed_in_scratch(cx: &mut TestAppContext) {
    let mut desk = settled_desk(cx);
    desk.push();
    let check = desk.check();
    desk.answer_check(check, "another");
    let read = desk.read_once(FOLDER);
    assert!(desk.failure().unwrap().contains("The checkout changed"));
    desk.answer(&read, Ok(on("feature")));

    desk.push();
    let check = desk.check();
    desk.update(|this, _, cx| this.select(Some(id("b")), cx));
    desk.answer_check(check, "feature");
    desk.reads_nothing();
    assert!(desk.actions.is_empty() && !desk.is_running());

    // Another server has nothing of what ran on this one.
    desk.start_push();
    let other = ServerKey("wss://other.invalid".into());
    desk.update(|this, _, cx| {
        this.add_server(&other, Backend::unconnected(), Shell::default(), cx);
        this.switch_to(&other, cx);
        this.switch_to(&ServerKey(SERVER.into()), cx);
        this.select(Some(id("a")), cx);
    });
    desk.read_once(FOLDER);
    assert!(!desk.is_running());
}

#[test]
fn a_click_in_the_thread_panel_is_for_the_thread_it_was_drawn_for() {
    run("click_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn click_in_scratch(cx: &mut TestAppContext) {
    let (mut desk, read) = desk_with(cx, |prefs| prefs.thread_panel_pinned = true);
    desk.cx.simulate_resize(size(px(1400.), px(900.)));
    desk.answer(&read, Ok(on("feature")));
    let changes = PanelTab::Tool(ToolTab::Changes);
    let shows_changes = |desk: &mut Scene| {
        let changes = changes.clone();
        desk.read(move |this| this.panel().tabs().contains(&changes))
    };

    // The window goes to another thread before the click arrives.
    for control in ["git-action", "thread-panel-changes"] {
        desk.click(control, |this, cx| this.select(Some(id("b")), cx));
        desk.reads_nothing();
        assert!(desk.checks.is_empty() && !shows_changes(&mut desk));
        desk.update(|this, _, cx| this.select(Some(id("a")), cx));
        desk.reads_nothing();
    }

    desk.click("git-action", |_, _| {});
    let check = desk.check();
    desk.answer_check(check, "feature");
    desk.reads_nothing();
    let action = desk.actions.remove(0);
    assert_eq!(action.action, StackedAction::CreatePr);
    desk.finish(&action.action_id);
    let read = desk.read_once(FOLDER);

    // One that commits asks for the message, and goes on only then.
    let changed = VcsStatus {
        has_working_tree_changes: true,
        ..on("feature")
    };
    desk.answer(&read, Ok(changed));
    desk.click("git-action", |_, _| {});
    desk.reads_nothing();
    assert!(desk.checks.is_empty());
    desk.cx.update(|window, cx| window.click("commit", cx));
    desk.draw();
    let check = desk.check();
    desk.answer_check(check, "feature");
    desk.reads_nothing();
    assert_eq!(desk.actions.remove(0).action, StackedAction::CommitPushPr);

    desk.click("thread-panel-changes", |_, _| {});
    assert!(shows_changes(&mut desk));
}
