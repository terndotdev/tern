//! When the stashes of the folder on screen are read, and where a command on them runs
//! and is reported.

use tern_core::Ticket;
use tern_core::panel::{PanelTab, ToolTab};
use tern_git::stash::{Action, Done, Failure, Op, Stash};
use tern_git::testing;
use tern_protocol::ids::ThreadId;
use tern_protocol::vcs::VcsStatus;

use super::super::super::{
    GitChange, GitEffect, GitRequest, PanelChange, StashChange, StashRequest, TabChange,
};
use super::*;

const OTHER: &str = "/other";

fn id(id: &str) -> ThreadId {
    ThreadId(id.into())
}

/// The threads `a` and `b` in one folder, and `c` in [`OTHER`].
fn three_threads() -> Value {
    let mut rows = rows("idle");
    let row = rows["snapshot"]["threads"][0].clone();
    let threads = ["a", "b", "c"].map(|id| {
        let mut row = row.clone();
        row["id"] = json!(id);
        row["worktreePath"] = json!((id == "c").then_some(OTHER));
        row
    });
    rows["snapshot"]["threads"] = json!(threads);
    rows
}

/// What the state asks this computer's `git`, and how often it has the status read.
#[derive(Default)]
struct Asked {
    list: Option<(String, Ticket<Option<Vec<Stash>>>)>,
    run: Option<(String, Ticket<Result<Done, Failure>>)>,
    changes: Option<(String, Ticket<String>)>,
    statuses: usize,
}

impl Asked {
    fn nothing(&self) -> bool {
        self.list.is_none() && self.run.is_none() && self.changes.is_none() && self.statuses == 0
    }
}

/// A window on the thread `a` of the server at `origin`.
fn window(origin: &str) -> Window {
    let mut window = Window::new();
    let server = window.follow(origin, "token");
    window.take(Input::ServerShown(key(origin)));
    window.link(server, Link::Connected);
    window.shell(server, three_threads());
    window.select("a");
    window
}

impl Window {
    /// Takes `input` in, answers a read of the status with changes to stash, and gives
    /// what else is asked.
    fn ask_git(&mut self, input: Input) -> Asked {
        let mut asked = Asked::default();
        let mut statuses = Vec::new();
        for request in self.take(input).requests {
            match request {
                Request::Stash(StashRequest::List { folder, ticket }) => {
                    asked.list = Some((folder, ticket));
                }
                Request::Stash(StashRequest::Run { folder, ticket, .. }) => {
                    asked.run = Some((folder, ticket));
                }
                Request::Stash(StashRequest::ReadChanges { oid, ticket, .. }) => {
                    asked.changes = Some((oid, ticket));
                }
                Request::Git { request, .. } => statuses.push(request),
                Request::Dispatch { .. }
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
                | Request::CloseTerminal { .. }
                | Request::SearchMessages { .. }
                | Request::LoadAttachment { .. } => {}
            }
        }
        for status in statuses {
            let GitRequest::ReadStatus {
                request, folder, ..
            } = status
            else {
                panic!("no action runs");
            };
            asked.statuses += 1;
            self.take(Input::Git(GitChange::StatusRead {
                request,
                folder,
                branch_alone: false,
                status: Some(VcsStatus {
                    is_repo: true,
                    ref_name: Some("main".into()),
                    has_working_tree_changes: true,
                    ..VcsStatus::default()
                }),
            }));
        }
        asked
    }

    fn stash(&mut self, change: StashChange) -> Asked {
        self.ask_git(Input::Git(GitChange::Stashes(change)))
    }

    fn select(&mut self, thread: &str) -> Asked {
        self.ask_git(Input::Select(Some(id(thread))))
    }

    /// The tab of `tool` opens in the panel on screen, as an agent has it.
    fn open_tool(&mut self, tool: ToolTab) {
        let tab = TabChange::Open(PanelTab::Tool(tool));
        let opens = PanelChange::In(self.state.panel().slot(), tab);
        assert!(self.ask_git(Input::Panel(opens)).nothing());
    }

    /// Shows the changes of a stash in the Changes tab.
    fn show_changes(&mut self) {
        self.open_tool(ToolTab::Changes);
        self.stash(StashChange::ChangesShow { oid: "one".into() });
    }

    /// The rows of the server at `origin` come again, as with each change of a thread.
    fn rows_come(&mut self, origin: &str) -> Asked {
        let server = self.server(origin).id();
        let item = serde_json::from_value(three_threads()).unwrap();
        let time = Timestamp::UNIX_EPOCH;
        self.ask_git(Input::Shell { server, item, time })
    }

    fn answer_list(
        &mut self,
        ticket: Ticket<Option<Vec<Stash>>>,
        stashes: Option<Vec<Stash>>,
    ) -> Asked {
        self.stash(StashChange::Listed(ticket.answer(Ok(stashes))))
    }

