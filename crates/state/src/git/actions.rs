//! The Git action the user runs, one at a time: from the click, over what they
//! confirm and a last look at the branch, to its report.

use std::time::{Duration, Instant};

use tern_core::{Answer, Asked};
use tern_git::git_actions::{self, Failed, Reason, Runs};
use tern_protocol::git::{ActionProgressEvent, StackedAction};
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::vcs::VcsStatus;

use super::super::{Effect, Out, Request, Server, State};
use super::{GitEffect, GitRequest};

/// How long what a finished action did shows.
const REPORT_FOR: Duration = Duration::from_secs(10);

/// An action, where it was asked for.
#[derive(Debug)]
pub struct GitAction {
    pub kind: StackedAction,
    pub at: GitTarget,
    /// What to commit with. The server writes it if this is blank.
    pub message: String,
    /// Whether the commit goes to a new branch.
    pub on_new_branch: bool,
}

/// The place an action is for. It runs nowhere else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitTarget {
    thread: ThreadId,
    project: ProjectId,
    folder: String,
    /// The branch the user saw there.
    branch: Option<String>,
}

/// What to ask the user before an action runs.
#[derive(Debug)]
pub struct GitConfirm {
    pub kind: StackedAction,
    pub at: GitTarget,
    /// What the control calls it that the user clicked.
    pub label: &'static str,
    /// The default branch, if it would be pushed.
    pub default_branch: Option<String>,
    pub can_use_new_branch: bool,
}

/// The action on the server on screen. It goes on while the connection is down, and
/// says how it went whichever thread shows by then.
pub(in super::super) struct Running {
    runs: Runs,
    /// When what the last one did no longer shows.
    report_ends: Option<Instant>,
    /// One that waits for the last look at its branch.
    check: Option<(Asked<VcsStatus>, GitAction)>,
}

impl Running {
    pub(in super::super) fn none() -> Self {
        Self {
            runs: Runs::default(),
            report_ends: None,
            check: None,
        }
    }

    pub(in super::super) fn report_ends(&self) -> Option<Instant> {
        self.report_ends
    }

    /// Puts away what the last action did, once it showed long enough by `now`.
    pub(in super::super) fn end_report(&mut self, now: Instant) {
        if self.report_ends.take_if(|ends| *ends <= now).is_some() {
            self.runs.clear_report();
        }
    }
}

impl State {
    /// Starts an action for a click. One that commits asks for a message first, and one
    /// that pushes the default branch asks whether to.
    pub(super) fn start_action(&mut self, kind: StackedAction, label: &'static str, out: &mut Out) {
        let Some(thread) = self.selected_thread() else {
            return;
        };
        let Some(folder) = self.folder_of(&thread.id) else {
            return;
        };
        // The control may show what was so before a read began. Nothing starts from
        // that.
        if let Some(reason) = self.git_unsettled(folder) {
            return self.explain(reason, out);
        }
        let Some(status) = self.git_status() else {
            return;
        };
        let at = GitTarget {
            thread: thread.id.clone(),
            project: thread.project_id.clone(),
            folder: folder.to_owned(),
            branch: status.ref_name.clone(),
        };
        let pushes_default = git_actions::confirms_default_branch(kind, status.is_default_ref);
        let default_branch = at.branch.clone().filter(|_| pushes_default);
        if git_actions::commits(kind) || default_branch.is_some() {
            let can_use_new_branch = git_actions::can_use_feature_branch(kind, Some(status));
            let confirm = GitConfirm {
                kind,
                at,
                label,
                default_branch,
                can_use_new_branch,
            };
            let confirm = GitEffect::Confirm(Box::new(confirm));
            out.effects.push(Effect::Git(confirm));
        } else {
            let action = GitAction {
                kind,
                at,
                message: String::new(),
                on_new_branch: false,
            };
            self.check_branch(action, out);
        }
    }

    /// Says why nothing starts. A read that failed is tried again instead.
    pub(super) fn explain(&mut self, reason: Reason, out: &mut Out) {
        if reason == Reason::ReadFailed {
            self.reread_git();
        } else {
            out.effects.push(Effect::Git(GitEffect::Explain(reason)));
        }
    }

