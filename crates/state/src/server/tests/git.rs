//! When the status of the thread on screen and the branches of the others are read.

use tern_git::git_actions::Reason;
use tern_git::status_reads::Reread;
use tern_protocol::ids::ThreadId;
use tern_protocol::vcs::VcsStatus;

use super::super::super::{GitChange, GitEffect, GitRequest, Threads};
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
        Request::Dispatch { .. }
        | Request::MakeNoProject { .. }
        | Request::CheckProvider { .. }
        | Request::CheckProviders { .. }
        | Request::FollowSetup { .. }
        | Request::CloseTerminal { .. } => None,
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
    for again in [|| Input::Activated(true), || Input::Git(GitChange::Reread)] {
        let read = read_once(&window.take(again()), SCRATCH);
        assert_eq!(window.branch(), Some("main"));
        assert_eq!(reads(&window.take(Input::WentElsewhere)), []);
        assert_eq!(reads(&window.read(&read, on("main"))), []);
    }
    // Without a thread there is nothing to read.
    window.take(Input::Select(None));
    assert_eq!(reads(&window.take(Input::Activated(true))), []);
}

#[test]
fn only_the_last_read_answers() {
    let (mut window, _, first) = window();
    let second = read_once(&window.git(GitChange::Reread), SCRATCH);
    window.read(&first, on("first"));
    assert_eq!(window.branch(), None);
    assert_eq!(window.state.git_unsettled(SCRATCH), Some(Reason::NoStatus));
    window.read(&second, on("second"));
    window.read(&first, on("first"));
    assert_eq!(window.branch(), Some("second"));
    // One that fails leaves what was known, and says that it failed.
    let third = read_once(&window.git(GitChange::Reread), SCRATCH);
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
        assert_eq!(
            (window.branch(), window.state.git_head(SCRATCH)),
            (None, None)
        );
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
    assert_eq!(window.state.git_head(SCRATCH), None);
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
