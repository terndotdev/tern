//! When the status of the thread on screen and the branches of the others are read,
//! and how a Git action goes.

use tern_core::Ticket;
use tern_git::git_actions::Reason;
use tern_git::status_reads::{Head, Reread};
use tern_protocol::git::{RunStackedActionInput, StackedAction};
use tern_protocol::ids::ThreadId;
use tern_protocol::vcs::VcsStatus;

use super::super::super::{Ask, GitAction, GitAsk, GitChange, GitEffect, GitRequest, Threads};
use super::*;

fn id(id: &str) -> ThreadId {
    ThreadId(id.into())
}

/// A repository on `branch`.
fn on(branch: &str) -> Option<VcsStatus> {
    Some(VcsStatus {
        is_repo: true,
        ref_name: Some(branch.into()),
        ..VcsStatus::default()
    })
}

/// The threads `a` and `b`, each with the end of its last run and its worktree.
fn threads(of: [(Option<&str>, Option<&str>); 2]) -> Value {
    let mut rows = rows("idle");
    let row = rows["snapshot"]["threads"][0].clone();
    let threads = ["a", "b"].into_iter().zip(of);
    let threads = threads.map(|(id, (ended, worktree))| {
        let mut row = row.clone();
        row["id"] = json!(id);
        row["latestRunCompletedAt"] = json!(ended);
        row["worktreePath"] = json!(worktree);
        row
    });
    rows["snapshot"]["threads"] = threads.collect();
    rows
}

/// A read that goes, with the folder and whether it is of the branch alone.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Read {
    server: ServerId,
    request: u64,
    folder: String,
    branch_alone: bool,
}

fn reads(out: &Out) -> Vec<Read> {
    let reads = out.requests.iter().filter_map(|request| match request {
        Request::Git {
            server,
            request:
                GitRequest::ReadStatus {
                    request,
                    folder,
                    branch_alone,
                },
        } => Some(Read {
            server: *server,
            request: *request,
            folder: folder.clone(),
            branch_alone: *branch_alone,
        }),
        Request::Git {
            request:
                GitRequest::CheckBranch { .. }
                | GitRequest::Run(_)
                | GitRequest::ReadRefs { .. }
                | GitRequest::CheckOut { .. }
                | GitRequest::CreateBranch { .. },
            ..
        }
        | Request::Dispatch { .. }
        | Request::MakeNoProject { .. }
        | Request::ChangeProject { .. }
        | Request::CheckProvider { .. }
        | Request::CheckProviders { .. }
        | Request::FollowSetup { .. }
        | Request::FollowConversation { .. }
        | Request::FollowBeside { .. }
        | Request::Limits { .. }
        | Request::Accounts(_)
        | Request::ClaudeSetup { .. }
        | Request::Watch { .. }
        | Request::Stash(_)
        | Request::WriteFile(_)
        | Request::Answer { .. }
        | Request::Send { .. }
        | Request::TellBrowsers { .. }
        | Request::CloseDevice { .. }
        | Request::ReadFile { .. }
        | Request::SearchFiles { .. }
        | Request::StopSearch { .. }
        | Request::ReadArchive { .. }
        | Request::Workflows { .. }
        | Request::CloseTerminal { .. }
        | Request::SearchMessages { .. }
        | Request::LoadAttachment { .. } => None,
    });
    reads.collect()
}

/// The one read of a folder's whole status that goes.
#[track_caller]
fn read_once(out: &Out, folder: &str) -> Read {
    let reads = reads(out);
    let [read] = &reads[..] else {
        panic!("one read, not {reads:?}");
    };
    assert_eq!((read.folder.as_str(), read.branch_alone), (folder, false));
    read.clone()
}

/// A window on the thread `a` of a server that also has `b` in the same folder, and
/// the read of that.
fn window() -> (Window, ServerId, Read) {
    let mut window = Window::new();
    let server = window.follow(HOME, "token");
    window.take(Input::ServerShown(key(HOME)));
    window.shell(server, threads([(None, None); 2]));
    window.link(server, Link::Connected);
    let out = window.take(Input::Select(Some(id("a"))));
    (window, server, read_once(&out, SCRATCH))
}