    /// Looks at the branch once more before `action` runs, as another program may have
    /// switched it while a menu or a dialog was open.
    pub(super) fn check_branch(&mut self, action: GitAction, out: &mut Out) {
        let Some(server) = self.servers.active().map(Server::id) else {
            return;
        };
        let checked = &mut self.on_screen.git_mut().check;
        // Of two clicks in one place the first runs, and the second would find it
        // running.
        if checked
            .as_ref()
            .is_some_and(|(_, first)| first.at == action.at)
        {
            return;
        }
        let (asked, ticket) = Asked::new();
        let folder = action.at.folder.clone();
        *checked = Some((asked, action));
        let request = GitRequest::CheckBranch { folder, ticket };
        out.requests.push(Request::Git { server, request });
    }

    /// Runs the action that waited for this look at its branch, if that is the one it
    /// was asked for and the user is still there.
    pub(super) fn branch_checked(&mut self, answer: Answer<VcsStatus>, out: &mut Out) {
        let checked = &mut self.on_screen.git_mut().check;
        let Some(result) = checked.as_ref().and_then(|(asked, _)| asked.open(answer)) else {
            return;
        };
        let Some((_, action)) = checked.take() else {
            return;
        };
        if !self.is_at(&action.at) {
            return;
        }
        if !result.is_ok_and(|now| now.is_repo && now.ref_name == action.at.branch) {
            out.effects.push(Effect::Git(GitEffect::CheckoutChanged));
            self.reread_git();
        } else if !self.git_runs().is_running() {
            self.run_action(action, out);
        }
    }

    /// Whether the thread on screen is that of `target` and works in its folder.
    fn is_at(&self, target: &GitTarget) -> bool {
        self.selected_thread().is_some_and(|thread| {
            thread.id == target.thread
                && thread.project_id == target.project
                && self.folder_of(&thread.id) == Some(&target.folder)
        })
    }

    fn run_action(&mut self, action: GitAction, out: &mut Out) {
        let Some(server) = self.servers.active().map(Server::id) else {
            return;
        };
        let GitAction {
            kind,
            at,
            message,
            on_new_branch,
        } = action;
        let id = git_actions::new_action_id();
        let input = git_actions::Request {
            action_id: id.clone(),
            cwd: &at.folder,
            action: kind,
            commit_message: &message,
            feature_branch: on_new_branch,
            thread: Some(&at.thread),
            project: Some(&at.project),
        };
        let request = GitRequest::Run(Box::new(input.input()));
        out.requests.push(Request::Git { server, request });
        self.on_screen.fail(None);
        let running = self.on_screen.git_mut();
        running.runs.start(id, at.folder);
        running.report_ends = None;
    }

    pub(super) fn action_stepped(
        &mut self,
        step: ActionProgressEvent,
        now: Instant,
        out: &mut Out,
    ) {
        let ended = self.on_screen.git_mut().runs.follow(step);
        self.action_ended(ended, now, out);
    }

    /// Ends the action whose stream ended without saying how, as when the server
    /// refused it.
    pub(super) fn action_stream_ended(
        &mut self,
        action: &str,
        error: Option<String>,
        now: Instant,
        out: &mut Out,
    ) {
        let ended = self.on_screen.git_mut().runs.stream_ended(action, error);
        self.action_ended(ended, now, out);
    }

    /// What follows once the action ended, if it did.
    fn action_ended(&mut self, ended: Option<Result<(), Failed>>, now: Instant, out: &mut Out) {
        match ended {
            Some(Ok(())) => self.on_screen.git_mut().report_ends = Some(now + REPORT_FOR),
            Some(Err(failed)) => out.effects.push(Effect::Git(GitEffect::Failed(failed))),
            None => return,
        }
        self.reread_git();
    }

    /// The action that runs, and what the last one did.
    pub fn git_runs(&self) -> &Runs {
        &self.on_screen.git().runs
    }
}