    /// Runs `op` for the thread on screen, and gives what answers it.
    fn run(&mut self, op: Op) -> Option<Ticket<Result<Done, Failure>>> {
        let at = self.state.stash_place().unwrap();
        self.stash(StashChange::Run { at, op })
            .run
            .map(|(_, ticket)| ticket)
    }

    fn listed(&self) -> Option<usize> {
        let list = self.state.stashes().list()?;
        Some(list.as_ref().unwrap().len())
    }
}

fn stashes() -> Vec<Stash> {
    testing::stashes(Timestamp::UNIX_EPOCH)
}

fn drop_latest() -> Op {
    Op::Entry(Action::Drop, stashes()[0].oid.clone())
}

fn push() -> Op {
    Op::Push {
        message: "Later".into(),
        include_untracked: true,
    }
}

#[test]
fn the_stashes_are_read_once_where_they_show() {
    let mut window = window(HOME);
    assert!(window.rows_come(HOME).nothing());
    window.open_tool(ToolTab::SourceControl);
    let (folder, first) = window.rows_come(HOME).list.unwrap();
    assert_eq!(folder, SCRATCH);
    // While they are read, and once they were, nobody has to read them again.
    assert!(window.rows_come(HOME).nothing());
    window.answer_list(first, Some(stashes()));
    assert_eq!(window.listed(), Some(3));
    for thread in ["b", "a"] {
        assert!(window.select(thread).list.is_none());
        assert!(window.rows_come(HOME).nothing());
        assert_eq!(window.listed(), Some(3));
    }
    // Opening the tab reads again, and what is known shows until the answer.
    let (_, earlier) = window.stash(StashChange::Opened).list.unwrap();
    let (_, later) = window.stash(StashChange::Opened).list.unwrap();
    window.answer_list(earlier, Some(Vec::new()));
    assert_eq!(window.listed(), Some(3));
    window.answer_list(later, Some(stashes()[1..].to_vec()));
    assert_eq!(window.listed(), Some(2));

    // Another folder has none of them, and nothing there shows them.
    let (_, here) = window.stash(StashChange::Opened).list.unwrap();
    assert!(window.select("c").list.is_none());
    assert_eq!(window.listed(), None);
    window.answer_list(here, Some(stashes()));
    assert_eq!(window.listed(), None);
    // A thread that shows the changes of one has its own read as it is back.
    window.show_changes();
    let (folder, _) = window.select("a").list.unwrap();
    assert_eq!(folder, SCRATCH);
    let (folder, _) = window.select("c").list.unwrap();
    assert_eq!(folder, OTHER);
}

#[test]
fn only_a_server_on_this_computer_has_stashes() {
    let mut window = window(AWAY);
    window.open_tool(ToolTab::SourceControl);
    assert!(window.rows_come(AWAY).list.is_none());
    assert!(window.stash(StashChange::Opened).nothing());
    assert!(window.run(push()).is_none());
}

#[test]
fn a_computer_without_git_is_asked_again_only_as_the_window_looks() {
    let mut window = window(HOME);
    window.open_tool(ToolTab::SourceControl);
    let (_, ticket) = window.rows_come(HOME).list.unwrap();
    assert!(window.answer_list(ticket, None).nothing());
    assert_eq!(window.listed(), None);
    assert!(!window.state.reads_stashes());
    assert!(window.ask_git(another_page()).nothing());
    assert!(window.rows_come(HOME).list.is_some());
}

#[test]
fn one_command_runs_at_a_time_and_has_what_it_moved_read_again() {
    let mut window = window(HOME);
    let run = window.run(drop_latest()).unwrap();
    assert!(window.run(push()).is_none());
    assert_eq!(window.state.stashes().running(), Some(&drop_latest()));
    let asked = window.stash(StashChange::Ran(run.answer(Ok(Ok(Done::Dropped)))));
    // A drop moves no file.
    assert!(asked.list.is_some());
    assert_eq!(asked.statuses, 0);
    assert_eq!(window.state.stashes().running(), None);

    let run = window.run(push()).unwrap();
    let asked = window.stash(StashChange::Ran(run.answer(Err("no answer".into()))));
    assert_eq!((asked.list.is_some(), asked.statuses), (true, 1));
    let failure = Failure::Other("no answer".into());
    let expected = (SCRATCH.to_owned(), push(), Err(failure));
    assert_eq!(window.state.stashes().report(), Some(&expected));
    let asked = window.stash(StashChange::Refreshed);
    assert_eq!((asked.list.is_some(), asked.statuses), (true, 1));
    assert_eq!(window.state.stashes().report(), None);
}