impl Window {
    fn git(&mut self, change: GitChange) -> Out {
        self.take(Input::Git(change))
    }

    fn read(&mut self, read: &Read, status: Option<VcsStatus>) -> Out {
        self.git(GitChange::StatusRead {
            request: read.request,
            folder: read.folder.clone(),
            branch_alone: read.branch_alone,
            status,
        })
    }

    /// What the folder of the thread has checked out, as far as that is known.
    fn head(&self) -> Option<&Head> {
        let link = self.state.on_screen.on_link()?;
        link.git().head(SCRATCH)
    }

    fn branch(&self) -> Option<&str> {
        self.state.git_status()?.ref_name.as_deref()
    }
}

#[test]
fn a_folder_is_read_once_for_all_its_threads_and_again_as_a_run_ends() {
    let (mut window, server, read) = window();
    assert_eq!(read.server, server);
    assert_eq!(reads(&window.read(&read, on("main"))), []);
    assert_eq!(window.branch(), Some("main"));
    for thread in ["b", "a"] {
        let out = window.take(Input::Select(Some(id(thread))));
        assert_eq!(reads(&out), []);
        assert_eq!(window.branch(), Some("main"));
    }
    let ended = threads([(Some("2026-12-01T12:10:00Z"), None), (None, None)]);
    let out = window.shell_out(server, ended.clone());
    let read = read_once(&out, SCRATCH);
    assert_eq!(reads(&window.shell_out(server, ended)), []);
    // It shows what is known until the answer, and nothing starts from it.
    assert_eq!(window.branch(), Some("main"));
    assert_eq!(window.state.git_unsettled(SCRATCH), Some(Reason::NoStatus));
    window.read(&read, on("main"));
    assert_eq!(window.state.git_unsettled(SCRATCH), None);

    // Both at once are one change.
    let moved = threads([(Some("2026-12-01T12:20:00Z"), Some("/other")), (None, None)]);
    read_once(&window.shell_out(server, moved), "/other");
    assert_eq!(window.branch(), None);
    assert_eq!(reads(&window.take(Input::Select(None))), []);
}

#[test]
fn what_is_to_be_read_again_is_asked_for_once() {
    let (mut window, _, read) = window();
    window.read(&read, on("main"));
    assert_eq!(reads(&window.take(Input::Activated(false))), []);
    // Work outside tern shows as the window comes to the front, and so it does as the
    // thread panel opens.
    let panel = |open| Input::ThreadPanel { open };
    for (again, then) in [
        (Input::Activated(true), Input::Activated(false)),
        (panel(true), panel(false)),
    ] {
        let read = read_once(&window.take(again), SCRATCH);
        assert_eq!(window.branch(), Some("main"));
        assert_eq!(reads(&window.take(another_page())), []);
        assert_eq!(reads(&window.read(&read, on("main"))), []);
        assert_eq!(reads(&window.take(then)), []);
    }
    // One that is open is only seen again.
    window.take(panel(true));
    assert_eq!(reads(&window.take(panel(true))), []);
    // Without a thread there is nothing to read.
    window.take(Input::Select(None));
    assert_eq!(reads(&window.take(Input::Activated(true))), []);
}

#[test]
fn only_the_last_read_answers() {
    let (mut window, _, first) = window();
    let second = read_once(&window.take(Input::Activated(true)), SCRATCH);
    window.read(&first, on("first"));
    assert_eq!(window.branch(), None);
    assert_eq!(window.state.git_unsettled(SCRATCH), Some(Reason::NoStatus));
    window.read(&second, on("second"));
    window.read(&first, on("first"));
    assert_eq!(window.branch(), Some("second"));
    // One that fails leaves what was known, and says that it failed.
    let third = read_once(&window.take(Input::Activated(true)), SCRATCH);
    assert_eq!(reads(&window.read(&third, None)), []);
    assert_eq!(window.branch(), Some("second"));
    assert_eq!(
        window.state.git_unsettled(SCRATCH),
        Some(Reason::ReadFailed)
    );
}

