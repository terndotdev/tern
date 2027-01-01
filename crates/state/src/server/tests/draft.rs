//! Where a new thread works, which branches it reads for that, and what of it lasts
//! while a thread is on screen.

use tern_core::Ticket;
use tern_git::branches::{Choice, Refs, Workspace as Place};
use tern_git::testing;
use tern_protocol::ids::ThreadId;

use super::super::super::{
    Ask, DraftAsk, DraftChange, GitAsk, GitChange, GitEffect, GitRequest, PlaceId,
};
use super::*;

const FOLDER: &str = "/project";

/// A window on a new thread in `project`, which is in [`FOLDER`], and the read of its
/// branches.
fn window() -> (Window, ServerId, Ticket<Refs>) {
    let mut window = Window::new();
    let server = window.follow(HOME, "token");
    window.take(Input::ServerShown(key(HOME)));
    window.link(server, Link::Connected);
    window.shell(server, rows("idle"));
    window.shell(server, project(2, "project", FOLDER));
    let out = window.draft();
    let ticket = read_once(out, FOLDER);
    (window, server, ticket)
}

/// What is asked of the server for a new thread.
fn requests(out: Out) -> Vec<GitRequest> {
    let requests = out
        .requests
        .into_iter()
        .filter_map(|request| match request {
            Request::Git { request, .. } => Some(request),
            Request::Dispatch { .. }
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
            | Request::LoadAttachment { .. }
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
            | Request::Workflows { .. } => None,
        });
    requests.collect()
}

#[track_caller]
fn read_once(out: Out, expected: &str) -> Ticket<Refs> {
    match requests(out).pop() {
        Some(GitRequest::ReadRefs { folder, ticket }) => {
            assert_eq!(folder, expected);
            ticket
        }
        _ => panic!("the branches are read"),
    }
}

impl Window {
    fn draft(&mut self) -> Out {
        self.take(new_thread("project"))
    }

    fn ask_at(&mut self, place: PlaceId, ask: DraftAsk) -> Out {
        self.take(Input::At(place, Ask::Git(GitAsk::Draft(ask))))
    }

    fn ask_of_draft(&mut self, ask: DraftAsk) -> Out {
        self.ask_at(self.state.place(), ask)
    }

    fn change_draft(&mut self, change: DraftChange) -> Out {
        self.take(Input::Git(GitChange::Draft(change)))
    }

    fn list_refs(&mut self, ticket: Ticket<Refs>) {
        let read = DraftChange::RefsRead(ticket.answer(Ok(testing::branches())));
        let out = self.change_draft(read);
        assert!(out.requests.is_empty() && out.effects.is_empty());
    }

    fn check_out(&mut self) {
        let mut asked = requests(self.ask_of_draft(DraftAsk::CreateBranch("new".into())));
        let Some(GitRequest::CreateBranch { folder, branch }) = asked.pop() else {
            panic!("the server makes the branch");
        };
        assert_eq!((folder.as_str(), branch.as_str()), (FOLDER, "new"));
    }

    fn choice(&self) -> Choice {
        self.state.new_thread().choice().clone()
    }
}

fn worktree(path: &str) -> Choice {
    Choice {
        workspace: Place::Worktree(path.into()),
        branch: None,
    }
}

#[test]
fn only_the_last_read_of_a_new_threads_branches_answers() {
    let (mut window, server, first) = window();
    let second = read_once(window.ask_of_draft(DraftAsk::ReadBranches), FOLDER);
    window.list_refs(first);
    assert!(window.state.new_thread().refs().is_none());
    window.list_refs(second);
    assert_eq!(window.state.new_thread().refs(), Some(&testing::branches()));

    // Its project is elsewhere, and then none it can work in.
    let out = window.shell_out(server, project(3, "project", "/moved"));
    let moved = read_once(out, "/moved");
    assert!(window.state.new_thread().refs().is_none());
    let out = window.shell_out(server, project(4, "project", SCRATCH));
    let scratch = read_once(out, SCRATCH);
    window.list_refs(moved);
    assert!(window.state.new_thread().refs().is_none());
    window.config(server, config());
    assert_eq!(window.state.draft_root(), None);
    window.list_refs(scratch);
    assert_eq!(window.state.new_thread().folder(), None);
}

#[test]
fn what_was_chosen_stays_beside_a_thread_and_goes_with_the_next_new_one() {
    let (mut window, _, first) = window();
    window.list_refs(first);
    let out = window.ask_of_draft(DraftAsk::Work(worktree("/worktree")));
    let ticket = read_once(out, "/worktree");
    window.take(Input::Select(Some(ThreadId("a".into()))));
    window.list_refs(ticket);
    assert_eq!(window.choice(), worktree("/worktree"));
    assert!(window.state.new_thread().refs().is_some());
    assert_eq!(window.state.shown().toolbar, None);

    drop(read_once(window.draft(), FOLDER));
    assert_eq!(window.choice(), Choice::default());
    window.ask_of_draft(DraftAsk::Work(worktree("/worktree")));
    window.take(Input::ServerLeft);
    assert_eq!(window.choice(), Choice::default());
}

#[test]
fn what_was_picked_for_another_new_thread_changes_nothing() {
    let (mut window, _, _) = window();
    let before = window.state.place();
    drop(read_once(window.draft(), FOLDER));
    for ask in [
        DraftAsk::Work(worktree("/worktree")),
        DraftAsk::ReadBranches,
        DraftAsk::CreateBranch("new".into()),
    ] {
        assert!(window.ask_at(before, ask).requests.is_empty());
    }
    assert_eq!(window.choice(), Choice::default());
    assert!(!window.state.new_thread().is_checking_out());
}

#[test]
fn a_checkout_goes_on_beside_a_thread_and_ends_for_the_next_new_one() {
    let failed = || DraftChange::CheckedOut(Err("in the way".into()));
    let (mut window, _, first) = window();
    window.list_refs(first);
    window.check_out();
    // One at a time.
    let again = window.ask_of_draft(DraftAsk::CreateBranch("other".into()));
    assert!(again.requests.is_empty());
    window.take(Input::Select(Some(ThreadId("a".into()))));
    let out = window.change_draft(failed());
    assert!(out.requests.is_empty());
    assert!(matches!(
        &out.effects[..],
        [Effect::Git(GitEffect::CheckoutFailed(reason))] if reason == "in the way"
    ));

    window.draft();
    window.check_out();
    window.draft();
    let out = window.change_draft(failed());
    assert!(out.requests.is_empty() && out.effects.is_empty());
    window.check_out();
    let out = window.change_draft(DraftChange::CheckedOut(Ok(None)));
    drop(read_once(out, FOLDER));
    assert_eq!(window.choice().branch.as_deref(), Some("new"));
}

#[test]
fn the_line_is_another_one_for_another_new_thread() {
    let (mut window, _, ticket) = window();
    let reading = window.state.shown().toolbar;
    window.list_refs(ticket);
    let listed = window.state.shown().toolbar;
    assert_ne!(reading, listed);
    window.take(another_page());
    assert_eq!(window.state.shown().toolbar, listed);
    let ticket = read_once(window.draft(), FOLDER);
    window.list_refs(ticket);
    // It shows the same, and what is picked there is for the new one.
    let (before, after) = (listed.unwrap(), window.state.shown().toolbar.unwrap());
    assert_eq!(before.1, after.1);
    assert_ne!(before.0, after.0);
}