// A dialog that asks about a stash can outlast the thread it was opened for on screen.
// What it names is what the user confirms.
#[test]
fn a_command_runs_where_it_was_asked_for_wherever_the_window_is() {
    for op in [push(), drop_latest()] {
        let mut window = window(HOME);
        let at = window.state.stash_place().unwrap();
        window.select("c");
        let (folder, ticket) = window
            .stash(StashChange::Run { at, op: op.clone() })
            .run
            .unwrap();
        assert_eq!(folder, SCRATCH);
        let change = StashChange::Ran(ticket.answer(Ok(Ok(Done::Stashed))));
        let effects = window.take(Input::Git(GitChange::Stashes(change))).effects;
        let [Effect::Git(GitEffect::StashEnded(ended))] = &effects[..] else {
            panic!("{effects:?}");
        };
        assert_eq!((&ended.thread, &ended.op), (&id("a"), &op));
        // The other folder says nothing of it, and the one it ran in does.
        let reported = |window: &Window| {
            let stashes = window.state.stashes();
            let folder = stashes.report().map(|(folder, ..)| folder.as_str());
            folder.is_some() && folder == stashes.folder()
        };
        assert!(!reported(&window));
        window.select("a");
        assert!(reported(&window));
    }
}

#[test]
fn nobody_hears_how_a_command_ended_once_its_thread_or_server_is_gone() {
    for leaves_server in [false, true] {
        let mut window = window(HOME);
        let run = window.run(push()).unwrap();
        window.select("c");
        if leaves_server {
            window.take(Input::ServerLeft);
        } else {
            let mut rows = three_threads();
            let threads = rows["snapshot"]["threads"].as_array_mut().unwrap();
            threads.remove(0);
            let server = window.server(HOME).id();
            window.shell(server, rows);
        }
        let ran = StashChange::Ran(run.answer(Ok(Ok(Done::Stashed))));
        let out = window.take(Input::Git(GitChange::Stashes(ran)));
        assert!(out.requests.is_empty() && out.effects.is_empty());
        let stashes = window.state.stashes();
        assert_eq!((stashes.report(), stashes.running()), (None, None));
    }
}

#[test]
fn the_changes_of_the_last_stash_picked_are_read() {
    let mut window = window(HOME);
    let mut pick = |oid: &str| {
        let show = StashChange::ChangesShow { oid: oid.into() };
        window.stash(show).changes.unwrap()
    };
    let (_, first) = pick("one");
    let (oid, second) = pick("two");
    assert_eq!(oid, "two");
    let mut read = |ticket: Ticket<String>| {
        let read = StashChange::ChangesRead(ticket.answer(Ok("patch".into())));
        window.take(Input::Git(GitChange::Stashes(read))).effects
    };
    assert!(read(first).is_empty());
    let effects = read(second);
    let [Effect::Git(GitEffect::StashChanges { oid, changes })] = &effects[..] else {
        panic!("{effects:?}");
    };
    assert_eq!((oid.as_str(), changes), ("two", &Ok("patch".into())));
}

#[test]
fn the_changes_of_a_stash_go_once_the_thread_works_in_another_folder() {
    let mut window = window(HOME);
    let slot = window.state.panel().slot();
    let leaves = |window: &mut Window, input: Input| {
        let effects = window.take(input).effects;
        let left = effects.iter().filter_map(|effect| {
            let Effect::Git(GitEffect::LeaveStash(slot)) = effect else {
                return None;
            };
            Some(*slot)
        });
        left.collect::<Vec<_>>()
    };
    let moved = |worktree: &str| {
        let mut rows = three_threads();
        rows["snapshot"]["threads"][0]["worktreePath"] = json!(worktree);
        serde_json::from_value(rows).unwrap()
    };
    let server = window.server(HOME).id();
    let rows = |item| Input::Shell {
        server,
        item,
        time: Timestamp::UNIX_EPOCH,
    };
    window.show_changes();
    // Another thread leaves it, also one of another folder.
    assert!(leaves(&mut window, Input::Select(Some(id("c")))).is_empty());
    assert!(leaves(&mut window, Input::Select(Some(id("a")))).is_empty());
    assert_eq!(leaves(&mut window, rows(moved("/moved"))), [slot]);
    assert!(leaves(&mut window, rows(moved("/again"))).is_empty());

    // One that the user left by themselves, or whose tab they closed, is gone already.
    let left = StashChange::ChangesLeft(slot);
    let closed = TabChange::Close(PanelTab::Tool(ToolTab::Changes));
    let ends = [
        Input::Git(GitChange::Stashes(left)),
        Input::Panel(PanelChange::In(slot, closed)),
    ];
    for (end, worktree) in ends.into_iter().zip(["/one", "/two"]) {
        window.show_changes();
        window.take(end);
        assert!(leaves(&mut window, rows(moved(worktree))).is_empty());
    }
}