#[test]
fn a_connection_takes_its_reads_along() {
    let (mut window, server, mut before) = window();
    for _ in 0..3 {
        for link in [Link::Disconnected("lost".into()), Link::Connecting] {
            assert_eq!(reads(&window.take(Input::Linked { server, link })), []);
            assert_eq!(window.state.git_unsettled(SCRATCH), Some(Reason::NoStatus));
        }
        let link = Link::Connected;
        let out = window.take(Input::Linked { server, link });
        let read = read_once(&out, SCRATCH);
        assert_eq!(reads(&window.read(&before, on("before"))), []);
        assert_eq!((window.branch(), window.head()), (None, None));
        before = read;
    }
    // The rows that come again are the same.
    let rows = threads([(None, None); 2]);
    assert_eq!(reads(&window.shell_out(server, rows)), []);
    window.read(&before, on("main"));
    assert_eq!(window.branch(), Some("main"));

    // Another server has none of it, and this one is read anew.
    let away = window.follow(AWAY, "token");
    window.link(away, Link::Connected);
    window.take(Input::ServerLeft);
    window.take(Input::ServerShown(key(AWAY)));
    assert_eq!(window.head(), None);
    window.take(Input::ServerLeft);
    window.take(Input::ServerShown(key(HOME)));
    read_once(&window.take(Input::Select(Some(id("a")))), SCRATCH);
}

#[test]
fn a_branch_that_is_not_the_statuss_has_that_read_once() {
    let (mut window, _, read) = window();
    window.read(&read, on("main"));
    let reread = Reread::Always;
    let of = Threads::All;
    let out = window.git(GitChange::BranchesShow { of, reread });
    let branch = reads(&out);
    assert_eq!(branch.len(), 1, "both threads are in one folder");
    assert!(branch[0].branch_alone);
    // While it is under way nobody needs another.
    let out = window.git(GitChange::BranchesShow { of, reread });
    assert_eq!(reads(&out), []);
    let out = window.read(&branch[0], on("other"));
    let read = read_once(&out, SCRATCH);
    assert!(matches!(
        out.effects[..],
        [Effect::Git(GitEffect::BranchMoved)]
    ));
    assert_eq!(window.branch(), None);
    let out = window.read(&read, on("other"));
    assert!(reads(&out).is_empty() && out.effects.is_empty());
    assert_eq!(window.branch(), Some("other"));
}

#[test]
fn branches_are_read_where_they_show_and_not_again_while_they_are_fresh() {
    let (mut window, server, read) = window();
    window.read(&read, on("main"));
    let away = threads([(None, None), (None, Some("/worktree"))]);
    window.shell(server, away);
    let show = |of, reread| GitChange::BranchesShow { of, reread };
    let folders = |out: &Out| -> Vec<String> {
        let reads = reads(out).into_iter();
        reads
            .map(|read| {
                assert!(read.branch_alone);
                read.folder
            })
            .collect()
    };
    // The status told the other folder's.
    let out = window.git(show(Threads::All, Reread::Never));
    assert_eq!(folders(&out), ["/worktree"]);
    let [read] = &reads(&out)[..] else {
        panic!("one read");
    };
    window.read(read, on("feature"));
    let out = window.git(show(Threads::InWorktrees, Reread::Always));
    assert_eq!(folders(&out), ["/worktree"]);
    window.read(&reads(&out)[0], on("feature"));
    let hover = || GitChange::BranchShows(id("b"));
    assert_eq!(folders(&window.git(hover())), Vec::<String>::new());
    window.now += Duration::from_secs(15);
    assert_eq!(folders(&window.git(hover())), ["/worktree"]);
}

/// The status of a repository on `branch` with a commit to push.
fn ahead(branch: &str, is_default_ref: bool) -> Option<VcsStatus> {
    on(branch).map(|status| VcsStatus {
        is_default_ref,
        has_primary_remote: true,
        has_upstream: true,
        ahead_count: 1,
        ..status
    })
}

/// What an action leads to.
#[derive(Default)]
struct Led {
    check: Option<Ticket<VcsStatus>>,
    run: Option<RunStackedActionInput>,
    effects: Vec<GitEffect>,
}

fn led(out: Out) -> Led {
    let mut led = Led::default();
    for request in out.requests {
        match request {
            Request::Git {
                request: GitRequest::CheckBranch { folder, ticket },
                ..
            } => {
                assert_eq!(folder, SCRATCH);
                led.check = Some(ticket);
            }
            Request::Git {
                request: GitRequest::Run(input),
                ..
            } => led.run = Some(*input),
            Request::Git {
                request:
                    GitRequest::ReadStatus { .. }
                    | GitRequest::ReadRefs { .. }
                    | GitRequest::CheckOut { .. }
                    | GitRequest::CreateBranch { .. },
                ..
            }
            | Request::Dispatch { .. }
            | Request::MakeNoProject { .. }
            | Request::ChangeProject { .. }
            | Request::CheckProvider { .. }
            | Request::CheckProviders { .. }
            | Request::FollowSetup { .. }
            | Request::FollowConversation { .. }
            | Request::FollowBeside { .. }
            | Request::Limits { .. }
            | Request::Accounts(_)
            | Request::ClaudeSetup { .. }
            | Request::Watch { .. }
            | Request::Stash(_)
            | Request::WriteFile(_)
            | Request::Answer { .. }
            | Request::Send { .. }
            | Request::TellBrowsers { .. }
            | Request::CloseDevice { .. }
            | Request::ReadFile { .. }
            | Request::SearchFiles { .. }
            | Request::StopSearch { .. }
            | Request::ReadArchive { .. }
            | Request::Workflows { .. }
            | Request::CloseTerminal { .. }
            | Request::SearchMessages { .. }
            | Request::LoadAttachment { .. } => {}
        }
    }
    for effect in out.effects {
        if let Effect::Git(effect) = effect {
            led.effects.push(effect);
        }
    }
    led
}

impl Window {
    fn ask_to(&mut self, kind: StackedAction) -> Led {
        let ask = GitAsk::Run { kind, label: "Run" };
        led(self.take(Input::At(self.state.place(), Ask::Git(ask))))
    }

    /// Answers the look at the branch before an action.
    fn checked(&mut self, check: Ticket<VcsStatus>, status: Option<VcsStatus>) -> Out {
        let answer = check.answer(status.ok_or_else(|| "gone".into()));
        self.git(GitChange::BranchChecked(answer))
    }

    /// Pushes the branch `feature`, and gives the id the action runs under.
    fn push(&mut self) -> String {
        let check = self.ask_to(StackedAction::Push).check.unwrap();
        let out = self.checked(check, on("feature"));
        led(out).run.unwrap().action_id
    }

    fn end_action(&mut self, action: &str, error: Option<&str>) -> Out {
        self.git(GitChange::StreamEnded {
            action: action.into(),
            error: error.map(str::to_owned),
        })
    }

    fn is_running(&self) -> bool {
        self.state.git_runs().is_running()
    }
}

/// [`window`], whose folder is on a branch with a commit to push.
fn window_ahead(branch: &str, is_default_ref: bool) -> Window {
    let (mut window, _, read) = window();
    window.read(&read, ahead(branch, is_default_ref));
    window
}

#[test]
fn an_action_asks_first_what_only_the_user_knows() {
    let cases = [
        (StackedAction::Push, false, None),
        (StackedAction::Commit, false, Some(None)),
        (StackedAction::Commit, true, Some(None)),
        (StackedAction::Push, true, Some(Some("main"))),
        (StackedAction::CommitPush, true, Some(Some("main"))),
    ];
    for (kind, is_default, asks) in cases {
        let mut window = window_ahead("main", is_default);
        let Led {
            check,
            run,
            mut effects,
        } = window.ask_to(kind);
        assert!(run.is_none());
        assert_eq!(check.is_none(), asks.is_some());
        let Some(default_branch) = asks else {
            assert!(effects.is_empty());
            continue;
        };
        let Some(GitEffect::Confirm(confirm)) = effects.pop() else {
            panic!("{kind:?} asks first");
        };
        assert_eq!(confirm.default_branch.as_deref(), default_branch);
        // Only then does it look at the branch and run, as the user said.
        let action = GitAction {
            kind: confirm.kind,
            at: confirm.at,
            message: " Say hello ".into(),
            on_new_branch: true,
        };
        let check = led(window.git(GitChange::Run(action))).check.unwrap();
        let input = led(window.checked(check, on("main"))).run.unwrap();
        assert_eq!((input.action, &*input.cwd), (kind, SCRATCH));
        assert!(input.feature_branch);
        let message = (kind != StackedAction::Push).then_some("Say hello");
        assert_eq!(input.commit_message.as_deref(), message);
        assert_eq!(input.thread_id, Some(id("a")));
    }
}

#[test]
fn an_action_runs_only_where_it_was_asked_for() {
    // The branch is another one, or nobody knows.
    for status in [on("other"), None] {
        let mut window = window_ahead("feature", false);
        let check = window.ask_to(StackedAction::Push).check.unwrap();
        let out = window.checked(check, status);
        read_once(&out, SCRATCH);
        assert!(matches!(led(out).effects[..], [GitEffect::CheckoutChanged]));
        assert!(!window.is_running());
    }
    // The user went to another thread in the same folder.
    let mut window = window_ahead("feature", false);
    let check = window.ask_to(StackedAction::Push).check.unwrap();
    window.take(Input::Select(Some(id("b"))));
    let out = window.checked(check, on("feature"));
    assert!(out.requests.is_empty() && out.effects.is_empty());
    assert!(!window.is_running());
}

#[test]
fn one_action_runs_at_a_time() {
    let mut window = window_ahead("feature", false);
    let check = window.ask_to(StackedAction::Push).check.unwrap();
    // A second click in the same place.
    assert!(window.ask_to(StackedAction::Push).check.is_none());
    let first = led(window.checked(check, on("feature"))).run.unwrap();
    let check = window.ask_to(StackedAction::Push).check.unwrap();
    let out = window.checked(check, on("feature"));
    assert!(out.requests.is_empty() && out.effects.is_empty());
    window.end_action("another", None);
    assert!(window.is_running());
    window.end_action(&first.action_id, None);
    assert!(!window.is_running());
}

#[test]
fn an_action_ends_once_and_has_the_status_read_once() {
    let mut window = window_ahead("feature", false);
    window.take(Input::Failed("before".into()));
    let action = window.push();
    assert_eq!(window.state.failure(), None);
    let read = read_once(&window.end_action(&action, None), SCRATCH);
    assert_eq!(reads(&window.end_action(&action, None)), []);
    // The report ends as the window wakes for it, and not before.
    let report = |window: &Window| window.state.git_runs().report(SCRATCH).is_some();
    window.read(&read, ahead("feature", false));
    let ends = window.now + Duration::from_secs(10);
    assert_eq!(window.state.wakes().earliest(), ends);
    window.now = ends;
    window.take(Input::Activated(false));
    assert!(report(&window));
    assert_eq!(window.state.wakes().earliest(), ends);
    window.take(Input::Woke(Timestamp::UNIX_EPOCH));
    assert!(!report(&window));

    let action = window.push();
    let out = window.end_action(&action, Some("no such remote"));
    read_once(&out, SCRATCH);
    let [GitEffect::Failed(failed)] = &led(out).effects[..] else {
        panic!("it says that it failed");
    };
    assert_eq!(failed.reason, "no such remote");
    assert!(!report(&window));
}

#[test]
fn an_action_goes_on_without_the_connection_and_ends_with_the_server() {
    let (mut window, server, read) = window();
    window.read(&read, ahead("feature", false));
    let action = window.push();
    for link in [Link::Disconnected("lost".into()), Link::Connected] {
        window.link(server, link);
        assert!(window.is_running());
    }
    window.end_action(&action, None);
    window.take(Input::ServerLeft);
    assert!(!window.is_running());
    assert_eq!(reads(&window.end_action(&action, None)), []);
}
